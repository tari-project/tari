// Copyright 2022. The Tari Project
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

use tari_common_types::chain_metadata::ChainMetadata;
use tari_transaction_components::{
    crypto_factories::CryptoFactories,
    transaction_components::Transaction,
    validation::transaction::TransactionInternalConsistencyValidator,
};

use super::TransactionChainLinkedValidator;
use crate::{
    chain_storage::{BlockchainBackend, BlockchainDatabase},
    consensus::BaseNodeConsensusManager,
    validation::{ValidationError, traits::TransactionValidator},
};

pub struct TransactionFullValidator<B> {
    db: BlockchainDatabase<B>,
    internal_validator: TransactionInternalConsistencyValidator,
    chain_validator: TransactionChainLinkedValidator<B>,
}

impl<B: BlockchainBackend> TransactionFullValidator<B> {
    pub fn new(
        factories: CryptoFactories,
        bypass_range_proof_verification: bool,
        db: BlockchainDatabase<B>,
        consensus_manager: BaseNodeConsensusManager,
    ) -> Self {
        let internal_validator = TransactionInternalConsistencyValidator::new(
            bypass_range_proof_verification,
            consensus_manager.consensus_manager(),
            factories,
        );
        let chain_validator = TransactionChainLinkedValidator::new(db.clone(), consensus_manager);
        Self {
            db,
            internal_validator,
            chain_validator,
        }
    }
}

impl<B: BlockchainBackend> TransactionValidator for TransactionFullValidator<B> {
    fn validate_full(&self, tx: &Transaction) -> Result<(), ValidationError> {
        // The chain-linked checks are cheap database lookups, so they run first to reject a transaction before its
        // scripts and range proofs are verified. `tip` is captured under the same read lock and handed to the
        // internal checks so both steps validate against the identical chain tip without holding the database lock
        // across proof verification.
        let (chain_result, tip) = self.chain_validator.validate_chain_linked_with_tip(tx)?;
        match chain_result {
            Ok(()) | Err(ValidationError::UnknownInputs(_) | ValidationError::SpentInputs { .. }) => {},
            Err(e) => return Err(e),
        }
        // `UnknownInputs` and `SpentInputs` may only be returned for an otherwise valid transaction
        self.validate_internal_consistency(tx, Some(&tip))?;
        chain_result
    }

    fn validate_chain_linked(&self, tx: &Transaction) -> Result<(), ValidationError> {
        self.chain_validator.validate_chain_linked(tx)
    }

    fn validate_internal_consistency(
        &self,
        tx: &Transaction,
        tip: Option<&ChainMetadata>,
    ) -> Result<(), ValidationError> {
        let tip = match tip {
            Some(tip) => tip.clone(),
            None => {
                let db = self.db.db_read_access()?;
                db.fetch_chain_metadata()?
            },
        };
        self.internal_validator.validate_with_current_tip(tx, tip)?;
        Ok(())
    }

    fn chain_metadata(&self) -> Result<Option<ChainMetadata>, ValidationError> {
        self.chain_validator.chain_metadata()
    }
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use tari_common::configuration::Network;
    use tari_common_types::types::PrivateKey;
    use tari_crypto::keys::SecretKey;
    use tari_script::script;
    use tari_transaction_components::{
        MicroMinotari,
        consensus::ConsensusConstantsBuilder,
        crypto_factories::CryptoFactories,
        test_helpers::schema_to_transaction,
        transaction_components::Transaction,
        txn_schema,
        validation::AggregatedBodyValidationError,
    };

    use super::*;
    use crate::{
        block_spec,
        chain_storage::{BlockchainDatabase, BlockchainDatabaseConfig, Validators},
        consensus::BaseNodeConsensusManager,
        proof_of_work::randomx_factory::RandomXFactory,
        test_helpers::blockchain::TestBlockchain,
        validation::{
            DifficultyCalculator,
            block_body::test::duplicate_output_chain_with_o2_spends,
            mocks::MockValidator,
            test::HookedBackend,
        },
    };

    #[tokio::test]
    async fn spent_inputs_still_runs_internal_consistency_validation() {
        let (chain, _, _, _, (_, plain_spend_tx)) = duplicate_output_chain_with_o2_spends();
        let o2_hash = plain_spend_tx.body.inputs()[0].output_hash();
        let validator = TransactionFullValidator::new(
            CryptoFactories::default(),
            false,
            chain.db().clone(),
            chain.rules().clone(),
        );

        let valid_err = validator.validate_full(&plain_spend_tx).unwrap_err();
        assert!(
            matches!(&valid_err, ValidationError::SpentInputs { unknown, spent } if unknown.is_empty() && *spent == vec![o2_hash]),
            "expected SpentInputs for otherwise-valid spend, got {valid_err:?}"
        );

        let corrupted_spend_tx = Transaction::new(
            plain_spend_tx.body.inputs().clone(),
            plain_spend_tx.body.outputs().clone(),
            plain_spend_tx.body.kernels().clone(),
            PrivateKey::random(&mut rand::rng()),
            plain_spend_tx.script_offset.clone(),
        );
        let invalid_err = validator.validate_full(&corrupted_spend_tx).unwrap_err();
        assert!(
            matches!(
                invalid_err,
                ValidationError::AggregatedBodyValidationError(AggregatedBodyValidationError::InvalidAccountingBalance)
            ),
            "SpentInputs must not be returned when internal consistency fails: {invalid_err:?}"
        );
    }

    #[tokio::test]
    async fn validate_full_uses_single_tip_snapshot_across_chain_linked_and_internal_checks() {
        let rules = BaseNodeConsensusManager::builder(Network::LocalNet)
            .add_consensus_constants(
                ConsensusConstantsBuilder::new(Network::LocalNet)
                    .with_coinbase_lockheight(0)
                    .build(),
            )
            .build()
            .unwrap();
        let mut chain = TestBlockchain::create(rules.clone());
        let (block_a, coinbase_a) = chain.add_next_tip(block_spec!("A")).unwrap();

        let mut funding_schema = txn_schema!(from: vec![coinbase_a], to: vec![MicroMinotari::from(50_000_000)]);
        funding_schema.script = script!(CheckHeightVerify(4)).unwrap();
        let (funding_txs, funded_outputs) = schema_to_transaction(&[funding_schema], &chain.km);
        let funding_txs = funding_txs
            .into_iter()
            .map(|t| Arc::try_unwrap(t).unwrap())
            .collect::<Vec<_>>();
        chain
            .add_next_tip(block_spec!("B", parent: "A", transactions: funding_txs))
            .unwrap();
        // Advance tip to height 3 so next_height == 4 satisfies CheckHeightVerify(4).
        chain.add_next_tip(block_spec!("C", parent: "B")).unwrap();

        let spend_schema = txn_schema!(
            from: vec![funded_outputs[0].clone()],
            to: vec![MicroMinotari::from(40_000_000)]
        );
        let (spend_txs, _) = schema_to_transaction(&[spend_schema], &chain.km);
        let spend_tx = Arc::try_unwrap(spend_txs.into_iter().next().unwrap()).unwrap();

        // Snapshot TempDatabase by cloning its blocks into a HookedBackend-backed BlockchainDatabase.
        let inner_backend = crate::test_helpers::blockchain::TempDatabase::new();
        let tip_reads = Arc::new(AtomicUsize::new(0));
        let reads_for_tip = tip_reads.clone();
        let reads_for_meta = tip_reads.clone();
        let stale_hash = *block_a.hash();
        let stale_accum = block_a.accumulated_data().total_accumulated_difficulty;

        let mut hooked = HookedBackend::new(inner_backend);
        hooked.on_fetch_tip_header = Some(Arc::new(move |inner| {
            reads_for_tip.fetch_add(1, Ordering::SeqCst);
            inner.fetch_tip_header()
        }));
        hooked.on_fetch_chain_metadata = Some(Arc::new(move |inner| {
            let count = reads_for_meta.fetch_add(1, Ordering::SeqCst).saturating_add(1);
            let real = inner.fetch_chain_metadata()?;
            // Only interfere once the chain reaches height 3 and validate_full performs a second tip read.
            if real.best_block_height() >= 3 && count >= 2 {
                return Ok(ChainMetadata::new(1, stale_hash, 0, 0, stale_accum, 0).unwrap());
            }
            Ok(real)
        }));

        let validators = Validators::new(
            MockValidator::new(true),
            MockValidator::new(true),
            MockValidator::new(true),
        );
        let hooked_db = BlockchainDatabase::start_new(
            hooked,
            rules.clone(),
            validators,
            BlockchainDatabaseConfig::default(),
            DifficultyCalculator::new(rules.clone(), RandomXFactory::default()),
        )
        .unwrap();
        for name in ["A", "B", "C"] {
            let blk = chain.get_block_and_smt_by_name(name).unwrap();
            assert!(hooked_db.add_block(blk.to_arc_block()).unwrap().result.is_added());
        }

        // Reset the counter right before calling validate_full.
        tip_reads.store(0, Ordering::SeqCst);
        let validator = TransactionFullValidator::new(CryptoFactories::default(), false, hooked_db, rules);
        validator
            .validate_full(&spend_tx)
            .expect("validate_full must evaluate chain-linked and internal checks against a single tip snapshot");
        assert_eq!(tip_reads.load(Ordering::SeqCst), 1);
    }
}
