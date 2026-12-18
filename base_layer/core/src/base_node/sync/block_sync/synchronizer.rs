//  Copyright 2020, The Tari Project
//
//  Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
//  following conditions are met:
//
//  1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
//  disclaimer.
//
//  2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
//  following disclaimer in the documentation and/or other materials provided with the distribution.
//
//  3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
//  products derived from this software without specific prior written permission.
//
//  THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
//  INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
//  DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
//  SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//  SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
//  WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
//  USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use std::{
    collections::HashMap,
    convert::{TryFrom, TryInto},
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::StreamExt;
use log::*;
use primitive_types::U512;
use tari_common_types::types::HashOutput;
use tari_comms::{
    PeerConnection,
    RefKind,
    connection_manager::ConnectionManagerError,
    connectivity::{ConnectivityError, ConnectivityRequester},
    peer_manager::NodeId,
    protocol::rpc::{RpcClient, RpcError},
};
use tari_node_components::blocks::{Block, BlockValidationError, ChainBlock};
use tari_transaction_components::{BanPeriod, aggregated_body::AggregateBody};
use tari_utilities::hex::Hex;

use super::error::BlockSyncError;
use crate::{
    base_node::{
        BlockchainSyncConfig,
        sync::{
            SyncPeer,
            ban::{PeerBanManager, RECENT_OUTCOME_WINDOW, prune_recent_outcomes, record_recent_outcome},
            hooks::Hooks,
            rpc,
        },
    },
    chain_storage::{BlockchainBackend, async_db::AsyncBlockchainDb, body_matches_header},
    common::rolling_avg::RollingAverageTime,
    proto::base_node::SyncBlocksRequest,
    validation::{BlockBodyValidator, ValidationError},
};
const LOG_TARGET: &str = "c::bn::block_sync";

const MAX_LATENCY_INCREASES: usize = 5;

/// A peer whose attempts end this many times within the window without a block and without a ban is banned.
const MAX_ATTEMPTS_WITHOUT_BLOCK_PER_PEER: usize = 3;

pub struct BlockSynchronizer<'a, B> {
    config: BlockchainSyncConfig,
    db: AsyncBlockchainDb<B>,
    connectivity: ConnectivityRequester,
    sync_peers: &'a mut Vec<SyncPeer>,
    block_validator: Arc<dyn BlockBodyValidator<B>>,
    hooks: Hooks,
    peer_ban_manager: PeerBanManager,
    /// Time spent on each peer by the strong dial before its attempt
    predial_time: HashMap<NodeId, Duration>,
    /// Time the current attempt has spent waiting on the network, which is what its budget bounds
    attempt_network_time: Duration,
    received_valid_block: bool,
    /// Slow peers whose short ban is deferred while latency backoff retries remain active
    deferred_slow_peers: Vec<(NodeId, BlockSyncError)>,
    /// When block sync attempts with each peer ended without a block or a ban, kept across sync rounds
    attempts_without_block: &'a mut HashMap<NodeId, Vec<Instant>>,
    /// When each peer recently answered Busy, kept across sync rounds. Only orders peers.
    unavailable_peers: &'a mut HashMap<NodeId, Vec<Instant>>,
}

impl<'a, B: BlockchainBackend + 'static> BlockSynchronizer<'a, B> {
    pub fn new(
        config: BlockchainSyncConfig,
        db: AsyncBlockchainDb<B>,
        connectivity: ConnectivityRequester,
        sync_peers: &'a mut Vec<SyncPeer>,
        block_validator: Arc<dyn BlockBodyValidator<B>>,
        attempts_without_block: &'a mut HashMap<NodeId, Vec<Instant>>,
        unavailable_peers: &'a mut HashMap<NodeId, Vec<Instant>>,
    ) -> Self {
        let peer_ban_manager = PeerBanManager::new(config.clone(), connectivity.clone());
        Self {
            config,
            db,
            connectivity,
            sync_peers,
            block_validator,
            hooks: Default::default(),
            peer_ban_manager,
            predial_time: HashMap::new(),
            attempt_network_time: Duration::ZERO,
            received_valid_block: false,
            deferred_slow_peers: Vec::new(),
            attempts_without_block,
            unavailable_peers,
        }
    }

    pub fn on_starting<H>(&mut self, hook: H)
    where for<'r> H: FnOnce(&SyncPeer) + Send + Sync + 'static {
        self.hooks.add_on_starting_hook(hook);
    }

    pub fn on_progress<H>(&mut self, hook: H)
    where H: Fn(Arc<ChainBlock>, u64, &SyncPeer) + Send + Sync + 'static {
        self.hooks.add_on_progress_block_hook(hook);
    }

    pub fn on_complete<H>(&mut self, hook: H)
    where H: Fn(Arc<ChainBlock>, u64) + Send + Sync + 'static {
        self.hooks.add_on_complete_hook(hook);
    }

    pub async fn synchronize(&mut self) -> Result<(), BlockSyncError> {
        // A failed horizon sync can leave output state, and kernels with their block data, that the blocks from
        // genesis would be added on top of
        if self.db.get_chain_metadata().await?.best_block_height() == 0 {
            // A checkpoint is kept even when its tranches held no outputs, so it is cleared whatever the output state
            if self.db.fetch_horizon_sync_output_checkpoint().await?.is_some() {
                self.db
                    .write_transaction()
                    .clear_horizon_sync_output_checkpoint()
                    .commit()
                    .await?;
            }
            if !self.db.output_state_is_genesis().await? {
                warn!(target: LOG_TARGET, "Resetting output state left by horizon sync before syncing blocks from genesis");
                self.db.reset_output_state_to_genesis().await?;
            }
            self.db.delete_block_data_above_block_tip().await?;
        }

        // Sync peers typically arrive here with a connection attached by header_sync (which
        // downgrades it to Weak on exit). Upgrade each in place to Strong for the duration of
        // block sync, or dial Strong if no connection is attached. The Strong handle pins the
        // peer against background reapers; we'll downgrade back to Weak on exit so reuse by
        // later stages remains free while leaving the peer eligible for reaping again.
        for peer in self.sync_peers.iter_mut() {
            if let Some(conn) = peer.connection() &&
                !conn.is_connected()
            {
                peer.clear_connection();
            }
            if peer.ensure_strong_connection() {
                continue;
            }
            // Bounded: this upgrade is an optimisation, not a requirement — attempt_block_sync will
            // dial the peer itself if no connection is attached. Blocking here would park the state
            // machine before block sync has logged anything at all, which is exactly what a wedged
            // ConnectivityManager used to do to the chain tip.
            let dial_started = Instant::now();
            let dial_result = tokio::time::timeout(
                self.config.rpc_deadline,
                self.connectivity.dial_peer(peer.node_id().clone(), RefKind::Strong),
            )
            .await;
            self.predial_time.insert(peer.node_id().clone(), dial_started.elapsed());
            match dial_result {
                Ok(Ok(conn)) => peer.set_connection(conn),
                Ok(Err(e)) => debug!(
                    target: LOG_TARGET,
                    "Failed to dial sync peer {} as strong: {e}", peer.node_id()
                ),
                Err(_) => warn!(
                    target: LOG_TARGET,
                    "Timed out after {:.2?} dialing sync peer {} as strong",
                    self.config.rpc_deadline,
                    peer.node_id()
                ),
            }
        }

        let result = self.synchronize_inner().await;

        // Release the Strong pin on every remaining sync peer; the connection stays attached
        // (as Weak) so horizon_state_sync can upgrade it again without redialling.
        for peer in self.sync_peers.iter_mut() {
            peer.downgrade_connection();
        }

        result
    }

    async fn synchronize_inner(&mut self) -> Result<(), BlockSyncError> {
        let mut max_latency = self.config.initial_max_sync_latency;
        let mut sync_round = 0usize;
        let mut latency_increases_counter = 0usize;
        loop {
            match self.attempt_block_sync(max_latency).await {
                Ok(_) => return Ok(()),
                Err(err @ BlockSyncError::AllSyncPeersExceedLatency) => {
                    warn!(target: LOG_TARGET, "{err}");
                    latency_increases_counter = latency_increases_counter.saturating_add(1);
                    // Prohibit using a few slow sync peers only, rather get new sync peers assigned
                    if latency_increases_counter > MAX_LATENCY_INCREASES || self.sync_peers.len() < 2 {
                        self.ban_deferred_slow_peers().await;
                        return Err(err);
                    }
                    max_latency = max_latency.saturating_add(self.config.max_latency_increase);
                    warn!(
                        target: LOG_TARGET,
                        "Retrying block sync with increased max latency {:.2?} with {} sync peers",
                        max_latency,
                        self.sync_peers.len()
                    );
                },
                Err(err @ BlockSyncError::SyncRoundFailed) => {
                    sync_round = sync_round.saturating_add(1);
                    warn!(target: LOG_TARGET, "{err} ({sync_round})");
                },
                Err(err) => {
                    self.ban_deferred_slow_peers().await;
                    return Err(err);
                },
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn attempt_block_sync(&mut self, max_latency: Duration) -> Result<(), BlockSyncError> {
        let mut sync_peer_node_ids = self.sync_peers.iter().map(|p| p.node_id()).cloned().collect::<Vec<_>>();
        // Peers whose recent attempts ended without a block, or that recently answered Busy, go last
        prune_recent_outcomes(self.attempts_without_block);
        prune_recent_outcomes(self.unavailable_peers);
        sync_peer_node_ids.sort_by_key(|node_id| {
            self.attempts_without_block.contains_key(node_id) || self.unavailable_peers.contains_key(node_id)
        });
        info!(
            target: LOG_TARGET,
            "Attempting to sync blocks({} sync peers)",
            sync_peer_node_ids.len()
        );
        let mut latency_counter = 0usize;
        for node_id in sync_peer_node_ids {
            self.attempt_network_time = self.predial_time.remove(&node_id).unwrap_or_default();
            self.received_valid_block = false;
            let peer_index = self.get_sync_peer_index(&node_id).ok_or(BlockSyncError::PeerNotFound)?;
            let sync_peer = self.sync_peers.get(peer_index).expect("Already checked");
            self.hooks.call_on_starting_hook(sync_peer);
            // Prefer the connection that travelled with this SyncPeer from header_sync (Strong).
            // We hand the attempt code a Weak clone so dropping it has no effect on the strong
            // counter — the SyncPeer's Strong handle still pins the connection.
            let stored_conn = sync_peer
                .connection()
                .filter(|c| c.is_connected())
                .map(|c| c.clone_weak());
            let mut conn = match stored_conn {
                Some(c) => c,
                None => match within_budget(
                    &mut self.attempt_network_time,
                    attempt_budget(&self.config),
                    Self::connect_to_sync_peer(&self.connectivity, node_id.clone()),
                )
                .await
                {
                    Ok(Ok(val)) => val,
                    Ok(Err(e)) => {
                        warn!(
                            target: LOG_TARGET,
                            "Failed to connect to sync peer `{node_id}`: {e}"
                        );
                        if dial_failure_is_peer_caused(&e) {
                            self.end_attempt_without_block(&node_id).await;
                        }
                        self.remove_sync_peer(&node_id);
                        continue;
                    },
                    Err(err) => {
                        self.ban_sync_peer(&node_id, &err).await;
                        self.remove_sync_peer(&node_id);
                        continue;
                    },
                },
            };
            // Defensive: the connection may have been torn down by another subsystem between
            // dial_peer() returning and this point (e.g. DhtConnectivity pruning). Without this
            // check we would attempt an RPC negotiation on a dead channel.
            if !conn.is_connected() {
                warn!(
                    target: LOG_TARGET,
                    "Sync peer `{node_id}` was disconnected before RPC negotiation could begin"
                );
                self.remove_sync_peer(&node_id);
                continue;
            }
            let config = RpcClient::builder()
                .with_deadline(self.config.rpc_deadline)
                .with_deadline_grace_period(Duration::from_secs(5))
                // Block bodies are large, so let the client buffer more of them while they are validated. Each
                // streamed block may legitimately be up to MAX_BLOCK_BODY_BYTES (7 MiB), so the per-item size is
                // left at its default, the RPC frame size.
                .with_stream_buffer_size(20);
            // Bound RPC negotiation: without this the negotiation itself (as opposed to
            // individual RPC requests) has no timeout and can wedge the sync loop indefinitely.
            let mut client = match within_budget(
                &mut self.attempt_network_time,
                attempt_budget(&self.config),
                tokio::time::timeout(
                    self.config.rpc_deadline,
                    conn.connect_rpc_using_builder::<rpc::BaseNodeSyncRpcClient>(config),
                ),
            )
            .await
            {
                Ok(Ok(Ok(val))) => val,
                Ok(Ok(Err(e))) => {
                    warn!(
                        target: LOG_TARGET,
                        "Failed to obtain RPC connection from sync peer `{node_id}`: {e}"
                    );
                    if rpc_setup_failure_is_peer_caused(&e) {
                        self.end_attempt_without_block(&node_id).await;
                    }
                    self.remove_sync_peer(&node_id);
                    continue;
                },
                Ok(Err(_)) => {
                    warn!(
                        target: LOG_TARGET,
                        "Timed out establishing RPC connection with sync peer `{node_id}` after {:.2?}",
                        self.config.rpc_deadline,
                    );
                    self.end_attempt_without_block(&node_id).await;
                    self.remove_sync_peer(&node_id);
                    continue;
                },
                Err(err) => {
                    self.ban_sync_peer(&node_id, &err).await;
                    self.remove_sync_peer(&node_id);
                    continue;
                },
            };
            let latency = client
                .get_last_request_latency()
                .expect("unreachable panic: last request latency must be set after connect");
            self.sync_peers
                .get_mut(peer_index)
                .expect("Already checked")
                .set_latency(latency);
            let sync_peer = self.sync_peers.get(peer_index).expect("Already checked").clone();
            let claimed_difficulty = sync_peer.claimed_chain_metadata().accumulated_difficulty();
            info!(
                target: LOG_TARGET,
                "Attempting to synchronize blocks with `{node_id}` latency: {latency:.2?}"
            );
            match self.synchronize_blocks(sync_peer, client, max_latency).await {
                Ok(_) => {
                    // Only a peer that itself stores blocks and completes the sync at the raised latency limit avoids
                    // its deferred short ban; an early `Ok` when blocks were already synchronized does not excuse it.
                    if self.received_valid_block {
                        self.deferred_slow_peers.retain(|(id, _)| *id != node_id);
                    }
                    self.ban_deferred_slow_peers().await;
                    self.attempts_without_block.remove(&node_id);
                    self.unavailable_peers.remove(&node_id);
                    return Ok(());
                },
                Err(err @ BlockSyncError::MaxLatencyExceeded { .. }) => {
                    warn!(target: LOG_TARGET, "{err}");
                    if self.received_valid_block {
                        self.attempts_without_block.remove(&node_id);
                    }
                    latency_counter = latency_counter.saturating_add(1);
                    if !self.deferred_slow_peers.iter().any(|(id, _)| *id == node_id) {
                        self.deferred_slow_peers.push((node_id, err));
                    }
                },
                Err(err) => {
                    self.ban_sync_peer(&node_id, &err).await;
                    if err.is_peer_busy() {
                        record_recent_outcome(self.unavailable_peers, &node_id);
                    }
                    if self.received_valid_block {
                        self.attempts_without_block.remove(&node_id);
                    } else if self.sync_failure_is_peer_caused(&err, claimed_difficulty).await? {
                        self.end_attempt_without_block(&node_id).await;
                    } else {
                        // Banned already, or a failure on our side or one the peer may not have caused
                    }
                    self.remove_sync_peer(&node_id);
                },
            }
        }

        if self.sync_peers.is_empty() {
            Err(BlockSyncError::NoMoreSyncPeers("Block sync failed".to_string()))
        } else if latency_counter >= self.sync_peers.len() {
            Err(BlockSyncError::AllSyncPeersExceedLatency)
        } else {
            Err(BlockSyncError::SyncRoundFailed)
        }
    }

    async fn ban_deferred_slow_peers(&mut self) {
        let deferred = std::mem::take(&mut self.deferred_slow_peers);
        for (node_id, err) in deferred {
            self.ban_sync_peer(&node_id, &err).await;
            self.remove_sync_peer(&node_id);
        }
    }

    async fn ban_sync_peer(&mut self, node_id: &NodeId, err: &BlockSyncError) {
        warn!(target: LOG_TARGET, "{err}");
        if let Some(reason) = err.get_ban_reason() {
            self.deferred_slow_peers.retain(|(id, _)| id != node_id);
            let duration = match reason.ban_duration {
                BanPeriod::Short => self.config.short_ban_period,
                BanPeriod::Long => self.config.ban_period,
            };
            self.peer_ban_manager
                .ban_peer_if_required(node_id, reason.reason, duration)
                .await;
        }
    }

    /// Records that the attempt with the peer ended without a block and without a ban, and bans the peer once it has
    /// done this too often.
    async fn end_attempt_without_block(&mut self, node_id: &NodeId) {
        let count = record_recent_outcome(self.attempts_without_block, node_id);
        if count < MAX_ATTEMPTS_WITHOUT_BLOCK_PER_PEER {
            return;
        }
        warn!(
            target: LOG_TARGET,
            "Block sync attempts with peer `{node_id}` ended {count} times in {RECENT_OUTCOME_WINDOW:.0?} without a \
             block. Peer will be banned."
        );
        self.ban_sync_peer(node_id, &BlockSyncError::RepeatedAttemptsWithoutBlock { count })
            .await;
    }

    /// Whether a block sync failure that is not banned was the peer's doing: it claimed a chain that covers our header
    /// tip, but does not have the blocks to it.
    async fn sync_failure_is_peer_caused(
        &self,
        err: &BlockSyncError,
        claimed_difficulty: U512,
    ) -> Result<bool, BlockSyncError> {
        match err {
            BlockSyncError::PeerDoesNotHaveHeaderTipBlocks(_) => {
                let header_tip = self.db.fetch_last_chain_header().await?;
                Ok(claimed_difficulty >= header_tip.accumulated_data().total_accumulated_difficulty)
            },
            _ => Ok(false),
        }
    }

    async fn connect_to_sync_peer(
        connectivity: &ConnectivityRequester,
        peer: NodeId,
    ) -> Result<PeerConnection, BlockSyncError> {
        // `synchronize()` already holds a Strong reference to every sync peer for the duration
        // of this sync, so the per-attempt dial here can be Weak — the strong handle in the
        // outer guard list keeps the connection pinned.
        let connection = connectivity.dial_peer(peer, RefKind::Weak).await?;
        Ok(connection)
    }

    #[allow(clippy::too_many_lines)]
    async fn synchronize_blocks(
        &mut self,
        mut sync_peer: SyncPeer,
        mut client: rpc::BaseNodeSyncRpcClient,
        max_latency: Duration,
    ) -> Result<(), BlockSyncError> {
        info!(target: LOG_TARGET, "Starting block sync from peer {}", sync_peer.node_id());

        let tip_header = self.db.fetch_last_chain_header().await?;
        let local_metadata = self.db.get_chain_metadata().await?;

        if tip_header.height() <= local_metadata.best_block_height() {
            debug!(
                target: LOG_TARGET,
                "Blocks already synchronized to height {}.", tip_header.height()
            );
            return Ok(());
        }

        let tip_hash = *tip_header.hash();
        let tip_height = tip_header.height();
        let tip_difficulty = tip_header.accumulated_data().total_accumulated_difficulty;
        let best_height = local_metadata.best_block_height();
        let chain_header = self.db.fetch_chain_header(best_height).await?;

        let best_full_block_hash = chain_header.accumulated_data().hash;
        debug!(
            target: LOG_TARGET,
            "Starting block sync from peer `{}`. Current best block is #{} `{}`. Syncing to #{} ({}).",
            sync_peer,
            best_height,
            best_full_block_hash.to_hex(),
            tip_height,
            tip_hash.to_hex()
        );
        let request = SyncBlocksRequest {
            start_hash: best_full_block_hash.to_vec(),
            // To the tip!
            end_hash: tip_hash.to_vec(),
        };

        let budget = attempt_budget(&self.config);
        let mut block_stream =
            match within_budget(&mut self.attempt_network_time, budget, client.sync_blocks(request)).await? {
                Ok(stream) => stream,
                Err(err) => return Err(self.not_found_before_first_block(err, &sync_peer, &tip_hash)),
            };
        let mut prev_hash = best_full_block_hash;
        let mut current_block = None;
        let mut last_sync_timer = Instant::now();
        let mut avg_latency = RollingAverageTime::new(20);
        let mut received_block = false;
        loop {
            let next = if self.received_valid_block {
                block_stream.next().await
            } else {
                within_budget(&mut self.attempt_network_time, budget, block_stream.next()).await?
            };
            let Some(block_result) = next else {
                break;
            };
            let latency = last_sync_timer.elapsed();
            avg_latency.add_sample(latency);
            let block_body_response = match block_result {
                Ok(response) => response,
                Err(err) if !received_block => {
                    return Err(self.not_found_before_first_block(err, &sync_peer, &tip_hash));
                },
                Err(err) => return Err(err.into()),
            };
            received_block = true;

            let header = self
                .db
                .fetch_chain_header_by_block_hash(block_body_response.hash.clone().try_into()?)
                .await?
                .ok_or_else(|| {
                    BlockSyncError::UnknownHeaderHash(format!(
                        "Peer sent hash ({}) for block header we do not have",
                        block_body_response.hash.to_hex()
                    ))
                })?;

            let current_height = header.height();
            let header_hash = *header.hash();
            let timestamp = header.timestamp();

            if header.header().prev_hash != prev_hash {
                return Err(BlockSyncError::BlockWithoutParent {
                    expected: prev_hash.to_hex(),
                    got: header.header().prev_hash.to_hex(),
                });
            }

            prev_hash = header_hash;

            let body = block_body_response
                .body
                .map(AggregateBody::try_from)
                .ok_or_else(|| BlockSyncError::InvalidBlockBody("Peer sent empty block".to_string()))?
                .map_err(|e| BlockSyncError::InvalidBlockBody(e.to_string()))?;

            debug!(
                target: LOG_TARGET,
                "Validating block body #{} (PoW = {}, {}, latency: {:.2?})",
                current_height,
                header.header().pow_algo(),
                body.to_counts_string(),
                latency
            );

            let timer = Instant::now();
            let (header, header_accum_data) = header.into_parts();
            let block = Block::new(header, body);

            // Validate the block body. The validator consumes the block, hydrates its (compact) inputs and returns the
            // fully-hydrated block, so we use its return value rather than `block` below.
            let db = self.db.inner().clone();
            let validator = self.block_validator.clone();
            let res = {
                let txn = db.db_read_access()?;
                // The peer chooses the body it sends for our header. Check first that it is the body the header
                // commits to: if it is not, only the peer is at fault, and the header must not be marked as bad.
                if !body_matches_header(&*txn, &block)? {
                    return Err(ValidationError::BlockError(BlockValidationError::MismatchedMmrRoots {
                        kind: "block body",
                    })
                    .into());
                }
                validator.validate_body(&*txn, block)
            };

            let block = match res {
                Ok(block) => block,
                // A hydration failure depends on our database as well as the block, so it is not memoised either
                Err(err @ ValidationError::BadBlockFound { .. }) |
                Err(err @ ValidationError::FatalStorageError(_)) |
                Err(err @ ValidationError::StoredDataError(_)) |
                Err(err @ ValidationError::UnknownInput) |
                Err(err @ ValidationError::UnknownInputs(_)) => {
                    return Err(err.into());
                },
                Err(err) => {
                    // Add to bad blocks, and drop the headers built on it
                    if let Err(err) = self
                        .db
                        .insert_bad_body(header_hash, current_height, err.to_string())
                        .await
                    {
                        error!(target: LOG_TARGET, "Failed to insert bad block: {err}");
                    }
                    return Err(err.into());
                },
            };

            let block = ChainBlock::try_construct(Arc::new(block), header_accum_data)
                .map(Arc::new)
                .ok_or(BlockSyncError::FailedToConstructChainBlock)?;

            debug!(
                target: LOG_TARGET,
                "Validated in {:.0?}. Storing block body #{} (PoW = {}, {})",
                timer.elapsed(),
                block.header().height,
                block.header().pow_algo(),
                block.block().body.to_counts_string(),
            );
            trace!(
                target: LOG_TARGET,
                "{block}"
            );

            self.db
                .write_transaction()
                .delete_orphan(header_hash)
                .insert_tip_block_body(block.clone())
                .set_best_block(
                    block.height(),
                    header_hash,
                    block.accumulated_data().total_accumulated_difficulty,
                    block.header().prev_hash,
                    timestamp,
                )
                .commit()
                .await?;
            self.received_valid_block = true;

            // Average time between receiving blocks from the peer - used to detect a slow sync peer
            let last_avg_latency = avg_latency.calculate_average_with_min_samples(5);
            if let Some(latency) = last_avg_latency {
                sync_peer.set_latency(latency);
            }
            // Includes time to add block to database, used to show blocks/s on status line
            sync_peer.add_sample(last_sync_timer.elapsed());
            self.hooks
                .call_on_progress_block_hooks(block.clone(), tip_height, &sync_peer);

            if let Some(avg_latency) = last_avg_latency &&
                avg_latency > max_latency
            {
                return Err(BlockSyncError::MaxLatencyExceeded {
                    peer: sync_peer.node_id().clone(),
                    latency: avg_latency,
                    max_latency,
                });
            }

            current_block = Some(block);
            last_sync_timer = Instant::now();
        }
        debug!(
            "Sync peer claim at start  - height: {}, accumulated difficulty: {}",
            sync_peer.claimed_chain_metadata().best_block_height(),
            sync_peer.claimed_chain_metadata().accumulated_difficulty(),
        );
        debug!(
            "Our best header at start  - height: {}, accumulated difficulty: {}",
            best_height,
            chain_header.accumulated_data().total_accumulated_difficulty,
        );
        let metadata_after_sync = self.db.get_chain_metadata().await?;
        debug!(
            "Our best block after sync - height: {}, accumulated difficulty: {}",
            metadata_after_sync.best_block_height(),
            metadata_after_sync.accumulated_difficulty(),
        );

        // We asked for blocks up to our header tip, so a stream that ends cleanly below it was cut short by the peer
        if metadata_after_sync.accumulated_difficulty() < tip_difficulty {
            return Err(BlockSyncError::PeerDidNotSupplyAllRequestedBlocks(format!(
                "Requested tip - height: {}, accumulated difficulty: {}. Our status after block sync - height: {}, \
                 accumulated difficulty: {}",
                tip_height,
                tip_difficulty,
                metadata_after_sync.best_block_height(),
                metadata_after_sync.accumulated_difficulty(),
            )));
        }

        if let Some(block) = current_block {
            self.hooks.call_on_complete_hooks(block, best_height);
        }

        debug!(target: LOG_TARGET, "Completed block sync with peer `{sync_peer}`");

        Ok(())
    }

    /// A peer that answers NotFound before sending any block is only to blame (and banned) if it claimed our header
    /// tip as its best block; otherwise it may just not have that chain.
    fn not_found_before_first_block(
        &self,
        err: RpcError,
        sync_peer: &SyncPeer,
        tip_hash: &HashOutput,
    ) -> BlockSyncError {
        let is_not_found = matches!(&err, RpcError::RequestFailed(status) if status.as_status_code().is_not_found());
        if !is_not_found {
            return err.into();
        }
        if sync_peer.claimed_chain_metadata().best_block_hash() == tip_hash {
            return err.into();
        }
        BlockSyncError::PeerDoesNotHaveHeaderTipBlocks(err)
    }

    // Sync peers are also removed from the list of sync peers if the ban duration is longer than the short ban period.
    fn remove_sync_peer(&mut self, node_id: &NodeId) {
        if let Some(pos) = self.sync_peers.iter().position(|p| p.node_id() == node_id) {
            self.sync_peers.remove(pos);
        }
    }

    // Helper function to get the index to the node_id inside of the vec of peers
    fn get_sync_peer_index(&mut self, node_id: &NodeId) -> Option<usize> {
        self.sync_peers.iter().position(|p| p.node_id() == node_id)
    }
}

/// How long each peer may keep us waiting before its first valid block
fn attempt_budget(config: &BlockchainSyncConfig) -> Duration {
    config.rpc_deadline.saturating_mul(2)
}

/// Waits on a network call before the peer's first valid block within what is left of the attempt's `budget`, adding
/// the wait to `spent`. Only these network waits count against a peer, never local database work.
async fn within_budget<F: Future>(spent: &mut Duration, budget: Duration, fut: F) -> Result<F::Output, BlockSyncError> {
    let remaining = budget.saturating_sub(*spent);
    let started = Instant::now();
    let result = tokio::time::timeout(remaining, fut).await;
    *spent = spent.saturating_add(started.elapsed());
    result.map_err(|_| BlockSyncError::NoValidBlockWithinBudget { budget })
}

/// Whether a failed dial was the peer's doing, rather than ours (for example our own ban or a cancelled dial)
pub(super) fn dial_failure_is_peer_caused(err: &BlockSyncError) -> bool {
    matches!(
        err,
        BlockSyncError::ConnectivityError(ConnectivityError::ConnectionFailed(
            ConnectionManagerError::DialConnectFailedAllAddresses |
                ConnectionManagerError::ConnectFailedMaximumAttemptsReached |
                ConnectionManagerError::DialTimeout { .. } |
                ConnectionManagerError::NoiseHandshakeError(_) |
                ConnectionManagerError::DialedPublicKeyMismatch { .. } |
                ConnectionManagerError::IdentityProtocolError(_)
        ))
    )
}

/// Whether a failed RPC setup was the peer's doing. A peer that is busy, or a refusal on our side, is not.
pub(super) fn rpc_setup_failure_is_peer_caused(err: &RpcError) -> bool {
    err.is_caused_by_server() && !err.is_handshake_unavailable()
}
