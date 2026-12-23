// Copyright 2021. The Tari Project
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
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use strum::EnumString;
use tari_common::{
    SubConfigPath,
    configuration::{
        ConfigList,
        Network,
        StringList,
        bootstrap::{wallet_get_default_seed_https_address, wallet_http_service_default_port},
        serializers,
    },
};
use tari_common_types::grpc_authentication::{GrpcAuthentication, GrpcCredential, resolve_grpc_credentials};
use tari_comms::multiaddr::Multiaddr;
use tari_p2p::P2pConfig;
use tari_utilities::SafePassword;
use url::Url;

use crate::grpc_method::WalletGrpcMethod;

fn default_grpc_server_allow_methods() -> ConfigList<WalletGrpcMethod> {
    ConfigList::from(WalletGrpcMethod::ALL_VARIANTS.to_vec())
}

use crate::{
    base_node_service::config::BaseNodeServiceConfig,
    output_manager_service::config::OutputManagerServiceConfig,
    transaction_service::config::TransactionServiceConfig,
};

fn deserialize_safe_password_option<'de, D>(deserializer: D) -> Result<Option<SafePassword>, D::Error>
where D: serde::Deserializer<'de> {
    let password: Option<String> = Deserialize::deserialize(deserializer)?;
    Ok(password.map(SafePassword::from))
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
pub struct WalletConfig {
    pub override_from: Option<String>,
    /// DEPRECATED: The p2p config settings
    #[serde(default)]
    pub p2p: P2pConfig,
    /// The transaction_service_config config settings
    #[serde(rename = "transactions")]
    pub transaction_service_config: TransactionServiceConfig,
    /// The output_manager_service_config config settings
    #[serde(rename = "outputs")]
    pub output_manager_service_config: OutputManagerServiceConfig,
    /// DEPRECATED: The buffer size for the publish/subscribe connector channel, connecting comms messages to the
    /// domain layer
    pub buffer_size: usize,
    /// Selected network
    pub network: Network,
    /// DEPRECATED: The base_node_service_config config settings
    #[serde(rename = "base_node")]
    pub base_node_service_config: BaseNodeServiceConfig,
    /// The relative path to store persistent data
    pub data_dir: PathBuf,
    /// The relative path to the config directory
    pub config_dir: PathBuf,
    /// The main wallet db file
    pub db_file: PathBuf,
    /// The main wallet db sqlite database backend connection pool size for concurrent reads
    pub db_connection_pool_size: usize,
    /// The main wallet password
    #[serde(deserialize_with = "deserialize_safe_password_option")]
    pub password: Option<SafePassword>,
    /// DEPRECATED: The auto ping interval to use for contacts liveness data
    #[serde(with = "serializers::seconds")]
    pub contacts_auto_ping_interval: Duration,
    /// DEPRECATED: How long a contact may be not seen before being determined to be offline
    pub contacts_online_ping_window: usize,
    /// When running the console wallet in command mode, how long to wait for sent transactions.
    #[serde(with = "serializers::seconds")]
    pub command_send_wait_timeout: Duration,
    /// When running the console wallet in command mode, at what "stage" to wait for sent transactions.
    pub command_send_wait_stage: TransactionStage,
    /// Notification script file for a notifier service - allows a wallet to execute a script or program when certain
    /// transaction events are received by the console wallet .
    /// (see example at 'applications/minotari_console_wallet/src/notifier/notify_example.sh')
    pub notify_file: Option<PathBuf>,
    /// If true, a GRPC server will bind to the configured address and listen for incoming GRPC requests.
    pub grpc_enabled: bool,
    /// GRPC bind address of the wallet
    pub grpc_address: Option<Multiaddr>,
    /// GRPC server credentials list
    #[serde(
        default,
        deserialize_with = "tari_common_types::grpc_authentication::deserialize_grpc_credentials"
    )]
    pub grpc_credentials: Vec<GrpcCredential>,
    /// GRPC authentication mode (deprecated: use `grpc_credentials`)
    #[serde(
        default,
        deserialize_with = "tari_common_types::grpc_authentication::deserialize_grpc_authentication"
    )]
    pub grpc_authentication: GrpcAuthentication,
    /// GRPC tls enabled
    pub grpc_tls_enabled: bool,
    /// Refuse to start if Basic gRPC authentication is used without TLS on a non-loopback address.
    #[serde(default)]
    pub grpc_require_secure_auth: bool,
    /// Allowed GRPC methods for the wallet server
    #[serde(default = "default_grpc_server_allow_methods")]
    pub grpc_server_allow_methods: ConfigList<WalletGrpcMethod>,
    /// A list of base node peers that the wallet should use for service requests and tracking chain state
    pub base_node_service_peers: StringList,
    /// The amount of times wallet recovery will be retried before being abandoned
    pub recovery_retry_limit: usize,
    /// The default uT fee per gram to use for transaction fees
    pub fee_per_gram: u64,
    /// Number of required transaction confirmations used for UI purposes
    pub num_required_confirmations: u64,
    /// DEPRECATED: Spin up and use a built-in Tor instance. This only works on macos/linux - requires that the wallet
    /// DEPRECATED: was built with the optional "libtor" feature flag.
    pub use_libtor: bool,
    /// DEPRECATED: A path to the file that stores the wallet identity and secret key
    pub identity_file: Option<PathBuf>,
    /// The cool down period between balance enquiry checks in seconds; requests faster than this will be ignored.
    /// For specialized wallets processing many batch transactions this setting could be increased to 60 s to retain
    /// responsiveness of the wallet with slightly delayed balance updates
    #[serde(with = "serializers::seconds_nonzero")]
    pub balance_enquiry_cooldown_period: Duration,
    /// How many days do we need to start scanning before our actual birthday
    pub birthday_offset: u16,
    /// The URL of the HTTP client to use for base node requests
    pub http_server_url: String,
    /// The fallback url address to use if the base node at http_server_url does not respond
    pub fallback_http_server_url: String,
    /// the scanning interval for the utxo scanner service, in seconds (must be at least 1)
    #[serde(deserialize_with = "serializers::deserialize_nonzero_u64")]
    pub scanning_interval: u64,
    /// grpc database write timeout in ms. This is how long the grpc server will wait for a database write to complete
    /// before returning an error to the client. This should be long enough to cover the majority of database writes
    /// but short enough to avoid blocking the grpc server for too long. Default = 100ms
    pub grpc_db_write_timeout: u64,
    /// gRPC broadcast confirmation timeout in ms. This is how long the grpc server will wait for the mempool to
    /// respond once the transaction has been submitted, either accepted or rejected. Default = 5000ms
    pub grpc_broadcast_confirmation: u64,
}

impl Default for WalletConfig {
    fn default() -> Self {
        let port = wallet_http_service_default_port(Network::get_current());
        let http_server_url = Url::parse(format!("http://127.0.0.1:{port}").as_str())
            .expect("This should be a valid URL")
            .to_string();
        let fallback_http_server_url = Url::parse(wallet_get_default_seed_https_address(Network::get_current()))
            .expect("This should be a valid URL")
            .to_string();
        Self {
            override_from: None,
            p2p: P2pConfig { ..Default::default() }, // DEPRECATED
            transaction_service_config: Default::default(),
            output_manager_service_config: Default::default(),
            buffer_size: 50_000, // DEPRECATED
            network: Default::default(),
            base_node_service_config: Default::default(), // DEPRECATED
            data_dir: PathBuf::from_str("data/wallet").unwrap(),
            config_dir: PathBuf::from_str("config/wallet").unwrap(),
            db_file: PathBuf::from_str("db/console_wallet.db").unwrap(),
            db_connection_pool_size: 16, // Note: Do not reduce this default number
            password: None,
            contacts_auto_ping_interval: Duration::from_secs(30), // DEPRECATED
            contacts_online_ping_window: 30,                      // DEPRECATED
            command_send_wait_stage: TransactionStage::Broadcast,
            command_send_wait_timeout: Duration::from_secs(300),
            notify_file: None,
            grpc_enabled: false,
            grpc_address: None,
            grpc_credentials: Vec::new(),
            grpc_authentication: GrpcAuthentication::default(),
            grpc_tls_enabled: false,
            grpc_require_secure_auth: false,
            grpc_server_allow_methods: default_grpc_server_allow_methods(),
            base_node_service_peers: StringList::default(),
            recovery_retry_limit: 3,
            fee_per_gram: 5,
            num_required_confirmations: 3,
            use_libtor: true,    // DEPRECATED
            identity_file: None, // DEPRECATED
            balance_enquiry_cooldown_period: Duration::from_secs(5),
            birthday_offset: 2,
            http_server_url,
            fallback_http_server_url,
            scanning_interval: 60,
            grpc_db_write_timeout: 100,
            grpc_broadcast_confirmation: 5000,
        }
    }
}

impl SubConfigPath for WalletConfig {
    fn main_key_prefix() -> &'static str {
        "wallet"
    }
}

impl WalletConfig {
    pub fn set_base_path<P: AsRef<Path>>(&mut self, base_path: P) {
        if !self.data_dir.is_absolute() {
            self.data_dir = base_path.as_ref().join(self.data_dir.as_path());
        }
        if !self.config_dir.is_absolute() {
            self.config_dir = base_path.as_ref().join(self.config_dir.as_path());
        }
        if !self.db_file.is_absolute() {
            self.db_file = self.data_dir.join(self.db_file.as_path());
        }
        if let Some(ref mut path_mut) = self.transaction_service_config.burn_proof_output_dir &&
            !path_mut.is_absolute()
        {
            *path_mut = base_path.as_ref().join(path_mut.as_path());
        }
    }

    /// Returns the effective gRPC credentials. When `grpc_credentials` is non-empty it takes precedence and any
    /// deprecated `grpc_authentication` setting is ignored with a warning. When only `grpc_authentication` is set,
    /// its credential is used and a deprecation warning is logged.
    pub fn effective_grpc_credentials(&self) -> Vec<GrpcCredential> {
        let (creds, warning) = resolve_grpc_credentials(&self.grpc_credentials, &self.grpc_authentication);
        if let Some(msg) = warning {
            log::warn!(target: "base_layer::wallet::config", "{msg}");
        }
        creds
    }
}

#[derive(Debug, EnumString, PartialEq, Clone, Copy, Serialize, Deserialize)]
pub enum TransactionStage {
    Initiated,
    DirectSendOrSaf,
    Negotiated,
    Broadcast,
    MinedUnconfirmed,
    Mined,
    TimedOut,
}

#[cfg(test)]
mod tests {
    use tari_common::{
        DefaultConfigLoader,
        config::{Config, Environment, Map},
        configuration::{ConfigOverrideProvider, utils::load_configuration_with_overrides},
    };
    use tari_common_types::grpc_authentication::MAX_GRPC_USERNAME_LEN;
    use tempfile::tempdir;

    use super::*;

    struct SliceOverrides<'a>(&'a [(&'a str, &'a str)]);

    impl ConfigOverrideProvider for SliceOverrides<'_> {
        fn get_config_property_overrides(&self, _network: &Network) -> Vec<(String, String)> {
            self.0
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect()
        }
    }

    #[test]
    fn wallet_config_loads_and_resolves_grpc_credentials() {
        let network = Some(Network::get_current());
        let dir = tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(
            &config_path,
            r#"
[wallet]
grpc_credentials = [{ username = "wallet_admin", password = "secret" }]
grpc_authentication = { username = "legacy", password = "old" }
"#,
        )
        .unwrap();

        let cfg = load_configuration_with_overrides(&config_path, &SliceOverrides(&[]), network).unwrap();
        let wallet_cfg = WalletConfig::load_from(&cfg).unwrap();
        let creds = wallet_cfg.effective_grpc_credentials();
        assert_eq!(creds.len(), 1);
        assert_eq!(creds.first().unwrap().username, "wallet_admin");
        assert_eq!(creds.first().unwrap().password.reveal().as_slice(), b"secret");

        let blank_override = load_configuration_with_overrides(
            &config_path,
            &SliceOverrides(&[("wallet.grpc_credentials", "")]),
            network,
        )
        .unwrap();
        assert!(WalletConfig::load_from(&blank_override).is_err());

        let empty_pass = load_configuration_with_overrides(
            &config_path,
            &SliceOverrides(&[(
                "wallet.grpc_credentials",
                r#"[{"username":"wallet_admin","password":""}]"#,
            )]),
            network,
        )
        .unwrap();
        let err = WalletConfig::load_from(&empty_pass).unwrap_err().to_string();
        assert!(err.contains("grpc_credentials[0] has an empty password"), "{err}");

        let duplicate_user = load_configuration_with_overrides(
            &config_path,
            &SliceOverrides(&[(
                "wallet.grpc_credentials",
                r#"[{"username":"wallet_admin","password":"pw1"},{"username":"wallet_admin","password":"pw2"}]"#,
            )]),
            network,
        )
        .unwrap();
        let dup_err = WalletConfig::load_from(&duplicate_user).unwrap_err().to_string();
        assert!(
            dup_err.contains("grpc_credentials[1] has a duplicate username"),
            "{dup_err}"
        );

        let overlong_user = "w".repeat(MAX_GRPC_USERNAME_LEN.saturating_add(1));
        let overlong_override = format!(r#"[{{"username":"{overlong_user}","password":"pw1"}}]"#);
        let overlong_cfg = load_configuration_with_overrides(
            &config_path,
            &SliceOverrides(&[("wallet.grpc_credentials", overlong_override.as_str())]),
            network,
        )
        .unwrap();
        let overlong_err = WalletConfig::load_from(&overlong_cfg).unwrap_err().to_string();
        assert!(
            overlong_err.contains("grpc_credentials[0] exceeds maximum username length of 256 bytes"),
            "{overlong_err}"
        );
    }

    #[test]
    fn env_vars_populate_wallet_grpc_basic_authentication() {
        let mut env = Map::new();
        env.insert(
            "TARI_WALLET__GRPC_AUTHENTICATION__USERNAME".to_string(),
            "mcp_wallet".to_string(),
        );
        env.insert(
            "TARI_WALLET__GRPC_AUTHENTICATION__PASSWORD".to_string(),
            "per_run_secret_token".to_string(),
        );
        let cfg = Config::builder()
            .add_source(
                Environment::with_prefix("TARI")
                    .prefix_separator("_")
                    .separator("__")
                    .source(Some(env)),
            )
            .build()
            .unwrap();
        let wallet_cfg = WalletConfig::load_from(&cfg).unwrap();

        match wallet_cfg.grpc_authentication {
            GrpcAuthentication::Basic { username, password } => {
                assert_eq!(username, "mcp_wallet");
                assert_eq!(password.reveal().as_slice(), b"per_run_secret_token");
            },
            other => panic!("Expected GrpcAuthentication::Basic, got {other:?}"),
        }
    }
}
