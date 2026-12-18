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

use std::{
    fs,
    io,
    net::SocketAddr,
    path::{Component, Path, PathBuf, Prefix},
    sync::Arc,
    time::Duration,
};

use futures::{StreamExt, future, future::Either};
use log::*;
use tari_shutdown::ShutdownSignal;
use thiserror::Error;
use tokio::{sync::broadcast, time};
use tokio_stream::wrappers::BroadcastStream;

use crate::{
    multiaddr::Multiaddr,
    socks,
    tor::{
        Authentication,
        HiddenService,
        HsFlags,
        PortMapping,
        TorClientError,
        TorControlPortClient,
        TorIdentity,
        control_client::{
            TorControlEvent,
            commands::{AddOnionFlag, AddOnionResponse},
            read_cookie_file,
        },
        hidden_service::TorProxyOpts,
    },
    transports::{SocksConfig, SocksTransport},
    utils::multiaddr::{multiaddr_to_socketaddr, socketaddr_to_multiaddr},
};

const LOG_TARGET: &str = "comms::tor::hidden_service_controller";
const DEFAULT_RECONNECT_RETRY_INTERVAL: Duration = Duration::from_secs(5);
const MAX_RECONNECT_RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// The only cookie file names `Authentication::Auto` will read when the server names one in PROTOCOLINFO: Tor's default
/// and the one used by Debian/Ubuntu packaged Tor.
const TOR_COOKIE_FILE_NAMES: [&str; 2] = ["control_auth_cookie", "control.authcookie"];

#[derive(Debug, Error)]
pub enum HiddenServiceControllerError {
    #[error("Tor client is not connected")]
    NotConnected,
    #[error("Failed to parse SOCKS address returned by control port")]
    FailedToParseSocksAddress,
    #[error("TorClientError: {0}")]
    TorClientError(#[from] TorClientError),
    #[error(
        "Unable to connect to the Tor control port. Make sure tor is running and 'ControlPort 9051' is in your torrc."
    )]
    TorControlPortOffline,
    #[error("The given tor service id is not a valid detached service id")]
    InvalidDetachedServiceId,
    #[error("The shutdown signal interrupted the HiddenServiceController")]
    ShutdownSignalInterrupt,
    #[error("Tor is configured to use a hashed password for control port auth. Please add the.")]
    HashedPasswordAuthAutoNotSupported,
    #[error("Tor is configured with an unsupported authentication method '{0}'.")]
    UnrecognizedAuthenticationMethod(String),
    #[error("Failed to load tor cookie file: {0}")]
    FailedToLoadCookieFile(io::Error),
    #[error(
        "The Tor identity's service id {expected:?} does not match its private key (Tor reports {actual:?}); deleting \
         the Tor identity file creates a new onion address"
    )]
    ServiceIdMismatch { expected: String, actual: String },
    #[error(
        "Tor named the cookie file '{}', which 'auto' does not trust: it must be an absolute, non-symlink \
         'control_auth_cookie' or 'control.authcookie' file in a directory that only its owner can write; configure \
         'cookie=@<path>' explicitly if this is intended",
        .0.display()
    )]
    UntrustedCookieFile(PathBuf),
}

pub struct HiddenServiceController {
    client: Option<TorControlPortClient>,
    control_server_addr: Multiaddr,
    control_server_auth: Authentication,
    proxied_port_mapping: PortMapping,
    socks_address_override: Option<Multiaddr>,
    socks_auth: socks::Authentication,
    pub identity: Option<TorIdentity>,
    hs_flags: HsFlags,
    is_authenticated: bool,
    proxy_opts: TorProxyOpts,
    reconnect_retry_interval: Duration,
    auth_rejection_warned: bool,
    /// The cookie file path came from PROTOCOLINFO (`Auto`), so it gets the [check_server_named_cookie_path] checks.
    cookie_named_by_server: bool,
    shutdown_signal: ShutdownSignal,
}

impl HiddenServiceController {
    pub(super) fn new(
        control_server_addr: Multiaddr,
        control_server_auth: Authentication,
        proxied_port_mapping: PortMapping,
        socks_address_override: Option<Multiaddr>,
        socks_auth: socks::Authentication,
        identity: Option<TorIdentity>,
        hs_flags: HsFlags,
        proxy_opts: TorProxyOpts,
        shutdown_signal: ShutdownSignal,
    ) -> Self {
        Self {
            client: None,
            control_server_addr,
            control_server_auth,
            socks_address_override,
            proxied_port_mapping,
            socks_auth,
            hs_flags,
            identity,
            is_authenticated: false,
            proxy_opts,
            reconnect_retry_interval: DEFAULT_RECONNECT_RETRY_INTERVAL,
            auth_rejection_warned: false,
            cookie_named_by_server: false,
            shutdown_signal,
        }
    }

    #[cfg(test)]
    fn set_reconnect_retry_interval(&mut self, interval: Duration) {
        self.reconnect_retry_interval = interval;
    }

    /// The address to which all tor traffic is proxied. A TCP socket should be bound to this address to receive traffic
    /// for this hidden service.
    pub fn proxied_address(&self) -> Multiaddr {
        socketaddr_to_multiaddr(self.proxied_port_mapping.proxied_address())
    }

    pub async fn initialize_transport(&mut self) -> Result<SocksTransport, HiddenServiceControllerError> {
        self.connect_and_auth().await?;

        let socks_addr = self.get_socks_address().await?;
        Ok(SocksTransport::new(SocksConfig {
            proxy_address: socks_addr,
            authentication: self.socks_auth.clone(),
            proxy_bypass_predicate: Arc::new(self.proxy_opts.to_bypass_predicate()),
        }))
    }

    /// Connects, authenticates to the Tor control port and creates a hidden service using the tor identity if provided,
    /// otherwise a new tor identity will be created. The creation of a hidden service is idempotent i.e. if the
    /// hidden service exists, the
    pub async fn create_hidden_service(mut self) -> Result<HiddenService, HiddenServiceControllerError> {
        self.connect_and_auth().await?;
        self.set_events().await?;

        let hidden_service = self.create_hidden_service_from_identity().await?;
        let mut shutdown_signal = hidden_service.shutdown_signal.clone();
        let mut event_stream = self
            .client
            .as_ref()
            .ok_or(HiddenServiceControllerError::NotConnected)?
            .get_event_stream();

        tokio::spawn({
            async move {
                loop {
                    let either = future::select(&mut shutdown_signal, event_stream.next()).await;
                    match either {
                        Either::Left(_) => {
                            debug!(
                                target: LOG_TARGET,
                                "Tor controller shut down because the shutdown signal was received"
                            );
                            break;
                        },
                        Either::Right((Some(Ok(TorControlEvent::TorControlDisconnected)), shutdown_signal)) => {
                            warn!(
                                target: LOG_TARGET,
                                "Tor control server disconnected. Attempting to reestablish connection..."
                            );
                            match self.reestablish_hidden_service(shutdown_signal).await {
                                Ok(new_event_stream) => {
                                    event_stream = new_event_stream;
                                },
                                Err(err) => {
                                    error!(
                                        target: LOG_TARGET,
                                        "Failed to reestablish connection to tor control server because '{err:?}'"
                                    );
                                    break;
                                },
                            }
                        },
                        Either::Right((Some(Ok(evt)), _)) => {
                            trace!(target: LOG_TARGET, "Tor control event: {evt:?}");
                        },
                        Either::Right((Some(Err(err)), shutdown_signal)) => {
                            warn!(target: LOG_TARGET, "Tor control event stream lagged: {err:?}");
                            if !self.client.as_ref().is_some_and(TorControlPortClient::is_connected) {
                                warn!(
                                    target: LOG_TARGET,
                                    "Tor control server disconnected while event stream lagged. Attempting to \
                                     reestablish connection..."
                                );
                                match self.reestablish_hidden_service(shutdown_signal).await {
                                    Ok(new_event_stream) => {
                                        event_stream = new_event_stream;
                                    },
                                    Err(reconn_err) => {
                                        error!(
                                            target: LOG_TARGET,
                                            "Failed to reestablish connection to tor control server because \
                                             '{reconn_err:?}'"
                                        );
                                        break;
                                    },
                                }
                            }
                        },
                        Either::Right((None, _)) => {
                            debug!(
                                target: LOG_TARGET,
                                "Tor control event stream ended. Shutting down hidden service controller."
                            );
                            break;
                        },
                    }
                }
            }
        });

        Ok(hidden_service)
    }

    pub async fn connect_and_auth(&mut self) -> Result<(), HiddenServiceControllerError> {
        if !self.client.as_ref().is_some_and(TorControlPortClient::is_connected) {
            self.client = None;
            self.is_authenticated = false;
        }
        if !self.is_authenticated {
            self.connect().await?;
            self.authenticate().await?;
        }
        Ok(())
    }

    async fn reestablish_hidden_service(
        &mut self,
        shutdown_signal: &mut ShutdownSignal,
    ) -> Result<BroadcastStream<TorControlEvent>, HiddenServiceControllerError> {
        self.client = None;
        self.is_authenticated = false;
        let mut retry_interval = self.reconnect_retry_interval;

        // Every await below is raced against the shutdown signal, which is polled first, so a tor control port that is
        // down or unresponsive never delays shutdown.
        loop {
            warn!(
                target: LOG_TARGET,
                "Attempting to reestablish control port connection at '{}'", self.control_server_addr
            );
            let (event_tx, event_rx) = broadcast::channel(20);
            let connect_fut = TorControlPortClient::connect(self.control_server_addr.clone(), event_tx);
            let result = tokio::select! {
                biased;
                _ = &mut *shutdown_signal => return Err(HiddenServiceControllerError::ShutdownSignalInterrupt),
                result = connect_fut => result,
            };
            match result {
                Ok(client) => {
                    info!(target: LOG_TARGET, "Connection to tor control port re-established");
                    self.client = Some(client);
                    self.is_authenticated = false;
                    let reinit_result = tokio::select! {
                        biased;
                        _ = &mut *shutdown_signal => return Err(HiddenServiceControllerError::ShutdownSignalInterrupt),
                        result = self.reinitialize_after_reconnect() => result,
                    };
                    match reinit_result {
                        Ok(()) => {
                            info!(
                                target: LOG_TARGET,
                                "Tor hidden service re-established after control port reconnect"
                            );
                            return Ok(BroadcastStream::new(event_rx));
                        },
                        Err(err) => {
                            self.client = None;
                            self.is_authenticated = false;
                            warn!(
                                target: LOG_TARGET,
                                "Failed to reinitialize hidden service after reconnecting to tor control server \
                                 because '{err:?}'. Will attempt again in {retry_interval:?}..."
                            );
                        },
                    }
                },
                Err(err) => {
                    warn!(
                        target: LOG_TARGET,
                        "Failed to reestablish connection with tor control server because '{err:?}'"
                    );
                    warn!(target: LOG_TARGET, "Will attempt again in {retry_interval:?}...");
                },
            }

            tokio::select! {
                biased;
                _ = &mut *shutdown_signal => return Err(HiddenServiceControllerError::ShutdownSignalInterrupt),
                _ = time::sleep(retry_interval) => {},
            }
            retry_interval = next_retry_interval(retry_interval);
        }
    }

    /// Authenticate, subscribe to events and re-create the hidden service on a freshly reconnected control port.
    async fn reinitialize_after_reconnect(&mut self) -> Result<(), HiddenServiceControllerError> {
        if let Err(err) = self.authenticate().await {
            if !self.auth_rejection_warned {
                self.auth_rejection_warned = true;
                warn!(
                    target: LOG_TARGET,
                    "Tor control port rejected the pinned authentication ({}): {err}; if Tor was reconfigured, restart \
                     the node",
                    self.control_server_auth
                );
            }
            return Err(err);
        }
        self.set_events().await?;
        drop(self.create_hidden_service_from_identity().await?);
        // The warning is once per outage.
        self.auth_rejection_warned = false;
        Ok(())
    }

    fn client_mut(&mut self) -> Result<&mut TorControlPortClient, HiddenServiceControllerError> {
        self.client
            .as_mut()
            .filter(|c| c.is_connected())
            .ok_or(HiddenServiceControllerError::NotConnected)
    }

    async fn connect(&mut self) -> Result<(), HiddenServiceControllerError> {
        if self.client.is_some() {
            return Ok(());
        }

        let (event_tx, _) = broadcast::channel(20);
        let client = TorControlPortClient::connect(self.control_server_addr.clone(), event_tx)
            .await
            .map_err(|err| {
                error!(target: LOG_TARGET, "Tor client error: {err:?}");
                HiddenServiceControllerError::TorControlPortOffline
            })?;

        self.client = Some(client);
        Ok(())
    }

    async fn detect_authentication(&mut self) -> Result<Authentication, HiddenServiceControllerError> {
        let client = self.client_mut()?;
        let info = client.protocol_info().await?;
        info!(
            target: LOG_TARGET,
            "Detected tor v{} configured with control port auth: {}",
            info.tor_version,
            info.auth_methods.methods.join(", ")
        );
        let methods = &info.auth_methods.methods;
        if methods.iter().any(|s| s == "NULL") {
            return Ok(Authentication::None);
        }
        if !methods.iter().any(|s| s == "SAFECOOKIE") {
            return if methods.iter().any(|s| s == "HASHEDPASSWORD") {
                Err(HiddenServiceControllerError::HashedPasswordAuthAutoNotSupported)
            } else {
                Err(HiddenServiceControllerError::UnrecognizedAuthenticationMethod(
                    methods.first().cloned().unwrap_or_else(|| "<none>".to_string()),
                ))
            };
        }
        let cookie_path = PathBuf::from(info.auth_methods.cookie_file.ok_or_else(|| {
            TorClientError::ServerInvalidResponse(
                "PROTOCOLINFO: SAFECOOKIE auth however no cookie file was specified".to_string(),
            )
        })?);
        // Anyone who can listen on the control port can name any file here; limiting the name keeps a squatter from
        // using the node to read arbitrary files.
        if !has_allowed_cookie_name(&cookie_path) {
            return Err(HiddenServiceControllerError::UntrustedCookieFile(cookie_path));
        }
        Ok(Authentication::CookieFile(cookie_path))
    }

    /// Authenticates with the configured method. `Auto` is detected on the first successful authentication only and
    /// then pinned, so a reconnect never re-runs PROTOCOLINFO detection against whatever now owns the control port.
    async fn authenticate(&mut self) -> Result<(), HiddenServiceControllerError> {
        let mut auth = match &self.control_server_auth {
            Authentication::Auto => {
                self.cookie_named_by_server = true;
                self.detect_authentication().await?
            },
            other => other.clone(),
        };
        let wire_auth = match &mut auth {
            Authentication::CookieFile(path) => {
                if self.cookie_named_by_server {
                    // The checked (canonical) path is the one read now and pinned for reconnects.
                    let named = path.clone();
                    *path = tokio::task::spawn_blocking(move || check_server_named_cookie_path(&named))
                        .await
                        .map_err(|err| HiddenServiceControllerError::FailedToLoadCookieFile(io::Error::other(err)))??;
                }
                Authentication::CookieBytes(
                    read_cookie_file(path)
                        .await
                        .map_err(HiddenServiceControllerError::FailedToLoadCookieFile)?,
                )
            },
            other => other.clone(),
        };
        self.client_mut()?.authenticate(&wire_auth).await?;
        self.control_server_auth = auth;
        self.is_authenticated = true;
        Ok(())
    }

    async fn set_events(&mut self) -> Result<(), HiddenServiceControllerError> {
        self.client_mut()?.set_events(&["NETWORK_LIVENESS"]).await?;
        Ok(())
    }

    async fn get_socks_address(&mut self) -> Result<Multiaddr, HiddenServiceControllerError> {
        match self.socks_address_override {
            Some(ref addr) => {
                debug!(
                    target: LOG_TARGET,
                    "Using SOCKS override '{addr}' for tor SOCKS proxy"
                );
                Ok(addr.clone())
            },
            None => {
                // Get configured SOCK5 address from Tor
                let socks_addrs = self.client_mut()?.get_info("net/listeners/socks").await?;

                let addr = socks_addrs
                    .iter()
                    .map(|addr| addr.parse::<SocketAddr>())
                    .filter_map(Result::ok)
                    .map(|addr| socketaddr_to_multiaddr(&addr))
                    .next()
                    .ok_or(HiddenServiceControllerError::FailedToParseSocksAddress)?;

                Ok(addr)
            },
        }
    }

    async fn create_hidden_service_from_identity(&mut self) -> Result<HiddenService, HiddenServiceControllerError> {
        let socks_addr = self.get_socks_address().await?;
        debug!(target: LOG_TARGET, "Tor SOCKS address is '{socks_addr}'" );

        // Initialize a onion hidden service - either from the given private key or by creating a new one
        match self.identity.clone() {
            Some(identity) => {
                let resp = self.create_or_reuse_onion(&identity).await?;
                // The service id is stored next to the key, so a tampered or mismatched file would otherwise make the
                // node advertise an onion address it does not serve.
                if resp.service_id != identity.service_id {
                    return Err(HiddenServiceControllerError::ServiceIdMismatch {
                        expected: identity.service_id,
                        actual: resp.service_id,
                    });
                }
                self.identity = Some(TorIdentity {
                    onion_port: resp.onion_port,
                    ..identity
                });
            },
            None => {
                let port_mapping = self.proxied_port_mapping;
                let resp = self.client_mut()?.add_onion(vec![], port_mapping, None).await?;
                let private_key = resp.private_key.clone().ok_or_else(|| {
                    TorClientError::ServerInvalidResponse(
                        "ADD_ONION response did not contain a private key".to_string(),
                    )
                })?;

                self.identity = Some(TorIdentity {
                    private_key,
                    service_id: resp.service_id,
                    onion_port: resp.onion_port,
                });
            },
        };

        let identity = self.identity.clone().expect("already checked");
        debug!(
            target: LOG_TARGET,
            "Added hidden service with service id '{}' on port '{}'", identity.service_id, identity.onion_port
        );

        let proxied_addr = socketaddr_to_multiaddr(self.proxied_port_mapping.proxied_address());

        Ok(HiddenService {
            identity,
            proxied_addr,
            shutdown_signal: self.shutdown_signal.clone(),
        })
    }

    pub fn set_proxied_addr(&mut self, addr: &Multiaddr) {
        self.proxied_port_mapping.set_proxied_addr(
            multiaddr_to_socketaddr(addr).expect("set_proxied_addr: multiaddr must be a valid TCP socket address"),
        )
    }

    async fn create_or_reuse_onion(
        &mut self,
        identity: &TorIdentity,
    ) -> Result<AddOnionResponse, HiddenServiceControllerError> {
        let mut flags = Vec::new();
        if self.hs_flags.contains(HsFlags::DETACH) {
            flags.push(AddOnionFlag::Detach);
        }

        let port_mapping = self.proxied_port_mapping;

        let client = self.client_mut()?;

        loop {
            let result = client
                .add_onion_from_private_key(&identity.private_key, flags.clone(), port_mapping, None)
                .await;

            match result {
                Ok(resp) => break Ok(resp),
                Err(TorClientError::OnionAddressCollision) => {
                    debug!(target: LOG_TARGET, "Onion address is already registered.");

                    let detached = client.get_info("onions/detached").await?;
                    debug!(
                        target: LOG_TARGET,
                        "Checking that the active detached service IDs '{}' to expected service id '{}'",
                        detached.join(", "),
                        identity.service_id
                    );

                    if detached.iter().all(|svc_id| **svc_id != identity.service_id) {
                        return Err(HiddenServiceControllerError::InvalidDetachedServiceId);
                    }
                    debug!(
                        target: LOG_TARGET,
                        "Deleting duplicate onion service `{}` and then recreating it.", identity.service_id
                    );
                    client.del_onion(&identity.service_id).await?;
                    continue;
                },
                Err(err) => break Err(err.into()),
            }
        }
    }
}

/// Checks a cookie path named by the control server and returns the path to read and pin. Whoever answers
/// PROTOCOLINFO chooses it, so this limits which files the node will read and use as HMAC key material: an absolute
/// local path whose file is not a symlink. On unix the path is canonicalised so no intermediate symlink can later
/// redirect it, the cookie's directory must not be writable by group or others, and every ancestor must be owned by
/// root or the cookie's owner and be writable by group or others only if sticky. It does not prove the file belongs
/// to the real Tor. The regular-file and length checks of `read_cookie_file` still apply.
fn check_server_named_cookie_path(path: &Path) -> Result<PathBuf, HiddenServiceControllerError> {
    let untrusted = || HiddenServiceControllerError::UntrustedCookieFile(path.to_path_buf());
    if !path.is_absolute() || is_remote_or_device_path(path) {
        return Err(untrusted());
    }
    let metadata = fs::symlink_metadata(path).map_err(HiddenServiceControllerError::FailedToLoadCookieFile)?;
    if metadata.file_type().is_symlink() {
        return Err(untrusted());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let canonical = fs::canonicalize(path).map_err(HiddenServiceControllerError::FailedToLoadCookieFile)?;
        if !has_allowed_cookie_name(&canonical) {
            return Err(untrusted());
        }
        // shortcut: comms has no libc/nix to read the effective uid, so a directory owned by the node user but not
        // by the cookie's owner is refused; add the euid alternative if such a dependency arrives.
        for (depth, dir) in canonical.ancestors().skip(1).enumerate() {
            let dir_metadata =
                fs::symlink_metadata(dir).map_err(HiddenServiceControllerError::FailedToLoadCookieFile)?;
            let shared = dir_metadata.mode() & 0o022 != 0;
            let sticky = dir_metadata.mode() & 0o1000 != 0;
            let owner_ok = dir_metadata.uid() == 0 || dir_metadata.uid() == metadata.uid();
            if !owner_ok || (shared && (depth == 0 || !sticky)) {
                return Err(untrusted());
            }
        }
        Ok(canonical)
    }
    #[cfg(not(unix))]
    Ok(path.to_path_buf())
}

fn has_allowed_cookie_name(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| TOR_COOKIE_FILE_NAMES.iter().any(|allowed| name == *allowed))
}

/// True for Windows UNC, verbatim UNC and device paths, which can reach other hosts or devices.
/// shortcut: only the path as given is checked, so an intermediate directory symlink to a share is still followed;
/// canonicalising would itself touch the share. Windows operators who need this set `cookie=@<path>`.
fn is_remote_or_device_path(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    )
}

fn next_retry_interval(current: Duration) -> Duration {
    current.saturating_mul(2).min(MAX_RECONNECT_RETRY_INTERVAL)
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use std::fs;

    use futures::SinkExt;
    use hmac::Mac;
    use tari_shutdown::Shutdown;
    use tari_utilities::hex::{from_hex, to_hex};
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex},
        net::{TcpListener, TcpStream},
        sync::{Mutex, mpsc, oneshot},
    };
    use tokio_util::codec::{Framed, LinesCodec};

    use super::*;
    use crate::tor::{
        HiddenServiceBuilder,
        PrivateKey,
        control_client::{SAFECOOKIE_CLIENT_KEY, SAFECOOKIE_SERVER_KEY, safecookie_hmac},
    };

    fn build_test_controller(
        client_io: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
        identity: Option<TorIdentity>,
    ) -> (HiddenServiceController, Shutdown) {
        let shutdown = Shutdown::new();
        let (event_tx, _) = broadcast::channel(4);
        let mut controller = HiddenServiceController::new(
            "/ip4/127.0.0.1/tcp/9051".parse().unwrap(),
            Authentication::None,
            PortMapping::from_port(9090),
            Some("/ip4/127.0.0.1/tcp/9050".parse().unwrap()),
            socks::Authentication::None,
            identity,
            HsFlags::NONE,
            TorProxyOpts::default(),
            shutdown.to_signal(),
        );
        controller.client = Some(TorControlPortClient::new(client_io, event_tx));
        (controller, shutdown)
    }

    #[tokio::test]
    async fn failed_create_or_reuse_onion_keeps_identity() {
        let (client_io, server_io) = duplex(1024);
        tokio::spawn(async move {
            let mut reader = BufReader::new(server_io);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            reader.get_mut().write_all(b"552 Unrecognized key\r\n").await.unwrap();
        });

        let saved_identity = TorIdentity {
            private_key: PrivateKey::Ed25519V3("saved-key-blob".to_string()),
            service_id: "qigbgbs4ue3ghbupsotgh73cmmkjrin2aprlyxsrnrvpmcmzy3g4wbid".to_string(),
            onion_port: 9090,
        };
        let (mut controller, _shutdown) = build_test_controller(client_io, Some(saved_identity.clone()));

        assert!(controller.create_hidden_service_from_identity().await.is_err());
        let retained = controller
            .identity
            .as_ref()
            .expect("identity must be retained on error");
        assert_eq!(retained.service_id, saved_identity.service_id);
        assert_eq!(retained.private_key, saved_identity.private_key);
    }

    #[tokio::test]
    async fn identity_with_mismatched_service_id_is_rejected() {
        let (client_io, server_io) = duplex(1024);
        tokio::spawn(async move {
            let mut reader = BufReader::new(server_io);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            reader
                .get_mut()
                .write_all(b"250-ServiceID=qigbgbs4ue3ghbupsotgh73cmmkjrin2aprlyxsrnrvpmcmzy3g4wbid\r\n250 OK\r\n")
                .await
                .unwrap();
        });

        let identity = TorIdentity {
            private_key: PrivateKey::Ed25519V3("saved-key-blob".to_string()),
            service_id: "someoneelsesserviceid".to_string(),
            onion_port: 9090,
        };
        let (mut controller, _shutdown) = build_test_controller(client_io, Some(identity));

        let err = controller
            .create_hidden_service_from_identity()
            .await
            .err()
            .expect("a mismatched service id must be rejected");
        assert!(
            matches!(err, HiddenServiceControllerError::ServiceIdMismatch { .. }),
            "unexpected error: {err:?}"
        );
    }

    #[tokio::test]
    async fn add_onion_without_private_key_returns_server_invalid_response() {
        let (client_io, server_io) = duplex(1024);
        tokio::spawn(async move {
            let mut reader = BufReader::new(server_io);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            reader
                .get_mut()
                .write_all(b"250-ServiceID=qigbgbs4ue3ghbupsotgh73cmmkjrin2aprlyxsrnrvpmcmzy3g4wbid\r\n250 OK\r\n")
                .await
                .unwrap();
        });

        let (mut controller, _shutdown) = build_test_controller(client_io, None);
        let err = controller
            .create_hidden_service_from_identity()
            .await
            .err()
            .expect("missing PrivateKey must return an error");
        assert!(
            matches!(
                err,
                HiddenServiceControllerError::TorClientError(TorClientError::ServerInvalidResponse(_))
            ),
            "unexpected error: {err:?}"
        );
    }

    const TEST_SERVICE_ID: &str = "qigbgbs4ue3ghbupsotgh73cmmkjrin2aprlyxsrnrvpmcmzy3g4wbid";
    const TEST_ED25519_KEY: &str =
        "Pg3GEyssauPRW3jP6mHwKOxvl_fMsF0QsZC3DvQ8jZ9AxmfRvSP35m9l0vOYyOxkOqWM6ufjdYuM8Ae6cR2UdreG6";

    #[derive(Clone)]
    struct MockControlServer {
        addr: Multiaddr,
        expected_cookie: Arc<Mutex<[u8; 32]>>,
        cookie_file_path: Arc<Mutex<PathBuf>>,
        recorded_commands: Arc<Mutex<Vec<String>>>,
        active_sessions: Arc<Mutex<Vec<oneshot::Sender<()>>>>,
    }

    impl MockControlServer {
        async fn spawn(initial_cookie: [u8; 32], cookie_file_path: PathBuf) -> (Self, mpsc::UnboundedReceiver<String>) {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let addr = socketaddr_to_multiaddr(&listener.local_addr().unwrap());
            let (add_onion_tx, add_onion_rx) = mpsc::unbounded_channel();

            let server = Self {
                addr,
                expected_cookie: Arc::new(Mutex::new(initial_cookie)),
                cookie_file_path: Arc::new(Mutex::new(cookie_file_path)),
                recorded_commands: Arc::new(Mutex::new(Vec::new())),
                active_sessions: Arc::new(Mutex::new(Vec::new())),
            };

            let server_clone = server.clone();
            tokio::spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    let (kill_tx, kill_rx) = oneshot::channel();
                    server_clone.active_sessions.lock().await.push(kill_tx);
                    let session_server = server_clone.clone();
                    let session_add_onion_tx = add_onion_tx.clone();
                    tokio::spawn(async move {
                        handle_mock_session(socket, session_server, session_add_onion_tx, kill_rx).await;
                    });
                }
            });

            (server, add_onion_rx)
        }

        async fn set_expected_cookie(&self, cookie: [u8; 32]) {
            *self.expected_cookie.lock().await = cookie;
        }

        async fn set_cookie_file_path(&self, path: PathBuf) {
            *self.cookie_file_path.lock().await = path;
        }

        async fn disconnect_active_sessions(&self) {
            let killers: Vec<_> = self.active_sessions.lock().await.drain(..).collect();
            for tx in killers {
                let _ignored = tx.send(());
            }
        }

        async fn recorded_commands(&self) -> Vec<String> {
            self.recorded_commands.lock().await.clone()
        }
    }

    const SERVER_NONCE: [u8; 32] = [0x5a; 32];

    fn safecookie_hex(key: &[u8], cookie: &[u8; 32], client_nonce: &[u8; 32]) -> String {
        to_hex(
            &safecookie_hmac(key, cookie, client_nonce, &SERVER_NONCE)
                .finalize()
                .into_bytes(),
        )
    }

    async fn protocol_info_reply(server: &MockControlServer) -> [String; 4] {
        let escaped_cookie_path = server
            .cookie_file_path
            .lock()
            .await
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        [
            "250-PROTOCOLINFO 1".to_string(),
            format!("250-AUTH METHODS=COOKIE,SAFECOOKIE COOKIEFILE=\"{escaped_cookie_path}\""),
            "250-VERSION Tor=\"0.4.8.12\"".to_string(),
            "250 OK".to_string(),
        ]
    }

    async fn handle_mock_session(
        socket: TcpStream,
        server: MockControlServer,
        add_onion_tx: mpsc::UnboundedSender<String>,
        mut kill_rx: oneshot::Receiver<()>,
    ) {
        let mut framed = Framed::new(socket, LinesCodec::new());
        let mut authenticated = false;
        let mut client_nonce = None;

        loop {
            let line = tokio::select! {
                biased;
                _ = &mut kill_rx => break,
                next = framed.next() => match next {
                    Some(Ok(line)) => line,
                    _ => break,
                },
            };

            server.recorded_commands.lock().await.push(line.clone());

            if line == "PROTOCOLINFO" {
                for resp in protocol_info_reply(&server).await {
                    if framed.send(resp).await.is_err() {
                        return;
                    }
                }
                continue;
            }

            if let Some(nonce) = line.strip_prefix("AUTHCHALLENGE SAFECOOKIE ") {
                let nonce: [u8; 32] = from_hex(nonce).unwrap().try_into().unwrap();
                let cookie = *server.expected_cookie.lock().await;
                client_nonce = Some(nonce);
                let resp = format!(
                    "250 AUTHCHALLENGE SERVERHASH={} SERVERNONCE={}",
                    safecookie_hex(SAFECOOKIE_SERVER_KEY, &cookie, &nonce),
                    to_hex(&SERVER_NONCE)
                );
                if framed.send(resp).await.is_err() {
                    break;
                }
                continue;
            }

            if let Some(rest) = line.strip_prefix("AUTHENTICATE") {
                let supplied = rest.trim();
                let cookie = *server.expected_cookie.lock().await;
                let expected = client_nonce.map(|nonce| safecookie_hex(SAFECOOKIE_CLIENT_KEY, &cookie, &nonce));
                if expected.as_deref() == Some(supplied) {
                    authenticated = true;
                    let _ignored = framed.send("250 OK".to_string()).await;
                } else {
                    let _ignored = framed
                        .send(
                            "515 Authentication failed: Authentication cookie did not match expected value."
                                .to_string(),
                        )
                        .await;
                    break;
                }
                continue;
            }

            if !authenticated {
                let _ignored = framed.send("514 Authentication required.".to_string()).await;
                break;
            }

            if line == "SETEVENTS NETWORK_LIVENESS" {
                if framed.send("250 OK".to_string()).await.is_err() {
                    break;
                }
            } else if line == "GETINFO net/listeners/socks" {
                for resp in ["250-net/listeners/socks=\"127.0.0.1:9050\"", "250 OK"] {
                    if framed.send(resp.to_string()).await.is_err() {
                        return;
                    }
                }
            } else if line.starts_with("ADD_ONION NEW:BEST ") {
                let responses = [
                    format!("250-ServiceID={TEST_SERVICE_ID}"),
                    format!("250-PrivateKey=ED25519-V3:{TEST_ED25519_KEY}"),
                    "250 OK".to_string(),
                ];
                for resp in responses {
                    if framed.send(resp).await.is_err() {
                        return;
                    }
                }
                let _ignored = add_onion_tx.send(line);
            } else if line.starts_with("ADD_ONION ED25519-V3:") {
                let responses = [format!("250-ServiceID={TEST_SERVICE_ID}"), "250 OK".to_string()];
                for resp in responses {
                    if framed.send(resp).await.is_err() {
                        return;
                    }
                }
                let _ignored = add_onion_tx.send(line);
            } else {
                let _ignored = framed.send("552 Unrecognized command".to_string()).await;
            }
        }
    }

    fn build_reconnect_test_controller(
        control_addr: Multiaddr,
        auth: Authentication,
        shutdown_signal: ShutdownSignal,
    ) -> HiddenServiceController {
        let port_mapping = PortMapping::new(18141, ([127, 0, 0, 1], 18142).into());
        let mut ctl = HiddenServiceBuilder::new()
            .with_control_server_address(control_addr)
            .with_control_server_auth(auth)
            .with_port_mapping(port_mapping)
            .with_shutdown_signal(shutdown_signal)
            .build()
            .unwrap();
        ctl.set_reconnect_retry_interval(Duration::from_millis(20));
        ctl
    }

    fn reconnect_add_onion() -> String {
        format!("ADD_ONION ED25519-V3:{TEST_ED25519_KEY} Port=18141,127.0.0.1:18142")
    }

    async fn recv_add_onion(add_onion_rx: &mut mpsc::UnboundedReceiver<String>) -> String {
        time::timeout(Duration::from_secs(5), add_onion_rx.recv())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn cookie_file_reconnect_rereads_rotated_cookie_and_recreates_onion() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        let cookie_a = [0xaau8; 32];
        let cookie_b = [0xbbu8; 32];
        let cookie_c = [0xccu8; 32];
        fs::write(&cookie_path, cookie_a).unwrap();

        let (server, mut add_onion_rx) = MockControlServer::spawn(cookie_a, cookie_path.clone()).await;

        let shutdown = Shutdown::new();
        let ctl = build_reconnect_test_controller(
            server.addr.clone(),
            Authentication::CookieFile(cookie_path.clone()),
            shutdown.to_signal(),
        );

        let hs = ctl.create_hidden_service().await.unwrap();
        assert_eq!(hs.service_id(), TEST_SERVICE_ID);
        assert_eq!(
            recv_add_onion(&mut add_onion_rx).await,
            "ADD_ONION NEW:BEST Port=18141,127.0.0.1:18142"
        );

        // Simulate two Tor restarts, each rotating the cookie file and dropping the control port session.
        for cookie in [cookie_b, cookie_c] {
            fs::write(&cookie_path, cookie).unwrap();
            server.set_expected_cookie(cookie).await;
            server.disconnect_active_sessions().await;
            assert_eq!(recv_add_onion(&mut add_onion_rx).await, reconnect_add_onion());
        }

        let commands = server.recorded_commands().await;
        let count = |prefix: &str| commands.iter().filter(|cmd| cmd.starts_with(prefix)).count();
        assert_eq!(count("AUTHCHALLENGE SAFECOOKIE "), 3);
        assert_eq!(count("AUTHENTICATE "), 3);
        for cookie in [cookie_a, cookie_b, cookie_c] {
            assert!(commands.iter().all(|cmd| !cmd.contains(&to_hex(&cookie))));
        }

        shutdown.trigger();
    }

    #[tokio::test]
    async fn reconnect_retries_when_cookie_file_is_temporarily_missing_or_empty_during_restart() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        let cookie_a = [0x11u8; 32];
        let cookie_b = [0x22u8; 32];
        fs::write(&cookie_path, cookie_a).unwrap();

        let (server, mut add_onion_rx) = MockControlServer::spawn(cookie_a, cookie_path.clone()).await;

        let shutdown = Shutdown::new();
        let ctl = build_reconnect_test_controller(
            server.addr.clone(),
            Authentication::CookieFile(cookie_path.clone()),
            shutdown.to_signal(),
        );

        let hs = ctl.create_hidden_service().await.unwrap();
        assert_eq!(hs.service_id(), TEST_SERVICE_ID);
        let _initial = recv_add_onion(&mut add_onion_rx).await;

        // Simulate Universe deleting tor-data (cookie file missing, then empty, then stale, then valid cookie_b).
        fs::remove_file(&cookie_path).unwrap();
        server.set_expected_cookie(cookie_b).await;
        server.disconnect_active_sessions().await;

        time::sleep(Duration::from_millis(50)).await;
        // Write truncated 0-byte cookie file mid-restart.
        fs::write(&cookie_path, []).unwrap();
        time::sleep(Duration::from_millis(50)).await;
        // A stale cookie fails the SERVERHASH check, so the hidden service must not come back yet.
        fs::write(&cookie_path, cookie_a).unwrap();
        time::sleep(Duration::from_millis(100)).await;
        assert!(add_onion_rx.try_recv().is_err());

        // Now write rotated cookie_b; controller must retry and restore the exact onion identity.
        fs::write(&cookie_path, cookie_b).unwrap();
        assert_eq!(recv_add_onion(&mut add_onion_rx).await, reconnect_add_onion());

        shutdown.trigger();
    }

    #[tokio::test]
    async fn auto_auth_reconnect_rereads_rotated_cookie_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        let cookie_a = [0x33u8; 32];
        let cookie_b = [0x44u8; 32];
        fs::write(&cookie_path, cookie_a).unwrap();

        let (server, mut add_onion_rx) = MockControlServer::spawn(cookie_a, cookie_path.clone()).await;

        let shutdown = Shutdown::new();
        let ctl = build_reconnect_test_controller(server.addr.clone(), Authentication::Auto, shutdown.to_signal());

        let hs = ctl.create_hidden_service().await.unwrap();
        assert_eq!(hs.service_id(), TEST_SERVICE_ID);
        let _initial = recv_add_onion(&mut add_onion_rx).await;

        fs::write(&cookie_path, cookie_b).unwrap();
        server.set_expected_cookie(cookie_b).await;
        server.disconnect_active_sessions().await;

        assert_eq!(recv_add_onion(&mut add_onion_rx).await, reconnect_add_onion());

        shutdown.trigger();
    }

    #[tokio::test]
    async fn auto_pins_detected_auth_and_never_redetects() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        let cookie = [0x55u8; 32];
        fs::write(&cookie_path, cookie).unwrap();
        // Not created: opening it would fail the reconnect, and a valid cookie there would not match the server.
        let squatter_dir = temp_dir.path().join("squatter");
        let squatter_path = squatter_dir.join("control_auth_cookie");

        let (server, mut add_onion_rx) = MockControlServer::spawn(cookie, cookie_path.clone()).await;

        let shutdown = Shutdown::new();
        let ctl = build_reconnect_test_controller(server.addr.clone(), Authentication::Auto, shutdown.to_signal());

        let hs = ctl.create_hidden_service().await.unwrap();
        assert_eq!(hs.service_id(), TEST_SERVICE_ID);
        let _initial = recv_add_onion(&mut add_onion_rx).await;

        server.set_cookie_file_path(squatter_path.clone()).await;
        server.disconnect_active_sessions().await;

        assert_eq!(recv_add_onion(&mut add_onion_rx).await, reconnect_add_onion());
        let commands = server.recorded_commands().await;
        assert_eq!(commands.iter().filter(|cmd| *cmd == "PROTOCOLINFO").count(), 1);
        assert!(!squatter_path.exists());

        shutdown.trigger();
    }

    #[tokio::test]
    async fn auto_refuses_unrecognised_cookie_file_name() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("id_ed25519");
        let cookie = [0x66u8; 32];
        fs::write(&cookie_path, cookie).unwrap();

        let (server, _add_onion_rx) = MockControlServer::spawn(cookie, cookie_path.clone()).await;

        let shutdown = Shutdown::new();
        let ctl = build_reconnect_test_controller(server.addr.clone(), Authentication::Auto, shutdown.to_signal());

        let err = ctl.create_hidden_service().await.err().unwrap();
        assert!(
            matches!(&err, HiddenServiceControllerError::UntrustedCookieFile(path) if *path == cookie_path),
            "unexpected error: {err:?}"
        );
        let commands = server.recorded_commands().await;
        assert!(commands.iter().all(|cmd| !cmd.starts_with("AUTH")));
    }

    #[tokio::test]
    async fn auto_accepts_debian_cookie_file_name() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control.authcookie");
        let cookie = [0x77u8; 32];
        fs::write(&cookie_path, cookie).unwrap();

        let (server, _add_onion_rx) = MockControlServer::spawn(cookie, cookie_path.clone()).await;

        let shutdown = Shutdown::new();
        let ctl = build_reconnect_test_controller(server.addr.clone(), Authentication::Auto, shutdown.to_signal());
        assert_eq!(ctl.create_hidden_service().await.unwrap().service_id(), TEST_SERVICE_ID);
        shutdown.trigger();
    }

    #[tokio::test]
    async fn reconnect_auth_failure_warns_once() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        fs::write(&cookie_path, [0x88u8; 32]).unwrap();
        // The server holds a different cookie, as after a Tor restart that the node's cookie file has not caught up
        // with.
        let (server, _add_onion_rx) = MockControlServer::spawn([0x99u8; 32], cookie_path.clone()).await;

        let shutdown = Shutdown::new();
        let mut ctl = build_reconnect_test_controller(
            server.addr.clone(),
            Authentication::CookieFile(cookie_path.clone()),
            shutdown.to_signal(),
        );
        for _ in 0..2 {
            ctl.client = None;
            ctl.connect().await.unwrap();
            let err = ctl.reinitialize_after_reconnect().await.unwrap_err();
            assert!(
                matches!(
                    err,
                    HiddenServiceControllerError::TorClientError(TorClientError::SafeCookieServerHashMismatch)
                ),
                "unexpected error: {err:?}"
            );
            // Set by the first failure; the second leaves it set and so does not log again.
            assert!(ctl.auth_rejection_warned);
        }

        // Once the hidden service is re-established the next outage warns again.
        fs::write(&cookie_path, [0x99u8; 32]).unwrap();
        ctl.client = None;
        ctl.connect().await.unwrap();
        ctl.reinitialize_after_reconnect().await.unwrap();
        assert!(!ctl.auth_rejection_warned);

        // A cookie file that disappeared is reported the same way.
        let mut ctl = build_reconnect_test_controller(
            server.addr.clone(),
            Authentication::CookieFile(temp_dir.path().join("missing")),
            shutdown.to_signal(),
        );
        ctl.connect().await.unwrap();
        let err = ctl.reinitialize_after_reconnect().await.unwrap_err();
        assert!(matches!(err, HiddenServiceControllerError::FailedToLoadCookieFile(_)));
        assert!(ctl.auth_rejection_warned);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn auto_refuses_symlinked_cookie_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let real_cookie = temp_dir.path().join("real_cookie");
        let cookie = [0x12u8; 32];
        fs::write(&real_cookie, cookie).unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        std::os::unix::fs::symlink(&real_cookie, &cookie_path).unwrap();

        let (server, _add_onion_rx) = MockControlServer::spawn(cookie, cookie_path.clone()).await;
        let shutdown = Shutdown::new();
        let ctl = build_reconnect_test_controller(server.addr.clone(), Authentication::Auto, shutdown.to_signal());

        let err = ctl.create_hidden_service().await.err().unwrap();
        assert!(
            matches!(&err, HiddenServiceControllerError::UntrustedCookieFile(path) if *path == cookie_path),
            "unexpected error: {err:?}"
        );
        let commands = server.recorded_commands().await;
        assert!(commands.iter().all(|cmd| !cmd.starts_with("AUTH")));
    }

    #[cfg(unix)]
    #[test]
    fn server_named_cookie_in_a_shared_directory_is_refused() {
        use std::os::unix::fs::PermissionsExt;

        let temp_dir = tempfile::tempdir().unwrap();
        let cookie_path = temp_dir.path().join("control_auth_cookie");
        fs::write(&cookie_path, [0x34u8; 32]).unwrap();
        check_server_named_cookie_path(&cookie_path).unwrap();

        for mode in [0o777, 0o720, 0o702] {
            fs::set_permissions(temp_dir.path(), fs::Permissions::from_mode(mode)).unwrap();
            let err = check_server_named_cookie_path(&cookie_path).unwrap_err();
            assert!(matches!(err, HiddenServiceControllerError::UntrustedCookieFile(_)));
        }
        fs::set_permissions(temp_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn auto_pins_the_canonical_cookie_path() {
        let temp_dir = tempfile::tempdir().unwrap();
        let real_dir = temp_dir.path().join("real");
        fs::create_dir_all(&real_dir).unwrap();
        let cookie = [0x21u8; 32];
        fs::write(real_dir.join("control_auth_cookie"), cookie).unwrap();
        let link = temp_dir.path().join("current");
        std::os::unix::fs::symlink(&real_dir, &link).unwrap();

        let (server, _add_onion_rx) = MockControlServer::spawn(cookie, link.join("control_auth_cookie")).await;
        let shutdown = Shutdown::new();
        let mut ctl = build_reconnect_test_controller(server.addr.clone(), Authentication::Auto, shutdown.to_signal());
        ctl.connect().await.unwrap();
        ctl.authenticate().await.unwrap();

        let canonical = fs::canonicalize(&real_dir).unwrap().join("control_auth_cookie");
        assert_eq!(ctl.control_server_auth, Authentication::CookieFile(canonical));
    }

    #[cfg(unix)]
    #[test]
    fn server_named_cookie_under_a_shared_ancestor_is_refused() {
        use std::os::unix::fs::PermissionsExt;

        let temp_dir = tempfile::tempdir().unwrap();
        let shared = temp_dir.path().join("shared");
        let cookie_dir = shared.join("tor");
        fs::create_dir_all(&cookie_dir).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&cookie_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let cookie_path = cookie_dir.join("control_auth_cookie");
        fs::write(&cookie_path, [0x56u8; 32]).unwrap();
        check_server_named_cookie_path(&cookie_path).unwrap();

        // A writable ancestor lets others swap the cookie's directory; sticky (like /tmp) prevents that.
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
        let err = check_server_named_cookie_path(&cookie_path).unwrap_err();
        assert!(matches!(err, HiddenServiceControllerError::UntrustedCookieFile(_)));
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
        check_server_named_cookie_path(&cookie_path).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn server_named_cookie_must_be_an_absolute_path() {
        let err = check_server_named_cookie_path(Path::new("control_auth_cookie")).unwrap_err();
        assert!(matches!(err, HiddenServiceControllerError::UntrustedCookieFile(_)));
    }

    #[cfg(windows)]
    #[test]
    fn remote_and_device_paths_are_detected() {
        assert!(is_remote_or_device_path(Path::new(
            r"\\server\share\control_auth_cookie"
        )));
        assert!(is_remote_or_device_path(Path::new(
            r"\\?\UNC\server\share\control_auth_cookie"
        )));
        assert!(is_remote_or_device_path(Path::new(r"\\.\pipe\control_auth_cookie")));
        assert!(!is_remote_or_device_path(Path::new(r"C:\tor\control_auth_cookie")));
        assert!(!is_remote_or_device_path(Path::new(r"\\?\C:\tor\control_auth_cookie")));
    }

    #[test]
    fn reconnect_retry_interval_doubles_up_to_the_cap() {
        assert_eq!(next_retry_interval(Duration::from_secs(5)), Duration::from_secs(10));
        assert_eq!(
            next_retry_interval(Duration::from_secs(240)),
            MAX_RECONNECT_RETRY_INTERVAL
        );
        assert_eq!(
            next_retry_interval(MAX_RECONNECT_RETRY_INTERVAL),
            MAX_RECONNECT_RETRY_INTERVAL
        );
    }
}
