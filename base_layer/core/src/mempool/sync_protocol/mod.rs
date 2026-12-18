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

//! # Mempool Sync Protocol
//!
//! The protocol handler for the mempool is responsible for the initial sync of transactions from peers.
//! In order to prevent duplicate transactions being received from multiple peers, syncing occurs one peer at a time.
//! This node will initiate this protocol up to a configurable (`MempoolSyncConfig::num_initial_sync_peers`) number
//! of times. After that, it will only respond to sync requests from remote peers.
//!
//! ## Protocol Flow
//!
//! Alice initiates (initiator) the connection to Bob (responder).
//! As the initiator, Alice MUST send a transaction inventory
//! Bob SHOULD respond with any transactions known to him, excluding the transactions in the inventory
//! Bob MUST send a complete message (An empty `TransactionItem` or 1 byte in protobuf)
//! Bob MUST send indexes of inventory items that are not known to him
//! Alice SHOULD return the Transactions relating to those indexes
//! Alice SHOULD close the stream immediately after sending
//!
//!
//! ```text
//!  +-------+                    +-----+
//!  | Alice |                    | Bob |
//!  +-------+                    +-----+
//!  |                                |
//!  | Txn Inventory                  |
//!  |------------------------------->|
//!  |                                |
//!  |      TransactionItem(tx_b1)    |
//!  |<-------------------------------|
//!  |             ...streaming...    |
//!  |      TransactionItem(empty)    |
//!  |<-------------------------------|
//!  |  Inventory missing txn indexes |
//!  |<-------------------------------|
//!  |                                |
//!  | TransactionItem(tx_a1)         |
//!  |------------------------------->|
//!  |             ...streaming...    |
//!  | TransactionItem(empty)         |
//!  |------------------------------->|
//!  |                                |
//!  |             END                |
//! ```

use std::{
    collections::{HashMap, HashSet},
    convert::TryFrom,
    iter,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use error::MempoolProtocolError;
use futures::{SinkExt, Stream, StreamExt, stream};
pub use initializer::MempoolSyncInitializer;
use log::*;
use tari_comms::{
    Bytes,
    BytesMut,
    PeerConnection,
    connectivity::{ConnectivityEvent, ConnectivityRequester, ConnectivitySelection},
    decode_budget::{DecodeBudget, check_decode_budget},
    framing,
    framing::CanonicalFraming,
    message::MessageExt,
    peer_manager::{NodeId, PeerFeatures},
    protocol::{ProtocolEvent, ProtocolNotification, ProtocolNotificationRx},
};
use tari_shutdown::ShutdownSignal;
use tari_transaction_components::transaction_components::Transaction;
use tari_utilities::{ByteArray, hex::Hex};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::Semaphore,
    task::JoinSet,
    time,
};

#[cfg(feature = "metrics")]
use crate::mempool::metrics;
use crate::{
    base_node::comms_interface::{BlockEvent, BlockEventReceiver},
    chain_storage::BlockAddResult,
    common::inbound_backpressure::PendingByPeer,
    mempool::{
        Charge,
        Mempool,
        MempoolServiceConfig,
        failure_budget::FAILURE_BUDGET_BAN_REASON,
        proto,
        service::PeerBanPeriods,
        sync_status::LocalSyncStatus,
        unconfirmed_pool::MAX_BLOCK_TEMPLATE_BODY_BYTES,
    },
    proto as shared_proto,
};

#[cfg(test)]
mod test;

mod error;
mod initializer;

/// Large enough to carry any transaction the mempool admits: the extra 1 MiB covers the protobuf overhead on top of the
/// borsh-measured body (about 3% observed).
const MAX_FRAME_SIZE: usize = MAX_BLOCK_TEMPLATE_BODY_BYTES + 1024 * 1024;

/// Size of a transaction inventory item: a kernel excess signature scalar.
const INVENTORY_ITEM_SIZE: usize = 32;

/// The decode budget for the `InventoryIndexes` reply. Its only list is a repeated `uint32`, which the budget charges
/// by byte length when packed and one item per element when unpacked.
///
/// The general [`shared_proto::MESSAGE_MAX_DECODE_ITEMS`] (262,144) is too tight for it: the largest inventory a 3 MiB
/// frame can carry is ~92.5k items (34 wire bytes each), and the packed list of all their indexes is ~261k bytes. And
/// the item budget adds little here: a list of `u32`s decodes into at most 4 bytes per element, never more than ~4x its
/// wire size, with no per-element allocation. This cap leaves 3x headroom over that list while still rejecting a full
/// [`MAX_FRAME_SIZE`] frame of unpacked indexes (~3.1M elements at 2 bytes each).
///
/// Inventory size does not depend on transaction size, so this is not derived from [`MAX_FRAME_SIZE`]: the frame was
/// raised to carry large transactions, which must not raise this cap. Even the largest inventory a full frame can carry
/// (~185k items) has a packed index list (~539k bytes) under it.
const INVENTORY_INDEXES_MAX_DECODE_ITEMS: usize = (3 * 1024 * 1024) / 4;

/// Deadline for a single control message — the transaction inventory and the list of requested
/// indexes. Both are one bounded frame, so a short deadline is safe.
const MESSAGE_TIMEOUT: Duration = Duration::from_secs(10);

/// Deadline for delivering one frame of the transaction stream, and for closing the substream.
///
/// The clock restarts for every frame, so this bounds how long any single transaction may take to
/// arrive. Note it is not an idle-gap bound: the deadline covers complete delivery of the frame,
/// not merely the wait for its first byte. A frame here carries an entire transaction and may be up
/// to [`MAX_FRAME_SIZE`] (6 MiB); at the ~50 KiB/s a Tor circuit can sustain, delivering one takes
/// ~123s, so this is set at roughly double that rather than at the edge of it.
///
/// Because it restarts per frame it cannot bound the exchange as a whole — a peer trickling one
/// frame just inside the deadline would hold the substream open forever. [`PROTOCOL_TIMEOUT`] and
/// the item cap in `read_and_insert_transactions_until_complete` are what bound that.
const STREAM_ITEM_TIMEOUT: Duration = Duration::from_secs(240);

/// Deadline for one peer's entire mempool sync exchange.
///
/// This is the bound that actually caps how long a peer can hold the initiator permit. Initiators
/// are serialised behind a single permit, so without an aggregate deadline one slow or malicious
/// peer wedges mempool sync for the whole node no matter how tight the per-frame deadline is. A
/// sync that cannot finish inside this is not useful for initial-sync purposes; it is abandoned and
/// retried against another peer.
const PROTOCOL_TIMEOUT: Duration = Duration::from_secs(300);

/// How long to wait, on shutdown, for aborted peer protocol tasks to actually finish.
///
/// Aborting is not enough on its own: `JoinSet::drop` requests cancellation without waiting, so the
/// `Mempool` clones those tasks hold — and through them the blockchain database and its LMDB file
/// lock — could still be alive after this service has returned.
const TASK_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
const LOG_TARGET: &str = "c::mempool::sync_protocol";

/// Responder exchanges one peer may run with us at once. An honest peer initiates one at a time.
const MAX_INBOUND_SYNCS_PER_PEER: usize = 1;
/// A backstop on responder exchanges from all peers together.
const MAX_INBOUND_SYNCS_TOTAL: usize = 16;

/// Frames a peer may stream to us in one transaction stream once we have received our own
/// `initial_sync_max_transactions` and are discarding the rest undecoded.
const MAX_STREAM_FRAMES: usize = shared_proto::MESSAGE_MAX_DECODE_ITEMS;

/// Report the outcome of a bounded `close()`. Closing is always best effort — the exchange is over
/// either way — but the reason is worth keeping, including the inner IO error.
fn log_close_outcome(result: Result<Result<(), std::io::Error>, time::error::Elapsed>) {
    match result {
        Err(_elapsed) => debug!(target: LOG_TARGET, "Timed out closing stream"),
        Ok(Err(err)) => debug!(target: LOG_TARGET, "IO error when closing stream: {err}"),
        Ok(Ok(())) => {},
    }
}

/// Decode a frame received from the peer, first checking that it carries at most `max_items` embedded message
/// instances (see `tari_comms::decode_budget`). A frame is up to [`MAX_FRAME_SIZE`]; without the check, one frame of
/// empty transaction inputs decodes into ~3.1M inputs (~730 MB). Every repeated element, including each `bytes` item
/// of the inventory, is charged, so the budget also bounds an inventory of empty items. An over-budget frame is
/// reported as [`MempoolProtocolError::DecodeFailed`], exactly like any other undecodable frame.
fn decode_frame<T>(frame: BytesMut, max_items: usize, peer: &NodeId) -> Result<T, MempoolProtocolError>
where T: prost::Message + Default + DecodeBudget {
    let to_error = |source| MempoolProtocolError::DecodeFailed {
        source,
        peer: peer.clone(),
    };
    check_decode_budget::<T>(&frame, max_items).map_err(|err| {
        to_error(prost::DecodeError::new(format!(
            "message exceeds the decode budget ({} embedded items, at most {} allowed)",
            err.items, err.max
        )))
    })?;
    T::decode(&mut frame.freeze()).map_err(to_error)
}

pub static MEMPOOL_SYNC_PROTOCOL: Bytes = Bytes::from_static(b"t/mempool-sync/1");

pub struct MempoolSyncProtocol<TSubstream> {
    config: MempoolServiceConfig,
    protocol_notifier: ProtocolNotificationRx<TSubstream>,
    mempool: Mempool,
    num_synched: Arc<AtomicUsize>,
    permits: Arc<Semaphore>,
    inbound_syncs: PendingByPeer,
    connectivity: ConnectivityRequester,
    ban_periods: PeerBanPeriods,
    block_event_stream: BlockEventReceiver,
    shutdown_signal: ShutdownSignal,
    sync_status: LocalSyncStatus,
    /// Owns every spawned peer protocol task. Each one holds a `Mempool` clone, so they must die
    /// with this protocol: dropping the set aborts them and releases those clones. Detaching them
    /// (a bare `task::spawn`) left them alive after the node had shut down, pinning the mempool's
    /// validator and through it the blockchain database and its LMDB file lock.
    tasks: JoinSet<()>,
}

impl<TSubstream> MempoolSyncProtocol<TSubstream>
where TSubstream: AsyncRead + AsyncWrite + Unpin + Send + Sync + 'static
{
    pub fn new(
        config: MempoolServiceConfig,
        protocol_notifier: ProtocolNotificationRx<TSubstream>,
        mempool: Mempool,
        connectivity: ConnectivityRequester,
        ban_periods: PeerBanPeriods,
        block_event_stream: BlockEventReceiver,
        shutdown_signal: ShutdownSignal,
    ) -> Self {
        Self {
            config,
            protocol_notifier,
            mempool,
            num_synched: Arc::new(AtomicUsize::new(0)),
            permits: Arc::new(Semaphore::new(1)),
            inbound_syncs: PendingByPeer::new(
                MAX_INBOUND_SYNCS_PER_PEER,
                MAX_INBOUND_SYNCS_TOTAL,
                "mempool sync",
                LOG_TARGET,
            ),
            connectivity,
            ban_periods,
            block_event_stream,
            shutdown_signal,
            sync_status: LocalSyncStatus::default(),
            tasks: JoinSet::new(),
        }
    }

    /// While the local node is not synced, peers are not charged for the transactions they send
    pub(crate) fn with_sync_status(mut self, sync_status: LocalSyncStatus) -> Self {
        self.sync_status = sync_status;
        self
    }

    pub async fn run(mut self) {
        info!(target: LOG_TARGET, "Mempool protocol handler has started");

        let mut connectivity_events = self.connectivity.get_event_subscription();

        // Trigger initial mempool sync with already-connected peers. When the mempool sync
        // protocol starts, the node has already completed chain sync, so PeerConnected and
        // BlockSyncComplete events have already been emitted and cannot be received by this
        // protocol's event loop. Proactively request existing connections here.
        if !self.is_synched() {
            match self
                .connectivity
                .select_connections(ConnectivitySelection::random_nodes(
                    self.config.initial_sync_num_peers,
                    vec![],
                ))
                .await
            {
                Ok(connections) => {
                    for connection in connections {
                        self.spawn_initiator_protocol(connection).await;
                    }
                },
                Err(e) => {
                    debug!(target: LOG_TARGET, "Mempool startup sync: could not get peers: {e}");
                },
            }
        }

        loop {
            tokio::select! {
                Ok(block_event) = self.block_event_stream.recv() => {
                    self.handle_block_event(&block_event).await;
                },
                Ok(event) = connectivity_events.recv() => {
                    self.handle_connectivity_event(event).await;
                },

                Some(notif) = self.protocol_notifier.recv() => {
                    self.handle_protocol_notification(notif);
                },

                // Reap finished peer protocols so the set does not grow for the life of the node.
                Some(result) = self.tasks.join_next(), if !self.tasks.is_empty() => {
                    if let Err(err) = result
                        && !err.is_cancelled()
                    {
                        warn!(target: LOG_TARGET, "Mempool peer protocol task terminated abnormally: {err}");
                    }
                },

                _ = &mut self.shutdown_signal => {
                    info!(
                        target: LOG_TARGET,
                        "Mempool protocol handler is shutting down, aborting {} peer protocol task(s)",
                        self.tasks.len()
                    );
                    break;
                }
            }
        }

        // Abort *and* wait. `JoinSet::drop` only requests cancellation, so returning here without
        // joining would leave the aborted tasks — and the `Mempool` clones they hold, and through
        // those the blockchain database and its LMDB file lock — alive for an unbounded moment
        // after this service has reported itself shut down. Deterministic release is the whole
        // point, so the wait is bounded rather than best effort.
        //
        // One residual remains and cannot be closed from here: `Mempool` operations run inside
        // `spawn_blocking`, and aborting the async task detaches the blocking closure, which holds
        // its own handle on the mempool storage until it returns. Those closures are short
        // in-memory operations under the storage lock, so the window is brief, but it is not zero.
        if time::timeout(TASK_SHUTDOWN_TIMEOUT, self.tasks.shutdown())
            .await
            .is_err()
        {
            warn!(
                target: LOG_TARGET,
                "Peer protocol tasks did not finish within {TASK_SHUTDOWN_TIMEOUT:?} of being aborted"
            );
        }
    }

    async fn handle_connectivity_event(&mut self, event: ConnectivityEvent) {
        match event {
            // If this node is connecting to a peer
            ConnectivityEvent::PeerConnected(conn) if conn.direction().is_outbound() => {
                // This protocol is only spoken between base nodes
                if !conn.peer_features().contains(PeerFeatures::COMMUNICATION_NODE) {
                    return;
                }

                if !self.is_synched() {
                    self.spawn_initiator_protocol(*conn.clone()).await;
                }
            },
            _ => {},
        }
    }

    async fn handle_block_event(&mut self, block_event: &BlockEvent) {
        use BlockEvent::{BlockSyncComplete, ValidBlockAdded};
        match block_event {
            ValidBlockAdded(_, BlockAddResult::ChainReorg { added, removed: _ }) => {
                if added.len() < self.config.block_sync_trigger {
                    return;
                }
            },
            BlockSyncComplete(tip, starting_sync_height) => {
                let added = tip.height().saturating_sub(*starting_sync_height);
                if added < self.config.block_sync_trigger as u64 {
                    return;
                }
            },
            _ => {
                return;
            },
        }
        // we want to at least sync initial_sync_num_peers, so we reset the num_synced to 0, so it can run till
        // initial_sync_num_peers again. This is made to run as a best effort in that it will at least run the
        // initial_sync_num_peers
        self.num_synched.store(0, Ordering::SeqCst);
        let connections = match self
            .connectivity
            .select_connections(ConnectivitySelection::random_nodes(
                self.config.initial_sync_num_peers,
                vec![],
            ))
            .await
        {
            Ok(v) => {
                if v.is_empty() {
                    error!(target: LOG_TARGET, "Mempool sync could not get any peers to sync to");
                    return;
                };
                v
            },
            Err(e) => {
                error!(
                    target: LOG_TARGET,
                    "Mempool sync could not get a peer to sync to: {e}"
                );
                return;
            },
        };
        for connection in connections {
            self.spawn_initiator_protocol(connection).await;
        }
    }

    fn is_synched(&self) -> bool {
        self.num_synched.load(Ordering::SeqCst) >= self.config.initial_sync_num_peers
    }

    fn handle_protocol_notification(&mut self, notification: ProtocolNotification<TSubstream>) {
        match notification.event {
            ProtocolEvent::NewInboundSubstream(node_id, substream) => {
                self.spawn_inbound_handler(node_id, substream);
            },
        }
    }

    async fn spawn_initiator_protocol(&mut self, mut conn: PeerConnection) {
        let mempool = self.mempool.clone();
        let permits = self.permits.clone();
        let num_synched = self.num_synched.clone();
        let config = self.config.clone();
        let connectivity = self.connectivity.clone();
        let short_ban = self.ban_periods.short;
        let sync_status = self.sync_status.clone();
        self.tasks.spawn(async move {
            // Only initiate this protocol with a single peer at a time, and don't queue behind the
            // peer that holds the permit. Queueing was unbounded in practice — every reorg and
            // `BlockSyncComplete` resets `num_synched` and spawns one initiator per connection, and
            // runs were observed with 155-218 of them parked here, each pinning a `Mempool` clone
            // and through it the node's blockchain database handle. Since a caller that waits its
            // turn re-checks `num_synched` and usually returns without doing anything anyway,
            // declining outright costs almost nothing: connectivity events and block events keep
            // arriving, so a peer skipped now is retried on the next one.
            let Ok(_permit) = permits.try_acquire() else {
                debug!(
                    target: LOG_TARGET,
                    "Mempool sync is already in progress with another peer; not initiating with `{}`",
                    conn.peer_node_id().short_str(),
                );
                return;
            };
            if num_synched.load(Ordering::SeqCst) >= config.initial_sync_num_peers {
                return;
            }
            let peer = conn.peer_node_id().clone();
            // The aggregate deadline has to span opening the substream as well as the exchange.
            // Opening is itself unbounded — an unbounded request/reply to the connection worker
            // followed by a yamux `open_stream()` with no timeout of its own (only the subsequent
            // protocol negotiation is bounded) — and it runs while holding the permit, so a peer
            // with a wedged control would otherwise stall mempool sync for the whole node exactly
            // as an unbounded read used to.
            let synced = time::timeout(PROTOCOL_TIMEOUT, async {
                let framed = match conn.open_framed_substream(&MEMPOOL_SYNC_PROTOCOL, MAX_FRAME_SIZE).await {
                    Ok(framed) => framed,
                    Err(err) => {
                        error!(
                            target: LOG_TARGET,
                            "Unable to establish mempool protocol substream to peer `{}`: {}",
                            peer.short_str(),
                            err
                        );
                        return false;
                    },
                };
                match MempoolPeerProtocol::new(config, framed, MAX_FRAME_SIZE, peer.clone(), mempool)
                    .with_peer_bans(connectivity, short_ban)
                    .with_sync_status(sync_status)
                    .start_initiator()
                    .await
                {
                    Ok(_) => {
                        debug!(
                            target: LOG_TARGET,
                            "Mempool initiator protocol completed successfully for peer `{}`",
                            peer.short_str(),
                        );
                        true
                    },
                    Err(err) => {
                        debug!(
                            target: LOG_TARGET,
                            "Mempool initiator protocol failed for peer `{}`: {}",
                            peer.short_str(),
                            err
                        );
                        false
                    },
                }
            })
            .await;

            match synced {
                Ok(true) => {
                    num_synched.fetch_add(1, Ordering::SeqCst);
                },
                Ok(false) => {},
                Err(_elapsed) => {
                    warn!(
                        target: LOG_TARGET,
                        "Mempool initiator exchange with peer `{}` exceeded {PROTOCOL_TIMEOUT:?}; abandoning it",
                        peer.short_str(),
                    );
                },
            }
        });
    }

    fn spawn_inbound_handler(&mut self, node_id: NodeId, substream: TSubstream) {
        // Over the limit, dropping the substream closes it; `try_accept` logs the drop
        let Some(guard) = self.inbound_syncs.try_accept(&node_id) else {
            return;
        };
        let mempool = self.mempool.clone();
        let config = self.config.clone();
        let connectivity = self.connectivity.clone();
        let short_ban = self.ban_periods.short;
        let sync_status = self.sync_status.clone();
        self.tasks.spawn(async move {
            // Released when the task finishes, however it finishes
            let _guard = guard;
            let framed = framing::canonical(substream, MAX_FRAME_SIZE);
            let mut protocol = MempoolPeerProtocol::new(config, framed, MAX_FRAME_SIZE, node_id.clone(), mempool)
                .with_peer_bans(connectivity, short_ban)
                .with_sync_status(sync_status);
            // Aggregate deadline, as for the initiator: a responder holds no permit, but an
            // unbounded exchange still keeps a `Mempool` clone alive indefinitely.
            match time::timeout(PROTOCOL_TIMEOUT, protocol.start_responder()).await {
                Err(_elapsed) => {
                    warn!(
                        target: LOG_TARGET,
                        "Mempool responder protocol with peer `{}` exceeded {PROTOCOL_TIMEOUT:?}; abandoning it",
                        node_id.short_str()
                    );
                },
                Ok(Ok(_)) => {
                    debug!(
                        target: LOG_TARGET,
                        "Mempool responder protocol succeeded for peer `{}`",
                        node_id.short_str()
                    );
                },
                Ok(Err(err)) => {
                    debug!(
                        target: LOG_TARGET,
                        "Mempool responder protocol failed for peer `{}`: {}",
                        node_id.short_str(),
                        err
                    );
                },
            }
        });
    }
}

struct MempoolPeerProtocol<TSubstream> {
    config: MempoolServiceConfig,
    framed: CanonicalFraming<TSubstream>,
    /// The frame limit `framed` was built with; transactions that encode larger are not sent.
    max_frame_size: usize,
    mempool: Mempool,
    peer_node_id: NodeId,
    /// Bans the peer, for this long, once it is over its failure budget (see [Mempool::charge_failure])
    peer_bans: Option<(ConnectivityRequester, Duration)>,
    sync_status: LocalSyncStatus,
}

impl<TSubstream> MempoolPeerProtocol<TSubstream>
where TSubstream: AsyncRead + AsyncWrite + Unpin
{
    pub fn new(
        config: MempoolServiceConfig,
        framed: CanonicalFraming<TSubstream>,
        max_frame_size: usize,
        peer_node_id: NodeId,
        mempool: Mempool,
    ) -> Self {
        Self {
            config,
            framed,
            max_frame_size,
            mempool,
            peer_node_id,
            peer_bans: None,
            sync_status: LocalSyncStatus::default(),
        }
    }

    fn with_peer_bans(mut self, connectivity: ConnectivityRequester, short_ban: Duration) -> Self {
        self.peer_bans = Some((connectivity, short_ban));
        self
    }

    fn with_sync_status(mut self, sync_status: LocalSyncStatus) -> Self {
        self.sync_status = sync_status;
        self
    }

    pub async fn start_initiator(mut self) -> Result<(), MempoolProtocolError> {
        match self.start_initiator_inner().await {
            Ok(_) => {
                debug!(target: LOG_TARGET, "Initiator protocol complete");
                Ok(())
            },
            Err(err) => {
                // Bounded: this runs while already handling an error, often because the peer has
                // gone away, which is exactly when an unbounded flush or close never returns.
                match time::timeout(STREAM_ITEM_TIMEOUT, self.framed.flush()).await {
                    Err(_elapsed) => debug!(target: LOG_TARGET, "Timed out flushing stream"),
                    Ok(Err(err)) => debug!(target: LOG_TARGET, "IO error when flushing stream: {err}"),
                    Ok(Ok(())) => {},
                }
                log_close_outcome(time::timeout(STREAM_ITEM_TIMEOUT, self.framed.close()).await);
                Err(err)
            },
        }
    }

    async fn start_initiator_inner(&mut self) -> Result<(), MempoolProtocolError> {
        debug!(
            target: LOG_TARGET,
            "Starting initiator mempool sync for peer `{}`",
            self.peer_node_id.short_str()
        );

        let mut transactions = self.mempool.snapshot().await?;
        // Only the advertised transactions may be requested
        transactions.truncate(self.config.initial_sync_max_transactions);
        let items = transactions
            .iter()
            .filter_map(|txn| txn.first_kernel_excess_sig())
            .map(|excess| excess.get_signature().to_vec())
            .collect();
        let inventory = proto::TransactionInventory { items };
        let num_inventory_items = inventory.items.len();

        // Send an inventory of items currently in this node's mempool
        debug!(
            target: LOG_TARGET,
            "Sending transaction inventory containing {} item(s) to peer `{}`",
            inventory.items.len(),
            self.peer_node_id.short_str()
        );

        self.write_message(inventory).await?;

        self.read_and_insert_transactions_until_complete(self.config.initial_sync_max_transactions, true)
            .await?;

        let missing_items: proto::InventoryIndexes = self.read_message(INVENTORY_INDEXES_MAX_DECODE_ITEMS).await?;
        debug!(
            target: LOG_TARGET,
            "Received {} missing transaction index(es) from peer `{}`",
            missing_items.indexes.len(),
            self.peer_node_id.short_str(),
        );
        // The peer can only be missing items we sent it, each once. Without these checks a reply naming one index up to
        // the frame limit would make this node send that transaction over and over.
        if missing_items.indexes.len() > num_inventory_items {
            return Err(MempoolProtocolError::TooManyInventoryIndexes {
                peer: self.peer_node_id.clone(),
                count: missing_items.indexes.len(),
                max: num_inventory_items,
            });
        }
        if let Some(&index) = missing_items
            .indexes
            .iter()
            .find(|idx| **idx as usize >= num_inventory_items)
        {
            return Err(MempoolProtocolError::InventoryIndexOutOfRange {
                peer: self.peer_node_id.clone(),
                index,
                max: num_inventory_items,
            });
        }
        let mut requested = HashSet::with_capacity(missing_items.indexes.len());
        let missing_txns = missing_items
            .indexes
            .iter()
            .filter(|idx| requested.insert(**idx))
            .filter_map(|idx| transactions.get(*idx as usize).cloned())
            .collect::<Vec<_>>();
        debug!(
            target: LOG_TARGET,
            "Sending {} missing transaction(s) to peer `{}`",
            missing_txns.len(),
            self.peer_node_id.short_str(),
        );

        // If we don't have any transactions at the given indexes we still need to send back an empty if they requested
        // at least one index
        if !missing_items.indexes.is_empty() {
            self.write_transactions(missing_txns).await?;
        }

        // Close the stream after writing. The exchange is complete by this point, so a failure to
        // close is cosmetic: reporting it as an error would discard a sync that actually succeeded
        // and, in the initiator, skip `num_synched`, leaving the node spawning initiators forever.
        // It also must not fall through to the caller's flush/close retry, which would drive
        // `poll_flush` and `poll_close` on a sink whose close has already been polled.
        // Everything is already flushed, so the close carries no payload: a short bound keeps a
        // stalled close from using up the `PROTOCOL_TIMEOUT` a long exchange has left.
        log_close_outcome(time::timeout(MESSAGE_TIMEOUT, self.framed.close()).await);

        Ok(())
    }

    pub async fn start_responder(&mut self) -> Result<(), MempoolProtocolError> {
        match self.start_responder_inner().await {
            Ok(_) => {
                debug!(target: LOG_TARGET, "Responder protocol complete");
                Ok(())
            },
            Err(err) => {
                // Bounded: this runs while already handling an error, often because the peer has
                // gone away, which is exactly when an unbounded flush or close never returns.
                match time::timeout(STREAM_ITEM_TIMEOUT, self.framed.flush()).await {
                    Err(_elapsed) => debug!(target: LOG_TARGET, "Timed out flushing stream"),
                    Ok(Err(err)) => debug!(target: LOG_TARGET, "IO error when flushing stream: {err}"),
                    Ok(Ok(())) => {},
                }
                log_close_outcome(time::timeout(STREAM_ITEM_TIMEOUT, self.framed.close()).await);
                Err(err)
            },
        }
    }

    async fn start_responder_inner(&mut self) -> Result<(), MempoolProtocolError> {
        debug!(
            target: LOG_TARGET,
            "Starting responder mempool sync for peer `{}`",
            self.peer_node_id.short_str()
        );

        let mut inventory: proto::TransactionInventory =
            self.read_message(shared_proto::MESSAGE_MAX_DECODE_ITEMS).await?;

        debug!(
            target: LOG_TARGET,
            "Received inventory from peer `{}` containing {} item(s)",
            self.peer_node_id.short_str(),
            inventory.items.len()
        );
        // A peer configured for more may send a longer inventory; we only take up to our own limit of its transactions
        inventory.items.truncate(self.config.initial_sync_max_transactions);

        // Every item is a kernel excess signature scalar. Reject anything else up front rather than
        // carrying it through the lookup below where it could never match.
        if let Some((index, item)) = inventory
            .items
            .iter()
            .enumerate()
            .find(|(_, item)| item.len() != INVENTORY_ITEM_SIZE)
        {
            return Err(MempoolProtocolError::InvalidInventoryItem {
                peer: self.peer_node_id.clone(),
                index,
                len: item.len(),
                expected: INVENTORY_ITEM_SIZE,
            });
        }

        let transactions = self.mempool.snapshot().await?;

        // Work out both replies before writing anything. Locals in an async fn live until the end
        // of their scope, not their last use, so this block keeps the decoded inventory (up to a
        // full frame) and its lookup from being held while a slow peer drains the stream below.
        let (transactions, missing_items) = {
            // Moved in, not borrowed, so that the inventory is dropped at the end of this block.
            let items = inventory.items;

            // Index the inventory once so that matching is linear in the size of the inventory and
            // the mempool, rather than scanning the whole inventory for every pooled transaction.
            // The items are chosen by the peer, so this must stay a randomly keyed (SipHash) map.
            // Iterating in reverse lets the first index of a duplicated item win, so later
            // duplicates are still reported as missing.
            let inventory_index = items
                .iter()
                .enumerate()
                .rev()
                .map(|(i, item)| (item.as_slice(), i))
                .collect::<HashMap<_, _>>();

            let mut duplicate_inventory_items = HashSet::new();
            let (transactions, _) = transactions.into_iter().partition::<Vec<_>, _>(|transaction| {
                let excess_sig = transaction
                    .first_kernel_excess_sig()
                    .expect("transaction stored in mempool did not have any kernels");

                match inventory_index.get(excess_sig.get_signature().as_bytes()) {
                    Some(&pos) => {
                        duplicate_inventory_items.insert(pos);
                        false
                    },
                    None => true,
                }
            });

            // Generate an index list of inventory indexes that this node does not have
            #[allow(clippy::cast_possible_truncation)]
            let missing_items = (0..items.len())
                .filter(|i| !duplicate_inventory_items.contains(i))
                .map(|i| i as u32)
                .collect::<Vec<_>>();

            (transactions, missing_items)
        };

        debug!(
            target: LOG_TARGET,
            "Streaming {} transaction(s) to peer `{}`",
            transactions.len(),
            self.peer_node_id.short_str()
        );

        self.write_transactions(transactions).await?;

        debug!(
            target: LOG_TARGET,
            "Requesting {} missing transaction index(es) from peer `{}`",
            missing_items.len(),
            self.peer_node_id.short_str(),
        );

        let missing_items = proto::InventoryIndexes { indexes: missing_items };
        let num_missing_items = missing_items.indexes.len();
        self.write_message(missing_items).await?;

        if num_missing_items > 0 {
            debug!(target: LOG_TARGET, "Waiting for missing transactions");
            // We asked for exactly these, so more is a protocol violation rather than a peer configured for more
            self.read_and_insert_transactions_until_complete(num_missing_items, false)
                .await?;
        }

        Ok(())
    }

    /// Receives and inserts up to `max_recv` transactions. With `discard_excess`, further frames are discarded
    /// undecoded until the terminator, up to `MAX_STREAM_FRAMES` in total; without it, they are an error.
    async fn read_and_insert_transactions_until_complete(
        &mut self,
        max_recv: usize,
        discard_excess: bool,
    ) -> Result<(), MempoolProtocolError> {
        let mut num_recv = 0usize;
        let mut num_frames = 0usize;
        // Bounded per item: an unbounded read here parks forever against a peer that neither sends
        // the terminator nor closes the substream — which pins this node's mempool, and with it the
        // blockchain database and its LMDB file lock, for the life of the process.
        while let Some(result) = time::timeout(STREAM_ITEM_TIMEOUT, self.framed.next())
            .await
            .map_err(|_| MempoolProtocolError::RecvTimeout)?
        {
            let bytes = result?;
            num_frames = num_frames.saturating_add(1);
            if num_recv >= max_recv {
                // A peer configured for more than our `initial_sync_max_transactions` may send more. The terminator
                // counts towards the ceiling too.
                if discard_excess && num_frames > MAX_STREAM_FRAMES {
                    return Err(MempoolProtocolError::TooManyTransactions {
                        peer: self.peer_node_id.clone(),
                        max: MAX_STREAM_FRAMES,
                    });
                }
                // The terminator, an empty `TransactionItem`, encodes to an empty frame
                if bytes.is_empty() {
                    debug!(
                        target: LOG_TARGET,
                        "Received {} transaction(s) from peer `{}` and discarded {} over our limit",
                        num_recv,
                        self.peer_node_id.short_str(),
                        num_frames.saturating_sub(num_recv).saturating_sub(1)
                    );
                    break;
                }
                if !discard_excess {
                    return Err(MempoolProtocolError::TooManyTransactions {
                        peer: self.peer_node_id.clone(),
                        max: max_recv,
                    });
                }
                continue;
            }
            let item: proto::TransactionItem =
                decode_frame(bytes, shared_proto::MESSAGE_MAX_DECODE_ITEMS, &self.peer_node_id)?;

            match item.transaction {
                Some(txn) => {
                    self.validate_and_insert_transaction(txn).await?;
                    num_recv = num_recv.saturating_add(1);
                },
                None => {
                    debug!(
                        target: LOG_TARGET,
                        "All transaction(s) (count={}) received from peer `{}`. ",
                        num_recv,
                        self.peer_node_id.short_str()
                    );
                    break;
                },
            }
        }

        #[allow(clippy::cast_possible_truncation)]
        #[allow(clippy::cast_possible_wrap)]
        #[cfg(feature = "metrics")]
        {
            let stats = self.mempool.stats().await?;
            metrics::unconfirmed_pool_size().set(stats.unconfirmed_txs as i64);
            metrics::reorg_pool_size().set(stats.reorg_txs as i64);
        }

        Ok(())
    }

    async fn validate_and_insert_transaction(
        &mut self,
        txn: shared_proto::types::Transaction,
    ) -> Result<(), MempoolProtocolError> {
        let txn = Transaction::try_from(txn).map_err(|err| MempoolProtocolError::MessageConversionFailed {
            peer: self.peer_node_id.clone(),
            message: err.to_string(),
        })?;
        let excess_sig = txn
            .first_kernel_excess_sig()
            .ok_or_else(|| MempoolProtocolError::ExcessSignatureMissing(self.peer_node_id.clone()))?;
        let excess_sig_hex = excess_sig.get_signature().to_hex();

        debug!(
            target: LOG_TARGET,
            "Received transaction `{}` from peer `{}`",
            excess_sig_hex,
            self.peer_node_id.short_str()
        );
        let txn = Arc::new(txn);
        let store_state = self.mempool.has_transaction(txn.clone()).await?;
        if store_state.is_stored() {
            return Ok(());
        }

        // Sync never bans for a ban reason, so every rejection by internal validation is charged, except tip-dependent
        // ones: the whole pool is sent, and an honest peer's pool can hold transactions that stopped passing such
        // checks many blocks ago. Nothing is charged while the local node is not synced.
        let charge = if self.sync_status.is_synced() {
            Charge::TipIndependentOnly
        } else {
            Charge::Never
        };
        let (stored_result, _, chargeable) = self.mempool.insert_with_ban_reason(txn.clone(), None, charge).await?;
        if chargeable &&
            self.mempool
                .charge_failure(&self.peer_node_id, txn, "mempool sync")
                .await?
        {
            if let Some((connectivity, duration)) = &mut self.peer_bans &&
                let Err(e) = connectivity
                    .ban_peer_until(
                        self.peer_node_id.clone(),
                        *duration,
                        FAILURE_BUDGET_BAN_REASON.to_string(),
                    )
                    .await
            {
                error!(target: LOG_TARGET, "Failed to ban peer: {e:?}");
            }
            return Err(MempoolProtocolError::TooManyFailedTransactions(
                self.peer_node_id.clone(),
            ));
        }
        if stored_result.is_stored() {
            #[cfg(feature = "metrics")]
            metrics::inbound_transactions().inc();
            debug!(
                target: LOG_TARGET,
                "Inserted transaction `{}` from peer `{}`",
                excess_sig_hex,
                self.peer_node_id.short_str()
            );
        } else {
            #[cfg(feature = "metrics")]
            metrics::rejected_inbound_transactions().inc();
            debug!(
                target: LOG_TARGET,
                "Did not store new transaction `{excess_sig_hex}` in mempool: {stored_result}"
            )
        }

        Ok(())
    }

    async fn write_transactions(&mut self, transactions: Vec<Arc<Transaction>>) -> Result<(), MempoolProtocolError> {
        let max_frame_size = self.max_frame_size;
        let txns = transactions
            .into_iter()
            .filter_map(|txn| {
                let item = match shared_proto::types::Transaction::try_from(txn.clone()) {
                    Ok(proto_txn) => proto::TransactionItem {
                        transaction: Some(proto_txn),
                    },
                    Err(e) => {
                        warn!(target: LOG_TARGET, "Could not convert transaction: {e}");
                        return None;
                    },
                };
                // An over-limit frame fails the whole write, so skip the item rather than abort the exchange
                let len = prost::Message::encoded_len(&item);
                if len > max_frame_size {
                    debug!(
                        target: LOG_TARGET,
                        "Not sending transaction `{}`: it encodes to {len} bytes, over the {max_frame_size} byte frame limit",
                        txn.first_kernel_excess_sig()
                            .map(|sig| sig.get_signature().to_hex())
                            .unwrap_or_default(),
                    );
                    return None;
                }
                Some(item)
            })
            // Skipped items must not use up the cap
            .take(self.config.initial_sync_max_transactions)
            // Write an empty `TransactionItem` to indicate we're done
            .chain(iter::once(proto::TransactionItem::empty()));

        self.write_messages(stream::iter(txns)).await?;

        Ok(())
    }

    /// Read one control message, rejecting it before decoding if it carries more than `max_items` embedded message
    /// instances (see [`decode_frame`]).
    async fn read_message<T>(&mut self, max_items: usize) -> Result<T, MempoolProtocolError>
    where T: prost::Message + Default + DecodeBudget {
        let msg = time::timeout(MESSAGE_TIMEOUT, self.framed.next())
            .await
            .map_err(|_| MempoolProtocolError::RecvTimeout)?
            .ok_or_else(|| MempoolProtocolError::SubstreamClosed(self.peer_node_id.clone()))??;

        decode_frame(msg, max_items, &self.peer_node_id)
    }

    async fn write_messages<S, T>(&mut self, stream: S) -> Result<(), MempoolProtocolError>
    where
        S: Stream<Item = T> + Unpin,
        T: prost::Message,
    {
        // `send_all` has no deadline, so a peer that stops reading stalls this task indefinitely.
        // Feeding item by item keeps the batching (one flush at the end) while bounding each step.
        let mut stream = stream.map(|m| Bytes::from(m.to_encoded_bytes()));
        while let Some(bytes) = stream.next().await {
            time::timeout(STREAM_ITEM_TIMEOUT, self.framed.feed(bytes))
                .await
                .map_err(|_| MempoolProtocolError::SendTimeout)??;
        }
        time::timeout(STREAM_ITEM_TIMEOUT, self.framed.flush())
            .await
            .map_err(|_| MempoolProtocolError::SendTimeout)??;
        Ok(())
    }

    async fn write_message<T: prost::Message>(&mut self, message: T) -> Result<(), MempoolProtocolError> {
        time::timeout(MESSAGE_TIMEOUT, self.framed.send(message.to_encoded_bytes().into()))
            .await
            .map_err(|_| MempoolProtocolError::SendTimeout)??;
        Ok(())
    }
}
