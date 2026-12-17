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
    io::Write,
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
use rand::{TryRng, rngs::SysRng};
use tari_common_types::grpc_authentication::GrpcAuthentication;
use tari_utilities::SafePassword;
use tonic::{codegen::http::Uri, transport::Channel};
use zeroize::Zeroizing;

use crate::{
    cli::Cli,
    config::WalletMcpConfig,
    prompts::WalletPromptRegistry,
    resources::WalletResourceRegistry,
    tools::{SpendClient, WalletToolRegistry},
};

const AUTO_LAUNCH_USERNAME: &str = "mcp";
const PER_RUN_TLS_DIR_PREFIX: &str = "mcp_wallet_tls_";
const VERIFY_IDENTITY_HINT: &str = "only a pinned CA verifies the wallet's identity: run it with TLS and set \
                                    --wallet-grpc-tls-ca-path (MINOTARI_WALLET_GRPC_TLS_CA_PATH)";

#[derive(Debug)]
enum IdentifyProbeError {
    Unauthenticated,
    Timeout,
    Failed(String),
}

/// How to reach the wallet: an auto-launched wallet's reported address with its per-run pin and credential, or the
/// configured address with the operator's CA and credentials.
pub(crate) struct WalletEndpoint {
    url: String,
    tls: Option<ClientTlsConfig>,
    auth: GrpcAuthentication,
    allow_insecure: bool,
    launched: Option<Arc<ProcessLauncher>>,
}

impl WalletEndpoint {
    fn client_builder(&self) -> WalletGrpcClientBuilder {
        let builder = WalletGrpcClient::builder(&self.url)
            .auth(&self.auth)
            .allow_insecure_credentials(self.allow_insecure);
        match &self.tls {
            Some(tls) => builder.tls(tls.clone()),
            None => builder,
        }
    }
}

/// What the auto-launched wallet is started with and how to reach it once it reports its address.
pub(crate) struct AutoLaunchParams {
    args: Vec<String>,
    env_vars: HashMap<String, String>,
    auth: GrpcAuthentication,
    tls: ClientTlsConfig,
    #[allow(dead_code)] // Held for its Drop, which removes the directory
    tls_dir: TlsDirGuard,
}

/// The per-run directory holding the launched wallet's certificate and key; removed when dropped, so it does not
/// outlive startup however startup ends (the wallet has loaded them by the time it answers identify).
pub(crate) struct TlsDirGuard(PathBuf);

impl Drop for TlsDirGuard {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            log::warn!(
                "Could not remove the per-run wallet TLS directory '{}': {e}",
                self.0.display()
            );
        }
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
    pub async fn new(config: WalletMcpConfig, cli: &Cli) -> McpResult<Self> {
        // Auto-launch wallet if configured and not running
        let endpoint = if config.should_auto_launch_wallet() {
            Self::ensure_wallet_running(&config, cli).await?
        } else {
            Self::verify_configured_wallet(&config).await?
        };

        // Create gRPC client connection to wallet
        let (grpc_client, spend_client) = Self::create_grpc_clients(&endpoint, &config).await?;
        let grpc_client = Arc::new(grpc_client);
        let launched_process = endpoint.launched.clone();
        drop(endpoint);

        // Create tool registry with wallet-specific tools
        let limits = Arc::new(SpendLimits::new(
            config.security.spend_budget,
            config.security.max_fee_per_gram,
        ));
        let tool_registry = WalletToolRegistry::new(
            grpc_client.clone(),
            SpendClient(Arc::new(spend_client)),
            config.mcp.control_enabled,
            limits,
        );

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

    /// Create the wallet gRPC clients: one for reads, bounded by `timeout_secs` per request, and one for calls that
    /// create, broadcast or cancel a transaction, with no per-request timeout so a slow spend is not abandoned after
    /// the wallet may already have sent it.
    async fn create_grpc_clients(
        endpoint: &WalletEndpoint,
        config: &WalletMcpConfig,
    ) -> McpResult<(WalletGrpcClient<Channel>, WalletGrpcClient<Channel>)> {
        log::info!("Connecting to wallet at: {}", endpoint.url);

        let connect_err = |e| McpError::config_error(format!("Failed to connect to wallet: {e}"));
        let read_client = endpoint
            .client_builder()
            .timeout(Duration::from_secs(config.wallet_grpc.timeout_secs))
            .connect()
            .await
            .map_err(connect_err)?;
        let spend_client = endpoint.client_builder().connect().await.map_err(connect_err)?;

        log::info!("Successfully connected to wallet");
        Ok((read_client, spend_client))
    }

    /// The configured wallet address with the operator's CA and credentials. Plaintext http:// to a non-loopback
    /// host is refused unless `allow_insecure` is set.
    pub(crate) fn configured_endpoint(config: &WalletMcpConfig) -> McpResult<WalletEndpoint> {
        let url = config.wallet_grpc_url();
        let uri: Uri = url
            .parse()
            .map_err(|e| McpError::config_error(format!("Invalid wallet gRPC address '{url}': {e}")))?;
        let host = uri.host().unwrap_or_default().trim_matches(['[', ']']);
        if uri.scheme_str() == Some("http") && !is_loopback_host(host) && !config.wallet_grpc.allow_insecure {
            return Err(McpError::config_error(format!(
                "Refusing plaintext http to the non-loopback wallet at '{url}'; set --wallet-grpc-tls-ca-path \
                 (MINOTARI_WALLET_GRPC_TLS_CA_PATH) to connect over https, or --wallet-grpc-allow-insecure \
                 (MINOTARI_WALLET_GRPC_ALLOW_INSECURE)"
            )));
        }
        let tls = match &config.wallet_grpc.tls_ca_path {
            Some(path) => {
                let ca = std::fs::read(path).map_err(|e| {
                    McpError::config_error(format!("Could not read wallet gRPC CA '{}': {e}", path.display()))
                })?;
                Some(
                    ClientTlsConfig::new()
                        .ca_certificate(Certificate::from_pem(ca))
                        .domain_name(host),
                )
            },
            None => None,
        };
        Ok(WalletEndpoint {
            url,
            tls,
            auth: config.wallet_grpc.authentication.clone(),
            allow_insecure: config.wallet_grpc.allow_insecure,
            launched: None,
        })
    }

    /// Connect to `endpoint` and verify an `identify` call succeeds with its pin and credentials.
    async fn verify_wallet_identify(
        endpoint: &WalletEndpoint,
        timeout_duration: Duration,
    ) -> Result<(), IdentifyProbeError> {
        let probe = async {
            let mut test_client = endpoint
                .client_builder()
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

    /// Probe whether something is listening on the configured port, and if so whether it is a wallet that passes
    /// `identify` with the configured pin and credentials. Returns `Ok(None)` only when the configured wallet is local
    /// (loopback, no CA) and nothing accepts a TCP connection there; a listener that fails the check (including a TLS
    /// wallet with no CA configured) is an error, so a second wallet is never launched beside it. An external wallet
    /// (a CA or a non-loopback host configured) must pass the check, so one that is down is never silently replaced.
    async fn probe_existing_wallet(config: &WalletMcpConfig) -> McpResult<Option<WalletEndpoint>> {
        if Self::configured_wallet_is_external(config) {
            return Self::verify_configured_wallet(config).await.map(Some).map_err(|e| {
                McpError::service_unavailable(format!(
                    "Auto-launch skipped because an external wallet is configured at '{}': {e}",
                    config.wallet_grpc.address
                ))
            });
        }

        let health_monitor = ServiceHealthMonitors::wallet(&config.wallet_grpc.address);
        if health_monitor.check_connectivity().await.status != HealthStatus::Healthy {
            return Ok(None);
        }

        Self::verify_configured_wallet(config).await.map(Some)
    }

    /// Whether the configured wallet is meant to be run by the operator: a CA is configured or the host is not
    /// loopback (an unparseable address counts, so it fails in `configured_endpoint` rather than launching).
    fn configured_wallet_is_external(config: &WalletMcpConfig) -> bool {
        config.wallet_grpc.tls_ca_path.is_some() ||
            config
                .wallet_grpc_url()
                .parse::<Uri>()
                .map_or(true, |uri| !is_loopback_host(uri.host().unwrap_or_default()))
    }

    /// Connect to the configured wallet with the operator's CA and credentials and require `identify` to pass, so a
    /// bad pin or credential fails startup. Without a CA the wallet's identity is not verified, which is logged.
    async fn verify_configured_wallet(config: &WalletMcpConfig) -> McpResult<WalletEndpoint> {
        let port = CliIntegrationUtils::extract_port_from_address(&config.wallet_grpc.address).unwrap_or(18143);
        let endpoint = Self::configured_endpoint(config)?;
        if endpoint.tls.is_none() {
            let exposure = match endpoint.auth {
                GrpcAuthentication::None => "",
                GrpcAuthentication::Basic { .. } => ", and the configured gRPC credential is sent to it unencrypted",
            };
            log::warn!(
                "Using the wallet on port {port}, but its identity cannot be verified{exposure}; \
                 {VERIFY_IDENTITY_HINT}"
            );
        }

        let timeout_duration = Duration::from_secs(config.wallet_grpc.timeout_secs.max(1));
        match Self::verify_wallet_identify(&endpoint, timeout_duration).await {
            Ok(()) => {
                log::info!("Wallet running and authenticated on port {port}");
                Ok(endpoint)
            },
            Err(IdentifyProbeError::Unauthenticated) => Err(McpError::service_unavailable(format!(
                "The wallet listening on port {port} rejected the configured gRPC authentication credentials. Please \
                 stop the existing wallet process or provide matching credentials via MINOTARI_WALLET_GRPC_USERNAME \
                 and MINOTARI_WALLET_GRPC_PASSWORD (or --wallet-grpc-password-file)."
            ))),
            Err(IdentifyProbeError::Timeout) => Err(McpError::service_unavailable(format!(
                "The service listening on port {port} did not answer the wallet identify check within {}s; it is not \
                 used and no second wallet is launched beside it.",
                timeout_duration.as_secs()
            ))),
            Err(IdentifyProbeError::Failed(err_str)) => Err(McpError::service_unavailable(format!(
                "The service listening on port {port} failed the wallet identify check; it is not used and no second \
                 wallet is launched beside it ({VERIFY_IDENTITY_HINT}): {err_str}"
            ))),
        }
    }

    /// Extract the bound gRPC address reported by an auto-launched console wallet on stdout.
    pub(crate) fn extract_reported_grpc_address(output: &[String], require_loopback: bool) -> Option<SocketAddr> {
        const PREFIX: &str = "STDOUT: Minotari Console Wallet gRPC listening on ";
        output.iter().find_map(|line| {
            let addr: SocketAddr = line.strip_prefix(PREFIX)?.trim().parse().ok()?;
            (addr.port() != 0 && (!require_loopback || addr.ip().is_loopback())).then_some(addr)
        })
    }

    /// Use the wallet already listening on the configured address, or auto-launch one and return its reported
    /// address with the per-run pin and credential.
    async fn ensure_wallet_running(config: &WalletMcpConfig, cli: &Cli) -> McpResult<WalletEndpoint> {
        if let Some(existing) = Self::probe_existing_wallet(config).await? {
            return Ok(existing);
        }

        log::info!("Wallet not detected, auto-launching...");

        // Dropping `params` at the end removes the per-run TLS directory
        let params = Self::prepare_auto_launch_params(config, cli)?;
        Self::launch_and_verify(config, cli, &params).await
    }

    /// Launch the wallet and wait until the address it reports passes a pinned, authenticated identify call.
    async fn launch_and_verify(
        config: &WalletMcpConfig,
        cli: &Cli,
        params: &AutoLaunchParams,
    ) -> McpResult<WalletEndpoint> {
        // Extract proper CLI configuration and arguments
        let launch_config = cli.extract_launch_config();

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
            params.args.clone(),
            params.env_vars.clone(),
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
        let mut failed_attempts = 0u32;
        let mut last_error = None;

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
            if let Some(bound_addr) = Self::extract_reported_grpc_address(&output, require_loopback) {
                let remaining = STARTUP_TIMEOUT.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    break;
                }
                let identify_timeout = configured_timeout.min(remaining);
                let endpoint = Self::launched_endpoint(bound_addr, params, launcher.clone());

                match Self::verify_wallet_identify(&endpoint, identify_timeout).await {
                    Ok(()) => {
                        log::info!("Wallet is now running and authenticated on {bound_addr}");
                        return Ok(endpoint);
                    },
                    Err(IdentifyProbeError::Unauthenticated) => {
                        drop(launcher.stop().await);
                        launcher_handle.abort();
                        return Err(McpError::service_unavailable(format!(
                            "Auto-launched wallet on {bound_addr} rejected gRPC authentication credentials"
                        )));
                    },
                    Err(e) => {
                        failed_attempts = failed_attempts.saturating_add(1);
                        // A wallet still starting fails a few times; persistent failures (e.g. a pin mismatch) should
                        // be visible before the startup timeout.
                        if failed_attempts > 5 {
                            log::warn!("Auto-launched wallet on {bound_addr} failed identify: {e:?}");
                        } else {
                            log::debug!("Auto-launched wallet on {bound_addr} failed identify: {e:?}");
                        }
                        last_error = Some(e);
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
            "Wallet failed to report a bound gRPC port and pass identify within timeout (last identify error: \
             {last_error:?})"
        )))
    }

    /// The launched wallet at the address it reported, pinned to the per-run certificate with the per-run credential.
    fn launched_endpoint(
        bound_addr: SocketAddr,
        params: &AutoLaunchParams,
        launcher: Arc<ProcessLauncher>,
    ) -> WalletEndpoint {
        WalletEndpoint {
            url: format!("https://{bound_addr}"),
            tls: Some(params.tls.clone()),
            auth: params.auth.clone(),
            allow_insecure: false,
            launched: Some(launcher),
        }
    }

    /// Prepare launch args, environment variables, credential and TLS pin for the auto-launched wallet. The
    /// credential and certificate are generated every run; the operator's credentials and CA are only for a wallet
    /// already listening on the configured address. Secrets go only into environment variables, never argv, so they
    /// do not show in /proc/<pid>/cmdline.
    pub(crate) fn prepare_auto_launch_params(config: &WalletMcpConfig, cli: &Cli) -> McpResult<AutoLaunchParams> {
        let args = cli.extract_wallet_args();
        let mut env_vars = HashMap::new();

        // Pass wallet password via MINOTARI_WALLET_PASSWORD environment variable
        if let Some(ref password) = config.wallet_grpc.wallet_password {
            env_vars.insert(
                "MINOTARI_WALLET_PASSWORD".to_string(),
                String::from_utf8_lossy(password.reveal()).to_string(),
            );
        }

        let password = random_hex::<32>()?;
        env_vars.insert(
            "TARI_WALLET__GRPC_AUTHENTICATION__USERNAME".to_string(),
            AUTO_LAUNCH_USERNAME.to_string(),
        );
        env_vars.insert(
            "TARI_WALLET__GRPC_AUTHENTICATION__PASSWORD".to_string(),
            password.to_string(),
        );
        let auth = GrpcAuthentication::Basic {
            username: AUTO_LAUNCH_USERNAME.to_string(),
            password: SafePassword::from(password.as_str()),
        };

        env_vars.insert("TARI_WALLET__GRPC_TLS_ENABLED".to_string(), "true".to_string());
        let (ca, tls_dir) = Self::write_per_run_tls_identity(&cli.get_base_path())?;
        // Only the child reads its identity from here; the operator's config dir is never written.
        env_vars.insert("TARI_WALLET__CONFIG_DIR".to_string(), tls_dir.0.display().to_string());
        let tls = ClientTlsConfig::new()
            .ca_certificate(Certificate::from_pem(ca))
            .domain_name("127.0.0.1");

        Ok(AutoLaunchParams {
            args,
            env_vars,
            auth,
            tls,
            tls_dir,
        })
    }

    /// Write a freshly generated server certificate and key (0600) into a new, uniquely named 0700 directory under
    /// `base_path`, and return the CA PEM, which is kept in memory only, with the directory's guard. The path is
    /// absolute because the wallet resolves a relative config dir against its own base path.
    fn write_per_run_tls_identity(base_path: &Path) -> McpResult<(String, TlsDirGuard)> {
        let io_err = |e: std::io::Error| {
            McpError::server_error(format!(
                "Could not write the wallet TLS identity under '{}': {e}",
                base_path.display()
            ))
        };
        let (ca, cert, key) = generate_self_signed_certs()
            .map_err(|e| McpError::server_error(format!("Could not generate the wallet TLS certificate: {e}")))?;

        std::fs::create_dir_all(base_path).map_err(io_err)?;
        let dir = std::fs::canonicalize(base_path)
            .map_err(io_err)?
            .join(format!("{PER_RUN_TLS_DIR_PREFIX}{}", random_hex::<8>()?.as_str()));
        let mut dir_builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut dir_builder, 0o700);
        dir_builder.create(&dir).map_err(io_err)?;
        let guard = TlsDirGuard(dir);

        for (name, pem) in [
            ("server.pem", Zeroizing::new(cert)),
            ("server.key", Zeroizing::new(key)),
        ] {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options
                .open(guard.0.join(name))
                .and_then(|mut file| file.write_all(pem.as_bytes()))
                .map_err(io_err)?;
        }
        Ok((ca, guard))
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

/// `N` bytes from the operating system's RNG, hex encoded.
fn random_hex<const N: usize>() -> McpResult<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; N]);
    SysRng
        .try_fill_bytes(bytes.as_mut_slice())
        .map_err(|e| McpError::server_error(format!("Could not read the system RNG: {e}")))?;
    Ok(Zeroizing::new(hex::encode(bytes.as_slice())))
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use tokio::net::TcpListener;

    use super::*;
    use crate::config::{GRPC_PASSWORD_ENV, WALLET_PASSWORD_ENV};

    fn temp_base_path() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tari_mcp_wallet_srv_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn idle_launcher() -> Arc<ProcessLauncher> {
        let config = minotari_mcp_common::LaunchConfigBuilder::new()
            .with_health_check(minotari_mcp_common::HealthCheckConfig {
                grpc_endpoint: String::new(),
                initial_delay: Duration::ZERO,
                check_interval: Duration::ZERO,
                max_wait_time: Duration::ZERO,
            })
            .build()
            .unwrap();
        Arc::new(ProcessLauncher::new(config).0)
    }

    /// Serve an empty gRPC router over TLS with the identity in `dir`.
    async fn serve_tls(dir: PathBuf) -> SocketAddr {
        use tonic::transport::{Server, ServerTlsConfig, server::TcpIncoming};

        let identity = minotari_app_grpc::tls::identity::read_identity(dir).await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = Server::builder()
            .tls_config(ServerTlsConfig::new().identity(identity))
            .unwrap()
            .add_routes(tonic::service::Routes::default());
        tokio::spawn(server.serve_with_incoming(TcpIncoming::from(listener)));
        addr
    }

    fn cli_with_base(base: &Path, args: &[&str]) -> Cli {
        let base = base.to_str().unwrap();
        Cli::try_parse_from(
            [
                &["minotari_mcp_wallet", "--base-path", base, "--network", "localnet"],
                args,
            ]
            .concat(),
        )
        .unwrap()
    }

    #[test]
    fn test_auto_launch_credentials_in_env_not_argv() {
        let base = temp_base_path();
        let cli = cli_with_base(&base, &[]);
        let env_fn = |key: &str| (key == WALLET_PASSWORD_ENV).then(|| "test_wallet_auth".to_string());
        let config = WalletMcpConfig::load_with_env(&cli, env_fn).unwrap();
        let params = WalletMcpServer::prepare_auto_launch_params(&config, &cli).unwrap();
        let env_vars = &params.env_vars;

        let grpc_password = env_vars
            .get("TARI_WALLET__GRPC_AUTHENTICATION__PASSWORD")
            .unwrap()
            .clone();
        assert_eq!(grpc_password.len(), 64);
        assert!(grpc_password.chars().all(|c| c.is_ascii_hexdigit()));

        // Args must NOT contain any passwords or credentials
        for arg in &params.args {
            assert!(!arg.contains("test_wallet_auth"));
            assert!(!arg.contains(&grpc_password));
            assert_ne!(arg, "-p");
            assert_ne!(arg, "--password");
        }

        assert_eq!(
            env_vars.get("MINOTARI_WALLET_PASSWORD"),
            Some(&"test_wallet_auth".to_string())
        );
        assert_eq!(
            env_vars.get("TARI_WALLET__GRPC_AUTHENTICATION__USERNAME"),
            Some(&"mcp".to_string())
        );
        assert_eq!(env_vars.get("TARI_WALLET__GRPC_TLS_ENABLED"), Some(&"true".to_string()));
        let tls_dir = params.tls_dir.0.clone();
        assert_eq!(
            env_vars.get("TARI_WALLET__CONFIG_DIR"),
            Some(&tls_dir.display().to_string())
        );
        assert!(tls_dir.is_absolute());

        match &params.auth {
            GrpcAuthentication::Basic { username, password } => {
                assert_eq!(username, "mcp");
                assert_eq!(password.reveal().as_slice(), grpc_password.as_bytes());
            },
            other => panic!("Expected GrpcAuthentication::Basic, got {other:?}"),
        }
        drop(std::fs::remove_dir_all(&base));
    }

    #[test]
    fn auto_launch_uses_a_fresh_credential_not_the_configured_one() {
        let base = temp_base_path();
        let cli = cli_with_base(&base, &["--wallet-grpc-username", "custom_admin"]);
        let env_fn = |key: &str| (key == GRPC_PASSWORD_ENV).then(|| "test_grpc_auth".to_string());
        let config = WalletMcpConfig::load_with_env(&cli, env_fn).unwrap();
        let first = WalletMcpServer::prepare_auto_launch_params(&config, &cli).unwrap();
        let second = WalletMcpServer::prepare_auto_launch_params(&config, &cli).unwrap();

        assert_eq!(
            first.env_vars.get("TARI_WALLET__GRPC_AUTHENTICATION__USERNAME"),
            Some(&"mcp".to_string())
        );
        let password = first.env_vars.get("TARI_WALLET__GRPC_AUTHENTICATION__PASSWORD");
        assert_ne!(password, Some(&"test_grpc_auth".to_string()));
        assert_ne!(
            password,
            second.env_vars.get("TARI_WALLET__GRPC_AUTHENTICATION__PASSWORD")
        );
        // Each run has its own TLS directory, so concurrent servers on one base path do not clobber each other
        assert_ne!(first.tls_dir.0, second.tls_dir.0);
        drop(std::fs::remove_dir_all(&base));
    }

    #[cfg(unix)]
    #[test]
    fn per_run_tls_identity_is_private_and_holds_no_ca() {
        use std::os::unix::fs::PermissionsExt;

        let base = temp_base_path();
        let (ca, guard) = WalletMcpServer::write_per_run_tls_identity(&base).unwrap();
        let written_dir = guard.0.clone();
        assert!(ca.contains("BEGIN CERTIFICATE"));
        let dir_name = written_dir.file_name().unwrap().to_str().unwrap().to_string();
        assert!(dir_name.starts_with(PER_RUN_TLS_DIR_PREFIX), "{dir_name}");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&written_dir), 0o700);
        let mut names: Vec<_> = std::fs::read_dir(&written_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["server.key", "server.pem"]);
        for name in names {
            assert_eq!(mode(&written_dir.join(name)), 0o600);
        }
        drop(std::fs::remove_dir_all(&base));
    }

    #[test]
    fn auto_launch_generates_an_identity_even_with_a_configured_ca() {
        let base = temp_base_path();
        let ca_path = base.join("operator_ca.pem");
        let (operator_ca, _, _) = generate_self_signed_certs().unwrap();
        std::fs::write(&ca_path, operator_ca).unwrap();
        let cli = cli_with_base(&base, &["--wallet-grpc-tls-ca-path", ca_path.to_str().unwrap()]);
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        let params = WalletMcpServer::prepare_auto_launch_params(&config, &cli).unwrap();

        assert!(params.tls_dir.0.join("server.pem").exists());
        assert!(params.tls_dir.0.join("server.key").exists());
        assert_eq!(
            params.env_vars.get("TARI_WALLET__CONFIG_DIR"),
            Some(&params.tls_dir.0.display().to_string())
        );
        assert_eq!(
            params.env_vars.get("TARI_WALLET__GRPC_TLS_ENABLED"),
            Some(&"true".to_string())
        );
        drop(std::fs::remove_dir_all(&base));
    }

    #[test]
    fn launched_endpoint_uses_the_reported_address_pin_and_per_run_credential() {
        let base = temp_base_path();
        let cli = cli_with_base(&base, &[]);
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        let params = WalletMcpServer::prepare_auto_launch_params(&config, &cli).unwrap();
        let reported: SocketAddr = "127.0.0.1:49215".parse().unwrap();

        let endpoint = WalletMcpServer::launched_endpoint(reported, &params, idle_launcher());
        assert_eq!(endpoint.url, "https://127.0.0.1:49215");
        assert_ne!(config.wallet_grpc_url(), endpoint.url);
        assert!(endpoint.tls.is_some());
        assert!(!endpoint.allow_insecure);
        assert!(endpoint.launched.is_some());
        assert!(matches!(&endpoint.auth, GrpcAuthentication::Basic { username, .. } if username == "mcp"));
        drop(std::fs::remove_dir_all(&base));
    }

    #[tokio::test]
    async fn launched_endpoint_pin_accepts_only_the_per_run_certificate() {
        let base = temp_base_path();
        let cli = cli_with_base(&base, &[]);
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        let params = WalletMcpServer::prepare_auto_launch_params(&config, &cli).unwrap();
        let launcher = idle_launcher();

        let own_addr = serve_tls(params.tls_dir.0.clone()).await;
        let own = WalletMcpServer::launched_endpoint(own_addr, &params, launcher.clone());
        own.client_builder().connect().await.unwrap();

        let (_, other_dir) = WalletMcpServer::write_per_run_tls_identity(&base).unwrap();
        let other_addr = serve_tls(other_dir.0.clone()).await;
        let other = WalletMcpServer::launched_endpoint(other_addr, &params, launcher);
        assert!(other.client_builder().connect().await.is_err());
        drop(std::fs::remove_dir_all(&base));
    }

    #[test]
    fn configured_endpoint_refuses_remote_plaintext_unless_allowed() {
        let cli = Cli::try_parse_from(["minotari_mcp_wallet", "--wallet-grpc-address", "10.0.0.1:18143"]).unwrap();
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        let err = WalletMcpServer::configured_endpoint(&config).err().unwrap().to_string();
        assert!(err.contains("--wallet-grpc-allow-insecure"), "{err}");

        let cli = Cli::try_parse_from([
            "minotari_mcp_wallet",
            "--wallet-grpc-address",
            "10.0.0.1:18143",
            "--wallet-grpc-allow-insecure",
        ])
        .unwrap();
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        let endpoint = WalletMcpServer::configured_endpoint(&config).unwrap();
        assert_eq!(endpoint.url, "http://10.0.0.1:18143");
        assert!(endpoint.allow_insecure);
    }

    #[test]
    fn configured_ca_pins_an_https_endpoint() {
        let base = temp_base_path();
        let ca_path = base.join("wallet_ca.pem");
        let (ca, _, _) = generate_self_signed_certs().unwrap();
        std::fs::write(&ca_path, ca).unwrap();
        let cli = Cli::try_parse_from([
            "minotari_mcp_wallet",
            "--wallet-grpc-tls-ca-path",
            ca_path.to_str().unwrap(),
        ])
        .unwrap();
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        let endpoint = WalletMcpServer::configured_endpoint(&config).unwrap();
        assert_eq!(endpoint.url, "https://127.0.0.1:18143");
        assert!(endpoint.tls.is_some());
        drop(std::fs::remove_dir_all(&base));
    }

    /// Start the server against a listener that drops every connection (as a TLS wallet does to a plaintext
    /// client), with auto-launch on or off, capturing logs. Returns the startup error.
    fn start_against_dropping_listener(auto_launch: bool, extra_args: &[&str]) -> (String, Vec<(log::Level, String)>) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        crate::cli::tests::with_captured_logs(|| {
            rt.block_on(async {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                tokio::spawn(async move { while listener.accept().await.is_ok() {} });

                let address = addr.to_string();
                let cli = Cli::try_parse_from(
                    [
                        &["minotari_mcp_wallet", "--wallet-grpc-address", address.as_str()],
                        extra_args,
                    ]
                    .concat(),
                )
                .unwrap();
                let env_fn = |key: &str| (key == GRPC_PASSWORD_ENV && !extra_args.is_empty()).then(|| "pw".to_string());
                let mut config = WalletMcpConfig::load_with_env(&cli, env_fn).unwrap();
                config.wallet_grpc.auto_launch = auto_launch;
                // With auto-launch on, a listener is found, so nothing is launched
                WalletMcpServer::new(config, &cli).await.err().unwrap().to_string()
            })
        })
    }

    #[test]
    fn unverifiable_wallet_is_warned_about_and_must_pass_identify() {
        for auto_launch in [true, false] {
            let (err, logs) = start_against_dropping_listener(auto_launch, &[]);
            assert!(err.contains("failed the wallet identify check"), "{err}");
            let warning = logs
                .iter()
                .find(|(level, msg)| *level == log::Level::Warn && msg.contains("identity cannot be verified"))
                .unwrap_or_else(|| panic!("{logs:?}"));
            assert!(!warning.1.contains("unencrypted"), "{}", warning.1);

            // Credentials do not verify the wallet; they are only exposed to it
            let (err, logs) = start_against_dropping_listener(auto_launch, &["--wallet-grpc-username", "admin"]);
            assert!(err.contains("failed the wallet identify check"), "{err}");
            assert!(
                logs.iter().any(|(level, msg)| *level == log::Level::Warn &&
                    msg.contains("identity cannot be verified") &&
                    msg.contains("sent to it unencrypted")),
                "{logs:?}"
            );
        }
    }

    #[test]
    fn dropping_the_launch_params_removes_the_tls_dir() {
        let base = temp_base_path();
        let cli = cli_with_base(&base, &[]);
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        let params = WalletMcpServer::prepare_auto_launch_params(&config, &cli).unwrap();
        let dir = params.tls_dir.0.clone();
        assert!(dir.join("server.key").exists());
        drop(params);
        assert!(!dir.exists());
        drop(std::fs::remove_dir_all(&base));
    }

    #[tokio::test]
    async fn an_unreachable_external_wallet_is_never_replaced_by_a_launch() {
        let port = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let base = temp_base_path();
        let ca_path = base.join("operator_ca.pem");
        std::fs::write(&ca_path, generate_self_signed_certs().unwrap().0).unwrap();
        let non_loopback = format!("0.0.0.0:{port}");
        let loopback = format!("127.0.0.1:{port}");
        let ca = ca_path.to_str().unwrap();

        for (address, extra) in [
            (non_loopback.as_str(), vec!["--wallet-grpc-allow-insecure"]),
            (loopback.as_str(), vec!["--wallet-grpc-tls-ca-path", ca]),
        ] {
            let cli = cli_with_base(&base, &[&["--wallet-grpc-address", address], extra.as_slice()].concat());
            let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
            let err = WalletMcpServer::ensure_wallet_running(&config, &cli)
                .await
                .err()
                .unwrap()
                .to_string();
            assert!(err.contains("Auto-launch skipped"), "{err}");
            assert!(err.contains(address), "{err}");
            // No launch was prepared: no per-run TLS directory was ever created
            let launched = std::fs::read_dir(cli.get_base_path()).map_or(0, |entries| {
                entries
                    .filter(|e| {
                        e.as_ref()
                            .unwrap()
                            .file_name()
                            .to_string_lossy()
                            .starts_with(PER_RUN_TLS_DIR_PREFIX)
                    })
                    .count()
            });
            assert_eq!(launched, 0);
        }

        // A local wallet (loopback, no CA) that is not running is the one case that falls back to launching
        let cli = Cli::try_parse_from(["minotari_mcp_wallet", "--wallet-grpc-address", &loopback]).unwrap();
        let config = WalletMcpConfig::load_with_env(&cli, |_| None).unwrap();
        assert!(WalletMcpServer::probe_existing_wallet(&config).await.unwrap().is_none());
        drop(std::fs::remove_dir_all(&base));
    }

    #[tokio::test]
    async fn only_the_read_client_has_the_request_timeout() {
        // Accepts connections but never answers, so only a per-request timeout ends a call
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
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
        let endpoint = WalletMcpServer::configured_endpoint(&config).unwrap();
        let (mut read_client, mut spend_client) =
            WalletMcpServer::create_grpc_clients(&endpoint, &config).await.unwrap();

        let request = || minotari_wallet_grpc_client::grpc::GetIdentityRequest {};
        let read = tokio::time::timeout(Duration::from_secs(5), read_client.identify(request())).await;
        assert!(
            matches!(read, Ok(Err(_))),
            "read client should hit its 1s timeout: {read:?}"
        );
        let spend = tokio::time::timeout(Duration::from_secs(3), spend_client.identify(request())).await;
        assert!(spend.is_err(), "spend client must not time out per request: {spend:?}");
        accept_task.abort();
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
        let err = WalletMcpServer::probe_existing_wallet(&config)
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(
            err.contains(&format!("listening on port {}", addr.port())),
            "Expected listening-port error, got: {err}"
        );
        accept_task.abort();
    }
}
