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
use std::{ops::Deref, time::Duration};

use futures::FutureExt;
use log::*;
use tari_comms_dht::event::DhtEvent;
use tokio::{sync::broadcast, time::sleep};

use crate::{
    base_node::{
        chain_metadata_service::ChainMetadataEvent,
        state_machine_service::{
            BaseNodeStateMachine,
            states::{StateEvent, listening::Listening},
        },
    },
    chain_storage::BlockchainBackend,
};

const LOG_TARGET: &str = "c::bn::state_machine_service::states::starting_state";

// The data structure handling Base Node Startup
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Starting;

impl Starting {
    #[allow(clippy::too_many_lines)]
    pub async fn next_event<B: BlockchainBackend + 'static>(
        &mut self,
        shared: &mut BaseNodeStateMachine<B>,
    ) -> StateEvent {
        info!(target: LOG_TARGET, "Starting node.");
        // Check for DHT bootstrap completion first
        info!(target: LOG_TARGET, "[BN STARTING] Checking DHT bootstrap status before proceeding");
        let bootstrap_timeout = sleep(Duration::from_secs(120));
        tokio::pin!(bootstrap_timeout);
        let mut timeout = bootstrap_timeout.fuse();
        // Check for any recent DHT bootstrap events already buffered on `shared.dht_event_stream`
        let mut bootstrap_events_found = 0usize;
        let mut dht_stream_open = true;
        loop {
            if shared.is_primary_bootstrap_complete {
                info!(target: LOG_TARGET, "[BN STARTING] Primary bootstrap already complete - skipping DHT event processing");
                break;
            }
            tokio::select! {
                result = shared.dht_event_stream.recv() => {
                    match result {
                        Ok(event_arc) => {
                            bootstrap_events_found = bootstrap_events_found.saturating_add(1);
                            let event = event_arc.deref();
                            match event {
                                DhtEvent::BootstrapMethodDetermined(method) => {
                                    let method_str = format!("{method}");
                                    info!(target: LOG_TARGET, "[BN STARTING] Found DHT BootstrapMethodDetermined event: {method_str}");
                                    if method_str == "ExistingPeers" {
                                        info!(target: LOG_TARGET, "[BN STARTING] DHT bootstrap completed via ExistingPeers - marking primary bootstrap complete");
                                        shared.set_primary_bootstrap_complete(true);
                                        break;
                                    }
                                },
                                DhtEvent::PrimaryBootstrapComplete => {
                                    info!(target: LOG_TARGET, "[BN STARTING] Found DHT PrimaryBootstrapComplete event - marking primary bootstrap complete");
                                    shared.set_primary_bootstrap_complete(true);
                                    break;
                                },
                                _ => {},
                            }
                        },
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            warn!(target: LOG_TARGET, "[BN STARTING] DHT event stream lagged by {n} events during startup");
                            // Continue processing in case there are still events available
                        },
                        Err(broadcast::error::RecvError::Closed) => {
                            warn!(target: LOG_TARGET, "[BN STARTING] DHT event stream closed during startup check");
                            dht_stream_open = false;
                            break;
                        },
                    }
                }
                () = &mut timeout => {
                    warn!(target: LOG_TARGET, "[BN STARTING] Timeout while waiting for bootstrap events");
                    break;
                }
            }
        }

        info!(target: LOG_TARGET, "[BN STARTING] Processed {} DHT bootstrap events. Primary bootstrap complete: {}", bootstrap_events_found, shared.is_primary_bootstrap_complete);

        let mut network_silence_count = 0usize;
        loop {
            tokio::select! {
                metadata_result = shared.metadata_event_stream.recv() => {
                    match metadata_result.as_ref().map(|v| v.deref()) {
                        Ok(ChainMetadataEvent::NetworkSilence) => {
                            network_silence_count = network_silence_count.saturating_add(1);
                            debug!(target: LOG_TARGET, "NetworkSilence event received ({network_silence_count})");
                            if network_silence_count >= 3 {
                                return StateEvent::Initialized(true);
                            }
                        },
                        Ok(ChainMetadataEvent::PeerChainMetadataReceived(_)) => {
                            return StateEvent::Initialized(false);
                        },
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            debug!(target: LOG_TARGET, "Metadata event subscriber lagged by {n} item(s)");
                        },
                        Err(broadcast::error::RecvError::Closed) => {
                            debug!(target: LOG_TARGET, "Metadata event subscriber closed");
                            break;
                        },
                    }
                },
                dht_result = shared.dht_event_stream.recv(), if dht_stream_open => {
                    match dht_result {
                        Ok(event_arc) => {
                            let event = event_arc.deref();
                            match event {
                                DhtEvent::BootstrapMethodDetermined(method) => {
                                    let method_str = format!("{method}");
                                    info!(target: LOG_TARGET, "[BN STARTING] Received live DHT BootstrapMethodDetermined event: {method_str}");
                                    if method_str == "ExistingPeers" {
                                        info!(target: LOG_TARGET, "[BN STARTING] DHT bootstrap completed via ExistingPeers - marking primary bootstrap complete");
                                        shared.set_primary_bootstrap_complete(true);
                                    }
                                },
                                DhtEvent::PrimaryBootstrapComplete => {
                                    info!(target: LOG_TARGET, "[BN STARTING] Received live DHT PrimaryBootstrapComplete event - marking primary bootstrap complete");
                                    shared.set_primary_bootstrap_complete(true);
                                },
                                _ => {}
                            }
                        },
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            warn!(target: LOG_TARGET, "[BN STARTING] DHT event subscriber lagged by {n} item(s)");
                        },
                        Err(broadcast::error::RecvError::Closed) => {
                            debug!(target: LOG_TARGET, "DHT event subscriber closed");
                            dht_stream_open = false;
                        },
                    }
                }
            }
        }

        debug!(
            target: LOG_TARGET,
            "Event listener is complete because liveness metadata and timeout streams were closed"
        );
        StateEvent::UserQuit
    }
}

/// State management for Starting -> Listening. This state change occurs every time a node is restarted.
impl From<Starting> for Listening {
    fn from(_: Starting) -> Self {
        Default::default()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        pin::Pin,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        task::{Context, Poll},
    };

    use primitive_types::U512;
    use tari_common_types::{chain_metadata::ChainMetadata, types::FixedHash};
    use tari_comms::{
        peer_manager::NodeId,
        test_utils::mocks::create_connectivity_mock,
        types::{CommsPublicKey, CommsSecretKey},
    };
    use tari_crypto::keys::SecretKey as _;
    use tari_service_framework::reply_channel;
    use tari_shutdown::Shutdown;
    use tokio::sync::watch;

    use super::*;
    use crate::{
        base_node::{
            BaseNodeStateMachineConfig,
            LocalNodeCommsInterface,
            chain_metadata_service::PeerChainMetadata,
            state_machine_service::states::StatusInfo,
            sync::SyncValidators,
        },
        proof_of_work::randomx_factory::RandomXFactory,
        test_helpers::{blockchain::create_new_blockchain, create_consensus_rules, create_peer_manager},
        validation::mocks::MockValidator,
    };

    struct PollCounter<F> {
        inner: Pin<Box<F>>,
        polls: Arc<AtomicUsize>,
    }

    impl<F: std::future::Future> std::future::Future for PollCounter<F> {
        type Output = F::Output;

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            self.polls.fetch_add(1, Ordering::SeqCst);
            self.inner.as_mut().poll(cx)
        }
    }

    fn peer_metadata_event() -> Arc<ChainMetadataEvent> {
        let sk = CommsSecretKey::random(&mut rand::rng());
        let pk = CommsPublicKey::from_secret_key(&sk);
        let cm = ChainMetadata::new(1, FixedHash::zero(), 0, 0, U512::from(10), 0).unwrap();
        Arc::new(ChainMetadataEvent::PeerChainMetadataReceived(PeerChainMetadata::new(
            NodeId::from_key(&pk),
            cm,
            None,
        )))
    }

    #[tokio::test]
    async fn buffered_dht_bootstrap_event_before_starting_poll_completes_without_timeout() {
        let db = create_new_blockchain();
        let (connectivity, _mock) = create_connectivity_mock();
        let (metadata_tx, metadata_rx) = broadcast::channel(10);
        let (dht_tx, dht_rx) = broadcast::channel(10);
        let (req_tx, _) = reply_channel::unbounded();
        let (block_tx, _) = reply_channel::unbounded();
        let (block_event_tx, _) = broadcast::channel(1);
        let (status_tx, _status_rx) = watch::channel(StatusInfo::new());
        let (event_tx, _event_rx) = broadcast::channel(10);
        let shutdown = Shutdown::new();

        let mut sm = BaseNodeStateMachine::new(
            db.into(),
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

        // Emit PrimaryBootstrapComplete after subscription in `BaseNodeStateMachine::new` but before `Starting` polls.
        dht_tx.send(Arc::new(DhtEvent::PrimaryBootstrapComplete)).unwrap();
        metadata_tx.send(peer_metadata_event()).unwrap();

        let mut starting = Starting;
        let event = tokio::time::timeout(Duration::from_millis(500), starting.next_event(&mut sm))
            .await
            .expect("Starting::next_event discarded buffered PrimaryBootstrapComplete and stalled on 120s timeout");
        assert_eq!(event, StateEvent::Initialized(false));
        assert!(sm.is_primary_bootstrap_complete);
    }

    #[tokio::test]
    async fn closed_dht_event_stream_waits_for_metadata_without_spinning() {
        let db = create_new_blockchain();
        let (connectivity, _mock) = create_connectivity_mock();
        let (metadata_tx, metadata_rx) = broadcast::channel(10);
        let (dht_tx, dht_rx) = broadcast::channel(10);
        drop(dht_tx);
        let (req_tx, _) = reply_channel::unbounded();
        let (block_tx, _) = reply_channel::unbounded();
        let (block_event_tx, _) = broadcast::channel(1);
        let (status_tx, _status_rx) = watch::channel(StatusInfo::new());
        let (event_tx, _event_rx) = broadcast::channel(10);
        let shutdown = Shutdown::new();

        let mut sm = BaseNodeStateMachine::new(
            db.into(),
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

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _unused = metadata_tx.send(peer_metadata_event());
        });

        let polls = Arc::new(AtomicUsize::new(0));
        let mut starting = Starting;
        let fut = PollCounter {
            inner: Box::pin(starting.next_event(&mut sm)),
            polls: polls.clone(),
        };
        let event = tokio::time::timeout(Duration::from_secs(1), fut)
            .await
            .expect("Starting::next_event timed out");
        assert_eq!(event, StateEvent::Initialized(false));
        let total_polls = polls.load(Ordering::SeqCst);
        assert!(
            total_polls <= 5,
            "Starting::next_event busy-polled {total_polls} times after dht_event_stream closed"
        );
    }
}
