// Copyright 2019. The Tari Project
//
// Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
// following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
// disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
// following disclaimer in the documentation and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
// products derived from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
// INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
use std::{
    collections::HashMap,
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::{future, future::Either};
use log::*;
use randomx_rs::RandomXFlag;
use serde::{Deserialize, Serialize};
use tari_common::configuration::serializers;
use tari_comms::{PeerManager, connectivity::ConnectivityRequester, peer_manager::NodeId};
use tari_comms_dht::event::DhtEventReceiver;
use tari_shutdown::ShutdownSignal;
use tokio::sync::{broadcast, watch};

use crate::{
    base_node::{
        chain_metadata_service::ChainMetadataEvent,
        comms_interface::LocalNodeCommsInterface,
        state_machine_service::{
            states,
            states::{BaseNodeState, HeaderSyncState, StateEvent, StateInfo, StatusInfo, SyncStatus},
        },
        sync::{BlockchainSyncConfig, SyncValidators},
    },
    chain_storage::{BlockchainBackend, async_db::AsyncBlockchainDb},
    consensus::BaseNodeConsensusManager,
    proof_of_work::randomx_factory::RandomXFactory,
};

const LOG_TARGET: &str = "c::bn::base_node";

/// Configuration for the BaseNodeStateMachine.
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct BaseNodeStateMachineConfig {
    pub blockchain_sync_config: BlockchainSyncConfig,
    /// The maximum amount of VMs that RandomX will be use
    /// The amount of blocks this node can be behind a peer before considered to be lagging (to test the block
    /// propagation by delaying lagging)
    pub blocks_behind_before_considered_lagging: u64,
    /// The amount of time this node can know about a stronger chain before considered to be lagging.
    /// This is to give a node time to receive the block via propagation, which is usually less network
    /// intensive. Be careful of setting this higher than the block time, which would potentially cause it
    /// to always be behind the network
    #[serde(with = "serializers::seconds")]
    pub time_before_considered_lagging: Duration,
    /// This is the amount of metadata events that a node will wait for before decide to start syncing for a peer,
    /// choosing the best peer out of the list
    pub initial_sync_peer_count: u64,
}

#[allow(clippy::derivable_impls)]
impl Default for BaseNodeStateMachineConfig {
    fn default() -> Self {
        Self {
            blockchain_sync_config: Default::default(),
            blocks_behind_before_considered_lagging: 1,
            time_before_considered_lagging: Duration::from_secs(10),
            initial_sync_peer_count: 5,
        }
    }
}

/// A Minotari full node, aka Base Node.
///
/// This service is essentially a finite state machine that synchronises its blockchain state with its peers and
/// then listens for new blocks to add to the blockchain. See the [SynchronizationState] documentation for more details.
///
/// This struct holds fields that will be used by all the various FSM state instances, including the local blockchain
/// database and hooks to the p2p network
pub struct BaseNodeStateMachine<B: BlockchainBackend> {
    pub(super) db: AsyncBlockchainDb<B>,
    pub(super) local_node_interface: LocalNodeCommsInterface,
    pub(super) connectivity: ConnectivityRequester,
    pub(super) metadata_event_stream: broadcast::Receiver<Arc<ChainMetadataEvent>>,
    pub(super) peer_manager: Arc<PeerManager>,
    pub(super) dht_event_stream: DhtEventReceiver,
    pub(super) config: BaseNodeStateMachineConfig,
    pub(super) info: StateInfo,
    pub(super) sync_validators: SyncValidators<B>,
    pub(super) consensus_rules: BaseNodeConsensusManager,
    pub(super) status_event_sender: Arc<watch::Sender<StatusInfo>>,
    pub(super) randomx_factory: RandomXFactory,
    /// When header sync attempts with each peer ended because our chain changed, kept across sync rounds
    pub(super) header_sync_chain_changes: HashMap<NodeId, Vec<Instant>>,
    /// When block sync attempts with each peer ended without a block or a ban, kept across sync rounds
    pub(super) block_sync_attempts_without_block: HashMap<NodeId, Vec<Instant>>,
    is_bootstrapped: bool,
    pub(super) is_primary_bootstrap_complete: bool,
    event_publisher: broadcast::Sender<Arc<StateEvent>>,
    interrupt_signal: ShutdownSignal,
}

impl<B: BlockchainBackend + 'static> BaseNodeStateMachine<B> {
    // Instantiate a new Base Node.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: AsyncBlockchainDb<B>,
        local_node_interface: LocalNodeCommsInterface,
        connectivity: ConnectivityRequester,
        metadata_event_stream: broadcast::Receiver<Arc<ChainMetadataEvent>>,
        peer_manager: Arc<PeerManager>,
        dht_event_stream: DhtEventReceiver, // New parameter
        config: BaseNodeStateMachineConfig,
        sync_validators: SyncValidators<B>,
        status_event_sender: watch::Sender<StatusInfo>,
        event_publisher: broadcast::Sender<Arc<StateEvent>>,
        randomx_factory: RandomXFactory,
        consensus_rules: BaseNodeConsensusManager,
        interrupt_signal: ShutdownSignal,
    ) -> Self {
        Self {
            db,
            local_node_interface,
            connectivity,
            metadata_event_stream,
            peer_manager,
            dht_event_stream,
            config,
            info: StateInfo::StartUp,
            event_publisher,
            status_event_sender: Arc::new(status_event_sender),
            sync_validators,
            randomx_factory,
            header_sync_chain_changes: HashMap::new(),
            block_sync_attempts_without_block: HashMap::new(),
            is_bootstrapped: false,
            is_primary_bootstrap_complete: false,
            consensus_rules,
            interrupt_signal,
        }
    }

    /// Describe the Finite State Machine for the base node. This function describes _every possible_ state
    /// transition for the node given its current state and an event that gets triggered.
    pub fn transition(&self, state: BaseNodeState, event: StateEvent) -> BaseNodeState {
        let db = self.db.inner();
        #[allow(clippy::enum_glob_use)]
        use self::{BaseNodeState::*, StateEvent::*, SyncStatus::Lagging};
        match (state, event) {
            (Starting(s), Initialized(network_silence)) => Listening(s.into(), network_silence),
            (
                Listening(..),
                FallenBehind(Lagging {
                    local: local_metadata,
                    sync_peers,
                    ..
                }),
            ) => HeaderSync(HeaderSyncState::new(sync_peers, local_metadata)),
            (HeaderSync(s), HeaderSyncFailed(_err)) => {
                db.clear_disable_add_block_flag();
                Waiting(s.into())
            },
            (HeaderSync(s), Continue | NetworkSilence) => {
                db.clear_disable_add_block_flag();
                Listening(s.into(), false)
            },
            (HeaderSync(s), HeadersSynchronized(..)) => {
                // Block and horizon sync build on the synced headers, so propagated blocks must not rewind them
                db.set_disable_add_block_flag();
                DecideNextSync(s.into())
            },

            (DecideNextSync(_), ProceedToHorizonSync(peers)) => HorizonStateSync(peers.into()),
            (DecideNextSync(_), Continue) => {
                db.clear_disable_add_block_flag();
                Listening(states::Listening::new(), false)
            },
            (HorizonStateSync(s), HorizonStateSynchronized) => BlockSync(s.into()),
            (HorizonStateSync(s), HorizonStateSyncFailure(_)) => {
                db.clear_disable_add_block_flag();
                Waiting(s.into())
            },

            (DecideNextSync(_), ProceedToBlockSync(peers)) => BlockSync(peers.into()),
            (BlockSync(s), BlocksSynchronized) => {
                db.clear_disable_add_block_flag();
                Listening(s.into(), false)
            },
            (BlockSync(s), BlockSyncFailed) => {
                db.clear_disable_add_block_flag();
                Waiting(s.into())
            },

            (Waiting(s), Continue) => Listening(s.into(), false),
            (_, FatalError(s)) => panic!("{}", s),
            (_, UserQuit) => {
                db.clear_disable_add_block_flag();
                Shutdown(states::Shutdown::with_reason("Shutdown initiated by user".to_string()))
            },
            (s, e) => {
                warn!(
                    target: LOG_TARGET,
                    "No state transition occurs for event {e:?} in state {s}"
                );
                s
            },
        }
    }

    /// This function will publish the current StatusInfo to the channel
    pub fn publish_event_info(&self) {
        let status = StatusInfo {
            bootstrapped: self.is_bootstrapped(),
            state_info: self.info.clone(),
            randomx_vm_cnt: self.randomx_factory.get_count().unwrap_or(0),
            randomx_vm_flags: self.randomx_factory.get_flags().unwrap_or_default(),
        };

        if let Err(e) = self.status_event_sender.send(status) {
            debug!(target: LOG_TARGET, "Error broadcasting a StatusEvent update: {e}");
        }
    }

    /// Sets the StatusInfo.
    pub fn set_state_info(&mut self, info: StateInfo) {
        self.info = info;
        if self.info.is_synced() && !self.is_bootstrapped {
            debug!(target: LOG_TARGET, "Node has bootstrapped");
            self.is_bootstrapped = true;
        }
        self.publish_event_info();
    }

    pub fn is_bootstrapped(&self) -> bool {
        self.is_bootstrapped
    }

    pub fn get_randomx_vm_cnt(&self) -> usize {
        self.randomx_factory.get_count().unwrap_or_default()
    }

    pub fn get_randomx_vm_flags(&self) -> RandomXFlag {
        self.randomx_factory.get_flags().unwrap_or_default()
    }

    /// Start the base node runtime.
    pub async fn run(mut self) {
        use BaseNodeState::{Shutdown, Starting};
        let mut state = Starting(states::Starting);
        loop {
            if let Shutdown(reason) = &state {
                info!(
                    target: LOG_TARGET,
                    "Base Node state machine is shutting down because {reason}"
                );
                break;
            }

            let interrupt_signal = self.get_interrupt_signal();
            let next_state_future = self.next_state_event(&mut state);

            // Get the next `StateEvent`, returning a `UserQuit` state event if the interrupt signal is triggered
            let next_event = select_next_state_event(interrupt_signal, next_state_future).await;
            // Publish the event on the event bus
            let _size = self.event_publisher.send(Arc::new(next_event.clone()));
            trace!(
                target: LOG_TARGET,
                "Base Node event in State [{state}]:  {next_event}"
            );
            state = self.transition(state, next_event);
        }
    }

    /// Processes and returns the next `StateEvent`
    async fn next_state_event(&mut self, state: &mut BaseNodeState) -> StateEvent {
        #[allow(clippy::enum_glob_use)]
        use states::BaseNodeState::*;
        let shared_state = self;
        match state {
            Starting(s) => s.next_event(shared_state).await,
            HeaderSync(s) => s.next_event(shared_state).await,
            DecideNextSync(s) => s.next_event(shared_state).await,
            HorizonStateSync(s) => s.next_event(shared_state).await,
            BlockSync(s) => s.next_event(shared_state).await,
            Listening(s, network_silence) => s.next_event(shared_state, *network_silence).await,
            Waiting(s) => s.next_event().await,
            Shutdown(_) => unreachable!("called get_next_state_event while in Shutdown state"),
        }
    }

    pub fn set_primary_bootstrap_complete(&mut self, complete: bool) {
        info!(
            target: LOG_TARGET,
            "[BN SM UPDATE] Setting primary_bootstrap_complete to {}. Was: {}. Current state: {}",
            complete,
            self.is_primary_bootstrap_complete,
            self.info.short_desc()
        );

        self.is_primary_bootstrap_complete = complete;

        if let StateInfo::Listening(mut info) = self.info.clone() {
            let had_bootstrap_phase = info.bootstrap_phase.is_some();
            if complete {
                info.bootstrap_phase = None;
            }
            self.set_state_info(StateInfo::Listening(info));

            info!(
                target: LOG_TARGET,
                "[BN SM UPDATE] Updated Listening state. Removed bootstrap_phase: {had_bootstrap_phase}. Console should now show 'Listening'"
            );
        } else {
            debug!(
                target: LOG_TARGET,
                "[BN SM UPDATE] Not in Listening state ({}), bootstrap_complete flag updated but UI unchanged",
                self.info.short_desc()
            );
        }
    }

    /// Return a copy of the `interrupt_signal` for this node. This is a `ShutdownSignal` future that will be ready when
    /// the node will enter a `Shutdown` state.
    pub fn get_interrupt_signal(&self) -> ShutdownSignal {
        self.interrupt_signal.clone()
    }
}

/// Polls both the interrupt signal and the given future. If the given future `state_fut` is ready first it's value is
/// returned, otherwise if the interrupt signal is triggered, `StateEvent::UserQuit` is returned.
async fn select_next_state_event<F, I>(interrupt_signal: I, state_fut: F) -> StateEvent
where
    F: Future<Output = StateEvent>,
    I: Future<Output = ()>,
{
    futures::pin_mut!(state_fut);
    futures::pin_mut!(interrupt_signal);
    // If future A and B are both ready `future::select` will prefer A
    match future::select(interrupt_signal, state_fut).await {
        Either::Left(_) => StateEvent::UserQuit,
        Either::Right((state, _)) => state,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use primitive_types::U512;
    use tari_common_types::{chain_metadata::ChainMetadata, types::FixedHash};
    use tari_comms::{
        test_utils::mocks::create_connectivity_mock,
        types::{CommsPublicKey, CommsSecretKey},
    };
    use tari_crypto::keys::SecretKey as _;
    use tari_service_framework::reply_channel;
    use tari_shutdown::Shutdown;

    use super::*;
    use crate::{
        base_node::{
            chain_metadata_service::PeerChainMetadata,
            state_machine_service::states::{BlockSync, events_and_states::ListeningInfo},
            sync::{AttemptSyncResult, HeaderSyncStatus, SyncPeer},
        },
        chain_storage::BlockchainDatabase,
        test_helpers::{
            blockchain::{TempDatabase, create_main_chain, create_new_blockchain},
            create_consensus_rules,
            create_peer_manager,
        },
        validation::mocks::MockValidator,
    };

    fn build_test_state_machine(
        db: &BlockchainDatabase<TempDatabase>,
    ) -> (
        BaseNodeStateMachine<TempDatabase>,
        broadcast::Sender<Arc<ChainMetadataEvent>>,
        watch::Receiver<StatusInfo>,
    ) {
        let (connectivity, connectivity_mock) = create_connectivity_mock();
        connectivity_mock.spawn();
        let (metadata_tx, metadata_rx) = broadcast::channel(10);
        let (_dht_tx, dht_rx) = broadcast::channel(10);
        let (req_tx, _) = reply_channel::unbounded();
        let (block_tx, _) = reply_channel::unbounded();
        let (block_event_tx, _) = broadcast::channel(1);
        let (status_tx, status_rx) = watch::channel(StatusInfo::new());
        let (event_tx, _event_rx) = broadcast::channel(10);
        let shutdown = Shutdown::new();
        let sm = BaseNodeStateMachine::new(
            db.clone().into(),
            LocalNodeCommsInterface::new(req_tx, block_tx, block_event_tx),
            connectivity,
            metadata_rx,
            create_peer_manager(),
            dht_rx,
            BaseNodeStateMachineConfig::default(),
            SyncValidators::new(MockValidator::new(true), MockValidator::new(true)),
            status_tx,
            event_tx,
            RandomXFactory::default(),
            create_consensus_rules(),
            shutdown.to_signal(),
        );
        (sm, metadata_tx, status_rx)
    }

    fn make_pruned_peer(best_height: u64, pruned_height: u64, difficulty: u64) -> SyncPeer {
        let sk = CommsSecretKey::random(&mut rand::rng());
        let pk = CommsPublicKey::from_secret_key(&sk);
        let cm = ChainMetadata::new(
            best_height,
            FixedHash::zero(),
            best_height.saturating_sub(pruned_height),
            pruned_height,
            U512::from(difficulty),
            0,
        )
        .unwrap();
        SyncPeer::from(PeerChainMetadata::new(NodeId::from_key(&pk), cm, None))
    }

    #[tokio::test]
    async fn decide_next_sync_continue_does_not_bootstrap_unbootstrapped_node() {
        let peer_db = create_new_blockchain();
        let (_, chain) = create_main_chain(&peer_db, block_specs!(["1->GB"], ["2->1"]));
        let db = create_new_blockchain();
        let (mut sm, metadata_tx, status_rx) = build_test_state_machine(&db);
        assert!(!sm.is_bootstrapped());

        // Sync headers from a pruned peer whose blocks start above our genesis tip, so `HeaderSyncState` marks
        // `is_synced = true` while `DecideNextSync` finds no eligible block-sync peer and emits `Continue`.
        let local_meta = db.get_chain_metadata().unwrap();
        let server_identity = Arc::new(tari_comms::NodeIdentity::random(
            &mut rand::rng(),
            "/memory/0".parse().unwrap(),
            tari_comms::peer_manager::PeerFeatures::COMMUNICATION_NODE,
        ));
        let client_identity = tari_comms::NodeIdentity::random(
            &mut rand::rng(),
            "/memory/0".parse().unwrap(),
            tari_comms::peer_manager::PeerFeatures::COMMUNICATION_NODE,
        );
        let (req_tx, _) = reply_channel::unbounded();
        let (block_tx, _) = reply_channel::unbounded();
        let (block_event_tx, _) = broadcast::channel(1);
        let service = crate::base_node::sync::rpc::create_base_node_sync_rpc_service(
            peer_db.clone().into(),
            LocalNodeCommsInterface::new(req_tx, block_tx, block_event_tx),
            sm.config.blockchain_sync_config.rpc_block_batch_size,
        );
        let mut mock_server = tari_comms::protocol::rpc::mock::MockRpcServer::new(service, server_identity.clone());
        mock_server.serve();
        let conn = mock_server
            .create_connection(
                client_identity.to_peer(),
                tari_comms::protocol::ProtocolId::from_static(b"t/blksync/1"),
            )
            .await;
        let peer_meta = ChainMetadata::new(
            2,
            *chain.get("2").unwrap().hash(),
            1,
            1,
            chain.get("2").unwrap().accumulated_data().total_accumulated_difficulty,
            0,
        )
        .unwrap();
        let mut peer = SyncPeer::from(PeerChainMetadata::new(
            server_identity.node_id().clone(),
            peer_meta,
            None,
        ));
        peer.set_connection(conn);

        let mut header_sync = HeaderSyncState::new(vec![peer], local_meta);
        let header_event = header_sync.next_event(&mut sm).await;
        assert!(
            matches!(header_event, StateEvent::HeadersSynchronized(..)),
            "{header_event:?}"
        );
        assert!(header_sync.is_synced());
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 0);

        let mut state = sm.transition(BaseNodeState::HeaderSync(header_sync), header_event);
        let decide_event = sm.next_state_event(&mut state).await;
        assert_eq!(decide_event, StateEvent::Continue);

        let state = sm.transition(state, decide_event);
        let BaseNodeState::Listening(mut listening, network_silence) = state else {
            panic!("expected Listening state");
        };
        drop(metadata_tx);
        let quit_event = listening.next_event(&mut sm, network_silence).await;
        assert_eq!(quit_event, StateEvent::UserQuit);

        assert!(
            !sm.is_bootstrapped(),
            "node at block height 0 must not declare itself bootstrapped when DecideNextSync found no block-sync peers"
        );
        assert!(
            !status_rx.borrow().state_info.is_synced(),
            "status info must not report synced Listening when zero blocks were synced"
        );
    }

    #[tokio::test]
    async fn user_quit_during_post_header_sync_clears_disable_add_block_flag() {
        let db = create_new_blockchain();
        let (sm, _metadata_tx, _status_rx) = build_test_state_machine(&db);
        let peer = make_pruned_peer(10, 0, 100);
        let local_meta = db.get_chain_metadata().unwrap();
        let header_sync = HeaderSyncState::new(vec![peer.clone()], local_meta);
        let sync_result = AttemptSyncResult {
            headers_returned: 1,
            peer_fork_hash_index: 0,
            header_sync_status: HeaderSyncStatus::InSyncOrAhead,
        };

        let decide_state = sm.transition(
            BaseNodeState::HeaderSync(header_sync),
            StateEvent::HeadersSynchronized(peer, sync_result),
        );
        assert!(db.is_add_block_disabled());

        let shutdown_state = sm.transition(decide_state, StateEvent::UserQuit);
        assert!(matches!(shutdown_state, BaseNodeState::Shutdown(_)));
        assert!(
            !db.is_add_block_disabled(),
            "UserQuit must clear disable_add_block_flag on Shutdown"
        );
    }

    #[tokio::test]
    async fn sync_states_keep_state_info_updated_so_bootstrap_complete_does_not_restore_listening() {
        let db = create_new_blockchain();
        let (mut sm, _metadata_tx, status_rx) = build_test_state_machine(&db);

        // Node was previously in synced Listening state before falling behind into BlockSync.
        sm.set_state_info(StateInfo::Listening(ListeningInfo::new(true, 0, 5, false)));
        assert!(sm.is_bootstrapped());
        assert!(status_rx.borrow().state_info.is_synced());

        let mut block_sync = BlockSync::from(Vec::<SyncPeer>::new());
        let event = block_sync.next_event(&mut sm).await;
        assert_eq!(event, StateEvent::BlockSyncFailed);
        assert!(matches!(status_rx.borrow().state_info, StateInfo::SyncFailed(_)));

        // Completing primary DHT bootstrap outside Listening must not clobber StatusInfo back to stale Listening.
        sm.set_primary_bootstrap_complete(true);
        assert!(
            matches!(status_rx.borrow().state_info, StateInfo::SyncFailed(_)),
            "set_primary_bootstrap_complete clobbered SyncFailed with {:?}",
            status_rx.borrow().state_info
        );
    }
}
