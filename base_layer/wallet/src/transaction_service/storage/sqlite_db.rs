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
    collections::HashMap,
    convert::{TryFrom, TryInto},
    sync::Arc,
};

use chacha20poly1305::XChaCha20Poly1305;
use chrono::{DateTime, NaiveDateTime, Utc};
use diesel::{prelude::*, result::Error as DieselError};
use log::*;
use tari_common_sqlite::{
    sqlite_connection_pool::PooledDbConnection,
    util::{diesel_ext::ExpectedRowsExtension, retry::retry_db},
};
use tari_common_types::{
    burn_proof::PartialBurnClaimProof,
    encryption::{Encryptable, decrypt_bytes_integral_nonce, encrypt_bytes_integral_nonce},
    payment_reference::{PaymentReference, generate_payment_reference},
    tari_address::TariAddress,
    transaction::{
        LegacyTransactionStatus,
        TransactionConversionError,
        TransactionDirection,
        TransactionDirectionError,
        TxId,
    },
    types::{BlockHash, CompressedPublicKey, CompressedSignature, FixedHash, PrivateKey},
};
use tari_sidechain::BurnOutputProof;
use tari_transaction_components::{
    MicroMinotari,
    transaction_components::{EncryptedData, MemoField, Transaction, TransactionKernel},
};
use tari_utilities::{ByteArray, Hidden, hex::Hex};
use thiserror::Error;
use tokio::time::Instant;
use zeroize::Zeroize;

use crate::{
    schema,
    schema::{
        completed_transactions,
        inbound_transactions,
        outbound_transactions,
        payref_history,
        payrefs,
        scanned_blocks,
    },
    storage::{
        serializers,
        serializers::bincode_decode,
        sqlite_db::models::{BurntProofSql, DbBurnProof, NewBurntProofSql},
        sqlite_utilities::wallet_db_connection::WalletDbConnection,
    },
    transaction_service::{
        error::{TransactionKeyError, TransactionStorageError},
        storage::{
            database::{DbKey, DbKeyValuePair, DbValue, TransactionBackend, WriteOperation},
            models::{
                CompletedTransaction,
                InboundTransaction,
                OutboundTransaction,
                TxCancellationReason,
                WalletTransaction,
            },
        },
    },
};

const LOG_TARGET: &str = "wallet::transaction_service::database::wallet";
/// The reasons for which [`TxCancellationReason::is_sticky`] holds, for use in queries.
const STICKY_CANCELLATIONS: [i32; 2] = [
    TxCancellationReason::InvalidEncryptedValue as i32,
    TxCancellationReason::NotExclusivelySpendable as i32,
];

/// `true` for a completed transaction row that must not be un-cancelled (see [`STICKY_CANCELLATIONS`]).
fn is_sticky_cancellation(cancelled: Option<i32>) -> bool {
    cancelled.is_some_and(|c| STICKY_CANCELLATIONS.contains(&c))
}

// Helper functions for FixedHash <-> Vec<u8> conversion
fn fixedhash_vec_to_bytes(hashes: &[FixedHash]) -> Vec<u8> {
    hashes.iter().flat_map(|h| h.as_slice().iter().copied()).collect()
}

fn bytes_to_fixedhash_vec(bytes: &[u8]) -> Vec<FixedHash> {
    bytes
        .as_chunks::<32>()
        .0
        .iter()
        .map(|chunk| FixedHash::from(*chunk))
        .collect()
}

/// Decodes a batch of completed transaction rows for a list, skipping and logging rows that cannot be decoded. See
/// [`DecodedRows::lenient`].
fn decode_completed_transactions(
    rows: Vec<CompletedTransactionSql>,
    cipher: &XChaCha20Poly1305,
    conn: &mut SqliteConnection,
) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
    decode_completed_rows(rows, cipher, conn).lenient()
}

/// Decodes a batch of completed transaction rows for a lookup, where finding nothing must not hide rows that did not
/// decode. See [`DecodedRows::strict`].
fn decode_completed_transactions_strict(
    rows: Vec<CompletedTransactionSql>,
    cipher: &XChaCha20Poly1305,
    conn: &mut SqliteConnection,
) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
    decode_completed_rows(rows, cipher, conn).strict()
}

/// Decodes the rows matching a key, where any match that did not decode must be reported. See [`DecodedRows::exact`].
fn decode_completed_transactions_exact(
    rows: Vec<CompletedTransactionSql>,
    cipher: &XChaCha20Poly1305,
    conn: &mut SqliteConnection,
) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
    decode_completed_rows(rows, cipher, conn).exact()
}

fn decode_completed_rows(
    rows: Vec<CompletedTransactionSql>,
    cipher: &XChaCha20Poly1305,
    conn: &mut SqliteConnection,
) -> DecodedRows<CompletedTransaction> {
    decode_rows(
        rows,
        "completed transaction",
        |row| row.tx_id,
        |row| CompletedTransaction::try_from(row, cipher, conn).map_err(TransactionStorageError::from),
    )
}

/// The rows of a list that decoded, how many were skipped, and the first decryption failure, if any.
struct DecodedRows<T> {
    items: Vec<T>,
    skipped: usize,
    decryption_error: Option<TransactionStorageError>,
}

impl<T> DecodedRows<T> {
    /// For lists: rows that did not decode are left out. A row that fails to decrypt points to a systemic fault, such
    /// as a wrong key, rather than one bad row, so the list is an error when that happens and nothing decoded.
    fn lenient(self) -> Result<Vec<T>, TransactionStorageError> {
        if let Some(e) = self.decryption_error &&
            self.items.is_empty()
        {
            return Err(e);
        }
        Ok(self.items)
    }

    /// For lookups: as [`Self::lenient`], but rows read with none decoded is also an error, so that a caller does not
    /// take undecodable rows for "nothing found".
    fn strict(self) -> Result<Vec<T>, TransactionStorageError> {
        if self.items.is_empty() && self.skipped > 0 && self.decryption_error.is_none() {
            return Err(TransactionStorageError::UndecodableRows { skipped: self.skipped });
        }
        self.lenient()
    }

    /// For keyed lookups, whose caller needs every match: any match that did not decode is an error, even when others
    /// decoded. A decryption failure with nothing decoded is still reported as such.
    fn exact(self) -> Result<Vec<T>, TransactionStorageError> {
        if self.skipped > 0 && !(self.items.is_empty() && self.decryption_error.is_some()) {
            return Err(TransactionStorageError::UndecodableRows { skipped: self.skipped });
        }
        self.lenient()
    }
}

/// Decodes a list of rows, skipping and logging the rows that cannot be decoded.
fn decode_rows<R, T>(
    rows: Vec<R>,
    description: &str,
    tx_id_of: impl Fn(&R) -> i64,
    mut decode: impl FnMut(R) -> Result<T, TransactionStorageError>,
) -> DecodedRows<T> {
    let mut items = Vec::with_capacity(rows.len());
    let mut skipped = 0usize;
    let mut decryption_error = None;
    for row in rows {
        let tx_id = tx_id_of(&row);
        match decode(row) {
            Ok(tx) => items.push(tx),
            Err(e) => {
                error!(target: LOG_TARGET, "Skipping undecodable {description} {tx_id}: {e}");
                skipped = skipped.saturating_add(1);
                let is_decryption_failure = matches!(
                    e,
                    TransactionStorageError::AeadError(_) |
                        TransactionStorageError::CompletedConversionError(
                            CompletedTransactionConversionError::AeadError(_)
                        )
                );
                if is_decryption_failure {
                    decryption_error.get_or_insert(e);
                }
            },
        }
    }
    DecodedRows {
        items,
        skipped,
        decryption_error,
    }
}

/// A Sqlite backend for the Transaction Service. The Backend is accessed via a connection pool to the Sqlite file.
#[derive(Clone)]
pub struct TransactionServiceSqliteDatabase {
    database_connection: WalletDbConnection,
    cipher: Arc<XChaCha20Poly1305>,
}

impl TransactionServiceSqliteDatabase {
    pub fn new(database_connection: WalletDbConnection, cipher: XChaCha20Poly1305) -> Self {
        Self {
            database_connection,
            cipher: Arc::new(cipher),
        }
    }

    fn insert(&self, kvp: DbKeyValuePair, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        match kvp {
            DbKeyValuePair::PendingOutboundTransaction(k, v) => {
                if OutboundTransactionSql::find_by_cancelled(k, false, conn).is_ok() {
                    return Err(TransactionStorageError::DuplicateOutput);
                }
                let o = OutboundTransactionSql::try_from(*v, &self.cipher)?;
                o.commit(conn)?;
            },
            DbKeyValuePair::PendingInboundTransaction(k, v) => {
                if InboundTransactionSql::find_by_cancelled(k, false, conn).is_ok() {
                    return Err(TransactionStorageError::DuplicateOutput);
                }
                let i = InboundTransactionSql::try_from(*v, &self.cipher)?;

                i.commit(conn)?;
            },
            DbKeyValuePair::CompletedTransaction(k, v) => {
                if CompletedTransactionSql::find_by_cancelled(k, false, conn).is_ok() {
                    return Err(TransactionStorageError::DuplicateOutput);
                }
                let c = CompletedTransactionSql::try_from(*v, &self.cipher)?;

                c.commit(conn)?;
            },
        }
        Ok(())
    }

    fn remove(&self, key: DbKey, conn: &mut SqliteConnection) -> Result<Option<DbValue>, TransactionStorageError> {
        match key {
            DbKey::PendingOutboundTransaction(k) => {
                conn.transaction::<_, _, _>(|conn| match OutboundTransactionSql::find_by_cancelled(k, false, conn) {
                    Ok(v) => {
                        v.delete(conn)?;
                        Ok(Some(DbValue::PendingOutboundTransaction(Box::new(
                            OutboundTransaction::try_from(v, &self.cipher)?,
                        ))))
                    },
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => Err(
                        TransactionStorageError::ValueNotFound(DbKey::PendingOutboundTransaction(k)),
                    ),
                    Err(e) => Err(e),
                })
            },
            DbKey::PendingInboundTransaction(k) => {
                conn.transaction::<_, _, _>(|conn| match InboundTransactionSql::find_by_cancelled(k, false, conn) {
                    Ok(v) => {
                        v.delete(conn)?;
                        Ok(Some(DbValue::PendingInboundTransaction(Box::new(
                            InboundTransaction::try_from(v, &self.cipher)?,
                        ))))
                    },
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => Err(
                        TransactionStorageError::ValueNotFound(DbKey::PendingOutboundTransaction(k)),
                    ),
                    Err(e) => Err(e),
                })
            },
            DbKey::CompletedTransaction(k) => {
                conn.transaction::<_, _, _>(
                    |conn| match CompletedTransactionSql::find_by_cancelled(k, false, conn) {
                        Ok(v) => {
                            v.delete(conn)?;
                            Ok(Some(DbValue::CompletedTransaction(Box::new(
                                CompletedTransaction::try_from(v, &self.cipher, conn)?,
                            ))))
                        },
                        Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                            Err(TransactionStorageError::ValueNotFound(DbKey::CompletedTransaction(k)))
                        },
                        Err(e) => Err(e),
                    },
                )
            },
            DbKey::PendingOutboundTransactions => Err(TransactionStorageError::OperationNotSupported),
            DbKey::PendingInboundTransactions => Err(TransactionStorageError::OperationNotSupported),
            DbKey::CompletedTransactions(_) => Err(TransactionStorageError::OperationNotSupported),
            DbKey::CancelledPendingOutboundTransactions => Err(TransactionStorageError::OperationNotSupported),
            DbKey::CancelledPendingInboundTransactions => Err(TransactionStorageError::OperationNotSupported),
            DbKey::CancelledCompletedTransactions(_) => Err(TransactionStorageError::OperationNotSupported),
            DbKey::CancelledPendingOutboundTransaction(k) => {
                conn.transaction::<_, _, _>(|conn| match OutboundTransactionSql::find_by_cancelled(k, true, conn) {
                    Ok(v) => {
                        v.delete(conn)?;
                        Ok(Some(DbValue::PendingOutboundTransaction(Box::new(
                            OutboundTransaction::try_from(v, &self.cipher)?,
                        ))))
                    },
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => Err(
                        TransactionStorageError::ValueNotFound(DbKey::CancelledPendingOutboundTransaction(k)),
                    ),
                    Err(e) => Err(e),
                })
            },
            DbKey::CancelledPendingInboundTransaction(k) => {
                conn.transaction::<_, _, _>(|conn| match InboundTransactionSql::find_by_cancelled(k, true, conn) {
                    Ok(v) => {
                        v.delete(conn)?;
                        Ok(Some(DbValue::PendingInboundTransaction(Box::new(
                            InboundTransaction::try_from(v, &self.cipher)?,
                        ))))
                    },
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => Err(
                        TransactionStorageError::ValueNotFound(DbKey::CancelledPendingInboundTransaction(k)),
                    ),
                    Err(e) => Err(e),
                })
            },
            DbKey::AnyTransaction(_) => Err(TransactionStorageError::OperationNotSupported),
        }
    }
}

impl TransactionBackend for TransactionServiceSqliteDatabase {
    #[allow(clippy::too_many_lines)]
    fn fetch(&self, key: &DbKey) -> Result<Option<DbValue>, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let result = match key {
            DbKey::PendingOutboundTransaction(t) => {
                match OutboundTransactionSql::find_by_cancelled(*t, false, &mut conn) {
                    Ok(o) => Some(DbValue::PendingOutboundTransaction(Box::new(
                        OutboundTransaction::try_from(o, &self.cipher)?,
                    ))),
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => None,
                    Err(e) => return Err(e),
                }
            },
            DbKey::PendingInboundTransaction(t) => match InboundTransactionSql::find_by_cancelled(*t, false, &mut conn)
            {
                Ok(i) => Some(DbValue::PendingInboundTransaction(Box::new(
                    InboundTransaction::try_from(i, &self.cipher)?,
                ))),
                Err(TransactionStorageError::DieselError(DieselError::NotFound)) => None,
                Err(e) => return Err(e),
            },
            DbKey::CompletedTransaction(t) => match CompletedTransactionSql::find(*t, &mut conn) {
                Ok(c) => Some(DbValue::CompletedTransaction(Box::new(CompletedTransaction::try_from(
                    c,
                    &self.cipher,
                    &mut conn,
                )?))),
                Err(TransactionStorageError::DieselError(DieselError::NotFound)) => None,
                Err(e) => return Err(e),
            },
            DbKey::AnyTransaction(t) => {
                match OutboundTransactionSql::find(*t, &mut conn) {
                    Ok(o) => {
                        return Ok(Some(DbValue::WalletTransaction(Box::new(
                            WalletTransaction::PendingOutbound(OutboundTransaction::try_from(o, &self.cipher)?),
                        ))));
                    },
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => (),
                    Err(e) => return Err(e),
                };
                match InboundTransactionSql::find(*t, &mut conn) {
                    Ok(i) => {
                        return Ok(Some(DbValue::WalletTransaction(Box::new(
                            WalletTransaction::PendingInbound(InboundTransaction::try_from(i, &self.cipher)?),
                        ))));
                    },
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => (),
                    Err(e) => return Err(e),
                };
                match CompletedTransactionSql::find(*t, &mut conn) {
                    Ok(c) => {
                        return Ok(Some(DbValue::WalletTransaction(Box::new(
                            WalletTransaction::Completed(CompletedTransaction::try_from(c, &self.cipher, &mut conn)?),
                        ))));
                    },
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => (),
                    Err(e) => return Err(e),
                };

                None
            },
            DbKey::PendingOutboundTransactions => {
                let rows = OutboundTransactionSql::index_by_cancelled(&mut conn, false)?;
                let result = decode_rows(
                    rows,
                    "pending outbound transaction",
                    |row| row.tx_id,
                    |row| OutboundTransaction::try_from(row, &self.cipher),
                )
                .lenient()?;

                Some(DbValue::PendingOutboundTransactions(result))
            },
            DbKey::PendingInboundTransactions => {
                let rows = InboundTransactionSql::index_by_cancelled(&mut conn, false)?;
                let result = decode_rows(
                    rows,
                    "pending inbound transaction",
                    |row| row.tx_id,
                    |row| InboundTransaction::try_from(row, &self.cipher),
                )
                .lenient()?;

                Some(DbValue::PendingInboundTransactions(result))
            },
            DbKey::CompletedTransactions(max_limit) => {
                let rows = CompletedTransactionSql::index_by_cancelled(&mut conn, false, *max_limit)?;
                let result = decode_completed_transactions(rows, &self.cipher, &mut conn)?;

                Some(DbValue::CompletedTransactions(result))
            },
            DbKey::CancelledPendingOutboundTransactions => {
                let rows = OutboundTransactionSql::index_by_cancelled(&mut conn, true)?;
                let result = decode_rows(
                    rows,
                    "cancelled pending outbound transaction",
                    |row| row.tx_id,
                    |row| OutboundTransaction::try_from(row, &self.cipher),
                )
                .lenient()?;

                Some(DbValue::PendingOutboundTransactions(result))
            },
            DbKey::CancelledPendingInboundTransactions => {
                let rows = InboundTransactionSql::index_by_cancelled(&mut conn, true)?;
                let result = decode_rows(
                    rows,
                    "cancelled pending inbound transaction",
                    |row| row.tx_id,
                    |row| InboundTransaction::try_from(row, &self.cipher),
                )
                .lenient()?;

                Some(DbValue::PendingInboundTransactions(result))
            },
            DbKey::CancelledCompletedTransactions(max_limit) => {
                let rows = CompletedTransactionSql::index_by_cancelled(&mut conn, true, *max_limit)?;
                let result = decode_completed_transactions(rows, &self.cipher, &mut conn)?;

                Some(DbValue::CompletedTransactions(result))
            },
            DbKey::CancelledPendingOutboundTransaction(t) => {
                match OutboundTransactionSql::find_by_cancelled(*t, true, &mut conn) {
                    Ok(o) => Some(DbValue::PendingOutboundTransaction(Box::new(
                        OutboundTransaction::try_from(o, &self.cipher)?,
                    ))),
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => None,
                    Err(e) => return Err(e),
                }
            },
            DbKey::CancelledPendingInboundTransaction(t) => {
                match InboundTransactionSql::find_by_cancelled(*t, true, &mut conn) {
                    Ok(i) => Some(DbValue::PendingInboundTransaction(Box::new(
                        InboundTransaction::try_from(i, &self.cipher)?,
                    ))),
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => None,
                    Err(e) => return Err(e),
                }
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

    fn contains(&self, key: &DbKey) -> Result<bool, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let result = match key {
            DbKey::PendingOutboundTransaction(k) => {
                OutboundTransactionSql::find_by_cancelled(*k, false, &mut conn).is_ok()
            },
            DbKey::PendingInboundTransaction(k) => {
                InboundTransactionSql::find_by_cancelled(*k, false, &mut conn).is_ok()
            },
            DbKey::CompletedTransaction(k) => CompletedTransactionSql::find(*k, &mut conn).is_ok(),
            DbKey::PendingOutboundTransactions => false,
            DbKey::PendingInboundTransactions => false,
            DbKey::CompletedTransactions(_) => false,
            DbKey::CancelledPendingOutboundTransactions => false,
            DbKey::CancelledPendingInboundTransactions => false,
            DbKey::CancelledCompletedTransactions(_) => false,
            DbKey::CancelledPendingOutboundTransaction(k) => {
                OutboundTransactionSql::find_by_cancelled(*k, true, &mut conn).is_ok()
            },
            DbKey::CancelledPendingInboundTransaction(k) => {
                InboundTransactionSql::find_by_cancelled(*k, true, &mut conn).is_ok()
            },
            DbKey::AnyTransaction(k) => {
                CompletedTransactionSql::find(*k, &mut conn).is_ok() ||
                    InboundTransactionSql::find(*k, &mut conn).is_ok() ||
                    OutboundTransactionSql::find(*k, &mut conn).is_ok()
            },
        };
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - contains '{}': lock {} + db_op {} = {} ms",
                key,
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(result)
    }

    fn write(&self, op: WriteOperation) -> Result<Option<DbValue>, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let key_text;

        let result = match op {
            WriteOperation::Insert(kvp) => {
                key_text = "Insert";
                self.insert(kvp, &mut conn).map(|_| None)
            },
            WriteOperation::Remove(key) => {
                key_text = "Remove";
                self.remove(key, &mut conn)
            },
        };
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - write '{}': lock {} + db_op {} = {} ms",
                key_text,
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        result
    }

    fn pending_outbound_transaction_exists(&self, tx_id: TxId) -> Result<bool, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        Ok(OutboundTransactionSql::find_by_cancelled(tx_id, false, &mut conn).is_ok())
    }

    fn transaction_exists(&self, tx_id: TxId) -> Result<bool, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let result = OutboundTransactionSql::find_by_cancelled(tx_id, false, &mut conn).is_ok() ||
            InboundTransactionSql::find_by_cancelled(tx_id, false, &mut conn).is_ok() ||
            CompletedTransactionSql::find_by_cancelled(tx_id, false, &mut conn).is_ok();
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - transaction_exists: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(result)
    }

    fn update_completed_transaction(
        &self,
        tx_id: TxId,
        transaction: CompletedTransaction,
    ) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let tx = CompletedTransactionSql::find_by_cancelled(tx_id, false, &mut conn)?;

        tx.delete(&mut conn)?;
        let completed_tx = CompletedTransactionSql::try_from(transaction, &self.cipher)?;
        completed_tx.commit(&mut conn)?;
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - update_completed_transaction: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn get_last_scanned_height(&self) -> Result<Option<u64>, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let result = scanned_blocks::table
            .select(scanned_blocks::height)
            .order(scanned_blocks::height.desc())
            .first::<i64>(&mut conn)
            .optional()?
            .map(|h| h as u64);
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - get_last_scanned_height: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(result)
    }

    fn get_pending_transaction_counterparty_address_by_tx_id(
        &self,
        tx_id: TxId,
    ) -> Result<TariAddress, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        if let Ok(outbound_tx_sql) = OutboundTransactionSql::find_by_cancelled(tx_id, false, &mut conn) {
            let outbound_tx = OutboundTransaction::try_from(outbound_tx_sql, &self.cipher)?;
            if start.elapsed().as_millis() > 0 {
                trace!(
                    target: LOG_TARGET,
                    "sqlite profile - get_pending_transaction_counterparty_pub_key_by_tx_id: lock {} + db_op {} = {} \
                     ms",
                    acquire_lock.as_millis(),
                    start.elapsed().saturating_sub(acquire_lock).as_millis(),
                    start.elapsed().as_millis()
                );
            }
            return Ok(outbound_tx.destination_address);
        }
        if let Ok(inbound_tx_sql) = InboundTransactionSql::find_by_cancelled(tx_id, false, &mut conn) {
            let inbound_tx = InboundTransaction::try_from(inbound_tx_sql, &self.cipher)?;
            if start.elapsed().as_millis() > 0 {
                trace!(
                    target: LOG_TARGET,
                    "sqlite profile - get_pending_transaction_counterparty_pub_key_by_tx_id: lock {} + db_op {} = {} \
                     ms",
                    acquire_lock.as_millis(),
                    start.elapsed().saturating_sub(acquire_lock).as_millis(),
                    start.elapsed().as_millis()
                );
            }
            return Ok(inbound_tx.source_address);
        }

        Err(TransactionStorageError::ValuesNotFound)
    }

    fn fetch_any_cancelled_transaction(
        &self,
        tx_id: TxId,
    ) -> Result<Option<WalletTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        match OutboundTransactionSql::find_by_cancelled(tx_id, true, &mut conn) {
            Ok(o) => {
                return Ok(Some(WalletTransaction::PendingOutbound(OutboundTransaction::try_from(
                    o,
                    &self.cipher,
                )?)));
            },
            Err(TransactionStorageError::DieselError(DieselError::NotFound)) => (),
            Err(e) => return Err(e),
        };
        match InboundTransactionSql::find_by_cancelled(tx_id, true, &mut conn) {
            Ok(i) => {
                return Ok(Some(WalletTransaction::PendingInbound(InboundTransaction::try_from(
                    i,
                    &self.cipher,
                )?)));
            },
            Err(TransactionStorageError::DieselError(DieselError::NotFound)) => (),
            Err(e) => return Err(e),
        };
        match CompletedTransactionSql::find_by_cancelled(tx_id, true, &mut conn) {
            Ok(c) => {
                return Ok(Some(WalletTransaction::Completed(CompletedTransaction::try_from(
                    c,
                    &self.cipher,
                    &mut conn,
                )?)));
            },
            Err(TransactionStorageError::DieselError(DieselError::NotFound)) => (),
            Err(e) => return Err(e),
        };
        Ok(None)
    }

    fn complete_outbound_transaction(
        &self,
        tx_id: TxId,
        completed_transaction: CompletedTransaction,
    ) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        if CompletedTransactionSql::find_by_cancelled(tx_id, false, &mut conn).is_ok() {
            return Err(TransactionStorageError::TransactionAlreadyExists);
        }

        let completed_tx_sql = CompletedTransactionSql::try_from(completed_transaction, &self.cipher)?;

        conn.transaction::<_, _, _>(|conn| {
            match OutboundTransactionSql::complete_outbound_transaction(tx_id, conn) {
                Ok(_) => completed_tx_sql.commit(conn)?,
                Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                    return Err(TransactionStorageError::ValueNotFound(
                        DbKey::PendingOutboundTransaction(tx_id),
                    ));
                },
                Err(e) => return Err(e),
            }

            Ok(())
        })?;
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - complete_outbound_transaction: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn complete_inbound_transaction(
        &self,
        tx_id: TxId,
        completed_transaction: CompletedTransaction,
    ) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        if CompletedTransactionSql::find_by_cancelled(tx_id, false, &mut conn).is_ok() {
            return Err(TransactionStorageError::TransactionAlreadyExists);
        }

        let completed_tx_sql = CompletedTransactionSql::try_from(completed_transaction, &self.cipher)?;

        conn.transaction::<_, _, _>(|conn| {
            match InboundTransactionSql::complete_inbound_transaction(tx_id, conn) {
                Ok(_) => completed_tx_sql.commit(conn)?,
                Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                    return Err(TransactionStorageError::ValueNotFound(
                        DbKey::PendingInboundTransaction(tx_id),
                    ));
                },
                Err(e) => return Err(e),
            };

            Ok(())
        })?;
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - complete_inbound_transaction: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn broadcast_completed_transaction(&self, tx_id: TxId) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        conn.transaction::<_, _, _>(|conn| {
            match CompletedTransactionSql::find_by_cancelled(tx_id, false, conn) {
                Ok(v) => {
                    // Note: This status test that does not error if the status do not match makes it inefficient
                    //       to combine the 'find' and 'update' queries.
                    if LegacyTransactionStatus::try_from(v.status)? == LegacyTransactionStatus::Completed {
                        v.update(
                            UpdateCompletedTransactionSql {
                                status: Some(LegacyTransactionStatus::Broadcast as i32),
                                ..Default::default()
                            },
                            conn,
                        )?;
                    }
                },
                Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                    return Err(TransactionStorageError::ValueNotFound(DbKey::CompletedTransaction(
                        tx_id,
                    )));
                },
                Err(e) => return Err(e),
            }

            Ok(())
        })?;

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - broadcast_completed_transaction: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn reject_completed_transaction(
        &self,
        tx_id: TxId,
        reason: TxCancellationReason,
        details: Option<String>,
    ) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        match CompletedTransactionSql::reject_completed_transaction(tx_id, reason, details, &mut conn) {
            Ok(_) => {},
            Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                return Err(TransactionStorageError::ValueNotFound(DbKey::CompletedTransaction(
                    tx_id,
                )));
            },
            Err(e) => return Err(e),
        }
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - reject_completed_transaction: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn set_pending_transaction_cancellation_status(
        &self,
        tx_id: TxId,
        cancelled: bool,
    ) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        match InboundTransactionSql::find_and_set_cancelled(tx_id, cancelled, &mut conn) {
            Ok(_) => {},
            Err(_) => {
                match OutboundTransactionSql::find_and_set_cancelled(tx_id, cancelled, &mut conn) {
                    Ok(_) => {},
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                        return Err(TransactionStorageError::ValuesNotFound);
                    },
                    Err(e) => return Err(e),
                };
            },
        }

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - set_pending_transaction_cancellation_status: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn set_completed_transaction_cancellation_status(
        &self,
        tx_id: TxId,
        cancelled: bool,
    ) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        match CompletedTransactionSql::find_and_set_cancelled(tx_id, cancelled, &mut conn) {
            Ok(_) => {},
            Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                return Err(TransactionStorageError::ValuesNotFound);
            },
            Err(e) => return Err(e),
        }

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - set_completed_transaction_cancellation_status: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn mark_direct_send_success(&self, tx_id: TxId) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        match InboundTransactionSql::mark_direct_send_success(tx_id, &mut conn) {
            Ok(_) => {},
            Err(_) => {
                match OutboundTransactionSql::mark_direct_send_success(tx_id, &mut conn) {
                    Ok(_) => {},
                    Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                        return Err(TransactionStorageError::ValuesNotFound);
                    },
                    Err(e) => return Err(e),
                };
            },
        };

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - mark_direct_send_success: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn increment_send_count(&self, tx_id: TxId) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        if CompletedTransactionSql::increment_send_count(tx_id, &mut conn).is_err() &&
            OutboundTransactionSql::increment_send_count(tx_id, &mut conn).is_err() &&
            InboundTransactionSql::increment_send_count(tx_id, &mut conn).is_err()
        {
            return Err(TransactionStorageError::ValuesNotFound);
        }

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - increment_send_count: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(())
    }

    fn update_mined_height(
        &self,
        tx_id: TxId,
        mined_height: u64,
        mined_in_block: BlockHash,
        mined_timestamp: u64,
        must_be_confirmed: bool,
        status: LegacyTransactionStatus,
        tip_height: u64,
    ) -> Result<(), TransactionStorageError> {
        retry_db("update_mined_height", || {
            let start = Instant::now();
            let mut conn = self.database_connection.get_pooled_connection()?;
            let acquire_lock = start.elapsed();
            let status = if must_be_confirmed {
                // Check if the transaction has a lock_height that hasn't been reached yet
                let lock_height = completed_transactions::table
                    .filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64))
                    .select(completed_transactions::lock_height)
                    .first::<Option<i64>>(&mut conn)
                    .optional()?
                    .flatten()
                    .unwrap_or(0) as u64;
                if lock_height > 0 && tip_height < lock_height {
                    status.mined_confirm_locked()
                } else {
                    status.mined_confirm()
                }
            } else {
                status.mined_unconfirm()
            };

            match CompletedTransactionSql::update_mined_height(
                tx_id,
                status,
                mined_height,
                mined_in_block,
                mined_timestamp,
                &mut conn,
            ) {
                Ok(_) => {},
                Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                    return Err(TransactionStorageError::ValueNotFound(DbKey::CompletedTransaction(
                        tx_id,
                    )));
                },
                Err(e) => return Err(e),
            }

            if start.elapsed().as_millis() > 0 {
                trace!(
                    target: LOG_TARGET,
                    "sqlite profile - update_mined_height: lock {} + db_op {} = {} ms",
                    acquire_lock.as_millis(),
                    start.elapsed().saturating_sub(acquire_lock).as_millis(),
                    start.elapsed().as_millis()
                );
            }
            Ok::<_, TransactionStorageError>(())
        }) // retry_db
    }

    fn fetch_last_mined_transaction(&self) -> Result<Option<CompletedTransaction>, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let rows = completed_transactions::table
            // Note: Check 'mined_in_block' as well as 'mined_height' is populated for faux transactions before it is
            // confirmed
            .filter(completed_transactions::mined_in_block.is_not_null())
            .filter(completed_transactions::mined_height.is_not_null())
            .filter(completed_transactions::mined_height.gt(0))
            // A sticky cancellation is never un-mined or revalidated, so it must not anchor the reorg check
            .filter(
                completed_transactions::cancelled
                    .is_null()
                    .or(completed_transactions::cancelled.ne_all(STICKY_CANCELLATIONS)),
            )
            .order_by(completed_transactions::mined_height.desc())
            .limit(10)
            .load::<CompletedTransactionSql>(&mut conn)?;
        // Fall through to the next mined transaction if the newest rows cannot be decoded
        let mut result = None;
        let mut first_error = None;
        for row in rows {
            let tx_id = row.tx_id;
            match CompletedTransaction::try_from(row, &self.cipher, &mut conn) {
                Ok(tx) => {
                    result = Some(tx);
                    break;
                },
                Err(e) => {
                    error!(target: LOG_TARGET, "Skipping undecodable completed transaction {tx_id}: {e}");
                    first_error.get_or_insert(e);
                },
            }
        }
        if let Some(e) = first_error &&
            result.is_none()
        {
            return Err(e.into());
        }
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch_last_mined_transaction: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(result)
    }

    /// This method returns completed but unconfirmed transactions that were not imported
    fn fetch_unconfirmed_transactions_info(&self) -> Result<Vec<UnconfirmedTransactionInfo>, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let info = UnconfirmedTransactionInfoSql::fetch_unconfirmed_transactions_info(&mut conn)?;
        let mut tx_info: Vec<UnconfirmedTransactionInfo> = Vec::with_capacity(info.len());
        let mut first_error = None;
        for item in info {
            let tx_id = item.tx_id;
            match item
                .decrypt(&self.cipher)
                .and_then(UnconfirmedTransactionInfo::try_from)
            {
                Ok(i) => tx_info.push(i),
                Err(e) => {
                    error!(target: LOG_TARGET, "Skipping undecodable unconfirmed transaction {tx_id}: {e}");
                    first_error.get_or_insert(e);
                },
            }
        }
        // If every row fails the failure is systemic (for example a wrong key), so it is still an error
        if let Some(e) = first_error &&
            tx_info.is_empty()
        {
            return Err(e);
        }
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - fetch_unconfirmed_transactions_info: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(tx_info)
    }

    fn get_transactions_to_be_broadcast(&self) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let txs = completed_transactions::table
            .filter(
                completed_transactions::status
                    .eq(LegacyTransactionStatus::Completed as i32)
                    .or(completed_transactions::status.eq(LegacyTransactionStatus::Broadcast as i32)),
            )
            .filter(completed_transactions::cancelled.is_null())
            .order_by(completed_transactions::tx_id)
            .load::<CompletedTransactionSql>(&mut conn)?;

        let result = decode_completed_transactions(txs, &self.cipher, &mut conn)?;
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - get_transactions_to_be_broadcast: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }

        Ok(result)
    }

    // Exclude coinbases as they are validated from the OMS service, and we use these fields to know which tx to
    // extract, thus we should not wipe it out. Coinbases can also not be mined in a different height so the data will
    // never be wrong.
    fn mark_all_non_coinbases_transactions_as_unvalidated(&self) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let coinbase_statuses: Vec<i32> = LegacyTransactionStatus::ALL
            .iter()
            .filter(|s| s.is_coinbase())
            .map(|s| *s as i32)
            .collect();
        let result = diesel::update(completed_transactions::table)
            .filter(completed_transactions::status.ne_all(coinbase_statuses))
            .filter(
                completed_transactions::cancelled
                    .is_null()
                    .or(completed_transactions::cancelled.ne_all(STICKY_CANCELLATIONS)),
            )
            .set((
                completed_transactions::cancelled.eq::<Option<i32>>(None),
                completed_transactions::mined_height.eq::<Option<i64>>(None),
                completed_transactions::mined_in_block.eq::<Option<Vec<u8>>>(None),
            ))
            .execute(&mut conn)?;
        trace!(target: LOG_TARGET, "rows updated: {result:?}");
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - set_transactions_to_be_revalidated: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    // We look at all rejected transactions and set them to be revalidated, we dont reset the coinbase transactions's
    // mined_height as this can never change.
    fn mark_all_rejected_transactions_as_unvalidated(&self) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let result = diesel::update(completed_transactions::table)
            .filter(completed_transactions::status.eq(LegacyTransactionStatus::Rejected as i32))
            .filter(
                completed_transactions::cancelled
                    .is_null()
                    .or(completed_transactions::cancelled.ne_all(STICKY_CANCELLATIONS)),
            )
            .set((
                completed_transactions::cancelled.eq::<Option<i32>>(None),
                completed_transactions::mined_height.eq::<Option<i64>>(None),
                completed_transactions::mined_in_block.eq::<Option<Vec<u8>>>(None),
            ))
            .execute(&mut conn)?;
        trace!(target: LOG_TARGET, "rows updated: {result:?}");
        // we want to double check unmined coinbases again, so lets set those
        let result = diesel::update(completed_transactions::table)
            .filter(completed_transactions::status.eq(LegacyTransactionStatus::CoinbaseNotInBlockChain as i32))
            .filter(
                completed_transactions::cancelled
                    .is_null()
                    .or(completed_transactions::cancelled.ne_all(STICKY_CANCELLATIONS)),
            )
            .set((
                completed_transactions::cancelled.eq::<Option<i32>>(None),
                completed_transactions::mined_in_block.eq::<Option<Vec<u8>>>(None),
                completed_transactions::status.eq(LegacyTransactionStatus::CoinbaseUnconfirmed as i32),
            ))
            .execute(&mut conn)?;
        trace!(target: LOG_TARGET, "rows updated: {result:?}");
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - set_transactions_to_be_revalidated: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn set_transaction_as_unmined(&self, tx_id: TxId) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        match CompletedTransactionSql::set_as_unmined(tx_id, &mut conn) {
            Ok(_) => {},
            Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {
                return Err(TransactionStorageError::ValueNotFound(DbKey::CompletedTransaction(
                    tx_id,
                )));
            },
            Err(e) => return Err(e),
        }
        match PayrefSql::delete_by_tx_id(tx_id, &mut conn) {
            Ok(_) => {},
            Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {},
            Err(e) => return Err(e),
        }
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - set_transaction_as_unmined: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn get_pending_inbound_transaction_sender_info(
        &self,
    ) -> Result<Vec<InboundTransactionSenderInfo>, TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();
        let mut sender_info: Vec<InboundTransactionSenderInfo> = vec![];
        let info = InboundTransactionSenderInfoSql::get_pending_inbound_transaction_sender_info(&mut conn)?;
        for item in info {
            sender_info.push(InboundTransactionSenderInfo::try_from(item)?);
        }
        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - get_pending_inbound_transaction_sender_info: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(sender_info)
    }

    fn fetch_imported_transactions(&self) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        let rows = CompletedTransactionSql::index_by_status_and_cancelled(
            LegacyTransactionStatus::Imported,
            false,
            &mut conn,
        )?;
        decode_completed_transactions(rows, &self.cipher, &mut conn)
    }

    fn fetch_unconfirmed_detected_transactions(&self) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        // Decode all categories together so a bad row in one category does not abort the others
        let mut rows = Vec::new();
        for status in [
            LegacyTransactionStatus::OneSidedUnconfirmed,
            LegacyTransactionStatus::OneSidedConfirmedLocked,
            LegacyTransactionStatus::CoinbaseUnconfirmed,
            LegacyTransactionStatus::CoinbaseConfirmedLocked,
        ] {
            rows.extend(CompletedTransactionSql::index_by_status_and_cancelled(
                status, false, &mut conn,
            )?);
        }
        rows.extend(CompletedTransactionSql::fetch_transactions_with_not_mined_height(
            false, &mut conn,
        )?);

        let mut results = HashMap::new();
        for tx in decode_completed_transactions(rows, &self.cipher, &mut conn)? {
            results.insert(tx.tx_id, tx);
        }

        Ok(results.into_values().collect())
    }

    fn find_completed_transactions_filter_addresses(
        &self,
        source_address: Option<TariAddress>,
        destination_address: Option<TariAddress>,
    ) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        let mut query = completed_transactions::table.into_boxed();
        if let Some(source_address) = source_address {
            query = query.filter(completed_transactions::source_address.eq(source_address.to_vec()));
        }
        if let Some(destination_address) = destination_address {
            query = query.filter(completed_transactions::destination_address.eq(destination_address.to_vec()));
        }

        let rows = query.load::<CompletedTransactionSql>(&mut conn)?;
        decode_completed_transactions_exact(rows, &self.cipher, &mut conn)
    }

    fn find_completed_transactions_filter_payment_id_block_hash(
        &self,
        payment_id: Option<Vec<u8>>,
        block_hash: Option<FixedHash>,
        block_height: Option<u64>,
        max_limit: u64,
    ) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let limit = if max_limit == 0 { i64::MAX } else { max_limit as i64 };
        let mut conn = self.database_connection.get_pooled_connection()?;

        let mut query = completed_transactions::table.into_boxed();
        if let Some(id) = payment_id {
            query = query.filter(completed_transactions::user_payment_id.eq(id));
        }
        if let Some(hash) = block_hash {
            query = query.filter(completed_transactions::mined_in_block.eq(hash.to_vec()));
        }
        if let Some(height) = block_height {
            query = query.filter(completed_transactions::mined_height.eq(height as i64));
        }

        let rows = query.limit(limit).load::<CompletedTransactionSql>(&mut conn)?;
        decode_completed_transactions_exact(rows, &self.cipher, &mut conn)
    }

    fn fetch_unmined_coinbase_transactions_from_height(
        &self,
        height: u64,
    ) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        let rows = CompletedTransactionSql::index_by_status_and_cancelled_from_block_height(
            LegacyTransactionStatus::CoinbaseNotInBlockChain,
            false,
            height as i64,
            &mut conn,
        )?;
        decode_completed_transactions(rows, &self.cipher, &mut conn)
    }

    fn get_transaction_with_payref(
        &self,
        payref: &FixedHash,
    ) -> Result<Option<CompletedTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        let payref = PayrefSql::find_by_payref(&payref.to_vec(), &mut conn)?;
        if payref.is_none() {
            return Ok(None);
        }
        let tx_id = (payref.expect("Already checked").tx_id as u64).into();
        let tx = match CompletedTransactionSql::find(tx_id, &mut conn) {
            // As a keyed lookup: an undecodable row is UndecodableRows, a decryption failure stays as such
            Ok(c) => decode_completed_transactions_exact(vec![c], &self.cipher, &mut conn)?.pop(),
            Err(TransactionStorageError::DieselError(DieselError::NotFound)) => None,
            Err(e) => return Err(e),
        };
        Ok(tx)
    }

    fn get_transaction_with_historical_payref(
        &self,
        payref: &FixedHash,
    ) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        let history_entries = PayrefHistorySql::find_by_payref(&payref.to_vec(), &mut conn)?;
        // Deduplicate by tx_id to avoid returning the same transaction multiple times
        let mut seen_tx_ids = std::collections::HashSet::new();
        let mut rows = Vec::new();
        for entry in history_entries {
            if !seen_tx_ids.insert(entry.tx_id) {
                continue;
            }
            let tx_id = (entry.tx_id as u64).into();
            match CompletedTransactionSql::find(tx_id, &mut conn) {
                Ok(c) => rows.push(c),
                Err(TransactionStorageError::DieselError(DieselError::NotFound)) => {},
                Err(e) => return Err(e),
            }
        }
        decode_completed_transactions_exact(rows, &self.cipher, &mut conn)
    }

    fn get_payref_history_by_tx_id(
        &self,
        tx_id: TxId,
    ) -> Result<Vec<(FixedHash, PaymentReference)>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;
        let history = PayrefHistorySql::find_by_tx_id(tx_id, &mut conn)?;
        history
            .into_iter()
            .map(|h| {
                let output_hash = FixedHash::try_from(h.output_hash).map_err(|e| {
                    TransactionStorageError::UnexpectedResult(format!("Invalid output_hash in payref_history: {e}"))
                })?;
                let payref = PaymentReference::try_from(h.payref).map_err(|e| {
                    TransactionStorageError::UnexpectedResult(format!("Invalid payref in payref_history: {e}"))
                })?;
                Ok((output_hash, payref))
            })
            .collect()
    }

    fn find_completed_transactions_paginated(
        &self,
        offset: u64,
        limit: u64,
        status_filter: Option<u64>,
    ) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        use diesel::prelude::*;

        let mut query = completed_transactions::table.into_boxed();

        // Apply status filter if provided
        if let Some(status_bitflag) = status_filter &&
            status_bitflag != 0
        {
            // Build a vector of status values to filter by
            let mut status_values: Vec<i32> = Vec::new();

            for i in 0..32 {
                let status_bit = 1u64 << i;
                if (status_bitflag & status_bit) != 0 {
                    status_values.push(i);
                }
            }

            if !status_values.is_empty() {
                query = query.filter(completed_transactions::status.eq_any(status_values));
            }
        }

        // A page may come back short when rows are skipped; offsets stay row based
        let rows = query
            .order(completed_transactions::timestamp.desc())
            .offset(offset as i64)
            .limit(limit as i64)
            .load::<CompletedTransactionSql>(&mut conn)?;
        decode_completed_transactions_strict(rows, &self.cipher, &mut conn)
    }

    fn fetch_confirmed_detected_transactions_from_height(
        &self,
        height: u64,
    ) -> Result<Vec<CompletedTransaction>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        let mut one_sided = CompletedTransactionSql::index_by_status_and_cancelled_from_block_height(
            LegacyTransactionStatus::OneSidedConfirmed,
            false,
            height as i64,
            &mut conn,
        )?;
        let mut rows = CompletedTransactionSql::index_by_status_and_cancelled_from_block_height(
            LegacyTransactionStatus::CoinbaseConfirmed,
            false,
            height as i64,
            &mut conn,
        )?;
        rows.append(&mut one_sided);
        decode_completed_transactions(rows, &self.cipher, &mut conn)
    }

    fn insert_burn_proof(
        &self,
        output_hash: FixedHash,
        proof: &PartialBurnClaimProof,
        kernel: &TransactionKernel,
        encrypted_data: &EncryptedData,
        value: MicroMinotari,
    ) -> Result<(), TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        let kernel_excess = kernel.excess.as_bytes();
        let kernel_excess_sig = kernel.excess_sig.get_signature().to_vec();

        let proof = NewBurntProofSql::new_encrypted(
            output_hash.as_bytes(),
            proof.commitment.as_bytes(),
            serializers::bincode_encode(&proof)?,
            serializers::bincode_encode(&kernel)?,
            None,
            &self.cipher,
            Some(encrypted_data.as_bytes()),
            Some(value.as_u64() as i64),
            Some(kernel_excess),
            Some(&kernel_excess_sig),
        )?;
        diesel::insert_into(schema::burn_proofs::table)
            .values(proof)
            .execute(&mut conn)?;

        Ok(())
    }

    fn update_burn_proof_set_burn_output_proof(
        &self,
        output_hash: &FixedHash,
        proof: &BurnOutputProof,
    ) -> Result<(), TransactionStorageError> {
        use crate::schema::burn_proofs;

        let mined_in_height = i64::try_from(proof.block_height).map_err(|_| {
            TransactionStorageError::UnexpectedResult(format!(
                "Burn output proof block_height {} exceeds i64::MAX",
                proof.block_height
            ))
        })?;
        let mut conn = self.database_connection.get_pooled_connection()?;
        let num_updated = diesel::update(burn_proofs::table)
            .set((
                burn_proofs::burn_output_proof.eq(Some(serializers::bincode_encode(proof)?)),
                burn_proofs::mined_in_height.eq(Some(mined_in_height)),
                burn_proofs::updated_at.eq(now()),
            ))
            .filter(burn_proofs::output_hash.eq(output_hash.as_bytes()))
            .execute(&mut conn)?;

        if num_updated == 0 {
            warn!(
                target: LOG_TARGET,
                "Attempted to update burn output proof, but no matching hash was found: {}",
                output_hash
            );
            return Err(TransactionStorageError::ValuesNotFound);
        }

        Ok(())
    }

    fn fetch_burn_proof(&self, output_hash: &FixedHash) -> Result<Option<DbBurnProof>, TransactionStorageError> {
        let mut conn = self.database_connection.get_pooled_connection()?;

        let entry = schema::burn_proofs::table
            .filter(schema::burn_proofs::output_hash.eq(output_hash.as_bytes()))
            .order(schema::burn_proofs::created_at.desc())
            .get_result::<BurntProofSql>(&mut conn)
            .optional()?;

        let decrypted = entry
            .map(|e| e.decrypt(&self.cipher))
            .transpose()
            .map_err(TransactionStorageError::AeadError)?;
        let proof = decrypted.map(DbBurnProof::try_from).transpose()?;
        Ok(proof)
    }

    fn fetch_confirmed_burns_without_output_proof(&self) -> Result<Vec<FixedHash>, TransactionStorageError> {
        use std::collections::HashSet;

        use crate::schema::burn_proofs;

        let mut conn = self.database_connection.get_pooled_connection()?;
        let unproved_rows = burn_proofs::table
            .select((
                burn_proofs::output_hash,
                burn_proofs::kernel_excess_sig,
                burn_proofs::kernel,
            ))
            .filter(burn_proofs::burn_output_proof.is_null())
            .load::<(Vec<u8>, Option<Vec<u8>>, Vec<u8>)>(&mut conn)?;
        if unproved_rows.is_empty() {
            return Ok(Vec::new());
        }

        let mut with_sig: Vec<(FixedHash, Vec<u8>)> = Vec::with_capacity(unproved_rows.len());
        for (raw_hash, maybe_sig, raw_kernel) in unproved_rows {
            let Ok(hash) = FixedHash::try_from(raw_hash.as_slice()) else {
                continue;
            };
            let sig = match maybe_sig.filter(|s| !s.is_empty()) {
                Some(sig) => sig,
                None => match bincode_decode::<TransactionKernel>(&raw_kernel) {
                    Ok(kernel) => kernel.excess_sig.get_signature().to_vec(),
                    Err(_) => continue,
                },
            };
            with_sig.push((hash, sig));
        }
        if with_sig.is_empty() {
            return Ok(Vec::new());
        }

        let sigs: Vec<Vec<u8>> = with_sig.iter().map(|(_, s)| s.clone()).collect();
        let confirmed_sigs: HashSet<Vec<u8>> = completed_transactions::table
            .select(completed_transactions::transaction_signature_key)
            .filter(completed_transactions::transaction_signature_key.eq_any(&sigs))
            .filter(completed_transactions::status.eq(LegacyTransactionStatus::MinedConfirmed as i32))
            .filter(completed_transactions::cancelled.is_null())
            .load::<Vec<u8>>(&mut conn)?
            .into_iter()
            .collect();

        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for (hash, sig) in with_sig {
            if confirmed_sigs.contains(&sig) && seen.insert(hash) {
                result.push(hash);
            }
        }

        Ok(result)
    }

    fn process_reorg(&self, reorg_height: u64) -> Result<(), TransactionStorageError> {
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let tx_ids = completed_transactions::table
            .select(completed_transactions::tx_id)
            .filter(completed_transactions::mined_height.ge(reorg_height as i64))
            .load::<i64>(&mut conn)?;
        for tx_id in &tx_ids {
            CompletedTransactionSql::set_as_unmined((*tx_id as u64).into(), &mut conn)?;
        }
        trace!(
            target: LOG_TARGET,
            "process_reorg: Marked {} transactions as unmined due to reorg at height {}",
            tx_ids.len(),
            reorg_height
        );

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - process_reorg: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn check_lock_height_status(&self, tip_height: u64) -> Result<(usize, Vec<(TxId, u64)>), TransactionStorageError> {
        let tip = i64::try_from(tip_height).map_err(|_| {
            TransactionStorageError::UnexpectedResult(format!("Tip height {tip_height} exceeds i64::MAX"))
        })?;
        let start = Instant::now();
        let mut conn = self.database_connection.get_pooled_connection()?;
        let acquire_lock = start.elapsed();

        let (locked, unlocked, unlocked_detected) = conn.transaction::<_, TransactionStorageError, _>(|conn| {
            let mut locked = 0usize;
            let mut unlocked = 0usize;
            let mut unlocked_detected = Vec::new();
            for confirmed in [
                LegacyTransactionStatus::MinedConfirmed,
                LegacyTransactionStatus::OneSidedConfirmed,
                LegacyTransactionStatus::CoinbaseConfirmed,
            ] {
                let confirmed_locked = confirmed.mined_confirm_locked();
                let newly_locked = diesel::update(completed_transactions::table)
                    .filter(completed_transactions::status.eq(confirmed as i32))
                    .filter(completed_transactions::cancelled.is_null())
                    .filter(
                        completed_transactions::lock_height
                            .gt(tip)
                            .or(completed_transactions::lock_height.lt(0)),
                    )
                    .set(completed_transactions::status.eq(confirmed_locked as i32))
                    .execute(conn)?;
                // A NULL lock_height means no lock. Rows whose mined data was cleared for revalidation wait for the
                // validation protocols to set their status.
                let to_unlock = || {
                    completed_transactions::status
                        .eq(confirmed_locked as i32)
                        .and(completed_transactions::cancelled.is_null())
                        .and(completed_transactions::mined_height.is_not_null())
                        .and(
                            completed_transactions::lock_height
                                .is_null()
                                .or(completed_transactions::lock_height
                                    .ge(0)
                                    .and(completed_transactions::lock_height.le(tip))),
                        )
                };
                if confirmed != LegacyTransactionStatus::MinedConfirmed {
                    let rows: Vec<(i64, Option<i64>)> = completed_transactions::table
                        .select((completed_transactions::tx_id, completed_transactions::lock_height))
                        .filter(to_unlock())
                        .load(conn)?;
                    unlocked_detected.extend(
                        rows.into_iter()
                            .map(|(id, lock_height)| (TxId::from(id as u64), lock_height.unwrap_or(0) as u64)),
                    );
                }
                // Filtered like the select rather than by id, as the id list can exceed SQLite's bind limit.
                let newly_unlocked = diesel::update(completed_transactions::table)
                    .filter(to_unlock())
                    .set(completed_transactions::status.eq(confirmed as i32))
                    .execute(conn)?;
                locked = locked.saturating_add(newly_locked);
                unlocked = unlocked.saturating_add(newly_unlocked);
            }
            Ok((locked, unlocked, unlocked_detected))
        })?;

        if locked > 0 {
            info!(
                target: LOG_TARGET,
                "check_lock_height_status: {locked} confirmed transactions locked at tip {tip_height}"
            );
        }
        if unlocked > 0 {
            info!(
                target: LOG_TARGET,
                "check_lock_height_status: {unlocked} locked transactions confirmed at tip {tip_height}"
            );
        }

        if start.elapsed().as_millis() > 0 {
            trace!(
                target: LOG_TARGET,
                "sqlite profile - check_lock_height_status: lock {} + db_op {} = {} ms",
                acquire_lock.as_millis(),
                start.elapsed().saturating_sub(acquire_lock).as_millis(),
                start.elapsed().as_millis()
            );
        }
        Ok((locked.saturating_add(unlocked), unlocked_detected))
    }
}

#[derive(Debug, PartialEq)]
pub struct InboundTransactionSenderInfo {
    pub(crate) tx_id: TxId,
    pub(crate) source_address: TariAddress,
}

impl TryFrom<InboundTransactionSenderInfoSql> for InboundTransactionSenderInfo {
    type Error = TransactionStorageError;

    fn try_from(i: InboundTransactionSenderInfoSql) -> Result<Self, Self::Error> {
        Ok(Self {
            tx_id: TxId::from(i.tx_id as u64),
            source_address: TariAddress::from_bytes_lenient(&i.source_address)
                .map_err(TransactionStorageError::TariAddressError)?,
        })
    }
}

#[derive(Clone, Queryable)]
pub struct InboundTransactionSenderInfoSql {
    pub tx_id: i64,
    pub source_address: Vec<u8>,
}

impl InboundTransactionSenderInfoSql {
    pub fn get_pending_inbound_transaction_sender_info(
        conn: &mut SqliteConnection,
    ) -> Result<Vec<InboundTransactionSenderInfoSql>, TransactionStorageError> {
        let query_result = inbound_transactions::table
            .select((inbound_transactions::tx_id, inbound_transactions::source_address))
            .filter(inbound_transactions::cancelled.eq(i32::from(false)))
            .load::<InboundTransactionSenderInfoSql>(conn)?;
        Ok(query_result)
    }
}

#[derive(Clone, Debug, Queryable, Insertable, PartialEq)]
#[diesel(table_name = inbound_transactions)]
struct InboundTransactionSql {
    tx_id: i64,
    source_address: Vec<u8>,
    amount: i64,
    receiver_protocol: Vec<u8>,
    timestamp: NaiveDateTime,
    cancelled: i32,
    direct_send_success: i32,
    send_count: i32,
    last_send_timestamp: Option<NaiveDateTime>,
    payment_id: Option<Vec<u8>>,
    received_output_hashes: Option<Vec<u8>>,
    user_payment_id: Option<Vec<u8>>,
}

impl InboundTransactionSql {
    pub fn commit(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::insert_into(inbound_transactions::table)
            .values(self.clone())
            .execute(conn)?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn index(conn: &mut SqliteConnection) -> Result<Vec<InboundTransactionSql>, TransactionStorageError> {
        Ok(inbound_transactions::table.load::<InboundTransactionSql>(conn)?)
    }

    pub fn index_by_cancelled(
        conn: &mut SqliteConnection,
        cancelled: bool,
    ) -> Result<Vec<InboundTransactionSql>, TransactionStorageError> {
        Ok(inbound_transactions::table
            .filter(inbound_transactions::cancelled.eq(i32::from(cancelled)))
            .order_by(inbound_transactions::timestamp.desc())
            .load::<InboundTransactionSql>(conn)?)
    }

    pub fn find(tx_id: TxId, conn: &mut SqliteConnection) -> Result<InboundTransactionSql, TransactionStorageError> {
        Ok(inbound_transactions::table
            .filter(inbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
            .first::<InboundTransactionSql>(conn)?)
    }

    pub fn find_by_cancelled(
        tx_id: TxId,
        cancelled: bool,
        conn: &mut SqliteConnection,
    ) -> Result<InboundTransactionSql, TransactionStorageError> {
        Ok(inbound_transactions::table
            .filter(inbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
            .filter(inbound_transactions::cancelled.eq(i32::from(cancelled)))
            .first::<InboundTransactionSql>(conn)?)
    }

    pub fn mark_direct_send_success(tx_id: TxId, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::update(
            inbound_transactions::table
                .filter(inbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
                .filter(inbound_transactions::cancelled.eq(i32::from(false))),
        )
        .set(UpdateInboundTransactionSql {
            cancelled: None,
            direct_send_success: Some(1i32),
            receiver_protocol: None,
            send_count: None,
            last_send_timestamp: None,
        })
        .execute(conn)
        .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    pub fn complete_inbound_transaction(
        tx_id: TxId,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        diesel::delete(
            inbound_transactions::table
                .filter(inbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
                .filter(inbound_transactions::cancelled.eq(i32::from(false))),
        )
        .execute(conn)
        .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    pub fn increment_send_count(tx_id: TxId, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::update(
            inbound_transactions::table
                .filter(inbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
                .filter(inbound_transactions::cancelled.eq(i32::from(false))),
        )
        .set(UpdateInboundTransactionSql {
            cancelled: None,
            direct_send_success: None,
            receiver_protocol: None,
            send_count: Some(
                if let Some(value) = inbound_transactions::table
                    .filter(inbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
                    .filter(inbound_transactions::cancelled.eq(i32::from(false)))
                    .select(inbound_transactions::send_count)
                    .load::<i32>(conn)?
                    .first()
                {
                    value.saturating_add(1)
                } else {
                    return Err(TransactionStorageError::DieselError(DieselError::NotFound));
                },
            ),
            last_send_timestamp: Some(Some(Utc::now().naive_utc())),
        })
        .execute(conn)
        .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    pub fn delete(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        let num_deleted =
            diesel::delete(inbound_transactions::table.filter(inbound_transactions::tx_id.eq(&self.tx_id)))
                .execute(conn)?;

        if num_deleted == 0 {
            return Err(TransactionStorageError::ValuesNotFound);
        }

        Ok(())
    }

    #[allow(dead_code)]
    pub fn update(
        &self,
        update: UpdateInboundTransactionSql,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        let num_updated =
            diesel::update(inbound_transactions::table.filter(inbound_transactions::tx_id.eq(&self.tx_id)))
                .set(update)
                .execute(conn)?;

        if num_updated == 0 {
            return Err(TransactionStorageError::UnexpectedResult(
                "Updating inbound transactions failed. No rows were affected".to_string(),
            ));
        }

        Ok(())
    }

    pub fn find_and_set_cancelled(
        tx_id: TxId,
        cancelled: bool,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        diesel::update(inbound_transactions::table.filter(inbound_transactions::tx_id.eq(tx_id.as_u64() as i64)))
            .set(UpdateInboundTransactionSql {
                cancelled: Some(i32::from(cancelled)),
                direct_send_success: None,
                receiver_protocol: None,
                send_count: None,
                last_send_timestamp: None,
            })
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    #[allow(dead_code)]
    pub fn update_encryption(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        self.update(
            UpdateInboundTransactionSql {
                cancelled: None,
                direct_send_success: None,
                receiver_protocol: Some(self.receiver_protocol.clone()),
                send_count: None,
                last_send_timestamp: None,
            },
            conn,
        )
    }

    fn try_from(i: InboundTransaction, cipher: &XChaCha20Poly1305) -> Result<Self, TransactionStorageError> {
        let receiver_protocol_bytes = bincode::serialize(&i.receiver_protocol)
            .map_err(|e| TransactionStorageError::BincodeSerialize(e.to_string()))?;
        let user_payment_id = i.payment_id.payment_id_as_bytes();
        let user_payment_id = if user_payment_id.is_empty() {
            None
        } else {
            Some(user_payment_id)
        };
        let i = Self {
            tx_id: i.tx_id.as_u64() as i64,
            source_address: i.source_address.to_vec(),
            amount: u64::from(i.amount) as i64,
            receiver_protocol: receiver_protocol_bytes.to_vec(),
            timestamp: i.timestamp.naive_utc(),
            cancelled: i32::from(i.cancelled),
            direct_send_success: i32::from(i.direct_send_success),
            send_count: i.send_count as i32,
            last_send_timestamp: i.last_send_timestamp.map(|t| t.naive_utc()),
            payment_id: Some(i.payment_id.to_bytes()),
            user_payment_id,
            received_output_hashes: Some(fixedhash_vec_to_bytes(&i.received_output_hashes)),
        };
        i.encrypt(cipher).map_err(TransactionStorageError::AeadError)
    }
}

impl Encryptable<XChaCha20Poly1305> for InboundTransactionSql {
    fn domain(&self, field_name: &'static str) -> Vec<u8> {
        [
            Self::INBOUND_TRANSACTION,
            self.tx_id.to_le_bytes().as_slice(),
            field_name.as_bytes(),
        ]
        .concat()
        .to_vec()
    }

    fn encrypt(mut self, cipher: &XChaCha20Poly1305) -> Result<Self, String> {
        self.receiver_protocol = encrypt_bytes_integral_nonce(
            cipher,
            self.domain("receiver_protocol"),
            Hidden::hide(self.receiver_protocol),
        )?;

        Ok(self)
    }

    fn decrypt(mut self, cipher: &XChaCha20Poly1305) -> Result<Self, String> {
        self.receiver_protocol =
            decrypt_bytes_integral_nonce(cipher, self.domain("receiver_protocol"), &self.receiver_protocol)?
                .reveal()
                .clone();

        Ok(self)
    }
}

impl InboundTransaction {
    fn try_from(i: InboundTransactionSql, cipher: &XChaCha20Poly1305) -> Result<Self, TransactionStorageError> {
        let i = i.decrypt(cipher).map_err(TransactionStorageError::AeadError)?;
        Ok(Self {
            tx_id: (i.tx_id as u64).into(),
            source_address: TariAddress::from_bytes_lenient(&i.source_address).map_err(TransactionKeyError::Source)?,
            amount: MicroMinotari::from(i.amount as u64),
            receiver_protocol: bincode::deserialize(&i.receiver_protocol)
                .map_err(|e| TransactionStorageError::BincodeDeserialize(e.to_string()))?,
            status: LegacyTransactionStatus::Pending,
            timestamp: i.timestamp.and_utc(),
            cancelled: i.cancelled != 0,
            direct_send_success: i.direct_send_success != 0,
            send_count: i.send_count as u32,
            last_send_timestamp: i.last_send_timestamp.map(|t| t.and_utc()),
            payment_id: MemoField::from_bytes(&i.payment_id.unwrap_or_default()),
            received_output_hashes: bytes_to_fixedhash_vec(&i.received_output_hashes.unwrap_or_default()),
        })
    }
}

#[derive(AsChangeset)]
#[diesel(table_name = inbound_transactions)]
pub struct UpdateInboundTransactionSql {
    cancelled: Option<i32>,
    direct_send_success: Option<i32>,
    receiver_protocol: Option<Vec<u8>>,
    send_count: Option<i32>,
    last_send_timestamp: Option<Option<NaiveDateTime>>,
}

/// A structure to represent a Sql compatible version of the OutboundTransaction struct
#[derive(Clone, Debug, Queryable, Insertable, PartialEq)]
#[diesel(table_name = outbound_transactions)]
struct OutboundTransactionSql {
    tx_id: i64,
    destination_address: Vec<u8>,
    amount: i64,
    fee: i64,
    sender_protocol: Vec<u8>,
    timestamp: NaiveDateTime,
    cancelled: i32,
    direct_send_success: i32,
    send_count: i32,
    last_send_timestamp: Option<NaiveDateTime>,
    payment_id: Option<Vec<u8>>,
    sent_output_hashes: Option<Vec<u8>>,
    user_payment_id: Option<Vec<u8>>,
}

impl OutboundTransactionSql {
    pub fn commit(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::insert_into(outbound_transactions::table)
            .values(self.clone())
            .execute(conn)?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn index(conn: &mut SqliteConnection) -> Result<Vec<OutboundTransactionSql>, TransactionStorageError> {
        Ok(outbound_transactions::table.load::<OutboundTransactionSql>(conn)?)
    }

    pub fn index_by_cancelled(
        conn: &mut SqliteConnection,
        cancelled: bool,
    ) -> Result<Vec<OutboundTransactionSql>, TransactionStorageError> {
        Ok(outbound_transactions::table
            .filter(outbound_transactions::cancelled.eq(i32::from(cancelled)))
            .order_by(outbound_transactions::timestamp.desc())
            .load::<OutboundTransactionSql>(conn)?)
    }

    pub fn find(tx_id: TxId, conn: &mut SqliteConnection) -> Result<OutboundTransactionSql, TransactionStorageError> {
        Ok(outbound_transactions::table
            .filter(outbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
            .first::<OutboundTransactionSql>(conn)?)
    }

    pub fn find_by_cancelled(
        tx_id: TxId,
        cancelled: bool,
        conn: &mut SqliteConnection,
    ) -> Result<OutboundTransactionSql, TransactionStorageError> {
        Ok(outbound_transactions::table
            .filter(outbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
            .filter(outbound_transactions::cancelled.eq(i32::from(cancelled)))
            .first::<OutboundTransactionSql>(conn)?)
    }

    pub fn mark_direct_send_success(tx_id: TxId, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::update(
            outbound_transactions::table
                .filter(outbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
                .filter(outbound_transactions::cancelled.eq(i32::from(false))),
        )
        .set(UpdateOutboundTransactionSql {
            cancelled: None,
            direct_send_success: Some(1i32),
            sender_protocol: None,
            send_count: None,
            last_send_timestamp: None,
        })
        .execute(conn)
        .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    pub fn complete_outbound_transaction(
        tx_id: TxId,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        diesel::delete(
            outbound_transactions::table
                .filter(outbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
                .filter(outbound_transactions::cancelled.eq(i32::from(false))),
        )
        .execute(conn)
        .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    pub fn increment_send_count(tx_id: TxId, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::update(outbound_transactions::table.filter(outbound_transactions::tx_id.eq(tx_id.as_u64() as i64)))
            .set(UpdateOutboundTransactionSql {
                cancelled: None,
                direct_send_success: None,
                sender_protocol: None,
                send_count: Some(
                    if let Some(value) = outbound_transactions::table
                        .filter(outbound_transactions::tx_id.eq(tx_id.as_u64() as i64))
                        .select(outbound_transactions::send_count)
                        .load::<i32>(conn)?
                        .first()
                    {
                        value.saturating_add(1)
                    } else {
                        return Err(TransactionStorageError::DieselError(DieselError::NotFound));
                    },
                ),
                last_send_timestamp: Some(Some(Utc::now().naive_utc())),
            })
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    pub fn delete(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::delete(outbound_transactions::table.filter(outbound_transactions::tx_id.eq(&self.tx_id)))
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn update(
        &self,
        update: UpdateOutboundTransactionSql,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        diesel::update(outbound_transactions::table.filter(outbound_transactions::tx_id.eq(&self.tx_id)))
            .set(update)
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    pub fn find_and_set_cancelled(
        tx_id: TxId,
        cancelled: bool,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        diesel::update(outbound_transactions::table.filter(outbound_transactions::tx_id.eq(tx_id.as_u64() as i64)))
            .set(UpdateOutboundTransactionSql {
                cancelled: Some(i32::from(cancelled)),
                direct_send_success: None,
                sender_protocol: None,
                send_count: None,
                last_send_timestamp: None,
            })
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    #[allow(dead_code)]
    pub fn update_encryption(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        self.update(
            UpdateOutboundTransactionSql {
                cancelled: None,
                direct_send_success: None,
                sender_protocol: Some(self.sender_protocol.clone()),
                send_count: None,
                last_send_timestamp: None,
            },
            conn,
        )
    }

    fn try_from(o: OutboundTransaction, cipher: &XChaCha20Poly1305) -> Result<Self, TransactionStorageError> {
        let sender_protocol_bytes = bincode::serialize(&o.sender_protocol)
            .map_err(|e| TransactionStorageError::BincodeSerialize(e.to_string()))?;
        let user_payment_id = o.payment_id.payment_id_as_bytes();
        let user_payment_id = if user_payment_id.is_empty() {
            None
        } else {
            Some(user_payment_id)
        };
        let outbound_tx = Self {
            tx_id: o.tx_id.as_u64() as i64,
            destination_address: o.destination_address.to_vec(),
            amount: u64::from(o.amount) as i64,
            fee: u64::from(o.fee) as i64,
            sender_protocol: sender_protocol_bytes.to_vec(),
            timestamp: o.timestamp.naive_utc(),
            cancelled: i32::from(o.cancelled),
            direct_send_success: i32::from(o.direct_send_success),
            send_count: o.send_count as i32,
            last_send_timestamp: o.last_send_timestamp.map(|t| t.naive_utc()),
            payment_id: Some(o.payment_id.to_bytes()),
            user_payment_id,
            sent_output_hashes: Some(fixedhash_vec_to_bytes(&o.sent_output_hashes)),
        };

        outbound_tx.encrypt(cipher).map_err(TransactionStorageError::AeadError)
    }
}

impl Encryptable<XChaCha20Poly1305> for OutboundTransactionSql {
    fn domain(&self, field_name: &'static str) -> Vec<u8> {
        [
            Self::OUTBOUND_TRANSACTION,
            self.tx_id.to_le_bytes().as_slice(),
            field_name.as_bytes(),
        ]
        .concat()
        .to_vec()
    }

    fn encrypt(mut self, cipher: &XChaCha20Poly1305) -> Result<Self, String> {
        self.sender_protocol = encrypt_bytes_integral_nonce(
            cipher,
            self.domain("sender_protocol"),
            Hidden::hide(self.sender_protocol),
        )?;

        Ok(self)
    }

    fn decrypt(mut self, cipher: &XChaCha20Poly1305) -> Result<Self, String> {
        self.sender_protocol =
            decrypt_bytes_integral_nonce(cipher, self.domain("sender_protocol"), &self.sender_protocol)?
                .reveal()
                .clone();
        Ok(self)
    }
}

impl OutboundTransaction {
    fn try_from(o: OutboundTransactionSql, cipher: &XChaCha20Poly1305) -> Result<Self, TransactionStorageError> {
        let mut o = o.decrypt(cipher).map_err(TransactionStorageError::AeadError)?;
        let outbound_tx = Self {
            tx_id: (o.tx_id as u64).into(),
            destination_address: TariAddress::from_bytes_lenient(&o.destination_address)
                .map_err(TransactionKeyError::Destination)?,
            amount: MicroMinotari::from(o.amount as u64),
            fee: MicroMinotari::from(o.fee as u64),
            sender_protocol: bincode::deserialize(&o.sender_protocol)
                .map_err(|e| TransactionStorageError::BincodeDeserialize(e.to_string()))?,
            status: LegacyTransactionStatus::Pending,
            timestamp: o.timestamp.and_utc(),
            cancelled: o.cancelled != 0,
            direct_send_success: o.direct_send_success != 0,
            send_count: o.send_count as u32,
            last_send_timestamp: o.last_send_timestamp.map(|t| t.and_utc()),
            payment_id: MemoField::from_bytes(&o.payment_id.unwrap_or_default()),
            sent_output_hashes: bytes_to_fixedhash_vec(&o.sent_output_hashes.unwrap_or_default()),
        };

        // zeroize decrypted data
        o.sender_protocol.zeroize();

        Ok(outbound_tx)
    }
}

#[derive(AsChangeset)]
#[diesel(table_name = outbound_transactions)]
pub struct UpdateOutboundTransactionSql {
    cancelled: Option<i32>,
    direct_send_success: Option<i32>,
    sender_protocol: Option<Vec<u8>>,
    send_count: Option<i32>,
    last_send_timestamp: Option<Option<NaiveDateTime>>,
}

/// A structure to represent a Sql compatible version of the CompletedTransaction struct
#[derive(Clone, Debug, Queryable, Insertable, PartialEq)]
#[diesel(table_name = completed_transactions)]
pub struct CompletedTransactionSql {
    tx_id: i64,
    source_address: Vec<u8>,
    destination_address: Vec<u8>,
    amount: i64,
    fee: i64,
    transaction_protocol: Vec<u8>,
    status: i32,
    timestamp: NaiveDateTime,
    cancelled: Option<i32>,
    direction: Option<i32>,
    send_count: i32,
    last_send_timestamp: Option<NaiveDateTime>,
    confirmations: Option<i64>,
    mined_height: Option<i64>,
    mined_in_block: Option<Vec<u8>>,
    mined_timestamp: Option<NaiveDateTime>,
    transaction_signature_nonce: Vec<u8>,
    transaction_signature_key: Vec<u8>,
    payment_id: Option<Vec<u8>>,
    pub sent_output_hashes: Option<Vec<u8>>,
    pub received_output_hashes: Option<Vec<u8>>,
    pub change_output_hashes: Option<Vec<u8>>,
    user_payment_id: Option<Vec<u8>>,
    lock_height: Option<i64>,
    rejection_reason: Option<String>,
    source_address_claimed: bool,
}

impl CompletedTransactionSql {
    pub fn commit(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::insert_into(completed_transactions::table)
            .values(self.clone())
            .execute(conn)?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn index(conn: &mut SqliteConnection) -> Result<Vec<CompletedTransactionSql>, TransactionStorageError> {
        Ok(completed_transactions::table.load::<CompletedTransactionSql>(conn)?)
    }

    pub fn index_by_cancelled(
        conn: &mut SqliteConnection,
        cancelled: bool,
        max_limit: u64,
    ) -> Result<Vec<CompletedTransactionSql>, TransactionStorageError> {
        let max_limit_i64 = if max_limit == 0 { i64::MAX } else { max_limit as i64 };
        let mut query = completed_transactions::table.into_boxed();

        query = if cancelled {
            query.filter(completed_transactions::cancelled.is_not_null())
        } else {
            query.filter(completed_transactions::cancelled.is_null())
        };

        Ok(query
            .order_by(completed_transactions::mined_timestamp.desc())
            .limit(max_limit_i64)
            .load::<CompletedTransactionSql>(conn)?)
    }

    pub fn index_by_status_and_cancelled(
        status: LegacyTransactionStatus,
        cancelled: bool,
        conn: &mut SqliteConnection,
    ) -> Result<Vec<CompletedTransactionSql>, TransactionStorageError> {
        let mut query = completed_transactions::table.into_boxed();
        query = if cancelled {
            query.filter(completed_transactions::cancelled.is_not_null())
        } else {
            query.filter(completed_transactions::cancelled.is_null())
        };
        Ok(query
            .filter(completed_transactions::status.eq(status as i32))
            .load::<CompletedTransactionSql>(conn)?)
    }

    pub fn index_by_status_and_cancelled_from_block_height(
        status: LegacyTransactionStatus,
        cancelled: bool,
        block_height: i64,
        conn: &mut SqliteConnection,
    ) -> Result<Vec<CompletedTransactionSql>, TransactionStorageError> {
        let mut query = completed_transactions::table.into_boxed();
        query = if cancelled {
            query.filter(completed_transactions::cancelled.is_not_null())
        } else {
            query.filter(completed_transactions::cancelled.is_null())
        };

        Ok(query
            .filter(completed_transactions::status.eq(status as i32))
            .filter(completed_transactions::mined_height.ge(block_height))
            .load::<CompletedTransactionSql>(conn)?)
    }

    pub fn find_and_set_cancelled(
        tx_id: TxId,
        cancelled: bool,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        let current: Option<i32> = completed_transactions::table
            .filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64))
            .select(completed_transactions::cancelled)
            .first(conn)?;
        if is_sticky_cancellation(current) {
            return Err(TransactionStorageError::UnexpectedResult(format!(
                "Transaction {tx_id} was rejected because of one of its outputs and cannot be changed"
            )));
        }
        diesel::update(completed_transactions::table.filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64)))
            .set(UpdateCompletedTransactionSql {
                cancelled: Some(Some(i32::from(cancelled))),
                transaction_protocol: None,
                send_count: None,
                last_send_timestamp: None,
                ..Default::default()
            })
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    /// Fetches completed transactions that have a mismatched mined status.
    ///
    /// This method finds transactions that have been marked as confirmed or unconfirmed
    /// but are missing their mined height information, indicating a mismatch between
    /// the transaction status and mining data.
    ///
    /// # Arguments
    /// * `cancelled` - Whether to fetch cancelled (true) or non-cancelled (false) transactions
    /// * `conn` - Database connection
    ///
    /// # Returns
    /// Vector of transactions with mismatched mined status
    pub fn fetch_transactions_with_not_mined_height(
        cancelled: bool,
        conn: &mut SqliteConnection,
    ) -> Result<Vec<CompletedTransactionSql>, TransactionStorageError> {
        let mut query = completed_transactions::table.into_boxed();
        query = if cancelled {
            query.filter(completed_transactions::cancelled.is_not_null())
        } else {
            query.filter(completed_transactions::cancelled.is_null())
        };

        Ok(query
            .filter(
                completed_transactions::status
                    // Include transactions with confirmed/unconfirmed statuses that may have mismatched mined data
                    .eq(LegacyTransactionStatus::Imported as i32)
                    .or(completed_transactions::status.eq(LegacyTransactionStatus::OneSidedUnconfirmed as i32))
                    .or(completed_transactions::status.eq(LegacyTransactionStatus::OneSidedConfirmed as i32))
                    .or(completed_transactions::status.eq(LegacyTransactionStatus::CoinbaseUnconfirmed as i32))
                    .or(completed_transactions::status.eq(LegacyTransactionStatus::CoinbaseConfirmed as i32)),
            )
            .filter(
                completed_transactions::mined_height
                    .is_null()
                    .or(completed_transactions::mined_height.eq::<Option<i64>>(None)),
            )
            .load::<CompletedTransactionSql>(conn)?)
    }

    pub fn find(tx_id: TxId, conn: &mut SqliteConnection) -> Result<CompletedTransactionSql, TransactionStorageError> {
        Ok(completed_transactions::table
            .filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64))
            .first::<CompletedTransactionSql>(conn)?)
    }

    pub fn find_by_cancelled(
        tx_id: TxId,
        cancelled: bool,
        conn: &mut SqliteConnection,
    ) -> Result<CompletedTransactionSql, TransactionStorageError> {
        let mut query = completed_transactions::table
            .filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64))
            .into_boxed();

        query = if cancelled {
            query.filter(completed_transactions::cancelled.is_not_null())
        } else {
            query.filter(completed_transactions::cancelled.is_null())
        };

        Ok(query.first::<CompletedTransactionSql>(conn)?)
    }

    pub fn reject_completed_transaction(
        tx_id: TxId,
        reason: TxCancellationReason,
        details: Option<String>,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        conn.transaction::<_, TransactionStorageError, _>(|conn| {
            let update = UpdateCompletedTransactionSql {
                cancelled: Some(Some(reason as i32)),
                status: Some(LegacyTransactionStatus::Rejected as i32),
                rejection_reason: Some(details),
                ..Default::default()
            };
            let by_id = completed_transactions::tx_id.eq(tx_id.as_u64() as i64);
            if reason.is_sticky() {
                // A sticky reason also replaces a cancellation that revalidation would undo
                diesel::update(
                    completed_transactions::table.filter(by_id).filter(
                        completed_transactions::cancelled
                            .is_null()
                            .or(completed_transactions::cancelled.ne_all(STICKY_CANCELLATIONS)),
                    ),
                )
                .set(update)
                .execute(conn)
            } else {
                diesel::update(
                    completed_transactions::table
                        .filter(by_id)
                        .filter(completed_transactions::cancelled.is_null()),
                )
                .set(update)
                .execute(conn)
            }
            .num_rows_affected_or_not_found(1)?;
            // A rejected transaction must not keep PayRefs that the real owner of the output could then never take
            PayrefSql::release_tx(tx_id, conn)?;

            Ok(())
        })
    }

    pub fn increment_send_count(tx_id: TxId, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        // This query uses a sub-query to retrieve an existing value in the table
        diesel::update(completed_transactions::table.filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64)))
            .set(UpdateCompletedTransactionSql {
                send_count: Some(
                    if let Some(value) = completed_transactions::table
                        .filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64))
                        .select(completed_transactions::send_count)
                        .load::<i32>(conn)?
                        .first()
                    {
                        value.saturating_add(1)
                    } else {
                        return Err(TransactionStorageError::DieselError(DieselError::NotFound));
                    },
                ),
                last_send_timestamp: Some(Some(Utc::now().naive_utc())),
                ..Default::default()
            })
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;

        Ok(())
    }

    pub fn delete(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        let num_deleted =
            diesel::delete(completed_transactions::table.filter(completed_transactions::tx_id.eq(&self.tx_id)))
                .execute(conn)?;

        if num_deleted == 0 {
            return Err(TransactionStorageError::ValuesNotFound);
        }

        Ok(())
    }

    pub fn update(
        &self,
        updated_tx: UpdateCompletedTransactionSql,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        diesel::update(completed_transactions::table.filter(completed_transactions::tx_id.eq(&self.tx_id)))
            .set(updated_tx)
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;
        Ok(())
    }

    pub fn update_mined_height(
        tx_id: TxId,
        status: LegacyTransactionStatus,
        mined_height: u64,
        mined_in_block: BlockHash,
        mined_timestamp: u64,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        conn.transaction::<_, TransactionStorageError, _>(|conn| {
            // First, get the existing transaction
            let existing_tx = completed_transactions::table
                .filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64))
                .first::<CompletedTransactionSql>(conn)?;
            if is_sticky_cancellation(existing_tx.cancelled) {
                debug!(
                    target: LOG_TARGET,
                    "update_mined_height: tx_id '{tx_id}' was rejected because of one of its outputs, left unchanged"
                );
                return Ok(());
            }

            let timestamp = DateTime::<Utc>::from_timestamp(mined_timestamp as i64, 0).ok_or_else(|| {
                TransactionStorageError::UnexpectedResult(format!(
                    "Could not create timestamp mined_timestamp: {mined_timestamp}"
                ))
            })?;
            trace!(
                target: LOG_TARGET,
                "update_mined_height: tx_id '{}', status '{:?}', mined height '{}', \
                mined timestamp '{}', mined block hash '{}'",
                tx_id,
                status,
                mined_height,
                timestamp,
                mined_in_block.to_hex(),
            );
            diesel::update(
                completed_transactions::table.filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64)),
            )
            .set(UpdateCompletedTransactionSql {
                status: Some(status as i32),
                mined_height: Some(Some(mined_height as i64)),
                mined_in_block: Some(Some(mined_in_block.to_vec())),
                mined_timestamp: Some(timestamp.naive_utc()),
                // If the tx is mined, then it can't be cancelled
                cancelled: Some(None),
                ..Default::default()
            })
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;

            Self::assign_payrefs(tx_id, &mined_in_block, existing_tx.sent_output_hashes.as_deref(), conn)?;
            Self::assign_payrefs(
                tx_id,
                &mined_in_block,
                existing_tx.received_output_hashes.as_deref(),
                conn,
            )?;
            Self::assign_payrefs(
                tx_id,
                &mined_in_block,
                existing_tx.change_output_hashes.as_deref(),
                conn,
            )?;

            Ok(())
        })
    }

    fn assign_payrefs(
        tx_id: TxId,
        mined_in_block: &BlockHash,
        serialized_hashes: Option<&[u8]>,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        let hashes = serialized_hashes.map(bytes_to_fixedhash_vec).unwrap_or_default();
        for output in hashes {
            let pay_ref = generate_payment_reference(mined_in_block, &output);
            let pay_ref_sql = PayrefSql {
                output_hash: output.to_vec(),
                tx_id: tx_id.as_u64() as i64,
                payref: pay_ref.to_vec(),
            };
            if !pay_ref_sql.commit_or_update(conn)? {
                warn!(
                    target: LOG_TARGET,
                    "PayRef for output {} is held by another transaction; not assigned to tx_id {}",
                    output.to_hex(),
                    tx_id
                );
            }
        }
        Ok(())
    }

    pub fn set_as_unmined(tx_id: TxId, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        conn.transaction::<_, TransactionStorageError, _>(|conn| {
            // First, get the existing transaction
            let existing_tx = completed_transactions::table
                .filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64))
                .first::<CompletedTransactionSql>(conn)?;
            if is_sticky_cancellation(existing_tx.cancelled) {
                debug!(
                    target: LOG_TARGET,
                    "set_as_unmined: tx_id '{tx_id}' was rejected because of one of its outputs, left unchanged"
                );
                // The row stays as it is, but its PayRefs must go: a PayRef is only refreshed by its owner, so one
                // kept here would block the transaction that really owns the output.
                PayrefSql::release_tx(tx_id, conn)?;
                return Ok(());
            }

            let (current_status, current_mined_height) = *completed_transactions::table
                .filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64))
                .select((completed_transactions::status, completed_transactions::mined_height))
                .load::<(i32, Option<i64>)>(conn)?
                .first()
                .ok_or(TransactionStorageError::DieselError(DieselError::NotFound))?;
            let current_status = LegacyTransactionStatus::try_from(current_status)
                .map_err(|_| TransactionStorageError::UnexpectedResult("Unknown status".to_string()))?;
            diesel::update(
                completed_transactions::table.filter(completed_transactions::tx_id.eq(tx_id.as_u64() as i64)),
            )
            .set(UpdateCompletedTransactionSql {
                status: match current_status {
                    LegacyTransactionStatus::OneSidedConfirmed |
                    LegacyTransactionStatus::OneSidedUnconfirmed |
                    LegacyTransactionStatus::OneSidedConfirmedLocked => {
                        Some(LegacyTransactionStatus::OneSidedUnconfirmed as i32)
                    },
                    LegacyTransactionStatus::CoinbaseUnconfirmed |
                    LegacyTransactionStatus::CoinbaseConfirmed |
                    LegacyTransactionStatus::CoinbaseNotInBlockChain |
                    LegacyTransactionStatus::CoinbaseConfirmedLocked => {
                        Some(LegacyTransactionStatus::CoinbaseNotInBlockChain as i32)
                    },
                    LegacyTransactionStatus::Imported => Some(LegacyTransactionStatus::Imported as i32),
                    LegacyTransactionStatus::Broadcast => Some(LegacyTransactionStatus::Broadcast as i32),
                    LegacyTransactionStatus::Rejected => Some(LegacyTransactionStatus::Rejected as i32),
                    _ => Some(LegacyTransactionStatus::Completed as i32),
                },
                mined_in_block: Some(None),
                mined_height: {
                    if current_status.is_coinbase() {
                        Some(current_mined_height)
                    } else {
                        Some(None)
                    }
                },
                confirmations: Some(None),
                cancelled: match current_status {
                    LegacyTransactionStatus::Rejected => {
                        // Revalidation clears `cancelled` beforehand so this becomes `Unknown`; `existing_tx.cancelled`
                        // preserves the original reason on the manual `SetTransactionAsUnmined` path.
                        Some(existing_tx.cancelled.or(Some(TxCancellationReason::Unknown as i32)))
                    },
                    _ => Some(None),
                },
                ..Default::default()
            })
            .execute(conn)
            .num_rows_affected_or_not_found(1)?;

            PayrefSql::release_tx(tx_id, conn)?;

            Ok(())
        })
    }

    #[allow(dead_code)]
    pub fn update_encryption(&self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        self.update(
            UpdateCompletedTransactionSql {
                transaction_protocol: Some(self.transaction_protocol.clone()),
                ..Default::default()
            },
            conn,
        )?;

        Ok(())
    }

    fn try_from(c: CompletedTransaction, cipher: &XChaCha20Poly1305) -> Result<Self, TransactionStorageError> {
        let transaction_bytes =
            bincode::serialize(&c.transaction).map_err(|e| TransactionStorageError::BincodeSerialize(e.to_string()))?;
        let user_payment_id = c.payment_id.payment_id_as_bytes();
        let user_payment_id = if user_payment_id.is_empty() {
            None
        } else {
            Some(user_payment_id)
        };
        let output = Self {
            tx_id: c.tx_id.as_u64() as i64,
            source_address: c.source_address.to_vec(),
            destination_address: c.destination_address.to_vec(),
            amount: u64::from(c.amount) as i64,
            fee: u64::from(c.fee) as i64,
            transaction_protocol: transaction_bytes.to_vec(),
            status: c.status as i32,
            timestamp: c.timestamp.naive_utc(),
            cancelled: c.cancelled.map(|v| v as i32),
            direction: Some(c.direction as i32),
            send_count: c.send_count as i32,
            last_send_timestamp: c.last_send_timestamp.map(|t| t.naive_utc()),
            confirmations: None, // To be removed in future
            mined_height: c.mined_height.map(|ic| ic as i64),
            mined_in_block: c.mined_in_block.map(|v| v.to_vec()),
            mined_timestamp: c.mined_timestamp.map(|t| t.naive_utc()),
            transaction_signature_nonce: c.transaction_signature.get_compressed_public_nonce().to_vec(),
            transaction_signature_key: c.transaction_signature.get_signature().to_vec(),
            payment_id: Some(c.payment_id.to_bytes()),
            user_payment_id,
            sent_output_hashes: Some(fixedhash_vec_to_bytes(&c.sent_output_hashes)),
            received_output_hashes: Some(fixedhash_vec_to_bytes(&c.received_output_hashes)),
            change_output_hashes: Some(fixedhash_vec_to_bytes(&c.change_output_hashes)),
            lock_height: Some(c.lock_height as i64),
            rejection_reason: c.rejection_reason.clone(),
            source_address_claimed: c.source_address_claimed,
        };

        output.encrypt(cipher).map_err(TransactionStorageError::AeadError)
    }

    pub fn decrypt_transaction_protocol(
        cipher: &XChaCha20Poly1305,
        tx_id: i64,
        transaction_protocol: &[u8],
    ) -> Result<Vec<u8>, String> {
        let plaintext = decrypt_bytes_integral_nonce(
            cipher,
            Self::encryption_domain(tx_id, "transaction_protocol"),
            transaction_protocol,
        )?;
        Ok(plaintext.reveal().clone())
    }

    fn encryption_domain(tx_id: i64, field_name: &'static str) -> Vec<u8> {
        [
            Self::COMPLETED_TRANSACTION,
            tx_id.to_le_bytes().as_slice(),
            field_name.as_bytes(),
        ]
        .concat()
    }
}

impl Encryptable<XChaCha20Poly1305> for CompletedTransactionSql {
    fn domain(&self, field_name: &'static str) -> Vec<u8> {
        Self::encryption_domain(self.tx_id, field_name)
    }

    fn encrypt(mut self, cipher: &XChaCha20Poly1305) -> Result<Self, String> {
        self.transaction_protocol = encrypt_bytes_integral_nonce(
            cipher,
            self.domain("transaction_protocol"),
            Hidden::hide(self.transaction_protocol),
        )?;

        Ok(self)
    }

    fn decrypt(mut self, cipher: &XChaCha20Poly1305) -> Result<Self, String> {
        self.transaction_protocol = Self::decrypt_transaction_protocol(cipher, self.tx_id, &self.transaction_protocol)?;

        Ok(self)
    }
}

#[derive(Debug, Error)]
pub enum CompletedTransactionConversionError {
    #[error("CompletedTransaction conversion failed by wrong direction: {0}")]
    DirectionError(#[from] TransactionDirectionError),
    #[error("CompletedTransaction conversion failed with transaction conversion: {0}")]
    ConversionError(#[from] TransactionConversionError),
    #[error("CompletedTransaction conversion failed with json error: {0}")]
    JsonError(#[from] serde_json::Error),
    #[error("CompletedTransaction conversion failed with key error: {0}")]
    KeyError(#[from] TransactionKeyError),
    #[error("Aead Error: {0}")]
    AeadError(String),
    #[error("Bincode error: `{0}`")]
    BincodeDeserialize(String),
}

impl CompletedTransaction {
    fn try_from(
        c: CompletedTransactionSql,
        cipher: &XChaCha20Poly1305,
        conn: &mut SqliteConnection,
    ) -> Result<Self, CompletedTransactionConversionError> {
        let lock_height_was_null = c.lock_height.is_none();
        let tx_id = c.tx_id;
        let mut c = c
            .decrypt(cipher)
            .map_err(CompletedTransactionConversionError::AeadError)?;
        let transaction_signature = match CompressedPublicKey::from_vec(&c.transaction_signature_nonce) {
            Ok(public_nonce) => match PrivateKey::from_vec(&c.transaction_signature_key) {
                Ok(signature) => CompressedSignature::new(public_nonce, signature),
                Err(_) => CompressedSignature::default(),
            },
            Err(_) => CompressedSignature::default(),
        };
        let mined_in_block = match c.mined_in_block {
            Some(v) => v.try_into().ok(),
            None => None,
        };

        let transaction: Transaction = bincode::deserialize(&c.transaction_protocol)
            .map_err(|e| CompletedTransactionConversionError::BincodeDeserialize(e.to_string()))?;

        // If lock_height was NULL, calculate it from the transaction outputs and persist it
        let lock_height = if lock_height_was_null {
            let calculated = CompletedTransaction::calculate_lock_height(&transaction);
            trace!(
                target: LOG_TARGET,
                "Migrating lock_height for tx {}: calculated {}",
                tx_id, calculated
            );
            if let Err(e) =
                diesel::update(completed_transactions::table.filter(completed_transactions::tx_id.eq(tx_id)))
                    .set(UpdateCompletedTransactionSql {
                        lock_height: Some(Some(calculated as i64)),
                        ..Default::default()
                    })
                    .execute(conn)
            {
                warn!(target: LOG_TARGET, "Failed to persist calculated lock_height for tx {}: {}. This may cause repeated calculations.", tx_id, e);
            };
            calculated
        } else {
            c.lock_height.unwrap_or(0) as u64
        };

        let output = Self {
            tx_id: (c.tx_id as u64).into(),
            source_address: TariAddress::from_bytes_lenient(&c.source_address).map_err(TransactionKeyError::Source)?,
            destination_address: TariAddress::from_bytes_lenient(&c.destination_address)
                .map_err(TransactionKeyError::Destination)?,
            amount: MicroMinotari::from(c.amount as u64),
            fee: MicroMinotari::from(c.fee as u64),
            transaction,
            status: LegacyTransactionStatus::try_from(c.status)?,
            timestamp: c.timestamp.and_utc(),
            cancelled: c
                .cancelled
                .map(|v| TxCancellationReason::try_from(v as u32).unwrap_or(TxCancellationReason::Unknown)),
            direction: TransactionDirection::try_from(c.direction.unwrap_or(2i32))?,
            send_count: c.send_count as u32,
            last_send_timestamp: c.last_send_timestamp.map(|t| t.and_utc()),
            transaction_signature,
            mined_height: c.mined_height.map(|ic| ic as u64),
            mined_in_block,
            mined_timestamp: c.mined_timestamp.map(|t| t.and_utc()),
            payment_id: MemoField::from_bytes(&c.payment_id.unwrap_or_default()),
            sent_output_hashes: bytes_to_fixedhash_vec(&c.sent_output_hashes.unwrap_or_default()),
            received_output_hashes: bytes_to_fixedhash_vec(&c.received_output_hashes.unwrap_or_default()),
            change_output_hashes: bytes_to_fixedhash_vec(&c.change_output_hashes.unwrap_or_default()),
            lock_height,
            rejection_reason: c.rejection_reason.clone(),
            source_address_claimed: c.source_address_claimed,
        };

        // zeroize sensitive data
        c.transaction_protocol.zeroize();

        Ok(output)
    }
}

#[derive(AsChangeset, Default)]
#[diesel(table_name = completed_transactions)]
pub struct UpdateCompletedTransactionSql {
    status: Option<i32>,
    timestamp: Option<NaiveDateTime>,
    cancelled: Option<Option<i32>>,
    direction: Option<i32>,
    transaction_protocol: Option<Vec<u8>>,
    send_count: Option<i32>,
    last_send_timestamp: Option<Option<NaiveDateTime>>,
    confirmations: Option<Option<i64>>,
    mined_height: Option<Option<i64>>,
    mined_in_block: Option<Option<Vec<u8>>>,
    mined_timestamp: Option<NaiveDateTime>,
    transaction_signature_nonce: Option<Vec<u8>>,
    transaction_signature_key: Option<Vec<u8>>,
    sent_output_hashes: Option<Option<Vec<u8>>>,
    received_output_hashes: Option<Option<Vec<u8>>>,
    change_output_hashes: Option<Option<Vec<u8>>>,
    lock_height: Option<Option<i64>>,
    rejection_reason: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnconfirmedTransactionInfo {
    pub tx_id: TxId,
    pub signature: CompressedSignature,
    pub status: LegacyTransactionStatus,
    pub payment_id: MemoField,
    pub burnt_outputs: Vec<FixedHash>,
    pub lock_height: u64,
    pub mined_height: Option<u64>,
}

impl TryFrom<UnconfirmedTransactionInfoSql> for UnconfirmedTransactionInfo {
    type Error = TransactionStorageError;

    fn try_from(i: UnconfirmedTransactionInfoSql) -> Result<Self, Self::Error> {
        let transaction: Transaction = bincode_decode(&i.transaction_protocol)?;
        let lock_height = i
            .lock_height
            .map(|h| h as u64)
            .unwrap_or_else(|| CompletedTransaction::calculate_lock_height(&transaction));
        Ok(Self {
            tx_id: (i.tx_id as u64).into(),
            signature: CompressedSignature::new(
                CompressedPublicKey::from_vec(&i.transaction_signature_nonce)?,
                PrivateKey::from_vec(&i.transaction_signature_key)?,
            ),
            status: LegacyTransactionStatus::try_from(i.status)?,
            payment_id: MemoField::from_bytes(&i.payment_id.unwrap_or_default()),
            burnt_outputs: transaction.body.burnt_outputs_iter().map(|o| o.hash()).collect(),
            lock_height,
            mined_height: i.mined_height.map(|h| h as u64),
        })
    }
}

#[derive(Clone, Queryable)]
pub struct UnconfirmedTransactionInfoSql {
    pub tx_id: i64,
    pub status: i32,
    pub transaction_signature_nonce: Vec<u8>,
    pub transaction_signature_key: Vec<u8>,
    pub payment_id: Option<Vec<u8>>,
    pub transaction_protocol: Vec<u8>,
    pub lock_height: Option<i64>,
    pub mined_height: Option<i64>,
}

impl UnconfirmedTransactionInfoSql {
    pub fn decrypt(
        mut self,
        cipher: &XChaCha20Poly1305,
    ) -> Result<UnconfirmedTransactionInfoSql, TransactionStorageError> {
        self.transaction_protocol =
            CompletedTransactionSql::decrypt_transaction_protocol(cipher, self.tx_id, &self.transaction_protocol)
                .map_err(TransactionStorageError::AeadError)?;
        Ok(self)
    }
}

impl UnconfirmedTransactionInfoSql {
    /// This method returns completed but unconfirmed transactions that were not imported or scanned
    pub fn fetch_unconfirmed_transactions_info(
        conn: &mut SqliteConnection,
    ) -> Result<Vec<UnconfirmedTransactionInfoSql>, TransactionStorageError> {
        let query_result =
            completed_transactions::table
                .select((
                    completed_transactions::tx_id,
                    completed_transactions::status,
                    completed_transactions::transaction_signature_nonce,
                    completed_transactions::transaction_signature_key,
                    completed_transactions::payment_id,
                    completed_transactions::transaction_protocol,
                    completed_transactions::lock_height,
                    completed_transactions::mined_height,
                ))
                .filter(
                    completed_transactions::status
                        // Filter out imported or scanned transactions
                        .ne(LegacyTransactionStatus::Imported as i32)
                        .and(completed_transactions::status.ne(LegacyTransactionStatus::OneSidedUnconfirmed as i32))
                        .and(completed_transactions::status.ne(LegacyTransactionStatus::OneSidedConfirmed as i32))
                        .and(completed_transactions::status.ne(LegacyTransactionStatus::OneSidedConfirmedLocked as i32))
                        .and(completed_transactions::status.ne(LegacyTransactionStatus::CoinbaseUnconfirmed as i32))
                        .and(completed_transactions::status.ne(LegacyTransactionStatus::CoinbaseConfirmed as i32))
                        .and(completed_transactions::status.ne(LegacyTransactionStatus::CoinbaseConfirmedLocked as i32))
                        .and(completed_transactions::status.ne(LegacyTransactionStatus::CoinbaseNotInBlockChain as i32))
                        // Filter out any transaction without a kernel signature
                        .and(completed_transactions::transaction_signature_nonce.ne(vec![0u8; 32]))
                        .and(completed_transactions::transaction_signature_key.ne(vec![0u8; 32]))
                        // Allow the remainder of the unconfirmed transactions
                        .and(
                            completed_transactions::mined_height
                                .is_null()
                                .or(completed_transactions::status.eq(LegacyTransactionStatus::MinedUnconfirmed as i32))
                                .or(completed_transactions::status
                                    .eq(LegacyTransactionStatus::MinedConfirmedLocked as i32)),
                        ),
                )
                .filter(completed_transactions::cancelled.is_null())
                .order_by(completed_transactions::tx_id)
                .load::<UnconfirmedTransactionInfoSql>(conn)?;
        Ok(query_result)
    }
}

#[derive(Clone, Debug, Queryable, Insertable, PartialEq, AsChangeset)]
#[diesel(table_name = payrefs)]
pub struct PayrefSql {
    output_hash: Vec<u8>,
    payref: Vec<u8>,
    tx_id: i64,
}

#[derive(AsChangeset)]
#[diesel(table_name = payrefs)]
pub struct UpdatePayrefSql {
    payref: Option<Vec<u8>>,
    tx_id: Option<i64>,
}

impl PayrefSql {
    pub fn commit(self, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::insert_into(payrefs::table).values(self).execute(conn)?;
        Ok(())
    }

    /// Insert the PayRef for `output_hash`, or refresh its payref if the row already belongs to `self.tx_id`.
    /// A row owned by another transaction is left alone. Returns whether a row was written.
    pub fn commit_or_update(self, conn: &mut SqliteConnection) -> Result<bool, TransactionStorageError> {
        use diesel::query_dsl::methods::FilterDsl;

        let rows = diesel::insert_into(payrefs::table)
            .values(&self)
            .on_conflict(payrefs::output_hash)
            .do_update()
            .set(payrefs::payref.eq(diesel::upsert::excluded(payrefs::payref)))
            .filter(payrefs::tx_id.eq(self.tx_id))
            .execute(conn)?;
        Ok(rows > 0)
    }

    /// Archive the PayRefs of `tx_id` to history, so that they can still be looked up, then delete them so that
    /// another transaction can take their outputs.
    pub fn release_tx(tx_id: TxId, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        for pr in &PayrefSql::find_all_by_tx_id(tx_id, conn)? {
            PayrefHistorySql::archive_from_payref(pr, conn)?;
        }
        PayrefSql::delete_by_tx_id(tx_id, conn)
    }

    pub fn delete_by_tx_id(tx_id: TxId, conn: &mut SqliteConnection) -> Result<(), TransactionStorageError> {
        diesel::delete(payrefs::table.filter(payrefs::tx_id.eq(tx_id.as_u64() as i64))).execute(conn)?;

        Ok(())
    }

    pub fn find_by_payref(
        payref: &[u8],
        conn: &mut SqliteConnection,
    ) -> Result<Option<PayrefSql>, TransactionStorageError> {
        let result = payrefs::table
            .filter(payrefs::payref.eq(payref))
            .first::<PayrefSql>(conn)
            .optional()?;
        Ok(result)
    }

    pub fn find_all_by_tx_id(
        tx_id: TxId,
        conn: &mut SqliteConnection,
    ) -> Result<Vec<PayrefSql>, TransactionStorageError> {
        let results = payrefs::table
            .filter(payrefs::tx_id.eq(tx_id.as_u64() as i64))
            .load::<PayrefSql>(conn)?;
        Ok(results)
    }
}

#[derive(Clone, Debug, Queryable, PartialEq)]
#[diesel(table_name = payref_history)]
pub struct PayrefHistorySql {
    pub id: i32,
    pub output_hash: Vec<u8>,
    pub payref: Vec<u8>,
    pub tx_id: i64,
    pub superseded_at: NaiveDateTime,
}

#[derive(Clone, Debug, Insertable)]
#[diesel(table_name = payref_history)]
pub struct NewPayrefHistorySql {
    pub output_hash: Vec<u8>,
    pub payref: Vec<u8>,
    pub tx_id: i64,
}

impl PayrefHistorySql {
    pub fn archive_from_payref(
        payref_sql: &PayrefSql,
        conn: &mut SqliteConnection,
    ) -> Result<(), TransactionStorageError> {
        let new = NewPayrefHistorySql {
            output_hash: payref_sql.output_hash.clone(),
            payref: payref_sql.payref.clone(),
            tx_id: payref_sql.tx_id,
        };
        diesel::insert_into(payref_history::table).values(&new).execute(conn)?;
        Ok(())
    }

    pub fn find_by_payref(
        payref: &[u8],
        conn: &mut SqliteConnection,
    ) -> Result<Vec<PayrefHistorySql>, TransactionStorageError> {
        let results = payref_history::table
            .filter(payref_history::payref.eq(payref))
            .load::<PayrefHistorySql>(conn)?;
        Ok(results)
    }

    pub fn find_by_tx_id(
        tx_id: TxId,
        conn: &mut SqliteConnection,
    ) -> Result<Vec<PayrefHistorySql>, TransactionStorageError> {
        let results = payref_history::table
            .filter(payref_history::tx_id.eq(tx_id.as_u64() as i64))
            .load::<PayrefHistorySql>(conn)?;
        Ok(results)
    }
}

fn now() -> NaiveDateTime {
    Utc::now().naive_utc()
}

#[cfg(test)]
mod test {
    use std::mem::size_of;

    use chacha20poly1305::{Key, KeyInit, XChaCha20Poly1305};
    use chrono::Utc;
    use diesel::{Connection, RunQueryDsl, SqliteConnection, sql_query};
    use diesel_migrations::{EmbeddedMigrations, MigrationHarness};
    use rand::Rng;
    use tari_common::configuration::Network;
    use tari_common_sqlite::{
        DbProfile,
        sqlite_connection_pool::{PooledDbConnection, SqliteConnectionPool},
    };
    use tari_common_types::{
        encryption::Encryptable,
        payment_reference::generate_payment_reference,
        tari_address::TariAddress,
        transaction::{LegacyTransactionStatus, TransactionDirection, TxId},
        types::{CompressedPublicKey, CompressedSignature, FixedHash, PrivateKey},
    };
    use tari_crypto::keys::SecretKey as SecretKeyTrait;
    use tari_script::script;
    use tari_test_utils::random::string;
    use tari_transaction_components::{
        MicroMinotari,
        key_manager::KeyManager,
        test_helpers::{TestParams, create_wallet_output_with_data},
        transaction_builder::TransactionBuilder,
        transaction_components::{
            OutputFeatures,
            Transaction,
            memo_field::{MemoField, TxType},
        },
    };
    use tempfile::tempdir;

    use crate::{
        legacy_transaction_protocol::{ReceiverTransactionProtocol, SenderTransactionProtocol},
        storage::sqlite_utilities::wallet_db_connection::WalletDbConnection,
        test_utils::create_consensus_constants,
        transaction_service::{
            error::TransactionStorageError,
            storage::{
                database::{DbKey, DbValue, TransactionBackend, WriteOperation},
                models::{CompletedTransaction, InboundTransaction, OutboundTransaction, TxCancellationReason},
                sqlite_db::{
                    CompletedTransactionSql,
                    InboundTransactionSenderInfo,
                    InboundTransactionSql,
                    OutboundTransactionSql,
                    PayrefSql,
                    TransactionServiceSqliteDatabase,
                    UpdateCompletedTransactionSql,
                },
            },
        },
    };

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn test_crud() {
        let key_manager = KeyManager::new_random().unwrap();
        let db_name = format!("{}.sqlite3", string(8).as_str());
        let temp_dir = tempdir().unwrap();
        let db_folder = temp_dir.path().to_str().unwrap().to_string();
        let db_path = format!("{db_folder}/{db_name}");

        const MIGRATIONS: EmbeddedMigrations = embed_migrations!("./migrations");

        let mut conn =
            SqliteConnection::establish(&db_path).unwrap_or_else(|_| panic!("Error connecting to {db_path}"));

        let mut key = [0u8; size_of::<Key>()];
        rand::rng().fill_bytes(&mut key);
        let key_ga = Key::from_slice(&key);
        let cipher = XChaCha20Poly1305::new(key_ga);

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

        let constants = create_consensus_constants(0);
        let mut builder = TransactionBuilder::new(constants, key_manager.clone(), Network::LocalNet).unwrap();
        let test_params = TestParams::new(&key_manager);
        let input = create_wallet_output_with_data(
            script!(Nop).unwrap(),
            OutputFeatures::default(),
            &test_params,
            MicroMinotari::from(100_000),
            &key_manager,
        )
        .unwrap();
        let amount = MicroMinotari::from(10_000);
        builder
            .with_lock_height(0)
            .with_fee_per_gram(MicroMinotari::from(177 / 5))
            .with_memo(MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap())
            .with_input(input)
            .unwrap();

        let address = TariAddress::new_single_address_with_interactive_only(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let fee = builder.get_fee_estimate_without_change().unwrap();
        let outbound_tx1 = OutboundTransaction {
            tx_id: 1u64.into(),
            destination_address: address,
            amount,
            fee,
            sender_protocol: SenderTransactionProtocol::new_placeholder(),
            status: LegacyTransactionStatus::Pending,
            payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
            timestamp: Utc::now(),
            cancelled: false,
            direct_send_success: false,
            send_count: 0,
            last_send_timestamp: None,
            sent_output_hashes: vec![],
        };
        let address = TariAddress::new_single_address_with_interactive_only(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let outbound_tx2 = OutboundTransactionSql::try_from(
            OutboundTransaction {
                tx_id: 2u64.into(),
                destination_address: address,
                amount,
                fee,
                sender_protocol: SenderTransactionProtocol::new_placeholder(),
                status: LegacyTransactionStatus::Pending,
                payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
                timestamp: Utc::now(),
                cancelled: false,
                direct_send_success: false,
                send_count: 0,
                last_send_timestamp: None,
                sent_output_hashes: vec![],
            },
            &cipher,
        )
        .unwrap();

        OutboundTransactionSql::try_from(outbound_tx1.clone(), &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();
        outbound_tx2.commit(&mut conn).unwrap();

        let outbound_txs = OutboundTransactionSql::index_by_cancelled(&mut conn, false).unwrap();
        assert_eq!(outbound_txs.len(), 2);

        let returned_outbound_tx = OutboundTransaction::try_from(
            OutboundTransactionSql::find_by_cancelled(1u64.into(), false, &mut conn).unwrap(),
            &cipher,
        )
        .unwrap();

        assert_eq!(returned_outbound_tx, outbound_tx1);
        assert_eq!(
            OutboundTransactionSql::try_from(returned_outbound_tx, &cipher)
                .unwrap()
                .decrypt(&cipher)
                .unwrap(),
            OutboundTransactionSql::try_from(outbound_tx1.clone(), &cipher)
                .unwrap()
                .decrypt(&cipher)
                .unwrap()
        );

        let receiver_test_params = TestParams::new(&key_manager);
        let output = create_wallet_output_with_data(
            script!(Nop).unwrap(),
            OutputFeatures::default(),
            &receiver_test_params,
            MicroMinotari::from(100_000),
            &key_manager,
        )
        .unwrap();

        let source_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        builder
            .add_recipient(
                source_address.clone(),
                output,
                receiver_test_params.sender_offset_key_id,
                None,
            )
            .unwrap();
        let inbound_tx1 = InboundTransaction {
            tx_id: 2u64.into(),
            source_address: source_address.clone(),
            amount,
            receiver_protocol: ReceiverTransactionProtocol::new_placeholder(),
            status: LegacyTransactionStatus::Pending,
            payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
            timestamp: Utc::now(),
            cancelled: false,
            direct_send_success: false,
            send_count: 0,
            last_send_timestamp: None,
            received_output_hashes: vec![],
        };
        let inbound_tx2 = InboundTransaction {
            tx_id: 3u64.into(),
            source_address,
            amount,
            receiver_protocol: ReceiverTransactionProtocol::new_placeholder(),
            status: LegacyTransactionStatus::Pending,
            payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
            timestamp: Utc::now(),
            cancelled: false,
            direct_send_success: false,
            send_count: 0,
            last_send_timestamp: None,
            received_output_hashes: vec![],
        };

        InboundTransactionSql::try_from(inbound_tx1.clone(), &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();
        InboundTransactionSql::try_from(inbound_tx2, &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();

        let inbound_txs = InboundTransactionSql::index_by_cancelled(&mut conn, false).unwrap();
        assert_eq!(inbound_txs.len(), 2);

        let returned_inbound_tx = InboundTransaction::try_from(
            InboundTransactionSql::find_by_cancelled(2u64.into(), false, &mut conn).unwrap(),
            &cipher,
        )
        .unwrap();
        assert_eq!(
            InboundTransactionSql::try_from(returned_inbound_tx, &cipher)
                .unwrap()
                .decrypt(&cipher)
                .unwrap(),
            InboundTransactionSql::try_from(inbound_tx1.clone(), &cipher)
                .unwrap()
                .decrypt(&cipher)
                .unwrap()
        );

        let tx = Transaction::new(
            vec![],
            vec![],
            vec![],
            PrivateKey::random(&mut rand::rng()),
            PrivateKey::random(&mut rand::rng()),
        );
        let source_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let destination_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let completed_tx1 = CompletedTransaction {
            tx_id: 2u64.into(),
            source_address,
            destination_address,
            amount,
            fee: MicroMinotari::from(100),
            transaction: tx.clone(),
            status: LegacyTransactionStatus::MinedUnconfirmed,
            timestamp: Utc::now(),
            cancelled: None,
            direction: TransactionDirection::Unknown,
            send_count: 0,
            last_send_timestamp: None,
            sent_output_hashes: vec![],
            received_output_hashes: vec![],
            change_output_hashes: vec![],
            transaction_signature: tx
                .first_kernel_excess_sig()
                .unwrap_or(&CompressedSignature::default())
                .clone(),
            mined_height: None,
            mined_in_block: None,
            mined_timestamp: None,
            payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
            lock_height: 0,
            rejection_reason: None,
            source_address_claimed: false,
        };
        let source_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let destination_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let completed_tx2 = CompletedTransaction {
            tx_id: 3u64.into(),
            source_address,
            destination_address,
            amount,
            fee: MicroMinotari::from(100),
            transaction: tx.clone(),
            status: LegacyTransactionStatus::Broadcast,
            timestamp: Utc::now(),
            cancelled: None,
            direction: TransactionDirection::Unknown,
            send_count: 0,
            last_send_timestamp: None,
            sent_output_hashes: vec![],
            received_output_hashes: vec![],
            change_output_hashes: vec![],
            transaction_signature: tx
                .first_kernel_excess_sig()
                .unwrap_or(&CompressedSignature::default())
                .clone(),
            mined_height: None,
            mined_in_block: None,
            mined_timestamp: None,
            payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
            lock_height: 0,
            rejection_reason: None,
            source_address_claimed: false,
        };

        CompletedTransactionSql::try_from(completed_tx1.clone(), &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();
        assert!(
            CompletedTransactionSql::try_from(completed_tx1.clone(), &cipher)
                .unwrap()
                .commit(&mut conn)
                .is_err()
        );

        CompletedTransactionSql::try_from(completed_tx2, &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();

        let completed_txs = CompletedTransactionSql::index_by_cancelled(&mut conn, false, 0).unwrap();
        assert_eq!(completed_txs.len(), 2);

        let returned_completed_tx = CompletedTransaction::try_from(
            CompletedTransactionSql::find_by_cancelled(2u64.into(), false, &mut conn).unwrap(),
            &cipher,
            &mut conn,
        )
        .unwrap();
        assert_eq!(
            CompletedTransactionSql::try_from(returned_completed_tx, &cipher)
                .unwrap()
                .decrypt(&cipher)
                .unwrap(),
            CompletedTransactionSql::try_from(completed_tx1.clone(), &cipher)
                .unwrap()
                .decrypt(&cipher)
                .unwrap()
        );

        assert!(InboundTransactionSql::find_by_cancelled(inbound_tx1.tx_id, false, &mut conn).is_ok());
        InboundTransactionSql::try_from(inbound_tx1.clone(), &cipher)
            .unwrap()
            .delete(&mut conn)
            .unwrap();
        assert!(
            InboundTransactionSql::try_from(inbound_tx1.clone(), &cipher)
                .unwrap()
                .delete(&mut conn)
                .is_err()
        );
        assert!(InboundTransactionSql::find_by_cancelled(inbound_tx1.tx_id, false, &mut conn).is_err());

        assert!(OutboundTransactionSql::find_by_cancelled(inbound_tx1.tx_id, false, &mut conn).is_ok());
        OutboundTransactionSql::try_from(outbound_tx1.clone(), &cipher)
            .unwrap()
            .delete(&mut conn)
            .unwrap();
        assert!(
            OutboundTransactionSql::try_from(outbound_tx1.clone(), &cipher)
                .unwrap()
                .delete(&mut conn)
                .is_err()
        );
        assert!(OutboundTransactionSql::find_by_cancelled(outbound_tx1.tx_id, false, &mut conn).is_err());

        assert!(CompletedTransactionSql::find_by_cancelled(completed_tx1.tx_id, false, &mut conn).is_ok());
        CompletedTransactionSql::try_from(completed_tx1.clone(), &cipher)
            .unwrap()
            .delete(&mut conn)
            .unwrap();
        assert!(
            CompletedTransactionSql::try_from(completed_tx1.clone(), &cipher)
                .unwrap()
                .delete(&mut conn)
                .is_err()
        );
        assert!(CompletedTransactionSql::find_by_cancelled(completed_tx1.tx_id, false, &mut conn).is_err());

        InboundTransactionSql::try_from(inbound_tx1.clone(), &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();

        assert!(InboundTransactionSql::find_by_cancelled(inbound_tx1.tx_id, true, &mut conn).is_err());
        InboundTransactionSql::find_and_set_cancelled(inbound_tx1.tx_id, true, &mut conn).unwrap();
        assert!(InboundTransactionSql::find_by_cancelled(inbound_tx1.tx_id, false, &mut conn).is_err());
        assert!(InboundTransactionSql::find_by_cancelled(inbound_tx1.tx_id, true, &mut conn).is_ok());
        InboundTransactionSql::find_and_set_cancelled(inbound_tx1.tx_id, false, &mut conn).unwrap();
        assert!(InboundTransactionSql::find_by_cancelled(inbound_tx1.tx_id, true, &mut conn).is_err());
        assert!(InboundTransactionSql::find_by_cancelled(inbound_tx1.tx_id, false, &mut conn).is_ok());
        OutboundTransactionSql::try_from(outbound_tx1.clone(), &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();

        assert!(OutboundTransactionSql::find_by_cancelled(outbound_tx1.tx_id, true, &mut conn).is_err());
        OutboundTransactionSql::find_and_set_cancelled(outbound_tx1.tx_id, true, &mut conn).unwrap();
        assert!(OutboundTransactionSql::find_by_cancelled(outbound_tx1.tx_id, false, &mut conn).is_err());
        assert!(OutboundTransactionSql::find_by_cancelled(outbound_tx1.tx_id, true, &mut conn).is_ok());
        OutboundTransactionSql::find_and_set_cancelled(outbound_tx1.tx_id, false, &mut conn).unwrap();
        assert!(OutboundTransactionSql::find_by_cancelled(outbound_tx1.tx_id, true, &mut conn).is_err());
        assert!(OutboundTransactionSql::find_by_cancelled(outbound_tx1.tx_id, false, &mut conn).is_ok());

        CompletedTransactionSql::try_from(completed_tx1.clone(), &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();

        assert!(CompletedTransactionSql::find_by_cancelled(completed_tx1.tx_id, true, &mut conn).is_err());
        CompletedTransactionSql::try_from(completed_tx1.clone(), &cipher)
            .unwrap()
            .update(
                UpdateCompletedTransactionSql {
                    cancelled: Some(Some(TxCancellationReason::Unknown as i32)),
                    status: Some(LegacyTransactionStatus::Rejected as i32),
                    ..Default::default()
                },
                &mut conn,
            )
            .unwrap();
        assert!(CompletedTransactionSql::find_by_cancelled(completed_tx1.tx_id, false, &mut conn).is_err());
        assert!(CompletedTransactionSql::find_by_cancelled(completed_tx1.tx_id, true, &mut conn).is_ok());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn test_encryption_crud() {
        let db_name = format!("{}.sqlite3", string(8).as_str());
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

        let mut key = [0u8; size_of::<Key>()];
        rand::rng().fill_bytes(&mut key);
        let key_ga = Key::from_slice(&key);
        let cipher = XChaCha20Poly1305::new(key_ga);

        let source_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let inbound_tx = InboundTransaction {
            tx_id: 1u64.into(),
            source_address,
            amount: MicroMinotari::from(100),
            receiver_protocol: ReceiverTransactionProtocol::new_placeholder(),
            status: LegacyTransactionStatus::Pending,
            payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
            timestamp: Utc::now(),
            cancelled: false,
            direct_send_success: false,
            send_count: 0,
            last_send_timestamp: None,
            received_output_hashes: vec![],
        };
        let inbound_tx_sql = InboundTransactionSql::try_from(inbound_tx.clone(), &cipher).unwrap();
        inbound_tx_sql.commit(&mut conn).unwrap();
        let inbound_tx_sql = inbound_tx_sql.encrypt(&cipher).unwrap();
        inbound_tx_sql.update_encryption(&mut conn).unwrap();
        let db_inbound_tx = InboundTransactionSql::find_by_cancelled(1u64.into(), false, &mut conn).unwrap();
        let db_inbound_tx = db_inbound_tx.decrypt(&cipher).unwrap();
        let decrypted_inbound_tx = InboundTransaction::try_from(db_inbound_tx, &cipher).unwrap();
        assert_eq!(inbound_tx, decrypted_inbound_tx);

        let destination_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let outbound_tx = OutboundTransaction {
            tx_id: 2u64.into(),
            destination_address,
            amount: MicroMinotari::from(100),
            fee: MicroMinotari::from(10),
            sender_protocol: SenderTransactionProtocol::new_placeholder(),
            status: LegacyTransactionStatus::Pending,
            payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
            timestamp: Utc::now(),
            cancelled: false,
            direct_send_success: false,
            send_count: 0,
            last_send_timestamp: None,
            sent_output_hashes: vec![],
        };

        let outbound_tx_sql = OutboundTransactionSql::try_from(outbound_tx.clone(), &cipher).unwrap();
        outbound_tx_sql.commit(&mut conn).unwrap();
        let outbound_tx_sql = outbound_tx_sql.encrypt(&cipher).unwrap();
        outbound_tx_sql.update_encryption(&mut conn).unwrap();
        let db_outbound_tx = OutboundTransactionSql::find_by_cancelled(2u64.into(), false, &mut conn).unwrap();
        let db_outbound_tx = db_outbound_tx.decrypt(&cipher).unwrap();
        let decrypted_outbound_tx = OutboundTransaction::try_from(db_outbound_tx, &cipher).unwrap();
        assert_eq!(outbound_tx, decrypted_outbound_tx);

        let source_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let destination_address = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap();
        let completed_tx = CompletedTransaction {
            tx_id: 3u64.into(),
            source_address,
            destination_address,
            amount: MicroMinotari::from(100),
            fee: MicroMinotari::from(100),
            transaction: Transaction::new(
                vec![],
                vec![],
                vec![],
                PrivateKey::random(&mut rand::rng()),
                PrivateKey::random(&mut rand::rng()),
            ),
            status: LegacyTransactionStatus::MinedUnconfirmed,
            timestamp: Utc::now(),
            cancelled: None,
            direction: TransactionDirection::Unknown,
            send_count: 0,
            last_send_timestamp: None,
            sent_output_hashes: vec![],
            received_output_hashes: vec![],
            change_output_hashes: vec![],
            transaction_signature: CompressedSignature::default(),
            mined_height: None,
            mined_in_block: None,
            mined_timestamp: None,
            payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
            lock_height: 0,
            rejection_reason: None,
            source_address_claimed: false,
        };

        let completed_tx_sql = CompletedTransactionSql::try_from(completed_tx.clone(), &cipher).unwrap();
        completed_tx_sql.commit(&mut conn).unwrap();
        let completed_tx_sql = completed_tx_sql.encrypt(&cipher).unwrap();
        completed_tx_sql.update_encryption(&mut conn).unwrap();
        let db_completed_tx = CompletedTransactionSql::find_by_cancelled(3u64.into(), false, &mut conn).unwrap();
        let db_completed_tx = db_completed_tx.decrypt(&cipher).unwrap();
        let decrypted_completed_tx = CompletedTransaction::try_from(db_completed_tx, &cipher, &mut conn).unwrap();
        assert_eq!(completed_tx, decrypted_completed_tx);
        assert!(!decrypted_completed_tx.source_address_claimed);
    }

    fn migrated_connection() -> SqliteConnection {
        const MIGRATIONS: EmbeddedMigrations = embed_migrations!("./migrations");
        let mut conn = SqliteConnection::establish(":memory:").unwrap();
        conn.run_pending_migrations(MIGRATIONS).unwrap();
        conn
    }

    fn random_cipher() -> XChaCha20Poly1305 {
        let mut key = [0u8; size_of::<Key>()];
        rand::rng().fill_bytes(&mut key);
        XChaCha20Poly1305::new(Key::from_slice(&key))
    }

    fn completed_tx_with_hashes(tx_id: u64, sent: Vec<FixedHash>, received: Vec<FixedHash>) -> CompletedTransaction {
        CompletedTransaction {
            tx_id: tx_id.into(),
            source_address: TariAddress::default(),
            destination_address: TariAddress::default(),
            amount: MicroMinotari::from(100),
            fee: MicroMinotari::from(1),
            transaction: Transaction::new(vec![], vec![], vec![], PrivateKey::default(), PrivateKey::default()),
            status: LegacyTransactionStatus::Completed,
            timestamp: Utc::now(),
            cancelled: None,
            direction: TransactionDirection::Inbound,
            send_count: 0,
            last_send_timestamp: None,
            sent_output_hashes: sent,
            received_output_hashes: received,
            change_output_hashes: vec![],
            transaction_signature: CompressedSignature::default(),
            mined_height: None,
            mined_in_block: None,
            mined_timestamp: None,
            payment_id: MemoField::new_empty(),
            lock_height: 0,
            rejection_reason: None,
            source_address_claimed: false,
        }
    }

    #[test]
    fn completed_transaction_round_trips_source_address_claimed() {
        let mut conn = migrated_connection();
        let cipher = random_cipher();
        let mut completed_tx = completed_tx_with_hashes(1, vec![], vec![]);
        completed_tx.source_address_claimed = true;

        CompletedTransactionSql::try_from(completed_tx.clone(), &cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();
        let row = CompletedTransactionSql::find(1u64.into(), &mut conn).unwrap();
        let read_back = CompletedTransaction::try_from(row, &cipher, &mut conn).unwrap();
        assert!(read_back.source_address_claimed);
        assert_eq!(read_back, completed_tx);
    }

    /// Transactions A (tx_id 1) receiving output `h` and B (tx_id 2) listing `h` as sent, both mined. Returns `h`
    /// and A's payref for it.
    fn mine_a_then_b_sharing_an_output(conn: &mut SqliteConnection) -> (FixedHash, Vec<u8>) {
        let cipher = random_cipher();
        let h = FixedHash::from([1u8; 32]);
        for tx in [
            completed_tx_with_hashes(1, vec![], vec![h]),
            completed_tx_with_hashes(2, vec![h], vec![]),
        ] {
            CompletedTransactionSql::try_from(tx, &cipher)
                .unwrap()
                .commit(conn)
                .unwrap();
        }
        let block_a = FixedHash::from([10u8; 32]);
        let block_b = FixedHash::from([11u8; 32]);
        CompletedTransactionSql::update_mined_height(
            1u64.into(),
            LegacyTransactionStatus::MinedUnconfirmed,
            10,
            block_a,
            1_700_000_000,
            conn,
        )
        .unwrap();
        CompletedTransactionSql::update_mined_height(
            2u64.into(),
            LegacyTransactionStatus::MinedUnconfirmed,
            11,
            block_b,
            1_700_000_100,
            conn,
        )
        .unwrap();
        (h, generate_payment_reference(&block_a, &h).to_vec())
    }

    #[test]
    fn payref_row_keeps_its_owning_transaction() {
        let mut conn = migrated_connection();
        let (h, payref_a) = mine_a_then_b_sharing_an_output(&mut conn);

        let row = PayrefSql::find_by_payref(&payref_a, &mut conn).unwrap().unwrap();
        assert_eq!(row.tx_id, 1);
        assert_eq!(row.output_hash, h.to_vec());
        assert!(PayrefSql::find_all_by_tx_id(2u64.into(), &mut conn).unwrap().is_empty());

        let written = PayrefSql {
            output_hash: h.to_vec(),
            payref: generate_payment_reference(&FixedHash::from([11u8; 32]), &h).to_vec(),
            tx_id: 2,
        }
        .commit_or_update(&mut conn)
        .unwrap();
        assert!(!written);
        let row = PayrefSql::find_by_payref(&payref_a, &mut conn).unwrap().unwrap();
        assert_eq!(row.tx_id, 1);
    }

    #[test]
    fn unmining_a_transaction_only_removes_its_own_payrefs() {
        let mut conn = migrated_connection();
        let (_, payref_a) = mine_a_then_b_sharing_an_output(&mut conn);

        CompletedTransactionSql::set_as_unmined(2u64.into(), &mut conn).unwrap();
        let row = PayrefSql::find_by_payref(&payref_a, &mut conn).unwrap().unwrap();
        assert_eq!(row.tx_id, 1);

        CompletedTransactionSql::set_as_unmined(1u64.into(), &mut conn).unwrap();
        assert!(PayrefSql::find_by_payref(&payref_a, &mut conn).unwrap().is_none());
    }

    /// Re-mining tx 2 must give it the output `h` that tx 1 held.
    fn assert_b_takes_the_output(h: FixedHash, conn: &mut SqliteConnection) {
        let block_c = FixedHash::from([12u8; 32]);
        CompletedTransactionSql::update_mined_height(
            2u64.into(),
            LegacyTransactionStatus::MinedUnconfirmed,
            12,
            block_c,
            1_700_000_200,
            conn,
        )
        .unwrap();
        let payref_b = generate_payment_reference(&block_c, &h).to_vec();
        let row = PayrefSql::find_by_payref(&payref_b, conn).unwrap().unwrap();
        assert_eq!(row.tx_id, 2);
    }

    #[test]
    fn sticky_cancellations_match_is_sticky() {
        for code in 0..=11u32 {
            let reason = crate::transaction_service::storage::models::TxCancellationReason::try_from(code).unwrap();
            assert_eq!(
                super::STICKY_CANCELLATIONS.contains(&(code as i32)),
                reason.is_sticky(),
                "{reason}"
            );
        }
    }

    #[test]
    fn rejecting_a_transaction_releases_its_payrefs() {
        let mut conn = migrated_connection();
        let (h, payref_a) = mine_a_then_b_sharing_an_output(&mut conn);
        CompletedTransactionSql::reject_completed_transaction(
            1u64.into(),
            crate::transaction_service::storage::models::TxCancellationReason::InvalidEncryptedValue,
            None,
            &mut conn,
        )
        .unwrap();

        assert!(PayrefSql::find_by_payref(&payref_a, &mut conn).unwrap().is_none());
        assert_eq!(
            super::PayrefHistorySql::find_by_payref(&payref_a, &mut conn)
                .unwrap()
                .len(),
            1,
            "the released PayRef is archived"
        );
        assert_b_takes_the_output(h, &mut conn);
    }

    #[test]
    fn unmining_a_cancelled_transaction_releases_its_payrefs() {
        use diesel::{ExpressionMethods, QueryDsl};

        let mut conn = migrated_connection();
        let (h, payref_a) = mine_a_then_b_sharing_an_output(&mut conn);
        // A row rejected before rejection released PayRefs: sticky-cancelled, still holding its PayRef
        diesel::update(
            crate::schema::completed_transactions::table.filter(crate::schema::completed_transactions::tx_id.eq(1i64)),
        )
        .set(crate::schema::completed_transactions::cancelled.eq(Some(super::STICKY_CANCELLATIONS[0])))
        .execute(&mut conn)
        .unwrap();
        assert!(PayrefSql::find_by_payref(&payref_a, &mut conn).unwrap().is_some());

        // The sticky-cancelled row is left as it is, but it no longer holds the PayRef
        CompletedTransactionSql::set_as_unmined(1u64.into(), &mut conn).unwrap();
        assert!(PayrefSql::find_by_payref(&payref_a, &mut conn).unwrap().is_none());
        assert_eq!(
            super::PayrefHistorySql::find_by_payref(&payref_a, &mut conn)
                .unwrap()
                .len(),
            1,
            "the released PayRef is archived"
        );
        let row = CompletedTransactionSql::find(1u64.into(), &mut conn).unwrap();
        assert!(super::is_sticky_cancellation(row.cancelled));
        assert_b_takes_the_output(h, &mut conn);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn test_transaction_db_values_must_be_encrypted() {
        let db_name = format!("{}.sqlite3", string(8).as_str());
        let temp_dir = tempdir().unwrap();
        let db_folder = temp_dir.path().to_str().unwrap().to_string();
        let db_path = format!("{db_folder}/{db_name}");

        const MIGRATIONS: EmbeddedMigrations = embed_migrations!("./migrations");

        let mut pool = SqliteConnectionPool::new(db_path.clone(), 1, DbProfile::KeyMaterial).unwrap();
        pool.create_pool()
            .unwrap_or_else(|_| panic!("Error connecting to {db_path}"));

        let mut key = [0u8; size_of::<Key>()];
        rand::rng().fill_bytes(&mut key);
        let key_ga = Key::from_slice(&key);
        let cipher = XChaCha20Poly1305::new(key_ga);

        // Note: For this test the connection pool is setup with a pool size of one; the pooled connection must go out
        // of scope to be released once obtained otherwise subsequent calls to obtain a pooled connection will fail .
        {
            let mut conn = pool
                .get_pooled_connection()
                .unwrap_or_else(|_| panic!("Error connecting to {db_path}"));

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

            let source_address = TariAddress::new_dual_address_with_default_features(
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                Network::LocalNet,
            )
            .unwrap();
            let inbound_tx = InboundTransaction {
                tx_id: 1u64.into(),
                source_address,
                amount: MicroMinotari::from(100),
                receiver_protocol: ReceiverTransactionProtocol::new_placeholder(),
                status: LegacyTransactionStatus::Pending,
                payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
                timestamp: Utc::now(),
                cancelled: false,
                direct_send_success: false,
                send_count: 0,
                last_send_timestamp: None,
                received_output_hashes: vec![],
            };
            let inbound_tx_sql = InboundTransactionSql::try_from(inbound_tx, &cipher).unwrap();

            inbound_tx_sql.commit(&mut conn).unwrap();

            let destination_address = TariAddress::new_dual_address_with_default_features(
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                Network::LocalNet,
            )
            .unwrap();
            let outbound_tx = OutboundTransaction {
                tx_id: 2u64.into(),
                destination_address,
                amount: MicroMinotari::from(100),
                fee: MicroMinotari::from(10),
                sender_protocol: SenderTransactionProtocol::new_placeholder(),
                status: LegacyTransactionStatus::Pending,
                payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
                timestamp: Utc::now(),
                cancelled: false,
                direct_send_success: false,
                send_count: 0,
                last_send_timestamp: None,
                sent_output_hashes: vec![],
            };
            let outbound_tx_sql = OutboundTransactionSql::try_from(outbound_tx, &cipher).unwrap();

            outbound_tx_sql.commit(&mut conn).unwrap();

            let source_address = TariAddress::new_dual_address_with_default_features(
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                Network::LocalNet,
            )
            .unwrap();
            let destination_address = TariAddress::new_dual_address_with_default_features(
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                Network::LocalNet,
            )
            .unwrap();
            let completed_tx = CompletedTransaction {
                tx_id: 3u64.into(),
                source_address,
                destination_address,
                amount: MicroMinotari::from(100),
                fee: MicroMinotari::from(100),
                transaction: Transaction::new(
                    vec![],
                    vec![],
                    vec![],
                    PrivateKey::random(&mut rand::rng()),
                    PrivateKey::random(&mut rand::rng()),
                ),
                status: LegacyTransactionStatus::MinedUnconfirmed,
                timestamp: Utc::now(),
                cancelled: None,
                direction: TransactionDirection::Unknown,
                send_count: 0,
                last_send_timestamp: None,
                sent_output_hashes: vec![],
                received_output_hashes: vec![],
                change_output_hashes: vec![],
                transaction_signature: CompressedSignature::default(),
                mined_height: None,
                mined_in_block: None,
                mined_timestamp: None,
                payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
                lock_height: 0,
                rejection_reason: None,
                source_address_claimed: false,
            };
            let completed_tx_sql = CompletedTransactionSql::try_from(completed_tx, &cipher).unwrap();

            completed_tx_sql.commit(&mut conn).unwrap();
        }

        let connection = WalletDbConnection::new(pool, None);

        let db2 = TransactionServiceSqliteDatabase::new(connection.clone(), cipher);

        db2.fetch(&DbKey::PendingInboundTransactions).unwrap();

        assert!(db2.fetch(&DbKey::PendingInboundTransactions).is_ok());
        assert!(db2.fetch(&DbKey::PendingOutboundTransactions).is_ok());
        assert!(db2.fetch(&DbKey::CompletedTransactions(0)).is_ok());

        let mut key = [0u8; size_of::<Key>()];
        rand::rng().fill_bytes(&mut key);
        let key_ga = Key::from_slice(&key);
        let new_cipher = XChaCha20Poly1305::new(key_ga);

        let db3 = TransactionServiceSqliteDatabase::new(connection, new_cipher);
        assert!(db3.fetch(&DbKey::PendingInboundTransactions).is_err());
        assert!(db3.fetch(&DbKey::PendingOutboundTransactions).is_err());
        assert!(db3.fetch(&DbKey::CompletedTransactions(0)).is_err());
    }

    /// Opens a migrated wallet database with a single pooled connection.
    fn single_connection_wallet_db(dir: &std::path::Path) -> WalletDbConnection {
        const MIGRATIONS: EmbeddedMigrations = embed_migrations!("./migrations");
        let db_path = format!("{}/{}.sqlite3", dir.to_str().unwrap(), string(8));
        let mut pool = SqliteConnectionPool::new(db_path, 1, DbProfile::KeyMaterial).unwrap();
        pool.create_pool().unwrap();
        // The pooled connection must be dropped before reuse, as the pool size is one
        pool.get_pooled_connection()
            .unwrap()
            .run_pending_migrations(MIGRATIONS)
            .unwrap();
        WalletDbConnection::new(pool, None)
    }

    fn commit_completed(connection: &WalletDbConnection, cipher: &XChaCha20Poly1305, tx: CompletedTransaction) {
        let mut conn = connection.get_pooled_connection().unwrap();
        CompletedTransactionSql::try_from(tx, cipher)
            .unwrap()
            .commit(&mut conn)
            .unwrap();
    }

    /// Fails the AEAD check by zeroing the encrypted transaction
    const TAMPERED_CIPHERTEXT: &str = "transaction_protocol = zeroblob(length(transaction_protocol))";
    /// Fails address decoding
    const BAD_SOURCE_ADDRESS: &str = "source_address = x'0102'";

    fn corrupt_completed(connection: &WalletDbConnection, tx_id: u64, corruption: &str) {
        let mut conn = connection.get_pooled_connection().unwrap();
        sql_query(format!(
            "UPDATE completed_transactions SET {corruption} WHERE tx_id = {tx_id}"
        ))
        .execute(&mut conn)
        .unwrap();
    }

    fn mined_tx(tx_id: u64, height: u64) -> CompletedTransaction {
        let mut tx = completed_tx_with_hashes(tx_id, vec![], vec![]);
        tx.status = LegacyTransactionStatus::MinedConfirmed;
        tx.mined_height = Some(height);
        tx.mined_in_block = Some(FixedHash::from([1u8; 32]));
        tx
    }

    fn tx_ids(txs: &[CompletedTransaction]) -> Vec<u64> {
        let mut ids: Vec<u64> = txs.iter().map(|tx| tx.tx_id.as_u64()).collect();
        ids.sort();
        ids
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn undecodable_rows_are_skipped_in_lists() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        {
            let mut conn = connection.get_pooled_connection().unwrap();
            for tx_id in [1u64, 2] {
                let destination_address = TariAddress::new_dual_address_with_default_features(
                    CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                    CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                    Network::LocalNet,
                )
                .unwrap();
                let outbound_tx = OutboundTransaction {
                    tx_id: tx_id.into(),
                    destination_address,
                    amount: MicroMinotari::from(100),
                    fee: MicroMinotari::from(10),
                    sender_protocol: SenderTransactionProtocol::new_placeholder(),
                    status: LegacyTransactionStatus::Pending,
                    payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
                    timestamp: Utc::now(),
                    cancelled: false,
                    direct_send_success: false,
                    send_count: 0,
                    last_send_timestamp: None,
                    sent_output_hashes: vec![],
                };
                OutboundTransactionSql::try_from(outbound_tx, &cipher)
                    .unwrap()
                    .commit(&mut conn)
                    .unwrap();
            }
            // Make the second row undecodable
            sql_query("UPDATE outbound_transactions SET destination_address = x'0102' WHERE tx_id = 2")
                .execute(&mut conn)
                .unwrap();
        }

        // Completed: 3 is good, 4 and 5 are bad; newest first by timestamp
        for (tx_id, age) in [(3u64, 0i64), (4, 1), (5, 2)] {
            let mut tx = completed_tx_with_hashes(tx_id, vec![], vec![]);
            tx.timestamp = Utc::now() - chrono::TimeDelta::seconds(age);
            commit_completed(&connection, &cipher, tx);
        }
        corrupt_completed(&connection, 4, BAD_SOURCE_ADDRESS);
        corrupt_completed(&connection, 5, TAMPERED_CIPHERTEXT);
        // Cancelled: 6 is good, 7 is bad
        for tx_id in [6u64, 7] {
            let mut tx = completed_tx_with_hashes(tx_id, vec![], vec![]);
            tx.status = LegacyTransactionStatus::Rejected;
            tx.cancelled = Some(TxCancellationReason::UserCancelled);
            commit_completed(&connection, &cipher, tx);
        }
        corrupt_completed(&connection, 7, TAMPERED_CIPHERTEXT);

        let db = TransactionServiceSqliteDatabase::new(connection.clone(), cipher);
        match db.fetch(&DbKey::PendingOutboundTransactions).unwrap() {
            Some(DbValue::PendingOutboundTransactions(txs)) => {
                assert_eq!(txs.iter().map(|tx| tx.tx_id).collect::<Vec<_>>(), vec![TxId::from(
                    1u64
                )]);
            },
            other => panic!("Unexpected value: {other:?}"),
        }
        match db.fetch(&DbKey::CompletedTransactions(0)).unwrap() {
            Some(DbValue::CompletedTransactions(txs)) => assert_eq!(tx_ids(&txs), vec![3]),
            other => panic!("Unexpected value: {other:?}"),
        }
        match db.fetch(&DbKey::CancelledCompletedTransactions(0)).unwrap() {
            Some(DbValue::CompletedTransactions(txs)) => assert_eq!(tx_ids(&txs), vec![6]),
            other => panic!("Unexpected value: {other:?}"),
        }
        assert_eq!(tx_ids(&db.get_transactions_to_be_broadcast().unwrap()), vec![3]);
        assert_eq!(db.fetch_last_mined_transaction().unwrap(), None);

        // Pages are row based, so a page with a skipped row comes back short
        let completed_only = Some(1u64 << (LegacyTransactionStatus::Completed as u64));
        assert_eq!(
            tx_ids(&db.find_completed_transactions_paginated(0, 2, completed_only).unwrap()),
            vec![3]
        );
        // A page whose only row is bad is still an error
        assert!(db.find_completed_transactions_paginated(2, 2, completed_only).is_err());

        // Fetching an undecodable row on its own is still an error
        assert!(db.fetch(&DbKey::AnyTransaction(2u64.into())).is_err());
        assert!(db.fetch(&DbKey::AnyTransaction(1u64.into())).unwrap().is_some());
        assert!(db.fetch(&DbKey::CompletedTransaction(4u64.into())).is_err());
        assert!(db.fetch(&DbKey::AnyTransaction(5u64.into())).is_err());
        assert!(db.fetch_any_cancelled_transaction(7u64.into()).is_err());
        assert!(db.fetch(&DbKey::CompletedTransaction(3u64.into())).unwrap().is_some());

        // A lookup whose only rows do not decode (and do not fail to decrypt) is an error, not "nothing found"
        match db.find_completed_transactions_paginated(1, 1, completed_only) {
            Err(crate::transaction_service::error::TransactionStorageError::UndecodableRows { skipped: 1 }) => {},
            other => panic!("Unexpected result: {other:?}"),
        }
        {
            let mut conn = connection.get_pooled_connection().unwrap();
            sql_query("UPDATE completed_transactions SET mined_height = 999 WHERE tx_id = 4")
                .execute(&mut conn)
                .unwrap();
        }
        match db.find_completed_transactions_filter_payment_id_block_hash(None, None, Some(999), 0) {
            Err(crate::transaction_service::error::TransactionStorageError::UndecodableRows { skipped: 1 }) => {},
            other => panic!("Unexpected result: {other:?}"),
        }
        assert!(
            db.find_completed_transactions_filter_payment_id_block_hash(None, None, Some(1000), 0)
                .unwrap()
                .is_empty()
        );
        {
            let mut conn = connection.get_pooled_connection().unwrap();
            sql_query("UPDATE completed_transactions SET mined_height = 999 WHERE tx_id = 3")
                .execute(&mut conn)
                .unwrap();
        }
        // A keyed lookup reports any match that did not decode, even when another did
        match db.find_completed_transactions_filter_payment_id_block_hash(None, None, Some(999), 0) {
            Err(crate::transaction_service::error::TransactionStorageError::UndecodableRows { skipped: 1 }) => {},
            other => panic!("Unexpected result: {other:?}"),
        }

        // The same rows, all undecodable without a decryption failure: a list is empty, a lookup is an error
        corrupt_completed(&connection, 3, BAD_SOURCE_ADDRESS);
        match db.fetch(&DbKey::CompletedTransactions(2)).unwrap() {
            Some(DbValue::CompletedTransactions(txs)) => assert!(txs.is_empty()),
            other => panic!("Unexpected value: {other:?}"),
        }
        match db.find_completed_transactions_paginated(0, 2, completed_only) {
            Err(crate::transaction_service::error::TransactionStorageError::UndecodableRows { skipped: 2 }) => {},
            other => panic!("Unexpected result: {other:?}"),
        }

        // When every row is undecodable but none fails to decrypt, the list is empty
        {
            let mut conn = connection.get_pooled_connection().unwrap();
            sql_query("UPDATE outbound_transactions SET destination_address = x'0102' WHERE tx_id = 1")
                .execute(&mut conn)
                .unwrap();
        }
        match db.fetch(&DbKey::PendingOutboundTransactions).unwrap() {
            Some(DbValue::PendingOutboundTransactions(txs)) => assert!(txs.is_empty()),
            other => panic!("Unexpected value: {other:?}"),
        }
        // ...and the same for the cancelled list
        {
            let mut conn = connection.get_pooled_connection().unwrap();
            sql_query("UPDATE outbound_transactions SET cancelled = 1")
                .execute(&mut conn)
                .unwrap();
        }
        match db.fetch(&DbKey::CancelledPendingOutboundTransactions).unwrap() {
            Some(DbValue::PendingOutboundTransactions(txs)) => assert!(txs.is_empty()),
            other => panic!("Unexpected value: {other:?}"),
        }
        // A row that fails to decrypt, with nothing decoded, points to a wrong key and is an error
        {
            let mut conn = connection.get_pooled_connection().unwrap();
            sql_query("UPDATE outbound_transactions SET sender_protocol = x'00' WHERE tx_id = 1")
                .execute(&mut conn)
                .unwrap();
        }
        assert!(db.fetch(&DbKey::CancelledPendingOutboundTransactions).is_err());
        // When every row is undecodable and one fails to decrypt, the list is an error, not empty
        corrupt_completed(&connection, 3, BAD_SOURCE_ADDRESS);
        assert!(db.fetch(&DbKey::CompletedTransactions(0)).is_err());
        assert!(db.get_transactions_to_be_broadcast().is_err());
        corrupt_completed(&connection, 6, BAD_SOURCE_ADDRESS);
        assert!(db.fetch(&DbKey::CancelledCompletedTransactions(0)).is_err());
    }

    #[test]
    fn a_payref_whose_transaction_does_not_decode_is_undecodable_rows() {
        use super::CompletedTransactionConversionError;
        use crate::transaction_service::error::TransactionStorageError;

        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();
        for tx_id in [1u8, 2, 3] {
            commit_completed(
                &connection,
                &cipher,
                completed_tx_with_hashes(u64::from(tx_id), vec![], vec![]),
            );
            let mut conn = connection.get_pooled_connection().unwrap();
            PayrefSql {
                output_hash: vec![tx_id; 32],
                tx_id: i64::from(tx_id),
                payref: vec![tx_id; 32],
            }
            .commit_or_update(&mut conn)
            .unwrap();
        }
        corrupt_completed(&connection, 2, BAD_SOURCE_ADDRESS);
        corrupt_completed(&connection, 3, TAMPERED_CIPHERTEXT);
        let db = TransactionServiceSqliteDatabase::new(connection, cipher);
        let payref = |byte: u8| FixedHash::from([byte; 32]);

        assert_eq!(
            db.get_transaction_with_payref(&payref(1)).unwrap().unwrap().tx_id,
            TxId::from(1u64)
        );
        match db.get_transaction_with_payref(&payref(2)) {
            Err(TransactionStorageError::UndecodableRows { skipped: 1 }) => {},
            other => panic!("Unexpected result: {other:?}"),
        }
        // A decryption failure is reported as such, not as an undecodable row
        match db.get_transaction_with_payref(&payref(3)) {
            Err(TransactionStorageError::CompletedConversionError(CompletedTransactionConversionError::AeadError(
                _,
            ))) => {},
            other => panic!("Unexpected result: {other:?}"),
        }
        assert!(db.get_transaction_with_payref(&payref(4)).unwrap().is_none());
    }

    #[test]
    fn undecodable_row_in_one_detected_category_does_not_hide_the_others() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        // The coinbase is the only row in its category and is bad
        for (tx_id, status) in [
            (10u64, LegacyTransactionStatus::OneSidedUnconfirmed),
            (11, LegacyTransactionStatus::CoinbaseUnconfirmed),
            (12, LegacyTransactionStatus::OneSidedConfirmedLocked),
        ] {
            let mut tx = completed_tx_with_hashes(tx_id, vec![], vec![]);
            tx.status = status;
            commit_completed(&connection, &cipher, tx);
        }
        corrupt_completed(&connection, 11, TAMPERED_CIPHERTEXT);

        let db = TransactionServiceSqliteDatabase::new(connection.clone(), cipher);
        assert_eq!(tx_ids(&db.fetch_unconfirmed_detected_transactions().unwrap()), vec![
            10, 12
        ]);

        // When every row is undecodable it is an error
        corrupt_completed(&connection, 10, BAD_SOURCE_ADDRESS);
        corrupt_completed(&connection, 12, TAMPERED_CIPHERTEXT);
        assert!(db.fetch_unconfirmed_detected_transactions().is_err());
    }

    #[test]
    fn last_mined_transaction_skips_undecodable_rows() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        commit_completed(&connection, &cipher, mined_tx(20, 100));
        commit_completed(&connection, &cipher, mined_tx(21, 200));
        corrupt_completed(&connection, 21, TAMPERED_CIPHERTEXT);

        let db = TransactionServiceSqliteDatabase::new(connection.clone(), cipher);
        let last_mined = db.fetch_last_mined_transaction().unwrap().unwrap();
        assert_eq!(last_mined.tx_id, TxId::from(20u64));

        corrupt_completed(&connection, 20, BAD_SOURCE_ADDRESS);
        assert!(db.fetch_last_mined_transaction().is_err());
    }

    #[test]
    fn undecodable_row_in_one_confirmed_detected_query_does_not_hide_the_other() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        // 40 is the only one-sided row in range and is bad; 42 is good but below the height
        for (tx_id, status, height) in [
            (40u64, LegacyTransactionStatus::OneSidedConfirmed, 100u64),
            (41, LegacyTransactionStatus::CoinbaseConfirmed, 100),
            (42, LegacyTransactionStatus::OneSidedConfirmed, 10),
        ] {
            let mut tx = mined_tx(tx_id, height);
            tx.status = status;
            commit_completed(&connection, &cipher, tx);
        }
        corrupt_completed(&connection, 40, TAMPERED_CIPHERTEXT);

        let db = TransactionServiceSqliteDatabase::new(connection.clone(), cipher);
        assert_eq!(
            tx_ids(&db.fetch_confirmed_detected_transactions_from_height(50).unwrap()),
            vec![41]
        );

        // When every row in range is undecodable it is an error
        corrupt_completed(&connection, 41, BAD_SOURCE_ADDRESS);
        assert!(db.fetch_confirmed_detected_transactions_from_height(50).is_err());
    }

    #[test]
    fn unconfirmed_transactions_info_skips_undecodable_rows() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        // Rows that pass the query filter: a kernel signature, unmined and not cancelled
        for (tx_id, status) in [
            (30u64, LegacyTransactionStatus::Completed),
            (31, LegacyTransactionStatus::Broadcast),
            (32, LegacyTransactionStatus::Completed),
        ] {
            let mut tx = completed_tx_with_hashes(tx_id, vec![], vec![]);
            tx.status = status;
            let nonce = PrivateKey::random(&mut rand::rng());
            tx.transaction_signature = CompressedSignature::new(
                CompressedPublicKey::from_secret_key(&nonce),
                PrivateKey::random(&mut rand::rng()),
            );
            commit_completed(&connection, &cipher, tx);
        }
        corrupt_completed(&connection, 31, TAMPERED_CIPHERTEXT);

        let db = TransactionServiceSqliteDatabase::new(connection.clone(), cipher);
        let info = db.fetch_unconfirmed_transactions_info().unwrap();
        assert_eq!(info.iter().map(|i| i.tx_id.as_u64()).collect::<Vec<_>>(), vec![30, 32]);

        // When every row is undecodable it is an error
        corrupt_completed(&connection, 30, TAMPERED_CIPHERTEXT);
        corrupt_completed(&connection, 32, TAMPERED_CIPHERTEXT);
        assert!(db.fetch_unconfirmed_transactions_info().is_err());
    }

    #[test]
    fn unconfirmed_transactions_info_includes_mined_confirmed_locked_and_excludes_detected_locked() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        let sign_tx = |tx: &mut CompletedTransaction| {
            let nonce = PrivateKey::random(&mut rand::rng());
            tx.transaction_signature = CompressedSignature::new(
                CompressedPublicKey::from_secret_key(&nonce),
                PrivateKey::random(&mut rand::rng()),
            );
        };

        for (tx_id, status, lock_height) in [
            (50u64, LegacyTransactionStatus::MinedConfirmedLocked, 120u64),
            (51, LegacyTransactionStatus::OneSidedConfirmedLocked, 120),
            (52, LegacyTransactionStatus::CoinbaseConfirmedLocked, 120),
            (53, LegacyTransactionStatus::MinedConfirmed, 0),
        ] {
            let mut tx = mined_tx(tx_id, 100);
            tx.status = status;
            tx.lock_height = lock_height;
            sign_tx(&mut tx);
            commit_completed(&connection, &cipher, tx);
        }

        // Also insert detected-locked rows with `mined_height = None` so they are excluded solely by the status
        // `.ne(...Locked)` predicates rather than by `mined_height.is_null()`.
        for (tx_id, status) in [
            (54u64, LegacyTransactionStatus::OneSidedConfirmedLocked),
            (55, LegacyTransactionStatus::CoinbaseConfirmedLocked),
        ] {
            let mut tx = completed_tx_with_hashes(tx_id, vec![], vec![]);
            tx.status = status;
            tx.lock_height = 120;
            sign_tx(&mut tx);
            commit_completed(&connection, &cipher, tx);
        }

        // Also verify a lock height >= 2^63 (stored as negative i64 in SQLite) round-trips without clamping to 0.
        let mut high_lock_tx = mined_tx(56, 100);
        high_lock_tx.status = LegacyTransactionStatus::MinedConfirmedLocked;
        high_lock_tx.lock_height = u64::MAX;
        sign_tx(&mut high_lock_tx);
        commit_completed(&connection, &cipher, high_lock_tx);

        let db = TransactionServiceSqliteDatabase::new(connection, cipher);
        let info = db.fetch_unconfirmed_transactions_info().unwrap();
        assert_eq!(info.iter().map(|i| i.tx_id.as_u64()).collect::<Vec<_>>(), vec![50, 56]);
        assert_eq!(
            info.first().map(|i| (i.lock_height, i.mined_height)),
            Some((120, Some(100)))
        );
        assert_eq!(
            info.get(1).map(|i| (i.lock_height, i.mined_height)),
            Some((u64::MAX, Some(100)))
        );
    }

    #[test]
    fn update_mined_height_clears_non_sticky_cancelled_flag_and_preserves_sticky() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        let mut tx = completed_tx_with_hashes(60, vec![], vec![]);
        tx.status = LegacyTransactionStatus::Rejected;
        tx.cancelled = Some(TxCancellationReason::InvalidTransaction);
        commit_completed(&connection, &cipher, tx);

        let mut sticky_tx = completed_tx_with_hashes(61, vec![], vec![]);
        sticky_tx.status = LegacyTransactionStatus::Rejected;
        sticky_tx.cancelled = Some(TxCancellationReason::InvalidEncryptedValue);
        commit_completed(&connection, &cipher, sticky_tx);

        let db = TransactionServiceSqliteDatabase::new(connection, cipher);
        for tx_id in [60u64, 61] {
            db.update_mined_height(
                tx_id.into(),
                100,
                FixedHash::zero(),
                1_700_000_000,
                true,
                LegacyTransactionStatus::Broadcast,
                110,
            )
            .unwrap();
        }

        let Some(DbValue::CompletedTransaction(updated)) =
            db.fetch(&DbKey::CompletedTransaction(60u64.into())).unwrap()
        else {
            panic!("expected completed transaction");
        };
        assert_eq!(updated.cancelled, None);
        assert_eq!(updated.status, LegacyTransactionStatus::MinedConfirmed);

        let Some(DbValue::CompletedTransaction(sticky_after)) =
            db.fetch(&DbKey::CompletedTransaction(61u64.into())).unwrap()
        else {
            panic!("expected sticky completed transaction");
        };
        assert_eq!(
            sticky_after.cancelled,
            Some(TxCancellationReason::InvalidEncryptedValue)
        );
        assert_eq!(sticky_after.status, LegacyTransactionStatus::Rejected);
    }

    #[test]
    fn remove_missing_cancelled_pending_inbound_reports_inbound_key() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();
        let db = TransactionServiceSqliteDatabase::new(connection, cipher);
        let tx_id = TxId::from(999u64);
        let err = db
            .write(WriteOperation::Remove(DbKey::CancelledPendingInboundTransaction(tx_id)))
            .unwrap_err();
        assert!(matches!(
            err,
            TransactionStorageError::ValueNotFound(DbKey::CancelledPendingInboundTransaction(id)) if id == tx_id
        ));
    }

    #[test]
    fn revalidation_checks_cancelled_txs_for_mining_without_queuing_unmined_for_broadcast() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        let sign_tx = |tx: &mut CompletedTransaction| {
            let nonce = PrivateKey::random(&mut rand::rng());
            tx.transaction_signature = CompressedSignature::new(
                CompressedPublicKey::from_secret_key(&nonce),
                PrivateKey::random(&mut rand::rng()),
            );
        };

        let mut mined_cancelled_tx = completed_tx_with_hashes(70, vec![], vec![]);
        mined_cancelled_tx.status = LegacyTransactionStatus::Rejected;
        mined_cancelled_tx.cancelled = Some(TxCancellationReason::UserCancelled);
        sign_tx(&mut mined_cancelled_tx);
        commit_completed(&connection, &cipher, mined_cancelled_tx);

        let mut unmined_cancelled_tx = completed_tx_with_hashes(71, vec![], vec![]);
        unmined_cancelled_tx.status = LegacyTransactionStatus::Rejected;
        unmined_cancelled_tx.cancelled = Some(TxCancellationReason::UserCancelled);
        sign_tx(&mut unmined_cancelled_tx);
        commit_completed(&connection, &cipher, unmined_cancelled_tx);

        let db = TransactionServiceSqliteDatabase::new(connection, cipher);

        db.mark_all_non_coinbases_transactions_as_unvalidated().unwrap();
        db.mark_all_rejected_transactions_as_unvalidated().unwrap();

        // Marked for revalidation: checked against the base node, but still `Rejected` so never in the broadcast queue.
        assert!(db.get_transactions_to_be_broadcast().unwrap().is_empty());
        let unconfirmed = db.fetch_unconfirmed_transactions_info().unwrap();
        assert_eq!(unconfirmed.iter().map(|i| i.tx_id.as_u64()).collect::<Vec<_>>(), vec![
            70, 71
        ]);

        // 1. If the cancelled payment actually mined on chain, revalidation transitions it to `MinedConfirmed`.
        db.update_mined_height(
            70u64.into(),
            100,
            FixedHash::zero(),
            1_700_000_000,
            true,
            LegacyTransactionStatus::Rejected,
            110,
        )
        .unwrap();
        let Some(DbValue::CompletedTransaction(mined_after)) =
            db.fetch(&DbKey::CompletedTransaction(70u64.into())).unwrap()
        else {
            panic!("expected mined transaction");
        };
        assert_eq!(mined_after.status, LegacyTransactionStatus::MinedConfirmed);
        assert_eq!(mined_after.cancelled, None);

        // 2. When the base node reports the revalidated rejected transaction as still unmined,
        // `set_transaction_as_unmined` keeps it `Rejected` and cancelled so `get_transactions_to_be_broadcast` does
        // not re-broadcast it.
        db.set_transaction_as_unmined(71u64.into()).unwrap();
        let Some(DbValue::CompletedTransaction(rejected_after_unmined)) =
            db.fetch(&DbKey::CompletedTransaction(71u64.into())).unwrap()
        else {
            panic!("expected rejected transaction");
        };
        assert_eq!(rejected_after_unmined.status, LegacyTransactionStatus::Rejected);
        assert_eq!(rejected_after_unmined.cancelled, Some(TxCancellationReason::Unknown));
        assert!(db.get_transactions_to_be_broadcast().unwrap().is_empty());
        assert!(db.fetch_unconfirmed_transactions_info().unwrap().is_empty());
    }

    #[ignore]
    #[test]
    #[allow(clippy::too_many_lines)]
    fn test_customized_transactional_queries() {
        let db_name = format!("{}.sqlite3", string(8).as_str());
        let temp_dir = tempdir().unwrap();
        let db_folder = temp_dir.path().to_str().unwrap().to_string();
        let db_path = format!("{db_folder}/{db_name}");

        const MIGRATIONS: EmbeddedMigrations = embed_migrations!("./migrations");
        // Note: For this test the connection pool is setup with a pool size of 2; a pooled connection must go out
        // of scope to be released once obtained otherwise subsequent calls to obtain a pooled connection will fail .
        let mut pool = SqliteConnectionPool::new(db_path.clone(), 2, DbProfile::KeyMaterial).unwrap();
        pool.create_pool()
            .unwrap_or_else(|_| panic!("Error connecting to {db_path}"));
        let mut conn = pool
            .get_pooled_connection()
            .unwrap_or_else(|_| panic!("Error connecting to {db_path}"));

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

        let mut key = [0u8; size_of::<Key>()];
        rand::rng().fill_bytes(&mut key);
        let key_ga = Key::from_slice(&key);
        let cipher = XChaCha20Poly1305::new(key_ga);

        let mut info_list_reference: Vec<InboundTransactionSenderInfo> = vec![];
        for i in 0..1000 {
            let (cancelled, status) = match i % 13 {
                0 => (
                    if i % 3 == 0 {
                        Some(TxCancellationReason::Unknown)
                    } else {
                        None
                    },
                    LegacyTransactionStatus::Completed,
                ),
                1 => (
                    if i % 5 == 0 {
                        Some(TxCancellationReason::Unknown)
                    } else {
                        None
                    },
                    LegacyTransactionStatus::Broadcast,
                ),
                2 => (
                    if i % 7 == 0 {
                        Some(TxCancellationReason::Unknown)
                    } else {
                        None
                    },
                    LegacyTransactionStatus::Completed,
                ),
                3 => (
                    if i % 11 == 0 {
                        Some(TxCancellationReason::Unknown)
                    } else {
                        None
                    },
                    LegacyTransactionStatus::Broadcast,
                ),
                4 => (None, LegacyTransactionStatus::Completed),
                5 => (None, LegacyTransactionStatus::Broadcast),
                6 => (None, LegacyTransactionStatus::Pending),
                8 => (None, LegacyTransactionStatus::MinedUnconfirmed),
                9 => (None, LegacyTransactionStatus::Imported),
                10 => (None, LegacyTransactionStatus::MinedConfirmed),
                _ => (None, LegacyTransactionStatus::Completed),
            };
            let source_address = TariAddress::new_dual_address_with_default_features(
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                Network::LocalNet,
            )
            .unwrap();
            let destination_address = TariAddress::new_dual_address_with_default_features(
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
                Network::LocalNet,
            )
            .unwrap();
            let completed_tx = CompletedTransaction {
                tx_id: TxId::from(i as u64),
                source_address,
                destination_address,
                amount: MicroMinotari::from(100),
                fee: MicroMinotari::from(100),
                transaction: Transaction::new(
                    vec![],
                    vec![],
                    vec![],
                    PrivateKey::random(&mut rand::rng()),
                    PrivateKey::random(&mut rand::rng()),
                ),
                status,
                timestamp: Utc::now(),
                cancelled,
                direction: TransactionDirection::Unknown,
                send_count: 0,
                last_send_timestamp: None,
                sent_output_hashes: vec![],
                received_output_hashes: vec![],
                change_output_hashes: vec![],
                transaction_signature: CompressedSignature::default(),
                mined_height: None,
                mined_in_block: None,
                mined_timestamp: None,
                payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
                lock_height: 0,
                rejection_reason: None,
                source_address_claimed: false,
            };
            let completed_tx_sql = CompletedTransactionSql::try_from(completed_tx.clone(), &cipher).unwrap();

            completed_tx_sql.commit(&mut conn).unwrap();

            let inbound_tx = InboundTransaction::from(completed_tx);
            let inbound_tx_sql = InboundTransactionSql::try_from(inbound_tx.clone(), &cipher).unwrap();

            inbound_tx_sql.commit(&mut conn).unwrap();

            if cancelled.is_none() {
                info_list_reference.push(InboundTransactionSenderInfo {
                    tx_id: inbound_tx.tx_id,
                    source_address: inbound_tx.source_address,
                })
            }
        }

        let connection = WalletDbConnection::new(pool, None);
        let db1 = TransactionServiceSqliteDatabase::new(connection, cipher);

        let txn_list = db1.get_transactions_to_be_broadcast().unwrap();
        assert_eq!(txn_list.len(), 633);
        for txn in &txn_list {
            assert!(
                txn.status == LegacyTransactionStatus::Completed || txn.status == LegacyTransactionStatus::Broadcast
            );
            assert!(txn.cancelled.is_none());
        }

        let info_list = db1.get_pending_inbound_transaction_sender_info().unwrap();
        assert_eq!(info_list.len(), 941);
        assert_eq!(info_list, info_list_reference);
    }

    fn fetch_completed(db: &TransactionServiceSqliteDatabase, tx_id: u64) -> CompletedTransaction {
        let Some(DbValue::CompletedTransaction(tx)) = db.fetch(&DbKey::CompletedTransaction(tx_id.into())).unwrap()
        else {
            panic!("expected completed transaction {tx_id}");
        };
        *tx
    }

    #[test]
    fn revalidation_keeps_mined_data_on_every_coinbase_status() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();
        for status in LegacyTransactionStatus::ALL {
            let mut tx = mined_tx(status as u64, 100);
            tx.status = status;
            commit_completed(&connection, &cipher, tx);
        }
        let db = TransactionServiceSqliteDatabase::new(connection, cipher);

        db.mark_all_non_coinbases_transactions_as_unvalidated().unwrap();

        for status in LegacyTransactionStatus::ALL {
            let tx = fetch_completed(&db, status as u64);
            if status.is_coinbase() {
                assert_eq!(tx.mined_height, Some(100), "{status}");
                assert_eq!(tx.mined_in_block, Some(FixedHash::from([1u8; 32])), "{status}");
            } else {
                assert_eq!(tx.mined_height, None, "{status}");
                assert_eq!(tx.mined_in_block, None, "{status}");
            }
        }
    }

    #[test]
    fn check_lock_height_status_locks_and_unlocks_with_the_tip() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();
        let families = [
            (1u64, LegacyTransactionStatus::MinedConfirmed),
            (2, LegacyTransactionStatus::OneSidedConfirmed),
            (3, LegacyTransactionStatus::CoinbaseConfirmed),
        ];
        for (tx_id, status) in families {
            let mut tx = mined_tx(tx_id, 10);
            tx.status = status;
            tx.lock_height = 100;
            commit_completed(&connection, &cipher, tx);
        }
        let db = TransactionServiceSqliteDatabase::new(connection, cipher);
        let assert_statuses = |locked: bool| {
            for (tx_id, status) in families {
                let expected = if locked { status.mined_confirm_locked() } else { status };
                assert_eq!(fetch_completed(&db, tx_id).status, expected);
            }
        };

        assert_eq!(db.check_lock_height_status(50).unwrap(), (3, vec![]));
        assert_statuses(true);
        assert_eq!(
            db.check_lock_height_status(100).unwrap(),
            (3, vec![(2u64.into(), 100), (3u64.into(), 100)])
        );
        assert_statuses(false);
        assert_eq!(db.check_lock_height_status(100).unwrap(), (0, vec![]));
        // A tip that does not fit the column type is refused rather than wrapped, which would relock every row
        assert!(db.check_lock_height_status(u64::MAX).is_err());
        assert_statuses(false);

        db.check_lock_height_status(99).unwrap();
        assert_statuses(true);
        db.check_lock_height_status(101).unwrap();
        assert_statuses(false);
        db.check_lock_height_status(99).unwrap();
        assert_statuses(true);
    }

    #[test]
    fn check_lock_height_status_unlocks_more_rows_than_the_bind_limit() {
        // Above SQLite's historic 999 bound variable limit
        const ROWS: u64 = 1_100;
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();
        {
            let mut conn = connection.get_pooled_connection().unwrap();
            conn.transaction::<_, TransactionStorageError, _>(|conn| {
                for tx_id in 1..=ROWS {
                    let mut tx = mined_tx(tx_id, 10);
                    tx.status = LegacyTransactionStatus::CoinbaseConfirmedLocked;
                    tx.lock_height = 100;
                    CompletedTransactionSql::try_from(tx, &cipher)?.commit(conn)?;
                }
                Ok(())
            })
            .unwrap();
        }
        let db = TransactionServiceSqliteDatabase::new(connection, cipher);
        let (changed, mut unlocked_detected) = db.check_lock_height_status(100).unwrap();
        unlocked_detected.sort_by_key(|(id, _)| id.as_u64());
        assert_eq!(
            unlocked_detected,
            (1..=ROWS).map(|id| (TxId::from(id), 100)).collect::<Vec<_>>()
        );
        assert_eq!(changed, unlocked_detected.len());
    }

    #[test]
    fn check_lock_height_status_skips_cancelled_and_unmined_and_keeps_negative_lock_height_locked() {
        let temp_dir = tempdir().unwrap();
        let connection = single_connection_wallet_db(temp_dir.path());
        let cipher = random_cipher();

        let mut negative = mined_tx(1, 10);
        negative.status = LegacyTransactionStatus::MinedConfirmedLocked;
        commit_completed(&connection, &cipher, negative);
        corrupt_completed(&connection, 1, "lock_height = -1");

        let mut no_lock = mined_tx(2, 10);
        no_lock.status = LegacyTransactionStatus::CoinbaseConfirmedLocked;
        commit_completed(&connection, &cipher, no_lock);
        corrupt_completed(&connection, 2, "lock_height = NULL");

        let mut cancelled_locked = mined_tx(3, 10);
        cancelled_locked.status = LegacyTransactionStatus::MinedConfirmedLocked;
        cancelled_locked.cancelled = Some(TxCancellationReason::UserCancelled);
        commit_completed(&connection, &cipher, cancelled_locked);

        let mut cancelled_confirmed = mined_tx(4, 10);
        cancelled_confirmed.status = LegacyTransactionStatus::MinedConfirmed;
        cancelled_confirmed.lock_height = 100;
        cancelled_confirmed.cancelled = Some(TxCancellationReason::UserCancelled);
        commit_completed(&connection, &cipher, cancelled_confirmed);

        let mut unverified = mined_tx(5, 10);
        unverified.status = LegacyTransactionStatus::OneSidedConfirmedLocked;
        unverified.mined_height = None;
        unverified.mined_in_block = None;
        commit_completed(&connection, &cipher, unverified);

        let db = TransactionServiceSqliteDatabase::new(connection, cipher);
        // A NULL lock_height counts as no lock, so the first pass confirms it.
        assert_eq!(db.check_lock_height_status(0).unwrap(), (1, vec![(2u64.into(), 0)]));
        for tip in [0, 50, 1_000_000] {
            assert_eq!(db.check_lock_height_status(tip).unwrap(), (0, vec![]), "tip {tip}");
            assert_eq!(
                fetch_completed(&db, 1).status,
                LegacyTransactionStatus::MinedConfirmedLocked
            );
            assert_eq!(
                fetch_completed(&db, 3).status,
                LegacyTransactionStatus::MinedConfirmedLocked
            );
            assert_eq!(fetch_completed(&db, 4).status, LegacyTransactionStatus::MinedConfirmed);
            assert_eq!(
                fetch_completed(&db, 5).status,
                LegacyTransactionStatus::OneSidedConfirmedLocked
            );
            assert_eq!(
                fetch_completed(&db, 2).status,
                LegacyTransactionStatus::CoinbaseConfirmed
            );
        }
    }
}
