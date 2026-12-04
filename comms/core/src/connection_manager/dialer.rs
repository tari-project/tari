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

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::{
    FutureExt,
    future,
    future::{BoxFuture, Either},
    pin_mut,
    stream::FuturesUnordered,
};
use log::*;
use tari_shutdown::{Shutdown, ShutdownSignal};
use tari_utilities::hex::Hex;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time,
};
use tokio_stream::StreamExt;
use tracing::{Instrument, Level, span};

use super::{
    PeerConnectionInfo,
    direction::ConnectionDirection,
    error::ConnectionManagerError,
    peer_connection::PeerConnection,
};
#[cfg(feature = "metrics")]
use crate::connection_manager::metrics;
use crate::{
    Minimized,
    backoff::Backoff,
    connection_manager::{
        common::{self, ValidatedPeerIdentityExchange},
        dial_state::DialState,
        manager::{ConnectionManagerConfig, ConnectionManagerEvent},
        peer_connection,
    },
    multiaddr::Multiaddr,
    multiplexing::{WriteStallSocket, Yamux},
    net_address::{DialAddressPolicy, MultiaddrRange, MultiaddressesWithStats, PeerAddressSource},
    noise::{NoiseConfig, NoiseSocket},
    peer_manager::{NodeId, NodeIdentity, PEER_LOOKUP_TIMEOUT, Peer, PeerManager},
    protocol::{IdentityProtocolError, ProtocolId},
    transports::Transport,
    types::{CommsPublicKey, TransportProtocol},
};

const LOG_TARGET: &str = "comms::connection_manager::dialer";

/// Records the outcome of the socket upgrade procedure on the dialled address.
///
/// Only a fully established connection marks the address seen and records its timings. A cancelled dial (e.g. the
/// peer's own inbound connection won the tie-break) says nothing about the address and records nothing, the same as a
/// cancel during the dial itself. Any other failure records a failed connection attempt.
fn record_upgrade_outcome<T>(
    addresses: &mut MultiaddressesWithStats,
    addr: &Multiaddr,
    timings: DialTimings,
    result: &Result<T, ConnectionManagerError>,
) {
    match result {
        Ok(_) => {
            addresses.mark_last_seen_now(addr);
            addresses.update_address_stats(addr, |a| {
                // Initial dial time can be much slower due to tor discovery.
                a.update_initial_dial_time(timings.initial_dial_time);
                a.update_latency(timings.noise_upgrade_time);
            });
        },
        Err(ConnectionManagerError::DialCancelled) => {},
        Err(err) => {
            addresses.mark_failed_connection_attempt(addr, err.to_string());
        },
    }
}

/// Maximum time the dialer will wait for space on the ConnectionManager's event channel before it
/// gives up and drops the event.
///
/// This wait MUST be bounded. The ConnectionManager can itself be parked awaiting space on the
/// dialer's request channel (see `send_dialer_request`), and if both actors park on each other's
/// full channel neither `select!` can drain the other: the dialer stops accepting dial requests,
/// the ConnectionManager stops draining dial results, and the node stays isolated until it is
/// restarted. Bounding the wait guarantees the dialer returns to its select loop and drains
/// `request_rx`, which is what lets the ConnectionManager make progress again.
const CONN_MAN_NOTIFY_TIMEOUT: Duration = Duration::from_secs(10);

type DialResult<TSocket> = Result<(NoiseSocket<TSocket>, Multiaddr, DialTimings), ConnectionManagerError>;

/// Timings measured while dialling an address. They are only recorded on the address once the connection is fully
/// established, so a peer that completes Noise and then stalls does not look recently seen.
#[derive(Debug, Clone, Copy)]
struct DialTimings {
    initial_dial_time: Duration,
    noise_upgrade_time: Duration,
}
type DialFuturesUnordered = FuturesUnordered<
    BoxFuture<
        'static,
        (
            DialState,
            Result<(PeerConnection, ValidatedPeerIdentityExchange), ConnectionManagerError>,
        ),
    >,
>;

#[derive(Debug)]
pub(crate) enum DialerRequest {
    Dial(
        Box<Peer>,
        Option<oneshot::Sender<Result<PeerConnection, ConnectionManagerError>>>,
    ),
    CancelPendingDial(NodeId),
    NotifyNewInboundConnection(Box<PeerConnection>),
}

type DialReplyTx = oneshot::Sender<Result<PeerConnection, ConnectionManagerError>>;

struct ActiveDial {
    id: u64,
    cancel_signal: Shutdown,
    reply_txs: Vec<DialReplyTx>,
}

/// Responsible for dialing peers on the given transport.
pub struct Dialer<TTransport, TBackoff> {
    config: ConnectionManagerConfig,
    peer_manager: Arc<PeerManager>,
    node_identity: Arc<NodeIdentity>,
    transport: TTransport,
    noise_config: NoiseConfig,
    backoff: Arc<TBackoff>,
    request_rx: mpsc::Receiver<DialerRequest>,
    active_dials: HashMap<NodeId, ActiveDial>,
    cancelled_dials: HashMap<u64, Vec<DialReplyTx>>,
    next_dial_id: u64,
    conn_man_notifier: mpsc::Sender<ConnectionManagerEvent>,
    shutdown: Option<ShutdownSignal>,
    our_supported_protocols: Arc<Vec<ProtocolId>>,
}

impl<TTransport, TBackoff> Dialer<TTransport, TBackoff>
where
    TTransport: Transport + Unpin + Send + Sync + Clone + 'static,
    TTransport::Output: AsyncRead + AsyncWrite + Send + Sync + Unpin + 'static,
    TBackoff: Backoff + Send + Sync + 'static,
{
    pub(crate) fn new(
        config: ConnectionManagerConfig,
        node_identity: Arc<NodeIdentity>,
        peer_manager: Arc<PeerManager>,
        transport: TTransport,
        noise_config: NoiseConfig,
        backoff: TBackoff,
        request_rx: mpsc::Receiver<DialerRequest>,
        conn_man_notifier: mpsc::Sender<ConnectionManagerEvent>,
        shutdown: ShutdownSignal,
    ) -> Self {
        Self {
            config,
            node_identity,
            peer_manager,
            transport,
            noise_config,
            backoff: Arc::new(backoff),
            request_rx,
            active_dials: Default::default(),
            cancelled_dials: Default::default(),
            next_dial_id: 0,
            conn_man_notifier,
            shutdown: Some(shutdown),
            our_supported_protocols: Arc::new(Vec::new()),
        }
    }

    /// Set the supported protocols of this node to send to peers during the peer identity exchange
    pub fn set_supported_protocols(&mut self, our_supported_protocols: Vec<ProtocolId>) -> &mut Self {
        self.our_supported_protocols = Arc::new(our_supported_protocols);
        self
    }

    pub fn spawn(self) -> JoinHandle<()> {
        tokio::spawn(self.run())
    }

    pub async fn run(mut self) {
        let mut pending_dials = FuturesUnordered::new();
        let mut shutdown = self
            .shutdown
            .take()
            .expect("Establisher initialized without a shutdown");
        debug!(target: LOG_TARGET, "Connection dialer started");
        loop {
            tokio::select! {
                // Biased ordering is used because we already have the futures polled here in a fair order, and so wish to
                // forgo the minor cost of the random ordering
                biased;

                _ = &mut shutdown => {
                    info!(target: LOG_TARGET, "Connection dialer shutting down because the shutdown signal was received");
                    self.cancel_all_dials();
                    break;
                }
                Some((dial_state, dial_result)) = pending_dials.next() => {
                    self.handle_dial_result(dial_state, dial_result).await;
                }
                Some(request) = self.request_rx.recv() => self.handle_request(&mut pending_dials, request),
            }
        }
    }

    fn handle_request(&mut self, pending_dials: &mut DialFuturesUnordered, request: DialerRequest) {
        use DialerRequest::{CancelPendingDial, Dial, NotifyNewInboundConnection};
        debug!(target: LOG_TARGET, "Connection dialer got request: {request:?}");

        match request {
            Dial(peer, reply_tx) => {
                self.handle_dial_peer_request(pending_dials, peer, reply_tx);
            },
            CancelPendingDial(peer_id) => {
                self.cancel_dial(&peer_id);
            },

            NotifyNewInboundConnection(conn) => {
                if conn.is_connected() {
                    self.resolve_pending_dials(*conn);
                }
            },
        }
    }

    fn cancel_dial(&mut self, peer_id: &NodeId) {
        if let Some(active) = self.active_dials.remove(peer_id) {
            active.cancel_signal.trigger();
            self.cancelled_dials.insert(active.id, active.reply_txs);
        }
    }

    fn resolve_pending_dials(&mut self, conn: PeerConnection) {
        let peer = conn.peer_node_id().clone();
        if let Some(active) = self.active_dials.remove(&peer) {
            Self::send_dial_replies(&peer, active.reply_txs, Ok(conn));
            active.cancel_signal.trigger();
        }
    }

    fn cancel_all_dials(&mut self) {
        debug!(
            target: LOG_TARGET,
            "Cancelling {} pending dial(s)",
            self.active_dials.len()
        );
        self.active_dials.drain().for_each(|(_, active)| {
            active.cancel_signal.trigger();
        });
        self.cancelled_dials.clear();
    }

    fn disconnect_superseded_connection(mut conn: PeerConnection) {
        tokio::spawn(async move {
            let _result = conn
                .disconnect_silent(Minimized::Yes, "Dialer superseded connection")
                .await;
        });
    }

    async fn handle_dial_result(
        &mut self,
        mut dial_state: DialState,
        dial_result: Result<(PeerConnection, ValidatedPeerIdentityExchange), ConnectionManagerError>,
    ) {
        let node_id = dial_state.peer().node_id.clone();
        let is_current_active = self
            .active_dials
            .get(&node_id)
            .is_some_and(|active| active.id == dial_state.id());

        if !is_current_active {
            if let Some(reply_txs) = self.cancelled_dials.remove(&dial_state.id()) {
                let err = match dial_result {
                    Ok((conn, _)) => {
                        Self::disconnect_superseded_connection(conn);
                        ConnectionManagerError::DialCancelled
                    },
                    Err(err) => err,
                };
                debug!(
                    target: LOG_TARGET,
                    "Cancelled dial to peer '{node_id}' finished with '{err:?}'"
                );
                self.notify_connection_manager(ConnectionManagerEvent::PeerConnectFailed(node_id.clone(), err.clone()))
                    .await;
                Self::send_dial_replies(&node_id, reply_txs, Err(err));
            } else if let Ok((conn, _)) = dial_result {
                // Resolved by an inbound connection (or shutdown) before the outbound upgrade noticed cancellation.
                Self::disconnect_superseded_connection(conn);
            } else {
                // Already resolved by an inbound connection or shutdown; nothing left to report.
            }
            return;
        }

        let active = self
            .active_dials
            .remove(&node_id)
            .expect("verified active dial matches dial_state.id()");

        #[cfg(feature = "metrics")]
        metrics::pending_connections(ConnectionDirection::Outbound).inc();

        match dial_result {
            Ok((conn, peer_identity)) => {
                // try save the peer back to the peer manager
                let peer = dial_state.peer_mut();
                let claim_is_not_older = peer
                    .addresses
                    .newest_claim_updated_at()
                    .is_none_or(|newest| peer_identity.claim.signature.updated_at() >= newest);
                peer.update_addresses(
                    &peer_identity.permitted_addresses,
                    &PeerAddressSource::FromPeerConnection {
                        peer_identity_claim: peer_identity.claim.clone(),
                    },
                );
                if claim_is_not_older {
                    peer.features = peer_identity.claim.features;
                }
                peer.supported_protocols = peer_identity.metadata.supported_protocols;
                peer.user_agent = peer_identity.metadata.user_agent;

                debug!(target: LOG_TARGET, "Successfully dialed peer '{node_id}'");
                self.notify_connection_manager(ConnectionManagerEvent::PeerConnected(conn.clone().into()))
                    .await;

                Self::send_dial_replies(&node_id, active.reply_txs, Ok(conn));
            },
            Err(err) => {
                debug!(
                    target: LOG_TARGET,
                    "Failed to dial peer '{node_id}' because '{err:?}'"
                );
                self.notify_connection_manager(ConnectionManagerEvent::PeerConnectFailed(node_id.clone(), err.clone()))
                    .await;

                Self::send_dial_replies(&node_id, active.reply_txs, Err(err));
            },
        }

        // Bounded, because this write-back sits on the dialer's `select!` loop: every failed dial
        // writes the peer back, so under a dial storm this is exactly where the dialer used to wedge.
        // The write still completes on the blocking pool if it overruns - we just stop waiting for it
        // and carry on servicing dial requests.
        let write_back = time::timeout(
            PEER_LOOKUP_TIMEOUT,
            self.peer_manager.add_or_update_peer(dial_state.peer().clone()),
        )
        .await;
        match write_back {
            Ok(Ok(_)) => {},
            Ok(Err(e)) => {
                error!(target: LOG_TARGET, "Could not update peer data: {e}");
            },
            Err(_) => {
                warn!(
                    target: LOG_TARGET,
                    "Peer write-back for '{node_id}' exceeded {PEER_LOOKUP_TIMEOUT:.0?}; it will complete in the \
                     background. The peer database is slow."
                );
            },
        }

        #[cfg(feature = "metrics")]
        metrics::pending_connections(ConnectionDirection::Outbound).dec();
    }

    /// Publish an event to the ConnectionManager without parking the dialer indefinitely.
    ///
    /// The fast path is a non-blocking `try_send`. If the ConnectionManager's event channel is full
    /// we fall back to a *bounded* wait rather than an unbounded one — see
    /// [`CONN_MAN_NOTIFY_TIMEOUT`] for why that bound is load-bearing.
    pub async fn notify_connection_manager(&mut self, event: ConnectionManagerEvent) {
        let event = match self.conn_man_notifier.try_send(event) {
            Ok(_) => return,
            Err(mpsc::error::TrySendError::Full(event)) => {
                warn!(
                    target: LOG_TARGET,
                    "ConnectionManager event channel is full. Waiting up to {CONN_MAN_NOTIFY_TIMEOUT:.0?} to publish \
                     '{event}'"
                );
                event
            },
            Err(mpsc::error::TrySendError::Closed(event)) => {
                debug!(
                    target: LOG_TARGET,
                    "Not publishing event '{event}' because the ConnectionManager has shut down"
                );
                return;
            },
        };

        if let Err(err) = self
            .conn_man_notifier
            .send_timeout(event, CONN_MAN_NOTIFY_TIMEOUT)
            .await
        {
            // Dropping the event leaves the ConnectivityManager's pool out of step with reality for
            // this peer, which is bad — but it is recoverable on the next pool refresh, whereas
            // blocking here is not recoverable at all.
            error!(
                target: LOG_TARGET,
                "Dropped ConnectionManager event after waiting {CONN_MAN_NOTIFY_TIMEOUT:.0?}: {err}. The \
                 ConnectionManager is not draining its event channel."
            );
        }
    }

    fn send_dial_replies(
        peer_node_id: &NodeId,
        reply_oneshots: Vec<DialReplyTx>,
        result: Result<PeerConnection, ConnectionManagerError>,
    ) {
        for tx in reply_oneshots {
            log_if_error_fmt!(
                level: debug,
                target: LOG_TARGET,
                tx.send(result.clone()),
                "Failed to send dial result for peer '{}' (requester no longer waiting)",
                peer_node_id.short_str()
            );
        }
    }

    fn handle_dial_peer_request(
        &mut self,
        pending_dials: &mut DialFuturesUnordered,
        peer: Box<Peer>,
        reply_tx: Option<oneshot::Sender<Result<PeerConnection, ConnectionManagerError>>>,
    ) {
        if let Some(active) = self.active_dials.get_mut(&peer.node_id) {
            debug!(
                target: LOG_TARGET,
                "Dial to peer '{}' already pending - adding to wait queue", peer.node_id
            );
            if let Some(reply_tx) = reply_tx {
                active.reply_txs.push(reply_tx);
            }
            return;
        }

        self.next_dial_id = self.next_dial_id.wrapping_add(1);
        let dial_id = self.next_dial_id;
        let transport = self.transport.clone();
        let dial_cancel = Shutdown::new();
        let cancel_signal = dial_cancel.to_signal();
        let mut reply_txs = Vec::new();
        if let Some(reply_tx) = reply_tx {
            reply_txs.push(reply_tx);
        }
        self.active_dials.insert(peer.node_id.clone(), ActiveDial {
            id: dial_id,
            cancel_signal: dial_cancel,
            reply_txs,
        });

        let backoff = Arc::clone(&self.backoff);

        let dial_state = DialState::new(dial_id, peer, cancel_signal);
        let node_identity = Arc::clone(&self.node_identity);
        let conn_man_notifier = self.conn_man_notifier.clone();
        let supported_protocols = self.our_supported_protocols.clone();
        let noise_config = self.noise_config.clone();
        let config = self.config.clone();
        let peer_manager = self.peer_manager.clone();

        let span = span!(Level::TRACE, "handle_dial_peer_request_inner1");
        let dial_fut = async move {
            let (dial_state, dial_result) =
                Self::dial_peer_with_retry(dial_state, noise_config, transport, backoff, &config).await;

            let cancel_signal = dial_state.get_cancel_signal();

            match dial_result {
                Ok((socket, addr, timings)) => {
                    // dial_peer only returns a socket authenticated with the peer's public key
                    let authenticated_public_key = dial_state.peer().public_key.clone();
                    let result = Self::perform_socket_upgrade_procedure(
                        &peer_manager,
                        &node_identity,
                        socket,
                        addr.clone(),
                        authenticated_public_key,
                        conn_man_notifier,
                        supported_protocols,
                        &config,
                        cancel_signal,
                    )
                    .await;

                    let mut dial_state = dial_state;
                    record_upgrade_outcome(&mut dial_state.peer_mut().addresses, &addr, timings, &result);
                    (dial_state, result)
                },
                Err(err) => (dial_state, Err(err)),
            }
        }
        .instrument(span);

        pending_dials.push(dial_fut.boxed());
    }

    fn check_authenticated_public_key(
        socket: &NoiseSocket<WriteStallSocket<TTransport::Output>>,
        expected_public_key: &CommsPublicKey,
    ) -> Result<CommsPublicKey, ConnectionManagerError> {
        let authenticated_public_key = socket
            .get_remote_public_key()
            .ok_or(ConnectionManagerError::InvalidStaticPublicKey)?;

        if &authenticated_public_key != expected_public_key {
            return Err(ConnectionManagerError::DialedPublicKeyMismatch {
                authenticated_pk: authenticated_public_key.to_hex(),
                expected_pk: expected_public_key.to_hex(),
            });
        }

        Ok(authenticated_public_key)
    }

    async fn perform_socket_upgrade_procedure(
        peer_manager: &PeerManager,
        node_identity: &NodeIdentity,
        mut socket: NoiseSocket<WriteStallSocket<TTransport::Output>>,
        dialed_addr: Multiaddr,
        authenticated_public_key: CommsPublicKey,
        conn_man_notifier: mpsc::Sender<ConnectionManagerEvent>,
        our_supported_protocols: Arc<Vec<ProtocolId>>,
        config: &ConnectionManagerConfig,
        cancel_signal: ShutdownSignal,
    ) -> Result<(PeerConnection, ValidatedPeerIdentityExchange), ConnectionManagerError> {
        static CONNECTION_DIRECTION: ConnectionDirection = ConnectionDirection::Outbound;
        if cancel_signal.is_triggered() {
            return Err(ConnectionManagerError::DialCancelled);
        }

        let peer_node_id = NodeId::from_public_key(&authenticated_public_key);
        let ban_check = tokio::select! {
            res = time::timeout(PEER_LOOKUP_TIMEOUT, peer_manager.is_peer_banned(&peer_node_id)) => res,
            _ = cancel_signal.clone() => return Err(ConnectionManagerError::DialCancelled),
        };
        if let Ok(Ok(true)) = ban_check {
            return Err(ConnectionManagerError::PeerBanned);
        }

        debug!(
            target: LOG_TARGET,
            "Starting peer identity exchange for peer with public key '{authenticated_public_key}'"
        );

        let peer_identity_result = tokio::select! {
            res = common::perform_identity_exchange(
                &mut socket,
                node_identity,
                &*our_supported_protocols,
                config.network_info.clone(),
            ) => res,
            _ = cancel_signal.clone() => return Err(ConnectionManagerError::DialCancelled),
        };

        let peer_identity = match peer_identity_result {
            // We gave up waiting on a peer we dialled, which may be our own slow link: not the peer's offence
            Err(err @ ConnectionManagerError::IdentityProtocolError(IdentityProtocolError::Timeout)) => {
                return Err(err);
            },
            result => common::ban_on_offence(peer_manager, &authenticated_public_key, result).await?,
        };

        if cancel_signal.is_triggered() {
            return Err(ConnectionManagerError::DialCancelled);
        }

        let peer_identity_result = common::validate_peer_identity_message(
            &config.peer_validation_config,
            &authenticated_public_key,
            peer_identity,
        );
        let peer_identity =
            common::ban_on_offence(peer_manager, &authenticated_public_key, peer_identity_result).await?;

        if cancel_signal.is_triggered() {
            return Err(ConnectionManagerError::DialCancelled);
        }

        let peer_connection_info = PeerConnectionInfo::new(
            Some(authenticated_public_key.clone()),
            Some(peer_identity.claim.features),
            Some(peer_identity.metadata.user_agent.clone()),
        );
        let write_stall = socket.get_ref().write_stall();
        let muxer =
            Yamux::upgrade_connection_with_write_stall(socket, CONNECTION_DIRECTION, peer_connection_info, write_stall)
                .map_err(|err| ConnectionManagerError::YamuxUpgradeFailure(err.to_string()))?;

        if cancel_signal.is_triggered() {
            muxer.get_yamux_control().close().await?;
            return Err(ConnectionManagerError::DialCancelled);
        }

        let peer_connection = peer_connection::create(
            muxer,
            dialed_addr,
            NodeId::from_public_key(&authenticated_public_key),
            peer_identity.claim.features,
            CONNECTION_DIRECTION,
            conn_man_notifier,
            our_supported_protocols,
            peer_identity.metadata.supported_protocols.clone(),
            None,
        );

        Ok((peer_connection, peer_identity))
    }

    async fn dial_peer_with_retry(
        dial_state: DialState,
        noise_config: NoiseConfig,
        transport: TTransport,
        backoff: Arc<TBackoff>,
        config: &ConnectionManagerConfig,
    ) -> (DialState, DialResult<WriteStallSocket<TTransport::Output>>) {
        // Container for dial
        let mut dial_state = {
            let mut temp_state = dial_state;
            temp_state.peer_mut().addresses.reset_connection_attempts();
            Some(temp_state)
        };
        let mut transport = Some(transport);

        loop {
            let mut current_state = dial_state.take().expect("dial_state must own current dial state");
            current_state.inc_attempts();
            let current_transport = transport.take().expect("transport must own current dial state");
            let backoff_duration = backoff.calculate_backoff(current_state.num_attempts());
            debug!(
                target: LOG_TARGET,
                "[Attempt {}] Will attempt connection to peer '{}' in {} second(s)",
                current_state.num_attempts(),
                current_state.peer().node_id.short_str(),
                backoff_duration.as_secs()
            );
            let delay = time::sleep(backoff_duration).fuse();
            let cancel_signal = current_state.get_cancel_signal();

            tokio::select! {
                _ = delay => {
                    debug!(
                        target: LOG_TARGET,
                        "[Attempt {}] Connecting to peer '{}'",
                        current_state.num_attempts(), current_state.peer().node_id.short_str()
                    );
                    match Self::dial_peer(
                        current_state,
                        &noise_config,
                        &current_transport,
                        config.network_info.network_wire_byte,
                        config.excluded_dial_addresses.clone(),
                        config.peer_validation_config.allow_test_addresses,
                    )
                    .await
                    {
                        (state, Ok((socket, addr, timings))) => {
                            debug!(
                                target: LOG_TARGET,
                                "Dial succeeded for peer '{}' after {} attempt(s)",
                                state.peer().node_id.short_str(), state.num_attempts()
                            );
                            break (state, Ok((socket, addr, timings)));
                        },
                        // Inflight dial was cancelled
                        (state, Err(ConnectionManagerError::DialCancelled)) => {
                            break (state, Err(ConnectionManagerError::DialCancelled))
                        },
                        // All public addresses for this peer are excluded
                        (state, Err(ConnectionManagerError::AllPeerAddressesAreExcluded(e))) => {
                            break (state, Err(ConnectionManagerError::AllPeerAddressesAreExcluded(e)))
                        },
                        (state, Err(err)) => {
                            debug!(
                                target: LOG_TARGET,
                                "Failed to dial peer {} | Attempt {} | Error: {}",
                                state.peer().node_id.short_str(), state.num_attempts(), err
                            );
                            if state.num_attempts() >= config.max_dial_attempts {
                                break (state, Err(ConnectionManagerError::ConnectFailedMaximumAttemptsReached));
                            }

                            // Put the dial state and transport back for the retry
                            dial_state = Some(state);
                            transport = Some(current_transport);
                        },
                    }
                },
                // Delayed dial was cancelled
                _ = cancel_signal => {
                    warn!(
                        target: LOG_TARGET,
                        "[Attempt {}] Connection attempt cancelled for peer '{}'",
                        current_state.num_attempts(), current_state.peer().node_id.short_str()
                    );
                    break (current_state, Err(ConnectionManagerError::DialCancelled));
                }
            }
        }
    }

    /// Attempts to dial a peer sequentially on supported addresses; if connections are to be minimized only.
    /// Returns ownership of the given `DialState` and a success or failure result for the dial,
    /// or None if the dial was cancelled inflight
    #[allow(clippy::too_many_lines)]
    async fn dial_peer(
        mut dial_state: DialState,
        noise_config: &NoiseConfig,
        transport: &TTransport,
        network_byte: u8,
        excluded_dial_addresses: Vec<MultiaddrRange>,
        allow_test_addresses: bool,
    ) -> (DialState, DialResult<WriteStallSocket<TTransport::Output>>) {
        let supported_transport_protocols = transport.supported_protocols();
        trace!(target: LOG_TARGET, "Supported transport protocols: {:?}", supported_transport_protocols);

        let mut addresses = dial_state
            .peer()
            .addresses
            .clone()
            .into_vec()
            .iter()
            .filter(|&a| {
                !excluded_dial_addresses.iter().any(|excluded| excluded.contains(a)) &&
                    supported_transport_protocols.contains(a.into())
            })
            .cloned()
            .collect::<Vec<_>>();
        Self::sort_addresses_by_transport_preference(&mut addresses, &supported_transport_protocols);

        if addresses.is_empty() {
            let node_id_hex = dial_state.peer().node_id.clone().to_hex();
            trace!(
                target: LOG_TARGET,
                "Dial - No more contactable addresses for peer '{node_id_hex}'"

            );
            return if dial_state.peer().addresses.is_empty() {
                (
                    dial_state,
                    Err(ConnectionManagerError::NoContactableAddressesForPeer(node_id_hex)),
                )
            } else {
                (
                    dial_state,
                    Err(ConnectionManagerError::AllPeerAddressesAreExcluded(node_id_hex)),
                )
            };
        }
        let cancel_signal = dial_state.get_cancel_signal();
        for address in addresses {
            trace!(
                target: LOG_TARGET,
                "Dial - Attempting address '{}' for peer '{}'",
                address,
                dial_state.peer().node_id.short_str()
            );

            let moved_address = address.clone();
            let node_id = dial_state.peer().node_id.clone();
            let expected_public_key = dial_state.peer().public_key.clone();
            // Addresses from config may resolve to internal addresses (e.g. a node on the local network)
            let is_config_address = dial_state
                .peer()
                .addresses
                .addresses()
                .iter()
                .any(|a| a.address() == &address && a.source().is_config());
            let policy = DialAddressPolicy {
                allow_internal: allow_test_addresses || is_config_address,
                excluded: excluded_dial_addresses.clone(),
            };
            let dial_fut = async move {
                let mut timer = Instant::now();

                let socket_res = tokio::time::timeout(
                    noise_config.dial_timeout(),
                    transport.dial_with_policy(&moved_address, &policy),
                )
                .await;
                let mut socket = match socket_res {
                    Ok(Ok(value)) => value,
                    Ok(Err(err)) => {
                        return Err(ConnectionManagerError::TransportError {
                            address: moved_address.to_string(),
                            details: err.to_string(),
                        });
                    },
                    Err(_) => {
                        trace!(
                            target: LOG_TARGET,
                            "Dial - Timed out while dialing peer '{}' on address '{}' after {:.2?}",
                            node_id.short_str(),
                            moved_address,
                            noise_config.dial_timeout(),
                        );
                        return Err(ConnectionManagerError::DialTimeout {
                            address: moved_address.to_string(),
                            timeout: format!("{:.2?}", noise_config.dial_timeout()),
                        });
                    },
                };
                let initial_dial_time = timer.elapsed();

                trace!(
                    target: LOG_TARGET,
                    "Dial - Socket established for '{}' on '{}' after {:.2?}. Performing noise upgrade protocol",
                    node_id.short_str(), moved_address, timer.elapsed()
                );
                timer = Instant::now();

                socket
                    .write(&[network_byte])
                    .await
                    .map_err(|_| ConnectionManagerError::WireFormatSendFailed)?;

                // Write stalls are measured on the transport, under noise
                let noise_socket = noise_config
                    .upgrade_socket(WriteStallSocket::new(socket), ConnectionDirection::Outbound)
                    .await
                    .inspect_err(|err| {
                        debug!(
                            target: LOG_TARGET,
                            "Dial - failed to upgrade noise: {node_id} on address: {moved_address} ({err})"
                        );
                    })?;
                Self::check_authenticated_public_key(&noise_socket, &expected_public_key)?;

                let noise_upgrade_time = timer.elapsed();
                trace!(
                    "Dial - upgraded noise: {} on address: {} on tcp after: {} ms",
                    node_id.short_str(),
                    moved_address,
                    timer.elapsed().as_millis()
                );

                Result::<_, ConnectionManagerError>::Ok((initial_dial_time, noise_upgrade_time, noise_socket))
            };

            pin_mut!(dial_fut);
            let either = future::select(dial_fut, cancel_signal.clone()).await;
            match either {
                Either::Left((Ok((initial_dial_time, noise_upgrade_time, noise_socket)), _)) => {
                    // The address is marked seen by the caller once the socket upgrade procedure succeeds
                    let timings = DialTimings {
                        initial_dial_time,
                        noise_upgrade_time,
                    };
                    return (dial_state, Ok((noise_socket, address.clone(), timings)));
                },
                Either::Left((Err(err), _)) => {
                    debug!(
                        target: LOG_TARGET,
                        "Dial - (Attempt {}) Dial failed on address '{}' for peer '{}' because '{}'",
                        dial_state.num_attempts(),
                        address,
                        dial_state.peer().node_id.short_str(),
                        err,
                    );

                    dial_state
                        .peer_mut()
                        .addresses
                        .mark_failed_connection_attempt(&address, err.to_string());

                    // Try the next address
                    continue;
                },
                // Canceled
                Either::Right(_) => {
                    debug!(
                        target: LOG_TARGET,
                        "Dial - for peer '{}' cancelled",
                        dial_state.peer().node_id.short_str()
                    );
                    return (dial_state, Err(ConnectionManagerError::DialCancelled));
                },
            }
        }

        (dial_state, Err(ConnectionManagerError::DialConnectFailedAllAddresses))
    }

    pub(super) fn sort_addresses_by_transport_preference(
        addresses: &mut [Multiaddr],
        supported_transport_protocols: &[TransportProtocol],
    ) {
        addresses.sort_by_key(|addr| {
            let protocol = TransportProtocol::from(addr);
            supported_transport_protocols
                .iter()
                .position(|supported| supported == &protocol)
                .unwrap_or(usize::MAX)
        });
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn timings() -> DialTimings {
        DialTimings {
            initial_dial_time: Duration::from_millis(10),
            noise_upgrade_time: Duration::from_millis(5),
        }
    }

    fn single_address() -> (Multiaddr, MultiaddressesWithStats) {
        let addr = "/ip4/23.23.23.23/tcp/18189".parse::<Multiaddr>().unwrap();
        let addresses =
            MultiaddressesWithStats::from_addresses_with_source(vec![addr.clone()], &PeerAddressSource::Config);
        (addr, addresses)
    }

    fn stats(addresses: &MultiaddressesWithStats, addr: &Multiaddr) -> (bool, u32, bool, u32, u32) {
        let a = addresses.iter().find(|a| a.address() == addr).unwrap();
        (
            a.last_seen().is_some(),
            a.connection_attempts(),
            a.last_failed_reason().is_some(),
            a.initial_dial_time_sample_count(),
            a.latency_sample_count(),
        )
    }

    #[test]
    fn established_connection_marks_address_seen_with_timings() {
        let (addr, mut addresses) = single_address();
        record_upgrade_outcome(&mut addresses, &addr, timings(), &Ok::<_, ConnectionManagerError>(()));
        let (seen, attempts, failed, dial_samples, latency_samples) = stats(&addresses, &addr);
        assert!(seen);
        assert_eq!(attempts, 0);
        assert!(!failed);
        assert_eq!(dial_samples, 1);
        assert_eq!(latency_samples, 1);
    }

    #[test]
    fn cancelled_upgrade_leaves_address_untouched() {
        let (addr, mut addresses) = single_address();
        let before = stats(&addresses, &addr);
        record_upgrade_outcome(
            &mut addresses,
            &addr,
            timings(),
            &Err::<(), _>(ConnectionManagerError::DialCancelled),
        );
        assert_eq!(stats(&addresses, &addr), before);
        assert_eq!(before, (false, 0, false, 0, 0));
    }

    #[test]
    fn failed_upgrade_records_failed_attempt_only() {
        let (addr, mut addresses) = single_address();
        record_upgrade_outcome(
            &mut addresses,
            &addr,
            timings(),
            &Err::<(), _>(ConnectionManagerError::IdentityProtocolError(
                IdentityProtocolError::Timeout,
            )),
        );
        let (seen, attempts, failed, dial_samples, latency_samples) = stats(&addresses, &addr);
        assert!(!seen);
        assert_eq!(attempts, 1);
        assert!(failed);
        assert_eq!(dial_samples, 0);
        assert_eq!(latency_samples, 0);
    }
}
