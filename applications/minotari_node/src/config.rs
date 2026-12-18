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
    net::IpAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use config::Config;
use serde::{Deserialize, Serialize};
use tari_common::{
    ConfigurationError,
    DefaultConfigLoader,
    SubConfigPath,
    configuration::{
        CommonConfig,
        ConfigList,
        Network,
        StringList,
        bootstrap::wallet_http_service_default_port,
        serializers,
    },
};
use tari_common_types::grpc_authentication::{GrpcAuthentication, GrpcCredential, resolve_grpc_credentials};
use tari_comms::multiaddr::Multiaddr;
use tari_core::{
    base_node::BaseNodeStateMachineConfig,
    chain_storage::BlockchainDatabaseConfig,
    mempool::MempoolConfig,
};
use tari_p2p::{P2pConfig, PeerSeedsConfig, auto_update::AutoUpdateConfig};
use tari_storage::lmdb_store::LMDBConfig;
use tari_transaction_components::transaction_components::RangeProofType;
use url::Url;

#[cfg(feature = "metrics")]
use crate::metrics::MetricsConfig;
use crate::{HttpCacheConfig, grpc_method::GrpcMethod};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApplicationConfig {
    pub common: CommonConfig,
    pub auto_update: AutoUpdateConfig,
    pub base_node: BaseNodeConfig,
    pub peer_seeds: PeerSeedsConfig,
    #[cfg(feature = "metrics")]
    pub metrics: MetricsConfig,
}

impl ApplicationConfig {
    pub fn load_from(cfg: &Config) -> Result<Self, ConfigurationError> {
        let mut config = Self {
            common: CommonConfig::load_from(cfg)?,
            auto_update: AutoUpdateConfig::load_from(cfg)?,
            peer_seeds: PeerSeedsConfig::load_from(cfg)?,
            base_node: BaseNodeConfig::load_from(cfg)?,
            #[cfg(feature = "metrics")]
            metrics: MetricsConfig::load_from(cfg)?,
        };

        config.base_node.set_base_path(config.common.base_path());
        Ok(config)
    }

    pub fn network(&self) -> Network {
        self.base_node.network
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)]
pub struct BaseNodeConfig {
    override_from: Option<String>,
    /// Selected network
    pub network: Network,
    /// Enable the base node GRPC server
    pub grpc_enabled: bool,
    /// GRPC address of base node
    pub grpc_address: Option<Multiaddr>,
    /// GRPC server config - which methods are active and which not, only active when `grpc_enabled = true`.
    /// Setting `mining_enabled = true` adds the mining method set (`get_version`, `get_new_block_template`,
    /// `get_new_block_with_coinbases`, `get_new_block_template_with_coinbases`, `get_new_block`, `get_new_block_blob`,
    /// `get_network_difficulty`, `get_network_state`, `submit_block`, `submit_block_blob`, `get_tip_info`, `identify`,
    /// `get_sync_progress`) and setting `second_layer_grpc_enabled = true` adds the second-layer method set
    /// (`get_version`, `get_constants`, `get_mempool_transactions`, `get_mempool_stats`, `list_headers`,
    /// `get_tip_info`, `get_active_validator_nodes`, `get_validator_node_changes`, `get_shard_key`,
    /// `get_header_by_hash`, `get_side_chain_utxos`) on top of this list.
    pub grpc_server_allow_methods: ConfigList<GrpcMethod>,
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
    /// Enable the readiness gRPC server
    pub grpc_readiness_enabled: bool,
    /// Enable mining on the base node, overriding other settings regarding mining
    pub mining_enabled: bool,
    /// Enable second layer specific grpc methods.
    pub second_layer_grpc_enabled: bool,
    /// A path to the file that stores the base node identity and secret key
    pub identity_file: PathBuf,
    /// Spin up and use a built-in Tor instance. This only works on macos/linux - requires that the wallet was built
    /// with the optional "libtor" feature flag.
    pub use_libtor: bool,
    /// A path to the file that stores the tor hidden service private key, if using the tor transport.
    pub tor_identity_file: PathBuf,
    /// The type of database backend to use
    pub db_type: DatabaseType,
    /// The lmdb config settings
    pub lmdb: LMDBConfig,
    /// The relative path to store persistent data
    pub data_dir: PathBuf,
    /// The relative path to the config directory
    pub config_dir: PathBuf,
    /// The relative path to store the lmbd data
    pub lmdb_path: PathBuf,
    /// The maximum amount of VMs that RandomX will be use
    pub max_randomx_vms: usize,
    /// Bypass range proof verification to speed up validation
    pub bypass_range_proof_verification: bool,
    /// The p2p config settings
    pub p2p: P2pConfig,
    /// If set this node will only sync to the nodes in this set
    pub force_sync_peers: StringList,
    /// If set this node will always try to keep connections open to these nodes
    pub monitored_peers: StringList,
    /// The maximum amount of time to wait for remote base node responses for messaging-based requests.
    #[serde(with = "serializers::seconds")]
    pub messaging_request_timeout: Duration,
    /// The storage config settings
    pub storage: BlockchainDatabaseConfig,
    /// The mempool config settings
    pub mempool: MempoolConfig,
    /// The time interval between status line updates in the CLI
    #[serde(with = "serializers::seconds")]
    pub status_line_interval: Duration,
    /// The buffer size for the publish/subscribe connector channel, connecting comms messages to the domain layer
    pub buffer_size: usize,
    /// Liveness metadata auto ping interval between peers
    #[serde(with = "serializers::seconds_nonzero")]
    pub metadata_auto_ping_interval: Duration,
    /// The state_machine config settings
    pub state_machine: BaseNodeStateMachineConfig,
    /// Obscure GRPC error responses
    pub report_grpc_error: bool,
    /// Enable the Tari Pulse service, which periodically checks (via DNS checkpoints) whether the node is still in
    /// sync with the network and optionally probes seed-peer liveness. Set to `false` to disable the service entirely.
    pub tari_pulse_enabled: bool,
    /// Interval to check if the base node is still in sync with the network
    #[serde(with = "serializers::seconds_nonzero")]
    pub tari_pulse_interval: Duration,
    /// Interval to check if the seed nodes comms responses are healthy. (Recommended '60 * 10 = 600 s' if you need
    /// this)
    #[serde(with = "serializers::optional_seconds_nonzero")]
    pub tari_pulse_health_check: Option<Duration>,
    /// Wallet HTTP service configuration
    pub http_wallet_query_service: WalletHttpServiceConfig,
    /// Enable the built-in XMRig-compatible JSON-RPC proxy for solo RandomXT mining.
    /// When enabled, XMRig can be pointed at `xmrig_proxy_address` with `"coin": "tari"`, `"daemon": true`.
    pub xmrig_proxy_enabled: bool,
    /// The address the XMRig proxy listens on (default: /ip4/127.0.0.1/tcp/18085).
    pub xmrig_proxy_address: Multiaddr,
    /// Wallet address that receives RandomXT mining rewards via the XMRig proxy.
    pub xmrig_proxy_wallet_payment_address: String,
    /// Extra data embedded in the coinbase produced by the XMRig proxy (e.g. pool tag).
    pub xmrig_proxy_coinbase_extra: String,
    /// Range proof type used for coinbase outputs produced by the XMRig proxy.
    pub xmrig_proxy_range_proof_type: RangeProofType,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct WalletHttpServiceConfig {
    /// Port that the local wallet query service will listen on.
    pub port: u16,
    #[serde(default)]
    pub listen_ip: Option<IpAddr>,
    /// The external address of the wallet query service.
    /// This must be accessible (if set) from the internet to let other peers connect to that.
    /// Also this address will be sent to peers when requesting for the query service URL (via RPC call).
    pub external_address: Option<Url>,
    /// Configuration for setting Cache-Control headers on wallet HTTP responses.
    #[serde(default)]
    pub http_cache: HttpCacheConfig,
}

impl Default for WalletHttpServiceConfig {
    fn default() -> Self {
        let port = wallet_http_service_default_port(Network::get_current());
        Self {
            port,
            listen_ip: None,
            external_address: Some(
                Url::parse(format!("http://127.0.0.1:{port}").as_str()).expect("This should be a valid URL"),
            ),
            http_cache: Default::default(),
        }
    }
}

impl Default for BaseNodeConfig {
    fn default() -> Self {
        let p2p = P2pConfig {
            datastore_path: PathBuf::from("peer_db/base_node"),
            ..Default::default()
        };
        Self {
            override_from: None,
            network: Network::default(),
            grpc_enabled: true,
            grpc_address: None,
            grpc_server_allow_methods: vec![GrpcMethod::GetVersion].into(),
            grpc_credentials: Vec::new(),
            grpc_authentication: GrpcAuthentication::default(),
            grpc_tls_enabled: false,
            grpc_require_secure_auth: false,
            grpc_readiness_enabled: true,
            mining_enabled: false,
            second_layer_grpc_enabled: false,
            identity_file: PathBuf::from("config/base_node_id.json"),
            use_libtor: true,
            tor_identity_file: PathBuf::from("config/base_node_tor_id.json"),
            p2p,
            db_type: DatabaseType::Lmdb,
            lmdb: Default::default(),
            data_dir: PathBuf::from("data/base_node"),
            config_dir: PathBuf::from("config/base_node"),
            lmdb_path: PathBuf::from("db"),
            max_randomx_vms: 5,
            bypass_range_proof_verification: false,
            force_sync_peers: StringList::default(),
            monitored_peers: StringList::default(),
            messaging_request_timeout: Duration::from_secs(60),
            storage: Default::default(),
            mempool: Default::default(),
            status_line_interval: Duration::from_secs(5),
            buffer_size: 1_500,
            metadata_auto_ping_interval: Duration::from_secs(30),
            state_machine: Default::default(),
            report_grpc_error: false,
            tari_pulse_enabled: true,
            tari_pulse_interval: Duration::from_secs(120),
            tari_pulse_health_check: None,
            http_wallet_query_service: Default::default(),
            xmrig_proxy_enabled: false,
            xmrig_proxy_address: "/ip4/127.0.0.1/tcp/18085".parse().unwrap(),
            xmrig_proxy_wallet_payment_address: String::new(),
            xmrig_proxy_coinbase_extra: "tari_base_node_xmrig".to_string(),
            xmrig_proxy_range_proof_type: RangeProofType::RevealedValue,
        }
    }
}

impl SubConfigPath for BaseNodeConfig {
    fn main_key_prefix() -> &'static str {
        "base_node"
    }
}

impl BaseNodeConfig {
    pub fn set_base_path<P: AsRef<Path>>(&mut self, base_path: P) {
        if !self.identity_file.is_absolute() {
            self.identity_file = base_path.as_ref().join(self.identity_file.as_path());
        }
        if !self.tor_identity_file.is_absolute() {
            self.tor_identity_file = base_path.as_ref().join(self.tor_identity_file.as_path());
        }
        if !self.data_dir.is_absolute() {
            self.data_dir = base_path.as_ref().join(self.data_dir.as_path());
        }
        if !self.config_dir.is_absolute() {
            self.config_dir = base_path.as_ref().join(self.config_dir.as_path());
        }
        if !self.lmdb_path.is_absolute() {
            self.lmdb_path = self.data_dir.join(self.lmdb_path.as_path());
        }
        self.p2p.set_base_path(base_path);
    }

    /// Returns the effective gRPC credentials. When `grpc_credentials` is non-empty it takes precedence and any
    /// deprecated `grpc_authentication` setting is ignored with a warning. When only `grpc_authentication` is set,
    /// its credential is used and a deprecation warning is logged.
    pub fn effective_grpc_credentials(&self) -> Vec<GrpcCredential> {
        let (creds, warning) = resolve_grpc_credentials(&self.grpc_credentials, &self.grpc_authentication);
        if let Some(msg) = warning {
            log::warn!(target: "applications::minotari_node::config", "{msg}");
        }
        creds
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseType {
    Lmdb,
}

#[cfg(test)]
mod tests {
    use config::{Config, File, FileFormat};
    use tari_common::DefaultConfigLoader;
    use tari_common_types::grpc_authentication::MAX_GRPC_USERNAME_LEN;

    use super::*;

    fn load_node_config(toml_src: &str, overrides: &[(&str, &str)]) -> Result<BaseNodeConfig, ConfigurationError> {
        let mut builder = Config::builder().add_source(File::from_str(toml_src, FileFormat::Toml));
        for (k, v) in overrides {
            builder = builder.set_override(*k, *v).unwrap();
        }
        let cfg = builder.build().unwrap();
        BaseNodeConfig::load_from(&cfg)
    }

    #[test]
    fn effective_grpc_credentials_resolves_modern_and_legacy_configs() {
        let empty = load_node_config("[base_node]\n", &[]).unwrap();
        assert!(empty.effective_grpc_credentials().is_empty());

        let legacy = load_node_config(
            r#"
[base_node]
grpc_authentication = { username = "legacy", password = "old" }
"#,
            &[],
        )
        .unwrap();
        let creds = legacy.effective_grpc_credentials();
        assert_eq!(creds.len(), 1);
        assert_eq!(creds.first().unwrap().username, "legacy");
        assert_eq!(creds.first().unwrap().password.reveal().as_slice(), b"old");

        let legacy_overridden_pw = load_node_config(
            r#"
[base_node]
grpc_authentication = { username = "legacy", password = "old" }
"#,
            &[("base_node.grpc_authentication.password", "pw2")],
        )
        .unwrap();
        let overridden_creds = legacy_overridden_pw.effective_grpc_credentials();
        assert_eq!(overridden_creds.len(), 1);
        assert_eq!(overridden_creds.first().unwrap().username, "legacy");
        assert_eq!(overridden_creds.first().unwrap().password.reveal().as_slice(), b"pw2");

        let legacy_empty_pass = load_node_config(
            r#"
[base_node]
grpc_authentication = { username = "admin", password = "" }
"#,
            &[],
        )
        .unwrap();
        let legacy_empty_creds = legacy_empty_pass.effective_grpc_credentials();
        assert_eq!(legacy_empty_creds.len(), 1);
        assert_eq!(legacy_empty_creds.first().unwrap().username, "admin");
        assert_eq!(legacy_empty_creds.first().unwrap().password.reveal().as_slice(), b"");

        let both = load_node_config(
            r#"
[base_node]
grpc_credentials = [
    { username = "alice", password = "pw1" },
    { username = "bob", password = "pw2" },
]
grpc_authentication = { username = "legacy", password = "old" }
"#,
            &[],
        )
        .unwrap();
        let both_creds = both.effective_grpc_credentials();
        assert_eq!(both_creds.len(), 2);
        assert_eq!(both_creds.first().unwrap().username, "alice");
        assert_eq!(both_creds.get(1).unwrap().username, "bob");
    }

    #[test]
    fn loads_json_string_overrides_and_rejects_invalid_credentials() {
        let overridden = load_node_config("[base_node]\n", &[(
            "base_node.grpc_credentials",
            r#"[{"username":"alice","password":"pw1"}]"#,
        )])
        .unwrap();
        let creds = overridden.effective_grpc_credentials();
        assert_eq!(creds.len(), 1);
        assert_eq!(creds.first().unwrap().username, "alice");
        assert_eq!(creds.first().unwrap().password.reveal().as_slice(), b"pw1");

        let legacy_json = load_node_config("[base_node]\n", &[(
            "base_node.grpc_authentication",
            r#"{"username":"alice","password":"pw2"}"#,
        )])
        .unwrap();
        let legacy_json_creds = legacy_json.effective_grpc_credentials();
        assert_eq!(legacy_json_creds.len(), 1);
        assert_eq!(legacy_json_creds.first().unwrap().username, "alice");
        assert_eq!(legacy_json_creds.first().unwrap().password.reveal().as_slice(), b"pw2");

        assert!(load_node_config("[base_node]\n", &[("base_node.grpc_credentials", "")]).is_err());
        assert!(load_node_config("[base_node]\n", &[("base_node.grpc_credentials", "   ")]).is_err());
        assert!(load_node_config("[base_node]\n", &[("base_node.grpc_authentication", "")]).is_err());
        assert!(
            load_node_config(
                r#"
[base_node]
grpc_credentials = [{ username = "admin", password = "" }]
"#,
                &[],
            )
            .is_err()
        );
        assert!(
            load_node_config(
                r#"
[base_node]
grpc_credentials = [{ username = "ad:min", password = "pw1" }]
"#,
                &[],
            )
            .is_err()
        );
        let overlong_username = "a".repeat(MAX_GRPC_USERNAME_LEN.saturating_add(1));
        let overlong_toml =
            format!("[base_node]\ngrpc_credentials = [{{ username = \"{overlong_username}\", password = \"pw1\" }}]\n");
        let overlong_err = load_node_config(&overlong_toml, &[]).unwrap_err().to_string();
        assert!(overlong_err.contains("grpc_credentials[0]"), "{overlong_err}");
        assert!(
            load_node_config(
                r#"
[base_node]
grpc_credentials = [
    { username = "admin", password = "pw1" },
    { username = "admin", password = "pw2" },
]
"#,
                &[],
            )
            .is_err()
        );
    }

    #[test]
    fn string_entry_in_grpc_credentials_does_not_echo_secret() {
        let err = load_node_config("[base_node]\ngrpc_credentials = [\"admin:secret\"]\n", &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("grpc_credentials[0]"), "{err}");
        assert!(!err.contains("secret"), "error leaked secret: {err}");
    }
}
