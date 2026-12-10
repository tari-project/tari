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

mod backend;
use std::{
    fmt::{Debug, Display, Error, Formatter},
    ops::Range,
    sync::Arc,
};

pub use backend::OutputManagerBackend;
use log::*;
use tari_common_types::{
    transaction::TxId,
    types::{CompressedCommitment, CompressedSignature, FixedHash, HashOutput},
};
use tari_transaction_components::{
    MicroMinotari,
    transaction_components::{OutputType, TransactionOutput},
};
use tari_transaction_key_manager::legacy_key_manager::LegacyTransactionKeyManagerInterface;
use tari_utilities::hex::Hex;

use crate::output_manager_service::{
    error::OutputManagerStorageError,
    input_selection::UtxoSelectionCriteria,
    service::Balance,
    storage::{
        OutputStatus,
        models::{DbWalletOutput, KnownOneSidedPaymentScript},
        sqlite_db::{CoinBucket, ReceivedOutputInfoForBatch, SpentOutputInfoForBatch},
    },
};

const LOG_TARGET: &str = "wallet::output_manager_service::database";

#[derive(Debug, Copy, Clone)]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Debug, Clone)]
pub struct OutputBackendQuery {
    pub tip_height: i64,
    pub status: Vec<OutputStatus>,
    pub commitments: Vec<CompressedCommitment>,
    pub pagination: Option<(i64, i64)>,
    pub value_min: Option<(i64, bool)>,
    pub value_max: Option<(i64, bool)>,
    pub sorting: Vec<(&'static str, SortDirection)>,
}

impl Default for OutputBackendQuery {
    fn default() -> Self {
        Self {
            tip_height: i64::MAX,
            status: vec![OutputStatus::Spent],
            commitments: vec![],
            pagination: None,
            value_min: None,
            value_max: None,
            sorting: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DbKey {
    SpentOutput(String),
    UnspentOutput(String),
    UnspentOutputHash(HashOutput),
    AnyOutputByCommitment(CompressedCommitment),
    TimeLockedUnspentOutputs(u64),
    UnspentOutputs,
    SpentOutputs,
    InvalidOutputs,
    KnownOneSidedPaymentScripts,
    OutputsByTxIdAndStatus(TxId, OutputStatus),
}

#[derive(Debug)]
pub enum DbValue {
    SpentOutput(Box<DbWalletOutput>),
    UnspentOutput(Box<DbWalletOutput>),
    UnspentOutputs(Vec<DbWalletOutput>),
    SpentOutputs(Vec<DbWalletOutput>),
    InvalidOutputs(Vec<DbWalletOutput>),
    KnownOneSidedPaymentScripts(Vec<KnownOneSidedPaymentScript>),
    AnyOutput(Box<DbWalletOutput>),
    AnyOutputs(Vec<DbWalletOutput>),
}

pub enum DbKeyValuePair {
    UnspentOutput(CompressedCommitment, Box<DbWalletOutput>),
    UnspentOutputWithTxId(CompressedCommitment, (TxId, Box<DbWalletOutput>)),
    OutputToBeReceived(CompressedCommitment, (TxId, Box<DbWalletOutput>)),
    KnownOneSidedPaymentScripts(KnownOneSidedPaymentScript),
}

pub enum WriteOperation {
    Insert(DbKeyValuePair),
    Remove(DbKey),
}

/// The columns of a stored output needed to re-check that its commitment opens to its stored value and commitment
/// mask key. Values are raw column values; interpretation is left to the caller.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputMaskVerificationRow {
    /// Primary key, used as the keyset pagination cursor
    pub id: i32,
    /// Compressed commitment bytes
    pub commitment: Vec<u8>,
    /// Commitment mask key id, as stored (current or legacy `TariKeyId` string)
    pub spending_key: String,
    /// Stored value in MicroMinotari
    pub value: i64,
    /// Raw `OutputStatus` value
    pub status: i32,
    /// The transaction the output was received in, if any
    pub received_in_tx_id: Option<TxId>,
    /// The transaction the output was spent in, if any
    pub spent_in_tx_id: Option<TxId>,
}

/// The columns of a stored output needed to decide whether the wallet can spend it alone. Values are raw column
/// values; interpretation is left to the caller.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputSpendCheckRow {
    /// Primary key, used as the keyset pagination cursor
    pub id: i32,
    /// Compressed commitment bytes
    pub commitment: Vec<u8>,
    /// Raw `OutputStatus` value
    pub status: i32,
    /// The transaction the output was received in, if any
    pub received_in_tx_id: Option<TxId>,
    /// The transaction this wallet last recorded spending the output in, if any. It can be stale: a row put back to
    /// unspent keeps it
    pub spent_in_tx_id: Option<TxId>,
    /// `TariScript` bytes
    pub script: Vec<u8>,
    /// Raw `OutputType` value
    pub output_type: i32,
    /// Borsh encoded covenant
    pub covenant: Vec<u8>,
    /// `EncryptedData` bytes
    pub encrypted_data: Vec<u8>,
    /// Raw `OutputSource` value
    pub source: i32,
}

/// This structure holds an inner type that implements the `OutputManagerBackend` trait and contains the more complex
/// data access logic required by the module built onto the functionality defined by the trait
#[derive(Clone)]
pub struct OutputManagerDatabase<T> {
    db: Arc<T>,
}

impl<T> OutputManagerDatabase<T>
where T: OutputManagerBackend + 'static
{
    pub fn new(db: T) -> Self {
        Self { db: Arc::new(db) }
    }

    pub fn get_last_scanned_height(&self) -> Result<Option<u64>, OutputManagerStorageError> {
        self.db.get_last_scanned_height()
    }

    pub fn add_unspent_output<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        output: DbWalletOutput,
        key_manager: &KM,
    ) -> Result<(), OutputManagerStorageError> {
        self.db.write(
            WriteOperation::Insert(DbKeyValuePair::UnspentOutput(
                output.commitment.clone(),
                Box::new(output),
            )),
            key_manager,
        )?;

        Ok(())
    }

    pub fn add_unspent_output_with_tx_id<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        tx_id: TxId,
        output: DbWalletOutput,
        key_manager: &KM,
    ) -> Result<(), OutputManagerStorageError> {
        self.db.write(
            WriteOperation::Insert(DbKeyValuePair::UnspentOutputWithTxId(
                output.commitment.clone(),
                (tx_id, Box::new(output)),
            )),
            key_manager,
        )?;

        Ok(())
    }

    pub fn add_unvalidated_output(&self, tx_id: TxId, output: DbWalletOutput) -> Result<(), OutputManagerStorageError> {
        self.db.add_unvalidated_output(output, tx_id)?;

        Ok(())
    }

    pub fn add_output_to_be_received<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        tx_id: TxId,
        output: DbWalletOutput,
        key_manager: &KM,
    ) -> Result<(), OutputManagerStorageError> {
        self.db.write(
            WriteOperation::Insert(DbKeyValuePair::OutputToBeReceived(
                output.commitment.clone(),
                (tx_id, Box::new(output)),
            )),
            key_manager,
        )?;

        Ok(())
    }

    pub fn get_balance(
        &self,
        current_tip_for_time_lock_calculation: Option<u64>,
    ) -> Result<Balance, OutputManagerStorageError> {
        self.db.get_balance(current_tip_for_time_lock_calculation)
    }

    pub fn count_outputs_in_ranges(
        &self,
        ranges: Vec<Range<u64>>,
        tip_height: Option<u64>,
    ) -> Result<Vec<CoinBucket>, OutputManagerStorageError> {
        self.db.count_outputs_in_ranges(ranges, tip_height)
    }

    pub fn get_balance_payment_id(
        &self,
        current_tip_for_time_lock_calculation: Option<u64>,
        payment_id: Vec<u8>,
    ) -> Result<Balance, OutputManagerStorageError> {
        self.db
            .get_balance_payment_id(current_tip_for_time_lock_calculation, payment_id)
    }

    /// This method is called when a transaction is built to be sent. It will encumber unspent outputs against a pending
    /// transaction in the short term.
    pub fn encumber_outputs(
        &self,
        tx_id: TxId,
        outputs_to_send: Vec<DbWalletOutput>,
        outputs_to_receive: Vec<DbWalletOutput>,
    ) -> Result<(), OutputManagerStorageError> {
        self.db
            .short_term_encumber_outputs(tx_id, None, &outputs_to_send, &outputs_to_receive)
    }

    /// As `encumber_outputs`, for a transaction that replaces `replacing`: its inputs stay locked to it until
    /// `confirm_encumbered_outputs` moves them.
    pub fn encumber_replacement_outputs(
        &self,
        tx_id: TxId,
        replacing: TxId,
        outputs_to_send: Vec<DbWalletOutput>,
    ) -> Result<(), OutputManagerStorageError> {
        self.db
            .short_term_encumber_outputs(tx_id, Some(replacing), &outputs_to_send, &[])
    }

    /// This method is called when a transaction is finished being negotiated. This will fully encumber the outputs
    /// against a pending transaction.
    pub fn confirm_encumbered_outputs(
        &self,
        tx_id: TxId,
        tx_id_update: Option<TxId>,
        replacing: Option<TxId>,
        change_outputs: Vec<DbWalletOutput>,
    ) -> Result<(), OutputManagerStorageError> {
        self.db
            .confirm_encumbered_outputs(tx_id, tx_id_update, replacing, &change_outputs)
    }

    /// Clear all pending transaction encumberances marked as short term. These are the result of an unfinished
    /// transaction negotiation
    pub fn clear_short_term_encumberances(&self) -> Result<(), OutputManagerStorageError> {
        self.db.clear_short_term_encumberances()
    }

    /// See `OutputManagerBackend::release_unrecorded_transaction`.
    pub fn release_unrecorded_transaction(&self, tx_id: TxId) -> Result<(), OutputManagerStorageError> {
        self.db.release_unrecorded_transaction(tx_id)
    }

    /// When a pending transaction is cancelled the encumbered outputs are moved back to the `unspent_outputs`
    /// collection.
    pub fn cancel_pending_transaction_outputs(&self, tx_id: TxId) -> Result<(), OutputManagerStorageError> {
        self.db.cancel_pending_or_completed_transaction(tx_id, true)
    }

    /// When a completed transaction is cancelled the encumbered outputs are moved back to the `unspent_outputs`
    /// collection.
    pub fn cancel_completed_transaction_outputs(&self, tx_id: TxId) -> Result<(), OutputManagerStorageError> {
        self.db.cancel_pending_or_completed_transaction(tx_id, false)
    }

    pub fn fetch_all_unspent_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let result = match self.db.fetch(&DbKey::UnspentOutputs, key_manager)? {
            Some(DbValue::UnspentOutputs(outputs)) => outputs,
            Some(other) => return unexpected_result(DbKey::UnspentOutputs, other),
            None => vec![],
        };
        Ok(result)
    }

    pub fn fetch_by_commitment<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        commitment: CompressedCommitment,
        key_manager: &KM,
    ) -> Result<DbWalletOutput, OutputManagerStorageError> {
        let req = DbKey::AnyOutputByCommitment(commitment);
        match self.db.fetch(&req, key_manager)? {
            Some(DbValue::AnyOutput(output)) => Ok(*output),
            Some(other) => unexpected_result(req, other),
            None => Err(OutputManagerStorageError::ValueNotFound),
        }
    }

    pub fn fetch_with_features<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        feature: OutputType,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        self.db.fetch_with_features(feature, key_manager)
    }

    /// Retrieves UTXOs within a specified limited range with minimum target amount for spending
    pub fn get_range_limited_outputs_for_spending<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        selection_criteria: &UtxoSelectionCriteria,
        tip_height: Option<u64>,
        key_manager: &KM,
    ) -> Result<(Vec<DbWalletOutput>, MicroMinotari), OutputManagerStorageError> {
        let utxos = self
            .db
            .get_range_limited_outputs_for_spending(selection_criteria, tip_height, key_manager)?;
        Ok(utxos)
    }

    /// Retrieves UTXOs than can be spent, sorted by priority, then value from smallest to largest.
    pub fn fetch_unspent_outputs_for_spending<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        selection_criteria: &UtxoSelectionCriteria,
        amount: MicroMinotari,
        tip_height: Option<u64>,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let utxos =
            self.db
                .fetch_unspent_outputs_for_spending(selection_criteria, amount.as_u64(), tip_height, key_manager)?;
        Ok(utxos)
    }

    pub fn fetch_spent_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let uo = match self.db.fetch(&DbKey::SpentOutputs, key_manager) {
            Ok(None) => log_error(
                DbKey::SpentOutputs,
                OutputManagerStorageError::UnexpectedResult("Could not retrieve spent outputs".to_string()),
            ),
            Ok(Some(DbValue::SpentOutputs(uo))) => Ok(uo),
            Ok(Some(other)) => unexpected_result(DbKey::SpentOutputs, other),
            Err(e) => log_error(DbKey::SpentOutputs, e),
        }?;
        Ok(uo)
    }

    pub fn fetch_unconfirmed_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let utxos = self.db.fetch_unspent_mined_unconfirmed_outputs(key_manager)?;
        Ok(utxos)
    }

    pub fn fetch_sorted_unspent_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let mut utxos = self.db.fetch_sorted_unspent_outputs(key_manager)?;
        utxos.sort();
        Ok(utxos)
    }

    pub fn fetch_mined_unspent_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let utxos = self.db.fetch_mined_unspent_outputs(key_manager)?;
        Ok(utxos)
    }

    pub fn fetch_invalid_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        timestamp: i64,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let utxos = self.db.fetch_invalid_outputs(timestamp, key_manager)?;
        Ok(utxos)
    }

    pub fn get_timelocked_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        tip: u64,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let uo = match self.db.fetch(&DbKey::TimeLockedUnspentOutputs(tip), key_manager) {
            Ok(None) => log_error(
                DbKey::UnspentOutputs,
                OutputManagerStorageError::UnexpectedResult("Could not retrieve unspent outputs".to_string()),
            ),
            Ok(Some(DbValue::UnspentOutputs(uo))) => Ok(uo),
            Ok(Some(other)) => unexpected_result(DbKey::UnspentOutputs, other),
            Err(e) => log_error(DbKey::UnspentOutputs, e),
        }?;
        Ok(uo)
    }

    pub fn get_invalid_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let uo = match self.db.fetch(&DbKey::InvalidOutputs, key_manager) {
            Ok(None) => log_error(
                DbKey::InvalidOutputs,
                OutputManagerStorageError::UnexpectedResult("Could not retrieve invalid outputs".to_string()),
            ),
            Ok(Some(DbValue::InvalidOutputs(uo))) => Ok(uo),
            Ok(Some(other)) => unexpected_result(DbKey::InvalidOutputs, other),
            Err(e) => log_error(DbKey::InvalidOutputs, e),
        }?;
        Ok(uo)
    }

    pub fn fetch_many_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        outputs: &[FixedHash],
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let outputs = self.db.fetch_many_outputs(outputs, key_manager)?;
        Ok(outputs)
    }

    pub fn update_output_metadata_signature(&self, output: TransactionOutput) -> Result<(), OutputManagerStorageError> {
        self.db.update_output_metadata_signature(&output)
    }

    pub fn reinstate_cancelled_inbound_output(&self, tx_id: TxId) -> Result<(), OutputManagerStorageError> {
        self.db.reinstate_cancelled_inbound_output(tx_id)
    }

    pub fn get_all_known_one_sided_payment_scripts<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<KnownOneSidedPaymentScript>, OutputManagerStorageError> {
        let scripts = match self.db.fetch(&DbKey::KnownOneSidedPaymentScripts, key_manager) {
            Ok(None) => log_error(
                DbKey::KnownOneSidedPaymentScripts,
                OutputManagerStorageError::UnexpectedResult("Could not retrieve known scripts".to_string()),
            ),
            Ok(Some(DbValue::KnownOneSidedPaymentScripts(scripts))) => Ok(scripts),
            Ok(Some(other)) => unexpected_result(DbKey::KnownOneSidedPaymentScripts, other),
            Err(e) => log_error(DbKey::KnownOneSidedPaymentScripts, e),
        }?;
        Ok(scripts)
    }

    pub fn get_unspent_output<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        output: HashOutput,
        key_manager: &KM,
    ) -> Result<DbWalletOutput, OutputManagerStorageError> {
        let uo = match self.db.fetch(&DbKey::UnspentOutputHash(output), key_manager) {
            Ok(None) => log_error(
                DbKey::UnspentOutputHash(output),
                OutputManagerStorageError::UnexpectedResult(
                    "Could not retrieve unspent output: ".to_string() + &output.to_hex(),
                ),
            ),
            Ok(Some(DbValue::UnspentOutput(uo))) => Ok(uo),
            Ok(Some(other)) => unexpected_result(DbKey::UnspentOutputHash(output), other),
            Err(e) => log_error(DbKey::UnspentOutputHash(output), e),
        }?;
        Ok(*uo)
    }

    pub fn get_last_mined_output<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Option<DbWalletOutput>, OutputManagerStorageError> {
        self.db.get_last_mined_output(key_manager)
    }

    pub fn get_last_spent_output<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Option<DbWalletOutput>, OutputManagerStorageError> {
        self.db.get_last_spent_output(key_manager)
    }

    pub fn add_known_script<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        known_script: KnownOneSidedPaymentScript,
        key_manager: &KM,
    ) -> Result<(), OutputManagerStorageError> {
        self.db.write(
            WriteOperation::Insert(DbKeyValuePair::KnownOneSidedPaymentScripts(known_script)),
            key_manager,
        )?;

        Ok(())
    }

    pub fn remove_output_by_commitment<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        commitment: CompressedCommitment,
        key_manager: &KM,
    ) -> Result<(), OutputManagerStorageError> {
        match self.db.write(
            WriteOperation::Remove(DbKey::AnyOutputByCommitment(commitment.clone())),
            key_manager,
        ) {
            Ok(None) => Ok(()),
            Ok(Some(DbValue::AnyOutput(_))) => Ok(()),
            Ok(Some(other)) => unexpected_result(DbKey::AnyOutputByCommitment(commitment), other),
            Err(e) => log_error(DbKey::AnyOutputByCommitment(commitment), e),
        }?;
        Ok(())
    }

    pub fn set_received_outputs_mined_height_and_statuses(
        &self,
        updates: Vec<ReceivedOutputInfoForBatch>,
    ) -> Result<(), OutputManagerStorageError> {
        let db = self.db.clone();
        db.set_received_outputs_mined_height_and_statuses(updates)?;
        Ok(())
    }

    /// See `OutputManagerBackend::set_received_outputs_mined_height_and_statuses_guarded`.
    pub fn set_received_outputs_mined_height_and_statuses_guarded(
        &self,
        updates: Vec<ReceivedOutputInfoForBatch>,
        revivable: Vec<CompressedCommitment>,
    ) -> Result<(), OutputManagerStorageError> {
        self.db
            .set_received_outputs_mined_height_and_statuses_guarded(updates, revivable)
    }

    /// See `OutputManagerBackend::mark_outputs_as_unspent_guarded`.
    pub fn mark_outputs_as_unspent_guarded(
        &self,
        hashes: Vec<(FixedHash, bool)>,
        revivable: Vec<FixedHash>,
    ) -> Result<(), OutputManagerStorageError> {
        self.db.mark_outputs_as_unspent_guarded(hashes, revivable)
    }

    pub fn set_outputs_to_unmined_and_invalid(&self, hashes: Vec<FixedHash>) -> Result<(), OutputManagerStorageError> {
        let db = self.db.clone();
        db.set_outputs_to_unmined_and_invalid(hashes)?;
        Ok(())
    }

    pub fn fetch_kernel_signature_for_tx(
        &self,
        tx_id: TxId,
    ) -> Result<Option<CompressedSignature>, OutputManagerStorageError> {
        self.db.fetch_kernel_signature_for_tx(tx_id)
    }

    pub fn set_outputs_to_encumbered_to_be_received(
        &self,
        commitments: Vec<CompressedCommitment>,
    ) -> Result<(), OutputManagerStorageError> {
        self.db.set_outputs_to_encumbered_to_be_received(commitments)
    }

    pub fn set_outputs_to_be_revalidated(&self) -> Result<(), OutputManagerStorageError> {
        let db = self.db.clone();
        db.set_outputs_to_be_revalidated()?;
        Ok(())
    }

    pub fn update_last_validation_timestamps(
        &self,
        commitments: Vec<CompressedCommitment>,
    ) -> Result<(), OutputManagerStorageError> {
        let db = self.db.clone();
        db.update_last_validation_timestamps(commitments)?;
        Ok(())
    }

    pub fn mark_outputs_as_spent(
        &self,
        updates: Vec<SpentOutputInfoForBatch>,
    ) -> Result<(), OutputManagerStorageError> {
        let db = self.db.clone();
        db.mark_outputs_as_spent(updates)?;
        Ok(())
    }

    pub fn mark_outputs_as_unspent(&self, hashes: Vec<(FixedHash, bool)>) -> Result<(), OutputManagerStorageError> {
        let db = self.db.clone();
        db.mark_outputs_as_unspent(hashes)?;
        Ok(())
    }

    pub fn fetch_outputs_by_tx_id<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        tx_id: TxId,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let outputs = self.db.fetch_outputs_by_tx_id(tx_id, key_manager)?;
        Ok(outputs)
    }

    pub fn fetch_outputs_by_query<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        q: OutputBackendQuery,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        self.db.fetch_outputs_by_query(q, key_manager)
    }

    /// See `OutputManagerBackend::fetch_outputs_with_legacy_key_ids`.
    pub fn fetch_outputs_with_legacy_key_ids(
        &self,
        last_id: i32,
        batch_size: i64,
    ) -> Result<Vec<(i32, String, String)>, OutputManagerStorageError> {
        self.db.fetch_outputs_with_legacy_key_ids(last_id, batch_size)
    }

    /// See `OutputManagerBackend::fetch_outputs_for_mask_verification`.
    pub fn fetch_outputs_for_mask_verification(
        &self,
        last_id: i32,
        batch_size: i64,
    ) -> Result<Vec<OutputMaskVerificationRow>, OutputManagerStorageError> {
        self.db.fetch_outputs_for_mask_verification(last_id, batch_size)
    }

    /// See `OutputManagerBackend::fetch_outputs_for_mask_verification_by_received_tx`.
    pub fn fetch_outputs_for_mask_verification_by_received_tx(
        &self,
        tx_id: TxId,
    ) -> Result<Vec<OutputMaskVerificationRow>, OutputManagerStorageError> {
        self.db.fetch_outputs_for_mask_verification_by_received_tx(tx_id)
    }

    /// See `OutputManagerBackend::fetch_outputs_for_spend_check`.
    pub fn fetch_outputs_for_spend_check(
        &self,
        last_id: i32,
        batch_size: i64,
    ) -> Result<Vec<OutputSpendCheckRow>, OutputManagerStorageError> {
        self.db.fetch_outputs_for_spend_check(last_id, batch_size)
    }

    /// See `OutputManagerBackend::fetch_outputs_for_spend_check_by_received_tx`.
    pub fn fetch_outputs_for_spend_check_by_received_tx(
        &self,
        tx_id: TxId,
    ) -> Result<Vec<OutputSpendCheckRow>, OutputManagerStorageError> {
        self.db.fetch_outputs_for_spend_check_by_received_tx(tx_id)
    }

    /// See `OutputManagerBackend::mark_outputs_invalid`.
    pub fn mark_outputs_invalid(&self, output_ids: Vec<i32>) -> Result<usize, OutputManagerStorageError> {
        self.db.mark_outputs_invalid(output_ids)
    }

    /// See `OutputManagerBackend::update_output_key_ids`.
    pub fn update_output_key_ids(
        &self,
        output_id: i32,
        spending_key: String,
        script_private_key: String,
    ) -> Result<(), OutputManagerStorageError> {
        self.db
            .update_output_key_ids(output_id, spending_key, script_private_key)
    }
}

fn unexpected_result<T>(req: DbKey, res: DbValue) -> Result<T, OutputManagerStorageError> {
    let msg = format!("Unexpected result for database query {req}. Response: {res}");
    error!(target: LOG_TARGET, "{msg}");
    Err(OutputManagerStorageError::UnexpectedResult(msg))
}

impl Display for DbKey {
    fn fmt(&self, f: &mut Formatter) -> Result<(), Error> {
        match self {
            DbKey::SpentOutput(_) => f.write_str("Spent Output Key"),
            DbKey::UnspentOutput(_) => f.write_str("Unspent Output Key"),
            DbKey::UnspentOutputHash(_) => f.write_str("Unspent Output Hash Key"),
            DbKey::UnspentOutputs => f.write_str("Unspent Outputs Key"),
            DbKey::SpentOutputs => f.write_str("Spent Outputs Key"),
            DbKey::InvalidOutputs => f.write_str("Invalid Outputs Key"),
            DbKey::TimeLockedUnspentOutputs(_t) => f.write_str("Timelocked Outputs"),
            DbKey::KnownOneSidedPaymentScripts => f.write_str("Known claiming scripts"),
            DbKey::AnyOutputByCommitment(_) => f.write_str("AnyOutputByCommitment"),
            DbKey::OutputsByTxIdAndStatus(_, _) => f.write_str("OutputsByTxIdAndStatus"),
        }
    }
}

impl Display for DbValue {
    fn fmt(&self, f: &mut Formatter) -> Result<(), Error> {
        match self {
            DbValue::SpentOutput(_) => f.write_str("Spent Output"),
            DbValue::UnspentOutput(_) => f.write_str("Unspent Output"),
            DbValue::UnspentOutputs(_) => f.write_str("Unspent Outputs"),
            DbValue::SpentOutputs(_) => f.write_str("Spent Outputs"),
            DbValue::InvalidOutputs(_) => f.write_str("Invalid Outputs"),
            DbValue::KnownOneSidedPaymentScripts(_) => f.write_str("Known claiming scripts"),
            DbValue::AnyOutput(_) => f.write_str("Any Output"),
            DbValue::AnyOutputs(_) => f.write_str("Any Outputs"),
        }
    }
}

fn log_error<T>(req: DbKey, err: OutputManagerStorageError) -> Result<T, OutputManagerStorageError> {
    error!(
        target: LOG_TARGET,
        "Database access error on request: {req}: {err}"
    );
    Err(err)
}
