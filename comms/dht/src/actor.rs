// Copyright 2019, The Tari Project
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

//! Actor for DHT functionality.
//!
//! The DhtActor is responsible for sending a join request on startup
//! and furnishing [DhtRequest]s.
//!
//! [DhtRequest]: ./enum.DhtRequest.html

use std::{
    fmt,
    fmt::Display,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use futures::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use log::*;
use tari_common_sqlite::{connection::DbConnection, error::StorageError};
use tari_comms::{
    PeerConnection,
    RefKind,
    connection_manager::ConnectionManagerError,
    connectivity::{ConnectivityError, ConnectivityRequester, ConnectivitySelection},
    net_address::MultiaddrRange,
    peer_manager::{NodeId, NodeIdentity, PeerManager, PeerManagerError},
    types::CommsPublicKey,
};
use tari_shutdown::ShutdownSignal;
use tari_utilities::{
    epoch_time::EpochTime,
    hex::Hex,
    message_format::{MessageFormat, MessageFormatError},
};
use thiserror::Error;
use tokio::{
    sync::{mpsc, oneshot},
    task,
    time,
    time::MissedTickBehavior,
};

use crate::{
    DhtConfig,
    DhtDiscoveryRequester,
    broadcast_strategy::BroadcastStrategy,
    dedup::DedupCacheDatabase,
    discovery::DhtDiscoveryError,
    outbound::{DhtOutboundError, OutboundMessageRequester, SendMessageParams},
    proto::{dht::JoinMessage, envelope::DhtMessageType},
    storage::{DhtDatabase, DhtMetadataKey},
};

const LOG_TARGET: &str = "comms::dht::actor";

/// Error type for the DHT actor
#[derive(Debug, Error)]
pub enum DhtActorError {
    #[error("MPSC channel is disconnected")]
    ChannelDisconnected,
    #[error("Reply sender canceled the request")]
    ReplyCanceled,
    #[error("PeerManagerError: {0}")]
    PeerManagerError(#[from] PeerManagerError),
    #[error("Failed to broadcast join message: {0}")]
    FailedToBroadcastJoinMessage(DhtOutboundError),
    #[error("DiscoveryError: {0}")]
    DiscoveryError(#[from] DhtDiscoveryError),
    #[error("StorageError: {0}")]
    StorageError(#[from] StorageError),
    #[error("StoredValueFailedToDeserialize: {0}")]
    StoredValueFailedToDeserialize(MessageFormatError),
    #[error("FailedToSerializeValue: {0}")]
    FailedToSerializeValue(MessageFormatError),
    #[error("ConnectivityError: {0}")]
    ConnectivityError(#[from] ConnectivityError),
    #[error("Connectivity event stream closed")]
    ConnectivityEventStreamClosed,
    #[error("All peer addresses are excluded")]
    AllPeerAddressesAreExcluded,
}

impl<T> From<mpsc::error::SendError<T>> for DhtActorError {
    fn from(_: mpsc::error::SendError<T>) -> Self {
        DhtActorError::ChannelDisconnected
    }
}

/// Request type for the DHT actor
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum DhtRequest {
    /// Send a Join request to the network
    SendJoin,
    /// Inserts a message signature to the msg hash cache. This operation replies with the number of times this message
    /// has been seen (hit count) and whether `received_from` is the peer that first delivered it
    MsgHashCacheInsert {
        message_hash: Vec<u8>,
        received_from: CommsPublicKey,
        /// The message's expiry, which decides how long the entry is kept
        expires: Option<EpochTime>,
        /// True if the message carries a signature
        is_signed: bool,
        reply_tx: oneshot::Sender<(u32, bool)>,
    },
    GetMsgHashHitCount(Vec<u8>, oneshot::Sender<u32>),
    /// Fetch selected peers according to the broadcast strategy
    SelectPeers(BroadcastStrategy, oneshot::Sender<Vec<NodeId>>),
    GetMetadata(DhtMetadataKey, oneshot::Sender<Result<Option<Vec<u8>>, DhtActorError>>),
    SetMetadata(DhtMetadataKey, Vec<u8>, oneshot::Sender<Result<(), DhtActorError>>),
    DialDiscoverPeer {
        public_key: CommsPublicKey,
        reply: oneshot::Sender<Result<PeerConnection, DhtActorError>>,
    },
    BanPeer {
        public_key: CommsPublicKey,
        severity: OffenceSeverity,
        reason: String,
    },
}

#[derive(Debug, Clone, Copy)]
pub enum OffenceSeverity {
    Low,
    Medium,
    High,
}

impl Display for DhtRequest {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        #[allow(clippy::enum_glob_use)]
        use DhtRequest::*;
        match self {
            SendJoin => write!(f, "SendJoin"),
            MsgHashCacheInsert {
                message_hash,
                received_from,
                ..
            } => write!(
                f,
                "MsgHashCacheInsert(message hash: {}, received from: {})",
                message_hash.to_hex(),
                received_from.to_hex(),
            ),
            GetMsgHashHitCount(hash, _) => write!(f, "GetMsgHashHitCount({})", hash.to_hex()),
            SelectPeers(s, _) => write!(f, "SelectPeers (Strategy={s})"),
            GetMetadata(key, _) => write!(f, "GetMetadata (key={key})"),
            SetMetadata(key, value, _) => {
                write!(f, "SetMetadata (key={}, value={} bytes)", key, value.len())
            },
            DialDiscoverPeer { public_key, .. } => write!(f, "DialDiscoverPeer(public_key={public_key})"),
            BanPeer {
                public_key,
                severity,
                reason,
            } => write!(
                f,
                "BanPeer (peer={public_key:#.5}, severity={severity:?}, reason={reason})"
            ),
        }
    }
}

/// DHT actor requester
#[derive(Clone)]
pub struct DhtRequester {
    sender: mpsc::UnboundedSender<DhtRequest>,
}

impl DhtRequester {
    pub(crate) fn new(sender: mpsc::UnboundedSender<DhtRequest>) -> Self {
        Self { sender }
    }

    /// Send a Join message to the network
    pub async fn send_join(&mut self) -> Result<(), DhtActorError> {
        self.sender.send(DhtRequest::SendJoin).map_err(Into::into)
    }

    /// Select peers by [BroadcastStrategy](crate::broadcast_strategy::BroadcastStrategy]
    pub async fn select_peers(&mut self, broadcast_strategy: BroadcastStrategy) -> Result<Vec<NodeId>, DhtActorError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.sender
            .send(DhtRequest::SelectPeers(broadcast_strategy, reply_tx))?;
        reply_rx.await.map_err(|_| DhtActorError::ReplyCanceled)
    }

    /// Adds a message hash to the dedup cache. Returns the hit count and whether `received_from` is the peer that first
    /// delivered the message.
    pub async fn add_message_to_dedup_cache(
        &mut self,
        message_hash: Vec<u8>,
        received_from: CommsPublicKey,
        expires: Option<EpochTime>,
        is_signed: bool,
    ) -> Result<(u32, bool), DhtActorError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.sender.send(DhtRequest::MsgHashCacheInsert {
            message_hash,
            received_from,
            expires,
            is_signed,
            reply_tx,
        })?;

        reply_rx.await.map_err(|_| DhtActorError::ReplyCanceled)
    }

    /// Gets the number of hits for a given message hash.
    pub async fn get_message_cache_hit_count(&mut self, message_hash: Vec<u8>) -> Result<u32, DhtActorError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.sender
            .send(DhtRequest::GetMsgHashHitCount(message_hash, reply_tx))?;

        reply_rx.await.map_err(|_| DhtActorError::ReplyCanceled)
    }

    /// Returns the deserialized metadata value for the given key
    pub async fn get_metadata<T: MessageFormat>(&mut self, key: DhtMetadataKey) -> Result<Option<T>, DhtActorError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.sender.send(DhtRequest::GetMetadata(key, reply_tx))?;
        match reply_rx.await.map_err(|_| DhtActorError::ReplyCanceled)?? {
            Some(bytes) => T::from_binary(&bytes)
                .map(Some)
                .map_err(DhtActorError::StoredValueFailedToDeserialize),
            None => Ok(None),
        }
    }

    /// Sets the metadata value for the given key
    pub async fn set_metadata<T: MessageFormat>(&mut self, key: DhtMetadataKey, value: T) -> Result<(), DhtActorError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        let bytes = value.to_binary().map_err(DhtActorError::FailedToSerializeValue)?;
        self.sender.send(DhtRequest::SetMetadata(key, bytes, reply_tx))?;
        reply_rx.await.map_err(|_| DhtActorError::ReplyCanceled)?
    }

    /// Attempt to dial a peer. If the peer is not known, a discovery will be initiated. If discovery succeeds, a
    /// connection to the peer will be returned.
    pub async fn dial_or_discover_peer(&mut self, public_key: CommsPublicKey) -> Result<PeerConnection, DhtActorError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.sender.send(DhtRequest::DialDiscoverPeer {
            public_key,
            reply: reply_tx,
        })?;
        reply_rx.await.map_err(|_| DhtActorError::ReplyCanceled)?
    }

    pub async fn ban_peer<T: ToString>(&mut self, public_key: CommsPublicKey, severity: OffenceSeverity, reason: T) {
        if self
            .sender
            .send(DhtRequest::BanPeer {
                public_key,
                severity,
                reason: reason.to_string(),
            })
            .is_err()
        {
            debug!(target: LOG_TARGET, "DhtActor is shut down and no longer responding to requests. This is expected during shutdown.");
        }
    }
}

/// DHT actor. Responsible for executing DHT-related tasks.
pub struct DhtActor {
    node_identity: Arc<NodeIdentity>,
    peer_manager: Arc<PeerManager>,
    database: DhtDatabase,
    outbound_requester: OutboundMessageRequester,
    connectivity: ConnectivityRequester,
    config: Arc<DhtConfig>,
    discovery: DhtDiscoveryRequester,
    shutdown_signal: ShutdownSignal,
    request_rx: mpsc::UnboundedReceiver<DhtRequest>,
    msg_hash_dedup_cache: DedupCacheDatabase,
    /// When a dedup cache error was last logged, so a broken database logs once per [`DEDUP_ERROR_LOG_INTERVAL`]
    /// rather than once per message.
    dedup_error_logged_at: Arc<Mutex<Option<Instant>>>,
}

/// The minimum time between two error logs for a failing dedup cache.
pub(crate) const DEDUP_ERROR_LOG_INTERVAL: Duration = Duration::from_secs(10);

impl DhtActor {
    /// Create a new DhtActor
    pub(crate) fn new(
        config: Arc<DhtConfig>,
        conn: DbConnection,
        node_identity: Arc<NodeIdentity>,
        peer_manager: Arc<PeerManager>,
        connectivity: ConnectivityRequester,
        outbound_requester: OutboundMessageRequester,
        request_rx: mpsc::UnboundedReceiver<DhtRequest>,
        discovery: DhtDiscoveryRequester,
        shutdown_signal: ShutdownSignal,
    ) -> Self {
        debug!(
            target: LOG_TARGET,
            "Message dedup cache will be trimmed to capacity every {}s",
            config.dedup_cache_trim_interval.as_secs()
        );
        Self {
            msg_hash_dedup_cache: DedupCacheDatabase::new(conn.clone(), config.dedup_cache_capacity),
            dedup_error_logged_at: Arc::new(Mutex::new(None)),
            config,
            database: DhtDatabase::new(conn),
            outbound_requester,
            peer_manager,
            connectivity,
            node_identity,
            discovery,
            shutdown_signal,
            request_rx,
        }
    }

    /// Spawns the DHT actor on a new task.
    pub fn spawn(self) {
        task::spawn(async move {
            if let Err(err) = self.run().await {
                error!(target: LOG_TARGET, "DhtActor failed to start with error: {err:?}");
            }
        });
    }

    async fn run(mut self) -> Result<(), DhtActorError> {
        let db = self.database.clone();
        let offline_ts =
            task::spawn_blocking(move || db.get_metadata_value::<DateTime<Utc>>(DhtMetadataKey::OfflineTimestamp))
                .await
                .ok()
                .and_then(|result| result.ok())
                .flatten();
        debug!(
            target: LOG_TARGET,
            "DhtActor started. {}",
            offline_ts
                .map(|dt| format!("Dht has been offline since '{dt}'"))
                .unwrap_or_default()
        );

        let mut pending_jobs: FuturesUnordered<BoxFuture<'static, Result<(), DhtActorError>>> = FuturesUnordered::new();

        let mut dedup_cache_trim_ticker = time::interval(self.config.dedup_cache_trim_interval);
        dedup_cache_trim_ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                Some(request) = self.request_rx.recv() => {
                    trace!(target: LOG_TARGET, "DhtActor received request: {request}");
                    pending_jobs.push(self.request_handler(request));
                },

                Some(result) = pending_jobs.next() => {
                    if let Err(err) = result {
                        debug!(target: LOG_TARGET, "Error when handling DHT request message. {err}" );
                    }
                },

                _ = dedup_cache_trim_ticker.tick() => {
                    let msg_hash_cache = self.msg_hash_dedup_cache.clone();
                    pending_jobs.push(Box::pin(async move {
                        let result = task::spawn_blocking(move || msg_hash_cache.trim_entries())
                            .await
                            .map_err(StorageError::from);
                        if let Err(err) = result.and_then(|r| r) {
                            error!(target: LOG_TARGET, "Error when trimming message dedup cache: {err:?}");
                        }
                        Ok(())
                    }));
                },

                _ = self.shutdown_signal.wait() => {
                    info!(target: LOG_TARGET, "DhtActor is shutting down because it received a shutdown signal.");
                    self.mark_shutdown_time().await;
                    break Ok(());
                },
            }
        }
    }

    async fn mark_shutdown_time(&self) {
        let db = self.database.clone();
        let result = task::spawn_blocking(move || db.set_metadata_value(DhtMetadataKey::OfflineTimestamp, &Utc::now()))
            .await
            .map_err(StorageError::from);
        if let Err(err) = result.and_then(|r| r) {
            warn!(target: LOG_TARGET, "Failed to mark offline time: {err:?}");
        }
    }

    fn check_own_addresses_excluded(
        excluded_dial_addresses: &[MultiaddrRange],
        node_identity: &NodeIdentity,
    ) -> Result<(), DhtActorError> {
        if excluded_dial_addresses.is_empty() {
            return Ok(());
        }
        let own_addresses = node_identity.public_addresses();
        if !own_addresses.is_empty() &&
            own_addresses
                .iter()
                .all(|addr| excluded_dial_addresses.iter().any(|v| v.contains(addr)))
        {
            warn!(
                target: LOG_TARGET,
                "All local node public addresses are excluded. Not broadcasting join or initiating discovery."
            );
            return Err(DhtActorError::AllPeerAddressesAreExcluded);
        }
        Ok(())
    }

    async fn check_peer_addresses_excluded(
        excluded_dial_addresses: &[MultiaddrRange],
        peer_manager: &PeerManager,
        node_id: &NodeId,
    ) -> Result<(), DhtActorError> {
        if excluded_dial_addresses.is_empty() {
            return Ok(());
        }
        let addresses = peer_manager.get_peer_multi_addresses(node_id).await?;
        if !addresses.is_empty() &&
            addresses
                .iter()
                .all(|addr| excluded_dial_addresses.iter().any(|v| v.contains(addr.address())))
        {
            warn!(
                target: LOG_TARGET,
                "All addresses for peer '{node_id}' are excluded."
            );
            return Err(DhtActorError::AllPeerAddressesAreExcluded);
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn request_handler(&mut self, request: DhtRequest) -> BoxFuture<'static, Result<(), DhtActorError>> {
        #[allow(clippy::enum_glob_use)]
        use DhtRequest::*;
        match request {
            SendJoin => {
                let node_identity = Arc::clone(&self.node_identity);
                let outbound_requester = self.outbound_requester.clone();
                let excluded_dial_addresses = self.config.excluded_dial_addresses.clone();
                Box::pin(Self::broadcast_join(
                    node_identity,
                    excluded_dial_addresses.into_vec(),
                    outbound_requester,
                ))
            },
            MsgHashCacheInsert {
                message_hash,
                received_from,
                expires,
                is_signed,
                reply_tx,
            } => {
                let msg_hash_cache = self.msg_hash_dedup_cache.clone();
                let dedup_error_logged_at = self.dedup_error_logged_at.clone();
                Box::pin(async move {
                    let result = task::spawn_blocking(move || {
                        msg_hash_cache.add_msg_hash(&message_hash, &received_from, expires, is_signed)
                    })
                    .await
                    .map_err(StorageError::from);
                    match result.and_then(|r| r) {
                        Ok(hit) => {
                            let _ = reply_tx.send(hit);
                        },
                        Err(err) => {
                            // Fail closed: a hit count above any allowed number of occurrences makes the dedup
                            // middleware discard the message. Replying 0 would let every message (and every replay
                            // of it) through while the cache is broken.
                            let mut logged_at = dedup_error_logged_at.lock().unwrap_or_else(|e| e.into_inner());
                            let should_log = match *logged_at {
                                Some(at) => at.elapsed() >= DEDUP_ERROR_LOG_INTERVAL,
                                None => true,
                            };
                            if should_log {
                                *logged_at = Some(Instant::now());
                                error!(
                                    target: LOG_TARGET,
                                    "Unable to update message dedup cache, discarding inbound messages until it \
                                     recovers: {err:?}"
                                );
                            }
                            drop(logged_at);
                            // `u32::MAX` also tells the dedup layer that whether this is a duplicate is unknown
                            let _ = reply_tx.send((u32::MAX, false));
                        },
                    }
                    Ok(())
                })
            },
            GetMsgHashHitCount(hash, reply_tx) => {
                let msg_hash_cache = self.msg_hash_dedup_cache.clone();
                Box::pin(async move {
                    let hit_count = task::spawn_blocking(move || msg_hash_cache.get_hit_count(&hash))
                        .await
                        .map_err(StorageError::from)??;
                    let _ = reply_tx.send(hit_count);
                    Ok(())
                })
            },
            SelectPeers(broadcast_strategy, reply_tx) => {
                let peer_manager = Arc::clone(&self.peer_manager);
                let node_identity = Arc::clone(&self.node_identity);
                let connectivity = self.connectivity.clone();
                let config = self.config.clone();
                Box::pin(async move {
                    match Self::select_peers(&config, node_identity, peer_manager, connectivity, broadcast_strategy)
                        .await
                    {
                        Ok(peers) => reply_tx.send(peers).map_err(|_| DhtActorError::ReplyCanceled),
                        Err(err) => {
                            warn!(target: LOG_TARGET, "Peer selection failed: {err:?}");
                            reply_tx.send(Vec::new()).map_err(|_| DhtActorError::ReplyCanceled)
                        },
                    }
                })
            },
            GetMetadata(key, reply_tx) => {
                let db = self.database.clone();
                Box::pin(async move {
                    let result = task::spawn_blocking(move || db.get_metadata_value_bytes(key))
                        .await
                        .map_err(StorageError::from);
                    let _result = reply_tx.send(result.and_then(|r| r).map_err(Into::into));
                    Ok(())
                })
            },
            SetMetadata(key, value, reply_tx) => {
                let db = self.database.clone();
                Box::pin(async move {
                    let result = task::spawn_blocking(move || db.set_metadata_value_bytes(key, value))
                        .await
                        .map_err(StorageError::from);
                    match result.and_then(|r| r) {
                        Ok(_) => {
                            debug!(target: LOG_TARGET, "Dht metadata '{key}' set");
                            let _result = reply_tx.send(Ok(()));
                        },
                        Err(err) => {
                            warn!(target: LOG_TARGET, "Unable to set metadata because {err:?}");
                            let _result = reply_tx.send(Err(err.into()));
                        },
                    }
                    Ok(())
                })
            },
            DialDiscoverPeer { public_key, reply } => {
                let connectivity = self.connectivity.clone();
                let discovery = self.discovery.clone();
                let peer_manager = self.peer_manager.clone();
                let node_identity = self.node_identity.clone();
                let excluded_dial_addresses = self.config.excluded_dial_addresses.clone().into_vec();

                Box::pin(async move {
                    let result = match DhtActor::check_own_addresses_excluded(&excluded_dial_addresses, &node_identity)
                    {
                        Ok(()) => {
                            let mut task =
                                DiscoveryDialTask::new(connectivity, peer_manager, discovery, excluded_dial_addresses);
                            task.run(public_key).await
                        },
                        Err(err) => Err(err),
                    };
                    let _result = reply.send(result);
                    Ok(())
                })
            },
            BanPeer {
                public_key,
                severity,
                reason,
            } => {
                let mut connectivity = self.connectivity.clone();
                let ban_duration = self.config.ban_duration_from_severity(severity);
                Box::pin(async move {
                    connectivity
                        .ban_peer_until(NodeId::from_public_key(&public_key), ban_duration, reason)
                        .await?;
                    Ok(())
                })
            },
        }
    }

    async fn broadcast_join(
        node_identity: Arc<NodeIdentity>,
        excluded_dial_addresses: Vec<MultiaddrRange>,
        mut outbound_requester: OutboundMessageRequester,
    ) -> Result<(), DhtActorError> {
        DhtActor::check_own_addresses_excluded(&excluded_dial_addresses, &node_identity)?;
        let message = JoinMessage::from(&node_identity);

        debug!(target: LOG_TARGET, "Sending Join message to peers");

        outbound_requester
            .send_message_no_header(
                SendMessageParams::new()
                    .broadcast(vec![])
                    .with_destination(node_identity.public_key().clone().into())
                    .with_dht_message_type(DhtMessageType::Join)
                    .with_debug_info("Broadcast join".to_string())
                    .force_origin()
                    .finish(),
                message,
            )
            .await
            .map_err(DhtActorError::FailedToBroadcastJoinMessage)?;

        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    async fn select_peers(
        config: &DhtConfig,
        node_identity: Arc<NodeIdentity>,
        peer_manager: Arc<PeerManager>,
        mut connectivity: ConnectivityRequester,
        broadcast_strategy: BroadcastStrategy,
    ) -> Result<Vec<NodeId>, DhtActorError> {
        trace!(target: LOG_TARGET, "Select peers broadcast strategy: {broadcast_strategy}" );
        #[allow(clippy::enum_glob_use)]
        use BroadcastStrategy::*;
        let (peers, only_connected_nodes) = match broadcast_strategy {
            DirectNodeId(node_id) => {
                // Send to a particular peer matching the given node ID
                (
                    peer_manager
                        .direct_identity_node_id(&node_id)
                        .await
                        .map(|peer| peer.map(|p| vec![p.node_id]).unwrap_or_default())
                        .map_err(Into::<DhtActorError>::into)?,
                    false,
                )
            },
            DirectPublicKey(public_key) => {
                // Send to a particular peer matching the given node ID
                (
                    peer_manager
                        .direct_identity_public_key(&public_key)
                        .await
                        .map(|peer| peer.map(|p| vec![p.node_id]).unwrap_or_default())
                        .map_err(Into::<DhtActorError>::into)?,
                    false,
                )
            },
            Flood(exclude) => {
                let peers = connectivity
                    .select_connections(ConnectivitySelection::all_nodes(exclude))
                    .await?;
                (peers.into_iter().map(|p| p.peer_node_id().clone()).collect(), true)
            },
            Random(n, excluded) => {
                // Send to a random set of peers of size n that are Communication Nodes
                (
                    peer_manager
                        .random_peers(n, &excluded, None, true)
                        .await?
                        .into_iter()
                        .map(|p| p.node_id)
                        .collect(),
                    false,
                )
            },
            SelectedPeers(peers) => (peers, false),
            Broadcast(exclude) => {
                let connections = connectivity
                    .select_connections(ConnectivitySelection::random_nodes(
                        config.broadcast_factor,
                        exclude.clone(),
                    ))
                    .await?;

                let candidates = connections
                    .iter()
                    .map(|c| c.peer_node_id())
                    .cloned()
                    .collect::<Vec<_>>();

                if candidates.is_empty() {
                    debug!(
                        target: LOG_TARGET,
                        "Broadcast requested but there are no node peer connections available"
                    );
                }
                debug!(
                    target: LOG_TARGET,
                    "{} candidate(s) selected for broadcast",
                    candidates.len()
                );

                (candidates, true)
            },
            Propagate(destination, exclude) => {
                let dest_node_id = destination.to_derived_node_id();

                let connections = match dest_node_id {
                    Some(node_id) => {
                        let dest_connection = connectivity.get_connection(node_id.clone(), RefKind::Weak).await?;
                        // If the peer was added to the exclude list, we don't want to send directly to the peer.
                        // This ensures that we don't just send a message back to the peer that sent it.
                        let dest_connection = dest_connection.filter(|c| !exclude.contains(c.peer_node_id()));
                        match dest_connection {
                            Some(conn) => {
                                // We're connected to the destination, so send the message directly
                                vec![conn]
                            },
                            None => {
                                // Select random connections for propagation
                                let mut connections = connectivity
                                    .select_connections(ConnectivitySelection::random_nodes(
                                        config.num_neighbouring_nodes,
                                        exclude.clone(),
                                    ))
                                    .await?;

                                connections.truncate(config.propagation_factor);
                                connections
                            },
                        }
                    },
                    None => {
                        debug!(
                            target: LOG_TARGET,
                            "No destination for propagation, sending to {} random peers", config.propagation_factor
                        );
                        connectivity
                            .select_connections(ConnectivitySelection::random_nodes(
                                config.propagation_factor,
                                exclude.clone(),
                            ))
                            .await?
                    },
                };

                if connections.is_empty() {
                    info!(
                        target: LOG_TARGET,
                        "Propagation requested but there are no node peer connections available"
                    );
                }

                let candidates = connections
                    .iter()
                    .map(|c| c.peer_node_id())
                    .cloned()
                    .collect::<Vec<_>>();

                debug!(
                    target: LOG_TARGET,
                    "{} candidate(s) selected for propagation to {}",
                    candidates.len(),
                    destination
                );

                trace!(
                    target: LOG_TARGET,
                    "(ThisNode = {}) Candidates are {}",
                    node_identity.node_id().short_str(),
                    candidates.iter().map(|n| n.short_str()).collect::<Vec<_>>().join(", ")
                );

                (candidates, true)
            },
        };
        if config.excluded_dial_addresses.is_empty() || only_connected_nodes || peers.is_empty() {
            return Ok(peers);
        };

        let mut filtered_peers = Vec::with_capacity(peers.len());
        let peer_addresses = match peer_manager.get_peers_multi_addresses(&peers).await {
            Ok(peer_addresses) => peer_addresses,
            Err(PeerManagerError::PeerNotFound(_)) => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        for (id, addresses) in &peer_addresses {
            if addresses.is_empty() ||
                addresses.iter().all(|addr| {
                    config
                        .excluded_dial_addresses
                        .iter()
                        .any(|v| v.contains(addr.address()))
                })
            {
                trace!(target: LOG_TARGET, "Peer '{id}' has only excluded addresses. Skipping.");
            } else {
                filtered_peers.push(id.clone());
            }
        }

        if filtered_peers.is_empty() {
            warn!(
                target: LOG_TARGET,
                "All selected peers have only excluded addresses. No peers will be selected."
            );
            Err(DhtActorError::AllPeerAddressesAreExcluded)
        } else {
            Ok(filtered_peers)
        }
    }
}

struct DiscoveryDialTask {
    connectivity: ConnectivityRequester,
    peer_manager: Arc<PeerManager>,
    discovery: DhtDiscoveryRequester,
    excluded_dial_addresses: Vec<MultiaddrRange>,
}

impl DiscoveryDialTask {
    pub fn new(
        connectivity: ConnectivityRequester,
        peer_manager: Arc<PeerManager>,
        discovery: DhtDiscoveryRequester,
        excluded_dial_addresses: Vec<MultiaddrRange>,
    ) -> Self {
        Self {
            connectivity,
            peer_manager,
            discovery,
            excluded_dial_addresses,
        }
    }

    async fn active_connection(&mut self, node_id: &NodeId) -> Result<Option<PeerConnection>, DhtActorError> {
        Ok(self
            .connectivity
            .get_connection(node_id.clone(), RefKind::Weak)
            .await?
            .filter(PeerConnection::is_connected))
    }

    pub async fn run(&mut self, public_key: CommsPublicKey) -> Result<PeerConnection, DhtActorError> {
        if self.peer_manager.exists(&public_key).await? {
            let node_id = NodeId::from_public_key(&public_key);
            if let Some(conn) = self.active_connection(&node_id).await? {
                return Ok(conn);
            }
            DhtActor::check_peer_addresses_excluded(&self.excluded_dial_addresses, &self.peer_manager, &node_id)
                .await?;
            // DHT discovery dials are weak — they exist to surface a working route to the
            // public key, not to hold the connection open beyond the lookup. Callers wanting
            // persistence upgrade via `clone_strong`.
            match self.connectivity.dial_peer(node_id, RefKind::Weak).await {
                Ok(conn) => Ok(conn),
                Err(ConnectivityError::ConnectionFailed(ConnectionManagerError::AllPeerAddressesAreExcluded(_))) => {
                    Err(DhtActorError::AllPeerAddressesAreExcluded)
                },
                Err(ConnectivityError::ConnectionFailed(err)) => match err {
                    ConnectionManagerError::ConnectFailedMaximumAttemptsReached |
                    ConnectionManagerError::DialConnectFailedAllAddresses => {
                        debug!(
                            target: LOG_TARGET,
                            "Dial failed for peer {public_key}. Attempting discovery."
                        );
                        self.discover_peer(public_key).await
                    },
                    err => Err(ConnectivityError::from(err).into()),
                },
                Err(err) => Err(err.into()),
            }
        } else {
            debug!(
                target: LOG_TARGET,
                "Peer '{public_key}' not found, initiating discovery"
            );
            self.discover_peer(public_key).await
        }
    }

    async fn discover_peer(&mut self, public_key: CommsPublicKey) -> Result<PeerConnection, DhtActorError> {
        let node_id = NodeId::from_public_key(&public_key);
        let timer = Instant::now();
        let _result = self
            .discovery
            .discover_peer(public_key.clone(), public_key.clone().into())
            .await?;
        debug!(
            target: LOG_TARGET,
            "Discovery succeeded for peer {} in {:.2?}",
            node_id,
            timer.elapsed()
        );
        if let Some(conn) = self.active_connection(&node_id).await? {
            return Ok(conn);
        }
        if self.peer_manager.exists(&public_key).await? {
            DhtActor::check_peer_addresses_excluded(&self.excluded_dial_addresses, &self.peer_manager, &node_id)
                .await?;
        }
        match self.connectivity.dial_peer(node_id, RefKind::Weak).await {
            Ok(conn) => Ok(conn),
            Err(ConnectivityError::ConnectionFailed(ConnectionManagerError::AllPeerAddressesAreExcluded(_))) => {
                Err(DhtActorError::AllPeerAddressesAreExcluded)
            },
            Err(err) => Err(err.into()),
        }
    }
}

#[cfg(test)]
mod test {
    use std::{convert::TryFrom, time::Duration};

    use tari_comms::test_utils::mocks::{
        ConnectivityManagerMockState,
        create_connectivity_mock,
        create_peer_connection_mock_pair,
    };
    use tari_shutdown::Shutdown;

    use super::*;
    use crate::{
        envelope::NodeDestination,
        storage::MIGRATIONS,
        test_utils::{
            DhtDiscoveryMockState,
            build_peer_manager,
            build_peer_manager_with_node_identity,
            create_dht_discovery_mock,
            create_good_standing_peer,
            make_client_identity,
            make_node_identity,
        },
    };

    fn db_connection() -> DbConnection {
        DbConnection::connect_temp_file_and_migrate(MIGRATIONS).unwrap()
    }

    #[tokio::test]
    async fn send_join_request() {
        let node_identity = make_node_identity();
        let peer_manager = build_peer_manager();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        let (connectivity_manager, mock) = create_connectivity_mock();
        mock.spawn();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let mut requester = DhtRequester::new(actor_tx);
        let outbound_requester = OutboundMessageRequester::new(out_tx);
        let (discovery, _) = create_dht_discovery_mock(Duration::from_secs(10));
        let shutdown = Shutdown::new();
        let actor = DhtActor::new(
            Arc::new(DhtConfig::default_local_test()),
            db_connection(),
            node_identity,
            peer_manager,
            connectivity_manager,
            outbound_requester,
            actor_rx,
            discovery,
            shutdown.to_signal(),
        );

        actor.spawn();

        requester.send_join().await.unwrap();
        let (params, _) = unwrap_oms_send_msg!(out_rx.recv().await.unwrap());
        assert_eq!(params.dht_message_type, DhtMessageType::Join);
    }

    mod discovery_dial_peer {
        use super::*;
        use crate::test_utils::make_peer;

        async fn setup(
            shutdown_signal: ShutdownSignal,
        ) -> (
            DhtRequester,
            Arc<NodeIdentity>,
            ConnectivityManagerMockState,
            DhtDiscoveryMockState,
            Arc<PeerManager>,
        ) {
            let node_identity = make_node_identity();
            let peer_manager = build_peer_manager();
            let (out_tx, _) = mpsc::unbounded_channel();
            let (connectivity_manager, mock) = create_connectivity_mock();
            let connectivity_mock = mock.get_shared_state();
            mock.spawn();
            let (actor_tx, actor_rx) = mpsc::unbounded_channel();
            let requester = DhtRequester::new(actor_tx);
            let outbound_requester = OutboundMessageRequester::new(out_tx);
            let (discovery, mock) = create_dht_discovery_mock(Duration::from_secs(10));
            let discovery_mock = mock.get_shared_state();
            mock.spawn();
            DhtActor::new(
                Arc::new(DhtConfig::default_local_test()),
                db_connection(),
                node_identity.clone(),
                peer_manager.clone(),
                connectivity_manager,
                outbound_requester,
                actor_rx,
                discovery,
                shutdown_signal,
            )
            .spawn();

            (
                requester,
                node_identity,
                connectivity_mock,
                discovery_mock,
                peer_manager,
            )
        }

        #[tokio::test]
        async fn it_discovers_a_peer() {
            let shutdown = Shutdown::new();
            let (mut dht, node_identity, connectivity_mock, discovery_mock, _) = setup(shutdown.to_signal()).await;
            let peer = make_peer();
            discovery_mock.set_discover_peer_response(peer.clone());
            let (conn1, _, _, _) = create_peer_connection_mock_pair(node_identity.to_peer(), peer.clone()).await;
            connectivity_mock.add_active_connection(conn1).await;

            let conn = dht.dial_or_discover_peer(peer.public_key).await.unwrap();
            assert_eq!(*conn.peer_node_id(), peer.node_id);
            assert_eq!(discovery_mock.call_count(), 1);
        }

        #[tokio::test]
        async fn it_gets_active_peer_connection() {
            let shutdown = Shutdown::new();
            let (mut dht, node_identity, connectivity_mock, discovery_mock, peer_manager) =
                setup(shutdown.to_signal()).await;
            let peer = make_peer();
            peer_manager.add_or_update_peer(peer.clone()).await.unwrap();
            let (conn1, _, _, _) = create_peer_connection_mock_pair(node_identity.to_peer(), peer.clone()).await;
            connectivity_mock.add_active_connection(conn1).await;

            let conn = dht.dial_or_discover_peer(peer.public_key).await.unwrap();
            assert_eq!(*conn.peer_node_id(), peer.node_id);
            assert_eq!(discovery_mock.call_count(), 0);
            assert_eq!(connectivity_mock.call_count().await, 1);
        }

        #[tokio::test]
        async fn it_errors_if_discovery_fails_for_unknown_peer() {
            let shutdown = Shutdown::new();
            let (mut dht, _, connectivity_mock, discovery_mock, _) = setup(shutdown.to_signal()).await;
            let peer = make_peer();
            let _result = dht.dial_or_discover_peer(peer.public_key.clone()).await.unwrap_err();
            assert_eq!(discovery_mock.call_count(), 1);
            assert_eq!(connectivity_mock.call_count().await, 0);
        }
    }

    /// Below the decryption layer's canonical-signature check, the dedup layer still keys a signed message on its
    /// canonical signature, so a copy with a re-encoded signature is a duplicate.
    #[tokio::test]
    async fn dedup_layer_dedups_reencoded_signature() {
        use tari_comms::{pipeline::PipelineError, wrap_in_envelope_body};
        use tower::{Layer, Service};

        use crate::{
            dedup::DedupLayer,
            envelope::DhtMessageFlags,
            inbound::DecryptedDhtMessage,
            test_utils::{make_dht_inbound_message, service_spy},
        };

        let node_identity = make_node_identity();
        let (connectivity_manager, mock) = create_connectivity_mock();
        mock.spawn();
        let (out_tx, _) = mpsc::unbounded_channel();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let requester = DhtRequester::new(actor_tx);
        let (discovery, _) = create_dht_discovery_mock(Duration::from_secs(10));
        let shutdown = Shutdown::new();
        DhtActor::new(
            Arc::new(DhtConfig::default_local_test()),
            db_connection(),
            node_identity.clone(),
            build_peer_manager(),
            connectivity_manager,
            OutboundMessageRequester::new(out_tx),
            actor_rx,
            discovery,
            shutdown.to_signal(),
        )
        .spawn();

        let spy = service_spy();
        let mut dedup = DedupLayer::new(requester, 1).layer(spy.to_service::<PipelineError>());
        let honest = make_dht_inbound_message(
            &node_identity,
            &b"signed".to_vec(),
            DhtMessageFlags::empty(),
            true,
            false,
        )
        .unwrap();
        let mut reencoded = honest.clone();
        reencoded.dht_header.message_signature.extend_from_slice(&[0x78, 0x01]);

        for msg in [honest, reencoded] {
            let decrypted = DecryptedDhtMessage::succeeded(wrap_in_envelope_body!(vec![]), None, msg);
            dedup.call(decrypted).await.unwrap();
        }
        assert_eq!(spy.call_count(), 1);
    }

    /// A dedup cache that cannot be written must not wave messages through: the actor replies with a hit count no
    /// `allowed_message_occurrences` can admit, and the dedup middleware discards the message.
    #[tokio::test]
    async fn dedup_db_error_discards_message() {
        use diesel::connection::SimpleConnection;
        use tari_comms::{Bytes, message::InboundMessage, pipeline::PipelineError, wrap_in_envelope_body};
        use tower::{Layer, Service, ServiceExt, service_fn};

        use crate::{
            connectivity::{FloodSeries, MetricsCollector},
            dedup::DedupLayer,
            envelope::DhtMessageFlags,
            inbound::{DecryptedDhtMessage, MetricsLayer},
            test_utils::{make_dht_inbound_message, service_spy},
        };

        let node_identity = make_node_identity();
        let peer_manager = build_peer_manager();
        let (connectivity_manager, mock) = create_connectivity_mock();
        mock.spawn();
        let (out_tx, _) = mpsc::unbounded_channel();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let mut requester = DhtRequester::new(actor_tx);
        let (discovery, _) = create_dht_discovery_mock(Duration::from_secs(10));
        let outbound_requester = OutboundMessageRequester::new(out_tx);
        let shutdown = Shutdown::new();
        let conn = db_connection();
        let actor = DhtActor::new(
            Arc::new(DhtConfig::default_local_test()),
            conn.clone(),
            node_identity.clone(),
            peer_manager,
            connectivity_manager,
            outbound_requester,
            actor_rx,
            discovery,
            shutdown.to_signal(),
        );
        actor.spawn();

        conn.get_pooled_connection()
            .unwrap()
            .batch_execute("DROP TABLE dedup_cache;")
            .unwrap();

        let (num_hits, from_first_sender) = requester
            .add_message_to_dedup_cache(vec![1u8, 2, 3], CommsPublicKey::default(), None, true)
            .await
            .unwrap();
        assert_eq!(num_hits, u32::MAX);
        assert!(!from_first_sender);

        let spy = service_spy();
        let dedup = DedupLayer::new(requester, 1).layer(spy.to_service::<PipelineError>());
        let inbound_message =
            make_dht_inbound_message(&node_identity, &vec![], DhtMessageFlags::empty(), false, false).unwrap();
        let decrypted_msg = DecryptedDhtMessage::succeeded(wrap_in_envelope_body!(vec![]), None, inbound_message);
        // The message goes through the flood-ban metric, as in the inbound pipeline
        let mut collector = MetricsCollector::spawn(11, Duration::from_secs(60));
        let mut service = MetricsLayer::new(collector.clone()).layer(service_fn(move |_: InboundMessage| {
            dedup.clone().oneshot(decrypted_msg.clone())
        }));
        service
            .call(InboundMessage::new(node_identity.node_id().clone(), Bytes::new()))
            .await
            .unwrap();
        assert_eq!(spy.call_count(), 0);

        // Whether it was a duplicate is unknown, so it counts in the forwarded series
        let source = node_identity.node_id().clone();
        let ts = collector
            .get_messages_received_timeseries(source.clone(), FloodSeries::Forwarded)
            .await
            .unwrap();
        assert_eq!(ts.count(), 1);
        let ts = collector
            .get_messages_received_timeseries(source, FloodSeries::Own)
            .await
            .unwrap();
        assert_eq!(ts.count(), 0);
    }

    #[tokio::test]
    async fn insert_message_signature() {
        let node_identity = make_node_identity();
        let peer_manager = build_peer_manager();
        let (connectivity_manager, mock) = create_connectivity_mock();
        mock.spawn();
        let (out_tx, _) = mpsc::unbounded_channel();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let mut requester = DhtRequester::new(actor_tx);
        let (discovery, _) = create_dht_discovery_mock(Duration::from_secs(10));
        let outbound_requester = OutboundMessageRequester::new(out_tx);
        let shutdown = Shutdown::new();
        let actor = DhtActor::new(
            Arc::new(DhtConfig::default_local_test()),
            db_connection(),
            node_identity,
            peer_manager,
            connectivity_manager,
            outbound_requester,
            actor_rx,
            discovery,
            shutdown.to_signal(),
        );

        actor.spawn();

        let signature = vec![1u8, 2, 3];
        let (num_hits, _) = requester
            .add_message_to_dedup_cache(signature.clone(), CommsPublicKey::default(), None, true)
            .await
            .unwrap();
        assert_eq!(num_hits, 1);
        let (num_hits, _) = requester
            .add_message_to_dedup_cache(signature, CommsPublicKey::default(), None, true)
            .await
            .unwrap();
        assert_eq!(num_hits, 2);
        let (num_hits, _) = requester
            .add_message_to_dedup_cache(Vec::new(), CommsPublicKey::default(), None, true)
            .await
            .unwrap();
        assert_eq!(num_hits, 1);
    }

    #[tokio::test]
    async fn dedup_cache_cleanup() {
        let node_identity = make_node_identity();
        let peer_manager = build_peer_manager();
        let (connectivity_manager, mock) = create_connectivity_mock();
        mock.spawn();
        let (out_tx, _) = mpsc::unbounded_channel();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let mut requester = DhtRequester::new(actor_tx);
        let outbound_requester = OutboundMessageRequester::new(out_tx);
        let (discovery, _) = create_dht_discovery_mock(Duration::from_secs(10));
        let shutdown = Shutdown::new();
        // Note: This must be equal or larger than the minimum dedup cache capacity for DedupCacheDatabase
        let capacity = 10;
        let mut actor = DhtActor::new(
            Arc::new(DhtConfig {
                dedup_cache_capacity: capacity,
                excluded_dial_addresses: vec![].into(),
                ..Default::default()
            }),
            db_connection(),
            node_identity,
            peer_manager,
            connectivity_manager,
            outbound_requester,
            actor_rx,
            discovery,
            shutdown.to_signal(),
        );

        // Every entry here is young, so let the trim remove young entries
        actor.msg_hash_dedup_cache = actor.msg_hash_dedup_cache.clone().with_min_entry_age(Duration::ZERO);

        // Create signatures for double the dedup cache capacity
        let signatures = (0..(capacity * 2))
            .map(|i| vec![1u8, 2, u8::try_from(i).unwrap()])
            .collect::<Vec<_>>();

        // Pre-populate the dedup cache; everything should be accepted because the cleanup ticker has not run yet
        for key in &signatures {
            let (num_hits, _) = actor
                .msg_hash_dedup_cache
                .add_msg_hash(key, &CommsPublicKey::default(), None, true)
                .unwrap();
            assert_eq!(num_hits, 1);
        }
        // Try to re-insert all; all hashes should have incremented their hit count
        for key in &signatures {
            let (num_hits, _) = actor
                .msg_hash_dedup_cache
                .add_msg_hash(key, &CommsPublicKey::default(), None, true)
                .unwrap();
            assert_eq!(num_hits, 2);
        }

        let dedup_cache_db = actor.msg_hash_dedup_cache.clone();
        // The cleanup ticker starts when the actor is spawned; the first cleanup event will fire fairly soon after the
        // task is running on a thread. To remove this race condition, we trim the cache in the test.
        let num_trimmed = dedup_cache_db.trim_entries().unwrap();
        assert_eq!(num_trimmed, 10);
        actor.spawn();

        // Verify that the last half of the signatures are still present in the cache
        for key in signatures.iter().take(capacity * 2).skip(capacity) {
            let (num_hits, _) = requester
                .add_message_to_dedup_cache(key.clone(), CommsPublicKey::default(), None, true)
                .await
                .unwrap();
            assert_eq!(num_hits, 3);
        }
        // Verify that the first half of the signatures have been removed and can be re-inserted into cache
        for key in signatures.iter().take(capacity) {
            let (num_hits, _) = requester
                .add_message_to_dedup_cache(key.clone(), CommsPublicKey::default(), None, true)
                .await
                .unwrap();
            assert_eq!(num_hits, 1);
        }

        // Trim the database of excess entries
        dedup_cache_db.trim_entries().unwrap();

        // Verify that the last half of the signatures have been removed and can be re-inserted into cache
        for key in signatures.iter().take(capacity * 2).skip(capacity) {
            let (num_hits, _) = requester
                .add_message_to_dedup_cache(key.clone(), CommsPublicKey::default(), None, true)
                .await
                .unwrap();
            assert_eq!(num_hits, 1);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn test_select_peers() {
        let node_identity = make_node_identity();
        let this_peer = create_good_standing_peer(node_identity.as_ref());
        let peer_manager = build_peer_manager_with_node_identity(&node_identity);

        let client_node_identity = make_client_identity();
        let client_peer = create_good_standing_peer(client_node_identity.as_ref());
        peer_manager.add_or_update_peer(client_peer.clone()).await.unwrap();

        let (connectivity_manager, mock) = create_connectivity_mock();
        let connectivity_manager_mock_state = mock.get_shared_state();
        mock.spawn();

        let (discovery, _) = create_dht_discovery_mock(Duration::from_secs(10));
        let (conn_in, _, conn_out, _) = create_peer_connection_mock_pair(client_peer.clone(), this_peer.clone()).await;
        connectivity_manager_mock_state.add_active_connection(conn_in).await;

        let other_peer = create_good_standing_peer(make_node_identity().as_ref());
        peer_manager.add_or_update_peer(other_peer).await.unwrap();

        let (out_tx, _) = mpsc::unbounded_channel();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let mut requester = DhtRequester::new(actor_tx);
        let outbound_requester = OutboundMessageRequester::new(out_tx);
        let shutdown = Shutdown::new();
        let actor = DhtActor::new(
            Arc::new(DhtConfig::default_local_test()),
            db_connection(),
            Arc::clone(&node_identity),
            peer_manager.clone(),
            connectivity_manager,
            outbound_requester,
            actor_rx,
            discovery,
            shutdown.to_signal(),
        );

        actor.spawn();

        let peers = requester
            .select_peers(BroadcastStrategy::Broadcast(Vec::new()))
            .await
            .unwrap();

        assert_eq!(peers.len(), 0);

        connectivity_manager_mock_state
            .set_selected_connections(vec![conn_out.clone()])
            .await;

        let peers = requester
            .select_peers(BroadcastStrategy::Broadcast(Vec::new()))
            .await
            .unwrap();
        assert_eq!(peers.len(), 1);

        let peers = requester
            .select_peers(BroadcastStrategy::Propagate(NodeDestination::Unknown, Vec::new()))
            .await
            .unwrap();
        assert_eq!(peers.len(), 1);

        let peers = requester
            .select_peers(BroadcastStrategy::Propagate(
                node_identity.public_key().clone().into(),
                Vec::new(),
            ))
            .await
            .unwrap();
        assert_eq!(peers.len(), 1);

        let peers = requester
            .select_peers(BroadcastStrategy::DirectNodeId(Box::new(
                client_node_identity.node_id().clone(),
            )))
            .await
            .unwrap();

        assert_eq!(peers.len(), 1);
    }

    #[tokio::test]
    async fn get_and_set_metadata() {
        let node_identity = make_node_identity();
        let peer_manager = build_peer_manager();
        let (out_tx, _out_rx) = mpsc::unbounded_channel();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let (connectivity_manager, mock) = create_connectivity_mock();
        mock.spawn();
        let mut requester = DhtRequester::new(actor_tx);
        let (discovery, _) = create_dht_discovery_mock(Duration::from_secs(10));
        let outbound_requester = OutboundMessageRequester::new(out_tx);
        let shutdown = Shutdown::new();
        let actor = DhtActor::new(
            Arc::new(DhtConfig::default_local_test()),
            db_connection(),
            node_identity,
            peer_manager,
            connectivity_manager,
            outbound_requester,
            actor_rx,
            discovery,
            shutdown.to_signal(),
        );

        actor.spawn();

        assert!(
            requester
                .get_metadata::<DateTime<Utc>>(DhtMetadataKey::OfflineTimestamp)
                .await
                .unwrap()
                .is_none()
        );
        let ts = Utc::now();
        requester
            .set_metadata(DhtMetadataKey::OfflineTimestamp, ts)
            .await
            .unwrap();

        let got_ts = requester
            .get_metadata::<DateTime<Utc>>(DhtMetadataKey::OfflineTimestamp)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got_ts, ts);

        // Check upsert
        let ts = Utc::now().checked_add_signed(chrono::Duration::seconds(123)).unwrap();
        requester
            .set_metadata(DhtMetadataKey::OfflineTimestamp, ts)
            .await
            .unwrap();

        let got_ts = requester
            .get_metadata::<DateTime<Utc>>(DhtMetadataKey::OfflineTimestamp)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got_ts, ts);

        shutdown.trigger();
    }

    #[tokio::test]
    async fn excluded_dial_addresses_allow_own_join_and_handle_empty_or_excluded_targets() {
        let node_identity = Arc::new(NodeIdentity::random(
            &mut rand::rng(),
            "/ip4/127.0.0.1/tcp/18189".parse().unwrap(),
            tari_comms::peer_manager::PeerFeatures::COMMUNICATION_NODE,
        ));
        let peer_manager = build_peer_manager_with_node_identity(&node_identity);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        let (connectivity_manager, mock) = create_connectivity_mock();
        let connectivity_mock = mock.spawn();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let mut requester = DhtRequester::new(actor_tx);
        let (discovery, discovery_mock) = create_dht_discovery_mock(Duration::from_secs(10));
        let discovery_state = discovery_mock.get_shared_state();
        discovery_mock.spawn();
        let shutdown = Shutdown::new();

        let config = Arc::new(DhtConfig {
            excluded_dial_addresses: vec!["/ip4/127.0.0.1/tcp/9999".parse().unwrap()].into(),
            ..DhtConfig::default_local_test()
        });
        DhtActor::new(
            config.clone(),
            db_connection(),
            node_identity.clone(),
            peer_manager.clone(),
            connectivity_manager.clone(),
            OutboundMessageRequester::new(out_tx),
            actor_rx,
            discovery,
            shutdown.to_signal(),
        )
        .spawn();

        requester.send_join().await.unwrap();
        let (params, _) = tokio::time::timeout(Duration::from_secs(2), out_rx.recv())
            .await
            .expect("Join message should be broadcast when own address is not excluded")
            .map(|req| unwrap_oms_send_msg!(req))
            .unwrap();
        assert_eq!(params.dht_message_type, DhtMessageType::Join);

        let unknown = make_node_identity();
        let empty = DhtActor::select_peers(
            &config,
            node_identity.clone(),
            peer_manager.clone(),
            connectivity_manager.clone(),
            BroadcastStrategy::DirectPublicKey(Box::new(unknown.public_key().clone())),
        )
        .await
        .unwrap();
        assert!(empty.is_empty());

        let peer_at = |addr: &str| {
            NodeIdentity::random(
                &mut rand::rng(),
                addr.parse().unwrap(),
                tari_comms::peer_manager::PeerFeatures::COMMUNICATION_NODE,
            )
            .to_peer()
        };
        let reachable = peer_at("/ip4/127.0.0.1/tcp/18190");
        peer_manager.add_or_update_peer(reachable.clone()).await.unwrap();
        let (conn, _, _, _) = create_peer_connection_mock_pair(node_identity.to_peer(), reachable.clone()).await;
        connectivity_mock.add_active_connection(conn).await;
        let dialled = requester
            .dial_or_discover_peer(reachable.public_key.clone())
            .await
            .unwrap();
        assert_eq!(*dialled.peer_node_id(), reachable.node_id);

        let excluded = peer_at("/ip4/127.0.0.1/tcp/9999");
        peer_manager.add_or_update_peer(excluded.clone()).await.unwrap();
        let err = requester.dial_or_discover_peer(excluded.public_key).await.unwrap_err();
        assert!(matches!(err, DhtActorError::AllPeerAddressesAreExcluded), "got {err:?}");
        assert_eq!(discovery_state.call_count(), 0);

        // When our own public address is excluded, `broadcast_join` and `dial_or_discover_peer` return
        // `AllPeerAddressesAreExcluded` cleanly instead of `PeerNotFound` or `ReplyCanceled`.
        let self_excluded = vec!["/ip4/127.0.0.1/tcp/18189".parse::<MultiaddrRange>().unwrap()];
        let (self_out_tx, mut self_out_rx) = mpsc::unbounded_channel();
        let err = DhtActor::broadcast_join(
            node_identity.clone(),
            self_excluded.clone(),
            OutboundMessageRequester::new(self_out_tx),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, DhtActorError::AllPeerAddressesAreExcluded));
        assert!(self_out_rx.try_recv().is_err());
        assert!(matches!(
            DhtActor::check_own_addresses_excluded(&self_excluded, &node_identity),
            Err(DhtActorError::AllPeerAddressesAreExcluded)
        ));

        shutdown.trigger();
    }

    #[tokio::test]
    async fn excluded_dial_addresses_reuse_open_connection_before_and_after_discovery() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use crate::discovery::DhtDiscoveryRequest;

        let node_identity = Arc::new(NodeIdentity::random(
            &mut rand::rng(),
            "/ip4/127.0.0.1/tcp/18189".parse().unwrap(),
            tari_comms::peer_manager::PeerFeatures::COMMUNICATION_NODE,
        ));
        let peer_manager = build_peer_manager_with_node_identity(&node_identity);
        let (out_tx, _out_rx) = mpsc::unbounded_channel();
        let (connectivity_manager, mock) = create_connectivity_mock();
        let connectivity_mock = mock.spawn();
        let (actor_tx, actor_rx) = mpsc::unbounded_channel();
        let mut requester = DhtRequester::new(actor_tx);
        let (discovery_tx, mut discovery_rx) = mpsc::channel(4);
        let discovery = DhtDiscoveryRequester::new(discovery_tx, Duration::from_secs(10));
        let shutdown = Shutdown::new();

        let peer_with_excluded_addr = || {
            NodeIdentity::random(
                &mut rand::rng(),
                "/ip4/127.0.0.1/tcp/9999".parse().unwrap(),
                tari_comms::peer_manager::PeerFeatures::COMMUNICATION_NODE,
            )
            .to_peer()
        };

        let inbound_discovered = peer_with_excluded_addr();
        let discovery_calls = Arc::new(AtomicUsize::new(0));
        let discovery_calls_task = discovery_calls.clone();
        let peer_manager_task = peer_manager.clone();
        let connectivity_mock_task = connectivity_mock.clone();
        let node_identity_task = node_identity.clone();
        let inbound_discovered_task = inbound_discovered.clone();
        task::spawn(async move {
            while let Some(req) = discovery_rx.recv().await {
                if let DhtDiscoveryRequest::DiscoverPeer(_, _, reply_tx) = req {
                    discovery_calls_task.fetch_add(1, Ordering::SeqCst);
                    peer_manager_task
                        .add_or_update_peer(inbound_discovered_task.clone())
                        .await
                        .unwrap();
                    let (conn, _, _, _) =
                        create_peer_connection_mock_pair(node_identity_task.to_peer(), inbound_discovered_task.clone())
                            .await;
                    connectivity_mock_task.add_active_connection(conn).await;
                    let _result = reply_tx.send(Ok(inbound_discovered_task.clone()));
                }
            }
        });

        let config = Arc::new(DhtConfig {
            excluded_dial_addresses: vec!["/ip4/127.0.0.1/tcp/9999".parse().unwrap()].into(),
            ..DhtConfig::default_local_test()
        });
        DhtActor::new(
            config,
            db_connection(),
            node_identity.clone(),
            peer_manager.clone(),
            connectivity_manager,
            OutboundMessageRequester::new(out_tx),
            actor_rx,
            discovery,
            shutdown.to_signal(),
        )
        .spawn();

        // 1. Already-known peer advertising only excluded addresses reuses its open connection without discovery.
        let inbound_known = peer_with_excluded_addr();
        peer_manager.add_or_update_peer(inbound_known.clone()).await.unwrap();
        let (conn_known, _, _, _) =
            create_peer_connection_mock_pair(node_identity.to_peer(), inbound_known.clone()).await;
        connectivity_mock.add_active_connection(conn_known).await;

        let reused = requester
            .dial_or_discover_peer(inbound_known.public_key.clone())
            .await
            .unwrap();
        assert_eq!(*reused.peer_node_id(), inbound_known.node_id);
        assert_eq!(discovery_calls.load(Ordering::SeqCst), 0);

        // Once that connection closes, dialing the excluded address is still rejected.
        connectivity_mock.remove_active_connection(&inbound_known.node_id).await;
        let err = requester
            .dial_or_discover_peer(inbound_known.public_key)
            .await
            .unwrap_err();
        assert!(matches!(err, DhtActorError::AllPeerAddressesAreExcluded), "got {err:?}");
        assert_eq!(discovery_calls.load(Ordering::SeqCst), 0);

        // 2. Unknown peer that connects inbound during discovery while advertising only excluded addresses also reuses
        //    the open connection after discovery completes.
        let reused_after_discovery = requester
            .dial_or_discover_peer(inbound_discovered.public_key)
            .await
            .unwrap();
        assert_eq!(*reused_after_discovery.peer_node_id(), inbound_discovered.node_id);
        assert_eq!(discovery_calls.load(Ordering::SeqCst), 1);

        shutdown.trigger();
    }
}
