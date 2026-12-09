// Copyright 2026 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

//! One-off migration that marks every stored output the wallet cannot spend alone (see
//! [`crate::output_manager_service::exclusive_spend`]) as [`OutputStatus::Invalid`], and cancels the transaction each
//! was received in with [`TxCancellationReason::NotExclusivelySpendable`]. Earlier versions stored such outputs as
//! ordinary funds.
//!
//! It follows [`crate::output_manager_service::invalid_mask_migration`]: it is gated by a flag in the client key/value
//! store, runs from `OutputManagerService::start` before any TXO validation can start, and keeps transactions it could
//! not cancel under a pending key that is retried, without a rescan, on later starts. Order of operations: scan,
//! persist the coupled transaction ids, cancel them, mark the outputs Invalid, write the flag. Once Invalid, the
//! revival guard keeps them there.

use std::collections::BTreeSet;

use borsh::BorshDeserialize;
use log::*;
use tari_common_types::types::CompressedCommitment;
use tari_script::TariScript;
use tari_transaction_components::transaction_components::{EncryptedData, OutputType, covenants::Covenant};
use tari_transaction_key_manager::legacy_key_manager::LegacyTransactionKeyManagerInterface;
use tari_utilities::{ByteArray, hex::to_hex};

use crate::{
    output_manager_service::{
        commitment_mask::error_kind,
        exclusive_spend::{NotExclusive, stored_output_exclusively_spendable},
        invalid_mask_migration::{
            InvalidMaskMigrationError,
            InvalidOutputTransactionSink,
            MigrationFlagStore,
            load_pending_tx_ids,
            reconcile_coupled_transactions,
            store_pending_tx_ids,
        },
        storage::{
            OutputSource,
            OutputStatus,
            database::{OutputManagerBackend, OutputManagerDatabase, OutputSpendCheckRow},
        },
    },
    transaction_service::storage::models::TxCancellationReason,
};

const LOG_TARGET: &str = "wallet::output_manager_service::exclusive_spend_migration";

/// Client key/value store key recording that the migration has completed. Its value is the number of outputs that
/// were marked invalid.
pub const EXCLUSIVE_SPEND_MIGRATION_KEY: &str = "migration.exclusive_spend.v1";

/// Client key/value store key holding the ids of coupled transactions that still need cancelling (comma separated).
/// Removed when empty.
pub const EXCLUSIVE_SPEND_PENDING_TXS_KEY: &str = "migration.exclusive_spend.v1.pending_txs";

/// Number of output rows fetched per page.
const BATCH_SIZE: i64 = 1000;

/// Counts from a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExclusiveSpendMigrationSummary {
    /// Outputs checked, in any status
    pub scanned: usize,
    /// Outputs with a covenant
    pub covenants: usize,
    /// Outputs whose script does not require a key only this wallet holds
    pub scripts_not_bound_to_wallet: usize,
    /// Received or imported outputs of a type the wallet does not receive funds in
    pub output_types: usize,
    /// Outputs that could not be checked (a column could not be decoded, or the view key check failed); left
    /// unchanged
    pub unverifiable: usize,
    /// Outputs that fail the check but that this wallet already spent in a mined transaction; left unchanged
    pub skipped_spent_by_wallet: usize,
    /// Outputs whose status was changed to `Invalid`
    pub marked_invalid: usize,
    /// Coupled transactions cancelled by this run
    pub transactions_cancelled: usize,
    /// Coupled transactions dropped: not found, or a non-retryable error
    pub transactions_not_reconciled: usize,
    /// Coupled transactions dropped without cancelling: not inbound, or no output received in them fails the check
    /// (an id injected into the app-writable pending key)
    pub transactions_rejected_unverified: usize,
    /// Coupled transactions that failed with a retryable error; they stay pending and are retried on the next start
    pub reconciliation_errors: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclusiveSpendMigrationOutcome {
    /// The completion flag was already set and nothing was pending
    AlreadyCompleted,
    /// The run finished and the flag is set
    Completed(ExclusiveSpendMigrationSummary),
    /// The outputs are done and the flag is set, but some transactions are still pending a retry
    Incomplete(ExclusiveSpendMigrationSummary),
}

/// Run the migration unless it has already completed for this wallet. This is CPU-bound and synchronous; call it from
/// a blocking context.
pub fn run_exclusive_spend_migration<F, B, KM>(
    flag_store: &F,
    tx_sink: Option<&dyn InvalidOutputTransactionSink>,
    output_db: &OutputManagerDatabase<B>,
    key_manager: &KM,
) -> Result<ExclusiveSpendMigrationOutcome, InvalidMaskMigrationError>
where
    F: MigrationFlagStore + ?Sized,
    B: OutputManagerBackend + 'static,
    KM: LegacyTransactionKeyManagerInterface,
{
    let mut summary = ExclusiveSpendMigrationSummary::default();
    if flag_store.get_migration_flag(EXCLUSIVE_SPEND_MIGRATION_KEY)?.is_some() {
        let pending = load_pending_tx_ids(flag_store, EXCLUSIVE_SPEND_PENDING_TXS_KEY)?;
        if pending.is_empty() {
            return Ok(ExclusiveSpendMigrationOutcome::AlreadyCompleted);
        }
        let remaining = reconcile_transactions(tx_sink, output_db, key_manager, &pending, &mut summary);
        store_pending_tx_ids(flag_store, EXCLUSIVE_SPEND_PENDING_TXS_KEY, &remaining)?;
        return Ok(outcome(summary));
    }

    info!(target: LOG_TARGET, "Exclusive spend migration: checking all stored outputs");
    let mut to_invalidate = Vec::new();
    let mut pending = load_pending_tx_ids(flag_store, EXCLUSIVE_SPEND_PENDING_TXS_KEY)?;
    let mut last_id = 0;
    loop {
        let batch = output_db.fetch_outputs_for_spend_check(last_id, BATCH_SIZE)?;
        let Some(last) = batch.last() else {
            break;
        };
        last_id = last.id;

        for row in &batch {
            summary.scanned = summary.scanned.saturating_add(1);
            let reason = match check_row(row, key_manager) {
                Ok(Ok(())) => continue,
                Ok(Err(_)) if spent_by_wallet(tx_sink, row) => {
                    summary.skipped_spent_by_wallet = summary.skipped_spent_by_wallet.saturating_add(1);
                    info!(
                        target: LOG_TARGET,
                        "Exclusive spend migration: output id={} was spent by this wallet; leaving it unchanged",
                        row.id
                    );
                    continue;
                },
                Ok(Err(reason)) => reason,
                Err(why) => {
                    summary.unverifiable = summary.unverifiable.saturating_add(1);
                    warn!(
                        target: LOG_TARGET,
                        "Exclusive spend migration: output id={} cannot be checked ({why}); leaving it unchanged",
                        row.id
                    );
                    continue;
                },
            };
            let count = match reason {
                NotExclusive::Covenant => &mut summary.covenants,
                NotExclusive::ScriptNotBoundToWallet => &mut summary.scripts_not_bound_to_wallet,
                NotExclusive::OutputType(_) => &mut summary.output_types,
            };
            *count = count.saturating_add(1);
            warn!(
                target: LOG_TARGET,
                "Exclusive spend migration: output id={} commitment {} (status {}): {reason}; marking Invalid",
                row.id,
                to_hex(&row.commitment),
                OutputStatus::try_from(row.status).map_or_else(|_| format!("unknown({})", row.status), |s| s.to_string()),
            );
            // A row that is already Invalid still has its receiving record cancelled
            if row.status != OutputStatus::Invalid as i32 {
                to_invalidate.push(row.id);
            }
            if let Some(tx_id) = row.received_in_tx_id {
                pending.insert(tx_id.as_u64());
            }
        }
    }

    store_pending_tx_ids(flag_store, EXCLUSIVE_SPEND_PENDING_TXS_KEY, &pending)?;
    let remaining = reconcile_transactions(tx_sink, output_db, key_manager, &pending, &mut summary);
    store_pending_tx_ids(flag_store, EXCLUSIVE_SPEND_PENDING_TXS_KEY, &remaining)?;

    summary.marked_invalid = output_db.mark_outputs_invalid(to_invalidate)?;
    flag_store.set_migration_flag(EXCLUSIVE_SPEND_MIGRATION_KEY, summary.marked_invalid.to_string())?;
    info!(target: LOG_TARGET, "Exclusive spend migration complete: {summary:?}");
    Ok(outcome(summary))
}

fn outcome(summary: ExclusiveSpendMigrationSummary) -> ExclusiveSpendMigrationOutcome {
    if summary.reconciliation_errors > 0 {
        ExclusiveSpendMigrationOutcome::Incomplete(summary)
    } else {
        ExclusiveSpendMigrationOutcome::Completed(summary)
    }
}

/// Decode the row and run the stored output check on it. `Err` says why the row cannot be checked.
fn check_row<KM: LegacyTransactionKeyManagerInterface>(
    row: &OutputSpendCheckRow,
    key_manager: &KM,
) -> Result<Result<(), NotExclusive>, String> {
    let undecodable = |column: &str| format!("undecodable {column}");
    let commitment = CompressedCommitment::from_vec(&row.commitment).map_err(|_| undecodable("commitment"))?;
    let encrypted_data = EncryptedData::from_bytes(&row.encrypted_data).map_err(|_| undecodable("encrypted data"))?;
    let script = TariScript::from_bytes(&row.script).map_err(|_| undecodable("script"))?;
    let covenant = Covenant::deserialize(&mut row.covenant.as_slice()).map_err(|_| undecodable("covenant"))?;
    let output_type = u8::try_from(row.output_type)
        .ok()
        .and_then(OutputType::from_byte)
        .ok_or_else(|| undecodable("output type"))?;
    let source = OutputSource::try_from(row.source).map_err(|_| undecodable("source"))?;
    stored_output_exclusively_spendable(
        key_manager,
        source,
        &commitment,
        &encrypted_data,
        output_type,
        &script,
        &covenant,
    )
    .map_err(|e| format!("view key check failed ({})", error_kind(&e)))
}

/// `true` if the wallet itself spent the output in a mined transaction: the funds were the wallet's to use, so the
/// output and the record of receiving it stay as they are. Only a mined spend (to anyone, the wallet included) that has
/// this output as an input counts,
/// because `spent_in_tx_id` survives the output being put back to unspent, so it can point at a spend that never made
/// it. Without a sink nothing can be checked, so the output is flagged.
fn spent_by_wallet(tx_sink: Option<&dyn InvalidOutputTransactionSink>, row: &OutputSpendCheckRow) -> bool {
    let (Some(sink), Some(tx_id)) = (tx_sink, row.spent_in_tx_id) else {
        return false;
    };
    let Ok(commitment) = CompressedCommitment::from_vec(&row.commitment) else {
        return false;
    };
    sink.spent_by_own_mined_transaction(tx_id, &commitment)
        .inspect_err(|e| {
            warn!(
                target: LOG_TARGET,
                "Exclusive spend migration: could not check whether output id={} was spent by transaction {tx_id}: {}",
                row.id,
                e.message
            );
        })
        .unwrap_or(false)
}

/// Cancel the coupled transactions through the shared reconciliation, re-checking each against the outputs table.
fn reconcile_transactions<B, KM>(
    tx_sink: Option<&dyn InvalidOutputTransactionSink>,
    output_db: &OutputManagerDatabase<B>,
    key_manager: &KM,
    tx_ids: &BTreeSet<u64>,
    summary: &mut ExclusiveSpendMigrationSummary,
) -> BTreeSet<u64>
where
    B: OutputManagerBackend + 'static,
    KM: LegacyTransactionKeyManagerInterface,
{
    let (retry, counts) = reconcile_coupled_transactions(
        tx_sink,
        tx_ids,
        TxCancellationReason::NotExclusivelySpendable,
        "Exclusive spend migration",
        |tx_id| {
            Ok(output_db
                .fetch_outputs_for_spend_check_by_received_tx(tx_id)?
                .iter()
                .any(|row| matches!(check_row(row, key_manager), Ok(Err(_))) && !spent_by_wallet(tx_sink, row)))
        },
    );
    summary.transactions_cancelled = summary.transactions_cancelled.saturating_add(counts.cancelled);
    summary.transactions_not_reconciled = summary
        .transactions_not_reconciled
        .saturating_add(counts.not_reconciled);
    summary.transactions_rejected_unverified = summary
        .transactions_rejected_unverified
        .saturating_add(counts.rejected_unverified);
    summary.reconciliation_errors = summary.reconciliation_errors.saturating_add(counts.errors);
    retry
}
