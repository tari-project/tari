//  Copyright 2019 The Tari Project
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
    fs,
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::future;
use log::*;
use tari_common::{
    configuration::{DnsNameServerList, Network},
    exit_codes::{ExitCode, ExitError},
};
use tari_common_sqlite::{
    DbProfile,
    connection::{DbConnection, DbConnectionUrl},
    error::StorageError,
};
use tari_comms::{
    CommsBuilder,
    CommsBuilderError,
    CommsNode,
    PeerManager,
    UnspawnedCommsNode,
    backoff::ConstantBackoff,
    multiaddr::{Multiaddr, multiaddr},
    peer_manager::{
        NodeIdentity,
        PEER_DATABASE_BUSY_TIMEOUT,
        Peer,
        PeerFeatures,
        PeerFlags,
        PeerManagerConfig,
        PeerManagerError,
        database::{MIGRATIONS, PeerDatabaseSql},
    },
    peer_validator::validate_address_shape,
    pipeline,
    protocol::{
        NodeNetworkInfo,
        ProtocolId,
        messaging::{MessagingEventSender, MessagingProtocolExtension},
        rpc::RpcServer,
    },
    tor::{self, HiddenServiceControllerError, TorIdentity},
    transports::{HiddenServiceTransport, MemoryTransport, SocksTransport, TcpWithTorTransport},
    utils::cidr::parse_cidrs,
};
use tari_comms_dht::{Dht, DhtInitializationError, SeedPeerProvider};
use tari_service_framework::{ServiceInitializationError, ServiceInitializer, ServiceInitializerContext, async_trait};
use tari_shutdown::ShutdownSignal;
use tari_utilities::hex::Hex;
use thiserror::Error;
use tokio::{
    sync::{broadcast, mpsc},
    time::timeout,
};
use tower::ServiceBuilder;

use crate::{
    MAJOR_NETWORK_VERSION,
    MINOR_NETWORK_VERSION,
    TransportConfig,
    comms_connector::{InboundDomainConnector, PubsubDomainConnector},
    config::{P2pConfig, PeerSeedsConfig},
    dns::DnsClientError,
    peer_seeds::{DnsSeedResolver, SeedPeer},
    transport::{TorTransportConfig, TransportType, is_loopback_control_address},
};

const LOG_TARGET: &str = "p2p::initialization";
/// How long startup waits for the Tor control port to connect and authenticate.
const TOR_CONTROL_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

/// ProtocolId for minotari messaging protocol
pub static MESSAGING_PROTOCOL_ID: ProtocolId = ProtocolId::from_static(b"t/msg/0.1");

#[derive(Debug, Error)]
pub enum CommsInitializationError {
    #[error("Comms builder error: `{0}`")]
    CommsBuilderError(#[from] CommsBuilderError),
    #[error("Failed to initialize tor hidden service: {0}")]
    HiddenServiceControllerError(#[from] HiddenServiceControllerError),
    #[error("DHT initialization error: `{0}`")]
    DhtInitializationError(#[from] DhtInitializationError),
    #[error("Hidden service builder error: `{0}`")]
    HiddenServiceBuilderError(#[from] tor::HiddenServiceBuilderError),
    #[error("Invalid liveness CIDRs error: `{0}`")]
    InvalidLivenessCidrs(String),
    #[error("Invalid listener_per_ip_exempt_cidrs: `{0}`")]
    InvalidPerIpExemptCidrs(String),
    #[error("Invalid p2p listener configuration: {0}")]
    InvalidListenerConfig(String),
    #[error("Could not add seed peers to comms layer: `{0}`")]
    FailedToAddSeedPeer(#[from] PeerManagerError),
    #[error("Cannot acquire exclusive file lock, another instance of the application is already running")]
    CannotAcquireFileLock,
    #[error("Invalid tor forward address: `{0}`")]
    InvalidTorForwardAddress(std::io::Error),
    #[error("IO Error: `{0}`")]
    IoError(#[from] std::io::Error),
    #[error("StorageError `{0}`")]
    StorageError(#[from] StorageError),
    #[error(
        "tor.control_address `{0}` is not loopback; set `tor.allow_non_loopback_control_address = true` to allow it"
    )]
    NonLoopbackTorControlAddress(Multiaddr),
    #[error("Invalid tor.control_auth: {0}")]
    InvalidTorControlAuth(std::io::Error),
    #[error("The Tor control port did not complete authentication within {0:.0?}")]
    TorControlTimeout(Duration),
}

impl CommsInitializationError {
    pub fn to_exit_error(&self) -> ExitError {
        #[allow(clippy::enum_glob_use)]
        use HiddenServiceControllerError::*;
        match self {
            CommsInitializationError::HiddenServiceControllerError(TorControlPortOffline) |
            CommsInitializationError::TorControlTimeout(_) => ExitError::new(ExitCode::TorOffline, self),
            CommsInitializationError::HiddenServiceControllerError(
                HashedPasswordAuthAutoNotSupported |
                UntrustedCookieFile(_) |
                TorClientError(
                    tor::TorClientError::SafeCookieServerHashMismatch |
                    tor::TorClientError::PasswordContainsLineBreak |
                    tor::TorClientError::AuthenticationRejected(_),
                ),
            ) => ExitError::new(ExitCode::TorAuthConfiguration, self),
            CommsInitializationError::HiddenServiceControllerError(FailedToLoadCookieFile(_)) => {
                ExitError::new(ExitCode::TorAuthUnreadableCookie, self)
            },
            CommsInitializationError::InvalidListenerConfig(_) |
            CommsInitializationError::InvalidPerIpExemptCidrs(_) |
            CommsInitializationError::NonLoopbackTorControlAddress(_) |
            CommsInitializationError::InvalidTorControlAuth(_) => ExitError::new(ExitCode::ConfigError, self),

            _ => ExitError::new(ExitCode::NetworkError, self),
        }
    }
}

/// Initialize Tari Comms configured for tests
pub async fn initialize_local_test_comms<P: AsRef<Path>>(
    node_identity: Arc<NodeIdentity>,
    connector: InboundDomainConnector,
    data_path: P,
    discovery_request_timeout: Duration,
    seed_peers: Vec<Peer>,
    shutdown_signal: ShutdownSignal,
) -> Result<(UnspawnedCommsNode, Dht, MessagingEventSender), CommsInitializationError>
where
    PathBuf: From<P>,
{
    fs::create_dir_all(&data_path)?;
    let database_url = DbConnectionUrl::File(PathBuf::from(data_path).join("peers.db"));
    debug!(target: LOG_TARGET, "initialize_local_test_comms - node_identity: {}, database URL: {}", node_identity.node_id().to_hex(), database_url.to_url_string());
    let db_connection = DbConnection::connect_and_migrate_with_busy_timeout(
        &database_url,
        MIGRATIONS,
        Some(5),
        DbProfile::Cache,
        PEER_DATABASE_BUSY_TIMEOUT,
    )?;
    let peer_database = PeerDatabaseSql::new(db_connection, &node_identity.to_peer())?;

    //---------------------------------- Comms --------------------------------------------//

    let comms = CommsBuilder::new()
        .allow_test_addresses()
        .with_listener_address(node_identity.first_public_address().unwrap())
        .with_listener_liveness_max_sessions(1)
        .with_node_identity(node_identity)
        .with_user_agent(&"/test/1.0")
        .with_peer_storage(peer_database)
        .with_dial_backoff(ConstantBackoff::new(Duration::from_millis(500)))
        .with_min_connectivity(1)
        .with_network_byte(Network::LocalNet.as_byte())
        .with_shutdown_signal(shutdown_signal)
        .build()?;

    add_seed_peers(&comms.peer_manager(), &comms.node_identity(), seed_peers).await?;

    // Create outbound channel
    let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();

    let dht = Dht::builder()
        .local_test()
        .with_outbound_sender(outbound_tx)
        .with_discovery_timeout(discovery_request_timeout)
        .build(
            comms.node_identity(),
            comms.peer_manager(),
            comms.connectivity(),
            comms.shutdown_signal(),
        )
        .await?;

    let dht_outbound_layer = dht.outbound_middleware_layer();
    let (event_sender, _) = broadcast::channel(100);
    let pipeline = pipeline::Builder::new()
        .with_outbound_pipeline(outbound_rx, |sink| {
            ServiceBuilder::new().layer(dht_outbound_layer).service(sink)
        })
        .max_concurrent_inbound_tasks(10)
        .with_inbound_pipeline(
            ServiceBuilder::new()
                .layer(dht.inbound_middleware_layer())
                .service(connector),
        )
        .build();

    let comms = comms.add_protocol_extension(
        MessagingProtocolExtension::new(MESSAGING_PROTOCOL_ID.clone(), event_sender.clone(), pipeline)
            .enable_message_received_event(),
    );

    Ok((comms, dht, event_sender))
}

pub async fn spawn_comms_using_transport<F: Fn(TorIdentity) + Send + Sync + Unpin + Clone + 'static>(
    comms: UnspawnedCommsNode,
    transport_config: TransportConfig,
    after_comms: F,
) -> Result<CommsNode, CommsInitializationError> {
    let comms = match transport_config.transport_type {
        TransportType::Memory => {
            debug!(target: LOG_TARGET, "Building in-memory comms stack");
            comms
                .with_listener_address(transport_config.memory.listener_address.clone())
                .spawn_with_transport(MemoryTransport)
                .await?
        },
        TransportType::Tcp => {
            let config = transport_config.tcp;
            debug!(target: LOG_TARGET, "Building TCP comms stack");
            let mut transport = TcpWithTorTransport::new();
            // Keep the explicit TCP mode limited to TCP peer addresses. Mixed TCP/Tor modes
            // use the Tor hidden-service transport variants below.
            transport.set_supported_protocols(TransportType::Tcp.get_supported_protocols());
            comms
                .with_listener_address(config.listener_address)
                .spawn_with_transport(transport)
                .await?
        },
        TransportType::Tor | TransportType::TorTcp | TransportType::TcpTor => {
            let transport_type = transport_config.transport_type;
            let tor_config = transport_config.tor;
            debug!(target: LOG_TARGET, "Building {transport_type:?} comms stack ({tor_config:?})");
            let listener_address_override = tor_config.listener_address_override.clone();
            let mut hidden_service_ctl = initialize_hidden_service(tor_config, comms.shutdown_signal())?;
            // Connect and authenticate here so Tor control errors keep their type (and exit code); the transport
            // only reports them as strings.
            connect_hidden_service(
                &mut hidden_service_ctl,
                comms.shutdown_signal(),
                TOR_CONTROL_STARTUP_TIMEOUT,
            )
            .await?;
            // Set the listener address to be the address (usually local) to which tor will forward all traffic
            let instant = Instant::now();
            let transport = HiddenServiceTransport::new(hidden_service_ctl, after_comms)
                .with_supported_protocols(transport_type.get_supported_protocols());
            debug!(target: LOG_TARGET, "TOR transport initialized in {:.0?}", instant.elapsed());

            comms
                .with_listener_address(
                    listener_address_override.unwrap_or_else(|| multiaddr![Ip4([127, 0, 0, 1]), Tcp(0u16)]),
                )
                .spawn_with_transport(transport)
                .await?
        },
        TransportType::Socks5 => {
            debug!(target: LOG_TARGET, "Building SOCKS5 comms stack");
            let transport = SocksTransport::new(transport_config.socks.into());
            comms
                .with_listener_address(transport_config.tcp.listener_address)
                .spawn_with_transport(transport)
                .await?
        },
    };

    Ok(comms)
}

fn initialize_hidden_service(
    mut config: TorTransportConfig,
    shutdown_signal: ShutdownSignal,
) -> Result<tor::HiddenServiceController, CommsInitializationError> {
    if !is_loopback_control_address(&config.control_address) {
        if !config.allow_non_loopback_control_address {
            return Err(CommsInitializationError::NonLoopbackTorControlAddress(
                config.control_address,
            ));
        }
        warn!(
            target: LOG_TARGET,
            "tor.control_address `{}` is not loopback: the Tor control protocol is plaintext and ADD_ONION sends the \
             onion service private key over this link; only use it over a link you trust, or set \
             `tor.allow_non_loopback_control_address = false` to refuse it",
            config.control_address
        );
    }
    let mut builder = tor::HiddenServiceBuilder::new()
        .with_shutdown_signal(shutdown_signal)
        .with_port_mapping(config.to_port_mapping()?)
        .with_socks_authentication(config.to_socks_auth())
        .with_control_server_auth(config.to_control_auth()?)
        .with_socks_address_override(config.socks_address_override)
        .with_control_server_address(config.control_address)
        .with_bypass_proxy_addresses(config.proxy_bypass_addresses.into_vec().into());

    if config.proxy_bypass_for_outbound_tcp {
        builder = builder.bypass_tor_for_tcp_addresses();
    }

    if let Some(identity) = config.identity.take() {
        builder = builder.with_tor_identity(identity);
    }

    let hidden_svc_ctl = builder.build()?;
    Ok(hidden_svc_ctl)
}

/// Connects and authenticates to the Tor control port, giving up on shutdown or after `timeout` so a control port that
/// accepts but never answers cannot stall startup.
async fn connect_hidden_service(
    hidden_service_ctl: &mut tor::HiddenServiceController,
    mut shutdown_signal: ShutdownSignal,
    connect_timeout: Duration,
) -> Result<(), CommsInitializationError> {
    tokio::select! {
        biased;
        _ = &mut shutdown_signal => Err(HiddenServiceControllerError::ShutdownSignalInterrupt.into()),
        result = timeout(connect_timeout, hidden_service_ctl.connect_and_auth()) => {
            result.map_err(|_| CommsInitializationError::TorControlTimeout(connect_timeout))?.map_err(Into::into)
        },
    }
}

/// Rejects inbound listener limits that would refuse every inbound connection.
fn validate_listener_limits(config: &P2pConfig) -> Result<(), CommsInitializationError> {
    if config.listener_handshake_timeout.is_zero() {
        return Err(CommsInitializationError::InvalidListenerConfig(
            "listener_handshake_timeout must be greater than zero".to_string(),
        ));
    }
    if config.max_inbound_connections == 0 {
        return Err(CommsInitializationError::InvalidListenerConfig(
            "max_inbound_connections must be greater than zero".to_string(),
        ));
    }
    if config.listener_max_handshakes_per_ip == 0 {
        return Err(CommsInitializationError::InvalidListenerConfig(
            "listener_max_handshakes_per_ip must be greater than zero".to_string(),
        ));
    }
    if config.max_inbound_connections_per_ip == 0 {
        return Err(CommsInitializationError::InvalidListenerConfig(
            "max_inbound_connections_per_ip must be greater than zero".to_string(),
        ));
    }
    Ok(())
}

async fn configure_comms_and_dht(
    builder: CommsBuilder,
    config: &P2pConfig,
    connector: InboundDomainConnector,
    seed_peer_provider: Arc<dyn SeedPeerProvider>,
) -> Result<(UnspawnedCommsNode, Dht), CommsInitializationError> {
    validate_listener_limits(config)?;
    let database_url = DbConnectionUrl::File(
        PathBuf::from(&config.datastore_path)
            .join(&config.peer_database_name)
            .with_extension("db"),
    );
    let this_node = builder
        .node_identity()
        .as_deref()
        .ok_or(CommsBuilderError::NodeIdentityNotSet)?
        .to_peer();
    // Opening the peer database migrates it and may rewrite stored addresses once after an upgrade, so it runs on the
    // blocking pool rather than on this task's worker thread.
    let peer_database = tokio::task::spawn_blocking(move || -> Result<PeerDatabaseSql, CommsInitializationError> {
        // The peer database is written on every dial result, so it must not be able to park a caller for
        // the shared 60s default - see `PEER_DATABASE_BUSY_TIMEOUT`.
        let db_connection = DbConnection::connect_and_migrate_with_busy_timeout(
            &database_url,
            MIGRATIONS,
            Some(16),
            DbProfile::Cache,
            PEER_DATABASE_BUSY_TIMEOUT,
        )?;
        Ok(PeerDatabaseSql::new(db_connection, &this_node)?)
    })
    .await
    .map_err(std::io::Error::other)??;

    let listener_liveness_allowlist_cidrs = parse_cidrs(&config.listener_liveness_allowlist_cidrs)
        .map_err(CommsInitializationError::InvalidLivenessCidrs)?;
    let listener_per_ip_exempt_cidrs =
        parse_cidrs(&config.listener_per_ip_exempt_cidrs).map_err(CommsInitializationError::InvalidPerIpExemptCidrs)?;

    let builder = builder
        .with_listener_liveness_max_sessions(config.listener_liveness_max_sessions)
        .with_listener_liveness_allowlist_cidrs(listener_liveness_allowlist_cidrs)
        .with_listener_handshake_timeout(config.listener_handshake_timeout)
        .with_listener_max_handshakes_per_ip(config.listener_max_handshakes_per_ip)
        .with_max_inbound_connections(config.max_inbound_connections)
        .with_max_inbound_connections_per_ip(config.max_inbound_connections_per_ip)
        .with_listener_per_ip_exempt_cidrs(listener_per_ip_exempt_cidrs)
        .with_dial_backoff(ConstantBackoff::new(Duration::from_millis(500)))
        .with_transport_protocols(config.transport.transport_type.get_supported_protocols())
        .with_peer_storage(peer_database)
        .with_excluded_dial_addresses(config.dht.excluded_dial_addresses.clone().into_vec());

    let mut comms = match config.auxiliary_tcp_listener_address {
        Some(ref addr) => builder.with_auxiliary_tcp_listener_address(addr.clone()).build()?,
        None => builder.build()?,
    };

    let peer_manager = comms.peer_manager();
    let connectivity = comms.connectivity();
    let node_identity = comms.node_identity();
    let shutdown_signal = comms.shutdown_signal();
    // Create outbound channel
    let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();

    let mut dht = Dht::builder();
    dht.with_config(config.dht.clone())
        .with_outbound_sender(outbound_tx)
        .with_seed_peer_provider(seed_peer_provider);
    let dht = dht
        .build(node_identity.clone(), peer_manager, connectivity, shutdown_signal)
        .await?;

    let dht_outbound_layer = dht.outbound_middleware_layer();

    // DHT RPC service is only available for communication nodes
    if node_identity.has_peer_features(PeerFeatures::COMMUNICATION_NODE) {
        comms = comms.add_rpc_server(RpcServer::new().add_service(dht.rpc_service()));
    }

    // Hook up DHT messaging middlewares
    let messaging_pipeline = pipeline::Builder::new()
        .with_outbound_pipeline(outbound_rx, |sink| {
            ServiceBuilder::new().layer(dht_outbound_layer).service(sink)
        })
        .max_concurrent_inbound_tasks(config.max_concurrent_inbound_tasks)
        .max_concurrent_outbound_tasks(config.max_concurrent_outbound_tasks)
        .with_inbound_pipeline(
            ServiceBuilder::new()
                .layer(dht.inbound_middleware_layer())
                .service(connector),
        )
        .build();

    let (messaging_events_sender, _) = broadcast::channel(1);
    comms = comms.add_protocol_extension(
        MessagingProtocolExtension::new(
            MESSAGING_PROTOCOL_ID.clone(),
            messaging_events_sender,
            messaging_pipeline,
        )
        .with_ban_duration(config.dht.ban_duration_short),
    );

    Ok((comms, dht))
}

/// Adds a new peer to the base node
/// ## Parameters
/// `comms_node` - A reference to the comms node. This is the communications stack
/// `peers` - A list of peers to be added to the comms node, the current node identity of the comms stack is excluded if
/// found in the list.
///
/// ## Returns
/// A Result to determine if the call was successful or not, string will indicate the reason on error
pub async fn add_seed_peers(
    peer_manager: &PeerManager,
    node_identity: &NodeIdentity,
    peers: Vec<Peer>,
) -> Result<(), CommsInitializationError> {
    for mut peer in peers {
        if &peer.public_key == node_identity.public_key() {
            debug!(
                target: LOG_TARGET,
                "Attempting to add yourself [{peer}] as a seed peer to comms layer, ignoring request"
            );
            continue;
        }
        peer.add_flags(PeerFlags::SEED);

        debug!(target: LOG_TARGET, "Adding seed peer [{peer}]");
        peer_manager
            .add_or_update_peer(peer)
            .await
            .map_err(CommsInitializationError::FailedToAddSeedPeer)?;
    }
    Ok(())
}

pub struct P2pInitializer {
    config: P2pConfig,
    user_agent: String,
    seed_config: PeerSeedsConfig,
    network: Network,
    node_identity: Arc<NodeIdentity>,
    connector: Option<PubsubDomainConnector>,
}

impl P2pInitializer {
    pub fn new(
        config: P2pConfig,
        user_agent: String,
        seed_config: PeerSeedsConfig,
        network: Network,
        node_identity: Arc<NodeIdentity>,
        connector: PubsubDomainConnector,
    ) -> Self {
        Self {
            config,
            user_agent,
            seed_config,
            network,
            node_identity,
            connector: Some(connector),
        }
    }

    // Following are inlined due to Rust ICE: https://github.com/rust-lang/rust/issues/73537
    fn try_parse_seed_peers(peer_seeds_str: &[String]) -> Result<Vec<Peer>, ServiceInitializationError> {
        peer_seeds_str
            .iter()
            .map(|s| SeedPeer::from_str(s))
            .map(|r| r.map(Peer::from))
            .collect::<Result<Vec<_>, _>>()
    }

    async fn try_resolve_dns_seeds(config: &PeerSeedsConfig) -> Result<Vec<Peer>, ServiceInitializationError> {
        if config.dns_seeds.is_empty() {
            debug!(target: LOG_TARGET, "No DNS Seeds configured");
            return Ok(Vec::new());
        }

        debug!(
            target: LOG_TARGET,
            "Resolving DNS seeds (DNSSEC is enabled: {}, name servers: {}, addresses: {}) ...",
            config.dns_seeds_use_dnssec,
            config.dns_seed_name_servers,
            config
                .dns_seeds
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<String>>()
                .join(",")
        );
        let start = Instant::now();

        let resolver =
            P2pInitializer::get_dns_seed_resolver(config.dns_seeds_use_dnssec, &config.dns_seed_name_servers).await?;
        let resolving = config.dns_seeds.iter().map(|addr| {
            let mut resolver = resolver.clone();
            async move {
                let timer = Instant::now();
                let seeds_res = match timeout(Duration::from_secs(5), resolver.resolve(addr)).await {
                    Ok(res) => res,
                    Err(_) => {
                        warn!(target: LOG_TARGET, "Timeout resolving DNS seed `{addr}`");
                        Err(DnsClientError::Timeout)
                    },
                };
                // let res = (resolver.resolve(addr).await, addr);
                let res = (seeds_res, addr.clone());
                info!(target: LOG_TARGET, "Resolved DNS seed `{}` in {:.0?}", addr, timer.elapsed());
                res
            }
        });

        let peers = future::join_all(resolving)
            .await
            .into_iter()
            // Log and ignore errors
            .filter_map(|(result, addr)| match result {
                Ok(peers) => {
                    info!(
                        target: LOG_TARGET,
                        "Found {} peer(s) from `{}` in {:.0?}",
                        peers.len(),
                        addr,
                        start.elapsed()
                    );
                    Some(peers)
                },
                Err(err) => {
                    warn!(target: LOG_TARGET, "DNS seed `{addr}` failed to resolve: {err}");
                    None
                },
            })
            .flatten()
            .map(Into::into)
            .collect::<Vec<_>>();

        Ok(peers)
    }

    async fn get_dns_seed_resolver(
        dns_seeds_use_dnssec: bool,
        dns_seed_name_servers: &DnsNameServerList,
    ) -> Result<DnsSeedResolver, ServiceInitializationError> {
        if dns_seed_name_servers.is_empty() {
            return Err(ServiceInitializationError::from(DnsClientError::Connection(
                "No DNS name servers configured!".to_string(),
            )));
        }
        let mut dns_errors = Vec::new();
        for dns in dns_seed_name_servers {
            info!(target: LOG_TARGET, "Connecting to DNS name server: {dns}");
            // DNSSEC is validated end-to-end, so it applies to the system name server too - only the transport to the
            // name server differs between the two.
            let res = if dns_seeds_use_dnssec {
                DnsSeedResolver::connect_secure(dns.clone())
            } else {
                DnsSeedResolver::connect(dns.clone())
            };
            match res {
                Ok(resolver) => return Ok(resolver),
                Err(err) => {
                    warn!(target: LOG_TARGET, "Failed to connect to DNS name server: {err}");
                    dns_errors.push(err.to_string())
                },
            }
        }
        Err(ServiceInitializationError::from(DnsClientError::Connection(format!(
            "{dns_errors:?}"
        ))))
    }
}

/// Resolves the configured `peer_seeds` and `dns_seeds` again whenever the DHT rebootstraps, so that a long-running
/// node picks up seed changes made since it started.
struct ConfigSeedPeerProvider {
    seed_config: PeerSeedsConfig,
}

#[async_trait]
impl SeedPeerProvider for ConfigSeedPeerProvider {
    async fn resolve_seed_peers(&self) -> Vec<Peer> {
        let mut peers = match P2pInitializer::try_resolve_dns_seeds(&self.seed_config).await {
            Ok(peers) => peers,
            Err(err) => {
                warn!(target: LOG_TARGET, "Failed to resolve DNS seeds: {err}");
                Vec::new()
            },
        };
        match P2pInitializer::try_parse_seed_peers(&self.seed_config.peer_seeds) {
            Ok(config_peers) => peers.extend(config_peers),
            Err(err) => warn!(target: LOG_TARGET, "Failed to parse configured seed peers: {err}"),
        }
        peers
    }
}

/// Reconciles the comms proactive dialer's floor with the DHT peer pool size, returning the floor to actually
/// configure.
///
/// The DHT peer pool and the proactive dialer are both closed-loop connection-count controllers running on the
/// same tick (`connection_pool_refresh_interval` is set from `dht.connectivity.update_interval` just above).
/// They only coexist because the dialer's floor is *strictly below* the pool's target, which makes the dialer
/// silent whenever the pool is anywhere near healthy and leaves it to do the one job it is actually needed for:
/// getting this node off the floor when the pool cannot recover unaided.
///
/// With default config that relationship holds by arithmetic (8 < 6 + 6), not by design. `num_neighbouring_nodes`
/// and `num_random_nodes` are both live operator-settable keys, and any sum at or below the floor turns the
/// dialer back into a co-equal steady-state controller fighting the pool - proactively dialing peers the pool
/// then immediately disconnects as over-capacity, every refresh cycle, forever. Clamping here is what makes the
/// relationship deliberate rather than incidental.
/// Warns, loudly, about each of this node's public addresses that other nodes will drop from its identity claim (for
/// example a DNS name that is not an ordinary host name). The node still starts. Returns how many there were.
fn warn_about_unusable_public_addresses(addresses: &[Multiaddr]) -> usize {
    let mut unusable = 0usize;
    for address in addresses {
        if let Err(err) = validate_address_shape(address) {
            unusable = unusable.saturating_add(1);
            warn!(
                target: LOG_TARGET,
                "Public address '{address}' is not usable: {err}. Other nodes will drop it from this node's \
                 identity, so peers will not be able to reach this node on it. Fix p2p.public_addresses."
            );
        }
    }
    unusable
}

fn reconcile_proactive_dialing_floor(configured_floor: usize, dht_pool_size: usize) -> usize {
    if configured_floor < dht_pool_size {
        return configured_floor;
    }
    let clamped = dht_pool_size.saturating_sub(1);
    warn!(
        target: LOG_TARGET,
        "proactive_dialing_floor ({configured_floor}) >= DHT pool size ({dht_pool_size}), clamping to {clamped}. \
         The proactive dialer is a recovery mechanism and must stay strictly below the DHT peer pool size, which \
         owns the steady-state connection count - otherwise the two fight each other every refresh cycle. Raise \
         dht.num_neighbouring_nodes/dht.num_random_nodes, or lower p2p.proactive_dialing_floor, to silence this."
    );
    clamped
}

#[async_trait]
impl ServiceInitializer for P2pInitializer {
    async fn initialize(&mut self, context: ServiceInitializerContext) -> Result<(), ServiceInitializationError> {
        info!(target: LOG_TARGET, "Initializing P2P");
        let mut config = self.config.clone();
        let connector = self.connector.take().expect("P2pInitializer called more than once");

        let mut builder = CommsBuilder::new()
            .with_shutdown_signal(context.get_shutdown_signal())
            .with_node_identity(self.node_identity.clone())
            .with_node_info(NodeNetworkInfo {
                major_version: MAJOR_NETWORK_VERSION,
                minor_version: MINOR_NETWORK_VERSION,
                network_wire_byte: self.network.as_wire_byte(),
                user_agent: self.user_agent.clone(),
            })
            .with_connection_pool_refresh_interval(config.dht.connectivity.update_interval)
            .with_max_seed_peer_age(config.max_seed_peer_age)
            .with_peer_validator_config(config.dht.peer_validator_config.clone())
            .with_minimize_connections(if self.config.dht.minimize_connections {
                Some(self.config.dht.num_neighbouring_nodes + self.config.dht.num_random_nodes)
            } else {
                None
            })
            .with_reaper_min_connection_thresholds(
                self.config.dht.num_neighbouring_nodes + self.config.dht.num_random_nodes,
            )
            .with_reaper_inbound_soft_limit(config.reaper_inbound_soft_limit)
            .with_peer_manager_config(PeerManagerConfig {
                max_peer_rows: config.max_peer_rows,
                max_candidates_per_netgroup: config.max_candidates_per_netgroup,
            })
            .with_proactive_dialing_enabled(config.proactive_dialing_enabled)
            .with_proactive_dialing_floor(reconcile_proactive_dialing_floor(
                config.proactive_dialing_floor,
                self.config
                    .dht
                    .num_neighbouring_nodes
                    .saturating_add(self.config.dht.num_random_nodes),
            ))
            .set_self_liveness_check(config.listener_self_liveness_check_interval);

        if config.allow_test_addresses || config.dht.peer_validator_config.allow_test_addresses {
            // The default is false, so ensure that both settings are true in this case
            config.allow_test_addresses = true;
            builder = builder.allow_test_addresses();
            config.dht.peer_validator_config = builder.peer_validator_config().clone();
        }

        let seed_peer_provider = Arc::new(ConfigSeedPeerProvider {
            seed_config: self.seed_config.clone(),
        });
        let (comms, dht) = configure_comms_and_dht(builder, &config, connector, seed_peer_provider).await?;

        let peer_manager = comms.peer_manager();
        let node_identity = comms.node_identity();
        warn_about_unusable_public_addresses(&node_identity.public_addresses());

        let peers = match Self::try_resolve_dns_seeds(&self.seed_config).await {
            Ok(peers) => peers,
            Err(err) => {
                warn!(target: LOG_TARGET, "Failed to resolve DNS seeds: {err}");
                Vec::new()
            },
        };
        add_seed_peers(&peer_manager, &node_identity, peers).await?;

        let peers = Self::try_parse_seed_peers(&self.seed_config.peer_seeds)?;

        add_seed_peers(&peer_manager, &node_identity, peers).await?;

        context.register_handle(comms.connectivity());
        context.register_handle(peer_manager);
        context.register_handle(comms);
        context.register_handle(dht);
        debug!(target: LOG_TARGET, "P2P Initialized");
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use tari_common::configuration::Network;
    use tari_comms::connection_manager::WireMode;

    use super::*;
    use crate::P2pConfig;

    #[test]
    fn zero_listener_limits_are_rejected_at_config_load() {
        assert!(validate_listener_limits(&P2pConfig::default()).is_ok());

        let configs = [
            P2pConfig {
                listener_handshake_timeout: Duration::ZERO,
                ..Default::default()
            },
            P2pConfig {
                max_inbound_connections: 0,
                ..Default::default()
            },
            P2pConfig {
                listener_max_handshakes_per_ip: 0,
                ..Default::default()
            },
            P2pConfig {
                max_inbound_connections_per_ip: 0,
                ..Default::default()
            },
        ];
        for config in configs {
            let err = validate_listener_limits(&config).unwrap_err();
            assert!(matches!(err, CommsInitializationError::InvalidListenerConfig(_)));
        }
    }

    #[test]
    fn non_loopback_control_address_is_allowed_by_default() {
        let shutdown = tari_shutdown::Shutdown::new();
        let config = TorTransportConfig {
            control_address: "/ip4/10.0.0.5/tcp/9051".parse().unwrap(),
            ..Default::default()
        };
        initialize_hidden_service(config.clone(), shutdown.to_signal()).unwrap();

        let config = TorTransportConfig {
            allow_non_loopback_control_address: false,
            ..config
        };
        let err = initialize_hidden_service(config, shutdown.to_signal()).err().unwrap();
        assert!(matches!(err, CommsInitializationError::NonLoopbackTorControlAddress(_)));
        assert!(matches!(err.to_exit_error().exit_code, ExitCode::ConfigError));
    }

    #[tokio::test]
    async fn silent_control_port_times_out_as_tor_offline() {
        // Accepts the control connection and never replies.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut sockets = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                sockets.push(socket);
            }
        });
        let shutdown = tari_shutdown::Shutdown::new();
        let config = TorTransportConfig {
            control_address: format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap(),
            ..Default::default()
        };
        let mut ctl = initialize_hidden_service(config, shutdown.to_signal()).unwrap();

        let err = connect_hidden_service(&mut ctl, shutdown.to_signal(), Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(matches!(err, CommsInitializationError::TorControlTimeout(_)));
        assert!(matches!(err.to_exit_error().exit_code, ExitCode::TorOffline));
    }

    #[tokio::test]
    async fn unusable_cookie_file_exits_with_unreadable_cookie_code() {
        // Accepts the control connection; cookie files are read before anything is sent, so no replies are needed.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut sockets = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                sockets.push(socket);
            }
        });
        let temp_dir = tempfile::tempdir().unwrap();
        let short_cookie = temp_dir.path().join("control_auth_cookie");
        fs::write(&short_cookie, [0xab; 31]).unwrap();

        for path in [temp_dir.path().join("missing"), short_cookie] {
            let shutdown = tari_shutdown::Shutdown::new();
            let node_identity = Arc::new(NodeIdentity::random(
                &mut rand::rng(),
                "/ip4/127.0.0.1/tcp/0".parse().unwrap(),
                PeerFeatures::COMMUNICATION_NODE,
            ));
            let (inbound_tx, _inbound_rx) = mpsc::channel(1);
            let (comms, _dht, _events) = initialize_local_test_comms(
                node_identity,
                crate::comms_connector::InboundDomainConnector::new(inbound_tx),
                temp_dir.path().join("db"),
                Duration::from_secs(1),
                vec![],
                shutdown.to_signal(),
            )
            .await
            .unwrap();
            let transport = TransportConfig::new_tor(TorTransportConfig {
                control_address: format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap(),
                control_auth: format!("cookie=@{}", path.display()).parse().unwrap(),
                ..Default::default()
            });
            let err = spawn_comms_using_transport(comms, transport, |_| {})
                .await
                .err()
                .unwrap();
            assert!(
                matches!(err.to_exit_error().exit_code, ExitCode::TorAuthUnreadableCookie),
                "unexpected error: {err:?}"
            );
        }
    }

    #[test]
    fn tor_auth_failures_are_auth_configuration_errors() {
        for err in [
            tor::TorClientError::SafeCookieServerHashMismatch,
            tor::TorClientError::PasswordContainsLineBreak,
            tor::TorClientError::AuthenticationRejected("515 Authentication failed".to_string()),
        ] {
            let err = CommsInitializationError::from(HiddenServiceControllerError::TorClientError(err));
            assert!(matches!(err.to_exit_error().exit_code, ExitCode::TorAuthConfiguration));
        }
    }

    #[test]
    fn invalid_cookie_hex_is_a_config_error() {
        let config = TorTransportConfig {
            control_auth: crate::TorControlAuthentication::hex("8b6f".to_string()),
            ..Default::default()
        };
        let err = config.to_control_auth().unwrap_err();
        assert!(matches!(err.to_exit_error().exit_code, ExitCode::ConfigError));
    }

    #[test]
    fn self_liveness_network_wire_byte_is_consistent() {
        let wire_mode = WireMode::Liveness;
        assert_eq!(wire_mode.as_byte(), Network::RESERVED_WIRE_BYTE);
    }

    /// The pool size used here is `P2pInitializer`'s own expression for it, so this test tracks the wiring
    /// rather than a copy of it.
    fn dht_pool_size(config: &P2pConfig) -> usize {
        config
            .dht
            .num_neighbouring_nodes
            .saturating_add(config.dht.num_random_nodes)
    }

    /// The regression this whole change exists to prevent: a DHT peer pool sized at or below the proactive
    /// dialer's floor turns the dialer into a second steady-state connection-count controller, dialing peers
    /// the pool immediately disconnects as over-capacity, every refresh cycle, forever. Both keys are live and
    /// operator-settable, so the invariant has to be enforced at wire-up, not assumed.
    #[test]
    fn floor_is_clamped_strictly_below_a_small_dht_pool() {
        let mut config = P2pConfig::default();
        config.dht.num_neighbouring_nodes = 2;
        config.dht.num_random_nodes = 2;

        let pool_size = dht_pool_size(&config);
        assert!(
            config.proactive_dialing_floor >= pool_size,
            "test setup is wrong: this test needs a pool size that conflicts with the default floor"
        );

        let floor = reconcile_proactive_dialing_floor(config.proactive_dialing_floor, pool_size);
        assert!(
            floor < pool_size,
            "the proactive dialing floor ({floor}) must end up strictly below the DHT pool size ({pool_size})"
        );
    }

    /// The default base node configuration must not be clamped - if it is, the default floor and the default
    /// pool size have drifted into conflict and the arithmetic that keeps the two controllers apart no longer
    /// holds out of the box.
    #[test]
    fn default_config_needs_no_clamping() {
        let config = P2pConfig::default();
        let pool_size = dht_pool_size(&config);

        assert_eq!(
            reconcile_proactive_dialing_floor(config.proactive_dialing_floor, pool_size),
            config.proactive_dialing_floor,
            "the default proactive dialing floor ({}) should already be strictly below the default DHT pool size \
             ({pool_size})",
            config.proactive_dialing_floor
        );
        assert!(config.proactive_dialing_floor < pool_size);
    }

    /// A floor exactly equal to the pool size is still a conflict - the two controllers would chase adjacent
    /// numbers on the same tick - so the clamp is `<`, not `<=`.
    #[test]
    fn floor_equal_to_pool_size_is_still_clamped() {
        assert_eq!(reconcile_proactive_dialing_floor(6, 6), 5);
    }

    /// A degenerate pool size cannot have anything strictly below it other than zero, which disables proactive
    /// dialing entirely. That is the correct outcome and must not underflow.
    #[test]
    fn zero_pool_size_clamps_to_zero_without_underflowing() {
        assert_eq!(reconcile_proactive_dialing_floor(8, 0), 0);
    }

    #[test]
    fn unusable_public_addresses_are_reported() {
        let addresses = vec![
            "/ip4/23.23.23.23/tcp/18189".parse().unwrap(),
            "/dns4/node.example.com/tcp/18189".parse().unwrap(),
            "/dns4/my_node.example.com/tcp/18189".parse().unwrap(),
            "/dns4/127.1/tcp/18189".parse().unwrap(),
        ];
        assert_eq!(warn_about_unusable_public_addresses(&addresses), 2);
    }
}
