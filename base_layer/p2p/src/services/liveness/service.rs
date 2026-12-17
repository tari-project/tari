// Copyright 2019 The Tari Project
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

use std::{collections::HashSet, iter, sync::Arc, time::Instant};

use futures::{Stream, future::Either, pin_mut, stream::StreamExt};
use log::*;
use tari_comms::{
    Minimized,
    PeerManager,
    RefKind,
    connectivity::{ConnectivityEvent, ConnectivityEventRx, ConnectivityRequester, ConnectivitySelection},
    peer_manager::NodeId,
    types::CommsPublicKey,
};
use tari_comms_dht::{domain_message::OutboundDomainMessage, outbound::OutboundMessageRequester};
use tari_service_framework::reply_channel::RequestContext;
use tari_shutdown::ShutdownSignal;
use tokio::{sync::RwLock, time, time::MissedTickBehavior};
use tokio_stream::wrappers;

use super::{
    LOG_TARGET,
    LivenessRequest,
    LivenessResponse,
    config::LivenessConfig,
    error::{LivenessError, PingPongDecodeError},
    message::{PingPong, PingPongMessage},
    state::LivenessState,
};
use crate::{
    domain_message::DomainMessage,
    services::liveness::{LivenessEvent, PingPongEvent, handle::LivenessEventSender},
    tari_message::TariMessageType,
};

/// Service responsible for testing Liveness of Peers.
pub struct LivenessService<THandleStream, TPingStream> {
    config: LivenessConfig,
    request_rx: Option<THandleStream>,
    ping_stream: Option<TPingStream>,
    state: LivenessState,
    connectivity: ConnectivityRequester,
    connectivity_events: ConnectivityEventRx,
    outbound_messaging: OutboundMessageRequester,
    event_publisher: LivenessEventSender,
    shutdown_signal: ShutdownSignal,
    monitored_peers: Arc<RwLock<Vec<NodeId>>>,
    peer_manager: Arc<PeerManager>,
    seeds: Vec<NodeId>,
}

impl<TRequestStream, TPingStream> LivenessService<TRequestStream, TPingStream>
where
    TPingStream: Stream<Item = DomainMessage<Result<PingPongMessage, PingPongDecodeError>>>,
    TRequestStream: Stream<Item = RequestContext<LivenessRequest, Result<LivenessResponse, LivenessError>>>,
{
    pub fn new(
        config: LivenessConfig,
        request_rx: TRequestStream,
        ping_stream: TPingStream,
        state: LivenessState,
        connectivity: ConnectivityRequester,
        outbound_messaging: OutboundMessageRequester,
        event_publisher: LivenessEventSender,
        shutdown_signal: ShutdownSignal,
        peer_manager: Arc<PeerManager>,
    ) -> Self {
        Self {
            request_rx: Some(request_rx),
            ping_stream: Some(ping_stream),
            state,
            connectivity_events: connectivity.get_event_subscription(),
            connectivity,
            outbound_messaging,
            event_publisher,
            shutdown_signal,
            config: config.clone(),
            monitored_peers: Arc::new(RwLock::new(config.monitored_peers)),
            peer_manager,
            seeds: Vec::new(),
        }
    }

    pub async fn run(mut self) {
        debug!(target: LOG_TARGET, "Liveness service started");
        debug!(target: LOG_TARGET, "Config = {:?}", self.config);
        let ping_stream = self.ping_stream.take().expect("ping_stream cannot be None").fuse();
        pin_mut!(ping_stream);

        let request_stream = self.request_rx.take().expect("ping_stream cannot be None").fuse();
        pin_mut!(request_stream);

        let mut ping_tick = match self.config.auto_ping_interval {
            Some(interval) => {
                let start_at = Instant::now().checked_add(interval).unwrap_or_else(Instant::now);
                let mut interval = time::interval_at(start_at.into(), interval);
                interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
                Either::Left(wrappers::IntervalStream::new(interval))
            },
            None => Either::Right(futures::stream::iter(iter::empty())),
        };

        self.seeds = self
            .peer_manager
            .get_seed_peers()
            .await
            .unwrap_or_else(|_| {
                warn!(target: LOG_TARGET, "Failed to get seed peers from PeerManager, using empty list");
                vec![]
            })
            .iter()
            .map(|s| s.node_id.clone())
            .collect();

        loop {
            tokio::select! {
                // Requests from the handle
                Some(request_context) = request_stream.next() => {
                    let (request, reply_tx) = request_context.split();
                    let _result = reply_tx.send(self.handle_request(request).await);
                },

                // Tick events
                Some(_) = ping_tick.next() => {
                    if let Err(err) = self.start_ping_round().await {
                        warn!(target: LOG_TARGET, "Error when pinging peers: {err}");
                    }
                    if self.config.max_allowed_ping_failures > 0 {
                        self.disconnect_failed_peers().await;
                    }
                },

                // Incoming messages from the Comms layer
                Some(msg) = ping_stream.next() => {
                    if let Err(err) = self.handle_incoming_message(msg).await {
                        warn!(target: LOG_TARGET, "Failed to handle incoming PingPong message: {err}");
                    }
                },

                // Never `Closed`: `self.connectivity` holds a sender for this channel
                event = self.connectivity_events.recv() => {
                    match event {
                        Ok(event) => self.handle_connectivity_event(&event),
                        Err(err) => {
                            debug!(target: LOG_TARGET, "Liveness connectivity event stream error: {err}");
                            // Disconnect events may have been missed
                            self.retain_connected_peers().await;
                        },
                    }
                },

                _ = self.shutdown_signal.wait() => {
                    info!(target: LOG_TARGET, "Liveness service shutting down because the shutdown signal was received");
                    break;
                }
            }
        }
    }

    async fn handle_incoming_message(
        &mut self,
        msg: DomainMessage<Result<PingPongMessage, PingPongDecodeError>>,
    ) -> Result<(), LivenessError> {
        let DomainMessage::<_> {
            source_peer,
            dht_header,
            inner: ping_pong_msg,
            ..
        } = msg;
        let node_id = source_peer.node_id.clone();
        let public_key = source_peer.public_key.clone();
        let message_tag = dht_header.message_tag;
        let ping_pong_msg = match ping_pong_msg {
            Ok(p) => p,
            Err(e) => {
                let reason = match &e {
                    PingPongDecodeError::Oversize { len, max } => {
                        format!("Peer sent an oversized PingPongMessage ({len} > {max} bytes)")
                    },
                    PingPongDecodeError::Decode(e) => format!("Peer sent a badly formed PingPongMessage: {e}"),
                };
                self.connectivity
                    .ban_peer_until(node_id.clone(), self.config.ban_duration, reason)
                    .await?;
                return Err(e.into());
            },
        };

        match ping_pong_msg.kind().ok_or(LivenessError::InvalidPingPongType)? {
            PingPong::Ping => {
                self.state.inc_pings_received();
                self.send_pong(ping_pong_msg.nonce, public_key).await?;
                self.state.inc_pongs_sent();

                trace!(
                    target: LOG_TARGET,
                    "Received ping from peer '{}' with useragent {:?} (Trace: {})",
                    node_id.short_str(),
                    source_peer.user_agent,
                    message_tag,
                );

                let ping_event = PingPongEvent::new(node_id, None, ping_pong_msg.metadata.into(), ping_pong_msg.nonce);
                self.publish_event(LivenessEvent::ReceivedPing(Box::new(ping_event)));
            },
            PingPong::Pong => {
                if !self.state.is_inflight(ping_pong_msg.nonce) {
                    debug!(
                        target: LOG_TARGET,
                        "Received Pong that was not requested from '{}' with useragent {:?}. Ignoring it. (Trace: {})",
                        node_id.short_str(),
                        source_peer.user_agent,
                        message_tag,
                    );
                    return Ok(());
                }

                // `record_pong` logs a pong from a peer other than the one pinged
                let Some(latency) = self.state.record_pong(ping_pong_msg.nonce, &node_id) else {
                    return Ok(());
                };
                trace!(
                    target: LOG_TARGET,
                    "Received pong from peer '{}' with useragent {:?}. Latency: {latency:.2?} (Trace: {})",
                    node_id.short_str(),
                    source_peer.user_agent,
                    message_tag,
                );

                let pong_event = PingPongEvent::new(
                    node_id.clone(),
                    Some(latency),
                    ping_pong_msg.metadata.into(),
                    ping_pong_msg.nonce,
                );
                self.publish_event(LivenessEvent::ReceivedPong(Box::new(pong_event)));

                // A pong only vouches for an address if we reached the peer on it, i.e. over an outbound connection.
                // A peer that dialled in has merely claimed its addresses (and earlier dials to them may well have
                // failed), so marking one of them as seen would make it a known-good dial candidate.
                let conn = self.connectivity.get_connection(node_id.clone(), RefKind::Weak).await;
                if let Ok(Some(conn)) = conn &&
                    conn.direction().is_outbound()
                {
                    // Reload so changes made to the peer since this message arrived are not overwritten
                    let Ok(Some(mut peer)) = self.peer_manager.find_by_node_id(&node_id).await else {
                        return Ok(());
                    };
                    let address = conn.address().clone();
                    peer.addresses.update_latency(&address, latency);
                    peer.addresses.mark_last_seen_now(&address);
                    self.peer_manager.add_or_update_peer(peer).await?;
                }
            },
        }
        Ok(())
    }

    async fn send_ping(&mut self, node_id: NodeId) -> Result<u64, LivenessError> {
        let msg = PingPongMessage::ping_with_metadata(self.state.metadata().clone());
        let nonce = msg.nonce;
        // The in-flight TTL is a timeout, not a rate: it must never be derived from `auto_ping_interval`.
        self.state
            .add_inflight_ping(nonce, node_id.clone(), self.config.max_inflight_ttl);
        debug!(target: LOG_TARGET, "Sending ping to peer '{}'", node_id.short_str(),);

        self.outbound_messaging
            .send_direct_node_id(
                node_id,
                OutboundDomainMessage::new(&TariMessageType::PingPong, msg),
                "Send ping".to_string(),
            )
            .await?;

        Ok(nonce)
    }

    async fn send_pong(&mut self, nonce: u64, dest: CommsPublicKey) -> Result<(), LivenessError> {
        let msg = PingPongMessage::pong_with_metadata(nonce, self.state.metadata().clone());
        self.outbound_messaging
            .send_direct_unencrypted(
                dest,
                OutboundDomainMessage::new(&TariMessageType::PingPong, msg),
                "Sending pong".to_string(),
            )
            .await
            .map(|_| ())
            .map_err(Into::into)
    }

    async fn handle_request(&mut self, request: LivenessRequest) -> Result<LivenessResponse, LivenessError> {
        #[allow(clippy::enum_glob_use)]
        use LivenessRequest::*;
        match request {
            SendPing(node_id) => {
                let nonce = self.send_ping(node_id).await?;
                self.state.inc_pings_sent();
                Ok(LivenessResponse::Ok(Some(vec![nonce])))
            },
            SendPings(node_ids) => {
                let mut nonces = Vec::with_capacity(node_ids.len());
                for node_id in node_ids {
                    nonces.push(self.send_ping(node_id).await?);
                    self.state.inc_pings_sent();
                }
                Ok(LivenessResponse::Ok(Some(nonces)))
            },
            GetPingCount => {
                let ping_count = self.get_ping_count();
                Ok(LivenessResponse::Count(ping_count))
            },
            GetPongCount => {
                let pong_count = self.get_pong_count();
                Ok(LivenessResponse::Count(pong_count))
            },
            GetAvgLatency(node_id) => {
                let latency = self.state.get_avg_latency(&node_id);
                Ok(LivenessResponse::AvgLatency(latency))
            },
            GetNetworkAvgLatency => {
                let latency = self.state.get_network_avg_latency();
                Ok(LivenessResponse::AvgLatency(latency))
            },
            SetMetadataEntry(key, value) => {
                self.state.set_metadata_entry(key, value);
                Ok(LivenessResponse::Ok(None))
            },
            AddMonitoredPeer(node_id) => {
                let node_id_exists = { self.monitored_peers.read().await.iter().any(|val| val == &node_id) };
                if !node_id_exists {
                    self.monitored_peers.write().await.push(node_id.clone());
                }
                Ok(LivenessResponse::Ok(None))
            },
            RemoveMonitoredPeer(node_id) => {
                let node_id_exists = { self.monitored_peers.read().await.iter().position(|val| *val == node_id) };
                if let Some(pos) = node_id_exists {
                    self.monitored_peers.write().await.swap_remove(pos);
                }
                Ok(LivenessResponse::Ok(None))
            },
        }
    }

    async fn start_ping_round(&mut self) -> Result<(), LivenessError> {
        let monitored_peers = { self.monitored_peers.read().await.clone() };
        // Try to select connections that exclude seed nodes
        let mut selected_peers = self
            .connectivity
            .select_connections(ConnectivitySelection::random_nodes(
                self.config.num_peers_per_round,
                self.seeds.clone(),
            ))
            .await?
            .into_iter()
            .map(|c| c.peer_node_id().clone())
            .collect::<Vec<_>>();

        // If not enough connections were selected, use potentially connected seed nodes as a fallback
        if selected_peers.len() < self.config.num_peers_per_round {
            selected_peers = self
                .connectivity
                .select_connections(ConnectivitySelection::random_nodes(
                    self.config.num_peers_per_round,
                    vec![],
                ))
                .await?
                .into_iter()
                .map(|c| c.peer_node_id().clone())
                .collect::<Vec<_>>();
            if selected_peers.is_empty() {
                debug!(
                    target: LOG_TARGET,
                    "Cannot broadcast pings because there are no connected broadcast peers available"
                )
            } else {
                debug!(
                    target: LOG_TARGET,
                    "Adding seed peers to ping round as there are no other connected broadcast peers available"
                )
            }
        }
        for peer in monitored_peers {
            if !selected_peers.contains(&peer) {
                selected_peers.push(peer);
            }
        }

        let len_peers = selected_peers.len();

        for peer in selected_peers {
            let msg = PingPongMessage::ping_with_metadata(self.state.metadata().clone());
            // The in-flight TTL is a timeout, not a rate: it must never be derived from `auto_ping_interval`.
            self.state
                .add_inflight_ping(msg.nonce, peer.clone(), self.config.max_inflight_ttl);
            self.outbound_messaging
                .send_direct_node_id(
                    peer,
                    OutboundDomainMessage::new(&TariMessageType::PingPong, msg),
                    "Start ping round".to_string(),
                )
                .await?;
            self.state.inc_pings_sent();
        }

        self.publish_event(LivenessEvent::PingRoundBroadcast(len_peers));

        Ok(())
    }

    async fn disconnect_failed_peers(&mut self) {
        let max_allowed_ping_failures = self.config.max_allowed_ping_failures;
        let mut node_ids = Vec::new();
        for node_id in self
            .state
            .failed_pings_iter()
            .filter(|(_, n)| **n > max_allowed_ping_failures)
            .map(|(node_id, _)| node_id)
        {
            // Liveness service is happy to be reaped — Weak handle.
            if let Ok(Some(mut conn)) = self.connectivity.get_connection(node_id.clone(), RefKind::Weak).await {
                // A non-zero strong count means someone (e.g. block/horizon sync) is actively using this
                // connection. The connectivity manager refuses to reap those in `reap_inactive_connections` and
                // `minimize_connections`; liveness must not bypass that guard and abort an in-progress RPC.
                if conn.is_strongly_held() {
                    debug!(
                        target: LOG_TARGET,
                        "Not disconnecting peer {node_id} that failed {max_allowed_ping_failures} rounds of pings \
                         because the connection is strongly held ({} strong handles)",
                        conn.strong_count()
                    );
                    continue;
                }
                // NOTE: whether repeated ping failures should hard-disconnect at all - as opposed to marking the
                // peer unhealthy and letting the connectivity layer decide - is still an open question.
                debug!(
                    target: LOG_TARGET,
                    "Disconnecting peer {node_id} that failed {max_allowed_ping_failures} rounds of pings"
                );
                match conn
                    .disconnect(Minimized::No, "LivenessService disconnect failed peers")
                    .await
                {
                    Ok(_) => {
                        node_ids.push(node_id.clone());
                    },
                    Err(err) => {
                        warn!(target: LOG_TARGET, "Failed to disconnect peer {node_id} ({err})");
                    },
                }
            }
        }
        self.state.clear_failed_pings(&node_ids);
    }

    fn handle_connectivity_event(&mut self, event: &ConnectivityEvent) {
        if let ConnectivityEvent::PeerDisconnected(node_id, _) | ConnectivityEvent::PeerBanned(node_id) = event {
            self.state.remove_peer(node_id);
        }
    }

    async fn retain_connected_peers(&mut self) {
        match self.connectivity.get_active_connections().await {
            Ok(conns) => {
                // Monitored peers are pinged before they are connected, and their state is bounded by the config
                let monitored_peers = self.monitored_peers.read().await;
                let keep = conns
                    .iter()
                    .map(|c| c.peer_node_id())
                    .chain(monitored_peers.iter())
                    .collect::<HashSet<_>>();
                self.state.retain_peers(&keep);
            },
            Err(err) => warn!(target: LOG_TARGET, "Failed to get active connections to prune liveness state: {err}"),
        }
    }

    fn publish_event(&mut self, event: LivenessEvent) {
        let _ = self.event_publisher.send(Arc::new(event)).map_err(|_| {
            trace!(
                target: LOG_TARGET,
                "Could not publish LivenessEvent as there are no subscribers"
            )
        });
    }

    fn get_ping_count(&self) -> usize {
        self.state.pings_received()
    }

    fn get_pong_count(&self) -> usize {
        self.state.pongs_received()
    }
}

#[cfg(test)]
mod test {
    use std::{collections::HashMap, time::Duration};

    use futures::stream;
    use tari_common_sqlite::connection::DbConnection;
    use tari_comms::{
        connection_manager::{ConnectionDirection, PeerConnectionRequest},
        message::MessageTag,
        multiaddr::Multiaddr,
        net_address::{MultiaddressesWithStats, PeerAddressSource},
        peer_manager::{
            Peer,
            PeerFeatures,
            PeerFlags,
            database::{MIGRATIONS, PeerDatabaseSql},
        },
        test_utils::mocks::{
            ConnectivityManagerMockState,
            create_connectivity_mock,
            create_dummy_peer_connection,
            create_dummy_peer_connection_with_direction,
        },
        types::TransportProtocol,
    };
    use tari_comms_dht::{
        DhtProtocolVersion,
        envelope::{DhtMessageHeader, DhtMessageType},
        outbound::{DhtOutboundRequest, MessageSendState, SendMessageResponse},
    };
    use tari_service_framework::reply_channel;
    use tari_shutdown::Shutdown;
    use tokio::{
        sync::{broadcast, mpsc, oneshot},
        task,
    };

    use super::*;
    use crate::{
        create_test_peer,
        proto::liveness::MetadataKey,
        services::liveness::{MAX_INFLIGHT_TTL, handle::LivenessHandle, state::Metadata},
    };

    pub fn build_peer_manager() -> Arc<PeerManager> {
        let db_connection = DbConnection::connect_temp_file_and_migrate(MIGRATIONS).unwrap();
        let peers_db = PeerDatabaseSql::new(db_connection, &create_test_peer()).unwrap();
        Arc::new(PeerManager::new(peers_db, TransportProtocol::get_all()).unwrap())
    }

    #[tokio::test]
    async fn get_ping_pong_count() {
        let mut state = LivenessState::new();
        state.inc_pings_received();
        state.inc_pongs_received();
        state.inc_pongs_received();

        let (connectivity, mock) = create_connectivity_mock();
        mock.spawn();

        // Setup a CommsOutbound service handle which is not connected to the actual CommsOutbound service
        let (outbound_tx, _) = mpsc::unbounded_channel();
        let outbound_messaging = OutboundMessageRequester::new(outbound_tx);

        // Setup liveness service
        let (sender_service, receiver) = reply_channel::unbounded();
        let (publisher, _) = broadcast::channel(200);

        let mut liveness_handle = LivenessHandle::new(sender_service, publisher.clone());

        let shutdown = Shutdown::new();
        let service = LivenessService::new(
            Default::default(),
            receiver,
            stream::empty(),
            state,
            connectivity,
            outbound_messaging,
            publisher,
            shutdown.to_signal(),
            build_peer_manager(),
        );

        // Run the service
        task::spawn(service.run());

        let res = liveness_handle.get_ping_count().await.unwrap();
        assert_eq!(res, 1);

        let res = liveness_handle.get_pong_count().await.unwrap();
        assert_eq!(res, 2);
    }

    #[tokio::test]
    async fn send_ping() {
        let (connectivity, mock) = create_connectivity_mock();
        mock.spawn();
        // Setup a CommsOutbound service handle which is not connected to the actual CommsOutbound service
        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel();
        let outbound_messaging = OutboundMessageRequester::new(outbound_tx);

        // Setup liveness service
        let (sender_service, receiver) = reply_channel::unbounded();
        let (publisher, _) = broadcast::channel(200);
        let mut liveness_handle = LivenessHandle::new(sender_service, publisher.clone());

        let shutdown = Shutdown::new();
        let service = LivenessService::new(
            Default::default(),
            receiver,
            stream::empty(),
            LivenessState::default(),
            connectivity,
            outbound_messaging,
            publisher,
            shutdown.to_signal(),
            build_peer_manager(),
        );

        // Run the LivenessService
        task::spawn(service.run());

        let (_, pk) = CommsPublicKey::random_keypair(&mut rand::rng());
        let node_id = NodeId::from_key(&pk);
        // Receive outbound request
        task::spawn(async move {
            #[allow(clippy::single_match)]
            match outbound_rx.recv().await {
                Some(DhtOutboundRequest::SendMessage(_, _, reply_tx)) => {
                    let (_, rx) = oneshot::channel();
                    reply_tx
                        .send(SendMessageResponse::Queued(
                            vec![MessageSendState::new(MessageTag::new(), rx)].into(),
                        ))
                        .unwrap();
                },
                None => {},
            }
        });

        liveness_handle.send_ping(node_id).await.unwrap();
    }

    fn create_dummy_message<T>(inner: T) -> DomainMessage<Result<T, PingPongDecodeError>> {
        let (_, pk) = CommsPublicKey::random_keypair(&mut rand::rng());
        let source_peer = Peer::new(
            pk.clone(),
            NodeId::from_key(&pk),
            MultiaddressesWithStats::empty(),
            PeerFlags::empty(),
            PeerFeatures::COMMUNICATION_NODE,
            Default::default(),
            Default::default(),
        );
        DomainMessage {
            dht_header: DhtMessageHeader {
                version: DhtProtocolVersion::latest(),
                destination: Default::default(),
                message_signature: Vec::new(),
                ephemeral_public_key: None,
                message_type: DhtMessageType::None,
                flags: Default::default(),
                message_tag: MessageTag::new(),
                expires: None,
            },
            authenticated_origin: None,
            source_peer,
            inner: Ok(inner),
        }
    }

    #[tokio::test]
    async fn handle_message_ping() {
        let state = LivenessState::new();

        let (connectivity, mock) = create_connectivity_mock();
        mock.spawn();
        // Setup a CommsOutbound service handle which is not connected to the actual CommsOutbound service
        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel();
        let outbound_messaging = OutboundMessageRequester::new(outbound_tx);

        let metadata = Metadata::new();
        let msg = create_dummy_message(PingPongMessage::ping_with_metadata(metadata));
        // A stream which emits one message and then closes
        let pingpong_stream = stream::iter(std::iter::once(msg));

        // Setup liveness service
        let (publisher, _) = broadcast::channel(200);

        let shutdown = Shutdown::new();

        let service = LivenessService::new(
            Default::default(),
            stream::empty(),
            pingpong_stream,
            state,
            connectivity,
            outbound_messaging,
            publisher,
            shutdown.to_signal(),
            build_peer_manager(),
        );

        task::spawn(service.run());

        // Test oms got request to send message
        unwrap_oms_send_msg!(outbound_rx.recv().await.unwrap());
    }

    #[tokio::test]
    async fn malformed_direct_messages_use_a_finite_configured_ban_and_distinct_reasons() {
        assert_eq!(LivenessConfig::default().ban_duration, Duration::from_secs(600));
        for (error, expected_reason) in [
            (
                PingPongDecodeError::Oversize { len: 1025, max: 1024 },
                "Peer sent an oversized PingPongMessage (1025 > 1024 bytes)".to_string(),
            ),
            (
                PingPongDecodeError::Decode(prost::DecodeError::new("invalid wire type")),
                format!(
                    "Peer sent a badly formed PingPongMessage: {}",
                    prost::DecodeError::new("invalid wire type")
                ),
            ),
        ] {
            let (connectivity, mock) = create_connectivity_mock();
            let mock_state = mock.spawn();
            let (outbound_tx, _outbound_rx) = mpsc::unbounded_channel();
            let (_request_tx, request_rx) = reply_channel::unbounded();
            let (publisher, _) = broadcast::channel(200);
            let shutdown = Shutdown::new();
            let duration = Duration::from_secs(17);
            let mut service = LivenessService::new(
                LivenessConfig {
                    ban_duration: duration,
                    ..Default::default()
                },
                request_rx,
                stream::empty(),
                LivenessState::default(),
                connectivity,
                OutboundMessageRequester::new(outbound_tx),
                publisher,
                shutdown.to_signal(),
                build_peer_manager(),
            );
            let mut message = create_dummy_message(PingPongMessage::ping_with_metadata(Metadata::new()));
            let expected_node = message.source_peer.node_id.clone();
            message.inner = Err(error);
            assert!(matches!(
                service.handle_incoming_message(message).await,
                Err(LivenessError::PingPongDecodeError(_))
            ));
            let bans = time::timeout(Duration::from_secs(2), async {
                loop {
                    let bans = mock_state.take_banned_peers().await;
                    if !bans.is_empty() {
                        break bans;
                    }
                    task::yield_now().await;
                }
            })
            .await
            .expect("ban was not delivered");
            assert_eq!(bans, vec![(expected_node, duration, expected_reason)]);
        }
    }

    /// Sends `peer` a ping, has it pong back over a connection in `direction`, and returns whether its address was
    /// marked as seen.
    async fn pong_marks_address_as_seen(mut peer: Peer, direction: ConnectionDirection) -> bool {
        let (connectivity, mock) = create_connectivity_mock();
        let mock_state = mock.spawn();
        let (conn, _requests) = create_dummy_peer_connection_with_direction(peer.node_id.clone(), direction);
        mock_state.add_active_connection(conn).await;
        // The dummy connection's address
        let address: Multiaddr = "/ip4/23.23.23.23/tcp/80".parse().unwrap();
        assert!(peer.addresses.contains(&address));

        let peer_manager = build_peer_manager();
        peer.addresses.update_address_stats(&address, |stats| {
            stats.mark_last_attempted_now();
        });
        peer_manager.add_or_update_peer(peer.clone()).await.unwrap();

        let mut state = LivenessState::new();
        let mut msg = create_dummy_message(PingPongMessage::pong_with_metadata(123, Metadata::new()));
        msg.source_peer = peer.clone();
        state.add_inflight_ping(123, peer.node_id.clone(), MAX_INFLIGHT_TTL);
        let (outbound_tx, _) = mpsc::unbounded_channel();
        let (publisher, _) = broadcast::channel(200);
        let mut subscriber = publisher.subscribe();
        let shutdown = Shutdown::new();
        let service = LivenessService::new(
            Default::default(),
            stream::empty(),
            stream::iter(vec![msg]),
            state,
            connectivity,
            OutboundMessageRequester::new(outbound_tx),
            publisher,
            shutdown.to_signal(),
            peer_manager.clone(),
        );
        task::spawn(service.run());
        time::timeout(Duration::from_secs(10), subscriber.recv())
            .await
            .unwrap()
            .unwrap();
        // Give the write-back time to land
        time::sleep(Duration::from_millis(200)).await;

        let stored = peer_manager.find_by_node_id(&peer.node_id).await.unwrap().unwrap();
        stored.last_seen().is_some()
    }

    fn peer_at_dummy_address() -> Peer {
        let (_, pk) = CommsPublicKey::random_keypair(&mut rand::rng());
        Peer::new(
            pk.clone(),
            NodeId::from_key(&pk),
            MultiaddressesWithStats::from_addresses_with_source(
                vec!["/ip4/23.23.23.23/tcp/80".parse().unwrap()],
                &PeerAddressSource::Config,
            ),
            PeerFlags::empty(),
            PeerFeatures::COMMUNICATION_NODE,
            Default::default(),
            Default::default(),
        )
    }

    /// A dial to the address failed, then the peer pongs over an inbound connection: the address is not vouched for.
    #[tokio::test]
    async fn a_pong_over_inbound_after_a_failed_dial_marks_nothing() {
        let mut peer = peer_at_dummy_address();
        let address = peer.addresses.address_iter().next().unwrap().clone();
        peer.addresses
            .mark_failed_connection_attempt(&address, "unreachable".to_string());
        assert!(!pong_marks_address_as_seen(peer, ConnectionDirection::Inbound).await);
    }

    /// A peer from an older database, whose claimed addresses were all marked as attempted, pongs over an inbound
    /// connection: the address is not vouched for.
    #[tokio::test]
    async fn a_pong_over_inbound_from_a_legacy_peer_marks_nothing() {
        assert!(!pong_marks_address_as_seen(peer_at_dummy_address(), ConnectionDirection::Inbound).await);
    }

    /// A pong over an outbound connection vouches for the address we connected on.
    #[tokio::test]
    async fn a_pong_over_outbound_marks_the_connected_address() {
        assert!(pong_marks_address_as_seen(peer_at_dummy_address(), ConnectionDirection::Outbound).await);
    }

    #[tokio::test]
    async fn handle_message_pong() {
        let mut state = LivenessState::new();

        let (connectivity, mock) = create_connectivity_mock();
        mock.spawn();
        let (outbound_tx, _) = mpsc::unbounded_channel();
        let outbound_messaging = OutboundMessageRequester::new(outbound_tx);

        let mut metadata = Metadata::new();
        metadata.insert(MetadataKey::ChainMetadata, b"dummy-data".to_vec());
        let msg = create_dummy_message(PingPongMessage::pong_with_metadata(123, metadata.clone()));

        state.add_inflight_ping(
            msg.inner.as_ref().map(|i| i.nonce).unwrap(),
            msg.source_peer.node_id.clone(),
            MAX_INFLIGHT_TTL,
        );

        // A stream which emits an inflight pong message and an unexpected one
        let malicious_msg = create_dummy_message(PingPongMessage::pong_with_metadata(321, metadata));
        let pingpong_stream = stream::iter(vec![msg, malicious_msg]);

        // Setup liveness service
        let (publisher, _) = broadcast::channel(200);
        let shutdown = Shutdown::new();
        let service = LivenessService::new(
            Default::default(),
            stream::empty(),
            pingpong_stream,
            state,
            connectivity,
            outbound_messaging,
            publisher.clone(),
            shutdown.to_signal(),
            build_peer_manager(),
        );

        task::spawn(service.run());

        // Listen for the pong event
        let mut subscriber = publisher.subscribe();

        let event = time::timeout(Duration::from_secs(10), subscriber.recv())
            .await
            .unwrap()
            .unwrap();

        match &*event {
            LivenessEvent::ReceivedPong(event) => {
                assert_eq!(event.metadata.get(MetadataKey::ChainMetadata).unwrap(), b"dummy-data");
            },
            _ => panic!("Unexpected event"),
        }

        shutdown.trigger();

        // No further events (malicious_msg was ignored)
        let mut subscriber = publisher.subscribe();
        drop(publisher);
        let msg = subscriber.recv().await;
        assert!(msg.is_err());
    }

    type EmptyRequestStream = stream::Empty<RequestContext<LivenessRequest, Result<LivenessResponse, LivenessError>>>;
    type EmptyPingStream = stream::Empty<DomainMessage<Result<PingPongMessage, PingPongDecodeError>>>;

    fn service_with_state(
        state: LivenessState,
        connectivity: ConnectivityRequester,
        publisher: LivenessEventSender,
        peer_manager: Arc<PeerManager>,
    ) -> LivenessService<EmptyRequestStream, EmptyPingStream> {
        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        spawn_outbound_ack(outbound_rx);
        LivenessService::new(
            Default::default(),
            stream::empty(),
            stream::empty(),
            state,
            connectivity,
            OutboundMessageRequester::new(outbound_tx),
            publisher,
            Shutdown::new().to_signal(),
            peer_manager,
        )
    }

    #[tokio::test]
    async fn unknown_metadata_keys_are_dropped() {
        let (connectivity, mock) = create_connectivity_mock();
        mock.spawn();
        let (publisher, mut subscriber) = broadcast::channel(200);
        let mut service = service_with_state(LivenessState::new(), connectivity, publisher, build_peer_manager());

        let mut msg = create_dummy_message(PingPongMessage::ping_with_metadata(Metadata::new()));
        msg.inner.as_mut().unwrap().metadata = [(1, b"chain".to_vec()), (2, Vec::new()), (99, vec![0u8; 100])].into();
        service.handle_incoming_message(msg).await.unwrap();

        match &*subscriber.try_recv().unwrap() {
            LivenessEvent::ReceivedPing(event) => {
                assert_eq!(event.metadata.get(MetadataKey::ChainMetadata).unwrap(), b"chain");
                assert!(event.metadata.has(MetadataKey::ContactsLiveness));
                assert_eq!(HashMap::from(event.metadata.clone()).len(), 2);
            },
            _ => panic!("Unexpected event"),
        }
    }

    #[tokio::test]
    async fn pong_from_wrong_peer_does_not_publish() {
        let (connectivity, mock) = create_connectivity_mock();
        let mock_state = mock.spawn();
        let peer_manager = build_peer_manager();
        let msg = create_dummy_message(PingPongMessage::pong_with_metadata(123, Metadata::new()));
        // The pong arrives from C over an outbound connection, but nonce 123 was sent to B
        let (conn, _requests) =
            create_dummy_peer_connection_with_direction(msg.source_peer.node_id.clone(), ConnectionDirection::Outbound);
        mock_state.add_active_connection(conn).await;
        peer_manager.add_or_update_peer(msg.source_peer.clone()).await.unwrap();
        let mut state = LivenessState::new();
        state.add_inflight_ping(123, random_node_id(), MAX_INFLIGHT_TTL);
        let (publisher, mut subscriber) = broadcast::channel(200);
        let mut service = service_with_state(state, connectivity, publisher, peer_manager.clone());

        let node_id = msg.source_peer.node_id.clone();
        service.handle_incoming_message(msg).await.unwrap();

        assert!(subscriber.try_recv().is_err());
        let stored = peer_manager.find_by_node_id(&node_id).await.unwrap().unwrap();
        assert!(stored.last_seen().is_none());
    }

    #[tokio::test]
    async fn pong_update_uses_fresh_peer_record() {
        let (connectivity, mock) = create_connectivity_mock();
        let mock_state = mock.spawn();
        let peer = peer_at_dummy_address();
        let (conn, _requests) =
            create_dummy_peer_connection_with_direction(peer.node_id.clone(), ConnectionDirection::Outbound);
        mock_state.add_active_connection(conn).await;
        let peer_manager = build_peer_manager();
        peer_manager.add_or_update_peer(peer.clone()).await.unwrap();

        let mut msg = create_dummy_message(PingPongMessage::pong_with_metadata(123, Metadata::new()));
        msg.source_peer = peer.clone();
        // The stored peer changes after the message arrived
        let mut updated = peer.clone();
        updated.flags = PeerFlags::SEED;
        peer_manager.add_or_update_peer(updated).await.unwrap();

        let mut state = LivenessState::new();
        state.add_inflight_ping(123, peer.node_id.clone(), MAX_INFLIGHT_TTL);
        let (publisher, _subscriber) = broadcast::channel(200);
        let mut service = service_with_state(state, connectivity, publisher, peer_manager.clone());
        service.handle_incoming_message(msg).await.unwrap();

        let stored = peer_manager.find_by_node_id(&peer.node_id).await.unwrap().unwrap();
        assert_eq!(stored.flags, PeerFlags::SEED);
        assert!(stored.last_seen().is_some());
    }

    #[tokio::test]
    async fn peer_disconnect_prunes_liveness_state() {
        let (connectivity, mock) = create_connectivity_mock();
        mock.spawn();
        let disconnected = random_node_id();
        let banned = random_node_id();
        let mut state = LivenessState::new();
        for (nonce, node_id) in [(1, &disconnected), (2, &banned)] {
            state.add_inflight_ping(nonce, node_id.clone(), MAX_INFLIGHT_TTL);
            state.record_pong(nonce, node_id).unwrap();
        }
        let (publisher, _) = broadcast::channel(200);
        let mut service = service_with_state(state, connectivity, publisher, build_peer_manager());

        service.handle_connectivity_event(&ConnectivityEvent::PeerConnectFailed(banned.clone()));
        assert!(service.state.get_avg_latency(&banned).is_some());
        service.handle_connectivity_event(&ConnectivityEvent::PeerDisconnected(
            disconnected.clone(),
            Minimized::No,
        ));
        service.handle_connectivity_event(&ConnectivityEvent::PeerBanned(banned.clone()));
        assert!(service.state.get_avg_latency(&disconnected).is_none());
        assert!(service.state.get_avg_latency(&banned).is_none());
    }

    #[tokio::test]
    async fn lagged_connectivity_events_prune_to_connected_peers() {
        let (connectivity, mock) = create_connectivity_mock();
        let mock_state = mock.spawn();
        let (sender, receiver) = reply_channel::unbounded();
        let (publisher, _) = broadcast::channel(200);
        let mut handle = LivenessHandle::new(sender, publisher.clone());
        let connected = random_node_id();
        let gone = random_node_id();
        let (conn, _requests) = create_dummy_peer_connection(connected.clone());
        mock_state.add_active_connection(conn).await;
        // A monitored peer that is not connected (yet) keeps its in-flight ping
        let monitored_pong = create_dummy_message(PingPongMessage::pong_with_metadata(3, Metadata::new()));
        let monitored = monitored_pong.source_peer.node_id.clone();
        let mut state = LivenessState::new();
        for (nonce, node_id) in [(1, &connected), (2, &gone)] {
            state.add_inflight_ping(nonce, node_id.clone(), MAX_INFLIGHT_TTL);
            state.record_pong(nonce, node_id).unwrap();
        }
        state.add_inflight_ping(3, monitored.clone(), MAX_INFLIGHT_TTL);
        let (ping_tx, ping_rx) = mpsc::unbounded_channel();
        let mut subscriber = publisher.subscribe();
        let shutdown = Shutdown::new();
        let (outbound_tx, _) = mpsc::unbounded_channel();
        let service = LivenessService::new(
            LivenessConfig {
                monitored_peers: vec![monitored],
                ..Default::default()
            },
            receiver,
            wrappers::UnboundedReceiverStream::new(ping_rx),
            state,
            connectivity,
            OutboundMessageRequester::new(outbound_tx),
            publisher,
            shutdown.to_signal(),
            build_peer_manager(),
        );
        // Overflow the mock's event channel (capacity 10, rounded up to 16) before the service reads it, so its first
        // read is `Lagged`
        for _ in 0..32 {
            mock_state.publish_event(ConnectivityEvent::PeerConnectFailed(random_node_id()));
        }
        task::spawn(service.run());

        time::timeout(Duration::from_secs(5), async {
            while handle.get_avg_latency(gone.clone()).await.unwrap().is_some() {
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(handle.get_avg_latency(connected).await.unwrap().is_some());

        ping_tx.send(monitored_pong).unwrap();
        let event = time::timeout(Duration::from_secs(5), subscriber.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(&*event, LivenessEvent::ReceivedPong(pong) if pong.nonce == 3));
    }

    #[tokio::test]
    async fn connectivity_events_reach_the_running_service() {
        let (connectivity, mock) = create_connectivity_mock();
        let mock_state = mock.spawn();
        let (sender, receiver) = reply_channel::unbounded();
        let (publisher, _) = broadcast::channel(200);
        let mut handle = LivenessHandle::new(sender, publisher.clone());
        let node_id = random_node_id();
        let mut state = LivenessState::new();
        state.add_inflight_ping(1, node_id.clone(), MAX_INFLIGHT_TTL);
        state.record_pong(1, &node_id).unwrap();
        let shutdown = Shutdown::new();
        let (outbound_tx, _) = mpsc::unbounded_channel();
        let service = LivenessService::new(
            Default::default(),
            receiver,
            stream::empty(),
            state,
            connectivity,
            OutboundMessageRequester::new(outbound_tx),
            publisher,
            shutdown.to_signal(),
            build_peer_manager(),
        );
        task::spawn(service.run());
        assert!(handle.get_avg_latency(node_id.clone()).await.unwrap().is_some());

        mock_state.publish_event(ConnectivityEvent::PeerDisconnected(node_id.clone(), Minimized::No));
        // The service handles requests and events in order of arrival, so poll until the event is processed
        time::timeout(Duration::from_secs(5), async {
            while handle.get_avg_latency(node_id.clone()).await.unwrap().is_some() {
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    /// Replies `Queued` to every outbound send request so that ping rounds complete without an
    /// outbound messaging service behind them.
    fn spawn_outbound_ack(mut outbound_rx: mpsc::UnboundedReceiver<DhtOutboundRequest>) {
        task::spawn(async move {
            while let Some(DhtOutboundRequest::SendMessage(_, _, reply_tx)) = outbound_rx.recv().await {
                let (_keep_alive, rx) = oneshot::channel();
                let _result = reply_tx.send(SendMessageResponse::Queued(
                    vec![MessageSendState::new(MessageTag::new(), rx)].into(),
                ));
            }
        });
    }

    /// Spawns a liveness service that auto-pings a single monitored peer which never pongs back.
    /// Returns the connectivity mock state (so disconnect attempts can be observed) and the shutdown
    /// that keeps the service alive.
    async fn spawn_never_ponged_liveness(
        node_id: NodeId,
        mut config: LivenessConfig,
    ) -> (ConnectivityManagerMockState, Shutdown) {
        config.monitored_peers = vec![node_id];
        let (connectivity, mock) = create_connectivity_mock();
        let mock_state = mock.spawn();

        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        spawn_outbound_ack(outbound_rx);

        let (publisher, _) = broadcast::channel(200);
        let shutdown = Shutdown::new();
        let service = LivenessService::new(
            config,
            stream::empty(),
            stream::empty(),
            LivenessState::new(),
            connectivity,
            OutboundMessageRequester::new(outbound_tx),
            publisher,
            shutdown.to_signal(),
            build_peer_manager(),
        );
        task::spawn(service.run());

        (mock_state, shutdown)
    }

    fn random_node_id() -> NodeId {
        let (_, pk) = CommsPublicKey::random_keypair(&mut rand::rng());
        NodeId::from_key(&pk)
    }

    /// A short `auto_ping_interval` must not shorten the in-flight ping TTL. Pre-fix, the interval was
    /// used as the TTL, so 20ms rounds meant every unanswered ping expired immediately and the peer was
    /// disconnected after three rounds (~60ms).
    #[tokio::test]
    async fn short_ping_interval_does_not_shorten_inflight_ttl() {
        let node_id = random_node_id();
        let (mock_state, _shutdown) = spawn_never_ponged_liveness(node_id, LivenessConfig {
            auto_ping_interval: Some(Duration::from_millis(20)),
            max_allowed_ping_failures: 2,
            // Left at the default 30s - far longer than this test runs for.
            ..Default::default()
        })
        .await;

        // ~25 ping rounds, none of them answered.
        time::sleep(Duration::from_millis(500)).await;

        // `disconnect_failed_peers` only fetches a connection once a peer is over the failure threshold,
        // so zero `GetConnection` calls proves the failed-ping counter never got there.
        assert_eq!(
            mock_state.count_calls_containing("GetConnection").await,
            0,
            "liveness attempted a disconnect even though max_inflight_ttl had not elapsed"
        );
    }

    /// Control for the test above: with a genuinely short `max_inflight_ttl`, failures do accumulate and a
    /// disconnect is attempted. This is what makes the assertion above meaningful.
    #[tokio::test]
    async fn expired_inflight_ttl_still_disconnects() {
        let node_id = random_node_id();
        let (mock_state, _shutdown) = spawn_never_ponged_liveness(node_id, LivenessConfig {
            auto_ping_interval: Some(Duration::from_millis(20)),
            max_allowed_ping_failures: 2,
            max_inflight_ttl: Duration::from_millis(1),
            ..Default::default()
        })
        .await;

        let mut attempts = 0;
        while mock_state.count_calls_containing("GetConnection").await == 0 {
            attempts += 1;
            assert!(attempts <= 50, "liveness never attempted to disconnect the failed peer");
            time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Liveness must not tear down a connection that another subsystem (e.g. block sync) is actively
    /// holding, mirroring the `is_strongly_held` guard in the connectivity manager's reapers.
    #[tokio::test]
    async fn strongly_held_connections_are_not_disconnected() {
        let node_id = random_node_id();
        let (conn, mut conn_rx) = create_dummy_peer_connection(node_id.clone());
        let _strong_holder = conn.clone_strong();

        let (mock_state, _shutdown) = spawn_never_ponged_liveness(node_id.clone(), LivenessConfig {
            auto_ping_interval: Some(Duration::from_millis(20)),
            max_allowed_ping_failures: 2,
            max_inflight_ttl: Duration::from_millis(1),
            ..Default::default()
        })
        .await;
        mock_state.add_active_connection(conn).await;

        // Wait until liveness has decided this peer is failed and looked its connection up.
        let mut attempts = 0;
        while mock_state.count_calls_containing("GetConnection").await == 0 {
            attempts += 1;
            assert!(
                attempts <= 50,
                "liveness never considered the failed peer for disconnect"
            );
            time::sleep(Duration::from_millis(20)).await;
        }
        // Give it a few more rounds to (incorrectly) disconnect.
        time::sleep(Duration::from_millis(200)).await;

        assert!(
            conn_rx.try_recv().is_err(),
            "liveness disconnected a strongly held connection"
        );
    }

    /// Control for the test above: a weakly held connection over the failure threshold is disconnected.
    #[tokio::test]
    async fn weakly_held_failed_connections_are_disconnected() {
        let node_id = random_node_id();
        let (conn, mut conn_rx) = create_dummy_peer_connection(node_id.clone());

        let (mock_state, _shutdown) = spawn_never_ponged_liveness(node_id.clone(), LivenessConfig {
            auto_ping_interval: Some(Duration::from_millis(20)),
            max_allowed_ping_failures: 2,
            max_inflight_ttl: Duration::from_millis(1),
            ..Default::default()
        })
        .await;
        mock_state.add_active_connection(conn).await;

        let mut attempts = 0;
        let req = loop {
            if let Ok(req) = conn_rx.try_recv() {
                break req;
            }
            attempts += 1;
            assert!(attempts <= 50, "liveness never disconnected the failed peer");
            time::sleep(Duration::from_millis(20)).await;
        };
        assert!(matches!(req, PeerConnectionRequest::Disconnect(..)));
    }

    #[tokio::test]
    async fn start_ping_round_deduplicates_monitored_peers_and_counts_pings_sent() {
        let node_id = random_node_id();
        let (conn, _conn_rx) = create_dummy_peer_connection(node_id.clone());

        let (connectivity, mock) = create_connectivity_mock();
        let mock_state = mock.spawn();
        mock_state.add_active_connection(conn).await;

        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        spawn_outbound_ack(outbound_rx);

        let (publisher, mut subscriber) = broadcast::channel(200);
        let shutdown = Shutdown::new();
        let config = LivenessConfig {
            num_peers_per_round: 1,
            monitored_peers: vec![node_id.clone(), node_id],
            ..Default::default()
        };
        let mut service = LivenessService::new(
            config,
            stream::empty(),
            stream::empty(),
            LivenessState::new(),
            connectivity,
            OutboundMessageRequester::new(outbound_tx),
            publisher,
            shutdown.to_signal(),
            build_peer_manager(),
        );

        service.start_ping_round().await.unwrap();
        assert_eq!(service.state.pings_sent(), 1);

        let event = subscriber.try_recv().unwrap();
        assert!(matches!(&*event, LivenessEvent::PingRoundBroadcast(1)));
    }
}
