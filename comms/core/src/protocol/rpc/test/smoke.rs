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

#![allow(clippy::indexing_slicing)]
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use futures::StreamExt;
use tari_shutdown::Shutdown;
use tari_test_utils::unpack_enum;
use tari_utilities::hex::Hex;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{RwLock, mpsc},
    task,
    time,
};
use tokio_stream::Stream;

use crate::{
    NodeIdentity,
    Substream,
    framing,
    multiplexing::{Control, Yamux},
    peer_manager::NodeId,
    protocol::{
        ProtocolEvent,
        ProtocolId,
        ProtocolNotification,
        rpc,
        rpc::{
            RpcError,
            RpcPoolClient,
            RpcServer,
            RpcServerBuilder,
            RpcStatusCode,
            context::RpcCommsBackend,
            error::HandshakeRejectReason,
            handshake::RpcHandshakeError,
            server::NamedProtocolService,
            test::{
                greeting_service::{
                    GreetingClient,
                    GreetingRpc,
                    GreetingServer,
                    GreetingService,
                    SayHelloRequest,
                    SlowGreetingService,
                    SlowStreamRequest,
                },
                mock::create_mocked_rpc_context,
            },
        },
    },
    test_utils::{node_identity::build_node_identity, transport::build_multiplexed_connections},
};

pub(super) async fn setup_service_with_builder<T: GreetingRpc>(
    service_impl: T,
    builder: RpcServerBuilder,
) -> (
    mpsc::Sender<ProtocolNotification<Substream>>,
    task::JoinHandle<()>,
    RpcCommsBackend,
    Shutdown,
) {
    let (notif_tx, notif_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();
    let (context, _) = create_mocked_rpc_context();
    let server_hnd = task::spawn({
        let context = context.clone();
        let shutdown_signal = shutdown.to_signal();
        async move {
            let fut = builder
                .finish()
                .add_service(GreetingServer::new(service_impl))
                .serve(notif_rx, context);

            tokio::select! {
                biased;
                _ = shutdown_signal => {},
                r = fut => r.unwrap(),
            }
        }
    });

    (notif_tx, server_hnd, context, shutdown)
}

pub(super) async fn setup_service<T: GreetingRpc>(
    service_impl: T,
    num_concurrent_sessions: usize,
) -> (
    mpsc::Sender<ProtocolNotification<Substream>>,
    task::JoinHandle<()>,
    RpcCommsBackend,
    Shutdown,
) {
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(num_concurrent_sessions)
        .with_minimum_client_deadline(Duration::from_secs(0));
    setup_service_with_builder(service_impl, builder).await
}

fn spawn_inbound(
    mut inbound: impl Stream<Item = Substream> + Unpin + Send + 'static,
    notif_tx: mpsc::Sender<ProtocolNotification<Substream>>,
    node_id: NodeId,
) -> task::JoinHandle<()> {
    task::spawn(async move {
        while let Some(stream) = inbound.next().await {
            notif_tx
                .send(ProtocolNotification::new(
                    ProtocolId::from_static(GreetingClient::PROTOCOL_NAME),
                    ProtocolEvent::NewInboundSubstream(node_id.clone(), stream),
                ))
                .await
                .unwrap();
        }
    })
}

pub(super) async fn setup<T: GreetingRpc>(
    service_impl: T,
    num_concurrent_sessions: usize,
) -> (Control, Yamux, task::JoinHandle<()>, Arc<NodeIdentity>, Shutdown) {
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(num_concurrent_sessions)
        .with_minimum_client_deadline(Duration::from_secs(0));
    setup_with_builder(service_impl, builder).await
}

pub(super) async fn setup_with_builder<T: GreetingRpc>(
    service_impl: T,
    builder: RpcServerBuilder,
) -> (Control, Yamux, task::JoinHandle<()>, Arc<NodeIdentity>, Shutdown) {
    let (notif_tx, server_hnd, context, shutdown) = setup_service_with_builder(service_impl, builder).await;
    let (_, inbound, outbound) = build_multiplexed_connections().await;
    let inbound_control = inbound.get_yamux_control();

    let node_identity = build_node_identity(Default::default());
    let node_id = node_identity.node_id().clone();
    spawn_inbound(inbound.into_incoming(), notif_tx.clone(), node_id);

    // Notify that a peer wants to speak the greeting RPC protocol
    context
        .peer_manager()
        .add_or_update_peer(node_identity.to_peer())
        .await
        .unwrap();

    (inbound_control, outbound, server_hnd, node_identity, shutdown)
}

#[tokio::test]
async fn request_response_errors_and_streaming() {
    let (_inbound, outbound, server_hnd, node_identity, shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .with_deadline_grace_period(Duration::from_secs(5))
        .with_handshake_timeout(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    // Latency is available "for free" as part of the connect protocol
    assert!(client.get_last_request_latency().is_some());

    let resp = client
        .say_hello(SayHelloRequest {
            name: "Yathvan".to_string(),
            language: 1,
        })
        .await
        .unwrap();
    assert_eq!(resp.greeting, "Jambo Yathvan");

    let resp = client.get_greetings(4).await.unwrap();
    let greetings = resp.map(|r| r.unwrap()).collect::<Vec<_>>().await;
    assert_eq!(greetings, ["Sawubona", "Jambo", "Bonjour", "Hello"]);

    let err = client.return_error().await.unwrap_err();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    assert_eq!(status.as_status_code(), RpcStatusCode::NotImplemented);
    assert_eq!(status.details(), "I haven't gotten to this yet :(");

    let stream = client.streaming_error("Gurglesplurb".to_string()).await.unwrap();
    let err = stream
        // StreamExt::collect has a Default trait bound which Result<_, _> cannot satisfy
        // so we must first collect the results into a Vec
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .collect::<Result<String, _>>()
        .unwrap_err();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    assert_eq!(status.as_status_code(), RpcStatusCode::BadRequest);
    assert_eq!(status.details(), "What does 'Gurglesplurb' mean?");

    let stream = client.streaming_error2().await.unwrap();
    let results = stream.collect::<Vec<_>>().await;
    assert_eq!(results.len(), 2);
    let first_reply = results.first().unwrap().as_ref().unwrap();
    assert_eq!(first_reply, "This is ok");

    let second_reply = results.get(1).unwrap().as_ref().unwrap_err();
    unpack_enum!(RpcError::RequestFailed(second_reply) = second_reply);
    assert_eq!(second_reply.as_status_code(), RpcStatusCode::BadRequest);
    assert_eq!(second_reply.details(), "This is a problem");

    let pk_hex = client.get_public_key_hex().await.unwrap();
    assert_eq!(pk_hex, node_identity.public_key().to_hex());

    client.close().await;

    let err = client
        .say_hello(SayHelloRequest {
            name: String::new(),
            language: 0,
        })
        .await
        .unwrap_err();

    match err {
        // Because of the race between closing the request stream and sending on that stream in the above call
        // We can either get "this client was closed" or "the request you made was cancelled".
        // If we delay some small time, we'll probably always get the former (but arbitrary delays cause flakiness and
        // should be avoided)
        RpcError::ClientClosed | RpcError::RequestCancelled => {},
        err => panic!("Unexpected error {err:?}"),
    }

    shutdown.trigger();
    server_hnd.await.unwrap();
}

#[tokio::test]
async fn concurrent_requests() {
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    let mut cloned_client = client.clone();
    let spawned1 = task::spawn(async move {
        cloned_client
            .say_hello(SayHelloRequest {
                name: "Madeupington".to_string(),
                language: 2,
            })
            .await
            .unwrap()
    });
    let mut cloned_client = client.clone();
    let spawned2 = task::spawn(async move {
        let resp = cloned_client.get_greetings(5).await.unwrap().collect::<Vec<_>>().await;
        resp.into_iter().map(Result::unwrap).collect::<Vec<_>>()
    });
    let resp = client
        .say_hello(SayHelloRequest {
            name: "Yathvan".to_string(),
            language: 1,
        })
        .await
        .unwrap();
    assert_eq!(resp.greeting, "Jambo Yathvan");

    assert_eq!(spawned1.await.unwrap().greeting, "Bonjour Madeupington");
    assert_eq!(spawned2.await.unwrap(), GreetingService::DEFAULT_GREETINGS[..5]);
}

#[tokio::test]
async fn response_too_big() {
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::new(&[]), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    // The frame limit applies to what the client reads, i.e. responses (requests have their own, smaller cap)
    let framed = framing::canonical(socket, rpc::RPC_MAX_FRAME_SIZE);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    // RPC_MAX_FRAME_SIZE bytes will always be too large because of the overhead of the RpcResponse proto message
    let err = client
        .reply_with_msg_of_size(rpc::max_response_payload_size() as u64 - 4)
        .await
        .unwrap_err();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    unpack_enum!(RpcStatusCode::MalformedResponse = status.as_status_code());

    // Check that the exact frame size boundary works and that the session is still going
    let _string = client
        .reply_with_msg_of_size(rpc::max_response_payload_size() as u64 - 5)
        .await
        .unwrap();
}

#[tokio::test]
async fn ping_latency() {
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::new(&[]), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder().connect(framed).await.unwrap();

    let latency = client.ping().await.unwrap();
    // This is plenty (typically would be < 1ms over MemorySocket), however CI can be very slow, so to prevent flakiness
    // we leave a wide berth
    assert!(latency.as_secs() < 5);
}

#[tokio::test]
async fn server_shutdown_before_connect() {
    let (_inbound, outbound, _, _, shutdown) = setup(GreetingService::new(&[]), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    shutdown.trigger();

    let err = GreetingClient::connect(framed).await.unwrap_err();
    assert!(matches!(
        err,
        RpcError::HandshakeError(RpcHandshakeError::ServerClosedRequest)
    ));
}

#[tokio::test]
async fn timeout() {
    let delay = Arc::new(RwLock::new(Duration::from_secs(10)));
    let (_inbound, outbound, _, _, _shutdown) = setup(SlowGreetingService::new(delay.clone()), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(1))
        .with_deadline_grace_period(Duration::from_secs(1))
        .connect(framed)
        .await
        .unwrap();

    let err = client.say_hello(Default::default()).await.unwrap_err();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    assert_eq!(status.as_status_code(), RpcStatusCode::Timeout);

    *delay.write().await = Duration::from_secs(0);

    // The server should have hit the deadline and "reset" by waiting for another request without sending a response.
    // Test that this happens by checking that the next request is furnished correctly
    let resp = client.say_hello(Default::default()).await.unwrap();
    assert_eq!(resp.greeting, "took a while to load");
}

/// Frames tagged with the previous request id are ignored, and the request still times out at its own deadline
#[tokio::test]
async fn ignored_stale_responses_do_not_extend_the_deadline() {
    use futures::SinkExt;
    use prost::Message;

    use crate::{proto, protocol::rpc::handshake::Handshake};

    const DEADLINE: Duration = Duration::from_millis(100);
    const NUM_STALE: u32 = 20;
    let (_, inbound, outbound) = build_multiplexed_connections().await;
    let server = task::spawn(async move {
        let mut incoming = inbound.into_incoming();
        let mut framed = framing::canonical(incoming.next().await.unwrap(), 1024);
        Handshake::new(&mut framed).perform_server_handshake().await.unwrap();
        let request = proto::rpc::RpcRequest::decode(framed.next().await.unwrap().unwrap()).unwrap();
        // Each stale frame arrives just before the deadline would expire if it were restarted by the last frame
        for _ in 0..NUM_STALE {
            time::sleep(DEADLINE * 8 / 10).await;
            let stale = proto::rpc::RpcResponse {
                request_id: request.request_id - 1,
                payload: vec![1],
                ..Default::default()
            };
            if framed.send(stale.encode_to_vec().into()).await.is_err() {
                break;
            }
        }
        framed
    });

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let mut client = GreetingClient::builder()
        .with_deadline(DEADLINE)
        .with_deadline_grace_period(Duration::ZERO)
        .connect(framing::canonical(socket, 1024))
        .await
        .unwrap();

    let start = std::time::Instant::now();
    let err = client.say_hello(Default::default()).await.unwrap_err();
    let elapsed = start.elapsed();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    assert_eq!(status.as_status_code(), RpcStatusCode::Timeout);
    // Restarting the deadline on every stale frame would hold the request for about NUM_STALE * 80ms
    assert!(elapsed < DEADLINE * 5, "request timed out after {elapsed:.0?}");
    let _framed = server.await.unwrap();
}

/// A stream that runs longer than one deadline in total still completes while each item arrives within the deadline
#[tokio::test]
async fn a_stream_longer_than_the_deadline_completes_when_items_arrive_in_time() {
    const NUM_ITEMS: u32 = 5;
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(1))
        .with_deadline_grace_period(Duration::ZERO)
        .connect(framing::canonical(socket, 1024))
        .await
        .unwrap();

    let start = std::time::Instant::now();
    let mut resp = client
        .slow_stream(SlowStreamRequest {
            num_items: NUM_ITEMS,
            item_size: 4,
            delay_ms: 400,
        })
        .await
        .unwrap();
    let mut indices = Vec::new();
    while let Some(item) = resp.next().await {
        let item = item.unwrap();
        indices.push(u32::from_le_bytes(item[..4].try_into().unwrap()));
    }
    assert_eq!(indices, (0..NUM_ITEMS).collect::<Vec<_>>());
    assert!(start.elapsed() > Duration::from_secs(1));
}

/// A peer asking for a deadline beyond the server's ceiling must be held to the ceiling, and must
/// be *told* when the request runs past it - not left waiting out its own, much longer, deadline.
#[tokio::test]
async fn client_deadline_is_capped_and_the_client_is_told() {
    let delay = Arc::new(RwLock::new(Duration::from_secs(60)));
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(1)
        .with_minimum_client_deadline(Duration::from_secs(0))
        .with_maximum_client_deadline(Duration::from_secs(1));
    let (_inbound, outbound, _, _, _shutdown) =
        setup_with_builder(SlowGreetingService::new(delay.clone()), builder).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);

    // Ask for far more than the server allows. If the cap were not applied on the wire, or if the
    // server went silent instead of replying, this request would not resolve until the client's own
    // deadline expires - well past the timeout below.
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(600))
        .with_deadline_grace_period(Duration::from_secs(60))
        .connect(framed)
        .await
        .unwrap();

    let result = time::timeout(Duration::from_secs(10), client.say_hello(Default::default()))
        .await
        .expect("client was not told about the capped deadline and waited on its own instead");

    let err = result.unwrap_err();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    assert_eq!(status.as_status_code(), RpcStatusCode::Timeout);

    // The session survives: the next request is served normally.
    *delay.write().await = Duration::from_secs(0);
    let resp = client.say_hello(Default::default()).await.unwrap();
    assert_eq!(resp.greeting, "took a while to load");
}

#[tokio::test]
async fn unknown_protocol() {
    let (notif_tx, _, _, _shutdown) = setup_service(GreetingService::new(&[]), 1).await;

    let (_, inbound, mut outbound) = build_multiplexed_connections().await;
    let mut in_substream = inbound.get_yamux_control().open_stream().await.unwrap();
    // To avoid having to spawn a inbound task, we can just write to the stream directly to initiate a substream
    in_substream.write_all(b"hello").await.unwrap();

    let node_identity = build_node_identity(Default::default());

    // This case should never happen because protocols are preregistered with the connection manager and so a
    // protocol notification should never be sent out if it is unrecognised. However it is still not a bad
    // idea to test the behaviour.
    notif_tx
        .send(ProtocolNotification::new(
            ProtocolId::from_static(b"this-is-junk"),
            ProtocolEvent::NewInboundSubstream(node_identity.node_id().clone(), in_substream),
        ))
        .await
        .unwrap();

    let mut out_socket = outbound.incoming_mut().next().await.unwrap();
    // Read "hello"
    out_socket.read_exact(&mut [0u8; 5]).await.unwrap();
    let framed = framing::canonical(out_socket, 1024);
    let err = GreetingClient::connect(framed).await.unwrap_err();
    assert!(matches!(
        err,
        RpcError::HandshakeError(RpcHandshakeError::Rejected(HandshakeRejectReason::ProtocolNotSupported))
    ));
}

#[tokio::test]
async fn rejected_no_sessions_available() {
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::new(&[]), 0).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let err = GreetingClient::builder().connect(framed).await.unwrap_err();
    assert!(matches!(
        err,
        RpcError::HandshakeError(RpcHandshakeError::Rejected(
            HandshakeRejectReason::NoServerSessionsAvailable(_)
        ))
    ));
}

/// Admits only the peer's second request, recording what it was asked
#[derive(Default)]
struct SecondRequestAdmission(std::sync::Mutex<Vec<(NodeId, u32, usize, usize)>>);

impl rpc::RpcAdmission for SecondRequestAdmission {
    fn admit(&self, peer: &NodeId, method: u32, wire_len: usize, items: usize) -> bool {
        let mut calls = self.0.lock().unwrap();
        calls.push((peer.clone(), method, wire_len, items));
        calls.len() == 2
    }

    fn charge(&self, _: &NodeId, _: usize) {}
}

#[tokio::test]
async fn a_refused_request_is_answered_busy_before_the_service_is_called() {
    let admission = Arc::new(SecondRequestAdmission::default());
    let builder = RpcServer::builder()
        .with_minimum_client_deadline(Duration::from_secs(0))
        .with_admission(admission.clone());
    let service_impl = GreetingService::default();
    let (_inbound, outbound, _, node_identity, _shutdown) = setup_with_builder(service_impl.clone(), builder).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder().connect(framed).await.unwrap();

    let request = || SayHelloRequest {
        name: "Kim".to_string(),
        language: 1,
    };
    let err = client.say_hello(request()).await.unwrap_err();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    assert_eq!(status.as_status_code(), RpcStatusCode::Busy);
    assert!(!RpcError::RequestFailed(status).is_caused_by_server());
    assert_eq!(service_impl.call_count(), 0);

    // The session survives and the next, admitted, request is served
    let resp = client.say_hello(request()).await.unwrap();
    assert_eq!(resp.greeting, "Jambo Kim");
    assert_eq!(service_impl.call_count(), 1);

    let calls = admission.0.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let wire_len = prost::Message::encoded_len(&request());
    assert_eq!(calls[0], (node_identity.node_id().clone(), 1, wire_len, 0));
}

/// A Busy status is passed on only as the first reply to a request; after a streamed item it is a protocol error
#[tokio::test]
async fn busy_after_response_data_is_a_protocol_error() {
    use futures::SinkExt;
    use prost::Message;

    use crate::{proto, protocol::rpc::handshake::Handshake};

    let (_, inbound, outbound) = build_multiplexed_connections().await;
    let server = task::spawn(async move {
        let mut incoming = inbound.into_incoming();
        let mut framed = framing::canonical(incoming.next().await.unwrap(), 1024);
        Handshake::new(&mut framed).perform_server_handshake().await.unwrap();
        let busy = |request_id| proto::rpc::RpcResponse {
            request_id,
            status: RpcStatusCode::Busy.as_u32(),
            flags: rpc::message::RpcMessageFlags::FIN.bits().into(),
            payload: b"later".to_vec(),
        };
        // First request: Busy straight away
        let request = proto::rpc::RpcRequest::decode(framed.next().await.unwrap().unwrap()).unwrap();
        framed
            .send(busy(request.request_id).encode_to_vec().into())
            .await
            .unwrap();
        // Second request: an item, then Busy
        let request = proto::rpc::RpcRequest::decode(framed.next().await.unwrap().unwrap()).unwrap();
        let item = proto::rpc::RpcResponse {
            request_id: request.request_id,
            payload: "Sawubona".to_string().encode_to_vec(),
            ..Default::default()
        };
        framed.send(item.encode_to_vec().into()).await.unwrap();
        framed
            .send(busy(request.request_id).encode_to_vec().into())
            .await
            .unwrap();
        framed
    });

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let mut client = GreetingClient::builder()
        .connect(framing::canonical(socket, 1024))
        .await
        .unwrap();

    let err = client
        .get_greetings(1)
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap_err();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    assert_eq!(status.as_status_code(), RpcStatusCode::Busy);

    let items = client.get_greetings(2).await.unwrap().collect::<Vec<_>>().await;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].as_ref().unwrap(), "Sawubona");
    let err = items.into_iter().nth(1).unwrap().unwrap_err();
    unpack_enum!(RpcError::RequestFailed(status) = err);
    assert_eq!(status.as_status_code(), RpcStatusCode::ProtocolError);
    let _framed = server.await.unwrap();
}

#[tokio::test]
async fn stream_still_works_after_cancel() {
    let service_impl = GreetingService::default();
    let (_inbound, outbound, _, _, _shutdown) = setup(service_impl.clone(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    // Ask for a stream, but immediately throw away the receiver
    client
        .slow_stream(SlowStreamRequest {
            num_items: 100,
            item_size: 100,
            delay_ms: 10,
        })
        .await
        .unwrap();
    // Request was sent
    assert_eq!(service_impl.call_count(), 1);

    // Subsequent call still works
    let resp = client
        .slow_stream(SlowStreamRequest {
            num_items: 100,
            item_size: 100,
            delay_ms: 10,
        })
        .await
        .unwrap();

    resp.collect::<Vec<_>>().await.into_iter().for_each(|r| {
        r.unwrap();
    });
}

/// A server stream holds no client handle, so callers routinely drop the `RpcClient` and keep reading the stream (e.g.
/// DHT network discovery's `get_peers`). Dropping the last client handle must not cut that stream short: every item and
/// then the end of the stream must still arrive.
#[tokio::test]
async fn stream_completes_after_client_is_dropped() {
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    const NUM_ITEMS: u32 = 20;
    let stream = client
        .slow_stream(SlowStreamRequest {
            num_items: NUM_ITEMS,
            item_size: 100,
            delay_ms: 10,
        })
        .await
        .unwrap();
    drop(client);

    let items = time::timeout(Duration::from_secs(10), stream.collect::<Vec<_>>())
        .await
        .expect("stream did not end after the client was dropped");
    assert_eq!(items.len(), NUM_ITEMS as usize);
    for item in items {
        assert_eq!(item.unwrap().len(), 100);
    }
}

/// In contrast to dropping the client, an explicit `close()` cuts an in-flight stream short.
#[tokio::test]
async fn stream_ends_early_after_client_is_closed() {
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    const NUM_ITEMS: u32 = 1000;
    let stream = client
        .slow_stream(SlowStreamRequest {
            num_items: NUM_ITEMS,
            item_size: 100,
            delay_ms: 10,
        })
        .await
        .unwrap();
    client.close().await;

    let items = time::timeout(Duration::from_secs(10), stream.collect::<Vec<_>>())
        .await
        .expect("stream did not end after the client was closed");
    assert!(items.len() < NUM_ITEMS as usize);
}

/// `close()` must interrupt a stream that is waiting for a slow frame, not only take effect when the next frame
/// arrives.
#[tokio::test]
async fn close_interrupts_a_stream_waiting_for_a_slow_frame() {
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(30))
        .connect(framed)
        .await
        .unwrap();

    // The server sleeps this long before every item, so no frame arrives while the client is being closed
    const FRAME_DELAY: Duration = Duration::from_secs(10);
    let stream = client
        .slow_stream(SlowStreamRequest {
            num_items: 2,
            item_size: 100,
            delay_ms: u64::try_from(FRAME_DELAY.as_millis()).unwrap(),
        })
        .await
        .unwrap();
    client.close().await;

    let items = time::timeout(Duration::from_secs(3), stream.collect::<Vec<_>>())
        .await
        .expect("close() did not interrupt a stream waiting for a slow frame");
    assert!(items.is_empty());
}

/// A peer that opens a streaming request and then stops draining its yamux window used to park the
/// server, and keep its session slot, indefinitely.
///
/// Two separate bounds are needed. The read timeout does not cover `framed.send`, and the outer
/// session loop's idle timer does not tick while a request is being handled - so the write parks.
/// Bounding only the write is not enough either: `run()` then tries to close the substream
/// gracefully, and `EarlyClose::poll_close` returns `Pending` for a peer that is merely silent, so
/// the task parks one level up instead. Either way the session's `BoundedExecutor` permit is held
/// until `start()` returns, which is what actually locks other peers out of the node.
///
/// So the assertion here is the one that matters: another session can still be opened.
#[tokio::test]
async fn a_peer_that_stops_reading_does_not_hold_its_session_slot() {
    const NUM_ITEMS: u32 = 512;
    // A single global session, so the second handshake below succeeds only if the first session's
    // slot was genuinely reclaimed.
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(1)
        .with_minimum_client_deadline(Duration::from_secs(0));
    let (_inbound, outbound, _, _, _shutdown) = setup_with_builder(GreetingService::default(), builder).await;

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, rpc::RPC_MAX_FRAME_SIZE);
    let mut stalled_client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(2))
        .with_deadline_grace_period(Duration::from_secs(1))
        .connect(framed)
        .await
        .unwrap();

    // Far more data than a yamux window holds, produced as fast as the server can send it.
    let _stalled_stream = stalled_client
        .slow_stream(SlowStreamRequest {
            num_items: NUM_ITEMS,
            item_size: 64 * 1024,
            delay_ms: 0,
        })
        .await
        .unwrap();

    // Never drain it. Wait out the write deadline and the close timeout with room to spare, and do
    // not touch `_stalled_stream` - reading it would unblock the server and mask the bug.
    time::sleep(Duration::from_secs(10)).await;

    // The slot must be free for somebody else.
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, rpc::RPC_MAX_FRAME_SIZE);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .expect("session slot was not reclaimed from the stalled peer");

    let resp = client
        .say_hello(SayHelloRequest {
            name: "Norman".to_string(),
            language: 0,
        })
        .await
        .unwrap();
    assert_eq!(resp.greeting, "Sawubona Norman");
}

#[tokio::test]
async fn stream_interruption_handling() {
    let service_impl = GreetingService::default();
    let (_inbound, outbound, _, _, _shutdown) = setup(service_impl.clone(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();

    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    let mut resp = client
        .slow_stream(SlowStreamRequest {
            num_items: 10000,
            item_size: 100,
            delay_ms: 100,
        })
        .await
        .unwrap();

    let _buffer = resp.next().await.unwrap().unwrap();
    // Drop it before the stream is finished
    drop(resp);

    // Subsequent call still works, without waiting
    let mut resp = client
        .slow_stream(SlowStreamRequest {
            num_items: 100,
            item_size: 100,
            delay_ms: 1,
        })
        .await
        .unwrap();

    let next_fut = resp.next();
    tokio::pin!(next_fut);
    // Allow 10 seconds, if the previous stream is still streaming, it will take a while for this stream to start and
    // the timeout will expire
    time::timeout(Duration::from_secs(10), next_fut)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn max_global_sessions() {
    let builder = RpcServer::builder().with_maximum_simultaneous_sessions(1);
    let (muxer, _outbound, context, _shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;
    let (_, inbound, outbound) = build_multiplexed_connections().await;

    let node_identity = build_node_identity(Default::default());
    // Notify that a peer wants to speak the greeting RPC protocol
    context
        .peer_manager()
        .add_or_update_peer(node_identity.to_peer())
        .await
        .unwrap();

    spawn_inbound(inbound.into_incoming(), muxer.clone(), node_identity.node_id().clone());

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let err = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap_err();

    unpack_enum!(RpcError::HandshakeError(err) = err);
    unpack_enum!(
        RpcHandshakeError::Rejected(HandshakeRejectReason::NoServerSessionsAvailable(
            "session limit reached"
        )) = err
    );

    client.close().await;

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let _client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();
}

#[tokio::test]
async fn idle_sessions_are_closed_and_their_slot_reclaimed() {
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(1)
        .with_minimum_client_deadline(Duration::from_secs(0))
        .with_idle_session_timeout(Duration::from_secs(1));
    let (muxer, _outbound, context, _shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;
    let (_, inbound, outbound) = build_multiplexed_connections().await;

    let node_identity = build_node_identity(Default::default());
    context
        .peer_manager()
        .add_or_update_peer(node_identity.to_peer())
        .await
        .unwrap();
    spawn_inbound(inbound.into_incoming(), muxer.clone(), node_identity.node_id().clone());

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    // A session that keeps making requests is never closed, even once it has been alive for longer
    // than the idle timeout - each request restarts the clock.
    for _ in 0..3 {
        time::sleep(Duration::from_millis(400)).await;
        client.say_hello(Default::default()).await.unwrap();
    }
    assert!(client.is_connected());

    // Once it goes quiet for longer than the timeout, the server closes the session out from under
    // it. The client only notices when it next tries to use it - it does not read the substream
    // while no request is in flight.
    time::sleep(Duration::from_millis(2500)).await;
    client.say_hello(Default::default()).await.unwrap_err();

    // ...and the slot it held in the global session limit of 1 is free again.
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let _client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();
}

#[tokio::test]
async fn max_per_client_sessions() {
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(3)
        .with_maximum_sessions_per_client(1)
        .with_cull_oldest_peer_rpc_connection_on_full(false);
    let (muxer, _outbound, context, _shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;
    let (_, inbound, outbound) = build_multiplexed_connections().await;

    let node_identity = build_node_identity(Default::default());
    // Notify that a peer wants to speak the greeting RPC protocol
    context
        .peer_manager()
        .add_or_update_peer(node_identity.to_peer())
        .await
        .unwrap();
    spawn_inbound(inbound.into_incoming(), muxer.clone(), node_identity.node_id().clone());

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let err = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap_err();

    unpack_enum!(RpcError::HandshakeError(err) = err);
    unpack_enum!(
        RpcHandshakeError::Rejected(HandshakeRejectReason::NoServerSessionsAvailable(
            "session limit reached"
        )) = err
    );

    drop(client);

    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, 1024);
    let _client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .connect(framed)
        .await
        .unwrap();
}

/// Requests larger than `RPC_MAX_REQUEST_SIZE` are answered with `BadRequest` before they are decoded; a request of
/// exactly that size is handled normally, and the session carries on after a rejection.
#[tokio::test]
async fn oversized_requests_are_rejected_before_decoding() {
    use futures::SinkExt;
    use prost::Message;

    use crate::{
        proto,
        protocol::rpc::{handshake::Handshake, message::RpcMessageFlags},
    };

    /// An encoded `say_hello` request (method 1) of exactly `size` bytes
    fn say_hello_request(request_id: u32, size: usize) -> Vec<u8> {
        let encode = |name_len: usize| {
            let payload = SayHelloRequest {
                name: "a".repeat(name_len),
                language: 0,
            }
            .encode_to_vec();
            proto::rpc::RpcRequest {
                request_id,
                method: 1,
                flags: 0,
                deadline: 10,
                payload,
            }
            .encode_to_vec()
        };
        // Varint lengths make the overhead depend slightly on the size, so converge on it
        let mut name_len = size;
        loop {
            let len = encode(name_len).len();
            if len == size {
                return encode(name_len);
            }
            name_len = (name_len + size).checked_sub(len).unwrap();
        }
    }

    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let mut framed = framing::canonical(socket, rpc::RPC_MAX_FRAME_SIZE);
    Handshake::new(&mut framed).perform_client_handshake().await.unwrap();

    // One byte over the limit: rejected before it is decoded or passed to the service, with the request id echoed back
    // so that the client can match the response
    let oversized = say_hello_request(7, rpc::RPC_MAX_REQUEST_SIZE + 1);
    framed.send(oversized.into()).await.unwrap();
    let resp = proto::rpc::RpcResponse::decode(framed.next().await.unwrap().unwrap()).unwrap();
    assert_eq!(resp.request_id, 7);
    assert_eq!(RpcStatusCode::from(resp.status), RpcStatusCode::BadRequest);
    assert!(
        RpcMessageFlags::from_bits(u8::try_from(resp.flags).unwrap())
            .unwrap()
            .is_fin()
    );
    let details = String::from_utf8(resp.payload).unwrap();
    assert!(details.contains("request size exceeded"), "{details}");

    // Exactly at the limit: handled by the service
    let at_limit = say_hello_request(8, rpc::RPC_MAX_REQUEST_SIZE);
    assert_eq!(at_limit.len(), rpc::RPC_MAX_REQUEST_SIZE);
    framed.send(at_limit.into()).await.unwrap();
    let resp = proto::rpc::RpcResponse::decode(framed.next().await.unwrap().unwrap()).unwrap();
    assert_eq!(resp.request_id, 8);
    assert_eq!(RpcStatusCode::from(resp.status), RpcStatusCode::Ok);
}

/// An oversized message received while the server is streaming a response is ignored without being decoded, and the
/// stream carries on.
#[tokio::test]
async fn oversized_messages_during_a_stream_are_ignored() {
    use futures::SinkExt;
    use prost::Message;

    use crate::{
        proto,
        protocol::rpc::{handshake::Handshake, message::RpcMessageFlags},
    };

    // Enough items that the server reads the (large) interrupting frame completely while still streaming: it reads
    // pending input once per streamed item
    const NUM_ITEMS: u32 = 300;
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let mut framed = framing::canonical(socket, rpc::RPC_MAX_FRAME_SIZE);
    Handshake::new(&mut framed).perform_client_handshake().await.unwrap();

    // slow_stream (method 8)
    let request = proto::rpc::RpcRequest {
        request_id: 1,
        method: 8,
        flags: 0,
        deadline: 10,
        payload: SlowStreamRequest {
            num_items: NUM_ITEMS,
            item_size: 10,
            delay_ms: 10,
        }
        .encode_to_vec(),
    };
    framed.send(request.encode_to_vec().into()).await.unwrap();
    let first = proto::rpc::RpcResponse::decode(framed.next().await.unwrap().unwrap()).unwrap();
    assert_eq!(RpcStatusCode::from(first.status), RpcStatusCode::Ok);

    // A message larger than the request cap, mid-stream (not a FIN)
    let oversized = proto::rpc::RpcRequest {
        request_id: 2,
        method: 1,
        flags: 0,
        deadline: 10,
        payload: vec![0; rpc::RPC_MAX_REQUEST_SIZE],
    };
    framed.send(oversized.encode_to_vec().into()).await.unwrap();

    // The rest of the stream still arrives
    let mut items = 1;
    loop {
        let resp = proto::rpc::RpcResponse::decode(framed.next().await.unwrap().unwrap()).unwrap();
        assert_eq!(RpcStatusCode::from(resp.status), RpcStatusCode::Ok);
        if !resp.payload.is_empty() {
            items += 1;
        }
        if RpcMessageFlags::from_bits(u8::try_from(resp.flags).unwrap())
            .unwrap()
            .is_fin()
        {
            break;
        }
    }
    assert_eq!(items, NUM_ITEMS);
}

/// When the client reads slowly, sends block on the yamux window and the server holds the next item while it waits.
/// Every item must still arrive exactly once and in order, followed by the end of the stream.
#[tokio::test]
async fn a_slow_reader_receives_every_item_of_a_prefetched_stream() {
    const NUM_ITEMS: u32 = 20;
    const ITEM_SIZE: u32 = 1024 * 1024;
    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let socket = outbound.get_yamux_control().open_stream().await.unwrap();
    let framed = framing::canonical(socket, rpc::RPC_MAX_FRAME_SIZE);
    let mut client = GreetingClient::builder()
        .with_deadline(Duration::from_secs(10))
        .with_stream_buffer_size(1)
        .connect(framed)
        .await
        .unwrap();

    let mut resp = client
        .slow_stream(SlowStreamRequest {
            num_items: NUM_ITEMS,
            item_size: ITEM_SIZE,
            delay_ms: 0,
        })
        .await
        .unwrap();

    // `slow_stream` stamps each item's index into its first 4 bytes
    let mut indices = Vec::new();
    while let Some(item) = resp.next().await {
        let item = item.unwrap();
        assert_eq!(item.len(), ITEM_SIZE as usize);
        indices.push(u32::from_le_bytes(item[..4].try_into().unwrap()));
        time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(indices, (0..NUM_ITEMS).collect::<Vec<_>>());

    // The session is still usable afterwards
    let resp = client
        .say_hello(SayHelloRequest {
            name: "Ruby".to_string(),
            language: 0,
        })
        .await
        .unwrap();
    assert_eq!(resp.greeting, "Sawubona Ruby");
}

/// Connects a new peer to the server behind `notif_tx`, returning its identity and its end of the connection
async fn connect_peer(
    notif_tx: &mpsc::Sender<ProtocolNotification<Substream>>,
    context: &RpcCommsBackend,
) -> (Arc<NodeIdentity>, Yamux) {
    let (_, inbound, outbound) = build_multiplexed_connections().await;
    let node_identity = build_node_identity(Default::default());
    context
        .peer_manager()
        .add_or_update_peer(node_identity.to_peer())
        .await
        .unwrap();
    spawn_inbound(
        inbound.into_incoming(),
        notif_tx.clone(),
        node_identity.node_id().clone(),
    );
    (node_identity, outbound)
}

/// Opens a substream for the greeting protocol and never completes the handshake. It sends one byte (the start of a
/// frame length prefix): yamux opens a stream lazily, so the server only learns of it when data arrives.
async fn open_silent_substream(peer: &Yamux) -> Substream {
    let mut substream = peer.get_yamux_control().open_stream().await.unwrap();
    substream.write_all(&[0]).await.unwrap();
    substream.flush().await.unwrap();
    substream
}

/// Whether the server has closed (or dropped) `substream` within `wait`
async fn is_closed_within(substream: &mut Substream, wait: Duration) -> bool {
    let mut buf = [0u8; 16];
    match time::timeout(wait, substream.read(&mut buf)).await {
        // EOF or an error: the server dropped it
        Ok(Ok(0)) | Ok(Err(_)) => true,
        Ok(Ok(n)) => panic!("unexpected {n} byte(s) on a substream that never sent a handshake"),
        Err(_elapsed) => false,
    }
}

async fn connect_greeting_client(peer: &Yamux) -> Result<GreetingClient, RpcError> {
    let socket = peer.get_yamux_control().open_stream().await.unwrap();
    GreetingClient::builder()
        .with_deadline(Duration::from_secs(5))
        .with_handshake_timeout(Duration::from_secs(5))
        .connect(framing::canonical(socket, 1024))
        .await
}

/// Handshakes run off the accept loop: a peer holding substreams open without ever handshaking does not delay another
/// peer's session, even with a long handshake timeout
#[tokio::test]
async fn silent_substreams_do_not_stall_other_peers() {
    let builder = RpcServer::builder().with_handshake_timeout(Duration::from_secs(60));
    let (notif_tx, _server, context, _shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;

    let (_, silent_peer) = connect_peer(&notif_tx, &context).await;
    let mut silent = Vec::new();
    for _ in 0..2 {
        silent.push(open_silent_substream(&silent_peer).await);
    }

    let (_, honest_peer) = connect_peer(&notif_tx, &context).await;
    let mut client = time::timeout(Duration::from_secs(5), connect_greeting_client(&honest_peer))
        .await
        .expect("the session was held up behind the silent handshakes")
        .unwrap();
    let resp = client
        .say_hello(SayHelloRequest {
            name: "Yathvan".to_string(),
            language: 1,
        })
        .await
        .unwrap();
    assert_eq!(resp.greeting, "Jambo Yathvan");

    // The silent substreams are still waiting for their handshakes
    for substream in &mut silent {
        assert!(!is_closed_within(substream, Duration::from_millis(200)).await);
    }
}

/// Pending handshakes are capped per peer and in total: a substream over either cap is refused at once with an
/// explicit `NoServerSessionsAvailable` rejection (not dropped, which a client pool would treat as a failure to
/// connect). A handshake that times out releases its slot.
#[tokio::test]
async fn pending_handshakes_are_capped_and_released_on_timeout() {
    let builder = RpcServer::builder()
        .with_handshake_timeout(Duration::from_secs(2))
        .with_maximum_pending_handshakes_per_client(2)
        .with_maximum_pending_handshakes(3);
    let (notif_tx, _server, context, _shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;

    // Peer A fills its own cap; its next session is refused
    let (_, peer_a) = connect_peer(&notif_tx, &context).await;
    let mut a1 = open_silent_substream(&peer_a).await;
    let mut a2 = open_silent_substream(&peer_a).await;
    assert_explicitly_rejected(&peer_a).await;

    // Peer B takes the last global slot; peer C is then refused by the global cap
    let (_, peer_b) = connect_peer(&notif_tx, &context).await;
    let mut b1 = open_silent_substream(&peer_b).await;
    assert!(!is_closed_within(&mut b1, Duration::from_millis(200)).await);
    let (_, peer_c) = connect_peer(&notif_tx, &context).await;
    assert_explicitly_rejected(&peer_c).await;
    assert!(!is_closed_within(&mut a1, Duration::from_millis(10)).await);

    // Once the pending handshakes time out, they are closed and their slots released: A and C can both connect
    for substream in [&mut a1, &mut a2, &mut b1] {
        assert!(
            is_closed_within(substream, Duration::from_secs(5)).await,
            "handshake did not time out"
        );
    }
    let _client_a = connect_greeting_client(&peer_a).await.unwrap();
    let _client_c = connect_greeting_client(&peer_c).await.unwrap();
}

/// A handshake in progress does not outlive the server: shutting it down aborts the handshake task and closes the
/// substream, well before the handshake timeout
#[tokio::test]
async fn pending_handshakes_end_with_the_server() {
    let builder = RpcServer::builder().with_handshake_timeout(Duration::from_secs(60));
    let (notif_tx, server, context, shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let mut silent = open_silent_substream(&peer).await;
    assert!(!is_closed_within(&mut silent, Duration::from_millis(200)).await);

    shutdown.trigger();
    server.await.unwrap();
    assert!(is_closed_within(&mut silent, Duration::from_secs(5)).await);
}

/// A handshake frame (length prefix and `RpcSession`)
fn handshake_frame() -> Vec<u8> {
    use crate::{message::MessageExt, proto};

    let handshake = proto::rpc::RpcSession {
        supported_versions: vec![0],
    }
    .to_encoded_bytes();
    let mut frame = u32::try_from(handshake.len()).unwrap().to_be_bytes().to_vec();
    frame.extend_from_slice(&handshake);
    frame
}

/// Starts a handshake and holds it open after its first byte. Waits for the server to have taken it in (and, if it is
/// accepted, reserved its session).
async fn hold_handshake(peer: &Yamux) -> Substream {
    let mut held = peer.get_yamux_control().open_stream().await.unwrap();
    held.write_all(handshake_frame().get(..1).unwrap()).await.unwrap();
    held.flush().await.unwrap();
    time::sleep(Duration::from_millis(200)).await;
    held
}

/// Completes a held handshake and asserts it is accepted and its session stays open
async fn complete_held_handshake(mut held: Substream) -> framing::CanonicalFraming<Substream> {
    use prost::Message;

    use crate::proto;

    held.write_all(handshake_frame().get(1..).unwrap()).await.unwrap();
    held.flush().await.unwrap();
    let mut held = framing::canonical(held, 1024);
    let reply = time::timeout(Duration::from_secs(5), held.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let reply = proto::rpc::RpcSessionReply::decode(reply.freeze()).unwrap();
    assert_eq!(
        reply.session_result,
        Some(proto::rpc::rpc_session_reply::SessionResult::AcceptedVersion(0))
    );
    assert!(
        time::timeout(Duration::from_millis(500), held.next()).await.is_err(),
        "an accepted handshake was dropped"
    );
    held
}

/// Asserts that connecting fails with an explicit `NoServerSessionsAvailable` rejection, which a client pool treats as
/// "use an existing session"
async fn assert_explicitly_rejected(peer: &Yamux) {
    let Err(rejection) = connect_greeting_client(peer).await else {
        panic!("the session was not rejected");
    };
    unpack_enum!(RpcError::HandshakeError(rejection) = rejection);
    unpack_enum!(RpcHandshakeError::Rejected(HandshakeRejectReason::NoServerSessionsAvailable(_)) = rejection);
}

/// With one session slot left, two overlapping handshakes from one peer get exactly one session and one explicit
/// rejection. The first handshake is held open while the second arrives, so they overlap. Neither may be accepted and
/// then dropped, which the client would only see as the substream closing on its first request (`ServerClosedRequest`,
/// blamed on the server).
async fn assert_one_session_and_one_explicit_rejection(builder: RpcServerBuilder) {
    let (notif_tx, _server, context, _shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    // Takes all but one slot
    let _first = connect_greeting_client(&peer).await.unwrap();

    let held = hold_handshake(&peer).await;
    // The second handshake, while the first is pending: explicitly rejected
    assert_explicitly_rejected(&peer).await;
    // The first completes: it is accepted, and its session stays open
    complete_held_handshake(held).await;
}

#[tokio::test]
async fn concurrent_handshakes_at_the_global_limit_are_rejected_not_dropped() {
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(2)
        .with_unlimited_sessions_per_client();
    assert_one_session_and_one_explicit_rejection(builder).await;
}

#[tokio::test]
async fn concurrent_handshakes_at_the_per_client_limit_are_rejected_not_dropped() {
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(100)
        .with_maximum_sessions_per_client(2);
    assert_one_session_and_one_explicit_rejection(builder).await;
}

/// In cull mode, the cull decision counts accepted handshakes: a new request culls the oldest running sessions when
/// that leaves room for it, alongside the handshakes already accepted, and is then accepted. It is never refused after
/// sessions were culled for it.
#[tokio::test]
async fn culling_counts_accepted_handshakes() {
    let builder = RpcServer::builder()
        .with_maximum_sessions_per_client(2)
        .with_cull_oldest_peer_rpc_connection_on_full(true);
    let (notif_tx, _server, context, _shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let _oldest = connect_greeting_client(&peer).await.unwrap();
    let mut second = connect_greeting_client(&peer).await.unwrap();

    // At the limit: this culls the oldest session and is accepted (and reserved)
    let held = hold_handshake(&peer).await;
    // One running session and one accepted handshake: this culls the second session and is accepted
    let mut newest = connect_greeting_client(&peer).await.unwrap();
    let greeting = newest
        .say_hello(SayHelloRequest {
            name: "Yathvan".to_string(),
            language: 1,
        })
        .await
        .unwrap();
    assert_eq!(greeting.greeting, "Jambo Yathvan");
    second
        .say_hello(SayHelloRequest {
            name: "Yathvan".to_string(),
            language: 1,
        })
        .await
        .expect_err("the second session was not culled");
    complete_held_handshake(held).await;
}

/// In cull mode, accepted handshakes are never culled: once they alone fill the peer's limit, a further request is
/// explicitly rejected, and the accepted handshakes still get their sessions
#[tokio::test]
async fn culling_cannot_make_room_past_accepted_handshakes() {
    let builder = RpcServer::builder()
        .with_maximum_sessions_per_client(2)
        .with_cull_oldest_peer_rpc_connection_on_full(true);
    let (notif_tx, _server, context, _shutdown) = setup_service_with_builder(GreetingService::default(), builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let mut running = connect_greeting_client(&peer).await.unwrap();

    // One running session: accepted without culling
    let held_a = hold_handshake(&peer).await;
    // One running and one accepted: culls the running session, accepted
    let held_b = hold_handshake(&peer).await;
    running
        .say_hello(SayHelloRequest {
            name: "Yathvan".to_string(),
            language: 1,
        })
        .await
        .expect_err("the running session was not culled");

    // Two accepted handshakes fill the limit: rejected
    assert_explicitly_rejected(&peer).await;
    let _a = complete_held_handshake(held_a).await;
    let _b = complete_held_handshake(held_b).await;
}

/// A client is only told its session was accepted once the server counts it. With the in-memory transport the server's
/// status query races the session's registration as closely as it can: on every one of many connects, the count read
/// straight after `connect` returns already includes the new session.
#[tokio::test]
async fn a_session_is_counted_before_the_client_is_told_it_was_accepted() {
    const NUM_SESSIONS: usize = 50;
    let (notif_tx, notif_rx) = mpsc::channel(10);
    let (context, _) = create_mocked_rpc_context();
    let server = RpcServer::builder()
        .with_maximum_sessions_per_client(NUM_SESSIONS)
        .with_maximum_simultaneous_sessions(NUM_SESSIONS)
        .finish();
    let mut handle = server.get_handle();
    let _server = task::spawn({
        let context = context.clone();
        async move {
            server
                .add_service(GreetingServer::new(GreetingService::default()))
                .serve(notif_rx, context)
                .await
                .unwrap();
        }
    });
    let (node_identity, peer) = connect_peer(&notif_tx, &context).await;

    let mut clients = Vec::with_capacity(NUM_SESSIONS);
    for expected in 1..=NUM_SESSIONS {
        clients.push(connect_greeting_client(&peer).await.unwrap());
        let counted = handle
            .get_num_active_sessions_for(node_identity.node_id().clone())
            .await
            .unwrap();
        assert_eq!(
            counted, expected,
            "the client was told it was accepted before its session was counted"
        );
    }
}

/// Starts a server for `service_impl`, returning a handle to it as well
async fn setup_server_with_handle<T: GreetingRpc>(
    service_impl: T,
    builder: RpcServerBuilder,
) -> (
    mpsc::Sender<ProtocolNotification<Substream>>,
    rpc::RpcServerHandle,
    RpcCommsBackend,
    Shutdown,
) {
    let (notif_tx, notif_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();
    let (context, _) = create_mocked_rpc_context();
    let server = builder.finish();
    let handle = server.get_handle();
    task::spawn({
        let context = context.clone();
        let shutdown_signal = shutdown.to_signal();
        async move {
            let fut = server
                .add_service(GreetingServer::new(service_impl))
                .serve(notif_rx, context);
            tokio::select! {
                biased;
                _ = shutdown_signal => {},
                r = fut => r.unwrap(),
            }
        }
    });
    (notif_tx, handle, context, shutdown)
}

/// Connects another yamux connection for the peer `node_id` to the server behind `notif_tx`, as a reconnect would
async fn connect_peer_as(notif_tx: &mpsc::Sender<ProtocolNotification<Substream>>, node_id: &NodeId) -> Yamux {
    let (_, inbound, outbound) = build_multiplexed_connections().await;
    spawn_inbound(inbound.into_incoming(), notif_tx.clone(), node_id.clone());
    outbound
}

/// Polls until `condition` holds, for at most `wait`. Returns whether it held.
async fn holds_within<F, Fut>(wait: Duration, mut condition: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let started = time::Instant::now();
    loop {
        if condition().await {
            return true;
        }
        if started.elapsed() >= wait {
            return false;
        }
        time::sleep(Duration::from_millis(20)).await;
    }
}

/// An encoded `say_hello` (method 1) request
fn say_hello_frame(request_id: u32, flags: u8) -> bytes::Bytes {
    use prost::Message;

    use crate::proto;

    proto::rpc::RpcRequest {
        request_id,
        method: 1,
        flags: u32::from(flags),
        deadline: 30,
        payload: SayHelloRequest {
            name: "Yathvan".to_string(),
            language: 1,
        }
        .encode_to_vec(),
    }
    .encode_to_vec()
    .into()
}

/// Opens a session for the greeting protocol on `peer`, without a client
async fn open_raw_session(peer: &Yamux) -> framing::CanonicalFraming<Substream> {
    use crate::protocol::rpc::handshake::Handshake;

    let socket = peer.get_yamux_control().open_stream().await.unwrap();
    let mut framed = framing::canonical(socket, rpc::RPC_MAX_FRAME_SIZE);
    Handshake::new(&mut framed).perform_client_handshake().await.unwrap();
    framed
}

/// Reads the next response on a raw session
async fn read_raw_response(framed: &mut framing::CanonicalFraming<Substream>) -> crate::proto::rpc::RpcResponse {
    use prost::Message;

    let frame = time::timeout(Duration::from_secs(5), framed.next())
        .await
        .expect("no response")
        .unwrap()
        .unwrap();
    crate::proto::rpc::RpcResponse::decode(frame.freeze()).unwrap()
}

/// A session that is culled while its request is inside a slow service call stops at once: the call is cancelled and
/// the session's task, with the slot it holds in the global session limit, is gone within a second
#[tokio::test]
async fn culled_session_releases_slot_while_mid_request() {
    let service = SlowGreetingService::new(Arc::new(RwLock::new(Duration::from_secs(60))));
    let num_cancelled = service.num_cancelled();
    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(10)
        .with_maximum_sessions_per_client(1)
        .with_cull_oldest_peer_rpc_connection_on_full(true)
        .with_minimum_client_deadline(Duration::from_secs(0));
    let (notif_tx, mut handle, context, _shutdown) = setup_server_with_handle(service, builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;

    let socket = peer.get_yamux_control().open_stream().await.unwrap();
    let mut oldest = GreetingClient::builder()
        .with_deadline(Duration::from_secs(30))
        .connect(framing::canonical(socket, 1024))
        .await
        .unwrap();
    let request = task::spawn(async move { oldest.say_hello(Default::default()).await });
    time::sleep(Duration::from_millis(200)).await;
    assert_eq!(handle.get_num_active_sessions().await.unwrap(), 1);

    // Culls the session that is mid-request
    let _newest = connect_greeting_client(&peer).await.unwrap();
    let released = holds_within(Duration::from_secs(1), || {
        let mut handle = handle.clone();
        let num_cancelled = num_cancelled.clone();
        async move { handle.get_num_active_sessions().await.unwrap() == 1 && num_cancelled.load(Ordering::SeqCst) == 1 }
    })
    .await;
    assert!(released, "the culled session was still running its request after 1s");
    time::timeout(Duration::from_secs(5), request)
        .await
        .unwrap()
        .unwrap()
        .expect_err("the culled session's request succeeded");
}

/// ACKs (liveness pings) get their reply but do not count as activity, so a client that only pings is closed at the
/// idle timeout
#[tokio::test]
async fn ack_only_traffic_hits_idle_timeout() {
    let builder = RpcServer::builder()
        .with_minimum_client_deadline(Duration::from_secs(0))
        .with_idle_session_timeout(Duration::from_secs(1));
    let (notif_tx, _handle, context, _shutdown) = setup_server_with_handle(GreetingService::default(), builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let mut client = connect_greeting_client(&peer).await.unwrap();

    // Pings well inside the idle timeout are answered...
    client.ping().await.unwrap();
    // ...but keep pinging and the session is closed once it has been idle for the timeout
    let mut closed = false;
    for _ in 0..10 {
        time::sleep(Duration::from_millis(300)).await;
        if client.ping().await.is_err() {
            closed = true;
            break;
        }
    }
    assert!(closed, "pings kept the session open past the idle timeout");
}

/// Sessions are tracked by a session id of their own, not the yamux stream id, which every connection reuses: when a
/// peer's old session ends, its new session (on a new connection, with the same stream id) is still counted
#[tokio::test]
async fn stream_id_reuse_does_not_remove_wrong_session() {
    use crate::stream_id::StreamId;

    let builder = RpcServer::builder().with_minimum_client_deadline(Duration::from_secs(0));
    let (notif_tx, mut handle, context, _shutdown) =
        setup_server_with_handle(GreetingService::default(), builder).await;
    let (node_identity, old_peer) = connect_peer(&notif_tx, &context).await;
    let node_id = node_identity.node_id().clone();
    let new_peer = connect_peer_as(&notif_tx, &node_id).await;

    let old_socket = old_peer.get_yamux_control().open_stream().await.unwrap();
    let new_socket = new_peer.get_yamux_control().open_stream().await.unwrap();
    assert_eq!(old_socket.stream_id(), new_socket.stream_id());
    let mut old_client = GreetingClient::builder()
        .connect(framing::canonical(old_socket, 1024))
        .await
        .unwrap();
    let mut new_client = GreetingClient::builder()
        .connect(framing::canonical(new_socket, 1024))
        .await
        .unwrap();
    assert_eq!(handle.get_num_active_sessions_for(node_id.clone()).await.unwrap(), 2);

    old_client.close().await;
    let old_ended = holds_within(Duration::from_secs(5), || {
        let mut handle = handle.clone();
        async move { handle.get_num_active_sessions().await.unwrap() < 2 }
    })
    .await;
    assert!(old_ended, "the old session did not end");
    // Ending the old session neither stopped the new one nor stopped counting it
    assert_eq!(handle.get_num_active_sessions().await.unwrap(), 1);
    assert_eq!(handle.get_num_active_sessions_for(node_id).await.unwrap(), 1);
    new_client.say_hello(Default::default()).await.unwrap();
}

/// A client that hangs up while its request is in a service call does not cancel the call (its work may run on other
/// tasks that dropping it would not stop): the call runs to the end, its result is discarded, and only then does the
/// session end and release its slot
#[tokio::test]
async fn client_hangup_finishes_the_service_call_then_ends_the_session() {
    use futures::SinkExt;

    let service = SlowGreetingService::new(Arc::new(RwLock::new(Duration::from_secs(1))));
    let num_cancelled = service.num_cancelled();
    let builder = RpcServer::builder().with_minimum_client_deadline(Duration::from_secs(0));
    let (notif_tx, handle, context, _shutdown) = setup_server_with_handle(service, builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;

    let mut framed = open_raw_session(&peer).await;
    framed.send(say_hello_frame(1, 0)).await.unwrap();
    time::sleep(Duration::from_millis(200)).await;
    framed.close().await.unwrap();

    // The call is still running, so the session still holds its slot
    time::sleep(Duration::from_millis(300)).await;
    assert_eq!(handle.clone().get_num_active_sessions().await.unwrap(), 1);
    // Once the call is done, the session ends
    let ended = holds_within(Duration::from_secs(3), || {
        let mut handle = handle.clone();
        async move { handle.get_num_active_sessions().await.unwrap() == 0 }
    })
    .await;
    assert!(ended, "the session did not end after the client hung up");
    assert_eq!(
        num_cancelled.load(Ordering::SeqCst),
        0,
        "the service call was cancelled"
    );
}

/// A FIN sent while the request is in its service call abandons the request: no response is sent for it, but the call
/// is not cancelled, and the session reads its next request only once the call is done. A request pipelined behind
/// one in a service call is not lost, it is handled next.
#[tokio::test]
async fn requests_arriving_during_a_service_call() {
    use futures::SinkExt;

    let delay = Arc::new(RwLock::new(Duration::from_millis(500)));
    let service = SlowGreetingService::new(delay.clone());
    let num_cancelled = service.num_cancelled();
    let builder = RpcServer::builder().with_minimum_client_deadline(Duration::from_secs(0));
    let (notif_tx, _handle, context, _shutdown) = setup_server_with_handle(service, builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let mut framed = open_raw_session(&peer).await;

    framed.send(say_hello_frame(1, 0)).await.unwrap();
    time::sleep(Duration::from_millis(100)).await;
    framed
        .send(say_hello_frame(1, rpc::message::RpcMessageFlags::FIN.bits()))
        .await
        .unwrap();
    framed.send(say_hello_frame(2, 0)).await.unwrap();
    framed.send(say_hello_frame(3, 0)).await.unwrap();
    // The first response is for request 2: none is sent for the abandoned request 1
    for request_id in [2, 3] {
        let resp = read_raw_response(&mut framed).await;
        assert_eq!(resp.request_id, request_id);
        assert_eq!(RpcStatusCode::from(resp.status), RpcStatusCode::Ok);
    }
    assert_eq!(
        num_cancelled.load(Ordering::SeqCst),
        0,
        "the abandoned call was cancelled"
    );
}

/// A client repeating request-then-FIN cannot get more than one service call running at once on a session: each
/// abandoned call is finished before the next request is read. (Dropping the call would not stop its work, which runs
/// on a task of its own, as a blocking database call does.)
#[tokio::test]
async fn request_and_fin_loop_keeps_one_call_in_flight() {
    use futures::SinkExt;

    let service = SlowGreetingService::new(Arc::new(RwLock::new(Duration::from_millis(200))));
    let max_in_flight = service.max_in_flight();
    let builder = RpcServer::builder().with_minimum_client_deadline(Duration::from_secs(0));
    let (notif_tx, _handle, context, _shutdown) = setup_server_with_handle(service, builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let mut framed = open_raw_session(&peer).await;

    for request_id in 1..=5 {
        framed.send(say_hello_frame(request_id, 0)).await.unwrap();
        // Long enough for the call to have started its work
        time::sleep(Duration::from_millis(50)).await;
        framed
            .send(say_hello_frame(request_id, rpc::message::RpcMessageFlags::FIN.bits()))
            .await
            .unwrap();
    }
    framed.send(say_hello_frame(6, 0)).await.unwrap();
    let resp = read_raw_response(&mut framed).await;
    assert_eq!(resp.request_id, 6);
    assert_eq!(RpcStatusCode::from(resp.status), RpcStatusCode::Ok);
    assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
}

/// A request declaring a length over `RPC_MAX_REQUEST_SIZE` is answered with `BadRequest` from its length prefix and
/// the start of its body (which holds the request id) alone: the server does not wait for, or buffer, the rest. The
/// rest is skipped as it arrives and the session carries on.
///
/// SPEC-B asks for the error "before any payload bytes are sent". The server deliberately waits for the first 6 bytes
/// of the body (the `request_id` field) so that the `BadRequest` carries the request id and the client can match it,
/// as `oversized_requests_are_rejected_before_decoding` requires. Six bytes instead of zero still shows that nothing
/// near the declared length is waited for or buffered.
#[tokio::test]
async fn oversized_request_header_is_rejected_before_allocation() {
    use futures::SinkExt;
    use prost::Message;

    use crate::proto;

    let (_inbound, outbound, _, _, _shutdown) = setup(GreetingService::default(), 1).await;
    let mut framed = open_raw_session(&outbound).await;

    let declared = rpc::RPC_MAX_REQUEST_SIZE + 1;
    let body_start = proto::rpc::RpcRequest {
        request_id: 7,
        method: 1,
        flags: 0,
        deadline: 10,
        payload: vec![],
    }
    .encode_to_vec();
    assert_eq!(body_start.len(), 6);
    let mut frame_start = u32::try_from(declared).unwrap().to_be_bytes().to_vec();
    frame_start.extend_from_slice(&body_start);
    framed.get_mut().write_all(&frame_start).await.unwrap();
    framed.get_mut().flush().await.unwrap();

    let resp = read_raw_response(&mut framed).await;
    assert_eq!(resp.request_id, 7);
    assert_eq!(RpcStatusCode::from(resp.status), RpcStatusCode::BadRequest);
    let details = String::from_utf8(resp.payload).unwrap();
    assert!(details.contains("request size exceeded"), "{details}");

    // The rest of the oversized request is skipped, then the session serves the next request
    framed
        .get_mut()
        .write_all(&vec![0; declared - body_start.len()])
        .await
        .unwrap();
    framed.send(say_hello_frame(8, 0)).await.unwrap();
    let resp = read_raw_response(&mut framed).await;
    assert_eq!(resp.request_id, 8);
    assert_eq!(RpcStatusCode::from(resp.status), RpcStatusCode::Ok);
}

/// A session whose task panics still releases its slot: with a limit of one session per peer, the peer can connect
/// again
#[tokio::test]
async fn a_panicking_session_releases_its_slot() {
    let builder = RpcServer::builder()
        .with_maximum_sessions_per_client(1)
        .with_cull_oldest_peer_rpc_connection_on_full(false)
        .with_minimum_client_deadline(Duration::from_secs(0));
    // `return_error` is not implemented by this service: it panics inside the session task
    let service = SlowGreetingService::new(Arc::new(RwLock::new(Duration::ZERO)));
    let (notif_tx, handle, context, _shutdown) = setup_server_with_handle(service, builder).await;
    let (node_identity, peer) = connect_peer(&notif_tx, &context).await;

    let mut client = connect_greeting_client(&peer).await.unwrap();
    client.return_error().await.unwrap_err();
    let released = holds_within(Duration::from_secs(5), || {
        let mut handle = handle.clone();
        let node_id = node_identity.node_id().clone();
        async move { handle.get_num_active_sessions_for(node_id).await.unwrap() == 0 }
    })
    .await;
    assert!(released, "the panicked session was still counted against its peer");
    let mut client = connect_greeting_client(&peer).await.unwrap();
    client.say_hello(Default::default()).await.unwrap();
}

/// A socket whose reads can be switched off for good, so the other side's writes back up once the pipe is full
struct StopReadingSocket {
    inner: tokio::io::DuplexStream,
    stopped: Arc<std::sync::atomic::AtomicBool>,
}

impl tokio::io::AsyncRead for StopReadingSocket {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.stopped.load(Ordering::SeqCst) {
            // Never woken: this side has stopped reading for the rest of the test
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for StopReadingSocket {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A peer that stops reading and keeps completing client handshakes on new substreams, each culling its oldest
/// session, does not make the culled sessions hold their slots: each is released within a second, whether it was
/// streaming a response or had only just been accepted.
///
/// This does not stall the acceptance write itself: with yamux 0.13 the first write on a new stream always fits (the
/// stream starts with a full send window and its sender has a reserved slot in the connection's queue), however
/// stalled the socket is. The session task still selects its acceptance against the stop signal, which also covers a
/// session culled before its task first runs.
#[tokio::test]
async fn sessions_culled_while_the_peer_stops_reading_are_released_promptly() {
    use crate::connection_manager::{ConnectionDirection, PeerConnectionInfo};

    let builder = RpcServer::builder()
        .with_maximum_simultaneous_sessions(10)
        .with_maximum_sessions_per_client(1)
        .with_cull_oldest_peer_rpc_connection_on_full(true)
        .with_handshake_timeout(Duration::from_secs(15))
        .with_minimum_client_deadline(Duration::from_secs(0));
    let (notif_tx, mut handle, context, _shutdown) =
        setup_server_with_handle(GreetingService::default(), builder).await;

    // A small pipe, so the server's writes stall soon after the client stops reading
    let (client_socket, server_socket) = tokio::io::duplex(16 * 1024);
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let client_socket = StopReadingSocket {
        inner: client_socket,
        stopped: stopped.clone(),
    };
    let client = Yamux::upgrade_connection(
        client_socket,
        ConnectionDirection::Outbound,
        PeerConnectionInfo::default(),
    )
    .unwrap();
    let server = Yamux::upgrade_connection(
        server_socket,
        ConnectionDirection::Inbound,
        PeerConnectionInfo::default(),
    )
    .unwrap();
    let node_identity = build_node_identity(Default::default());
    context
        .peer_manager()
        .add_or_update_peer(node_identity.to_peer())
        .await
        .unwrap();
    spawn_inbound(server.into_incoming(), notif_tx, node_identity.node_id().clone());

    // The first session asks for a response far larger than the pipe, then the client stops reading
    let mut first = connect_greeting_client(&client).await.unwrap();
    stopped.store(true, Ordering::SeqCst);
    let _request = task::spawn(async move { first.reply_with_msg_of_size(1024 * 1024).await });
    time::sleep(Duration::from_millis(500)).await;

    // Two more sessions: the first culls the session that is streaming, the second culls the first while it waits to
    // send its acceptance
    let mut held = Vec::new();
    for _ in 0..2 {
        let mut substream = client.get_yamux_control().open_stream().await.unwrap();
        substream.write_all(&handshake_frame()).await.unwrap();
        substream.flush().await.unwrap();
        held.push(substream);
        time::sleep(Duration::from_millis(300)).await;
    }

    let released = holds_within(Duration::from_secs(1), || {
        let mut handle = handle.clone();
        async move { handle.get_num_active_sessions().await.unwrap() == 1 }
    })
    .await;
    assert!(
        released,
        "a culled session still held its slot: {} active",
        handle.get_num_active_sessions().await.unwrap()
    );
}

/// A large request pipelined behind one that is in a slow service call is not read while the call runs: the client's
/// send is held back by flow control rather than buffered by the server. It is handled normally afterwards.
#[tokio::test]
async fn a_large_pipelined_request_is_not_read_during_a_service_call() {
    use futures::SinkExt;
    use prost::Message;

    use crate::proto;

    let service = SlowGreetingService::new(Arc::new(RwLock::new(Duration::from_secs(2))));
    let builder = RpcServer::builder().with_minimum_client_deadline(Duration::from_secs(0));
    let (notif_tx, _handle, context, _shutdown) = setup_server_with_handle(service, builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let mut framed = open_raw_session(&peer).await;

    framed.send(say_hello_frame(1, 0)).await.unwrap();
    time::sleep(Duration::from_millis(200)).await;

    // Far larger than a yamux stream's initial window, but within the request limit
    let large = proto::rpc::RpcRequest {
        request_id: 2,
        method: 1,
        flags: 0,
        deadline: 30,
        payload: SayHelloRequest {
            name: "a".repeat(2 * 1024 * 1024),
            language: 1,
        }
        .encode_to_vec(),
    }
    .encode_to_vec();
    assert!(large.len() < rpc::RPC_MAX_REQUEST_SIZE);
    let send = framed.send(large.into());
    tokio::pin!(send);
    assert!(
        time::timeout(Duration::from_millis(1000), &mut send).await.is_err(),
        "the server read the whole pipelined request while the first one was in its service call"
    );

    // Once the first request is answered, the pipelined one is read and handled
    time::timeout(Duration::from_secs(10), send)
        .await
        .expect("the pipelined request was not read after the first was answered")
        .unwrap();
    let first = read_raw_response(&mut framed).await;
    assert_eq!(first.request_id, 1);
    assert_eq!(RpcStatusCode::from(first.status), RpcStatusCode::Ok);
    let second = read_raw_response(&mut framed).await;
    assert_eq!(second.request_id, 2);
    assert_eq!(RpcStatusCode::from(second.status), RpcStatusCode::Ok);
}

/// A session that is culled while it finishes a call its client gave up on (with a FIN, or by hanging up) stops at
/// once: the stop cancels the call and the session releases its slot within a second
#[tokio::test]
async fn a_session_finishing_an_abandoned_call_is_released_promptly_when_culled() {
    use futures::SinkExt;

    for hang_up in [false, true] {
        let service = SlowGreetingService::new(Arc::new(RwLock::new(Duration::from_secs(30))));
        let num_cancelled = service.num_cancelled();
        let builder = RpcServer::builder()
            .with_maximum_simultaneous_sessions(10)
            .with_maximum_sessions_per_client(1)
            .with_cull_oldest_peer_rpc_connection_on_full(true)
            .with_minimum_client_deadline(Duration::from_secs(0));
        let (notif_tx, handle, context, _shutdown) = setup_server_with_handle(service, builder).await;
        let (_, peer) = connect_peer(&notif_tx, &context).await;

        let mut framed = open_raw_session(&peer).await;
        framed.send(say_hello_frame(1, 0)).await.unwrap();
        time::sleep(Duration::from_millis(100)).await;
        if hang_up {
            framed.close().await.unwrap();
        } else {
            framed
                .send(say_hello_frame(1, rpc::message::RpcMessageFlags::FIN.bits()))
                .await
                .unwrap();
        }
        // Now finishing the abandoned call, which would take 30s
        time::sleep(Duration::from_millis(200)).await;
        assert_eq!(handle.clone().get_num_active_sessions().await.unwrap(), 1);
        assert_eq!(num_cancelled.load(Ordering::SeqCst), 0);

        // Culls the session that is finishing the call
        let _newest = connect_greeting_client(&peer).await.unwrap();
        let released =
            holds_within(Duration::from_secs(1), || {
                let mut handle = handle.clone();
                let num_cancelled = num_cancelled.clone();
                async move {
                    handle.get_num_active_sessions().await.unwrap() == 1 && num_cancelled.load(Ordering::SeqCst) == 1
                }
            })
            .await;
        assert!(
            released,
            "the culled session was still finishing its abandoned call after 1s (hang up: {hang_up})"
        );
    }
}

/// Starts a server for `GreetingService`, returning the connectivity mock that records its bans
async fn setup_server_recording_bans(
    builder: RpcServerBuilder,
) -> (
    mpsc::Sender<ProtocolNotification<Substream>>,
    RpcCommsBackend,
    crate::test_utils::mocks::ConnectivityManagerMockState,
    Shutdown,
) {
    let (notif_tx, notif_rx) = mpsc::channel(10);
    let shutdown = Shutdown::new();
    let (context, connectivity) = create_mocked_rpc_context();
    task::spawn({
        let context = context.clone();
        let shutdown_signal = shutdown.to_signal();
        async move {
            let fut = builder
                .finish()
                .add_service(GreetingServer::new(GreetingService::default()))
                .serve(notif_rx, context);
            tokio::select! {
                biased;
                _ = shutdown_signal => {},
                r = fut => r.unwrap(),
            }
        }
    });
    (notif_tx, context, connectivity, shutdown)
}

/// A `say_hello` request (method 1) carrying `payload` as is
fn say_hello_frame_with_payload(request_id: u32, payload: Vec<u8>) -> bytes::Bytes {
    use prost::Message;

    crate::proto::rpc::RpcRequest {
        request_id,
        method: 1,
        flags: 0,
        deadline: 30,
        payload,
    }
    .encode_to_vec()
    .into()
}

/// Sends `frame` on a raw session and returns the status of the response
async fn raw_request_status(framed: &mut framing::CanonicalFraming<Substream>, frame: bytes::Bytes) -> RpcStatusCode {
    use futures::SinkExt;

    framed.send(frame).await.unwrap();
    RpcStatusCode::from(read_raw_response(framed).await.status)
}

/// Requests rejected before the handler ran (an undecodable payload, an oversized request) are counted across all of
/// a peer's sessions, and the peer is banned once they reach the limit
#[tokio::test]
async fn repeated_pre_handler_rejections_get_the_peer_banned() {
    let builder = RpcServer::builder()
        .with_minimum_client_deadline(Duration::from_secs(0))
        .with_pre_handler_rejection_ban(3, Duration::from_secs(60), Duration::from_secs(300));
    let (notif_tx, context, connectivity, _shutdown) = setup_server_recording_bans(builder).await;
    let (node_identity, peer) = connect_peer(&notif_tx, &context).await;
    let mut first = open_raw_session(&peer).await;
    let mut second = open_raw_session(&peer).await;

    // A truncated varint does not decode
    let undecodable = || say_hello_frame_with_payload(1, vec![0xff]);
    let oversized = say_hello_frame_with_payload(2, vec![0; rpc::RPC_MAX_REQUEST_SIZE]);
    assert_eq!(
        raw_request_status(&mut first, undecodable()).await,
        RpcStatusCode::BadRequest
    );
    assert_eq!(
        raw_request_status(&mut second, oversized).await,
        RpcStatusCode::BadRequest
    );
    time::sleep(Duration::from_millis(100)).await;
    assert!(connectivity.take_banned_peers().await.is_empty());

    assert_eq!(
        raw_request_status(&mut second, undecodable()).await,
        RpcStatusCode::BadRequest
    );
    let banned = holds_within(Duration::from_secs(5), || {
        let connectivity = connectivity.clone();
        let node_id = node_identity.node_id().clone();
        async move {
            connectivity
                .take_banned_peers()
                .await
                .iter()
                .any(|(banned, duration, _)| *banned == node_id && *duration == Duration::from_secs(300))
        }
    })
    .await;
    assert!(banned, "the peer was not banned");
}

/// A handler's own `BadRequest` is not counted, and a successful request clears the count
#[tokio::test]
async fn handler_bad_requests_do_not_count_and_success_resets_the_count() {
    use prost::Message;

    let builder = RpcServer::builder()
        .with_minimum_client_deadline(Duration::from_secs(0))
        .with_pre_handler_rejection_ban(2, Duration::from_secs(60), Duration::from_secs(300));
    let (notif_tx, context, connectivity, _shutdown) = setup_server_recording_bans(builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let mut framed = open_raw_session(&peer).await;

    let undecodable = || say_hello_frame_with_payload(1, vec![0xff]);
    // The handler rejects an unknown language with `BadRequest`
    let unknown_language = || {
        say_hello_frame_with_payload(
            2,
            SayHelloRequest {
                name: "Yathvan".to_string(),
                language: 99,
            }
            .encode_to_vec(),
        )
    };
    for _ in 0..3 {
        assert_eq!(
            raw_request_status(&mut framed, unknown_language()).await,
            RpcStatusCode::BadRequest
        );
    }
    assert_eq!(
        raw_request_status(&mut framed, undecodable()).await,
        RpcStatusCode::BadRequest
    );
    assert_eq!(
        raw_request_status(&mut framed, say_hello_frame(3, 0)).await,
        RpcStatusCode::Ok
    );
    assert_eq!(
        raw_request_status(&mut framed, undecodable()).await,
        RpcStatusCode::BadRequest
    );
    // Two rejections, but the successful request between them cleared the first
    time::sleep(Duration::from_millis(100)).await;
    assert!(connectivity.take_banned_peers().await.is_empty());

    assert_eq!(
        raw_request_status(&mut framed, undecodable()).await,
        RpcStatusCode::BadRequest
    );
    let banned = holds_within(Duration::from_secs(5), || {
        let connectivity = connectivity.clone();
        async move { !connectivity.take_banned_peers().await.is_empty() }
    })
    .await;
    assert!(banned, "the peer was not banned");
}

/// A FIN sent right behind each bad request abandons it, but the rejection is still counted
#[tokio::test]
async fn abandoned_pre_handler_rejections_are_still_counted() {
    use futures::SinkExt;

    let builder = RpcServer::builder()
        .with_minimum_client_deadline(Duration::from_secs(0))
        .with_pre_handler_rejection_ban(3, Duration::from_secs(60), Duration::from_secs(300));
    let (notif_tx, context, connectivity, _shutdown) = setup_server_recording_bans(builder).await;
    let (_, peer) = connect_peer(&notif_tx, &context).await;
    let mut framed = open_raw_session(&peer).await;

    for request_id in 1..=3 {
        // In one write, so the FIN is waiting when the call starts
        framed
            .feed(say_hello_frame_with_payload(request_id, vec![0xff]))
            .await
            .unwrap();
        framed
            .feed(say_hello_frame(request_id, rpc::message::RpcMessageFlags::FIN.bits()))
            .await
            .unwrap();
        framed.flush().await.unwrap();
    }
    let banned = holds_within(Duration::from_secs(5), || {
        let connectivity = connectivity.clone();
        async move { !connectivity.take_banned_peers().await.is_empty() }
    })
    .await;
    assert!(banned, "the peer was not banned");
}
