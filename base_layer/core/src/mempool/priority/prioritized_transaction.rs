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

use std::{
    fmt::{Display, Formatter},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use tari_common_types::types::{FixedHash, HashOutput, PrivateKey};
use tari_transaction_components::{
    helpers::borsh::SerializedSize,
    transaction_components::{Transaction, TransactionError},
    weight::TransactionWeight,
};
use tari_utilities::{ByteArray, hex::Hex};

/// Whether a list contains the same item twice
fn has_duplicates<T: Eq + std::hash::Hash>(items: &[T]) -> bool {
    let mut seen = std::collections::HashSet::with_capacity(items.len());
    items.iter().any(|item| !seen.insert(item))
}

/// The priority of a pool transaction: fee per gram (x1000) first, then age, then insertion order. The last part is the
/// pool key of the transaction, which no other pool transaction has, so that the priority is a unique key of the
/// pool's priority index. Nothing a transaction contains can make two pool transactions share a priority.
#[derive(PartialEq, Eq, PartialOrd, Ord, Debug, Clone)]
pub struct FeePriority(Vec<u8>);

impl FeePriority {
    pub fn new(
        transaction: &Transaction,
        insert_epoch: u64,
        weight: u64,
        key: usize,
    ) -> Result<Self, TransactionError> {
        let fee_per_byte = transaction
            .body
            .get_total_fee()?
            .as_u64()
            .saturating_mul(1000)
            .checked_div(weight)
            .ok_or(TransactionError::ZeroWeight)?;
        // Big-endian used here, the MSB is in the starting index. The ordering for Vec<u8> is taken from elements left
        // to right and the unconfirmed pool expects the lowest priority to be sorted lowest to highest in the
        // BTreeMap
        let fee_priority = fee_per_byte.to_be_bytes();
        let age_priority = u64::MAX.saturating_sub(insert_epoch).to_be_bytes();
        // Keys count up, so at an equal fee and second the earlier insert sorts higher
        let order_priority = u64::MAX
            .saturating_sub(u64::try_from(key).unwrap_or(u64::MAX))
            .to_be_bytes();

        let mut priority = Vec::with_capacity(8 + 8 + 8);
        priority.extend_from_slice(&fee_priority);
        priority.extend_from_slice(&age_priority);
        priority.extend_from_slice(&order_priority);
        Ok(Self(priority))
    }
}

/// A prioritized transaction includes a transaction and the calculated priority of the transaction.
#[derive(Clone)]
pub struct PrioritizedTransaction {
    pub key: usize,
    pub transaction: Arc<Transaction>,
    pub priority: FeePriority,
    pub fee_per_byte: u64,
    pub weight: u64,
    /// The borsh-serialized size of the transaction body in bytes, computed once on insert. Used as an estimate of
    /// the bytes the transaction adds to a block body.
    pub body_size: usize,
    /// The hashes of the outputs this transaction spends, computed once on insert, so that conflict checks during
    /// block template selection are set lookups rather than hashing
    pub input_hashes: Vec<HashOutput>,
    /// The hashes of the outputs this transaction produces, computed once on insert
    pub output_hashes: Vec<HashOutput>,
    /// The (compressed) commitments of the outputs this transaction produces, as 32-byte keys, computed once on insert
    pub output_commitments: Vec<FixedHash>,
    /// The excess signature scalars of this transaction's kernels (the key of the pool's signature index)
    pub kernel_signatures: Vec<PrivateKey>,
    /// The (compressed) excesses of this transaction's kernels, as 32-byte keys, computed once on insert
    pub kernel_excesses: Vec<FixedHash>,
    /// Whether this transaction on its own spends an output twice, or repeats an output, commitment, kernel signature
    /// or kernel excess (computed once on insert): it can never be in a valid block
    pub has_internal_duplicates: bool,
    pub dependent_output_hashes: Vec<HashOutput>,
    /// The lowest height of a block this transaction can be in: the highest of its input maturities and kernel lock
    /// heights
    pub min_height: u64,
}

impl PrioritizedTransaction {
    pub fn new(
        key: usize,
        weighting: &TransactionWeight,
        transaction: Arc<Transaction>,
        dependent_outputs: Option<Vec<HashOutput>>,
    ) -> Result<PrioritizedTransaction, TransactionError> {
        let weight = transaction.calculate_weight(weighting)?;
        let body_size = transaction
            .body
            .get_serialized_size()
            .map_err(|e| TransactionError::SerializationError(e.to_string()))?;
        let input_hashes: Vec<HashOutput> = transaction
            .body
            .inputs()
            .iter()
            .map(|input| input.output_hash())
            .collect();
        let output_hashes: Vec<HashOutput> = transaction.body.outputs().iter().map(|output| output.hash()).collect();
        let output_commitments = transaction
            .body
            .outputs()
            .iter()
            .map(|output| FixedHash::try_from(output.commitment.as_bytes()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| TransactionError::SerializationError(e.to_string()))?;
        let kernel_signatures: Vec<PrivateKey> = transaction
            .body
            .kernels()
            .iter()
            .map(|kernel| kernel.excess_sig.get_signature().clone())
            .collect();
        let kernel_excesses = transaction
            .body
            .kernels()
            .iter()
            .map(|kernel| FixedHash::try_from(kernel.excess.as_bytes()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| TransactionError::SerializationError(e.to_string()))?;
        let has_internal_duplicates = has_duplicates(&input_hashes) ||
            has_duplicates(&output_hashes) ||
            has_duplicates(&output_commitments) ||
            has_duplicates(&kernel_signatures) ||
            has_duplicates(&kernel_excesses);
        let mut min_height = 0;
        for input in transaction.body.inputs() {
            // A compact input has no features; such a transaction never passes validation
            if let Ok(features) = input.features() {
                min_height = min_height.max(features.maturity);
            }
        }
        for kernel in transaction.body.kernels() {
            min_height = min_height.max(kernel.lock_height);
        }
        let insert_epoch = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(n) => n.as_secs(),
            Err(_) => 0,
        };
        Ok(Self {
            key,
            priority: FeePriority::new(&transaction, insert_epoch, weight, key)?,
            fee_per_byte: transaction
                .body
                .get_total_fee()?
                .as_u64()
                .saturating_mul(1000)
                .checked_div(weight)
                .ok_or(TransactionError::ZeroWeight)?,
            weight,
            body_size,
            input_hashes,
            output_hashes,
            output_commitments,
            kernel_signatures,
            kernel_excesses,
            has_internal_duplicates,
            transaction,
            dependent_output_hashes: dependent_outputs.unwrap_or_default(),
            min_height,
        })
    }
}

impl Display for PrioritizedTransaction {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let sig_hex = self
            .transaction
            .first_kernel_excess_sig()
            .map(|sig| sig.get_signature().to_hex())
            .unwrap_or_else(|| "No kernels!".to_string());
        write!(f, "{} (weight: {}, internal key: {})", sig_hex, self.weight, self.key)
    }
}

#[cfg(test)]
mod tests {
    // Overflow in test code panics, which is the desired failure mode for a test.
    #![allow(clippy::arithmetic_side_effects)]
    use tari_transaction_components::{
        key_manager::KeyManager,
        tari_amount::{MicroMinotari, T, uT},
        test_helpers::create_tx,
    };

    use super::*;
    fn create_tx_with_fee(fee_per_gram: MicroMinotari, key_manager: &KeyManager) -> Transaction {
        let (tx, _, _) =
            create_tx(10 * T, fee_per_gram, 0, 1, 0, 1, Default::default(), key_manager).expect("Failed to get tx");
        tx
    }

    #[tokio::test]
    async fn fee_increases_priority() {
        let key_manager = KeyManager::new_random().unwrap();
        let weighting = TransactionWeight::latest();
        let epoch = u64::MAX / 2;
        let tx = create_tx_with_fee(2 * uT, &key_manager);
        let p1 = FeePriority::new(
            &tx,
            epoch,
            tx.calculate_weight(&weighting).expect("Failed to get tx"),
            0,
        )
        .unwrap();

        let tx = create_tx_with_fee(3 * uT, &key_manager);
        let p2 = FeePriority::new(
            &tx,
            epoch,
            tx.calculate_weight(&weighting).expect("Failed to get tx"),
            1,
        )
        .unwrap();

        assert!(p2 > p1);
    }

    #[tokio::test]
    async fn age_increases_priority() {
        let key_manager = KeyManager::new_random().unwrap();
        let weighting = TransactionWeight::latest();
        let epoch = u64::MAX / 2;
        let tx = create_tx_with_fee(2 * uT, &key_manager);
        let p1 = FeePriority::new(
            &tx,
            epoch,
            tx.calculate_weight(&weighting).expect("Failed to get tx"),
            0,
        )
        .unwrap();

        let tx = create_tx_with_fee(2 * uT, &key_manager);
        let p2 = FeePriority::new(
            &tx,
            epoch - 1,
            tx.calculate_weight(&weighting).expect("Failed to get tx"),
            1,
        )
        .unwrap();

        assert!(p2 > p1);
    }

    #[tokio::test]
    async fn the_pool_key_makes_the_priority_unique() {
        let key_manager = KeyManager::new_random().unwrap();
        let weighting = TransactionWeight::latest();
        let epoch = u64::MAX / 2;
        let tx = create_tx_with_fee(2 * uT, &key_manager);
        let weight = tx.calculate_weight(&weighting).unwrap();
        // The same transaction at the same fee and second, which is the most two pool entries can have in common
        let first = FeePriority::new(&tx, epoch, weight, 7).unwrap();
        let second = FeePriority::new(&tx, epoch, weight, 8).unwrap();
        assert_ne!(first, second);
        // The earlier insert ranks higher
        assert!(first > second);
        // Fee and age still rank before insertion order
        let older = FeePriority::new(&tx, epoch - 1, weight, 9).unwrap();
        assert!(older > first);
        let richer = create_tx_with_fee(3 * uT, &key_manager);
        let richer = FeePriority::new(&richer, epoch, richer.calculate_weight(&weighting).unwrap(), 9).unwrap();
        assert!(richer > first);
    }

    #[test]
    fn prioritized_from_empty_transaction() {
        let weighting = TransactionWeight::latest();
        match PrioritizedTransaction::new(
            0,
            &weighting,
            Arc::new(Transaction::new(
                vec![],
                vec![],
                vec![],
                Default::default(),
                Default::default(),
            )),
            None,
        ) {
            Ok(_) => panic!("Empty transaction should not be valid"),
            Err(e) => assert_eq!(e, TransactionError::ZeroWeight),
        }
    }

    #[test]
    fn fee_priority_with_zero_weight() {
        let weight = 0;
        match FeePriority::new(
            &Transaction::new(vec![], vec![], vec![], Default::default(), Default::default()),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs(),
            weight,
            0,
        ) {
            Ok(_) => panic!("Empty transaction should not be valid"),
            Err(e) => assert_eq!(e, TransactionError::ZeroWeight),
        }
    }

    #[tokio::test]
    async fn priority_is_by_real_weight() {
        let key_manager = KeyManager::new_random().unwrap();
        let weighting = TransactionWeight::latest();
        for (inputs, outputs) in [(1, 1), (2, 1), (5, 2), (12, 1), (40, 1)] {
            let (tx, _, _) = create_tx(10 * T, 5 * uT, 0, inputs, 0, outputs, Default::default(), &key_manager)
                .expect("Failed to get tx");
            let weight = tx.calculate_weight(&weighting).unwrap();
            let fee = tx.body.get_total_fee().unwrap().as_u64();
            let ptx = PrioritizedTransaction::new(0, &weighting, Arc::new(tx), None).unwrap();
            // Unchanged: priority and fee per gram use the real weight, however byte-heavy the transaction is
            assert_eq!(ptx.weight, weight);
            assert_eq!(
                ptx.fee_per_byte,
                fee * 1000 / weight,
                "{inputs} input(s), {outputs} output(s)"
            );
            let expected = FeePriority::new(&ptx.transaction, 0, weight, 0).unwrap();
            assert_eq!(ptx.priority.0.get(..8), expected.0.get(..8));
        }
    }
}
