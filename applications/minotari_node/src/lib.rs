// Copyright 2022. The Tari Project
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

// non-64-bit not supported
minotari_app_utilities::deny_non_64_bit_archs!();

#[macro_use]
mod table;

mod bootstrap;
mod builder;
pub mod cli;
mod commands;
pub mod config;
mod consensus_constants_tracker;
mod grpc;
mod grpc_method;
#[cfg(feature = "metrics")]
mod metrics;
mod recovery;
mod utils;

mod http;
mod xmrig_proxy;
use std::{sync::Arc, time::Duration};

use commands::{cli_loop::CliLoop, command::CommandContext};
use futures::FutureExt;
pub use grpc_method::GrpcMethod;
pub use http::HttpCacheConfig;
use log::*;
use minotari_app_grpc::{
    authentication::GrpcAuthLayer,
    tari_rpc::{
        self,
        base_node_server::SERVICE_NAME as BASE_NODE_GRPC_SERVICE_NAME,
        readiness_status::State as ReadinessState,
    },
    tls::identity::read_identity,
};
use minotari_app_utilities::common_cli_args::CommonCliArgs;
use tari_common::{
    MAX_GRPC_MESSAGE_SIZE,
    configuration::bootstrap::{ApplicationType, grpc_default_port},
    exit_codes::{ExitCode, ExitError},
};
use tari_common_types::grpc_authentication::GrpcAuthentication;
use tari_comms::{NodeIdentity, multiaddr::Multiaddr, utils::multiaddr::multiaddr_to_socketaddr};
use tari_core::base_node::{StateMachineHandle, state_machine_service::states::StatusInfo};
use tari_shutdown::{Shutdown, ShutdownSignal};
use tokio::{
    task::{self, JoinHandle},
    time::timeout,
};
use tonic::transport::{Identity, Server, ServerTlsConfig};
use tonic_health::{ServingStatus, server::HealthReporter};

pub use crate::config::{ApplicationConfig, BaseNodeConfig, DatabaseType};
#[cfg(feature = "metrics")]
pub use crate::metrics::MetricsConfig;
use crate::{cli::Cli, grpc::readiness_grpc_server::ReadinessGrpcServer};

const LOG_TARGET: &str = "minotari::base_node::app";
const GRPC_HEALTH_OVERALL_SERVICE_NAME: &str = "";

/// How often the main gRPC server sends an HTTP/2 PING on each client connection, whether or not the connection has
/// open requests. A client that has gone away, or whose connection is half-open, is found by the missing ack.
const GRPC_HTTP2_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
/// How long the main gRPC server waits for the ack of an HTTP/2 keepalive PING before it closes the connection and
/// frees its HTTP/2 and hyper buffers.
const GRPC_HTTP2_KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(20);
/// Idle time before the OS starts sending TCP keepalive probes on accepted gRPC sockets. This catches half-open TCP
/// connections, for example behind a NAT that dropped its mapping, below the HTTP/2 layer.
const GRPC_TCP_KEEPALIVE: Duration = Duration::from_secs(60);

pub async fn run_base_node(
    shutdown: Shutdown,
    node_identity: Arc<NodeIdentity>,
    config: Arc<ApplicationConfig>,
) -> Result<(), ExitError> {
    let data_dir = config.base_node.data_dir.clone();
    let data_dir_str = data_dir.clone().into_os_string().into_string().unwrap();

    let mut config_path = data_dir.clone();
    config_path.push("config.toml");

    let cli = Cli {
        common: CommonCliArgs {
            base_path: data_dir_str,
            config: config_path.into_os_string().into_string().unwrap(),
            log_config: None,
            log_path: None,
            network: None,
            config_property_overrides: vec![],
        },
        init: true,
        rebuild_db: false,
        non_interactive_mode: true,
        watch: None,
        profile_with_tokio_console: false,
        mining_enabled: false,
        grpc_enabled: false,
        grpc_address: None,
        second_layer_grpc_enabled: false,
        disable_splash_screen: true,
        print_env: false,
        libtor_data_dir: None,
    };

    run_base_node_with_cli(node_identity, config, cli, shutdown).await
}

/// Sets up the base node and runs the cli_loop
#[allow(clippy::too_many_lines)]
pub async fn run_base_node_with_cli(
    node_identity: Arc<NodeIdentity>,
    config: Arc<ApplicationConfig>,
    cli: Cli,
    shutdown: Shutdown,
) -> Result<(), ExitError> {
    #[cfg(feature = "metrics")]
    {
        metrics::install(
            ApplicationType::BaseNode,
            &node_identity,
            &config.metrics,
            shutdown.to_signal(),
        );
    }

    let grpc_params = if config.base_node.grpc_enabled {
        Some(prepare_grpc_params(&config).await?)
    } else {
        None
    };

    let (readiness_grpc_server, readiness_handler) = ReadinessGrpcServer::new();
    let readiness_grpc_shutdown = Shutdown::new();
    let mut readiness_task: Option<JoinHandle<Result<(), anyhow::Error>>> = None;
    if let Some((grpc_address, auth, health_requires_auth, tls_identity)) = &grpc_params {
        if config.base_node.grpc_readiness_enabled {
            readiness_task = Some(task::spawn(run_grpc(
                readiness_grpc_server,
                grpc_address.clone(),
                auth.clone(),
                *health_requires_auth,
                tls_identity.clone(),
                None,
                readiness_grpc_shutdown.to_signal(),
            )));
        } else {
            info!(target: LOG_TARGET, "Readiness gRPC server will not be started.");
        }
    } else {
        info!(target: LOG_TARGET, "Readiness gRPC server will not be started.");
    }
    readiness_handler.send_readiness_status(ReadinessState::StartingUp);

    if cli.rebuild_db {
        info!(target: LOG_TARGET, "Node is in recovery mode, entering recovery");
        readiness_handler.send_readiness_status(ReadinessState::RecoveringPreparing);
        recovery::initiate_recover_db(&config.base_node)?;
        readiness_handler.send_readiness_status(ReadinessState::RecoveringRebuilding);
        recovery::run_recovery(&config.base_node, readiness_handler)
            .await
            .map_err(|e| ExitError::new(ExitCode::RecoveryError, e))?;
        return Ok(());
    };

    // Build, node, build!
    let ctx =
        builder::configure_and_initialize_node(config.clone(), node_identity, shutdown.to_signal(), &readiness_handler)
            .await?;

    ctx.start()
        .map_err(|e| ExitError::new(ExitCode::DatabaseError, format!("Could not start database.{e:?}")))?;

    // Run, node, run!
    let context = CommandContext::new(&ctx, shutdown.clone(), cli.common.config_property_overrides.clone());
    readiness_handler.send_readiness_status(ReadinessState::Ready);

    readiness_grpc_shutdown.trigger();
    if let Some(task) = readiness_task {
        // The readiness gRPC server listens on the same address as the main gRPC server,
        // so we MUST ensure its socket is fully released before binding the main server,
        // otherwise the main bind will fail with EADDRINUSE.
        const READINESS_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
        // Keep an abort handle so that on timeout we can cancel the task and await its
        // termination, which guarantees the listener is dropped before we continue. Simply
        // dropping the JoinHandle does NOT cancel the task.
        let abort_handle = task.abort_handle();
        match timeout(READINESS_SHUTDOWN_TIMEOUT, task).await {
            Ok(Ok(Ok(()))) => {
                info!(target: LOG_TARGET, "Readiness gRPC server shutdown successfully");
            },
            Ok(Ok(Err(e))) => {
                error!(target: LOG_TARGET, "Readiness gRPC server returned an error: {e}");
            },
            Ok(Err(e)) => {
                error!(target: LOG_TARGET, "Readiness gRPC server task failed: {e}");
            },
            Err(_elapsed) => {
                error!(
                    target: LOG_TARGET,
                    "Readiness gRPC server shutdown did not complete in {:?}; aborting it to release the listener",
                    READINESS_SHUTDOWN_TIMEOUT
                );
                abort_handle.abort();
                // Yield once so the abort is observed and the task's listener is dropped
                // before we attempt to bind the main gRPC server on the same address.
                tokio::task::yield_now().await;
            },
        }
    }

    // Go, GRPC, go go
    let grpc = grpc::base_node_grpc_server::BaseNodeGrpcServer::from_base_node_context(&ctx, config.base_node.clone());

    if let Some((grpc_address, auth, health_requires_auth, tls_identity)) = grpc_params {
        // Spawn the main gRPC server and keep its handle so a bind failure (e.g. EADDRINUSE)
        // is surfaced as a fatal startup error rather than silently disabling gRPC for the
        // lifetime of the process.
        let grpc_handle = task::spawn(run_grpc(
            grpc,
            grpc_address.clone(),
            auth.clone(),
            health_requires_auth,
            tls_identity,
            Some(ctx.state_machine()),
            shutdown.to_signal(),
        ));

        // Give the server a brief window to either bind successfully or fail. tonic does the
        // bind inside the future, so a successful bind means the future is still pending after
        // this short wait. A bind error returns essentially immediately.
        match timeout(std::time::Duration::from_millis(500), grpc_handle).await {
            Err(_still_running) => {
                // Still running after the wait → bind succeeded.
            },
            Ok(Ok(Ok(()))) => {
                // Server returned Ok before we even got here — only possible on immediate
                // shutdown signal, which would be unusual at this stage but is not an error.
                info!(target: LOG_TARGET, "GRPC server returned during startup window");
            },
            Ok(Ok(Err(e))) => {
                return Err(ExitError::new(
                    ExitCode::GrpcError,
                    format!("Failed to start gRPC server on {grpc_address}: {e}"),
                ));
            },
            Ok(Err(e)) => {
                return Err(ExitError::new(
                    ExitCode::GrpcError,
                    format!("gRPC server task panicked during startup: {e}"),
                ));
            },
        }
    }

    // Start the built-in XMRig proxy if enabled
    if config.base_node.xmrig_proxy_enabled {
        if config.base_node.xmrig_proxy_wallet_payment_address.is_empty() {
            warn!(
                target: LOG_TARGET,
                "xmrig_proxy_enabled is true but xmrig_proxy_wallet_payment_address is not set. XMRig proxy will not \
                 start."
            );
        } else {
            let proxy_wallet_address = config.base_node.xmrig_proxy_wallet_payment_address.clone();
            let proxy_listener = config.base_node.xmrig_proxy_address.clone();
            let proxy_extra = config.base_node.xmrig_proxy_coinbase_extra.as_bytes().to_vec();
            let proxy_range_proof = config.base_node.xmrig_proxy_range_proof_type;
            let signal = shutdown.to_signal();
            let network = config.base_node.network;
            let node_service = ctx.local_node();
            let consensus_rules = ctx.consensus_rules().clone();
            let state_machine = ctx.state_machine();

            match proxy_wallet_address.parse::<tari_common_types::tari_address::TariAddress>() {
                Ok(wallet_addr) if wallet_addr.network() == network => {
                    task::spawn(async move {
                        if let Err(e) = xmrig_proxy::run_xmrig_proxy(
                            node_service,
                            consensus_rules,
                            state_machine,
                            proxy_listener,
                            wallet_addr,
                            proxy_extra,
                            proxy_range_proof,
                            signal,
                        )
                        .await
                        {
                            error!(target: LOG_TARGET, "XMRig proxy error: {e}");
                        }
                    });
                },
                Ok(wallet_addr) => {
                    warn!(
                        target: LOG_TARGET,
                        "Invalid xmrig_proxy_wallet_payment_address: address network '{}' does not match node \
                         network '{network}'. XMRig proxy will not start.",
                        wallet_addr.network()
                    );
                },
                Err(e) => {
                    warn!(
                        target: LOG_TARGET,
                        "Invalid xmrig_proxy_wallet_payment_address: {e}. XMRig proxy will not start."
                    );
                },
            }
        }
    }

    let main_loop = CliLoop::new(context, cli.watch, cli.non_interactive_mode);
    if !cli.non_interactive_mode {
        info!(
            target: LOG_TARGET,
            "Node has been successfully configured and initialized. Starting CLI loop."
        );
    }
    if !config.base_node.force_sync_peers.is_empty() {
        warn!(
            target: LOG_TARGET,
            "Force Sync Peers have been set! This node will only sync to the nodes in this set."
        );
    }

    info!(target: LOG_TARGET, "Minotari base node has STARTED");
    main_loop.cli_loop(cli.disable_splash_screen).await;
    ctx.wait_for_shutdown().await;

    println!("Goodbye!");
    Ok(())
}

/// Runs the gRPC server
async fn run_grpc<T: tari_rpc::base_node_server::BaseNode>(
    grpc: T,
    grpc_address: Multiaddr,
    auth_config: GrpcAuthentication,
    health_requires_auth: bool,
    tls_identity: Option<Identity>,
    health_state_machine: Option<StateMachineHandle>,
    interrupt_signal: ShutdownSignal,
) -> Result<(), anyhow::Error> {
    info!(target: LOG_TARGET, "Starting GRPC on {grpc_address}");

    let grpc_address = multiaddr_to_socketaddr(&grpc_address)?;
    let auth_layer = GrpcAuthLayer::new(auth_config, health_requires_auth)
        .ok_or_else(|| anyhow::anyhow!("Unable to prepare server gRPC authentication"))?;

    let sized_server = minotari_app_grpc::tari_rpc::base_node_server::BaseNodeServer::new(grpc)
        .max_decoding_message_size(MAX_GRPC_MESSAGE_SIZE)
        .max_encoding_message_size(MAX_GRPC_MESSAGE_SIZE);

    let mut server_builder = grpc_server_builder(
        GRPC_HTTP2_KEEPALIVE_INTERVAL,
        GRPC_HTTP2_KEEPALIVE_TIMEOUT,
        GRPC_TCP_KEEPALIVE,
    );
    if let Some(identity) = tls_identity {
        server_builder = server_builder.tls_config(ServerTlsConfig::new().identity(identity))?;
    }

    let router = server_builder.layer(auth_layer).add_service(sized_server);

    if let Some(state_machine_handle) = health_state_machine {
        let (mut health_reporter, health_service) = tonic_health::server::health_reporter();
        let mut status_watch = state_machine_handle.get_status_info_watch();
        let is_serving = is_grpc_health_serving(&status_watch.borrow_and_update());
        update_grpc_health_status(&mut health_reporter, is_serving).await;
        spawn_grpc_health_updater(health_reporter, status_watch, is_serving);

        router
            .add_service(health_service)
            .serve_with_shutdown(grpc_address, interrupt_signal.map(|_| ()))
            .await
    } else {
        router
            .serve_with_shutdown(grpc_address, interrupt_signal.map(|_| ()))
            .await
    }
    .map_err(|err| {
        error!(target: LOG_TARGET, "GRPC encountered an error: {err:?}");
        err
    })?;

    info!(target: LOG_TARGET, "Stopping GRPC");
    Ok(())
}

/// Creates the builder for the main gRPC server with HTTP/2 and TCP keepalives enabled, so that dead and half-open
/// client connections are closed instead of being held forever. TLS, when enabled, is added on top of this builder.
/// The durations are parameters so that tests can use short values.
fn grpc_server_builder(
    http2_keepalive_interval: Duration,
    http2_keepalive_timeout: Duration,
    tcp_keepalive: Duration,
) -> Server {
    Server::builder()
        .http2_keepalive_interval(Some(http2_keepalive_interval))
        .http2_keepalive_timeout(Some(http2_keepalive_timeout))
        .tcp_keepalive(Some(tcp_keepalive))
}

fn spawn_grpc_health_updater(
    mut health_reporter: HealthReporter,
    mut status_watch: tokio::sync::watch::Receiver<StatusInfo>,
    mut last_is_serving: bool,
) {
    task::spawn(async move {
        loop {
            if status_watch.changed().await.is_err() {
                break;
            }
            let is_serving = is_grpc_health_serving(&status_watch.borrow());
            if is_serving == last_is_serving {
                continue;
            }
            update_grpc_health_status(&mut health_reporter, is_serving).await;
            last_is_serving = is_serving;
        }
    });
}

async fn update_grpc_health_status(health_reporter: &mut HealthReporter, is_serving: bool) {
    health_reporter
        .set_service_status(GRPC_HEALTH_OVERALL_SERVICE_NAME, grpc_serving_status(is_serving))
        .await;
    health_reporter
        .set_service_status(BASE_NODE_GRPC_SERVICE_NAME, grpc_serving_status(is_serving))
        .await;
}

fn grpc_serving_status(is_serving: bool) -> ServingStatus {
    if is_serving {
        ServingStatus::Serving
    } else {
        ServingStatus::NotServing
    }
}

fn is_grpc_health_serving(status: &StatusInfo) -> bool {
    status.bootstrapped && status.state_info.is_synced()
}

/// Prepares the parameters required to call the `run_grpc` function
async fn prepare_grpc_params(
    config: &ApplicationConfig,
) -> Result<(Multiaddr, GrpcAuthentication, bool, Option<Identity>), ExitError> {
    let grpc_address = config.base_node.grpc_address.clone().unwrap_or_else(|| {
        let port = grpc_default_port(ApplicationType::BaseNode, config.base_node.network);
        format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap()
    });

    let auth = config.base_node.grpc_authentication.clone();
    let health_requires_auth = config.base_node.grpc_health_requires_auth;
    if let Some(warning) = minotari_app_grpc::tls::validate_grpc_auth_transport(
        &grpc_address,
        config.base_node.grpc_tls_enabled,
        &auth,
        config.base_node.grpc_require_secure_auth,
    )
    .map_err(|e| ExitError::new(ExitCode::ConfigError, e))?
    {
        warn!(target: LOG_TARGET, "{warning}");
    }

    let mut tls_identity = None;
    if config.base_node.grpc_tls_enabled {
        tls_identity = read_identity(config.base_node.config_dir.clone())
            .await
            .map(Some)
            .map_err(|e| ExitError::new(ExitCode::TlsConfigurationError, e.to_string()))?;
    }

    Ok((grpc_address, auth, health_requires_auth, tls_identity))
}

#[cfg(test)]
mod tests {
    use std::{net::SocketAddr, time::Duration};

    use futures::FutureExt;
    use minotari_app_grpc::tari_rpc::base_node_server::SERVICE_NAME as BASE_NODE_GRPC_SERVICE_NAME;
    use tari_core::base_node::state_machine_service::states::{
        StateInfo,
        StatusInfo,
        events_and_states::ListeningInfo,
    };
    use tari_shutdown::Shutdown;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        time::Instant,
    };
    use tonic::{Code, Request, transport::server::TcpIncoming};
    use tonic_health::{
        ServingStatus,
        pb::{HealthCheckRequest, health_check_response, health_server::Health},
        server::HealthService,
    };

    use super::{grpc_serving_status, is_grpc_health_serving};

    fn status_info(bootstrapped: bool, state_info: StateInfo) -> StatusInfo {
        StatusInfo {
            bootstrapped,
            state_info,
            ..StatusInfo::default()
        }
    }

    fn expected_wire_status(status: ServingStatus) -> i32 {
        health_check_response::ServingStatus::from(status) as i32
    }

    async fn assert_health_status(service: &HealthService, service_name: &str, expected: ServingStatus) {
        let response = service
            .check(Request::new(HealthCheckRequest {
                service: service_name.to_string(),
            }))
            .await
            .unwrap()
            .into_inner();

        assert_eq!(response.status, expected_wire_status(expected));
    }

    async fn assert_health_service_not_registered(service: &HealthService, service_name: &str) {
        let err = service
            .check(Request::new(HealthCheckRequest {
                service: service_name.to_string(),
            }))
            .await
            .unwrap_err();

        assert_eq!(err.code(), Code::NotFound);
    }

    #[test]
    fn grpc_serving_status_maps_boolean_to_tonic_status() {
        assert_eq!(grpc_serving_status(true), ServingStatus::Serving);
        assert_eq!(grpc_serving_status(false), ServingStatus::NotServing);
    }

    #[test]
    fn grpc_health_is_serving_only_when_bootstrapped_and_synced() {
        let synced_listening = StateInfo::Listening(ListeningInfo::new(true, 0, 0, false));
        let unsynced_listening = StateInfo::Listening(ListeningInfo::new(false, 0, 1, false));

        assert!(is_grpc_health_serving(&status_info(true, synced_listening.clone())));
        assert!(!is_grpc_health_serving(&status_info(false, synced_listening)));
        assert!(!is_grpc_health_serving(&status_info(true, unsynced_listening)));
        assert!(!is_grpc_health_serving(&status_info(true, StateInfo::StartUp)));
    }

    #[tokio::test]
    async fn update_grpc_health_status_updates_overall_and_base_node_services() {
        let (mut health_reporter, _health_server) = tonic_health::server::health_reporter();
        let health_service = HealthService::from_health_reporter(health_reporter.clone());

        super::update_grpc_health_status(&mut health_reporter, false).await;

        assert_health_status(
            &health_service,
            super::GRPC_HEALTH_OVERALL_SERVICE_NAME,
            ServingStatus::NotServing,
        )
        .await;
        assert_health_status(&health_service, BASE_NODE_GRPC_SERVICE_NAME, ServingStatus::NotServing).await;
        assert_health_service_not_registered(&health_service, "unknown.service").await;

        super::update_grpc_health_status(&mut health_reporter, true).await;

        assert_health_status(
            &health_service,
            super::GRPC_HEALTH_OVERALL_SERVICE_NAME,
            ServingStatus::Serving,
        )
        .await;
        assert_health_status(&health_service, BASE_NODE_GRPC_SERVICE_NAME, ServingStatus::Serving).await;
    }

    const HTTP2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
    const FRAME_TYPE_SETTINGS: u8 = 0x4;
    const FRAME_TYPE_PING: u8 = 0x6;
    const FLAG_ACK: u8 = 0x1;

    /// What a raw HTTP/2 test client saw before it stopped reading.
    struct ClientOutcome {
        pings_received: usize,
        closed_by_server: bool,
    }

    /// Starts a gRPC server built by `grpc_server_builder` with short keepalive durations on a local port.
    async fn start_keepalive_test_server(
        http2_keepalive_interval: Duration,
        http2_keepalive_timeout: Duration,
        shutdown: &Shutdown,
    ) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (_health_reporter, health_service) = tonic_health::server::health_reporter();
        let signal = shutdown.to_signal();
        tokio::spawn(async move {
            super::grpc_server_builder(
                http2_keepalive_interval,
                http2_keepalive_timeout,
                Duration::from_secs(60),
            )
            .add_service(health_service)
            .serve_with_incoming_shutdown(TcpIncoming::from(listener), signal.map(|_| ()))
            .await
            .unwrap();
        });
        address
    }

    fn frame(frame_type: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
        let length = u32::try_from(payload.len()).unwrap().to_be_bytes();
        let mut bytes = vec![length[1], length[2], length[3], frame_type, flags, 0, 0, 0, 0];
        bytes.extend_from_slice(payload);
        bytes
    }

    /// Reads one HTTP/2 frame. Returns `None` once the server has closed the connection.
    async fn read_frame(stream: &mut TcpStream) -> Option<(u8, u8, Vec<u8>)> {
        let mut header = [0u8; 9];
        if stream.read_exact(&mut header).await.is_err() {
            return None;
        }
        let length = usize::from(header[0]) << 16 | usize::from(header[1]) << 8 | usize::from(header[2]);
        let mut payload = vec![0u8; length];
        if stream.read_exact(&mut payload).await.is_err() {
            return None;
        }
        Some((header[3], header[4], payload))
    }

    /// Opens a raw HTTP/2 connection and reads frames until the server closes it or `run_for` passes. SETTINGS are
    /// always acked; keepalive PINGs are acked only when `answer_pings` is set.
    async fn run_raw_http2_client(address: SocketAddr, answer_pings: bool, run_for: Duration) -> ClientOutcome {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(HTTP2_PREFACE).await.unwrap();
        stream.write_all(&frame(FRAME_TYPE_SETTINGS, 0, &[])).await.unwrap();

        let mut outcome = ClientOutcome {
            pings_received: 0,
            closed_by_server: false,
        };
        let deadline = Instant::now().checked_add(run_for).unwrap();
        loop {
            let next = match tokio::time::timeout_at(deadline, read_frame(&mut stream)).await {
                Ok(next) => next,
                Err(_elapsed) => return outcome,
            };
            let Some((frame_type, flags, payload)) = next else {
                outcome.closed_by_server = true;
                return outcome;
            };
            if frame_type == FRAME_TYPE_SETTINGS && flags & FLAG_ACK == 0 {
                stream
                    .write_all(&frame(FRAME_TYPE_SETTINGS, FLAG_ACK, &[]))
                    .await
                    .unwrap();
            }
            if frame_type == FRAME_TYPE_PING && flags & FLAG_ACK == 0 {
                outcome.pings_received = outcome.pings_received.saturating_add(1);
                if answer_pings {
                    // A write can fail only if the server already closed the connection, which the next read reports
                    let _ignore = stream.write_all(&frame(FRAME_TYPE_PING, FLAG_ACK, &payload)).await;
                }
            }
        }
    }

    #[tokio::test]
    async fn grpc_server_closes_connection_that_does_not_ack_keepalive_pings() {
        let interval = Duration::from_secs(1);
        let ack_timeout = Duration::from_secs(1);
        let slack = Duration::from_secs(3);
        let shutdown = Shutdown::new();
        let address = start_keepalive_test_server(interval, ack_timeout, &shutdown).await;

        let started = Instant::now();
        let outcome = run_raw_http2_client(address, false, interval + ack_timeout + slack).await;

        assert!(outcome.pings_received >= 1, "server never sent a keepalive PING");
        assert!(
            outcome.closed_by_server,
            "server kept a connection that does not ack keepalive PINGs open for {:?}",
            started.elapsed()
        );
        assert!(
            started.elapsed() >= interval,
            "connection closed before the first keepalive PING was due"
        );
    }

    #[tokio::test]
    async fn grpc_server_keeps_connection_that_acks_keepalive_pings() {
        let interval = Duration::from_secs(1);
        let ack_timeout = Duration::from_secs(1);
        let shutdown = Shutdown::new();
        let address = start_keepalive_test_server(interval, ack_timeout, &shutdown).await;

        // Long enough for the silent client in the test above to be disconnected twice over
        let run_for = (interval + ack_timeout) * 2;
        let outcome = run_raw_http2_client(address, true, run_for).await;

        assert!(
            outcome.pings_received >= 2,
            "expected repeated keepalive PINGs, got {}",
            outcome.pings_received
        );
        assert!(
            !outcome.closed_by_server,
            "server closed a connection that acks keepalive PINGs"
        );
    }

    #[tokio::test]
    async fn run_grpc_enforces_auth_on_base_node_and_respects_health_auth_flag() {
        use minotari_app_grpc::{
            authentication::ClientAuthenticationInterceptor,
            tari_rpc::{Empty, base_node_client::BaseNodeClient},
        };
        use tari_common_types::grpc_authentication::GrpcAuthentication;
        use tari_utilities::SafePassword;
        use tokio::sync::{broadcast, watch};
        use tonic::transport::Endpoint;
        use tonic_health::pb::health_client::HealthClient;

        use crate::{BaseNodeConfig, grpc::readiness_grpc_server::ReadinessGrpcServer};

        let auth = GrpcAuthentication::Basic {
            username: "admin".to_string(),
            password: SafePassword::from("secret"),
        };

        for (health_requires_auth, expect_anon_health_ok) in [
            (BaseNodeConfig::default().grpc_health_requires_auth, true),
            (true, false),
        ] {
            let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = probe.local_addr().unwrap().port();
            drop(probe);
            let multiaddr: tari_comms::multiaddr::Multiaddr = format!("/ip4/127.0.0.1/tcp/{port}").parse().unwrap();

            let (tx_events, _) = broadcast::channel(1);
            let (_tx_status, rx_status) = watch::channel(status_info(
                true,
                StateInfo::Listening(ListeningInfo::new(true, 0, 0, false)),
            ));
            let shutdown = Shutdown::new();
            let handle = tari_core::base_node::StateMachineHandle::new(tx_events, rx_status, shutdown.to_signal());
            let (readiness_server, _) = ReadinessGrpcServer::new();

            let server_auth = auth.clone();
            let server_addr = multiaddr.clone();
            let server_signal = shutdown.to_signal();
            let server_task = tokio::spawn(async move {
                super::run_grpc(
                    readiness_server,
                    server_addr,
                    server_auth,
                    health_requires_auth,
                    None,
                    Some(handle),
                    server_signal,
                )
                .await
            });

            let endpoint = Endpoint::from_shared(format!("http://127.0.0.1:{port}")).unwrap();
            let mut channel = None;
            for _ in 0..250 {
                if let Ok(ch) = endpoint.connect().await {
                    channel = Some(ch);
                    break;
                }
                if server_task.is_finished() {
                    let res = server_task.await;
                    panic!("run_grpc exited before accepting connections: {res:?}");
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let channel = channel.expect("run_grpc should bind on ephemeral local port");

            // 1. Health/Check without credentials
            let mut anon_health = HealthClient::new(channel.clone());
            let anon_health_res = anon_health
                .check(HealthCheckRequest {
                    service: BASE_NODE_GRPC_SERVICE_NAME.to_string(),
                })
                .await;
            if expect_anon_health_ok {
                assert_eq!(
                    anon_health_res.unwrap().into_inner().status,
                    expected_wire_status(ServingStatus::Serving)
                );
            } else {
                assert_eq!(anon_health_res.unwrap_err().code(), Code::Unauthenticated);
            }

            // 2. Health/Check with valid credentials always succeeds
            let auth_interceptor = ClientAuthenticationInterceptor::create(&auth).unwrap();
            let mut authed_health = HealthClient::with_interceptor(channel.clone(), auth_interceptor);
            let authed_health_res = authed_health
                .check(HealthCheckRequest {
                    service: BASE_NODE_GRPC_SERVICE_NAME.to_string(),
                })
                .await
                .unwrap()
                .into_inner();
            assert_eq!(authed_health_res.status, expected_wire_status(ServingStatus::Serving));

            // 3. BaseNode RPC without credentials is always rejected with Unauthenticated
            let mut anon_node = BaseNodeClient::new(channel);
            let err = anon_node.get_version(Empty {}).await.unwrap_err();
            assert_eq!(err.code(), Code::Unauthenticated);

            shutdown.trigger();
            let _shutdown = tokio::time::timeout(Duration::from_secs(2), server_task).await;
        }
    }
}
