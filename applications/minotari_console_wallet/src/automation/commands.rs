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
use std::{
    cmp::{max, min},
    collections::HashMap,
    convert::TryInto,
    fs::{self, File},
    io::{self, BufRead, BufReader, IsTerminal, LineWriter, Read, Write},
    path::{Path, PathBuf},
    str::FromStr,
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use dialoguer::Input as InputPrompt;
use digest::Digest;
use log::*;
use minotari_app_grpc::tls::certs::{
    check_target_files_do_not_exist,
    default_sans,
    generate_self_signed_certs,
    print_warning,
    renew_leaf,
    write_tls_bundle_to_disk,
};
use minotari_ledger_wallet_common::common_types::LedgerKeyBranch;
use minotari_node_wallet_client::BaseNodeWalletClient;
use minotari_wallet::{
    TransactionStage,
    WalletConfig,
    WalletKeyManager,
    WalletSqlite,
    connectivity_service::WalletConnectivityInterface,
    output_manager_service::{
        UtxoSelectionCriteria,
        handle::{OutputManagerEvent, OutputManagerHandle},
        service::UseOutput,
    },
    transaction_service::{
        error::TransactionServiceError,
        handle::{TransactionEvent, TransactionServiceHandle},
        storage::models::{CompletedTransaction, WalletTransaction},
    },
    utxo_scanner_service::handle::UtxoScannerEvent,
};
use rand::{RngExt, distr::Alphanumeric};
use serde::Serialize;
use sha2::Sha256;
use tari_common::configuration::Network;
use tari_common_types::{
    emoji::EmojiId,
    epoch::VnEpoch,
    seeds::{cipher_seed::CipherSeed, seed_words::SeedWords},
    tari_address::TariAddress,
    transaction::{LegacyTransactionStatus, TxId},
    types::{
        CompressedCommitment,
        CompressedPublicKey,
        CompressedSignature,
        FixedHash,
        HashOutput,
        PrivateKey,
        UncompressedSignature,
    },
};
use tari_core::blocks::pre_mine::{get_embedded_pre_mine_json, get_pre_mine_items};
use tari_crypto::ristretto::RistrettoSecretKey;
use tari_p2p::{PeerSeedsConfig, auto_update::AutoUpdateConfig};
use tari_script::{CompressedCheckSigSchnorrSignature, Opcode, push_pubkey_script};
use tari_shutdown::Shutdown;
use tari_transaction_components::{
    helpers::terminal_safe::{TerminalSafe, escape_bytes_for_terminal},
    key_manager::{TariKeyId, TransactionKeyManagerInterface, error::KeyManagerError, wallet_types::WalletType},
    multisig::script::{co_signer_script_public_key, is_multisig_utxo},
    offline_signing::{
        ConfirmationMode,
        ConfirmedPayload,
        OfflinePayload,
        PayloadSummary,
        models::{
            ExportedPayloadKey,
            PrepareDepositMultisigTransactionResult,
            PrepareOneSidedTransactionForSigningResult,
            PrepareWithdrawMultisigTransactionResult,
            SignedOneSidedTransactionResult,
            TransactionResult,
        },
        present_payload_summary,
        verify_offline_payload,
    },
    rpc::models::{GetUtxosDeletedInfoResponse, TxLocation},
    tari_amount::{MicroMinotari, Minotari},
    transaction_components::{
        EncryptedData,
        OutputFeatures,
        Transaction,
        TransactionInput,
        TransactionInputVersion,
        TransactionKernel,
        TransactionOutput,
        TransactionOutputVersion,
        WalletOutput,
        covenants::Covenant,
        memo_field::{MemoField, TxType},
        one_sided::public_key_to_output_encryption_key,
    },
};
use tari_transaction_key_manager::legacy_key_manager::wallet_types::LegacyWalletType;
use tari_utilities::{ByteArray, Hidden, SafePassword, encoding::MBase58, hex::Hex};
use tokio::{
    sync::{broadcast, mpsc},
    time::{sleep, timeout},
};

use super::error::CommandError;
use crate::{
    automation::{
        PreMineSpendStep1SessionInfo,
        PreMineSpendStep2OutputsForLeader,
        PreMineSpendStep2OutputsForSelf,
        PreMineSpendStep3OutputsForParties,
        PreMineSpendStep3OutputsForSelf,
        PreMineSpendStep4OutputsForLeader,
        RecipientInfo,
        Step2OutputsForLeader,
        Step2OutputsForSelf,
        Step3OutputsForParties,
        Step3OutputsForSelf,
        Step4OutputsForLeader,
        check_self_file_key_ids,
        utils::{
            create_pre_mine_output_dir,
            get_file_name,
            move_session_file_to_session_dir,
            out_dir,
            read_and_verify,
            read_session_info,
            read_verify_session_info,
            validate_session_id,
            write_json_object_to_file_as_line,
            write_to_json_file,
        },
    },
    cli::{CliCommands, CliRecipientInfo, ImportPayloadKeyArgs, MakeItRainTransactionType},
    init::init_wallet,
    recovery::{get_seed_from_seed_words, wallet_recovery},
    utils::genesis_header_hash,
};

pub const LOG_TARGET: &str = "wallet::automation::commands";
/// Signing decisions go where the offline signer's do, an appender kept apart from the fast-rotating wallet logs.
const SIGNING_LOG_TARGET: &str = "c::tx::offline_signing";
/// How long `import-paper-wallet` waits for its temporary wallet's tasks to exit before deleting the wallet directory.
const TEMP_WALLET_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
// Pre-mine file names
pub(crate) const FILE_EXTENSION: &str = "json";
pub(crate) const SPEND_SESSION_INFO: &str = "step_1_session_info";
pub(crate) const SPEND_STEP_2_LEADER: &str = "step_2_for_leader_from_";
pub(crate) const SPEND_STEP_2_SELF: &str = "step_2_for_self";
pub(crate) const SPEND_STEP_3_SELF: &str = "step_3_for_self";
pub(crate) const SPEND_STEP_3_PARTIES: &str = "step_3_for_parties";
pub(crate) const SPEND_STEP_4_LEADER: &str = "step_4_for_leader_from_";

#[derive(Debug)]
pub struct SentTransaction {}

/// encumbers a n-of-m transaction
#[allow(clippy::too_many_arguments)]
#[allow(clippy::mutable_key_type)]
async fn encumber_aggregate_utxo(
    mut wallet_transaction_service: TransactionServiceHandle,
    fee_per_gram: MicroMinotari,
    expected_commitment: CompressedCommitment,
    script_input_shares: HashMap<CompressedPublicKey, CompressedCheckSigSchnorrSignature>,
    script_signature_public_nonces: Vec<CompressedPublicKey>,
    sender_offset_public_key_shares: Vec<CompressedPublicKey>,
    metadata_ephemeral_public_key_shares: Vec<CompressedPublicKey>,
    dh_shared_secret_shares: Vec<CompressedPublicKey>,
    recipient_address: TariAddress,
    original_maturity: u64,
    use_output: UseOutput,
    payment_id: MemoField,
) -> Result<
    (
        TxId,
        Transaction,
        CompressedPublicKey,
        CompressedPublicKey,
        CompressedPublicKey,
        CompressedPublicKey,
    ),
    CommandError,
> {
    println!("Getting connection to BaseNode and retrieving output(s)...");
    wallet_transaction_service
        .encumber_aggregate_utxo(
            fee_per_gram,
            expected_commitment,
            script_input_shares,
            script_signature_public_nonces,
            sender_offset_public_key_shares,
            metadata_ephemeral_public_key_shares,
            dh_shared_secret_shares,
            recipient_address,
            original_maturity,
            use_output,
            payment_id,
        )
        .await
        .map_err(CommandError::TransactionServiceError)
}

async fn spend_backup_pre_mine_utxo(
    mut wallet_transaction_service: TransactionServiceHandle,
    fee_per_gram: MicroMinotari,
    output_hash: HashOutput,
    expected_commitment: CompressedCommitment,
    recipient_address: TariAddress,
    payment_id: MemoField,
) -> Result<TxId, CommandError> {
    wallet_transaction_service
        .spend_backup_pre_mine_utxo(
            fee_per_gram,
            output_hash,
            expected_commitment,
            recipient_address,
            payment_id,
        )
        .await
        .map_err(CommandError::TransactionServiceError)
}

/// finalises an already encumbered a n-of-m transaction
// Schnorr signature / Ristretto scalar arithmetic, not integer arithmetic: cannot overflow.
#[allow(clippy::arithmetic_side_effects)]
async fn finalise_aggregate_utxo(
    mut wallet_transaction_service: TransactionServiceHandle,
    tx_id: u64,
    meta_signatures: Vec<CompressedSignature>,
    script_signatures: Vec<CompressedSignature>,
    wallet_script_secret_key: PrivateKey,
) -> Result<TxId, CommandError> {
    trace!(target: LOG_TARGET, "finalise_aggregate_utxo: start");

    let mut meta_sig = UncompressedSignature::default();
    for sig in &meta_signatures {
        meta_sig = &meta_sig + sig.to_schnorr_signature()?;
    }
    let mut script_sig = UncompressedSignature::default();
    for sig in &script_signatures {
        script_sig = &script_sig + sig.to_schnorr_signature()?;
    }
    trace!(target: LOG_TARGET, "finalise_aggregate_utxo: aggregated signatures");

    wallet_transaction_service
        .finalize_aggregate_utxo(
            tx_id,
            CompressedSignature::new_from_schnorr(meta_sig),
            CompressedSignature::new_from_schnorr(script_sig),
            wallet_script_secret_key,
        )
        .await
        .map_err(CommandError::TransactionServiceError)
}

/// publishes a tari-SHA atomic swap HTLC transaction
pub async fn init_sha_atomic_swap(
    mut wallet_transaction_service: TransactionServiceHandle,
    fee_per_gram: u64,
    amount: MicroMinotari,
    selection_criteria: UtxoSelectionCriteria,
    dest_address: TariAddress,
    payment_id: MemoField,
) -> Result<(TxId, CompressedPublicKey, TransactionOutput), CommandError> {
    let (tx_id, pre_image, output) = wallet_transaction_service
        .send_sha_atomic_swap_transaction(
            dest_address,
            amount,
            selection_criteria,
            MicroMinotari::from(fee_per_gram),
            payment_id,
        )
        .await
        .map_err(CommandError::TransactionServiceError)?;
    Ok((tx_id, pre_image, output))
}

/// claims a tari-SHA atomic swap HTLC transaction
pub async fn finalise_sha_atomic_swap(
    mut output_service: OutputManagerHandle<WalletKeyManager>,
    mut transaction_service: TransactionServiceHandle,
    output_hash: FixedHash,
    pre_image: CompressedPublicKey,
    fee_per_gram: MicroMinotari,
    payment_id: MemoField,
) -> Result<TxId, CommandError> {
    let (tx_id, _fee, amount, tx) = output_service
        .create_claim_sha_atomic_swap_transaction(output_hash, pre_image, fee_per_gram)
        .await?;
    transaction_service
        .submit_transaction(tx_id, tx, amount, payment_id)
        .await?;
    Ok(tx_id)
}

/// claims a HTLC refund transaction
pub async fn claim_htlc_refund(
    mut output_service: OutputManagerHandle<WalletKeyManager>,
    mut transaction_service: TransactionServiceHandle,
    output_hash: FixedHash,
    fee_per_gram: MicroMinotari,
    payment_id: MemoField,
) -> Result<TxId, CommandError> {
    let (tx_id, _fee, amount, tx) = output_service
        .create_htlc_refund_transaction(output_hash, fee_per_gram)
        .await?;
    transaction_service
        .submit_transaction(tx_id, tx, amount, payment_id)
        .await?;
    Ok(tx_id)
}

pub async fn register_validator_node(
    amount: MicroMinotari,
    mut wallet_transaction_service: TransactionServiceHandle,
    validator_node_public_key: CompressedPublicKey,
    validator_node_signature: CompressedSignature,
    validator_node_claim_public_key: CompressedPublicKey,
    sidechain_deployment_key: Option<PrivateKey>,
    epoch: VnEpoch,
    selection_criteria: UtxoSelectionCriteria,
    fee_per_gram: MicroMinotari,
    payment_id: MemoField,
) -> Result<TxId, CommandError> {
    wallet_transaction_service
        .register_validator_node(
            amount,
            validator_node_public_key,
            validator_node_signature,
            validator_node_claim_public_key,
            sidechain_deployment_key,
            epoch,
            selection_criteria,
            fee_per_gram,
            payment_id,
        )
        .await
        .map_err(CommandError::TransactionServiceError)
}

pub async fn send_one_sided_to_stealth_address(
    mut wallet_transaction_service: TransactionServiceHandle,
    fee_per_gram: u64,
    amount: MicroMinotari,
    selection_criteria: UtxoSelectionCriteria,
    dest_address: TariAddress,
    payment_id: MemoField,
) -> Result<TxId, CommandError> {
    wallet_transaction_service
        .send_one_sided_to_stealth_address_transaction(
            dest_address,
            amount,
            selection_criteria,
            OutputFeatures::default(),
            MicroMinotari::from(fee_per_gram),
            payment_id,
        )
        .await
        .map_err(CommandError::TransactionServiceError)
}

pub async fn coin_split(
    amount_per_split: MicroMinotari,
    num_splits: usize,
    fee_per_gram: MicroMinotari,
    payment_id: MemoField,
    output_service: &mut OutputManagerHandle<WalletKeyManager>,
    transaction_service: &mut TransactionServiceHandle,
) -> Result<TxId, CommandError> {
    let (tx_id, tx, amount) = output_service
        .create_coin_split(vec![], amount_per_split, num_splits, fee_per_gram)
        .await?;
    transaction_service
        .submit_transaction(tx_id, tx, amount, payment_id)
        .await?;

    Ok(tx_id)
}

// casting here is okay. If the txns per second for this primary debug tool is a bit off its okay.
#[allow(clippy::cast_possible_truncation)]
fn make_it_rain_tx_count(transactions_per_second: f64, duration: Duration) -> (f64, usize) {
    if transactions_per_second.is_nan() {
        return (0.0, 0);
    }
    let transactions_per_second = transactions_per_second.abs().clamp(0.01, 250.0);
    let num_txs = (transactions_per_second * duration.as_secs_f64()) as usize;
    (transactions_per_second, num_txs)
}

// casting here is okay. If the txns per second for this primary debug tool is a bit off its okay.
#[allow(clippy::cast_possible_truncation)]
#[allow(clippy::too_many_lines)]
pub async fn make_it_rain(
    wallet_transaction_service: TransactionServiceHandle,
    fee_per_gram: u64,
    transactions_per_second: f64,
    duration: Duration,
    start_amount: MicroMinotari,
    increase_amount: MicroMinotari,
    start_time: DateTime<Utc>,
    destination: TariAddress,
    transaction_type: MakeItRainTransactionType,
    payment_id: MemoField,
) -> Result<(), CommandError> {
    // Limit the transactions per second to a reasonable range
    // Notes:
    // - The 'transactions_per_second' is best effort and not guaranteed.
    // - If a slower rate is requested as what is achievable, transactions will be delayed to match the rate.
    // - If a faster rate is requested as what is achievable, the maximum rate will be that of the integrated system.
    // - The default value of 25/s may not be achievable.
    let (transactions_per_second, num_txs) = make_it_rain_tx_count(transactions_per_second, duration);
    if num_txs == 0 {
        warn!(
            target: LOG_TARGET,
            "make-it-rain calculated 0 {transaction_type} transactions (tps={transactions_per_second}, \
             duration={duration:?}); skipping"
        );
        println!(
            "\n`make-it-rain` calculated 0 {transaction_type} transactions ({duration:?} at {transactions_per_second} \
             tx/s); nothing to send\n"
        );
        return Ok(());
    }

    // We are spawning this command in parallel, thus not collecting transaction IDs
    tokio::task::spawn(async move {
        // Wait until specified test start time
        let now = Utc::now();
        let delay_ms = if start_time > now {
            println!(
                "`make-it-rain` scheduled to start at {}: payment_id \"{}\"",
                start_time,
                payment_id.payment_id_as_string()
            );
            start_time.signed_duration_since(now).num_milliseconds() as u64
        } else {
            0
        };

        debug!(
            target: LOG_TARGET,
            "make-it-rain delaying for {delay_ms:?} ms - scheduled to start at {start_time}"
        );
        sleep(Duration::from_millis(delay_ms)).await;

        let started_at = Utc::now();

        struct TransactionSendStats {
            i: usize,
            tx_id: Result<TxId, CommandError>,
            delayed_for: Duration,
            submit_time: Duration,
        }
        println!(
            "\n`make-it-rain` starting {} {} transactions \"{}\"\n",
            num_txs,
            transaction_type,
            payment_id.payment_id_as_string()
        );
        let payment_id_clone = payment_id.clone();
        let (sender, mut receiver) = mpsc::channel(num_txs);
        {
            let sender = sender;
            for i in 0..num_txs {
                debug!(
                    target: LOG_TARGET,
                    "make-it-rain starting {} of {} {} transactions",
                    i.saturating_add(1),
                    num_txs,
                    transaction_type
                );
                let loop_started_at = Instant::now();
                let tx_service = wallet_transaction_service.clone();
                // Transaction details
                let amount = start_amount.saturating_add(increase_amount.saturating_mul(MicroMinotari::from(i as u64)));

                // Manage transaction submission rate
                let actual_ms = Utc::now().signed_duration_since(started_at).num_milliseconds();
                let target_ms = (i as f64 * (1000.0 / transactions_per_second)) as i64;
                trace!(
                    target: LOG_TARGET,
                    "make-it-rain {i}: target {target_ms:?} ms vs. actual {actual_ms:?} ms"
                );
                let remaining_ms = target_ms.saturating_sub(actual_ms);
                if remaining_ms > 0 {
                    // Maximum delay between Txs set to 120 s
                    let delay_ms = Duration::from_millis(remaining_ms.min(120_000i64) as u64);
                    trace!(
                        target: LOG_TARGET,
                        "make-it-rain {i}: delaying for {delay_ms:?} ms"
                    );
                    sleep(delay_ms).await;
                }
                let delayed_for = Instant::now();
                let sender_clone = sender.clone();
                let fee = fee_per_gram;
                let address = destination.clone();
                let payment_id_clone = payment_id.clone();
                tokio::task::spawn(async move {
                    let spawn_start = Instant::now();
                    // Send transaction
                    let tx_id = match transaction_type {
                        MakeItRainTransactionType::StealthOneSided => {
                            send_one_sided_to_stealth_address(
                                tx_service,
                                fee,
                                amount,
                                UtxoSelectionCriteria::default(),
                                address.clone(),
                                payment_id_clone,
                            )
                            .await
                        },
                    };
                    let submit_time = Instant::now();

                    if let Err(e) = sender_clone
                        .send(TransactionSendStats {
                            i: i.saturating_add(1),
                            tx_id,
                            delayed_for: delayed_for.duration_since(loop_started_at),
                            submit_time: submit_time.duration_since(spawn_start),
                        })
                        .await
                    {
                        warn!(
                            target: LOG_TARGET,
                            "make-it-rain: Error sending transaction send stats to channel: {e}"
                        );
                    }
                });
            }
        }
        while let Some(send_stats) = receiver.recv().await {
            match send_stats.tx_id {
                Ok(tx_id) => {
                    print!("{} ", send_stats.i);
                    io::stdout().flush().unwrap();
                    debug!(
                        target: LOG_TARGET,
                        "make-it-rain transaction {} ({}) submitted to queue, tx_id: {}, delayed for ({}ms), submit \
                         time ({}ms)",
                        send_stats.i,
                        transaction_type,
                        tx_id,
                        send_stats.delayed_for.as_millis(),
                        send_stats.submit_time.as_millis()
                    );
                },
                Err(e) => {
                    warn!(
                        target: LOG_TARGET,
                        "make-it-rain transaction {} ({}) error: {}",
                        send_stats.i,
                        transaction_type,
                        e,
                    );
                },
            }
        }
        debug!(
            target: LOG_TARGET,
            "make-it-rain concluded {num_txs} {transaction_type} transactions"
        );
        println!(
            "\n`make-it-rain` concluded {} {} transactions (\"{}\") at {}",
            num_txs,
            transaction_type,
            payment_id_clone.payment_id_as_string(),
            Utc::now(),
        );
    });

    Ok(())
}

pub async fn monitor_transactions(
    transaction_service: TransactionServiceHandle,
    tx_ids: Vec<TxId>,
    wait_stage: TransactionStage,
) -> Vec<SentTransaction> {
    let mut event_stream = transaction_service.get_event_stream();
    let mut results = Vec::new();
    debug!(target: LOG_TARGET, "monitor transactions wait_stage: {wait_stage:?}");
    println!(
        "Monitoring {} sent transactions to {:?} stage...",
        tx_ids.len(),
        wait_stage
    );

    loop {
        match event_stream.recv().await {
            Ok(event) => match &*event {
                TransactionEvent::TransactionSendResult(id, status) if tx_ids.contains(id) => {
                    debug!(target: LOG_TARGET, "tx send event for tx_id: {id}, {status}");
                    if wait_stage == TransactionStage::DirectSendOrSaf &&
                        (status.direct_send_result || status.store_and_forward_send_result)
                    {
                        results.push(SentTransaction {});
                        if results.len() == tx_ids.len() {
                            break;
                        }
                    }
                },
                TransactionEvent::ReceivedTransactionReply(id) if tx_ids.contains(id) => {
                    debug!(target: LOG_TARGET, "tx reply event for tx_id: {id}");
                    if wait_stage == TransactionStage::Negotiated {
                        results.push(SentTransaction {});
                        if results.len() == tx_ids.len() {
                            break;
                        }
                    }
                },
                TransactionEvent::TransactionBroadcast(id) if tx_ids.contains(id) => {
                    debug!(target: LOG_TARGET, "tx mempool broadcast event for tx_id: {id}");
                    if wait_stage == TransactionStage::Broadcast {
                        results.push(SentTransaction {});
                        if results.len() == tx_ids.len() {
                            break;
                        }
                    }
                },
                TransactionEvent::TransactionMinedUnconfirmed {
                    tx_id,
                    num_confirmations,
                    is_valid,
                } if tx_ids.contains(tx_id) => {
                    debug!(
                        target: LOG_TARGET,
                        "tx mined unconfirmed event for tx_id: {tx_id}, confirmations: {num_confirmations}, is_valid: {is_valid}"
                    );
                    if wait_stage == TransactionStage::MinedUnconfirmed {
                        results.push(SentTransaction {});
                        if results.len() == tx_ids.len() {
                            break;
                        }
                    }
                },
                TransactionEvent::TransactionMined { tx_id, is_valid } if tx_ids.contains(tx_id) => {
                    debug!(
                        target: LOG_TARGET,
                        "tx mined confirmed event for tx_id: {tx_id}, is_valid:{is_valid}"
                    );
                    if wait_stage == TransactionStage::Mined {
                        results.push(SentTransaction {});
                        if results.len() == tx_ids.len() {
                            break;
                        }
                    }
                },
                _ => {},
            },
            // All event senders have gone (i.e. we take it that the node is shutting down)
            Err(broadcast::error::RecvError::Closed) => {
                debug!(
                    target: LOG_TARGET,
                    "All Transaction event senders have gone. Exiting `monitor_transactions` loop."
                );
                break;
            },
            Err(err) => {
                warn!(target: LOG_TARGET, "monitor_transactions: {err}");
            },
        }
    }

    results
}

/// Largest offline-signing payload file that is read.
const MAX_PAYLOAD_FILE_SIZE: u64 = 10_000_000; // 10MB limit

/// Opens a payload file without waiting on a FIFO: on unix the open does not block, and the caller then refuses
/// anything that is not a regular file.
#[cfg(unix)]
fn open_payload_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_payload_file(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Reads an offline-signing payload file. Only regular files are read, and never more than the size limit, so a
/// device or pipe in place of the file cannot stall the command or exhaust memory. All checks run on the opened
/// handle.
fn read_payload_file(path: &Path) -> Result<String, CommandError> {
    let read_error = |err| CommandError::FileReadError {
        file_path: path.to_path_buf(),
        err,
    };
    #[cfg(not(unix))]
    if !fs::metadata(path).map_err(read_error)?.is_file() {
        return Err(CommandError::InvalidArgument(
            "Input file is not a regular file".to_string(),
        ));
    }
    let file = open_payload_file(path).map_err(read_error)?;
    let metadata = file.metadata().map_err(read_error)?;
    if !metadata.is_file() {
        return Err(CommandError::InvalidArgument(
            "Input file is not a regular file".to_string(),
        ));
    }
    if metadata.len() > MAX_PAYLOAD_FILE_SIZE {
        return Err(CommandError::InvalidArgument("Input file too large".to_string()));
    }
    let mut data = String::new();
    file.take(MAX_PAYLOAD_FILE_SIZE.saturating_add(1))
        .read_to_string(&mut data)
        .map_err(read_error)?;
    if u64::try_from(data.len()).unwrap_or(u64::MAX) > MAX_PAYLOAD_FILE_SIZE {
        return Err(CommandError::InvalidArgument("Input file too large".to_string()));
    }
    Ok(data)
}

fn payload_lifetime(hours: Option<u64>) -> Option<Duration> {
    hours.map(|hours| Duration::from_secs(hours.saturating_mul(3600)))
}

/// The payload key `import-payload-key` names, checked to be a canonical, non-zero scalar (and, from a file, to match
/// the file's index and public key), with its public key.
fn read_payload_key(args: &ImportPayloadKeyArgs) -> Result<(PrivateKey, CompressedPublicKey), CommandError> {
    let invalid = |reason: &str| CommandError::InvalidArgument(format!("Invalid payload key: {reason}"));
    // Hidden: wiped when dropped
    let (private_key_hex, expected_public_key) = match (&args.key, &args.file) {
        (Some(key), _) => (Hidden::hide(key.clone()), None),
        (None, Some(path)) => {
            let contents = Hidden::hide(read_payload_file(path)?);
            let file: ExportedPayloadKey =
                serde_json::from_str(contents.reveal()).map_err(|_| invalid("the file is not a payload key file"))?;
            if file.index != args.index {
                return Err(invalid(&format!(
                    "the file holds payload key #{}, not #{}",
                    file.index, args.index
                )));
            }
            (Hidden::hide(file.private_key.clone()), Some(file.public_key.clone()))
        },
        (None, None) => return Err(invalid("give --key or --file")),
    };
    let private_key =
        PrivateKey::from_hex(private_key_hex.reveal().trim()).map_err(|_| invalid("not a canonical private key"))?;
    if private_key == PrivateKey::default() {
        return Err(invalid("the key is zero"));
    }
    let public_key = CompressedPublicKey::from_secret_key(&private_key);
    if expected_public_key.is_some_and(|expected| expected.trim() != public_key.to_hex()) {
        return Err(invalid("the private key does not match the file's public key"));
    }
    Ok((private_key, public_key))
}

/// Fetches the output with `output_hash` from the wallet's base node, refusing if it is unknown or spent, or if no
/// answer comes within 30 seconds (for example while the wallet is offline).
async fn fetch_unspent_output(
    wallet: &WalletSqlite,
    output_hash: &FixedHash,
) -> Result<TransactionOutput, CommandError> {
    let lookup = async {
        let client = wallet.wallet_connectivity.obtain_base_node_wallet_rpc_client().await;
        let output = client
            .fetch_utxo(output_hash.to_vec())
            .await
            .map_err(|e| {
                CommandError::General(format!(
                    "Refusing to sign: the base node did not return the output (unknown hash, or the node is \
                     unreachable): {}",
                    TerminalSafe(&e.to_string())
                ))
            })?
            .ok_or_else(|| CommandError::General("Refusing to sign: the base node does not know the output".into()))?;
        let deleted = client
            .query_deleted_utxos(vec![output_hash.to_vec()], genesis_header_hash().to_vec())
            .await
            .map_err(|e| {
                CommandError::General(format!(
                    "Refusing to sign: could not check the output is unspent: {}",
                    TerminalSafe(&e.to_string())
                ))
            })?;
        require_unspent(&deleted, output_hash)?;
        Ok(output)
    };
    timeout(Duration::from_secs(30), lookup)
        .await
        .map_err(|_| CommandError::General("Refusing to sign: the base node did not answer within 30 seconds".into()))?
}

/// Accepts the base node's spent-status answer only if its entry is for `output_hash`, found on the chain and unspent.
fn require_unspent(response: &GetUtxosDeletedInfoResponse, output_hash: &FixedHash) -> Result<(), CommandError> {
    match response.utxos.first() {
        Some(info)
            if info.utxo_hash == output_hash.as_slice() &&
                info.found_in_header.is_some() &&
                info.spent_in_header.is_none() =>
        {
            Ok(())
        },
        _ => Err(CommandError::General(
            "Refusing to sign: the output is spent or not on the chain".into(),
        )),
    }
}

/// Parses `--message` of the sign commands: 32 bytes of hex, optionally prefixed with `0x`.
fn parse_message_32(message: &str) -> Result<[u8; 32], CommandError> {
    let msg_bytes = Vec::<u8>::from_hex(message.trim().trim_start_matches("0x"))
        .map_err(|e| CommandError::General(format!("message must be 32-byte hex: {}", e)))?;
    msg_bytes
        .try_into()
        .map_err(|_| CommandError::General("message must be exactly 32 bytes of hex".into()))
}

/// Writes `signature` as JSON hex to `output_file`, creating its directory, or prints it when no file is given.
fn output_signature<S: tari_utilities::message_format::MessageFormat>(
    signature: &S,
    output_file: Option<PathBuf>,
) -> Result<(), CommandError> {
    let signature_binary = signature
        .to_binary()
        .map_err(|e| CommandError::General(format!("Failed to convert signature to binary: {}", e)))?;
    let Some(file) = output_file else {
        println!("Signature: {}", signature_binary.to_hex());
        return Ok(());
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| CommandError::JsonFile(format!("Failed to create directory: {}", e)))?;
    }
    let signature_json =
        serde_json::to_string(&signature_binary.to_hex()).map_err(|e| CommandError::JsonFile(e.to_string()))?;
    fs::write(&file, signature_json).map_err(|err| CommandError::FileWriteError { file_path: file, err })
}

/// Checks that `output`, fetched from the base node, is the output a co-signer agreed to sign for: it has the
/// requested hash (which commits to its script and commitment), matches `utxo_commitment` if given, and has a multisig
/// script that carries `message` and lists `signing_key`.
fn check_co_signed_output(
    output: &TransactionOutput,
    output_hash: &FixedHash,
    utxo_commitment: Option<&CompressedCommitment>,
    message: &[u8; 32],
    signing_key: &CompressedPublicKey,
) -> Result<(), CommandError> {
    let refuse = |why: &str| Err(CommandError::General(format!("Refusing to sign: {why}")));
    if output.hash() != *output_hash {
        return refuse("the base node returned an output with a different hash");
    }
    if utxo_commitment.is_some_and(|c| *c != output.commitment) {
        return refuse("the output's commitment is not the --utxo-commitment given");
    }
    let mut multisig_ops = output.script.as_slice().iter().filter_map(|op| match op {
        Opcode::CheckMultiSigVerify(_, _, keys, msg) => Some((keys, msg)),
        _ => None,
    });
    let Some((keys, script_message)) = multisig_ops.next() else {
        return refuse("the output's script is not a multisig script");
    };
    if multisig_ops.next().is_some() {
        return refuse("the output's script has more than one multisig check");
    }
    if **script_message != *message {
        return refuse("the output's script carries a different message");
    }
    if !keys.contains(signing_key) {
        return refuse(
            "the key this wallet would sign with is not one of the output's multisig keys (check the sender offset \
             key)",
        );
    }
    Ok(())
}

/// Writes what a multisig co-signer is about to sign and returns an error unless they approved it. As for offline
/// payloads, the operator is asked y/N on `input` when interactive and the signing is approved without asking
/// otherwise; the decision is logged with the public values shown. `checked_output_hash` is set once
/// [`check_co_signed_output`] passed, and `utxo_commitment` is then the checked output's commitment.
fn confirm_script_message_signing(
    mode: ConfirmationMode,
    out: &mut dyn Write,
    input: &mut dyn BufRead,
    checked_output_hash: Option<&FixedHash>,
    utxo_commitment: Option<&CompressedCommitment>,
    message: &[u8; 32],
    sender_offset_key: Option<&CompressedPublicKey>,
    signing_key: &CompressedPublicKey,
) -> Result<(), CommandError> {
    let commitment_hex = utxo_commitment.map(|c| c.to_hex());
    let offset_hex = sender_offset_key.map(|k| k.to_hex());
    let checked = if checked_output_hash.is_some() {
        "checked"
    } else {
        "not checked"
    };
    writeln!(out, "Signing a multisig script message:")?;
    match checked_output_hash {
        Some(hash) => {
            writeln!(out, "  Output hash:       {}", TerminalSafe(&hash.to_hex()))?;
            writeln!(
                out,
                "  Checked with the base node: an unspent output with this hash carries this message and your key. \
                 The signature works for any output whose script has the same message and key."
            )?;
        },
        None => writeln!(out, "  No output hash given: the output was not checked")?,
    }
    if let Some(commitment) = &commitment_hex {
        writeln!(out, "  UTXO commitment ({checked}): {}", TerminalSafe(commitment))?;
    }
    writeln!(out, "  Script message:    {}", TerminalSafe(&message.to_hex()))?;
    match &offset_hex {
        Some(key) => writeln!(out, "  Sender offset key: {}", TerminalSafe(key))?,
        None => writeln!(out, "  No sender offset key given: signing with the bare spend key")?,
    }
    writeln!(
        out,
        "This signature lets whoever builds the spending transaction send the funds anywhere."
    )?;
    let (approved, decision) = match mode {
        ConfirmationMode::NonInteractive => {
            writeln!(out, "Signing without a prompt (non-interactive mode or no terminal).")?;
            (true, "approved for signing without a prompt")
        },
        ConfirmationMode::Interactive => {
            write!(out, "Sign this script message? [y/N]: ")?;
            out.flush()?;
            let mut answer = String::new();
            input.read_line(&mut answer)?;
            let answer = answer.trim().to_ascii_lowercase();
            let approved = answer == "y" || answer == "yes";
            (approved, if approved { "approved for signing" } else { "declined" })
        },
    };
    info!(
        target: SIGNING_LOG_TARGET,
        "Multisig script message {} {decision}: signing key {}, sender offset key {}, output hash {}, UTXO commitment \
         {} ({checked})",
        message.to_hex(),
        signing_key.to_hex(),
        offset_hex.as_deref().unwrap_or("none"),
        checked_output_hash.map(|h| h.to_hex()).as_deref().unwrap_or("none"),
        commitment_hex.as_deref().unwrap_or("none"),
    );
    out.flush()?;
    if approved {
        Ok(())
    } else {
        Err(CommandError::General("SignScriptMessage not signed: declined".into()))
    }
}

/// Writes the summary of an offline payload and returns it confirmed, or an error if it was not confirmed.
fn review_offline_payload<P: OfflinePayload>(
    summary: PayloadSummary<P>,
    mode: ConfirmationMode,
    out: &mut dyn Write,
    input: &mut dyn BufRead,
) -> Result<ConfirmedPayload<P>, CommandError> {
    let confirmation =
        present_payload_summary(&summary, mode, out, input).map_err(|e| CommandError::General(e.to_string()))?;
    summary
        .confirm(confirmation)
        .map_err(|e| CommandError::General(e.to_string()))
}

/// Prompt on a terminal unless running non-interactively; otherwise print the summary and sign.
fn offline_confirmation_mode(non_interactive_mode: bool) -> ConfirmationMode {
    if !non_interactive_mode && io::stdin().is_terminal() {
        ConfirmationMode::Interactive
    } else {
        ConfirmationMode::NonInteractive
    }
}

/// Where the summary goes: stderr when prompting with stdout redirected, so the operator still sees what they approve.
fn offline_summary_output(mode: ConfirmationMode) -> Box<dyn Write> {
    if mode == ConfirmationMode::Interactive && !io::stdout().is_terminal() {
        Box::new(io::stderr().lock())
    } else {
        Box::new(io::stdout().lock())
    }
}

#[allow(clippy::too_many_lines)]
// Schnorr signature / Ristretto scalar arithmetic, not integer arithmetic: cannot overflow.
#[allow(clippy::arithmetic_side_effects)]
pub async fn command_runner(
    config: &WalletConfig,
    commands: Vec<CliCommands>,
    wallet: WalletSqlite,
    non_interactive_mode: bool,
) -> Result<bool, CommandError> {
    let wait_stage = config.command_send_wait_stage;

    let mut transaction_service = wallet.transaction_service.clone();
    let mut output_service = wallet.output_manager_service.clone();
    let key_manager_service = wallet.key_manager_service.clone();
    let payload_key_policy = config.transaction_service_config.payload_key_policy();

    let mut tx_ids = Vec::new();

    println!("==============");
    println!("Command Runner");
    println!("==============");

    let mut unban_peer_manager_peers = false;

    #[allow(clippy::enum_glob_use)]
    for (idx, parsed) in commands.into_iter().enumerate() {
        println!("\n{}. {:?}\n", idx.saturating_add(1), parsed);
        use crate::cli::CliCommands::*;
        match parsed {
            GetBalance => match output_service.clone().get_balance().await {
                Ok(balance) => {
                    debug!(target: LOG_TARGET, "get-balance concluded");
                    println!("{balance}");
                },
                Err(e) => eprintln!("GetBalance error! {e}"),
            },
            PreMineSpendGetOutputStatus => {
                let pre_mine_outputs = get_all_embedded_pre_mine_outputs()?;
                let output_hashes: Vec<HashOutput> = pre_mine_outputs.iter().map(|v| v.hash()).collect();
                let unspent_outputs = transaction_service.fetch_unspent_outputs(output_hashes).await?;

                let pre_mine_items = match get_pre_mine_items(Network::get_current_or_user_setting_or_default()) {
                    Ok(items) => items,
                    Err(e) => {
                        eprintln!("\nError: {e}\n");
                        return Ok(false);
                    },
                };

                let (session_id, out_dir) = match create_pre_mine_output_dir(Some("pre_mine_status")) {
                    Ok(values) => values,
                    Err(e) => {
                        eprintln!("\nError: {e}\n");
                        return Ok(false);
                    },
                };
                let csv_file_name = "pre_mine_items_with_status.csv";
                let csv_out_file = out_dir.join(csv_file_name);
                let mut file_stream =
                    File::create(&csv_out_file).expect("Could not create 'pre_mine_items_with_status.csv'");
                if let Err(e) =
                    file_stream.write_all("index,value,maturity,fail_safe_height,beneficiary,spent_status\n".as_bytes())
                {
                    eprintln!("\nError: Could not write pre-mine header ({e})\n");
                    return Ok(false);
                }

                for (index, item) in pre_mine_items.iter().enumerate() {
                    let unspent = unspent_outputs
                        .iter()
                        .any(|u| u.commitment() == &pre_mine_outputs.get(index).expect("Already checked").commitment);
                    if let Err(e) = file_stream.write_all(
                        format!(
                            "{},{},{},{},{},{},{}\n",
                            index,
                            item.value,
                            item.maturity,
                            item.original_maturity,
                            item.fail_safe_height,
                            item.beneficiary,
                            if unspent { "unspent" } else { "spent" },
                        )
                        .as_bytes(),
                    ) {
                        eprintln!("\nError: Could not write pre-mine item ({e})\n");
                        return Ok(false);
                    }
                }

                println!();
                println!("Concluded step 0 'pre-mine-spend-get-output-status'");
                println!("Your session ID is:                    '{session_id}'");
                println!("Your session's output directory is:    '{}'", out_dir.display());
                println!("Pre-mine output spent status saved to: '{csv_file_name}'");
                println!();
            },
            PreMineStart(args) => {
                let args_recipient_info = sort_args_recipient_info(args.recipient_info);
                if let Err(e) = verify_no_duplicate_indexes(&args_recipient_info) {
                    eprintln!("\nError: {e} duplicate output indexes detected!\n");
                    break;
                }

                let mut recipient_info = Vec::new();
                let mut error = false;
                for item in args_recipient_info {
                    if args.verify_unspent_outputs && !args.use_pre_mine_input_file {
                        let embedded_outputs = match get_embedded_pre_mine_outputs(item.output_indexes.clone(), None) {
                            Ok(outputs) => outputs,
                            Err(e) => {
                                eprintln!("\nError: {e}\n");
                                error = true;
                                break;
                            },
                        };
                        let output_hashes = embedded_outputs.iter().map(|v| v.hash()).collect::<Vec<_>>();

                        let unspent_outputs = transaction_service.fetch_unspent_outputs(output_hashes.clone()).await?;
                        if unspent_outputs.len() != output_hashes.len() {
                            let unspent_output_hashes = unspent_outputs.iter().map(|v| v.hash()).collect::<Vec<_>>();
                            let missing = output_hashes
                                .iter()
                                .filter(|&v| !unspent_output_hashes.iter().any(|u| u == v))
                                .collect::<Vec<_>>();
                            eprintln!(
                                "\nError: Outputs with output_hashes '{:?}' has already been spent!\n",
                                missing.iter().map(|v| v.to_hex()).collect::<Vec<_>>(),
                            );
                            error = true;
                            break;
                        }
                    }

                    for index in item.output_indexes {
                        recipient_info.push(RecipientInfo {
                            output_to_be_spend: index,
                            recipient_address: item.recipient_address.clone(),
                        });
                    }
                }
                if error {
                    break;
                }

                let (session_id, out_dir) = match create_pre_mine_output_dir(None) {
                    Ok(values) => values,
                    Err(e) => {
                        eprintln!("\nError: {e}\n");
                        return Ok(false);
                    },
                };
                let session_info = PreMineSpendStep1SessionInfo {
                    session_id: session_id.clone(),
                    fee_per_gram: args.fee_per_gram,
                    recipient_info,
                    use_pre_mine_input_file: args.use_pre_mine_input_file,
                };

                let out_file = out_dir.join(get_file_name(SPEND_SESSION_INFO, None));
                write_to_json_file(&out_file, true, session_info)?;
                println!();
                println!("Concluded step 1 'pre-mine-spend-session-info'");
                println!("Your session ID is:                 '{session_id}'");
                println!("Your session's output directory is: '{}'", out_dir.display());
                println!("Session info saved to:              '{}'", out_file.display());
                println!(
                    "Send '{}' to parties for step 2",
                    get_file_name(SPEND_SESSION_INFO, None)
                );
                println!();
            },
            PreMineSpendBackupUtxo(args) => {
                match *key_manager_service.get_wallet_type().await {
                    WalletType::Ledger(_) => {},
                    _ => {
                        eprintln!("\nError: Wallet type must be 'Ledger' to spend pre-mine outputs!\n");
                        break;
                    },
                }

                let embedded_output = match get_embedded_pre_mine_outputs(vec![args.output_index], None) {
                    Ok(outputs) => outputs.first().expect("Already checked").clone(),
                    Err(e) => {
                        eprintln!("\nError: {e}\n");
                        break;
                    },
                };
                let commitment = embedded_output.commitment.clone();
                let output_hash = embedded_output.hash();
                let memo = match MemoField::new_open_from_string(
                    &args.payment_id,
                    detect_tx_metadata(&wallet, &args.recipient_address).await,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("\nError: Could not create memo field from payment id string: {e}\n");
                        break;
                    },
                };

                match spend_backup_pre_mine_utxo(
                    transaction_service.clone(),
                    args.fee_per_gram,
                    output_hash,
                    commitment.clone(),
                    args.recipient_address,
                    memo,
                )
                .await
                {
                    Ok(tx_id) => {
                        println!();
                        println!("Concluded 'pre-mine-spend-backup-utxo'");
                        println!("Spend utxo: {} with tx_id: {}", commitment.to_hex(), tx_id);
                        println!();
                    },
                    Err(e) => {
                        eprintln!("\nError: Spent pre-mine transaction error! {e}\n");
                        break;
                    },
                }
            },
            PreMineStartParty(args) => {
                let mut alias = args.alias.clone();
                loop {
                    if alias.is_empty() || alias.contains(" ") {
                        eprintln!("\nError: Alias cannot contain spaces!\n");
                        alias = InputPrompt::<String>::new()
                            .with_prompt("Please enter an alias to use")
                            .interact()
                            .unwrap();
                        continue;
                    }
                    if alias.chars().any(|c| !c.is_alphanumeric() && c != '_') {
                        eprintln!(
                            "\nError: Alias contains invalid characters! Only alphanumeric and '_' are allowed.\n"
                        );
                        alias = InputPrompt::<String>::new()
                            .with_prompt("Please enter an alias to use")
                            .interact()
                            .unwrap();
                        continue;
                    }
                    break;
                }
                let mut input_file_path = args.input_file.clone();
                while input_file_path.is_none() {
                    eprintln!("\nError: Missing input file path!\n");
                    input_file_path = Some(
                        InputPrompt::<String>::new()
                            .with_prompt("Please enter the path to the input file")
                            .interact()
                            .unwrap(),
                    );
                }

                let file_path = PathBuf::from(input_file_path.unwrap());

                // Read session info
                let session_info = read_session_info::<PreMineSpendStep1SessionInfo>(file_path.clone())?;
                // Verify  session info
                // session_info.recipient_info
                // The session ID comes from a file supplied by the leader and is used as a directory name, so it must
                // be verified before any path is constructed with it
                if let Err(e) = validate_session_id(&session_info.session_id) {
                    eprintln!("\nError: {e}\n");
                    break;
                }

                let pre_mine_from_file =
                    match read_genesis_file_outputs(session_info.use_pre_mine_input_file, args.pre_mine_file_path) {
                        Ok(outputs) => outputs,
                        Err(e) => {
                            eprintln!("\nError: {e}\n");
                            break;
                        },
                    };

                println!();
                let mut outputs_for_leader = Vec::with_capacity(session_info.recipient_info.len());
                let mut outputs_for_self = Vec::with_capacity(session_info.recipient_info.len());
                let mut error = false;
                for (i, recipient_info) in session_info.recipient_info.iter().enumerate() {
                    println!(
                        "  Start processing {} of {} transactions, current wallet {}",
                        i.saturating_add(1),
                        session_info.recipient_info.len(),
                        recipient_info.recipient_address
                    );
                    let output_index = recipient_info.output_to_be_spend;
                    let embedded_output =
                        match get_embedded_pre_mine_outputs(vec![output_index], pre_mine_from_file.clone()) {
                            Ok(outputs) => outputs.first().expect("Already checked").clone(),
                            Err(e) => {
                                eprintln!("\nError: {e}\n");
                                error = true;
                                break;
                            },
                        };
                    let commitment = embedded_output.commitment.clone();

                    // KNOWN, DELIBERATELY DEFERRED GAP: everywhere else these nonces would be reserved with
                    // `reserve_ephemeral_nonce`, which yields a handle to a nonce the device generated and can only
                    // spend once. These two cannot be, because they are created here in step 2 and signed with in
                    // step 3, with N of them outstanding across a file rather than a device session - and the
                    // device's nonce store is in RAM and holds eight. So they stay host indexed on the `Random`
                    // branch, and signing with them goes through `GetRawSchnorrSignatureLegacyNonce`.
                    //
                    // These signatures therefore remain open to nonce reuse, which for pre-mine outputs reaches the
                    // script key and the sender offset key - both on the `PreMine` branch, the only one the legacy
                    // instruction will sign. It needs no repeated pair: one nonce index reused across any two
                    // `PreMine` keys leaks both, because the script offset relates them. The device shows each
                    // signature for approval, nonce index included, but the two reviews can look like a legitimate
                    // step 3; that is not a control to rely on. `alpha` stays out of reach, but the reachable
                    // `PreMine` keys include each output's single-key fail-safe backup key: whoever recovers it can
                    // spend that output alone after `fail_safe_height` - the multisig protects only the pre-fail-safe
                    // path. Reuse does not need a compromised host: a malicious leader who asks for step 4 to be
                    // re-run against a second step 3 file, or anyone who can write the session directory (which can
                    // copy a nonce an earlier session already used into a new session's file), gets it with an honest
                    // host, and the reviews look normal. For them extraction is the whole capability; a compromised
                    // host can already spend pre-mine outputs without a prompt, so it gains only permanence. Nothing
                    // records which nonces were signed with; the tracked follow-up is a global allowlist of issued
                    // nonce indexes in the wallet database, consumed before signing.
                    // The full cost, the scope, and the TODO that closes it live in
                    // `minotari_ledger_wallet_common::legacy_nonce`; read that before touching either of these lines.
                    let script_nonce_key = key_manager_service.get_random_key(None, Some(LedgerKeyBranch::Random))?;
                    let sender_offset_nonce =
                        key_manager_service.get_random_key(None, Some(LedgerKeyBranch::Random))?;

                    let pre_mine_script_key_id = TariKeyId::LedgerKey {
                        branch: LedgerKeyBranch::PreMine,
                        index: output_index as u64,
                    };
                    // The sender offset key has to be generated by the key manager - on a ledger wallet the device
                    // picks the index and never hands the key over - and it comes back with the script offset for
                    // this output, which step 4 hands to the leader. Because the only script key here is a pre-mine
                    // key, the device puts the sender offset key on the `PreMine` branch, which is what lets step 4
                    // sign the metadata signature with it through the legacy instruction.
                    let (script_offset, mut sender_offset_keys) =
                        key_manager_service.get_script_offset(std::slice::from_ref(&pre_mine_script_key_id), 1)?;
                    let sender_offset_key = match sender_offset_keys.pop() {
                        Some(key) => key,
                        None => {
                            eprintln!("\nError: No sender offset key returned for output {output_index}\n");
                            error = true;
                            break;
                        },
                    };
                    let shared_secret = key_manager_service.get_diffie_hellman_shared_secret(
                        &sender_offset_key.key_id,
                        recipient_info
                            .recipient_address
                            .public_view_key()
                            .ok_or(CommandError::InvalidArgument("Missing public view key".to_string()))?,
                    )?;
                    let shared_secret_public_key = CompressedPublicKey::from_canonical_bytes(shared_secret.as_bytes())?;
                    let pre_mine_public_script_key =
                        match key_manager_service.get_public_key_at_key_id(&pre_mine_script_key_id) {
                            Ok(key) => key,
                            Err(e) => {
                                eprintln!("\nError: Could not retrieve script key for output {output_index}: {e}\n");
                                error = true;
                                break;
                            },
                        };
                    let script_input_signature =
                        key_manager_service.sign_script_message(&pre_mine_script_key_id, commitment.as_bytes())?;

                    outputs_for_leader.push(Step2OutputsForLeader {
                        output_index,
                        recipient_address: recipient_info.recipient_address.clone(),
                        script_input_signature,
                        public_script_nonce_key: script_nonce_key.pub_key,
                        public_sender_offset_key: sender_offset_key.pub_key,
                        public_sender_offset_nonce_key: sender_offset_nonce.pub_key,
                        dh_shared_secret_public_key: shared_secret_public_key,
                        pre_mine_public_script_key,
                    });

                    outputs_for_self.push(Step2OutputsForSelf {
                        output_index,
                        recipient_address: recipient_info.recipient_address.clone(),
                        script_nonce_key_id: script_nonce_key.key_id,
                        sender_offset_key_id: sender_offset_key.key_id,
                        sender_offset_nonce_key_id: sender_offset_nonce.key_id,
                        pre_mine_script_key_id,
                        script_offset,
                    });
                    println!(
                        "    Processed {} of {} transactions",
                        i.saturating_add(1),
                        session_info.recipient_info.len()
                    );

                    if error {
                        break;
                    }
                }
                if error {
                    break;
                }

                let out_dir = out_dir(&session_info.session_id)?;
                let out_file_leader = out_dir.join(get_file_name(SPEND_STEP_2_LEADER, Some(alias.clone())));
                write_json_object_to_file_as_line(&out_file_leader, true, session_info.clone())?;
                write_json_object_to_file_as_line(&out_file_leader, false, PreMineSpendStep2OutputsForLeader {
                    outputs_for_leader,
                    alias: alias.clone(),
                })?;

                let out_file_self = out_dir.join(get_file_name(SPEND_STEP_2_SELF, None));
                write_json_object_to_file_as_line(&out_file_self, true, session_info.clone())?;
                write_json_object_to_file_as_line(&out_file_self, false, PreMineSpendStep2OutputsForSelf {
                    outputs_for_self,
                    alias: alias.clone(),
                })?;

                println!();
                println!("Concluded step 2 'pre-mine-spend-party-details'");
                println!("Your session's output directory is '{}'", out_dir.display());
                move_session_file_to_session_dir(&session_info.session_id, &file_path)?;
                println!(
                    "Send '{}' to leader for step 3",
                    get_file_name(SPEND_STEP_2_LEADER, Some(alias))
                );
                println!();
            },
            PreMineEncumber(args) => {
                let session_info;
                // Read session info
                let mut session_id = args.session_id.clone();
                loop {
                    if session_id.is_empty() {
                        eprintln!("\nError: No session id present\n");
                        session_id = InputPrompt::<String>::new()
                            .with_prompt("Please enter a session id to use")
                            .interact()
                            .unwrap();
                        continue;
                    }
                    match read_verify_session_info::<PreMineSpendStep1SessionInfo>(&session_id) {
                        Ok(v) => session_info = v,
                        Err(_) => {
                            eprintln!("\nError: invalid session id\n");
                            session_id = InputPrompt::<String>::new()
                                .with_prompt("Please enter a session id to use")
                                .interact()
                                .unwrap();
                            continue;
                        },
                    }
                    break;
                }
                let session_info_indexed = session_info
                    .recipient_info
                    .iter()
                    .map(|v| (v.output_to_be_spend, v.recipient_address.clone()))
                    .collect::<Vec<_>>();

                // Read and verify party info
                let mut party_info = Vec::with_capacity(args.member.len());
                for name in args.member {
                    let file_name = get_file_name(SPEND_STEP_2_LEADER, Some(name.clone()));
                    println!("reading: {file_name}");
                    party_info.push(read_and_verify::<PreMineSpendStep2OutputsForLeader>(
                        &session_id,
                        &file_name,
                        &session_info,
                    )?);
                }
                let mut error = false;
                for party in &party_info {
                    let this_party_info = party
                        .outputs_for_leader
                        .iter()
                        .map(|v1| (v1.output_index, v1.recipient_address.clone()))
                        .collect::<Vec<_>>();

                    if session_info_indexed != this_party_info {
                        eprintln!(
                            "\nError: Mismatched recipient info from '{}', expected {:?} received {:?}!\n",
                            party.alias,
                            session_info_indexed
                                .iter()
                                .map(|(index, address)| (*index, address.to_hex().clone()))
                                .collect::<Vec<_>>(),
                            this_party_info
                                .iter()
                                .map(|(index, address)| (*index, address.to_hex().clone()))
                                .collect::<Vec<_>>(),
                        );
                        error = true;
                        break;
                    }
                }
                if error {
                    break;
                }

                // Flatten and transpose party_info to be indexed by output index
                let party_info_flattened = party_info
                    .iter()
                    .map(|v1| v1.outputs_for_leader.clone())
                    .collect::<Vec<_>>();
                let mut party_info_per_index =
                    Vec::with_capacity(party_info_flattened.first().expect("Already checked").len());
                for i in 0..party_info_flattened.first().expect("Already checked").len() {
                    let mut outputs_per_index = Vec::with_capacity(party_info_flattened.len());
                    for outputs in &party_info_flattened {
                        outputs_per_index.push(outputs.get(i).expect("Already checked").clone());
                    }
                    party_info_per_index.push(outputs_per_index);
                }

                let pre_mine_from_file =
                    match read_genesis_file_outputs(session_info.use_pre_mine_input_file, args.pre_mine_file_path) {
                        Ok(outputs) => outputs,
                        Err(e) => {
                            eprintln!("\nError: {e}\n");
                            break;
                        },
                    };

                // Encumber outputs
                let mut outputs_for_parties = Vec::with_capacity(party_info_per_index.len());
                let mut outputs_for_self = Vec::with_capacity(party_info_per_index.len());
                let pre_mine_items = match get_pre_mine_items(Network::get_current_or_user_setting_or_default()) {
                    Ok(items) => items,
                    Err(e) => {
                        eprintln!("\nError: {e}\n");
                        return Ok(true);
                    },
                };
                println!();
                for (i, indexed_info) in party_info_per_index.iter().enumerate() {
                    #[allow(clippy::mutable_key_type)]
                    let mut input_shares = HashMap::new();
                    let mut script_signature_public_nonces = Vec::with_capacity(indexed_info.len());
                    let mut sender_offset_public_key_shares = Vec::with_capacity(indexed_info.len());
                    let mut metadata_ephemeral_public_key_shares = Vec::with_capacity(indexed_info.len());
                    let mut dh_shared_secret_shares = Vec::with_capacity(indexed_info.len());
                    let current_index = indexed_info.first().expect("Already checked").output_index;
                    let current_recipient_address =
                        indexed_info.first().expect("Already checked").recipient_address.clone();
                    for item in indexed_info {
                        if current_index != item.output_index {
                            eprintln!(
                                "\nError: Mismatched output indexes detected! (expected {}, got {})\n",
                                current_index, item.output_index
                            );
                            error = true;
                            break;
                        }
                        if current_recipient_address != item.recipient_address {
                            eprintln!(
                                "\nError: Mismatched recipient addresses detected! (expected {}, got {})\n",
                                current_recipient_address, item.recipient_address
                            );
                            error = true;
                            break;
                        }
                        input_shares.insert(
                            item.pre_mine_public_script_key.clone(),
                            item.script_input_signature.clone(),
                        );
                        script_signature_public_nonces.push(item.public_script_nonce_key.clone());
                        sender_offset_public_key_shares.push(item.public_sender_offset_key.clone());
                        metadata_ephemeral_public_key_shares.push(item.public_sender_offset_nonce_key.clone());
                        dh_shared_secret_shares.push(item.dh_shared_secret_public_key.clone());
                    }
                    if error {
                        break;
                    }

                    let original_maturity = pre_mine_items
                        .get(current_index)
                        .expect("Already checked")
                        .original_maturity;
                    let embedded_output =
                        match get_embedded_pre_mine_outputs(vec![current_index], pre_mine_from_file.clone()) {
                            Ok(outputs) => outputs.first().expect("Already checked").clone(),
                            Err(e) => {
                                eprintln!("\nError: {e}\n");
                                error = true;
                                break;
                            },
                        };
                    let memo = match MemoField::new_open_from_string(
                        &args.payment_id,
                        detect_tx_metadata(&wallet, &current_recipient_address).await,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("\nError: Could not create memo field from payment id string: {e}\n");
                            break;
                        },
                    };

                    match encumber_aggregate_utxo(
                        transaction_service.clone(),
                        if session_info.use_pre_mine_input_file {
                            MicroMinotari::zero()
                        } else {
                            session_info.fee_per_gram
                        },
                        embedded_output.commitment.clone(),
                        input_shares,
                        script_signature_public_nonces,
                        sender_offset_public_key_shares,
                        metadata_ephemeral_public_key_shares,
                        dh_shared_secret_shares,
                        current_recipient_address,
                        original_maturity,
                        if pre_mine_from_file.is_some() {
                            UseOutput::AsProvided(Box::new(embedded_output))
                        } else {
                            UseOutput::FromBlockchain(embedded_output.hash())
                        },
                        memo,
                    )
                    .await
                    {
                        Ok((
                            tx_id,
                            transaction,
                            script_pubkey,
                            total_metadata_ephemeral_public_key,
                            total_script_nonce,
                            shared_secret,
                        )) => {
                            let input_0 = transaction.body.inputs().first().expect("Already checked");
                            let output_0 = transaction.body.outputs().first().expect("Already checked");
                            outputs_for_parties.push(Step3OutputsForParties {
                                output_index: current_index,
                                input_stack: input_0.input_data.clone(),
                                input_script: input_0.script().unwrap().clone(),
                                total_script_key: script_pubkey,
                                script_signature_ephemeral_commitment: input_0
                                    .script_signature
                                    .ephemeral_commitment()
                                    .clone(),
                                script_signature_ephemeral_pubkey: total_script_nonce,
                                output_commitment: transaction
                                    .body
                                    .outputs()
                                    .first()
                                    .expect("Already checked")
                                    .commitment()
                                    .clone(),
                                sender_offset_pubkey: transaction
                                    .body
                                    .outputs()
                                    .first()
                                    .expect("Already checked")
                                    .clone()
                                    .sender_offset_public_key,
                                metadata_signature_ephemeral_commitment: output_0
                                    .metadata_signature
                                    .ephemeral_commitment()
                                    .clone(),
                                metadata_signature_ephemeral_pubkey: total_metadata_ephemeral_public_key,
                                encrypted_data: output_0.encrypted_data.clone(),
                                output_features: output_0.features.clone(),
                                shared_secret,
                            });
                            outputs_for_self.push(Step3OutputsForSelf {
                                output_index: current_index,
                                tx_id,
                            });
                        },
                        Err(e) => {
                            eprintln!("\nError: Encumber aggregate transaction error! {e}\n");
                            error = true;
                            break;
                        },
                    }
                    println!(
                        "  Processed {} of {} transactions",
                        i.saturating_add(1),
                        party_info_per_index.len()
                    );
                }
                if error {
                    break;
                }

                let out_dir = out_dir(&session_id)?;
                let out_file = out_dir.join(get_file_name(SPEND_STEP_3_SELF, None));
                write_json_object_to_file_as_line(&out_file, true, session_info.clone())?;
                write_json_object_to_file_as_line(&out_file, false, PreMineSpendStep3OutputsForSelf {
                    outputs_for_self,
                })?;

                let out_file = out_dir.join(get_file_name(SPEND_STEP_3_PARTIES, None));
                write_json_object_to_file_as_line(&out_file, true, session_info.clone())?;
                write_json_object_to_file_as_line(&out_file, false, PreMineSpendStep3OutputsForParties {
                    outputs_for_parties,
                })?;

                println!();
                println!("Concluded step 3 'pre-mine-spend-encumber-aggregate-utxo'");
                println!(
                    "Send '{}' to parties for step 4",
                    get_file_name(SPEND_STEP_3_PARTIES, None)
                );
                println!();
            },
            ReplaceByFee(args) => {
                match transaction_service
                    .replace_by_fee(args.tx_id.into(), args.fee_increase)
                    .await
                {
                    Ok(tx_id) => {
                        debug!(target: LOG_TARGET, "replace-by-fee concluded with tx_id {tx_id}");
                        println!(
                            "Transaction {} replaced with higher fee, new tx_id: {}",
                            args.tx_id, tx_id
                        );
                        tx_ids.push(tx_id);
                    },
                    Err(e) => eprintln!("ReplaceByFee error! {e}"),
                }
            },
            UserPayForFee(args) => {
                match transaction_service
                    .user_pay_for_fee(args.tx_id.into(), args.destination, args.fee)
                    .await
                {
                    Ok(tx_id) => {
                        debug!(target: LOG_TARGET, "replace-by-fee concluded with tx_id {tx_id}");
                        println!(
                            "Transaction {} replaced with higher fee, new tx_id: {}",
                            args.tx_id, tx_id
                        );
                        tx_ids.push(tx_id);
                    },
                    Err(e) => eprintln!("ReplaceByFee error! {e}"),
                }
            },
            PreMineSigs(args) => {
                let session_info;
                // Read session info
                let mut session_id = args.session_id.clone();
                loop {
                    if session_id.is_empty() {
                        eprintln!("\nError: No session id present\n");
                        session_id = InputPrompt::<String>::new()
                            .with_prompt("Please enter a session id to use")
                            .interact()
                            .unwrap();
                        continue;
                    }
                    match read_verify_session_info::<PreMineSpendStep1SessionInfo>(&session_id) {
                        Ok(v) => session_info = v,
                        Err(_) => {
                            eprintln!("\nError: invalid session id\n");
                            session_id = InputPrompt::<String>::new()
                                .with_prompt("Please enter a session id to use")
                                .interact()
                                .unwrap();
                            continue;
                        },
                    }
                    break;
                }
                // Read leader input
                let leader_info_indexed = read_and_verify::<PreMineSpendStep3OutputsForParties>(
                    &session_id,
                    &get_file_name(SPEND_STEP_3_PARTIES, None),
                    &session_info,
                )?;
                // Read own party info
                let party_info_indexed = read_and_verify::<PreMineSpendStep2OutputsForSelf>(
                    &session_id,
                    &get_file_name(SPEND_STEP_2_SELF, None),
                    &session_info,
                )?;

                // Verify index consistency
                let session_info_indexes = session_info
                    .recipient_info
                    .iter()
                    .map(|v| v.output_to_be_spend)
                    .collect::<Vec<_>>();
                let leader_info_indexes = leader_info_indexed
                    .outputs_for_parties
                    .iter()
                    .map(|v| v.output_index)
                    .collect::<Vec<_>>();
                let party_info_indexes = party_info_indexed
                    .outputs_for_self
                    .iter()
                    .map(|v| v.output_index)
                    .collect::<Vec<_>>();
                if session_info_indexes != leader_info_indexes || session_info_indexes != party_info_indexes {
                    eprintln!(
                        "\nError: Mismatched output indexes detected! session {session_info_indexes:?} vs. leader \
                         {leader_info_indexes:?} vs. self {party_info_indexes:?}\n"
                    );
                    break;
                }
                // The self file is host-writable, and what it names is signed with below through the legacy nonce
                // instruction. Hold it to the shape step 2 writes: distinct nonces and sender offset keys across the
                // whole file, each script key at its output index. That is per file: it does not stop a nonce an
                // earlier session already used being copied in, a leader-induced re-run of this step, or a compromised
                // host; see `minotari_ledger_wallet_common::legacy_nonce`.
                if let Err(e) = check_self_file_key_ids(&party_info_indexed.outputs_for_self) {
                    eprintln!("\nError: Inconsistent step 2 self file! {e}\n");
                    break;
                }

                let pre_mine_from_file =
                    match read_genesis_file_outputs(session_info.use_pre_mine_input_file, args.pre_mine_file_path) {
                        Ok(outputs) => outputs,
                        Err(e) => {
                            eprintln!("\nError: {e}\n");
                            break;
                        },
                    };

                println!();
                let mut outputs_for_leader = Vec::with_capacity(party_info_indexed.outputs_for_self.len());
                let mut error = false;
                for (i, (leader_info, party_info)) in leader_info_indexed
                    .outputs_for_parties
                    .iter()
                    .zip(party_info_indexed.outputs_for_self.iter())
                    .enumerate()
                {
                    let embedded_output = match get_embedded_pre_mine_outputs(
                        vec![party_info.output_index],
                        pre_mine_from_file.clone(),
                    ) {
                        Ok(outputs) => outputs.first().expect("Already checked").clone(),
                        Err(e) => {
                            eprintln!("\nError: {e}\n");
                            error = true;
                            break;
                        },
                    };

                    // Script signature
                    let challenge = TransactionInput::build_script_signature_challenge(
                        TransactionInputVersion::get_current_version(),
                        &leader_info.script_signature_ephemeral_commitment,
                        &leader_info.script_signature_ephemeral_pubkey,
                        &leader_info.input_script,
                        &leader_info.input_stack,
                        &leader_info.total_script_key,
                        &embedded_output.commitment,
                    );

                    // KNOWN, DELIBERATELY DEFERRED GAP: `script_nonce_key_id` is a host indexed nonce reserved
                    // back in step 2, so this routes to `GetRawSchnorrSignatureLegacyNonce` and stays open to
                    // nonce reuse. Nothing marks the nonce spent once this step has run, and the challenge is built
                    // entirely from the leader's step 3 fields, so a leader who sends a second step 3 file and asks
                    // for this step to be re-run gets a second signature under the same nonce - with the same review
                    // on the device as a legitimate retry. See `minotari_ledger_wallet_common::legacy_nonce` for the
                    // full cost and the TODO that closes it, and the reservation site in step 2 for why.
                    let script_signature = match key_manager_service.sign_with_nonce_and_challenge(
                        &party_info.pre_mine_script_key_id,
                        &party_info.script_nonce_key_id,
                        &challenge,
                    ) {
                        Ok(signature) => signature,
                        Err(e) => {
                            eprintln!("\nError: Script signature SignMessage error! {e}\n");
                            error = true;
                            break;
                        },
                    };

                    // lets verify the script
                    let shared_secret =
                        match CompressedPublicKey::from_canonical_bytes(leader_info.shared_secret.as_bytes()) {
                            Ok(v) => v,
                            Err(e) => {
                                eprintln!("\nError: Could not create public key from canonical bytes! {e}\n");
                                error = true;
                                break;
                            },
                        };

                    let encryption_key = public_key_to_output_encryption_key(&shared_secret)?;
                    let (committed_value, commitment_mask_private_key, _payment_id) = match EncryptedData::decrypt_data(
                        &encryption_key,
                        &leader_info.output_commitment,
                        &leader_info.encrypted_data,
                    ) {
                        Ok((value, mask, id)) => (value, mask, id),
                        Err(e) => {
                            eprintln!("\nError: Could not decrypt data! {e}\n");
                            error = true;
                            break;
                        },
                    };
                    let commitment_mask_key_id =
                        &key_manager_service.create_encrypted_key(commitment_mask_private_key.clone(), None)?;
                    match key_manager_service.verify_mask(
                        &leader_info.output_commitment,
                        commitment_mask_key_id,
                        committed_value.as_u64(),
                    ) {
                        Ok(()) => {},
                        Err(KeyManagerError::InvalidMask) => {
                            eprintln!("\nError: Could not verify mask! Commitment does not match value and mask\n");
                            error = true;
                            break;
                        },
                        Err(e) => {
                            eprintln!("\nError: Could not verify mask! {e}\n");
                            error = true;
                            break;
                        },
                    }
                    // now lets calculate the script with stealth key
                    let script_spending_key = key_manager_service.stealth_address_script_spending_key(
                        commitment_mask_key_id,
                        party_info.recipient_address.public_spend_key(),
                    )?;
                    let script = push_pubkey_script(&script_spending_key);

                    // Metadata signature. The script offset was computed in step 2, when the key manager generated
                    // the sender offset key.
                    let script_offset = party_info.script_offset.clone();
                    let challenge = TransactionOutput::build_metadata_signature_challenge(
                        TransactionOutputVersion::get_current_version(),
                        &script,
                        &leader_info.output_features,
                        &leader_info.sender_offset_pubkey,
                        &leader_info.metadata_signature_ephemeral_commitment,
                        &leader_info.metadata_signature_ephemeral_pubkey,
                        &leader_info.output_commitment,
                        &Covenant::default(),
                        &leader_info.encrypted_data,
                        MicroMinotari::zero(),
                    );

                    // KNOWN, DELIBERATELY DEFERRED GAP: `sender_offset_key_id` is the `PreMine` branch key
                    // `get_script_offset` issued in step 2, and `sender_offset_nonce_key_id` is a host indexed nonce
                    // reserved back in step 2, so this routes to `GetRawSchnorrSignatureLegacyNonce`.
                    //
                    // A compromised host - or a leader who gets this step re-run against a second step 3 file, or
                    // anyone who can write the session directory, including by copying in a nonce an earlier session
                    // already signed with - can recover this output's sender offset private
                    // key that way, and then subtract it back out of the script offset to recover the script private
                    // key too. It cannot reach `alpha`: a step 2 session file from before sender offsets moved to
                    // `PreMine` names a `OneSidedSenderOffset` key, which the legacy whitelist now refuses - redo
                    // step 2 for such a session. `minotari_ledger_wallet_common::legacy_nonce` sets out the
                    // derivation, the scope - pre-mine only, normal spends use device issued handles - and the TODO
                    // that closes it.
                    let metadata_signature = match key_manager_service.sign_with_nonce_and_challenge(
                        &party_info.sender_offset_key_id,
                        &party_info.sender_offset_nonce_key_id,
                        &challenge,
                    ) {
                        Ok(signature) => signature,
                        Err(e) => {
                            eprintln!("\nError: Metadata signature SignMessage error! {e}\n");
                            error = true;
                            break;
                        },
                    };

                    if script_signature.get_signature() == CompressedSignature::default().get_signature() ||
                        metadata_signature.get_signature() == CompressedSignature::default().get_signature()
                    {
                        eprintln!(
                            "\nError: Script and/or metadata signatures not created (index {})!\n",
                            party_info.output_index
                        );
                        error = true;
                        break;
                    }

                    outputs_for_leader.push(Step4OutputsForLeader {
                        output_index: party_info.output_index,
                        script_signature,
                        metadata_signature,
                        script_offset,
                    });

                    println!(
                        "  Processed {} of {} transactions",
                        i.saturating_add(1),
                        leader_info_indexed.outputs_for_parties.len()
                    );
                }
                if error {
                    break;
                }

                let out_dir = out_dir(&session_id)?;
                let out_file = out_dir.join(get_file_name(
                    SPEND_STEP_4_LEADER,
                    Some(party_info_indexed.alias.clone()),
                ));
                write_json_object_to_file_as_line(&out_file, true, session_info.clone())?;
                write_json_object_to_file_as_line(&out_file, false, PreMineSpendStep4OutputsForLeader {
                    outputs_for_leader,
                    alias: party_info_indexed.alias.clone(),
                })?;

                println!();
                println!("Concluded step 4 'pre-mine-spend-input-output-sigs'");
                println!(
                    "Send '{}' to leader for step 5",
                    get_file_name(SPEND_STEP_4_LEADER, Some(party_info_indexed.alias))
                );
                println!();
            },
            PreMineSpendTx(args) => {
                unban_peer_manager_peers = true;

                // Read session info

                let session_info;
                let mut session_id = args.session_id.clone();
                loop {
                    if session_id.is_empty() {
                        eprintln!("\nError: No session id present\n");
                        session_id = InputPrompt::<String>::new()
                            .with_prompt("Please enter a session id to use")
                            .interact()
                            .unwrap();
                        continue;
                    }
                    match read_verify_session_info::<PreMineSpendStep1SessionInfo>(&session_id) {
                        Ok(v) => session_info = v,
                        Err(_) => {
                            eprintln!("\nError: invalid session id\n");
                            session_id = InputPrompt::<String>::new()
                                .with_prompt("Please enter a session id to use")
                                .interact()
                                .unwrap();
                            continue;
                        },
                    }
                    break;
                }

                // Read other parties info
                let mut party_info = Vec::with_capacity(args.member.len());
                for name in args.member {
                    let file_name = get_file_name(SPEND_STEP_4_LEADER, Some(name.clone()));
                    party_info.push(read_and_verify::<PreMineSpendStep4OutputsForLeader>(
                        &args.session_id,
                        &file_name,
                        &session_info,
                    )?);
                }
                // Read own party info
                let leader_info = read_and_verify::<PreMineSpendStep3OutputsForSelf>(
                    &args.session_id,
                    &get_file_name(SPEND_STEP_3_SELF, None),
                    &session_info,
                )?;

                // Verify index consistency
                let session_info_indexes = session_info
                    .recipient_info
                    .iter()
                    .map(|v| v.output_to_be_spend)
                    .collect::<Vec<_>>();
                let leader_info_indexes = leader_info
                    .outputs_for_self
                    .iter()
                    .map(|v| v.output_index)
                    .collect::<Vec<_>>();
                if session_info_indexes != leader_info_indexes {
                    eprintln!(
                        "\nError: Mismatched output indexes detected! session {session_info_indexes:?} vs. leader \
                         (self) {leader_info_indexes:?}\n"
                    );
                    break;
                }
                let mut error = false;
                for party in &party_info {
                    let party_info_indexes = party
                        .outputs_for_leader
                        .iter()
                        .map(|v| v.output_index)
                        .collect::<Vec<_>>();
                    if session_info_indexes != party_info_indexes {
                        eprintln!(
                            "\nError: Mismatched output indexes from '{}' detected! session {:?} vs. party {:?}\n",
                            party.alias, session_info_indexes, party_info_indexes
                        );
                        error = true;
                        break;
                    }
                }
                if error {
                    break;
                }

                // Flatten and transpose party_info to be indexed by output index
                let party_info_flattened = party_info
                    .iter()
                    .map(|v1| v1.outputs_for_leader.clone())
                    .collect::<Vec<_>>();
                let mut party_info_per_index =
                    Vec::with_capacity(party_info_flattened.first().expect("Already checked").len());
                let number_of_parties = party_info_flattened.len();
                for i in 0..party_info_flattened.first().expect("Already checked").len() {
                    let mut outputs_per_index = Vec::with_capacity(number_of_parties);
                    for outputs in &party_info_flattened {
                        outputs_per_index.push(outputs.get(i).expect("Already checked").clone());
                    }
                    party_info_per_index.push(outputs_per_index);
                }

                // Create finalized spend transactions
                for (i, (indexed_info, leader_self)) in party_info_per_index
                    .iter()
                    .zip(leader_info.outputs_for_self.iter())
                    .enumerate()
                {
                    let mut metadata_signatures = Vec::with_capacity(party_info_per_index.len());
                    let mut script_signatures = Vec::with_capacity(party_info_per_index.len());
                    let mut offset = PrivateKey::default();
                    for party_info in indexed_info {
                        metadata_signatures.push(party_info.metadata_signature.clone());
                        script_signatures.push(party_info.script_signature.clone());
                        offset = &offset + &party_info.script_offset;
                    }

                    if let Err(e) = finalise_aggregate_utxo(
                        transaction_service.clone(),
                        leader_self.tx_id.as_u64(),
                        metadata_signatures,
                        script_signatures,
                        offset,
                    )
                    .await
                    {
                        eprintln!(
                            "\nError: Error completing transaction '{}'! ({})\n",
                            leader_self.tx_id, e
                        );
                        error = true;
                        break;
                    }

                    // Collect all inputs, outputs and kernels that should go into the genesis block
                    println!();
                    println!("  Processed {} of {}", i.saturating_add(1), party_info_per_index.len());
                }
                if error {
                    break;
                }
                println!();
                println!("Concluded step 5 'pre-mine-spend-aggregate-transaction'");
                println!();
            },
            SendOneSidedToStealthAddress(args) => {
                let memo = match MemoField::new_open_from_string(
                    &args.payment_id,
                    detect_tx_metadata(&wallet, &args.destination).await,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!(
                            "SendOneSidedToStealthAddress error! Could not create memo field from payment id string: \
                             {e}"
                        );
                        continue;
                    },
                };
                match send_one_sided_to_stealth_address(
                    transaction_service.clone(),
                    config.fee_per_gram,
                    args.amount,
                    UtxoSelectionCriteria::default(),
                    args.destination,
                    memo,
                )
                .await
                {
                    Ok(tx_id) => {
                        debug!(
                            target: LOG_TARGET,
                            "send-one-sided-to-stealth-address concluded with tx_id {tx_id}"
                        );
                        println!("Transaction completed. ID: {tx_id}");
                        println!("Waiting for broadcast confirmation...");
                        tx_ids.push(tx_id);
                        // Wait for broadcast confirmation
                        let broadcast_timeout = Duration::from_millis(config.grpc_broadcast_confirmation);
                        match timeout(broadcast_timeout, async {
                            loop {
                                if let Ok(Some(tx)) = transaction_service.get_any_transaction(tx_id).await {
                                    match tx.status() {
                                        LegacyTransactionStatus::Broadcast |
                                        LegacyTransactionStatus::MinedUnconfirmed |
                                        LegacyTransactionStatus::MinedConfirmed |
                                        LegacyTransactionStatus::OneSidedUnconfirmed |
                                        LegacyTransactionStatus::OneSidedConfirmed |
                                        LegacyTransactionStatus::MinedConfirmedLocked |
                                        LegacyTransactionStatus::OneSidedConfirmedLocked |
                                        LegacyTransactionStatus::CoinbaseConfirmedLocked |
                                        LegacyTransactionStatus::Imported => {
                                            break Ok(tx.status());
                                        },
                                        LegacyTransactionStatus::Rejected => {
                                            let reason = tx
                                                .cancelled_reason()
                                                .map(|r| format!("{r}"))
                                                .unwrap_or_else(|| "Unknown reason".to_string());
                                            break Err(reason);
                                        },
                                        _ => {
                                            sleep(Duration::from_millis(100)).await;
                                        },
                                    }
                                } else {
                                    sleep(Duration::from_millis(100)).await;
                                }
                            }
                        })
                        .await
                        {
                            Ok(Ok(status)) => {
                                println!(
                                    "Transaction {tx_id} successfully broadcast to the network (status: {status})."
                                );
                            },
                            Ok(Err(reason)) => {
                                eprintln!(
                                    "Transaction {tx_id} was completed but rejected during submission: {reason}. \
                                     Transaction is saved and can be retried."
                                );
                            },
                            Err(_) => {
                                println!(
                                    "Transaction {tx_id} completed but broadcast is still pending. Transaction is \
                                     saved and will be broadcast when possible."
                                );
                            },
                        }
                    },
                    Err(e) => eprintln!("Transaction abandoned: {e}"),
                }
            },
            MakeItRain(args) => {
                let transaction_type = args.transaction_type();
                let memo = match MemoField::new_open_from_string(
                    &args.payment_id,
                    detect_tx_metadata(&wallet, &args.destination).await,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("MakeItRain error! Could not create memo field from payment id string: {e}");
                        continue;
                    },
                };
                if let Err(e) = make_it_rain(
                    transaction_service.clone(),
                    config.fee_per_gram,
                    args.transactions_per_second,
                    args.duration,
                    args.start_amount,
                    args.increase_amount,
                    args.start_time.unwrap_or_else(Utc::now),
                    args.destination,
                    transaction_type,
                    memo,
                )
                .await
                {
                    eprintln!("MakeItRain error! {e}");
                }
            },
            CoinSplit(args) => {
                let memo = match MemoField::new_open_from_string(&args.payment_id, TxType::CoinSplit) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("CoinSplit error! Could not create memo field from payment id string: {e}");
                        continue;
                    },
                };
                match coin_split(
                    args.amount_per_split,
                    args.num_splits,
                    args.fee_per_gram,
                    memo,
                    &mut output_service,
                    &mut transaction_service.clone(),
                )
                .await
                {
                    Ok(tx_id) => {
                        tx_ids.push(tx_id);
                        debug!(target: LOG_TARGET, "coin-split concluded with tx_id {tx_id}");
                        println!("Coin split succeeded");
                    },
                    Err(e) => eprintln!("CoinSplit error! {e}"),
                }
            },
            Whois(args) => {
                let public_key = args.public_key.into();
                let emoji_id = EmojiId::from(&public_key).to_string();

                println!("Public Key: {}", public_key.to_hex());
                println!("Emoji ID  : {emoji_id}");
            },
            ExportUtxos(args) => match output_service.get_unspent_outputs().await {
                Ok(utxos) => {
                    let utxos: Vec<WalletOutput> = utxos.into_iter().map(|v| v.wallet_output).collect();
                    let count = utxos.len();
                    let sum: MicroMinotari = utxos.iter().map(|utxo| utxo.value()).sum();
                    if let Some(file) = args.output_file {
                        if let Err(e) = write_utxos_to_csv_file(&utxos, file) {
                            eprintln!("ExportUtxos error! {e}");
                        }
                    } else {
                        for (i, utxo) in utxos.iter().enumerate() {
                            println!(
                                "{}. Value: {}, Features: {}, Commitment: {}, isMultisig: {}",
                                i.saturating_add(1),
                                utxo.value(),
                                utxo.features(),
                                utxo.commitment().to_hex(),
                                is_multisig_utxo(utxo.script())
                            );
                        }
                    }
                    println!("Total number of UTXOs: {count}");
                    println!("Total value of UTXOs: {sum}");
                },
                Err(e) => eprintln!("ExportUtxos error! {e}"),
            },
            ExportTx(args) => match transaction_service.get_any_transaction(args.tx_id.into()).await {
                Ok(Some(tx)) => {
                    if let Some(file) = args.output_file {
                        if let Err(e) = write_tx_to_csv_file(tx, file) {
                            eprintln!("ExportTx error! {e}");
                        }
                    } else {
                        println!("Tx: {tx:?}");
                    }
                },
                Ok(None) => {
                    eprintln!("ExportTx error!, No tx found ")
                },
                Err(e) => eprintln!("ExportTx error! {e}"),
            },
            ImportTx(args) => {
                match load_tx_from_csv_file(args.input_file) {
                    Ok(txs) => {
                        for tx in txs {
                            match transaction_service.import_transaction(tx).await {
                                Ok(id) => println!("imported tx: {id}"),
                                Err(e) => eprintln!("Could not import tx {e}"),
                            };
                        }
                    },
                    Err(e) => eprintln!("ImportTx error! {e}"),
                };
            },
            ExportSpentUtxos(args) => match output_service.get_spent_outputs().await {
                Ok(utxos) => {
                    let utxos: Vec<WalletOutput> = utxos.into_iter().map(|v| v.wallet_output).collect();
                    let count = utxos.len();
                    let sum: MicroMinotari = utxos.iter().map(|utxo| utxo.value()).sum();
                    if let Some(file) = args.output_file {
                        if let Err(e) = write_utxos_to_csv_file(&utxos, file) {
                            eprintln!("ExportSpentUtxos error! {e}");
                        }
                    } else {
                        for (i, utxo) in utxos.iter().enumerate() {
                            println!(
                                "{}. Value: {}, Features: {}, Commitment: {}",
                                i.saturating_add(1),
                                utxo.value(),
                                utxo.features(),
                                utxo.commitment().to_hex()
                            );
                        }
                    }
                    println!("Total number of UTXOs: {count}");
                    println!("Total value of UTXOs: {sum}");
                },
                Err(e) => eprintln!("ExportSpentUtxos error! {e}"),
            },
            CountUtxos => match output_service.get_unspent_outputs().await {
                Ok(utxos) => {
                    let utxos: Vec<WalletOutput> = utxos.into_iter().map(|v| v.wallet_output).collect();
                    let count = utxos.len();
                    let values: Vec<MicroMinotari> = utxos.iter().map(|utxo| utxo.value()).collect();
                    let sum: MicroMinotari = values.iter().sum();
                    println!("Total number of UTXOs: {count}");
                    println!("Total value of UTXOs : {sum}");
                    if let Some(min) = values.iter().min() {
                        println!("Minimum value UTXO   : {min}");
                    }
                    if count > 0 {
                        let average_val = sum.as_u64().div_euclid(count as u64);
                        let average = Minotari::from(MicroMinotari(average_val));
                        println!("Average value UTXO   : {average}");
                    }
                    if let Some(max) = values.iter().max() {
                        println!("Maximum value UTXO   : {max}");
                    }
                },
                Err(e) => eprintln!("CountUtxos error! {e}"),
            },
            InitShaAtomicSwap(args) => {
                let memo = match MemoField::new_open_from_string(&args.payment_id, TxType::ClaimAtomicSwap) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("CoinSplit error! Could not create memo field from payment id string: {e}");
                        continue;
                    },
                };
                match init_sha_atomic_swap(
                    transaction_service.clone(),
                    config.fee_per_gram,
                    args.amount,
                    UtxoSelectionCriteria::default(),
                    args.destination,
                    memo,
                )
                .await
                {
                    Ok((tx_id, pre_image, output)) => {
                        debug!(target: LOG_TARGET, "minotari HTLC tx_id {tx_id}");
                        let hash: [u8; 32] = Sha256::digest(pre_image.as_bytes()).into();
                        println!("pre_image hex: {}", pre_image.to_hex());
                        println!("pre_image hash: {}", hash.to_hex());
                        println!("Output hash: {}", output.hash().to_hex());
                        tx_ids.push(tx_id);
                    },
                    Err(e) => eprintln!("InitShaAtomicSwap error! {e}"),
                }
            },
            FinaliseShaAtomicSwap(args) => {
                let memo = match MemoField::new_open_from_string(&args.payment_id, TxType::ClaimAtomicSwap) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!(
                            "FinaliseShaAtomicSwap error! Could not create memo field from payment id string: {e}"
                        );
                        continue;
                    },
                };
                match args.output_hash.first().expect("Already checked").clone().try_into() {
                    Ok(hash) => {
                        match finalise_sha_atomic_swap(
                            output_service.clone(),
                            transaction_service.clone(),
                            hash,
                            args.pre_image.into(),
                            config.fee_per_gram.into(),
                            memo,
                        )
                        .await
                        {
                            Ok(tx_id) => {
                                debug!(target: LOG_TARGET, "claiming minotari HTLC tx_id {tx_id}");
                                tx_ids.push(tx_id);
                            },
                            Err(e) => eprintln!("FinaliseShaAtomicSwap error! {e}"),
                        }
                    },
                    Err(e) => eprintln!("FinaliseShaAtomicSwap error! {e}"),
                }
            },
            ClaimShaAtomicSwapRefund(args) => {
                let memo = match MemoField::new_open_from_string(&args.payment_id, TxType::HtlcAtomicSwapRefund) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!(
                            "ClaimShaAtomicSwapRefund error! Could not create memo field from payment id string: {e}"
                        );
                        continue;
                    },
                };
                match args.output_hash.first().expect("Already checked").clone().try_into() {
                    Ok(hash) => {
                        match claim_htlc_refund(
                            output_service.clone(),
                            transaction_service.clone(),
                            hash,
                            config.fee_per_gram.into(),
                            memo,
                        )
                        .await
                        {
                            Ok(tx_id) => {
                                debug!(target: LOG_TARGET, "claiming minotari HTLC tx_id {tx_id}");
                                tx_ids.push(tx_id);
                            },
                            Err(e) => eprintln!("ClaimShaAtomicSwapRefund error! {e}"),
                        }
                    },
                    Err(e) => eprintln!("FinaliseShaAtomicSwap error! {e}"),
                }
            },
            RegisterValidatorNode(args) => {
                let memo = match MemoField::new_open_from_string(&args.payment_id, TxType::ValidatorNodeRegistration) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!(
                            "RegisterValidatorNode error! Could not create memo field from payment id string: {e}"
                        );
                        continue;
                    },
                };
                let tx_id = register_validator_node(
                    args.amount,
                    transaction_service.clone(),
                    args.validator_node_public_key.into(),
                    CompressedSignature::new(
                        args.validator_node_public_nonce.into(),
                        RistrettoSecretKey::from_vec(args.validator_node_signature.first().expect("Already checked"))?,
                    ),
                    args.validator_node_claim_public_key.into(),
                    if args.sidechain_deployment_key.is_empty() {
                        None
                    } else {
                        Some(RistrettoSecretKey::from_canonical_bytes(
                            args.sidechain_deployment_key.first().expect("Already checked"),
                        )?)
                    },
                    args.epoch,
                    UtxoSelectionCriteria::default(),
                    MicroMinotari::from(config.fee_per_gram),
                    memo,
                )
                .await?;
                debug!(target: LOG_TARGET, "Registering VN tx_id {tx_id}");
                tx_ids.push(tx_id);
            },
            CreateTlsCerts(args) => {
                if args.renew_leaf {
                    let config_dir = config.config_dir.clone();
                    let sans = renew_leaf(config_dir, "wallet_ca.pem", "wallet_ca.key", args.sans)?;
                    println!("Leaf certificate renewed with SANs: {}", sans.join(", "));
                    println!("Restart the wallet to use the new certificate.");
                    continue;
                }
                const WALLET_TLS_FILES: [&str; 4] = ["wallet_ca.pem", "wallet_ca.key", "server.pem", "server.key"];
                check_target_files_do_not_exist(&config.config_dir, &WALLET_TLS_FILES)?;
                let sans = if args.sans.is_empty() {
                    default_sans()
                } else {
                    args.sans
                };
                match generate_self_signed_certs(sans) {
                    Ok((cacert, ca_key, cert, private_key)) => {
                        print_warning();

                        write_tls_bundle_to_disk(
                            &config.config_dir,
                            "wallet_ca.pem",
                            &cacert,
                            "wallet_ca.key",
                            &ca_key,
                            "server.pem",
                            &cert,
                            "server.key",
                            &private_key,
                        )?;

                        println!();
                        println!("Certificates generated successfully.");
                        println!(
                            "To continue configuration copy the `wallet_ca.pem` to the client service's \
                             `application/config/` directory. Restart the wallet with the configuration \
                             grpc_tls_enabled=true"
                        );
                        println!();
                    },
                    Err(err) => return Err(err.into()),
                }
            },
            Sync(args) => {
                let mut utxo_scanner = wallet.utxo_scanner_service.clone();
                let mut receiver = utxo_scanner.get_event_receiver();

                loop {
                    match receiver.recv().await {
                        Ok(event) => match event {
                            UtxoScannerEvent::ScanningRoundFailed {
                                num_retries,
                                retry_limit,
                                error,
                            } => {
                                println!("Scanning round failed. Retries: {num_retries}/{retry_limit}. Error: {error}");
                            },
                            UtxoScannerEvent::Progress {
                                current_height,
                                tip_height,
                                latency,
                                ..
                            } => {
                                println!(
                                    "Progress: {}/{} (Latency: {}ms)",
                                    current_height,
                                    tip_height,
                                    latency.as_millis()
                                );
                                if current_height >= args.sync_to_height && args.sync_to_height > 0 {
                                    break;
                                }
                            },
                            UtxoScannerEvent::Completed {
                                final_height,
                                time_taken,
                                ..
                            } => {
                                println!(
                                    "Completed! Height: {},  Time taken: {}",
                                    final_height,
                                    time_taken.as_secs()
                                );

                                break;
                            },
                        },
                        Err(e) => {
                            eprintln!("Sync error! {e}");
                            break;
                        },
                    }
                }
                println!("Starting validation process");
                let mut oms = wallet.output_manager_service.clone();
                oms.validate_txos().await?;
                let mut event = oms.get_event_stream();
                loop {
                    match event.recv().await {
                        Ok(event) => match *event {
                            OutputManagerEvent::TxoValidationSuccess(_) => {
                                println!("Validation succeeded");
                                break;
                            },
                            OutputManagerEvent::TxoValidationAlreadyBusy(_) => {
                                println!("Validation already busy");
                            },
                            _ => {
                                println!("Validation failed");
                                break;
                            },
                        },
                        Err(e) => {
                            eprintln!("Sync error! {e}");
                            break;
                        },
                    }
                }
                println!("balance as of scanning height");
                match output_service.clone().get_balance().await {
                    Ok(balance) => {
                        println!("{balance}");
                    },
                    Err(e) => eprintln!("GetBalance error! {e}"),
                }
            },
            ExportViewKeyAndSpendKey(args) => {
                let view_key = wallet.key_manager_service.get_view_key();
                let spend_key = wallet.key_manager_service.get_spend_key();
                let view_key_hex = view_key.pub_key.to_hex();
                let private_view_key_hex = wallet.key_manager_service.get_private_view_key().to_hex();
                let spend_key_hex = spend_key.pub_key.to_hex();
                let output_file = args.output_file;
                let birthday = wallet.db.get_wallet_birthday()?;
                #[derive(Serialize)]
                struct ViewKeyFile {
                    view_key: String,
                    public_view_key: String,
                    spend_key: String,
                    birthday: u16,
                }
                let view_key_file = ViewKeyFile {
                    view_key: private_view_key_hex.clone(),
                    public_view_key: view_key_hex.clone(),
                    spend_key: spend_key_hex.clone(),
                    birthday,
                };
                let view_key_file_json =
                    serde_json::to_string(&view_key_file).map_err(|e| CommandError::JsonFile(e.to_string()))?;
                if let Some(file) = output_file {
                    let file = File::create(file).map_err(|e| CommandError::JsonFile(e.to_string()))?;
                    let mut file = LineWriter::new(file);
                    writeln!(file, "{view_key_file_json}").map_err(|e| CommandError::JsonFile(e.to_string()))?;
                } else {
                    println!("View key: {private_view_key_hex}");
                    println!("Spend key: {spend_key_hex}");
                    println!("Birthday: {birthday}");
                }
            },
            ImportPaperWallet(args) => {
                // The temporary wallet holds the recovered master seed, so it gets a randomly named directory that is
                // removed again on every exit path. Creation fails rather than reusing an existing directory, so a
                // leftover from an earlier crash is never adopted, however unlikely a name collision is.
                let temp_path = config
                    .db_file
                    .parent()
                    .ok_or(CommandError::General("No parent".to_string()))?
                    .join(format!("temp-{}", random_alphanumeric(8)));
                println!("saving temp wallet in: {temp_path:?}");
                let temp_wallet_dir = TempWalletDir::create(temp_path.clone())?;
                // Owns the temporary wallet's services. It is triggered on every exit path below, and before the
                // directory is removed we wait, bounded by TEMP_WALLET_SHUTDOWN_TIMEOUT, for the tasks holding one of
                // its shutdown signals to exit. The drain only sees tasks that hold a signal, and a removal after a
                // timeout may still race an open database handle (on Windows the removal then fails and the error is
                // reported).
                let shutdown = Shutdown::new();
                let result: Result<(), CommandError> = async {
                    let passphrase = if args.passphrase.is_empty() {
                        None
                    } else {
                        Some(SafePassword::from(args.passphrase))
                    };
                    let seed = match (!args.seed_words.is_empty(), !args.cipher_seed.is_empty()) {
                        (true, false) => {
                            let seed_words = SeedWords::from_str(args.seed_words.as_str())
                                .map_err(|e| CommandError::General(e.to_string()))?;

                            get_seed_from_seed_words(&seed_words, passphrase)
                                .map_err(|e| CommandError::General(e.to_string()))?
                        },
                        (false, true) => {
                            let bytes = Vec::<u8>::from_monero_base58(args.cipher_seed.as_str())
                                .map_err(|e| CommandError::General(e.to_string()))?;
                            CipherSeed::from_enciphered_bytes(&bytes, passphrase)
                                .map_err(|e| CommandError::General(e.to_string()))?
                        },
                        (_, _) => {
                            return Err(CommandError::General(
                                "Either seed words or cipher seed must be provided".to_string(),
                            ));
                        },
                    };

                    let wallet_type = LegacyWalletType::DerivedKeys;
                    // The temporary wallet database is deleted again when this command finishes, so its password
                    // is never needed a second time; a random single-use one keeps the seed it holds unreadable
                    // if the database does survive (e.g. the process is killed before the guard can run).
                    let password = SafePassword::from(random_alphanumeric(32));
                    let shutdown_signal = shutdown.to_signal();
                    let mut new_config = config.clone();
                    // Directly set paths to temp_path. We cannot use set_base_path here because
                    // config paths may already be absolute (set during wallet initialization), and
                    // set_base_path only modifies relative paths.
                    new_config.data_dir = temp_path.clone();
                    new_config.config_dir = temp_path.join("config");
                    new_config.db_file = temp_path.join("console_wallet.db");

                    let peer_config = PeerSeedsConfig::default();
                    let new_wallet = init_wallet(
                        &new_config,
                        AutoUpdateConfig::default(),
                        peer_config,
                        password,
                        None,
                        Some(seed),
                        shutdown_signal,
                        true,
                        Some(wallet_type),
                    )
                    .await
                    .map_err(|e| CommandError::General(e.to_string()))?;
                    // config

                    wallet_recovery(&new_wallet, new_config.recovery_retry_limit)
                        .await
                        .map_err(|e| CommandError::General(e.to_string()))?;
                    print!("Wallet recovery completed");
                    let mut oms = new_wallet.output_manager_service.clone();
                    oms.validate_txos().await?;
                    let mut event = oms.get_event_stream();
                    loop {
                        match event.recv().await {
                            Ok(event) => match *event {
                                OutputManagerEvent::TxoValidationSuccess(_) => {
                                    println!("Validation succeeded");
                                    break;
                                },
                                OutputManagerEvent::TxoValidationAlreadyBusy(_) => {
                                    println!("Validation already busy");
                                },
                                _ => {
                                    println!("Validation failed");
                                    break;
                                },
                            },
                            Err(e) => {
                                eprintln!("Sync error! {e}");
                                break;
                            },
                        }
                    }
                    println!("balance as of scanning height");
                    match oms.clone().get_balance().await {
                        Ok(balance) => {
                            println!("{balance}");
                        },
                        Err(e) => eprintln!("GetBalance error! {e}"),
                    }
                    let mut tms = new_wallet.transaction_service.clone();
                    match tms
                        .scrape_wallet(
                            wallet
                                .get_wallet_one_sided_address()
                                .map_err(|e| CommandError::General(e.to_string()))?,
                            MicroMinotari::from(config.fee_per_gram),
                        )
                        .await
                    {
                        Ok(tx_ids) => {
                            debug!(target: LOG_TARGET, "scrape-wallet concluded with tx_ids {:?}", tx_ids);
                            if tx_ids.is_empty() {
                                println!("Done! No spendable outputs found to scrape.");
                            } else {
                                let duration = config.command_send_wait_timeout;
                                match timeout(duration, monitor_transactions(tms.clone(), tx_ids, wait_stage)).await {
                                    Ok(txs) => {
                                        debug!(
                                            target: LOG_TARGET,
                                            "monitor_transactions done to stage {wait_stage:?} with tx_ids: {txs:?}"
                                        );
                                        println!("Done! All transactions monitored to {wait_stage:?} stage.");
                                    },
                                    Err(_e) => {
                                        println!(
                                            "The configured timeout ({duration:#?}) was reached before all \
                                             transactions reached the {wait_stage:?} stage. See the logs for more \
                                             info."
                                        );
                                    },
                                }
                            }
                        },
                        Err(TransactionServiceError::PartialScrapeFailure { sent_tx_ids, error }) => {
                            eprintln!(
                                "Warning: wallet scrape failed after broadcasting {} batch(es) ({sent_tx_ids:?}): {error}",
                                sent_tx_ids.len()
                            );
                            let duration = config.command_send_wait_timeout;
                            match timeout(duration, monitor_transactions(tms.clone(), sent_tx_ids, wait_stage)).await {
                                Ok(txs) => {
                                    debug!(
                                        target: LOG_TARGET,
                                        "monitor_transactions done for partial scrape to stage {wait_stage:?} with tx_ids: {txs:?}"
                                    );
                                    println!(
                                        "Partial scrape: {} broadcast transaction(s) monitored to {wait_stage:?} \
                                         stage, but remaining outputs were not scraped ({error}).",
                                        txs.len()
                                    );
                                },
                                Err(_e) => {
                                    println!(
                                        "The configured timeout ({duration:#?}) was reached before the broadcast \
                                         transactions reached the {wait_stage:?} stage, and remaining outputs were \
                                         not scraped ({error}). See the logs for more info."
                                    );
                                },
                            }
                        },
                        Err(e) => eprintln!("SendMinotari error! {}", CommandError::TransactionServiceError(e)),
                    }
                    Ok(())
                }
                .await;
                // The temporary wallet is out of scope; stop its services and wait (bounded) for them to exit.
                shutdown.trigger();
                if timeout(TEMP_WALLET_SHUTDOWN_TIMEOUT, shutdown.wait_for_listeners())
                    .await
                    .is_err()
                {
                    warn!(
                        target: LOG_TARGET,
                        "Timed out after {TEMP_WALLET_SHUTDOWN_TIMEOUT:.0?} waiting for the temporary wallet to shut \
                         down; removing it anyway"
                    );
                }
                // Remove explicitly rather than on drop, so that a failure to delete the seed-bearing database fails
                // the command instead of being logged and ignored. A command error takes precedence, but `remove`
                // consumed the drop guard, so a removal failure must be surfaced here even when the command failed.
                let removed = temp_wallet_dir.remove();
                if let (Err(_), Err(remove_error)) = (&result, &removed) {
                    error!(target: LOG_TARGET, "{remove_error}");
                    eprintln!("{remove_error}");
                }
                result?;
                removed?;
            },

            ShowPayRef(args) => {
                // Show transaction details first
                match transaction_service
                    .get_any_transaction(args.transaction_id.into())
                    .await
                {
                    Ok(Some(tx)) => {
                        println!("Transaction ID: {}", args.transaction_id);
                        let _status = match &tx {
                            WalletTransaction::Completed(completed_tx) => {
                                println!("Transaction status: Completed");
                                println!("Amount: {}", completed_tx.amount);
                                println!("Fee: {}", completed_tx.fee);
                                println!("Direction: {:?}", completed_tx.direction);
                                if let Some(height) = completed_tx.mined_height {
                                    println!("Mined at height: {height}");
                                }
                                if let Some(timestamp) = completed_tx.mined_timestamp {
                                    println!("Mined timestamp: {timestamp}");
                                }
                                if completed_tx.mined_in_block.is_some() {
                                    println!("\nReceived PayRefs for this transaction:");
                                    for (i, pay_ref) in completed_tx.calculate_received_payment_references().iter().enumerate() {
                                        println!("{}. PayRef: {}", i.saturating_add(1), pay_ref);
                                    }
                                    println!("\nSent PayRefs for this transaction:");
                                    for (i, pay_ref) in completed_tx.calculate_sent_payment_references().iter().enumerate() {
                                        println!("{}. PayRef: {}", i.saturating_add(1), pay_ref);
                                    }
                                    println!("\nChange PayRefs for this transaction:");
                                    for (i, pay_ref) in completed_tx.calculate_change_payment_references().iter().enumerate() {
                                        println!("{}. PayRef: {}", i.saturating_add(1), pay_ref);
                                    }
                                } else {
                                    println!("Payrefs: Transaction not mined yet.");
                                }
                                "Completed"
                            },
                            minotari_wallet::transaction_service::storage::models::WalletTransaction::PendingInbound(_) => {
                                println!("Transaction status: PendingInbound");
                                "PendingInbound"
                            },
                            minotari_wallet::transaction_service::storage::models::WalletTransaction::PendingOutbound(_) => {
                                println!("Transaction status: PendingOutbound");
                                "PendingOutbound"
                            },
                        };
                    },
                    Ok(None) => {
                        println!("Transaction ID {} not found", args.transaction_id);
                    },
                    Err(e) => eprintln!("ShowPayRef error! {e}"),
                }
            },
            FindPayRef(args) => match FixedHash::from_hex(&args.payment_reference_hex) {
                Ok(payref) => match transaction_service.get_payment_by_reference(payref).await {
                    Ok(Some(payment_details)) => {
                        println!("Found PayRef: {}", args.payment_reference_hex);
                        println!("Transaction ID: {}", payment_details.tx_id);
                        println!("Amount: {}", payment_details.amount);
                        println!("Direction: {:?}", payment_details.direction);
                        println!("Block height: {}", payment_details.block_height);
                        println!("Confirmations: {}", payment_details.confirmations);
                        if let Some(timestamp) = payment_details.timestamp {
                            println!("Timestamp: {timestamp}");
                        }
                        if let Some(payment_id) = &payment_details.payment_id {
                            println!("Payment ID: {}", escape_bytes_for_terminal(payment_id));
                        }
                    },
                    Ok(None) => {
                        println!("No payment found for PayRef: {}", args.payment_reference_hex);
                    },
                    Err(e) => eprintln!("FindPayRef error! {e}"),
                },
                Err(e) => {
                    eprintln!("FindPayRef error! Invalid PayRef format: {e}");
                },
            },
            ListTx => {
                debug!(target: LOG_TARGET, "payref_debug: List all transactions command starting execution");
                match transaction_service
                    .get_completed_transactions(None, None, None, 0)
                    .await
                {
                    Ok(txs) => {
                        debug!(target: LOG_TARGET, "ListTxs command got {} transactions", txs.len());
                        if txs.is_empty() {
                            println!("No transactions.");
                            continue;
                        }
                        println!("Found {} transaction(s)", txs.len());
                        println!("{}", "=".repeat(80));

                        for (i, tx) in txs.iter().enumerate() {
                            println!("{}. Transaction ID: {}", i.saturating_add(1), tx.tx_id);
                            println!("   Amount: {}", tx.amount);
                            println!("   Direction: {:?}", tx.direction);
                            println!("   Status: {:?}", tx.status);
                            if let Some(height) = tx.mined_height {
                                println!("   Mined at height: {height}");
                            }
                            if let Some(timestamp) = tx.mined_timestamp {
                                println!("   Mined timestamp: {timestamp}");
                            }
                            if tx.mined_in_block.is_some() {
                                println!("\nReceived PayRefs for this transaction:");
                                for (i, pay_ref) in tx.calculate_received_payment_references().iter().enumerate() {
                                    println!("{}. PayRef: {}", i.saturating_add(1), pay_ref);
                                }
                                println!("\nSent PayRefs for this transaction:");
                                for (i, pay_ref) in tx.calculate_sent_payment_references().iter().enumerate() {
                                    println!("{}. PayRef: {}", i.saturating_add(1), pay_ref);
                                }
                                println!("\nChange PayRefs for this transaction:");
                                for (i, pay_ref) in tx.calculate_change_payment_references().iter().enumerate() {
                                    println!("{}. PayRef: {}", i.saturating_add(1), pay_ref);
                                }
                            } else {
                                println!("Payrefs: Transaction not mined yet.");
                            }
                            println!();
                        }
                    },
                    Err(e) => eprintln!("ListTxs error! {e}"),
                }
            },

            GetMultisigUtxoData(args) => {
                let mut transaction_service = wallet.transaction_service.clone();

                let output = transaction_service.get_multisig_utxo_data(args.utxo_commitment).await?;

                if let Some(file) = args.output_file {
                    if let Some(parent) = file.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| CommandError::JsonFile(format!("Failed to create directory: {}", e)))?;
                    }

                    let signature_json = serde_json::to_string(&output).map_err(|e| {
                        println!("Failed to convert signature to JSON: {}", e);
                        CommandError::General(format!("Failed to convert signature to JSON: {}", e))
                    })?;

                    fs::write(&file, signature_json)
                        .map_err(|err| CommandError::FileWriteError { file_path: file, err })?;
                }
            },

            SendMultisigUtxo(args) => {
                let mut transaction_service = wallet.transaction_service.clone();
                let mut schnorr_signatures = Vec::new();

                for signature in &args.schnorr_signatures {
                    let sig = <CompressedCheckSigSchnorrSignature as tari_utilities::message_format::MessageFormat>::from_binary(signature)
                        .map_err(|e| CommandError::General(format!("Failed to parse Schnorr signature: {}", e)))?;

                    schnorr_signatures.push(sig);
                }

                let tx_id = transaction_service
                    .send_multisig_utxo(args.utxo_commitment, args.recipient_address, schnorr_signatures)
                    .await?;

                tx_ids.push(tx_id);
                debug!(target: LOG_TARGET, "Utxo was sent with tx_id {}", tx_id);
            },

            CreateMultisigUtxo(args) => {
                if args.party_number as usize > args.public_keys.len() {
                    return Err(CommandError::General(
                        "party_number must be less than or equal to the number of public keys".to_string(),
                    ));
                }

                let public_keys = args
                    .public_keys
                    .iter()
                    .map(|pk| CompressedPublicKey::from(pk.clone()))
                    .collect::<Vec<_>>();

                let result = transaction_service
                    .create_multisig_utxo(args.amount, args.party_number, public_keys, args.recipient_address)
                    .await;

                match result {
                    Ok(tx_id) => {
                        tx_ids.push(tx_id);
                        debug!(target: LOG_TARGET, "Utxo changed to multisig with tx_id {}", tx_id);
                    },
                    Err(e) => {
                        eprintln!("Error creating multisig UTXO: {}", e);
                    },
                }
            },
            PrepareOneSidedTransactionForSigning(args) => {
                let memo = match MemoField::new_open_from_string(
                    &args.payment_id,
                    detect_tx_metadata(&wallet, &args.destination).await,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!(
                            "PrepareOneSidedTransactionForSigning error! Could not create memo field from payment id \
                             string: {e}"
                        );
                        continue;
                    },
                };

                let mut wallet_transaction_service = transaction_service.clone();
                let result = wallet_transaction_service
                    .prepare_one_sided_transaction_for_signing(
                        args.destination,
                        args.amount,
                        UtxoSelectionCriteria::default(),
                        OutputFeatures::default(),
                        MicroMinotari::from(config.fee_per_gram),
                        memo,
                        payload_lifetime(args.payload_expiry_hours),
                    )
                    .await
                    .map_err(CommandError::TransactionServiceError);
                match result {
                    Ok(data) => {
                        let json_data = data
                            .to_json()
                            .map_err(|e| CommandError::SerializationError(e.to_string()))?;
                        fs::write(&args.output_file, json_data).map_err(|err| CommandError::FileWriteError {
                            file_path: args.output_file,
                            err,
                        })?;
                    },
                    Err(e) => eprintln!("PrepareOneSidedTransactionForSigning error! {e}"),
                }
            },
            PrepareDepositMultisigTransaction(args) => {
                let mut wallet_transaction_service = transaction_service.clone();

                let recipient = TariAddress::from_bytes(args.recipient_address.to_vec().as_slice())
                    .map_err(|e| CommandError::InvalidArgument(format!("Invalid recipient address: {e}")))?;

                let public_keys = args
                    .public_keys
                    .into_iter()
                    .map(|pk_bytes| {
                        CompressedPublicKey::from_canonical_bytes(pk_bytes.0.as_bytes())
                            .map_err(|e| CommandError::InvalidArgument(format!("Invalid public key: {e}")))
                    })
                    .collect::<Result<Vec<_>, CommandError>>()?;

                let result = wallet_transaction_service
                    .prepare_deposit_multisig_transaction(
                        args.amount,
                        args.party_number,
                        public_keys,
                        recipient,
                        payload_lifetime(args.payload_expiry_hours),
                    )
                    .await?;

                println!("Prepared deposit multisig transaction: {:?}", result);
            },

            PrepareWithdrawMultisigTransaction(args) => {
                let mut wallet_transaction_service = transaction_service.clone();

                let recipient = TariAddress::from_bytes(args.recipient_address.to_vec().as_slice())
                    .map_err(|e| CommandError::InvalidArgument(format!("Invalid recipient address: {e}")))?;
                let mut schnorr_signatures = Vec::new();
                for signature in &args.schnorr_signatures {
                    let sig = <CompressedCheckSigSchnorrSignature as tari_utilities::message_format::MessageFormat>::from_binary(signature)
                        .map_err(|e| CommandError::General(format!("Failed to parse Schnorr signature: {}", e)))?;

                    schnorr_signatures.push(sig);
                }

                if schnorr_signatures.is_empty() {
                    return Err(CommandError::InvalidArgument("signatures cannot be empty".to_string()));
                }

                let commitment = CompressedCommitment::from_hex(&args.utxo_commitment)
                    .map_err(|e| CommandError::InvalidArgument(format!("Invalid UTXO commitment: {e}")))?;

                let result = wallet_transaction_service
                    .prepare_withdraw_multisig_transaction(
                        commitment,
                        schnorr_signatures,
                        recipient,
                        payload_lifetime(args.payload_expiry_hours),
                    )
                    .await?;

                println!("Prepared withdraw multisig transaction: {:?}", result);
            },

            SignOneSidedTransaction(args) => {
                let data = read_payload_file(&args.input_file)?;
                let request = PrepareOneSidedTransactionForSigningResult::from_json(&data)?;
                let tx_id = request.tx_id;
                let mode = offline_confirmation_mode(non_interactive_mode);
                // A payload this wallet would refuse is never shown for approval
                let review = verify_offline_payload(&key_manager_service, &payload_key_policy, &request)
                    .map_err(|e| CommandError::General(e.to_string()))
                    .and_then(|()| {
                        review_offline_payload(
                            PayloadSummary::from_one_sided(request),
                            mode,
                            &mut offline_summary_output(mode),
                            &mut io::stdin().lock(),
                        )
                    });
                let confirmed = match review {
                    Ok(confirmed) => confirmed,
                    Err(e) => {
                        eprintln!("SignOneSidedTransaction not signed: {e}");
                        continue;
                    },
                };
                info!(target: LOG_TARGET, "Offline payload {tx_id} confirmed ({mode:?})");

                let mut wallet_transaction_service = transaction_service.clone();
                let result = wallet_transaction_service
                    .sign_one_sided_transaction(confirmed)
                    .await
                    .map_err(CommandError::TransactionServiceError);
                match result {
                    Ok(data) => {
                        let json_data = data
                            .to_json()
                            .map_err(|e| CommandError::SerializationError(e.to_string()))?;
                        fs::write(&args.output_file, json_data).map_err(|err| CommandError::FileWriteError {
                            file_path: args.output_file,
                            err,
                        })?;
                    },
                    Err(e) => eprintln!("SignOneSidedTransaction error! {e}"),
                }
            },

            SignOneSidedDepositMultisigTransaction(args) => {
                let data = read_payload_file(&args.input_file)?;
                let request = PrepareDepositMultisigTransactionResult::from_json(&data)?;
                let tx_id = request.tx_id;
                let mode = offline_confirmation_mode(non_interactive_mode);
                // A payload this wallet would refuse is never shown for approval
                let review = verify_offline_payload(&key_manager_service, &payload_key_policy, &request)
                    .and_then(|()| PayloadSummary::from_multisig(request))
                    .map_err(|e| CommandError::General(e.to_string()))
                    .and_then(|summary| {
                        review_offline_payload(
                            summary,
                            mode,
                            &mut offline_summary_output(mode),
                            &mut io::stdin().lock(),
                        )
                    });
                let confirmed = match review {
                    Ok(confirmed) => confirmed,
                    Err(e) => {
                        eprintln!("SignOneSidedDepositMultisigTransaction not signed: {e}");
                        continue;
                    },
                };
                info!(target: LOG_TARGET, "Offline payload {tx_id} confirmed ({mode:?})");

                let mut wallet_transaction_service = transaction_service.clone();
                let result = wallet_transaction_service
                    .sign_one_sided_deposit_multisig_transaction(confirmed)
                    .await
                    .map_err(CommandError::TransactionServiceError);
                match result {
                    Ok(data) => {
                        let json_data = data
                            .to_json()
                            .map_err(|e| CommandError::SerializationError(e.to_string()))?;
                        fs::write(&args.output_file, json_data).map_err(|err| CommandError::FileWriteError {
                            file_path: args.output_file,
                            err,
                        })?;
                    },
                    Err(e) => eprintln!("SignOneSidedDepositMultisigTransaction error! {e}"),
                }
            },

            SignOneSidedWithdrawMultisigTransaction(args) => {
                let data = read_payload_file(&args.input_file)?;
                let request = PrepareWithdrawMultisigTransactionResult::from_json(&data)?;
                let tx_id = request.tx_id;
                let mode = offline_confirmation_mode(non_interactive_mode);
                // A payload this wallet would refuse is never shown for approval
                let review = verify_offline_payload(&key_manager_service, &payload_key_policy, &request)
                    .map_err(|e| CommandError::General(e.to_string()))
                    .and_then(|()| {
                        review_offline_payload(
                            PayloadSummary::from_withdraw_multisig(request),
                            mode,
                            &mut offline_summary_output(mode),
                            &mut io::stdin().lock(),
                        )
                    });
                let confirmed = match review {
                    Ok(confirmed) => confirmed,
                    Err(e) => {
                        eprintln!("SignOneSidedWithdrawMultisigTransaction not signed: {e}");
                        continue;
                    },
                };
                info!(target: LOG_TARGET, "Offline payload {tx_id} confirmed ({mode:?})");

                let mut wallet_transaction_service = transaction_service.clone();
                let result = wallet_transaction_service
                    .sign_one_sided_withdraw_multisig_transaction(confirmed)
                    .await
                    .map_err(CommandError::TransactionServiceError);
                match result {
                    Ok(data) => {
                        let json_data = data
                            .to_json()
                            .map_err(|e| CommandError::SerializationError(e.to_string()))?;
                        fs::write(&args.output_file, json_data).map_err(|err| CommandError::FileWriteError {
                            file_path: args.output_file,
                            err,
                        })?;
                    },
                    Err(e) => eprintln!("SignOneSidedWithdrawMultisigTransaction error! {e}"),
                }
            },
            ImportPayloadKey(args) => {
                let (private_key, public_key) = read_payload_key(&args)?;
                wallet.import_payload_auth_key(args.index, private_key)?;
                println!(
                    "Payload key #{} imported (public key {public_key}). Check it matches the public key the signer \
                     printed at export.",
                    args.index
                );
                if let Some(path) = &args.file {
                    println!("Delete {} now: it holds the payload private key.", path.display());
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o077 != 0) {
                            println!(
                                "WARNING: {} can be read by other users of this machine.",
                                path.display()
                            );
                        }
                    }
                    #[cfg(not(unix))]
                    println!(
                        "WARNING: file permissions are not restricted on this platform; keep the file in a private \
                         location until it is deleted."
                    );
                }
            },
            ClearPayloadKey => {
                if wallet.clear_payload_auth_key()? {
                    println!("Payload key removed; payloads will be signed with the view key.");
                } else {
                    println!("No payload key was imported.");
                }
            },
            BroadcastSignedOneSidedTransaction(args) => {
                let data = read_payload_file(&args.input_file)?;
                let request = SignedOneSidedTransactionResult::from_json(&data)?;

                let mut wallet_transaction_service = transaction_service.clone();
                let result = wallet_transaction_service
                    .broadcast_signed_one_sided_transaction(request)
                    .await
                    .map_err(CommandError::TransactionServiceError);
                match result {
                    Ok(mut ids) => {
                        debug!(
                            target: LOG_TARGET,
                            "broadcast-signed-one-sided-transaction concluded with tx_id {:?}", ids
                        );
                        println!("Transaction ID: {:?}", ids);
                        tx_ids.append(&mut ids);
                    },
                    Err(e) => eprintln!("BroadcastSignedOneSidedTransaction error! {e}"),
                }
            },
            SignMessage(args) => {
                let commitment_bytes = parse_message_32(&args.message)?;
                let sender_offset = args.sender_offset_key.as_ref().map(|pk| &pk.0);

                let signature = key_manager_service.sign_message_with_spend_key(&commitment_bytes, sender_offset)?;

                output_signature(&signature, args.output_file)?;
            },

            SignScriptMessage(args) => {
                let commitment_bytes = parse_message_32(&args.message)?;

                let sender_offset = args.sender_offset_key.as_ref().map(|pk| &pk.0);
                let signing_key = co_signer_script_public_key(&key_manager_service, sender_offset)
                    .map_err(|e| CommandError::General(e.to_string()))?;
                let checked_commitment = match &args.output_hash {
                    Some(hash) => {
                        let output = fetch_unspent_output(&wallet, hash).await?;
                        check_co_signed_output(
                            &output,
                            hash,
                            args.utxo_commitment.as_ref(),
                            &commitment_bytes,
                            &signing_key,
                        )?;
                        Some(output.commitment)
                    },
                    None => None,
                };
                let mode = offline_confirmation_mode(non_interactive_mode);
                confirm_script_message_signing(
                    mode,
                    &mut offline_summary_output(mode),
                    &mut io::stdin().lock(),
                    args.output_hash.as_ref(),
                    checked_commitment.as_ref().or(args.utxo_commitment.as_ref()),
                    &commitment_bytes,
                    sender_offset,
                    &signing_key,
                )?;
                let signature =
                    key_manager_service.sign_script_message_with_spend_key_trusted(&commitment_bytes, sender_offset)?;
                info!(target: SIGNING_LOG_TARGET, "Multisig script message {} signed", commitment_bytes.to_hex());

                output_signature(&signature, args.output_file)?;
            },
            RescanWallet(args) => {
                if args.from_height == 0 {
                    wallet
                        .db
                        .clear_scanned_blocks()
                        .map_err(|e| CommandError::General(format!("{e}")))?;
                } else {
                    wallet
                        .db
                        .clear_scanned_blocks_from_and_higher(args.from_height)
                        .map_err(|e| CommandError::General(format!("{e}")))?;
                }
            },
            ExportAudit(args) => {
                match transaction_service
                    .get_completed_transactions(None, None, None, 0)
                    .await
                {
                    Ok(txs) => {
                        let filtered: Vec<_> = txs
                            .into_iter()
                            .filter(|tx| {
                                let ts = tx.mined_timestamp.unwrap_or(tx.timestamp);
                                if let Some(start) = args.start_date &&
                                    ts < start
                                {
                                    return false;
                                }
                                if let Some(end) = args.end_date &&
                                    ts > end
                                {
                                    return false;
                                }
                                true
                            })
                            .collect();
                        println!("Exporting {} transaction(s) to audit CSV...", filtered.len());
                        match write_audit_to_csv_file(filtered, args.output_file, args.conversion_rate, &args.currency)
                        {
                            Ok(()) => println!("Audit export complete."),
                            Err(e) => eprintln!("ExportAudit error! {e}"),
                        }
                    },
                    Err(e) => eprintln!("ExportAudit error! {e}"),
                }
            },
            DebugTransaction(args) => match transaction_service.get_completed_transaction(args.tx_id.into()).await {
                Ok(completed_tx) => {
                    println!("--- Completed Transaction ---");
                    println!("{:#?}", completed_tx);

                    match output_service.fetch_outputs_by_tx_id(args.tx_id.into()).await {
                        Ok(db_outputs) => {
                            let (input_outputs, received_outputs): (Vec<_>, Vec<_>) = db_outputs
                                .into_iter()
                                .partition(|o| o.spent_in_tx_id == Some(args.tx_id.into()));

                            println!(
                                "\n--- Inputs ({} DbWalletOutputs spent in this tx) ---",
                                input_outputs.len()
                            );
                            for (i, output) in input_outputs.iter().enumerate() {
                                println!("\nInput #{}", i.saturating_add(1));
                                println!("{:#?}", output);
                            }

                            println!(
                                "\n--- Outputs ({} DbWalletOutputs received in this tx) ---",
                                received_outputs.len()
                            );
                            for (i, output) in received_outputs.iter().enumerate() {
                                println!("\nOutput #{}", i.saturating_add(1));
                                println!("{:#?}", output);
                            }
                        },
                        Err(e) => eprintln!("DebugTransaction error fetching outputs: {e}"),
                    }
                },
                Err(e) => eprintln!("DebugTransaction error! Could not find completed transaction: {e}"),
            },
            ValidateTransaction(args) => {
                let tx_id: TxId = args.tx_id.into();
                match transaction_service.get_completed_transaction(tx_id).await {
                    Ok(completed_tx) => {
                        let has_signature = completed_tx.transaction_signature != CompressedSignature::default();
                        let num_confirmations_required = config.transaction_service_config.num_confirmations_required;
                        println!("--- Validate Transaction {} ---", tx_id);
                        println!("Current status: {}", completed_tx.status);
                        println!("Lock height: {}", completed_tx.lock_height);
                        if has_signature {
                            println!("Transaction has a signature, validating via base node query...");
                            let client = wallet.wallet_connectivity.obtain_base_node_wallet_rpc_client().await;
                            match client.get_tip_info().await {
                                Ok(tip_info) => {
                                    let tip = tip_info.metadata.map(|m| m.best_block_height()).unwrap_or(0);
                                    println!("Current chain tip height: {}", tip);
                                    let sig = &completed_tx.transaction_signature;
                                    match client
                                        .transaction_query(
                                            sig.get_compressed_public_nonce().as_bytes().to_vec(),
                                            sig.get_signature().as_bytes().to_vec(),
                                        )
                                        .await
                                    {
                                        Ok(response) => {
                                            if response.location == TxLocation::Mined {
                                                if let Some(mined_height) = response.mined_height {
                                                    let num_confirmations = tip.saturating_sub(mined_height);
                                                    println!("Transaction is MINED at height {}", mined_height);
                                                    println!("Confirmations: {}", num_confirmations);
                                                    if let Some(ref hash) = response.mined_header_hash {
                                                        println!("Mined in block: {}", hash.to_hex());
                                                    }
                                                    if let Some(ts) = response.mined_timestamp {
                                                        println!("Mined timestamp: {}", ts);
                                                    }

                                                    let is_confirmed = num_confirmations >= num_confirmations_required;
                                                    let is_locked = completed_tx.lock_height > tip;
                                                    let expected_status = if is_confirmed {
                                                        if is_locked {
                                                            completed_tx.status.mined_confirm_locked()
                                                        } else {
                                                            completed_tx.status.mined_confirm()
                                                        }
                                                    } else {
                                                        completed_tx.status.mined_unconfirm()
                                                    };

                                                    println!("Locked: {}", is_locked);
                                                    println!("Confirmed: {}", is_confirmed);

                                                    if completed_tx.status == expected_status {
                                                        println!("OK: Status '{}' is correct", completed_tx.status);
                                                    } else {
                                                        println!(
                                                            "FIX: Status mismatch! Wallet has '{}', expected '{}'. \
                                                             Updating...",
                                                            completed_tx.status, expected_status
                                                        );
                                                        let mined_in_block = response
                                                            .mined_header_hash
                                                            .and_then(|h| FixedHash::try_from(h.as_slice()).ok())
                                                            .unwrap_or_default();
                                                        let mined_ts = response.mined_timestamp.unwrap_or(0);
                                                        match transaction_service
                                                            .set_transaction_mined_height(
                                                                tx_id,
                                                                mined_height,
                                                                mined_in_block,
                                                                mined_ts,
                                                                expected_status,
                                                                tip,
                                                            )
                                                            .await
                                                        {
                                                            Ok(()) => println!("Status updated successfully"),
                                                            Err(e) => {
                                                                eprintln!("Error updating status: {e}")
                                                            },
                                                        }
                                                    }
                                                } else {
                                                    println!("Transaction is reported as mined but has no height");
                                                }
                                            } else {
                                                println!("Transaction is UNMINED (not found on chain)");
                                                if completed_tx.status.is_mined() {
                                                    println!(
                                                        "FIX: Wallet has status '{}' but chain says unmined. \
                                                         Updating...",
                                                        completed_tx.status
                                                    );
                                                    match transaction_service.set_transaction_as_unmined(tx_id).await {
                                                        Ok(()) => println!("Status updated to unmined"),
                                                        Err(e) => eprintln!("Error updating status: {e}"),
                                                    }
                                                }
                                            }
                                        },
                                        Err(e) => eprintln!("Error querying base node: {e}"),
                                    }
                                },
                                Err(e) => eprintln!("Error getting tip info: {e}"),
                            }
                        } else {
                            println!(
                                "Transaction has no signature (detected/imported), validating via output manager..."
                            );
                            match output_service.get_output_info_for_tx_id(tx_id).await {
                                Ok(output_info) => {
                                    println!("Output info: {:?}", output_info);
                                    if let (Some(mined_height), Some(block_hash)) =
                                        (output_info.mined_height, output_info.block_hash)
                                    {
                                        let client =
                                            wallet.wallet_connectivity.obtain_base_node_wallet_rpc_client().await;
                                        let tip = match client.get_tip_info().await {
                                            Ok(tip_info) => {
                                                tip_info.metadata.map(|m| m.best_block_height()).unwrap_or(0)
                                            },
                                            Err(e) => {
                                                eprintln!("Error getting tip info: {e}");
                                                0
                                            },
                                        };
                                        let num_confirmations = tip.saturating_sub(mined_height);
                                        println!("Transaction outputs MINED at height {}", mined_height);
                                        println!("Mined in block: {}", block_hash.to_hex());
                                        println!("Confirmations: {}", num_confirmations);
                                        println!("Current tip: {}", tip);

                                        let is_confirmed = num_confirmations >= num_confirmations_required;
                                        let is_locked = completed_tx.lock_height > tip;
                                        let expected_status = if is_confirmed {
                                            if is_locked {
                                                completed_tx.status.mined_confirm_locked()
                                            } else {
                                                completed_tx.status.mined_confirm()
                                            }
                                        } else {
                                            completed_tx.status.mined_unconfirm()
                                        };

                                        println!("Locked: {}", is_locked);
                                        println!("Confirmed: {}", is_confirmed);

                                        if completed_tx.status == expected_status {
                                            println!("OK: Status '{}' is correct", completed_tx.status);
                                        } else {
                                            println!(
                                                "FIX: Status mismatch! Wallet has '{}', expected '{}'. Updating...",
                                                completed_tx.status, expected_status
                                            );
                                            match transaction_service
                                                .set_transaction_mined_height(
                                                    tx_id,
                                                    mined_height,
                                                    block_hash,
                                                    0,
                                                    expected_status,
                                                    tip,
                                                )
                                                .await
                                            {
                                                Ok(()) => println!("Status updated successfully"),
                                                Err(e) => eprintln!("Error updating status: {e}"),
                                            }
                                        }
                                    } else {
                                        println!("Transaction outputs are NOT mined (not detected on chain)");
                                        if completed_tx.status.is_mined() {
                                            println!(
                                                "FIX: Wallet has status '{}' but outputs not mined. Updating...",
                                                completed_tx.status
                                            );
                                            match transaction_service.set_transaction_as_unmined(tx_id).await {
                                                Ok(()) => println!("Status updated to unmined"),
                                                Err(e) => eprintln!("Error updating status: {e}"),
                                            }
                                        }
                                    }
                                },
                                Err(e) => eprintln!("Error getting output info: {e}"),
                            }
                        }
                    },
                    Err(e) => eprintln!("ValidateTransaction error! Could not find completed transaction: {e}"),
                }
            },
            ValidateOutputs(args) => {
                use minotari_wallet::output_manager_service::storage::sqlite_db::{
                    ReceivedOutputInfoForBatch,
                    SpentOutputInfoForBatch,
                };

                println!("--- Validate and Fix Outputs ---");
                let client = wallet.wallet_connectivity.obtain_base_node_wallet_rpc_client().await;

                let tip_info = match client.get_tip_info().await {
                    Ok(info) => info,
                    Err(e) => {
                        eprintln!("Error getting tip info: {e}");
                        continue;
                    },
                };
                let tip_height = tip_info.metadata.map(|m| m.best_block_height()).unwrap_or(0);
                println!("Chain tip height: {}", tip_height);

                let num_confirmations_required = config.transaction_service_config.num_confirmations_required;

                let mut mined_updates = Vec::new();
                let mut spent_updates = Vec::new();
                let mut unmined_invalid = Vec::new();
                let mut unspent_updates = Vec::new();

                for hex in &args.commitments {
                    println!("\n--- Commitment: {} ---", hex);

                    let commitment = match CompressedCommitment::from_hex(hex) {
                        Ok(c) => c,
                        Err(e) => {
                            eprintln!("Invalid commitment hex format: {}", e);
                            continue;
                        },
                    };

                    let db_output = match output_service
                        .get_outputs_by_commitments(vec![commitment.clone()])
                        .await
                    {
                        Ok(outputs) if !outputs.is_empty() => {
                            let output = outputs.into_iter().next().expect("checked not empty");
                            println!(
                                "Found in wallet DB - status: {}, hash: {}",
                                output.status,
                                output.hash.to_hex()
                            );
                            output
                        },
                        Ok(_) => {
                            println!("Output not found in wallet DB");
                            continue;
                        },
                        Err(e) => {
                            eprintln!("Error querying wallet DB: {}", e);
                            continue;
                        },
                    };

                    // Report wallet state
                    if let Some(mined_height) = db_output.mined_height {
                        println!("Wallet: mined at height {}", mined_height);
                        if let Some(block_hash) = db_output.mined_in_block {
                            println!("Wallet: mined in block {}", block_hash.to_hex());
                        }
                    } else {
                        println!("Wallet: unmined");
                    }

                    if let Some(height) = db_output.marked_deleted_at_height {
                        println!("Wallet: marked deleted at height {}", height);
                    }

                    if let Some(tx_id) = db_output.received_in_tx_id {
                        println!("Wallet: received in tx_id {}", tx_id);
                    }
                    if let Some(tx_id) = db_output.spent_in_tx_id {
                        println!("Wallet: spent in tx_id {}", tx_id);
                    }

                    // Validate against base node - mined info
                    let output_hash = db_output.hash.to_vec();
                    match client.get_utxos_mined_info(vec![output_hash.clone()], 2).await {
                        Ok(response) => {
                            let found_in_utxos = response.utxos.iter().find(|u| u.utxo_hash == output_hash);
                            let found_in_mempool = response.mempool_utxos.contains(&output_hash);

                            if let Some(mined_info) = found_in_utxos {
                                let mined_height = mined_info.mined_in_height;
                                let confirmations = tip_height.saturating_sub(mined_height);
                                let confirmed = confirmations >= num_confirmations_required;
                                println!(
                                    "Chain: MINED at height {} (confirmations: {}, confirmed: {})",
                                    mined_height, confirmations, confirmed
                                );
                                println!("Chain: mined in block {}", mined_info.mined_in_hash.to_hex());

                                match db_output.mined_height {
                                    Some(wallet_height) if wallet_height != mined_height => {
                                        let block_hash = FixedHash::try_from(mined_info.mined_in_hash.as_slice())
                                            .unwrap_or_default();
                                        mined_updates.push(ReceivedOutputInfoForBatch {
                                            commitment: commitment.clone(),
                                            mined_height,
                                            mined_in_block: block_hash,
                                            confirmed,
                                            mined_timestamp: mined_info.mined_in_timestamp,
                                        });
                                        println!(
                                            "FIX: wallet mined_height ({}) differs from chain ({}), updating",
                                            wallet_height, mined_height
                                        );
                                    },
                                    None => {
                                        let block_hash = FixedHash::try_from(mined_info.mined_in_hash.as_slice())
                                            .unwrap_or_default();
                                        mined_updates.push(ReceivedOutputInfoForBatch {
                                            commitment: commitment.clone(),
                                            mined_height,
                                            mined_in_block: block_hash,
                                            confirmed,
                                            mined_timestamp: mined_info.mined_in_timestamp,
                                        });
                                        println!(
                                            "FIX: wallet reports unmined but chain says mined at {}, updating",
                                            mined_height
                                        );
                                    },
                                    _ => {
                                        println!("OK: wallet mined_height matches chain");
                                    },
                                }
                            } else if found_in_mempool {
                                println!("Chain: IN MEMPOOL (not yet mined)");
                            } else {
                                println!("Chain: NOT FOUND in UTXO set or mempool");
                                if db_output.mined_height.is_some() {
                                    unmined_invalid.push(db_output.hash);
                                    println!(
                                        "FIX: wallet reports mined but chain says not found, marking as unmined and \
                                         invalid"
                                    );
                                }
                            }
                        },
                        Err(e) => eprintln!("Error querying base node for mined info: {e}"),
                    }

                    // Check if spent
                    match client.query_deleted_utxos(vec![output_hash], vec![]).await {
                        Ok(response) => {
                            if let Some(deleted_info) = response.utxos.first() {
                                match (&deleted_info.found_in_header, &deleted_info.spent_in_header) {
                                    (Some((found_height, _)), Some((spent_height, spent_hash))) => {
                                        let confirmations = tip_height.saturating_sub(*spent_height);
                                        let confirmed = confirmations >= num_confirmations_required;
                                        println!("Chain: output found at height {}", found_height);
                                        println!(
                                            "Chain: SPENT at height {} in block {} (confirmations: {}, confirmed: {})",
                                            spent_height,
                                            spent_hash.to_hex(),
                                            confirmations,
                                            confirmed
                                        );

                                        match db_output.marked_deleted_at_height {
                                            Some(wallet_height) if wallet_height != *spent_height => {
                                                let block_hash =
                                                    FixedHash::try_from(spent_hash.as_slice()).unwrap_or_default();
                                                spent_updates.push(SpentOutputInfoForBatch {
                                                    commitment: commitment.clone(),
                                                    confirmed,
                                                    mark_deleted_at_height: *spent_height,
                                                    mark_deleted_in_block: block_hash,
                                                });
                                                println!(
                                                    "FIX: wallet deleted_at_height ({}) differs from chain ({}), \
                                                     updating",
                                                    wallet_height, spent_height
                                                );
                                            },
                                            None => {
                                                let block_hash =
                                                    FixedHash::try_from(spent_hash.as_slice()).unwrap_or_default();
                                                spent_updates.push(SpentOutputInfoForBatch {
                                                    commitment: commitment.clone(),
                                                    confirmed,
                                                    mark_deleted_at_height: *spent_height,
                                                    mark_deleted_in_block: block_hash,
                                                });
                                                println!(
                                                    "FIX: wallet reports not deleted but chain says spent at {}, \
                                                     updating",
                                                    spent_height
                                                );
                                            },
                                            _ => {
                                                println!("OK: wallet spent state matches chain");
                                            },
                                        }
                                    },
                                    (Some((found_height, _)), None) => {
                                        println!("Chain: output found at height {} and NOT spent", found_height);
                                        if db_output.marked_deleted_at_height.is_some() {
                                            let confirmed = db_output
                                                .mined_height
                                                .map(|h| tip_height.saturating_sub(h) >= num_confirmations_required)
                                                .unwrap_or(false);
                                            unspent_updates.push((db_output.hash, confirmed));
                                            println!(
                                                "FIX: wallet reports deleted but chain says not spent, marking as \
                                                 unspent"
                                            );
                                        }
                                    },
                                    (None, _) => {
                                        println!("Chain: output NOT FOUND in deleted UTXO query");
                                    },
                                }
                            }
                        },
                        Err(e) => eprintln!("Error querying base node for deleted info: {e}"),
                    }
                }

                // Apply collected fixes
                if !mined_updates.is_empty() ||
                    !spent_updates.is_empty() ||
                    !unmined_invalid.is_empty() ||
                    !unspent_updates.is_empty()
                {
                    println!(
                        "\nApplying fixes: mined={}, spent={}, unmined_invalid={}, unspent={}",
                        mined_updates.len(),
                        spent_updates.len(),
                        unmined_invalid.len(),
                        unspent_updates.len()
                    );
                    match output_service
                        .update_output_validation_state(mined_updates, spent_updates, unmined_invalid, unspent_updates)
                        .await
                    {
                        Ok(()) => println!("Fixes applied successfully"),
                        Err(e) => eprintln!("Error applying fixes: {e}"),
                    }
                } else {
                    println!("\nNo fixes needed - all outputs match chain state");
                }
            },
            RevalidateAllTransactions => {
                println!("--- Revalidate All Transactions ---");
                match transaction_service.revalidate_all_transactions().await {
                    Ok(()) => println!("Transaction revalidation started successfully"),
                    Err(e) => eprintln!("RevalidateAllTransactions error: {e}"),
                }
            },
            RevalidateAllOutputs => {
                println!("--- Revalidate All Outputs ---");
                match output_service.revalidate_all_outputs().await {
                    Ok(request_key) => {
                        println!(
                            "Output revalidation started successfully (request key: {})",
                            request_key
                        )
                    },
                    Err(e) => eprintln!("RevalidateAllOutputs error: {e}"),
                }
            },
        }
    }

    // listen to event stream
    if tx_ids.is_empty() {
        trace!(
            target: LOG_TARGET,
            "Wallet command runner - no transactions to monitor."
        );
    } else {
        let duration = config.command_send_wait_timeout;
        debug!(
            target: LOG_TARGET,
            "wallet monitor_transactions timeout duration {duration:.2?}"
        );
        match timeout(
            duration,
            monitor_transactions(transaction_service.clone(), tx_ids, wait_stage),
        )
        .await
        {
            Ok(txs) => {
                debug!(
                    target: LOG_TARGET,
                    "monitor_transactions done to stage {wait_stage:?} with tx_ids: {txs:?}"
                );
                println!("Done! All transactions monitored to {wait_stage:?} stage.");
            },
            Err(_e) => {
                println!(
                    "The configured timeout ({duration:#?}) was reached before all transactions reached the \
                     {wait_stage:?} stage. See the logs for more info."
                );
            },
        }
    }

    Ok(unban_peer_manager_peers)
}

/// A random alphanumeric string of `len` characters.
///
/// Uses `ThreadRng`, a cryptographically secure generator seeded from the operating system and periodically reseeded
/// from it. That is what makes this suitable for generating a password.
fn random_alphanumeric(len: usize) -> String {
    rand::rng()
        .sample_iter(&Alphanumeric)
        .take(len)
        .map(char::from)
        .collect()
}

/// Owns a temporary wallet directory and removes it, and everything in it, when it goes out of scope.
///
/// The paper wallet import writes a wallet database containing the recovered master seed into this directory, so it
/// must not outlive the command - not when it returns early with an error, and not when it unwinds.
///
/// On the path where the command succeeds, call [`TempWalletDir::remove`] instead of letting the guard drop: a
/// failure to delete a database holding the master seed must not be reported as success. `Drop` is the backstop for
/// the error and unwind paths, where there is no result to propagate into, and can only log.
struct TempWalletDir {
    path: PathBuf,
}

impl TempWalletDir {
    /// Creates the directory (owner-only where the platform supports it) and takes ownership of it.
    fn create(path: PathBuf) -> Result<Self, CommandError> {
        create_owner_only_dir(&path)?;
        Ok(Self { path })
    }

    /// Removes the directory and everything in it, propagating any failure to the caller.
    ///
    /// The subsequent `Drop` finds the directory gone and does nothing, so this never removes twice.
    fn remove(self) -> Result<(), CommandError> {
        if !self.path.exists() {
            return Ok(());
        }
        println!("removing temp wallet in: {:?}", self.path);
        fs::remove_dir_all(&self.path).map_err(|e| {
            CommandError::General(format!(
                "Could not remove the temporary wallet directory '{}': {}. It contains wallet keys and should be \
                 deleted manually.",
                self.path.display(),
                e
            ))
        })
    }
}

impl Drop for TempWalletDir {
    fn drop(&mut self) {
        if !self.path.exists() {
            return;
        }
        println!("removing temp wallet in: {:?}", self.path);
        if let Err(e) = fs::remove_dir_all(&self.path) {
            error!(
                target: LOG_TARGET,
                "Could not remove temporary wallet directory '{}': {}", self.path.display(), e
            );
            eprintln!(
                "Could not remove temporary wallet directory '{}': {}. It contains wallet keys and should be deleted \
                 manually.",
                self.path.display(),
                e
            );
        }
    }
}

/// Creates `path`, and any missing parents, so that only the owner can read it (0700). The directory holds a wallet
/// database, so it must never be group- or world-readable.
///
/// The final component is created non-recursively, so this fails if it already exists. That is deliberate: the
/// directory must be a fresh one, never a leftover from an earlier crash or one planted by another user. `mkdir` is
/// subject to the umask, so the mode is set explicitly afterwards.
#[cfg(target_family = "unix")]
fn create_owner_only_dir(path: &Path) -> Result<(), CommandError> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::DirBuilder::new().mode(0o700).create(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(target_family = "unix"))]
fn create_owner_only_dir(path: &Path) -> Result<(), CommandError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::DirBuilder::new().create(path)?;
    Ok(())
}

async fn detect_tx_metadata(wallet: &WalletSqlite, destination: &TariAddress) -> TxType {
    if let Ok(interactive_address) = wallet.get_wallet_interactive_address() {
        if let Ok(one_sided_address) = wallet.get_wallet_one_sided_address() {
            if *destination == interactive_address || *destination == one_sided_address {
                TxType::PaymentToSelf
            } else {
                TxType::PaymentToOther
            }
        } else if *destination == interactive_address {
            TxType::PaymentToSelf
        } else {
            TxType::PaymentToOther
        }
    } else {
        TxType::PaymentToOther
    }
}

fn read_genesis_file_outputs(
    use_pre_mine_input_file: bool,
    pre_mine_file_path: Option<PathBuf>,
) -> Result<Option<Vec<TransactionOutput>>, String> {
    if use_pre_mine_input_file {
        let file_path = if let Some(path) = pre_mine_file_path {
            let file = path.join(get_pre_mine_file_name());
            if !file.exists() {
                return Err(format!("Pre-mine file '{}' does not exist!", file.display()));
            }
            file
        } else {
            return Err("Missing pre-mine file! Need '--pre-mine-file-path <path_to_file>.'".to_string());
        };

        let file = File::open(file_path.clone())
            .map_err(|e| format!("Problem opening file '{}' ({})", file_path.display(), e))?;
        let reader = BufReader::new(file);

        let mut outputs = Vec::new();
        for line in reader.lines() {
            let line = line.map_err(|e| format!("Problem reading line in file '{}' ({})", file_path.display(), e))?;
            if let Ok(output) = serde_json::from_str::<TransactionOutput>(&line) {
                outputs.push(output);
            } else if serde_json::from_str::<TransactionKernel>(&line).is_ok() {
                // Do nothing here
            } else {
                return Err(format!("Error: Could not deserialize line: {line}"));
            }
        }
        if outputs.is_empty() {
            return Err(format!("No outputs found in '{}'", file_path.display()));
        }

        Ok(Some(outputs))
    } else {
        Ok(None)
    }
}

fn get_pre_mine_file_name() -> String {
    match Network::get_current_or_user_setting_or_default() {
        Network::MainNet => "mainnet_pre_mine.json".to_string(),
        Network::StageNet => "stagenet_pre_mine.json".to_string(),
        Network::NextNet => "nextnet_pre_mine.json".to_string(),
        Network::LocalNet => "esmeralda_pre_mine.json".to_string(),
        Network::Igor => "igor_pre_mine.json".to_string(),
        Network::Esmeralda => "esmeralda_pre_mine.json".to_string(),
    }
}

fn verify_no_duplicate_indexes(recipient_info: &[CliRecipientInfo]) -> Result<(), String> {
    let mut all_indexes = recipient_info
        .iter()
        .flat_map(|v| v.output_indexes.clone())
        .collect::<Vec<_>>();
    all_indexes.sort();
    let all_indexes_len = all_indexes.len();
    all_indexes.dedup();
    if all_indexes_len == all_indexes.len() {
        Ok(())
    } else {
        Err(format!(
            "{}",
            max(all_indexes_len, all_indexes.len()).saturating_sub(min(all_indexes_len, all_indexes.len()))
        ))
    }
}

fn sort_args_recipient_info(recipient_info: Vec<CliRecipientInfo>) -> Vec<CliRecipientInfo> {
    let mut args_recipient_info = recipient_info;
    args_recipient_info.sort_by_key(|a| a.recipient_address.to_hex());
    args_recipient_info.iter_mut().for_each(|v| v.output_indexes.sort());
    args_recipient_info
}

fn get_embedded_pre_mine_outputs(
    output_indexes: Vec<usize>,
    utxos: Option<Vec<TransactionOutput>>,
) -> Result<Vec<TransactionOutput>, CommandError> {
    let utxos = if let Some(val) = utxos {
        val
    } else {
        get_all_embedded_pre_mine_outputs()?
    };
    let mut fetched_outputs = Vec::with_capacity(output_indexes.len());
    for index in output_indexes {
        if index >= utxos.len() {
            return Err(CommandError::PreMine(format!(
                "Error: Invalid 'output_index' {} provided, pre-mine outputs only number {}!",
                index,
                utxos.len()
            )));
        }
        fetched_outputs.push(utxos.get(index).expect("Already checked").clone());
    }
    Ok(fetched_outputs)
}

fn get_all_embedded_pre_mine_outputs() -> Result<Vec<TransactionOutput>, CommandError> {
    let pre_mine_contents = get_embedded_pre_mine_json(Network::get_current_or_user_setting_or_default());
    let mut utxos = Vec::new();
    let lines_count = pre_mine_contents.lines().count();
    for (counter, line) in (1..).zip(pre_mine_contents.lines()) {
        if counter < lines_count {
            let utxo: Option<TransactionOutput> = serde_json::from_str(line).ok();
            if let Some(utxo) = utxo {
                utxos.push(utxo);
            }
        } else {
            break;
        }
    }

    Ok(utxos)
}

/// The header row written by [write_utxos_to_csv_file]. There are deliberately no commitment mask or script private
/// key columns: a wallet output's script key is `H("script key", mask) + alpha`, so those two values from any single
/// row would give away the wallet's spend key.
const UTXO_CSV_HEADER: &str = r##""index","version","value","commitment","output_type","maturity","coinbase_extra","script","covenant","input_data","sender_offset_public_key","ephemeral_commitment","ephemeral_nonce","signature_u_x","signature_u_a","signature_u_y","script_lock_height","encrypted_data","minimum_value_promise","range_proof""##;

fn write_utxos_to_csv_file(utxos: &[WalletOutput], file_path: PathBuf) -> Result<(), CommandError> {
    // Owner-only on unix: the export lists every output the wallet holds.
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(file_path)
        .map_err(|e| CommandError::CSVFile(e.to_string()))?;
    let mut csv_file = LineWriter::new(file);
    writeln!(csv_file, "{UTXO_CSV_HEADER}").map_err(|e| CommandError::CSVFile(e.to_string()))?;
    for (i, utxo) in utxos.iter().enumerate() {
        let features = utxo.features();
        writeln!(
            csv_file,
            r##""{}","V{}","{}","{}","{:?}","{}","{}","{}","{}","{}","{}","{}","{}","{}","{}","{}","{}","{}","{}","{}""##,
            i.saturating_add(1),
            utxo.version().as_u8(),
            utxo.value().0,
            utxo.commitment().to_hex(),
            features.output_type,
            features.maturity,
            // Always hex: the coinbase extra is chosen by whoever mined the block, so raw text could break out of
            // the quoted field or be read as a spreadsheet formula.
            features.coinbase_extra.to_hex(),
            utxo.script().to_hex(),
            utxo.covenant().to_bytes().to_hex(),
            utxo.input_data().to_hex(),
            utxo.sender_offset_public_key().to_hex(),
            utxo.metadata_signature().ephemeral_commitment().to_hex(),
            utxo.metadata_signature().ephemeral_pubkey().to_hex(),
            utxo.metadata_signature().u_x().to_hex(),
            utxo.metadata_signature().u_a().to_hex(),
            utxo.metadata_signature().u_y().to_hex(),
            utxo.script_lock_height(),
            utxo.encrypted_data().to_byte_vec().to_hex(),
            utxo.minimum_value_promise().as_u64(),
            if let Some(proof) = utxo.range_proof() {
                proof.to_hex()
            } else {
                "".to_string()
            },
        )
        .map_err(|e| CommandError::CSVFile(e.to_string()))?;
        debug!(
            target: LOG_TARGET,
            "UTXO {} exported: {}",
            i.saturating_add(1),
            utxo.commitment().to_hex()
        );
    }
    Ok(())
}

fn write_tx_to_csv_file(tx: WalletTransaction, file_path: PathBuf) -> Result<(), CommandError> {
    let file = File::create(file_path).map_err(|e| CommandError::CSVFile(e.to_string()))?;
    let mut csv_file = LineWriter::new(file);
    let tx_string = serde_json::to_string(&tx).map_err(|e| CommandError::CSVFile(e.to_string()))?;
    writeln!(csv_file, "{tx_string}").map_err(|e| CommandError::CSVFile(e.to_string()))?;

    Ok(())
}

fn load_tx_from_csv_file(file_path: PathBuf) -> Result<Vec<WalletTransaction>, CommandError> {
    let file_contents = fs::read_to_string(file_path).map_err(|e| CommandError::CSVFile(e.to_string()))?;
    let mut results = Vec::new();
    for line in file_contents.lines() {
        if let Ok(tx) = serde_json::from_str(line) {
            results.push(tx);
        } else {
            return Err(CommandError::CSVFile("Could not read json file".to_string()));
        }
    }
    Ok(results)
}

fn write_audit_to_csv_file(
    transactions: Vec<CompletedTransaction>,
    file_path: PathBuf,
    conversion_rate: Option<f64>,
    currency: &str,
) -> Result<(), CommandError> {
    use tari_common_types::transaction::TransactionDirection;

    let file = File::create(file_path).map_err(|e| CommandError::CSVFile(e.to_string()))?;
    let mut csv_file = LineWriter::new(file);

    // Write header
    writeln!(
        csv_file,
        r#""ID","Transaction Hash","Status","Transaction Type","DateTime (UTC)","From Address","To Address","Amount","AmountTicker","Amount ({currency})","Txn Fee","FeeTicker","Fee ({currency})""#,
        currency = currency,
    )
    .map_err(|e| CommandError::CSVFile(e.to_string()))?;

    for tx in &transactions {
        // Determine transaction type: Deposit = inbound/coinbase, Withdraw = outbound
        let tx_type = if tx.direction == TransactionDirection::Inbound || tx.status.is_coinbase() {
            "Deposit"
        } else {
            "Withdraw"
        };

        // Human-readable status
        let status = format!("{}", tx.status);

        // Transaction hash: use the excess signature nonce as the hash (first kernel)
        let tx_hash = tx
            .transaction
            .body
            .kernels()
            .first()
            .map(|k| format!("0x{}", k.hash().to_hex()))
            .unwrap_or_else(|| "N/A".to_string());

        // DateTime: prefer mined timestamp, fall back to creation timestamp
        let datetime = tx.mined_timestamp.unwrap_or(tx.timestamp);
        let datetime_str = datetime.format("%-m/%-d/%y %-H:%M").to_string();

        // Amount in base units (MicroMinotari) → display as Minotari
        let amount_minotari = tx.amount.as_u64() as f64 / 1_000_000.0;
        let fee_minotari = tx.fee.as_u64() as f64 / 1_000_000.0;

        // Fiat conversion
        let (amount_fiat, fee_fiat) = if let Some(rate) = conversion_rate {
            (
                format!("{}{:.2}", currency, amount_minotari * rate),
                format!("{}{:.2}", currency, fee_minotari * rate),
            )
        } else {
            ("N/A".to_string(), "N/A".to_string())
        };

        writeln!(
            csv_file,
            r#""{tx_id}","{tx_hash}","{status}","{tx_type}","{datetime}","{from_addr}","{to_addr}","{amount:.8}","XTM","{amount_fiat}","{fee:.8}","XTM","{fee_fiat}""#,
            tx_id = tx.tx_id,
            tx_hash = tx_hash,
            status = status,
            tx_type = tx_type,
            datetime = datetime_str,
            from_addr = tx.source_address,
            to_addr = tx.destination_address,
            amount = amount_minotari,
            amount_fiat = amount_fiat,
            fee = fee_minotari,
            fee_fiat = fee_fiat,
        )
        .map_err(|e| CommandError::CSVFile(e.to_string()))?;
    }

    Ok(())
}

#[cfg(test)]
mod test {
    use tari_transaction_components::{
        key_manager::{KeyManager, SecretTransactionKeyManagerInterface},
        test_helpers::{TestParams, UtxoTestParams},
        transaction_components::CoinBaseExtra,
    };

    use super::*;

    #[test]
    fn script_message_signing_prints_commitment_message_and_offset_note() {
        let commitment = CompressedCommitment::default();
        let hash = FixedHash::from([0xcd; 32]);
        let mut out = Vec::new();
        confirm_script_message_signing(
            ConfirmationMode::NonInteractive,
            &mut out,
            &mut io::empty(),
            Some(&hash),
            Some(&commitment),
            &[0xab; 32],
            None,
            &CompressedPublicKey::default(),
        )
        .unwrap();
        let written = String::from_utf8(out).unwrap();
        assert!(written.contains(&hash.to_hex()), "{written}");
        assert!(written.contains("Checked with the base node"), "{written}");
        assert!(
            written.contains(&format!("UTXO commitment (checked): {}", commitment.to_hex())),
            "{written}"
        );
        assert!(written.contains(&"ab".repeat(32)), "{written}");
        assert!(written.contains("signing with the bare spend key"), "{written}");
        assert!(written.contains("Signing without a prompt"), "{written}");
        assert!(!written.chars().any(|c| c.is_control() && c != '\n'), "{written}");

        let key = CompressedPublicKey::default();
        let mut out = Vec::new();
        confirm_script_message_signing(
            ConfirmationMode::NonInteractive,
            &mut out,
            &mut io::empty(),
            None,
            Some(&commitment),
            &[0xab; 32],
            Some(&key),
            &CompressedPublicKey::default(),
        )
        .unwrap();
        let written = String::from_utf8(out).unwrap();
        assert!(written.contains(&key.to_hex()), "{written}");
        assert!(written.contains("the output was not checked"), "{written}");
        assert!(written.contains("UTXO commitment (not checked)"), "{written}");
        assert!(!written.contains("bare spend key"), "{written}");
    }

    #[test]
    fn script_message_signing_asks_and_only_signs_on_yes() {
        for (answer, expected) in [("y\n", true), ("YES\n", true), ("n\n", false), ("", false)] {
            let mut out = Vec::new();
            let result = confirm_script_message_signing(
                ConfirmationMode::Interactive,
                &mut out,
                &mut answer.as_bytes(),
                None,
                None,
                &[0xab; 32],
                None,
                &CompressedPublicKey::default(),
            );
            match result {
                Ok(()) => assert!(expected, "{answer:?}"),
                Err(e) => {
                    assert!(!expected, "{answer:?}");
                    assert!(e.to_string().contains("not signed: declined"), "{e}");
                },
            }
            assert!(String::from_utf8(out).unwrap().contains("[y/N]"));
        }
    }

    fn multisig_output(keys: Vec<CompressedPublicKey>, message: [u8; 32]) -> TransactionOutput {
        let n = u8::try_from(keys.len()).unwrap();
        TransactionOutput {
            script: tari_script::TariScript::new(vec![Opcode::CheckMultiSigVerify(1, n, keys, Box::new(message))])
                .unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn co_signed_output_check_refuses_anything_but_the_agreed_output() {
        let own_key = KeyManager::new_random().unwrap().get_spend_key().pub_key;
        let other_key = KeyManager::new_random().unwrap().get_spend_key().pub_key;
        let message = [0xab; 32];
        let output = multisig_output(vec![other_key.clone(), own_key.clone()], message);
        let hash = output.hash();
        let check = |output: &TransactionOutput, hash: &FixedHash, commitment, message: &[u8; 32]| {
            check_co_signed_output(output, hash, commitment, message, &own_key).map_err(|e| e.to_string())
        };

        check(&output, &hash, None, &message).unwrap();
        check(&output, &hash, Some(&output.commitment), &message).unwrap();

        let refused = |result: Result<(), String>, why: &str| {
            let err = result.unwrap_err();
            assert!(err.contains(why), "{err}");
        };
        refused(check(&output, &FixedHash::zero(), None, &message), "different hash");
        let other_commitment = CompressedCommitment::from_hex(&other_key.to_hex()).unwrap();
        refused(
            check(&output, &hash, Some(&other_commitment), &message),
            "--utxo-commitment",
        );
        refused(check(&output, &hash, None, &[0xcd; 32]), "different message");

        let without_own_key = multisig_output(vec![other_key.clone()], message);
        refused(
            check(&without_own_key, &without_own_key.hash(), None, &message),
            "not one of the output's multisig keys",
        );

        let two_checks = TransactionOutput {
            script: tari_script::TariScript::new(vec![
                Opcode::CheckMultiSigVerify(1, 1, vec![own_key.clone()], Box::new(message)),
                Opcode::CheckMultiSigVerify(1, 1, vec![other_key.clone()], Box::new([0xcd; 32])),
            ])
            .unwrap(),
            ..Default::default()
        };
        refused(
            check(&two_checks, &two_checks.hash(), None, &message),
            "more than one multisig check",
        );

        let not_multisig = TransactionOutput {
            script: push_pubkey_script(&own_key),
            ..Default::default()
        };
        refused(
            check(&not_multisig, &not_multisig.hash(), None, &message),
            "not a multisig script",
        );
    }

    #[test]
    fn unspent_check_accepts_only_an_unspent_entry_for_the_requested_hash() {
        use tari_transaction_components::rpc::models::DeletedUtxoInfo;
        let hash = FixedHash::from([1; 32]);
        let header = Some((5, vec![2; 32]));
        let response = |utxo_hash: &FixedHash, found_in_header, spent_in_header| GetUtxosDeletedInfoResponse {
            utxos: vec![DeletedUtxoInfo {
                utxo_hash: utxo_hash.to_vec(),
                found_in_header,
                spent_in_header,
            }],
            best_block_hash: vec![],
            best_block_height: 0,
        };

        require_unspent(&response(&hash, header.clone(), None), &hash).unwrap();
        let no_entry = GetUtxosDeletedInfoResponse {
            utxos: vec![],
            best_block_hash: vec![],
            best_block_height: 0,
        };
        assert!(require_unspent(&no_entry, &hash).is_err());
        assert!(require_unspent(&response(&FixedHash::from([3; 32]), header.clone(), None), &hash).is_err());
        assert!(require_unspent(&response(&hash, header.clone(), header.clone()), &hash).is_err());
        assert!(require_unspent(&response(&hash, None, None), &hash).is_err());
    }

    #[test]
    fn sign_message_parsing_takes_exactly_32_bytes_of_hex() {
        assert_eq!(
            parse_message_32(&format!(" 0x{} ", "ab".repeat(32))).unwrap(),
            [0xab; 32]
        );
        assert!(parse_message_32(&"ab".repeat(31)).is_err());
        assert!(parse_message_32(&"ab".repeat(33)).is_err());
        assert!(parse_message_32("zz").is_err());
    }

    #[test]
    fn sign_script_message_rejects_non_hex_utxo_commitment() {
        use clap::Parser;
        #[derive(Parser)]
        struct Wrapper {
            #[command(flatten)]
            args: crate::cli::SignScriptMessageArgs,
        }
        let parsed = Wrapper::try_parse_from(["test", "--message", "00", "--utxo-commitment", "\x1b[2J"]);
        assert!(parsed.is_err());
    }

    fn import_args(index: u64, key: Option<&str>, file: Option<PathBuf>) -> ImportPayloadKeyArgs {
        ImportPayloadKeyArgs {
            index,
            key: key.map(str::to_string),
            file,
        }
    }

    #[test]
    fn import_payload_key_reads_an_exported_key() {
        let signer = KeyManager::new_random().unwrap();
        let private_key = signer.get_private_key(&TariKeyId::PayloadAuth { index: 1 }).unwrap();
        let public_key = CompressedPublicKey::from_secret_key(&private_key);
        let export = |index: u64, public_key: &CompressedPublicKey| {
            let path = std::env::temp_dir().join(format!("payload_key_{}_{index}.json", std::process::id()));
            let export = ExportedPayloadKey {
                index,
                private_key: private_key.to_hex(),
                public_key: public_key.to_hex(),
            };
            fs::write(&path, serde_json::to_string(&export).unwrap()).unwrap();
            path
        };

        let file = export(1, &public_key);
        assert_eq!(
            read_payload_key(&import_args(1, None, Some(file.clone()))).unwrap(),
            (private_key.clone(), public_key.clone())
        );
        let err = read_payload_key(&import_args(2, None, Some(file.clone()))).unwrap_err();
        assert!(err.to_string().contains("holds payload key #1, not #2"), "{err}");
        fs::remove_file(file).unwrap();

        let file = export(3, &signer.get_view_key().pub_key);
        let err = read_payload_key(&import_args(3, None, Some(file.clone()))).unwrap_err();
        assert!(err.to_string().contains("does not match"), "{err}");
        fs::remove_file(file).unwrap();

        assert_eq!(
            read_payload_key(&import_args(1, Some(&private_key.to_hex()), None)).unwrap(),
            (private_key, public_key)
        );
    }

    #[test]
    fn import_payload_key_refuses_a_bad_key() {
        let zero = PrivateKey::default().to_hex();
        assert!(read_payload_key(&import_args(1, Some(&zero), None)).is_err());
        // The group order, which is not a canonical scalar
        let order = "edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010";
        assert!(read_payload_key(&import_args(1, Some(order), None)).is_err());
        assert!(read_payload_key(&import_args(1, Some("not hex"), None)).is_err());
    }

    #[test]
    fn import_payload_key_args_do_not_print_the_key() {
        let printed = format!("{:?}", import_args(1, Some("deadbeef"), None));
        assert!(!printed.contains("deadbeef"), "{printed}");
    }

    fn an_hour_from_now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .saturating_add(3600)
    }

    fn payload_with_memo(memo: &[u8]) -> PrepareOneSidedTransactionForSigningResult {
        use tari_transaction_components::offline_signing::models::{
            OneSidedTransactionInfo,
            PayloadIntegritySignature,
            PaymentRecipient,
            get_latest_version,
        };

        let memo = MemoField::new_open(memo.to_vec(), TxType::PaymentToOther).unwrap();
        PrepareOneSidedTransactionForSigningResult {
            version: get_latest_version(),
            tx_id: TxId::from(1u64),
            info: OneSidedTransactionInfo {
                payment_id: memo.clone(),
                recipients: vec![PaymentRecipient {
                    amount: MicroMinotari(1000),
                    output_features: OutputFeatures::default(),
                    address: TariAddress::default(),
                    payment_id: memo,
                }],
                inputs: vec![],
                outputs: vec![],
                fee: MicroMinotari(0),
                fee_per_gram: MicroMinotari(5),
                sender_address: TariAddress::default(),
            },
            payload_signature: PayloadIntegritySignature {
                signature: Default::default(),
            },
            payload_key_id: None,
            expires_at: an_hour_from_now(),
        }
    }

    #[test]
    fn offline_payload_review_renders_control_characters_escaped() {
        let summary = PayloadSummary::from_one_sided(payload_with_memo(b"\x1b[2J\r\nRecap"));
        let mut out = Vec::new();
        let result = review_offline_payload(summary, ConfirmationMode::NonInteractive, &mut out, &mut io::empty());
        assert!(result.is_ok());
        let written = String::from_utf8(out).unwrap();
        assert!(written.contains("\\u{1b}"), "{written}");
        assert!(!written.contains('\u{1b}'), "{written}");
        let recap = written.find("---- Recap ----").expect("recap");
        assert!(written.find("\\u{1b}").unwrap() < recap, "{written}");
        // The "has been logged" sentence depends on whether a logger is installed, which it is not in unit tests
        let last_line = written.trim_end().lines().last().unwrap();
        assert!(
            last_line.starts_with("Signing without a prompt (non-interactive mode or no terminal)."),
            "{written}"
        );
    }

    #[test]
    fn payload_file_read_refuses_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let err = read_payload_file(dir.path()).unwrap_err();
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn payload_file_read_refuses_a_fifo_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.fifo");
        let status = std::process::Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(status.success());

        // Nothing ever writes to the FIFO, so a blocking open would never return
        let (tx, rx) = std::sync::mpsc::channel();
        let fifo = path.clone();
        std::thread::spawn(move || {
            let result = read_payload_file(&fifo).map_err(|e| e.to_string());
            tx.send(result).unwrap();
        });
        let err = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("reading a FIFO must not block")
            .unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
    }

    #[test]
    fn payload_file_read_refuses_an_oversized_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload.json");
        fs::write(&path, vec![b' '; 10_000_001]).unwrap();
        let err = read_payload_file(&path).unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");

        fs::write(&path, b"{}").unwrap();
        assert_eq!(read_payload_file(&path).unwrap(), "{}");
    }

    #[test]
    fn offline_payload_review_declined_is_not_signed() {
        let summary = PayloadSummary::from_one_sided(payload_with_memo(b"memo"));
        let result = review_offline_payload(
            summary,
            ConfirmationMode::Interactive,
            &mut Vec::new(),
            &mut "n\n".as_bytes(),
        );
        match result {
            Err(CommandError::General(e)) => assert!(e.contains("not confirmed"), "{e}"),
            other => panic!("expected a General error, got {other:?}"),
        }
    }

    #[test]
    fn utxo_csv_export_hex_encodes_coinbase_extra_and_is_owner_only() {
        let key_manager = KeyManager::new_random().unwrap();
        let hostile = b"\",=1+1\n".to_vec();
        let features = OutputFeatures {
            coinbase_extra: CoinBaseExtra::try_from(hostile.clone()).unwrap(),
            ..Default::default()
        };
        let output = TestParams::new(&key_manager)
            .create_output(
                UtxoTestParams {
                    value: MicroMinotari(1234),
                    features,
                    ..Default::default()
                },
                &key_manager,
            )
            .unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("utxos.csv");
        write_utxos_to_csv_file(std::slice::from_ref(&output), path.clone()).unwrap();
        let contents = fs::read_to_string(&path).unwrap();
        let mut lines = contents.lines();
        let header = lines.next().unwrap();
        let row = lines.next().unwrap();
        assert!(lines.next().is_none());

        let fields: Vec<&str> = row.trim_matches('"').split("\",\"").collect();
        let header_fields: Vec<&str> = header.trim_matches('"').split("\",\"").collect();
        let column = header_fields.iter().position(|h| *h == "coinbase_extra").unwrap();
        assert_eq!(fields.get(column), Some(&hostile.to_hex().as_str()));
        assert_eq!(fields.len(), header_fields.len());
        assert!(!row.contains("=1+1"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn utxo_csv_export_contains_no_private_keys() {
        let key_manager = KeyManager::new_random().unwrap();
        let output = TestParams::new(&key_manager)
            .create_output(
                UtxoTestParams {
                    value: MicroMinotari(1234),
                    ..Default::default()
                },
                &key_manager,
            )
            .unwrap();
        let mask = key_manager.get_private_key(output.commitment_mask_key_id()).unwrap();
        let script_private_key = key_manager.get_private_key(output.script_key_id()).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("utxos.csv");
        write_utxos_to_csv_file(std::slice::from_ref(&output), path.clone()).unwrap();
        let contents = fs::read_to_string(path).unwrap();
        let mut lines = contents.lines();
        let header = lines.next().unwrap();
        let row = lines.next().unwrap();
        assert!(lines.next().is_none());

        assert_eq!(header, UTXO_CSV_HEADER);
        assert!(!header.contains("spending_key"));
        assert!(!header.contains("mask"));
        assert!(!header.contains("private"));

        assert_eq!(row.split("\",\"").count(), header.split("\",\"").count());
        assert!(row.contains(&output.commitment().to_hex()));
        assert!(row.starts_with("\"1\",\"V0\",\"1234\","));
        // Either scalar, together with the other, gives away the wallet's spend key; neither may appear at all.
        assert!(!row.contains(&mask.to_hex()));
        assert!(!row.contains(&script_private_key.to_hex()));
        assert!(!row.contains("*hidden*"));
    }

    #[test]
    fn random_alphanumeric_is_the_requested_length_and_not_repeated() {
        let first = random_alphanumeric(32);
        let second = random_alphanumeric(32);
        assert_eq!(first.len(), 32);
        assert_eq!(second.len(), 32);
        assert!(first.chars().all(|c| c.is_ascii_alphanumeric()));
        // Two 32-character draws from a 62-symbol alphabet collide with probability 62^-32, i.e. about 1 in 10^57.
        // This is not a flaky assertion; it is the only one here that would catch a generator stubbed out to return a
        // constant, which is exactly the regression that would silently reinstate a fixed password.
        assert_ne!(first, second);
    }

    #[test]
    fn temp_wallet_dir_is_owner_only_and_removed_on_drop() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("temp-wallet");
        {
            let _guard = TempWalletDir::create(path.clone()).unwrap();
            assert!(path.is_dir());
            #[cfg(target_family = "unix")]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o700);
            }
            // The database (and anything else the wallet writes) must go with the directory.
            fs::write(path.join("console_wallet.db"), b"seed").unwrap();
        }
        assert!(!path.exists());
    }

    #[test]
    fn temp_wallet_dir_remove_deletes_the_directory_and_reports_success() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("temp-wallet");
        let guard = TempWalletDir::create(path.clone()).unwrap();
        fs::write(path.join("console_wallet.db"), b"seed").unwrap();

        guard.remove().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn temp_wallet_dir_is_never_created_over_an_existing_directory() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("temp-wallet");
        let _guard = TempWalletDir::create(path.clone()).unwrap();

        // A leftover directory must not be adopted - it could hold another run's seed database, or be planted.
        assert!(TempWalletDir::create(path).is_err());
    }

    #[test]
    fn temp_wallet_dir_is_removed_when_the_scope_exits_with_an_error() {
        let base = tempfile::tempdir().unwrap();
        let path = base.path().join("temp-wallet");

        fn fail(path: PathBuf) -> Result<(), CommandError> {
            let _guard = TempWalletDir::create(path)?;
            Err(CommandError::General("recovery failed".to_string()))
        }

        assert!(fail(path.clone()).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn make_it_rain_tx_count_handles_zero_and_fractional_inputs() {
        let cases: [(f64, Duration, f64, usize); 8] = [
            (25.0, Duration::ZERO, 25.0, 0),
            (0.01, Duration::from_secs(60), 0.01, 0),
            (0.0, Duration::from_secs(60), 0.01, 0),
            (f64::NAN, Duration::from_secs(60), 0.0, 0),
            (f64::INFINITY, Duration::from_secs(60), 250.0, 15000),
            (25.0, Duration::from_secs(10), 25.0, 250),
            (10.0, Duration::from_millis(500), 10.0, 5),
            (-500.0, Duration::from_secs(2), 250.0, 500),
        ];

        for (tps_in, duration, expected_tps, expected_count) in cases {
            let (tps, count) = make_it_rain_tx_count(tps_in, duration);
            assert_eq!(tps.to_bits(), expected_tps.to_bits());
            assert_eq!(count, expected_count);
        }
    }
}
