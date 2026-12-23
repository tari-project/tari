//  Copyright 2022. The Tari Project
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
    collections::{HashMap, VecDeque},
    fmt,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use log::*;
use tari_common_types::grpc_authentication::{GrpcAuthentication, GrpcCredential};
use tonic::{Request, Status, codegen::http::header::AUTHORIZATION, service::Interceptor};

use crate::authentication::{BasicAuthCredentials, BasicAuthError, basic_auth::MAX_USERNAME_LEN};

const LOG_TARGET: &str = "applications::minotari_app_grpc::authentication";

pub const MAX_TRACKED_PEERS: usize = 1024;
pub const MAX_FAILURES_BEFORE_BACKOFF: u32 = 5;
pub const FAILURE_WINDOW: Duration = Duration::from_secs(60);
pub const INITIAL_BACKOFF: Duration = Duration::from_millis(50);
pub const MAX_BACKOFF: Duration = Duration::from_secs(60);
const AUTH_FAILURE_WARN_INTERVAL: Duration = Duration::from_secs(60);

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
    }
}

#[derive(Debug, Default)]
struct WarnLimiter {
    state: Mutex<(Option<Instant>, u64)>,
}

impl WarnLimiter {
    fn should_warn(&self, now: Instant) -> Option<u64> {
        let mut state = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let (last_warning, num_suppressed) = &mut *state;
        let may_warn =
            last_warning.is_none_or(|last| now.saturating_duration_since(last) >= AUTH_FAILURE_WARN_INTERVAL);
        if may_warn {
            *last_warning = Some(now);
            let suppressed = *num_suppressed;
            *num_suppressed = 0;
            Some(suppressed)
        } else {
            *num_suppressed = num_suppressed.saturating_add(1);
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FailedUsernameScope {
    /// No failed attempts recorded in the active failure window.
    None,
    /// Every failed attempt in the active window targeted this single bounded username.
    Single(String),
    /// Failed attempts missed/malformed the header, exceeded `MAX_USERNAME_LEN`, or targeted multiple usernames.
    AmbiguousOrMultiple,
}

#[derive(Debug, Clone)]
struct PeerFailureState {
    consecutive_failures: u32,
    last_failure_at: Instant,
    blocked_until: Option<Instant>,
    failed_username_scope: FailedUsernameScope,
}

/// Bounded tracker for per-source-IP failed authentication backoff using a `HashMap` + recency queue.
#[derive(Debug, Default)]
struct AuthBackoffTracker {
    states: HashMap<IpAddr, PeerFailureState>,
    order: VecDeque<IpAddr>,
}

impl AuthBackoffTracker {
    fn is_blocked(&mut self, ip: IpAddr, now: Instant) -> bool {
        let Some(state) = self.states.get_mut(&ip) else {
            return false;
        };
        if let Some(until) = state.blocked_until {
            if now < until {
                return true;
            }
            state.blocked_until = None;
        }
        if now.saturating_duration_since(state.last_failure_at) > FAILURE_WINDOW {
            state.consecutive_failures = 0;
            state.failed_username_scope = FailedUsernameScope::None;
        }
        false
    }

    fn record_failure(&mut self, ip: IpAddr, attempted_username: Option<String>, now: Instant) {
        let mut state = if let Some(existing) = self.states.remove(&ip) {
            self.order.retain(|addr| *addr != ip);
            existing
        } else {
            while self.states.len() >= MAX_TRACKED_PEERS {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.states.remove(&oldest);
            }
            PeerFailureState {
                consecutive_failures: 0,
                last_failure_at: now,
                blocked_until: None,
                failed_username_scope: FailedUsernameScope::None,
            }
        };

        if now.saturating_duration_since(state.last_failure_at) > FAILURE_WINDOW {
            state.consecutive_failures = 0;
            state.failed_username_scope = FailedUsernameScope::None;
        }
        state.failed_username_scope = match (state.failed_username_scope, attempted_username) {
            (_, None) | (FailedUsernameScope::AmbiguousOrMultiple, _) => FailedUsernameScope::AmbiguousOrMultiple,
            (FailedUsernameScope::None, Some(user)) => FailedUsernameScope::Single(user),
            (FailedUsernameScope::Single(existing), Some(user)) if existing == user => {
                FailedUsernameScope::Single(existing)
            },
            (FailedUsernameScope::Single(_), Some(_)) => FailedUsernameScope::AmbiguousOrMultiple,
        };
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        state.last_failure_at = now;

        if state.consecutive_failures >= MAX_FAILURES_BEFORE_BACKOFF {
            let exponent = state
                .consecutive_failures
                .saturating_sub(MAX_FAILURES_BEFORE_BACKOFF)
                .min(10);
            let factor = 1u32 << exponent;
            let delay = INITIAL_BACKOFF.saturating_mul(factor).min(MAX_BACKOFF);
            state.blocked_until = now.checked_add(delay);
        }

        self.order.push_back(ip);
        self.states.insert(ip, state);
    }

    /// Clears failure state on a valid login only when doing so cannot assist guessing a different credential:
    /// either only one credential is configured on the server, or every failure in the active window from this IP
    /// was for the same username that just authenticated.
    fn record_success(&mut self, ip: IpAddr, authenticated_username: &str, single_credential_configured: bool) {
        let should_clear = self.states.get(&ip).is_some_and(|state| {
            single_credential_configured ||
                matches!(
                    &state.failed_username_scope,
                    FailedUsernameScope::Single(failed_user) if failed_user == authenticated_username
                )
        });
        if should_clear {
            self.states.remove(&ip);
            self.order.retain(|addr| *addr != ip);
        }
    }
}

struct AuthFailure {
    attempted_username: Option<String>,
    reason: String,
}

fn verify_request_header(req: &Request<()>, valid_credentials: &[BasicAuthCredentials]) -> Result<String, AuthFailure> {
    let Some(t) = req.metadata().get(AUTHORIZATION.as_str()) else {
        return Err(AuthFailure {
            attempted_username: None,
            reason: "Missing authorization header".to_string(),
        });
    };
    let header = t.to_str().map_err(|e| AuthFailure {
        attempted_username: None,
        reason: e.to_string(),
    })?;
    let (header_username, header_password) = BasicAuthCredentials::parse_header(header).map_err(|e| AuthFailure {
        attempted_username: None,
        reason: e.to_string(),
    })?;
    BasicAuthCredentials::constant_time_validate_multi(valid_credentials, &header_username, &header_password).map_err(
        |e| AuthFailure {
            attempted_username: (header_username.len() <= MAX_USERNAME_LEN).then_some(header_username),
            reason: e.to_string(),
        },
    )
}

/// Authenticated user identity attached to request extensions on successful gRPC authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedUser(pub String);

#[derive(Debug)]
pub struct ServerAuthenticationInterceptor {
    credentials: Arc<[BasicAuthCredentials]>,
    reject_all: bool,
    backoff: Arc<Mutex<AuthBackoffTracker>>,
    warn_limiter: Arc<WarnLimiter>,
}

impl ServerAuthenticationInterceptor {
    pub fn new(auth: GrpcAuthentication) -> Option<Self> {
        Self::from_credentials(auth.to_credentials())
    }

    pub fn from_credentials(credentials: Vec<GrpcCredential>) -> Option<Self> {
        if credentials.is_empty() {
            return Some(Self {
                credentials: Arc::new([]),
                reject_all: false,
                backoff: Arc::default(),
                warn_limiter: Arc::default(),
            });
        }

        let mut parsed_creds = Vec::with_capacity(credentials.len());
        let mut reject_all = false;

        for cred in credentials {
            match BasicAuthCredentials::new(cred.username.clone(), cred.password.clone()) {
                Ok(c) => parsed_creds.push(c),
                Err(BasicAuthError::InvalidUsername)
                    if cred.username.contains(':') &&
                        cred.username.len() <= MAX_USERNAME_LEN &&
                        std::str::from_utf8(cred.password.reveal()).is_ok() =>
                {
                    if !reject_all {
                        error!(
                            target: LOG_TARGET,
                            "gRPC username must not contain ':'; all gRPC requests will be rejected"
                        );
                    }
                    reject_all = true;
                },
                Err(_) => return None,
            }
        }

        Some(Self {
            credentials: Arc::from(parsed_creds),
            reject_all,
            backoff: Arc::default(),
            warn_limiter: Arc::default(),
        })
    }

    #[allow(clippy::result_large_err)]
    fn handle_basic_auth(&self, req: Request<()>) -> Result<Request<()>, Status> {
        self.handle_basic_auth_at(req, Instant::now())
    }

    #[allow(clippy::result_large_err)]
    fn handle_basic_auth_at(&self, mut req: Request<()>, now: Instant) -> Result<Request<()>, Status> {
        let peer_addr = req.remote_addr();
        let tracked_ip = peer_addr.map(|addr| addr.ip()).filter(|ip| !is_loopback_ip(*ip));

        if let Some(ip) = tracked_ip {
            let mut tracker = match self.backoff.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if tracker.is_blocked(ip, now) {
                return Err(self.unauthenticated_at(
                    peer_addr,
                    "Too many failed authentication attempts; backing off",
                    now,
                ));
            }
        }

        match verify_request_header(&req, &self.credentials) {
            Ok(matched_username) => {
                if let Some(ip) = tracked_ip {
                    let mut tracker = match self.backoff.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    tracker.record_success(ip, &matched_username, self.credentials.len() <= 1);
                }
                let peer = peer_addr
                    .map(|addr| addr.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                debug!(
                    target: LOG_TARGET,
                    "GRPC request authenticated for user '{matched_username}' from peer {peer}"
                );
                req.extensions_mut().insert(AuthenticatedUser(matched_username));
                Ok(req)
            },
            Err(failure) => {
                if let Some(ip) = tracked_ip {
                    let mut tracker = match self.backoff.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    tracker.record_failure(ip, failure.attempted_username, now);
                }
                Err(self.unauthenticated_at(peer_addr, failure.reason, now))
            },
        }
    }

    /// Standard unauthenticated response with rate-limited warning
    fn unauthenticated_at<E: fmt::Display>(&self, peer_addr: Option<SocketAddr>, err: E, now: Instant) -> Status {
        if let Some(suppressed) = self.warn_limiter.should_warn(now) {
            let peer = peer_addr
                .map(|addr| addr.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            if suppressed == 0 {
                warn!(
                    target: LOG_TARGET,
                    "GRPC authentication failed for peer {peer}: {err}"
                );
            } else {
                warn!(
                    target: LOG_TARGET,
                    "GRPC authentication failed for peer {peer}: {err} ({suppressed} similar warnings suppressed)"
                );
            }
        }
        Status::unauthenticated("Auth failed")
    }

    #[cfg(test)]
    fn tracked_peer_count(&self) -> usize {
        self.backoff.lock().unwrap_or_else(|e| e.into_inner()).states.len()
    }
}

impl Interceptor for ServerAuthenticationInterceptor {
    fn call(&mut self, request: Request<()>) -> Result<Request<()>, Status> {
        if self.reject_all {
            let now = Instant::now();
            let peer_addr = request.remote_addr();
            if let Some(ip) = peer_addr.map(|addr| addr.ip()).filter(|ip| !is_loopback_ip(*ip)) {
                let mut tracker = match self.backoff.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                tracker.record_failure(ip, None, now);
            }
            return Err(self.unauthenticated_at(
                peer_addr,
                "gRPC username must not contain ':'; all gRPC requests will be rejected",
                now,
            ));
        }
        if self.credentials.is_empty() {
            Ok(request)
        } else {
            self.handle_basic_auth(request)
        }
    }
}

impl Clone for ServerAuthenticationInterceptor {
    fn clone(&self) -> Self {
        Self {
            credentials: self.credentials.clone(),
            reject_all: self.reject_all,
            backoff: self.backoff.clone(),
            warn_limiter: self.warn_limiter.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, net::Ipv4Addr, sync::OnceLock};

    use tari_utilities::SafePassword;
    use tonic::{metadata::MetadataValue, transport::server::TcpConnectInfo};

    use super::*;
    use crate::authentication::basic_auth::MAX_ECHOED_SCHEME_LEN;

    thread_local! {
        static CAPTURE_THREAD: Cell<bool> = const { Cell::new(false) };
    }

    struct CapturedLogger {
        lines: Mutex<Vec<String>>,
    }

    impl log::Log for CapturedLogger {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Warn && metadata.target() == LOG_TARGET
        }

        fn log(&self, record: &log::Record) {
            if self.enabled(record.metadata()) && CAPTURE_THREAD.with(Cell::get) {
                self.lines
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(record.args().to_string());
            }
        }

        fn flush(&self) {}
    }

    static TEST_LOGGER: OnceLock<CapturedLogger> = OnceLock::new();
    static LOGGER_LOCK: Mutex<()> = Mutex::new(());

    fn captured_logger() -> &'static CapturedLogger {
        let logger = TEST_LOGGER.get_or_init(|| CapturedLogger {
            lines: Mutex::new(Vec::new()),
        });
        let _ = log::set_logger(logger);
        log::set_max_level(log::LevelFilter::Warn);
        logger
    }

    fn request_with_auth_and_addr(username: &str, password: &[u8], addr: SocketAddr) -> Request<()> {
        let mut req = Request::new(());
        req.extensions_mut().insert(TcpConnectInfo {
            local_addr: None,
            remote_addr: Some(addr),
        });
        let header = BasicAuthCredentials::generate_header(username, password).unwrap();
        req.metadata_mut().insert(AUTHORIZATION.as_str(), header);
        req
    }

    #[test]
    fn failed_auth_completes_in_microseconds() {
        let mut interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from("correct-horse-battery-staple"),
        })
        .unwrap();

        let header = BasicAuthCredentials::generate_header("admin", b"wrong-password").unwrap();
        let iterations = 1_000u32;
        let start = Instant::now();
        for _ in 0..iterations {
            let mut req = Request::new(());
            req.metadata_mut().insert(AUTHORIZATION.as_str(), header.clone());
            assert!(interceptor.call(req).is_err());
        }
        let elapsed = start.elapsed();
        let avg_micros = elapsed.as_micros().checked_div(u128::from(iterations)).unwrap_or(0);
        assert!(
            avg_micros < 500,
            "expected microsecond-scale verification, got {avg_micros} us per attempt"
        );
    }

    #[test]
    fn consecutive_failures_from_one_address_trigger_backoff_and_expire() {
        let interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from("secret"),
        })
        .unwrap();
        let addr: SocketAddr = "198.51.100.7:43210".parse().unwrap();
        let t0 = Instant::now();

        for _ in 0..MAX_FAILURES_BEFORE_BACKOFF {
            let req = request_with_auth_and_addr("admin", b"wrong", addr);
            let err = interceptor.handle_basic_auth_at(req, t0).unwrap_err();
            assert_eq!(err.code(), tonic::Code::Unauthenticated);
        }

        // Within the backoff window, even a request carrying valid credentials is rejected without comparison.
        let valid_during_backoff = request_with_auth_and_addr("admin", b"secret", addr);
        let during_backoff = t0.checked_add(Duration::from_millis(25)).unwrap();
        let err = interceptor
            .handle_basic_auth_at(valid_during_backoff, during_backoff)
            .unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated);

        // Once the backoff window expires, the valid request is accepted again.
        let valid_after_expiry = request_with_auth_and_addr("admin", b"secret", addr);
        let after_expiry = t0
            .checked_add(INITIAL_BACKOFF)
            .and_then(|t| t.checked_add(Duration::from_millis(1)))
            .unwrap();
        assert!(
            interceptor
                .handle_basic_auth_at(valid_after_expiry, after_expiry)
                .is_ok()
        );
    }

    #[test]
    fn loopback_clients_are_exempt_from_backoff_when_sibling_client_fails() {
        let interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from("secret"),
        })
        .unwrap();
        let t0 = Instant::now();

        let loopback_addrs: [SocketAddr; 3] = [
            "127.0.0.1:41000".parse().unwrap(),
            "[::1]:41001".parse().unwrap(),
            "[::ffff:127.0.0.1]:41002".parse().unwrap(),
        ];

        for addr in loopback_addrs {
            // Misconfigured local client fails repeatedly well beyond MAX_FAILURES_BEFORE_BACKOFF.
            for _ in 0..MAX_FAILURES_BEFORE_BACKOFF.saturating_mul(3) {
                let bad_req = request_with_auth_and_addr("admin", b"stale-password", addr);
                let err = interceptor.handle_basic_auth_at(bad_req, t0).unwrap_err();
                assert_eq!(err.code(), tonic::Code::Unauthenticated);
            }

            // Correctly configured local client on the same loopback IP still authenticates immediately.
            let good_req = request_with_auth_and_addr("admin", b"secret", addr);
            assert!(interceptor.handle_basic_auth_at(good_req, t0).is_ok());
        }

        assert_eq!(interceptor.tracked_peer_count(), 0);
    }

    #[test]
    fn backoff_map_is_bounded_under_many_distinct_addresses() {
        let mut interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from("secret"),
        })
        .unwrap();

        let total = MAX_TRACKED_PEERS.saturating_mul(2).saturating_add(50);
        for i in 0..total {
            let ip = Ipv4Addr::from(u32::try_from(i.saturating_add(1)).unwrap());
            let addr = SocketAddr::new(IpAddr::V4(ip), 10_000);
            let req = request_with_auth_and_addr("admin", b"wrong", addr);
            assert!(interceptor.call(req).is_err());
        }

        assert_eq!(interceptor.tracked_peer_count(), MAX_TRACKED_PEERS);
    }

    #[test]
    fn failure_log_line_contains_peer_address_and_is_rate_limited() {
        let _guard = LOGGER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let logger = captured_logger();
        logger.lines.lock().unwrap_or_else(|e| e.into_inner()).clear();
        CAPTURE_THREAD.with(|c| c.set(true));

        let mut interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from("secret"),
        })
        .unwrap();

        let addr: SocketAddr = "203.0.113.42:55555".parse().unwrap();
        for _ in 0..20 {
            let req = request_with_auth_and_addr("admin", b"wrong", addr);
            assert!(interceptor.call(req).is_err());
        }

        CAPTURE_THREAD.with(|c| c.set(false));
        let lines = logger.lines.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let [line] = lines.as_slice() else {
            panic!("expected 1 rate-limited log line, got {}", lines.len());
        };
        assert!(
            line.contains("203.0.113.42:55555"),
            "expected peer address in log line, got: {line}"
        );
    }

    #[test]
    fn truncates_overlong_scheme_and_throttles_auth_failure_warnings() {
        let _guard = LOGGER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let logger = captured_logger();
        logger.lines.lock().unwrap_or_else(|e| e.into_inner()).clear();
        CAPTURE_THREAD.with(|c| c.set(true));

        let mut interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from("secret"),
        })
        .unwrap();

        let token = "A".repeat(8 * 1024);
        let header_val = MetadataValue::try_from(format!("{token} x")).unwrap();

        for _ in 0..1000 {
            let mut req = Request::new(());
            req.metadata_mut().insert(AUTHORIZATION.as_str(), header_val.clone());
            let err = interceptor.call(req).unwrap_err();
            assert_eq!(err.code(), tonic::Code::Unauthenticated);
        }

        CAPTURE_THREAD.with(|c| c.set(false));
        let lines = logger.lines.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let [line] = lines.as_slice() else {
            panic!("expected 1 log line, got {}", lines.len());
        };
        let echoed_expected = "A".repeat(MAX_ECHOED_SCHEME_LEN);
        let echoed_too_long = "A".repeat(MAX_ECHOED_SCHEME_LEN + 1);
        assert!(line.contains(&echoed_expected));
        assert!(!line.contains(&echoed_too_long));
    }

    #[test]
    fn username_containing_colon_keeps_starting_logs_error_and_rejects_requests() {
        let _guard = LOGGER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let logger = captured_logger();
        logger.lines.lock().unwrap_or_else(|e| e.into_inner()).clear();
        CAPTURE_THREAD.with(|c| c.set(true));

        let mut interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "bad:user".to_string(),
            password: SafePassword::from("secret"),
        })
        .expect("server interceptor should still construct when username contains ':'");

        let startup_lines = logger.lines.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(
            startup_lines
                .iter()
                .any(|l| l.contains("gRPC username must not contain ':'; all gRPC requests will be rejected")),
            "expected startup error log, got: {startup_lines:?}"
        );

        let req = request_with_auth_and_addr("bad:user", b"secret", "127.0.0.1:45000".parse().unwrap());
        let err = interceptor.call(req).unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated);

        CAPTURE_THREAD.with(|c| c.set(false));
    }

    #[test]
    fn server_interceptor_accepts_multiple_credentials_and_inserts_authenticated_user() {
        let creds = vec![
            GrpcCredential::new("miner", "miner_pass"),
            GrpcCredential::new("monitor", "monitor_pass"),
        ];
        let mut interceptor = ServerAuthenticationInterceptor::from_credentials(creds).unwrap();

        let header_miner = BasicAuthCredentials::generate_header("miner", b"miner_pass").unwrap();
        let mut req_miner = Request::new(());
        req_miner.metadata_mut().insert(AUTHORIZATION.as_str(), header_miner);

        let validated_req = interceptor.call(req_miner).unwrap();
        assert_eq!(
            validated_req.extensions().get::<AuthenticatedUser>(),
            Some(&AuthenticatedUser("miner".to_string()))
        );
        assert!(validated_req.extensions().get::<String>().is_none());

        let header_monitor = BasicAuthCredentials::generate_header("monitor", b"monitor_pass").unwrap();
        let mut req_monitor = Request::new(());
        req_monitor
            .metadata_mut()
            .insert(AUTHORIZATION.as_str(), header_monitor);

        let validated_req2 = interceptor.call(req_monitor).unwrap();
        assert_eq!(
            validated_req2.extensions().get::<AuthenticatedUser>(),
            Some(&AuthenticatedUser("monitor".to_string()))
        );

        let header_wrong = BasicAuthCredentials::generate_header("miner", b"wrong").unwrap();
        let mut req_wrong = Request::new(());
        req_wrong.metadata_mut().insert(AUTHORIZATION.as_str(), header_wrong);

        let err = interceptor.call(req_wrong).unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated);
    }

    #[test]
    fn server_interceptor_allows_legacy_empty_password_or_username() {
        let mut empty_pw_interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from(""),
        })
        .expect("legacy GrpcAuthentication with an empty password must still construct");

        let ok_header = BasicAuthCredentials::generate_header("admin", b"").unwrap();
        let mut ok_req = Request::new(());
        ok_req.metadata_mut().insert(AUTHORIZATION.as_str(), ok_header);
        let validated = empty_pw_interceptor.call(ok_req).unwrap();
        assert_eq!(
            validated.extensions().get::<AuthenticatedUser>(),
            Some(&AuthenticatedUser("admin".to_string()))
        );

        let wrong_header = BasicAuthCredentials::generate_header("admin", b"nonempty").unwrap();
        let mut wrong_req = Request::new(());
        wrong_req.metadata_mut().insert(AUTHORIZATION.as_str(), wrong_header);
        assert_eq!(
            empty_pw_interceptor.call(wrong_req).unwrap_err().code(),
            tonic::Code::Unauthenticated
        );

        let mut empty_user_interceptor =
            ServerAuthenticationInterceptor::from_credentials(vec![GrpcCredential::new("", "secret")])
                .expect("legacy entry with an empty username must still construct");
        let empty_user_header = BasicAuthCredentials::generate_header("", b"secret").unwrap();
        let mut empty_user_req = Request::new(());
        empty_user_req
            .metadata_mut()
            .insert(AUTHORIZATION.as_str(), empty_user_header);
        assert!(empty_user_interceptor.call(empty_user_req).is_ok());
    }

    #[test]
    fn server_interceptor_none_passes_through() {
        let mut interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::None).unwrap();
        let req = Request::new(());
        assert!(interceptor.call(req).is_ok());
    }

    #[test]
    fn valid_credential_does_not_reset_backoff_for_guessing_another_credential() {
        let interceptor = ServerAuthenticationInterceptor::from_credentials(vec![
            GrpcCredential::new("alice", "alice_pass"),
            GrpcCredential::new("bob", "bob_pass"),
        ])
        .unwrap();
        let addr: SocketAddr = "198.51.100.88:43210".parse().unwrap();
        let t0 = Instant::now();

        for _ in 0..MAX_FAILURES_BEFORE_BACKOFF {
            let ok_req = request_with_auth_and_addr("alice", b"alice_pass", addr);
            assert!(interceptor.handle_basic_auth_at(ok_req, t0).is_ok());

            let bad_req = request_with_auth_and_addr("bob", b"wrong_guess", addr);
            let err = interceptor.handle_basic_auth_at(bad_req, t0).unwrap_err();
            assert_eq!(err.code(), tonic::Code::Unauthenticated);
        }

        let during_backoff = t0.checked_add(Duration::from_millis(25)).unwrap();
        let blocked_req = request_with_auth_and_addr("alice", b"alice_pass", addr);
        let err = interceptor
            .handle_basic_auth_at(blocked_req, during_backoff)
            .unwrap_err();
        assert_eq!(err.code(), tonic::Code::Unauthenticated);
    }

    #[test]
    fn single_credential_alternating_good_and_bad_logins_never_blocks_good_client() {
        let interceptor = ServerAuthenticationInterceptor::new(GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from("secret"),
        })
        .unwrap();
        let addr: SocketAddr = "198.51.100.99:43210".parse().unwrap();
        let t0 = Instant::now();

        for round in 0..MAX_FAILURES_BEFORE_BACKOFF.saturating_mul(4) {
            let bad_user = if round & 1 == 0 { "admin" } else { "stale_worker" };
            let bad_req = request_with_auth_and_addr(bad_user, b"stale_password", addr);
            let err = interceptor.handle_basic_auth_at(bad_req, t0).unwrap_err();
            assert_eq!(err.code(), tonic::Code::Unauthenticated);

            let good_req = request_with_auth_and_addr("admin", b"secret", addr);
            assert!(
                interceptor.handle_basic_auth_at(good_req, t0).is_ok(),
                "single-credential valid login behind shared IP must not be blocked on round {round}"
            );
        }

        assert_eq!(interceptor.tracked_peer_count(), 0);
    }

    #[test]
    fn multi_credential_same_username_recovery_clears_until_another_username_fails() {
        let interceptor = ServerAuthenticationInterceptor::from_credentials(vec![
            GrpcCredential::new("alice", "alice_pass"),
            GrpcCredential::new("bob", "bob_pass"),
        ])
        .unwrap();
        let addr: SocketAddr = "198.51.100.100:43210".parse().unwrap();
        let t0 = Instant::now();

        // A stale sibling client for `alice` alternating with a healthy `alice` client clears the counter.
        for _ in 0..MAX_FAILURES_BEFORE_BACKOFF.saturating_mul(3) {
            let bad_alice = request_with_auth_and_addr("alice", b"old_alice_pass", addr);
            assert!(interceptor.handle_basic_auth_at(bad_alice, t0).is_err());

            let good_alice = request_with_auth_and_addr("alice", b"alice_pass", addr);
            assert!(interceptor.handle_basic_auth_at(good_alice, t0).is_ok());
        }

        // Once failures in the window span both `alice` and `bob`, a valid `alice` login no longer clears backoff.
        let bad_alice = request_with_auth_and_addr("alice", b"old_alice_pass", addr);
        assert!(interceptor.handle_basic_auth_at(bad_alice, t0).is_err());
        for attempt in 1..MAX_FAILURES_BEFORE_BACKOFF {
            let bad_bob = request_with_auth_and_addr("bob", b"wrong_bob_pass", addr);
            assert!(interceptor.handle_basic_auth_at(bad_bob, t0).is_err());
            if attempt.saturating_add(1) < MAX_FAILURES_BEFORE_BACKOFF {
                let good_alice = request_with_auth_and_addr("alice", b"alice_pass", addr);
                assert!(interceptor.handle_basic_auth_at(good_alice, t0).is_ok());
            }
        }

        let during_backoff = t0.checked_add(Duration::from_millis(25)).unwrap();
        let blocked_alice = request_with_auth_and_addr("alice", b"alice_pass", addr);
        assert_eq!(
            interceptor
                .handle_basic_auth_at(blocked_alice, during_backoff)
                .unwrap_err()
                .code(),
            tonic::Code::Unauthenticated
        );
    }
}
