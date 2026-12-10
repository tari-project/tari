//  Copyright 2021, The Tari Project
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

use std::collections::HashSet;

use log::error;
use tari_common_types::types::FixedHash;
use tari_node_components::blocks::Block;
use tari_transaction_components::{
    aggregated_body::AggregateBody,
    consensus::ConsensusConstants,
    transaction_components::TransactionKernel,
    validation::{
        AggregatedBodyValidationError,
        helpers::{check_tari_encrypted_data_byte_size, check_tari_script_byte_size},
    },
};
use tari_utilities::hex::Hex;

use crate::{
    chain_storage::{BlockchainBackend, InputMinedInfo, OutputMinedInfo},
    consensus::BaseNodeConsensusManager,
    validation::{
        ValidationError,
        aggregate_body::{
            check_input_spend_rules,
            check_total_burned,
            validate_input_maturity,
            verify_no_duplicate_validator_node_registrations,
            verify_no_duplicated_inputs_outputs,
            verify_timelocks,
        },
    },
};

pub const LOG_TARGET: &str = "c::val::block_body_internal_consistency_validator";

/// Validates the internal consistency of a block body against the blockchain database for a particular height <- than
/// the tip height.
#[derive(Clone)]
pub struct BlockBodyPartialValidator {
    consensus_manager: BaseNodeConsensusManager,
}

impl BlockBodyPartialValidator {
    /// Create a new BlockBodyPartialValidator
    pub fn new(consensus_manager: BaseNodeConsensusManager) -> Self {
        Self { consensus_manager }
    }

    /// Validate the internal consistency of the block body against the blockchain database.
    pub fn validate<B>(&self, backend: &B, block: &Block) -> Result<(), ValidationError>
    where B: BlockchainBackend + Send + Sync + 'static {
        let constants = self.consensus_manager.consensus_constants(block.header.height);
        let header_hash = block.header.hash();

        verify_no_duplicated_inputs_outputs(&block.body).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: verify_no_duplicated_inputs_outputs {}/{}: {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        verify_no_duplicate_validator_node_registrations(&block.body).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: verify_no_duplicate_validator_node_registrations {}/{}: {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        validate_input_maturity(&block.body, block.header.height).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: validate_input_maturity height #{}({}): {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        for input in block.body.inputs() {
            check_input_spend_rules(input).inspect_err(|e| {
                error!(
                    target: LOG_TARGET,
                    "BlockBodyPartialValidator: check_input_spend_rules height #{}({}): {:?}",
                    block.header.height, block.hash().to_hex(), e
                )
            })?;
        }

        check_outputs(constants, &block.body, block.header.height).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: check_outputs height #{}({}): {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        check_total_burned(&block.body).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: check_total_burned {}/{}: {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        verify_timelocks(&block.body, block.header.height).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: verify_timelocks {}/{}: {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        validate_kernels_in_db(&block.body, backend, header_hash).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: validate_kernels_in_db height #{}({}): {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        validate_input_hashes_in_db(&block.body, backend, header_hash, block.header.height).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: validate_input_hashes_in_db height #{}({}): {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        validate_output_hashes_in_db(&block.body, backend, header_hash, block.header.height).inspect_err(|e| {
            error!(
                target: LOG_TARGET,
                "BlockBodyPartialValidator: validate_output_hashes_in_db height #{}({}): {:?}",
                block.header.height, block.hash().to_hex(), e
            )
        })?;

        Ok(())
    }
}

// Checks that all kernels in the aggregate body exist across the kernel primary table and secondary indexes
// (`kernel_excess_sig_index`, `kernel_excess_index`, and `burn_commitment_index` when rebuilt), match `header_hash`,
// match the stored `TransactionKernel` payload, and contain no intra-block duplicates.
#[allow(clippy::mutable_key_type)]
fn validate_kernels_in_db<B: BlockchainBackend>(
    body: &AggregateBody,
    db: &B,
    header_hash: FixedHash,
) -> Result<(), ValidationError> {
    let mut seen_sigs = HashSet::with_capacity(body.kernels().len());
    let mut seen_excesses = HashSet::with_capacity(body.kernels().len());
    let mut seen_burns = HashSet::new();
    let burn_index_rebuilt = if body.kernels().iter().any(TransactionKernel::is_burned) {
        db.fetch_burn_commitment_rebuild_status()?.is_rebuilt
    } else {
        false
    };

    for kernel in body.kernels() {
        if !seen_sigs.insert(&kernel.excess_sig) {
            return Err(AggregatedBodyValidationError::UnsortedOrDuplicateKernel.into());
        }
        if !seen_excesses.insert(&kernel.excess) {
            return Err(AggregatedBodyValidationError::DuplicateKernelExcess.into());
        }

        verify_indexed_kernel(
            db.fetch_kernel_by_excess_sig(&kernel.excess_sig)?,
            kernel,
            header_hash,
            "kernels_db",
        )?;
        verify_indexed_kernel(
            db.fetch_kernel_by_excess(&kernel.excess)?,
            kernel,
            header_hash,
            "kernel_excess_index",
        )?;

        if kernel.is_burned() {
            let burn_commitment = kernel.get_burn_commitment()?;
            if !seen_burns.insert(burn_commitment.clone()) {
                return Err(ValidationError::InvalidBurnError(format!(
                    "Block contains more than one burn kernel with burn commitment: {}",
                    burn_commitment.to_hex()
                )));
            }
            if burn_index_rebuilt {
                verify_indexed_kernel(
                    db.fetch_kernel_by_burn_commitment(burn_commitment)?,
                    kernel,
                    header_hash,
                    "burn_commitment_index",
                )?;
            }
        }
    }
    Ok(())
}

fn verify_indexed_kernel(
    entry: Option<(TransactionKernel, FixedHash)>,
    expected_kernel: &TransactionKernel,
    expected_header_hash: FixedHash,
    index_name: &str,
) -> Result<(), ValidationError> {
    match entry {
        None => Err(ValidationError::MissingKernelError(format!(
            "Aggregate body kernel excess {} not found in {index_name}",
            expected_kernel.excess.to_hex(),
        ))),
        Some((_, hash)) if hash != expected_header_hash => Err(ValidationError::HeaderHashMismatch(format!(
            "'{index_name}' header hash mismatch - expected {expected_header_hash}, found {hash}"
        ))),
        Some((db_kernel, _)) if &db_kernel != expected_kernel => Err(ValidationError::StoredDataError(format!(
            "'{index_name}' kernel payload mismatch for excess {}",
            expected_kernel.excess.to_hex(),
        ))),
        Some(_) => Ok(()),
    }
}

// Checks that all inputs in the aggregate body exist in the database under `header_hash` with matching height,
// canonical input hash, and paired output instance.
fn validate_input_hashes_in_db<B: BlockchainBackend>(
    body: &AggregateBody,
    db: &B,
    header_hash: FixedHash,
    header_height: u64,
) -> Result<(), ValidationError> {
    let mut missing_hashes = Vec::new();
    for input in body.inputs() {
        let input_output_hash = input.output_hash();

        // An input is unique within a block, so select the entry for the block being validated.
        if let Some(InputMinedInfo {
            input: db_input,
            spent_height,
            ..
        }) = db
            .fetch_inputs(&input_output_hash)?
            .into_iter()
            .find(|info| info.header_hash == header_hash)
        {
            if spent_height != header_height {
                return Err(ValidationError::HeaderHeightMismatch(format!(
                    "Expected {header_height}, found {spent_height}"
                )));
            }
            if db_input.canonical_hash() != input.canonical_hash() {
                return Err(ValidationError::StoredDataError(format!(
                    "Stored input canonical hash mismatch for spent output {} in block {}",
                    input_output_hash.to_hex(),
                    header_hash.to_hex()
                )));
            }
            // An identical output can be mined again after it is spent, so check the instance this input spent.
            let infos = db.fetch_mined_info_by_output_hash(&input_output_hash)?;
            let spent_instance = infos
                .iter()
                .find(|info| info.input.as_ref().is_some_and(|i| i.header_hash == header_hash))
                .and_then(|info| info.output.as_ref());
            if let Some(spent_output) = spent_instance {
                if spent_output.output.hash() != input_output_hash {
                    return Err(ValidationError::StoredDataError(format!(
                        "Stored output row hash mismatch for input spending {} in block {}",
                        input_output_hash.to_hex(),
                        header_hash.to_hex()
                    )));
                }
            } else {
                // Pairing only matches an instance mined at or before the spend, so report a later one if any.
                if let Some(mined_height) = infos
                    .iter()
                    .filter_map(|info| info.output.as_ref())
                    .map(|output| output.mined_height)
                    .filter(|mined_height| *mined_height > spent_height)
                    .min()
                {
                    return Err(ValidationError::InputSpentBeforeMined(format!(
                        "Input output hash {} spent at height {spent_height} before it was mined at height \
                         {mined_height}",
                        input_output_hash.to_hex(),
                    )));
                }
                return Err(ValidationError::MissingOutputError(format!(
                    "Input output hash {} not found as unspent output",
                    input_output_hash.to_hex()
                )));
            }
        } else {
            missing_hashes.push(input_output_hash.to_hex());
        }
    }

    if !missing_hashes.is_empty() {
        return Err(ValidationError::MissingOutputError(format!(
            "Expected to find these either spent or unspent: {}",
            missing_hashes.join(", ")
        )));
    }

    Ok(())
}

// Checks that all outputs in the aggregate body exist in the database under `header_hash` with matching height and
// identical output payload.
fn validate_output_hashes_in_db<B: BlockchainBackend>(
    body: &AggregateBody,
    db: &B,
    header_hash: FixedHash,
    header_height: u64,
) -> Result<(), ValidationError> {
    let mut missing_hashes = Vec::new();
    for output in body.outputs() {
        let output_hash = output.hash();
        // An output is unique within a block, so select the entry for the block being validated.
        if let Some(OutputMinedInfo {
            output: db_output,
            mined_height: height,
            ..
        }) = db
            .fetch_outputs(&output_hash)?
            .into_iter()
            .find(|info| info.header_hash == header_hash)
        {
            if height != header_height {
                return Err(ValidationError::HeaderHeightMismatch(format!(
                    "Expected {header_height}, found {height}"
                )));
            }
            if &db_output != output || db_output.hash() != output_hash {
                return Err(ValidationError::StoredDataError(format!(
                    "Stored output payload mismatch for {} in block {}",
                    output_hash.to_hex(),
                    header_hash.to_hex()
                )));
            }
        } else {
            missing_hashes.push(output_hash.to_hex());
        }
    }
    if !missing_hashes.is_empty() {
        return Err(ValidationError::MissingOutputError(format!(
            "Expected to find these either spent or unspent: {}",
            missing_hashes.join(", ")
        )));
    }

    Ok(())
}

// This function checks that the output type is permitted, that the TariScript and encrypted data byte size does not
// exceed the maximum, and performs basic Ootle-specific checks for sidechain features.
fn check_outputs(constants: &ConsensusConstants, body: &AggregateBody, height: u64) -> Result<(), ValidationError> {
    let max_script_size = constants.max_script_byte_size();
    let max_encrypted_data_size = constants.max_extra_encrypted_data_byte_size();
    for output in body.outputs() {
        check_tari_script_byte_size(&output.script, max_script_size)?;
        check_tari_encrypted_data_byte_size(&output.encrypted_data, max_encrypted_data_size)?;

        // Ootle checks
        if let Some(sidechain_features) = output.features.sidechain_feature.as_ref() {
            let current_epoch = constants.block_height_to_epoch(height);
            if let Some(vn_reg) = sidechain_features.validator_node_registration() &&
                vn_reg.max_epoch() < current_epoch
            {
                return Err(ValidationError::ValidatorNodeRegistrationMaxEpoch {
                    public_key: vn_reg.public_key().to_string(),
                    max_epoch: vn_reg.max_epoch(),
                    current_epoch,
                });
            }

            if let Some(exit) = sidechain_features.validator_node_exit() &&
                exit.max_epoch() < current_epoch
            {
                return Err(ValidationError::ValidatorNodeRegistrationMaxEpoch {
                    public_key: exit.public_key().to_string(),
                    max_epoch: exit.max_epoch(),
                    current_epoch,
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]

    use std::sync::Arc;

    use tari_common::configuration::Network;
    use tari_common_types::{
        epoch::VnEpoch,
        types::{CompressedCommitment, CompressedPublicKey, PrivateKey},
    };
    use tari_crypto::keys::SecretKey;
    use tari_node_components::blocks::Block;
    use tari_script::{ExecutionStack, StackItem, script};
    use tari_transaction_components::{
        MicroMinotari,
        aggregated_body::AggregateBody,
        consensus::ConsensusConstantsBuilder,
        key_manager::TxoStage,
        tari_amount::T,
        test_helpers::{create_random_signature_from_secret_key, create_utxo, schema_to_transaction},
        transaction_components::{
            KernelBuilder,
            KernelFeatures,
            OutputFeatures,
            OutputType,
            SpentOutput,
            TransactionInput,
            TransactionOutput,
            ValidatorNodeSignature,
            covenants::Covenant,
        },
        txn_schema,
    };

    use super::*;
    use crate::{
        block_spec,
        chain_storage::{BlockchainDatabase, BlockchainDatabaseConfig, Validators},
        consensus::BaseNodeConsensusManager,
        proof_of_work::randomx_factory::RandomXFactory,
        test_helpers::blockchain::{TempDatabase, TestBlockchain},
        validation::{DifficultyCalculator, mocks::MockValidator, test::HookedBackend},
    };

    fn test_rules() -> BaseNodeConsensusManager {
        BaseNodeConsensusManager::builder(Network::LocalNet)
            .add_consensus_constants(
                ConsensusConstantsBuilder::new(Network::LocalNet)
                    .with_coinbase_lockheight(0)
                    .build(),
            )
            .build()
            .unwrap()
    }

    fn hooked_db_with_blocks(
        rules: &BaseNodeConsensusManager,
        chain: &TestBlockchain,
        names: &[&'static str],
        configure: impl FnOnce(&mut HookedBackend<TempDatabase>),
    ) -> BlockchainDatabase<HookedBackend<TempDatabase>> {
        let mut backend = HookedBackend::new(TempDatabase::new());
        configure(&mut backend);
        let validators = Validators::new(
            MockValidator::new(true),
            MockValidator::new(true),
            MockValidator::new(true),
        );
        let db = BlockchainDatabase::start_new(
            backend,
            rules.clone(),
            validators,
            BlockchainDatabaseConfig::default(),
            DifficultyCalculator::new(rules.clone(), RandomXFactory::default()),
        )
        .unwrap();
        for &name in names {
            let blk = chain.get_block_and_smt_by_name(name).unwrap();
            assert!(db.add_block(blk.to_arc_block()).unwrap().result.is_added());
        }
        db
    }

    #[tokio::test]
    async fn partial_validator_rejects_corrupted_kernel_and_missing_excess_or_burn_index() {
        let rules = test_rules();
        let mut chain = TestBlockchain::create(rules.clone());
        let (_, coinbase_a) = chain.add_next_tip(block_spec!("A")).unwrap();

        let (burn_utxo, burn_key_id, _) = create_utxo(
            MicroMinotari::from(1_000),
            &chain.km,
            &OutputFeatures::create_burn_output(),
            &script!(Nop).unwrap(),
            &Covenant::default(),
            MicroMinotari::zero(),
        );
        let (pk, sig) = create_random_signature_from_secret_key(
            &chain.km,
            burn_key_id,
            0.into(),
            0,
            KernelFeatures::create_burn(),
            TxoStage::Output,
        );
        let burn_kernel = KernelBuilder::new()
            .with_signature(sig)
            .with_excess(&CompressedCommitment::from_compressed_key(pk))
            .with_features(KernelFeatures::create_burn())
            .with_burn_commitment(Some(burn_utxo.commitment.clone()))
            .build()
            .unwrap();

        let (txs, _) = schema_to_transaction(&[txn_schema!(from: vec![coinbase_a], to: vec![50 * T])], &chain.km);
        let mut tx = Arc::try_unwrap(txs.into_iter().next().unwrap()).unwrap();
        tx.body.add_output(burn_utxo);
        tx.body.add_kernels([burn_kernel]);
        tx.body.sort();

        let (committed, _) = chain
            .add_next_tip(block_spec!("B", parent: "A", transactions: vec![tx]))
            .unwrap();
        let validator = BlockBodyPartialValidator::new(rules.clone());
        let db = chain.db().db_read_access().unwrap();
        validator.validate(&*db, committed.block()).unwrap();

        // 1. Mutate kernel fee while keeping excess_sig identical: must fail payload comparison against kernels_db.
        let mut tampered_kernels = committed.block().body.kernels().clone();
        tampered_kernels[0].fee = tampered_kernels[0].fee.saturating_add(MicroMinotari::from(1));
        let tampered_block = Block::new(
            committed.header().clone(),
            AggregateBody::new_sorted_unchecked(
                committed.block().body.inputs().clone(),
                committed.block().body.outputs().clone(),
                tampered_kernels,
            ),
        );
        assert!(
            validator.validate(&*db, &tampered_block).is_err(),
            "corrupted stored kernel payload must be rejected"
        );
        drop(db);

        // 2. Missing kernel_excess_index entry must be rejected.
        let missing_excess_db = hooked_db_with_blocks(&rules, &chain, &["A", "B"], |b| {
            b.on_fetch_kernel_by_excess = Some(Arc::new(|_, _| Ok(None)));
        });
        assert!(
            matches!(
                validator.validate(&*missing_excess_db.db_read_access().unwrap(), committed.block()),
                Err(ValidationError::MissingKernelError(_))
            ),
            "missing kernel_excess_index entry must be rejected"
        );

        // 3. Missing burn_commitment_index entry when burn index is rebuilt must be rejected.
        let missing_burn_db = hooked_db_with_blocks(&rules, &chain, &["A", "B"], |b| {
            b.on_fetch_kernel_by_burn_commitment = Some(Arc::new(|_, _| Ok(None)));
        });
        assert!(
            validator
                .validate(&*missing_burn_db.db_read_access().unwrap(), committed.block())
                .is_err(),
            "missing burn_commitment_index entry must be rejected"
        );
    }

    #[tokio::test]
    async fn partial_validator_rejects_corrupted_input_witness_output_payload_and_duplicate_vn_or_disallowed_spend() {
        let rules = test_rules();
        let mut chain = TestBlockchain::create(rules.clone());
        let (_, coinbase_a) = chain.add_next_tip(block_spec!("A")).unwrap();
        let (txs, _) = schema_to_transaction(&[txn_schema!(from: vec![coinbase_a], to: vec![50 * T])], &chain.km);
        let tx = Arc::try_unwrap(txs.into_iter().next().unwrap()).unwrap();
        let (committed, _) = chain
            .add_next_tip(block_spec!("B", parent: "A", transactions: vec![tx]))
            .unwrap();
        let validator = BlockBodyPartialValidator::new(rules.clone());

        {
            let db = chain.db().db_read_access().unwrap();
            validator.validate(&*db, committed.block()).unwrap();

            // 1. Mutating input_data witness keeps output_hash identical while changing canonical_hash().
            let mut tampered_inputs = committed.block().body.inputs().clone();
            tampered_inputs[0].input_data = ExecutionStack::new(vec![StackItem::Number(99)]);
            let tampered_input_block = Block::new(
                committed.header().clone(),
                AggregateBody::new_sorted_unchecked(
                    tampered_inputs,
                    committed.block().body.outputs().clone(),
                    committed.block().body.kernels().clone(),
                ),
            );
            assert!(
                validator.validate(&*db, &tampered_input_block).is_err(),
                "mismatched input canonical_hash against inputs_db must be rejected"
            );
        }

        // 2. Corrupted output payload returned by utxos_db under the same output_hash must be rejected.
        let target_header_hash = *committed.hash();
        let corrupted_out_db = hooked_db_with_blocks(&rules, &chain, &["A", "B"], move |b| {
            b.on_fetch_outputs = Some(Arc::new(move |inner, hash| {
                let mut infos = inner.fetch_outputs(hash)?;
                for info in &mut infos {
                    if info.header_hash == target_header_hash {
                        info.output.script = script!(Nop Nop Nop).unwrap();
                    }
                }
                Ok(infos)
            }));
        });
        assert!(
            validator
                .validate(&*corrupted_out_db.db_read_access().unwrap(), committed.block())
                .is_err(),
            "corrupted stored output payload in utxos_db must be rejected"
        );

        // 3. Duplicate validator node registrations in the same block body must be rejected.
        let vn_sk = PrivateKey::random(&mut rand::rng());
        let claim_pk = CompressedPublicKey::from_secret_key(&vn_sk);
        let sig = ValidatorNodeSignature::sign_for_registration(&vn_sk, 0x10, None, &claim_pk, VnEpoch(10));
        let reg_features = OutputFeatures::for_validator_node_registration(sig, claim_pk, None, VnEpoch(10));
        let reg1 = TransactionOutput {
            features: reg_features.clone(),
            commitment: CompressedCommitment::from_compressed_key(CompressedPublicKey::from_secret_key(
                &PrivateKey::random(&mut rand::rng()),
            )),
            ..Default::default()
        };
        let reg2 = TransactionOutput {
            features: reg_features,
            commitment: CompressedCommitment::from_compressed_key(CompressedPublicKey::from_secret_key(
                &PrivateKey::random(&mut rand::rng()),
            )),
            ..Default::default()
        };
        let dup_vn_block = Block::new(
            committed.header().clone(),
            AggregateBody::new_unsorted(vec![], vec![reg1, reg2], vec![]),
        );
        let db = chain.db().db_read_access().unwrap();
        assert!(matches!(
            validator.validate(&*db, &dup_vn_block),
            Err(ValidationError::DuplicateValidatorNodeRegistration { .. })
        ));

        // 4. Spending a non-spendable output type (e.g. Burn) must be rejected.
        let burn_output = TransactionOutput {
            features: OutputFeatures::create_burn_output(),
            ..Default::default()
        };
        let illegal_input = TransactionInput::new_current_version(
            SpentOutput::create_from_output(burn_output),
            Default::default(),
            Default::default(),
        );
        let disallowed_spend_block = Block::new(
            committed.header().clone(),
            AggregateBody::new_unsorted(vec![illegal_input], vec![], vec![]),
        );
        assert!(matches!(
            validator.validate(&*db, &disallowed_spend_block),
            Err(ValidationError::OutputSpendRuleDisallow {
                output_type: OutputType::Burn,
                ..
            })
        ));
    }
}
