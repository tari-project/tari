// Copyright 2020, The Tari Project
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

use std::{error::Error, time::Duration};

use multiaddr::{Multiaddr, Protocol};
use tari_shutdown::Shutdown;
use tari_test_utils::unpack_enum;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
    time,
    time::timeout,
};
use tokio_stream::StreamExt;

use crate::{
    Minimized,
    backoff::ConstantBackoff,
    connection_manager::{
        ConnectionDirection,
        ConnectionManagerConfig,
        ConnectionManagerError,
        dialer::{Dialer, DialerRequest},
        listener::PeerListener,
        manager::ConnectionManagerEvent,
        tests::create_test_peer,
    },
    net_address::{MultiaddressesWithStats, PeerAddressSource},
    noise::NoiseConfig,
    peer_manager::{NodeId, Peer, PeerFeatures, PeerManager},
    protocol::{IdentityProtocolError, ProtocolId},
    test_utils::{build_peer_manager, node_identity::build_node_identity},
    transports::{MemoryTransport, Transport},
    types::TransportProtocol,
};

#[test]
fn dial_addresses_follow_transport_preference_order() -> Result<(), Box<dyn Error>> {
    let ip4: Multiaddr = "/ip4/127.0.0.1/tcp/18189".parse()?;
    let ip6: Multiaddr = "/ip6/::1/tcp/18189".parse()?;
    let onion: Multiaddr = "/onion3/vww6ybal4bd7szmgncyruucpgfkqahzddi37ktceo3ah7ngmcopnpyyd:18189".parse()?;
    let memory: Multiaddr = "/memory/1".parse()?;

    let mut tcp_tor_addresses = vec![onion.clone(), memory.clone(), ip6.clone(), ip4.clone()];
    Dialer::<MemoryTransport, ConstantBackoff>::sort_addresses_by_transport_preference(&mut tcp_tor_addresses, &[
        TransportProtocol::Ipv4,
        TransportProtocol::Ipv6,
        TransportProtocol::Onion,
    ]);
    assert_eq!(tcp_tor_addresses, vec![
        ip4.clone(),
        ip6.clone(),
        onion.clone(),
        memory.clone()
    ]);

    let mut tor_tcp_addresses = vec![ip4.clone(), memory.clone(), ip6.clone(), onion.clone()];
    Dialer::<MemoryTransport, ConstantBackoff>::sort_addresses_by_transport_preference(&mut tor_tcp_addresses, &[
        TransportProtocol::Onion,
        TransportProtocol::Ipv4,
        TransportProtocol::Ipv6,
    ]);
    assert_eq!(tor_tcp_addresses, vec![onion, ip4, ip6, memory]);

    Ok(())
}

#[tokio::test]
async fn listen() -> Result<(), Box<dyn Error>> {
    let (event_tx, _) = mpsc::channel(1);
    let shutdown = Shutdown::new();
    let peer_manager = build_peer_manager(&create_test_peer())?;
    let node_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config = NoiseConfig::new(node_identity.clone());
    let listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse()?,
        MemoryTransport,
        noise_config.clone(),
        event_tx,
        peer_manager,
        node_identity,
        shutdown.to_signal(),
    );

    let mut bind_addr = listener.listen().await?;

    unpack_enum!(Protocol::Memory(port) = bind_addr.pop().unwrap());
    assert!(port > 0);

    shutdown.trigger();

    Ok(())
}

#[tokio::test]
async fn smoke() {
    // This test sets up Dialer and Listener components, uses the Dialer to dial the Listener,
    // asserts the emitted events are correct, opens a substream, sends a small message over the substream,
    // receives and checks the message and then disconnects and shuts down.
    let (event_tx, mut event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    let node_identity1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config1 = NoiseConfig::new(node_identity1.clone());
    let expected_proto = ProtocolId::from_static(b"/tari/test-proto");
    let supported_protocols = vec![expected_proto.clone()];
    let peer_manager1 = build_peer_manager(&node_identity1.to_peer()).unwrap();
    let mut listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        noise_config1,
        event_tx.clone(),
        peer_manager1.clone(),
        node_identity1.clone(),
        shutdown.to_signal(),
    );
    listener.set_supported_protocols(supported_protocols.clone());

    // Get the listening address of the peer
    let address = listener.listen().await.unwrap();

    let node_identity2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config2 = NoiseConfig::new(node_identity2.clone());
    let (request_tx, request_rx) = mpsc::channel(1);
    let peer_manager2 = build_peer_manager(&node_identity2.to_peer()).unwrap();
    let mut dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        node_identity2.clone(),
        peer_manager2.clone(),
        MemoryTransport,
        noise_config2,
        ConstantBackoff::new(Duration::from_millis(100)),
        request_rx,
        event_tx,
        shutdown.to_signal(),
    );
    dialer.set_supported_protocols(supported_protocols.clone());

    let dialer_fut = tokio::spawn(dialer.run());

    let mut peer = node_identity1.to_peer();
    peer.addresses = MultiaddressesWithStats::from_addresses_with_source(vec![address], &PeerAddressSource::Config);
    peer.set_id_for_test(1);

    let (reply_tx, reply_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(peer), Some(reply_tx)))
        .await
        .unwrap();

    let mut outbound_peer_conn = reply_rx.await.unwrap().unwrap();

    // Open a substream
    {
        let mut out_stream = outbound_peer_conn
            .open_substream(&ProtocolId::from_static(b"/tari/test-proto"))
            .await
            .unwrap();
        out_stream.stream.write_all(b"HELLO").await.unwrap();
        out_stream.stream.flush().await.unwrap();
    }

    // Read PeerConnected events - we don't know which connection is which
    let mut conn1 = None;
    let mut conn2 = None;
    let mut new_inbound_substream = None;

    while conn1.is_none() || conn2.is_none() || new_inbound_substream.is_none() {
        let event = event_rx.recv().await.unwrap();
        match event {
            ConnectionManagerEvent::PeerConnected(conn) => {
                if conn1.is_none() {
                    conn1 = Some(conn);
                } else {
                    conn2 = Some(conn);
                }
            },
            ConnectionManagerEvent::NewInboundSubstream(node_id, proto, in_stream) => {
                new_inbound_substream = Some((node_id, proto, in_stream));
            },
            _ => panic!("Unexpected event: {event:?}"),
        }
    }

    // Ensure all expected events were received
    let mut conn1 = conn1.expect("Expected conn1 to be set");
    let _conn2 = conn2.expect("Expected conn2 to be set");
    let (node_id, proto, mut in_stream) = new_inbound_substream.expect("Expected NewInboundSubstream event");

    // Validate the NewInboundSubstream event
    assert_eq!(&node_id, node_identity2.node_id());
    assert_eq!(proto, expected_proto);

    let mut buf = [0u8; 5];
    in_stream.read_exact(&mut buf).await.unwrap();
    assert_eq!(buf, *b"HELLO");

    // Each side persists the other while the connection is established, but the write does not
    // happen inline with the `PeerConnected` event this test waited on, so poll rather than read
    // once. This used to be read after `shutdown.trigger()` below, which raced the write against
    // teardown and made the test flaky on slow machines.
    let peer2 = find_peer_eventually(&peer_manager1, node_identity2.node_id(), "listener").await;
    let peer1 = find_peer_eventually(&peer_manager2, node_identity1.node_id(), "dialer").await;

    assert_eq!(&peer1.public_key, node_identity1.public_key());
    assert_eq!(&peer2.public_key, node_identity2.public_key());

    // Disconnect conn1
    conn1.disconnect(Minimized::No, "unit test").await.unwrap();
    // conn2.disconnect(Minimized::No).await.unwrap();

    shutdown.trigger();

    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}

/// Wait for `node_id` to appear in `peer_manager`, which the connection handshake writes
/// asynchronously.
async fn find_peer_eventually(peer_manager: &PeerManager, node_id: &NodeId, side: &str) -> Peer {
    for _ in 0..100 {
        if let Some(peer) = peer_manager.find_by_node_id(node_id).await.unwrap() {
            return peer;
        }
        time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{side} never persisted peer {node_id}");
}

#[tokio::test]
async fn banned() {
    let (event_tx, mut event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    let node_identity1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config1 = NoiseConfig::new(node_identity1.clone());
    let expected_proto = ProtocolId::from_static(b"/tari/test-proto");
    let supported_protocols = vec![expected_proto.clone()];
    let peer_manager1 = build_peer_manager(&node_identity1.to_peer()).unwrap();
    let mut listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        noise_config1,
        event_tx.clone(),
        peer_manager1.clone(),
        node_identity1.clone(),
        shutdown.to_signal(),
    );
    listener.set_supported_protocols(supported_protocols.clone());

    // Get the listener address of the peer
    let address = listener.listen().await.unwrap();

    let node_identity2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    // The listener has banned the dialer peer
    let mut peer = node_identity2.to_peer();
    peer.ban_for(Duration::from_secs(60 * 60), "".to_string());
    peer_manager1.add_or_update_peer(peer).await.unwrap();

    let noise_config2 = NoiseConfig::new(node_identity2.clone());
    let (request_tx, request_rx) = mpsc::channel(1);
    let peer_manager2 = build_peer_manager(&node_identity2.to_peer()).unwrap();
    let mut dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        node_identity2.clone(),
        peer_manager2.clone(),
        MemoryTransport,
        noise_config2,
        ConstantBackoff::new(Duration::from_millis(100)),
        request_rx,
        event_tx,
        shutdown.to_signal(),
    );
    dialer.set_supported_protocols(supported_protocols);

    let dialer_fut = tokio::spawn(dialer.run());

    let mut peer = node_identity1.to_peer();
    peer.addresses = MultiaddressesWithStats::from_addresses_with_source(vec![address], &PeerAddressSource::Config);
    peer.set_id_for_test(1);

    let (reply_tx, reply_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(peer), Some(reply_tx)))
        .await
        .unwrap();

    // Check that the dial failed. We're checking that the listener unexpectedly
    // closes the connection before the identity protocol has completed.
    let err = reply_rx.await.unwrap().unwrap_err();
    unpack_enum!(ConnectionManagerError::IdentityProtocolError(_err) = err);

    unpack_enum!(
        ConnectionManagerEvent::PeerInboundConnectFailed(ConnectionManagerError::PeerBanned) =
            event_rx.recv().await.unwrap()
    );

    shutdown.trigger();

    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}

#[tokio::test]
async fn excluded_yes() {
    let (event_tx, _event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    let node_identity1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config1 = NoiseConfig::new(node_identity1.clone());
    let expected_proto = ProtocolId::from_static(b"/tari/test-proto");
    let supported_protocols = vec![expected_proto.clone()];
    let peer_manager1 = build_peer_manager(&node_identity1.to_peer()).unwrap();
    let mut listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        noise_config1.clone(),
        event_tx.clone(),
        peer_manager1.clone(),
        node_identity1.clone(),
        shutdown.to_signal(),
    );
    listener.set_supported_protocols(supported_protocols.clone());

    // Get the listener address of the peer
    let address = listener.listen().await.unwrap();

    let node_identity2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config2 = NoiseConfig::new(node_identity2.clone());
    let (request_tx, request_rx) = mpsc::channel(1);
    let peer_manager2 = build_peer_manager(&node_identity2.to_peer()).unwrap();
    let connection_manager_config = ConnectionManagerConfig {
        excluded_dial_addresses: vec![address.to_string().parse().unwrap()],
        ..Default::default()
    };
    let mut dialer = Dialer::new(
        connection_manager_config,
        node_identity2.clone(),
        peer_manager2.clone(),
        MemoryTransport,
        noise_config2.clone(),
        ConstantBackoff::new(Duration::from_millis(100)),
        request_rx,
        event_tx.clone(),
        shutdown.to_signal(),
    );
    dialer.set_supported_protocols(supported_protocols.clone());

    let dialer_fut = tokio::spawn(dialer.run());

    let mut peer = node_identity1.to_peer();
    peer.addresses = MultiaddressesWithStats::from_addresses_with_source(vec![address], &PeerAddressSource::Config);
    peer.set_id_for_test(1);

    let (reply_tx, reply_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(peer), Some(reply_tx)))
        .await
        .unwrap();

    // Check that the dial failed. We're checking that the dial attempt was never made.
    let res = reply_rx.await.unwrap();
    assert_eq!(
        format!("{res:?}"),
        format!("Err(AllPeerAddressesAreExcluded(\"{}\"))", node_identity1.node_id())
    );

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}

#[tokio::test]
async fn excluded_no() {
    let (event_tx, _event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    let node_identity1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config1 = NoiseConfig::new(node_identity1.clone());
    let expected_proto = ProtocolId::from_static(b"/tari/test-proto");
    let supported_protocols = vec![expected_proto.clone()];
    let peer_manager1 = build_peer_manager(&node_identity1.to_peer()).unwrap();
    let mut listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        noise_config1.clone(),
        event_tx.clone(),
        peer_manager1.clone(),
        node_identity1.clone(),
        shutdown.to_signal(),
    );
    listener.set_supported_protocols(supported_protocols.clone());

    // Get the listener address of the peer
    let address = listener.listen().await.unwrap();

    let node_identity2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config2 = NoiseConfig::new(node_identity2.clone());
    let (request_tx, request_rx) = mpsc::channel(1);
    let peer_manager2 = build_peer_manager(&node_identity2.to_peer()).unwrap();
    let connection_manager_config = ConnectionManagerConfig {
        excluded_dial_addresses: vec![],
        ..Default::default()
    };
    let mut dialer = Dialer::new(
        connection_manager_config,
        node_identity2.clone(),
        peer_manager2.clone(),
        MemoryTransport,
        noise_config2.clone(),
        ConstantBackoff::new(Duration::from_millis(100)),
        request_rx,
        event_tx.clone(),
        shutdown.to_signal(),
    );
    dialer.set_supported_protocols(supported_protocols.clone());

    let dialer_fut = tokio::spawn(dialer.run());

    let mut peer = node_identity1.to_peer();
    peer.addresses = MultiaddressesWithStats::from_addresses_with_source(vec![address], &PeerAddressSource::Config);
    peer.set_id_for_test(1);

    let (reply_tx, reply_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(peer), Some(reply_tx)))
        .await
        .unwrap();

    // Check that the dial failed. We're checking that the dial attempt was never made.
    let res = reply_rx.await.unwrap();
    assert!(res.is_ok());

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn dialer_does_not_wedge_when_connection_manager_stops_draining_events() {
    // Regression test for the ConnectionManager <-> Dialer deadlock.
    //
    // The dialer publishes a PeerConnectFailed event for every failed dial. If that publish is
    // allowed to block indefinitely on a full event channel, the dialer stops draining its own
    // request channel — and the ConnectionManager, which is the only consumer of the event channel,
    // is itself blocked pushing into that request channel. Neither select! can drain the other and
    // the node stays isolated until it is restarted.
    //
    // Here we emulate a ConnectionManager that has stopped consuming events by never reading from
    // event_rx, and assert the dialer keeps servicing dial requests regardless.
    const NUM_DIALS: usize = 10;

    // Capacity 1 stands in for the real (32-deep) event channel; it fills on the first dial result.
    let (event_tx, _event_rx) = mpsc::channel(1);
    let shutdown = Shutdown::new();

    let node_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config = NoiseConfig::new(node_identity.clone());
    let peer_manager = build_peer_manager(&node_identity.to_peer()).unwrap();
    let (request_tx, request_rx) = mpsc::channel(NUM_DIALS);

    let dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        node_identity.clone(),
        peer_manager,
        MemoryTransport,
        noise_config,
        ConstantBackoff::new(Duration::from_millis(1)),
        request_rx,
        event_tx,
        shutdown.to_signal(),
    );
    let dialer_fut = tokio::spawn(dialer.run());

    // Every one of these peers advertises a memory address nothing is listening on, so each dial
    // fails and produces exactly the event that used to wedge the dialer.
    let mut replies = Vec::with_capacity(NUM_DIALS);
    for i in 0..NUM_DIALS {
        let mut peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE).to_peer();
        peer.addresses = MultiaddressesWithStats::from_addresses_with_source(
            vec![format!("/memory/{}", 60000 + i).parse().unwrap()],
            &PeerAddressSource::Config,
        );
        let (reply_tx, reply_rx) = oneshot::channel();
        request_tx
            .send(DialerRequest::Dial(Box::new(peer), Some(reply_tx)))
            .await
            .unwrap();
        replies.push(reply_rx);
    }

    // Before the fix the dialer parked on the second event publish and these never resolved.
    for (i, reply_rx) in replies.into_iter().enumerate() {
        let result = timeout(Duration::from_secs(60), reply_rx)
            .await
            .unwrap_or_else(|_| panic!("dialer stopped servicing requests at dial {i}"))
            .unwrap();
        assert!(result.is_err(), "expected dial {i} to an unbound address to fail");
    }

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}

#[tokio::test]
async fn wrong_key_endpoint_does_not_block_second_address() {
    let (event_tx, _event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    // The first address is served by a different node, so Noise completes with an unexpected static key
    let impostor_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let impostor = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        NoiseConfig::new(impostor_identity.clone()),
        event_tx.clone(),
        build_peer_manager(&impostor_identity.to_peer()).unwrap(),
        impostor_identity,
        shutdown.to_signal(),
    );
    let wrong_key_address = impostor.listen().await.unwrap();

    let node_identity1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        NoiseConfig::new(node_identity1.clone()),
        event_tx.clone(),
        build_peer_manager(&node_identity1.to_peer()).unwrap(),
        node_identity1.clone(),
        shutdown.to_signal(),
    );
    let address = listener.listen().await.unwrap();

    let node_identity2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (request_tx, request_rx) = mpsc::channel(1);
    let peer_manager2 = build_peer_manager(&node_identity2.to_peer()).unwrap();
    let dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        node_identity2.clone(),
        peer_manager2.clone(),
        MemoryTransport,
        NoiseConfig::new(node_identity2.clone()),
        ConstantBackoff::new(Duration::from_millis(100)),
        request_rx,
        event_tx,
        shutdown.to_signal(),
    );
    let dialer_fut = tokio::spawn(dialer.run());

    let mut peer = node_identity1.to_peer();
    peer.addresses = MultiaddressesWithStats::from_addresses_with_source(
        vec![wrong_key_address.clone(), address.clone()],
        &PeerAddressSource::Config,
    );
    assert_eq!(peer.addresses.address_iter().next(), Some(&wrong_key_address));
    peer.set_id_for_test(1);

    let (reply_tx, reply_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(peer), Some(reply_tx)))
        .await
        .unwrap();
    let conn = reply_rx.await.unwrap().unwrap();
    assert_eq!(conn.peer_node_id(), node_identity1.node_id());

    // The dialer writes the peer back after replying
    let mut stored = None;
    for _ in 0..100 {
        let peer = peer_manager2.find_by_node_id(node_identity1.node_id()).await.unwrap();
        if peer.as_ref().is_some_and(|p| p.addresses.last_seen().is_some()) {
            stored = peer;
            break;
        }
        time::sleep(Duration::from_millis(100)).await;
    }
    let stored = stored.expect("the dialer did not store the peer");
    let wrong_key = stored
        .addresses
        .iter()
        .find(|a| a.address() == &wrong_key_address)
        .unwrap();
    assert!(wrong_key.last_seen().is_none());
    assert!(wrong_key.connection_attempts() > 0);
    assert!(wrong_key.last_failed_reason().unwrap().contains("public key"));
    let good = stored.addresses.iter().find(|a| a.address() == &address).unwrap();
    assert!(good.last_seen().is_some());

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}

#[tokio::test]
async fn outbound_identity_timeout_does_not_ban() {
    let (event_tx, _event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    // The peer completes Noise and then never sends its identity
    let node_identity1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let noise_config1 = NoiseConfig::new(node_identity1.clone());
    let (mut listener, address) = MemoryTransport.listen(&"/memory/0".parse().unwrap()).await.unwrap();
    let stalled_peer = tokio::spawn(async move {
        let (mut socket, _) = listener.next().await.unwrap().unwrap();
        let mut wire_byte = [0u8; 1];
        socket.read_exact(&mut wire_byte).await.unwrap();
        let mut socket = noise_config1
            .upgrade_socket(socket, ConnectionDirection::Inbound)
            .await
            .unwrap();
        // Hold the socket open without replying
        let mut buf = [0u8; 1024];
        while socket.read(&mut buf).await.unwrap_or(0) > 0 {}
    });

    let node_identity2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (request_tx, request_rx) = mpsc::channel(1);
    let peer_manager2 = build_peer_manager(&node_identity2.to_peer()).unwrap();
    let dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        node_identity2.clone(),
        peer_manager2.clone(),
        MemoryTransport,
        NoiseConfig::new(node_identity2.clone()),
        ConstantBackoff::new(Duration::from_millis(100)),
        request_rx,
        event_tx,
        shutdown.to_signal(),
    );
    let dialer_fut = tokio::spawn(dialer.run());

    let mut peer = node_identity1.to_peer();
    peer.addresses =
        MultiaddressesWithStats::from_addresses_with_source(vec![address.clone()], &PeerAddressSource::Config);
    peer.set_id_for_test(1);

    let (reply_tx, reply_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(peer), Some(reply_tx)))
        .await
        .unwrap();
    let err = timeout(Duration::from_secs(30), reply_rx)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    unpack_enum!(ConnectionManagerError::IdentityProtocolError(IdentityProtocolError::Timeout) = err);

    // Wait for the dialer to write the peer back
    let peer = find_peer_eventually(&peer_manager2, node_identity1.node_id(), "dialer").await;
    assert!(!peer.is_banned());
    let peer = peer_manager2
        .find_by_public_key(node_identity1.public_key())
        .await
        .unwrap()
        .unwrap();
    assert!(!peer.is_banned());

    // Completing Noise alone does not mark the address seen: the failed identity exchange is recorded instead
    let mut stored = None;
    for _ in 0..100 {
        let peer = peer_manager2.find_by_node_id(node_identity1.node_id()).await.unwrap();
        if peer
            .as_ref()
            .and_then(|p| p.addresses.iter().find(|a| a.address() == &address))
            .is_some_and(|a| a.last_failed_reason().is_some())
        {
            stored = peer;
            break;
        }
        time::sleep(Duration::from_millis(100)).await;
    }
    let stored = stored.expect("the dialer did not record the failed attempt");
    let stalled = stored.addresses.iter().find(|a| a.address() == &address).unwrap();
    assert!(stalled.last_seen().is_none());
    assert!(stalled.connection_attempts() > 0);
    assert!(stalled.last_failed_reason().is_some());
    assert!(stored.addresses.last_seen().is_none());

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
    stalled_peer.abort();
}

#[tokio::test]
async fn inbound_connection_resolves_primary_pending_dial_and_preserves_subsequent_dial() {
    use crate::test_utils::mocks::create_dummy_peer_connection_with_direction;

    let (event_tx, _event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    let node_identity_local = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let peer_manager_local = build_peer_manager(&node_identity_local.to_peer()).unwrap();
    let (request_tx, request_rx) = mpsc::channel(10);
    let dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        node_identity_local.clone(),
        peer_manager_local.clone(),
        MemoryTransport,
        NoiseConfig::new(node_identity_local.clone()),
        // Long backoff keeps the primary dial pending while the inbound notification arrives.
        ConstantBackoff::new(Duration::from_secs(30)),
        request_rx,
        event_tx.clone(),
        shutdown.to_signal(),
    );
    let dialer_fut = tokio::spawn(dialer.run());

    let remote_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let mut remote_peer = remote_identity.to_peer();
    remote_peer.addresses = MultiaddressesWithStats::from_addresses_with_source(
        vec!["/memory/59999".parse().unwrap()],
        &PeerAddressSource::Config,
    );

    // Single primary caller dials `remote_peer`; no secondary waiter is queued.
    let (primary_tx, primary_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(remote_peer.clone()), Some(primary_tx)))
        .await
        .unwrap();

    // `remote_peer` connects inbound while our primary dial is still pending.
    let (inbound_conn, _inbound_requests) =
        create_dummy_peer_connection_with_direction(remote_identity.node_id().clone(), ConnectionDirection::Inbound);
    request_tx
        .send(DialerRequest::NotifyNewInboundConnection(Box::new(
            inbound_conn.clone(),
        )))
        .await
        .unwrap();

    let resolved = timeout(Duration::from_secs(5), primary_rx)
        .await
        .expect("primary dial caller timed out")
        .expect("primary dial reply channel dropped")
        .expect("inbound connection must resolve the primary pending dial with Ok(conn)");
    assert_eq!(resolved.peer_node_id(), remote_identity.node_id());
    assert!(resolved.direction().is_inbound());

    // Also verify both primary and queued secondary callers resolve when a second dial queues behind the first.
    let (first_tx, first_rx) = oneshot::channel();
    let (second_tx, second_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(remote_peer.clone()), Some(first_tx)))
        .await
        .unwrap();
    request_tx
        .send(DialerRequest::Dial(Box::new(remote_peer), Some(second_tx)))
        .await
        .unwrap();
    request_tx
        .send(DialerRequest::NotifyNewInboundConnection(Box::new(inbound_conn)))
        .await
        .unwrap();
    assert!(
        timeout(Duration::from_secs(5), first_rx)
            .await
            .unwrap()
            .unwrap()
            .is_ok()
    );
    assert!(
        timeout(Duration::from_secs(5), second_rx)
            .await
            .unwrap()
            .unwrap()
            .is_ok()
    );

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}

#[tokio::test]
async fn outbound_dial_refuses_peer_banned_before_socket_upgrade() {
    let (event_tx, _event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    let remote_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        NoiseConfig::new(remote_identity.clone()),
        event_tx.clone(),
        build_peer_manager(&remote_identity.to_peer()).unwrap(),
        remote_identity.clone(),
        shutdown.to_signal(),
    );
    let addr = listener.listen().await.unwrap();

    let local_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let local_pm = build_peer_manager(&local_identity.to_peer()).unwrap();
    let (request_tx, request_rx) = mpsc::channel(10);
    let dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        local_identity.clone(),
        local_pm.clone(),
        MemoryTransport,
        NoiseConfig::new(local_identity),
        // Short backoff so we can ban the peer in `local_pm` while the dial is already queued in `Dialer`.
        ConstantBackoff::new(Duration::from_millis(80)),
        request_rx,
        event_tx,
        shutdown.to_signal(),
    );
    let dialer_fut = tokio::spawn(dialer.run());

    let mut remote_peer = remote_identity.to_peer();
    remote_peer.addresses = MultiaddressesWithStats::from_addresses_with_source(vec![addr], &PeerAddressSource::Config);
    local_pm.add_or_update_peer(remote_peer.clone()).await.unwrap();

    let (reply_tx, reply_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(remote_peer), Some(reply_tx)))
        .await
        .unwrap();

    // Ban lands in `local_pm` while the dial is already in flight inside `Dialer`.
    local_pm
        .ban_peer(
            remote_identity.public_key(),
            Duration::from_secs(600),
            "banned mid-dial".to_string(),
        )
        .await
        .unwrap();

    let err = timeout(Duration::from_secs(5), reply_rx)
        .await
        .expect("dial timed out")
        .unwrap()
        .unwrap_err();
    unpack_enum!(ConnectionManagerError::PeerBanned = err);

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}

#[tokio::test]
async fn cancelled_identity_upgrade_aborts_promptly_without_cancelling_new_dial_and_updates_features() {
    let (event_tx, _event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    let remote_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let remote_noise = NoiseConfig::new(remote_identity.clone());
    // Stalled endpoint completes Noise so the first dial enters `perform_identity_exchange`, then stalls.
    let (mut stalled_listener, stalled_addr) = MemoryTransport.listen(&"/memory/0".parse().unwrap()).await.unwrap();
    let stalled_task = tokio::spawn(async move {
        if let Some(Ok((mut socket, _))) = stalled_listener.next().await {
            let mut wire_byte = [0u8; 1];
            socket.read_exact(&mut wire_byte).await.unwrap();
            let mut noise_sock = remote_noise
                .upgrade_socket(socket, ConnectionDirection::Inbound)
                .await
                .unwrap();
            let mut buf = [0u8; 64];
            while noise_sock.read(&mut buf).await.unwrap_or(0) > 0 {}
        }
    });

    // Healthy listener for the same `remote_identity` used by the immediate re-dial.
    let real_listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        NoiseConfig::new(remote_identity.clone()),
        event_tx.clone(),
        build_peer_manager(&remote_identity.to_peer()).unwrap(),
        remote_identity.clone(),
        shutdown.to_signal(),
    );
    let real_addr = real_listener.listen().await.unwrap();

    let local_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let local_pm = build_peer_manager(&local_identity.to_peer()).unwrap();
    let (request_tx, request_rx) = mpsc::channel(10);
    let dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        local_identity.clone(),
        local_pm.clone(),
        MemoryTransport,
        NoiseConfig::new(local_identity),
        ConstantBackoff::new(Duration::from_millis(10)),
        request_rx,
        event_tx,
        shutdown.to_signal(),
    );
    let dialer_fut = tokio::spawn(dialer.run());

    let mut stalled_peer = remote_identity.to_peer();
    stalled_peer.features = PeerFeatures::COMMUNICATION_CLIENT;
    stalled_peer.addresses =
        MultiaddressesWithStats::from_addresses_with_source(vec![stalled_addr], &PeerAddressSource::Config);
    local_pm.add_or_update_peer(stalled_peer.clone()).await.unwrap();

    let (first_tx, first_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(stalled_peer), Some(first_tx)))
        .await
        .unwrap();

    // Give the first dial a moment to complete Noise and block in `perform_identity_exchange`.
    time::sleep(Duration::from_millis(150)).await;

    // Cancel the stalled dial and immediately issue a fresh dial to `real_addr`.
    request_tx
        .send(DialerRequest::CancelPendingDial(remote_identity.node_id().clone()))
        .await
        .unwrap();

    let mut fresh_peer = remote_identity.to_peer();
    fresh_peer.features = PeerFeatures::COMMUNICATION_CLIENT;
    fresh_peer.addresses =
        MultiaddressesWithStats::from_addresses_with_source(vec![real_addr], &PeerAddressSource::Config);
    let (second_tx, second_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(fresh_peer), Some(second_tx)))
        .await
        .unwrap();

    // First dial must abort promptly (< 1s, not waiting out the full identity timeout) with DialCancelled.
    let first_err = timeout(Duration::from_secs(1), first_rx)
        .await
        .expect("cancelled identity exchange did not abort promptly")
        .unwrap()
        .unwrap_err();
    unpack_enum!(ConnectionManagerError::DialCancelled = first_err);

    // Second dial must succeed without being clobbered by the first dial's teardown, and persist `COMMUNICATION_NODE`.
    let conn = timeout(Duration::from_secs(5), second_rx)
        .await
        .expect("re-dial timed out")
        .unwrap()
        .expect("re-dial was erroneously cancelled by stale dial teardown");
    assert_eq!(conn.peer_features(), PeerFeatures::COMMUNICATION_NODE);

    let mut updated_features = None;
    for _ in 0..50 {
        let stored = local_pm
            .find_by_node_id(remote_identity.node_id())
            .await
            .unwrap()
            .unwrap();
        if stored.features == PeerFeatures::COMMUNICATION_NODE {
            updated_features = Some(stored.features);
            break;
        }
        time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        updated_features,
        Some(PeerFeatures::COMMUNICATION_NODE),
        "outbound dial write-back must update peer.features from the verified handshake claim"
    );

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
    stalled_task.abort();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn outbound_dial_older_handshake_claim_does_not_downgrade_stored_peer_features() {
    use chrono::Utc;
    use tari_crypto::keys::SecretKey;

    use crate::{
        peer_manager::{IdentitySignature, NodeIdentity, PeerFlags, PeerIdentityClaim},
        types::{CommsPublicKey, CommsSecretKey},
    };

    let (event_tx, _event_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();

    let now = Utc::now();
    let older_ts = now.checked_sub_signed(chrono::TimeDelta::hours(1)).unwrap();

    let remote_secret = CommsSecretKey::random(&mut rand::rng());
    let remote_pk = CommsPublicKey::from_secret_key(&remote_secret);
    let remote_node_id = NodeId::from_key(&remote_pk);

    // Remote listener presents an older signed claim advertising COMMUNICATION_CLIENT on a stale address.
    let stale_claimed_addr: Multiaddr = "/ip4/23.23.23.24/tcp/18189".parse().unwrap();
    let stale_claimed_addrs = vec![stale_claimed_addr.clone()];
    let older_sig = IdentitySignature::sign_new(
        &remote_secret,
        PeerFeatures::COMMUNICATION_CLIENT,
        &stale_claimed_addrs,
        older_ts,
    );
    let stale_remote_identity = std::sync::Arc::new(NodeIdentity::with_signature_unchecked(
        remote_secret.clone(),
        stale_claimed_addrs,
        PeerFeatures::COMMUNICATION_CLIENT,
        Some(older_sig),
    ));

    let listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        NoiseConfig::new(stale_remote_identity.clone()),
        event_tx.clone(),
        build_peer_manager(&stale_remote_identity.to_peer()).unwrap(),
        stale_remote_identity,
        shutdown.to_signal(),
    );
    let listen_addr = listener.listen().await.unwrap();

    // Local PeerManager already holds a strictly newer signed claim for the same peer advertising COMMUNICATION_NODE.
    let newer_addrs = vec![listen_addr.clone()];
    let newer_claim = PeerIdentityClaim {
        addresses: newer_addrs.clone(),
        features: PeerFeatures::COMMUNICATION_NODE,
        signature: IdentitySignature::sign_new(&remote_secret, PeerFeatures::COMMUNICATION_NODE, &newer_addrs, now),
    };
    let stored_peer = Peer::new(
        remote_pk,
        remote_node_id.clone(),
        MultiaddressesWithStats::from_addresses_with_source(newer_addrs, &PeerAddressSource::FromDiscovery {
            peer_identity_claim: newer_claim,
        }),
        PeerFlags::SEED,
        PeerFeatures::COMMUNICATION_NODE,
        vec![],
        "tari/basenode/6.3.0".to_string(),
    );

    let local_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let local_pm = build_peer_manager(&local_identity.to_peer()).unwrap();
    local_pm.add_or_update_peer(stored_peer).await.unwrap();

    let (request_tx, request_rx) = mpsc::channel(10);
    let dialer = Dialer::new(
        ConnectionManagerConfig::default(),
        local_identity.clone(),
        local_pm.clone(),
        MemoryTransport,
        NoiseConfig::new(local_identity),
        ConstantBackoff::new(Duration::from_millis(10)),
        request_rx,
        event_tx.clone(),
        shutdown.to_signal(),
    );
    let dialer_fut = tokio::spawn(dialer.run());

    let peer_to_dial = local_pm.find_by_node_id(&remote_node_id).await.unwrap().unwrap();
    let (reply_tx, reply_rx) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(peer_to_dial), Some(reply_tx)))
        .await
        .unwrap();

    let conn = timeout(Duration::from_secs(5), reply_rx)
        .await
        .expect("outbound dial timed out")
        .unwrap()
        .expect("outbound dial failed");
    assert_eq!(conn.peer_node_id(), &remote_node_id);

    // Wait for `Dialer::handle_dial_result`'s write-back (`last_seen` becomes `Some` on the dialed address).
    let mut persisted_after_dial = None;
    for _ in 0..100 {
        let candidate = local_pm.find_by_node_id(&remote_node_id).await.unwrap().unwrap();
        if candidate.addresses.last_seen().is_some() {
            persisted_after_dial = Some(candidate);
            break;
        }
        time::sleep(Duration::from_millis(20)).await;
    }
    let persisted = persisted_after_dial.expect("dialer did not complete peer write-back");
    assert_eq!(
        persisted.features,
        PeerFeatures::COMMUNICATION_NODE,
        "older signed handshake claim must not downgrade stored COMMUNICATION_NODE features on write-back"
    );
    assert!(persisted.is_seed());
    assert!(persisted.addresses.contains(&listen_addr));
    assert!(!persisted.addresses.contains(&stale_claimed_addr));

    // Conversely, when the remote peer presents a strictly newer signed claim, write-back updates `features`.
    let newer_remote_secret = CommsSecretKey::random(&mut rand::rng());
    let newer_remote_pk = CommsPublicKey::from_secret_key(&newer_remote_secret);
    let newer_remote_node_id = NodeId::from_key(&newer_remote_pk);
    let newer_handshake_addr: Multiaddr = "/ip4/23.23.23.25/tcp/18189".parse().unwrap();
    let newer_handshake_addrs = vec![newer_handshake_addr.clone()];
    let newer_handshake_sig = IdentitySignature::sign_new(
        &newer_remote_secret,
        PeerFeatures::COMMUNICATION_NODE,
        &newer_handshake_addrs,
        now,
    );
    let newer_remote_identity = std::sync::Arc::new(NodeIdentity::with_signature_unchecked(
        newer_remote_secret.clone(),
        newer_handshake_addrs,
        PeerFeatures::COMMUNICATION_NODE,
        Some(newer_handshake_sig),
    ));
    let newer_listener = PeerListener::new(
        Default::default(),
        "/memory/0".parse().unwrap(),
        MemoryTransport,
        NoiseConfig::new(newer_remote_identity.clone()),
        event_tx,
        build_peer_manager(&newer_remote_identity.to_peer()).unwrap(),
        newer_remote_identity,
        shutdown.to_signal(),
    );
    let newer_listen_addr = newer_listener.listen().await.unwrap();

    let older_stored_addrs = vec![newer_listen_addr.clone()];
    let older_stored_claim = PeerIdentityClaim {
        addresses: older_stored_addrs.clone(),
        features: PeerFeatures::COMMUNICATION_CLIENT,
        signature: IdentitySignature::sign_new(
            &newer_remote_secret,
            PeerFeatures::COMMUNICATION_CLIENT,
            &older_stored_addrs,
            older_ts,
        ),
    };
    let older_stored_peer = Peer::new(
        newer_remote_pk,
        newer_remote_node_id.clone(),
        MultiaddressesWithStats::from_addresses_with_source(older_stored_addrs, &PeerAddressSource::FromDiscovery {
            peer_identity_claim: older_stored_claim,
        }),
        PeerFlags::NONE,
        PeerFeatures::COMMUNICATION_CLIENT,
        vec![],
        String::new(),
    );
    local_pm.add_or_update_peer(older_stored_peer).await.unwrap();

    let older_peer_to_dial = local_pm.find_by_node_id(&newer_remote_node_id).await.unwrap().unwrap();
    let (reply_tx2, reply_rx2) = oneshot::channel();
    request_tx
        .send(DialerRequest::Dial(Box::new(older_peer_to_dial), Some(reply_tx2)))
        .await
        .unwrap();
    timeout(Duration::from_secs(5), reply_rx2)
        .await
        .expect("second outbound dial timed out")
        .unwrap()
        .expect("second outbound dial failed");

    let mut upgraded_after_dial = None;
    for _ in 0..100 {
        let candidate = local_pm.find_by_node_id(&newer_remote_node_id).await.unwrap().unwrap();
        if candidate.features == PeerFeatures::COMMUNICATION_NODE {
            upgraded_after_dial = Some(candidate);
            break;
        }
        time::sleep(Duration::from_millis(20)).await;
    }
    let upgraded = upgraded_after_dial.expect("newer signed handshake claim did not update stored features");
    assert_eq!(upgraded.features, PeerFeatures::COMMUNICATION_NODE);
    assert!(upgraded.addresses.contains(&newer_handshake_addr));

    shutdown.trigger();
    timeout(Duration::from_secs(5), dialer_fut).await.unwrap().unwrap();
}
