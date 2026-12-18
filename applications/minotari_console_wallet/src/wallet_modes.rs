// Copyright 2020. The Tari Project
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

#![allow(dead_code, unused)]

use std::{fs, io::Stdout, path::PathBuf, time::Duration};

use clap::Parser;
use futures::TryFutureExt;
use log::*;
use minotari_app_grpc::{
    authentication::ServerAuthenticationInterceptor,
    tari_rpc::{GetBalanceRequest, wallet_server::Wallet},
    tls::identity::read_identity,
};
use minotari_wallet::{WalletConfig, WalletSqlite};
use rand::seq::SliceRandom;
use tari_common::{
    MAX_GRPC_MESSAGE_SIZE,
    exit_codes::{ExitCode, ExitError},
};
use tari_common_types::grpc_authentication::GrpcAuthentication;
use tari_comms::{multiaddr::Multiaddr, peer_manager::Peer, utils::multiaddr::multiaddr_to_socketaddr};
use tari_transaction_components::key_manager::TransactionKeyManagerInterface;
use tokio::{runtime::Handle, sync::broadcast};
use tonic::{
    Request,
    codegen::InterceptedService,
    transport::{Identity, Server, ServerTlsConfig},
};
use tui::backend::CrosstermBackend;
use url::Url;

use crate::{
    automation::commands::command_runner,
    cli::{Cli, CliCommands},
    grpc::{WalletGrpcServer, bind_grpc_listener, serve_with_shutdown_grace},
    notifier::Notifier,
    recovery::wallet_recovery,
    ui,
    ui::App,
    utils::db::get_custom_base_node_peer_from_db,
};

pub const LOG_TARGET: &str = "wallet::app::main";

#[derive(Debug, Clone)]
pub enum WalletMode {
    Tui,
    Grpc,
    Script(PathBuf),
    Command(Box<CliCommands>),
    RecoveryDaemon,
    RecoveryTui,
    Invalid,
}

#[derive(Debug, Clone)]
pub struct ConsoleWalletConfig {
    pub notify_script: Option<PathBuf>,
    pub wallet_mode: WalletMode,
    pub grpc_address: Option<Multiaddr>,
    pub recovery_retry_limit: usize,
}

pub(crate) fn command_mode(
    handle: Handle,
    cli: &Cli,
    config: &WalletConfig,
    wallet: WalletSqlite,
    command: CliCommands,
) -> Result<(), ExitError> {
    // Do not remove this println!
    const CUCUMBER_TEST_MARKER_A: &str = "Minotari Console Wallet running... (Command mode started)";
    println!("{CUCUMBER_TEST_MARKER_A}");

    info!(target: LOG_TARGET, "Starting wallet command mode");
    let exit_override = handle.block_on(command_runner(
        config,
        vec![command.clone()],
        wallet.clone(),
        cli.non_interactive_mode,
    ))?;

    // Do not remove this println!
    const CUCUMBER_TEST_MARKER_B: &str = "Minotari Console Wallet running... (Command mode completed)";
    println!("{CUCUMBER_TEST_MARKER_B}");

    info!(target: LOG_TARGET, "Completed wallet command mode");

    let (force_exit, force_interactive) = if exit_override {
        (true, false)
    } else {
        force_exit_for_pre_mine_commands(&command)
    };
    wallet_or_exit(handle, cli, config, wallet, force_exit, force_interactive)
}

fn force_exit_for_pre_mine_commands(command: &CliCommands) -> (bool, bool) {
    (
        matches!(
            command,
            CliCommands::PreMineSpendGetOutputStatus |
                CliCommands::PreMineStart(_) |
                CliCommands::PreMineEncumber(_) |
                CliCommands::PreMineStartParty(_) |
                CliCommands::PreMineSigs(_) |
                CliCommands::PreMineSpendBackupUtxo(_)
        ),
        matches!(command, CliCommands::PreMineSpendTx(_)),
    )
}

/// Clap's message can quote the token it could not parse, which on a payload key import line can be the private key.
/// Neither the line nor that message is shown for a line that names `--key` or a payload key command, however it is
/// misspelt or cased.
fn parse_error_message(command: &str, e: &clap::Error) -> String {
    let line = command.to_ascii_lowercase();
    if line.contains("--key") || line.contains("payload") {
        format!(
            "parsing a command that can hold a private key ({}); it is not shown",
            e.kind()
        )
    } else {
        format!("parsing '{command}' ({e})")
    }
}

pub(crate) fn parse_command_file(script: String) -> Result<Vec<CliCommands>, ExitError> {
    let mut commands: Vec<CliCommands> = Vec::new();
    let cli_parse_prefix = "minotari_console_wallet --command n/a".to_string();

    for command in script.lines() {
        // skip empty lines and 'comments' starting with #
        if !command.trim().is_empty() && !command.trim().starts_with('#') {
            let command_trimmed = cli_parse_prefix.to_owned() + " " + command.trim();
            let parse_vec: Vec<&str> = command_trimmed.split(' ').collect();
            let cli_parsed = Cli::try_parse_from(parse_vec);
            match cli_parsed {
                Ok(result) => {
                    if let Some(sub_command) = result.command2 {
                        commands.push(sub_command);
                    }
                },
                Err(e) => {
                    let message = parse_error_message(command, &e);
                    println!("\nError! {message}\n");
                    return Err(ExitError::new(ExitCode::CommandError, message));
                },
            }
        }
    }
    Ok(commands)
}

pub(crate) fn script_mode(
    handle: Handle,
    cli: &Cli,
    config: &WalletConfig,
    wallet: WalletSqlite,
    path: PathBuf,
) -> Result<(), ExitError> {
    info!(target: LOG_TARGET, "Starting wallet script mode");
    println!("Starting wallet script mode");
    let script = fs::read_to_string(path).map_err(|e| ExitError::new(ExitCode::InputError, e))?;

    if script.is_empty() {
        return Err(ExitError::new(ExitCode::InputError, "Input file is empty!"));
    };

    println!("Parsing commands...");
    let commands = parse_command_file(script)?;
    let mut force_exit = false;
    let mut force_interactive = false;
    for command in &commands {
        (force_exit, force_interactive) = force_exit_for_pre_mine_commands(command);
        if force_exit || force_interactive {
            println!("Pre-mine command '{command:?}' may not run in script mode!");
            break;
        }
    }

    if !force_exit {
        println!("{} commands parsed successfully.", commands.len());

        // Do not remove this println!
        const CUCUMBER_TEST_MARKER_A: &str = "Minotari Console Wallet running... (Script mode started)";
        println!("{CUCUMBER_TEST_MARKER_A}");

        println!("Starting the command runner!");
        let exit_override = handle.block_on(command_runner(
            config,
            commands,
            wallet.clone(),
            cli.non_interactive_mode,
        ))?;
        if exit_override {
            force_exit = true;
            force_interactive = false;
        }

        // Do not remove this println!
        const CUCUMBER_TEST_MARKER_B: &str = "Minotari Console Wallet running... (Script mode completed)";
        println!("{CUCUMBER_TEST_MARKER_B}");

        info!(target: LOG_TARGET, "Completed wallet script mode");
    }

    wallet_or_exit(handle, cli, config, wallet, force_exit, force_interactive)
}

/// Prompts the user to continue to the wallet, or exit.
fn wallet_or_exit(
    handle: Handle,
    cli: &Cli,
    config: &WalletConfig,
    wallet: WalletSqlite,
    force_exit: bool,
    force_interactive: bool,
) -> Result<(), ExitError> {
    if force_interactive {
        info!(target: LOG_TARGET, "Starting TUI.");
        tui_mode(handle.clone(), config, wallet.clone())
    } else {
        if cli.command_mode_auto_exit {
            info!(target: LOG_TARGET, "Auto exit argument supplied - exiting.");
            return Ok(());
        }
        if force_exit {
            info!(target: LOG_TARGET, "Forced exit argument supplied by process - exiting.");
            return Ok(());
        }

        if cli.non_interactive_mode {
            info!(target: LOG_TARGET, "Starting GRPC server.");
            grpc_mode(handle, config, wallet, cli.install_grpc_signal_handler)
        } else {
            debug!(target: LOG_TARGET, "Prompting for run or exit key.");
            println!("\nPress Enter to continue to the wallet, or type q (or quit) followed by Enter.");
            let mut buf = String::new();
            std::io::stdin()
                .read_line(&mut buf)
                .map_err(|e| ExitError::new(ExitCode::IOError, e))?;

            match buf.as_str().trim() {
                "quit" | "q" | "exit" => {
                    info!(target: LOG_TARGET, "Exiting.");
                    Ok(())
                },
                _ => {
                    info!(target: LOG_TARGET, "Starting TUI.");
                    tui_mode(handle, config, wallet)
                },
            }
        }
    }
}

pub fn tui_mode(handle: Handle, config: &WalletConfig, mut wallet: WalletSqlite) -> Result<(), ExitError> {
    let (events_broadcaster, _events_listener) = broadcast::channel(100);

    if config.grpc_enabled {
        #[cfg(feature = "grpc")]
        if let Some(address) = config.grpc_address.clone() {
            warn_if_payload_key_without_grpc_auth(&config.grpc_authentication, &wallet);
            if let Some(warning) = minotari_app_grpc::tls::validate_grpc_auth_transport(
                &address,
                config.grpc_tls_enabled,
                &config.grpc_authentication,
                config.grpc_require_secure_auth,
            )
            .map_err(|e| ExitError::new(ExitCode::ConfigError, e))?
            {
                warn!(target: LOG_TARGET, "{warning}");
                eprintln!("WARNING: {warning}");
            }
            let grpc = WalletGrpcServer::new_with_allow_methods(
                wallet.clone(),
                config.grpc_server_allow_methods.as_slice().to_vec(),
            );

            let mut tls_identity = None;
            if config.grpc_tls_enabled {
                tls_identity = handle
                    .block_on(read_identity(config.config_dir.clone()))
                    .map(Some)
                    .map_err(|e| ExitError::new(ExitCode::TlsConfigurationError, e.to_string()))?;
            }

            handle.spawn(run_grpc(
                grpc,
                address,
                config.grpc_authentication.clone(),
                tls_identity,
                wallet.clone(),
            ));
        }
        #[cfg(not(feature = "grpc"))]
        return Err(ExitError::new(
            ExitCode::GrpcError,
            "gRPC server is enabled but not supported in this build",
        ));
    }

    let notifier = Notifier::new(
        config.notify_file.clone(),
        handle.clone(),
        wallet.clone(),
        events_broadcaster,
    );

    let app = handle.block_on(App::<CrosstermBackend<Stdout>>::new(
        "Minotari Wallet".into(),
        wallet,
        config.clone(),
        notifier,
    ))?;

    info!(target: LOG_TARGET, "Starting app");

    // Do not remove this println!
    const CUCUMBER_TEST_MARKER: &str = "Minotari Console Wallet running... (TUI mode started)";
    println!("{CUCUMBER_TEST_MARKER}");

    {
        let _enter = handle.enter();
        ui::run(app)?;
    }

    info!(
        target: LOG_TARGET,
        "Termination signal received from user. Shutting wallet down."
    );

    Ok(())
}

pub fn recovery_mode(
    handle: Handle,
    wallet_config: &WalletConfig,
    wallet_mode: WalletMode,
    wallet: WalletSqlite,
    skip_recovery: bool,
    install_grpc_signal_handler: bool,
) -> Result<(), ExitError> {
    if !skip_recovery {
        // Do not remove this println!
        const CUCUMBER_TEST_MARKER_A: &str = "Minotari Console Wallet running... (Recovery mode started)";
        println!("{CUCUMBER_TEST_MARKER_A}");

        let url = Url::parse(wallet_config.http_server_url.as_ref())
            .map_err(|e| ExitError::new(ExitCode::ConfigError, format!("Invalid HTTP client URL: {e}")))?;
        match handle.block_on(wallet_recovery(&wallet, wallet_config.recovery_retry_limit)) {
            Ok(_) => println!("Wallet recovered!"),
            Err(e) => {
                error!(target: LOG_TARGET, "Recovery failed: {e}");
                println!(
                    "Recovery failed. Restarting the console wallet will restart the recovery process from where you \
                     left off. If you want to start with a fresh wallet then delete the wallet data file"
                );

                return Err(e);
            },
        }

        // Do not remove this println!
        const CUCUMBER_TEST_MARKER_B: &str = "Minotari Console Wallet running... (Recovery mode completed)";
        println!("{CUCUMBER_TEST_MARKER_B}");
    }

    println!("Starting TUI.");

    match wallet_mode {
        WalletMode::RecoveryDaemon => grpc_mode(handle, wallet_config, wallet, install_grpc_signal_handler),
        WalletMode::RecoveryTui => {
            // The recovery output above may have pushed security warnings off screen; the TUI would hide them
            pause_if_security_warnings();
            tui_mode(handle, wallet_config, wallet)
        },
        _ => Err(ExitError::new(
            ExitCode::RecoveryError,
            "Unsupported post recovery mode",
        )),
    }
}

/// If any security warnings (config or log files another user can control, readable secrets, ...) were recorded, shows
/// them again and waits for the user to press Enter before a full-screen UI hides them. End of input counts as
/// continue.
pub(crate) fn pause_if_security_warnings() {
    if tari_common::configuration::utils::warnings_emitted() == 0 {
        return;
    }
    // Earlier output may have been cleared or scrolled away, so show the warnings again
    for warning in tari_common::configuration::utils::security_warnings() {
        println!("WARNING: {warning}");
    }
    println!("Security warnings were printed above; press Enter to continue");
    let mut line = String::new();
    // EOF or a read error also continues
    let _unused = std::io::stdin().read_line(&mut line);
}

pub fn grpc_mode(
    handle: Handle,
    config: &WalletConfig,
    mut wallet: WalletSqlite,
    install_signal_handler: bool,
) -> Result<(), ExitError> {
    info!(target: LOG_TARGET, "Starting grpc server");
    if let Some(address) = config.grpc_address.as_ref().filter(|_| config.grpc_enabled).cloned() {
        #[cfg(feature = "grpc")]
        {
            let grpc_shutdown = tari_shutdown::Shutdown::new();
            let _signal_handler = if install_signal_handler {
                Some(crate::utils::signal_handler::spawn_signal_handler(
                    grpc_shutdown.clone(),
                    &handle,
                ))
            } else {
                None
            };
            let mut wallet_shutdown = wallet.shutdown_signal.clone();
            let grpc_shutdown_forward = grpc_shutdown.clone();
            handle.spawn(async move {
                let _ = wallet_shutdown.wait().await;
                grpc_shutdown_forward.trigger();
            });
            wallet.shutdown_signal = grpc_shutdown.to_signal();

            warn_if_payload_key_without_grpc_auth(&config.grpc_authentication, &wallet);
            let grpc = WalletGrpcServer::new_with_allow_methods(
                wallet.clone(),
                config.grpc_server_allow_methods.as_slice().to_vec(),
            );
            let auth = config.grpc_authentication.clone();
            if let Some(warning) = minotari_app_grpc::tls::validate_grpc_auth_transport(
                &address,
                config.grpc_tls_enabled,
                &auth,
                config.grpc_require_secure_auth,
            )
            .map_err(|e| ExitError::new(ExitCode::ConfigError, e))?
            {
                warn!(target: LOG_TARGET, "{warning}");
                eprintln!("WARNING: {warning}");
            }

            let mut tls_identity = None;
            if config.grpc_tls_enabled {
                tls_identity = handle
                    .block_on(read_identity(config.config_dir.clone()))
                    .map(Some)
                    .map_err(|e| ExitError::new(ExitCode::TlsConfigurationError, e.to_string()))?;
            }

            handle.block_on(async { grpc.start_balance_debouncer_event_monitor().await });

            handle
                .block_on(run_grpc(grpc, address, auth, tls_identity, wallet))
                .map_err(|e| ExitError::new(ExitCode::GrpcError, e))?;
        }
        #[cfg(not(feature = "grpc"))]
        return Err(ExitError::new(
            ExitCode::GrpcError,
            "gRPC server is enabled but not supported in this build",
        ));
    } else {
        println!("GRPC server is disabled");
    }
    info!(target: LOG_TARGET, "Shutting down");
    Ok(())
}

/// How long in-flight gRPC requests and streams get to finish once the wallet shuts down. tonic's graceful shutdown
/// waits for every open HTTP/2 stream, and each connection task holds a clone of the gRPC service (and so of its wallet
/// handles and their shutdown signals). After this period the remaining connections are closed, so a client that stops
/// reading a stream cannot hold the wallet's shutdown drain until it times out.
const GRPC_SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_secs(5);

/// The gRPC prepare endpoints sign with the payload key, so without authentication anyone who can reach the port can
/// produce payloads a strict signer accepts. Called before gRPC is spawned and before the TUI takes the terminal, so
/// the warning is seen.
fn warn_if_payload_key_without_grpc_auth(auth_config: &GrpcAuthentication, wallet: &WalletSqlite) {
    if matches!(auth_config, GrpcAuthentication::None) && wallet.key_manager_service.get_payload_auth_key().is_some() {
        const WARNING: &str = "a payload key is loaded and gRPC has no authentication: anyone that can reach the gRPC \
                               port can prepare payloads signed with it";
        warn!(target: LOG_TARGET, "{WARNING}");
        eprintln!("WARNING: {WARNING}");
    }
}

async fn run_grpc(
    grpc: WalletGrpcServer,
    grpc_listener_addr: Multiaddr,
    auth_config: GrpcAuthentication,
    tls_identity: Option<Identity>,
    wallet: WalletSqlite,
) -> Result<(), String> {
    // Do not remove this println!
    const CUCUMBER_TEST_MARKER_A: &str = "Minotari Console Wallet running... (gRPC mode started)";
    println!("{CUCUMBER_TEST_MARKER_A}");

    info!(target: LOG_TARGET, "Starting GRPC on {grpc_listener_addr}");
    let address = multiaddr_to_socketaddr(&grpc_listener_addr).map_err(|e| e.to_string())?;
    let auth = ServerAuthenticationInterceptor::new(auth_config)
        .ok_or("Unable to prepare server gRPC authentication".to_string())?;

    let sized_server = minotari_app_grpc::tari_rpc::wallet_server::WalletServer::new(grpc)
        .max_decoding_message_size(MAX_GRPC_MESSAGE_SIZE)
        .max_encoding_message_size(MAX_GRPC_MESSAGE_SIZE);
    let service = InterceptedService::new(sized_server, auth);

    let mut server_builder = if let Some(identity) = tls_identity {
        Server::builder()
            .tls_config(ServerTlsConfig::new().identity(identity))
            .map_err(|e| e.to_string())?
    } else {
        Server::builder()
    };

    let listener = bind_grpc_listener(address).map_err(|e| format!("Unable to bind gRPC server to {address}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("Unable to determine local gRPC listener address: {e}"))?;
    info!(target: LOG_TARGET, "GRPC server listening on {local_addr}");
    println!("Minotari Console Wallet gRPC listening on {local_addr}");
    // Stop serving as soon as shutdown is signalled. `Wallet::wait_until_shutdown` waits for every wallet handle to be
    // dropped, including the gRPC service's own, which are only released once the server's connections are closed.
    let serve_result = serve_with_shutdown_grace(
        server_builder.add_service(service),
        listener,
        wallet.shutdown_signal,
        GRPC_SHUTDOWN_GRACE_PERIOD,
    )
    .await;
    serve_result.map_err(|e| format!("GRPC server returned error:{e}"))?;

    // Do not remove this println!
    const CUCUMBER_TEST_MARKER_B: &str = "Minotari Console Wallet running... (gRPC mode completed)";
    println!("{CUCUMBER_TEST_MARKER_B}");

    info!(target: LOG_TARGET, "Stopping GRPC");
    Ok(())
}

#[cfg(test)]
mod test {
    use std::path::Path;

    use crate::{cli::CliCommands, wallet_modes::parse_command_file};

    #[test]
    fn a_bad_import_payload_key_line_does_not_echo_the_key() {
        let key = "0b5c1d6c8a7e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e0f0a";
        for line in [
            format!("import-payload-key --index 1 {key}"),
            format!("import-payload-key --index x --key {key}"),
            format!("import-payload-key --key {key} --file f --index 1"),
            format!("import-paylod-key --key {key}"),
            format!("import_payload_key --index 1 --key {key}"),
            format!("Import-Payload-Key --index 1 {key}"),
            format!("get-balance --KEY {key}"),
        ] {
            let err = parse_command_file(line).unwrap_err().to_string();
            assert!(!err.contains(key), "{err}");
            assert!(err.contains("not shown"), "{err}");
        }
    }

    /// Exporting the commitment mask and script private key of any wallet output gives away the wallet's spend key,
    /// so neither export command may accept a request for private keys, in the flag form or the old positional form.
    #[test]
    fn utxo_exports_reject_a_request_for_private_keys() {
        for command in ["export-utxos", "export-spent-utxos"] {
            assert!(parse_command_file(format!("{command} --with-private-keys")).is_err());
            assert!(parse_command_file(format!("{command} --output-file utxos.csv --with-private-keys")).is_err());
            assert!(parse_command_file(format!("{command} true")).is_err());
        }
    }

    #[test]
    fn utxo_exports_still_parse_without_private_keys() {
        let commands =
            parse_command_file("export-utxos --output-file a.csv\nexport-spent-utxos\nexport-utxos".to_string())
                .unwrap();
        let mut commands = commands.into_iter();
        match commands.next() {
            Some(CliCommands::ExportUtxos(args)) => assert_eq!(args.output_file, Some("a.csv".into())),
            other => panic!("unexpected command {other:?}"),
        }
        match commands.next() {
            Some(CliCommands::ExportSpentUtxos(args)) => assert_eq!(args.output_file, None),
            other => panic!("unexpected command {other:?}"),
        }
        match commands.next() {
            Some(CliCommands::ExportUtxos(args)) => assert_eq!(args.output_file, None),
            other => panic!("unexpected command {other:?}"),
        }
        assert!(commands.next().is_none());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn clap_parses_user_defined_commands_as_expected() {
        let script = "
            # Beginning of script file

            get-balance

            whois 5c4f2a4b3f3f84e047333218a84fd24f581a9d7e4f23b78e3714e9d174427d61

            pre-mine-spend-get-output-status

            pre-mine-start \
                      --recipient-info=[1,123,313]:\
                      f4LR9f6WwwcPiKJjK5ciTkU1ocNhANa3FPw1wkyVUwbuKpgiihawCXy6PFszunUWQ4Te8KVFnyWVHHwsk9x5Cg7ZQiA

            pre-mine-start-party --alias alice --input-file './step_1_session_info.json'

            pre-mine-encumber --session-id 20250306070544 --member=alice --member=bob

            pre-mine-sigs --session-id 20250306070544

            pre-mine-spend-tx --session-id 20250306070544 --member=alice --member=bob

            coin-split --payment-id Make_many_dust_UTXOs! --fee-per-gram 2 0.001T 499

            make-it-rain --duration 100 --transactions-per-second 10 --start-amount 0.009200T --increase-amount 0T \
                      --start-time now --payment-id Stressing_it_a_bit...!_(from_Feeling-a-bit-Generous) \
                      f425UWsDp714RiN53c1G6ek57rfFnotB5NCMyrn4iDgbR8i2sXVHa4xSsedd66o9KmkRgErQnyDdCaAdNLzcKrj7eUb

            export-tx 123456789 --output-file pie.txt

            import-tx --input-file pie_this_message.txt

            # End of script file
            "
        .to_string();

        let commands = parse_command_file(script).unwrap();

        let mut get_balance = false;
        let mut pre_mine_spend_get_output_status = false;
        let mut pre_mine_spend_session_info = false;
        let mut pre_mine_spend_encumber_aggregate_utxo = false;
        let mut pre_mine_spend_aggregate_transaction = false;
        let mut pre_mine_spend_party_details = false;
        let mut pre_mine_spend_input_output_sigs = false;
        let mut make_it_rain = false;
        let mut coin_split = false;
        let mut export_tx = false;
        let mut import_tx = false;
        let mut whois = false;

        for command in commands {
            match command {
                CliCommands::GetBalance => get_balance = true,
                CliCommands::PreMineSpendGetOutputStatus => pre_mine_spend_get_output_status = true,
                CliCommands::PreMineStart(_) => pre_mine_spend_session_info = true,
                CliCommands::PreMineStartParty(_) => pre_mine_spend_party_details = true,
                CliCommands::PreMineEncumber(_) => pre_mine_spend_encumber_aggregate_utxo = true,
                CliCommands::PreMineSigs(_) => pre_mine_spend_input_output_sigs = true,
                CliCommands::PreMineSpendTx(_) => pre_mine_spend_aggregate_transaction = true,
                CliCommands::SendOneSidedToStealthAddress(_) => {},
                CliCommands::MakeItRain(_) => make_it_rain = true,
                CliCommands::CoinSplit(_) => coin_split = true,
                CliCommands::Whois(_) => whois = true,
                CliCommands::ExportUtxos(_) => {},
                CliCommands::ImportPaperWallet(_) => {},
                CliCommands::ValidateTransaction(_) => {},
                CliCommands::ValidateOutputs(_) => {},
                CliCommands::RevalidateAllTransactions => {},
                CliCommands::RevalidateAllOutputs => {},
                CliCommands::DebugTransaction(_) => {},
                CliCommands::PrepareOneSidedTransactionForSigning(_) => {},
                CliCommands::SignOneSidedTransaction(_) => {},
                CliCommands::BroadcastSignedOneSidedTransaction(_) => {},
                CliCommands::ImportPayloadKey(_) => {},
                CliCommands::ClearPayloadKey => {},
                CliCommands::ExportTx(args) => {
                    if args.tx_id == 123456789 && args.output_file == Some("pie.txt".into()) {
                        export_tx = true
                    }
                },
                CliCommands::ImportTx(args) => {
                    if args.input_file == Path::new("pie_this_message.txt") {
                        import_tx = true
                    }
                },
                CliCommands::PrepareDepositMultisigTransaction(_) => {},
                CliCommands::ExportSpentUtxos(_) => {},
                CliCommands::CountUtxos => {},
                CliCommands::InitShaAtomicSwap(_) => {},
                CliCommands::FinaliseShaAtomicSwap(_) => {},
                CliCommands::ClaimShaAtomicSwapRefund(_) => {},
                CliCommands::RegisterValidatorNode(_) => {},
                CliCommands::CreateTlsCerts(_) => {},
                CliCommands::PreMineSpendBackupUtxo(_) => {},
                CliCommands::Sync(_) => {},
                CliCommands::ExportViewKeyAndSpendKey(_) => {},

                CliCommands::ShowPayRef(_) => {},
                CliCommands::FindPayRef(_) => {},
                CliCommands::ListTx => {},
                CliCommands::SendMultisigUtxo(_) => {},
                CliCommands::GetMultisigUtxoData(_) => {},
                CliCommands::CreateMultisigUtxo(_) => {},
                CliCommands::ReplaceByFee(_) => {},
                CliCommands::UserPayForFee(_) => {},
                CliCommands::SignMessage(_) => {},
                CliCommands::SignScriptMessage(_) => {},
                CliCommands::SignOneSidedDepositMultisigTransaction(_) => {},
                CliCommands::SignOneSidedWithdrawMultisigTransaction(_) => {},
                CliCommands::PrepareWithdrawMultisigTransaction(_) => {},
                CliCommands::RescanWallet(_) => {},
                CliCommands::ExportAudit(_) => {},
            }
        }
        assert!(
            get_balance &&
                pre_mine_spend_get_output_status &&
                pre_mine_spend_session_info &&
                pre_mine_spend_encumber_aggregate_utxo &&
                pre_mine_spend_aggregate_transaction &&
                pre_mine_spend_party_details &&
                pre_mine_spend_input_output_sigs &&
                make_it_rain &&
                coin_split &&
                whois &&
                export_tx &&
                import_tx
        );
    }
}
