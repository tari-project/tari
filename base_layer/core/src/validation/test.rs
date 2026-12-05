//  Copyright 2020, The Tari Project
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

// Overflow in test code panics, which is the desired failure mode for a test.
#![allow(clippy::arithmetic_side_effects)]
#![allow(clippy::indexing_slicing)]
use std::{cmp, sync::Arc};

use jmt::{JellyfishMerkleTree, KeyHash, mock::MockTreeStore};
use tari_common::configuration::Network;
use tari_common_types::types::{CompressedCommitment, UncompressedCommitment};
use tari_node_components::blocks::{BlockHeader, ChainBlock, ChainHeader};
use tari_script::TariScript;
use tari_test_utils::unpack_enum;
use tari_transaction_components::{
    consensus::ConsensusConstantsBuilder,
    crypto_factories::CryptoFactories,
    key_manager::{KeyManager, TxoStage},
    tari_amount::{MicroMinotari, uT},
    test_helpers::{create_random_signature_from_secret_key, create_utxo},
    transaction_components::{
        KernelBuilder,
        KernelFeatures,
        OutputFeatures,
        RangeProofType,
        TransactionKernel,
        covenants::Covenant,
    },
    tx,
};
use tari_utilities::ByteArray;

use crate::{
    blocks::BlockHeaderAccumulatedDataBuilder,
    chain_storage::{BlockchainBackend, BlockchainDatabase, ChainStorageError, DbTransaction, SmtHasher},
    proof_of_work::AchievedTargetDifficulty,
    test_helpers::{blockchain::create_store_with_consensus, create_chain_header},
    validation::{ChainBalanceValidator, DifficultyCalculator, FinalHorizonStateValidation, ValidationError},
};

mod header_validators {
    use tari_common_types::types::FixedHash;
    use tari_utilities::epoch_time::EpochTime;

    use super::*;
    use crate::{
        block_specs,
        consensus::{BaseNodeConsensusManager, BaseNodeConsensusManagerBuilder},
        test_helpers::blockchain::{create_main_chain, create_new_blockchain},
        validation::{HeaderChainContext, HeaderChainLinkedValidator, header::HeaderFullValidator},
    };
    /// Header validation always runs against a candidate chain. These tests validate headers that extend what is in the
    /// database, so the candidate and the database agree right up to the previous header.
    fn chain_context(prev_header: &BlockHeader) -> HeaderChainContext<'static> {
        HeaderChainContext::candidate_chain(FixedHash::zero(), prev_header.height, None)
    }

    #[test]
    fn header_iter_empty_and_invalid_height() {
        let consensus_manager = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
        let genesis = consensus_manager.get_genesis_block();
        let db = create_store_with_consensus(consensus_manager);

        let iter = HeaderIter::new(&db, 0, 10);
        let headers = iter.map(Result::unwrap).collect::<Vec<_>>();
        assert_eq!(headers.len(), 1);

        assert_eq!(genesis.header(), &headers[0]);

        // Invalid header height
        let iter = HeaderIter::new(&db, 1, 10);
        let headers = iter.collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(headers.len(), 1);
    }

    #[test]
    fn header_iter_fetch_in_chunks() {
        let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::LocalNet).build().unwrap();
        let db = create_store_with_consensus(consensus_manager.clone());
        let headers = (1..=15).fold(vec![db.fetch_chain_header(0).unwrap()], |mut acc, i| {
            let prev = acc.last().unwrap();
            let mut header = BlockHeader::new(0);
            header.height = i;
            header.prev_hash = *prev.hash();
            // These have to be unique
            header.kernel_mmr_size = 2 + i;
            header.output_smt_size = 4001 + i;

            let chain_header = create_chain_header(header, prev.accumulated_data());
            acc.push(chain_header);
            acc
        });
        db.insert_valid_headers(headers.into_iter().skip(1).collect()).unwrap();

        let iter = HeaderIter::new(&db, 11, 3);
        let headers = iter.map(Result::unwrap).collect::<Vec<_>>();
        assert_eq!(headers.len(), 12);
        let genesis = consensus_manager.get_genesis_block();
        assert_eq!(genesis.header(), &headers[0]);

        (1..=11).for_each(|i| {
            assert_eq!(headers[i].height, i as u64);
        })
    }

    #[test]
    fn it_validates_that_version_is_in_range() {
        let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::LocalNet).build().unwrap();
        let db = create_store_with_consensus(consensus_manager.clone());

        let genesis = db.fetch_chain_header(0).unwrap();

        let mut header = BlockHeader::from_previous(genesis.header());
        header.version = u16::MAX;
        let difficulty_calculator = DifficultyCalculator::new(consensus_manager.clone(), Default::default());
        let validator = HeaderFullValidator::new(consensus_manager, difficulty_calculator);

        let err = validator
            .validate(
                &*db.db_read_access().unwrap(),
                &header,
                genesis.header(),
                &[],
                None,
                chain_context(genesis.header()),
            )
            .unwrap_err();
        assert!(matches!(err, ValidationError::InvalidBlockchainVersion {
            version: u16::MAX
        }));
    }

    #[tokio::test]
    async fn it_does_a_sanity_check_on_the_number_of_timestamps_provided() {
        let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::LocalNet).build().unwrap();
        let db = create_new_blockchain();

        let (_, blocks) = create_main_chain(&db, block_specs!(["1->GB"], ["2->1"], ["3->2"]));
        let last_block = blocks.get("3").unwrap();

        let mut candidate_header = BlockHeader::from_previous(last_block.header());
        candidate_header.kernel_mmr_size = candidate_header.kernel_mmr_size.saturating_add(1);
        let difficulty_calculator = DifficultyCalculator::new(consensus_manager.clone(), Default::default());
        let validator = HeaderFullValidator::new(consensus_manager, difficulty_calculator);
        let mut timestamps = db.fetch_block_timestamps(*blocks.get("3").unwrap().hash()).unwrap();

        // First, lets check that everything else is valid
        validator
            .validate(
                &*db.db_read_access().unwrap(),
                &candidate_header,
                last_block.header(),
                &timestamps,
                None,
                chain_context(last_block.header()),
            )
            .unwrap();

        // Add an extra timestamp
        timestamps.push(EpochTime::now());
        let err = validator
            .validate(
                &*db.db_read_access().unwrap(),
                &candidate_header,
                last_block.header(),
                &timestamps,
                None,
                chain_context(last_block.header()),
            )
            .unwrap_err();
        assert!(matches!(err, ValidationError::IncorrectNumberOfTimestampsProvided {
            actual: 5,
            expected: 4
        }));
    }
}
use crate::consensus::BaseNodeConsensusManagerBuilder;
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn chain_balance_validation() {
    let factories = CryptoFactories::default();
    let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::Esmeralda)
        .build()
        .unwrap();
    let genesis = consensus_manager.get_genesis_block();
    let pre_mine_value = 5000 * uT;
    let key_manager = KeyManager::new_random().unwrap();
    let (pre_mine_utxo, pre_mine_key_id, _) = create_utxo(
        pre_mine_value,
        &key_manager,
        &OutputFeatures::default(),
        &TariScript::default(),
        &Covenant::default(),
        MicroMinotari::zero(),
    );
    let (pk, sig) = create_random_signature_from_secret_key(
        &key_manager,
        pre_mine_key_id,
        0.into(),
        0,
        KernelFeatures::empty(),
        TxoStage::Output,
    );
    let excess = CompressedCommitment::from_public_key(pk.to_public_key().unwrap());
    let kernel =
        TransactionKernel::new_current_version(KernelFeatures::empty(), MicroMinotari::from(0), 0, excess, sig, None);
    let mut gen_block = genesis.block().clone();
    gen_block.body.add_output(pre_mine_utxo);
    gen_block.body.add_kernels([kernel]);
    let mut utxo_sum = UncompressedCommitment::default();
    let mut kernel_sum = UncompressedCommitment::default();
    let burned_sum = UncompressedCommitment::default();
    let mock_store = MockTreeStore::new(true);
    let smt = JellyfishMerkleTree::<_, SmtHasher>::new(&mock_store);
    let mut batch = vec![];
    for output in gen_block.body.outputs() {
        utxo_sum = &output.commitment.to_commitment().unwrap() + &utxo_sum;
        let smt_key = KeyHash(output.commitment.as_bytes().try_into().expect("commitment is 32 bytes"));
        let smt_value = output.smt_hash(0);

        batch.push((smt_key, Some(smt_value.to_vec())));
    }
    for input in gen_block.body.inputs() {
        utxo_sum = &utxo_sum - &input.commitment().unwrap().to_commitment().unwrap();
        let smt_key = KeyHash(
            input
                .commitment()
                .unwrap()
                .as_bytes()
                .try_into()
                .expect("Commitment is 32 bytes"),
        );
        batch.push((smt_key, None));
    }
    for kernel in gen_block.body.kernels() {
        kernel_sum = &kernel.excess.to_commitment().unwrap() + &kernel_sum;
    }
    let root = smt.put_value_set(batch, 0).unwrap();

    gen_block.header.output_mr = root.0.0.into();
    let mut accum = genesis.accumulated_data().clone();
    accum.hash = gen_block.header.hash();

    let genesis = ChainBlock::try_construct(Arc::new(gen_block), accum).unwrap();

    let total_pre_mine = pre_mine_value + consensus_manager.consensus_constants(0).pre_mine_value();
    let constants = ConsensusConstantsBuilder::new(Network::LocalNet)
        .with_consensus_constants(consensus_manager.consensus_constants(0).clone())
        .with_pre_mine_value(total_pre_mine)
        .build();
    // Create a LocalNet consensus manager that uses custom genesis block that contains an extra pre_mine utxo
    let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::LocalNet)
        .with_block(genesis.clone())
        .add_consensus_constants(constants)
        .build()
        .unwrap();

    let db = create_store_with_consensus(consensus_manager.clone());

    let validator = ChainBalanceValidator::new(consensus_manager.clone(), factories.clone());
    // Validate the genesis state
    validator
        .validate(
            &*db.db_read_access().unwrap(),
            0,
            &CompressedCommitment::from_commitment(utxo_sum.clone()),
            &CompressedCommitment::from_commitment(kernel_sum.clone()),
            &CompressedCommitment::from_commitment(burned_sum.clone()),
        )
        .unwrap();

    //---------------------------------- Add a new coinbase and header --------------------------------------------//
    let mut txn = DbTransaction::new();
    let coinbase_value = consensus_manager.get_block_reward_at(1);
    let (coinbase, coinbase_key_id, _) = create_utxo(
        coinbase_value,
        &key_manager,
        &OutputFeatures::create_coinbase(1, None, RangeProofType::BulletProofPlus),
        &TariScript::default(),
        &Covenant::default(),
        MicroMinotari::zero(),
    );

    let (pk, sig) = create_random_signature_from_secret_key(
        &key_manager,
        coinbase_key_id,
        0.into(),
        0,
        KernelFeatures::create_coinbase(),
        TxoStage::Output,
    );
    let excess = CompressedCommitment::from_compressed_key(pk);
    let kernel = KernelBuilder::new()
        .with_signature(sig)
        .with_excess(&excess)
        .with_features(KernelFeatures::COINBASE_KERNEL)
        .build()
        .unwrap();

    let mut header1 = BlockHeader::from_previous(genesis.header());
    header1.kernel_mmr_size = header1.kernel_mmr_size.saturating_add(1);
    header1.output_smt_size = header1.output_smt_size.saturating_add(1);
    let achieved_difficulty = AchievedTargetDifficulty::try_construct(
        genesis.header().pow_algo(),
        genesis.accumulated_data().target_difficulty,
        genesis.accumulated_data().target_difficulty,
        genesis.accumulated_data().achieved_difficulty,
    )
    .unwrap();
    let accumulated_data = BlockHeaderAccumulatedDataBuilder::from_previous(genesis.accumulated_data())
        .with_hash(header1.hash())
        .with_achieved_target_difficulty(achieved_difficulty)
        .with_total_kernel_offset(header1.total_kernel_offset.clone())
        .build(consensus_manager.consensus_constants(header1.height))
        .unwrap();
    let header1 = ChainHeader::try_construct(header1, accumulated_data).unwrap();
    txn.insert_chain_header(header1.clone());

    let mut mmr_position = 4;

    txn.insert_kernel(kernel.clone(), *header1.hash(), mmr_position);
    txn.insert_utxo(coinbase.clone(), *header1.hash(), 1, 0);

    db.commit(txn).unwrap();
    utxo_sum = &coinbase.commitment.to_commitment().unwrap() + &utxo_sum;
    kernel_sum = &kernel.excess.to_commitment().unwrap() + &kernel_sum;
    validator
        .validate(
            &*db.db_read_access().unwrap(),
            1,
            &CompressedCommitment::from_commitment(utxo_sum.clone()),
            &CompressedCommitment::from_commitment(kernel_sum.clone()),
            &CompressedCommitment::from_commitment(burned_sum.clone()),
        )
        .unwrap();

    //---------------------------------- Try to inflate --------------------------------------------//
    let mut txn = DbTransaction::new();

    let v = consensus_manager.get_block_reward_at(2) + uT;
    let (coinbase, spending_key_id, _) = create_utxo(
        v,
        &key_manager,
        &OutputFeatures::create_coinbase(1, None, RangeProofType::BulletProofPlus),
        &TariScript::default(),
        &Covenant::default(),
        MicroMinotari::zero(),
    );
    let (pk, sig) = create_random_signature_from_secret_key(
        &key_manager,
        spending_key_id,
        0.into(),
        0,
        KernelFeatures::create_coinbase(),
        TxoStage::Output,
    );
    let excess = CompressedCommitment::from_compressed_key(pk);
    let kernel = KernelBuilder::new()
        .with_signature(sig)
        .with_excess(&excess)
        .with_features(KernelFeatures::COINBASE_KERNEL)
        .build()
        .unwrap();

    let mut header2 = BlockHeader::from_previous(header1.header());
    header2.kernel_mmr_size = header2.kernel_mmr_size.saturating_add(1);
    header2.output_smt_size = header2.output_smt_size.saturating_add(1);
    let achieved_difficulty = AchievedTargetDifficulty::try_construct(
        genesis.header().pow_algo(),
        genesis.accumulated_data().target_difficulty,
        genesis.accumulated_data().target_difficulty,
        genesis.accumulated_data().achieved_difficulty,
    )
    .unwrap();
    let accumulated_data = BlockHeaderAccumulatedDataBuilder::from_previous(genesis.accumulated_data())
        .with_hash(header2.hash())
        .with_achieved_target_difficulty(achieved_difficulty)
        .with_total_kernel_offset(header2.total_kernel_offset.clone())
        .build(consensus_manager.consensus_constants(header2.height))
        .unwrap();
    let header2 = ChainHeader::try_construct(header2, accumulated_data).unwrap();
    txn.insert_chain_header(header2.clone());
    utxo_sum = &coinbase.commitment.to_commitment().unwrap() + &utxo_sum;
    kernel_sum = &kernel.excess.to_commitment().unwrap() + &kernel_sum;
    txn.insert_utxo(coinbase, *header2.hash(), 2, 0);
    mmr_position = mmr_position.saturating_add(1);
    txn.insert_kernel(kernel, *header2.hash(), mmr_position);

    db.commit(txn).unwrap();

    validator
        .validate(
            &*db.db_read_access().unwrap(),
            2,
            &CompressedCommitment::from_commitment(utxo_sum),
            &CompressedCommitment::from_commitment(kernel_sum),
            &CompressedCommitment::from_commitment(burned_sum),
        )
        .unwrap_err();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn chain_balance_validation_burned() {
    let factories = CryptoFactories::default();
    let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::Esmeralda)
        .build()
        .unwrap();
    let genesis = consensus_manager.get_genesis_block();
    let pre_mine_value = 5000 * uT;
    let key_manager = KeyManager::new_random().unwrap();
    let (pre_mine_utxo, pre_mine_key_id, _) = create_utxo(
        pre_mine_value,
        &key_manager,
        &OutputFeatures::default(),
        &TariScript::default(),
        &Covenant::default(),
        MicroMinotari::zero(),
    );
    let (pk, sig) = create_random_signature_from_secret_key(
        &key_manager,
        pre_mine_key_id,
        0.into(),
        0,
        KernelFeatures::empty(),
        TxoStage::Output,
    );
    let excess = CompressedCommitment::from_compressed_key(pk);
    let kernel =
        TransactionKernel::new_current_version(KernelFeatures::empty(), MicroMinotari::from(0), 0, excess, sig, None);
    let mut gen_block = genesis.block().clone();
    gen_block.body.add_output(pre_mine_utxo);
    gen_block.body.add_kernels([kernel]);
    let mut utxo_sum = UncompressedCommitment::default();
    let mut kernel_sum = UncompressedCommitment::default();
    let mut burned_sum = UncompressedCommitment::default();
    let mock_store = MockTreeStore::new(true);
    let smt = JellyfishMerkleTree::<_, SmtHasher>::new(&mock_store);
    let mut batch = vec![];
    for output in gen_block.body.outputs() {
        utxo_sum = &output.commitment.to_commitment().unwrap() + &utxo_sum;
        if !output.is_burned() {
            let smt_key = KeyHash(output.commitment.as_bytes().try_into().expect("commitment is 32 bytes"));
            let smt_value = output.smt_hash(0);

            batch.push((smt_key, Some(smt_value.to_vec())));
        }
    }
    for input in gen_block.body.inputs() {
        utxo_sum = &utxo_sum - &input.commitment().unwrap().to_commitment().unwrap();
        let smt_key = KeyHash(
            input
                .commitment()
                .unwrap()
                .as_bytes()
                .try_into()
                .expect("Commitment is 32 bytes"),
        );
        batch.push((smt_key, None));
    }
    for kernel in gen_block.body.kernels() {
        kernel_sum = &kernel.excess.to_commitment().unwrap() + &kernel_sum;
    }
    let root = smt.put_value_set(batch, 0).unwrap();

    gen_block.header.output_mr = root.0.0.into();
    let mut accum = genesis.accumulated_data().clone();
    accum.hash = gen_block.header.hash();
    let genesis = ChainBlock::try_construct(Arc::new(gen_block), accum).unwrap();
    let total_pre_mine = pre_mine_value + consensus_manager.consensus_constants(0).pre_mine_value();
    let constants = ConsensusConstantsBuilder::new(Network::LocalNet)
        .with_consensus_constants(consensus_manager.consensus_constants(0).clone())
        .with_pre_mine_value(total_pre_mine)
        .build();
    // Create a LocalNet consensus manager that uses rincewind consensus constants and has a custom rincewind genesis
    // block that contains an extra pre-mine utxo
    let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::LocalNet)
        .with_block(genesis.clone())
        .add_consensus_constants(constants)
        .build()
        .unwrap();

    let db = create_store_with_consensus(consensus_manager.clone());

    let validator = ChainBalanceValidator::new(consensus_manager.clone(), factories.clone());
    // Validate the genesis state
    validator
        .validate(
            &*db.db_read_access().unwrap(),
            0,
            &CompressedCommitment::from_commitment(utxo_sum.clone()),
            &CompressedCommitment::from_commitment(kernel_sum.clone()),
            &CompressedCommitment::from_commitment(burned_sum.clone()),
        )
        .unwrap();

    //---------------------------------- Add block (coinbase + burned) --------------------------------------------//
    let mut txn = DbTransaction::new();
    let coinbase_value = consensus_manager.get_block_reward_at(1) - MicroMinotari::from(100);
    let (coinbase, coinbase_key_id, _) = create_utxo(
        coinbase_value,
        &key_manager,
        &OutputFeatures::create_coinbase(1, None, RangeProofType::RevealedValue),
        &TariScript::default(),
        &Covenant::default(),
        coinbase_value,
    );
    let (pk, sig) = create_random_signature_from_secret_key(
        &key_manager,
        coinbase_key_id,
        0.into(),
        0,
        KernelFeatures::create_coinbase(),
        TxoStage::Output,
    );
    let excess = CompressedCommitment::from_compressed_key(pk);
    let kernel = KernelBuilder::new()
        .with_signature(sig)
        .with_excess(&excess)
        .with_features(KernelFeatures::COINBASE_KERNEL)
        .build()
        .unwrap();

    let (burned, burned_key_id, _) = create_utxo(
        100.into(),
        &key_manager,
        &OutputFeatures::create_burn_output(),
        &TariScript::default(),
        &Covenant::default(),
        MicroMinotari::zero(),
    );

    let (pk2, sig2) = create_random_signature_from_secret_key(
        &key_manager,
        burned_key_id,
        0.into(),
        0,
        KernelFeatures::create_burn(),
        TxoStage::Output,
    );
    let excess2 = CompressedCommitment::from_compressed_key(pk2);
    let kernel2 = KernelBuilder::new()
        .with_signature(sig2)
        .with_excess(&excess2)
        .with_features(KernelFeatures::create_burn())
        .with_burn_commitment(Some(burned.commitment.clone()))
        .build()
        .unwrap();
    burned_sum = &burned_sum + &kernel2.get_burn_commitment().unwrap().to_commitment().unwrap();
    let mut header1 = BlockHeader::from_previous(genesis.header());
    header1.kernel_mmr_size += 2;
    header1.output_smt_size += 2;
    let achieved_difficulty = AchievedTargetDifficulty::try_construct(
        genesis.header().pow_algo(),
        genesis.accumulated_data().target_difficulty,
        genesis.accumulated_data().target_difficulty,
        genesis.accumulated_data().achieved_difficulty,
    )
    .unwrap();
    let accumulated_data = BlockHeaderAccumulatedDataBuilder::from_previous(genesis.accumulated_data())
        .with_hash(header1.hash())
        .with_achieved_target_difficulty(achieved_difficulty)
        .with_total_kernel_offset(header1.total_kernel_offset.clone())
        .build(consensus_manager.consensus_constants(header1.height))
        .unwrap();
    let header1 = ChainHeader::try_construct(header1, accumulated_data).unwrap();
    txn.insert_chain_header(header1.clone());

    let mut mmr_position = 4;

    txn.insert_kernel(kernel.clone(), *header1.hash(), mmr_position);
    txn.insert_utxo(coinbase.clone(), *header1.hash(), 1, 0);

    mmr_position = 5;

    txn.insert_kernel(kernel2.clone(), *header1.hash(), mmr_position);
    // txn.insert_pruned_utxo(burned.hash(), *header1.hash(), header1.height(),  0);

    db.commit(txn).unwrap();
    utxo_sum = &coinbase.commitment.to_commitment().unwrap() + &utxo_sum;
    kernel_sum = &(&kernel.excess.to_commitment().unwrap() + &kernel_sum) + &kernel2.excess.to_commitment().unwrap();
    validator
        .validate(
            &*db.db_read_access().unwrap(),
            1,
            &CompressedCommitment::from_commitment(utxo_sum),
            &CompressedCommitment::from_commitment(kernel_sum),
            &CompressedCommitment::from_commitment(burned_sum),
        )
        .unwrap();

    // The live insert path must have populated the burn commitment index when the block was committed, so the
    // unique-burn-commitment consensus rule can find the burn. The async rebuild reconstructs exactly these entries.
    let burn_lookup = db
        .db_read_access()
        .unwrap()
        .fetch_kernel_by_burn_commitment(&burned.commitment)
        .unwrap();
    assert!(
        burn_lookup.is_some(),
        "burn commitment should be indexed after the block is committed"
    );
}

mod transaction_validator {
    use std::convert::TryFrom;

    use tari_common_types::types::PrivateKey;
    use tari_crypto::keys::SecretKey;
    use tari_transaction_components::{
        test_helpers::create_kernel_only_transaction,
        transaction_components::{CoinBaseExtra, KernelFeatures, OutputType, TransactionError},
        validation::{AggregatedBodyValidationError, transaction::TransactionInternalConsistencyValidator},
    };

    use super::*;
    use crate::consensus::BaseNodeConsensusManagerBuilder;

    #[tokio::test]
    async fn it_rejects_coinbase_outputs() {
        let key_manager = KeyManager::new_random().unwrap();
        let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::LocalNet).build().unwrap();
        let db = create_store_with_consensus(consensus_manager.clone());
        let factories = CryptoFactories::default();
        let validator =
            TransactionInternalConsistencyValidator::new(true, consensus_manager.consensus_manager(), factories);
        let features = OutputFeatures::create_coinbase(0, None, RangeProofType::BulletProofPlus);
        let tx = match tx!(MicroMinotari(100_000), fee: MicroMinotari(5), inputs: 1, outputs: 1, features: features, &key_manager)
        {
            Ok((tx, _, _)) => tx,
            Err(e) => panic!("Error found: {e}"),
        };
        let tip = db.get_chain_metadata().unwrap();
        let err = validator.validate_with_current_tip(&tx, tip).unwrap_err();
        unpack_enum!(
            AggregatedBodyValidationError::OutputTypeNotPermitted {
                output_type: OutputType::Coinbase
            } = err
        );
    }

    #[tokio::test]
    async fn mempool_rejects_kernel_with_coinbase_features() {
        let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::LocalNet).build().unwrap();
        let db = create_store_with_consensus(consensus_manager.clone());
        let validator = TransactionInternalConsistencyValidator::new(
            true,
            consensus_manager.consensus_manager(),
            CryptoFactories::default(),
        );
        let tip = db.get_chain_metadata().unwrap();

        let k = PrivateKey::random(&mut rand::rng());
        let tx = create_kernel_only_transaction(&k, 0, KernelFeatures::COINBASE_KERNEL);
        let err = validator.validate_with_current_tip(&tx, tip.clone()).unwrap_err();
        assert!(matches!(
            err,
            AggregatedBodyValidationError::KernelFeaturesNotPermitted {
                features: KernelFeatures::COINBASE_KERNEL
            }
        ));

        let tx = create_kernel_only_transaction(&k, 0, KernelFeatures::empty());
        validator.validate_with_current_tip(&tx, tip).unwrap();
    }

    #[tokio::test]
    async fn coinbase_extra_must_be_empty() {
        let key_manager = KeyManager::new_random().unwrap();
        let consensus_manager = BaseNodeConsensusManagerBuilder::new(Network::LocalNet).build().unwrap();
        let db = create_store_with_consensus(consensus_manager.clone());
        let factories = CryptoFactories::default();
        let validator =
            TransactionInternalConsistencyValidator::new(true, consensus_manager.consensus_manager(), factories);
        let mut features = OutputFeatures { ..Default::default() };
        features.coinbase_extra = CoinBaseExtra::try_from(b"deadbeef".to_vec()).unwrap();
        let tx = match tx!(MicroMinotari(100_000), fee: MicroMinotari(5), inputs: 1, outputs: 1, features: features, &key_manager)
        {
            Ok((tx, _, _)) => tx,
            Err(e) => panic!("Error found: {e}"),
        };
        let tip = db.get_chain_metadata().unwrap();
        let err = validator.validate_with_current_tip(&tx, tip).unwrap_err();
        assert!(matches!(
            err,
            AggregatedBodyValidationError::TransactionError(
                TransactionError::NonCoinbaseHasOutputFeaturesCoinbaseExtra
            )
        ));
    }
}

/// Iterator that emits BlockHeaders until a given height. This iterator loads headers in chunks of size `chunk_size`
/// for a low memory footprint. The chunk buffer is allocated once and reused.
pub struct HeaderIter<'a, B> {
    chunk: Vec<BlockHeader>,
    chunk_size: usize,
    cursor: usize,
    is_error: bool,
    height: u64,
    db: &'a BlockchainDatabase<B>,
}

impl<'a, B> HeaderIter<'a, B> {
    #[allow(dead_code)]
    pub fn new(db: &'a BlockchainDatabase<B>, height: u64, chunk_size: usize) -> Self {
        Self {
            db,
            chunk_size,
            cursor: 0,
            is_error: false,
            height,
            chunk: Vec::with_capacity(chunk_size),
        }
    }

    fn get_next_chunk(&self) -> (u64, u64) {
        #[allow(clippy::cast_possible_truncation)]
        let upper_bound = cmp::min(self.cursor + self.chunk_size, self.height as usize);
        (self.cursor as u64, upper_bound as u64)
    }
}

impl<B: BlockchainBackend> Iterator for HeaderIter<'_, B> {
    type Item = Result<BlockHeader, ChainStorageError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.is_error {
            return None;
        }

        if self.chunk.is_empty() {
            let (start, end) = self.get_next_chunk();
            // We're done: No more block headers to fetch
            if start > end {
                return None;
            }

            match self.db.fetch_headers(start..=end) {
                Ok(headers) => {
                    if headers.is_empty() {
                        return None;
                    }
                    self.cursor += headers.len();
                    self.chunk.extend(headers);
                },
                Err(err) => {
                    // On the next call, the iterator will end
                    self.is_error = true;
                    return Some(Err(err));
                },
            }
        }

        Some(Ok(self.chunk.remove(0)))
    }
}

pub(crate) mod hooked_backend {
    use std::sync::Arc;

    use tari_common_types::{
        chain_metadata::ChainMetadata,
        epoch::VnEpoch,
        types::{BadBlock, CompressedCommitment, CompressedPublicKey, CompressedSignature, FixedHash, HashOutput},
    };
    use tari_node_components::blocks::{Block, BlockHeader, BlockHeaderAccumulatedData, ChainBlock, ChainHeader};
    use tari_transaction_components::transaction_components::{TransactionInput, TransactionKernel, TransactionOutput};

    use crate::{
        blocks::BlockAccumulatedData,
        chain_storage::{
            AccumulatedDataRebuildStatus,
            BlockchainBackend,
            BlockchainCheckRequest,
            BlockchainCheckStatus,
            BurnCommitmentRebuildStatus,
            ChainStorageError,
            DbBasicStats,
            DbKey,
            DbTotalSizeStats,
            DbTransaction,
            DbValue,
            HorizonData,
            HorizonSyncOutputCheckpoint,
            InputMinedInfo,
            MinedInfo,
            MmrTree,
            OutputMinedInfo,
            OwnedLmdbTreeReader,
            PayrefRebuildStatus,
            Reorg,
            ValidatorNodeEntry,
            ValidatorNodeRegistrationInfo,
        },
    };

    type KernelSigHook<B> = Arc<
        dyn Fn(&B, &CompressedSignature) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError>
            + Send
            + Sync,
    >;
    type KernelCommitmentHook<B> = Arc<
        dyn Fn(&B, &CompressedCommitment) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError>
            + Send
            + Sync,
    >;
    type OutputsHook<B> = Arc<dyn Fn(&B, &HashOutput) -> Result<Vec<OutputMinedInfo>, ChainStorageError> + Send + Sync>;
    type TipHeaderHook<B> = Arc<dyn Fn(&B) -> Result<ChainHeader, ChainStorageError> + Send + Sync>;
    type MetadataHook<B> = Arc<dyn Fn(&B) -> Result<ChainMetadata, ChainStorageError> + Send + Sync>;

    pub(crate) struct HookedBackend<B> {
        pub(crate) inner: B,
        pub(crate) on_fetch_kernel_by_excess_sig: Option<KernelSigHook<B>>,
        pub(crate) on_fetch_kernel_by_excess: Option<KernelCommitmentHook<B>>,
        pub(crate) on_fetch_kernel_by_burn_commitment: Option<KernelCommitmentHook<B>>,
        pub(crate) on_fetch_outputs: Option<OutputsHook<B>>,
        pub(crate) on_fetch_tip_header: Option<TipHeaderHook<B>>,
        pub(crate) on_fetch_chain_metadata: Option<MetadataHook<B>>,
    }

    impl<B> HookedBackend<B> {
        pub(crate) fn new(inner: B) -> Self {
            Self {
                inner,
                on_fetch_kernel_by_excess_sig: None,
                on_fetch_kernel_by_excess: None,
                on_fetch_kernel_by_burn_commitment: None,
                on_fetch_outputs: None,
                on_fetch_tip_header: None,
                on_fetch_chain_metadata: None,
            }
        }
    }

    impl<B: BlockchainBackend> BlockchainBackend for HookedBackend<B> {
        fn write(&mut self, tx: DbTransaction) -> Result<(), ChainStorageError> {
            self.inner.write(tx)
        }

        fn fetch(&self, key: &DbKey) -> Result<Option<DbValue>, ChainStorageError> {
            self.inner.fetch(key)
        }

        fn contains(&self, key: &DbKey) -> Result<bool, ChainStorageError> {
            self.inner.contains(key)
        }

        fn fetch_chain_header_by_height(&self, height: u64) -> Result<ChainHeader, ChainStorageError> {
            self.inner.fetch_chain_header_by_height(height)
        }

        fn fetch_header_accumulated_data(
            &self,
            hash: &HashOutput,
        ) -> Result<Option<BlockHeaderAccumulatedData>, ChainStorageError> {
            self.inner.fetch_header_accumulated_data(hash)
        }

        fn fetch_chain_header_in_all_chains(&self, hash: &HashOutput) -> Result<ChainHeader, ChainStorageError> {
            self.inner.fetch_chain_header_in_all_chains(hash)
        }

        fn fetch_header_containing_kernel_mmr(&self, mmr_position: u64) -> Result<ChainHeader, ChainStorageError> {
            self.inner.fetch_header_containing_kernel_mmr(mmr_position)
        }

        fn is_empty(&self) -> Result<bool, ChainStorageError> {
            self.inner.is_empty()
        }

        fn fetch_genesis_block(&self) -> ChainBlock {
            self.inner.fetch_genesis_block()
        }

        fn fetch_lost_header_tip(&self) -> Result<Option<ChainHeader>, ChainStorageError> {
            self.inner.fetch_lost_header_tip()
        }

        fn fetch_block_accumulated_data(
            &self,
            header_hash: &HashOutput,
        ) -> Result<Option<BlockAccumulatedData>, ChainStorageError> {
            self.inner.fetch_block_accumulated_data(header_hash)
        }

        fn fetch_block_accumulated_data_by_height(
            &self,
            height: u64,
        ) -> Result<Option<BlockAccumulatedData>, ChainStorageError> {
            self.inner.fetch_block_accumulated_data_by_height(height)
        }

        fn fetch_kernels_in_block(
            &self,
            header_hash: &HashOutput,
        ) -> Result<Vec<TransactionKernel>, ChainStorageError> {
            self.inner.fetch_kernels_in_block(header_hash)
        }

        fn fetch_bad_blocks(&self) -> Result<Vec<BadBlock>, ChainStorageError> {
            self.inner.fetch_bad_blocks()
        }

        fn clear_all_bad_blocks(&mut self) -> Result<(), ChainStorageError> {
            self.inner.clear_all_bad_blocks()
        }

        fn fetch_kernel_by_excess_sig(
            &self,
            excess_sig: &CompressedSignature,
        ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError> {
            if let Some(ref hook) = self.on_fetch_kernel_by_excess_sig {
                return hook(&self.inner, excess_sig);
            }
            self.inner.fetch_kernel_by_excess_sig(excess_sig)
        }

        fn fetch_kernel_by_excess(
            &self,
            excess: &CompressedCommitment,
        ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError> {
            if let Some(ref hook) = self.on_fetch_kernel_by_excess {
                return hook(&self.inner, excess);
            }
            self.inner.fetch_kernel_by_excess(excess)
        }

        fn fetch_kernel_by_burn_commitment(
            &self,
            burn_commitment: &CompressedCommitment,
        ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError> {
            if let Some(ref hook) = self.on_fetch_kernel_by_burn_commitment {
                return hook(&self.inner, burn_commitment);
            }
            self.inner.fetch_kernel_by_burn_commitment(burn_commitment)
        }

        fn fetch_outputs_in_block_with_spend_state(
            &self,
            header_hash: &HashOutput,
            spend_status_at_header: Option<&HashOutput>,
        ) -> Result<Vec<(TransactionOutput, bool)>, ChainStorageError> {
            self.inner
                .fetch_outputs_in_block_with_spend_state(header_hash, spend_status_at_header)
        }

        fn fetch_outputs(&self, output_hash: &HashOutput) -> Result<Vec<OutputMinedInfo>, ChainStorageError> {
            if let Some(ref hook) = self.on_fetch_outputs {
                return hook(&self.inner, output_hash);
            }
            self.inner.fetch_outputs(output_hash)
        }

        fn contains_output_hash(&self, output_hash: &HashOutput) -> Result<bool, ChainStorageError> {
            self.inner.contains_output_hash(output_hash)
        }

        fn fetch_inputs(&self, output_hash: &HashOutput) -> Result<Vec<InputMinedInfo>, ChainStorageError> {
            self.inner.fetch_inputs(output_hash)
        }

        fn fetch_unspent_output_hash_by_commitment(
            &self,
            commitment: &CompressedCommitment,
        ) -> Result<Option<HashOutput>, ChainStorageError> {
            self.inner.fetch_unspent_output_hash_by_commitment(commitment)
        }

        fn fetch_mined_info_by_payref(&self, payref: &FixedHash) -> Result<MinedInfo, ChainStorageError> {
            self.inner.fetch_mined_info_by_payref(payref)
        }

        fn fetch_mined_info_by_output_hash(
            &self,
            output_hash: &HashOutput,
        ) -> Result<Vec<MinedInfo>, ChainStorageError> {
            self.inner.fetch_mined_info_by_output_hash(output_hash)
        }

        fn fetch_outputs_in_block(
            &self,
            header_hash: &HashOutput,
        ) -> Result<Vec<TransactionOutput>, ChainStorageError> {
            self.inner.fetch_outputs_in_block(header_hash)
        }

        fn fetch_inputs_in_block(&self, header_hash: &HashOutput) -> Result<Vec<TransactionInput>, ChainStorageError> {
            self.inner.fetch_inputs_in_block(header_hash)
        }

        fn fetch_mmr_size(&self, tree: MmrTree) -> Result<u64, ChainStorageError> {
            self.inner.fetch_mmr_size(tree)
        }

        fn orphan_count(&self) -> Result<usize, ChainStorageError> {
            self.inner.orphan_count()
        }

        fn fetch_last_header(&self) -> Result<BlockHeader, ChainStorageError> {
            self.inner.fetch_last_header()
        }

        fn clear_all_pending_headers(&self) -> Result<usize, ChainStorageError> {
            self.inner.clear_all_pending_headers()
        }

        fn fetch_last_chain_header(&self) -> Result<ChainHeader, ChainStorageError> {
            self.inner.fetch_last_chain_header()
        }

        fn fetch_tip_header(&self) -> Result<ChainHeader, ChainStorageError> {
            if let Some(ref hook) = self.on_fetch_tip_header {
                return hook(&self.inner);
            }
            self.inner.fetch_tip_header()
        }

        fn fetch_chain_metadata(&self) -> Result<ChainMetadata, ChainStorageError> {
            if let Some(ref hook) = self.on_fetch_chain_metadata {
                return hook(&self.inner);
            }
            self.inner.fetch_chain_metadata()
        }

        fn fetch_payref_rebuild_status(&self) -> Result<PayrefRebuildStatus, ChainStorageError> {
            self.inner.fetch_payref_rebuild_status()
        }

        fn fetch_accumulated_data_rebuild_status(&self) -> Result<AccumulatedDataRebuildStatus, ChainStorageError> {
            self.inner.fetch_accumulated_data_rebuild_status()
        }

        fn set_accumulated_data_rebuild_status(
            &self,
            status: AccumulatedDataRebuildStatus,
        ) -> Result<(), ChainStorageError> {
            self.inner.set_accumulated_data_rebuild_status(status)
        }

        fn fetch_burn_commitment_rebuild_status(&self) -> Result<BurnCommitmentRebuildStatus, ChainStorageError> {
            self.inner.fetch_burn_commitment_rebuild_status()
        }

        fn update_blockchain_consistency_check_status(
            &self,
            request: BlockchainCheckRequest,
        ) -> Result<BlockchainCheckStatus, ChainStorageError> {
            self.inner.update_blockchain_consistency_check_status(request)
        }

        fn update_accumulated_data_check_status(
            &self,
            request: BlockchainCheckRequest,
        ) -> Result<BlockchainCheckStatus, ChainStorageError> {
            self.inner.update_accumulated_data_check_status(request)
        }

        fn fetch_blockchain_consistency_check_status(
            &self,
        ) -> Result<Option<BlockchainCheckStatus>, ChainStorageError> {
            self.inner.fetch_blockchain_consistency_check_status()
        }

        fn fetch_accumulated_data_check_status(&self) -> Result<Option<BlockchainCheckStatus>, ChainStorageError> {
            self.inner.fetch_accumulated_data_check_status()
        }

        fn build_payref_indexes_for_height(
            &self,
            height: u64,
            metadata_at_start: ChainMetadata,
            initialize_stats: Option<u64>,
            finalize: bool,
        ) -> Result<PayrefRebuildStatus, ChainStorageError> {
            self.inner
                .build_payref_indexes_for_height(height, metadata_at_start, initialize_stats, finalize)
        }

        fn build_burn_commitment_index_for_height(
            &self,
            height: u64,
            finalize: bool,
        ) -> Result<BurnCommitmentRebuildStatus, ChainStorageError> {
            self.inner.build_burn_commitment_index_for_height(height, finalize)
        }

        fn update_accumulated_difficulty(
            &self,
            height: u64,
            header_accum_data: BlockHeaderAccumulatedData,
            last_chain_header: ChainHeader,
            update_meta_data_db: bool,
        ) -> Result<AccumulatedDataRebuildStatus, ChainStorageError> {
            self.inner
                .update_accumulated_difficulty(height, header_accum_data, last_chain_header, update_meta_data_db)
        }

        fn utxo_count(&self) -> Result<usize, ChainStorageError> {
            self.inner.utxo_count()
        }

        fn kernel_count(&self) -> Result<usize, ChainStorageError> {
            self.inner.kernel_count()
        }

        fn fetch_orphan_chain_tip_by_hash(&self, hash: &HashOutput) -> Result<Option<ChainHeader>, ChainStorageError> {
            self.inner.fetch_orphan_chain_tip_by_hash(hash)
        }

        fn fetch_strongest_orphan_chain_tips(&self) -> Result<Vec<ChainHeader>, ChainStorageError> {
            self.inner.fetch_strongest_orphan_chain_tips()
        }

        fn repair_orphan_chain_tips(&mut self) -> Result<usize, ChainStorageError> {
            self.inner.repair_orphan_chain_tips()
        }

        fn fetch_orphan_children_of(&self, hash: HashOutput) -> Result<Vec<Block>, ChainStorageError> {
            self.inner.fetch_orphan_children_of(hash)
        }

        fn fetch_orphan_chain_block(&self, hash: HashOutput) -> Result<Option<ChainBlock>, ChainStorageError> {
            self.inner.fetch_orphan_chain_block(hash)
        }

        fn fetch_orphan_hashes_at_or_above(&self, height: u64) -> Result<Vec<HashOutput>, ChainStorageError> {
            self.inner.fetch_orphan_hashes_at_or_above(height)
        }

        fn fetch_parents_of_unlinked_orphans(&self) -> Result<Vec<HashOutput>, ChainStorageError> {
            self.inner.fetch_parents_of_unlinked_orphans()
        }

        fn delete_oldest_orphans(
            &mut self,
            horizon_height: u64,
            orphan_storage_capacity: usize,
        ) -> Result<(), ChainStorageError> {
            self.inner
                .delete_oldest_orphans(horizon_height, orphan_storage_capacity)
        }

        fn fetch_monero_seed_first_seen_height(&self, seed: &[u8]) -> Result<u64, ChainStorageError> {
            self.inner.fetch_monero_seed_first_seen_height(seed)
        }

        fn fetch_horizon_data(&self) -> Result<Option<HorizonData>, ChainStorageError> {
            self.inner.fetch_horizon_data()
        }

        fn fetch_horizon_sync_output_checkpoint(
            &self,
        ) -> Result<Option<HorizonSyncOutputCheckpoint>, ChainStorageError> {
            self.inner.fetch_horizon_sync_output_checkpoint()
        }

        fn verify_horizon_sync_output_root(&self, expected_root: HashOutput) -> Result<(), ChainStorageError> {
            self.inner.verify_horizon_sync_output_root(expected_root)
        }

        fn fetch_output_smt_leaf_count(&self) -> Result<u64, ChainStorageError> {
            self.inner.fetch_output_smt_leaf_count()
        }

        fn get_stats(&self) -> Result<DbBasicStats, ChainStorageError> {
            self.inner.get_stats()
        }

        fn fetch_total_size_stats(&self) -> Result<DbTotalSizeStats, ChainStorageError> {
            self.inner.fetch_total_size_stats()
        }

        fn bad_block_exists(&self, block_hash: HashOutput) -> Result<(bool, String), ChainStorageError> {
            self.inner.bad_block_exists(block_hash)
        }

        fn fetch_all_reorgs(&self) -> Result<Vec<Reorg>, ChainStorageError> {
            self.inner.fetch_all_reorgs()
        }

        fn fetch_all_active_validator_nodes(
            &self,
            height: u64,
        ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
            self.inner.fetch_all_active_validator_nodes(height)
        }

        fn fetch_active_validator_nodes(
            &self,
            sidechain_pk: Option<&CompressedPublicKey>,
            height: u64,
        ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
            self.inner.fetch_active_validator_nodes(sidechain_pk, height)
        }

        fn fetch_validators_activating_in_epoch(
            &self,
            sidechain_pk: Option<&CompressedPublicKey>,
            epoch: VnEpoch,
        ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
            self.inner.fetch_validators_activating_in_epoch(sidechain_pk, epoch)
        }

        fn fetch_validators_exiting_in_epoch(
            &self,
            sidechain_pk: Option<&CompressedPublicKey>,
            epoch: VnEpoch,
        ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
            self.inner.fetch_validators_exiting_in_epoch(sidechain_pk, epoch)
        }

        fn validator_node_exists(
            &self,
            sidechain_pk: Option<&CompressedPublicKey>,
            current_epoch: VnEpoch,
            validator_node_pk: &CompressedPublicKey,
        ) -> Result<bool, ChainStorageError> {
            self.inner
                .validator_node_exists(sidechain_pk, current_epoch, validator_node_pk)
        }

        fn validator_node_is_active(
            &self,
            sidechain_pk: Option<&CompressedPublicKey>,
            end_epoch: VnEpoch,
            validator_node_pk: &CompressedPublicKey,
        ) -> Result<bool, ChainStorageError> {
            self.inner
                .validator_node_is_active(sidechain_pk, end_epoch, validator_node_pk)
        }

        fn fetch_validator_node_entry(
            &self,
            sidechain_pk: Option<&CompressedPublicKey>,
            public_key: &CompressedPublicKey,
        ) -> Result<Option<ValidatorNodeEntry>, ChainStorageError> {
            self.inner.fetch_validator_node_entry(sidechain_pk, public_key)
        }

        fn validator_node_has_pending_exit(
            &self,
            sidechain_pk: Option<&CompressedPublicKey>,
            public_key: &CompressedPublicKey,
            commitment: &CompressedCommitment,
            epoch: VnEpoch,
        ) -> Result<bool, ChainStorageError> {
            self.inner
                .validator_node_has_pending_exit(sidechain_pk, public_key, commitment, epoch)
        }

        fn get_validator_node(
            &self,
            sidechain_pk: Option<&CompressedPublicKey>,
            public_key: CompressedPublicKey,
        ) -> Result<Option<ValidatorNodeRegistrationInfo>, ChainStorageError> {
            self.inner.get_validator_node(sidechain_pk, public_key)
        }

        fn create_smt_reader(&self) -> Result<(OwnedLmdbTreeReader<'_>, u64), ChainStorageError> {
            self.inner.create_smt_reader()
        }

        fn set_stats_total_height(&self, total: u64) {
            self.inner.set_stats_total_height(total);
        }

        fn update_stats_progress(&self, current: u64) {
            self.inner.update_stats_progress(current);
        }

        fn fetch_all_orphans(&self) -> Result<Vec<ChainHeader>, ChainStorageError> {
            self.inner.fetch_all_orphans()
        }
    }
}

pub(crate) use hooked_backend::HookedBackend;
