// Copyright 2026 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

//! Admission and sending of the large UTXO responses (`sync_utxos_by_block`, `get_utxos_by_block`)

use std::{
    convert::Infallible,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    Json,
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use hyper::body::{Frame, SizeHint};
use log::{debug, warn};
use serde::Serialize;
use tokio::{
    sync::{Notify, OwnedSemaphorePermit, Semaphore},
    task::{self, AbortHandle},
    time::{sleep, timeout},
};

use crate::{
    grpc::blocks::WarnLimiter,
    http::{handler::ErrorResponse, server::LOG_INTERVAL},
};

const LOG_TARGET: &str = "c::bn::rpc::http::heavy_route";

const MAX_CONCURRENT_HEAVY_RESPONSES: usize = 8;
const HEAVY_ADMISSION_WAIT: Duration = Duration::from_secs(10);
const HEAVY_SEND_DEADLINE: Duration = Duration::from_secs(120);
/// hyper asks for the next frame only once it has room to buffer it, so small frames keep the slot held while the
/// response is still being written
const FRAME_BYTES: usize = 64 * 1024;

/// The JSON of `value`, without spare capacity, as the response holds all of it until it is sent
fn encode<T: Serialize>(value: &T) -> serde_json::Result<Vec<u8>> {
    let mut encoded = serde_json::to_vec(value)?;
    encoded.shrink_to_fit();
    Ok(encoded)
}

/// Slots shared by the heavy routes. A slot is held from before the first database read until the response has been
/// handed to hyper, so at most this many responses are built or waiting to be sent at once.
pub struct HeavyRouteLimits {
    permits: Arc<Semaphore>,
    admission_wait: Duration,
    send_deadline: Duration,
    busy_log: WarnLimiter,
    deadline_log: Arc<WarnLimiter>,
}

impl Default for HeavyRouteLimits {
    fn default() -> Self {
        Self {
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT_HEAVY_RESPONSES)),
            admission_wait: HEAVY_ADMISSION_WAIT,
            send_deadline: HEAVY_SEND_DEADLINE,
            busy_log: WarnLimiter::new(LOG_INTERVAL),
            deadline_log: Arc::new(WarnLimiter::new(LOG_INTERVAL)),
        }
    }
}

/// Set per connection by the server; notified to close the connection
#[derive(Clone, Default)]
pub struct ConnectionAbort(pub Arc<Notify>);

impl HeavyRouteLimits {
    /// Waits up to the admission wait for a slot, or returns a 503
    pub async fn admit(&self) -> Result<OwnedSemaphorePermit, Response> {
        if let Ok(Ok(permit)) = timeout(self.admission_wait, self.permits.clone().acquire_owned()).await {
            return Ok(permit);
        }
        if let Some(suppressed) = self.busy_log.should_warn() {
            debug!(target: LOG_TARGET, "All UTXO response slots busy, sent a 503 ({suppressed} similar not logged)");
        }
        Err((
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, HEAVY_ADMISSION_WAIT.as_secs().to_string())],
            Json(ErrorResponse::new("The node is busy, try again later".to_string())),
        )
            .into_response())
    }

    /// Encodes `value` as JSON on the blocking pool and returns a response that holds `permit` until its body has
    /// been handed to hyper. If that takes longer than the send deadline, the connection is closed.
    pub async fn json_response<T: Serialize + Send + 'static>(
        &self,
        permit: OwnedSemaphorePermit,
        abort: ConnectionAbort,
        value: T,
    ) -> Response {
        // The permit goes with the encoding, so a request dropped meanwhile frees it only once the encoding is done
        let (encoded, permit) = match task::spawn_blocking(move || (encode(&value), permit)).await {
            Ok(result) => result,
            Err(e) => {
                warn!(target: LOG_TARGET, "UTXO response encoding task failed: {e}");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            },
        };
        let encoded = match encoded {
            Ok(encoded) => encoded,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        };
        let send_deadline = self.send_deadline;
        let deadline_log = self.deadline_log.clone();
        // A timer task rather than a check in the body: hyper stops polling the body while the client is not reading
        let deadline = tokio::spawn(async move {
            sleep(send_deadline).await;
            if let Some(suppressed) = deadline_log.should_warn() {
                debug!(
                    target: LOG_TARGET,
                    "Closed connections that did not take a UTXO response within {send_deadline:?} ({suppressed} \
                     similar not logged)"
                );
            }
            abort.0.notify_one();
        })
        .abort_handle();
        let body = HeavyBody {
            data: Bytes::from(encoded),
            _permit: permit,
            deadline,
        };
        (
            [(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))],
            Body::new(body),
        )
            .into_response()
    }
}

struct HeavyBody {
    data: Bytes,
    _permit: OwnedSemaphorePermit,
    deadline: AbortHandle,
}

impl Drop for HeavyBody {
    fn drop(&mut self) {
        self.deadline.abort();
    }
}

impl hyper::body::Body for HeavyBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if self.data.is_empty() {
            return Poll::Ready(None);
        }
        let len = self.data.len().min(FRAME_BYTES);
        // A copy: hyper still holds the last frames after it drops the body and its slot, and a slice would keep the
        // whole response alive with them
        Poll::Ready(Some(Ok(Frame::data(Bytes::copy_from_slice(&self.data.split_to(len))))))
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(u64::try_from(self.data.len()).unwrap_or(u64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use std::{net::SocketAddr, time::Instant};

    use axum::{Extension, Router, routing::get};
    use http_body_util::BodyExt;
    use tari_core::{
        base_node::rpc::BaseNodeWalletQueryService,
        mempool::test_utils::mock::create_mempool_service_mock,
    };
    use tari_transaction_components::rpc::models::{
        BlockUtxoInfo,
        MinimalUtxoSyncInfo,
        SyncUtxosByBlockRequest,
        SyncUtxosByBlockResponseV0,
        SyncUtxosByBlockResponseV1,
    };
    use tari_utilities::hex::to_hex;
    use tokio::{io::AsyncReadExt, net::TcpStream};

    use super::*;
    use crate::{
        HttpCacheConfig,
        http::server::{
            ConnectionLimits,
            GET_REQUEST_TIMEOUT,
            routes,
            tests::{LONG, SHORT, query_service, read_until, send, stall_limits, start},
        },
    };

    fn limits(admission_wait: Duration, send_deadline: Duration) -> Arc<HeavyRouteLimits> {
        Arc::new(HeavyRouteLimits {
            permits: Arc::new(Semaphore::new(1)),
            admission_wait,
            send_deadline,
            ..Default::default()
        })
    }

    /// Serves `/heavy?len=N`, a heavy response of a JSON array of `N` bytes of 255
    async fn serve_heavy(limits: Arc<HeavyRouteLimits>) -> (SocketAddr, impl Sized) {
        serve_heavy_with(limits, ConnectionLimits::default()).await
    }

    async fn serve_heavy_with(
        limits: Arc<HeavyRouteLimits>,
        connection_limits: ConnectionLimits,
    ) -> (SocketAddr, impl Sized) {
        async fn heavy(
            Extension(limits): Extension<Arc<HeavyRouteLimits>>,
            Extension(abort): Extension<ConnectionAbort>,
            axum::extract::Query(len): axum::extract::Query<std::collections::HashMap<String, usize>>,
        ) -> Response {
            match limits.admit().await {
                Ok(permit) => {
                    let len = len.get("len").copied().unwrap_or(1);
                    limits.json_response(permit, abort, vec![255u8; len]).await
                },
                Err(busy) => busy,
            }
        }
        let router = Router::new().route("/heavy", get(heavy)).layer(Extension(limits));
        let (address, shutdown, _server) = start(router, connection_limits).await;
        (address, shutdown)
    }

    async fn request(address: SocketAddr, len: usize) -> TcpStream {
        let mut stream = TcpStream::connect(address).await.unwrap();
        send(
            &mut stream,
            &format!("GET /heavy?len={len} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"),
        )
        .await;
        stream
    }

    async fn wait_for_permits(limits: &HeavyRouteLimits, available: usize) {
        timeout(LONG, async {
            while limits.permits.available_permits() != available {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("permits never reached {available}"));
    }

    #[tokio::test]
    async fn a_request_waits_for_a_slot_and_proceeds_when_one_is_freed() {
        let limits = limits(LONG, LONG);
        let (address, _shutdown) = serve_heavy(limits.clone()).await;
        let held = limits.permits.clone().acquire_owned().await.unwrap();

        let mut stream = request(address, 3).await;
        assert!(read_until(&mut stream, "\r\n\r\n", SHORT).await.is_none());
        drop(held);
        let response = read_until(&mut stream, "[255,255,255]", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("content-type: application/json"), "{response}");
        wait_for_permits(&limits, 1).await;
    }

    #[tokio::test]
    async fn a_request_gets_a_503_with_retry_after_when_no_slot_frees_up() {
        let limits = limits(Duration::from_millis(100), LONG);
        let (address, _shutdown) = serve_heavy(limits.clone()).await;
        let _held = limits.permits.clone().acquire_owned().await.unwrap();

        let mut stream = request(address, 3).await;
        let response = read_until(&mut stream, "busy", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 503"), "{response}");
        assert!(response.contains("retry-after: 10\r\n"), "{response}");
    }

    #[tokio::test]
    async fn a_client_that_does_not_read_holds_the_slot_until_the_send_deadline() {
        let send_deadline = Duration::from_secs(2);
        let limits = limits(LONG, send_deadline);
        let (address, _shutdown) = serve_heavy(limits.clone()).await;

        // Far more than the socket buffers hold
        let mut stream = request(address, 16 * 1024 * 1024).await;
        wait_for_permits(&limits, 0).await;
        let taken = Instant::now();
        sleep(SHORT).await;
        assert_eq!(
            limits.permits.available_permits(),
            0,
            "the slot is held while the body is unsent"
        );

        wait_for_permits(&limits, 1).await;
        assert!(
            taken.elapsed() >= send_deadline.saturating_sub(SHORT),
            "{:?}",
            taken.elapsed()
        );
        // The connection was closed: the client gets the part that was sent, then the end of the stream or a reset
        let mut received = Vec::new();
        let _result = timeout(LONG, stream.read_to_end(&mut received)).await.unwrap();
        assert!(received.len() < 4 * 16 * 1024 * 1024);
    }

    /// A client that stops reading is closed after the write stall timeout, well before the send deadline, which frees
    /// both its response slot and its connection slot
    #[tokio::test]
    async fn a_client_that_does_not_read_is_closed_after_the_write_stall_timeout() {
        let send_deadline = LONG.saturating_mul(10);
        let limits = limits(LONG, send_deadline);
        let (address, _shutdown) = serve_heavy_with(limits.clone(), stall_limits(SHORT)).await;

        // Far more than the socket buffers hold
        let start = Instant::now();
        let mut stalled = request(address, 16 * 1024 * 1024).await;
        // Waits for the only connection slot, then for the only response slot
        let mut next = request(address, 3).await;
        let response = read_until(&mut next, "[255,255,255]", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let elapsed = start.elapsed();
        assert!(elapsed >= SHORT, "{elapsed:?}");
        assert!(elapsed < LONG, "{elapsed:?}");

        let mut received = Vec::new();
        let _result = timeout(LONG, stalled.read_to_end(&mut received)).await.unwrap();
        assert!(received.len() < 4 * 16 * 1024 * 1024, "the response was cut short");
        wait_for_permits(&limits, 1).await;
    }

    fn sample_response() -> SyncUtxosByBlockResponseV0 {
        let output = |seed: u8| MinimalUtxoSyncInfo {
            output_hash: vec![seed; 32],
            commitment: (0..32).map(|i: u8| i.wrapping_mul(seed)).collect(),
            encrypted_data: vec![255; 300],
            sender_offset_public_key: vec![seed.wrapping_add(1); 32],
        };
        SyncUtxosByBlockResponseV0 {
            blocks: vec![
                BlockUtxoInfo {
                    header_hash: vec![7; 32],
                    height: 12,
                    outputs: vec![output(1), output(200)],
                    inputs: vec![vec![9; 32]],
                    mined_timestamp: 1_700_000_000,
                },
                BlockUtxoInfo {
                    header_hash: vec![8; 32],
                    height: 13,
                    outputs: vec![],
                    inputs: vec![],
                    mined_timestamp: 1_700_000_120,
                },
            ],
            has_next_page: true,
            next_header_to_scan: vec![3; 32],
        }
    }

    async fn body_bytes(response: Response) -> (Option<HeaderValue>, Bytes) {
        let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
        (
            content_type,
            axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap(),
        )
    }

    #[test]
    fn encoding_has_no_spare_capacity() {
        let encoded = encode(&sample_response()).unwrap();
        assert_eq!(encoded.len(), encoded.capacity());
    }

    /// The frames do not share the response's buffer, so it is freed with the body
    #[tokio::test]
    async fn frames_do_not_keep_the_response_alive() {
        let data = Bytes::from(vec![7u8; 3 * FRAME_BYTES + 1]);
        let mut body = HeavyBody {
            data: data.clone(),
            _permit: Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap(),
            deadline: tokio::spawn(async {}).abort_handle(),
        };
        let mut frames = Vec::new();
        while let Some(frame) = body.frame().await {
            frames.push(frame.unwrap().into_data().unwrap());
        }
        drop(body);
        assert_eq!(frames.len(), 4);
        assert_eq!(frames.concat(), data);
        assert!(data.is_unique());
    }

    #[tokio::test]
    async fn encoded_body_is_identical_to_json() {
        let limits = HeavyRouteLimits::default();
        let permit = || limits.permits.clone().try_acquire_owned().unwrap();
        let v0 = limits
            .json_response(permit(), ConnectionAbort::default(), sample_response())
            .await;
        assert_eq!(
            body_bytes(v0).await,
            body_bytes(Json(sample_response()).into_response()).await
        );
        let v1 = limits
            .json_response(
                permit(),
                ConnectionAbort::default(),
                SyncUtxosByBlockResponseV1::from(sample_response()),
            )
            .await;
        let json = Json(SyncUtxosByBlockResponseV1::from(sample_response())).into_response();
        assert_eq!(body_bytes(v1).await, body_bytes(json).await);
        assert_eq!(limits.permits.available_permits(), MAX_CONCURRENT_HEAVY_RESPONSES);
    }

    /// The route serves the same JSON the query service returns, for both versions
    #[tokio::test]
    async fn sync_utxos_by_block_serves_the_query_service_response() {
        let (mempool, _state) = create_mempool_service_mock();
        let service = query_service(mempool.clone());
        let genesis = service.get_header_by_height(0).await.unwrap().hash.to_vec();
        let router = routes::<tari_core::test_helpers::blockchain::TempDatabase>(GET_REQUEST_TIMEOUT)
            .layer(Extension(service.clone()))
            .layer(Extension(mempool))
            .layer(Extension(Arc::new(HeavyRouteLimits::default())))
            .layer(Extension(Arc::new(HttpCacheConfig::default())));
        let (address, _shutdown, _server) = start(router, ConnectionLimits::default()).await;

        for version in [0u8, 1] {
            let request = SyncUtxosByBlockRequest {
                start_header_hash: genesis.clone(),
                limit: 5,
                page: 0,
                exclude_spent: false,
                exclude_inputs: false,
                version,
            };
            let expected = if version == 0 {
                serde_json::to_vec(&service.sync_utxos_by_block_v0(request).await.unwrap()).unwrap()
            } else {
                serde_json::to_vec(&service.sync_utxos_by_block_v1(request).await.unwrap()).unwrap()
            };
            let mut stream = TcpStream::connect(address).await.unwrap();
            send(
                &mut stream,
                &format!(
                    "GET /sync_utxos_by_block?start_header_hash={}&limit=5&page=0&version={version} HTTP/1.1\r\nHost: \
                     localhost\r\nConnection: close\r\n\r\n",
                    to_hex(&genesis)
                ),
            )
            .await;
            let mut response = Vec::new();
            timeout(LONG, stream.read_to_end(&mut response)).await.unwrap().unwrap();
            let head_len = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let (head, body) = response.split_at(head_len.saturating_add(4));
            let head = String::from_utf8_lossy(head);
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            assert!(head.contains("content-type: application/json"), "{head}");
            assert!(head.contains("cache-control"), "{head}");
            assert_eq!(body, expected.as_slice());
        }
    }
}
