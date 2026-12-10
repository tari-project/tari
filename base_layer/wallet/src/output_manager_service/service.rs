// Copyright 2019. The Tari Project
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
    collections::{HashMap, HashSet},
    fmt,
    fmt::Display,
    ops::Range,
    sync::Arc,
};

use diesel::result::{DatabaseErrorKind, Error as DieselError};
use digest::Digest;
use futures::{StreamExt, pin_mut};
use log::*;
use minotari_ledger_wallet_common::common_types::LedgerKeyBranch;
use minotari_node_wallet_client::BaseNodeWalletClient;
use rand::{Rng, RngExt};
use sha2::Sha256;
use tari_common::configuration::Network;
use tari_common_types::{
    tari_address::{TariAddress, TariAddressFeatures},
    transaction::TxId,
    types::{
        BlockHash,
        CompressedCommitment,
        CompressedPublicKey,
        FixedHash,
        HashOutput,
        UncompressedCommitment,
        UncompressedPublicKey,
    },
};
use tari_crypto::commitment::HomomorphicCommitmentFactory;
use tari_script::{
    CompressedCheckSigSchnorrSignature,
    ExecutionStack,
    Opcode,
    StackItem,
    TariScript,
    htlc_script_parts,
    inputs,
    push_pubkey_script,
    script,
};
use tari_service_framework::reply_channel;
use tari_shutdown::ShutdownSignal;
use tari_transaction_components::{
    MicroMinotari,
    TransactionBuilder,
    TransactionBuilderError,
    consensus::ConsensusConstants,
    crypto_factories::CryptoFactories,
    fee::{Fee, addressed_output_memo, recipient_output_features_and_scripts_size},
    key_manager::{
        RecoveryProvenance,
        SerializedKeyString,
        TariKeyAndId,
        TariKeyId,
        error::{KeyManagerError, not_ours_if_invalid_key},
    },
    transaction_builder::{FinalizedTransaction, PendingOutput, RecipientKeys, RecipientSpec},
    transaction_components::{
        EncryptedData,
        KernelFeatures,
        OutputFeatures,
        OutputType,
        RangeProofType,
        Transaction,
        TransactionError,
        TransactionOutput,
        WalletOutput,
        WalletOutputBuilder,
        covenants::Covenant,
        memo_field::{MemoField, TxType},
        one_sided::{public_key_to_output_encryption_key, public_key_to_output_spending_key},
    },
    tx_outputs_to_tx_id,
    utxo_selection::branch_and_bound::{
        branch_and_bound_selector::SelectionResult,
        branch_bound_builder::BranchAndBoundUtxoSelectionBuilder,
    },
};
use tari_transaction_key_manager::legacy_key_manager::{
    LegacyTariKeyId,
    LegacyTransactionKeyManagerInterface,
    wallet_types::FeeType,
};
use tari_utilities::{ByteArray, hex::Hex};
use tokio::{sync::Mutex, time::Instant};

use crate::{
    base_node_service::handle::{BaseNodeEvent, BaseNodeServiceHandle},
    connectivity_service::WalletConnectivityInterface,
    output_manager_service::{
        RangeLimit,
        TRANSACTION_INPUTS_LIMIT,
        TRANSACTION_OUTPUTS_LIMIT,
        UtxoSelectionFilter,
        commitment_mask,
        config::OutputManagerServiceConfig,
        error::{OutputManagerError, OutputManagerProtocolError, OutputManagerStorageError},
        exclusive_spend::exclusively_spendable,
        exclusive_spend_migration::{ExclusiveSpendMigrationOutcome, run_exclusive_spend_migration},
        handle::{
            OutputManagerEvent,
            OutputManagerEventSender,
            OutputManagerRequest,
            OutputManagerResponse,
            RecoveredOutput,
        },
        input_selection::UtxoSelectionCriteria,
        invalid_mask_migration::{
            InvalidMaskMigrationError,
            InvalidMaskMigrationOutcome,
            InvalidOutputTransactionSink,
            MigrationFlagStore,
            run_invalid_mask_migration,
        },
        recovery::StandardUtxoRecoverer,
        resources::OutputManagerResources,
        storage::{
            OutputSource,
            OutputStatus,
            database::{OutputBackendQuery, OutputManagerBackend, OutputManagerDatabase},
            models::{DbWalletOutput, KnownOneSidedPaymentScript, SpendingPriority},
            sqlite_db::{CoinBucket, ReceivedOutputInfoForBatch, SpentOutputInfoForBatch},
        },
        tasks::TxoValidationTask,
    },
    utxo_scanner_service::handle::{UtxoScannerEvent, UtxoScannerHandle},
};

const LOG_TARGET: &str = "wallet::output_manager_service";

/// The parts of an externally supplied validation state fix that may be applied, see
/// `OutputManagerService::filter_validation_fixes`.
#[derive(Default)]
struct FilteredValidationFixes {
    mined: Vec<ReceivedOutputInfoForBatch>,
    /// Commitments of mined updates whose output was read in a revivable status
    mined_revivable: Vec<CompressedCommitment>,
    spent: Vec<SpentOutputInfoForBatch>,
    unspent: Vec<(FixedHash, bool)>,
    /// Hashes of unspent updates whose output was read in a revivable status
    unspent_revivable: Vec<FixedHash>,
}

/// This service will manage a wallet's available outputs and the key manager that produces the keys for these outputs.
/// The service will assemble transactions to be sent from the wallets available outputs and provide keys to receive
/// outputs. When the outputs are detected on the blockchain the Transaction service will call this Service to confirm
/// them to be moved to the spent and unspent output lists respectively.
pub struct OutputManagerService<TBackend, TWalletConnectivity, TKeyManagerInterface> {
    resources: OutputManagerResources<TBackend, TWalletConnectivity, TKeyManagerInterface>,
    request_stream: Option<
        reply_channel::Receiver<
            OutputManagerRequest,
            Result<OutputManagerResponse<TKeyManagerInterface>, OutputManagerError>,
        >,
    >,
    base_node_service: BaseNodeServiceHandle,
    validation_in_progress: Arc<Mutex<()>>,
    /// Where the one-off commitment mask migration records completion. `None` skips the migration.
    migration_flag_store: Option<Arc<dyn MigrationFlagStore>>,
    /// Where the migration cancels transactions coupled to outputs with a wrong value. `None` leaves them untouched.
    invalid_output_tx_sink: Option<Arc<dyn InvalidOutputTransactionSink>>,
}

impl<TBackend, TWalletConnectivity, TKeyManagerInterface>
    OutputManagerService<TBackend, TWalletConnectivity, TKeyManagerInterface>
where
    TBackend: OutputManagerBackend + 'static,
    TWalletConnectivity: WalletConnectivityInterface,
    TKeyManagerInterface: LegacyTransactionKeyManagerInterface,
{
    pub async fn new(
        config: OutputManagerServiceConfig,
        request_stream: reply_channel::Receiver<
            OutputManagerRequest,
            Result<OutputManagerResponse<TKeyManagerInterface>, OutputManagerError>,
        >,
        db: OutputManagerDatabase<TBackend>,
        event_publisher: OutputManagerEventSender,
        factories: CryptoFactories,
        consensus_constants: ConsensusConstants,
        shutdown_signal: ShutdownSignal,
        base_node_service: BaseNodeServiceHandle,
        network: Network,
        connectivity: TWalletConnectivity,
        key_manager: TKeyManagerInterface,
        utxo_scanner_handle: UtxoScannerHandle,
    ) -> Result<Self, OutputManagerError> {
        let view_key = key_manager.get_view_key();
        let spend_key = key_manager.get_spend_key();
        let one_sided_tari_address = TariAddress::new_dual_address(
            view_key.pub_key.clone(),
            spend_key.pub_key.clone(),
            network,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )?;
        let resources = OutputManagerResources {
            config,
            db,
            factories,
            connectivity,
            event_publisher,
            key_manager,
            consensus_constants,
            shutdown_signal,
            one_sided_tari_address,
            utxo_scanner_handle,
            network,
        };

        Ok(Self {
            resources,
            request_stream: Some(request_stream),
            base_node_service,
            validation_in_progress: Arc::new(Mutex::new(())),
            migration_flag_store: None,
            invalid_output_tx_sink: None,
        })
    }

    /// Run the one-off commitment mask migration at the start of [`Self::start`], recording completion in `store`.
    #[must_use]
    pub fn with_migration_flag_store(mut self, store: Arc<dyn MigrationFlagStore>) -> Self {
        self.migration_flag_store = Some(store);
        self
    }

    /// Let the commitment mask migration cancel the transactions coupled to outputs whose value is wrong.
    #[must_use]
    pub fn with_invalid_output_tx_sink(mut self, sink: Arc<dyn InvalidOutputTransactionSink>) -> Self {
        self.invalid_output_tx_sink = Some(sink);
        self
    }

    /// Run a one-off output migration to completion on a blocking thread (its scan is CPU-bound). Called before the
    /// request loop starts, so no TXO validation task (they are only started from the loop) can overlap it and
    /// overwrite its result. `None` if no flag store is configured or it failed; failure is logged and retried on the
    /// next start.
    async fn run_blocking_migration<T, F>(&self, name: &'static str, migration: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce(
                &dyn MigrationFlagStore,
                Option<&dyn InvalidOutputTransactionSink>,
                &OutputManagerDatabase<TBackend>,
                &TKeyManagerInterface,
            ) -> Result<T, InvalidMaskMigrationError>
            + Send
            + 'static,
    {
        let Some(store) = self.migration_flag_store.clone() else {
            debug!(target: LOG_TARGET, "No migration flag store configured, skipping {name}");
            return None;
        };
        let tx_sink = self.invalid_output_tx_sink.clone();
        let db = self.resources.db.clone();
        let key_manager = self.resources.key_manager.clone();
        match tokio::task::spawn_blocking(move || migration(store.as_ref(), tx_sink.as_deref(), &db, &key_manager))
            .await
        {
            Ok(Ok(outcome)) => Some(outcome),
            Ok(Err(e)) => {
                error!(target: LOG_TARGET, "{name} failed, it will be retried on the next start: {e}");
                None
            },
            Err(e) => {
                error!(target: LOG_TARGET, "{name} task failed, it will be retried on the next start: {e}");
                None
            },
        }
    }

    /// Run the one-off commitment mask migration (see `invalid_mask_migration`).
    async fn run_invalid_mask_migration(&self) {
        let outcome = self
            .run_blocking_migration("Commitment mask migration", |store, tx_sink, db, key_manager| {
                run_invalid_mask_migration(store, tx_sink, db, key_manager)
            })
            .await;
        match outcome {
            Some(InvalidMaskMigrationOutcome::Completed(summary)) if summary.marked_invalid > 0 => {
                warn!(
                    target: LOG_TARGET,
                    "Commitment mask migration marked {} output(s) Invalid ({} mask mismatch(es), {} verification \
                     error(s), {} scanned)",
                    summary.marked_invalid,
                    summary.mask_mismatches,
                    summary.verification_errors,
                    summary.scanned
                );
            },
            Some(InvalidMaskMigrationOutcome::Incomplete(summary)) => {
                error!(
                    target: LOG_TARGET,
                    "Commitment mask migration: outputs done ({} marked Invalid), but {} coupled transaction \
                     cancellation(s) failed and will be retried on the next start",
                    summary.marked_invalid,
                    summary.reconciliation_errors
                );
            },
            _ => {},
        }
    }

    /// Run the one-off exclusive spend migration (see `exclusive_spend_migration`).
    async fn run_exclusive_spend_migration(&self) {
        let outcome = self
            .run_blocking_migration("Exclusive spend migration", |store, tx_sink, db, key_manager| {
                run_exclusive_spend_migration(store, tx_sink, db, key_manager)
            })
            .await;
        match outcome {
            Some(ExclusiveSpendMigrationOutcome::Completed(summary)) if summary.marked_invalid > 0 => {
                warn!(
                    target: LOG_TARGET,
                    "Exclusive spend migration marked {} output(s) Invalid ({} with a covenant, {} with a script not \
                     bound to the wallet, {} of a type the wallet does not receive funds in)",
                    summary.marked_invalid,
                    summary.covenants,
                    summary.scripts_not_bound_to_wallet,
                    summary.output_types
                );
            },
            Some(ExclusiveSpendMigrationOutcome::Incomplete(summary)) => {
                error!(
                    target: LOG_TARGET,
                    "Exclusive spend migration: outputs done ({} marked Invalid), but {} transaction cancellation(s) \
                     failed and will be retried on the next start",
                    summary.marked_invalid,
                    summary.reconciliation_errors
                );
            },
            _ => {},
        }
    }

    pub fn clear_short_term_encumberances(&self) -> Result<(), OutputManagerError> {
        self.resources
            .db
            .clear_short_term_encumberances()
            .map_err(OutputManagerError::from)
    }

    pub async fn start(mut self) -> Result<(), OutputManagerError> {
        let request_stream = self
            .request_stream
            .take()
            .expect("OutputManagerService initialized without request_stream")
            .fuse();
        pin_mut!(request_stream);

        let mut shutdown = self.resources.shutdown_signal.clone();

        let mut base_node_service_event_stream = self.base_node_service.get_event_stream();

        let mut utxo_scanner_events = self.resources.utxo_scanner_handle.get_event_receiver();

        debug!(target: LOG_TARGET, "Output Manager Service started");
        // Outputs marked as shorttermencumbered are not yet stored as transactions in the TMS, so lets clear them
        self.resources.db.clear_short_term_encumberances()?;

        // One-off: mark outputs whose commitment does not open to their stored value and mask as Invalid. Awaited
        // before the request loop so that it is serialised ahead of every TXO validation task.
        self.run_invalid_mask_migration().await;
        // One-off: mark outputs the wallet cannot spend alone as Invalid, for the same reason and in the same place
        self.run_exclusive_spend_migration().await;

        // Spawn a background task that converts any legacy key-id strings still stored in the output table to the
        // current format. This runs without blocking service startup - the main event loop below processes requests
        // concurrently while the migration works through the table in batches.
        tokio::spawn(migrate_legacy_output_keys(self.resources.clone()));

        loop {
            tokio::select! {
                event = base_node_service_event_stream.recv() => {
                    match event {
                        Ok(msg) => self.handle_base_node_service_event(msg),
                        Err(e) => debug!(target: LOG_TARGET, "Lagging read on base node event broadcast channel: {e}"),
                    }
                },
                event = utxo_scanner_events.recv() => {
                    match event {
                        Ok(msg) => self.handle_utxo_scanner_service_event(msg),
                        Err(e) => debug!(target: LOG_TARGET, "Lagging read on utxo scanner event broadcast channel: {e}"),
                    }
                },
                Some(request_context) = request_stream.next() => {
                    let (request, reply_tx) = request_context.split();
                    let response = self.handle_request(request).await.inspect_err(|e| {
                        warn!(target: LOG_TARGET, "Error handling request: {e:?}");
                    });
                    let _result = reply_tx.send(response).inspect_err(|_| {
                        warn!(target: LOG_TARGET, "Failed to send reply");
                    });
                },
                _ = shutdown.wait() => {
                    info!(target: LOG_TARGET, "Output manager service shutting down because it received the shutdown signal");
                    break;
                }
            }
        }
        info!(target: LOG_TARGET, "Output Manager Service ended");
        Ok(())
    }

    /// This handler is called when the Service executor loops receives an API request
    #[allow(clippy::too_many_lines)]
    async fn handle_request(
        &mut self,
        request: OutputManagerRequest,
    ) -> Result<OutputManagerResponse<TKeyManagerInterface>, OutputManagerError> {
        trace!(target: LOG_TARGET, "Handling Service Request: {request}");
        match request {
            OutputManagerRequest::AddOutput((uo, spend_priority)) => self
                .add_output(None, *uo, spend_priority)
                .map(|_| OutputManagerResponse::OutputAdded),
            OutputManagerRequest::AddOutputWithTxId((tx_id, uo, spend_priority)) => self
                .add_output(Some(tx_id), *uo, spend_priority)
                .map(|_| OutputManagerResponse::OutputAdded),
            OutputManagerRequest::EncumberAggregateUtxo {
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
            } => {
                self.encumber_aggregate_utxo(
                    fee_per_gram,
                    expected_commitment,
                    script_input_shares,
                    script_signature_public_nonces,
                    sender_offset_public_key_shares,
                    metadata_ephemeral_public_key_shares,
                    dh_shared_secret_shares,
                    recipient_address,
                    payment_id,
                    original_maturity,
                    RangeProofType::BulletProofPlus,
                    0.into(),
                    use_output,
                )
                .await
            },
            OutputManagerRequest::SpendBackupPreMineUtxo {
                fee_per_gram,
                output_hash,
                expected_commitment,
                recipient_address,
            } => self
                .spend_backup_pre_mine_utxo(
                    fee_per_gram,
                    output_hash,
                    expected_commitment,
                    recipient_address,
                    MemoField::new_open(output_hash.to_vec(), TxType::PaymentToOther)
                        .map_err(|e| OutputManagerError::ServiceError(format!("Invalid payment ID: {e}")))?,
                    0,
                    RangeProofType::BulletProofPlus,
                    0.into(),
                )
                .await
                .map(OutputManagerResponse::SpendBackupPreMineUtxo),
            OutputManagerRequest::AddUnvalidatedOutput((tx_id, uo, spend_priority)) => self
                .add_unvalidated_output(tx_id, *uo, spend_priority)
                .map(|_| OutputManagerResponse::OutputAdded),
            OutputManagerRequest::UpdateOutputMetadataSignature(uo) => self
                .update_output_metadata_signature(*uo)
                .map(|_| OutputManagerResponse::OutputMetadataSignatureUpdated),
            OutputManagerRequest::GetBalance => {
                let current_tip_for_time_lock_calculation = self.resources.db.get_last_scanned_height()?;
                self.get_balance(current_tip_for_time_lock_calculation)
                    .map(OutputManagerResponse::Balance)
            },
            OutputManagerRequest::GetCoinBuckets { ranges } => {
                let current_tip_for_time_lock_calculation = self.resources.db.get_last_scanned_height()?;
                self.count_outputs_in_ranges(ranges, current_tip_for_time_lock_calculation)
                    .map(OutputManagerResponse::GetCoinBuckets)
            },
            OutputManagerRequest::GetBalancePaymentId(payment_id) => {
                let current_tip_for_time_lock_calculation = self.resources.db.get_last_scanned_height()?;
                self.get_balance_payment_id(current_tip_for_time_lock_calculation, payment_id)
                    .map(OutputManagerResponse::Balance)
            },
            OutputManagerRequest::GetTransactionBuilder {
                tx_id,
                amount,
                selection_criteria,
                output_features,
                fee_per_gram,
                script,
                covenant,
                memo,
                required_change,
            } => self
                .prepare_transaction_to_send(
                    tx_id,
                    amount,
                    selection_criteria,
                    fee_per_gram,
                    *output_features,
                    script,
                    covenant,
                    memo,
                    required_change,
                )
                .map(|tx_builder| OutputManagerResponse::TransactionBuilderToSend(Box::new(tx_builder))),
            OutputManagerRequest::GetReplacementTransactionBuilder {
                tx_id,
                replacing,
                inputs,
                fee_per_gram,
            } => self
                .prepare_replacement_transaction_to_send(tx_id, replacing, &inputs, fee_per_gram)
                .map(|tx_builder| OutputManagerResponse::TransactionBuilderToSend(Box::new(tx_builder))),
            OutputManagerRequest::GetTransactionBuilderRangeLimitedCoinJoin {
                tx_id,
                selection_criteria,
                output_features,
                fee,
                script,
                covenant,
                memo,
            } => self
                .prepare_range_limited_coin_join_transaction_to_send(
                    tx_id,
                    selection_criteria,
                    fee,
                    *output_features,
                    script,
                    covenant,
                    memo,
                )
                .await
                .map(|tx_builder| OutputManagerResponse::TransactionBuilderToSend(Box::new(tx_builder))),
            OutputManagerRequest::PrepareSweepToRecipient {
                tx_id,
                commitments,
                fee,
                memo,
            } => self
                .prepare_sweep_to_recipient(tx_id, commitments, fee, memo)
                .map(|tx_builder| OutputManagerResponse::TransactionBuilderToSend(Box::new(tx_builder))),
            OutputManagerRequest::CreatePayToSelfTransaction {
                amount,
                selection_criteria,
                output_features,
                fee_per_gram,
                lock_height,
                payment_id,
                minimum_value_promise,
            } => self
                .create_pay_to_self_transaction(
                    amount,
                    selection_criteria,
                    *output_features,
                    fee_per_gram,
                    lock_height,
                    payment_id,
                    minimum_value_promise,
                )
                .map(OutputManagerResponse::PayToSelfTransaction),
            OutputManagerRequest::FeeEstimate {
                amount,
                selection_criteria,
                fee_per_gram,
                num_kernels,
                num_outputs,
            } => self
                .fee_estimate(amount, selection_criteria, fee_per_gram, num_kernels, num_outputs)
                .map(|(fee, input_count_selected, change)| {
                    OutputManagerResponse::FeeEstimate(fee, input_count_selected, change)
                }),
            OutputManagerRequest::ConfirmPendingTransaction {
                tx_id,
                tx_id_update,
                replacing,
                change_outputs,
            } => {
                let change_outputs = change_outputs.unwrap_or(Vec::new());
                self.confirm_encumberance(tx_id, tx_id_update, replacing, change_outputs)
                    .map(|_| OutputManagerResponse::PendingTransactionConfirmed)
            },
            OutputManagerRequest::EncumberOutputs { tx_id, commitments } => self
                .encumber_outputs(tx_id, &commitments)
                .map(|_| OutputManagerResponse::OutputsEncumbered),
            OutputManagerRequest::CancelPendingTransaction(tx_id) => self
                .cancel_pending_transaction(tx_id)
                .map(|_| OutputManagerResponse::TransactionCancelled),
            OutputManagerRequest::ReleaseUnrecordedTransaction(tx_id) => self
                .release_unrecorded_transaction(tx_id)
                .map(|_| OutputManagerResponse::TransactionCancelled),
            OutputManagerRequest::CancelCompletedTransaction(tx_id) => self
                .cancel_completed_transaction(tx_id)
                .map(|_| OutputManagerResponse::TransactionCancelled),
            OutputManagerRequest::GetSpentOutputs => {
                let outputs = self.fetch_spent_outputs()?;
                Ok(OutputManagerResponse::SpentOutputs(outputs))
            },
            OutputManagerRequest::GetUnspentOutputs => {
                let outputs = self.fetch_unspent_outputs()?;
                Ok(OutputManagerResponse::UnspentOutputs(outputs))
            },
            OutputManagerRequest::GetOutputsByQuery(query) => {
                let outputs = self.fetch_outputs_by_query(query)?;
                Ok(OutputManagerResponse::Outputs(outputs))
            },
            OutputManagerRequest::ValidateTxos => {
                self.validate_outputs().map(OutputManagerResponse::TxoValidationStarted)
            },
            OutputManagerRequest::RevalidateTxos => self
                .revalidate_outputs()
                .map(OutputManagerResponse::TxoValidationStarted),
            OutputManagerRequest::GetInvalidOutputs => {
                let outputs = self.fetch_invalid_outputs()?.into_iter().map(|v| v.into()).collect();
                Ok(OutputManagerResponse::InvalidOutputs(outputs))
            },
            OutputManagerRequest::GetManyOutputs { outputs } => {
                let outputs = self.fetch_many_outputs(&outputs)?;
                Ok(OutputManagerResponse::Outputs(outputs))
            },
            OutputManagerRequest::GetOutputsByCommitments(commitments) => {
                let outputs = self.fetch_outputs_by_commitments(&commitments)?;
                Ok(OutputManagerResponse::Outputs(outputs))
            },
            OutputManagerRequest::UpdateOutputValidationState {
                mined_updates,
                spent_updates,
                unmined_invalid,
                unspent_updates,
            } => {
                let fixes = self.filter_validation_fixes(mined_updates, spent_updates, unspent_updates)?;
                if !fixes.mined.is_empty() {
                    self.resources
                        .db
                        .set_received_outputs_mined_height_and_statuses_guarded(fixes.mined, fixes.mined_revivable)?;
                }
                if !fixes.spent.is_empty() {
                    self.resources.db.mark_outputs_as_spent(fixes.spent)?;
                }
                if !unmined_invalid.is_empty() {
                    self.resources.db.set_outputs_to_unmined_and_invalid(unmined_invalid)?;
                }
                if !fixes.unspent.is_empty() {
                    self.resources
                        .db
                        .mark_outputs_as_unspent_guarded(fixes.unspent, fixes.unspent_revivable)?;
                }
                Ok(OutputManagerResponse::OutputValidationStateUpdated)
            },
            OutputManagerRequest::PreviewCoinJoin((commitments, fee_per_gram)) => {
                Ok(OutputManagerResponse::CoinPreview(
                    self.preview_coin_join_with_commitments(commitments, fee_per_gram)
                        .await?,
                ))
            },
            OutputManagerRequest::ScrapeWallet { fee_per_gram } => self.scrape_wallet(fee_per_gram).map(|batches| {
                OutputManagerResponse::TransactionBuildersToSend(
                    batches
                        .into_iter()
                        .map(|(tx_id, builder)| (tx_id, Box::new(builder)))
                        .collect(),
                )
            }),

            OutputManagerRequest::PreviewCoinSplitEven((commitments, number_of_splits, fee_per_gram)) => {
                Ok(OutputManagerResponse::CoinPreview(
                    self.preview_coin_split_with_commitments_no_amount(commitments, number_of_splits, fee_per_gram)?,
                ))
            },
            OutputManagerRequest::CreateCoinSplit((commitments, amount_per_split, split_count, fee_per_gram)) => {
                if commitments.is_empty() {
                    self.create_coin_split_auto(Some(amount_per_split), split_count, fee_per_gram)
                        .map(OutputManagerResponse::Transaction)
                } else {
                    self.create_coin_split_with_commitments(
                        commitments,
                        Some(amount_per_split),
                        split_count,
                        fee_per_gram,
                    )
                    .map(OutputManagerResponse::Transaction)
                }
            },
            OutputManagerRequest::CreateCoinSplitEven((commitments, split_count, fee_per_gram)) => {
                if commitments.is_empty() {
                    self.create_coin_split_auto(None, split_count, fee_per_gram)
                        .map(OutputManagerResponse::Transaction)
                } else {
                    self.create_coin_split_with_commitments(commitments, None, split_count, fee_per_gram)
                        .map(OutputManagerResponse::Transaction)
                }
            },
            OutputManagerRequest::CreateCoinJoin {
                commitments,
                fee_per_gram,
                payment_id,
            } => self
                .create_coin_join(commitments, fee_per_gram, payment_id)
                .map(OutputManagerResponse::Transaction),

            OutputManagerRequest::ScanForRecoverableOutputs(outputs) => {
                StandardUtxoRecoverer::new(self.resources.key_manager.clone(), self.resources.db.clone())
                    .scan_and_recover_outputs(outputs)
                    .await
                    .map(OutputManagerResponse::RewoundOutputs)
            },
            OutputManagerRequest::ScanOutputs(outputs) => self
                .scan_outputs_for_one_sided_payments(outputs)
                .map(OutputManagerResponse::ScanOutputs),
            OutputManagerRequest::ScanOutputsForMultisig(outputs) => self
                .scan_outputs_for_multisig(outputs)
                .map(OutputManagerResponse::ScanOutputs),
            OutputManagerRequest::AddKnownOneSidedPaymentScript(known_script) => self
                .add_known_script(known_script)
                .map(|_| OutputManagerResponse::AddKnownOneSidedPaymentScript),
            OutputManagerRequest::ReinstateCancelledInboundTx(tx_id) => self
                .reinstate_cancelled_inbound_transaction_outputs(tx_id)
                .map(|_| OutputManagerResponse::ReinstatedCancelledInboundTx),
            OutputManagerRequest::CreateOutputWithFeatures { value, features } => {
                let wallet_output = self.create_output_with_features(value, *features)?;
                Ok(OutputManagerResponse::CreateOutputWithFeatures {
                    output: Box::new(wallet_output),
                })
            },

            OutputManagerRequest::CreateClaimShaAtomicSwapTransaction(output_hash, pre_image, fee_per_gram) => {
                self.claim_sha_atomic_swap_with_hash(output_hash, pre_image, fee_per_gram)
                    .await
            },
            OutputManagerRequest::CreateHtlcRefundTransaction(output, fee_per_gram) => self
                .create_htlc_refund_transaction(output, fee_per_gram)
                .map(OutputManagerResponse::ClaimHtlcTransaction),
            OutputManagerRequest::GetOutputInfoByTxId(tx_id) => {
                let output_statuses_by_tx_id = self.get_output_info_by_tx_id(tx_id)?;
                Ok(OutputManagerResponse::OutputInfoByTxId(output_statuses_by_tx_id))
            },
            OutputManagerRequest::FetchOutputsByTxId(tx_id) => {
                let outputs = self
                    .resources
                    .db
                    .fetch_outputs_by_tx_id(tx_id, &self.resources.key_manager)?;
                Ok(OutputManagerResponse::Outputs(outputs))
            },

            OutputManagerRequest::FetchUnspentOutputs(hashes) => {
                let mut outputs = Vec::new();
                for hash in hashes {
                    if let Some(output) = self.fetch_unspent_outputs_from_node(hash).await? {
                        outputs.push(output);
                    }
                }
                Ok(OutputManagerResponse::FetchUnspentOutputs(outputs))
            },
            OutputManagerRequest::ClearShortTermEncumberances => self
                .clear_short_term_encumberances()
                .map(|_| OutputManagerResponse::ClearShortTermEncumberances),
        }
    }

    fn get_output_info_by_tx_id(&self, tx_id: TxId) -> Result<OutputInfoByTxId, OutputManagerError> {
        let outputs = self
            .resources
            .db
            .fetch_outputs_by_tx_id(tx_id, &self.resources.key_manager)?;
        let statuses = outputs.clone().into_iter().map(|uo| uo.status).collect();
        // We need the maximum mined height and corresponding block hash (faux transactions outputs can have different
        // mined heights)
        let (mut last_height, mut max_mined_height, mut block_hash) = (0u64, None, None);
        for uo in outputs {
            if let Some(height) = uo.mined_height &&
                last_height < height
            {
                last_height = height;
                max_mined_height = uo.mined_height;
                block_hash = uo.mined_in_block;
            }
        }
        Ok(OutputInfoByTxId {
            statuses,
            mined_height: max_mined_height,
            block_hash,
        })
    }

    async fn claim_sha_atomic_swap_with_hash(
        &mut self,
        output_hash: HashOutput,
        pre_image: CompressedPublicKey,
        fee_per_gram: MicroMinotari,
    ) -> Result<OutputManagerResponse<TKeyManagerInterface>, OutputManagerError> {
        let output = self
            .fetch_unspent_outputs_from_node(output_hash)
            .await?
            .ok_or_else(|| {
                OutputManagerError::BaseNodeClientError(format!("No output found for hash {}", output_hash.to_hex()))
            })?;
        if output.hash() != output_hash {
            return Err(OutputManagerError::BaseNodeClientError(format!(
                "Base node returned output {} for requested hash {}",
                output.hash().to_hex(),
                output_hash.to_hex()
            )));
        }

        self.create_claim_sha_atomic_swap_transaction(output, pre_image, fee_per_gram)
            .map(OutputManagerResponse::ClaimHtlcTransaction)
    }

    fn handle_utxo_scanner_service_event(&mut self, event: UtxoScannerEvent) {
        match event {
            UtxoScannerEvent::ScanningRoundFailed { .. } => {},
            UtxoScannerEvent::Progress { .. } => {},
            UtxoScannerEvent::Completed { .. } => {
                let _id = self.validate_outputs().inspect_err(|e| {
                    warn!(target: LOG_TARGET, "Error validating  txos: {e:?}");
                });
            },
        }
    }

    fn handle_base_node_service_event(&mut self, event: Arc<BaseNodeEvent>) {
        match (*event).clone() {
            BaseNodeEvent::BaseNodeStateChanged(_state) => {
                trace!(
                    target: LOG_TARGET,
                    "Received Base Node State Change but no block changes"
                );
            },
        }
    }

    #[allow(clippy::too_many_lines)]
    fn validate_outputs(&mut self) -> Result<u64, OutputManagerError> {
        let id = rand::rng().next_u64();
        let txo_validation = TxoValidationTask::new(
            id,
            self.resources.db.clone(),
            self.resources.connectivity.clone(),
            self.resources.event_publisher.clone(),
            self.resources.config.clone(),
            self.resources.key_manager.clone(),
        );

        let mut shutdown = self.resources.shutdown_signal.clone();
        let event_publisher = self.resources.event_publisher.clone();
        let validation_in_progress = self.validation_in_progress.clone();
        let mut utxo_scanner_service_event_stream = self.resources.utxo_scanner_handle.get_event_receiver();
        let mut num_resets = 0usize;
        tokio::spawn(async move {
            // Note: We do not want the validation task to be queued
            let mut _lock = match validation_in_progress.try_lock() {
                Ok(val) => val,
                _ => {
                    if let Err(e) = event_publisher.send(Arc::new(OutputManagerEvent::TxoValidationAlreadyBusy(id))) {
                        debug!(
                            target: LOG_TARGET,
                            "Error sending event because there are no subscribers: {e:?}"
                        );
                    }
                    debug!(
                        target: LOG_TARGET,
                        "UTXO Validation Protocol (Id: {id}) spawned while a previous protocol was busy, ignored"
                    );
                    return;
                },
            };
            'outer: loop {
                let local_run = txo_validation.clone();
                let exec_fut = local_run.execute();
                tokio::pin!(exec_fut);
                loop {
                    tokio::select! {
                        result = &mut exec_fut => {
                            match result {
                                Ok(id) => {
                                    info!(
                                        target: LOG_TARGET,
                                        "UTXO Validation Protocol (Id: {id}) completed successfully"
                                    );
                                    return;
                                },
                                Err(OutputManagerProtocolError { id, error }) => {
                                    warn!(
                                        target: LOG_TARGET,
                                        "Error completing UTXO Validation Protocol (Id: {id}): {error}"
                                    );
                                    let event_payload = match error {
                                        OutputManagerError::InconsistentBaseNodeDataError(_) |
                                        OutputManagerError::BaseNodeChanged |
                                        OutputManagerError::Shutdown |
                                        OutputManagerError::RpcError(_) =>
                                            OutputManagerEvent::TxoValidationCommunicationFailure(id),
                                        _ => OutputManagerEvent::TxoValidationInternalFailure(id),
                                    };
                                    if let Err(e) = event_publisher.send(Arc::new(event_payload)) {
                                        debug!(
                                            target: LOG_TARGET,
                                            "Error sending event because there are no subscribers: {e:?}"
                                        );
                                    }

                                    return;
                                },
                            }
                        },
                        _ = shutdown.wait() => {
                            debug!(target: LOG_TARGET, "TXO Validation Protocol (Id: {id}) shutting down because the system \
                                is shutting down");
                            return;
                        },
                        event = utxo_scanner_service_event_stream.recv() => {
                            if let Ok(UtxoScannerEvent::Completed{..}) = event {
                                num_resets = num_resets.saturating_add(1);
                                debug!(target: LOG_TARGET, "TXO Validation Protocol (Id: {id}) resetting because base node height changed");
                                // We limit the number of resets to avoid infinite loops, if the block validation takes longer than new blocks coming in, we want to at least finish the validation
                                if num_resets < 1{
                                    continue 'outer;
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok(id)
    }

    /// Filter externally supplied validation fixes (the console / gRPC "validate outputs" command):
    /// - a mined or unspent update is dropped if the output's commitment does not open to its stored value and mask,
    ///   whatever its current status, since both move it into a spendable status;
    /// - a spent update is dropped for an Invalid output that fails the check, so it cannot be laundered through Spent
    ///   and a later reorg back into a spendable status.
    ///
    /// Updates for outputs that do not exist pass through so the storage layer reports them as before; any other
    /// failure to load an output is returned as an error and nothing is applied. Also returns, for the guarded writes,
    /// the outputs that were read in a revivable status and so may overwrite a row that is Invalid at write time.
    fn filter_validation_fixes(
        &self,
        mined_updates: Vec<ReceivedOutputInfoForBatch>,
        spent_updates: Vec<SpentOutputInfoForBatch>,
        unspent_updates: Vec<(FixedHash, bool)>,
    ) -> Result<FilteredValidationFixes, OutputManagerError> {
        const CONTEXT: &str = "Output validation state update";
        let key_manager = &self.resources.key_manager;
        let fetch = |commitment: &CompressedCommitment| -> Result<Option<DbWalletOutput>, OutputManagerError> {
            match self.resources.db.fetch_by_commitment(commitment.clone(), key_manager) {
                Ok(output) => Ok(Some(output)),
                Err(OutputManagerStorageError::ValueNotFound) => Ok(None),
                Err(e) => Err(e.into()),
            }
        };

        let mut fixes = FilteredValidationFixes::default();
        for update in mined_updates {
            match fetch(&update.commitment)? {
                Some(output) if commitment_mask::blocks_revival(key_manager, &output, CONTEXT) => {},
                Some(output) => {
                    if commitment_mask::is_revivable_status(output.status) {
                        fixes.mined_revivable.push(output.commitment);
                    }
                    fixes.mined.push(update);
                },
                None => fixes.mined.push(update),
            }
        }

        for update in spent_updates {
            match fetch(&update.commitment)? {
                Some(output)
                    if output.status == OutputStatus::Invalid &&
                        commitment_mask::blocks_revival(key_manager, &output, CONTEXT) => {},
                _ => fixes.spent.push(update),
            }
        }

        let unspent_hashes: HashSet<FixedHash> = unspent_updates.iter().map(|(hash, _)| *hash).collect();
        if !unspent_hashes.is_empty() {
            let outputs = self
                .resources
                .db
                .fetch_many_outputs(&unspent_hashes.iter().copied().collect::<Vec<_>>(), key_manager)?;
            if outputs.len() != unspent_hashes.len() {
                // As the unguarded update did: every output to mark unspent must exist
                return Err(OutputManagerStorageError::ValuesNotFound.into());
            }
            let mut blocked = HashSet::new();
            for output in &outputs {
                if commitment_mask::blocks_revival(key_manager, output, CONTEXT) {
                    blocked.insert(output.hash);
                } else if commitment_mask::is_revivable_status(output.status) {
                    fixes.unspent_revivable.push(output.hash);
                } else {
                    // Mask verifies and the row is not Invalid: the plain guarded update applies
                }
            }
            fixes.unspent = unspent_updates
                .into_iter()
                .filter(|(hash, _)| !blocked.contains(hash))
                .collect();
        }

        Ok(fixes)
    }

    fn revalidate_outputs(&mut self) -> Result<u64, OutputManagerError> {
        self.resources.db.set_outputs_to_be_revalidated()?;
        self.validate_outputs()
    }

    /// Add a key manager recoverable output to the outputs table and mark it as `Unspent`.
    pub fn add_output(
        &mut self,
        tx_id: Option<TxId>,
        output: WalletOutput,
        spend_priority: Option<SpendingPriority>,
    ) -> Result<(), OutputManagerError> {
        debug!(
            target: LOG_TARGET,
            "Add output of value {} to Output Manager", output.value()
        );

        let output = DbWalletOutput::from_wallet_output(output, spend_priority, OutputSource::default(), tx_id, None);
        debug!(
            target: LOG_TARGET,
            "saving output of hash {} to Output Manager",
            output.hash.to_hex()
        );
        match tx_id {
            None => self
                .resources
                .db
                .add_unspent_output(output, &self.resources.key_manager)?,
            Some(t) => self
                .resources
                .db
                .add_unspent_output_with_tx_id(t, output, &self.resources.key_manager)?,
        }
        Ok(())
    }

    /// Add a user-imported output to the outputs table and marks is as `EncumberedToBeReceived`. This is so that it
    /// will require a successful validation to confirm that it indeed spendable.
    pub fn add_unvalidated_output(
        &mut self,
        tx_id: TxId,
        output: WalletOutput,
        spend_priority: Option<SpendingPriority>,
    ) -> Result<(), OutputManagerError> {
        debug!(
            target: LOG_TARGET,
            "Add unvalidated output of value {} to Output Manager with TxId {}", output.value(), tx_id
        );
        let output =
            DbWalletOutput::from_wallet_output(output, spend_priority, OutputSource::Imported, Some(tx_id), None);
        trace!(target: LOG_TARGET, "TxId: {tx_id}, {output:?}");
        self.resources.db.add_unvalidated_output(tx_id, output)?;

        // Because we added new outputs, let try to trigger a validation for them
        self.validate_outputs()?;
        Ok(())
    }

    /// Update an output's metadata signature, akin to 'finalize output'
    pub fn update_output_metadata_signature(&mut self, output: TransactionOutput) -> Result<(), OutputManagerError> {
        self.resources.db.update_output_metadata_signature(output)?;
        Ok(())
    }

    fn create_output_with_features(
        &mut self,
        value: MicroMinotari,
        features: OutputFeatures,
    ) -> Result<WalletOutputBuilder, OutputManagerError> {
        let (commitment_mask_key, script_key) = self.resources.key_manager.get_next_commitment_mask_and_script_key()?;
        let input_data = ExecutionStack::default();
        let script = TariScript::default();

        Ok(WalletOutputBuilder::new(value, commitment_mask_key.key_id)
            .with_features(features)
            .with_script(script)
            .with_input_data(input_data)
            .with_script_key(script_key.key_id))
    }

    fn get_balance(&self, current_tip_for_time_lock_calculation: Option<u64>) -> Result<Balance, OutputManagerError> {
        let balance = self.resources.db.get_balance(current_tip_for_time_lock_calculation)?;
        trace!(target: LOG_TARGET, "Balance: {balance:?}");
        Ok(balance)
    }

    fn count_outputs_in_ranges(
        &self,
        ranges: Vec<Range<u64>>,
        tip_height: Option<u64>,
    ) -> Result<Vec<CoinBucket>, OutputManagerError> {
        let coin_buckets = self.resources.db.count_outputs_in_ranges(ranges, tip_height)?;
        trace!(target: LOG_TARGET, "Coin buckets: {:?}", coin_buckets
            .iter()
            .map(|v| {
                format!(
                    "count: {}, value: {}, range: {}..{}",
                    v.number_of_outputs, v.total_value, v.range.start, v.range.end
                )
            })
            .collect::<Vec<_>>());
        Ok(coin_buckets)
    }

    fn get_balance_payment_id(
        &self,
        current_tip_for_time_lock_calculation: Option<u64>,
        payment_id: Vec<u8>,
    ) -> Result<Balance, OutputManagerError> {
        let balance = self
            .resources
            .db
            .get_balance_payment_id(current_tip_for_time_lock_calculation, payment_id)?;
        trace!(target: LOG_TARGET, "Balance: {balance:?}");
        Ok(balance)
    }

    /// Get a fee estimate for an amount of MicroMinotari, at a specified fee per gram and given number of kernels and
    /// outputs.
    fn fee_estimate(
        &mut self,
        amount: MicroMinotari,
        selection_criteria: UtxoSelectionCriteria,
        fee_per_gram: MicroMinotari,
        num_kernels: usize,
        num_outputs: usize,
    ) -> Result<(MicroMinotari, usize, bool), OutputManagerError> {
        debug!(
            target: LOG_TARGET,
            "Getting fee estimate. Amount: {amount}. Fee per gram: {fee_per_gram}. Num kernels: {num_kernels}. Num outputs: {num_outputs}"
        );
        // Every recipient output will carry a memo of this shape, and the transaction builder charges for it.
        let recipient_memo = addressed_output_memo(
            MemoField::default(),
            TariAddress::default(),
            MicroMinotari::zero(),
            TxType::PaymentToOther,
        )?;
        // We assume that default OutputFeatures and PushPubKey TariScript is used
        let features_and_scripts_byte_size = recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &OutputFeatures::default(),
            &TariScript::default(),
            &Covenant::new(),
            &recipient_memo,
        )?;

        let utxo_selection = match self.select_utxos(
            amount,
            selection_criteria,
            fee_per_gram,
            num_outputs,
            features_and_scripts_byte_size.saturating_mul(num_outputs),
            Vec::new(),
            None,
        ) {
            Ok(v) => Ok(v),
            Err(OutputManagerError::FundsPending | OutputManagerError::NotEnoughFunds) => {
                debug!(
                    target: LOG_TARGET,
                    "We dont have enough funds available to make a fee estimate, so we estimate 1 input, no change"
                );
                // Quote the same output shape as the main path above - `recipient_memo` and all. Quoting a
                // memo-less output here would hand back a cheaper fee for the very same transaction purely
                // because the wallet is currently short of funds, and a user who topped up to exactly that
                // quote still could not send.
                let fee_calc = self.get_fee_calc();
                // `Fee::calculate` multiplies the kernel, input and output counts but adds the
                // features-and-scripts term exactly once, so the caller passes the total across every output -
                // as the selection above does.
                let fee = fee_calc.calculate(
                    fee_per_gram,
                    1,
                    1,
                    num_outputs,
                    features_and_scripts_byte_size.saturating_mul(num_outputs),
                );
                return Ok((fee, 1, false));
            },
            Err(e) => Err(e),
        }?;

        debug!(target: LOG_TARGET, "{} utxos selected.", utxo_selection.utxos.len());

        let fee = utxo_selection.as_final_fee();
        let utxo_count = utxo_selection.num_selected();
        let change_count = utxo_selection.requires_change_output();

        debug!(target: LOG_TARGET, "Fee calculated: {fee}");
        Ok((fee, utxo_count, change_count))
    }

    /// Prepare a Sender Transaction Protocol for the amount and fee_per_gram specified. If required a change output
    /// will be produced.
    pub fn prepare_transaction_to_send(
        &mut self,
        tx_id: TxId,
        amount: MicroMinotari,
        selection_criteria: UtxoSelectionCriteria,
        fee_per_gram: MicroMinotari,
        recipient_output_features: OutputFeatures,
        recipient_script: TariScript,
        recipient_covenant: Covenant,
        recipient_memo_field: MemoField,
        required_change: Option<Vec<PendingOutput>>,
    ) -> Result<TransactionBuilder<TKeyManagerInterface>, OutputManagerError> {
        debug!(
            target: LOG_TARGET,
            "Preparing to send transaction - TxId: {tx_id}, amount: {amount}, fee per gram: {fee_per_gram}, selection: {selection_criteria}"
        );
        let features_and_scripts_byte_size = recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &recipient_output_features,
            &recipient_script,
            &recipient_covenant,
            &recipient_memo_field,
        )?;

        let mut builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        builder
            .with_fee_per_gram(fee_per_gram)
            .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount);

        // For a payload the offline signer will sign, the selection has to size the change output exactly as the
        // builder will, or it can believe there is change where the signer will find none. The change output's fee
        // does not depend on the inputs, so it can be measured before they are chosen.
        let offline_change_fee = match &required_change {
            Some(pending) => {
                let mut probe = builder.clone();
                probe.with_memo(recipient_memo_field.clone());
                Some(probe.get_change_output_fee(pending)?)
            },
            None => None,
        };

        // The signer weighs the outputs it declares, which for a multisig deposit is a larger script than
        // `recipient_script`; selecting for less would choose inputs that cannot pay the signer's fee.
        let (num_outputs, features_and_scripts_byte_size) = match &required_change {
            Some(pending) => (
                pending.len(),
                pending
                    .iter()
                    .fold(0usize, |acc, p| acc.saturating_add(p.features_and_scripts_size())),
            ),
            None => (1, features_and_scripts_byte_size),
        };

        let input_selection = self.select_utxos(
            amount,
            selection_criteria,
            fee_per_gram,
            num_outputs,
            features_and_scripts_byte_size,
            recipient_memo_field.get_payment_id(),
            offline_change_fee,
        )?;

        for uo in input_selection.iter() {
            builder.with_input(uo.wallet_output.clone())?;
        }
        debug!(
            target: LOG_TARGET,
            "Calculated fee for tx: Fee per gram: {}. Fee {}. Num inputs: {}.",
            fee_per_gram,
            input_selection.as_final_fee(),
            input_selection.num_selected(),
        );

        // A payload for the offline signer must leave change, and the selection may not have left any: an exact
        // match, or `force_change_output` finding no extra input. Ask the builder, set up as the signer will set up
        // its own, so this is the decision the signer will make - and refuse before any input is encumbered.
        // The signer's builder always refuses a fee greater than the amount, whatever this wallet's
        // `prevent_fee_gt_amount` says, so the probe does too.
        if let Some(pending) = required_change {
            let mut probe = builder.clone();
            probe.with_memo(recipient_memo_field).with_prevent_fee_gt_amount(true);
            probe.check_offline_payload(&pending)?;
        }

        self.resources
            .db
            .encumber_outputs(tx_id, input_selection.into_selected(), vec![])?;

        debug!(target: LOG_TARGET, "Prepared transaction (TxId: {tx_id}) to send");

        Ok(builder)
    }

    /// See `OutputManagerRequest::GetReplacementTransactionBuilder`.
    fn prepare_replacement_transaction_to_send(
        &mut self,
        tx_id: TxId,
        replacing: TxId,
        inputs: &[CompressedCommitment],
        fee_per_gram: MicroMinotari,
    ) -> Result<TransactionBuilder<TKeyManagerInterface>, OutputManagerError> {
        let mut builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        builder
            .with_fee_per_gram(fee_per_gram)
            .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount);
        let mut outputs = Vec::with_capacity(inputs.len());
        for commitment in inputs {
            let output = self
                .resources
                .db
                .fetch_by_commitment(commitment.clone(), &self.resources.key_manager)?;
            builder.with_input(output.wallet_output.clone())?;
            outputs.push(output);
        }
        self.resources
            .db
            .encumber_replacement_outputs(tx_id, replacing, outputs)?;
        Ok(builder)
    }

    /// Prepare a Sender Transaction Protocol for a range limited coin-join and fee_per_gram specified. No change output
    /// will be produced.
    pub async fn prepare_range_limited_coin_join_transaction_to_send(
        &mut self,
        tx_id: TxId,
        selection_criteria: UtxoSelectionCriteria,
        fee: FeeType,
        recipient_output_features: OutputFeatures,
        recipient_script: TariScript,
        recipient_covenant: Covenant,
        recipient_memo: MemoField,
    ) -> Result<TransactionBuilder<TKeyManagerInterface>, OutputManagerError> {
        let target_minimum_amount = selection_criteria
            .clone()
            .range_limit
            .ok_or_else(|| OutputManagerError::RangeLimitError {
                reason: "Range limit must be specified for range limited coin-join UTXO selection".to_string(),
                range_exhausted: false,
            })?
            .target_minimum_amount;
        debug!(
            target: LOG_TARGET,
            "Preparing to send range limited coin join transaction - TxId: {tx_id}, target_minimum_amount: \
            {target_minimum_amount}, fee: {fee}, selection: {selection_criteria}"
        );
        // Every recipient output carries `recipient_memo` in its encrypted data, and this size is multiplied by the
        // number of outputs when the inputs are selected, so leaving the memo out under-pays by several grams per
        // output. `send_range_limited_coin_join` measures the memo with a zero fee - see `addressed_output_memo`.
        let features_and_scripts_byte_size = recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &recipient_output_features,
            &recipient_script,
            &recipient_covenant,
            &recipient_memo,
        )?;

        let input_selection = self
            .select_utxos_for_range_limited_coin_join(selection_criteria, fee, features_and_scripts_byte_size)
            .await?;

        let mut builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        builder
            .with_fee(input_selection.as_final_fee())
            .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount);

        for uo in input_selection.iter() {
            builder.with_input(uo.wallet_output.clone())?;
        }
        debug!(
            target: LOG_TARGET,
            "TxId: {}, input(s) value: {}, amount: {}, fee {}, final fee: {}, num inputs: {}.",
            tx_id,
            input_selection.total_value(),
            input_selection.total_value().saturating_sub(input_selection.as_final_fee()),
            fee,
            input_selection.as_final_fee(),
            input_selection.num_selected(),
        );

        self.resources
            .db
            .encumber_outputs(tx_id, input_selection.into_selected(), vec![])?;

        debug!(target: LOG_TARGET, "Prepared transaction (TxId: {tx_id}) to send");

        Ok(builder)
    }

    /// Prepare a transaction that spends exactly `commitments` and pays exactly `fee`, leaving everything else for a
    /// single recipient output the caller adds. No selection runs and there is no change output. The outputs may still
    /// be `EncumberedToBeReceived`, as the change of an unmined transaction is.
    pub fn prepare_sweep_to_recipient(
        &mut self,
        tx_id: TxId,
        commitments: Vec<CompressedCommitment>,
        fee: MicroMinotari,
        recipient_memo: MemoField,
    ) -> Result<TransactionBuilder<TKeyManagerInterface>, OutputManagerError> {
        if commitments.is_empty() {
            return Err(OutputManagerError::NoCommitmentsProvided);
        }
        let tip_height = self.resources.db.get_last_scanned_height()?.unwrap_or(u64::MAX);
        let mut builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        builder
            .with_fee(fee)
            .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount);
        let mut outputs = Vec::with_capacity(commitments.len());
        for commitment in commitments {
            let output = self
                .resources
                .db
                .fetch_by_commitment(commitment, &self.resources.key_manager)?;
            // What the selection queries would accept, in safe mode: nothing still time locked
            if !is_sweepable(&output) {
                return Err(OutputManagerError::InvalidArgument(format!(
                    "Output {} cannot be swept",
                    output.commitment.to_hex()
                )));
            }
            let lock_height = output
                .wallet_output
                .features()
                .maturity
                .max(output.wallet_output.script_lock_height());
            if lock_height > tip_height {
                return Err(OutputManagerError::InvalidArgument(format!(
                    "Output {} is locked until height {lock_height}, the tip is {tip_height}",
                    output.commitment.to_hex()
                )));
            }
            builder.with_input(output.wallet_output.clone())?;
            outputs.push(output);
        }

        // One kernel, the swept inputs and the single recipient output, at 1 µT per gram
        let recipient_size = recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &OutputFeatures::default(),
            &push_pubkey_script(&Default::default()),
            &Covenant::default(),
            &recipient_memo,
        )?;
        let minimum = self
            .get_fee_calc()
            .calculate(MicroMinotari::from(1), 1, outputs.len(), 1, recipient_size);
        if fee < minimum {
            return Err(OutputManagerError::FeeBelowMinimum { fee, minimum });
        }

        let available = builder.get_total_input_value()?;
        let remainder = available.saturating_sub(fee);
        if fee >= available || remainder < MicroMinotari::from(self.resources.config.dust_ignore_value) {
            return Err(OutputManagerError::FeeExceedsAvailable { available, fee });
        }
        // The builder makes this refusal too, but only after the outputs are encumbered
        if self.resources.config.prevent_fee_gt_amount && fee > remainder {
            return Err(TransactionBuilderError::FeeGreaterThanAmount { fee, sent: remainder }.into());
        }

        self.resources.db.encumber_outputs(tx_id, outputs, vec![])?;
        debug!(target: LOG_TARGET, "Prepared sweep (TxId: {tx_id}) of {available} with fee {fee}");

        Ok(builder)
    }

    async fn pre_mine_script_key_from_payment_id(
        &self,
        payment_id: MemoField,
        tx_id: TxId,
    ) -> Result<TariKeyAndId, OutputManagerError> {
        let index = payment_id
            .get_u64_data()
            .map_err(|e| OutputManagerError::InvalidPaymentIdFormat(format!("TxId: {tx_id}, {e}")))?;
        let script_key_id = TariKeyId::LedgerKey {
            branch: LedgerKeyBranch::PreMine,
            index,
        };
        Ok(TariKeyAndId {
            pub_key: self.resources.key_manager.get_public_key_at_key_id(&script_key_id)?,
            key_id: script_key_id,
        })
    }

    /// Create a partial transaction in order to prepare output
    #[allow(clippy::too_many_lines)]
    #[allow(clippy::mutable_key_type)]
    // Ristretto point arithmetic on keys/commitments, not integer arithmetic: cannot overflow.
    #[allow(clippy::arithmetic_side_effects)]
    pub async fn encumber_aggregate_utxo(
        &mut self,
        fee_per_gram: MicroMinotari,
        expected_commitment: CompressedCommitment,
        mut script_input_shares: HashMap<CompressedPublicKey, CompressedCheckSigSchnorrSignature>,
        script_signature_public_nonces: Vec<CompressedPublicKey>,
        sender_offset_public_key_shares: Vec<CompressedPublicKey>,
        metadata_ephemeral_public_key_shares: Vec<CompressedPublicKey>,
        dh_shared_secret_shares: Vec<CompressedPublicKey>,
        recipient_address: TariAddress,
        tx_payment_id: MemoField,
        original_maturity: u64,
        range_proof_type: RangeProofType,
        minimum_value_promise: MicroMinotari,
        use_output: UseOutput,
    ) -> Result<OutputManagerResponse<TKeyManagerInterface>, OutputManagerError> {
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: start");
        // Fetch the output from the blockchain or use provided
        let output = match use_output {
            UseOutput::FromBlockchain(output_hash) => self
                .fetch_unspent_outputs_from_node(output_hash)
                .await?
                .ok_or_else(|| {
                    OutputManagerError::ServiceError(format!(
                        "Output with hash {output_hash} not found in blockchain (TxId: 0)"
                    ))
                })?,
            UseOutput::AsProvided(ref val) => *val.clone(),
        };
        if output.commitment != expected_commitment {
            return Err(OutputManagerError::ServiceError(
                "Output commitment does not match expected commitment (TxId: 0)".to_string(),
            ));
        }
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: fetched outputs");
        // Retrieve the list of n public keys from the script
        let (multi_sig_public_keys, threshold) = get_multi_sig_script_components(&output.script, TxId::from(0u64))?;
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: retrieved public keys from script");
        // Create a deterministic encryption key from the sum of the public keys
        let mut sum_public_keys = UncompressedPublicKey::default();
        for key in &multi_sig_public_keys {
            sum_public_keys = &sum_public_keys + key.to_public_key()?;
        }
        let encryption_private_key =
            public_key_to_output_encryption_key(&CompressedPublicKey::new_from_pk(sum_public_keys))?;
        let mut aggregated_script_public_key_shares = UncompressedPublicKey::default();
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: created deterministic encryption key");
        // Decrypt the output secrets and create a new input as WalletOutput (unblinded)
        let (input, payment_id) = if let Ok((amount, commitment_mask, payment_id)) =
            EncryptedData::decrypt_data(&encryption_private_key, &output.commitment, &output.encrypted_data)
        {
            output.verify_mask(&self.resources.factories.range_proof, &commitment_mask, amount.as_u64())?;
            let script_key = self
                .pre_mine_script_key_from_payment_id(payment_id.clone(), TxId::from(0u64))
                .await?;
            let mut script_signatures = Vec::new();
            // lets add our own signature to the list
            let self_signature = self
                .resources
                .key_manager
                .sign_script_message(&script_key.key_id, output.commitment.as_bytes())?;
            script_input_shares.insert(script_key.pub_key.clone(), self_signature);

            // the order here is important, we need to add the signatures in the same order as public keys were
            // added to the script originally
            for key in &multi_sig_public_keys {
                if let Some(signature) = script_input_shares.get(key) {
                    script_signatures.push(StackItem::Signature(signature.clone()));
                    // our own key should not be aggregated yet, it will be added with the script signing
                    if key != &script_key.pub_key {
                        aggregated_script_public_key_shares =
                            aggregated_script_public_key_shares + key.to_public_key()?;
                    }
                }
            }
            if script_signatures.len() != usize::from(threshold) {
                return Err(OutputManagerError::ServiceError(format!(
                    "Invalid number of signatures (TxId: 0), expected {}, received {}",
                    threshold,
                    script_signatures.len()
                )));
            }
            let commitment_mask_key_id = self.resources.key_manager.create_encrypted_key(commitment_mask, None)?;
            (
                WalletOutput::new_from_transaction_output(
                    amount,
                    commitment_mask_key_id,
                    payment_id.clone(),
                    output,
                    ExecutionStack::new(script_signatures),
                    script_key.key_id,
                ),
                payment_id,
            )
        } else {
            return Err(OutputManagerError::ServiceError(
                "Could not decrypt output (TxId: 0)".to_string(),
            ));
        };
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: decrypt secrets, created unblinded input");
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: {:?}", input.input_data());

        // The entire input will be spent to a single recipient with no change
        let output_features = OutputFeatures {
            maturity: original_maturity,
            range_proof_type,
            ..Default::default()
        };
        // we assign a temp script to calculate all the sizes for now, we override this with the stealth one later if
        // needed
        let temp_script = script!(PushPubKey(Box::new(recipient_address.public_spend_key().clone())))?;
        // `tx_payment_id` is what the recipient output stores in its encrypted data below, so it is what the
        // transaction builder will charge for. There is no change output here to absorb a mismatch.
        let metadata_byte_size = recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &output_features,
            &temp_script,
            &Covenant::default(),
            &tx_payment_id,
        )?;
        let fee = self.get_fee_calc();
        let fee = fee.calculate(fee_per_gram, 1, 1, 1, metadata_byte_size);
        let amount = input.value().saturating_sub(fee);
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: created script, with fee {fee}");

        // Create sender transaction protocol builder with recipient data and no change
        let mut builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        builder
            .with_lock_height(0)
            .with_fee_per_gram(fee_per_gram)
            .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount)
            .with_input(input.clone())?
            .with_memo(payment_id);
        // The published sender offset public key is this key plus every other player's share, and the metadata
        // signature is only a partial one, so this output cannot be declared as a recipient spec. It is declared as
        // a pending output instead, so that the single reservation charges for it and its value is part of the
        // change decision - there is no change here, and the reservation has to see that.
        let sender_offset_private_key_id_self = builder
            .reserve_sender_offset_keys(&[PendingOutput::new(amount, metadata_byte_size)])?
            .pop()
            .ok_or_else(|| {
                OutputManagerError::ServiceError("No sender offset key was reserved (TxId: 0)".to_string())
            })?;
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: created sender transaction protocol");

        // Prepare receiver part of the transaction

        // Diffie-Hellman shared secret `k_Ob * K_Sb = K_Ob * k_Sb` results in a public key, which is fed into
        // KDFs to produce the spending and encryption keys. All player's shares are added together to produce the
        // shared secret.

        let shared_secret = {
            let mut key_sum = UncompressedPublicKey::default();
            for key in &dh_shared_secret_shares {
                key_sum = key_sum + key.to_public_key()?;
            }
            let shared_secret_self = self.resources.key_manager.get_diffie_hellman_shared_secret(
                &sender_offset_private_key_id_self.key_id,
                recipient_address
                    .public_view_key()
                    .ok_or(OutputManagerError::ServiceError(
                        "Missing public view key (TxId: 0)".to_string(),
                    ))?,
            )?;
            key_sum = key_sum + &UncompressedPublicKey::from_vec(&shared_secret_self.as_bytes().to_vec())?;
            CompressedPublicKey::new_from_pk(key_sum)
        };
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: created dh shared secret");

        let spending_key = public_key_to_output_spending_key(&shared_secret)?;
        let spending_key_id = self.resources.key_manager.create_encrypted_key(spending_key, None)?;

        let encryption_private_key = public_key_to_output_encryption_key(&shared_secret)?;
        let encryption_key_id = self
            .resources
            .key_manager
            .create_encrypted_key(encryption_private_key, None)?;

        let sender_offset_public_key_self = self
            .resources
            .key_manager
            .get_public_key_at_key_id(&sender_offset_private_key_id_self.key_id)?;
        let mut aggregated_sender_offset_public_key_shares = UncompressedPublicKey::default();
        for key in &sender_offset_public_key_shares {
            aggregated_sender_offset_public_key_shares =
                aggregated_sender_offset_public_key_shares + &key.to_public_key()?;
        }

        let sender_offset_public_key =
            &aggregated_sender_offset_public_key_shares + sender_offset_public_key_self.to_public_key()?;

        let mut aggregated_metadata_ephemeral_public_key_shares = UncompressedPublicKey::default();
        for key in &metadata_ephemeral_public_key_shares {
            aggregated_metadata_ephemeral_public_key_shares =
                aggregated_metadata_ephemeral_public_key_shares + &key.to_public_key()?;
        }
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: prepared inputs for partial metadata signature");

        let script_spending_key = self
            .resources
            .key_manager
            .stealth_address_script_spending_key(&spending_key_id, recipient_address.public_spend_key())?;
        let script = push_pubkey_script(&script_spending_key);

        // Create the output with a partially signed metadata signature
        let output = WalletOutputBuilder::new(amount, spending_key_id)
            .with_features(output_features)
            .with_script(script)
            .encrypt_data_for_recovery(
                &self.resources.key_manager,
                Some(&encryption_key_id),
                tx_payment_id.clone(),
            )?
            .with_input_data(ExecutionStack::default()) // Just a placeholder in the wallet
            .with_sender_offset_public_key(CompressedPublicKey::new_from_pk(sender_offset_public_key))
            .with_script_key(self.resources.key_manager.get_spend_key().key_id)
            .with_minimum_value_promise(minimum_value_promise)
            .sign_partial_as_sender_and_receiver(
                &self.resources.key_manager,
                &sender_offset_private_key_id_self.key_id,
                &CompressedPublicKey::new_from_pk(aggregated_sender_offset_public_key_shares),
                &CompressedPublicKey::new_from_pk(aggregated_metadata_ephemeral_public_key_shares.clone()),
            )
            .map_err(|e| service_error_with_id(TxId::from(0u64), e.to_string(), true))?
            .try_build(&self.resources.key_manager)
            .map_err(|e| service_error_with_id(TxId::from(0u64), e.to_string(), true))?;

        builder.add_recipient(
            recipient_address.clone(),
            output.clone(),
            sender_offset_private_key_id_self.key_id,
            Some(encryption_key_id),
        )?;

        // Finalize
        let finalized = builder.build()?;
        self.confirm_encumberance(finalized.tx_id, None, None, Vec::new())?;

        let total_metadata_ephemeral_public_key = aggregated_metadata_ephemeral_public_key_shares +
            output.metadata_signature().ephemeral_pubkey().to_public_key()?;
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: created output with partial metadata signature");

        info!(target: LOG_TARGET, "Finalized partial one-side transaction TxId: {} (trace TxId: 0)", finalized.tx_id);
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: finalized partial transaction");

        let mut aggregated_script_signature_public_nonces = UncompressedPublicKey::default();
        for key in &script_signature_public_nonces {
            aggregated_script_signature_public_nonces =
                aggregated_script_signature_public_nonces + &key.to_public_key()?;
        }

        // Update the input's script signature
        let (updated_input, total_script_public_key) = input.to_transaction_input_with_multi_party_script_signature(
            &CompressedPublicKey::new_from_pk(aggregated_script_signature_public_nonces.clone()),
            &CompressedPublicKey::new_from_pk(aggregated_script_public_key_shares),
            &self.resources.key_manager,
        )?;
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: updated script input signature");

        let total_script_nonce = aggregated_script_signature_public_nonces +
            &updated_input.script_signature.ephemeral_pubkey().to_public_key()?;
        let fee = finalized.fee;
        let mut tx = finalized.transaction;
        let mut tx_body = tx.body;
        tx_body.update_script_signature(updated_input.commitment()?, updated_input.script_signature.clone())?;
        tx.body = tx_body;
        trace!(target: LOG_TARGET, "encumber_aggregate_utxo: updated script signature");

        // shared secret does not support debug so we manually convert this to a public key
        let shared_secret_bytes = shared_secret.as_bytes();
        let shared_secret_public_key = CompressedPublicKey::from_canonical_bytes(shared_secret_bytes)?;

        // Transaction balance log
        //   sum(output commitments) - sum(input  commitments) =  sum(kernel excesses) + total_offset
        let mut utxo_sum = UncompressedCommitment::default();
        for output in tx.body.outputs() {
            utxo_sum = &utxo_sum + &output.commitment.to_commitment()?;
        }
        for input in tx.body.inputs() {
            utxo_sum = &utxo_sum - &input.commitment()?.to_commitment()?;
        }
        let mut kernel_sum = UncompressedCommitment::default();
        for kernel in tx.body.kernels() {
            kernel_sum = &kernel_sum + &kernel.excess.to_commitment()?;
        }
        let total_offset = self.resources.factories.commitment.commit_value(&tx.offset, 0);
        trace!(target: LOG_TARGET, "total_offset:               {}", total_offset.to_hex());
        trace!(target: LOG_TARGET, "utxo_sum:                   {}", utxo_sum.to_hex());
        trace!(target: LOG_TARGET, "kernel_sum:                 {}", kernel_sum.to_hex());
        trace!(target: LOG_TARGET, "kernel_sum + sender_offset: {}", (&kernel_sum + &total_offset).to_hex());

        Ok(OutputManagerResponse::EncumberAggregateUtxo {
            tx_id: finalized.tx_id,
            transaction: Box::new(tx),
            amount,
            fee,
            total_script_public_key: Box::new(total_script_public_key),
            total_metadata_ephemeral_public_key: Box::new(CompressedPublicKey::new_from_pk(
                total_metadata_ephemeral_public_key,
            )),
            total_script_nonce: Box::new(CompressedPublicKey::new_from_pk(total_script_nonce)),
            shared_secret_public_key: Box::new(shared_secret_public_key),
        })
    }

    #[allow(clippy::too_many_lines)]
    // Ristretto point arithmetic on keys/commitments, not integer arithmetic: cannot overflow.
    #[allow(clippy::arithmetic_side_effects)]
    pub async fn spend_backup_pre_mine_utxo(
        &mut self,
        fee_per_gram: MicroMinotari,
        output_hash: HashOutput,
        expected_commitment: CompressedCommitment,
        recipient_address: TariAddress,
        payment_id: MemoField,
        maturity: u64,
        range_proof_type: RangeProofType,
        minimum_value_promise: MicroMinotari,
    ) -> Result<(TxId, Transaction, MicroMinotari, MicroMinotari), OutputManagerError> {
        // Fetch the output from the blockchain
        let output = self
            .fetch_unspent_outputs_from_node(output_hash)
            .await?
            .ok_or_else(|| {
                OutputManagerError::ServiceError(format!(
                    "Output with hash {} not found in blockchain (TxId: 0)",
                    output_hash
                ))
            })?;
        if output.commitment != expected_commitment {
            return Err(OutputManagerError::ServiceError(
                "Output commitment does not match expected commitment (TxId: 0)".to_string(),
            ));
        }
        // Retrieve the list of n public keys from the script
        let public_keys = if let Some(Opcode::CheckMultiSigVerifyAggregatePubKey(_n, _m, keys, _msg)) =
            output.script.as_slice().get(3)
        {
            keys.clone()
        } else {
            return Err(OutputManagerError::ServiceError("Invalid script (TxId: 0)".to_string()));
        };
        // Create a deterministic encryption key from the sum of the public keys
        let mut sum_public_keys = UncompressedPublicKey::default();
        for key in &public_keys {
            sum_public_keys = &sum_public_keys + key.to_public_key()?;
        }
        let encryption_private_key =
            public_key_to_output_encryption_key(&CompressedPublicKey::new_from_pk(sum_public_keys))?;
        // Decrypt the output secrets and create a new input as WalletOutput (unblinded)
        let input = if let Ok((amount, spending_key, payment_id)) =
            EncryptedData::decrypt_data(&encryption_private_key, &output.commitment, &output.encrypted_data)
        {
            output.verify_mask(&self.resources.factories.range_proof, &spending_key, amount.as_u64())?;
            let spending_key_id = self.resources.key_manager.create_encrypted_key(spending_key, None)?;
            let script_key = self
                .pre_mine_script_key_from_payment_id(payment_id.clone(), TxId::from(0u64))
                .await?;

            WalletOutput::new_from_transaction_output(
                amount,
                spending_key_id,
                payment_id,
                output,
                Default::default(),
                script_key.key_id,
            )
        } else {
            return Err(OutputManagerError::ServiceError(
                "Could not decrypt output (TxId: 0)".to_string(),
            ));
        };

        // The entire input will be spent to a single recipient with no change
        let output_features = OutputFeatures {
            maturity,
            range_proof_type,
            ..Default::default()
        };
        let temp_script = script!(PushPubKey(Box::default()))?;
        // The single recipient output (there is no change output) stores the memo built below in its encrypted
        // data, and the transaction builder charges for it. The real memo cannot be built yet because it carries
        // the fee we are about to calculate, so measure a copy built with a zero fee - see `addressed_output_memo`.
        let measured_memo = addressed_output_memo(
            payment_id.clone(),
            self.resources.one_sided_tari_address.clone(),
            MicroMinotari::zero(),
            TxType::PaymentToOther,
        )?;
        let metadata_byte_size = recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &output_features,
            &temp_script,
            &Covenant::default(),
            &measured_memo,
        )?;
        let fee = self.get_fee_calc();
        let fee = fee.calculate(fee_per_gram, 1, 1, 1, metadata_byte_size);
        let amount = input.value().saturating_sub(fee);

        // Create sender transaction protocol builder with recipient data and no change
        let mut tx_builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(fee_per_gram)
            .with_kernel_features(KernelFeatures::empty())
            .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount)
            .with_memo(payment_id.clone())
            .with_input(input.clone())?;
        // The recipient output is declared, not built. Its sender offset key is only reserved once the builder knows
        // how many outputs the transaction has, because one `get_script_offset` call for the whole transaction is
        // what keeps both sides of that sum blinded, and the pre-mine script key is what blinds this one on the
        // device.
        //
        // The memo the output stores carries the transaction's fee; the builder overwrites it with the final one,
        // which is why `measured_memo` above could be measured with a zero fee.
        tx_builder.with_recipient_spec(
            RecipientSpec::stealth(recipient_address.clone(), amount, output_features, measured_memo)
                .with_keys(RecipientKeys::DiffieHellmanEncrypted)
                .with_minimum_value_promise(minimum_value_promise),
        )?;
        tx_builder.reserve_sender_offset_keys(&[])?;

        let finalized = tx_builder.build()?;
        self.confirm_encumberance(finalized.tx_id, None, None, Vec::new())?;
        info!(target: LOG_TARGET, "Finalized partial one-side transaction TxId: {} (Trace TxId: 0)", finalized.tx_id);
        let fee = finalized.fee;
        let tx = finalized.transaction;

        Ok((finalized.tx_id, tx, amount, fee))
    }

    #[allow(clippy::too_many_lines)]
    fn create_pay_to_self_transaction(
        &mut self,
        amount: MicroMinotari,
        selection_criteria: UtxoSelectionCriteria,
        output_features: OutputFeatures,
        fee_per_gram: MicroMinotari,
        lock_height: Option<u64>,
        payment_id: MemoField,
        minimum_value_promise: MicroMinotari,
    ) -> Result<(MicroMinotari, Transaction, TxId), OutputManagerError> {
        if selection_criteria.range_limit.is_some() {
            return Err(OutputManagerError::RangeLimitError {
                reason: "Range limit coin-join cannot be set for create_pay_to_self_transaction".to_string(),
                range_exhausted: false,
            });
        }
        let covenant = Covenant::default();

        let own_memo = MemoField::new_address_and_data(
            TariAddress::default(),
            0.into(),
            true,
            TxType::PaymentToOther,
            Vec::new(),
        )
        .map_err(|e| OutputManagerError::ServiceError(format!("Failed to create MemoField: {}", e)))?;
        let features_and_scripts_byte_size = recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &output_features,
            &TariScript::default(),
            &covenant,
            &own_memo,
        )?;

        let input_selection = self.select_utxos(
            amount,
            selection_criteria,
            fee_per_gram,
            1,
            features_and_scripts_byte_size,
            Vec::new(),
            None,
        )?;

        // Create builder with no recipients (other than ourselves)
        let mut tx_builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        tx_builder
            .with_lock_height(lock_height.unwrap_or(0))
            .with_fee_per_gram(fee_per_gram)
            .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount)
            .with_kernel_features(KernelFeatures::empty())
            .with_memo(payment_id.clone());

        for kmo in input_selection.iter() {
            tx_builder.with_input(kmo.wallet_output.clone())?;
        }

        // The output is declared, not built: its sender offset key is only reserved once the builder knows how many
        // outputs the transaction has, because one `get_script_offset` call for the whole transaction is what keeps
        // both sides of that sum blinded.
        tx_builder.with_recipient_spec(self.output_to_self_spec(
            output_features,
            amount,
            covenant,
            payment_id,
            minimum_value_promise,
        )?)?;
        tx_builder.reserve_sender_offset_keys(&[])?;

        let finalized = tx_builder.build()?;
        let mut outputs = spec_outputs_to_db_outputs(&finalized);

        let fee = finalized.fee;
        if let Some(change) = finalized.change {
            let change_output =
                DbWalletOutput::from_wallet_output(change, None, OutputSource::default(), Some(finalized.tx_id), None);
            outputs.push(change_output);
        }
        trace!(target: LOG_TARGET, "Finalize send-to-self transaction ({}).", finalized.tx_id);

        trace!(
            target: LOG_TARGET,
            "Encumber send to self transaction ({}) outputs.",
            finalized.tx_id
        );
        self.resources
            .db
            .encumber_outputs(finalized.tx_id, input_selection.into_selected(), outputs)?;
        self.confirm_encumberance(finalized.tx_id, None, None, Vec::new())?;
        trace!(target: LOG_TARGET, "Finalize send-to-self transaction ({}).", finalized.tx_id);

        Ok((fee, finalized.transaction, finalized.tx_id))
    }

    /// Confirm that a transaction has finished being negotiated between parties so the short-term encumberance can be
    /// made official
    fn confirm_encumberance(
        &mut self,
        tx_id: TxId,
        tx_id_update: Option<TxId>,
        replacing: Option<TxId>,
        change_outputs: Vec<WalletOutput>,
    ) -> Result<(), OutputManagerError> {
        let mut change = Vec::new();
        for output in change_outputs {
            let output = DbWalletOutput::from_wallet_output(output, None, OutputSource::default(), Some(tx_id), None);
            // A change output can come from a signed payload file, and becomes spendable once its transaction is mined
            if commitment_mask::blocks_revival(&self.resources.key_manager, &output, "Confirm pending transaction") {
                return Err(OutputManagerError::CommitmentMaskVerificationFailed(
                    output.commitment.to_hex(),
                ));
            }
            change.push(output);
        }
        self.resources
            .db
            .confirm_encumbered_outputs(tx_id, tx_id_update, replacing, change)?;
        Ok(())
    }

    /// Short-term encumber exactly these outputs against `tx_id`, failing without encumbering any of them if one is
    /// unknown or not `Unspent`.
    fn encumber_outputs(
        &mut self,
        tx_id: TxId,
        commitments: &[CompressedCommitment],
    ) -> Result<(), OutputManagerError> {
        let mut outputs = Vec::with_capacity(commitments.len());
        for commitment in commitments {
            let output = self
                .resources
                .db
                .fetch_by_commitment(commitment.clone(), &self.resources.key_manager)?;
            if output.status != OutputStatus::Unspent {
                return Err(OutputManagerStorageError::OutputAlreadySpent.into());
            }
            outputs.push(output);
        }
        Ok(self.resources.db.encumber_outputs(tx_id, outputs, vec![])?)
    }

    /// Cancel a pending transaction and place the encumbered outputs back into the unspent pool
    pub fn cancel_pending_transaction(&mut self, tx_id: TxId) -> Result<(), OutputManagerError> {
        debug!(
            target: LOG_TARGET,
            "Cancelling pending transaction outputs for TxId: {tx_id}"
        );
        Ok(self.resources.db.cancel_pending_transaction_outputs(tx_id)?)
    }

    /// Cancel a pending transaction that was never recorded or broadcast, and remove the change outputs it would have
    /// received: they would otherwise keep their commitments, so the same transaction could not be confirmed again.
    fn release_unrecorded_transaction(&mut self, tx_id: TxId) -> Result<(), OutputManagerError> {
        Ok(self.resources.db.release_unrecorded_transaction(tx_id)?)
    }

    /// Cancel a completed transaction and place the encumbered outputs back into the unspent pool
    pub fn cancel_completed_transaction(&mut self, tx_id: TxId) -> Result<(), OutputManagerError> {
        debug!(
            target: LOG_TARGET,
            "Cancelling completed transaction outputs for TxId: {tx_id}"
        );
        Ok(self.resources.db.cancel_completed_transaction_outputs(tx_id)?)
    }

    /// Restore the pending transaction encumberance and output for an inbound transaction that was previously
    /// cancelled.
    ///
    /// Reinstating moves the outputs to EncumberedToBeReceived, which leads to a spendable status, so it is refused if
    /// any of them fails the commitment mask check.
    fn reinstate_cancelled_inbound_transaction_outputs(&mut self, tx_id: TxId) -> Result<(), OutputManagerError> {
        let key_manager = &self.resources.key_manager;
        let refused = self
            .resources
            .db
            .fetch_outputs_by_tx_id(tx_id, key_manager)?
            .iter()
            .filter(|output| output.status == OutputStatus::CancelledInbound)
            .filter(|output| {
                commitment_mask::blocks_revival(key_manager, output, "Reinstate cancelled inbound transaction")
            })
            .count();
        if refused > 0 {
            warn!(
                target: LOG_TARGET,
                "Not reinstating cancelled inbound transaction {tx_id}: {refused} output(s) failed the commitment mask \
                 check"
            );
            return Err(OutputManagerError::CommitmentMaskVerificationFailed(format!(
                "{refused} output(s) of transaction {tx_id}"
            )));
        }
        self.resources.db.reinstate_cancelled_inbound_output(tx_id)?;

        Ok(())
    }

    /// Select which unspent transaction outputs to use to send a transaction of the specified amount. Use the specified
    /// selection strategy to choose the outputs. It also determines if a change output is required.
    ///
    /// A selected output whose commitment mask key no longer resolves because it is built on an invalid public key (for
    /// example an identity sender offset key) can never be spent: it is marked Invalid and the selection is made again
    /// without it.
    fn select_utxos(
        &mut self,
        amount: MicroMinotari,
        mut selection_criteria: UtxoSelectionCriteria,
        fee_per_gram: MicroMinotari,
        num_outputs: usize,
        total_output_features_and_scripts_byte_size: usize,
        recipient_payment_id: Vec<u8>,
        offline_change_fee: Option<MicroMinotari>,
    ) -> Result<UtxoSelection, OutputManagerError> {
        loop {
            let selection = self.select_utxos_once(
                amount,
                selection_criteria.clone(),
                fee_per_gram,
                num_outputs,
                total_output_features_and_scripts_byte_size,
                recipient_payment_id.clone(),
                offline_change_fee,
            )?;
            let mut unusable = Vec::new();
            for uo in selection.iter() {
                let mask_public_key = self
                    .resources
                    .key_manager
                    .get_public_key_at_key_id(uo.wallet_output.commitment_mask_key_id());
                if let Err(KeyManagerError::InvalidPublicKey(reason)) = mask_public_key {
                    warn!(
                        target: LOG_TARGET,
                        "Output {} cannot be spent ({reason}); marking it invalid",
                        uo.commitment.to_hex()
                    );
                    unusable.push(uo.hash);
                    // Excluded as well, as a must-include selection does not filter on status
                    selection_criteria.excluding.push(uo.commitment.clone());
                }
            }
            if unusable.is_empty() {
                return Ok(selection);
            }
            self.resources.db.set_outputs_to_unmined_and_invalid(unusable)?;
        }
    }

    #[allow(clippy::too_many_lines)]
    fn select_utxos_once(
        &mut self,
        amount: MicroMinotari,
        selection_criteria: UtxoSelectionCriteria,
        fee_per_gram: MicroMinotari,
        num_outputs: usize,
        total_output_features_and_scripts_byte_size: usize,
        recipient_payment_id: Vec<u8>,
        offline_change_fee: Option<MicroMinotari>,
    ) -> Result<UtxoSelection, OutputManagerError> {
        debug!(
            target: LOG_TARGET,
            "select_utxos amount: {amount}, fee_per_gram: {fee_per_gram}, num_outputs: {num_outputs}, output_features_and_scripts_byte_size: {total_output_features_and_scripts_byte_size}, \
             selection_criteria: {selection_criteria:?}"
        );

        let fee_calc = self.get_fee_calc();

        // Attempt to get the chain tip height
        let tip_height = self.resources.db.get_last_scanned_height()?;

        let balance = self.get_balance(tip_height)?;
        let potential_balance = balance
            .available_balance
            .saturating_add(balance.pending_incoming_balance);
        if balance.available_balance < amount && potential_balance >= amount {
            return Err(OutputManagerError::FundsPending);
        }

        debug!(
            target: LOG_TARGET,
            "select_utxos selection criteria: {selection_criteria}"
        );
        let start = Instant::now();
        let uo: Vec<DbWalletOutput> = self.resources.db.fetch_unspent_outputs_for_spending(
            &selection_criteria,
            amount,
            tip_height,
            &self.resources.key_manager,
        )?;

        // build up the list of outputs we must include in the selection
        let mut must_select = Vec::new();
        if let UtxoSelectionFilter::SpecificOutputs { commitments } = &selection_criteria.filter {
            for co in commitments {
                if let Some(u) = uo.iter().find(|u| u.wallet_output.commitment() == co) &&
                    !must_select
                        .iter()
                        .any(|m: &DbWalletOutput| m.commitment == u.commitment)
                {
                    must_select.push(u.clone());
                }
            }
        }

        if let UtxoSelectionFilter::MustInclude { commitments } = &selection_criteria.filter {
            for co in commitments {
                if let Some(u) = uo.iter().find(|u| u.wallet_output.commitment() == co) &&
                    !must_select
                        .iter()
                        .any(|m: &DbWalletOutput| m.commitment == u.commitment)
                {
                    must_select.push(u.clone());
                }
            }
        }

        let uo_len = uo.len();
        trace!(
            target: LOG_TARGET,
            "select_utxos profile - fetch_unspent_outputs_for_spending: {} outputs, {} ms",
            uo_len,
            start.elapsed().as_millis(),
        );
        // For non-standard queries, we want to ensure that the intended UTXOs are selected
        if !selection_criteria.filter.is_standard() && uo.is_empty() {
            return Err(OutputManagerError::NoUtxosSelected {
                criteria: selection_criteria,
            });
        } // Assumes that default Outputfeatures are used for change utxo
        let change_memo = MemoField::new_transaction_info(
            TariAddress::default(),
            MicroMinotari::default(),
            amount,
            true,
            TxType::PaymentToOther,
            vec![FixedHash::default()],
            recipient_payment_id,
        )
        .map_err(TransactionBuilderError::InvalidMemo)?;
        let output_features_estimate = OutputFeatures::default();
        let default_features_and_scripts_size = recipient_output_features_and_scripts_size(
            fee_calc.weighting(),
            &output_features_estimate,
            &TariScript::default(),
            &Covenant::new(),
            &change_memo,
        )?;

        let kernel_fee = fee_calc.calculate(fee_per_gram, 1, 0, 0, 0);
        // A payload for the offline signer passes the builder's own measurement of the change output, so that the
        // selection and the signer agree on whether there is change. Other sends keep the estimate above.
        let default_output_fee = offline_change_fee
            .unwrap_or_else(|| fee_calc.calculate(fee_per_gram, 0, 0, 1, default_features_and_scripts_size));
        let output_fee = fee_calc.calculate(
            fee_per_gram,
            0,
            0,
            num_outputs,
            total_output_features_and_scripts_byte_size,
        );
        let input_fee = fee_calc.calculate(fee_per_gram, 0, 1, 0, 0);

        // If `force_change_output` is enabled we may need to add an extra UTXO after branch-and-bound to guarantee a
        // change output. Snapshot the spendable outputs to choose from (branch-and-bound consumes `uo` below), but only
        // for standard selections (we never pull in extra inputs for coin-control selections where the user
        // deliberately picked the inputs). A payload for the offline signer always seeks change, because the signer
        // refuses to sign one without it.
        let force_change_enabled = (self.resources.config.force_change_output || offline_change_fee.is_some()) &&
            selection_criteria.filter.is_standard();
        let force_change_pool = if force_change_enabled { uo.clone() } else { Vec::new() };

        let bnb = BranchAndBoundUtxoSelectionBuilder::new(uo)
            .with_target_amount(amount.saturating_add(kernel_fee))
            .with_fee_per_input(input_fee)
            .with_total_output_fee(output_fee)
            .with_change_fee(default_output_fee)
            .build()
            .map_err(|e| OutputManagerError::ServiceError(e.to_string()))?;

        let selection_result = bnb
            .search_with_must_select(must_select)
            .map_err(|e| OutputManagerError::ServiceError(e.to_string()))?;

        if selection_result.is_none() {
            let (dust_count, dust_total) = bnb.excluded_dust_summary();
            debug!(
                target: LOG_TARGET,
                "no selection found; {dust_count} outputs totalling {dust_total} were at or below the per-input fee and \
                 were not considered"
            );
            return Err(OutputManagerError::NotEnoughFunds);
        }
        let selection = selection_result.expect("Selection should be valid here");

        // lets ensure we have a valid solution
        if let UtxoSelectionFilter::SpecificOutputs { commitments } = &selection_criteria.filter {
            for co in commitments {
                if !selection
                    .selected_utxos
                    .iter()
                    .any(|u| u.wallet_output.commitment() == co)
                {
                    return Err(OutputManagerError::NoUtxosSelected {
                        criteria: selection_criteria,
                    });
                }
            }
        }

        if let UtxoSelectionFilter::MustInclude { commitments } = &selection_criteria.filter {
            for co in commitments {
                if !selection
                    .selected_utxos
                    .iter()
                    .any(|u| u.wallet_output.commitment() == co)
                {
                    return Err(OutputManagerError::NoUtxosSelected {
                        criteria: selection_criteria,
                    });
                }
            }
        }
        let SelectionResult {
            selected_utxos: utxos,
            final_fee,
            current_value: total_value,
            waste,
            final_target: _,
            has_change,
        } = selection;
        trace!(
            target: LOG_TARGET,
            "select_utxos profile - got solution with {} outputs, {} ms (waste: {})",
            utxos.len(),
            start.elapsed().as_millis(),
            waste,
        );
        // branch and bound does not cound the kernel fee, so we need to include it here
        let final_fee = final_fee.saturating_add(kernel_fee);

        let (mut fee_with_change, mut fee_without_change) = if has_change {
            (final_fee, final_fee.saturating_sub(default_output_fee))
        } else {
            (final_fee.saturating_add(default_output_fee), final_fee)
        };

        let mut utxos = utxos;
        let mut total_value = total_value;
        let mut requires_change_output = has_change;

        // `force_change_output`: branch-and-bound found a selection that needs no change (a perfect match or a
        // selection where the surplus was too small to warrant change). Add one extra UTXO so the transaction produces
        // a meaningful change output, then recompute the fee to account for the extra input and the change output.
        //
        // Branch-and-bound only reports change when the surplus also pays for another input, but the builder makes
        // change whenever the surplus exceeds the change output's fee. For a payload the offline signer will sign,
        // ask the builder's question instead, so an extra input is only added when the builder would find no change.
        let needs_forced_change = match offline_change_fee {
            Some(change_fee) => {
                let inputs_fee = input_fee.saturating_mul(MicroMinotari::from(utxos.len() as u64));
                let fee_without_change = output_fee.saturating_add(inputs_fee).saturating_add(kernel_fee);
                total_value.saturating_sub(amount).saturating_sub(fee_without_change) <= change_fee
            },
            None => !has_change,
        };
        if force_change_enabled && needs_forced_change {
            // Exclude the outputs branch-and-bound already selected (matched by commitment) so the forced extra input
            // is never one of the inputs we are already spending.
            let force_change_candidates: Vec<DbWalletOutput> = force_change_pool
                .into_iter()
                .filter(|c| !utxos.iter().any(|s| s.commitment == c.commitment))
                .collect();
            let marginal_cost = input_fee.saturating_add(default_output_fee);
            let dust_ignore_value = MicroMinotari::from(self.resources.config.dust_ignore_value);
            match select_forced_change_utxo(&force_change_candidates, marginal_cost, dust_ignore_value) {
                Some(extra) => {
                    total_value = total_value.saturating_add(extra.wallet_output.value());
                    utxos.push(extra);
                    requires_change_output = true;
                    let num_inputs = utxos.len() as u64;
                    // Fees are additive in the input/output weights, so recompute from the components (this drops the
                    // dust waste that branch-and-bound folded into the no-change fee, since the surplus is now change).
                    let inputs_fee = input_fee.saturating_mul(MicroMinotari::from(num_inputs));
                    fee_without_change = output_fee.saturating_add(inputs_fee).saturating_add(kernel_fee);
                    fee_with_change = fee_without_change.saturating_add(default_output_fee);
                    debug!(
                        target: LOG_TARGET,
                        "select_utxos force_change_output: added an extra input, now {} inputs, total_value {}",
                        utxos.len(),
                        total_value,
                    );
                    if offline_change_fee.is_some() && !self.resources.config.force_change_output {
                        info!(
                            target: LOG_TARGET,
                            "Added an extra input so the payload for the offline signer has a change output, although \
                             force_change_output is off: the offline signer only signs transactions with change"
                        );
                    }
                },
                None => {
                    debug!(
                        target: LOG_TARGET,
                        "select_utxos force_change_output enabled but no suitable extra UTXO is available to force a \
                         change output; proceeding without change"
                    );
                },
            }
        }

        Ok(UtxoSelection {
            utxos,
            requires_change_output,
            total_value,
            fee_without_change,
            fee_with_change,
        })
    }

    /// Select which unspent transaction outputs to use to send a range limited coin join transaction. Use the specified
    /// selection strategy to choose the outputs. No change output will be produced, and the total value selected will
    /// be >= the target amount plus fee.
    #[allow(clippy::too_many_lines)]
    async fn select_utxos_for_range_limited_coin_join(
        &mut self,
        selection_criteria: UtxoSelectionCriteria,
        fee: FeeType,
        total_output_features_and_scripts_byte_size: usize,
    ) -> Result<UtxoSelection, OutputManagerError> {
        let start = Instant::now();
        let range_limit_criteria =
            selection_criteria
                .clone()
                .range_limit
                .ok_or_else(|| OutputManagerError::RangeLimitError {
                    reason: "Range limit must be specified for range limited coin-join UTXO selection".to_string(),
                    range_exhausted: false,
                })?;
        debug!(
            target: LOG_TARGET,
            "select_utxos_for_range_limited_coin_join target_minimum_amount: {}, fee: {fee}, \
            output_features_and_scripts_byte_size:  {total_output_features_and_scripts_byte_size}, \
            selection_criteria: {selection_criteria:?}",
            range_limit_criteria.target_minimum_amount
        );
        if range_limit_criteria.target_minimum_amount <= range_limit_criteria.range.end {
            return Err(OutputManagerError::RangeLimitError {
                reason: format!(
                    "Target minimum amount {} cannot be less or equal than range end {}",
                    range_limit_criteria.target_minimum_amount, range_limit_criteria.range.end
                ),
                range_exhausted: false,
            });
        }

        // Attempt to get the chain tip height
        let tip_height = self.resources.db.get_last_scanned_height()?;

        let start_new = Instant::now();

        // Find the UTXOs that satisfy the range limit criteria and actual fee
        let fee_estimate = match fee {
            FeeType::TotalFee(fee) => MicroMinotari(fee),
            FeeType::FeePerGram(fee_per_gram) => {
                #[allow(clippy::single_range_in_vec_init)]
                let ranges = vec![range_limit_criteria.range.start..range_limit_criteria.range.end];
                let number_of_outputs =
                    if let Some(bucket) = self.resources.db.count_outputs_in_ranges(ranges, None)?.first() {
                        // 'range_limit_criteria.target_minimum_amount' cannot be zero here as checked above
                        usize::try_from(
                            bucket
                                .total_value
                                .checked_div(range_limit_criteria.target_minimum_amount)
                                .unwrap_or(0),
                        )
                        .unwrap_or(usize::MAX)
                    } else {
                        return Err(OutputManagerError::RangeLimitError {
                            reason: format!(
                                "No outputs could be selected for the specified range: {:?}",
                                range_limit_criteria
                            ),
                            range_exhausted: true,
                        });
                    };
                if number_of_outputs > TRANSACTION_OUTPUTS_LIMIT {
                    return Err(OutputManagerError::TooManyOutputsToFulfillTransaction(format!(
                        "{number_of_outputs} > {TRANSACTION_OUTPUTS_LIMIT}"
                    )));
                }
                let fee_calc = self.get_fee_calc();
                fee_calc.calculate(
                    MicroMinotari(fee_per_gram),
                    1,
                    usize::try_from(range_limit_criteria.transaction_input_limit)
                        .unwrap_or(TRANSACTION_INPUTS_LIMIT as usize),
                    number_of_outputs,
                    total_output_features_and_scripts_byte_size.saturating_mul(number_of_outputs),
                )
            },
        }
        .as_u64();
        if range_limit_criteria.target_minimum_amount < fee_estimate {
            return Err(OutputManagerError::RangeLimitError {
                reason: format!(
                    "Target minimum amount {} is less than the estimated fee {}",
                    range_limit_criteria.target_minimum_amount, fee_estimate
                ),
                range_exhausted: false,
            });
        }

        let selection_criteria = UtxoSelectionCriteria {
            range_limit: Some(RangeLimit {
                target_minimum_amount: range_limit_criteria.target_minimum_amount.saturating_add(fee_estimate),
                ..range_limit_criteria.clone()
            }),
            ..selection_criteria
        };
        let (utxos, total_value) = self.resources.db.get_range_limited_outputs_for_spending(
            &selection_criteria,
            tip_height,
            &self.resources.key_manager,
        )?;
        if utxos.is_empty() {
            return Err(OutputManagerError::RangeLimitError {
                reason: format!(
                    "No outputs could be selected for the specified range: {:?}",
                    range_limit_criteria
                ),
                range_exhausted: true,
            });
        }

        let number_of_outputs = usize::try_from(
            total_value
                .as_u64()
                .saturating_sub(fee_estimate)
                .checked_div(range_limit_criteria.target_minimum_amount)
                .unwrap_or(0),
        )
        .map_err(|_e| OutputManagerError::ConversionError("number_of_outputs".to_string()))?
        .max(1);

        if number_of_outputs > TRANSACTION_OUTPUTS_LIMIT {
            return Err(OutputManagerError::TooManyOutputsToFulfillTransaction(format!(
                "{number_of_outputs} > {TRANSACTION_OUTPUTS_LIMIT}"
            )));
        }

        let fee_without_change = match fee {
            FeeType::TotalFee(fee) => MicroMinotari(fee),
            FeeType::FeePerGram(fee_per_gram) => {
                let fee_calc = self.get_fee_calc();
                fee_calc.calculate(
                    MicroMinotari(fee_per_gram),
                    1,
                    utxos.len(),
                    number_of_outputs,
                    total_output_features_and_scripts_byte_size.saturating_mul(number_of_outputs),
                )
            },
        };
        trace!(
            target: LOG_TARGET,
            "select_utxos_for_range_limited_coin_join profile - get_range_limited_outputs_for_spending: inputs: {}, \
            outputs: {}, ms (at {} ms)",
            utxos.len(),
            start_new.elapsed().as_millis(),
            start.elapsed().as_millis(),
        );

        // For non-standard queries, we want to ensure that the intended UTXOs are selected
        if !selection_criteria.filter.is_standard() && utxos.is_empty() {
            return Err(OutputManagerError::NoUtxosSelected {
                criteria: selection_criteria,
            });
        }

        if total_value.saturating_sub(fee_without_change) < MicroMinotari(range_limit_criteria.target_minimum_amount) {
            return Err(OutputManagerError::RangeLimitError {
                reason: format!(
                    "Total available in range less fee exceeds target value: {} vs. {}",
                    total_value.saturating_sub(fee_without_change),
                    MicroMinotari(range_limit_criteria.target_minimum_amount)
                ),
                range_exhausted: false,
            });
        }

        Ok(UtxoSelection {
            utxos,
            requires_change_output: false,
            total_value,
            fee_without_change,
            fee_with_change: fee_without_change,
        })
    }

    pub fn fetch_spent_outputs(&self) -> Result<Vec<DbWalletOutput>, OutputManagerError> {
        Ok(self.resources.db.fetch_spent_outputs(&self.resources.key_manager)?)
    }

    pub fn fetch_unspent_outputs(&self) -> Result<Vec<DbWalletOutput>, OutputManagerError> {
        Ok(self
            .resources
            .db
            .fetch_all_unspent_outputs(&self.resources.key_manager)?)
    }

    pub fn fetch_outputs_by_query(&self, q: OutputBackendQuery) -> Result<Vec<DbWalletOutput>, OutputManagerError> {
        Ok(self
            .resources
            .db
            .fetch_outputs_by_query(q, &self.resources.key_manager)?)
    }

    pub fn fetch_invalid_outputs(&self) -> Result<Vec<DbWalletOutput>, OutputManagerError> {
        Ok(self.resources.db.get_invalid_outputs(&self.resources.key_manager)?)
    }

    pub fn fetch_many_outputs(&self, outputs: &[FixedHash]) -> Result<Vec<DbWalletOutput>, OutputManagerError> {
        Ok(self
            .resources
            .db
            .fetch_many_outputs(outputs, &self.resources.key_manager)?)
    }

    pub fn fetch_outputs_by_commitments(
        &self,
        commitments: &[CompressedCommitment],
    ) -> Result<Vec<DbWalletOutput>, OutputManagerError> {
        let mut results = Vec::new();
        for commitment in commitments {
            match self
                .resources
                .db
                .fetch_by_commitment(commitment.clone(), &self.resources.key_manager)
            {
                Ok(output) => results.push(output),
                Err(OutputManagerStorageError::ValueNotFound) => {},
                Err(e) => return Err(e.into()),
            }
        }
        Ok(results)
    }

    fn default_features_and_scripts_size(&self) -> Result<usize, OutputManagerError> {
        Ok(recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &OutputFeatures::default(),
            &TariScript::default(),
            &Covenant::default(),
            &MemoField::default(),
        )?)
    }

    /// Returns the rounded-up features-and-scripts size for a self-spend output that will include a payment_id in its
    /// encrypted data. This accounts for the payment_id size as stored by `output_to_self`, so the fee estimate
    /// matches what the transaction builder will compute when the output is finalized.
    fn output_to_self_features_and_scripts_size(&self, payment_id: &MemoField) -> Result<usize, OutputManagerError> {
        let address_and_data = payment_id
            .clone()
            .add_sender_address(
                self.resources.one_sided_tari_address.clone(),
                false,
                MicroMinotari::zero(),
                Some(TxType::PaymentToSelf),
            )
            .map_err(OutputManagerError::InvalidPaymentIdFormat)?;
        Ok(recipient_output_features_and_scripts_size(
            self.resources.consensus_constants.transaction_weight_params(),
            &OutputFeatures::default(),
            &TariScript::default(),
            &Covenant::default(),
            &address_and_data,
        )?)
    }

    pub async fn preview_coin_join_with_commitments(
        &self,
        commitments: Vec<CompressedCommitment>,
        fee_per_gram: MicroMinotari,
    ) -> Result<(Vec<MicroMinotari>, MicroMinotari), OutputManagerError> {
        let src_outputs = self.resources.db.fetch_unspent_outputs_for_spending(
            &UtxoSelectionCriteria::specific(commitments),
            MicroMinotari::zero(),
            None,
            &self.resources.key_manager,
        )?;

        let accumulated_amount = src_outputs.iter().fold(MicroMinotari::zero(), |acc, x| {
            acc.saturating_add(x.wallet_output.value())
        });

        let payment_id =
            MemoField::new_open_from_string(&format!("Coin join {} outputs", src_outputs.len()), TxType::CoinJoin)
                .map_err(OutputManagerError::InvalidPaymentIdFormat)?;
        let output_features_and_scripts_size = self.output_to_self_features_and_scripts_size(&payment_id)?;

        let fee =
            self.get_fee_calc()
                .calculate(fee_per_gram, 1, src_outputs.len(), 1, output_features_and_scripts_size);

        Ok((vec![accumulated_amount.saturating_sub(fee)], fee))
    }

    pub fn preview_coin_split_with_commitments_no_amount(
        &mut self,
        commitments: Vec<CompressedCommitment>,
        number_of_splits: usize,
        fee_per_gram: MicroMinotari,
    ) -> Result<(Vec<MicroMinotari>, MicroMinotari), OutputManagerError> {
        if commitments.is_empty() {
            return Err(OutputManagerError::NoCommitmentsProvided);
        }

        if number_of_splits == 0 {
            return Err(OutputManagerError::InvalidArgument(
                "number_of_splits must be greater than 0".to_string(),
            ));
        }

        let src_outputs = self.resources.db.fetch_unspent_outputs_for_spending(
            &UtxoSelectionCriteria::specific(commitments),
            MicroMinotari::zero(),
            None,
            &self.resources.key_manager,
        )?;

        let output_payment_id =
            MemoField::new_open_from_string(&format!("{number_of_splits} even coin splits"), TxType::CoinSplit)
                .map_err(OutputManagerError::InvalidPaymentIdFormat)?;
        let output_features_and_scripts_size = self.output_to_self_features_and_scripts_size(&output_payment_id)?;

        let fee = self.get_fee_calc().calculate(
            fee_per_gram,
            1,
            src_outputs.len(),
            number_of_splits,
            output_features_and_scripts_size.saturating_mul(number_of_splits),
        );

        let accumulated_amount = src_outputs.iter().fold(MicroMinotari::zero(), |acc, x| {
            acc.saturating_add(x.wallet_output.value())
        });

        let aftertax_amount = accumulated_amount.saturating_sub(fee);
        // The `number_of_splits == 0` guard above proves the divisor is non-zero.
        let amount_per_split = MicroMinotari(
            aftertax_amount
                .as_u64()
                .checked_div(number_of_splits as u64)
                .unwrap_or(0),
        );
        let unspent_remainder = MicroMinotari(
            aftertax_amount
                .as_u64()
                .checked_rem(number_of_splits as u64)
                .unwrap_or(0),
        );
        let mut expected_outputs = vec![];

        for i in 1..=number_of_splits {
            expected_outputs.push(if i == number_of_splits {
                amount_per_split.saturating_add(unspent_remainder)
            } else {
                amount_per_split
            });
        }

        Ok((expected_outputs, fee))
    }

    fn create_coin_split_with_commitments(
        &mut self,
        commitments: Vec<CompressedCommitment>,
        amount_per_split: Option<MicroMinotari>,
        number_of_splits: usize,
        fee_per_gram: MicroMinotari,
    ) -> Result<(TxId, Transaction, MicroMinotari), OutputManagerError> {
        if commitments.is_empty() {
            return Err(OutputManagerError::NoCommitmentsProvided);
        }

        let src_outputs = self.resources.db.fetch_unspent_outputs_for_spending(
            &UtxoSelectionCriteria::specific(commitments),
            MicroMinotari::zero(),
            None,
            &self.resources.key_manager,
        )?;

        match amount_per_split {
            None => self.create_coin_split_even(src_outputs, number_of_splits, fee_per_gram),
            Some(amount_per_split) => {
                self.create_coin_split(src_outputs, amount_per_split, number_of_splits, fee_per_gram)
            },
        }
    }

    fn create_coin_split_auto(
        &mut self,
        amount_per_split: Option<MicroMinotari>,
        number_of_splits: usize,
        fee_per_gram: MicroMinotari,
    ) -> Result<(TxId, Transaction, MicroMinotari), OutputManagerError> {
        match amount_per_split {
            None => Err(OutputManagerError::InvalidArgument(
                "coin split without `amount_per_split` is not supported yet".to_string(),
            )),
            Some(amount_per_split) => {
                let selection = self.select_utxos(
                    amount_per_split.saturating_mul(MicroMinotari(number_of_splits as u64)),
                    UtxoSelectionCriteria::largest_first(self.resources.config.dust_ignore_value),
                    fee_per_gram,
                    number_of_splits,
                    self.default_features_and_scripts_size()
                        .map_err(|e| OutputManagerError::ConversionError(e.to_string()))?
                        .saturating_mul(number_of_splits),
                    Vec::new(),
                    None,
                )?;

                self.create_coin_split(selection.utxos, amount_per_split, number_of_splits, fee_per_gram)
            },
        }
    }

    #[allow(clippy::too_many_lines)]
    fn create_coin_split_even(
        &mut self,
        src_outputs: Vec<DbWalletOutput>,
        number_of_splits: usize,
        fee_per_gram: MicroMinotari,
    ) -> Result<(TxId, Transaction, MicroMinotari), OutputManagerError> {
        if number_of_splits == 0 {
            return Err(OutputManagerError::InvalidArgument(
                "number_of_splits must be greater than 0".to_string(),
            ));
        }

        let output_payment_id =
            MemoField::new_open_from_string(&format!("{number_of_splits} even coin splits"), TxType::CoinSplit)
                .map_err(OutputManagerError::InvalidPaymentIdFormat)?;
        let output_features_and_scripts_size = self.output_to_self_features_and_scripts_size(&output_payment_id)?;

        // accumulated value amount from given source outputs
        let accumulated_amount_with_fee = src_outputs.iter().fold(MicroMinotari::zero(), |acc, x| {
            acc.saturating_add(x.wallet_output.value())
        });

        let fee = self.get_fee_calc().calculate(
            fee_per_gram,
            1,
            src_outputs.len(),
            number_of_splits,
            output_features_and_scripts_size.saturating_mul(number_of_splits),
        );

        if fee >= accumulated_amount_with_fee {
            return Err(OutputManagerError::NotEnoughFunds);
        }

        let accumulated_amount = accumulated_amount_with_fee.saturating_sub(fee);
        // The `number_of_splits == 0` guard above proves the divisor is non-zero.
        let amount_per_split = MicroMinotari(
            accumulated_amount
                .as_u64()
                .checked_div(number_of_splits as u64)
                .unwrap_or(0),
        );
        if amount_per_split == MicroMinotari::zero() {
            return Err(OutputManagerError::NotEnoughFunds);
        }
        let unspent_remainder = MicroMinotari(
            accumulated_amount
                .as_u64()
                .checked_rem(number_of_splits as u64)
                .unwrap_or(0),
        );

        // preliminary balance check
        if self.get_balance(None)?.available_balance < accumulated_amount.saturating_add(fee) {
            return Err(OutputManagerError::NotEnoughFunds);
        }

        trace!(target: LOG_TARGET, "initializing new split (even) transaction");

        let mut tx_builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        tx_builder
            .with_memo(
                MemoField::new_open_from_string(
                    &format!("Coin split transaction, {accumulated_amount} into {number_of_splits} outputs"),
                    TxType::CoinSplit,
                )
                .map_err(OutputManagerError::InvalidPaymentIdFormat)?,
            )
            .with_lock_height(0)
            .with_fee_per_gram(fee_per_gram)
            .with_kernel_features(KernelFeatures::empty());

        // collecting inputs from source outputs
        for input in &src_outputs {
            trace!(
                target: LOG_TARGET,
                "adding transaction input: output_hash=: {:?}",
                input.hash
            );
            tx_builder.with_input(input.wallet_output.clone())?;
        }

        // Every split output is declared up front and built inside `build`, around keys that come from a single
        // reservation. Reserving one key per output would leave every call after the first with no input script keys
        // left to fold in, and its reply would be a bare sender offset private key.
        for i in 1..=number_of_splits {
            // NOTE: adding the unspent `change` to the last output
            let amount_per_split = if i == number_of_splits {
                amount_per_split.saturating_add(unspent_remainder)
            } else {
                amount_per_split
            };

            tx_builder.with_recipient_spec(self.output_to_self_spec(
                OutputFeatures::default(),
                amount_per_split,
                Covenant::default(),
                output_payment_id.clone(),
                MicroMinotari::zero(),
            )?)?;
        }
        tx_builder.reserve_sender_offset_keys(&[])?;

        let finalized = tx_builder.build()?;
        let mut dest_outputs = spec_outputs_to_db_outputs(&finalized);

        // The Transaction Protocol built successfully so we will pull the unspent outputs out of the unspent list and
        // store them until the transaction times out OR is confirmed
        let tx_id = tx_outputs_to_tx_id(
            self.resources.key_manager.get_view_key().pub_key.as_bytes(),
            finalized.transaction.body.outputs(),
        );

        if let Some(change) = finalized.change {
            dest_outputs.push(DbWalletOutput::from_wallet_output(
                change,
                None,
                OutputSource::default(),
                Some(tx_id),
                None,
            ));
        }

        trace!(
            target: LOG_TARGET,
            "Encumber coin split (even) transaction (tx_id={tx_id}) outputs"
        );

        // encumbering transaction
        self.resources
            .db
            .encumber_outputs(tx_id, src_outputs.clone(), dest_outputs)?;
        self.confirm_encumberance(tx_id, None, None, Vec::new())?;

        trace!(
            target: LOG_TARGET,
            "finalizing coin split transaction (tx_id={tx_id})."
        );

        Ok((tx_id, finalized.transaction, accumulated_amount.saturating_add(fee)))
    }

    #[allow(clippy::too_many_lines)]
    fn create_coin_split(
        &mut self,
        src_outputs: Vec<DbWalletOutput>,
        amount_per_split: MicroMinotari,
        number_of_splits: usize,
        fee_per_gram: MicroMinotari,
    ) -> Result<(TxId, Transaction, MicroMinotari), OutputManagerError> {
        if number_of_splits == 0 {
            return Err(OutputManagerError::InvalidArgument(
                "number_of_splits must be greater than 0".to_string(),
            ));
        }

        if amount_per_split == MicroMinotari::zero() {
            return Err(OutputManagerError::InvalidArgument(
                "amount_per_split must be greater than 0".to_string(),
            ));
        }

        let total_split_amount = MicroMinotari::from(amount_per_split.as_u64().saturating_mul(number_of_splits as u64));

        // accumulated value amount from given source outputs
        let accumulated_amount = src_outputs.iter().fold(MicroMinotari::zero(), |acc, x| {
            acc.saturating_add(x.wallet_output.value())
        });

        if total_split_amount >= accumulated_amount {
            return Err(OutputManagerError::NotEnoughFunds);
        }

        let payment_id = MemoField::new_open_from_string(
            &format!("Coin split, {accumulated_amount} into {number_of_splits} outputs"),
            TxType::CoinSplit,
        )
        .map_err(OutputManagerError::InvalidPaymentIdFormat)?;
        let output_features_and_scripts_size = self.output_to_self_features_and_scripts_size(&payment_id)?;

        let fee_without_change = self.get_fee_calc().calculate(
            fee_per_gram,
            1,
            src_outputs.len(),
            number_of_splits,
            output_features_and_scripts_size.saturating_mul(number_of_splits),
        );

        // checking whether a total output value is enough
        if accumulated_amount < total_split_amount.saturating_add(fee_without_change) {
            error!(
                target: LOG_TARGET,
                "failed to split coins, not enough funds with `fee_without_change` included"
            );
            return Err(OutputManagerError::NotEnoughFunds);
        }

        let final_fee = match accumulated_amount
            .saturating_sub(total_split_amount.saturating_add(fee_without_change))
            .as_u64()
        {
            0 => fee_without_change,
            _ => self.get_fee_calc().calculate(
                fee_per_gram,
                1,
                src_outputs.len(),
                number_of_splits.saturating_add(1),
                output_features_and_scripts_size.saturating_mul(number_of_splits.saturating_add(1)),
            ),
        };

        // checking, again, whether a total output value is enough
        if accumulated_amount < total_split_amount.saturating_add(final_fee) {
            error!(
                target: LOG_TARGET,
                "failed to split coins, not enough funds with `final_fee` included"
            );
            return Err(OutputManagerError::NotEnoughFunds);
        }

        // preliminary balance check
        if self.get_balance(None)?.available_balance < total_split_amount.saturating_add(final_fee) {
            return Err(OutputManagerError::NotEnoughFunds);
        }

        let change = accumulated_amount.saturating_sub(total_split_amount.saturating_add(final_fee));

        // ----------------------------------------------------------------------------
        // initializing new transaction

        trace!(target: LOG_TARGET, "initializing new split transaction");

        let mut tx_builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        let payment_id = MemoField::new_open_from_string(
            &format!("Coin split, {accumulated_amount} into {number_of_splits} outputs"),
            TxType::CoinSplit,
        )
        .map_err(OutputManagerError::InvalidPaymentIdFormat)?;
        tx_builder
            .with_memo(payment_id.clone())
            .with_lock_height(0)
            .with_fee_per_gram(fee_per_gram)
            .with_kernel_features(KernelFeatures::empty());

        // collecting inputs from source outputs
        for output in &src_outputs {
            trace!(
                target: LOG_TARGET,
                "adding transaction input: output_hash=: {:?}",
                output.hash
            );
            tx_builder.with_input(output.wallet_output.clone())?;
        }

        // ----------------------------------------------------------------------------
        // initializing primary outputs

        for _ in 0..number_of_splits {
            tx_builder.with_recipient_spec(self.output_to_self_spec(
                OutputFeatures::default(),
                amount_per_split,
                Covenant::default(),
                payment_id.clone(),
                MicroMinotari::zero(),
            )?)?;
        }
        tx_builder.reserve_sender_offset_keys(&[])?;

        let has_leftover_change = change > MicroMinotari::zero();

        let finalized = tx_builder.build()?;
        let mut dest_outputs = spec_outputs_to_db_outputs(&finalized);

        // The Transaction Protocol built successfully so we will pull the unspent outputs out of the unspent list and
        // store them until the transaction times out OR is confirmed
        let tx_id = tx_outputs_to_tx_id(
            self.resources.key_manager.get_view_key().pub_key.as_bytes(),
            finalized.transaction.body.outputs(),
        );

        trace!(
            target: LOG_TARGET,
            "Encumber coin split transaction (tx_id={tx_id}) outputs"
        );

        trace!(
            target: LOG_TARGET,
            "finalizing coin split transaction (tx_id={tx_id})."
        );

        // again, to obtain output for leftover change
        if let Some(change) = finalized.change {
            // obtaining output for the `change`

            // appending `change` output to the result
            dest_outputs.push(DbWalletOutput::from_wallet_output(
                change,
                None,
                OutputSource::default(),
                Some(tx_id),
                None,
            ));
        }

        // encumbering transaction
        self.resources
            .db
            .encumber_outputs(tx_id, src_outputs.clone(), dest_outputs)?;
        self.confirm_encumberance(tx_id, None, None, Vec::new())?;

        trace!(
            target: LOG_TARGET,
            "finalizing coin split transaction (tx_id={tx_id})."
        );

        let value = if has_leftover_change {
            total_split_amount
        } else {
            total_split_amount.saturating_add(final_fee)
        };

        Ok((tx_id, finalized.transaction, value))
    }

    /// Build an output paying back to this wallet.
    ///
    /// `sender_offset` must have been reserved from the transaction builder the output will be added to, so that the
    /// key is netted out of the script offset.
    /// Declare an output the wallet is sending to itself.
    ///
    /// The output cannot be built here: it needs a sender offset key, and the builder only reserves those once it
    /// knows how many outputs the transaction has - a single `get_script_offset` call for the whole transaction is
    /// what keeps both sides of that sum blinded. The fee the memo records is filled in by the builder, so it is
    /// left at zero here.
    fn output_to_self_spec(
        &self,
        output_features: OutputFeatures,
        amount: MicroMinotari,
        covenant: Covenant,
        payment_id: MemoField,
        minimum_value_promise: MicroMinotari,
    ) -> Result<RecipientSpec, OutputManagerError> {
        let payment_id = payment_id
            .add_sender_address(
                self.resources.one_sided_tari_address.clone(),
                false,
                MicroMinotari::zero(),
                Some(TxType::PaymentToSelf),
            )
            .map_err(OutputManagerError::InvalidPaymentIdFormat)?;
        Ok(RecipientSpec::to_self(amount, output_features, payment_id)
            .with_covenant(covenant)
            .with_minimum_value_promise(minimum_value_promise))
    }

    #[allow(clippy::too_many_lines)]
    pub fn create_coin_join(
        &mut self,
        commitments: Vec<CompressedCommitment>,
        fee_per_gram: MicroMinotari,
        payment_id: MemoField,
    ) -> Result<(TxId, Transaction, MicroMinotari), OutputManagerError> {
        // An empty list would select every unspent output, including ones the wallet cannot spend alone
        if commitments.is_empty() {
            return Err(OutputManagerError::NoCommitmentsProvided);
        }
        let output_features_and_scripts_size = self.output_to_self_features_and_scripts_size(&payment_id)?;

        let src_outputs = self.resources.db.fetch_unspent_outputs_for_spending(
            &UtxoSelectionCriteria::specific(commitments),
            MicroMinotari::zero(),
            None,
            &self.resources.key_manager,
        )?;

        let accumulated_amount_with_fee = src_outputs.iter().fold(MicroMinotari::zero(), |acc, x| {
            acc.saturating_add(x.wallet_output.value())
        });

        let fee =
            self.get_fee_calc()
                .calculate(fee_per_gram, 1, src_outputs.len(), 1, output_features_and_scripts_size);

        let accumulated_amount = accumulated_amount_with_fee.saturating_sub(fee);

        // checking, again, whether a total output value is enough
        if accumulated_amount == MicroMinotari::zero() {
            error!(target: LOG_TARGET, "failed to join coins, not enough funds");
            return Err(OutputManagerError::NotEnoughFunds);
        }

        // preliminary balance check
        if self.get_balance(None)?.available_balance < accumulated_amount {
            return Err(OutputManagerError::NotEnoughFunds);
        }

        // ----------------------------------------------------------------------------
        // initializing new transaction

        trace!(target: LOG_TARGET, "initializing new join transaction");

        let mut tx_builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        tx_builder
            .with_memo(payment_id.clone())
            .with_lock_height(0)
            .with_fee_per_gram(fee_per_gram)
            .with_kernel_features(KernelFeatures::empty());

        // collecting inputs from source outputs
        for input in &src_outputs {
            trace!(
                target: LOG_TARGET,
                "adding transaction input: output_hash=: {:?}",
                input.hash
            );
            tx_builder.with_input(input.wallet_output.clone())?;
        }

        tx_builder.with_recipient_spec(self.output_to_self_spec(
            OutputFeatures::default(),
            accumulated_amount,
            Covenant::default(),
            payment_id.clone(),
            MicroMinotari::zero(),
        )?)?;
        tx_builder.reserve_sender_offset_keys(&[])?;

        let finalized = tx_builder.build()?;
        let outputs = spec_outputs_to_db_outputs(&finalized);

        // The Transaction Protocol built successfully so we will pull the unspent outputs out of the unspent list and
        // store them until the transaction times out OR is confirmed
        let tx_id = tx_outputs_to_tx_id(
            self.resources.key_manager.get_view_key().pub_key.as_bytes(),
            finalized.transaction.body.outputs(),
        );

        trace!(
            target: LOG_TARGET,
            "Encumber coin join transaction (tx_id={tx_id}) outputs"
        );

        // encumbering transaction
        self.resources
            .db
            .encumber_outputs(tx_id, src_outputs.clone(), outputs)?;
        self.confirm_encumberance(tx_id, None, None, Vec::new())?;

        trace!(
            target: LOG_TARGET,
            "finalizing coin join transaction (tx_id={tx_id})."
        );

        Ok((tx_id, finalized.transaction, accumulated_amount.saturating_add(fee)))
    }

    pub fn scrape_wallet(
        &mut self,
        fee_per_gram: MicroMinotari,
    ) -> Result<Vec<(TxId, TransactionBuilder<TKeyManagerInterface>)>, OutputManagerError> {
        self.scrape_wallet_with_limit(fee_per_gram, TRANSACTION_INPUTS_LIMIT as usize)
    }

    pub fn scrape_wallet_with_limit(
        &mut self,
        fee_per_gram: MicroMinotari,
        max_inputs_per_tx: usize,
    ) -> Result<Vec<(TxId, TransactionBuilder<TKeyManagerInterface>)>, OutputManagerError> {
        let src_outputs = self
            .resources
            .db
            .fetch_all_unspent_outputs(&self.resources.key_manager)?
            .into_iter()
            .filter(is_sweepable)
            .collect::<Vec<_>>();

        if src_outputs.is_empty() || max_inputs_per_tx == 0 {
            debug!(target: LOG_TARGET, "scrape_wallet called but wallet has no unspent outputs");
            return Ok(vec![]);
        }

        let mut prepared_batches = Vec::new();
        for batch in src_outputs.chunks(max_inputs_per_tx) {
            let tx_id = TxId::new_random();
            let mut builder = TransactionBuilder::new(
                self.resources.consensus_constants.clone(),
                self.resources.key_manager.clone(),
                self.resources.network,
            )?;
            builder
                .with_fee_per_gram(fee_per_gram)
                .with_memo(
                    MemoField::new_open_from_string("scraping wallet", TxType::PaymentToOther)
                        .map_err(OutputManagerError::InvalidPaymentIdFormat)?,
                )
                .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount);

            for uo in batch {
                builder.with_input(uo.wallet_output.clone())?;
            }

            prepared_batches.push((tx_id, builder, batch));
        }

        let mut batches = Vec::with_capacity(prepared_batches.len());
        for (tx_id, builder, batch) in prepared_batches {
            if let Err(e) = self.resources.db.encumber_outputs(tx_id, batch.to_vec(), vec![]) {
                for (encumbered_tx_id, _) in &batches {
                    if let Err(cancel_err) = self.resources.db.cancel_pending_transaction_outputs(*encumbered_tx_id) {
                        warn!(
                            target: LOG_TARGET,
                            "Failed to cancel pending outputs for batch {encumbered_tx_id} after encumber error: {cancel_err}"
                        );
                    }
                }
                return Err(e.into());
            }
            batches.push((tx_id, builder));
        }
        debug!(
            target: LOG_TARGET,
            "scrape_wallet: created {} transaction batch(es) from {} unspent outputs",
            batches.len(),
            src_outputs.len()
        );
        Ok(batches)
    }

    /// Fetch an unspent output from the base node. Every request handler that reaches the base node goes through here.
    /// The request is raced against the shutdown signal: the service loop holds that signal while it awaits a handler,
    /// so an unraced call (bounded only by the HTTP client's connect and read timeouts) would hold the wallet's
    /// shutdown drain open. On shutdown the request is dropped and `OutputManagerError::Shutdown` is returned.
    pub async fn fetch_unspent_outputs_from_node(
        &mut self,
        hash: HashOutput,
    ) -> Result<Option<TransactionOutput>, OutputManagerError> {
        let mut shutdown = self.resources.shutdown_signal.clone();
        let connectivity = &self.resources.connectivity;
        let fetch = async move {
            connectivity
                .obtain_base_node_wallet_rpc_client()
                .await
                .fetch_utxo(hash.to_vec())
                .await
                .map_err(|e| OutputManagerError::BaseNodeClientError(e.to_string()))
        };
        tokio::select! {
            biased;
            _ = shutdown.wait() => Err(OutputManagerError::Shutdown),
            res = fetch => res,
        }
    }

    #[allow(clippy::too_many_lines)]
    pub fn create_claim_sha_atomic_swap_transaction(
        &mut self,
        output: TransactionOutput,
        pre_image: CompressedPublicKey,
        fee_per_gram: MicroMinotari,
    ) -> Result<(TxId, MicroMinotari, MicroMinotari, Transaction), OutputManagerError> {
        // Only claim the HTLC shape this wallet sends, locked to this pre-image and claimable by our spend key; the
        // output comes from the base node and is otherwise untrusted.
        let lock_hash: [u8; 32] = Sha256::digest(pre_image.as_bytes()).into();
        let own_spend_key = self.resources.key_manager.get_spend_key().pub_key;
        let is_our_htlc = htlc_script_parts(&output.script)
            .is_some_and(|(hash, claim_key, _, _)| *hash == lock_hash && *claim_key == own_spend_key);
        if !is_our_htlc {
            return Err(OutputManagerError::InvalidArgument(
                "Output is not an HTLC claimable by this wallet with the given pre-image".to_string(),
            ));
        }
        let shared_secret = self.resources.key_manager.get_diffie_hellman_shared_secret(
            &self.resources.key_manager.get_view_key().key_id,
            &output.sender_offset_public_key,
        )?;
        let encryption_key = public_key_to_output_encryption_key(&shared_secret)?;
        if let Ok((amount, spending_key, payment_id)) =
            EncryptedData::decrypt_data(&encryption_key, &output.commitment, &output.encrypted_data)
        {
            output.verify_mask(&self.resources.factories.range_proof, &spending_key, amount.as_u64())?;
            let commitment_mask_key_id = self.resources.key_manager.create_encrypted_key(spending_key, None)?;

            let recovered_output = WalletOutput::new_from_transaction_output(
                amount,
                commitment_mask_key_id,
                payment_id,
                output,
                inputs!(pre_image),
                self.resources.key_manager.get_spend_key().key_id,
            );

            // Create builder with no recipients (other than ourselves)
            let mut builder = TransactionBuilder::new(
                self.resources.consensus_constants.clone(),
                self.resources.key_manager.clone(),
                self.resources.network,
            )?;
            builder
                .with_lock_height(0)
                .with_fee_per_gram(fee_per_gram)
                .with_memo(
                    MemoField::new_open_from_string("SHA-XTR atomic swap", TxType::ClaimAtomicSwap)
                        .map_err(OutputManagerError::InvalidPaymentIdFormat)?,
                )
                .with_tx_type(TxType::ClaimAtomicSwap)
                .with_kernel_features(KernelFeatures::empty())
                .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount)
                .with_input(recovered_output)?;
            // Everything left after the fee goes to a change output, and its sender offset key comes from the
            // one reservation this transaction makes.
            builder.reserve_sender_offset_keys(&[])?;

            let mut outputs = Vec::new();

            let finalized = builder.build()?;

            let fee = finalized.fee;
            if let Some(wallet_output) = finalized.change {
                let change_output = DbWalletOutput::from_wallet_output(
                    wallet_output,
                    None,
                    OutputSource::AtomicSwap,
                    Some(finalized.tx_id),
                    None,
                );
                outputs.push(change_output);
            };
            trace!(target: LOG_TARGET, "Claiming HTLC with transaction ({}).", finalized.tx_id);

            // The HTLC output was sent to us by the counterparty and is not in our output DB, so there is nothing to
            // encumber on the spend side.
            self.resources
                .db
                .encumber_outputs(finalized.tx_id, Vec::new(), outputs)?;
            self.confirm_encumberance(finalized.tx_id, None, None, Vec::new())?;

            Ok((finalized.tx_id, fee, amount.saturating_sub(fee), finalized.transaction))
        } else {
            Err(OutputManagerError::TransactionError(TransactionError::RangeProofError(
                "Atomic swap: Encrypted value could not be decrypted!".to_string(),
            )))
        }
    }

    pub fn create_htlc_refund_transaction(
        &mut self,
        output_hash: HashOutput,
        fee_per_gram: MicroMinotari,
    ) -> Result<(TxId, MicroMinotari, MicroMinotari, Transaction), OutputManagerError> {
        let db_output = self
            .resources
            .db
            .get_unspent_output(output_hash, &self.resources.key_manager)?;

        let own_spend_key = self.resources.key_manager.get_spend_key().pub_key;
        let is_our_htlc = htlc_script_parts(db_output.wallet_output.script())
            .is_some_and(|(_, _, _, refund_key)| *refund_key == own_spend_key);
        if !is_our_htlc {
            return Err(OutputManagerError::InvalidArgument(
                "Output is not an HTLC refundable by this wallet".to_string(),
            ));
        }

        let amount = db_output.wallet_output.value();
        // The HTLC script hashes the top stack item before branching; any value that is not the pre-image takes the
        // refund branch, so push our own spend key as the dummy.
        let mut input = db_output.wallet_output.clone();
        input.set_input_data(inputs!(own_spend_key));

        // Create builder with no recipients (other than ourselves)
        let mut builder = TransactionBuilder::new(
            self.resources.consensus_constants.clone(),
            self.resources.key_manager.clone(),
            self.resources.network,
        )?;
        builder
            .with_lock_height(0)
            .with_fee_per_gram(fee_per_gram)
            .with_memo(
                MemoField::new_open_from_string("SHA-XTR atomic refund", TxType::HtlcAtomicSwapRefund)
                    .map_err(OutputManagerError::InvalidPaymentIdFormat)?,
            )
            .with_tx_type(TxType::HtlcAtomicSwapRefund)
            .with_kernel_features(KernelFeatures::empty())
            .with_prevent_fee_gt_amount(self.resources.config.prevent_fee_gt_amount)
            .with_input(input)?;
        // Everything left after the fee goes to a change output, and its sender offset key comes from the one
        // reservation this transaction makes.
        builder.reserve_sender_offset_keys(&[])?;

        let mut outputs = Vec::new();

        let finalized = builder.build()?;
        let fee = finalized.fee;

        if let Some(wallet_output) = finalized.change {
            let change_output = DbWalletOutput::from_wallet_output(
                wallet_output,
                None,
                OutputSource::HtlcRefund,
                Some(finalized.tx_id),
                None,
            );
            outputs.push(change_output);
        };
        trace!(target: LOG_TARGET, "Claiming HTLC refund with transaction ({}).", finalized.tx_id);

        self.resources
            .db
            .encumber_outputs(finalized.tx_id, vec![db_output], outputs)?;
        self.confirm_encumberance(finalized.tx_id, None, None, Vec::new())?;
        Ok((finalized.tx_id, fee, amount.saturating_sub(fee), finalized.transaction))
    }

    /// Persist a one-sided payment script for a Comms Public/Private key. These are the scripts that this wallet knows
    /// to look for when scanning for one-sided payments
    fn add_known_script(&mut self, known_script: KnownOneSidedPaymentScript) -> Result<(), OutputManagerError> {
        debug!(target: LOG_TARGET, "Adding new script to output manager service");
        // It is not a problem if the script has already been persisted
        match self
            .resources
            .db
            .add_known_script(known_script, &self.resources.key_manager)
        {
            Ok(_) => (),
            Err(OutputManagerStorageError::DieselError(DieselError::DatabaseError(
                DatabaseErrorKind::UniqueViolation,
                _,
            ))) => {
                trace!(target: LOG_TARGET, "Duplicate script not added");
            },
            Err(OutputManagerStorageError::DuplicateScript) => {
                trace!(target: LOG_TARGET, "Duplicate script not added");
            },
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    // Scanning outputs addressed to this wallet
    #[allow(clippy::too_many_lines)]
    fn scan_outputs_for_one_sided_payments(
        &mut self,
        outputs: Vec<TransactionOutput>,
    ) -> Result<Vec<RecoveredOutput>, OutputManagerError> {
        let mut known_keys = Vec::new();
        let known_scripts = self
            .resources
            .db
            .get_all_known_one_sided_payment_scripts(&self.resources.key_manager)?;
        for known_script in known_scripts {
            known_keys.push((
                self.resources
                    .key_manager
                    .get_public_key_at_key_id(&known_script.script_key_id)?,
                known_script.script_key_id.clone(),
            ));
        }

        let view_key = self.resources.key_manager.get_view_key();

        let mut scanned_outputs = vec![];

        for output in outputs {
            if let [Opcode::PushPubKey(scanned_pk)] = output.script.as_slice() {
                if let Some(matched_key) = known_keys.iter().find(|x| &x.0 == scanned_pk.as_ref()) {
                    let Some(shared_secret) = not_ours_if_invalid_key(
                        self.resources
                            .key_manager
                            .get_diffie_hellman_shared_secret(&view_key.key_id, &output.sender_offset_public_key),
                    )?
                    else {
                        continue;
                    };

                    let encryption_key = public_key_to_output_encryption_key(&shared_secret)?;
                    let script_private_key = matched_key.clone().1;

                    if let Ok((committed_value, spending_key, payment_id)) =
                        EncryptedData::decrypt_data(&encryption_key, &output.commitment, &output.encrypted_data)
                    {
                        // A mask that does not open the commitment means the output is not ours
                        match output.verify_mask(
                            &self.resources.factories.range_proof,
                            &spending_key,
                            committed_value.into(),
                        ) {
                            Ok(()) => {},
                            Err(TransactionError::InvalidMask) => continue,
                            Err(e) => return Err(e.into()),
                        }
                        let commitment_mask_key_id =
                            self.resources.key_manager.create_encrypted_key(spending_key, None)?;

                        let rewound_output = WalletOutput::new_from_transaction_output(
                            committed_value,
                            commitment_mask_key_id,
                            payment_id,
                            output,
                            ExecutionStack::new(vec![]),
                            script_private_key,
                        );

                        scanned_outputs.push((
                            rewound_output,
                            OutputSource::OneSided,
                            RecoveryProvenance::DiffieHellman,
                        ));
                    }
                }
                // it is not some known key, so lets try and see if this is a stealth tx for us
                else {
                    let Some(shared_secret) = not_ours_if_invalid_key(
                        self.resources
                            .key_manager
                            .get_diffie_hellman_shared_secret(&view_key.key_id, &output.sender_offset_public_key),
                    )?
                    else {
                        continue;
                    };

                    let encryption_key = public_key_to_output_encryption_key(&shared_secret)?;
                    if let Ok((committed_value, commitment_mask_private_key, payment_id)) =
                        EncryptedData::decrypt_data(&encryption_key, &output.commitment, &output.encrypted_data)
                    {
                        let commitment_mask_key_id = &self
                            .resources
                            .key_manager
                            .create_encrypted_key(commitment_mask_private_key.clone(), None)?;

                        // A mask that does not open the commitment means the output is not ours
                        match output.verify_mask(
                            &self.resources.factories.range_proof,
                            &commitment_mask_private_key,
                            committed_value.into(),
                        ) {
                            Ok(()) => {},
                            Err(TransactionError::InvalidMask) => continue,
                            Err(e) => return Err(e.into()),
                        }
                        let script_spending_key = self.resources.key_manager.stealth_address_script_spending_key(
                            commitment_mask_key_id,
                            &self.resources.key_manager.get_spend_key().pub_key,
                        )?;

                        if script_spending_key != **scanned_pk {
                            continue;
                        }

                        let script_key = TariKeyId::Derived {
                            key: SerializedKeyString::from(commitment_mask_key_id.to_string()),
                        };

                        let recovered_output = WalletOutput::new_from_transaction_output(
                            committed_value,
                            commitment_mask_key_id.clone(),
                            payment_id,
                            output,
                            ExecutionStack::new(vec![]),
                            script_key,
                        );

                        scanned_outputs.push((
                            recovered_output,
                            OutputSource::StealthOneSided,
                            RecoveryProvenance::DiffieHellman,
                        ));
                    }
                }
            }
        }

        self.import_onesided_outputs(scanned_outputs, &view_key.pub_key)
    }

    // Scanning outputs addressed to this wallet
    #[allow(clippy::too_many_lines)]
    fn scan_outputs_for_multisig(
        &mut self,
        outputs: Vec<TransactionOutput>,
    ) -> Result<Vec<RecoveredOutput>, OutputManagerError> {
        // 1. Get all your wallet's public keys (or just the spend key for now)
        let mut scanned_outputs = vec![];

        let view_key = self.resources.key_manager.get_view_key().pub_key;
        for output in outputs {
            // 2. Check if the script is a multisig script

            if let [
                Opcode::CheckMultiSigVerify(_m, _n, pubkeys, _msg),
                Opcode::PushPubKey(scanned_pk),
            ] = output.script.as_slice()
            {
                debug!(
                    target: LOG_TARGET,
                    "Found multisig script in output with tx_id: {:?}, pubkeys: {:?}",
                    TxId::new_deterministic(view_key.as_bytes(), &output.hash()),
                    pubkeys
                );

                if let Some((commitment_mask_key_id, committed_value, payment_id, provenance)) =
                    not_ours_if_invalid_key(self.resources.key_manager.try_output_key_recovery(
                        output.commitment(),
                        output.encrypted_data(),
                        &output.sender_offset_public_key,
                    ))?
                    .flatten()
                {
                    let script_spending_key = self.resources.key_manager.stealth_address_script_spending_key(
                        &commitment_mask_key_id,
                        &self.resources.key_manager.get_spend_key().pub_key,
                    )?;

                    if script_spending_key != **scanned_pk {
                        continue;
                    }

                    let script_key = TariKeyId::Derived {
                        key: SerializedKeyString::from(commitment_mask_key_id.to_string()),
                    };

                    let recovered_output = WalletOutput::new_from_transaction_output(
                        committed_value,
                        commitment_mask_key_id,
                        payment_id,
                        output,
                        ExecutionStack::new(vec![]),
                        script_key,
                    );
                    scanned_outputs.push((recovered_output, OutputSource::Multisig, provenance));
                }
            }
        }

        self.import_onesided_outputs(scanned_outputs, &view_key)
    }

    // Import scanned outputs into the wallet
    fn import_onesided_outputs(
        &self,
        scanned_outputs: Vec<(WalletOutput, OutputSource, RecoveryProvenance)>,
        view_key: &CompressedPublicKey,
    ) -> Result<Vec<RecoveredOutput>, OutputManagerError> {
        let mut rewound_outputs = Vec::with_capacity(scanned_outputs.len());

        for (output, output_source, provenance) in scanned_outputs {
            if let Err(reason) = exclusively_spendable(
                output.features().output_type,
                output.script(),
                output.covenant(),
                provenance.into(),
            ) {
                warn!(
                    target: LOG_TARGET,
                    "Skipping scanned output {}: {reason}",
                    output.commitment().to_hex()
                );
                continue;
            }
            let tx_id = output.calculate_tx_id(view_key.as_bytes());
            let db_output = DbWalletOutput::from_wallet_output(output.clone(), None, output_source, Some(tx_id), None);
            let hash = db_output.hash;

            match self
                .resources
                .db
                .add_unspent_output_with_tx_id(tx_id, db_output.clone(), &self.resources.key_manager)
            {
                Ok(_) => {
                    trace!(
                        target: LOG_TARGET,
                        "One-sided payment Output {} with value {} recovered",
                        db_output.commitment.to_hex(),
                        db_output.wallet_output.value(),
                    );

                    rewound_outputs.push(RecoveredOutput {
                        output,
                        hash,
                        provenance,
                    })
                },
                Err(OutputManagerStorageError::DuplicateOutput) => {
                    warn!(
                        target: LOG_TARGET,
                        "Attempt to add scanned output {} that already exists. Ignoring the output.",
                        db_output.commitment.to_hex()
                    );
                },
                Err(err) => {
                    return Err(err.into());
                },
            }
        }

        Ok(rewound_outputs)
    }

    fn get_fee_calc(&self) -> Fee {
        Fee::new(*self.resources.consensus_constants.transaction_weight_params())
    }
}

/// Use the provided output when encumbering an aggregate UTXO or not, for use with
/// `fn encumber_aggregate_utxo`
#[derive(Clone)]
pub enum UseOutput {
    /// The transaction output will be fetched from the blockchain
    FromBlockchain(HashOutput),
    /// The transaction output must be provided
    AsProvided(Box<TransactionOutput>),
}

fn get_multi_sig_script_components(
    script: &TariScript,
    tx_id: TxId,
) -> Result<(Vec<CompressedPublicKey>, u8), OutputManagerError> {
    if let Some(Opcode::CheckMultiSigVerifyAggregatePubKey(m, _n, keys, _msg)) = script.as_slice().get(3) {
        Ok((keys.clone(), *m))
    } else {
        Err(OutputManagerError::ServiceError(format!(
            "Invalid script (TxId: {tx_id})"
        )))
    }
}

/// The outputs the builder constructed from this wallet's own recipient specs, ready to be stored.
///
/// A spec built output does not exist until `build` runs - its sender offset key is only reserved once the builder
/// knows how many outputs the transaction has - and what `build` returns is the version that went into the body,
/// after the encrypted data was written with the final fee. Storing anything else would record a hash the chain
/// does not have, and txo validation looks outputs up by hash.
fn spec_outputs_to_db_outputs(finalized: &FinalizedTransaction) -> Vec<DbWalletOutput> {
    finalized
        .spec_outputs
        .iter()
        .map(|output| {
            DbWalletOutput::from_wallet_output(
                output.clone(),
                None,
                OutputSource::default(),
                Some(finalized.tx_id),
                None,
            )
        })
        .collect()
}

fn service_error_with_id(tx_id: TxId, err: String, log_error: bool) -> OutputManagerError {
    let err_str = format!("TxId: {tx_id} ({err})");
    if log_error {
        error!(target: LOG_TARGET, "{err_str}");
    }
    OutputManagerError::ServiceError(err_str)
}

/// This struct holds the detailed balance of the Output Manager Service.
#[derive(Debug, Clone, PartialEq)]
pub struct Balance {
    /// The current balance that is available to spend
    pub available_balance: MicroMinotari,
    /// The amount of the available balance that is current time-locked, None if no chain tip is provided
    pub time_locked_balance: Option<MicroMinotari>,
    /// The current balance of funds that are due to be received but have not yet been confirmed
    pub pending_incoming_balance: MicroMinotari,
    /// The current balance of funds encumbered in pending outbound transactions that have not been confirmed
    pub pending_outgoing_balance: MicroMinotari,
}

impl Balance {
    pub fn zero() -> Self {
        Self {
            available_balance: Default::default(),
            time_locked_balance: None,
            pending_incoming_balance: Default::default(),
            pending_outgoing_balance: Default::default(),
        }
    }
}

impl fmt::Display for Balance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Available balance: {}", self.available_balance)?;
        if let Some(locked) = self.time_locked_balance {
            writeln!(f, "Time locked: {locked}")?;
        }
        writeln!(f, "Pending incoming balance: {}", self.pending_incoming_balance)?;
        writeln!(f, "Pending outgoing balance: {}", self.pending_outgoing_balance)?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct UtxoSelection {
    utxos: Vec<DbWalletOutput>,
    requires_change_output: bool,
    total_value: MicroMinotari,
    fee_without_change: MicroMinotari,
    fee_with_change: MicroMinotari,
}

#[allow(dead_code)]
impl UtxoSelection {
    pub fn as_final_fee(&self) -> MicroMinotari {
        if self.requires_change_output {
            return self.fee_with_change;
        }
        self.fee_without_change
    }

    pub fn requires_change_output(&self) -> bool {
        self.requires_change_output
    }

    /// Total value of the selected inputs
    pub fn total_value(&self) -> MicroMinotari {
        self.total_value
    }

    pub fn num_selected(&self) -> usize {
        self.utxos.len()
    }

    pub fn into_selected(self) -> Vec<DbWalletOutput> {
        self.utxos
    }

    pub fn iter(&self) -> impl Iterator<Item = &DbWalletOutput> + '_ {
        self.utxos.iter()
    }
}

/// What the wallet can spend on its own: never burns, outputs with a covenant or multisig deposits.
fn is_sweepable(o: &DbWalletOutput) -> bool {
    matches!(
        o.wallet_output.features().output_type,
        OutputType::Standard | OutputType::Coinbase
    ) && o.wallet_output.covenant().is_empty() &&
        o.source != OutputSource::Multisig &&
        // As the selection queries: a Nop script only on a user import
        (o.source == OutputSource::Imported || !matches!(o.wallet_output.script().as_slice(), [Opcode::Nop]))
}

/// Choose an extra UTXO to force a transaction to produce a meaningful change output (see
/// [`OutputManagerServiceConfig::force_change_output`]).
///
/// `candidates` must already exclude the outputs being spent. `marginal_cost` is the additional fee of adding one input
/// plus a change output; a candidate must exceed it for the resulting change to be positive. Candidates above
/// `marginal_cost + dust_ignore_value` produce non-dust change and are preferred (one is chosen at random). If none
/// qualify, the largest candidate that still covers `marginal_cost` is used. Returns `None` when no candidate can
/// create change.
fn select_forced_change_utxo(
    candidates: &[DbWalletOutput],
    marginal_cost: MicroMinotari,
    dust_ignore_value: MicroMinotari,
) -> Option<DbWalletOutput> {
    if candidates.is_empty() {
        return None;
    }
    let values: Vec<MicroMinotari> = candidates.iter().map(|u| u.wallet_output.value()).collect();
    let index = pick_forced_change_index(&values, marginal_cost, dust_ignore_value, |len| {
        rand::rng().random_range(0..len)
    })?;
    candidates.get(index).cloned()
}

/// Pure selection logic for [`select_forced_change_utxo`], factored out so it can be unit tested without constructing
/// wallet outputs. `random_pick` is given the number of preferred (non-dust) candidates and must return an index less
/// than that number. Returns the index (into `values`) of the chosen candidate, or `None` if none can create change.
fn pick_forced_change_index(
    values: &[MicroMinotari],
    marginal_cost: MicroMinotari,
    dust_ignore_value: MicroMinotari,
    random_pick: impl FnOnce(usize) -> usize,
) -> Option<usize> {
    let min_meaningful = marginal_cost.saturating_add(dust_ignore_value);
    // Prefer candidates large enough to yield a non-dust change output, picked at random.
    let meaningful: Vec<usize> = values
        .iter()
        .enumerate()
        .filter(|(_, v)| **v >= min_meaningful)
        .map(|(i, _)| i)
        .collect();
    if !meaningful.is_empty() {
        let pick = random_pick(meaningful.len()).min(meaningful.len().saturating_sub(1));
        return meaningful.get(pick).copied();
    }
    // Otherwise fall back to the largest candidate that still covers the marginal cost (so change is at least
    // positive).
    values
        .iter()
        .enumerate()
        .filter(|(_, v)| **v > marginal_cost)
        .max_by_key(|(_, v)| **v)
        .map(|(i, _)| i)
}

#[derive(Debug, Clone)]
pub struct OutputInfoByTxId {
    pub statuses: Vec<OutputStatus>,
    pub mined_height: Option<u64>,
    pub block_hash: Option<BlockHash>,
}

impl Display for OutputInfoByTxId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "OutputInfoByTxId {{ statuses: {:?}, mined_height: {:?}, block_hash: {:?} }}",
            self.statuses,
            self.mined_height,
            if let Some(hash) = self.block_hash {
                hash.to_hex()
            } else {
                "None".to_string()
            }
        )?;
        Ok(())
    }
}

/// Number of output rows processed per iteration of the legacy-key migration.
const LEGACY_KEY_MIGRATION_BATCH_SIZE: i64 = 100;

/// Convert one stored key-id string from the legacy encoding to the current `TariKeyId` encoding.
///
/// Returns the converted string and whether a conversion actually happened. If the input already parses as a
/// current `TariKeyId` the original string is returned unchanged. If both `TariKeyId::from_str` and
/// `LegacyTariKeyId::from_str` reject the input, or the legacy-to-current conversion errors, the original string
/// is returned unchanged and `converted = false` is reported so the caller can decide whether to write it back.
fn convert_one_key_id<KM: LegacyTransactionKeyManagerInterface>(
    raw: &str,
    output_id: i32,
    field_name: &str,
    key_manager: &KM,
) -> (String, bool) {
    use std::str::FromStr;
    if TariKeyId::from_str(raw).is_ok() {
        // Already in current format - nothing to do.
        return (raw.to_string(), false);
    }
    match LegacyTariKeyId::from_str(raw) {
        Ok(legacy_id) => match key_manager.convert_legacy_tari_key_id_to_current(&legacy_id) {
            Ok(current_id) => (current_id.to_string(), true),
            Err(e) => {
                warn!(
                    target: LOG_TARGET,
                    "Legacy key migration: could not convert {field_name} for output id={output_id}: {e}"
                );
                (raw.to_string(), false)
            },
        },
        Err(e) => {
            warn!(
                target: LOG_TARGET,
                "Legacy key migration: unrecognised {field_name} format for output id={output_id}: {e}"
            );
            (raw.to_string(), false)
        },
    }
}

/// Sleep between batches to yield to the main service event loop and avoid `SQLITE_BUSY` contention against the
/// shared connection pool. The migration is a one-time, non-time-critical task, so a short pause is appropriate.
const LEGACY_KEY_MIGRATION_BATCH_PAUSE_MS: u64 = 50;

/// Background task that converts any `spending_key` / `script_private_key` column values stored in the legacy
/// `LegacyTariKeyId` encoding to the current `TariKeyId` encoding.
///
/// The LIKE filter in `OutputSql::find_outputs_with_legacy_key_ids` targets the substrings `"managed."` and
/// `"imported."` - the only two legacy variants without a current `TariKeyId` equivalent. Using substring
/// matching rather than prefix enumeration catches every nesting depth (`derived.managed.X`,
/// `encrypted.<bytes>.imported.<pubkey>`, `derived.derived.managed.X`, etc.) in a single filter.
///
/// Iteration uses **keyset pagination** on `outputs.id` (`id > last_id`, `ORDER BY id ASC`). This guarantees
/// the migration always makes forward progress through the table, even if some rows fail to convert and remain
/// in the LIKE filter. Without keyset paging, a row stuck in the filter would be re-fetched on every iteration
/// and the task would loop forever at 100% CPU.
///
/// Rows whose conversion fails are left in their original legacy form. They will still be converted lazily on
/// read via the existing fallback path in `OutputSql::to_db_wallet_output`, so functionality is preserved.
///
/// Errors for individual rows are logged and skipped. Errors fetching a batch cause the migration to abort
/// early with a warning.
async fn migrate_legacy_output_keys<TBackend, TWalletConnectivity, TKeyManagerInterface>(
    resources: OutputManagerResources<TBackend, TWalletConnectivity, TKeyManagerInterface>,
) where
    TBackend: OutputManagerBackend + 'static,
    TWalletConnectivity: Send,
    TKeyManagerInterface: LegacyTransactionKeyManagerInterface,
{
    let mut last_id: i32 = 0;
    let mut total_migrated: usize = 0;
    let mut total_unconvertable: usize = 0;

    loop {
        // `resources` holds a shutdown signal, so the wallet's shutdown drain waits for this task: stop between batches
        if resources.shutdown_signal.is_triggered() {
            info!(
                target: LOG_TARGET,
                "Legacy key migration: stopped by shutdown after {total_migrated} outputs, will resume on next start"
            );
            return;
        }
        let batch = match resources
            .db
            .fetch_outputs_with_legacy_key_ids(last_id, LEGACY_KEY_MIGRATION_BATCH_SIZE)
        {
            Ok(b) => b,
            Err(e) => {
                warn!(
                    target: LOG_TARGET,
                    "Legacy key migration: failed to fetch next batch - aborting migration early: {e}"
                );
                return;
            },
        };

        if batch.is_empty() {
            break;
        }

        for (output_id, spending_key_str, script_key_str) in &batch {
            let (new_spending, spending_converted) =
                convert_one_key_id(spending_key_str, *output_id, "spending_key", &resources.key_manager);
            let (new_script, script_converted) =
                convert_one_key_id(script_key_str, *output_id, "script_private_key", &resources.key_manager);

            if !spending_converted && !script_converted {
                // Nothing changed - writing back is a no-op. Keyset paging advances past this row anyway.
                total_unconvertable = total_unconvertable.saturating_add(1);
                continue;
            }

            if let Err(e) = resources.db.update_output_key_ids(*output_id, new_spending, new_script) {
                warn!(
                    target: LOG_TARGET,
                    "Legacy key migration: failed to update output id={output_id}: {e}"
                );
            } else {
                total_migrated = total_migrated.saturating_add(1);
            }
        }

        // Advance the keyset cursor to the largest id seen in this batch. Rows are ORDER BY id ASC so the last
        // tuple holds the max.
        if let Some((max_id, _, _)) = batch.last() {
            last_id = *max_id;
        }

        // Yield so the main service event loop and any other DB consumers can make progress.
        tokio::time::sleep(std::time::Duration::from_millis(LEGACY_KEY_MIGRATION_BATCH_PAUSE_MS)).await;
    }

    if total_migrated > 0 {
        info!(
            target: LOG_TARGET,
            "Legacy key migration complete: {total_migrated} output(s) converted to current key-id format \
             ({total_unconvertable} row(s) could not be converted)."
        );
    } else {
        debug!(
            target: LOG_TARGET,
            "Legacy key migration: no legacy key-ids found requiring conversion."
        );
    }
}

#[cfg(test)]
mod force_change_output_tests {
    use tari_transaction_components::MicroMinotari;

    use super::pick_forced_change_index;

    const MARGINAL: MicroMinotari = MicroMinotari(10);
    const DUST: MicroMinotari = MicroMinotari(100);
    // Anything above MARGINAL + DUST = 110 yields a meaningful (non-dust) change output.

    #[test]
    fn prefers_meaningful_candidates_using_random_pick() {
        // Indices 1 and 3 are above the meaningful threshold (110). The injected random pick selects the second of
        // them.
        let values = vec![
            MicroMinotari(50),
            MicroMinotari(200),
            MicroMinotari(80),
            MicroMinotari(500),
        ];
        let chosen = pick_forced_change_index(&values, MARGINAL, DUST, |len| {
            assert_eq!(len, 2); // only the two meaningful candidates are offered to the random picker
            1
        });
        assert_eq!(chosen, Some(3));
    }

    #[test]
    fn random_pick_out_of_range_is_clamped() {
        let values = vec![MicroMinotari(200), MicroMinotari(300)];
        let chosen = pick_forced_change_index(&values, MARGINAL, DUST, |_len| usize::MAX);
        // Clamped to the last meaningful candidate rather than panicking/indexing out of bounds.
        assert_eq!(chosen, Some(1));
    }

    #[test]
    fn falls_back_to_largest_when_no_meaningful_candidate() {
        // None exceed the meaningful threshold (110), but two exceed the marginal cost (10): pick the largest of those.
        let values = vec![
            MicroMinotari(5),  // below marginal cost, cannot create change
            MicroMinotari(40), // covers marginal cost
            MicroMinotari(90), // largest that covers marginal cost
        ];
        let chosen = pick_forced_change_index(&values, MARGINAL, DUST, |_| {
            panic!("random pick must not be used when falling back to the largest candidate")
        });
        assert_eq!(chosen, Some(2));
    }

    #[test]
    fn returns_none_when_no_candidate_covers_marginal_cost() {
        let values = vec![MicroMinotari(1), MicroMinotari(10)]; // none strictly greater than marginal cost (10)
        let chosen = pick_forced_change_index(&values, MARGINAL, DUST, |_| 0);
        assert_eq!(chosen, None);
    }

    #[test]
    fn returns_none_for_empty_candidates() {
        let chosen = pick_forced_change_index(&[], MARGINAL, DUST, |_| 0);
        assert_eq!(chosen, None);
    }
}
