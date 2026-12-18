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
//! Command line interface for the Minotari Wallet MCP Server

use std::path::PathBuf;

use clap::Parser;
use minotari_app_utilities::common_cli_args::CommonCliArgs;
use minotari_mcp_common::{
    CliConfigBuilder,
    CliConfigExtractor,
    LaunchCliConfig,
    WalletArgumentBuilder,
    wallet_rpc::{DEFAULT_MAX_FEE_PER_GRAM, DEFAULT_SPEND_BUDGET},
};
use tari_common::configuration::{ConfigOverrideProvider, Network};
use tari_utilities::SafePassword;

#[derive(Parser, Debug)]
#[clap(name = "minotari_mcp_wallet")]
#[clap(about = "Minotari Wallet MCP (Model Context Protocol) Server")]
#[clap(version)]
#[allow(clippy::struct_excessive_bools)]
pub struct Cli {
    #[clap(flatten)]
    pub common: CommonCliArgs,

    /// Auto-launch console wallet if not already running
    #[clap(long, env = "MINOTARI_MCP_AUTO_LAUNCH_WALLET", default_value = "true")]
    pub auto_launch_wallet: bool,

    /// Enable MCP control operations (potentially dangerous)
    /// When disabled, only read-only operations are allowed
    #[clap(long, env = "MINOTARI_WALLET_MCP_CONTROL_ENABLED")]
    pub mcp_control_enabled: bool,

    /// Request timeout in seconds
    #[clap(long, env = "MINOTARI_WALLET_MCP_TIMEOUT", default_value = "60")]
    pub mcp_timeout: u64,

    /// Rate limit: maximum requests per minute per process
    #[clap(long, env = "MINOTARI_WALLET_MCP_RATE_LIMIT", default_value = "30")]
    pub mcp_rate_limit: u32,

    /// Enable audit logging of all MCP operations
    #[clap(long, env = "MINOTARI_WALLET_MCP_AUDIT_LOGGING")]
    pub mcp_audit_logging: bool,

    /// Path to audit log file
    #[clap(long, env = "MINOTARI_WALLET_MCP_AUDIT_LOG_PATH")]
    pub mcp_audit_log_path: Option<String>,

    /// Wallet gRPC endpoint
    #[clap(long, env = "MINOTARI_WALLET_GRPC_ADDRESS", default_value = "127.0.0.1:18143")]
    pub wallet_grpc_address: String,

    /// Wallet gRPC timeout in seconds
    #[clap(long, env = "MINOTARI_WALLET_GRPC_TIMEOUT", default_value = "10")]
    pub wallet_grpc_timeout: u64,

    /// Not supported: the server cannot ask a person to confirm a call, so this is refused together with
    /// --mcp-control-enabled
    #[clap(long, env = "MINOTARI_WALLET_MCP_REQUIRE_CONFIRMATION")]
    pub require_confirmation: bool,

    /// Most µT the server may move out of the wallet in total per process, fees included
    #[clap(long, env = "MINOTARI_WALLET_MCP_SPEND_BUDGET", default_value_t = DEFAULT_SPEND_BUDGET)]
    pub mcp_spend_budget: u64,

    /// Highest fee_per_gram, in µT/g, any fund-moving call may use
    #[clap(long, env = "MINOTARI_WALLET_MCP_MAX_FEE_PER_GRAM", default_value_t = DEFAULT_MAX_FEE_PER_GRAM)]
    pub mcp_max_fee_per_gram: u64,

    /// Wallet gRPC Basic auth username. The password is read from the MINOTARI_WALLET_GRPC_PASSWORD environment
    /// variable or from --wallet-grpc-password-file.
    #[clap(long, env = "MINOTARI_WALLET_GRPC_USERNAME")]
    pub wallet_grpc_username: Option<String>,

    /// File holding the wallet gRPC Basic auth password (should be readable only by its owner)
    #[clap(long, env = "MINOTARI_WALLET_GRPC_PASSWORD_FILE")]
    pub wallet_grpc_password_file: Option<PathBuf>,

    /// PEM CA certificate to pin for an externally run wallet's gRPC TLS (connects over https://). With
    /// auto-launch, the launched wallet must already have a matching server.pem/server.key in its config dir, and
    /// server.pem must list 127.0.0.1 as a subject alternative name (the wallet's create-tls-certs does unless --san
    /// replaces the defaults). The pin is only as strong as the wallet's server.key is private: older create-tls-certs
    /// releases wrote it world-readable, so chmod 600 an older key and keep config/wallet 0700.
    #[clap(long, env = "MINOTARI_WALLET_GRPC_TLS_CA_PATH")]
    pub wallet_grpc_tls_ca_path: Option<PathBuf>,

    /// Allow plaintext http:// (and Basic credentials over it) to a non-loopback wallet gRPC host
    #[clap(long, env = "MINOTARI_WALLET_GRPC_ALLOW_INSECURE")]
    pub wallet_grpc_allow_insecure: bool,

    // Wallet-specific flags for auto-launch (prefixed to avoid conflicts)
    /// Deprecated: supply the password via MINOTARI_MCP_WALLET_PASSWORD or --wallet-password-file instead
    #[clap(long, hide = true)]
    pub wallet_password: Option<SafePassword>,

    /// Wallet: File holding the password for the console wallet (should be readable only by its owner).
    /// The password can also be read from the MINOTARI_MCP_WALLET_PASSWORD environment variable.
    #[clap(long, env = "MINOTARI_MCP_WALLET_PASSWORD_FILE")]
    pub wallet_password_file: Option<PathBuf>,

    /// Wallet: Force wallet recovery
    #[clap(long, env = "MINOTARI_MCP_WALLET_RECOVERY")]
    pub wallet_recovery: bool,

    /// Wallet: Run in non-interactive mode
    #[clap(long, env = "MINOTARI_MCP_WALLET_NON_INTERACTIVE")]
    pub wallet_non_interactive: bool,

    /// Wallet: Enable gRPC
    #[clap(long, env = "MINOTARI_MCP_WALLET_ENABLE_GRPC")]
    pub wallet_grpc_enabled: bool,

    /// Wallet: Alternative gRPC address for launched wallet
    #[clap(long, env = "MINOTARI_MCP_WALLET_ALT_GRPC_ADDRESS")]
    pub wallet_alt_grpc_address: Option<String>,

    /// Wallet: Path to libtor data directory
    #[clap(long, env = "MINOTARI_MCP_WALLET_LIBTOR_DATA_DIR")]
    pub wallet_libtor_data_dir: Option<PathBuf>,
}

impl ConfigOverrideProvider for Cli {
    fn get_config_property_overrides(&self, network: &Network) -> Vec<(String, String)> {
        let mut overrides = self.common.get_config_property_overrides(network);

        // MCP-specific overrides
        overrides.push(("mcp.enabled".to_string(), "true".to_string()));
        if self.mcp_control_enabled {
            overrides.push(("mcp.control_enabled".to_string(), "true".to_string()));
        }
        if self.mcp_audit_logging {
            overrides.push(("mcp.audit_logging".to_string(), "true".to_string()));
        }
        if let Some(ref path) = self.mcp_audit_log_path {
            overrides.push(("mcp.audit_log_path".to_string(), path.clone()));
        }
        if self.require_confirmation {
            overrides.push(("mcp.require_confirmation".to_string(), "true".to_string()));
        }
        overrides.push(("mcp.request_timeout_secs".to_string(), self.mcp_timeout.to_string()));
        overrides.push(("mcp.rate_limit_per_minute".to_string(), self.mcp_rate_limit.to_string()));

        // Wallet gRPC settings
        overrides.push(("wallet.grpc_address".to_string(), self.wallet_grpc_address.clone()));

        // Wallet auto-launch settings (if enabled)
        if self.auto_launch_wallet {
            overrides.push(("mcp.auto_launch_wallet".to_string(), "true".to_string()));
            if self.wallet_grpc_enabled {
                overrides.push(("wallet.grpc_enabled".to_string(), "true".to_string()));
            }
            if let Some(ref alt_addr) = self.wallet_alt_grpc_address {
                overrides.push(("wallet.grpc_address".to_string(), alt_addr.clone()));
            }
            if self.wallet_non_interactive {
                overrides.push(("wallet.non_interactive_mode".to_string(), "true".to_string()));
            }
        }

        overrides
    }
}

impl Cli {
    /// Get base path with default
    #[allow(dead_code)]
    pub fn get_base_path(&self) -> PathBuf {
        self.common.get_base_path()
    }

    /// Get log config path with application name
    #[allow(dead_code)]
    pub fn log_config_path(&self, app_name: &str) -> PathBuf {
        self.common.log_config_path(app_name)
    }

    /// Validate CLI arguments
    pub fn validate(&self) -> Result<(), String> {
        if self.mcp_timeout == 0 {
            return Err("MCP timeout must be greater than 0".into());
        }

        if self.mcp_rate_limit == 0 {
            return Err("MCP rate limit must be greater than 0".into());
        }

        if self.wallet_password.is_some() {
            log::warn!("--wallet-password is deprecated; use MINOTARI_MCP_WALLET_PASSWORD or --wallet-password-file");
        }

        if self.mcp_control_enabled {
            log::warn!("WALLET MCP control operations are ENABLED - this allows AI agents to spend funds");
            log::warn!("Only enable control operations in fully trusted environments");
            log::warn!(
                "Spending is limited to {} µT per server process, at most {} µT/g fee",
                self.mcp_spend_budget,
                self.mcp_max_fee_per_gram
            );
        }

        Ok(())
    }

    /// Generate command line arguments for launching the console wallet
    #[allow(dead_code)] // Will be used by auto-launch functionality in future versions
    pub fn generate_wallet_args(&self) -> Vec<String> {
        // Add common args
        let mut args = vec![
            "--base-path".to_string(),
            self.common.base_path.clone(),
            "--config".to_string(),
            self.common.config.clone(),
        ];

        if let Some(ref network) = self.common.network {
            args.push("--network".to_string());
            args.push(network.to_string());
        }

        if let Some(ref log_config) = self.common.log_config {
            args.push("--log-config".to_string());
            args.push(log_config.to_string_lossy().to_string());
        }

        // Add wallet-specific flags (passwords must be passed via MINOTARI_WALLET_PASSWORD env, not argv)
        if self.wallet_recovery {
            args.push("--recovery".to_string());
        }
        if self.wallet_non_interactive {
            args.push("--non-interactive-mode".to_string());
        }
        if self.wallet_grpc_enabled {
            args.push("--grpc-enabled".to_string());
        }
        if let Some(ref alt_addr) = self.wallet_alt_grpc_address {
            args.push("--grpc-address".to_string());
            args.push(alt_addr.clone());
        }
        if let Some(ref libtor_dir) = self.wallet_libtor_data_dir {
            args.push("-z".to_string());
            args.push(libtor_dir.to_string_lossy().to_string());
        }

        // Add config property overrides
        for (key, value) in &self.common.config_property_overrides {
            args.push("-p".to_string());
            args.push(format!("{key}={value}"));
        }

        args
    }
}

impl CliConfigExtractor for Cli {
    fn extract_launch_config(&self) -> LaunchCliConfig {
        let mut builder = CliConfigBuilder::new()
            .with_base_path(self.common.base_path.clone())
            .with_config_path(self.common.config.clone());

        if let Some(ref network) = self.common.network {
            builder = builder.with_network(network.to_string());
        }

        if let Some(ref log_config) = self.common.log_config {
            builder = builder.with_log_config(log_config.clone());
        }

        // Add property overrides
        for (key, value) in &self.common.config_property_overrides {
            builder = builder.with_property_override(key.clone(), value.clone());
        }

        builder.build()
    }

    fn extract_node_args(&self) -> Vec<String> {
        // Not applicable for wallet CLI, return empty
        Vec::new()
    }

    fn extract_wallet_args(&self) -> Vec<String> {
        let config = self.extract_launch_config();
        let mut builder = WalletArgumentBuilder::wallet_args_only(config);

        if self.wallet_recovery {
            builder = builder.force_recovery();
        }

        if let Some(ref libtor_dir) = self.wallet_libtor_data_dir {
            builder = builder.with_libtor_data_dir(libtor_dir.clone());
        }

        builder.build()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{cell::RefCell, sync::Once};

    use clap::CommandFactory;
    use log::{Level, LevelFilter, Log, Metadata, Record};

    use super::*;
    use crate::config::WalletMcpConfig;

    struct ThreadLocalLogger;

    thread_local! {
        static CAPTURED_LOGS: RefCell<Vec<(Level, String)>> = const { RefCell::new(Vec::new()) };
    }

    impl Log for ThreadLocalLogger {
        fn enabled(&self, _metadata: &Metadata) -> bool {
            true
        }

        fn log(&self, record: &Record) {
            CAPTURED_LOGS.with(|logs| {
                logs.borrow_mut().push((record.level(), record.args().to_string()));
            });
        }

        fn flush(&self) {}
    }

    static LOGGER_INIT: Once = Once::new();
    static LOGGER: ThreadLocalLogger = ThreadLocalLogger;

    pub(crate) fn with_captured_logs<F, R>(f: F) -> (R, Vec<(Level, String)>)
    where F: FnOnce() -> R {
        LOGGER_INIT.call_once(|| {
            let _unused = log::set_logger(&LOGGER);
            log::set_max_level(LevelFilter::Warn);
        });
        CAPTURED_LOGS.with(|logs| logs.borrow_mut().clear());
        let result = f();
        let captured = CAPTURED_LOGS.with(|logs| logs.borrow().clone());
        (result, captured)
    }

    #[test]
    fn secrets_cannot_be_passed_on_the_command_line() {
        assert!(Cli::try_parse_from(["minotari_mcp_wallet", "--wallet-grpc-password", "secret"]).is_err());

        let mut cmd = Cli::command();
        let help = cmd.render_long_help().to_string();
        let help_without_file = help.replace("--wallet-password-file", "");
        assert!(!help_without_file.contains("--wallet-password"), "{help}");

        let cli = Cli::try_parse_from(["minotari_mcp_wallet", "--wallet-password", "secret"]).unwrap();
        let (res, logs) = with_captured_logs(|| WalletMcpConfig::load_with_env(&cli, |_| None));
        let cfg = res.unwrap();
        let pw = cfg.wallet_grpc.wallet_password.unwrap();
        assert_eq!(pw.reveal().as_slice(), b"secret");
        let warn_logs: Vec<&String> = logs
            .iter()
            .filter_map(|(lvl, msg)| (*lvl == Level::Warn).then_some(msg))
            .collect();
        assert_eq!(warn_logs.len(), 1, "expected one warn log, got: {warn_logs:?}");
        let warn_msg = warn_logs.first().unwrap();
        assert!(warn_msg.contains("--wallet-password"), "{warn_msg}");
        assert!(warn_msg.contains("MINOTARI_MCP_WALLET_PASSWORD"), "{warn_msg}");
        assert!(warn_msg.contains("--wallet-password-file"), "{warn_msg}");
        assert!(!warn_msg.contains("secret"), "{warn_msg}");
    }

    #[test]
    fn require_confirmation_is_visible_in_help() {
        let mut cmd = Cli::command();
        let help = cmd.render_long_help().to_string();
        assert!(help.contains("--require-confirmation"), "{help}");
    }
}
