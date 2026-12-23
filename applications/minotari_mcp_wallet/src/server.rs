// Copyright 2025, The Tari Project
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
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.//! Common MCP (Model Context Protocol)
// infrastructure for Tari applications
//! Wallet MCP server implementation

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use minotari_app_grpc::tls::certs::generate_self_signed_certs;
use minotari_mcp_common::{
    CliConfigExtractor,
    CliIntegrationUtils,
    HealthStatus,
    McpError,
    McpResult,
    McpServer,
    McpServerBuilder,
    ProcessLaunchStatus,
    ProcessLauncher,
    ServiceHealthMonitors,
    StartupDiagnostics,
    TariProcessLauncher,
    wallet_rpc::SpendLimits,
};
use minotari_wallet_grpc_client::{
    Certificate,
    ClientTlsConfig,
    WalletGrpcClient,
    WalletGrpcClientBuilder,
    is_loopback_host,
};
use tari_common_types::grpc_authentication::GrpcAuthentication;
use tari_utilities::SafePassword;
use tonic::transport::{Channel, Uri};
use uuid::Uuid;

use crate::{
    cli::Cli,
    config::WalletMcpConfig,
    prompts::WalletPromptRegistry,
    resources::WalletResourceRegistry,
    tools::WalletToolRegistry,
};

#[derive(Debug)]
enum IdentifyProbeError {
    Unauthenticated,
    Timeout,
    Failed(String),
}

/// How to reach and verify the wallet the server talks to
pub(crate) struct WalletEndpoint {
    url: String,
    tls_ca: Option<Certificate>,
    domain: Option<String>,
    auth: GrpcAuthentication,
    allow_insecure: bool,
    launched: Option<Arc<ProcessLauncher>>,
}

impl WalletEndpoint {
    fn builder(&self) -> WalletGrpcClientBuilder {
        let mut builder = WalletGrpcClient::builder(&self.url)
            .auth(&self.auth)
            .allow_insecure_credentials(self.allow_insecure);
        if let Some(ca) = &self.tls_ca {
            let mut tls = ClientTlsConfig::new().ca_certificate(ca.clone());
            if let Some(domain) = &self.domain {
                tls = tls.domain_name(domain.clone());
            }
            builder = builder.tls(tls);
        }
        builder
    }

    /// The same pinned endpoint without credentials
    fn anonymous(&self) -> Self {
        Self {
            url: self.url.clone(),
            tls_ca: self.tls_ca.clone(),
            domain: self.domain.clone(),
            auth: GrpcAuthentication::None,
            allow_insecure: false,
            launched: None,
        }
    }

    /// The auto-launched wallet's endpoint, pinned to this run's CA
    fn launched(bound_addr: SocketAddr, tls_ca: Certificate, auth: GrpcAuthentication) -> Self {
        Self {
            url: format!("https://{bound_addr}"),
            tls_ca: Some(tls_ca),
            domain: Some("127.0.0.1".to_string()),
            auth,
            allow_insecure: false,
            launched: None,
        }
    }

    /// The configured wallet's endpoint. Refuses plaintext to a non-loopback host unless `allow_insecure` is set.
    fn configured(config: &WalletMcpConfig) -> McpResult<Self> {
        let grpc = &config.wallet_grpc;
        let url = config.wallet_grpc_url();
        let uri: Uri = url
            .parse()
            .map_err(|e| McpError::config_error(format!("Invalid wallet gRPC address '{url}': {e}")))?;
        let host = uri.host().unwrap_or_default();
        let is_https = uri.scheme_str() == Some("https");
        let tls_ca = match &grpc.tls_ca_path {
            Some(_) if !is_https => {
                return Err(McpError::config_error(
                    "The wallet TLS CA is set but the wallet gRPC address is not https://",
                ));
            },
            Some(path) => Some(read_ca(path)?),
            None => None,
        };
        if !is_https && !is_loopback_host(host) && !grpc.allow_insecure {
            return Err(McpError::config_error(format!(
                "Refusing plaintext http:// to non-loopback wallet host '{host}'; set --wallet-grpc-tls-ca-path \
                 (MINOTARI_WALLET_GRPC_TLS_CA_PATH) or --wallet-grpc-allow-insecure"
            )));
        }
        Ok(Self {
            domain: tls_ca
                .is_some()
                .then(|| host.trim_start_matches('[').trim_end_matches(']').to_string()),
            url,
            tls_ca,
            auth: grpc.authentication.clone(),
            allow_insecure: grpc.allow_insecure,
            launched: None,
        })
    }
}

/// Reads the operator's CA, checking the opened file itself so it cannot be swapped between the check and the read
fn read_ca(path: &Path) -> McpResult<Certificate> {
    let err =
        |e: std::io::Error| McpError::config_error(format!("Could not read wallet TLS CA '{}': {e}", path.display()));
    let mut file = std::fs::File::open(path).map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().map_err(err)?;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let euid = unsafe { libc::geteuid() };
        if let Some(problem) = ca_file_problem(metadata.uid(), metadata.mode(), euid) {
            return Err(McpError::config_error(format!(
                "The wallet TLS CA '{}' {problem}",
                path.display()
            )));
        }
    }
    let mut pem = Vec::new();
    file.read_to_end(&mut pem).map_err(err)?;
    Ok(Certificate::from_pem(pem))
}

/// Whoever can replace the CA can impersonate the wallet, so it must be owned by the user (or root) and not writable
/// by group or others
#[cfg(unix)]
fn ca_file_problem(owner: u32, mode: u32, euid: u32) -> Option<String> {
    if owner != euid && owner != 0 {
        return Some(format!(
            "is owned by uid {owner}, not by you (uid {euid}) or root; chown it to yourself"
        ));
    }
    (mode & 0o022 != 0).then(|| "is writable by group or others; restrict it with chmod go-w".to_string())
}

/// Writes the launched wallet's TLS identity, owner-only, replacing any previous pair with new files so a descriptor
/// still open on an old one never sees the new key.
fn write_tls_identity(dir: &Path, cert: &str, key: &str) -> std::io::Result<()> {
    let mut dir_builder = std::fs::DirBuilder::new();
    dir_builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir_builder, 0o700);
    dir_builder.create(dir)?;
    // `mode` only applies to a newly created dir
    #[cfg(unix)]
    std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    for (name, data) in [("server.pem", cert), ("server.key", key)] {
        let temp_path = dir.join(format!(".{name}.{}.tmp", Uuid::new_v4()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let written = options
            .open(&temp_path)
            .and_then(|mut file| file.write_all(data.as_bytes()))
            .and_then(|()| std::fs::rename(&temp_path, dir.join(name)));
        if written.is_err() {
            drop(std::fs::remove_file(&temp_path));
        }
        written?;
    }
    Ok(())
}

async fn wait_for_exit(launcher: Option<&ProcessLauncher>) {
    let Some(launcher) = launcher else {
        return std::future::pending().await;
    };
    while launcher.is_running().await {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Minotari Wallet MCP Server
pub struct WalletMcpServer {
    inner: Box<dyn McpServer>,
    _grpc_client: Arc<WalletGrpcClient<Channel>>,
    launched_process: Option<Arc<ProcessLauncher>>,
}

impl WalletMcpServer {
    /// Create a new Wallet MCP server
    pub async fn new(mut config: WalletMcpConfig, cli: &Cli) -> McpResult<Self> {
        let mut endpoint = Self::resolve_endpoint(&mut config, cli).await?;
        let launched_process = endpoint.launched.take();

        // Create gRPC client connections to wallet
        let timeout = Duration::from_secs(config.wallet_grpc.timeout_secs);
        let (grpc_client, untimed_client) = Self::create_grpc_clients(endpoint, timeout).await?;
        let (grpc_client, untimed_client) = (Arc::new(grpc_client), Arc::new(untimed_client));

        // Create tool registry with wallet-specific tools
        let limits = Arc::new(SpendLimits::new(
            config.security.spend_budget,
            config.security.max_fee_per_gram,
        ));
        let tool_registry =
            WalletToolRegistry::new(grpc_client.clone(), untimed_client, config.mcp.control_enabled, limits);

        // Create resource registry with wallet-specific resources
        let resource_registry = WalletResourceRegistry::new(grpc_client.clone());

        // Create prompt registry with wallet-specific prompts
        let prompt_registry = WalletPromptRegistry::new();

        // Build the MCP server
        let server = McpServerBuilder::new(config.mcp)
            .with_tool_registry(tool_registry)
            .with_resource_registry(resource_registry)
            .with_prompt_registry(prompt_registry)
            .build()?;

        Ok(Self {
            inner: Box::new(server),
            _grpc_client: grpc_client,
            launched_process,
        })
    }

    /// Resolves once the auto-launched wallet has exited, and never without one. The caller must then shut down:
    /// the gRPC channel would otherwise reconnect to whatever binds the wallet's port next.
    pub async fn launched_wallet_exited(&self) {
        wait_for_exit(self.launched_process.as_deref()).await;
    }

    /// Start the MCP server
    pub async fn start(&self) -> McpResult<()> {
        log::info!("Starting Minotari Wallet MCP Server");
        self.inner.start().await
    }

    /// Stop the MCP server
    #[allow(dead_code)]
    pub async fn stop(&self) -> McpResult<()> {
        log::info!("Stopping Minotari Wallet MCP Server");

        // First, stop any launched processes
        if let Some(ref process_launcher) = self.launched_process {
            log::info!("Stopping launched wallet process...");
            if let Err(e) = process_launcher.stop().await {
                log::warn!("Failed to stop launched wallet: {e}");
            }
        }

        // Then stop the MCP server
        self.inner.stop().await
    }

    /// Create the gRPC clients: one with `timeout` per request for unary reads, and one without for streams and
    /// calls that move funds or change wallet state, which must not be abandoned client-side while the wallet acts
    /// on them. Taken by value so the credential is dropped once built.
    async fn create_grpc_clients(
        endpoint: WalletEndpoint,
        timeout: Duration,
    ) -> McpResult<(WalletGrpcClient<Channel>, WalletGrpcClient<Channel>)> {
        log::info!("Connecting to wallet at: {}", endpoint.url);
        let connect_err = |e| McpError::config_error(format!("Failed to connect to wallet: {e}"));
        let read_client = endpoint
            .builder()
            .timeout(timeout)
            .connect()
            .await
            .map_err(connect_err)?;
        let untimed_client = endpoint.builder().connect().await.map_err(connect_err)?;
        log::info!("Successfully connected to wallet");
        Ok((read_client, untimed_client))
    }

    /// Connect to `endpoint` and verify an authenticated `identify` call succeeds.
    async fn verify_wallet_identify(
        endpoint: &WalletEndpoint,
        timeout_duration: Duration,
    ) -> Result<(), IdentifyProbeError> {
        let probe = async {
            let mut test_client = endpoint
                .builder()
                .connect()
                .await
                .map_err(|e| (tonic::Code::Unavailable, e.to_string()))?;
            test_client
                .identify(minotari_wallet_grpc_client::grpc::GetIdentityRequest {})
                .await
                .map_err(|status| (status.code(), status.to_string()))
        };

        match tokio::time::timeout(timeout_duration, probe).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err((tonic::Code::Unauthenticated, _))) => Err(IdentifyProbeError::Unauthenticated),
            Ok(Err((_, err_str))) => Err(IdentifyProbeError::Failed(err_str)),
            Err(_) => Err(IdentifyProbeError::Timeout),
        }
    }

    /// Probe whether an existing wallet is running and authenticated on the configured port.
    /// Returns `Ok(None)` when nothing accepts TCP connections there. Any listener must pass `identify` with the
    /// configured pin and credentials; otherwise an error is returned and no second wallet is launched.
    async fn probe_existing_wallet(config: &WalletMcpConfig, port: u16) -> McpResult<Option<WalletEndpoint>> {
        let health_monitor = ServiceHealthMonitors::wallet(&config.wallet_grpc.address);
        if health_monitor.check_connectivity().await.status != HealthStatus::Healthy {
            return Ok(None);
        }

        let endpoint = Self::existing_endpoint(config)?;
        let timeout_duration = Duration::from_secs(config.wallet_grpc.timeout_secs.max(1));

        match Self::verify_wallet_identify(&endpoint, timeout_duration).await {
            Ok(()) => {
                log::info!("Wallet already running and authenticated on port {port}");
                Ok(Some(endpoint))
            },
            Err(IdentifyProbeError::Unauthenticated) => Err(McpError::service_unavailable(format!(
                "An orphaned or existing wallet is listening on port {port} with different authentication \
                 credentials. Please stop the existing wallet process or provide matching credentials via \
                 MINOTARI_WALLET_GRPC_USERNAME and MINOTARI_WALLET_GRPC_PASSWORD (or --wallet-grpc-password-file)."
            ))),
            Err(IdentifyProbeError::Timeout) => Err(McpError::service_unavailable(format!(
                "A wallet is listening on port {port} but did not answer the identify check within {}s; refusing to \
                 auto-launch a second wallet.",
                timeout_duration.as_secs()
            ))),
            Err(IdentifyProbeError::Failed(err_str)) => Err(McpError::service_unavailable(format!(
                "A service is listening on port {port} but failed the authenticated wallet identify check: {err_str}"
            ))),
        }
    }

    /// Auto-launch wallet if configured and not running; otherwise use the configured wallet
    async fn resolve_endpoint(config: &mut WalletMcpConfig, cli: &Cli) -> McpResult<WalletEndpoint> {
        if config.should_auto_launch_wallet() {
            Self::ensure_wallet_running(config, cli).await
        } else {
            Self::existing_endpoint(config)
        }
    }

    /// The endpoint for a wallet already listening or run separately at the configured address
    fn existing_endpoint(config: &WalletMcpConfig) -> McpResult<WalletEndpoint> {
        let endpoint = WalletEndpoint::configured(config)?;
        if endpoint.tls_ca.is_none() {
            let credentials = match endpoint.auth {
                GrpcAuthentication::Basic { .. } => "; the gRPC credentials are sent unencrypted to whatever holds it",
                GrpcAuthentication::None => "",
            };
            log::warn!(
                "Using the wallet at {} without verifying its identity: anything bound to that port is \
                 trusted{credentials}. Set --wallet-grpc-tls-ca-path (MINOTARI_WALLET_GRPC_TLS_CA_PATH) to verify it.",
                endpoint.url
            );
        }
        Ok(endpoint)
    }

    /// Prepare the auto-launched wallet's TLS and return the CA to pin. Unless the operator configured a CA, a
    /// fresh identity is written to the wallet's config dir every run and the CA is kept in memory only.
    fn prepare_launch_tls(
        config: &WalletMcpConfig,
        cli: &Cli,
        env_vars: &mut HashMap<String, String>,
    ) -> McpResult<Certificate> {
        env_vars.insert("TARI_WALLET__GRPC_TLS_ENABLED".to_string(), "true".to_string());
        if let Some(path) = &config.wallet_grpc.tls_ca_path {
            return read_ca(path);
        }
        // The client always pins the domain 127.0.0.1; the CA key is zeroized when dropped here, unused
        let (ca, _ca_key, cert, key) = generate_self_signed_certs(vec!["127.0.0.1".to_string()])
            .map_err(|e| McpError::server_error(format!("Failed to generate wallet TLS certificate: {e}")))?;
        let dir = Self::launch_config_dir(cli)?;
        write_tls_identity(&dir, &cert, &key).map_err(|e| {
            McpError::server_error(format!(
                "Failed to write wallet TLS identity to '{}': {e}",
                dir.display()
            ))
        })?;
        // Point the wallet at the dir holding the pair just written
        env_vars.insert(
            "TARI_WALLET__CONFIG_DIR".to_string(),
            dir.to_string_lossy().into_owned(),
        );
        Ok(Certificate::from_pem(ca))
    }

    /// A config dir only the launched wallet uses, so the operator's own `config/wallet` TLS files are never touched
    fn launch_config_dir(cli: &Cli) -> McpResult<PathBuf> {
        std::path::absolute(cli.common.get_base_path().join("config").join("mcp_wallet"))
            .map_err(|e| McpError::server_error(format!("Failed to resolve wallet config dir: {e}")))
    }

    /// Extract the bound gRPC address reported by an auto-launched console wallet on stdout.
    pub(crate) fn extract_reported_grpc_address(output: &[String], require_loopback: bool) -> Option<SocketAddr> {
        const PREFIX: &str = "STDOUT: Minotari Console Wallet gRPC listening on ";
        output.iter().find_map(|line| {
            let addr: SocketAddr = line.strip_prefix(PREFIX)?.trim().parse().ok()?;
            (addr.port() != 0 && (!require_loopback || addr.ip().is_loopback())).then_some(addr)
        })
    }

    /// The pinned endpoint for the port the launched wallet reported, if it has reported one
    fn reported_endpoint(
        output: &[String],
        require_loopback: bool,
        tls_ca: &Certificate,
        config: &WalletMcpConfig,
    ) -> Option<WalletEndpoint> {
        let bound_addr = Self::extract_reported_grpc_address(output, require_loopback)?;
        Some(WalletEndpoint::launched(
            bound_addr,
            tls_ca.clone(),
            config.wallet_grpc.authentication.clone(),
        ))
    }

    /// One readiness check of the launched wallet: `Ok(None)` when it is ready, `Ok(Some(failure))` to retry, or an
    /// error that must stop it (it rejected the per-run credential, or answered a call without credentials)
    async fn check_launched_wallet(endpoint: &WalletEndpoint, timeout_duration: Duration) -> McpResult<Option<String>> {
        let rejected =
            |what: &str| McpError::service_unavailable(format!("Auto-launched wallet on {} {what}", endpoint.url));
        // The anonymous call's outcome once the authenticated call passes; otherwise the authenticated failure
        let outcome = match Self::verify_wallet_identify(endpoint, timeout_duration).await {
            Ok(()) => Self::verify_wallet_identify(&endpoint.anonymous(), timeout_duration).await,
            Err(IdentifyProbeError::Unauthenticated) => {
                return Err(rejected("rejected gRPC authentication credentials"));
            },
            Err(e) => Err(e),
        };
        match outcome {
            Err(IdentifyProbeError::Unauthenticated) => Ok(None),
            // Only a call that succeeds without credentials shows the wallet does not enforce authentication; a
            // timeout, transport failure or other status proves nothing, so it is retried
            Ok(()) => Err(rejected("did not enforce gRPC authentication")),
            Err(IdentifyProbeError::Timeout) => Ok(Some(format!("identify timed out after {timeout_duration:?}"))),
            Err(IdentifyProbeError::Failed(err)) => Ok(Some(err)),
        }
    }

    /// Logs the launched wallet's identify failure when it differs from the previous one, and keeps it for the final
    /// error
    fn note_launch_failure(last_failure: &mut Option<String>, url: &str, failure: String) {
        if last_failure.as_ref() != Some(&failure) {
            log::warn!("Auto-launched wallet on {url} failed identify: {failure}");
            *last_failure = Some(failure);
        }
    }

    /// Ensure wallet is running, auto-launch if needed
    async fn ensure_wallet_running(config: &mut WalletMcpConfig, cli: &Cli) -> McpResult<WalletEndpoint> {
        // Extract port from gRPC address
        let port = CliIntegrationUtils::extract_port_from_address(&config.wallet_grpc.address).unwrap_or(18143);

        if let Some(endpoint) = Self::probe_existing_wallet(config, port).await? {
            return Ok(endpoint);
        }

        log::info!("Wallet not detected, auto-launching...");

        // Extract proper CLI configuration and arguments
        let launch_config = cli.extract_launch_config();
        let (wallet_args, mut env_vars) = Self::prepare_auto_launch_params(config, cli);
        let tls_ca = Self::prepare_launch_tls(config, cli, &mut env_vars)?;

        // Have the child bind its own OS-assigned port (127.0.0.1:0) and report it back on stdout,
        // unless an explicit alternative gRPC address was configured.
        let grpc_address = cli
            .wallet_alt_grpc_address
            .clone()
            .unwrap_or_else(|| "127.0.0.1:0".to_string());

        let (launcher, mut status_rx) = TariProcessLauncher::launch_wallet(
            launch_config.base_path,
            launch_config.config_path,
            launch_config.network,
            grpc_address,
            wallet_args,
            env_vars,
        )
        .await?;

        let launcher = Arc::new(launcher);
        let launcher_for_background = launcher.clone();

        // Start launcher in background
        let launcher_handle = tokio::spawn(async move {
            match launcher_for_background.launch().await {
                Ok(result) => {
                    log::info!("Wallet launched successfully: {result:?}");
                    // Keep the launcher alive to maintain the process
                    loop {
                        if !launcher_for_background.is_running().await {
                            log::warn!("Wallet process has stopped");
                            break;
                        }
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                },
                Err(e) => {
                    log::error!("Failed to launch wallet: {e}");
                },
            }
        });

        // Wait up to 10 minutes for the launched wallet to report its port and pass identify
        const STARTUP_TIMEOUT: Duration = Duration::from_secs(600);
        let start = tokio::time::Instant::now();
        let configured_timeout = Duration::from_secs(config.wallet_grpc.timeout_secs.max(1));
        let require_loopback = cli.wallet_alt_grpc_address.is_none();
        let mut last_failure: Option<String> = None;

        while start.elapsed() < STARTUP_TIMEOUT {
            // Check launcher status
            while let Ok(status) = status_rx.try_recv() {
                log::debug!("Launcher status: {status:?}");
                if let ProcessLaunchStatus::Failed(err) = status {
                    launcher_handle.abort();
                    return Err(McpError::server_error(format!("Failed to start wallet: {err}")));
                }
            }

            let output = launcher.get_captured_output().await;
            if let Some(mut endpoint) = Self::reported_endpoint(&output, require_loopback, &tls_ca, config) {
                let remaining = STARTUP_TIMEOUT.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    break;
                }
                let identify_timeout = configured_timeout.min(remaining);

                match Self::check_launched_wallet(&endpoint, identify_timeout).await {
                    Ok(None) => {
                        log::info!("Wallet is now running and authenticated on {}", endpoint.url);
                        endpoint.launched = Some(launcher);
                        return Ok(endpoint);
                    },
                    Ok(Some(failure)) => Self::note_launch_failure(&mut last_failure, &endpoint.url, failure),
                    Err(e) => {
                        drop(launcher.stop().await);
                        launcher_handle.abort();
                        return Err(e);
                    },
                }
            }

            if launcher.get_pid().await.is_some() && !launcher.is_running().await {
                launcher_handle.abort();
                let output_summary = if output.is_empty() {
                    "No output captured".to_string()
                } else {
                    output.join("\n")
                };
                return Err(McpError::server_error(format!(
                    "Auto-launched wallet exited before passing identify check. Output:\n{output_summary}"
                )));
            }

            tokio::time::sleep(Duration::from_secs(1)).await;
        }

        drop(launcher.stop().await);
        launcher_handle.abort();
        Err(McpError::server_error(format!(
            "Wallet failed to report a bound gRPC port and pass identify within timeout; last failure: {}",
            last_failure.as_deref().unwrap_or("no port reported")
        )))
    }

    /// Prepare launch args and environment variables for the spawned wallet process.
    /// Credentials are intentionally placed into environment variables (never argv / args)
    /// to prevent credential leakage via /proc/<pid>/cmdline and avoid CLI override parsing issues.
    pub(crate) fn prepare_auto_launch_params(
        config: &mut WalletMcpConfig,
        cli: &Cli,
    ) -> (Vec<String>, HashMap<String, String>) {
        let wallet_args = cli.extract_wallet_args();
        let mut env_vars = HashMap::new();

        // Pass wallet password via MINOTARI_WALLET_PASSWORD environment variable
        if let Some(ref password) = config.wallet_grpc.wallet_password {
            env_vars.insert(
                "MINOTARI_WALLET_PASSWORD".to_string(),
                String::from_utf8_lossy(password.reveal()).to_string(),
            );
        }

        // The launched wallet always gets a per-run credential, via environment variables to avoid leaking it in
        // argv / ps. Configured ones may be known to other clients or sent to an unverified listener in an earlier run.
        // Emit `TARI_WALLET__GRPC_CREDENTIALS` so the per-run credential takes precedence over any `grpc_credentials`
        // list configured in the wallet's config.toml.
        let random_user = "mcp_wallet";
        let random_password = Uuid::new_v4().to_string();
        let creds_json = serde_json::json!([{
            "username": random_user,
            "password": random_password,
        }])
        .to_string();
        env_vars.insert("TARI_WALLET__GRPC_CREDENTIALS".to_string(), creds_json);
        config.wallet_grpc.authentication = GrpcAuthentication::Basic {
            username: random_user.to_string(),
            password: SafePassword::from(random_password),
        };

        (wallet_args, env_vars)
    }

    /// Run startup diagnostics for troubleshooting
    #[allow(dead_code)]
    pub async fn run_diagnostics(config: &WalletMcpConfig, cli: &Cli) -> String {
        let launch_config = cli.extract_launch_config();

        let diagnostics = StartupDiagnostics::new()
            .with_base_path(launch_config.base_path)
            .with_config_path(launch_config.config_path)
            .with_wallet_grpc_address(config.wallet_grpc.address.clone());

        let results = diagnostics.run_diagnostics().await;
        diagnostics.format_diagnostic_report(&results)
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use log::Level;
    use tari_common_types::grpc_authentication::GrpcCredential;
    use tokio::net::TcpListener;

    use super::*;
    use crate::{
        cli::tests::with_captured_logs,
        config::{GRPC_PASSWORD_ENV, WALLET_PASSWORD_ENV},
    };

    /// A per-run style identity for tests: `(ca, server cert, server key)`.
    fn test_certs() -> (String, String, String) {
        let (ca, _, cert, key) = generate_self_signed_certs(vec!["127.0.0.1".to_string()]).unwrap();
        (ca, cert, key.to_string())
    }

    fn temp_dir() -> PathBuf {
        std::env::temp_dir().join(format!("tari_mcp_wallet_srv_{}", Uuid::new_v4()))
    }

    fn config_for(args: &[&str]) -> (Cli, WalletMcpConfig) {
        let cli = Cli::try_parse_from([&["minotari_mcp_wallet"], args].concat()).unwrap();
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        (cli, config)
    }

    /// Writes a fresh CA PEM that `read_ca` accepts whatever the umask
    fn write_ca(path: &Path) {
        std::fs::write(path, test_certs().0).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn test_auto_launch_credentials_in_env_not_argv() {
        let base = temp_dir();
        let cli = Cli::try_parse_from(["minotari_mcp_wallet", "--base-path", base.to_str().unwrap()]).unwrap();
        let env_fn = |key: &str| (key == WALLET_PASSWORD_ENV).then(|| "test_wallet_auth".to_string());
        let mut config = WalletMcpConfig::load_with_env(&cli, env_fn).unwrap();
        let (args, mut env_vars) = WalletMcpServer::prepare_auto_launch_params(&mut config, &cli);
        WalletMcpServer::prepare_launch_tls(&config, &cli, &mut env_vars).unwrap();
        drop(std::fs::remove_dir_all(&base));

        assert!(!env_vars.contains_key("TARI_WALLET__GRPC_AUTHENTICATION__USERNAME"));
        assert!(!env_vars.contains_key("TARI_WALLET__GRPC_AUTHENTICATION__PASSWORD"));
        let creds_raw = env_vars
            .get("TARI_WALLET__GRPC_CREDENTIALS")
            .expect("expected TARI_WALLET__GRPC_CREDENTIALS in env");
        let parsed: Vec<GrpcCredential> = serde_json::from_str(creds_raw).unwrap();
        assert_eq!(parsed.len(), 1);
        let cred = parsed.first().unwrap();
        let grpc_password = std::str::from_utf8(cred.password.reveal()).unwrap();
        assert!(!grpc_password.is_empty());

        // Args must NOT contain any passwords or credentials
        for arg in &args {
            assert!(!arg.contains("test_wallet_auth"));
            assert!(!arg.contains("mcp_wallet"));
            assert!(!arg.contains(grpc_password));
            assert_ne!(arg, "-p");
            assert_ne!(arg, "--password");
        }
        assert_eq!(
            env_vars.get("TARI_WALLET__GRPC_TLS_ENABLED").map(String::as_str),
            Some("true")
        );

        // Env vars must contain the wallet password
        assert_eq!(
            env_vars.get("MINOTARI_WALLET_PASSWORD"),
            Some(&"test_wallet_auth".to_string())
        );

        // Env vars must contain generated gRPC authentication
        assert_eq!(cred.username, "mcp_wallet");

        // Config should have been updated to GrpcAuthentication::Basic with the same per-run credential
        match &config.wallet_grpc.authentication {
            GrpcAuthentication::Basic { username, password } => {
                assert_eq!(username, "mcp_wallet");
                assert_eq!(password.reveal(), cred.password.reveal());
            },
            GrpcAuthentication::None => panic!("expected GrpcAuthentication::Basic"),
        }
    }

    #[test]
    fn test_auto_launch_ignores_configured_grpc_auth() {
        const CONFIGURED_GRPC_AUTH: &str = "test_grpc_auth";
        let cli = Cli::try_parse_from(["minotari_mcp_wallet", "--wallet-grpc-username", "custom_admin"]).unwrap();
        let env_fn = |key: &str| (key == GRPC_PASSWORD_ENV).then(|| CONFIGURED_GRPC_AUTH.to_string());
        let mut config = WalletMcpConfig::load_with_env(&cli, env_fn).unwrap();
        let (args, env_vars) = WalletMcpServer::prepare_auto_launch_params(&mut config, &cli);

        for arg in &args {
            assert!(!arg.contains(CONFIGURED_GRPC_AUTH));
            assert!(!arg.contains("custom_admin"));
            assert_ne!(arg, "-p");
        }

        // The launched wallet and the endpoint pinned to it use a per-run credential, not the configured one
        assert!(!env_vars.contains_key("TARI_WALLET__GRPC_AUTHENTICATION__USERNAME"));
        assert!(!env_vars.contains_key("TARI_WALLET__GRPC_AUTHENTICATION__PASSWORD"));
        let creds_raw = env_vars
            .get("TARI_WALLET__GRPC_CREDENTIALS")
            .expect("expected TARI_WALLET__GRPC_CREDENTIALS in env");
        let parsed: Vec<GrpcCredential> = serde_json::from_str(creds_raw).unwrap();
        assert_eq!(parsed.len(), 1);
        let launched_credential = parsed.first().unwrap();
        assert_eq!(launched_credential.username, "mcp_wallet");
        assert!(!launched_credential.password.reveal().is_empty());
        assert_ne!(
            launched_credential.password.reveal().as_slice(),
            CONFIGURED_GRPC_AUTH.as_bytes()
        );

        let output = vec!["STDOUT: Minotari Console Wallet gRPC listening on 127.0.0.1:49215".to_string()];
        let tls_ca = Certificate::from_pem(test_certs().0);
        let endpoint = WalletMcpServer::reported_endpoint(&output, true, &tls_ca, &config).unwrap();
        match endpoint.auth {
            GrpcAuthentication::Basic {
                username,
                password: endpoint_password,
            } => {
                assert_eq!(username, "mcp_wallet");
                assert_eq!(endpoint_password.reveal(), launched_credential.password.reveal());
            },
            GrpcAuthentication::None => panic!("the launched endpoint must authenticate"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn group_or_world_writable_ca_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let ca_path = dir.join("wallet_ca.pem");
        write_ca(&ca_path);

        std::fs::set_permissions(&ca_path, std::fs::Permissions::from_mode(0o664)).unwrap();
        let group_writable = read_ca(&ca_path).err().map(|e| e.to_string());
        std::fs::set_permissions(&ca_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let read_only = read_ca(&ca_path).is_ok();
        drop(std::fs::remove_dir_all(&dir));

        let err = group_writable.expect("a group-writable CA must be refused");
        assert!(err.contains("chmod go-w"), "{err}");
        assert!(read_only);
    }

    #[test]
    fn test_extract_reported_grpc_address() {
        let output = vec![
            "STDOUT: Minotari Console Wallet running... (gRPC mode started)".to_string(),
            "STDOUT: Minotari Console Wallet gRPC listening on 127.0.0.1:49215".to_string(),
        ];
        let expected: SocketAddr = "127.0.0.1:49215".parse().unwrap();
        assert_eq!(
            WalletMcpServer::extract_reported_grpc_address(&output, true),
            Some(expected)
        );

        // Reject STDERR lines, mid-line markers, invalid socket addresses, and non-loopback when required
        let stderr_or_midline = vec![
            "STDERR: Minotari Console Wallet gRPC listening on 127.0.0.1:49215".to_string(),
            "STDOUT: peer: Minotari Console Wallet gRPC listening on 127.0.0.1:49215".to_string(),
            "STDOUT: Minotari Console Wallet gRPC listening on invalid".to_string(),
        ];
        assert_eq!(
            WalletMcpServer::extract_reported_grpc_address(&stderr_or_midline, true),
            None
        );

        let remote_line = "STDOUT: Minotari Console Wallet gRPC listening on 192.168.1.10:49215".to_string();
        let external_addr_output = vec![remote_line];
        let remote: SocketAddr = "192.168.1.10:49215".parse().unwrap();
        assert_eq!(
            WalletMcpServer::extract_reported_grpc_address(&external_addr_output, true),
            None
        );
        assert_eq!(
            WalletMcpServer::extract_reported_grpc_address(&external_addr_output, false),
            Some(remote)
        );
    }

    #[test]
    fn launched_endpoint_uses_reported_port_not_configured_address() {
        let (_cli, config) = config_for(&["--wallet-grpc-address", "127.0.0.1:18143"]);
        let (ca, _, _) = test_certs();
        let tls_ca = Certificate::from_pem(ca);
        assert!(WalletMcpServer::reported_endpoint(&[], true, &tls_ca, &config).is_none());

        let output = vec!["STDOUT: Minotari Console Wallet gRPC listening on 127.0.0.1:49215".to_string()];
        let endpoint = WalletMcpServer::reported_endpoint(&output, true, &tls_ca, &config).unwrap();

        assert_eq!(endpoint.url, "https://127.0.0.1:49215");
        assert!(!endpoint.url.contains(&config.wallet_grpc.address));
        assert!(endpoint.tls_ca.is_some());
        assert_eq!(endpoint.domain.as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn existing_listener_without_pin_or_credentials_is_plaintext_and_warns() {
        let (_cli, config) = config_for(&["--wallet-grpc-address", "127.0.0.1:18143"]);
        let (endpoint, logs) = with_captured_logs(|| WalletMcpServer::existing_endpoint(&config).unwrap());
        assert_eq!(endpoint.url, "http://127.0.0.1:18143");
        assert!(endpoint.tls_ca.is_none());
        let warning = logs
            .iter()
            .find(|(lvl, _)| *lvl == Level::Warn)
            .map(|(_, m)| m)
            .unwrap();
        assert!(warning.contains("without verifying its identity"), "{warning}");
        assert!(warning.contains("MINOTARI_WALLET_GRPC_TLS_CA_PATH"), "{warning}");
        assert!(!warning.contains("unencrypted"), "{warning}");

        // Credentials without a CA are still used, but go to whatever holds the port
        let cli = Cli::try_parse_from([
            "minotari_mcp_wallet",
            "--wallet-grpc-address",
            "127.0.0.1:18143",
            "--wallet-grpc-username",
            "admin",
        ])
        .unwrap();
        let env_fn = |key: &str| (key == GRPC_PASSWORD_ENV).then(|| "secret".to_string());
        let mut config = WalletMcpConfig::load_with_env(&cli, env_fn).unwrap();
        // An externally run wallet (auto-launch off) gets the same warning
        config.wallet_grpc.auto_launch = false;
        let (endpoint, logs) = with_captured_logs(|| {
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let Ok(endpoint) = runtime.block_on(WalletMcpServer::resolve_endpoint(&mut config, &cli)) else {
                panic!("an externally run wallet must resolve to the configured endpoint");
            };
            endpoint
        });
        assert!(matches!(endpoint.auth, GrpcAuthentication::Basic { .. }));
        let warning = logs
            .iter()
            .find(|(lvl, _)| *lvl == Level::Warn)
            .map(|(_, m)| m)
            .unwrap();
        assert!(warning.contains("credentials are sent unencrypted"), "{warning}");
        assert!(warning.contains("without verifying its identity"), "{warning}");
        assert!(!warning.contains("secret"), "{warning}");
    }

    #[test]
    fn existing_listener_with_ca_is_pinned_https() {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let ca_path = dir.join("wallet_ca.pem");
        write_ca(&ca_path);
        let (_cli, config) = config_for(&[
            "--wallet-grpc-address",
            "localhost:18143",
            "--wallet-grpc-tls-ca-path",
            ca_path.to_str().unwrap(),
        ]);
        let (endpoint, logs) = with_captured_logs(|| WalletMcpServer::existing_endpoint(&config).unwrap());
        drop(std::fs::remove_dir_all(&dir));
        assert_eq!(endpoint.url, "https://localhost:18143");
        assert!(endpoint.tls_ca.is_some());
        assert_eq!(endpoint.domain.as_deref(), Some("localhost"));
        assert!(logs.iter().all(|(lvl, _)| *lvl != Level::Warn), "{logs:?}");
    }

    #[test]
    fn plaintext_to_remote_host_needs_allow_insecure() {
        let (_cli, config) = config_for(&["--wallet-grpc-address", "192.168.1.10:18143"]);
        let Err(err) = WalletEndpoint::configured(&config) else {
            panic!("plaintext to a remote host must be refused");
        };
        assert!(err.to_string().contains("Refusing plaintext"), "{err}");

        let (_cli, config) = config_for(&[
            "--wallet-grpc-address",
            "192.168.1.10:18143",
            "--wallet-grpc-allow-insecure",
        ]);
        let endpoint = WalletEndpoint::configured(&config).unwrap();
        assert_eq!(endpoint.url, "http://192.168.1.10:18143");
        assert!(endpoint.allow_insecure);
    }

    #[test]
    fn launch_tls_writes_owner_only_identity_and_keeps_ca_in_memory() {
        let base = temp_dir();
        let (cli, config) = config_for(&["--base-path", base.to_str().unwrap()]);
        let mut env_vars = HashMap::new();
        WalletMcpServer::prepare_launch_tls(&config, &cli, &mut env_vars).unwrap();
        let dir = WalletMcpServer::launch_config_dir(&cli).unwrap();
        let first_key = std::fs::read(dir.join("server.key")).unwrap();
        WalletMcpServer::prepare_launch_tls(&config, &cli, &mut env_vars).unwrap();

        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        files.sort();
        assert_eq!(files, ["server.key", "server.pem"]);
        assert_ne!(
            std::fs::read(dir.join("server.key")).unwrap(),
            first_key,
            "key must be fresh every run"
        );
        assert_eq!(
            env_vars.get("TARI_WALLET__CONFIG_DIR"),
            Some(&dir.to_string_lossy().into_owned())
        );
        #[cfg(unix)]
        {
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&dir.join("server.pem")), 0o600);
            assert_eq!(mode(&dir.join("server.key")), 0o600);
        }
        drop(std::fs::remove_dir_all(&base));
    }

    #[cfg(unix)]
    #[test]
    fn launch_tls_tightens_an_existing_dir_and_replaces_loose_files() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let base = temp_dir();
        let (cli, config) = config_for(&["--base-path", base.to_str().unwrap()]);
        let dir = WalletMcpServer::launch_config_dir(&cli).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let key_path = dir.join("server.key");
        std::fs::write(&key_path, "old").unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let old_inode = std::fs::metadata(&key_path).unwrap().ino();

        WalletMcpServer::prepare_launch_tls(&config, &cli, &mut HashMap::new()).unwrap();
        let (dir_mode, key_mode) = (mode(&dir), mode(&key_path));
        let new_inode = std::fs::metadata(&key_path).unwrap().ino();
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        files.sort();
        drop(std::fs::remove_dir_all(&base));
        assert_eq!(dir_mode, 0o700);
        assert_eq!(key_mode, 0o600);
        // A descriptor opened on the old, loose file must not see the new key
        assert_ne!(new_inode, old_inode);
        assert_eq!(files, ["server.key", "server.pem"], "no temp files left behind");
        assert!(dir.ends_with("config/mcp_wallet"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wait_for_exit_resolves_only_once_the_launched_wallet_exits() {
        assert!(
            tokio::time::timeout(Duration::from_millis(200), wait_for_exit(None))
                .await
                .is_err()
        );

        let launch_config = minotari_mcp_common::LaunchConfigBuilder::new()
            .with_executable(PathBuf::from("sh"))
            .with_args(vec!["-c".to_string(), "sleep 1".to_string()])
            .with_health_check(minotari_mcp_common::HealthCheckConfig {
                grpc_endpoint: "http://127.0.0.1:0".to_string(),
                initial_delay: Duration::ZERO,
                check_interval: Duration::from_secs(1),
                max_wait_time: Duration::from_secs(1),
            })
            .build()
            .unwrap();
        let (launcher, _status) = ProcessLauncher::new(launch_config);
        launcher.launch().await.unwrap();
        assert!(launcher.is_running().await);
        assert!(
            tokio::time::timeout(Duration::from_secs(10), wait_for_exit(Some(&launcher)))
                .await
                .is_ok()
        );
    }

    #[test]
    fn launch_tls_with_operator_ca_writes_nothing() {
        let base = temp_dir();
        std::fs::create_dir_all(&base).unwrap();
        let ca_path = base.join("operator_ca.pem");
        write_ca(&ca_path);
        let (cli, config) = config_for(&[
            "--base-path",
            base.to_str().unwrap(),
            "--wallet-grpc-tls-ca-path",
            ca_path.to_str().unwrap(),
        ]);
        let mut env_vars = HashMap::new();
        WalletMcpServer::prepare_launch_tls(&config, &cli, &mut env_vars).unwrap();
        let config_dir_exists = WalletMcpServer::launch_config_dir(&cli).unwrap().exists();
        drop(std::fs::remove_dir_all(&base));
        assert!(!config_dir_exists);
        assert!(!env_vars.contains_key("TARI_WALLET__CONFIG_DIR"));
        assert_eq!(
            env_vars.get("TARI_WALLET__GRPC_TLS_ENABLED").map(String::as_str),
            Some("true")
        );
    }

    /// How the test wallet answers a call
    #[derive(Clone, Copy)]
    enum Reply {
        Never,
        Identity,
        Status(tonic::Code),
    }

    /// Answers calls with an `authorization` header with `authed`, and calls without one with `anonymous`
    #[derive(Clone)]
    struct FakeWallet {
        authed: Reply,
        anonymous: Reply,
    }

    impl tonic::server::NamedService for FakeWallet {
        const NAME: &'static str = "tari.rpc.Wallet";
    }

    impl tonic::codegen::Service<tonic::codegen::http::Request<tonic::body::Body>> for FakeWallet {
        type Error = std::convert::Infallible;
        type Future = tonic::codegen::BoxFuture<Self::Response, Self::Error>;
        type Response = tonic::codegen::http::Response<tonic::body::Body>;

        fn poll_ready(&mut self, _cx: &mut std::task::Context<'_>) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn call(&mut self, req: tonic::codegen::http::Request<tonic::body::Body>) -> Self::Future {
            let reply = if req.headers().contains_key("authorization") {
                self.authed
            } else {
                self.anonymous
            };
            match reply {
                Reply::Never => Box::pin(std::future::pending()),
                Reply::Identity => Box::pin(async move {
                    let mut grpc = tonic::server::Grpc::new(tonic::codec::ProstCodec::default());
                    Ok(grpc.unary(IdentityService, req).await)
                }),
                Reply::Status(code) => {
                    let response = tonic::Status::new(code, "fake").into_http();
                    Box::pin(async move { Ok(response) })
                },
            }
        }
    }

    struct IdentityService;

    impl tonic::server::UnaryService<minotari_wallet_grpc_client::grpc::GetIdentityRequest> for IdentityService {
        type Future = tonic::codegen::BoxFuture<tonic::Response<Self::Response>, tonic::Status>;
        type Response = minotari_wallet_grpc_client::grpc::GetIdentityResponse;

        fn call(
            &mut self,
            _req: tonic::Request<minotari_wallet_grpc_client::grpc::GetIdentityRequest>,
        ) -> Self::Future {
            Box::pin(async { Ok(tonic::Response::new(Self::Response::default())) })
        }
    }

    async fn spawn_fake_wallet(tls: Option<tonic::transport::Identity>, authed: Reply, anonymous: Reply) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut server = tonic::transport::Server::builder();
        if let Some(identity) = tls {
            server = server
                .tls_config(tonic::transport::ServerTlsConfig::new().identity(identity))
                .unwrap();
        }
        tokio::spawn(
            server
                .add_routes(tonic::service::Routes::new(FakeWallet { authed, anonymous }))
                .serve_with_incoming(tonic::transport::server::TcpIncoming::from(listener)),
        );
        addr
    }

    #[tokio::test]
    async fn timeout_secs_bounds_reads_but_not_streams_or_spends() {
        let addr = spawn_fake_wallet(None, Reply::Never, Reply::Never).await;
        let (_cli, config) = config_for(&["--wallet-grpc-address", &addr.to_string(), "--wallet-grpc-timeout", "1"]);
        let endpoint = WalletEndpoint::configured(&config).unwrap();
        let timeout = Duration::from_secs(config.wallet_grpc.timeout_secs);
        let (read_client, untimed_client) = WalletMcpServer::create_grpc_clients(endpoint, timeout).await.unwrap();
        let limits = Arc::new(SpendLimits::new(
            config.security.spend_budget,
            config.security.max_fee_per_gram,
        ));
        let registry = WalletToolRegistry::new(Arc::new(read_client), Arc::new(untimed_client), true, limits);

        let read = tokio::time::timeout(
            Duration::from_secs(10),
            registry.execute_tool("get_balance", serde_json::json!({})),
        )
        .await;
        assert!(read.expect("timeout_secs must end a read").is_err());

        for (tool, params) in [
            ("cancel_transaction", serde_json::json!({ "tx_id": 1 })),
            ("get_completed_transactions", serde_json::json!({})),
        ] {
            let call = tokio::time::timeout(Duration::from_secs(3), registry.execute_tool(tool, params)).await;
            assert!(call.is_err(), "{tool} must not be cut by timeout_secs");
        }
    }

    #[tokio::test]
    async fn launched_wallet_readiness_requires_enforced_authentication() {
        let auth = GrpcAuthentication::Basic {
            username: "mcp_wallet".to_string(),
            password: SafePassword::from("per-run"),
        };
        let unauthenticated = Reply::Status(tonic::Code::Unauthenticated);
        for (authed, anonymous, expected) in [
            (Reply::Identity, unauthenticated, Ok(())),
            (
                Reply::Identity,
                Reply::Identity,
                Err("did not enforce gRPC authentication"),
            ),
            (Reply::Identity, Reply::Status(tonic::Code::Unimplemented), Ok(())),
            (
                unauthenticated,
                unauthenticated,
                Err("rejected gRPC authentication credentials"),
            ),
            (Reply::Identity, Reply::Never, Ok(())),
        ] {
            let (ca, cert, key) = test_certs();
            let addr =
                spawn_fake_wallet(Some(tonic::transport::Identity::from_pem(cert, key)), authed, anonymous).await;
            let endpoint = WalletEndpoint::launched(addr, Certificate::from_pem(ca), auth.clone());
            let result = WalletMcpServer::check_launched_wallet(&endpoint, Duration::from_secs(1)).await;
            match (result, expected) {
                // Anything but a refused or successful anonymous call is retried, not stopped
                (Ok(retry), Ok(())) => assert_eq!(
                    retry.is_some(),
                    !matches!(anonymous, Reply::Status(tonic::Code::Unauthenticated))
                ),
                (Err(err), Err(text)) => assert!(err.to_string().contains(text), "{err}"),
                (result, expected) => panic!("expected {expected:?}, got {:?}", result.map_err(|e| e.to_string())),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn ca_must_be_owned_by_the_user_or_root_and_not_group_or_world_writable() {
        let me = 1000;
        assert_eq!(ca_file_problem(me, 0o100644, me), None);
        assert_eq!(ca_file_problem(0, 0o100600, me), None);
        let other = ca_file_problem(1001, 0o100644, me).unwrap();
        assert!(other.contains("owned by uid 1001"), "{other}");
        for mode in [0o100664, 0o100646] {
            let writable = ca_file_problem(me, mode, me).unwrap();
            assert!(writable.contains("chmod go-w"), "{writable}");
        }
    }

    #[tokio::test]
    async fn launched_endpoint_accepts_only_the_pinned_identity() {
        let (ca, cert, key) = test_certs();
        let addr = spawn_fake_wallet(
            Some(tonic::transport::Identity::from_pem(cert, key)),
            Reply::Never,
            Reply::Never,
        )
        .await;

        let pinned = WalletEndpoint::launched(addr, Certificate::from_pem(ca), GrpcAuthentication::None);
        assert!(pinned.builder().connect().await.is_ok());

        let (other_ca, _, _) = test_certs();
        let wrong = WalletEndpoint::launched(addr, Certificate::from_pem(other_ca), GrpcAuthentication::None);
        assert!(wrong.builder().connect().await.is_err());
    }

    /// Probes `addr` with a configured CA that did not sign the listener's certificate (if it has one)
    async fn probe_with_configured_ca(addr: SocketAddr) -> McpResult<Option<WalletEndpoint>> {
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let ca_path = dir.join("wallet_ca.pem");
        write_ca(&ca_path);
        let (_cli, config) = config_for(&[
            "--wallet-grpc-address",
            &addr.to_string(),
            "--wallet-grpc-tls-ca-path",
            ca_path.to_str().unwrap(),
            "--wallet-grpc-timeout",
            "1",
        ]);
        let result = WalletMcpServer::probe_existing_wallet(&config, addr.port()).await;
        drop(std::fs::remove_dir_all(&dir));
        result
    }

    #[tokio::test]
    async fn probe_existing_wallet_rejects_a_different_ca() {
        let (_, cert, key) = test_certs();
        let addr = spawn_fake_wallet(
            Some(tonic::transport::Identity::from_pem(cert, key)),
            Reply::Never,
            Reply::Never,
        )
        .await;
        let Err(err) = probe_with_configured_ca(addr).await else {
            panic!("a wallet signed by another CA must be refused");
        };
        assert!(
            err.to_string()
                .contains("failed the authenticated wallet identify check"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn probe_existing_wallet_with_ca_does_not_fall_back_to_plaintext() {
        let addr = spawn_fake_wallet(None, Reply::Never, Reply::Never).await;
        let Err(err) = probe_with_configured_ca(addr).await else {
            panic!("a plaintext listener must be refused when a CA is configured");
        };
        assert!(
            err.to_string()
                .contains("failed the authenticated wallet identify check"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn probe_existing_wallet_errors_on_stalled_or_non_wallet_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // Hold accepted sockets open without speaking HTTP/2 so identify times out
        let accept_task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });

        let cli = Cli::try_parse_from([
            "minotari_mcp_wallet",
            "--wallet-grpc-address",
            &addr.to_string(),
            "--wallet-grpc-timeout",
            "1",
        ])
        .unwrap();
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();

        let Err(err) = WalletMcpServer::probe_existing_wallet(&config, addr.port()).await else {
            panic!("a stalled listener must not be adopted");
        };
        let err = err.to_string();
        assert!(
            err.contains(&format!("listening on port {}", addr.port())),
            "Expected listening-port error, got: {err}"
        );
        accept_task.abort();
    }
}
