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

#![allow(clippy::indexing_slicing)]
// Overflow in test code panics, which is the desired failure mode for a test.
#![allow(clippy::arithmetic_side_effects)]
use std::{convert::TryFrom, mem::size_of};

use chacha20poly1305::{Key, KeyInit, XChaCha20Poly1305};
use diesel::prelude::*;
use minotari_wallet::{
    legacy_transaction_protocol::ReceiverTransactionProtocol,
    output_manager_service::{
        RangeLimit,
        UtxoSelectionCriteria,
        UtxoSelectionFilter,
        error::OutputManagerStorageError,
        exclusive_spend_migration::{
            EXCLUSIVE_SPEND_MIGRATION_KEY,
            EXCLUSIVE_SPEND_PENDING_TXS_KEY,
            ExclusiveSpendMigrationOutcome,
            ExclusiveSpendMigrationSummary,
            run_exclusive_spend_migration,
        },
        invalid_mask_migration::{
            INVALID_MASK_MIGRATION_KEY,
            INVALID_MASK_PENDING_TXS_KEY,
            InvalidMaskMigrationOutcome,
            InvalidMaskMigrationSummary,
            InvalidOutputTransactionSink,
            InvalidOutputTxError,
            InvalidOutputTxOutcome,
            run_invalid_mask_migration,
        },
        service::Balance,
        storage::{
            OutputSource,
            OutputStatus,
            database::{OutputManagerBackend, OutputManagerDatabase},
            models::DbWalletOutput,
            sqlite_db::{OutputManagerSqliteDatabase, ReceivedOutputInfoForBatch, SpentOutputInfoForBatch},
        },
    },
    schema::outputs,
    storage::{
        database::WalletDatabase,
        sqlite_db::wallet::WalletSqliteDatabase,
        sqlite_utilities::WalletDbConnection,
    },
    transaction_service::storage::{
        database::TransactionDatabase,
        models::{CompletedTransaction, InboundTransaction, TxCancellationReason, WalletTransaction},
        sqlite_db::TransactionServiceSqliteDatabase,
    },
};
use rand::Rng;
use tari_common_sqlite::sqlite_connection_pool::PooledDbConnection;
use tari_common_types::{
    tari_address::TariAddress,
    transaction::{LegacyTransactionStatus, TransactionDirection, TxId},
    types::{CompressedCommitment, CompressedPublicKey, FixedHash, HashOutput, PrivateKey},
};
use tari_crypto::keys::SecretKey;
use tari_script::{Opcode, TariScript};
use tari_transaction_components::{
    MicroMinotari,
    key_manager::{TariKeyId, TransactionKeyManagerInterface},
    transaction_components::{EncryptedData, MemoField, OutputFeatures, OutputType, Transaction, memo_field::TxType},
};
use tari_transaction_key_manager::legacy_key_manager::{
    LegacyTariKeyId,
    LegacyTransactionKeyManagerInterface,
    create_new_random_key_manager,
};
use tari_utilities::{ByteArray, SafePassword, hex::Hex};

use crate::support::{
    data::get_temp_sqlite_database_connection,
    utils::{OutputShape, add_shaped_output, make_input},
};

#[allow(clippy::too_many_lines)]
pub async fn test_db_backend<T: OutputManagerBackend + 'static>(backend: T) {
    let db = OutputManagerDatabase::new(backend);

    // Add some unspent outputs
    let mut unspent_outputs = Vec::new();
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut unspent = Vec::with_capacity(5);
    for i in 0..5 {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let mut kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        let mut features = kmo.wallet_output.features().clone();
        features.maturity = i;
        kmo.wallet_output.set_features(features);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        unspent.push((kmo.hash, true));
        unspent_outputs.push(kmo);
    }
    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
        &OutputFeatures::default(),
        key_manager.key_manager(),
    );
    let tip_value = uo.value();
    let mut kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
    let mut features = kmo.wallet_output.features().clone();
    features.maturity = u64::MAX;
    kmo.wallet_output.set_features(features);
    db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
    unspent.push((kmo.hash, true));
    unspent_outputs.push(kmo);

    db.mark_outputs_as_unspent(unspent).unwrap();

    let time_locked_outputs = db.get_timelocked_outputs(3, &key_manager).unwrap();
    assert_eq!(time_locked_outputs.len(), 2);
    assert_eq!(unspent_outputs[4], time_locked_outputs[0]);
    let time_locked_outputs = db.get_timelocked_outputs(4, &key_manager).unwrap();
    assert_eq!(time_locked_outputs.len(), 1);
    let time_locked_balance = unspent_outputs[4].wallet_output.value() + tip_value;

    for i in 0..4usize {
        let balance = db.get_balance(Some(i as u64)).unwrap();
        let mut sum = tip_value;
        for output in unspent_outputs.iter().take(5).skip(i + 1) {
            sum += output.wallet_output.value();
        }
        assert_eq!(balance.time_locked_balance.unwrap(), sum);
    }

    unspent_outputs.sort();

    let outputs = db.fetch_sorted_unspent_outputs(&key_manager).unwrap();
    assert_eq!(unspent_outputs, outputs);

    // Add some sent transactions with outputs to be spent and received
    struct PendingTransactionOutputs {
        tx_id: TxId,
        outputs_to_be_spent: Vec<DbWalletOutput>,
        outputs_to_be_received: Vec<DbWalletOutput>,
    }

    let mut pending_txs = Vec::new();
    for _ in 0..3 {
        let mut pending_tx = PendingTransactionOutputs {
            tx_id: TxId::new_random(),
            outputs_to_be_spent: vec![],
            outputs_to_be_received: vec![],
        };
        for _ in 0..4 {
            let kmo = make_input(
                &mut rand::rng(),
                MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
                &OutputFeatures::default(),
                key_manager.key_manager(),
            );
            let kmo = DbWalletOutput::from_wallet_output(kmo, None, OutputSource::Standard, None, None);
            db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
            db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();
            pending_tx.outputs_to_be_spent.push(kmo);
        }
        for _ in 0..2 {
            let uo = make_input(
                &mut rand::rng(),
                MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
                &OutputFeatures::default(),
                key_manager.key_manager(),
            );
            let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
            pending_tx.outputs_to_be_received.push(kmo);
        }
        db.encumber_outputs(
            pending_tx.tx_id,
            pending_tx.outputs_to_be_spent.clone(),
            pending_tx.outputs_to_be_received.clone(),
        )
        .unwrap();
        pending_txs.push(pending_tx);
    }

    // Test balance calc
    let available_balance = unspent_outputs
        .iter()
        .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());
    let mut pending_incoming_balance = MicroMinotari(0);
    let mut pending_outgoing_balance = MicroMinotari(0);
    for v in &pending_txs {
        pending_outgoing_balance += v
            .outputs_to_be_spent
            .iter()
            .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());
        pending_incoming_balance += v
            .outputs_to_be_received
            .iter()
            .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());
    }

    let balance = db.get_balance(None).unwrap();
    assert_eq!(balance, Balance {
        available_balance,
        time_locked_balance: None,
        pending_incoming_balance,
        pending_outgoing_balance
    });

    let balance = db.get_balance(Some(3)).unwrap();
    assert_eq!(balance, Balance {
        available_balance: available_balance - time_locked_balance,
        time_locked_balance: Some(time_locked_balance),
        pending_incoming_balance,
        pending_outgoing_balance
    });

    for v in &pending_txs {
        db.confirm_encumbered_outputs(v.tx_id, None, None, Vec::new()).unwrap();
    }

    let balance = db.get_balance(None).unwrap();
    assert_eq!(balance, Balance {
        available_balance,
        time_locked_balance: None,
        pending_incoming_balance,
        pending_outgoing_balance
    });

    // Set first pending tx to mined but unconfirmed
    let mut updates = Vec::new();
    for o in &pending_txs[0].outputs_to_be_received {
        updates.push(ReceivedOutputInfoForBatch {
            commitment: o.commitment.clone(),
            mined_height: 2,
            mined_in_block: FixedHash::zero(),
            confirmed: false,
            mined_timestamp: 0,
        });
    }
    db.set_received_outputs_mined_height_and_statuses(updates).unwrap();
    let mut spent = Vec::new();
    for o in &pending_txs[0].outputs_to_be_spent {
        spent.push(SpentOutputInfoForBatch {
            commitment: o.commitment.clone(),
            confirmed: false,
            mark_deleted_at_height: 3,
            mark_deleted_in_block: FixedHash::zero(),
        });
    }
    db.mark_outputs_as_spent(spent).unwrap();

    // Balance shouldn't change
    let balance = db.get_balance(None).unwrap();

    assert_eq!(balance, Balance {
        available_balance,
        time_locked_balance: None,
        pending_incoming_balance,
        pending_outgoing_balance
    });

    // Set second pending tx to mined and confirmed
    let mut updates = Vec::new();
    for o in &pending_txs[1].outputs_to_be_received {
        updates.push(ReceivedOutputInfoForBatch {
            commitment: o.commitment.clone(),
            mined_height: 4,
            mined_in_block: FixedHash::zero(),
            confirmed: true,
            mined_timestamp: 0,
        });
    }
    db.set_received_outputs_mined_height_and_statuses(updates).unwrap();
    let mut spent = Vec::new();
    for o in &pending_txs[1].outputs_to_be_spent {
        spent.push(SpentOutputInfoForBatch {
            commitment: o.commitment.clone(),
            confirmed: true,
            mark_deleted_at_height: 5,
            mark_deleted_in_block: FixedHash::zero(),
        });
    }
    db.mark_outputs_as_spent(spent).unwrap();

    // Balance with confirmed second pending tx
    let mut available_balance = unspent_outputs
        .iter()
        .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());
    let mut pending_incoming_balance = MicroMinotari(0);
    let mut pending_outgoing_balance = MicroMinotari(0);

    pending_outgoing_balance += pending_txs[0]
        .outputs_to_be_spent
        .iter()
        .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());
    pending_outgoing_balance += pending_txs[2]
        .outputs_to_be_spent
        .iter()
        .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());
    pending_incoming_balance += pending_txs[0]
        .outputs_to_be_received
        .iter()
        .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());
    pending_incoming_balance += pending_txs[2]
        .outputs_to_be_received
        .iter()
        .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());

    available_balance += pending_txs[1]
        .outputs_to_be_received
        .iter()
        .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value());

    let balance = db.get_balance(None).unwrap();
    assert_eq!(
        balance,
        Balance {
            available_balance,
            time_locked_balance: None,
            pending_incoming_balance,
            pending_outgoing_balance
        },
        "Balance should change"
    );

    // Add output to be received
    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
        &OutputFeatures::default(),
        key_manager.key_manager(),
    );
    let output_to_be_received = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
    db.add_output_to_be_received(TxId::from(11u64), output_to_be_received.clone(), &key_manager)
        .unwrap();
    pending_incoming_balance += output_to_be_received.wallet_output.value();

    let balance = db.get_balance(None).unwrap();
    assert_eq!(
        balance,
        Balance {
            available_balance,
            time_locked_balance: None,
            pending_incoming_balance,
            pending_outgoing_balance
        },
        "Balance should reflect new output to be received"
    );

    let spent_outputs = db.fetch_spent_outputs(&key_manager).unwrap();
    assert_eq!(spent_outputs.len(), 4);

    let unconfirmed_outputs = db.fetch_unconfirmed_outputs(&key_manager).unwrap();
    assert_eq!(unconfirmed_outputs.len(), 23);

    let mined_unspent_outputs = db.fetch_mined_unspent_outputs(&key_manager).unwrap();
    assert_eq!(mined_unspent_outputs.len(), 4);

    // Spend a received and confirmed output
    db.mark_outputs_as_spent(vec![SpentOutputInfoForBatch {
        commitment: pending_txs[1].outputs_to_be_received[0].commitment.clone(),
        confirmed: true,
        mark_deleted_at_height: 6,
        mark_deleted_in_block: FixedHash::zero(),
    }])
    .unwrap();

    let mined_unspent_outputs = db.fetch_mined_unspent_outputs(&key_manager).unwrap();
    assert_eq!(mined_unspent_outputs.len(), 3);

    let unspent_outputs = db.fetch_sorted_unspent_outputs(&key_manager).unwrap();
    assert_eq!(unspent_outputs.len(), 7);

    let last_mined_output = db.get_last_mined_output(&key_manager).unwrap().unwrap();
    assert!(
        pending_txs[1]
            .outputs_to_be_received
            .iter()
            .any(|o| o.commitment == last_mined_output.commitment)
    );

    let last_spent_output = db.get_last_spent_output(&key_manager).unwrap().unwrap();
    assert_eq!(
        last_spent_output.commitment,
        pending_txs[1].outputs_to_be_received[0].commitment
    );

    db.remove_output_by_commitment(last_spent_output.commitment, &key_manager)
        .unwrap();
    let last_spent_output = db.get_last_spent_output(&key_manager).unwrap().unwrap();
    assert_ne!(
        last_spent_output.commitment,
        pending_txs[1].outputs_to_be_received[0].commitment
    );

    // Test cancelling a pending transaction
    db.cancel_pending_transaction_outputs(pending_txs[2].tx_id).unwrap();

    let unspent_outputs = db.fetch_sorted_unspent_outputs(&key_manager).unwrap();
    assert_eq!(unspent_outputs.len(), 11);
}

#[tokio::test]
pub async fn test_output_manager_sqlite_db() {
    //` cargo test --release --test
    //` wallet_integration_tests output_manager_service_tests::storage::test_output_manager_sqlite_db
    //` > .\target\output.txt 2>&1
    // env_logger::init(); // Set `$env:RUST_LOG = "trace"`

    let (connection, _tempdir) = get_temp_sqlite_database_connection();

    test_db_backend(OutputManagerSqliteDatabase::new(connection)).await;
}

#[tokio::test]
pub async fn test_count_outputs_in_ranges() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection);
    let db = OutputManagerDatabase::new(backend);
    let key_manager = create_new_random_key_manager().await.unwrap();

    // Create test outputs with specific values
    let mut outputs = Vec::new();
    let mut unspent = Vec::new();
    let values = vec![300, 400, 100, 500, 200];

    for value in values {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let output = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        db.add_unspent_output(output.clone(), &key_manager).unwrap();
        unspent.push((output.hash, true));
        outputs.push(output);
    }
    db.mark_outputs_as_unspent(unspent).unwrap();

    // Define ranges
    let ranges = vec![
        50..250,  // Should match 100, 200
        200..400, // Should match 200, 300
        400..600, // Should match 400, 500
        600..700, // Should match none
    ];

    // Call the function
    let result = db.count_outputs_in_ranges(ranges.clone(), None).unwrap();

    // Assert expected counts
    let bucket = &result[0];
    assert_eq!(bucket.number_of_outputs, 2);
    assert_eq!(bucket.total_value, 300);
    assert_eq!(bucket.range, 50..250);

    let bucket = &result[1];
    assert_eq!(bucket.number_of_outputs, 2);
    assert_eq!(bucket.total_value, 500);
    assert_eq!(bucket.range, 200..400);

    let bucket = &result[2];
    assert_eq!(bucket.number_of_outputs, 2);
    assert_eq!(bucket.total_value, 900);
    assert_eq!(bucket.range, 400..600);

    let bucket = &result[3];
    assert_eq!(bucket.number_of_outputs, 0);
    assert_eq!(bucket.total_value, 0);
    assert_eq!(bucket.range, 600..700);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
pub async fn test_range_limited_outputs_for_spending() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection);
    let db = OutputManagerDatabase::new(backend);
    let key_manager = create_new_random_key_manager().await.unwrap();

    // Create test outputs with specific values
    let mut outputs = Vec::new();
    let mut unspent = Vec::new();
    let values = vec![10, 300, 20, 400, 30, 100, 40, 500, 50, 200];
    let all_outputs = values.len() as u64;

    for value in values {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let output = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        db.add_unspent_output(output.clone(), &key_manager).unwrap();
        unspent.push((output.hash, true));
        outputs.push(output);
    }
    db.mark_outputs_as_unspent(unspent).unwrap();

    // We have [50, 100, 200] in the range 50..250, but restrain transaction input limit
    // Selection:
    //  - It fetches only 50
    //  - Compares 50 >= 100, do not meet target
    let (selected, total) = db
        .get_range_limited_outputs_for_spending(
            &UtxoSelectionCriteria {
                range_limit: Some(RangeLimit {
                    range: 50u64..250,
                    transaction_input_limit: 1,
                    target_minimum_amount: 100,
                }),
                ..Default::default()
            },
            None,
            &key_manager,
        )
        .unwrap();
    assert_eq!(selected.len(), 0);
    assert_eq!(total, MicroMinotari(0));

    // We have [50, 100, 200] in the range 50..250, no restrains.
    // Selection:
    //  - It fetches all 3x outputs
    //  - Compares 50 >= 201, do not meet target
    //  - Compares 50 + 100 >= 201, do not meet target
    //  - Compares 50 + 100 + 200 >= 201, meet target
    let (selected, total) = db
        .get_range_limited_outputs_for_spending(
            &UtxoSelectionCriteria {
                range_limit: Some(RangeLimit {
                    range: 50u64..250,
                    transaction_input_limit: all_outputs,
                    target_minimum_amount: 201,
                }),
                ..Default::default()
            },
            None,
            &key_manager,
        )
        .unwrap();
    assert_eq!(selected.len(), 3);
    assert_eq!(total, MicroMinotari(350));
    assert_eq!(selected[0].wallet_output.value().0, 50);
    assert_eq!(selected[1].wallet_output.value().0, 100);
    assert_eq!(selected[2].wallet_output.value().0, 200);

    // We have [50, 100, 200] in the range 50..250, but target_minimum_amount cannot be met
    // Selection:
    //  - It fetches all 3x outputs
    //  - Compares 50 + 100 + 200 >= 500, do not meet target
    let (selected, total) = db
        .get_range_limited_outputs_for_spending(
            &UtxoSelectionCriteria {
                range_limit: Some(RangeLimit {
                    range: 50u64..250,
                    transaction_input_limit: all_outputs,
                    target_minimum_amount: 500,
                }),
                ..Default::default()
            },
            None,
            &key_manager,
        )
        .unwrap();
    assert_eq!(selected.len(), 0);
    assert_eq!(total, MicroMinotari(0));
}

#[tokio::test]
pub async fn test_must_include_filter() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection);
    let db = OutputManagerDatabase::new(backend);
    let key_manager = create_new_random_key_manager().await.unwrap();

    // Create test outputs with specific values
    let mut outputs = Vec::new();
    let mut unspent = Vec::new();
    let values = vec![100, 200, 300, 500, 1000];

    for value in values {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let output = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        db.add_unspent_output(output.clone(), &key_manager).unwrap();
        unspent.push((output.hash, true));
        outputs.push(output);
    }
    db.mark_outputs_as_unspent(unspent).unwrap();

    // Test 1: MustInclude with sufficient amount
    let must_include_commitments = vec![outputs[3].commitment.clone()]; // 500 value
    let selection_criteria = UtxoSelectionCriteria::must_include(must_include_commitments.clone());
    let selected = db
        .fetch_unspent_outputs_for_spending(&selection_criteria, MicroMinotari::from(400), None, &key_manager)
        .unwrap();

    // Should return only the must-include output since 500 >= 400
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].commitment, outputs[3].commitment);
    assert_eq!(selected[0].wallet_output.value(), MicroMinotari::from(500));

    // Test 2: MustInclude with insufficient amount
    let must_include_commitments = vec![outputs[0].commitment.clone()]; // 100 value
    let selection_criteria = UtxoSelectionCriteria::must_include(must_include_commitments.clone());
    let selected = db
        .fetch_unspent_outputs_for_spending(&selection_criteria, MicroMinotari::from(800), None, &key_manager)
        .unwrap();

    // Should return the must-include output plus additional outputs to meet the requirement
    assert!(selected.len() > 1);
    assert!(selected.iter().any(|o| o.commitment == outputs[0].commitment));
    let total_value: MicroMinotari = selected.iter().map(|o| o.wallet_output.value()).sum();
    assert!(total_value >= MicroMinotari::from(800));

    // Test 3: MustInclude with multiple outputs
    let must_include_commitments = vec![outputs[0].commitment.clone(), outputs[1].commitment.clone()]; // 100 + 200 = 300
    let selection_criteria = UtxoSelectionCriteria::must_include(must_include_commitments.clone());
    let selected = db
        .fetch_unspent_outputs_for_spending(&selection_criteria, MicroMinotari::from(250), None, &key_manager)
        .unwrap();

    // Should return both must-include outputs since 300 >= 250
    assert_eq!(selected.len(), 2);
    assert!(selected.iter().any(|o| o.commitment == outputs[0].commitment));
    assert!(selected.iter().any(|o| o.commitment == outputs[1].commitment));

    // Test 4: MustInclude with empty commitments (should behave like Standard)
    let selection_criteria = UtxoSelectionCriteria::must_include(vec![]);
    let selected = db
        .fetch_unspent_outputs_for_spending(&selection_criteria, MicroMinotari::from(500), None, &key_manager)
        .unwrap();

    // Should return outputs using standard selection logic
    assert!(!selected.is_empty());
    let total_value: MicroMinotari = selected.iter().map(|o| o.wallet_output.value()).sum();
    assert!(total_value >= MicroMinotari::from(500));
}

#[tokio::test]
pub async fn test_excluding_commitments_filter() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection);
    let db = OutputManagerDatabase::new(backend);
    let key_manager = create_new_random_key_manager().await.unwrap();

    let mut outputs = Vec::new();
    let mut unspent = Vec::new();
    for value in [100, 200] {
        let wallet_output = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let output = DbWalletOutput::from_wallet_output(wallet_output, None, OutputSource::Standard, None, None);
        db.add_unspent_output(output.clone(), &key_manager).unwrap();
        unspent.push((output.hash, true));
        outputs.push(output);
    }
    db.mark_outputs_as_unspent(unspent).unwrap();

    let selection_criteria = UtxoSelectionCriteria {
        excluding: vec![outputs[0].commitment.clone()],
        ..Default::default()
    };
    let selected = db
        .fetch_unspent_outputs_for_spending(&selection_criteria, MicroMinotari::from(100), None, &key_manager)
        .unwrap();

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].commitment, outputs[1].commitment);

    let selection_criteria = UtxoSelectionCriteria {
        excluding: outputs.into_iter().map(|output| output.commitment).collect(),
        ..Default::default()
    };
    let selected = db
        .fetch_unspent_outputs_for_spending(&selection_criteria, MicroMinotari::from(100), None, &key_manager)
        .unwrap();

    assert!(selected.is_empty());
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
pub async fn test_raw_custom_queries_regression() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection);
    let db = OutputManagerDatabase::new(backend);

    // Add some unspent outputs
    let mut unspent_outputs = Vec::new();
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut unspent = Vec::with_capacity(5);
    for i in 0..5 {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let mut kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        let mut features = kmo.wallet_output.features().clone();
        features.maturity = i;
        kmo.wallet_output.set_features(features);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        unspent.push((kmo.hash, true));
        unspent_outputs.push(kmo);
    }

    let unknown = HashOutput::try_from(PrivateKey::random(&mut rand::rng()).as_bytes()).unwrap();
    let mut unspent_with_unknown = unspent.clone();
    unspent_with_unknown.push((unknown, true));
    assert!(db.mark_outputs_as_unspent(unspent_with_unknown).is_err());

    db.mark_outputs_as_unspent(unspent).unwrap();

    // Add some sent transactions with outputs to be spent and received
    struct PendingTransactionOutputs {
        tx_id: TxId,
        outputs_to_be_spent: Vec<DbWalletOutput>,
        outputs_to_be_received: Vec<DbWalletOutput>,
    }

    let mut pending_txs = Vec::new();
    for _ in 0..3 {
        let mut pending_tx = PendingTransactionOutputs {
            tx_id: TxId::new_random(),
            outputs_to_be_spent: vec![],
            outputs_to_be_received: vec![],
        };
        for _ in 0..4 {
            let kmo = make_input(
                &mut rand::rng(),
                MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
                &OutputFeatures::default(),
                key_manager.key_manager(),
            );
            let kmo = DbWalletOutput::from_wallet_output(kmo, None, OutputSource::Standard, None, None);
            db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
            db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();
            pending_tx.outputs_to_be_spent.push(kmo);
        }
        for _ in 0..2 {
            let uo = make_input(
                &mut rand::rng(),
                MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
                &OutputFeatures::default(),
                key_manager.key_manager(),
            );
            let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
            pending_tx.outputs_to_be_received.push(kmo);
        }
        db.encumber_outputs(
            pending_tx.tx_id,
            pending_tx.outputs_to_be_spent.clone(),
            pending_tx.outputs_to_be_received.clone(),
        )
        .unwrap();
        pending_txs.push(pending_tx);
    }
    for v in &pending_txs {
        db.confirm_encumbered_outputs(v.tx_id, None, None, Vec::new()).unwrap();
    }

    // Custom query test section
    // - `set_received_outputs_mined_height_and_statuses`

    let mut updates_info = Vec::new();
    let mut block_hashes = Vec::new();
    for (i, to_be_received) in pending_txs[0].outputs_to_be_received.iter().enumerate() {
        let k = PrivateKey::random(&mut rand::rng());
        let mined_in_block = FixedHash::from_hex(&k.to_hex()).unwrap();
        block_hashes.push(mined_in_block);
        updates_info.push(ReceivedOutputInfoForBatch {
            commitment: to_be_received.commitment.clone(),
            mined_height: (i + 2) as u64,
            mined_in_block,
            confirmed: i % 2 == 0,
            mined_timestamp: 0,
        });
    }

    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
        &OutputFeatures::default(),
        key_manager.key_manager(),
    );
    let unknown = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
    let mut updates_info_with_unknown = updates_info.clone();
    updates_info_with_unknown.push(ReceivedOutputInfoForBatch {
        commitment: unknown.commitment.clone(),
        mined_height: 2,
        mined_in_block: block_hashes[0],
        confirmed: true,
        mined_timestamp: 0,
    });
    assert!(
        db.set_received_outputs_mined_height_and_statuses(updates_info_with_unknown)
            .is_err()
    );

    db.set_received_outputs_mined_height_and_statuses(updates_info).unwrap();

    for (i, to_be_received) in pending_txs[0].outputs_to_be_received.iter().enumerate() {
        let unspent_output = db
            .fetch_by_commitment(to_be_received.commitment.clone(), &key_manager)
            .unwrap();
        assert_eq!(unspent_output.mined_height.unwrap(), (i + 2) as u64);
        assert_eq!(unspent_output.mined_in_block.unwrap(), block_hashes[i]);
        assert_eq!(
            unspent_output.status,
            if i % 2 == 0 {
                OutputStatus::Unspent
            } else {
                OutputStatus::UnspentMinedUnconfirmed
            }
        );
    }

    // - `mark_outputs_as_spent`

    let mut updates_info = Vec::new();
    let mut block_hashes = Vec::new();
    for (i, to_be_spent) in pending_txs[0].outputs_to_be_spent.iter().enumerate() {
        let k = PrivateKey::random(&mut rand::rng());
        let mark_deleted_in_block = FixedHash::from_hex(&k.to_hex()).unwrap();
        block_hashes.push(mark_deleted_in_block);
        updates_info.push(SpentOutputInfoForBatch {
            commitment: to_be_spent.commitment.clone(),
            confirmed: i % 2 == 0,
            mark_deleted_at_height: (i + 3) as u64,
            mark_deleted_in_block,
        });
    }

    let mut updates_info_with_unknown = updates_info.clone();
    updates_info_with_unknown.push(SpentOutputInfoForBatch {
        commitment: unknown.commitment,
        confirmed: true,
        mark_deleted_at_height: 4,
        mark_deleted_in_block: block_hashes[0],
    });
    assert!(db.mark_outputs_as_spent(updates_info_with_unknown).is_err());

    db.mark_outputs_as_spent(updates_info).unwrap();

    for (i, to_be_spent) in pending_txs[0].outputs_to_be_spent.iter().enumerate() {
        let spent_output = db
            .fetch_by_commitment(to_be_spent.commitment.clone(), &key_manager)
            .unwrap();
        assert_eq!(spent_output.marked_deleted_at_height.unwrap(), (i + 3) as u64);
        assert_eq!(spent_output.marked_deleted_in_block.unwrap(), block_hashes[i]);
        assert_eq!(
            spent_output.status,
            if i % 2 == 0 {
                OutputStatus::Spent
            } else {
                OutputStatus::SpentMinedUnconfirmed
            }
        );
    }
}

#[tokio::test]
pub async fn test_short_term_encumberance() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection);
    let db = OutputManagerDatabase::new(backend);

    let mut unspent_outputs = Vec::new();
    let key_manager = create_new_random_key_manager().await.unwrap();
    for i in 0..5 {
        let kmo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(100 + rand::rng().next_u64() % 1000),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let mut kmo = DbWalletOutput::from_wallet_output(kmo, None, OutputSource::Standard, None, None);
        let mut features = kmo.wallet_output.features().clone();
        features.maturity = i;
        kmo.wallet_output.set_features(features);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();
        unspent_outputs.push(kmo);
    }

    db.encumber_outputs(1u64.into(), unspent_outputs[0..=2].to_vec(), vec![])
        .unwrap();

    let balance = db.get_balance(None).unwrap();
    assert_eq!(
        balance.available_balance,
        unspent_outputs[3..5]
            .iter()
            .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value())
    );

    db.clear_short_term_encumberances().unwrap();

    let balance = db.get_balance(None).unwrap();
    assert_eq!(
        balance.available_balance,
        unspent_outputs
            .iter()
            .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value())
    );

    db.encumber_outputs(2u64.into(), unspent_outputs[0..=2].to_vec(), vec![])
        .unwrap();

    db.confirm_encumbered_outputs(TxId::from(2u64), None, None, Vec::new())
        .unwrap();
    db.clear_short_term_encumberances().unwrap();

    let balance = db.get_balance(None).unwrap();
    assert_eq!(
        balance.available_balance,
        unspent_outputs[3..5]
            .iter()
            .fold(MicroMinotari::from(0), |acc, x| acc + x.wallet_output.value())
    );
}

#[tokio::test]
pub async fn test_no_duplicate_outputs() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection);
    let db = OutputManagerDatabase::new(backend);

    // create an output
    let key_manager = create_new_random_key_manager().await.unwrap();
    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari::from(1000),
        &OutputFeatures::default(),
        key_manager.key_manager(),
    );
    let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);

    // add it to the database
    let result = db.add_unspent_output(kmo.clone(), &key_manager);
    assert!(result.is_ok());
    let result = db.set_received_outputs_mined_height_and_statuses(vec![ReceivedOutputInfoForBatch {
        commitment: kmo.commitment.clone(),
        mined_height: 1,
        mined_in_block: FixedHash::zero(),
        confirmed: true,
        mined_timestamp: 0,
    }]);
    assert!(result.is_ok());
    let outputs = db.fetch_mined_unspent_outputs(&key_manager).unwrap();
    assert_eq!(outputs.len(), 1);

    // adding it again should be an error
    let err = db.add_unspent_output(kmo.clone(), &key_manager).unwrap_err();
    assert!(matches!(err, OutputManagerStorageError::DuplicateOutput));
    let outputs = db.fetch_mined_unspent_outputs(&key_manager).unwrap();
    assert_eq!(outputs.len(), 1);

    // add a pending transaction with the same duplicate output

    assert!(db.encumber_outputs(2u64.into(), vec![], vec![kmo]).is_err());

    // we should still only have 1 unspent output
    let outputs = db.fetch_mined_unspent_outputs(&key_manager).unwrap();
    assert_eq!(outputs.len(), 1);
}

#[tokio::test]
pub async fn test_mark_as_unmined() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection);
    let db = OutputManagerDatabase::new(backend);

    // create an output
    let key_manager = create_new_random_key_manager().await.unwrap();
    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari::from(1000),
        &OutputFeatures::default(),
        key_manager.key_manager(),
    );
    let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);

    // add it to the database
    db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
    db.set_received_outputs_mined_height_and_statuses(vec![ReceivedOutputInfoForBatch {
        commitment: kmo.commitment.clone(),
        mined_height: 1,
        mined_in_block: FixedHash::zero(),
        confirmed: true,
        mined_timestamp: 0,
    }])
    .unwrap();
    let o = db.get_last_mined_output(&key_manager).unwrap().unwrap();
    assert_eq!(o.hash, kmo.hash);
    db.set_outputs_to_unmined_and_invalid(vec![kmo.hash]).unwrap();
    assert!(db.get_last_mined_output(&key_manager).unwrap().is_none());
    let o = db.get_invalid_outputs(&key_manager).unwrap().pop().unwrap();
    assert_eq!(o.hash, kmo.hash);
    assert!(o.mined_height.is_none());
    assert!(o.mined_in_block.is_none());

    // Test batch mode operations
    // - Add 5 outputs and remember the hashes
    let batch_count = 7usize;
    let mut batch_hashes = Vec::with_capacity(batch_count);
    let mut batch_outputs = Vec::with_capacity(batch_count);
    let mut batch_info = Vec::with_capacity(batch_count);
    for i in 0..batch_count {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(1000),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        batch_hashes.push(kmo.hash);
        batch_info.push(ReceivedOutputInfoForBatch {
            commitment: kmo.commitment.clone(),
            mined_height: i as u64 + 1,
            mined_in_block: FixedHash::zero(),
            confirmed: true,
            mined_timestamp: i as u64,
        });
        batch_outputs.push(kmo);
    }

    // - Perform batch mode operations
    db.set_received_outputs_mined_height_and_statuses(batch_info).unwrap();

    let last = db.get_last_mined_output(&key_manager).unwrap().unwrap();
    assert_eq!(last.hash, batch_outputs.last().unwrap().hash);

    db.set_outputs_to_unmined_and_invalid(batch_hashes).unwrap();
    assert!(db.get_last_mined_output(&key_manager).unwrap().is_none());

    let invalid_outputs = db.get_invalid_outputs(&key_manager).unwrap();
    let mut batch_invalid_count = 0;
    for invalid in invalid_outputs {
        if let Some(kmo) = batch_outputs.iter().find(|wo| wo.hash == invalid.hash) {
            assert_eq!(invalid.hash, kmo.hash);
            assert!(invalid.mined_height.is_none());
            assert!(invalid.mined_in_block.is_none());
            batch_invalid_count += 1;
        }
    }
    assert_eq!(batch_invalid_count, batch_count);
}

/// Test that `find_outputs_with_legacy_key_ids` catches every nesting depth a legacy key-id can take.
///
/// `Managed` and `Imported` are the only `LegacyTariKeyId` variants without a current `TariKeyId`
/// equivalent, so every legacy-needing-migration string contains the substring `"managed."` or
/// `"imported."` somewhere - regardless of how many wrappers (`Derived`, `Encrypted`,
/// `DHCommitmentMask`, `DHEncryptedData`) are layered around it. This test injects four representative
/// shapes and asserts the substring filter catches all of them:
///
/// 1. Direct `Managed`         - `"managed.comms.0"`
/// 2. Direct `Imported`        - `"imported.<pubkey>"`
/// 3. Single-nest `Derived`    - `"derived.managed.comms.0"`
/// 4. Multi-nest `Derived`     - `"derived.derived.managed.comms.0"`
///
/// A per-prefix enumeration approach (`managed.%`, `derived.managed.%`, ...) would miss the
/// multi-nest case; the substring approach catches it in a single filter.
#[tokio::test]
async fn test_legacy_key_filter_catches_every_nesting_depth() {
    use tari_crypto::keys::PublicKey;

    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection.clone());
    let db = OutputManagerDatabase::new(backend);
    let key_manager = create_new_random_key_manager().await.unwrap();

    let mut kmos = Vec::with_capacity(4);
    for value in [1000, 1500, 2000, 2500] {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        kmos.push(kmo);
    }

    // Sanity check: nothing flagged before injection.
    assert!(db.fetch_outputs_with_legacy_key_ids(0, 100).unwrap().is_empty());

    // Overwrite each row's spending_key with a distinct legacy shape. wallet_types constants:
    // SPEND_KEY_BRANCH = "comms" so `managed.comms.0` is the canonical legacy spend key.
    let (_sk, pubkey) = tari_crypto::ristretto::RistrettoPublicKey::random_keypair(&mut rand::rng());
    let pubkey_hex = pubkey.to_hex();
    let injections = [
        (&kmos[0], "managed.comms.0".to_string()),
        (&kmos[1], format!("imported.{pubkey_hex}")),
        (&kmos[2], "derived.managed.comms.0".to_string()),
        (&kmos[3], "derived.derived.managed.comms.0".to_string()),
    ];
    for (kmo, legacy) in &injections {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
            .set(outputs::spending_key.eq(legacy))
            .execute(&mut conn)
            .unwrap();
    }

    let found = db.fetch_outputs_with_legacy_key_ids(0, 100).unwrap();
    assert_eq!(
        found.len(),
        injections.len(),
        "substring LIKE filter must catch every nesting depth, including 'derived.derived.managed.*'"
    );

    // Spot-check that each injected string came back so we know the filter did not silently dedupe
    // or skip one variant.
    let returned_keys: std::collections::HashSet<&str> = found.iter().map(|(_, k, _)| k.as_str()).collect();
    for (_, expected) in &injections {
        assert!(
            returned_keys.contains(expected.as_str()),
            "filter did not return injected legacy string '{expected}'"
        );
    }
}

/// Test the full round-trip the migration loop performs on a single legacy `Managed` row:
/// detect via filter, parse, convert via the legacy key manager, write back, confirm the row
/// no longer matches the filter, and confirm an unrelated clean output stays loadable.
#[tokio::test]
async fn test_migrate_legacy_output_key_ids_roundtrip() {
    use std::str::FromStr;

    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection.clone());
    let db = OutputManagerDatabase::new(backend);
    let key_manager = create_new_random_key_manager().await.unwrap();

    // Two outputs: kmo1 will get the legacy injection; kmo2 stays clean as a witness that the
    // migration does not disturb unrelated rows.
    let kmo1 = {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(2000),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        kmo
    };
    let kmo2 = {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(3000),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        kmo
    };
    db.mark_outputs_as_unspent(vec![(kmo1.hash, true), (kmo2.hash, true)])
        .unwrap();

    // Overwrite kmo1's spending_key with the legacy comms-key string.
    let legacy_key_str = "managed.comms.0";
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo1.commitment.to_vec())))
            .set(outputs::spending_key.eq(legacy_key_str))
            .execute(&mut conn)
            .unwrap();
    }

    let found = db.fetch_outputs_with_legacy_key_ids(0, 100).unwrap();
    assert_eq!(found.len(), 1, "filter must find the injected row");
    let (output_id, found_spending, found_script) = found.into_iter().next().unwrap();
    assert_eq!(found_spending, legacy_key_str);

    // Mirror what `migrate_legacy_output_keys` does for one row.
    let legacy_id = LegacyTariKeyId::from_str(&found_spending).expect("must parse as LegacyTariKeyId");
    let current_id = key_manager
        .convert_legacy_tari_key_id_to_current(&legacy_id)
        .expect("conversion must succeed");
    assert_eq!(
        current_id,
        TariKeyId::SpendKey,
        "legacy managed.comms.0 must convert to TariKeyId::SpendKey"
    );
    db.update_output_key_ids(output_id, current_id.to_string(), found_script)
        .unwrap();

    assert!(
        db.fetch_outputs_with_legacy_key_ids(0, 100).unwrap().is_empty(),
        "filter must be empty after the row was converted and written back"
    );

    // Clean output must still be loadable - wallet remains functional across the migration.
    let unspent = db.fetch_sorted_unspent_outputs(&key_manager).unwrap();
    assert!(
        unspent.iter().any(|o| o.hash == kmo2.hash),
        "clean output should still be loadable after migration"
    );
}

/// A legacy `derived.managed.comms.0` key id converts to `TariKeyId::Derived { key: "spend_key" }`, whose string form
/// `derived.spend_key` has a single-token nested key. The row must load through the lazy read path, survive the
/// migration write-back and load again, and the resulting output must round-trip through its serde decoder (offline
/// signing JSON, gRPC `from_json`).
#[tokio::test]
async fn test_legacy_derived_spend_key_reads_migrates_and_reads_again() {
    use std::str::FromStr;

    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let backend = OutputManagerSqliteDatabase::new(connection.clone());
    let db = OutputManagerDatabase::new(backend);
    let key_manager = create_new_random_key_manager().await.unwrap();

    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari::from(2000),
        &OutputFeatures::default(),
        key_manager.key_manager(),
    );
    let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
    db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
    db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();

    let legacy_key_str = "derived.managed.comms.0";
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
            .set(outputs::spending_key.eq(legacy_key_str))
            .execute(&mut conn)
            .unwrap();
    }
    let expected = TariKeyId::Derived {
        key: "spend_key".into(),
    };
    let load = || {
        let unspent = db.fetch_sorted_unspent_outputs(&key_manager).unwrap();
        let output = unspent
            .into_iter()
            .find(|o| o.hash == kmo.hash)
            .expect("the output must load");
        output.wallet_output
    };

    // Lazy read: the current parser rejects the legacy string, the legacy fallback converts it
    let wallet_output = load();
    assert_eq!(wallet_output.commitment_mask_key_id(), &expected);
    let json = serde_json::to_string(&wallet_output).unwrap();
    let decoded: tari_transaction_components::transaction_components::WalletOutput =
        serde_json::from_str(&json).expect("the converted output must decode from JSON");
    assert_eq!(decoded.commitment_mask_key_id(), &expected);

    // Migration write-back, as `migrate_legacy_output_keys` does it
    let found = db.fetch_outputs_with_legacy_key_ids(0, 100).unwrap();
    assert_eq!(found.len(), 1);
    let (output_id, found_spending, found_script) = found.into_iter().next().unwrap();
    assert!(TariKeyId::from_str(&found_spending).is_err());
    let legacy_id = LegacyTariKeyId::from_str(&found_spending).unwrap();
    let current_id = key_manager.convert_legacy_tari_key_id_to_current(&legacy_id).unwrap();
    assert_eq!(current_id, expected);
    assert_eq!(current_id.to_string(), "derived.spend_key");
    assert_eq!(TariKeyId::from_str(&current_id.to_string()).unwrap(), expected);
    db.update_output_key_ids(output_id, current_id.to_string(), found_script)
        .unwrap();
    assert!(db.fetch_outputs_with_legacy_key_ids(0, 100).unwrap().is_empty());

    // Read again, now through the current parser
    assert_eq!(load().commitment_mask_key_id(), &expected);
}

/// Status of the output with the given commitment, read straight from the table.
fn stored_status(connection: &WalletDbConnection, kmo: &DbWalletOutput) -> OutputStatus {
    let mut conn = connection.get_pooled_connection().unwrap();
    let status: i32 = outputs::table
        .select(outputs::status)
        .filter(outputs::commitment.eq(&kmo.commitment.to_vec()))
        .first(&mut conn)
        .unwrap();
    OutputStatus::try_from(status).unwrap()
}

/// Add an output with the given value and mark it unspent.
fn add_mask_test_output<KM: LegacyTransactionKeyManagerInterface>(
    db: &OutputManagerDatabase<OutputManagerSqliteDatabase>,
    key_manager: &KM,
    value: u64,
) -> DbWalletOutput {
    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari::from(value),
        &OutputFeatures::default(),
        key_manager.key_manager(),
    );
    let kmo = DbWalletOutput::from_wallet_output(uo, None, OutputSource::Standard, None, None);
    db.add_unspent_output(kmo.clone(), key_manager).unwrap();
    db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();
    kmo
}

/// A multisig deposit, or an output of a type the wallet does not receive funds in, stays stored but is not counted
/// as available: the wallet cannot spend it alone.
#[tokio::test]
async fn test_only_spendable_outputs_are_available_balance() {
    use tari_transaction_components::transaction_components::OutputType;

    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection));
    let key_manager = create_new_random_key_manager().await.unwrap();
    for (value, source, output_type) in [
        (1000, OutputSource::Standard, OutputType::Standard),
        (5000, OutputSource::Multisig, OutputType::Standard),
        (7000, OutputSource::Standard, OutputType::ValidatorNodeRegistration),
    ] {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures {
                output_type,
                ..Default::default()
            },
            key_manager.key_manager(),
        );
        let kmo = DbWalletOutput::from_wallet_output(uo, None, source, None, None);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();
    }
    for tip in [None, Some(100)] {
        assert_eq!(
            db.get_balance(tip).unwrap().available_balance,
            MicroMinotari::from(1000)
        );
    }
    assert_eq!(db.fetch_all_unspent_outputs(&key_manager).unwrap().len(), 3);
}

/// Selecting specific outputs, an empty list of them, or a must-include list never returns a multisig deposit or an
/// output of a type the wallet does not receive funds in.
#[tokio::test]
async fn test_specific_outputs_only_selects_spendable_outputs() {
    use tari_transaction_components::transaction_components::OutputType;

    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut commitments = Vec::new();
    for (value, source, output_type) in [
        (1000, OutputSource::Standard, OutputType::Standard),
        (5000, OutputSource::Multisig, OutputType::Standard),
        (7000, OutputSource::Standard, OutputType::ValidatorNodeRegistration),
    ] {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures {
                output_type,
                ..Default::default()
            },
            key_manager.key_manager(),
        );
        let kmo = DbWalletOutput::from_wallet_output(uo, None, source, None, None);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();
        commitments.push(kmo.commitment);
    }
    let must_include = UtxoSelectionCriteria {
        filter: UtxoSelectionFilter::MustInclude {
            commitments: commitments.clone(),
        },
        ..Default::default()
    };
    // An amount the must-include outputs cover, so nothing else is added to them
    let selected = db
        .fetch_unspent_outputs_for_spending(&must_include, MicroMinotari::from(1), None, &key_manager)
        .unwrap();
    assert_eq!(
        selected.iter().map(|o| o.wallet_output.value()).collect::<Vec<_>>(),
        vec![MicroMinotari::from(1000)]
    );
    for list in [commitments, vec![]] {
        let selected = db
            .fetch_unspent_outputs_for_spending(
                &UtxoSelectionCriteria::specific(list),
                MicroMinotari::zero(),
                None,
                &key_manager,
            )
            .unwrap();
        assert_eq!(
            selected.iter().map(|o| o.wallet_output.value()).collect::<Vec<_>>(),
            vec![MicroMinotari::from(1000)]
        );
    }
}

/// A multisig deposit, or an output of a type the wallet does not receive funds in, is not counted in any incoming
/// balance, time locked or pending.
#[tokio::test]
async fn test_only_spendable_outputs_are_time_locked_or_pending_balance() {
    use tari_transaction_components::transaction_components::OutputType;

    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    for (source, output_type) in [
        (OutputSource::Standard, OutputType::Standard),
        (OutputSource::Multisig, OutputType::Standard),
        (OutputSource::Standard, OutputType::ValidatorNodeRegistration),
    ] {
        for (value, maturity, status) in [
            (1000, 1000, OutputStatus::Unspent),
            (2000, 0, OutputStatus::UnspentMinedUnconfirmed),
        ] {
            let uo = make_input(
                &mut rand::rng(),
                MicroMinotari::from(value),
                &OutputFeatures {
                    maturity,
                    output_type,
                    ..Default::default()
                },
                key_manager.key_manager(),
            );
            let kmo = DbWalletOutput::from_wallet_output(uo, None, source, None, None);
            db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
            let mut conn = connection.get_pooled_connection().unwrap();
            diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
                .set(outputs::status.eq(status as i32))
                .execute(&mut conn)
                .unwrap();
        }
    }
    let balance = db.get_balance(Some(100)).unwrap();
    assert_eq!(balance.time_locked_balance, Some(MicroMinotari::from(1000)));
    assert_eq!(balance.pending_incoming_balance, MicroMinotari::from(2000));
}

/// An output with a `Nop` script is only counted and selected when the user imported it.
#[tokio::test]
async fn test_nop_script_outputs_only_count_when_imported() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    for (value, source) in [(1000, OutputSource::Standard), (3000, OutputSource::Imported)] {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let kmo = DbWalletOutput::from_wallet_output(uo, None, source, None, None);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
            .set(outputs::script.eq(vec![0x73u8]))
            .execute(&mut conn)
            .unwrap();
    }
    for tip in [None, Some(100)] {
        assert_eq!(
            db.get_balance(tip).unwrap().available_balance,
            MicroMinotari::from(3000)
        );
    }
    let selected = db
        .fetch_unspent_outputs_for_spending(
            &UtxoSelectionCriteria::default(),
            MicroMinotari::zero(),
            None,
            &key_manager,
        )
        .unwrap();
    assert_eq!(
        selected.iter().map(|o| o.wallet_output.value()).collect::<Vec<_>>(),
        vec![MicroMinotari::from(3000)]
    );
}

/// Range-limited selection and the coin bucket counts leave a multisig deposit out, like every other selection.
#[tokio::test]
async fn test_multisig_outputs_are_not_range_selected_or_counted() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection));
    let key_manager = create_new_random_key_manager().await.unwrap();
    for (value, source) in [(1000, OutputSource::Standard), (500, OutputSource::Multisig)] {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari::from(value),
            &OutputFeatures::default(),
            key_manager.key_manager(),
        );
        let kmo = DbWalletOutput::from_wallet_output(uo, None, source, None, None);
        db.add_unspent_output(kmo.clone(), &key_manager).unwrap();
        db.mark_outputs_as_unspent(vec![(kmo.hash, true)]).unwrap();
    }
    let (selected, total) = db
        .get_range_limited_outputs_for_spending(
            &UtxoSelectionCriteria {
                range_limit: Some(RangeLimit {
                    range: 0u64..10_000,
                    transaction_input_limit: 10,
                    target_minimum_amount: 1,
                }),
                ..Default::default()
            },
            None,
            &key_manager,
        )
        .unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(total, MicroMinotari::from(1000));
    let buckets = db.count_outputs_in_ranges(vec![0..10_000], None).unwrap();
    assert_eq!(buckets[0].number_of_outputs, 1);
    assert_eq!(buckets[0].total_value, 1000);
}

/// Only outputs whose commitment does not open to their stored value and mask (or whose mask cannot be checked) are
/// marked Invalid, the completion flag is set, and a second run is a no-op.
#[tokio::test]
async fn test_invalid_mask_migration_marks_only_tampered_outputs() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("invalid mask migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();

    let valid = add_mask_test_output(&db, &key_manager, 2000);
    let tampered = add_mask_test_output(&db, &key_manager, 3000);
    let bad_key = add_mask_test_output(&db, &key_manager, 4000);
    let spent_tampered = add_mask_test_output(&db, &key_manager, 5000);
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        // Stored value no longer matches the commitment
        for (kmo, status) in [
            (&tampered, OutputStatus::Unspent),
            (&spent_tampered, OutputStatus::Spent),
        ] {
            diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
                .set((outputs::value.eq(outputs::value + 1), outputs::status.eq(status as i32)))
                .execute(&mut conn)
                .unwrap();
        }
        // Commitment mask key id cannot be parsed, so the mask cannot be checked
        diesel::update(outputs::table.filter(outputs::commitment.eq(&bad_key.commitment.to_vec())))
            .set(outputs::spending_key.eq("not a key id"))
            .execute(&mut conn)
            .unwrap();
    }
    assert!(
        wallet_db
            .get_client_key_value(INVALID_MASK_MIGRATION_KEY.to_string())
            .unwrap()
            .is_none()
    );

    let outcome = run_invalid_mask_migration(&wallet_db, None, &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Completed(InvalidMaskMigrationSummary {
            scanned: 4,
            mask_mismatches: 2,
            verification_errors: 1,
            unverifiable_left_unchanged: 0,
            marked_invalid: 3,
            transactions_cancelled: 0,
            transactions_not_reconciled: 0,
            transactions_rejected_unverified: 0,
            reconciliation_errors: 0,
        })
    );
    assert_eq!(stored_status(&connection, &valid), OutputStatus::Unspent);
    assert_eq!(stored_status(&connection, &tampered), OutputStatus::Invalid);
    assert_eq!(stored_status(&connection, &spent_tampered), OutputStatus::Invalid);
    assert_eq!(stored_status(&connection, &bad_key), OutputStatus::Invalid);
    assert_eq!(
        wallet_db
            .get_client_key_value(INVALID_MASK_MIGRATION_KEY.to_string())
            .unwrap(),
        Some("3".to_string())
    );

    // A second run does not scan anything, even if a new bad output appears
    let later_tampered = add_mask_test_output(&db, &key_manager, 6000);
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&later_tampered.commitment.to_vec())))
            .set(outputs::value.eq(outputs::value + 1))
            .execute(&mut conn)
            .unwrap();
    }
    let outcome = run_invalid_mask_migration(&wallet_db, None, &db, &key_manager).unwrap();
    assert_eq!(outcome, InvalidMaskMigrationOutcome::AlreadyCompleted);
    assert_eq!(stored_status(&connection, &valid), OutputStatus::Unspent);
    assert_eq!(stored_status(&connection, &later_tampered), OutputStatus::Unspent);
}

/// The migration pages through the table; outputs beyond the first page are still checked, and an already-Invalid
/// output is not rescanned.
#[tokio::test]
async fn test_invalid_mask_migration_pages_and_skips_invalid() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("invalid mask migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();

    let already_invalid = add_mask_test_output(&db, &key_manager, 1000);
    for _ in 0..3 {
        add_mask_test_output(&db, &key_manager, 1000);
    }
    let last = add_mask_test_output(&db, &key_manager, 7000);
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&already_invalid.commitment.to_vec())))
            .set(outputs::status.eq(OutputStatus::Invalid as i32))
            .execute(&mut conn)
            .unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&last.commitment.to_vec())))
            .set(outputs::value.eq(outputs::value - 1))
            .execute(&mut conn)
            .unwrap();
    }

    // Keyset paging only ever returns rows after the cursor and skips Invalid rows
    let first_page = db.fetch_outputs_for_mask_verification(0, 2).unwrap();
    assert_eq!(first_page.len(), 2);
    let second_page = db.fetch_outputs_for_mask_verification(first_page[1].id, 100).unwrap();
    assert_eq!(second_page.len(), 2);
    assert!(second_page.iter().all(|r| r.id > first_page[1].id));

    let outcome = run_invalid_mask_migration(&wallet_db, None, &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Completed(InvalidMaskMigrationSummary {
            scanned: 4,
            mask_mismatches: 1,
            verification_errors: 0,
            unverifiable_left_unchanged: 0,
            marked_invalid: 1,
            transactions_cancelled: 0,
            transactions_not_reconciled: 0,
            transactions_rejected_unverified: 0,
            reconciliation_errors: 0,
        })
    );
    assert_eq!(stored_status(&connection, &last), OutputStatus::Invalid);
    assert_eq!(db.mark_outputs_invalid(vec![]).unwrap(), 0);
}

/// The guarded batch updates used by TXO validation leave a row that is currently Invalid alone unless it is listed
/// as revivable, update every other listed row, and do not treat a skipped row as an error.
#[tokio::test]
async fn test_guarded_revival_updates_do_not_overwrite_unlisted_invalid_rows() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let set_status = |kmo: &DbWalletOutput, status: OutputStatus| {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
            .set(outputs::status.eq(status as i32))
            .execute(&mut conn)
            .unwrap();
    };

    // Received-output upsert
    let invalid_unlisted = add_mask_test_output(&db, &key_manager, 1000);
    let invalid_listed = add_mask_test_output(&db, &key_manager, 1100);
    let unconfirmed = add_mask_test_output(&db, &key_manager, 1200);
    set_status(&invalid_unlisted, OutputStatus::Invalid);
    set_status(&invalid_listed, OutputStatus::Invalid);
    set_status(&unconfirmed, OutputStatus::UnspentMinedUnconfirmed);
    let update = |kmo: &DbWalletOutput| ReceivedOutputInfoForBatch {
        commitment: kmo.commitment.clone(),
        mined_height: 1,
        mined_in_block: FixedHash::from([1u8; 32]),
        confirmed: true,
        mined_timestamp: 0,
    };
    db.set_received_outputs_mined_height_and_statuses_guarded(
        vec![update(&invalid_unlisted), update(&invalid_listed), update(&unconfirmed)],
        vec![invalid_listed.commitment.clone()],
    )
    .unwrap();
    assert_eq!(stored_status(&connection, &invalid_unlisted), OutputStatus::Invalid);
    assert_eq!(stored_status(&connection, &invalid_listed), OutputStatus::Unspent);
    assert_eq!(stored_status(&connection, &unconfirmed), OutputStatus::Unspent);

    // Mark-unspent update
    let invalid_unlisted = add_mask_test_output(&db, &key_manager, 2000);
    let invalid_listed = add_mask_test_output(&db, &key_manager, 2100);
    let spent = add_mask_test_output(&db, &key_manager, 2200);
    set_status(&invalid_unlisted, OutputStatus::Invalid);
    set_status(&invalid_listed, OutputStatus::Invalid);
    set_status(&spent, OutputStatus::Spent);
    db.mark_outputs_as_unspent_guarded(
        vec![
            (invalid_unlisted.hash, true),
            (invalid_listed.hash, true),
            (spent.hash, false),
        ],
        vec![invalid_listed.hash],
    )
    .unwrap();
    assert_eq!(stored_status(&connection, &invalid_unlisted), OutputStatus::Invalid);
    assert_eq!(stored_status(&connection, &invalid_listed), OutputStatus::Unspent);
    assert_eq!(
        stored_status(&connection, &spent),
        OutputStatus::UnspentMinedUnconfirmed
    );

    // The unguarded variants keep their behaviour: every listed row is updated
    db.mark_outputs_as_unspent(vec![(invalid_unlisted.hash, true)]).unwrap();
    assert_eq!(stored_status(&connection, &invalid_unlisted), OutputStatus::Unspent);
}

/// An output whose mask cannot be checked is only marked Invalid if it is spendable or pending: a spent row with an
/// unreadable key id is left as it is, since as an Invalid row it would be fetched by every TXO revalidation run.
#[tokio::test]
async fn test_invalid_mask_migration_leaves_unverifiable_spent_outputs_unchanged() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("invalid mask migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();

    let spent_garbage = add_mask_test_output(&db, &key_manager, 1000);
    let unspent_garbage = add_mask_test_output(&db, &key_manager, 1100);
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        for (kmo, status) in [
            (&spent_garbage, OutputStatus::Spent),
            (&unspent_garbage, OutputStatus::Unspent),
        ] {
            diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
                .set((outputs::spending_key.eq("garbage"), outputs::status.eq(status as i32)))
                .execute(&mut conn)
                .unwrap();
        }
    }

    let outcome = run_invalid_mask_migration(&wallet_db, None, &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Completed(InvalidMaskMigrationSummary {
            scanned: 2,
            mask_mismatches: 0,
            verification_errors: 2,
            unverifiable_left_unchanged: 1,
            marked_invalid: 1,
            transactions_cancelled: 0,
            transactions_not_reconciled: 0,
            transactions_rejected_unverified: 0,
            reconciliation_errors: 0,
        })
    );
    assert_eq!(stored_status(&connection, &spent_garbage), OutputStatus::Spent);
    assert_eq!(stored_status(&connection, &unspent_garbage), OutputStatus::Invalid);
}

/// Fetching invalid outputs for revalidation skips a row that cannot be decoded instead of failing, so one such row
/// cannot stop every other Invalid output from being revalidated.
#[tokio::test]
async fn test_fetch_invalid_outputs_skips_undecodable_rows() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();

    let good = add_mask_test_output(&db, &key_manager, 1000);
    let garbage = add_mask_test_output(&db, &key_manager, 1100);
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table)
            .set(outputs::status.eq(OutputStatus::Invalid as i32))
            .execute(&mut conn)
            .unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&garbage.commitment.to_vec())))
            .set(outputs::spending_key.eq("garbage"))
            .execute(&mut conn)
            .unwrap();
    }

    let invalid = db
        .fetch_invalid_outputs(chrono::Utc::now().timestamp() + 60, &key_manager)
        .unwrap();
    assert_eq!(invalid.len(), 1);
    assert_eq!(invalid[0].commitment, good.commitment);
}

/// A mined timestamp that cannot be represented is stored as a real NULL (not the text 'NULL'), so the row still loads.
#[tokio::test]
async fn test_received_output_update_stores_null_for_unrepresentable_timestamp() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let kmo = add_mask_test_output(&db, &key_manager, 1000);

    db.set_received_outputs_mined_height_and_statuses(vec![ReceivedOutputInfoForBatch {
        commitment: kmo.commitment.clone(),
        mined_height: 1,
        mined_in_block: FixedHash::from([1u8; 32]),
        confirmed: true,
        // Far beyond the range chrono can represent
        mined_timestamp: 1u64 << 62,
    }])
    .unwrap();

    let mut conn = connection.get_pooled_connection().unwrap();
    let is_null: bool = outputs::table
        .select(outputs::mined_timestamp.is_null())
        .filter(outputs::commitment.eq(&kmo.commitment.to_vec()))
        .first(&mut conn)
        .unwrap();
    assert!(is_null, "mined_timestamp must be SQL NULL");
    let loaded = db.fetch_by_commitment(kmo.commitment.clone(), &key_manager).unwrap();
    assert_eq!(loaded.mined_height, Some(1));
    assert_eq!(loaded.mined_timestamp, None);
}

/// Create a completed inbound transaction with the given id and status.
fn completed_inbound_tx(tx_id: u64, status: LegacyTransactionStatus) -> CompletedTransaction {
    completed_tx(tx_id, status, TransactionDirection::Inbound)
}

fn completed_tx(tx_id: u64, status: LegacyTransactionStatus, direction: TransactionDirection) -> CompletedTransaction {
    CompletedTransaction::new(
        tx_id.into(),
        TariAddress::default(),
        TariAddress::default(),
        MicroMinotari::from(1000),
        MicroMinotari::from(0),
        Transaction::new(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            PrivateKey::default(),
            PrivateKey::default(),
        ),
        status,
        chrono::Utc::now(),
        direction,
        None,
        None,
        MemoField::new_open_from_string("test", TxType::PaymentToOther).unwrap(),
        0,
    )
    .unwrap()
}

fn set_received_in_tx(connection: &WalletDbConnection, kmo: &DbWalletOutput, tx_id: i64, status: OutputStatus) {
    let mut conn = connection.get_pooled_connection().unwrap();
    diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
        .set((
            outputs::received_in_tx_id.eq(Some(tx_id)),
            outputs::status.eq(status as i32),
        ))
        .execute(&mut conn)
        .unwrap();
}

fn tamper_value(connection: &WalletDbConnection, kmo: &DbWalletOutput) {
    let mut conn = connection.get_pooled_connection().unwrap();
    diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
        .set(outputs::value.eq(outputs::value + 1))
        .execute(&mut conn)
        .unwrap();
}

/// The migration cancels the transaction each mask-mismatch output was received in (completed: rejected with reason
/// InvalidEncryptedValue; pending inbound: cancelled), so the history matches what a fresh recovery would produce.
/// Transactions of genuine and of merely unverifiable outputs are untouched, a missing transaction does not stop the
/// migration, and a second run is a no-op.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn test_invalid_mask_migration_cancels_coupled_transactions() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("invalid mask migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));

    // tx 1: genuine output, completed
    let genuine = add_mask_test_output(&db, &key_manager, 1000);
    set_received_in_tx(&connection, &genuine, 1, OutputStatus::Unspent);
    tx_db
        .insert_completed_transaction(
            1u64.into(),
            completed_inbound_tx(1, LegacyTransactionStatus::MinedConfirmed),
        )
        .unwrap();
    // tx 2: tampered output, completed
    let tampered_completed = add_mask_test_output(&db, &key_manager, 1100);
    set_received_in_tx(&connection, &tampered_completed, 2, OutputStatus::Unspent);
    tamper_value(&connection, &tampered_completed);
    tx_db
        .insert_completed_transaction(
            2u64.into(),
            completed_inbound_tx(2, LegacyTransactionStatus::MinedConfirmed),
        )
        .unwrap();
    // tx 3: tampered output, pending inbound
    let tampered_pending = add_mask_test_output(&db, &key_manager, 1200);
    set_received_in_tx(&connection, &tampered_pending, 3, OutputStatus::EncumberedToBeReceived);
    tamper_value(&connection, &tampered_pending);
    tx_db
        .add_pending_inbound_transaction(
            3u64.into(),
            InboundTransaction::new(
                3u64.into(),
                TariAddress::default(),
                MicroMinotari::from(1200),
                ReceiverTransactionProtocol::new_placeholder(),
                LegacyTransactionStatus::Pending,
                MemoField::new_open_from_string("test", TxType::PaymentToOther).unwrap(),
                chrono::Utc::now(),
            ),
        )
        .unwrap();
    // tx 4: unverifiable output (unreadable key id), completed; the output is invalidated but its tx is not touched
    let unverifiable = add_mask_test_output(&db, &key_manager, 1300);
    set_received_in_tx(&connection, &unverifiable, 4, OutputStatus::Unspent);
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&unverifiable.commitment.to_vec())))
            .set(outputs::spending_key.eq("garbage"))
            .execute(&mut conn)
            .unwrap();
    }
    tx_db
        .insert_completed_transaction(
            4u64.into(),
            completed_inbound_tx(4, LegacyTransactionStatus::MinedConfirmed),
        )
        .unwrap();
    // tx 99: tampered output whose transaction does not exist
    let orphaned = add_mask_test_output(&db, &key_manager, 1400);
    set_received_in_tx(&connection, &orphaned, 99, OutputStatus::Unspent);
    tamper_value(&connection, &orphaned);

    let outcome = run_invalid_mask_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Completed(InvalidMaskMigrationSummary {
            scanned: 5,
            mask_mismatches: 3,
            verification_errors: 1,
            unverifiable_left_unchanged: 0,
            marked_invalid: 4,
            transactions_cancelled: 2,
            transactions_not_reconciled: 1,
            transactions_rejected_unverified: 0,
            reconciliation_errors: 0,
        })
    );
    for kmo in [&tampered_completed, &tampered_pending, &unverifiable, &orphaned] {
        assert_eq!(stored_status(&connection, kmo), OutputStatus::Invalid);
    }
    assert_eq!(stored_status(&connection, &genuine), OutputStatus::Unspent);

    let completed = |id: u64| tx_db.get_completed_transaction_cancelled_or_not(id.into()).unwrap();
    assert_eq!(completed(1).cancelled, None);
    assert_eq!(completed(1).status, LegacyTransactionStatus::MinedConfirmed);
    assert_eq!(
        completed(2).cancelled,
        Some(TxCancellationReason::InvalidEncryptedValue)
    );
    assert_eq!(completed(2).status, LegacyTransactionStatus::Rejected);
    assert_eq!(completed(4).cancelled, None);
    assert_eq!(completed(4).status, LegacyTransactionStatus::MinedConfirmed);
    match tx_db.get_any_transaction(3u64.into()).unwrap() {
        Some(WalletTransaction::PendingInbound(tx)) => assert!(tx.cancelled),
        other => panic!("expected pending inbound tx 3, got {other:?}"),
    }

    // Cancelling again is a no-op
    assert_eq!(
        tx_db
            .cancel_for_invalid_output(2u64.into(), TxCancellationReason::InvalidEncryptedValue)
            .unwrap(),
        InvalidOutputTxOutcome::AlreadyCancelled
    );
    assert_eq!(
        tx_db
            .cancel_for_invalid_output(3u64.into(), TxCancellationReason::InvalidEncryptedValue)
            .unwrap(),
        InvalidOutputTxOutcome::AlreadyCancelled
    );

    // A second run does nothing
    assert_eq!(
        run_invalid_mask_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap(),
        InvalidMaskMigrationOutcome::AlreadyCompleted
    );
    assert_eq!(completed(1).cancelled, None);
    assert_eq!(completed(4).cancelled, None);
}

/// A sink that fails on some transactions (retryably or not) and delegates everything else.
struct FailingSink<'a, T: InvalidOutputTransactionSink> {
    inner: &'a T,
    retryable_fail: TxId,
    permanent_fail: TxId,
}

impl<T: InvalidOutputTransactionSink> InvalidOutputTransactionSink for FailingSink<'_, T> {
    fn cancel_for_invalid_output(
        &self,
        tx_id: TxId,
        reason: TxCancellationReason,
    ) -> Result<InvalidOutputTxOutcome, InvalidOutputTxError> {
        if tx_id == self.retryable_fail || tx_id == self.permanent_fail {
            return Err(InvalidOutputTxError {
                retryable: tx_id == self.retryable_fail,
                message: "simulated storage error".to_string(),
            });
        }
        self.inner.cancel_for_invalid_output(tx_id, reason)
    }

    fn spent_by_own_mined_transaction(
        &self,
        tx_id: TxId,
        commitment: &CompressedCommitment,
    ) -> Result<bool, InvalidOutputTxError> {
        self.inner.spent_by_own_mined_transaction(tx_id, commitment)
    }
}

/// Transaction reconciliation never holds the outputs back: every mismatch output is marked Invalid and the flag is
/// written even when cancelling a coupled transaction fails. A retryable failure is kept under the pending key and the
/// next start retries only that transaction, without rescanning, then clears the key; a non-retryable failure is
/// dropped.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn test_invalid_mask_migration_retries_after_reconciliation_error() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("invalid mask migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));

    let mut tampered = Vec::new();
    for (tx_id, value) in [(1u64, 1000u64), (2, 1100), (3, 1200)] {
        let kmo = add_mask_test_output(&db, &key_manager, value);
        set_received_in_tx(&connection, &kmo, i64::try_from(tx_id).unwrap(), OutputStatus::Unspent);
        tamper_value(&connection, &kmo);
        tx_db
            .insert_completed_transaction(
                tx_id.into(),
                completed_inbound_tx(tx_id, LegacyTransactionStatus::MinedConfirmed),
            )
            .unwrap();
        tampered.push(kmo);
    }
    let cancelled = |id: u64| {
        tx_db
            .get_completed_transaction_cancelled_or_not(id.into())
            .unwrap()
            .cancelled
    };
    let pending_key = || {
        wallet_db
            .get_client_key_value(INVALID_MASK_PENDING_TXS_KEY.to_string())
            .unwrap()
    };

    let failing = FailingSink {
        inner: &tx_db,
        retryable_fail: 2u64.into(),
        permanent_fail: 3u64.into(),
    };
    let outcome = run_invalid_mask_migration(&wallet_db, Some(&failing), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Incomplete(InvalidMaskMigrationSummary {
            scanned: 3,
            mask_mismatches: 3,
            verification_errors: 0,
            unverifiable_left_unchanged: 0,
            marked_invalid: 3,
            transactions_cancelled: 1,
            transactions_not_reconciled: 1,
            transactions_rejected_unverified: 0,
            reconciliation_errors: 1,
        })
    );
    // Every mismatch output is Invalid, whatever happened to its transaction
    for kmo in &tampered {
        assert_eq!(stored_status(&connection, kmo), OutputStatus::Invalid);
    }
    assert_eq!(cancelled(1), Some(TxCancellationReason::InvalidEncryptedValue));
    assert_eq!(cancelled(2), None);
    assert_eq!(cancelled(3), None);
    assert!(
        wallet_db
            .get_client_key_value(INVALID_MASK_MIGRATION_KEY.to_string())
            .unwrap()
            .is_some(),
        "the outputs are done, so the main flag is written"
    );
    // Only the retryable failure stays pending
    assert_eq!(pending_key(), Some("2".to_string()));

    // Next start, healthy sink: no rescan, only the pending transaction is retried, and the key is cleared
    let outcome = run_invalid_mask_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Completed(InvalidMaskMigrationSummary {
            transactions_cancelled: 1,
            ..Default::default()
        })
    );
    assert_eq!(cancelled(2), Some(TxCancellationReason::InvalidEncryptedValue));
    assert_eq!(cancelled(3), None, "a non-retryable failure is not retried");
    assert_eq!(pending_key(), None);

    // And after that the migration is simply done
    assert_eq!(
        run_invalid_mask_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap(),
        InvalidMaskMigrationOutcome::AlreadyCompleted
    );
}

/// The pending key lives in the app-writable client key/value store, so every id in it is re-verified against the
/// outputs table before it is cancelled: ids with no received output that definitely fails the mask check (a genuine
/// inbound transaction, an outbound one) are dropped without being cancelled, and the key is cleared. A legitimately
/// pending id is still cancelled.
#[tokio::test]
async fn test_invalid_mask_migration_ignores_unverified_pending_tx_ids() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("invalid mask migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));

    // tx 10: genuine inbound; tx 20: outbound with a genuine change output; tx 30: legitimately pending (tampered)
    for (tx_id, direction, tamper) in [
        (10u64, TransactionDirection::Inbound, false),
        (20, TransactionDirection::Outbound, false),
        (30, TransactionDirection::Inbound, true),
    ] {
        let kmo = add_mask_test_output(&db, &key_manager, 1000 + tx_id);
        set_received_in_tx(&connection, &kmo, i64::try_from(tx_id).unwrap(), OutputStatus::Unspent);
        if tamper {
            tamper_value(&connection, &kmo);
            // Already marked by an earlier run
            let mut conn = connection.get_pooled_connection().unwrap();
            diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
                .set(outputs::status.eq(OutputStatus::Invalid as i32))
                .execute(&mut conn)
                .unwrap();
        }
        tx_db
            .insert_completed_transaction(
                tx_id.into(),
                completed_tx(tx_id, LegacyTransactionStatus::MinedConfirmed, direction),
            )
            .unwrap();
    }
    // A completed migration with injected pending ids (plus one with no outputs at all)
    wallet_db
        .set_client_key_value(INVALID_MASK_MIGRATION_KEY.to_string(), "1".to_string())
        .unwrap();
    wallet_db
        .set_client_key_value(INVALID_MASK_PENDING_TXS_KEY.to_string(), "10,20,30,40".to_string())
        .unwrap();

    let outcome = run_invalid_mask_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Completed(InvalidMaskMigrationSummary {
            transactions_cancelled: 1,
            transactions_rejected_unverified: 3,
            ..Default::default()
        })
    );
    let cancelled = |id: u64| {
        tx_db
            .get_completed_transaction_cancelled_or_not(id.into())
            .unwrap()
            .cancelled
    };
    assert_eq!(cancelled(10), None);
    assert_eq!(cancelled(20), None);
    assert_eq!(cancelled(30), Some(TxCancellationReason::InvalidEncryptedValue));
    assert_eq!(
        wallet_db
            .get_client_key_value(INVALID_MASK_PENDING_TXS_KEY.to_string())
            .unwrap(),
        None
    );
}

/// A mismatched output whose received_in_tx_id points at an outbound transaction (a change output carries its
/// payment's id) is still marked Invalid, but the outbound transaction is never cancelled: the sink refuses it, and it
/// is counted and dropped rather than retried.
#[tokio::test]
async fn test_invalid_mask_migration_does_not_cancel_outbound_transactions() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("invalid mask migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));

    let change = add_mask_test_output(&db, &key_manager, 1000);
    set_received_in_tx(&connection, &change, 5, OutputStatus::Unspent);
    tamper_value(&connection, &change);
    tx_db
        .insert_completed_transaction(
            5u64.into(),
            completed_tx(
                5,
                LegacyTransactionStatus::MinedConfirmed,
                TransactionDirection::Outbound,
            ),
        )
        .unwrap();

    let outcome = run_invalid_mask_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Completed(InvalidMaskMigrationSummary {
            scanned: 1,
            mask_mismatches: 1,
            marked_invalid: 1,
            transactions_rejected_unverified: 1,
            ..Default::default()
        })
    );
    assert_eq!(stored_status(&connection, &change), OutputStatus::Invalid);
    let tx = tx_db.get_completed_transaction_cancelled_or_not(5u64.into()).unwrap();
    assert_eq!(tx.cancelled, None);
    assert_eq!(tx.status, LegacyTransactionStatus::MinedConfirmed);
    assert_eq!(
        wallet_db
            .get_client_key_value(INVALID_MASK_PENDING_TXS_KEY.to_string())
            .unwrap(),
        None
    );
    // The sink itself refuses, so an id injected into the pending key cannot get it cancelled either
    assert_eq!(
        tx_db
            .cancel_for_invalid_output(5u64.into(), TxCancellationReason::InvalidEncryptedValue)
            .unwrap(),
        InvalidOutputTxOutcome::NotInbound("completed outbound transaction")
    );
}

/// The direction of a faux record of a scanned output comes from the sender-controlled memo, so it is not trusted: a
/// OneSidedConfirmed record marked Outbound and coupled to a mismatched output is still cancelled, while an
/// interactively built MinedConfirmed Outbound transaction in the same position is not.
#[tokio::test]
async fn test_invalid_mask_migration_cancels_faux_records_whatever_their_direction() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("invalid mask migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));

    for (tx_id, status) in [
        (7u64, LegacyTransactionStatus::OneSidedConfirmed),
        (8, LegacyTransactionStatus::MinedConfirmed),
    ] {
        let kmo = add_mask_test_output(&db, &key_manager, 1000 + tx_id);
        set_received_in_tx(&connection, &kmo, i64::try_from(tx_id).unwrap(), OutputStatus::Unspent);
        tamper_value(&connection, &kmo);
        tx_db
            .insert_completed_transaction(
                tx_id.into(),
                completed_tx(tx_id, status, TransactionDirection::Outbound),
            )
            .unwrap();
    }

    let outcome = run_invalid_mask_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        InvalidMaskMigrationOutcome::Completed(InvalidMaskMigrationSummary {
            scanned: 2,
            mask_mismatches: 2,
            marked_invalid: 2,
            transactions_cancelled: 1,
            transactions_rejected_unverified: 1,
            ..Default::default()
        })
    );
    let faux = tx_db.get_completed_transaction_cancelled_or_not(7u64.into()).unwrap();
    assert_eq!(faux.cancelled, Some(TxCancellationReason::InvalidEncryptedValue));
    assert_eq!(faux.status, LegacyTransactionStatus::Rejected);
    let interactive = tx_db.get_completed_transaction_cancelled_or_not(8u64.into()).unwrap();
    assert_eq!(interactive.cancelled, None);
    assert_eq!(interactive.status, LegacyTransactionStatus::MinedConfirmed);
}

/// The exclusive spend migration marks every stored output the wallet cannot spend alone Invalid and cancels the
/// transaction it was received in with a reason revalidation does not undo. The wallet's own outputs, its own L2-bound
/// burns and user imports with a Nop script are left alone, and a second run is a no-op.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn test_exclusive_spend_migration_marks_outputs_the_wallet_cannot_spend_alone() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("exclusive spend migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));

    let shape = |output_type, nop, source, received, covenant| OutputShape {
        output_type,
        nop,
        source,
        received,
        covenant,
    };
    // (shape, flagged)
    let cases = [
        // A received output with a Nop script
        (
            shape(OutputType::Standard, true, OutputSource::Standard, true, false),
            true,
        ),
        // A received burn
        (shape(OutputType::Burn, false, OutputSource::Burn, true, false), true),
        // A covenant, even on the wallet's own output
        (
            shape(OutputType::Standard, true, OutputSource::Standard, false, true),
            true,
        ),
        // A user import keeps the type rule
        (shape(OutputType::Burn, true, OutputSource::Imported, true, false), true),
        // A Nop output opened with the view key that is not a burn
        (
            shape(OutputType::Standard, true, OutputSource::Standard, false, false),
            true,
        ),
        // A stealth / one-sided payment
        (
            shape(OutputType::Standard, false, OutputSource::StealthOneSided, true, false),
            false,
        ),
        // A one-sided coinbase
        (
            shape(OutputType::Coinbase, false, OutputSource::Coinbase, true, false),
            false,
        ),
        // The wallet's own burn, opened with its view key
        (shape(OutputType::Burn, true, OutputSource::Burn, false, false), false),
        // The wallet's own L2-bound burn, encrypted to the claim key
        (
            shape(OutputType::Burn, true, OutputSource::Standard, true, false),
            false,
        ),
        // A user import with a Nop script
        (
            shape(OutputType::Standard, true, OutputSource::Imported, true, false),
            false,
        ),
    ];
    let mut stored = Vec::new();
    for (i, (shape, flagged)) in cases.iter().enumerate() {
        let tx_id = 100 + i as u64;
        let kmo = add_shaped_output(
            &connection,
            &db,
            &key_manager,
            1000 + tx_id,
            shape,
            OutputStatus::Unspent,
        );
        set_received_in_tx(&connection, &kmo, i64::try_from(tx_id).unwrap(), OutputStatus::Unspent);
        tx_db
            .insert_completed_transaction(
                tx_id.into(),
                completed_inbound_tx(tx_id, LegacyTransactionStatus::OneSidedConfirmed),
            )
            .unwrap();
        stored.push((kmo, tx_id, *flagged));
    }

    let outcome = run_exclusive_spend_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        ExclusiveSpendMigrationOutcome::Completed(ExclusiveSpendMigrationSummary {
            scanned: 10,
            covenants: 1,
            scripts_not_bound_to_wallet: 2,
            output_types: 2,
            marked_invalid: 5,
            transactions_cancelled: 5,
            ..Default::default()
        })
    );
    // Revalidation does not undo the cancellations
    tx_db.mark_all_non_coinbases_transactions_as_unvalidated().unwrap();
    tx_db.mark_all_rejected_transactions_as_unvalidated().unwrap();
    for (i, (kmo, tx_id, flagged)) in stored.iter().enumerate() {
        let tx = tx_db
            .get_completed_transaction_cancelled_or_not((*tx_id).into())
            .unwrap();
        if *flagged {
            assert_eq!(stored_status(&connection, kmo), OutputStatus::Invalid, "case {i}");
            assert_eq!(
                tx.cancelled,
                Some(TxCancellationReason::NotExclusivelySpendable),
                "case {i}"
            );
        } else {
            assert_eq!(stored_status(&connection, kmo), OutputStatus::Unspent, "case {i}");
            assert_eq!(tx.cancelled, None, "case {i}");
        }
    }
    assert_eq!(
        wallet_db
            .get_client_key_value(EXCLUSIVE_SPEND_MIGRATION_KEY.to_string())
            .unwrap(),
        Some("5".to_string())
    );

    // The flag stops a second run, even if a new bad output appears
    let later = add_shaped_output(
        &connection,
        &db,
        &key_manager,
        5000,
        &shape(OutputType::Standard, true, OutputSource::Standard, true, false),
        OutputStatus::Unspent,
    );
    assert_eq!(
        run_exclusive_spend_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap(),
        ExclusiveSpendMigrationOutcome::AlreadyCompleted
    );
    assert_eq!(stored_status(&connection, &later), OutputStatus::Unspent);
}

/// A transaction id injected into the pending key is only cancelled if an output received in it fails the check.
#[tokio::test]
async fn test_exclusive_spend_migration_ignores_unverified_pending_tx_ids() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("exclusive spend migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));
    tx_db
        .insert_completed_transaction(
            9u64.into(),
            completed_inbound_tx(9, LegacyTransactionStatus::MinedConfirmed),
        )
        .unwrap();
    wallet_db
        .set_client_key_value(EXCLUSIVE_SPEND_PENDING_TXS_KEY.to_string(), "9".to_string())
        .unwrap();

    let outcome = run_exclusive_spend_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        ExclusiveSpendMigrationOutcome::Completed(ExclusiveSpendMigrationSummary {
            transactions_rejected_unverified: 1,
            ..Default::default()
        })
    );
    let tx = tx_db.get_completed_transaction_cancelled_or_not(9u64.into()).unwrap();
    assert_eq!(tx.cancelled, None);
    assert!(
        wallet_db
            .get_client_key_value(EXCLUSIVE_SPEND_PENDING_TXS_KEY.to_string())
            .unwrap()
            .is_none()
    );
}

/// A deposit record already cancelled for a reason revalidation clears (here Orphan) is re-cancelled with the sticky
/// reason, so revalidation cannot bring it back.
#[tokio::test]
async fn test_exclusive_spend_migration_replaces_a_cancellation_revalidation_would_undo() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("exclusive spend migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));
    let received_nop = OutputShape {
        output_type: OutputType::Standard,
        nop: true,
        source: OutputSource::Standard,
        received: true,
        covenant: false,
    };
    let kmo = add_shaped_output(
        &connection,
        &db,
        &key_manager,
        1000,
        &received_nop,
        OutputStatus::Unspent,
    );
    set_received_in_tx(&connection, &kmo, 3, OutputStatus::Unspent);
    tx_db
        .insert_completed_transaction(
            3u64.into(),
            completed_inbound_tx(3, LegacyTransactionStatus::OneSidedConfirmed),
        )
        .unwrap();
    tx_db
        .reject_completed_transaction(3u64.into(), TxCancellationReason::Orphan, None)
        .unwrap();

    let outcome = run_exclusive_spend_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert!(matches!(
        outcome,
        ExclusiveSpendMigrationOutcome::Completed(ExclusiveSpendMigrationSummary {
            transactions_cancelled: 1,
            ..
        })
    ));
    tx_db.mark_all_rejected_transactions_as_unvalidated().unwrap();
    let tx = tx_db.get_completed_transaction_cancelled_or_not(3u64.into()).unwrap();
    assert_eq!(tx.cancelled, Some(TxCancellationReason::NotExclusivelySpendable));
}

/// An output whose view key check fails (here its stored commitment is not a valid point, though its encrypted data
/// opens with the view key) cannot be told apart from a received one, so the migration leaves it as it is.
#[tokio::test]
async fn test_exclusive_spend_migration_leaves_unverifiable_outputs_unchanged() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("exclusive spend migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let nop = OutputShape {
        output_type: OutputType::Standard,
        nop: true,
        source: OutputSource::Standard,
        received: false,
        covenant: false,
    };
    let kmo = add_shaped_output(&connection, &db, &key_manager, 1000, &nop, OutputStatus::Unspent);
    let bad_commitment = CompressedCommitment::from_vec(&vec![0xff; 32]).unwrap();
    let encrypted_data = EncryptedData::encrypt_data(
        &key_manager.get_private_view_key(),
        &bad_commitment,
        MicroMinotari::from(1000),
        &PrivateKey::random(&mut rand::rng()),
        MemoField::new_empty(),
    )
    .unwrap();
    {
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
            .set((
                outputs::commitment.eq(bad_commitment.to_vec()),
                outputs::encrypted_data.eq(encrypted_data.to_byte_vec()),
            ))
            .execute(&mut conn)
            .unwrap();
    }

    let outcome = run_exclusive_spend_migration(&wallet_db, None, &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        ExclusiveSpendMigrationOutcome::Completed(ExclusiveSpendMigrationSummary {
            scanned: 1,
            unverifiable: 1,
            ..Default::default()
        })
    );
    let mut conn = connection.get_pooled_connection().unwrap();
    let status: i32 = outputs::table
        .select(outputs::status)
        .filter(outputs::commitment.eq(bad_commitment.to_vec()))
        .first(&mut conn)
        .unwrap();
    assert_eq!(OutputStatus::try_from(status).unwrap(), OutputStatus::Unspent);
}

/// A transaction of this wallet with the given status and direction, spending `inputs`.
fn own_spend(
    tx_id: u64,
    status: LegacyTransactionStatus,
    direction: TransactionDirection,
    inputs: Vec<tari_transaction_components::transaction_components::TransactionInput>,
) -> CompletedTransaction {
    let mut tx = completed_tx(tx_id, status, direction);
    tx.transaction = Transaction::new(
        inputs,
        Vec::new(),
        Vec::new(),
        PrivateKey::default(),
        PrivateKey::default(),
    );
    tx
}

/// A row the wallet itself spent in a mined transaction is left as it is, with its receiving record. A row spent by
/// someone else, or whose recorded spend is stale (cancelled, not mined, or not spending it), is flagged and its
/// receiving record cancelled.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn test_exclusive_spend_migration_leaves_outputs_the_wallet_spent() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("exclusive spend migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));
    let received_nop = OutputShape {
        output_type: OutputType::Standard,
        nop: true,
        source: OutputSource::Standard,
        received: true,
        covenant: false,
    };
    // (spent in, flagged)
    let cases = [
        // Spent by this wallet in a mined transaction
        (Some(20u64), false),
        // Spent by this wallet in a mined spend to itself (a coin join), which is stored as inbound
        (Some(24), false),
        // Spent by someone else: no spend of ours recorded
        (None, true),
        // Stale: our spend was never mined
        (Some(21), true),
        // Stale: our mined spend does not spend this output
        (Some(22), true),
        // Stale: our spend was cancelled
        (Some(23), true),
    ];
    let mut stored = Vec::new();
    for (i, (spent_in, flagged)) in cases.iter().enumerate() {
        let received_in = 10 + i as u64;
        let kmo = add_shaped_output(
            &connection,
            &db,
            &key_manager,
            1000 + received_in,
            &received_nop,
            OutputStatus::Spent,
        );
        set_received_in_tx(
            &connection,
            &kmo,
            i64::try_from(received_in).unwrap(),
            OutputStatus::Spent,
        );
        if let Some(spent_in) = spent_in {
            let mut conn = connection.get_pooled_connection().unwrap();
            diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
                .set(outputs::spent_in_tx_id.eq(Some(i64::try_from(*spent_in).unwrap())))
                .execute(&mut conn)
                .unwrap();
        }
        tx_db
            .insert_completed_transaction(
                received_in.into(),
                completed_inbound_tx(received_in, LegacyTransactionStatus::OneSidedConfirmed),
            )
            .unwrap();
        stored.push((kmo, received_in, *flagged));
    }
    let input = |i: usize| stored[i].0.wallet_output.to_transaction_input(&key_manager).unwrap();
    let outbound = TransactionDirection::Outbound;
    for (tx_id, status, direction, inputs) in [
        (20, LegacyTransactionStatus::MinedConfirmed, outbound, vec![input(0)]),
        (
            24,
            LegacyTransactionStatus::MinedConfirmed,
            TransactionDirection::Inbound,
            vec![input(1)],
        ),
        (21, LegacyTransactionStatus::Broadcast, outbound, vec![input(3)]),
        (22, LegacyTransactionStatus::MinedConfirmed, outbound, vec![input(0)]),
        (23, LegacyTransactionStatus::MinedConfirmed, outbound, vec![input(5)]),
    ] {
        tx_db
            .insert_completed_transaction(tx_id.into(), own_spend(tx_id, status, direction, inputs))
            .unwrap();
    }
    tx_db
        .reject_completed_transaction(23u64.into(), TxCancellationReason::UserCancelled, None)
        .unwrap();

    let outcome = run_exclusive_spend_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        ExclusiveSpendMigrationOutcome::Completed(ExclusiveSpendMigrationSummary {
            scanned: 6,
            scripts_not_bound_to_wallet: 4,
            skipped_spent_by_wallet: 2,
            marked_invalid: 4,
            transactions_cancelled: 4,
            ..Default::default()
        })
    );
    for (i, (kmo, received_in, flagged)) in stored.iter().enumerate() {
        let tx = tx_db
            .get_completed_transaction_cancelled_or_not((*received_in).into())
            .unwrap();
        if *flagged {
            assert_eq!(stored_status(&connection, kmo), OutputStatus::Invalid, "case {i}");
            assert_eq!(
                tx.cancelled,
                Some(TxCancellationReason::NotExclusivelySpendable),
                "case {i}"
            );
        } else {
            assert_eq!(stored_status(&connection, kmo), OutputStatus::Spent, "case {i}");
            assert_eq!(tx.cancelled, None, "case {i}");
        }
    }
}

/// Only received outputs whose script ends in a key the scanners checked are kept. The HTLCs this wallet sends (stored
/// with source Standard) are its own; any other shape is judged as a received output.
#[tokio::test]
async fn test_exclusive_spend_migration_checks_received_script_shapes() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("exclusive spend migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let key = || Opcode::PushPubKey(Box::default());
    let htlc = |refund_key: CompressedPublicKey| {
        TariScript::new(vec![
            Opcode::HashSha256,
            Opcode::PushHash(Box::new([0u8; 32])),
            Opcode::Equal,
            Opcode::IfThen,
            key(),
            Opcode::Else,
            Opcode::CheckHeightVerify(100),
            Opcode::PushPubKey(Box::new(refund_key)),
            Opcode::EndIf,
        ])
        .unwrap()
    };
    let own_htlc = htlc(key_manager.get_spend_key().pub_key);
    // (source, script, flagged)
    let cases = [
        // The HTLCs this wallet sends, refundable with its own spend key
        (OutputSource::Standard, own_htlc.clone(), false),
        (OutputSource::NonStandardScript, own_htlc, false),
        // An HTLC refundable by someone else, and legacy imports stored with source Standard
        (OutputSource::Standard, htlc(CompressedPublicKey::default()), true),
        (
            OutputSource::Standard,
            TariScript::new(vec![Opcode::CheckMultiSig(
                1,
                1,
                vec![Default::default()],
                Box::new([0u8; 32]),
            )])
            .unwrap(),
            true,
        ),
        (OutputSource::Standard, TariScript::new(vec![]).unwrap(), true),
        (
            OutputSource::StealthOneSided,
            TariScript::new(vec![key(), Opcode::Drop, key()]).unwrap(),
            false,
        ),
        (
            OutputSource::Multisig,
            TariScript::new(vec![
                Opcode::CheckMultiSigVerify(1, 1, vec![Default::default()], Box::new([0u8; 32])),
                key(),
            ])
            .unwrap(),
            false,
        ),
        (OutputSource::StealthOneSided, TariScript::new(vec![]).unwrap(), true),
        (
            OutputSource::OneSided,
            TariScript::new(vec![key(), key()]).unwrap(),
            true,
        ),
    ];
    let mut stored = Vec::new();
    for (i, (source, script, flagged)) in cases.into_iter().enumerate() {
        let shape = OutputShape {
            output_type: OutputType::Standard,
            nop: false,
            source,
            received: true,
            covenant: false,
        };
        let kmo = add_shaped_output(
            &connection,
            &db,
            &key_manager,
            1000 + i as u64,
            &shape,
            OutputStatus::Unspent,
        );
        let mut conn = connection.get_pooled_connection().unwrap();
        diesel::update(outputs::table.filter(outputs::commitment.eq(&kmo.commitment.to_vec())))
            .set(outputs::script.eq(script.to_bytes()))
            .execute(&mut conn)
            .unwrap();
        stored.push((kmo, flagged));
    }

    let outcome = run_exclusive_spend_migration(&wallet_db, None, &db, &key_manager).unwrap();
    assert!(matches!(
        outcome,
        ExclusiveSpendMigrationOutcome::Completed(ExclusiveSpendMigrationSummary {
            scripts_not_bound_to_wallet: 5,
            marked_invalid: 5,
            ..
        })
    ));
    for (i, (kmo, flagged)) in stored.iter().enumerate() {
        let expected = if *flagged {
            OutputStatus::Invalid
        } else {
            OutputStatus::Unspent
        };
        assert_eq!(stored_status(&connection, kmo), expected, "case {i}");
    }
}

/// An output that is already Invalid and fails the check still has the record of receiving it cancelled.
#[tokio::test]
async fn test_exclusive_spend_migration_cancels_records_of_outputs_already_invalid() {
    let (connection, _tempdir) = get_temp_sqlite_database_connection();
    let wallet_db = WalletDatabase::new(
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("exclusive spend migration")).unwrap(),
    );
    let db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(connection.clone()));
    let key_manager = create_new_random_key_manager().await.unwrap();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let tx_db = TransactionDatabase::new(TransactionServiceSqliteDatabase::new(
        connection.clone(),
        XChaCha20Poly1305::new(Key::from_slice(&key)),
    ));
    let received_nop = OutputShape {
        output_type: OutputType::Standard,
        nop: true,
        source: OutputSource::Standard,
        received: true,
        covenant: false,
    };
    let kmo = add_shaped_output(
        &connection,
        &db,
        &key_manager,
        1000,
        &received_nop,
        OutputStatus::Invalid,
    );
    set_received_in_tx(&connection, &kmo, 4, OutputStatus::Invalid);
    tx_db
        .insert_completed_transaction(
            4u64.into(),
            completed_inbound_tx(4, LegacyTransactionStatus::OneSidedConfirmed),
        )
        .unwrap();

    let outcome = run_exclusive_spend_migration(&wallet_db, Some(&tx_db), &db, &key_manager).unwrap();
    assert_eq!(
        outcome,
        ExclusiveSpendMigrationOutcome::Completed(ExclusiveSpendMigrationSummary {
            scanned: 1,
            scripts_not_bound_to_wallet: 1,
            transactions_cancelled: 1,
            ..Default::default()
        })
    );
    assert_eq!(stored_status(&connection, &kmo), OutputStatus::Invalid);
    let tx = tx_db.get_completed_transaction_cancelled_or_not(4u64.into()).unwrap();
    assert_eq!(tx.cancelled, Some(TxCancellationReason::NotExclusivelySpendable));
}
