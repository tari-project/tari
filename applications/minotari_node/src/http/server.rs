// Copyright 2025 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

use std::{
    convert::Infallible,
    future::Future,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    Extension,
    Router,
    body::Body,
    extract::{ConnectInfo, DefaultBodyLimit},
    http::{Request, Response, StatusCode},
    routing::{get, post},
};
use http_body_util::BodyExt;
use hyper::{body::Incoming, server::conn::http1, service::Service};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    server::graceful::GracefulShutdown,
    service::TowerToHyperService,
};
use log::{debug, info};
use tari_core::{
    base_node::rpc::BaseNodeWalletQueryService,
    chain_storage::BlockchainBackend,
    mempool::service::MempoolHandle,
};
use tari_shutdown::ShutdownSignal;
use thiserror::Error;
use tokio::{
    io::{self, AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
    time::{Instant, Sleep, sleep, sleep_until, timeout},
};
use tower_http::{limit::RequestBodyLimitLayer, timeout::TimeoutLayer};
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;

use crate::{
    HttpCacheConfig,
    grpc::blocks::WarnLimiter,
    http::{
        handler,
        handler::{
            __path_get_header_by_height,
            __path_get_height_at_time,
            __path_get_tip_info,
            __path_sync_utxos_by_block,
        },
        heavy_route::{ConnectionAbort, HeavyRouteLimits},
    },
};

const LOG_TARGET: &str = "c::bn::rpc::http::server";

const MAX_CONNECTIONS: usize = 256;
/// A request's headers must arrive within this, timed from the accept for the first request and from the first byte
/// for later ones
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a keep-alive connection may wait for its next request. Longer than the idle timeouts of common proxies (60
/// s) so they close first, rather than send a request on a connection the node is closing.
const IDLE_KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(75);
/// The most a connection buffers for a request head (larger ones get a 431; hyper checks before each read, so a head
/// can go over by up to one read) or for queued response bytes. The largest legitimate head, 512 hex hashes in a query
/// string, is about 40 KiB; hyper's default is about 408 KiB.
const MAX_CONNECTION_BUFFER_BYTES: usize = 128 * 1024;
/// Below the wallet client's 90 s read timeout, so the client sees the 503 rather than its own timeout
pub(crate) const GET_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);
/// A connection whose writes accept no bytes for this long is closed, so a client that stops reading can not hold a
/// connection slot. hyper has no write timeout, and does not read the next request while it has a response to flush.
const WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Pause after a failed accept (e.g. out of file descriptors), so the loop does not spin
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(100);
/// The least time between two log lines of the same kind
pub(crate) const LOG_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    IO(#[from] io::Error),
}

#[derive(OpenApi)]
#[openapi(paths(get_tip_info, get_header_by_height, get_height_at_time, sync_utxos_by_block))]
pub struct ApiDoc;

/// The wallet query routes, without the extensions they need
pub(crate) fn routes<B: BlockchainBackend + 'static>(get_request_timeout: Duration) -> Router {
    Router::new()
        .route("/get_tip_info", get(handler::get_tip_info::handle::<B>))
        .route("/get_header_by_height", get(handler::get_header_by_height::handle::<B>))
        .route("/get_height_at_time", get(handler::get_height_at_time::handle::<B>))
        .route("/get_utxos_mined_info", get(handler::get_utxos_mined_info::handle::<B>))
        .route("/fetch_utxo", get(handler::get_utxo::handle::<B>))
        .route(
            "/get_utxos_deleted_info",
            get(handler::get_utxos_deleted_info::handle::<B>).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/transactions",
            get(handler::transaction_query::handle::<B>).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/sync_utxos_by_block",
            get(handler::sync_utxos_by_block::handle::<B>).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/get_utxos_by_block",
            get(handler::get_utxos_by_block::handle::<B>).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/generate_burn_output_proof",
            get(handler::generate_burn_output_proof::handle::<B>),
        )
        .route(
            "/get_mempool_fee_per_gram_stats",
            get(handler::get_mempool_fee_per_gram_stats::handle::<B>),
        )
        .layer(RequestBodyLimitLayer::new(handler::json_rpc::MAX_JSON_RPC_BODY_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            get_request_timeout,
        ))
        // After the layers, so they do not cover this route: the handler enforces the same body cap itself and logs
        // what it rejects, and bounds its own waits
        .route(
            "/json_rpc",
            post(handler::json_rpc::handle::<B>).layer(DefaultBodyLimit::disable()),
        )
}

pub struct Server<S> {
    port: u16,
    query_service: Arc<S>,
    listen_ip: IpAddr,
    mempool_handle: MempoolHandle,
    shutdown_signal: ShutdownSignal,
    cache_cfg: HttpCacheConfig,
}

impl<S: BaseNodeWalletQueryService> Server<S> {
    pub fn new(
        port: u16,
        listen_ip: IpAddr,
        query_service: S,
        mempool: MempoolHandle,
        shutdown_signal: ShutdownSignal,
        cache_cfg: HttpCacheConfig,
    ) -> Self {
        Self {
            port,
            listen_ip,
            query_service: Arc::new(query_service),
            mempool_handle: mempool,
            shutdown_signal,
            cache_cfg,
        }
    }

    pub async fn start<B: BlockchainBackend + 'static>(&self) -> Result<(), Error> {
        let shutdown_signal = self.shutdown_signal.clone();
        let port = self.port;
        let router = routes::<B>(GET_REQUEST_TIMEOUT)
            .merge(SwaggerUi::new("/swagger-ui").url("/openapi.json", ApiDoc::openapi()))
            .layer(Extension(self.query_service.clone()))
            .layer(Extension(self.mempool_handle.clone()))
            .layer(Extension(Arc::new(handler::json_rpc::JsonRpcLimits::default())))
            .layer(Extension(Arc::new(HeavyRouteLimits::default())))
            .layer(Extension(Arc::new(self.cache_cfg.clone())));
        let listen_ip = self.listen_ip;
        let address = SocketAddr::new(listen_ip, port);

        let listener = TcpListener::bind(address).await?;

        info!(target: LOG_TARGET, "Wallet query HTTP server listening at {listen_ip}:{port}");
        tokio::spawn(serve(listener, router, shutdown_signal, ConnectionLimits::default()));

        Ok(())
    }
}

/// Limits of the accept loop, in a struct so tests can shorten them
pub(crate) struct ConnectionLimits {
    max_connections: usize,
    header_read_timeout: Duration,
    idle_keep_alive_timeout: Duration,
    write_stall_timeout: Duration,
    shutdown_grace: Duration,
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        Self {
            max_connections: MAX_CONNECTIONS,
            header_read_timeout: HEADER_READ_TIMEOUT,
            idle_keep_alive_timeout: IDLE_KEEP_ALIVE_TIMEOUT,
            write_stall_timeout: WRITE_STALL_TIMEOUT,
            shutdown_grace: SHUTDOWN_GRACE,
        }
    }
}

/// Serves HTTP/1.1 on `listener` until `shutdown_signal`, with at most `max_connections` open at once. When full it
/// stops accepting, so further clients wait in the listen backlog. On shutdown, connections still open after the grace
/// period are closed before this returns.
pub(crate) async fn serve(
    listener: TcpListener,
    router: Router,
    mut shutdown_signal: ShutdownSignal,
    limits: ConnectionLimits,
) {
    let connections = Arc::new(Semaphore::new(limits.max_connections));
    let graceful = GracefulShutdown::new();
    let mut builder = http1::Builder::new();
    // hyper times the wait for a request's headers from when it starts waiting, which on a keep-alive connection is
    // when the previous response is done, so its timer bounds the idle wait. `TimedIo` bounds the headers themselves.
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(limits.idle_keep_alive_timeout)
        .max_buf_size(MAX_CONNECTION_BUFFER_BYTES)
        .keep_alive(true);
    let cap_log = WarnLimiter::new(LOG_INTERVAL);
    let accept_error_log = WarnLimiter::new(LOG_INTERVAL);
    let idle_log = Arc::new(WarnLimiter::new(LOG_INTERVAL));
    let header_log = Arc::new(WarnLimiter::new(LOG_INTERVAL));
    let stall_log = Arc::new(WarnLimiter::new(LOG_INTERVAL));
    let mut tasks = JoinSet::new();
    loop {
        while tasks.try_join_next().is_some() {}
        let permit = match connections.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                if let Some(suppressed) = cap_log.should_warn() {
                    debug!(
                        target: LOG_TARGET,
                        "Wallet query HTTP server reached {} connections, not accepting more ({suppressed} similar not \
                         logged)",
                        limits.max_connections
                    );
                }
                tokio::select! {
                    _ = &mut shutdown_signal => break,
                    permit = connections.clone().acquire_owned() => match permit {
                        Ok(permit) => permit,
                        Err(_) => break,
                    },
                }
            },
        };
        let (stream, remote_addr) = tokio::select! {
            _ = &mut shutdown_signal => break,
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    if let Some(suppressed) = accept_error_log.should_warn() {
                        debug!(
                            target: LOG_TARGET,
                            "Wallet query HTTP server accept failed: {e} ({suppressed} similar not logged)"
                        );
                    }
                    sleep(ACCEPT_ERROR_BACKOFF).await;
                    continue;
                },
            },
        };
        // Best effort: it only fails for a connection that is already gone
        let _ignore = stream.set_nodelay(true);
        let stream = TimedIo::new(stream, &limits, stall_log.clone(), header_log.clone());
        let abort = ConnectionAbort::default();
        let service = TrackRequests {
            inner: TowerToHyperService::new(
                router
                    .clone()
                    .layer(Extension(ConnectInfo(remote_addr)))
                    .layer(Extension(abort.clone())),
            ),
            requests: stream.requests.clone(),
        };
        let connection = graceful.watch(builder.serve_connection(TokioIo::new(stream), service));
        let idle_log = idle_log.clone();
        tasks.spawn(async move {
            tokio::select! {
                result = connection => {
                    if result.is_err_and(|e| e.is_timeout()) &&
                        let Some(suppressed) = idle_log.should_warn()
                    {
                        debug!(
                            target: LOG_TARGET,
                            "Closed idle wallet query HTTP keep-alive connections ({suppressed} similar not logged)"
                        );
                    }
                },
                // Dropping the connection closes it
                () = abort.0.notified() => {},
            }
            drop(permit);
        });
    }
    drop(listener);
    if timeout(limits.shutdown_grace, graceful.shutdown()).await.is_err() {
        debug!(target: LOG_TARGET, "Closing wallet query HTTP connections still open after the shutdown grace period");
    }
    tasks.shutdown().await;
}

/// Whether a connection has a request in progress, and when it started waiting for the headers of the next one
struct RequestState {
    /// From when hyper hands the request to the service until its response body is done with
    in_progress: bool,
    /// The accept, or the first byte read while no request was in progress; cleared when a request is handed over
    waiting_since: Option<Instant>,
}

/// Marks each request as in progress from when hyper hands it over until its response body is dropped
struct TrackRequests {
    inner: TowerToHyperService<Router>,
    requests: Arc<Mutex<RequestState>>,
}

struct InProgress(Arc<Mutex<RequestState>>);

impl Drop for InProgress {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).in_progress = false;
    }
}

impl Service<Request<Incoming>> for TrackRequests {
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response<Body>, Infallible>> + Send>>;
    type Response = Response<Body>;

    fn call(&self, request: Request<Incoming>) -> Self::Future {
        {
            let mut requests = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
            requests.in_progress = true;
            requests.waiting_since = None;
        }
        let in_progress = InProgress(self.requests.clone());
        let response = self.inner.call(request);
        Box::pin(async move {
            let response = response.await?;
            Ok(response.map(|body| {
                Body::new(body.map_frame(move |frame| {
                    let _in_progress = &in_progress;
                    frame
                }))
            }))
        })
    }
}

/// Bounds the time a request's headers take to arrive, and fails writes that have accepted no bytes for
/// `write_stall_timeout`. Either error makes hyper close the connection.
///
/// shortcut: bytes of a next request read while the previous one is still in progress (pipelining) start no header
/// timer, so such a request is bounded by the idle timeout instead; upgrade if pipelined clients turn out to matter.
struct TimedIo {
    inner: TcpStream,
    write_stall_timeout: Duration,
    /// Runs from the first write that made no progress; cleared by any progress
    stalled: Option<Pin<Box<Sleep>>>,
    stall_log: Arc<WarnLimiter>,
    header_read_timeout: Duration,
    header_wait: Option<Pin<Box<Sleep>>>,
    requests: Arc<Mutex<RequestState>>,
    header_log: Arc<WarnLimiter>,
}

impl TimedIo {
    fn new(
        inner: TcpStream,
        limits: &ConnectionLimits,
        stall_log: Arc<WarnLimiter>,
        header_log: Arc<WarnLimiter>,
    ) -> Self {
        Self {
            inner,
            write_stall_timeout: limits.write_stall_timeout,
            stalled: None,
            stall_log,
            header_read_timeout: limits.header_read_timeout,
            header_wait: None,
            requests: Arc::new(Mutex::new(RequestState {
                in_progress: false,
                waiting_since: Some(Instant::now()),
            })),
            header_log,
        }
    }

    fn progress<T>(&mut self, cx: &mut Context<'_>, poll: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if poll.is_ready() {
            self.stalled = None;
            return poll;
        }
        let timeout = self.write_stall_timeout;
        let stalled = self.stalled.get_or_insert_with(|| Box::pin(sleep(timeout)));
        if stalled.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        if let Some(suppressed) = self.stall_log.should_warn() {
            debug!(
                target: LOG_TARGET,
                "Closed wallet query HTTP connections whose client stopped reading for {timeout:?} ({suppressed} \
                 similar not logged)"
            );
        }
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }

    /// When the headers being waited for must have arrived by, if any are
    fn header_deadline(&self, read_some: bool) -> Option<Instant> {
        let mut requests = self.requests.lock().unwrap_or_else(PoisonError::into_inner);
        if requests.in_progress {
            return None;
        }
        if read_some && requests.waiting_since.is_none() {
            requests.waiting_since = Some(Instant::now());
        }
        requests
            .waiting_since
            .and_then(|since| since.checked_add(self.header_read_timeout))
    }
}

impl AsyncRead for TimedIo {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let filled = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        let Some(deadline) = self.header_deadline(buf.filled().len() > filled) else {
            self.header_wait = None;
            return poll;
        };
        let wait = self.header_wait.get_or_insert_with(|| Box::pin(sleep_until(deadline)));
        if wait.deadline() != deadline {
            wait.as_mut().reset(deadline);
        }
        // Checked on reads that return data too, so a trickle of bytes does not extend the wait
        if wait.as_mut().poll(cx).is_pending() {
            return poll;
        }
        if let Some(suppressed) = self.header_log.should_warn() {
            debug!(
                target: LOG_TARGET,
                "Closed wallet query HTTP connections that did not send request headers within {:?} ({suppressed} \
                 similar not logged)",
                self.header_read_timeout
            );
        }
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl AsyncWrite for TimedIo {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let poll = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.progress(cx, poll)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let poll = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        self.progress(cx, poll)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let poll = Pin::new(&mut self.inner).poll_flush(cx);
        self.progress(cx, poll)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let poll = Pin::new(&mut self.inner).poll_shutdown(cx);
        self.progress(cx, poll)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Instant;

    use tari_common::configuration::Network;
    use tari_core::{
        base_node::{StateMachineHandle, state_machine_service::states::StatusInfo},
        chain_storage::async_db::AsyncBlockchainDb,
        mempool::test_utils::mock::create_mempool_service_mock,
        test_helpers::blockchain::{TempDatabase, create_new_blockchain_with_network},
    };
    use tari_shutdown::Shutdown;
    use tari_transaction_components::transaction_components::Transaction;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        sync::{broadcast, watch},
        task::JoinHandle,
    };

    use super::*;

    pub(crate) const SHORT: Duration = Duration::from_millis(500);
    pub(crate) const LONG: Duration = Duration::from_secs(30);
    /// Upper bound for what is expected after a shortened timeout, generous for loaded machines
    pub(crate) const SLACK: Duration = Duration::from_secs(10);

    fn limits(max_connections: usize, header_read_timeout: Duration) -> ConnectionLimits {
        ConnectionLimits {
            max_connections,
            header_read_timeout,
            idle_keep_alive_timeout: LONG,
            write_stall_timeout: LONG,
            shutdown_grace: SHORT,
        }
    }

    /// One connection at a time, closed once its writes stall for `write_stall_timeout`
    pub(crate) fn stall_limits(write_stall_timeout: Duration) -> ConnectionLimits {
        ConnectionLimits {
            write_stall_timeout,
            ..limits(1, LONG)
        }
    }

    fn ok_router() -> Router {
        Router::new()
            .route("/", get(|| async { "ok" }))
            .route("/never", get(std::future::pending::<()>))
            // Far more than the socket buffers hold
            .route("/big", get(|| async { "x".repeat(64 * 1024 * 1024) }))
    }

    pub(crate) async fn start(router: Router, limits: ConnectionLimits) -> (SocketAddr, Shutdown, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = Shutdown::new();
        let server = tokio::spawn(serve(listener, router, shutdown.to_signal(), limits));
        (address, shutdown, server)
    }

    pub(crate) async fn send(stream: &mut TcpStream, request: &str) {
        stream.write_all(request.as_bytes()).await.unwrap();
    }

    const GET_ROOT: &str = "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";

    /// Reads until the server has sent `until`, or `within` passes
    pub(crate) async fn read_until(stream: &mut TcpStream, until: &str, within: Duration) -> Option<String> {
        let mut response = Vec::new();
        timeout(within, async {
            let mut buf = [0u8; 1024];
            while !String::from_utf8_lossy(&response).contains(until) {
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0, "closed early: {}", String::from_utf8_lossy(&response));
                response.extend_from_slice(buf.get(..n).unwrap());
            }
        })
        .await
        .ok()?;
        Some(String::from_utf8_lossy(&response).into_owned())
    }

    /// Waits for the server to close the connection and returns the time since `start`, which is taken before the
    /// server's clock starts so the lower bounds hold
    async fn time_to_close(stream: &mut TcpStream, start: Instant) -> Duration {
        let mut rest = Vec::new();
        timeout(LONG, stream.read_to_end(&mut rest)).await.unwrap().unwrap();
        start.elapsed()
    }

    #[tokio::test]
    async fn partial_request_line_is_closed_after_the_header_read_timeout() {
        let (address, _shutdown, _server) = start(ok_router(), limits(4, SHORT)).await;
        let started = Instant::now();
        let mut stream = TcpStream::connect(address).await.unwrap();
        send(&mut stream, "GET /get_t").await;
        let elapsed = time_to_close(&mut stream, started).await;
        assert!(
            elapsed >= SHORT.saturating_sub(Duration::from_millis(50)),
            "{elapsed:?}"
        );
        assert!(elapsed < SLACK, "{elapsed:?}");
    }

    /// Reads one `ok_router` response to `GET /` on a keep-alive connection
    async fn read_ok(stream: &mut TcpStream) {
        let response = read_until(stream, "ok", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(!response.to_lowercase().contains("connection: close"), "{response}");
    }

    #[tokio::test]
    async fn idle_keep_alive_connection_outlives_the_header_read_timeout_until_the_idle_timeout() {
        let idle = SHORT.saturating_mul(3);
        let limits = ConnectionLimits {
            idle_keep_alive_timeout: idle,
            ..limits(4, SHORT)
        };
        let (address, _shutdown, _server) = start(ok_router(), limits).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        // Before the request, so before the idle wait starts
        let started = Instant::now();
        send(&mut stream, GET_ROOT).await;
        read_ok(&mut stream).await;
        let elapsed = time_to_close(&mut stream, started).await;
        assert!(elapsed >= idle.saturating_sub(Duration::from_millis(50)), "{elapsed:?}");
        assert!(elapsed < SLACK, "{elapsed:?}");
    }

    #[tokio::test]
    async fn partial_next_request_is_closed_after_the_header_read_timeout() {
        let (address, _shutdown, _server) = start(ok_router(), limits(4, SHORT)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        send(&mut stream, GET_ROOT).await;
        read_ok(&mut stream).await;
        // Idle for longer than the header read timeout, which does not close it
        sleep(SHORT.saturating_mul(2)).await;
        let started = Instant::now();
        send(&mut stream, "GET / HT").await;
        let elapsed = time_to_close(&mut stream, started).await;
        assert!(
            elapsed >= SHORT.saturating_sub(Duration::from_millis(50)),
            "{elapsed:?}"
        );
        assert!(elapsed < SLACK, "{elapsed:?}");
    }

    #[tokio::test]
    async fn oversized_request_head_is_rejected_and_a_legitimate_one_is_served() {
        let (address, _shutdown, _server) = start(ok_router(), limits(4, LONG)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        // In a header, as hyper limits the URI to 64 KiB on its own. hyper checks the limit before each read, so a head
        // can go over it by up to one read; this one is still under hyper's default limit.
        let oversized = format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nX-Padding: {}\r\n\r\n",
            "a".repeat(MAX_CONNECTION_BUFFER_BYTES.saturating_mul(3))
        );
        // The server may close before it has read everything that was sent
        let _result = stream.write_all(oversized.as_bytes()).await;
        let mut response = Vec::new();
        let _result = timeout(LONG, stream.read_to_end(&mut response)).await.unwrap();
        let response = String::from_utf8_lossy(&response);
        assert!(
            response.is_empty() || response.starts_with("HTTP/1.1 431"),
            "{response}"
        );

        let mut stream = TcpStream::connect(address).await.unwrap();
        send(
            &mut stream,
            &format!("GET /?q={} HTTP/1.1\r\nHost: localhost\r\n\r\n", "a".repeat(40 * 1024)),
        )
        .await;
        read_ok(&mut stream).await;
    }

    #[tokio::test]
    async fn keep_alive_and_pipelined_requests_are_served() {
        let (address, _shutdown, _server) = start(ok_router(), limits(4, SHORT)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        // Two requests in one write: the second one's bytes arrive while the first is in progress
        send(&mut stream, &GET_ROOT.repeat(2)).await;
        let mut responses = Vec::new();
        timeout(LONG, async {
            let mut buf = [0u8; 1024];
            while String::from_utf8_lossy(&responses).matches("\r\n\r\nok").count() < 2 {
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0, "closed early");
                responses.extend_from_slice(buf.get(..n).unwrap());
            }
        })
        .await
        .unwrap();
        // Requests spaced further apart than the header read timeout are still served
        for _ in 0..2 {
            sleep(SHORT.saturating_mul(2)).await;
            send(&mut stream, GET_ROOT).await;
            read_ok(&mut stream).await;
        }
    }

    #[tokio::test]
    async fn connection_over_the_cap_is_served_once_one_closes() {
        let (address, _shutdown, _server) = start(ok_router(), limits(2, LONG)).await;
        let first = TcpStream::connect(address).await.unwrap();
        let mut second = TcpStream::connect(address).await.unwrap();
        send(&mut second, GET_ROOT).await;
        assert!(read_until(&mut second, "ok", LONG).await.is_some());

        let mut third = TcpStream::connect(address).await.unwrap();
        send(&mut third, GET_ROOT).await;
        assert!(read_until(&mut third, "ok", SHORT).await.is_none());

        drop(first);
        let response = read_until(&mut third, "ok", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }

    #[tokio::test]
    async fn shutdown_closes_connections_still_open_after_the_grace_period() {
        let (address, shutdown, server) = start(ok_router(), limits(4, LONG)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        // A request that never gets its response keeps the connection open through the graceful shutdown
        send(&mut stream, "GET /never HTTP/1.1\r\nHost: localhost\r\n\r\n").await;
        sleep(Duration::from_millis(50)).await;
        let start = Instant::now();
        shutdown.trigger();
        timeout(SLACK, server).await.unwrap().unwrap();
        assert!(start.elapsed() >= SHORT.saturating_sub(Duration::from_millis(50)));
        // The connection is gone once the server has returned
        let mut rest = Vec::new();
        let closed = timeout(SLACK, stream.read_to_end(&mut rest)).await;
        assert!(closed.is_ok(), "the connection is still open");
        // The listener is gone
        assert!(TcpStream::connect(address).await.is_err());
    }

    #[tokio::test]
    async fn client_that_stops_reading_is_closed_and_frees_its_slot() {
        let limits = ConnectionLimits {
            write_stall_timeout: SHORT,
            ..limits(1, LONG)
        };
        let (address, _shutdown, _server) = start(ok_router(), limits).await;
        let start = Instant::now();
        let mut stalled = TcpStream::connect(address).await.unwrap();
        send(&mut stalled, "GET /big HTTP/1.1\r\nHost: localhost\r\n\r\n").await;

        // The only slot is taken until the stalled connection is closed
        let mut next = TcpStream::connect(address).await.unwrap();
        send(&mut next, GET_ROOT).await;
        let response = read_until(&mut next, "ok", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(start.elapsed() >= SHORT.saturating_sub(Duration::from_millis(50)));
        let mut rest = Vec::new();
        let _result = timeout(LONG, stalled.read_to_end(&mut rest)).await.unwrap();
        assert!(rest.len() < 64 * 1024 * 1024, "the response was cut short");
    }

    #[tokio::test]
    async fn pipelined_requests_from_a_client_that_stops_reading_are_closed() {
        let limits = ConnectionLimits {
            write_stall_timeout: SHORT,
            ..limits(1, SHORT)
        };
        let (address, _shutdown, _server) = start(ok_router(), limits).await;
        let mut stalled = TcpStream::connect(address).await.unwrap();
        // Each request is answered while the client sends more, until the responses fill the socket buffers
        let pipelined = GET_ROOT.repeat(4096);
        let writer = tokio::spawn(async move {
            for _ in 0..64 {
                if stalled.write_all(pipelined.as_bytes()).await.is_err() {
                    break;
                }
            }
            stalled
        });

        let mut next = TcpStream::connect(address).await.unwrap();
        send(&mut next, GET_ROOT).await;
        let response = read_until(&mut next, "ok", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        drop(timeout(LONG, writer).await);
    }

    pub(crate) fn query_service(
        mempool: MempoolHandle,
    ) -> Arc<tari_core::base_node::rpc::query_service::Service<TempDatabase>> {
        let db = AsyncBlockchainDb::from(create_new_blockchain_with_network(Network::LocalNet));
        let (state_tx, _state_rx) = broadcast::channel(10);
        let (_status_tx, status_rx) = watch::channel(StatusInfo::new());
        let state_machine = StateMachineHandle::new(state_tx, status_rx, Shutdown::new().to_signal());
        Arc::new(tari_core::base_node::rpc::query_service::Service::new(
            db,
            state_machine,
            mempool,
        ))
    }

    /// A mempool that does not answer within the test: the mock serves one request at a time, and is kept busy
    async fn stuck_mempool() -> MempoolHandle {
        let (mempool, state) = create_mempool_service_mock();
        state.set_submit_transaction_delay(LONG.saturating_mul(10)).await;
        let mut busy = mempool.clone();
        tokio::spawn(async move {
            busy.submit_transaction(Transaction::new(
                vec![],
                vec![],
                vec![],
                Default::default(),
                Default::default(),
            ))
            .await
        });
        mempool
    }

    fn wallet_router(get_request_timeout: Duration, mempool: MempoolHandle) -> Router {
        routes::<TempDatabase>(get_request_timeout)
            .layer(Extension(query_service(mempool.clone())))
            .layer(Extension(mempool))
            .layer(Extension(Arc::new(handler::json_rpc::JsonRpcLimits::default())))
    }

    #[tokio::test]
    async fn connect_info_reaches_json_rpc() {
        let mempool = stuck_mempool().await;
        let (address, _shutdown, _server) = start(wallet_router(LONG, mempool), limits(4, LONG)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        // The handler extracts the peer address before it checks the content type, so a 415 shows it got one
        send(
            &mut stream,
            "POST /json_rpc HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        )
        .await;
        let response = read_until(&mut stream, "\r\n\r\n", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 415"), "{response}");
    }

    #[tokio::test]
    async fn get_route_that_never_finishes_gets_a_503() {
        let mempool = stuck_mempool().await;
        let (address, _shutdown, _server) = start(wallet_router(SHORT, mempool), limits(4, LONG)).await;
        let mut stream = TcpStream::connect(address).await.unwrap();
        let start = Instant::now();
        send(
            &mut stream,
            "GET /get_mempool_fee_per_gram_stats?count=1 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        let response = read_until(&mut stream, "\r\n\r\n", LONG).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 503"), "{response}");
        assert!(start.elapsed() >= SHORT.saturating_sub(Duration::from_millis(50)));
    }
}
