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

use diesel::prelude::*;
use minotari_wallet::{
    output_manager_service::storage::{
        OutputSource,
        OutputStatus,
        database::OutputManagerDatabase,
        models::DbWalletOutput,
        sqlite_db::OutputManagerSqliteDatabase,
    },
    schema::outputs,
    storage::sqlite_utilities::WalletDbConnection,
};
use rand::{CryptoRng, Rng};
use tari_common_sqlite::sqlite_connection_pool::PooledDbConnection;
use tari_script::{ExecutionStack, TariScript, push_pubkey_script, script};
use tari_transaction_components::{
    MicroMinotari,
    covenant,
    key_manager::{KeyManager, TransactionKeyManagerInterface},
    test_helpers::{TestParams, UtxoTestParams, create_wallet_output_with_data},
    transaction_components::{OutputFeatures, OutputType, WalletOutput},
};
use tari_transaction_key_manager::legacy_key_manager::{LegacyTransactionKeyManagerInterface, MemoryKeyManager};
use tari_utilities::ByteArray;

pub fn make_input<R: Rng + CryptoRng>(
    _rng: &mut R,
    val: MicroMinotari,
    features: &OutputFeatures,
    key_manager: &KeyManager,
) -> WalletOutput {
    let test_params = TestParams::new(key_manager);
    create_wallet_output_with_data(TariScript::default(), features.clone(), &test_params, val, key_manager).unwrap()
}

pub async fn make_fake_input_from_copy(wallet_output: &mut WalletOutput, key_manager: &KeyManager) -> WalletOutput {
    let (commitment_mask_key, script_key) = key_manager.get_next_commitment_mask_and_script_key().unwrap();
    wallet_output
        .set_commitment_mask_key_id(commitment_mask_key.key_id, key_manager)
        .unwrap();
    wallet_output.set_script_key_id(script_key.key_id);
    wallet_output.clone()
}

pub fn make_input_with_features<R: Rng + CryptoRng>(
    _rng: &mut R,
    value: MicroMinotari,
    features: OutputFeatures,
    key_manager: &KeyManager,
) -> WalletOutput {
    let test_params = TestParams::new(key_manager);
    test_params
        .create_output(
            UtxoTestParams {
                value,
                script: push_pubkey_script(&test_params.script_key_pk),
                features,
                input_data: Some(ExecutionStack::default()),
                ..Default::default()
            },
            key_manager,
        )
        .unwrap()
}

/// This macro unlocks a Mutex or RwLock. If the lock is
/// poisoned (i.e. panic while unlocked) the last value
/// before the panic is used.
macro_rules! acquire_lock {
    ($e:expr, $m:ident) => {
        match $e.$m() {
            Ok(lock) => lock,
            Err(poisoned) => {
                log::warn!(target: "wallet", "Lock has been POISONED and will be silently recovered");
                poisoned.into_inner()
            },
        }
    };
    ($e:expr) => {
        acquire_lock!($e, lock)
    };
}

/// How a stored test output looks, for the exclusive spend checks.
pub struct OutputShape {
    pub output_type: OutputType,
    /// A `Nop` script rather than a `PushPubKey` one
    pub nop: bool,
    pub source: OutputSource,
    /// Its encrypted data does not open with the wallet's view key, as for an output received from someone else
    pub received: bool,
    pub covenant: bool,
}

/// Store an output of the given shape with `status`.
pub fn add_shaped_output(
    connection: &WalletDbConnection,
    db: &OutputManagerDatabase<OutputManagerSqliteDatabase>,
    key_manager: &MemoryKeyManager,
    value: u64,
    shape: &OutputShape,
    status: OutputStatus,
) -> DbWalletOutput {
    let features = OutputFeatures {
        output_type: shape.output_type,
        ..Default::default()
    };
    let script = if shape.nop {
        script!(Nop).unwrap()
    } else {
        TariScript::default()
    };
    let test_params = TestParams::new(key_manager.key_manager());
    let uo = create_wallet_output_with_data(
        script,
        features,
        &test_params,
        MicroMinotari::from(value),
        key_manager.key_manager(),
    )
    .unwrap();
    let kmo = DbWalletOutput::from_wallet_output(uo, None, shape.source, None, None);
    db.add_unspent_output(kmo.clone(), key_manager).unwrap();

    let mut conn = connection.get_pooled_connection().unwrap();
    let row = outputs::table.filter(outputs::commitment.eq(kmo.commitment.to_vec()));
    diesel::update(row.clone())
        .set(outputs::status.eq(status as i32))
        .execute(&mut conn)
        .unwrap();
    if shape.received {
        let other = KeyManager::new_random().unwrap();
        let foreign = create_wallet_output_with_data(
            TariScript::default(),
            OutputFeatures::default(),
            &TestParams::new(&other),
            MicroMinotari::from(value),
            &other,
        )
        .unwrap();
        diesel::update(row.clone())
            .set(outputs::encrypted_data.eq(foreign.encrypted_data().to_byte_vec()))
            .execute(&mut conn)
            .unwrap();
    }
    if shape.covenant {
        let bytes = borsh::to_vec(&covenant!(identity()).unwrap()).unwrap();
        diesel::update(row)
            .set(outputs::covenant.eq(bytes))
            .execute(&mut conn)
            .unwrap();
    }
    kmo
}
