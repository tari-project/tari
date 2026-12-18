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

use std::{ops::Range, str::FromStr};

use chrono::{DateTime, NaiveDateTime, Utc};
use derivative::Derivative;
use diesel::{connection::SimpleConnection, dsl::not, prelude::*, result::Error as DieselError};
use log::*;
pub use new_output_sql::NewOutputSql;
pub use output_sql::OutputSql;
use tari_common_sqlite::{
    sqlite_connection_pool::PooledDbConnection,
    util::{diesel_ext::ExpectedRowsExtension, retry::retry_db},
};
use tari_common_types::{
    transaction::TxId,
    types::{CompressedCommitment, CompressedPublicKey, CompressedSignature, FixedHash, PrivateKey},
};
use tari_crypto::tari_utilities::{ByteArray, hex::Hex};
use tari_script::{ExecutionStack, TariScript};
use tari_transaction_components::{
    MicroMinotari,
    key_manager::{TariKeyId, redact_key_id_string},
    transaction_components::{OutputType, TransactionOutput},
};
use tari_transaction_key_manager::legacy_key_manager::{LegacyTariKeyId, LegacyTransactionKeyManagerInterface};
use tokio::time::Instant;

use crate::{
    output_manager_service::{
        UtxoSelectionCriteria,
        commitment_mask::error_kind,
        error::OutputManagerStorageError,
        service::Balance,
        storage::{
            OutputStatus,
            database::{
                DbKey,
                DbKeyValuePair,
                DbValue,
                OutputBackendQuery,
                OutputManagerBackend,
                OutputMaskVerificationRow,
                OutputSpendCheckRow,
                WriteOperation,
            },
            models::{DbWalletOutput, KnownOneSidedPaymentScript},
        },
    },
    schema::{known_one_sided_payment_scripts, outputs, scanned_blocks},
    storage::sqlite_utilities::wallet_db_connection::WalletDbConnection,
};

mod new_output_sql;
mod output_sql;
const LOG_TARGET: &str = "wallet::output_manager_service::database::wallet";
/// Maximum number of ids bound into a single `UPDATE ... WHERE id IN (...)` by `mark_outputs_invalid`
const MARK_INVALID_CHUNK_SIZE: usize = 500;

/// A Sqlite backend for the Output Manager Service. The Backend is accessed via a connection pool to the Sqlite file.
#[derive(Clone)]
pub struct OutputManagerSqliteDatabase {
    database_connection: WalletDbConnection,
}

impl OutputManagerSqliteDatabase {
    pub fn new(database_connection: WalletDbConnection) -> Self {
        Self { database_connection }
    }

    /// The body of `cancel_pending_or_completed_transaction`, inside the caller's database transaction.
    fn cancel_transaction_outputs(
        conn: &mut SqliteConnection,
        tx_id: TxId,
        pending: bool,
    ) -> Result<(), OutputManagerStorageError> {
        let outputs = OutputSql::find_by_tx_id_and_encumbered(tx_id, conn)?;

        if outputs.is_empty() {
            return Err(OutputManagerStorageError::ValueNotFound);
        }

        for output in &outputs {
            if output.received_in_tx_id == Some(tx_id.as_i64_wrapped()) {
                info!(
                    target: LOG_TARGET,
                    "Cancelling {} inbound output with Commitment: {} - from TxId: {}",
                    if pending { "pending" } else { "completed" },
                    output.commitment.to_hex(),
                    tx_id
                );
                output.update(
                    UpdateOutput {
                        status: Some(OutputStatus::CancelledInbound),
                        last_validation_timestamp: Some(Some(
                            DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap().naive_utc(),
                        )),
                        ..Default::default()
                    },
                    conn,
                )?;
            } else if output.spent_in_tx_id == Some(tx_id.as_i64_wrapped()) {
                info!(
                    target: LOG_TARGET,
                    "Cancelling {} outbound output with Commitment: {} - from TxId: {}",
                    if pending { "pending" } else { "completed" },
                    output.commitment.to_hex(),
                    tx_id
                );
                output.update(
                    UpdateOutput {
                        status: Some(OutputStatus::Unspent),
                        spent_in_tx_id: Some(None),
                        // We clear these so that the output will be revalidated the next time a validation is done.
                        mined_height: Some(None),
                        mined_in_block: Some(None),
                        ..Default::default()
                    },
                    conn,
                )?;
            } else {
                // can only be one of the two
            }
        }

        Ok(())
    }

    fn insert(
        &self,
        key_value_pair: DbKeyValuePair,
        conn: &mut SqliteConnection,
    ) -> Result<(), OutputManagerStorageError> {
        match key_value_pair {
            DbKeyValuePair::UnspentOutput(c, o) => {
                if OutputSql::find_by_commitment_and_cancelled(&c.to_vec(), false, conn).is_ok() {
                    return Err(OutputManagerStorageError::DuplicateOutput);
                }
                let new_output = NewOutputSql::new(*o, Some(OutputStatus::UnspentMinedUnconfirmed), None)?;
                new_output.commit(conn)?
            },
            DbKeyValuePair::UnspentOutputWithTxId(c, (tx_id, o)) => {
                if OutputSql::find_by_commitment_and_cancelled(&c.to_vec(), false, conn).is_ok() {
                    return Err(OutputManagerStorageError::DuplicateOutput);
                }
                let new_output = NewOutputSql::new(*o, Some(OutputStatus::UnspentMinedUnconfirmed), Some(tx_id))?;
                new_output.commit(conn)?
            },
            DbKeyValuePair::OutputToBeReceived(c, (tx_id, o)) => {
                if OutputSql::find_by_commitment_and_cancelled(&c.to_vec(), false, conn).is_ok() {
                    return Err(OutputManagerStorageError::DuplicateOutput);
                }
                let new_output = NewOutputSql::new(*o, Some(OutputStatus::EncumberedToBeReceived), Some(tx_id))?;
                new_output.commit(conn)?
            },

            DbKeyValuePair::KnownOneSidedPaymentScripts(script) => {
                let script_sql = KnownOneSidedPaymentScriptSql::from_known_one_sided_payment_script(script)?;
                if KnownOneSidedPaymentScriptSql::find(&script_sql.script_hash, conn).is_ok() {
                    return Err(OutputManagerStorageError::DuplicateScript);
                }
                script_sql.commit(conn)?
            },
        }
        Ok(())
    }
}

impl OutputManagerSqliteDatabase {
    /// Batch upsert of received outputs' mined data and status. With `revivable` set, a row that is currently
    /// `Invalid` is only updated if its commitment is listed, so a status written concurrently (e.g. by the commitment
    /// mask migration) after the caller read the output is not overwritten.
    fn set_received_outputs_mined_height_and_statuses_impl(
        &self,
        updates: Vec<ReceivedOutputInfoForBatch>,
        revivable: Option<&[CompressedCommitment]>,
    ) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let commitments: Vec<CompressedCommitment> = updates.iter().map(|update| update.commitment.clone()).collect();
        if !OutputSql::verify_outputs_exist(&commitments, &mut conn)? {
            return Err(OutputManagerStorageError::ValuesNotFound);
        }

        // This SQL query is a dummy `INSERT INTO` statement combined with an `ON CONFLICT` clause and `UPDATE` action.
        // It specifies what action should be taken if a unique constraint violation occurs during the execution of the
        // `INSERT INTO` statement. The `INSERT INTO` statement must list all columns that cannot be NULL should it
        // succeed. We provide `commitment` values that will cause a unique constraint violation, triggering the
        // `ON CONFLICT` clause. The `ON CONFLICT` clause ensures that if a row with a matching commitment already
        // exists, the specified columns (`mined_height`, `mined_in_block`, `status`, `mined_timestamp`,
        // `marked_deleted_at_height`, `marked_deleted_in_block`, `last_validation_timestamp`) will be updated with the
        // provided values. The `UPDATE` action updates the existing row with the new values provided by the
        // `INSERT INTO` statement. The `excluded` keyword refers to the new data being inserted or updated and allows
        // accessing the values provided in the `VALUES` clause of the `INSERT INTO` statement.
        // Note:
        //   `diesel` does not support batch updates, so we have to do it manually. For example, this
        //   `diesel::insert_into(...).values(&...).on_conflict(outputs::hash).do_update().set((...)).execute(&mut
        // conn)?;`   errors with
        //   `the trait bound `BatchInsert<Vec<....>` is not satisfied`
        let mut query = String::from(
            "INSERT INTO outputs ( commitment, mined_height, mined_in_block, status, mined_timestamp, spending_key, \
             value, output_type, maturity, hash, script, input_data, script_private_key, sender_offset_public_key, \
             metadata_signature_ephemeral_commitment, metadata_signature_ephemeral_pubkey, metadata_signature_u_a, \
             metadata_signature_u_x, metadata_signature_u_y, spending_priority, covenant, encrypted_data, \
             minimum_value_promise
            )
             VALUES ",
        );

        query.push_str(
            &updates
                .iter()
                .map(|update| {
                    format!(
                        "(x'{}', {}, x'{}', {}, {}, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)",
                        update.commitment.to_hex(),
                        update.mined_height as i64,
                        update.mined_in_block.to_hex(),
                        if update.confirmed {
                            OutputStatus::Unspent as i32
                        } else {
                            OutputStatus::UnspentMinedUnconfirmed as i32
                        },
                        // Quoted timestamp, or an unquoted SQL NULL (a quoted 'NULL' would be stored as text)
                        DateTime::from_timestamp(update.mined_timestamp as i64, 0)
                            .map_or_else(|| "NULL".to_string(), |val| format!("'{}'", val.naive_utc())),
                    )
                })
                .collect::<Vec<String>>()
                .join(", "),
        );

        query.push_str(
            " ON CONFLICT (commitment) DO UPDATE SET mined_height = excluded.mined_height, mined_in_block = \
             excluded.mined_in_block, status = excluded.status, mined_timestamp = excluded.mined_timestamp, \
             marked_deleted_at_height = NULL, marked_deleted_in_block = NULL, last_validation_timestamp = NULL",
        );
        if let Some(revivable) = revivable {
            query.push_str(&format!(" WHERE outputs.status != {}", OutputStatus::Invalid as i32));
            if !revivable.is_empty() {
                query.push_str(&format!(
                    " OR outputs.commitment IN ({})",
                    revivable
                        .iter()
                        .map(|c| format!("x'{}'", c.to_hex()))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }

        conn.batch_execute(&query)?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - set_received_outputs_mined_height_and_statuses: lock {} + db_op {} = {} ms \
                ({} outputs)",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis(),
                updates.len()
            );
        }

        Ok(())
    }

    /// Batch update of outputs to unspent. With `revivable` set, a row that is currently `Invalid` is only updated if
    /// its hash is listed (see `set_received_outputs_mined_height_and_statuses_impl`); rows skipped that way are not
    /// an error.
    fn mark_outputs_as_unspent_impl(
        &self,
        hashes: Vec<(FixedHash, bool)>,
        revivable: Option<&[FixedHash]>,
    ) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        // Split out the confirmed and unconfirmed outputs so that we can handle each of them as a separate batch
        // operation
        let confirmed_hashes = hashes
            .iter()
            .filter(|(_hash, confirmed)| *confirmed)
            .map(|(hash, _confirmed)| hash)
            .collect::<Vec<_>>();
        let unconfirmed_hashes = hashes
            .iter()
            .filter(|(_hash, confirmed)| !*confirmed)
            .map(|(hash, _confirmed)| hash)
            .collect::<Vec<_>>();

        if !confirmed_hashes.is_empty() {
            // Unguarded, every listed output may be updated whatever its status
            let may_update_invalid: Vec<Vec<u8>> = revivable.map_or_else(
                || confirmed_hashes.iter().map(|h| h.to_vec()).collect(),
                |r| r.iter().map(|h| h.to_vec()).collect(),
            );
            let updated = diesel::update(
                outputs::table
                    .filter(outputs::hash.eq_any(confirmed_hashes.iter().map(|hash| hash.to_vec())))
                    .filter(
                        outputs::status
                            .ne(OutputStatus::Invalid as i32)
                            .or(outputs::hash.eq_any(may_update_invalid)),
                    ),
            )
            .set((
                outputs::marked_deleted_at_height.eq::<Option<i64>>(None),
                outputs::marked_deleted_in_block.eq::<Option<Vec<u8>>>(None),
                outputs::status.eq(OutputStatus::Unspent as i32),
            ))
            .execute(&mut conn)?;
            // Unguarded callers expect every listed output to exist; guarded ones may skip Invalid rows
            if revivable.is_none() && updated != confirmed_hashes.len() {
                return Err(DieselError::NotFound.into());
            }
        }

        if !unconfirmed_hashes.is_empty() {
            // Unguarded, every listed output may be updated whatever its status
            let may_update_invalid: Vec<Vec<u8>> = revivable.map_or_else(
                || unconfirmed_hashes.iter().map(|h| h.to_vec()).collect(),
                |r| r.iter().map(|h| h.to_vec()).collect(),
            );
            let updated = diesel::update(
                outputs::table
                    .filter(outputs::hash.eq_any(unconfirmed_hashes.iter().map(|hash| hash.to_vec())))
                    .filter(
                        outputs::status
                            .ne(OutputStatus::Invalid as i32)
                            .or(outputs::hash.eq_any(may_update_invalid)),
                    ),
            )
            .set((
                outputs::marked_deleted_at_height.eq::<Option<i64>>(None),
                outputs::marked_deleted_in_block.eq::<Option<Vec<u8>>>(None),
                outputs::status.eq(OutputStatus::UnspentMinedUnconfirmed as i32),
            ))
            .execute(&mut conn)?;
            // Unguarded callers expect every listed output to exist; guarded ones may skip Invalid rows
            if revivable.is_none() && updated != unconfirmed_hashes.len() {
                return Err(DieselError::NotFound.into());
            }
        }

        debug!(target: LOG_TARGET, "mark_outputs_as_unspent: Unspent {}, UnspentMinedUnconfirmed {}", confirmed_hashes.len(), unconfirmed_hashes.len());
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - mark_outputs_as_unspent: lock {} + db_op {} = {} ms (Unspent {}, UnspentMinedUnconfirmed {})",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis(),
                confirmed_hashes.len(), unconfirmed_hashes.len()
            );
        }

        Ok(())
    }
}

impl OutputManagerBackend for OutputManagerSqliteDatabase {
    #[allow(clippy::cognitive_complexity)]
    #[allow(clippy::too_many_lines)]
    fn fetch<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key: &DbKey,
        key_manager: &KM,
    ) -> Result<Option<DbValue>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let result = match key {
            DbKey::SpentOutput(k) => match OutputSql::find_status(k, OutputStatus::Spent, &mut conn) {
                Ok(o) => Some(DbValue::SpentOutput(Box::new(o.to_db_wallet_output(key_manager)?))),
                Err(e) => {
                    match e {
                        OutputManagerStorageError::DieselError(DieselError::NotFound) => (),
                        e => return Err(e),
                    };
                    None
                },
            },
            DbKey::UnspentOutput(k) => match OutputSql::find_status(k, OutputStatus::Unspent, &mut conn) {
                Ok(o) => Some(DbValue::UnspentOutput(Box::new(o.to_db_wallet_output(key_manager)?))),
                Err(e) => {
                    match e {
                        OutputManagerStorageError::DieselError(DieselError::NotFound) => (),
                        e => return Err(e),
                    };
                    None
                },
            },
            DbKey::UnspentOutputHash(hash) => {
                match OutputSql::find_by_hash(hash.as_slice(), OutputStatus::Unspent, &mut conn) {
                    Ok(o) => Some(DbValue::UnspentOutput(Box::new(o.to_db_wallet_output(key_manager)?))),
                    Err(e) => {
                        match e {
                            OutputManagerStorageError::DieselError(DieselError::NotFound) => (),
                            e => return Err(e),
                        };
                        None
                    },
                }
            },
            DbKey::AnyOutputByCommitment(commitment) => {
                match OutputSql::find_by_commitment(&commitment.to_vec(), &mut conn) {
                    Ok(o) => Some(DbValue::AnyOutput(Box::new(o.to_db_wallet_output(key_manager)?))),
                    Err(e) => {
                        match e {
                            OutputManagerStorageError::DieselError(DieselError::NotFound) => (),
                            e => return Err(e),
                        };
                        None
                    },
                }
            },
            DbKey::OutputsByTxIdAndStatus(tx_id, status) => {
                let outputs = OutputSql::find_by_tx_id_and_status(*tx_id, *status, &mut conn)?;

                Some(DbValue::AnyOutputs(
                    outputs
                        .iter()
                        .map(|o| o.clone().to_db_wallet_output(key_manager))
                        .collect::<Result<Vec<_>, _>>()?,
                ))
            },
            DbKey::UnspentOutputs => {
                let outputs = OutputSql::index_status(
                    vec![OutputStatus::Unspent, OutputStatus::UnspentMinedUnconfirmed],
                    &mut conn,
                )?;

                Some(DbValue::UnspentOutputs(
                    outputs
                        .iter()
                        .map(|o| o.clone().to_db_wallet_output(key_manager))
                        .collect::<Result<Vec<_>, _>>()?,
                ))
            },
            DbKey::SpentOutputs => {
                let outputs = OutputSql::index_status(vec![OutputStatus::Spent], &mut conn)?;

                Some(DbValue::SpentOutputs(
                    outputs
                        .iter()
                        .map(|o| o.clone().to_db_wallet_output(key_manager))
                        .collect::<Result<Vec<_>, _>>()?,
                ))
            },
            DbKey::TimeLockedUnspentOutputs(tip) => {
                let outputs = OutputSql::index_time_locked(*tip, &mut conn)?;

                Some(DbValue::UnspentOutputs(
                    outputs
                        .iter()
                        .map(|o| o.clone().to_db_wallet_output(key_manager))
                        .collect::<Result<Vec<_>, _>>()?,
                ))
            },
            DbKey::InvalidOutputs => {
                let outputs = OutputSql::index_status(vec![OutputStatus::Invalid], &mut conn)?;

                Some(DbValue::InvalidOutputs(
                    outputs
                        .iter()
                        .map(|o| o.clone().to_db_wallet_output(key_manager))
                        .collect::<Result<Vec<_>, _>>()?,
                ))
            },
            DbKey::KnownOneSidedPaymentScripts => {
                let known_one_sided_payment_scripts = KnownOneSidedPaymentScriptSql::index(&mut conn)?;

                Some(DbValue::KnownOneSidedPaymentScripts(
                    known_one_sided_payment_scripts
                        .iter()
                        .map(|script| script.clone().to_known_one_sided_payment_script(key_manager))
                        .collect::<Result<Vec<_>, _>>()?,
                ))
            },
        };
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch '{}': lock {} + db_op {} = {} ms",
                key,
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(result)
    }

    fn fetch_with_features<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        output_type: OutputType,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        let outputs = OutputSql::index_by_output_type(output_type, &mut conn)?;

        outputs
            .iter()
            .map(|o| o.clone().to_db_wallet_output(key_manager))
            .collect::<Result<Vec<_>, _>>()
    }

    fn fetch_sorted_unspent_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        let outputs = OutputSql::index_unspent(&mut conn)?;

        outputs
            .into_iter()
            .map(|o| o.to_db_wallet_output(key_manager))
            .collect::<Result<Vec<_>, _>>()
    }

    fn fetch_mined_unspent_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let outputs = OutputSql::index_marked_deleted_in_block_is_null(&mut conn)?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch_mined_unspent_outputs: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        outputs
            .into_iter()
            .map(|o| o.to_db_wallet_output(key_manager))
            .collect::<Result<Vec<_>, _>>()
    }

    fn fetch_invalid_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        timestamp: i64,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let outputs = OutputSql::index_invalid(
            &DateTime::<Utc>::from_timestamp(timestamp, 0).unwrap().naive_utc(),
            &mut conn,
        )?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch_invalid_outputs: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        // Skip, rather than fail on, rows that cannot be decoded: one such row would otherwise make every TXO
        // revalidation of invalid outputs fail, so no Invalid output could ever be revived
        Ok(outputs
            .into_iter()
            .filter_map(|o| {
                let (id, commitment) = (o.id, o.commitment.to_hex());
                o.to_db_wallet_output(key_manager)
                    .inspect_err(|e| {
                        error!(
                            target: LOG_TARGET,
                            "Skipping invalid output id={id} commitment {commitment} that cannot be decoded ({})",
                            error_kind(e)
                        );
                    })
                    .ok()
            })
            .collect())
    }

    fn fetch_many_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        outputs: &[FixedHash],
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let outputs = OutputSql::index_by_output_hashes(&mut conn, outputs)?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch_many_outputs: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        outputs
            .into_iter()
            .map(|o| o.to_db_wallet_output(key_manager))
            .collect()
    }

    fn fetch_unspent_mined_unconfirmed_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let outputs = OutputSql::index_unconfirmed(&mut conn)?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch_unspent_mined_unconfirmed_outputs: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        outputs
            .into_iter()
            .map(|o| o.to_db_wallet_output(key_manager))
            .collect::<Result<Vec<_>, _>>()
    }

    fn write<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        op: WriteOperation,
        key_manager: &KM,
    ) -> Result<Option<DbValue>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let mut msg = "".to_string();
        let result = match op {
            WriteOperation::Insert(kvp) => {
                msg.push_str("Insert");
                self.insert(kvp, &mut conn)?;
                Ok(None)
            },
            WriteOperation::Remove(k) => match k {
                DbKey::AnyOutputByCommitment(commitment) => {
                    conn.transaction::<_, _, _>(|conn| {
                        msg.push_str("Remove");
                        // Used by coinbase when mining.
                        match OutputSql::find_by_commitment(&commitment.to_vec(), conn) {
                            Ok(o) => {
                                o.delete(conn)?;
                                Ok(Some(DbValue::AnyOutput(Box::new(o.to_db_wallet_output(key_manager)?))))
                            },
                            Err(e) => match e {
                                OutputManagerStorageError::DieselError(DieselError::NotFound) => Ok(None),
                                e => Err(e),
                            },
                        }
                    })
                },
                DbKey::SpentOutput(_s) => Err(OutputManagerStorageError::OperationNotSupported),
                DbKey::UnspentOutputHash(_h) => Err(OutputManagerStorageError::OperationNotSupported),
                DbKey::UnspentOutput(_k) => Err(OutputManagerStorageError::OperationNotSupported),
                DbKey::UnspentOutputs => Err(OutputManagerStorageError::OperationNotSupported),
                DbKey::SpentOutputs => Err(OutputManagerStorageError::OperationNotSupported),
                DbKey::InvalidOutputs => Err(OutputManagerStorageError::OperationNotSupported),
                DbKey::TimeLockedUnspentOutputs(_) => Err(OutputManagerStorageError::OperationNotSupported),
                DbKey::KnownOneSidedPaymentScripts => Err(OutputManagerStorageError::OperationNotSupported),
                DbKey::OutputsByTxIdAndStatus(_, _) => Err(OutputManagerStorageError::OperationNotSupported),
            },
        };
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - write {}: lock {} + db_op {} = {} ms",
                msg,
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        result
    }

    fn fetch_pending_incoming_outputs<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let outputs = OutputSql::index_status(
            vec![
                OutputStatus::EncumberedToBeReceived,
                OutputStatus::UnspentMinedUnconfirmed,
                OutputStatus::ShortTermEncumberedToBeReceived,
            ],
            &mut conn,
        )?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch_pending_incoming_outputs: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        outputs
            .iter()
            .map(|o| o.clone().to_db_wallet_output(key_manager))
            .collect::<Result<Vec<_>, _>>()
    }

    // Perform a batch update of the received outputs; this is more efficient than updating each output individually.
    fn set_received_outputs_mined_height_and_statuses(
        &self,
        updates: Vec<ReceivedOutputInfoForBatch>,
    ) -> Result<(), OutputManagerStorageError> {
        self.set_received_outputs_mined_height_and_statuses_impl(updates, None)
    }

    fn set_received_outputs_mined_height_and_statuses_guarded(
        &self,
        updates: Vec<ReceivedOutputInfoForBatch>,
        revivable: Vec<CompressedCommitment>,
    ) -> Result<(), OutputManagerStorageError> {
        self.set_received_outputs_mined_height_and_statuses_impl(updates, Some(&revivable))
    }

    fn set_outputs_to_unmined_and_invalid(&self, hashes: Vec<FixedHash>) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        diesel::update(outputs::table.filter(outputs::hash.eq_any(hashes.iter().map(|hash| hash.to_vec()))))
            .set((
                outputs::mined_height.eq::<Option<i64>>(None),
                outputs::mined_in_block.eq::<Option<Vec<u8>>>(None),
                outputs::status.eq(OutputStatus::Invalid as i32),
                outputs::mined_timestamp.eq::<Option<NaiveDateTime>>(None),
                outputs::marked_deleted_at_height.eq::<Option<i64>>(None),
                outputs::marked_deleted_in_block.eq::<Option<Vec<u8>>>(None),
            ))
            .execute(&mut conn)
            .num_rows_affected_or_not_found(hashes.len())?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - set_outputs_to_unmined_and_invalid: lock {} + db_op {} = {} ms ({} outputs)",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis(),
                hashes.len()
            );
        }

        Ok(())
    }

    fn fetch_kernel_signature_for_tx(
        &self,
        tx_id: TxId,
    ) -> Result<Option<CompressedSignature>, OutputManagerStorageError> {
        use crate::schema::completed_transactions;

        let mut conn = self.database_connection.get_pooled_connection()?;
        let result: Option<(Vec<u8>, Vec<u8>)> = completed_transactions::table
            .filter(completed_transactions::tx_id.eq(tx_id.as_i64_wrapped()))
            .select((
                completed_transactions::transaction_signature_nonce,
                completed_transactions::transaction_signature_key,
            ))
            .first(&mut conn)
            .optional()?;
        let signature = result.and_then(
            |(completed_transaction_signature_nonce, completed_transaction_signature_key)| {
                match CompressedPublicKey::from_vec(&completed_transaction_signature_nonce) {
                    Ok(public_nonce) => match PrivateKey::from_vec(&completed_transaction_signature_key) {
                        Ok(signature) => Some(CompressedSignature::new(public_nonce, signature)),
                        Err(_) => None,
                    },
                    Err(_) => None,
                }
            },
        );
        Ok(signature)
    }

    fn set_outputs_to_encumbered_to_be_received(
        &self,
        commitments: Vec<CompressedCommitment>,
    ) -> Result<(), OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        let commitment_bytes: Vec<Vec<u8>> = commitments.iter().map(|c| c.to_vec()).collect();
        diesel::update(
            outputs::table
                .filter(outputs::commitment.eq_any(&commitment_bytes))
                .filter(outputs::status.eq(OutputStatus::Invalid as i32)),
        )
        .set(outputs::status.eq(OutputStatus::EncumberedToBeReceived as i32))
        .execute(&mut conn)?;
        Ok(())
    }

    fn get_last_scanned_height(&self) -> Result<Option<u64>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let last_scanned_height: Option<i64> = scanned_blocks::table
            .order_by(scanned_blocks::height.desc())
            .select(scanned_blocks::height)
            .first(&mut conn)
            .optional()?;
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - get_last_scanned_height: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(last_scanned_height.map(|h| h as u64))
    }

    fn save_last_scanned_height(
        &self,
        scanned_block: crate::utxo_scanner_service::service::ScannedBlock,
    ) -> Result<(), OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        Ok(crate::storage::sqlite_db::scanned_blocks::ScannedBlockSql::from(scanned_block).commit(&mut conn)?)
    }

    fn set_outputs_to_be_revalidated(&self) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let result = diesel::update(outputs::table)
            .set((
                outputs::mined_height.eq::<Option<i64>>(None),
                outputs::mined_in_block.eq::<Option<Vec<u8>>>(None),
                outputs::status.eq(OutputStatus::Invalid as i32),
                outputs::mined_timestamp.eq::<Option<NaiveDateTime>>(None),
                outputs::marked_deleted_at_height.eq::<Option<i64>>(None),
                outputs::marked_deleted_in_block.eq::<Option<Vec<u8>>>(None),
            ))
            .execute(&mut conn)?;

        trace!(target: LOG_TARGET, "rows updated: {result:?}");
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - set_outputs_to_be_revalidated: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(())
    }

    fn update_last_validation_timestamps(
        &self,
        commitments: Vec<CompressedCommitment>,
    ) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        if !OutputSql::verify_outputs_exist(&commitments, &mut conn)? {
            return Err(OutputManagerStorageError::ValuesNotFound);
        }

        let last_validation_timestamp = Utc::now().naive_utc();

        // Three queries were evaluated to determine the most efficient way to update the last validation timestamp
        // during system-level stress testing:
        // - Using `diesel`:
        //   - `diesel::update(outputs::table.filter(outputs::hash.eq_any(hashes)).set(...).execute(&mut conn)`
        //   - Note: `diesel` does not support batch updates, so we have to do it manually.
        // - Using a raw query that mimicked the `diesel` query:
        //   - `UPDATE outputs SET last_validation_timestamp = '{}' WHERE hash IN ({})`
        //   - 20% faster than `diesel` on average
        // - Using a raw query with a batch insert (as implemented below):
        //   - `INSERT INTO outputs (..) VALUES (...) ON CONFLICT (commitment) DO UPDATE SET ...`
        //   - 1011% faster than `diesel` on average

        let mut query = String::from(
            "INSERT INTO outputs ( commitment, last_validation_timestamp, mined_height, mined_in_block, status, \
             mined_timestamp, spending_key, value, output_type, maturity, hash, script, input_data, \
             script_private_key, sender_offset_public_key, metadata_signature_ephemeral_commitment, \
             metadata_signature_ephemeral_pubkey, metadata_signature_u_a, metadata_signature_u_x, \
             metadata_signature_u_y, spending_priority, covenant, encrypted_data, minimum_value_promise
                    )
                     VALUES ",
        );

        query.push_str(
            &commitments
                .iter()
                .map(|commitment| {
                    format!(
                        "(x'{}', '{}', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)",
                        commitment.to_hex(),
                        last_validation_timestamp,
                    )
                })
                .collect::<Vec<String>>()
                .join(", "),
        );

        query.push_str(
            " ON CONFLICT (commitment) DO UPDATE SET last_validation_timestamp = excluded.last_validation_timestamp",
        );

        conn.batch_execute(&query)?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - update_last_validation_timestamps: lock {} + db_op {} = {} ms ({} outputs)",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis(),
                commitments.len(),
            );
        }

        Ok(())
    }

    // Perform a batch update of the spent outputs; this is more efficient than updating each output individually.
    fn mark_outputs_as_spent(&self, updates: Vec<SpentOutputInfoForBatch>) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let commitments: Vec<CompressedCommitment> = updates.iter().map(|update| update.commitment.clone()).collect();
        if !OutputSql::verify_outputs_exist(&commitments, &mut conn)? {
            return Err(OutputManagerStorageError::ValuesNotFound);
        }

        // This SQL query is a dummy `INSERT INTO` statement combined with an `ON CONFLICT` clause and `UPDATE` action.
        // It specifies what action should be taken if a unique constraint violation occurs during the execution of the
        // `INSERT INTO` statement. The `INSERT INTO` statement must list all columns that cannot be NULL should it
        // succeed. We provide `commitment` values that will cause a unique constraint violation, triggering the
        // `ON CONFLICT` clause. The `ON CONFLICT` clause ensures that if a row with a matching commitment already
        // exists, the specified columns (`mined_height`, `mined_in_block`, `status`, `mined_timestamp`,
        // `marked_deleted_at_height`, `marked_deleted_in_block`, `last_validation_timestamp`) will be updated with the
        // provided values. The `UPDATE` action updates the existing row with the new values provided by the
        // `INSERT INTO` statement. The `excluded` keyword refers to the new data being inserted or updated and allows
        // accessing the values provided in the `VALUES` clause of the `INSERT INTO` statement.
        // Note:
        //   `diesel` does not support batch updates, so we have to do it manually. For example, this
        //   `diesel::insert_into(...).values(&...).on_conflict(outputs::hash).do_update().set((...)).execute(&mut
        // conn)?;`   errors with
        //   `the trait bound `BatchInsert<Vec<....>` is not satisfied`
        let mut query = String::from(
            "INSERT INTO outputs ( commitment, marked_deleted_at_height, marked_deleted_in_block, status, \
             mined_height, mined_in_block, mined_timestamp, spending_key, value, output_type, maturity, hash, script, \
             input_data, script_private_key, sender_offset_public_key, metadata_signature_ephemeral_commitment, \
             metadata_signature_ephemeral_pubkey, metadata_signature_u_a, metadata_signature_u_x, \
             metadata_signature_u_y, spending_priority, covenant, encrypted_data, minimum_value_promise ) VALUES ",
        );

        query.push_str(
            &updates
                .iter()
                .map(|update| {
                    format!(
                        "(x'{}', {}, x'{}', {}, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)",
                        update.commitment.to_hex(),
                        update.mark_deleted_at_height as i64,
                        update.mark_deleted_in_block.to_hex(),
                        if update.confirmed {
                            OutputStatus::Spent as i32
                        } else {
                            OutputStatus::SpentMinedUnconfirmed as i32
                        }
                    )
                })
                .collect::<Vec<String>>()
                .join(", "),
        );

        query.push_str(
            " ON CONFLICT (commitment) DO UPDATE SET marked_deleted_at_height = excluded.marked_deleted_at_height, \
             marked_deleted_in_block = excluded.marked_deleted_in_block, status = excluded.status",
        );

        conn.batch_execute(&query)?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - mark_outputs_as_spent: lock {} + db_op {} = {} ms ({} outputs)",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis(),
                updates.len()
            );
        }

        Ok(())
    }

    fn mark_outputs_as_unspent(&self, hashes: Vec<(FixedHash, bool)>) -> Result<(), OutputManagerStorageError> {
        self.mark_outputs_as_unspent_impl(hashes, None)
    }

    fn mark_outputs_as_unspent_guarded(
        &self,
        hashes: Vec<(FixedHash, bool)>,
        revivable: Vec<FixedHash>,
    ) -> Result<(), OutputManagerStorageError> {
        self.mark_outputs_as_unspent_impl(hashes, Some(&revivable))
    }

    fn short_term_encumber_outputs(
        &self,
        tx_id: TxId,
        replacing: Option<TxId>,
        outputs_to_send: &[DbWalletOutput],
        outputs_to_receive: &[DbWalletOutput],
    ) -> Result<(), OutputManagerStorageError> {
        retry_db("short_term_encumber_outputs", || {
            let start = Instant::now();
            let mut conn = self.database_connection.get_pooled_connection()?;
            let acquire_lock = start.elapsed();

            let mut commitments = Vec::with_capacity(outputs_to_send.len());
            for output in outputs_to_send {
                commitments.push(output.commitment.as_bytes());
            }
            conn.transaction::<_, _, _>(|conn| {
                if let Some(original) = replacing {
                    // A replacement spends exactly the original's inputs. They stay locked to the original and only
                    // move to the replacement when it is confirmed, so a replacement that fails leaves nothing behind.
                    let locked: i64 = outputs::table
                        .filter(outputs::commitment.eq_any(commitments))
                        .filter(outputs::status.eq(OutputStatus::EncumberedToBeSpent as i32))
                        .filter(outputs::spent_in_tx_id.eq(original.as_i64_wrapped()))
                        .count()
                        .get_result(conn)?;
                    if usize::try_from(locked).ok() != Some(outputs_to_send.len()) {
                        return Err(OutputManagerStorageError::OutputAlreadySpent);
                    }
                } else {
                    // Any output in the list without the `Unspent` or `EncumberedToBeReceived` status will invalidate
                    // the encumberance. `EncumberedToBeReceived` outputs are allowed because they represent pending
                    // transaction outputs that can be spent in chained transactions (e.g. user_pay_for_fee).
                    if !OutputSql::find_by_commitments_excluding_statuses(
                        commitments.clone(),
                        &[OutputStatus::Unspent, OutputStatus::EncumberedToBeReceived],
                        conn,
                    )?
                    .is_empty()
                    {
                        return Err(OutputManagerStorageError::OutputAlreadySpent);
                    };

                    let count = OutputSql::update_by_commitments(
                        commitments,
                        UpdateOutput {
                            status: Some(OutputStatus::ShortTermEncumberedToBeSpent),
                            spent_in_tx_id: Some(Some(tx_id)),
                            ..Default::default()
                        },
                        conn,
                    )?;
                    if count != outputs_to_send.len() {
                        let msg = format!(
                            "Inconsistent short term encumbering! Lengths do not match - {} vs {}",
                            count,
                            outputs_to_send.len()
                        );
                        error!(target: LOG_TARGET, "{msg}");
                        return Err(OutputManagerStorageError::UnexpectedResult(msg));
                    }
                }

                // The change outputs are inserted in the same transaction as the encumbrance, so a failed attempt
                // leaves nothing behind and `retry_db` can run the closure again.
                for co in outputs_to_receive {
                    let new_output = NewOutputSql::new(
                        co.clone(),
                        Some(OutputStatus::ShortTermEncumberedToBeReceived),
                        Some(tx_id),
                    )?;
                    new_output.commit(conn)?;
                }

                Ok(())
            })?;

            if start.elapsed().as_millis() > 0 {
                trace!(
                    target: LOG_TARGET,
                    "sqlite profile - short_term_encumber_outputs (TxId: {}): lock {} + db_op {} = {} ms",
                    tx_id,
                    acquire_lock.as_millis(),
                    start.elapsed().saturating_sub(acquire_lock).as_millis(),
                    start.elapsed().as_millis()
                );
            }

            Ok::<_, OutputManagerStorageError>(())
        }) // retry_db
    }

    fn confirm_encumbered_outputs(
        &self,
        tx_id: TxId,
        tx_id_update: Option<TxId>,
        replacing: Option<TxId>,
        change_outputs_to_add: &[DbWalletOutput],
    ) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut tx_id = tx_id;
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        conn.immediate_transaction::<_, OutputManagerStorageError, _>(|conn| {
            if let Some(original) = replacing {
                // The original's change must not have been spent onwards (e.g. by a user_pay_for_fee child), as it
                // can never exist once the replacement spends the original's inputs
                let change_in_use: i64 = outputs::table
                    .filter(outputs::received_in_tx_id.eq(original.as_i64_wrapped()))
                    .filter(not(outputs::status.eq_any([
                        OutputStatus::EncumberedToBeReceived as i32,
                        OutputStatus::CancelledInbound as i32,
                    ])))
                    .count()
                    .get_result(conn)?;
                if change_in_use > 0 {
                    return Err(OutputManagerStorageError::OutputAlreadySpent);
                }
                // The original's change can never exist once the replacement spends its inputs
                update_outputs_with_tx_id_and_status_to_new_status(
                    conn,
                    original,
                    OutputStatus::EncumberedToBeReceived,
                    OutputStatus::CancelledInbound,
                )?;
                let moved = diesel::update(
                    outputs::table
                        .filter(outputs::spent_in_tx_id.eq(original.as_i64_wrapped()))
                        .filter(outputs::status.eq(OutputStatus::EncumberedToBeSpent as i32)),
                )
                .set(outputs::spent_in_tx_id.eq(tx_id.as_i64_wrapped()))
                .execute(conn)?;
                // Any input left on the original is no longer pending: it was mined, cancelled or replaced already
                let left: i64 = outputs::table
                    .filter(outputs::spent_in_tx_id.eq(original.as_i64_wrapped()))
                    .count()
                    .get_result(conn)?;
                if moved == 0 || left > 0 {
                    return Err(OutputManagerStorageError::OutputAlreadySpent);
                }
            }
            if let Some(tx_id_new) = tx_id_update {
                replace_tx_id(conn, tx_id, tx_id_new)?;
                tx_id = tx_id_new;
            }

            // Add the change outputs to be correct
            for output in change_outputs_to_add {
                let new_output =
                    NewOutputSql::new(output.clone(), Some(OutputStatus::EncumberedToBeReceived), Some(tx_id))?;
                new_output.commit(conn)?;
            }

            update_outputs_with_tx_id_and_status_to_new_status(
                conn,
                tx_id,
                OutputStatus::ShortTermEncumberedToBeReceived,
                OutputStatus::EncumberedToBeReceived,
            )?;

            update_outputs_with_tx_id_and_status_to_new_status(
                conn,
                tx_id,
                OutputStatus::ShortTermEncumberedToBeSpent,
                OutputStatus::EncumberedToBeSpent,
            )
        })?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - confirm_encumbered_outputs (TxId: {}): lock {} + db_op {} = {} ms",
                tx_id,
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(())
    }

    fn clear_short_term_encumberances(&self) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        conn.transaction::<_, _, _>(|conn| {
            diesel::update(
                outputs::table.filter(outputs::status.eq(OutputStatus::ShortTermEncumberedToBeReceived as i32)),
            )
            .set((
                outputs::status.eq(OutputStatus::CancelledInbound as i32),
                outputs::last_validation_timestamp
                    .eq(DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap().naive_utc()),
            ))
            .execute(conn)?;

            diesel::update(outputs::table.filter(outputs::status.eq(OutputStatus::ShortTermEncumberedToBeSpent as i32)))
                .set((outputs::status.eq(OutputStatus::Unspent as i32),))
                .execute(conn)
        })?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - clear_short_term_encumberances: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(())
    }

    fn get_last_mined_output<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Option<DbWalletOutput>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let output = OutputSql::first_by_mined_height_desc(&mut conn)?;
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - get_last_mined_output: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        match output {
            Some(o) => Ok(Some(o.to_db_wallet_output(key_manager)?)),
            None => Ok(None),
        }
    }

    fn get_last_spent_output<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        key_manager: &KM,
    ) -> Result<Option<DbWalletOutput>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let output = OutputSql::first_by_marked_deleted_height_desc(&mut conn)?;
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - get_last_spent_output: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        match output {
            Some(o) => Ok(Some(o.to_db_wallet_output(key_manager)?)),
            None => Ok(None),
        }
    }

    fn get_balance(
        &self,
        current_tip_for_time_lock_calculation: Option<u64>,
    ) -> Result<Balance, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let result = OutputSql::get_balance(current_tip_for_time_lock_calculation, &mut conn);
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - get_balance: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        result
    }

    fn count_outputs_in_ranges(
        &self,
        ranges: Vec<Range<u64>>,
        tip_height: Option<u64>,
    ) -> Result<Vec<CoinBucket>, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let result =
            OutputSql::count_outputs_in_ranges(&UtxoSelectionCriteria::default(), &ranges, tip_height, &mut conn);
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - count_outputs_in_ranges: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        result
    }

    fn get_balance_payment_id(
        &self,
        current_tip_for_time_lock_calculation: Option<u64>,
        payment_id: Vec<u8>,
    ) -> Result<Balance, OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let result = OutputSql::get_balance_payment_id(current_tip_for_time_lock_calculation, payment_id, &mut conn);
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - get_balance_payment_id: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        result
    }

    fn cancel_pending_or_completed_transaction(
        &self,
        tx_id: TxId,
        pending: bool,
    ) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        conn.transaction::<_, _, _>(|conn| Self::cancel_transaction_outputs(conn, tx_id, pending))?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - cancel_pending_or_completed_transaction: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(())
    }

    fn release_unrecorded_transaction(&self, tx_id: TxId) -> Result<(), OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        conn.transaction::<_, _, _>(|conn| {
            let cancelled = match Self::cancel_transaction_outputs(conn, tx_id, true) {
                Ok(()) => true,
                Err(OutputManagerStorageError::ValueNotFound) => false,
                Err(e) => return Err(e),
            };
            let change = outputs::table
                .filter(outputs::received_in_tx_id.eq(tx_id.as_i64_wrapped()))
                .filter(
                    outputs::status
                        .eq(OutputStatus::CancelledInbound as i32)
                        .or(outputs::status.eq(OutputStatus::EncumberedToBeReceived as i32)),
                )
                .load::<OutputSql>(conn)?;
            for output in &change {
                info!(
                    target: LOG_TARGET,
                    "Removing change output with Commitment: {} - of unrecorded TxId: {}",
                    output.commitment.to_hex(),
                    tx_id
                );
            }
            let commitments = change.iter().map(|o| o.commitment.clone()).collect::<Vec<_>>();
            let removed =
                diesel::delete(outputs::table.filter(outputs::commitment.eq_any(commitments))).execute(conn)?;
            if !cancelled && removed == 0 {
                return Err(OutputManagerStorageError::ValueNotFound);
            }
            Ok(())
        })
    }

    // This is typically used by a receiver after the finalized transaction has been broadcast/returned by the sender
    // as the sender has to finalize the signature that was partially constructed by the receiver
    fn update_output_metadata_signature(&self, output: &TransactionOutput) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        conn.transaction::<_, OutputManagerStorageError, _>(|conn| {
            let db_output = OutputSql::find_by_commitment_and_cancelled(&output.commitment.to_vec(), false, conn)?;
            db_output.update(
                // Note: Only the `ephemeral_pubkey` and `u_y` portion needs to be updated at this time as the rest was
                // already correct
                UpdateOutput {
                    metadata_signature_ephemeral_pubkey: Some(output.metadata_signature.ephemeral_pubkey().to_vec()),
                    metadata_signature_u_y: Some(output.metadata_signature.u_y().to_vec()),
                    hash: Some(output.hash().to_vec()),
                    ..Default::default()
                },
                conn,
            )?;

            Ok(())
        })?;
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - update_output_metadata_signature: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(())
    }

    fn reinstate_cancelled_inbound_output(&self, tx_id: TxId) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        update_outputs_with_tx_id_and_status_to_new_status(
            &mut conn,
            tx_id,
            OutputStatus::CancelledInbound,
            OutputStatus::EncumberedToBeReceived,
        )?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - reinstate_cancelled_inbound_output: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn add_unvalidated_output(&self, output: DbWalletOutput, tx_id: TxId) -> Result<(), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        if OutputSql::find_by_commitment_and_cancelled(&output.commitment.to_vec(), false, &mut conn).is_ok() {
            return Err(OutputManagerStorageError::DuplicateOutput);
        }
        let new_output = NewOutputSql::new(output, Some(OutputStatus::UnspentMinedUnconfirmed), Some(tx_id))?;
        new_output.commit(&mut conn)?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - add_unvalidated_output: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    /// Retrieves UTXOs within a specified limited range with minimum target amount for spending
    fn get_range_limited_outputs_for_spending<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        selection_criteria: &UtxoSelectionCriteria,
        tip_height: Option<u64>,
        key_manager: &KM,
    ) -> Result<(Vec<DbWalletOutput>, MicroMinotari), OutputManagerStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let (outputs, total) =
            OutputSql::get_range_limited_outputs_for_spending(selection_criteria, tip_height, &mut conn)?;

        trace!(
            target: LOG_TARGET,
            "sqlite profile - get_range_limited_outputs_for_spending: lock {} + db_op {} = {} ms",
            acquire_lock.as_millis(),
            start.elapsed().saturating_sub(acquire_lock).as_millis(),
            start.elapsed().as_millis()
        );
        Ok((
            outputs
                .iter()
                .map(|o| o.clone().to_db_wallet_output(key_manager))
                .collect::<Result<Vec<_>, _>>()?,
            total,
        ))
    }

    /// Retrieves UTXOs than can be spent, sorted by priority, then value from smallest to largest.
    fn fetch_unspent_outputs_for_spending<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        selection_criteria: &UtxoSelectionCriteria,
        amount: u64,
        tip_height: Option<u64>,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let outputs: Vec<OutputSql> = retry_db("fetch_unspent_outputs_for_spending", || {
            let start = Instant::now();
            let mut conn = self.database_connection.get_pooled_connection()?;
            let acquire_lock = start.elapsed();

            let outputs =
                OutputSql::fetch_unspent_outputs_for_spending(selection_criteria, amount, tip_height, &mut conn)?;

            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch_unspent_outputs_for_spending: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
            Ok::<_, OutputManagerStorageError>(outputs)
        })?;
        outputs
            .iter()
            .map(|o| o.clone().to_db_wallet_output(key_manager))
            .collect::<Result<Vec<_>, _>>()
    }

    fn fetch_outputs_by_tx_id<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        tx_id: TxId,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        let outputs = OutputSql::find_by_tx_id(tx_id, &mut conn)?;

        outputs
            .iter()
            .map(|o| o.clone().to_db_wallet_output(key_manager))
            .collect::<Result<Vec<_>, _>>()
    }

    fn fetch_outputs_by_query<KM: LegacyTransactionKeyManagerInterface>(
        &self,
        q: OutputBackendQuery,
        key_manager: &KM,
    ) -> Result<Vec<DbWalletOutput>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        Ok(OutputSql::fetch_outputs_by_query(q, &mut conn)?
            .into_iter()
            .filter_map(|x| {
                x.to_db_wallet_output(key_manager)
                    .inspect_err(|e| {
                        error!(
                            target: LOG_TARGET,
                            "failed to convert `OutputSql` to `DbWalletOutput`: {e:#?}"
                        );
                    })
                    .ok()
            })
            .collect())
    }

    fn fetch_outputs_with_legacy_key_ids(
        &self,
        last_id: i32,
        batch_size: i64,
    ) -> Result<Vec<(i32, String, String)>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        OutputSql::find_outputs_with_legacy_key_ids(last_id, batch_size, &mut conn)
    }

    fn update_output_key_ids(
        &self,
        output_id: i32,
        spending_key: String,
        script_private_key: String,
    ) -> Result<(), OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        OutputSql::update_key_ids(output_id, &spending_key, &script_private_key, &mut conn)
    }

    fn fetch_outputs_for_mask_verification(
        &self,
        last_id: i32,
        batch_size: i64,
    ) -> Result<Vec<OutputMaskVerificationRow>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        OutputSql::fetch_for_mask_verification(last_id, batch_size, &mut conn)
    }

    fn fetch_outputs_for_mask_verification_by_received_tx(
        &self,
        tx_id: TxId,
    ) -> Result<Vec<OutputMaskVerificationRow>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        OutputSql::fetch_for_mask_verification_by_received_tx(tx_id, &mut conn)
    }

    fn fetch_outputs_for_spend_check(
        &self,
        last_id: i32,
        batch_size: i64,
    ) -> Result<Vec<OutputSpendCheckRow>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        OutputSql::fetch_for_spend_check(last_id, batch_size, &mut conn)
    }

    fn fetch_outputs_for_spend_check_by_received_tx(
        &self,
        tx_id: TxId,
    ) -> Result<Vec<OutputSpendCheckRow>, OutputManagerStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        OutputSql::fetch_for_spend_check_by_received_tx(tx_id, &mut conn)
    }

    fn mark_outputs_invalid(&self, output_ids: Vec<i32>) -> Result<usize, OutputManagerStorageError> {
        if output_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.database_connection.get_pooled_connection()?;
        conn.transaction::<_, OutputManagerStorageError, _>(|conn| {
            let mut updated = 0usize;
            // Chunked to stay well under SQLite's bound-parameter limit
            for chunk in output_ids.chunks(MARK_INVALID_CHUNK_SIZE) {
                updated = updated.saturating_add(OutputSql::mark_invalid_by_ids(chunk, conn)?);
            }
            Ok(updated)
        })
    }
}

fn replace_tx_id(
    conn: &mut SqliteConnection,
    tx_id_old: TxId,
    tx_id_new: TxId,
) -> Result<(), OutputManagerStorageError> {
    let tx_id_new_i64 = tx_id_new.as_i64_wrapped();
    let tx_id_old_i64 = tx_id_old.as_i64_wrapped();
    debug!(target: LOG_TARGET, "Replacing temp tx_id in outputs '{tx_id_old_i64}' with '{tx_id_new_i64}'");

    diesel::update(outputs::table.filter(outputs::spent_in_tx_id.eq(Some(tx_id_old_i64))))
        .set(outputs::spent_in_tx_id.eq(Some(tx_id_new_i64)))
        .execute(conn)?;

    diesel::update(outputs::table.filter(outputs::received_in_tx_id.eq(Some(tx_id_old_i64))))
        .set(outputs::received_in_tx_id.eq(Some(tx_id_new_i64)))
        .execute(conn)?;

    Ok(())
}

/// These are the fields to be set for the received outputs batch mode update
#[derive(Clone, Debug, Default)]
pub struct ReceivedOutputInfoForBatch {
    /// The Pedersen commitment of the output
    pub commitment: CompressedCommitment,
    /// The height at which the output was mined
    pub mined_height: u64,
    /// The block hash in which the output was mined
    pub mined_in_block: FixedHash,
    /// Whether the output is confirmed
    pub confirmed: bool,
    /// The timestamp at which the output was mined
    pub mined_timestamp: u64,
}

/// These are the fields to be set for the spent outputs batch mode update
#[derive(Clone, Debug, Default)]
pub struct SpentOutputInfoForBatch {
    /// The hash of the output
    pub commitment: CompressedCommitment,
    /// Whether the output is confirmed
    pub confirmed: bool,
    /// The height at which the output was marked as deleted
    pub mark_deleted_at_height: u64,
    /// The block hash in which the output was marked as deleted
    pub mark_deleted_in_block: FixedHash,
}

fn update_outputs_with_tx_id_and_status_to_new_status(
    conn: &mut SqliteConnection,
    tx_id: TxId,
    from_status: OutputStatus,
    to_status: OutputStatus,
) -> Result<(), OutputManagerStorageError> {
    diesel::update(
        outputs::table
            .filter(
                outputs::received_in_tx_id
                    .eq(Some(tx_id.as_u64() as i64))
                    .or(outputs::spent_in_tx_id.eq(Some(tx_id.as_u64() as i64))),
            )
            .filter(outputs::status.eq(from_status as i32)),
    )
    .set(outputs::status.eq(to_status as i32))
    .execute(conn)?;
    Ok(())
}

/// These are the fields that can be updated for an Output
#[derive(Clone, Default)]
pub struct UpdateOutput {
    status: Option<OutputStatus>,
    hash: Option<Vec<u8>>,
    received_in_tx_id: Option<Option<TxId>>,
    spent_in_tx_id: Option<Option<TxId>>,
    metadata_signature_ephemeral_commitment: Option<Vec<u8>>,
    metadata_signature_ephemeral_pubkey: Option<Vec<u8>>,
    metadata_signature_u_a: Option<Vec<u8>>,
    metadata_signature_u_x: Option<Vec<u8>>,
    metadata_signature_u_y: Option<Vec<u8>>,
    mined_height: Option<Option<u64>>,
    mined_in_block: Option<Option<Vec<u8>>>,
    last_validation_timestamp: Option<Option<NaiveDateTime>>,
    encrypted_data: Option<Vec<u8>>,
}

#[derive(AsChangeset)]
#[diesel(table_name = outputs)]
pub struct UpdateOutputSql {
    status: Option<i32>,
    hash: Option<Vec<u8>>,
    received_in_tx_id: Option<Option<i64>>,
    spent_in_tx_id: Option<Option<i64>>,
    metadata_signature_ephemeral_commitment: Option<Vec<u8>>,
    metadata_signature_ephemeral_pubkey: Option<Vec<u8>>,
    metadata_signature_u_a: Option<Vec<u8>>,
    metadata_signature_u_x: Option<Vec<u8>>,
    metadata_signature_u_y: Option<Vec<u8>>,
    mined_height: Option<Option<i64>>,
    mined_in_block: Option<Option<Vec<u8>>>,
    encrypted_data: Option<Vec<u8>>,
    last_validation_timestamp: Option<Option<NaiveDateTime>>,
}

/// Map a Rust friendly UpdateOutput to the Sql data type form
impl From<UpdateOutput> for UpdateOutputSql {
    fn from(u: UpdateOutput) -> Self {
        Self {
            status: u.status.map(|t| t as i32),
            hash: u.hash,
            metadata_signature_ephemeral_commitment: u.metadata_signature_ephemeral_commitment,
            metadata_signature_ephemeral_pubkey: u.metadata_signature_ephemeral_pubkey,
            metadata_signature_u_a: u.metadata_signature_u_a,
            metadata_signature_u_x: u.metadata_signature_u_x,
            metadata_signature_u_y: u.metadata_signature_u_y,
            received_in_tx_id: u.received_in_tx_id.map(|o| o.map(TxId::as_i64_wrapped)),
            spent_in_tx_id: u.spent_in_tx_id.map(|o| o.map(TxId::as_i64_wrapped)),
            mined_height: u.mined_height.map(|t| t.map(|h| h as i64)),
            mined_in_block: u.mined_in_block,
            encrypted_data: u.encrypted_data,
            last_validation_timestamp: u.last_validation_timestamp,
        }
    }
}

#[derive(Clone, Derivative, Queryable, Insertable, Identifiable, PartialEq, AsChangeset)]
#[derivative(Debug)]
#[diesel(table_name = known_one_sided_payment_scripts)]
#[diesel(primary_key(script_hash))]
// #[identifiable_options(primary_key(hash))]
pub struct KnownOneSidedPaymentScriptSql {
    pub script_hash: Vec<u8>,
    pub private_key: String,
    pub script: Vec<u8>,
    pub input: Vec<u8>,
    pub script_lock_height: i64,
}

/// These are the fields that can be updated for an Output
#[derive(AsChangeset)]
#[diesel(table_name = known_one_sided_payment_scripts)]
pub struct UpdateKnownOneSidedPaymentScript {
    script: Option<Vec<u8>>,
    input: Option<Vec<u8>>,
}

impl KnownOneSidedPaymentScriptSql {
    /// Write this struct to the database
    pub fn commit(&self, conn: &mut SqliteConnection) -> Result<(), OutputManagerStorageError> {
        diesel::insert_into(known_one_sided_payment_scripts::table)
            .values(self.clone())
            .execute(conn)?;
        Ok(())
    }

    /// Find a particular script, if it exists
    pub fn find(
        hash: &[u8],
        conn: &mut SqliteConnection,
    ) -> Result<KnownOneSidedPaymentScriptSql, OutputManagerStorageError> {
        Ok(known_one_sided_payment_scripts::table
            .filter(known_one_sided_payment_scripts::script_hash.eq(hash))
            .first::<KnownOneSidedPaymentScriptSql>(conn)?)
    }

    /// Return all known scripts
    pub fn index(conn: &mut SqliteConnection) -> Result<Vec<KnownOneSidedPaymentScriptSql>, OutputManagerStorageError> {
        Ok(known_one_sided_payment_scripts::table.load::<KnownOneSidedPaymentScriptSql>(conn)?)
    }

    pub fn delete(&self, conn: &mut SqliteConnection) -> Result<(), OutputManagerStorageError> {
        let num_deleted = diesel::delete(
            known_one_sided_payment_scripts::table
                .filter(known_one_sided_payment_scripts::script_hash.eq(&self.script_hash)),
        )
        .execute(conn)?;

        if num_deleted == 0 {
            return Err(OutputManagerStorageError::ValuesNotFound);
        }

        Ok(())
    }

    pub fn update(
        &self,
        updated_known_script: UpdateKnownOneSidedPaymentScript,
        conn: &mut SqliteConnection,
    ) -> Result<KnownOneSidedPaymentScriptSql, OutputManagerStorageError> {
        diesel::update(
            known_one_sided_payment_scripts::table
                .filter(known_one_sided_payment_scripts::script_hash.eq(&self.script_hash)),
        )
        .set(updated_known_script)
        .execute(conn)
        .num_rows_affected_or_not_found(1)?;

        KnownOneSidedPaymentScriptSql::find(&self.script_hash, conn)
    }

    /// Conversion from an KnownOneSidedPaymentScriptSQL to the datatype form
    pub fn to_known_one_sided_payment_script<KM: LegacyTransactionKeyManagerInterface>(
        self,
        key_manager: &KM,
    ) -> Result<KnownOneSidedPaymentScript, OutputManagerStorageError> {
        let script_hash = self.script_hash.clone();

        let private_key = match TariKeyId::from_str(&self.private_key) {
            Ok(kid) => kid,
            Err(_) => {
                let legacy = LegacyTariKeyId::from_str(&self.private_key).map_err(|e| {
                    error!(
                        target: LOG_TARGET,
                        "Could not create spending key id({}) from stored string ({e})",
                        redact_key_id_string(&self.private_key)
                    );
                    OutputManagerStorageError::ConversionError {
                        reason: format!(
                            "Spending key id({}) could not be converted from string ({e})",
                            redact_key_id_string(&self.private_key)
                        ),
                    }
                })?;
                key_manager.convert_legacy_tari_key_id_to_current(&legacy)?
            },
        };

        let script = TariScript::from_bytes(&self.script).map_err(|_| {
            error!(target: LOG_TARGET, "Could not create tari script from stored bytes");
            OutputManagerStorageError::ConversionError {
                reason: "Tari Script could not be converted from bytes".to_string(),
            }
        })?;
        let input = ExecutionStack::from_bytes(&self.input).map_err(|_| {
            error!(target: LOG_TARGET, "Could not create execution stack from stored bytes");
            OutputManagerStorageError::ConversionError {
                reason: "ExecutionStack could not be converted from bytes".to_string(),
            }
        })?;
        let script_lock_height = self.script_lock_height as u64;

        Ok(KnownOneSidedPaymentScript {
            script_hash,
            script_key_id: private_key,
            script,
            input,
            script_lock_height,
        })
    }

    /// Conversion from an KnownOneSidedPaymentScriptSQL to the datatype form
    pub fn from_known_one_sided_payment_script(
        known_script: KnownOneSidedPaymentScript,
    ) -> Result<Self, OutputManagerStorageError> {
        let script_lock_height = known_script.script_lock_height as i64;
        let script_hash = known_script.script_hash;
        let private_key = known_script.script_key_id.to_string();
        let script = known_script.script.to_bytes().to_vec();
        let input = known_script.input.to_bytes().to_vec();

        let payment_script = KnownOneSidedPaymentScriptSql {
            script_hash,
            private_key,
            script,
            input,
            script_lock_height,
        };

        Ok(payment_script)
    }
}

/// A summary of coins in a particular range
#[derive(Clone, Debug)]
pub struct CoinBucket {
    /// The number of outputs in this range
    pub number_of_outputs: u64,
    /// The total value of outputs in this range
    pub total_value: u64,
    /// The range that this bucket covers
    pub range: Range<u64>,
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use diesel::{
        Connection,
        RunQueryDsl,
        SqliteConnection,
        connection::SimpleConnection,
        declare_sql_function,
        sql_query,
        sql_types::Integer,
    };
    use diesel_migrations::{EmbeddedMigrations, MigrationHarness};
    use rand::Rng;
    use tari_common_sqlite::sqlite_connection_pool::PooledDbConnection;
    use tari_common_types::transaction::TxId;
    use tari_script::script;
    use tari_test_utils::random;
    use tari_transaction_components::{
        MicroMinotari,
        key_manager::KeyManager,
        test_helpers::{TestParams, create_wallet_output_with_data},
        transaction_components::{OutputFeatures, OutputType, TransactionInput, WalletOutput},
    };
    use tari_utilities::ByteArray;
    use tempfile::tempdir;

    use super::OutputManagerSqliteDatabase;
    use crate::{
        output_manager_service::{
            error::OutputManagerStorageError,
            storage::{
                OutputSource,
                database::OutputManagerBackend,
                models::DbWalletOutput,
                sqlite_db::{OutputStatus, UpdateOutput, new_output_sql::NewOutputSql, output_sql::OutputSql},
            },
        },
        storage::sqlite_utilities::run_migration_and_create_sqlite_memory_connection,
    };

    pub fn make_input(val: MicroMinotari, key_manager: &KeyManager) -> (TransactionInput, WalletOutput) {
        let test_params = TestParams::new(key_manager);

        let wallet_output = create_wallet_output_with_data(
            script!(Nop).unwrap(),
            OutputFeatures::default(),
            &test_params,
            val,
            key_manager,
        )
        .unwrap();
        let input = wallet_output.to_transaction_input(key_manager).unwrap();

        (input, wallet_output)
    }

    #[declare_sql_function]
    extern "SQL" {
        fn fail_once() -> Integer;
    }

    /// `short_term_encumber_outputs` runs under `retry_db`, which re-runs the whole closure after a lock error. The
    /// change outputs used to be inserted after the encumbrance transaction had committed, so a lock error on that
    /// insert made the retry see its own encumbrance and fail with `OutputAlreadySpent`. A temp trigger fails the
    /// first change-output insert with SQLite's "database is locked" message to hit exactly that point.
    #[tokio::test]
    async fn short_term_encumber_outputs_is_retry_safe() {
        let connection = run_migration_and_create_sqlite_memory_connection().unwrap();
        let db = OutputManagerSqliteDatabase::new(connection.clone());
        let key_manager = KeyManager::new_random().unwrap();

        let make_output = |status| {
            let (_, uo) = make_input(MicroMinotari::from(100 + rand::rng().next_u64() % 1000), &key_manager);
            let uo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
            (uo.clone(), NewOutputSql::new(uo, Some(status), None).unwrap())
        };
        let mut to_send = Vec::new();
        let calls = Arc::new(AtomicUsize::new(0));
        {
            // The in-memory wallet pool has one connection, so the function and trigger registered here are on the
            // connection `short_term_encumber_outputs` gets.
            let mut conn = connection.get_pooled_connection().unwrap();
            for _ in 0..2 {
                let (output, new_output) = make_output(OutputStatus::Unspent);
                new_output.commit(&mut conn).unwrap();
                to_send.push(output);
            }
            let trigger_calls = calls.clone();
            fail_once_utils::register_nondeterministic_impl(&mut conn, move || {
                i32::from(trigger_calls.fetch_add(1, Ordering::SeqCst) == 0)
            })
            .unwrap();
            conn.batch_execute(
                "CREATE TEMP TRIGGER fail_first_change_output BEFORE INSERT ON outputs WHEN fail_once() BEGIN SELECT \
                 RAISE(ABORT, 'database is locked'); END;",
            )
            .unwrap();
        }
        let (change, _) = make_output(OutputStatus::Unspent);

        let tx_id = TxId::from(42u64);
        db.short_term_encumber_outputs(tx_id, None, &to_send, &[change])
            .unwrap();
        // One failed attempt, one successful retry.
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let mut conn = connection.get_pooled_connection().unwrap();
        let spent = OutputSql::index_status(vec![OutputStatus::ShortTermEncumberedToBeSpent], &mut conn).unwrap();
        assert_eq!(spent.len(), 2);
        assert!(spent.iter().all(|o| o.spent_in_tx_id == Some(42)));
        let received = OutputSql::index_status(vec![OutputStatus::ShortTermEncumberedToBeReceived], &mut conn).unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].received_in_tx_id, Some(42));
        assert_eq!(OutputSql::index(&mut conn).unwrap().len(), 3);
    }

    #[test]
    fn balance_queries_skip_burns_and_unmined_coinbases() {
        let connection = run_migration_and_create_sqlite_memory_connection().unwrap();
        let mut conn = connection.get_pooled_connection().unwrap();
        let key_manager = KeyManager::new_random().unwrap();
        let payment_id = vec![7u8; 4];
        let mut insert = |value: u64, status, source, output_type: OutputType, maturity: i64| {
            let (_, uo) = make_input(MicroMinotari::from(value), &key_manager);
            let uo = DbWalletOutput::from_wallet_output(uo, None, source, None, None);
            let mut o = NewOutputSql::new(uo, Some(status), None).unwrap();
            o.output_type = i32::from(output_type.as_byte());
            o.maturity = maturity;
            // A lone `Nop` script is only creditable on imports
            o.script = script!(Nop Nop).unwrap().to_bytes();
            o.user_payment_id = Some(payment_id.clone());
            o.commit(&mut conn).unwrap();
        };
        let standard = (OutputSource::Standard, OutputType::Standard);
        let coinbase = (OutputSource::Coinbase, OutputType::Coinbase);
        for (value, status, (source, output_type), maturity) in [
            (1_000, OutputStatus::Unspent, standard, 0),
            (7, OutputStatus::Unspent, standard, 100),
            (50, OutputStatus::EncumberedToBeReceived, standard, 0),
            // A miner's template coinbase is not pending until it is mined
            (20_000, OutputStatus::EncumberedToBeReceived, coinbase, 0),
            (300, OutputStatus::UnspentMinedUnconfirmed, coinbase, 0),
            (4_000, OutputStatus::EncumberedToBeSpent, standard, 0),
        ] {
            insert(value, status, source, output_type, maturity);
        }
        for status in [
            OutputStatus::Unspent,
            OutputStatus::EncumberedToBeReceived,
            OutputStatus::ShortTermEncumberedToBeReceived,
            OutputStatus::UnspentMinedUnconfirmed,
            OutputStatus::EncumberedToBeSpent,
            OutputStatus::ShortTermEncumberedToBeSpent,
            OutputStatus::SpentMinedUnconfirmed,
        ] {
            insert(1_000_000, status, OutputSource::Standard, OutputType::Burn, 0);
            insert(1_000_000, status, OutputSource::Standard, OutputType::Burn, 100);
        }

        let with_tip = OutputSql::get_balance(Some(10), &mut conn).unwrap();
        assert_eq!(with_tip.available_balance, MicroMinotari::from(1_000));
        assert_eq!(with_tip.time_locked_balance, Some(MicroMinotari::from(7)));
        assert_eq!(with_tip.pending_incoming_balance, MicroMinotari::from(350));
        assert_eq!(with_tip.pending_outgoing_balance, MicroMinotari::from(4_000));
        let without_tip = OutputSql::get_balance(None, &mut conn).unwrap();
        assert_eq!(without_tip.available_balance, MicroMinotari::from(1_007));
        assert_eq!(without_tip.time_locked_balance, None);
        assert_eq!(without_tip.pending_incoming_balance, MicroMinotari::from(350));
        assert_eq!(without_tip.pending_outgoing_balance, MicroMinotari::from(4_000));

        for (tip, expected) in [(Some(10), with_tip), (None, without_tip)] {
            assert_eq!(
                OutputSql::get_balance_payment_id(tip, payment_id.clone(), &mut conn).unwrap(),
                expected
            );
        }
    }

    /// Inserts `inputs` and locks them, with a change output, to `tx_id`, as a confirmed send does.
    fn locked_to(db: &OutputManagerSqliteDatabase, tx_id: TxId, inputs: &[DbWalletOutput], change: &DbWalletOutput) {
        {
            let mut conn = db.database_connection.get_pooled_connection().unwrap();
            for input in inputs {
                NewOutputSql::new(input.clone(), Some(OutputStatus::Unspent), None)
                    .unwrap()
                    .commit(&mut conn)
                    .unwrap();
            }
        }
        db.short_term_encumber_outputs(tx_id, None, inputs, &[]).unwrap();
        db.confirm_encumbered_outputs(tx_id, None, None, std::slice::from_ref(change))
            .unwrap();
    }

    fn status_of(conn: &mut SqliteConnection, output: &DbWalletOutput) -> (OutputStatus, Option<i64>, Option<i64>) {
        let o = OutputSql::find_by_commitment(output.commitment.as_bytes(), conn).unwrap();
        (
            OutputStatus::try_from(o.status).unwrap(),
            o.spent_in_tx_id,
            o.received_in_tx_id,
        )
    }

    fn random_output(key_manager: &KeyManager) -> DbWalletOutput {
        let (_, uo) = make_input(MicroMinotari::from(1000), key_manager);
        DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None)
    }

    /// An output locked to another transaction is refused unless that is the transaction being replaced; it then stays
    /// locked to it until the replacement is confirmed, which moves it and cancels the replaced transaction's change.
    #[tokio::test]
    async fn short_term_encumber_outputs_accepts_only_the_replaced_transactions_inputs() {
        let connection = run_migration_and_create_sqlite_memory_connection().unwrap();
        let db = OutputManagerSqliteDatabase::new(connection.clone());
        let key_manager = KeyManager::new_random().unwrap();
        let (input, change, new_change, free) = (
            random_output(&key_manager),
            random_output(&key_manager),
            random_output(&key_manager),
            random_output(&key_manager),
        );
        let (original, temp, replacement) = (TxId::from(1u64), TxId::from(2u64), TxId::from(3u64));
        locked_to(&db, original, std::slice::from_ref(&input), &change);
        NewOutputSql::new(free.clone(), Some(OutputStatus::Unspent), None)
            .unwrap()
            .commit(&mut connection.get_pooled_connection().unwrap())
            .unwrap();
        let status = |output: &DbWalletOutput| status_of(&mut connection.get_pooled_connection().unwrap(), output);

        // A replacement may only spend the original's inputs, so a spendable output alongside them is refused too
        assert!(matches!(
            db.short_term_encumber_outputs(temp, Some(original), &[input.clone(), free.clone()], &[]),
            Err(OutputManagerStorageError::OutputAlreadySpent)
        ));
        assert_eq!(status(&free), (OutputStatus::Unspent, None, None));

        for replacing in [None, Some(TxId::from(9u64))] {
            assert!(matches!(
                db.short_term_encumber_outputs(temp, replacing, std::slice::from_ref(&input), &[]),
                Err(OutputManagerStorageError::OutputAlreadySpent)
            ));
        }
        db.short_term_encumber_outputs(temp, Some(original), std::slice::from_ref(&input), &[])
            .unwrap();
        assert_eq!(status(&input), (OutputStatus::EncumberedToBeSpent, Some(1), None));

        db.confirm_encumbered_outputs(
            temp,
            Some(replacement),
            Some(original),
            std::slice::from_ref(&new_change),
        )
        .unwrap();
        assert_eq!(status(&input), (OutputStatus::EncumberedToBeSpent, Some(3), None));
        assert_eq!(status(&change), (OutputStatus::CancelledInbound, None, Some(1)));
        assert_eq!(
            status(&new_change),
            (OutputStatus::EncumberedToBeReceived, None, Some(3))
        );

        // A second replacement of the same transaction finds nothing left to take over
        assert!(matches!(
            db.confirm_encumbered_outputs(TxId::from(4u64), Some(TxId::from(5u64)), Some(original), &[]),
            Err(OutputManagerStorageError::OutputAlreadySpent)
        ));
    }

    /// Confirming a replacement while one of the replaced transaction's inputs is no longer pending changes nothing.
    #[tokio::test]
    async fn confirming_a_replacement_of_a_partly_spent_transaction_changes_nothing() {
        let connection = run_migration_and_create_sqlite_memory_connection().unwrap();
        let db = OutputManagerSqliteDatabase::new(connection.clone());
        let key_manager = KeyManager::new_random().unwrap();
        let inputs = [random_output(&key_manager), random_output(&key_manager)];
        let (change, new_change) = (random_output(&key_manager), random_output(&key_manager));
        let original = TxId::from(1u64);
        locked_to(&db, original, &inputs, &change);
        let mut conn = connection.get_pooled_connection().unwrap();
        OutputSql::update_by_commitments(
            vec![inputs[1].commitment.as_bytes()],
            UpdateOutput {
                status: Some(OutputStatus::SpentMinedUnconfirmed),
                ..Default::default()
            },
            &mut conn,
        )
        .unwrap();
        drop(conn);

        assert!(matches!(
            db.confirm_encumbered_outputs(
                TxId::from(2u64),
                Some(TxId::from(3u64)),
                Some(original),
                std::slice::from_ref(&new_change)
            ),
            Err(OutputManagerStorageError::OutputAlreadySpent)
        ));
        let mut conn = connection.get_pooled_connection().unwrap();
        assert_eq!(
            status_of(&mut conn, &inputs[0]),
            (OutputStatus::EncumberedToBeSpent, Some(1), None)
        );
        assert_eq!(
            status_of(&mut conn, &change),
            (OutputStatus::EncumberedToBeReceived, None, Some(1))
        );
        assert!(OutputSql::find_by_commitment(new_change.commitment.as_bytes(), &mut conn).is_err());
    }

    #[allow(clippy::too_many_lines)]
    #[tokio::test]
    async fn test_crud() {
        let db_name = format!("{}.sqlite3", random::string(8).as_str());
        let temp_dir = tempdir().unwrap();
        let db_folder = temp_dir.path().to_str().unwrap().to_string();
        let db_path = format!("{db_folder}/{db_name}");

        const MIGRATIONS: EmbeddedMigrations = embed_migrations!("./migrations");

        let mut conn =
            SqliteConnection::establish(&db_path).unwrap_or_else(|_| panic!("Error connecting to {db_path}"));

        conn.run_pending_migrations(MIGRATIONS)
            .map(|v| {
                v.into_iter()
                    .map(|b| {
                        let m = format!("Running migration {b}");
                        m
                    })
                    .collect::<Vec<String>>()
            })
            .expect("Migrations failed");

        sql_query("PRAGMA foreign_keys = ON").execute(&mut conn).unwrap();

        let mut outputs = Vec::new();
        let mut outputs_spent = Vec::new();
        let mut outputs_unspent = Vec::new();

        let key_manager = KeyManager::new_random().unwrap();
        for _i in 0..2 {
            let (_, uo) = make_input(MicroMinotari::from(100 + rand::rng().next_u64() % 1000), &key_manager);
            let uo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
            let o = NewOutputSql::new(uo, Some(OutputStatus::Unspent), None).unwrap();
            outputs.push(o.clone());
            outputs_unspent.push(o.clone());
            o.commit(&mut conn).unwrap();
        }

        for _i in 0..3 {
            let (_, uo) = make_input(MicroMinotari::from(100 + rand::rng().next_u64() % 1000), &key_manager);
            let uo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
            let o = NewOutputSql::new(uo, Some(OutputStatus::Spent), None).unwrap();
            outputs.push(o.clone());
            outputs_spent.push(o.clone());
            o.commit(&mut conn).unwrap();
        }

        assert_eq!(
            OutputSql::index(&mut conn)
                .unwrap()
                .iter()
                .map(|o| o.spending_key.clone())
                .collect::<Vec<String>>(),
            outputs.iter().map(|o| o.spending_key.clone()).collect::<Vec<String>>()
        );
        assert_eq!(
            OutputSql::index_status(vec!(OutputStatus::Unspent), &mut conn)
                .unwrap()
                .iter()
                .map(|o| o.spending_key.clone())
                .collect::<Vec<String>>(),
            outputs_unspent
                .iter()
                .map(|o| o.spending_key.clone())
                .collect::<Vec<String>>()
        );
        assert_eq!(
            OutputSql::index_status(vec!(OutputStatus::Spent), &mut conn)
                .unwrap()
                .iter()
                .map(|o| o.spending_key.clone())
                .collect::<Vec<String>>(),
            outputs_spent
                .iter()
                .map(|o| o.spending_key.clone())
                .collect::<Vec<String>>()
        );

        assert_eq!(
            OutputSql::find(&outputs[0].spending_key, &mut conn)
                .unwrap()
                .spending_key,
            outputs[0].spending_key
        );

        assert_eq!(
            OutputSql::find_status(&outputs[0].spending_key, OutputStatus::Unspent, &mut conn)
                .unwrap()
                .spending_key,
            outputs[0].spending_key
        );

        assert!(OutputSql::find_status(&outputs[0].spending_key, OutputStatus::Spent, &mut conn).is_err());

        let _result = OutputSql::find(&outputs[4].spending_key, &mut conn)
            .unwrap()
            .delete(&mut conn);

        assert_eq!(OutputSql::index(&mut conn).unwrap().len(), 4);

        let _updated1 = OutputSql::find(&outputs[0].spending_key, &mut conn)
            .unwrap()
            .update(
                UpdateOutput {
                    status: Some(OutputStatus::Unspent),
                    received_in_tx_id: Some(Some(44u64.into())),
                    ..Default::default()
                },
                &mut conn,
            )
            .unwrap();

        let _updated2 = OutputSql::find(&outputs[1].spending_key, &mut conn)
            .unwrap()
            .update(
                UpdateOutput {
                    status: Some(OutputStatus::EncumberedToBeReceived),
                    received_in_tx_id: Some(Some(44u64.into())),
                    ..Default::default()
                },
                &mut conn,
            )
            .unwrap();

        let result = OutputSql::find_by_tx_id_and_encumbered(44u64.into(), &mut conn).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].spending_key, outputs[1].spending_key);
    }
}
