//  Copyright 2020, The Tari Project
//
//  Redistribution and use in source and binary forms, with or without modification, are permitted provided that
// the  following conditions are met:
//
//  1. Redistributions of source code must retain the above copyright notice, this list of conditions and the
// following  disclaimer.
//
//  2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
//  following disclaimer in the documentation and/or other materials provided with the distribution.
//
//  3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
//  products derived from this software without specific prior written permission.
//
//  THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED
// WARRANTIES,  INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A
// PARTICULAR PURPOSE ARE  DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY
// DIRECT, INDIRECT, INCIDENTAL,  SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
// PROCUREMENT OF SUBSTITUTE GOODS OR  SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
// CAUSED AND ON ANY THEORY OF LIABILITY,  WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR
// OTHERWISE) ARISING IN ANY WAY OUT OF THE  USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH
// DAMAGE.

#![allow(clippy::indexing_slicing)]
use std::sync::Arc;

use tari_common_types::tari_address::TariAddress;
use tari_node_components::blocks::{Block, BlockHeader, NewBlockTemplate};
use tari_transaction_components::{
    key_manager::{KeyManager, TariKeyId},
    tari_amount::T,
    tari_proof_of_work::{Difficulty, PowAlgorithm},
    test_helpers::schema_to_transaction,
    transaction_components::{Transaction, WalletOutput},
    txn_schema,
};

use crate::{
    chain_storage::{BlockchainDatabase, ChainStorageError},
    proof_of_work::AchievedTargetDifficulty,
    test_helpers::{
        BlockSpec,
        blockchain::{TempDatabase, create_new_blockchain},
        create_block,
        default_coinbase_entities,
    },
};

fn setup() -> BlockchainDatabase<TempDatabase> {
    create_new_blockchain()
}

fn create_next_block(
    db: &BlockchainDatabase<TempDatabase>,
    prev_block: &Block,
    transactions: Vec<Arc<Transaction>>,
    key_manager: &KeyManager,
    script_key_id: &TariKeyId,
    wallet_payment_address: &TariAddress,
) -> (Arc<Block>, WalletOutput) {
    let rules = db.rules();
    let (block, output) = create_block(
        db,
        rules,
        prev_block,
        BlockSpec::new()
            .with_transactions(transactions.into_iter().map(|t| (*t).clone()).collect())
            .finish(),
        key_manager,
        script_key_id,
        wallet_payment_address,
        None,
    );
    let block = apply_mmr_to_block(db, block);
    (Arc::new(block), output)
}

pub fn apply_mmr_to_block(db: &BlockchainDatabase<TempDatabase>, block: Block) -> Block {
    let (mut block, mmr_roots) = db.calculate_mmr_roots(block).unwrap();
    block.header.input_mr = mmr_roots.input_mr;
    block.header.output_mr = mmr_roots.output_mr;
    block.header.output_smt_size = mmr_roots.output_smt_size;
    block.header.kernel_mr = mmr_roots.kernel_mr;
    block.header.kernel_mmr_size = mmr_roots.kernel_mmr_size;
    block.header.validator_node_mr = mmr_roots.validator_node_mr;
    block.header.validator_node_size = mmr_roots.validator_node_size;
    block
}
fn add_many_chained_blocks(
    size: usize,
    db: &BlockchainDatabase<TempDatabase>,
    key_manager: &KeyManager,
) -> (Vec<Arc<Block>>, Vec<WalletOutput>) {
    let last_header = db.fetch_last_header().unwrap();
    let mut prev_block = Arc::new(db.fetch_block(last_header.height, true).unwrap().into_block());
    let mut blocks = Vec::with_capacity(size);
    let mut outputs = Vec::with_capacity(size);
    let (script_key_id, wallet_payment_address) = default_coinbase_entities(key_manager);
    for _ in 1..=size {
        let (block, coinbase_utxo) = create_next_block(
            db,
            &prev_block,
            vec![],
            key_manager,
            &script_key_id,
            &wallet_payment_address,
        );

        db.add_block(block.clone()).unwrap().result.assert_added();
        prev_block = block.clone();
        blocks.push(block);
        outputs.push(coinbase_utxo);
    }
    (blocks, outputs)
}

mod fetch_blocks {

    use super::*;

    #[test]
    fn it_returns_genesis() {
        let db = setup();
        let blocks = db.fetch_blocks(0.., true).unwrap();
        assert_eq!(blocks.len(), 1);
    }

    #[tokio::test]
    async fn it_returns_all() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(4, &db, &key_manager);
        let blocks = db.fetch_blocks(.., true).unwrap();
        assert_eq!(blocks.len(), 5);
        for (i, item) in blocks.iter().enumerate().take(4 + 1) {
            assert_eq!(item.header().height, i as u64);
        }
    }

    #[tokio::test]
    async fn it_returns_one() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        let (new_blocks, _) = add_many_chained_blocks(1, &db, &key_manager);
        let blocks = db.fetch_blocks(1..=1, true).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].block().hash(), new_blocks[0].hash());
    }

    #[tokio::test]
    async fn it_returns_nothing_if_asking_for_blocks_out_of_range() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(1, &db, &key_manager);
        let blocks = db.fetch_blocks(2.., true).unwrap();
        assert!(blocks.is_empty());
    }

    #[tokio::test]
    async fn it_returns_blocks_between_bounds_exclusive() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let blocks = db.fetch_blocks(3..5, true).unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].header().height, 3);
        assert_eq!(blocks[1].header().height, 4);
    }

    #[tokio::test]
    async fn it_returns_blocks_between_bounds_inclusive() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let blocks = db.fetch_blocks(3..=5, true).unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].header().height, 3);
        assert_eq!(blocks[1].header().height, 4);
        assert_eq!(blocks[2].header().height, 5);
    }

    #[tokio::test]
    async fn it_returns_blocks_to_the_tip() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let blocks = db.fetch_blocks(3.., true).unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].header().height, 3);
        assert_eq!(blocks[1].header().height, 4);
        assert_eq!(blocks[2].header().height, 5);
    }

    #[tokio::test]
    async fn it_returns_blocks_from_genesis() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let blocks = db.fetch_blocks(..=3, true).unwrap();
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].header().height, 0);
        assert_eq!(blocks[1].header().height, 1);
        assert_eq!(blocks[2].header().height, 2);
        assert_eq!(blocks[3].header().height, 3);
    }
}

mod fetch_headers {

    use super::*;

    #[test]
    fn it_returns_genesis() {
        let db = setup();
        let headers = db.fetch_headers(0..).unwrap();
        assert_eq!(headers.len(), 1);
        let headers = db.fetch_headers(0..0).unwrap();
        assert_eq!(headers.len(), 1);
        let headers = db.fetch_headers(0..=0).unwrap();
        assert_eq!(headers.len(), 1);
        let headers = db.fetch_headers(..).unwrap();
        assert_eq!(headers.len(), 1);
    }

    #[tokio::test]
    async fn it_returns_all() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(4, &db, &key_manager);
        let headers = db.fetch_headers(..).unwrap();
        assert_eq!(headers.len(), 5);
        for (i, item) in headers.iter().enumerate().take(4 + 1) {
            assert_eq!(item.height, i as u64);
        }
    }

    #[tokio::test]
    async fn it_returns_nothing_if_asking_for_blocks_out_of_range() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(1, &db, &key_manager);
        let headers = db.fetch_headers(2..).unwrap();
        assert!(headers.is_empty());
    }

    #[tokio::test]
    async fn it_returns_blocks_between_bounds_exclusive() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let headers = db.fetch_headers(3..5).unwrap();
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0].height, 3);
        assert_eq!(headers[1].height, 4);
    }

    #[tokio::test]
    async fn it_returns_blocks_between_bounds_inclusive() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let headers = db.fetch_headers(3..=5).unwrap();
        assert_eq!(headers.len(), 3);
        assert_eq!(headers[0].height, 3);
        assert_eq!(headers[1].height, 4);
        assert_eq!(headers[2].height, 5);
    }
    #[tokio::test]
    async fn it_returns_blocks_to_the_tip() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let headers = db.fetch_headers(3..).unwrap();
        assert_eq!(headers.len(), 3);
        assert_eq!(headers[0].height, 3);
        assert_eq!(headers[1].height, 4);
        assert_eq!(headers[2].height, 5);
    }

    #[tokio::test]
    async fn it_returns_blocks_from_genesis() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let headers = db.fetch_headers(..=3).unwrap();
        assert_eq!(headers.len(), 4);
        assert_eq!(headers[0].height, 0);
        assert_eq!(headers[1].height, 1);
        assert_eq!(headers[2].height, 2);
        assert_eq!(headers[3].height, 3);
    }
}

mod find_headers_after_hash {
    use tari_common_types::types::FixedHash;

    use super::*;

    #[test]
    fn it_returns_none_given_empty_vec() {
        let db = setup();
        let hashes = vec![];
        assert!(db.find_headers_after_hash(hashes, 1).unwrap().is_none());
    }

    #[tokio::test]
    async fn it_returns_from_genesis() {
        let db = setup();
        let genesis_hash = db.fetch_block(0, true).unwrap().block().hash();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(1, &db, &key_manager);
        let hashes = vec![genesis_hash];
        let (index, headers) = db.find_headers_after_hash(hashes, 1).unwrap().unwrap();
        assert_eq!(index, 0);
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].prev_hash, genesis_hash);
    }
    #[tokio::test]
    async fn it_returns_the_first_headers_found() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let hashes = (1..=3)
            .rev()
            .map(|i| db.fetch_block(i, true).unwrap().block().hash())
            .collect::<Vec<_>>();
        let (index, headers) = db.find_headers_after_hash(hashes, 10).unwrap().unwrap();
        assert_eq!(index, 0);
        assert_eq!(headers.len(), 2);
        assert_eq!(&headers[0], db.fetch_block(4, true).unwrap().header());
    }

    #[tokio::test]
    async fn fnit_ignores_unknown_hashes() {
        let db = setup();

        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let hashes = (2..=4)
            .map(|i| db.fetch_block(i, true).unwrap().block().hash())
            .chain(vec![FixedHash::zero(), FixedHash::zero()])
            .rev();
        let (index, headers) = db.find_headers_after_hash(hashes, 1).unwrap().unwrap();
        assert_eq!(index, 2);
        assert_eq!(headers.len(), 1);
        assert_eq!(&headers[0], db.fetch_block(5, true).unwrap().header());
    }
}

mod fetch_block_hashes_from_header_tip {

    use super::*;

    #[test]
    fn it_returns_genesis() {
        let db = setup();
        let genesis = db.fetch_tip_header().unwrap();
        let hashes = db.fetch_block_hashes_from_header_tip(10, 0).unwrap();
        assert_eq!(hashes.len(), 1);
        assert_eq!(&hashes[0], genesis.hash());
    }
    #[tokio::test]
    async fn it_returns_empty_set_for_big_offset() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        add_many_chained_blocks(5, &db, &key_manager);
        let hashes = db.fetch_block_hashes_from_header_tip(3, 6).unwrap();
        assert!(hashes.is_empty());
    }

    #[tokio::test]
    async fn it_returns_n_hashes_from_tip() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, _) = add_many_chained_blocks(5, &db, &key_manager);
        let hashes = db.fetch_block_hashes_from_header_tip(3, 1).unwrap();
        assert_eq!(hashes.len(), 3);
        assert_eq!(hashes[0], blocks[3].hash());
        assert_eq!(hashes[1], blocks[2].hash());
        assert_eq!(hashes[2], blocks[1].hash());
    }

    #[tokio::test]
    async fn it_returns_hashes_without_overlapping() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, _) = add_many_chained_blocks(3, &db, &key_manager);
        let hashes = db.fetch_block_hashes_from_header_tip(2, 0).unwrap();
        assert_eq!(hashes[0], blocks[2].hash());
        assert_eq!(hashes[1], blocks[1].hash());
        let hashes = db.fetch_block_hashes_from_header_tip(1, 2).unwrap();
        assert_eq!(hashes[0], blocks[0].hash());
    }

    #[tokio::test]
    async fn it_returns_all_hashes_from_tip() {
        let db = setup();
        let genesis = db.fetch_tip_header().unwrap();
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, _) = add_many_chained_blocks(5, &db, &key_manager);
        let hashes = db.fetch_block_hashes_from_header_tip(10, 0).unwrap();
        assert_eq!(hashes.len(), 6);
        assert_eq!(hashes[0], blocks[4].hash());
        assert_eq!(&hashes[5], genesis.hash());
    }
}

mod get_stats {
    use super::*;

    #[test]
    fn it_works_when_db_is_empty() {
        let db = setup();
        let stats = db.get_stats().unwrap();
        assert_eq!(stats.root().depth, 1);
    }
}

mod fetch_total_size_stats {

    use super::*;

    #[tokio::test]
    async fn it_measures_the_number_of_entries() {
        let db = setup();
        let genesis_output_count = db.fetch_header(0).unwrap().unwrap().output_smt_size;
        let key_manager = KeyManager::new_random().unwrap();
        let _block_and_outputs = add_many_chained_blocks(2, &db, &key_manager);
        let stats = db.fetch_total_size_stats().unwrap();
        assert_eq!(
            stats.sizes().iter().find(|s| s.name == "utxos").unwrap().num_entries,
            genesis_output_count + 2
        );
    }
}

mod prepare_new_block {
    use super::*;

    #[test]
    fn it_errors_for_genesis_block() {
        let db = setup();
        let genesis = db.fetch_block(0, true).unwrap();
        let template =
            NewBlockTemplate::from_block(genesis.block().clone(), Difficulty::min(), 5000 * T, true).unwrap();
        let err = db.prepare_new_block(template).unwrap_err();
        assert!(matches!(err, ChainStorageError::InvalidArguments { .. }));
    }

    #[test]
    fn it_errors_for_non_tip_template() {
        let db = setup();
        let genesis = db.fetch_block(0, true).unwrap();
        let next_block = BlockHeader::from_previous(genesis.header());
        let mut template =
            NewBlockTemplate::from_block(next_block.into_builder().build(), Difficulty::min(), 5000 * T, true).unwrap();
        // This would cause a panic if the sanity checks were not there
        template.header.height = 100;
        let err = db.prepare_new_block(template.clone()).unwrap_err();
        assert!(matches!(err, ChainStorageError::InvalidArguments { .. }));
        template.header.height = 1;
        template.header.prev_hash[0] += 1;
        let err = db.prepare_new_block(template).unwrap_err();
        assert!(matches!(err, ChainStorageError::InvalidArguments { .. }));
    }
    #[test]
    fn it_prepares_the_first_block() {
        let db = setup();
        let genesis = db.fetch_block(0, true).unwrap();
        let next_block = BlockHeader::from_previous(genesis.header());
        let template =
            NewBlockTemplate::from_block(next_block.into_builder().build(), Difficulty::min(), 5000 * T, true).unwrap();
        let block = db.prepare_new_block(template).unwrap();
        assert_eq!(block.header.height, 1);
    }
}

mod fetch_header_containing_kernel_mmr {

    use super::*;
    #[tokio::test]
    async fn it_returns_corresponding_header() {
        let db = setup();
        let genesis = db.fetch_block(0, true).unwrap();
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, outputs) = add_many_chained_blocks(1, &db, &key_manager);
        let num_genesis_kernels = genesis.block().body.kernels().len() as u64;

        let (txns, _) = schema_to_transaction(
            &[txn_schema!(from: vec![outputs[0].clone()], to: vec![50 * T])],
            &key_manager,
        );

        let (script_key_id, wallet_payment_address) = default_coinbase_entities(&key_manager);
        let (block, _) = create_next_block(
            &db,
            &blocks[0],
            txns,
            &key_manager,
            &script_key_id,
            &wallet_payment_address,
        );
        db.add_block(block).unwrap();
        let _block_and_outputs = add_many_chained_blocks(3, &db, &key_manager);

        let header = db.fetch_header_containing_kernel_mmr(num_genesis_kernels).unwrap();
        assert_eq!(header.height(), 1);

        for i in 1..=2 {
            let header = db.fetch_header_containing_kernel_mmr(num_genesis_kernels + i).unwrap();
            assert_eq!(header.height(), 2);
        }
        for i in 3..=5 {
            let header = db.fetch_header_containing_kernel_mmr(num_genesis_kernels + i).unwrap();
            assert_eq!(header.height(), i);
        }

        let err = db
            .fetch_header_containing_kernel_mmr(num_genesis_kernels + 6)
            .unwrap_err();
        matches!(err, ChainStorageError::ValueNotFound { .. });
    }
}

mod clear_all_pending_headers {
    use tari_node_components::blocks::ChainHeader;

    use super::*;
    use crate::blocks::BlockHeaderAccumulatedDataBuilder;

    #[tokio::test]
    async fn it_clears_no_headers() {
        let db = setup();
        assert_eq!(db.clear_all_pending_headers().unwrap(), 0);
        let key_manager = KeyManager::new_random().unwrap();
        let _block_and_outputs = add_many_chained_blocks(2, &db, &key_manager);
        db.clear_all_pending_headers().unwrap();
        let last_header = db.fetch_last_header().unwrap();
        assert_eq!(last_header.height, 2);
    }

    #[tokio::test]
    async fn it_clears_headers_after_tip() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        let _blocks_and_outputs = add_many_chained_blocks(2, &db, &key_manager);
        let prev_block = db.fetch_block(2, true).unwrap();
        let mut prev_accum = prev_block.accumulated_data().clone();
        let mut prev_header = prev_block.try_into_chain_block().unwrap().to_chain_header();
        let headers = (0..5)
            .map(|_| {
                let mut header = BlockHeader::from_previous(prev_header.header());
                header.kernel_mmr_size = header.kernel_mmr_size.saturating_add(1);
                header.output_smt_size = header.output_smt_size.saturating_add(1);
                let accum = BlockHeaderAccumulatedDataBuilder::from_previous(&prev_accum)
                    .with_hash(header.hash())
                    .with_achieved_target_difficulty(
                        AchievedTargetDifficulty::try_construct(
                            PowAlgorithm::Sha3x,
                            Difficulty::min(),
                            Difficulty::min(),
                            Difficulty::min(),
                        )
                        .unwrap(),
                    )
                    .with_total_kernel_offset(Default::default())
                    .build(db.consensus_constants().unwrap())
                    .unwrap();

                let header = ChainHeader::try_construct(header, accum.clone()).unwrap();

                prev_header = header.clone();
                prev_accum = accum;
                header
            })
            .collect();
        db.insert_valid_headers(headers).unwrap();
        let last_header = db.fetch_last_header().unwrap();
        assert_eq!(last_header.height, 7);
        let num_deleted = db.clear_all_pending_headers().unwrap();
        assert_eq!(num_deleted, 5);
        let last_header = db.fetch_last_header().unwrap();
        assert_eq!(last_header.height, 2);
    }
}

mod validator_node_merkle_root {
    use std::convert::TryFrom;

    use tari_common::configuration::Network;
    use tari_common_types::{
        epoch::VnEpoch,
        types::{CompressedPublicKey, PrivateKey},
    };
    use tari_test_utils::paths::create_temporary_data_path;
    use tari_transaction_components::{
        consensus::ConsensusConstantsBuilder,
        transaction_components::{OutputFeatures, ValidatorNodeSignature},
    };
    use tari_utilities::ByteArray;

    use super::*;
    use crate::{
        blocks::genesis_block::VALIDATOR_MR_EMPTY_PLACEHOLDER_HASH,
        chain_storage::calculate_validator_node_mr,
        consensus::{BaseNodeConsensusManager, chain_strength_comparer::ChainStrengthComparerBuilder},
        test_helpers::blockchain::create_custom_blockchain_at_path,
    };
    #[tokio::test]
    async fn it_has_the_correct_genesis_merkle_root() {
        let key_manager = KeyManager::new_random().unwrap();
        let db = setup();
        let (blocks, _outputs) = add_many_chained_blocks(1, &db, &key_manager);
        assert_eq!(blocks[0].header.validator_node_mr, VALIDATOR_MR_EMPTY_PLACEHOLDER_HASH);
    }

    #[tokio::test]
    async fn it_has_the_correct_merkle_root_for_current_vn_set() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, outputs) = add_many_chained_blocks(1, &db, &key_manager);

        let (sk, public_key) = CompressedPublicKey::random_keypair(&mut rand::rng());
        let signature = ValidatorNodeSignature::sign_for_registration(
            &sk,
            Network::LocalNet.as_byte(),
            None,
            &public_key,
            VnEpoch(0),
            VnEpoch::zero(),
        );
        let features = OutputFeatures::for_validator_node_registration(
            signature,
            public_key.clone(),
            None,
            Network::LocalNet.as_byte(),
            VnEpoch(0),
            VnEpoch::zero(),
        );
        let (tx, _outputs) = schema_to_transaction(
            &[txn_schema!(
                from: vec![outputs[0].clone()],
                to: vec![50 * T],
                features: features
            )],
            &key_manager,
        );
        let (script_key_id, wallet_payment_address) = default_coinbase_entities(&key_manager);
        let (block, _) = create_next_block(
            &db,
            &blocks[0],
            tx,
            &key_manager,
            &script_key_id,
            &wallet_payment_address,
        );
        db.add_block(block).unwrap().result.assert_added();

        let consts = db.consensus_constants().unwrap();
        let (_, _) = add_many_chained_blocks(usize::try_from(consts.epoch_length()).unwrap(), &db, &key_manager);

        let vn = db.get_validator_node(None, public_key.clone()).unwrap().unwrap();
        let merkle_root = calculate_validator_node_mr(&[vn]).unwrap();

        let tip = db.fetch_tip_header().unwrap();
        assert_eq!(tip.header().validator_node_mr, merkle_root);
    }

    #[tokio::test]
    async fn it_has_the_correct_merkle_root_for_current_vn_set_with_sidechain() {
        let db = setup();
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, outputs) = add_many_chained_blocks(1, &db, &key_manager);

        let (sk, public_key) = CompressedPublicKey::random_keypair(&mut rand::rng());
        let (sidechain_private, sidechain_public) = CompressedPublicKey::random_keypair(&mut rand::rng());
        let signature = ValidatorNodeSignature::sign_for_registration(
            &sk,
            Network::LocalNet.as_byte(),
            Some(&sidechain_public),
            &public_key,
            VnEpoch(0),
            VnEpoch::zero(),
        );
        let features = OutputFeatures::for_validator_node_registration(
            signature,
            public_key.clone(),
            Some(&sidechain_private),
            Network::LocalNet.as_byte(),
            VnEpoch(0),
            VnEpoch::zero(),
        );
        let (tx, _outputs) = schema_to_transaction(
            &[txn_schema!(
                from: vec![outputs[0].clone()],
                to: vec![50 * T],
                features: features
            )],
            &key_manager,
        );
        let (script_key_id, wallet_payment_address) = default_coinbase_entities(&key_manager);
        let (block, _) = create_next_block(
            &db,
            &blocks[0],
            tx,
            &key_manager,
            &script_key_id,
            &wallet_payment_address,
        );
        db.add_block(block).unwrap().result.assert_added();

        let consts = db.consensus_constants().unwrap();
        let (_, _) = add_many_chained_blocks(usize::try_from(consts.epoch_length()).unwrap(), &db, &key_manager);

        let vn = db
            .get_validator_node(Some(sidechain_public.clone()), public_key.clone())
            .unwrap()
            .unwrap();
        let merkle_root = calculate_validator_node_mr(&[vn]).unwrap();

        let tip = db.fetch_tip_header().unwrap();
        assert_eq!(tip.header().validator_node_mr, merkle_root);
        assert_ne!(tip.header().validator_node_mr, VALIDATOR_MR_EMPTY_PLACEHOLDER_HASH);
    }

    /// Mines a block registering a new validator node on `sidechain` (private, public), spending `from`, and returns
    /// the validator node's public key
    fn mine_registration(
        db: &BlockchainDatabase<TempDatabase>,
        key_manager: &KeyManager,
        from: WalletOutput,
        sidechain: Option<&(PrivateKey, CompressedPublicKey)>,
    ) -> CompressedPublicKey {
        let (sk, public_key) = CompressedPublicKey::random_keypair(&mut rand::rng());
        let signature = ValidatorNodeSignature::sign_for_registration(
            &sk,
            Network::LocalNet.as_byte(),
            sidechain.map(|(_, pk)| pk),
            &public_key,
            VnEpoch(0),
            VnEpoch::zero(),
        );
        let features = OutputFeatures::for_validator_node_registration(
            signature,
            public_key.clone(),
            sidechain.map(|(sk, _)| sk),
            Network::LocalNet.as_byte(),
            VnEpoch(0),
            VnEpoch::zero(),
        );
        let (tx, _outputs) = schema_to_transaction(
            &[txn_schema!(from: vec![from], to: vec![T], features: features)],
            key_manager,
        );
        let tip = db.fetch_last_header().unwrap();
        let prev_block = db.fetch_block(tip.height, true).unwrap().into_block();
        let (script_key_id, wallet_payment_address) = default_coinbase_entities(key_manager);
        let (block, _) = create_next_block(
            db,
            &prev_block,
            tx,
            key_manager,
            &script_key_id,
            &wallet_payment_address,
        );
        db.add_block(block).unwrap().result.assert_added();
        public_key
    }

    #[tokio::test]
    async fn it_queues_a_default_sidechain_registration_past_a_later_sidechains_full_epoch() {
        let constants = ConsensusConstantsBuilder::new(Network::LocalNet)
            .with_vn_registration_max_vns_initial_epoch(1)
            .with_vn_registration_max_vns_per_epoch(1)
            .build();
        let rules = BaseNodeConsensusManager::builder(Network::LocalNet)
            .add_consensus_constants(constants)
            .on_ties(ChainStrengthComparerBuilder::new().by_height().build())
            .build()
            .unwrap();
        // The LMDB backend must run under these rules too: it assigns the activation epochs
        let db = create_custom_blockchain_at_path(create_temporary_data_path(), rules, true);
        let key_manager = KeyManager::new_random().unwrap();
        let (_, mut outputs) = add_many_chained_blocks(3, &db, &key_manager);

        // A fixed sidechain key that sorts after the default (all zero) sidechain
        let sidechain_sk = PrivateKey::from(1u64);
        let sidechain = (
            sidechain_sk.clone(),
            CompressedPublicKey::from_secret_key(&sidechain_sk),
        );
        assert_ne!(sidechain.1.as_bytes()[0], 0);

        // All registered in epoch 0. The sidechain's and the default sidechain's first validator nodes are initial
        // validators and activate in epoch 1. The second default sidechain validator node finds epoch 1 full, and the
        // seek for epoch 2 lands on the sidechain's (full) epoch 1, which must not count.
        let on_sidechain = mine_registration(&db, &key_manager, outputs.pop().unwrap(), Some(&sidechain));
        let first = mine_registration(&db, &key_manager, outputs.pop().unwrap(), None);
        let second = mine_registration(&db, &key_manager, outputs.pop().unwrap(), None);

        let on_sidechain = db
            .get_validator_node(Some(sidechain.1.clone()), on_sidechain)
            .unwrap()
            .unwrap();
        let first = db.get_validator_node(None, first).unwrap().unwrap();
        let second = db.get_validator_node(None, second).unwrap().unwrap();
        assert_eq!(on_sidechain.activation_epoch, VnEpoch(1));
        assert_eq!(first.activation_epoch, VnEpoch(1));
        assert_eq!(second.activation_epoch, VnEpoch(2));

        let epoch_length = db.consensus_constants().unwrap().epoch_length();
        let tip_height = db.fetch_last_header().unwrap().height;
        let (_, _) = add_many_chained_blocks(
            usize::try_from(2 * epoch_length - tip_height).unwrap(),
            &db,
            &key_manager,
        );

        let epoch_1 = db.fetch_header(epoch_length).unwrap().unwrap();
        assert_eq!(
            epoch_1.validator_node_mr,
            calculate_validator_node_mr(&[on_sidechain.clone(), first.clone()]).unwrap()
        );
        let epoch_2 = db.fetch_header(2 * epoch_length).unwrap().unwrap();
        assert_eq!(
            epoch_2.validator_node_mr,
            calculate_validator_node_mr(&[on_sidechain, first, second]).unwrap()
        );
    }
}

/// Chain-state checks on validator node exits (and re-registration around them). Everything that would make the
/// commit-time exit (`ValidatorNodeStore::exit` / `get_next_exit_epoch`) fail must be rejected by
/// `check_validator_node_exit` / `check_validator_node_registration` instead. The test database uses mock validators,
/// so mined blocks go straight to commit.
mod validator_node_exit {
    // Overflow in test code panics, which is the desired failure mode for a test.
    #![allow(clippy::arithmetic_side_effects)]
    use std::convert::TryFrom;

    use tari_common::configuration::Network;
    use tari_common_types::{
        epoch::VnEpoch,
        types::{CompressedCommitment, CompressedPublicKey, PrivateKey},
    };
    use tari_script::ExecutionStack;
    use tari_transaction_components::{
        aggregated_body::AggregateBody,
        consensus::ConsensusConstantsBuilder,
        tari_amount::MicroMinotari,
        transaction_components::{
            OutputFeatures,
            SpentOutput,
            TransactionInput,
            TransactionOutput,
            ValidatorNodeRegistration,
            ValidatorNodeSignature,
        },
    };

    use super::*;
    use crate::{
        chain_storage::{BlockchainBackend, ValidatorNodeRegistrationInfo},
        validation::{
            ValidationError,
            aggregate_body::AggregateBodyChainLinkedValidator,
            helpers::{check_validator_node_exit, check_validator_node_registration},
        },
    };

    const NETWORK: Network = Network::LocalNet;
    const MAX_EPOCH: VnEpoch = VnEpoch(1000);

    struct Chain {
        db: BlockchainDatabase<TempDatabase>,
        key_manager: KeyManager,
        sk: PrivateKey,
        public_key: CompressedPublicKey,
        spendable: Vec<WalletOutput>,
    }

    impl Chain {
        fn new() -> Self {
            let db = setup();
            let key_manager = KeyManager::new_random().unwrap();
            let (_, spendable) = add_many_chained_blocks(1, &db, &key_manager);
            let (sk, public_key) = CompressedPublicKey::random_keypair(&mut rand::rng());
            Self {
                db,
                key_manager,
                sk,
                public_key,
                spendable,
            }
        }

        /// The epoch the next block will be validated in
        fn current_epoch(&self) -> VnEpoch {
            let height = self.db.fetch_last_header().unwrap().height + 1;
            self.db.consensus_constants().unwrap().block_height_to_epoch(height)
        }

        fn mine_epochs(&mut self, epochs: u64) {
            let length = self.db.consensus_constants().unwrap().epoch_length();
            let (_, outputs) =
                add_many_chained_blocks(usize::try_from(length * epochs).unwrap(), &self.db, &self.key_manager);
            self.spendable.extend(outputs);
        }

        /// Mines a block with one transaction carrying an output with `features`, and returns that output
        fn mine(&mut self, features: OutputFeatures) -> TransactionOutput {
            self.mine_spendable(features).0
        }

        /// As [`Self::mine`], also returning the wallet output so that it can be spent
        fn mine_spendable(&mut self, features: OutputFeatures) -> (TransactionOutput, WalletOutput) {
            let from = self.spendable.pop().unwrap();
            let (tx, outputs) = schema_to_transaction(
                &[txn_schema!(from: vec![from], to: vec![T], features: features)],
                &self.key_manager,
            );
            let output = tx[0]
                .body
                .outputs()
                .iter()
                .find(|o| o.features.sidechain_feature.is_some())
                .unwrap()
                .clone();
            let wallet_output = outputs
                .into_iter()
                .find(|o| o.features().sidechain_feature.is_some())
                .unwrap();
            self.mine_txs(tx);
            (output, wallet_output)
        }

        /// Mines a block spending `output` (worth `T`) into a plain output, leaving room for the fee
        fn spend(&mut self, output: WalletOutput) {
            let (tx, _outputs) = schema_to_transaction(
                &[txn_schema!(from: vec![output], to: vec![MicroMinotari(500_000)])],
                &self.key_manager,
            );
            self.mine_txs(tx);
        }

        fn mine_txs(&mut self, tx: Vec<Arc<Transaction>>) {
            let last_header = self.db.fetch_last_header().unwrap();
            let prev_block = self.db.fetch_block(last_header.height, true).unwrap().into_block();
            let (script_key_id, wallet_payment_address) = default_coinbase_entities(&self.key_manager);
            let (block, coinbase) = create_next_block(
                &self.db,
                &prev_block,
                tx,
                &self.key_manager,
                &script_key_id,
                &wallet_payment_address,
            );
            self.db.add_block(block).unwrap().result.assert_added();
            self.spendable.push(coinbase);
        }

        fn tip_height(&self) -> u64 {
            self.db.fetch_last_header().unwrap().height
        }

        /// The epoch of the tip block
        fn tip_epoch(&self) -> VnEpoch {
            self.db
                .consensus_constants()
                .unwrap()
                .block_height_to_epoch(self.tip_height())
        }

        /// The first block height of `epoch`
        fn epoch_height(&self, epoch: VnEpoch) -> u64 {
            epoch.as_u64() * self.db.consensus_constants().unwrap().epoch_length()
        }

        /// Mines a block containing `output` as is, e.g. to mine an identical output again (the test chain does not
        /// validate blocks)
        fn mine_output(&mut self, output: TransactionOutput) {
            let tx = Transaction::new(vec![], vec![output], vec![], Default::default(), Default::default());
            self.mine_txs(vec![Arc::new(tx)]);
        }

        /// Mines until the next block starts an epoch, and returns that block (not added) with its roots applied
        fn next_epoch_boundary_block(&mut self) -> Arc<Block> {
            let length = self.db.consensus_constants().unwrap().epoch_length();
            let remaining = (length - (self.tip_height() + 1) % length) % length;
            let (_, outputs) =
                add_many_chained_blocks(usize::try_from(remaining).unwrap(), &self.db, &self.key_manager);
            self.spendable.extend(outputs);
            let last_header = self.db.fetch_last_header().unwrap();
            let prev_block = self.db.fetch_block(last_header.height, true).unwrap().into_block();
            let (script_key_id, wallet_payment_address) = default_coinbase_entities(&self.key_manager);
            let (block, _) = create_next_block(
                &self.db,
                &prev_block,
                vec![],
                &self.key_manager,
                &script_key_id,
                &wallet_payment_address,
            );
            assert_eq!(block.header.height % length, 0);
            block
        }

        /// The registered entry's commitment, if the validator node is in the registered set
        fn registered_commitment(&self) -> Option<CompressedCommitment> {
            self.db
                .db_read_access()
                .unwrap()
                .fetch_validator_node_entry(None, &self.public_key)
                .unwrap()
                .map(|entry| entry.commitment)
        }

        fn registration_features(&self) -> OutputFeatures {
            let signature = ValidatorNodeSignature::sign_for_registration(
                &self.sk,
                NETWORK.as_byte(),
                None,
                &self.public_key,
                VnEpoch(0),
                MAX_EPOCH,
            );
            OutputFeatures::for_validator_node_registration(
                signature,
                self.public_key.clone(),
                None,
                NETWORK.as_byte(),
                VnEpoch(0),
                MAX_EPOCH,
            )
        }

        fn exit_features(&self, activation_epoch: VnEpoch) -> OutputFeatures {
            let signature =
                ValidatorNodeSignature::sign_for_exit(&self.sk, NETWORK.as_byte(), None, activation_epoch, MAX_EPOCH);
            OutputFeatures::for_validator_node_exit(signature, None, NETWORK.as_byte(), activation_epoch, MAX_EPOCH)
        }

        fn exit_output(&self, activation_epoch: VnEpoch) -> TransactionOutput {
            TransactionOutput {
                features: self.exit_features(activation_epoch),
                ..Default::default()
            }
        }

        fn registration_output(&self) -> TransactionOutput {
            TransactionOutput {
                features: self.registration_features(),
                ..Default::default()
            }
        }

        /// The registered activation epoch, if the validator node is in the registered set
        fn activation_epoch(&self) -> Option<VnEpoch> {
            self.db
                .db_read_access()
                .unwrap()
                .fetch_validator_node_entry(None, &self.public_key)
                .unwrap()
                .map(|entry| entry.activation_epoch)
        }

        fn check_exit(&self, output: &TransactionOutput) -> Result<(), ValidationError> {
            let constants = self.db.consensus_constants().unwrap().clone();
            check_validator_node_exit(
                &*self.db.db_read_access().unwrap(),
                &constants,
                output,
                self.current_epoch(),
            )
        }

        /// Runs the mempool's chain-linked validation of a body spending `output`
        fn check_spend(&self, output: &TransactionOutput) -> Result<(), ValidationError> {
            let input = TransactionInput::new_current_version(
                SpentOutput::create_from_output(output.clone()),
                ExecutionStack::default(),
                Default::default(),
            );
            let body = AggregateBody::new_unsorted(vec![input], vec![], vec![]);
            let tip = self.db.fetch_tip_header().unwrap();
            AggregateBodyChainLinkedValidator::new(self.db.rules().clone()).validate_transaction_body(
                &body,
                tip.header(),
                &*self.db.db_read_access().unwrap(),
            )
        }

        fn check_registration(&self, output: &TransactionOutput) -> Result<(), ValidationError> {
            check_validator_node_registration(&*self.db.db_read_access().unwrap(), output, self.current_epoch())
        }

        /// Registers the validator node and mines until it is active. Returns the registration output and the
        /// activation epoch.
        fn register_and_activate(&mut self) -> (TransactionOutput, VnEpoch) {
            let registration = self.mine(self.registration_features());
            self.mine_epochs(2);
            let activation_epoch = self.activation_epoch().unwrap();
            assert!(activation_epoch <= self.current_epoch());
            (registration, activation_epoch)
        }
    }

    #[test]
    fn it_rejects_a_registration_before_its_min_epoch_and_accepts_it_once_reached() {
        let mut chain = Chain::new();
        let min_epoch = chain.current_epoch().saturating_add(VnEpoch(1));
        let signature = ValidatorNodeSignature::sign_for_registration(
            &chain.sk,
            NETWORK.as_byte(),
            None,
            &chain.public_key,
            min_epoch,
            MAX_EPOCH,
        );
        let registration = TransactionOutput {
            features: OutputFeatures::for_validator_node_registration(
                signature,
                chain.public_key.clone(),
                None,
                NETWORK.as_byte(),
                min_epoch,
                MAX_EPOCH,
            ),
            ..Default::default()
        };

        let err = chain.check_registration(&registration).unwrap_err();
        assert!(
            matches!(err, ValidationError::ValidatorNodeRegistrationMinEpoch { min_epoch: e, .. } if e == min_epoch),
            "{err}"
        );
        chain.mine_epochs(1);
        assert_eq!(chain.current_epoch(), min_epoch);
        chain.check_registration(&registration).unwrap();
    }

    #[test]
    fn it_accepts_an_exit_for_an_active_validator_node() {
        let mut chain = Chain::new();
        let (_, activation_epoch) = chain.register_and_activate();
        chain.check_exit(&chain.exit_output(activation_epoch)).unwrap();
    }

    #[test]
    fn it_rejects_an_exit_for_a_validator_node_that_has_not_activated_yet() {
        let mut chain = Chain::new();
        chain.mine(chain.registration_features());
        // A validator node activates in the epoch after it registers at the earliest
        let activation_epoch = chain.activation_epoch().unwrap();
        assert!(activation_epoch > chain.current_epoch());
        let err = chain.check_exit(&chain.exit_output(activation_epoch)).unwrap_err();
        // The validator node is in the registered set; it is the activation check that rejects the exit
        assert!(
            matches!(&err, ValidationError::ValidatorNodeNotRegistered { details, .. } if details.contains("only activates")),
            "{err}"
        );
    }

    #[test]
    fn it_rejects_an_exit_with_the_wrong_activation_epoch() {
        let mut chain = Chain::new();
        let (_, activation_epoch) = chain.register_and_activate();
        let wrong_epoch = activation_epoch.saturating_add(VnEpoch(1));
        let err = chain.check_exit(&chain.exit_output(wrong_epoch)).unwrap_err();
        assert!(
            matches!(err, ValidationError::ValidatorNodeExitActivationEpochMismatch { .. }),
            "{err}"
        );
    }

    #[test]
    fn it_rejects_an_exit_for_a_validator_node_already_in_the_exit_queue() {
        let mut chain = Chain::new();
        let (_, activation_epoch) = chain.register_and_activate();
        chain.mine(chain.exit_features(activation_epoch));

        // The validator is queued to exit in a future epoch, so it still counts as active (this keeps the
        // registration UTXO locked) ...
        assert!(
            chain
                .db
                .db_read_access()
                .unwrap()
                .validator_node_is_active(None, chain.current_epoch(), &chain.public_key)
                .unwrap()
        );
        // ... but a second exit would fail at commit time (it is no longer in the registered set), so it must be
        // rejected at validation.
        let err = chain.check_exit(&chain.exit_output(activation_epoch)).unwrap_err();
        assert!(
            matches!(err, ValidationError::ValidatorNodeNotRegistered { .. }),
            "{err}"
        );
    }

    #[test]
    fn it_rejects_an_exit_when_exits_are_not_permitted() {
        let mut chain = Chain::new();
        let (_, activation_epoch) = chain.register_and_activate();
        // Public networks allow zero exits per epoch. With zero, `get_next_exit_epoch` errors at commit time.
        let constants = ConsensusConstantsBuilder::new(Network::MainNet).build();
        assert_eq!(constants.vn_registration_max_exits_per_epoch(), 0);
        let err = check_validator_node_exit(
            &*chain.db.db_read_access().unwrap(),
            &constants,
            &chain.exit_output(activation_epoch),
            chain.current_epoch(),
        )
        .unwrap_err();
        assert!(matches!(err, ValidationError::ValidatorNodeExitNotPermitted), "{err}");
    }

    #[test]
    fn it_rejects_a_registration_while_an_exit_is_pending() {
        // register -> exit -> register: while the exit is queued for a future epoch, a re-registration would let a
        // second exit collide with the queued entry at commit time.
        let mut chain = Chain::new();
        let (_, activation_epoch) = chain.register_and_activate();
        chain.mine(chain.exit_features(activation_epoch));
        assert_eq!(chain.activation_epoch(), None);

        let err = chain.check_registration(&chain.registration_output()).unwrap_err();
        assert!(
            matches!(err, ValidationError::ValidatorNodeAlreadyRegistered { .. }),
            "{err}"
        );
    }

    #[test]
    fn it_allows_register_exit_register_exit_once_the_exit_has_taken_effect() {
        let mut chain = Chain::new();
        let (_, activation_epoch) = chain.register_and_activate();
        chain.mine(chain.exit_features(activation_epoch));
        chain.mine_epochs(2);

        // The exit has taken effect: the validator node may register again ...
        chain.check_registration(&chain.registration_output()).unwrap();
        chain.mine(chain.registration_features());
        chain.mine_epochs(2);
        let second_activation_epoch = chain.activation_epoch().unwrap();
        assert!(second_activation_epoch > activation_epoch);

        // ... and exit again: an exit bound to the first instance is rejected, one bound to the second is accepted
        // and commits.
        let err = chain.check_exit(&chain.exit_output(activation_epoch)).unwrap_err();
        assert!(
            matches!(err, ValidationError::ValidatorNodeExitActivationEpochMismatch { .. }),
            "{err}"
        );
        chain.check_exit(&chain.exit_output(second_activation_epoch)).unwrap();
        chain.mine(chain.exit_features(second_activation_epoch));
        assert_eq!(chain.activation_epoch(), None);
    }

    #[test]
    fn the_mempool_evaluates_validator_node_epochs_at_the_next_block_height() {
        // The tip is the last block of an epoch, so the next block (the earliest a mempool transaction can be mined
        // in) starts the following epoch. A registration whose max_epoch is the tip's epoch would be valid at the tip
        // but can never be mined, so the mempool must reject it.
        let chain = Chain::new();
        let epoch_length = chain.db.consensus_constants().unwrap().epoch_length();
        let tip_height = chain.db.fetch_last_header().unwrap().height;
        add_many_chained_blocks(
            usize::try_from(epoch_length - 1 - tip_height).unwrap(),
            &chain.db,
            &chain.key_manager,
        );
        let tip = chain.db.fetch_tip_header().unwrap();
        let tip_epoch = chain
            .db
            .consensus_constants()
            .unwrap()
            .block_height_to_epoch(tip.height());
        assert_eq!(chain.current_epoch(), tip_epoch.saturating_add(VnEpoch(1)));

        let registration = |max_epoch: VnEpoch| {
            let signature = ValidatorNodeSignature::sign_for_registration(
                &chain.sk,
                NETWORK.as_byte(),
                None,
                &chain.public_key,
                VnEpoch(0),
                max_epoch,
            );
            let output = TransactionOutput {
                features: OutputFeatures::for_validator_node_registration(
                    signature,
                    chain.public_key.clone(),
                    None,
                    NETWORK.as_byte(),
                    VnEpoch(0),
                    max_epoch,
                ),
                ..Default::default()
            };
            AggregateBody::new_unsorted(vec![], vec![output], vec![])
        };
        let validator = AggregateBodyChainLinkedValidator::new(chain.db.rules().clone());
        let db = chain.db.db_read_access().unwrap();

        let err = validator
            .validate_transaction_body(&registration(tip_epoch), tip.header(), &*db)
            .unwrap_err();
        assert!(
            matches!(err, ValidationError::ValidatorNodeRegistrationMaxEpoch { .. }),
            "{err}"
        );
        validator
            .validate_transaction_body(&registration(tip_epoch.saturating_add(VnEpoch(1))), tip.header(), &*db)
            .unwrap();
    }

    #[test]
    fn rewinding_an_exit_and_the_registration_restores_and_then_removes_the_entry() {
        let mut chain = Chain::new();
        let height_before = chain.tip_height();
        let (registration, activation_epoch) = chain.register_and_activate();
        let height_activated = chain.tip_height();
        chain.mine(chain.exit_features(activation_epoch));
        assert_eq!(chain.registered_commitment(), None);

        chain.db.rewind_to_height(height_activated).unwrap();
        assert_eq!(chain.registered_commitment(), Some(registration.commitment.clone()));
        chain.db.rewind_to_height(height_before).unwrap();
        assert_eq!(chain.registered_commitment(), None);
    }

    fn assert_spend_disallowed(result: Result<(), ValidationError>) {
        let err = result.unwrap_err();
        assert!(matches!(err, ValidationError::OutputSpendRuleDisallow { .. }), "{err}");
    }

    #[test]
    fn an_active_registration_cannot_be_spent_until_its_exit_has_taken_effect() {
        // Unmined (e.g. in the same body or still in the mempool): rejected
        let mut chain = Chain::new();
        assert_spend_disallowed(chain.check_spend(&chain.registration_output()));

        // Pending activation: spendable, which cancels the registration (see
        // `a_pending_registration_can_be_cancelled_by_spending_it`); not spent here
        let (registration, wallet_output) = chain.mine_spendable(chain.registration_features());
        assert!(chain.activation_epoch().unwrap() > chain.current_epoch());
        chain.check_spend(&registration).unwrap();

        // Active: rejected
        chain.mine_epochs(2);
        let activation_epoch = chain.activation_epoch().unwrap();
        assert!(activation_epoch <= chain.current_epoch());
        assert_spend_disallowed(chain.check_spend(&registration));

        // Exit queued for a later epoch: still rejected
        chain.mine(chain.exit_features(activation_epoch));
        assert_spend_disallowed(chain.check_spend(&registration));

        // Exit taken effect: the stake can be reclaimed, and the spend commits without touching the validator node set
        chain.mine_epochs(2);
        chain.check_spend(&registration).unwrap();
        chain.spend(wallet_output);
        assert_eq!(chain.activation_epoch(), None);
    }

    #[test]
    fn spending_an_old_registration_does_not_touch_a_newer_one() {
        // register R1 -> exit -> (exit takes effect) -> register R2 -> spend R1: the registered set is keyed by public
        // key only, but R2's entry was created by a different output, so R1 is spendable and R2 is untouched (and
        // locked).
        let mut chain = Chain::new();
        let (r1_output, r1) = chain.mine_spendable(chain.registration_features());
        chain.mine_epochs(2);
        let activation_epoch = chain.activation_epoch().unwrap();
        chain.mine(chain.exit_features(activation_epoch));
        chain.mine_epochs(2);
        let r2_output = chain.mine(chain.registration_features());
        assert_eq!(chain.registered_commitment(), Some(r2_output.commitment.clone()));
        // R1 is spendable while R2 is pending ...
        chain.check_spend(&r1_output).unwrap();

        // ... and stays spendable once R2 is active: the lock is specific to the registration instance, so a later
        // registration of the same validator node (e.g. a third party replaying the old registration) cannot re-lock
        // R1's stake.
        chain.mine_epochs(2);
        assert!(chain.activation_epoch().unwrap() <= chain.current_epoch());
        assert!(
            chain
                .db
                .db_read_access()
                .unwrap()
                .validator_node_is_active(None, chain.current_epoch(), &chain.public_key)
                .unwrap()
        );
        chain.check_spend(&r1_output).unwrap();
        chain.spend(r1);
        assert_eq!(chain.registered_commitment(), Some(r2_output.commitment.clone()));
        assert_spend_disallowed(chain.check_spend(&r2_output));
    }

    #[test]
    fn a_pending_registration_can_be_cancelled_by_spending_it() {
        let mut chain = Chain::new();
        let height_before = chain.tip_height();
        let (registration, wallet_output) = chain.mine_spendable(chain.registration_features());
        let height_registered = chain.tip_height();
        let activation_epoch = chain.activation_epoch().unwrap();
        assert!(activation_epoch > chain.current_epoch());

        // Spending the pending registration is allowed and removes the validator node from the registered set ...
        chain.check_spend(&registration).unwrap();
        chain.spend(wallet_output);
        assert_eq!(chain.registered_commitment(), None);
        assert!(
            !chain
                .db
                .db_read_access()
                .unwrap()
                .validator_node_is_active(None, activation_epoch, &chain.public_key)
                .unwrap()
        );
        // ... so it never activates, and the validator node may register again straight away
        chain.mine_epochs(2);
        assert_eq!(chain.activation_epoch(), None);
        chain.check_registration(&chain.registration_output()).unwrap();

        // Rewinding the spend restores the entry exactly as it was
        chain.db.rewind_to_height(height_registered).unwrap();
        assert_eq!(chain.registered_commitment(), Some(registration.commitment.clone()));
        assert_eq!(chain.activation_epoch(), Some(activation_epoch));
        // Rewinding the registration itself removes it again
        chain.db.rewind_to_height(height_before).unwrap();
        assert_eq!(chain.registered_commitment(), None);
    }

    #[test]
    fn rewinding_a_registration_removes_its_entry() {
        let mut chain = Chain::new();
        let height_before = chain.tip_height();
        let registration = chain.mine(chain.registration_features());
        assert_eq!(chain.registered_commitment(), Some(registration.commitment));
        chain.db.rewind_to_height(height_before).unwrap();
        assert_eq!(chain.registered_commitment(), None);
    }

    #[test]
    fn rewinding_an_exit_spent_in_the_same_block_restores_the_validator_node() {
        // The exit output is also spent in the block that mines it. Applying the block ran the exit for it, so
        // rewinding the block must undo the exit too (it used to be skipped as an "immediate spend").
        let mut chain = Chain::new();
        let (_, activation_epoch) = chain.register_and_activate();
        let height_activated = chain.tip_height();
        let entry_before = chain
            .db
            .db_read_access()
            .unwrap()
            .fetch_validator_node_entry(None, &chain.public_key)
            .unwrap()
            .unwrap();

        let from = chain.spendable.pop().unwrap();
        let (mut txs, outputs) = schema_to_transaction(
            &[txn_schema!(from: vec![from], to: vec![T], features: chain.exit_features(activation_epoch))],
            &chain.key_manager,
        );
        let exit = outputs
            .into_iter()
            .find(|o| o.features().sidechain_feature.is_some())
            .unwrap();
        let (spend, _) = schema_to_transaction(
            &[txn_schema!(from: vec![exit], to: vec![MicroMinotari(500_000)])],
            &chain.key_manager,
        );
        txs.extend(spend);
        chain.mine_txs(txs);
        assert_eq!(chain.registered_commitment(), None);

        chain.db.rewind_to_height(height_activated).unwrap();
        let entry_after = chain
            .db
            .db_read_access()
            .unwrap()
            .fetch_validator_node_entry(None, &chain.public_key)
            .unwrap()
            .unwrap();
        assert_eq!(entry_after.commitment, entry_before.commitment);
        assert_eq!(entry_after.activation_epoch, entry_before.activation_epoch);
        assert_eq!(entry_after.registration_epoch, entry_before.registration_epoch);
        assert_eq!(entry_after.shard_key, entry_before.shard_key);
        // And it can exit again
        chain.check_exit(&chain.exit_output(activation_epoch)).unwrap();
    }

    #[test]
    fn the_mempool_evaluates_the_registration_spend_lock_at_the_next_block_height() {
        // The validator node is queued to exit at the start of the next epoch, and the tip is the last block of the
        // current one. At the tip the validator node still counts as active, but in the next block (the earliest the
        // spend can be mined in) its exit has taken effect, so the mempool accepts the spend.
        let mut chain = Chain::new();
        let (registration, activation_epoch) = chain.register_and_activate();
        chain.mine(chain.exit_features(activation_epoch));
        let epoch_length = chain.db.consensus_constants().unwrap().epoch_length();
        let tip_height = chain.tip_height();
        let blocks_to_epoch_end = epoch_length - 1 - tip_height % epoch_length;
        add_many_chained_blocks(
            usize::try_from(blocks_to_epoch_end).unwrap(),
            &chain.db,
            &chain.key_manager,
        );
        let tip_epoch = chain
            .db
            .consensus_constants()
            .unwrap()
            .block_height_to_epoch(chain.tip_height());
        assert!(
            chain
                .db
                .db_read_access()
                .unwrap()
                .validator_node_is_active(None, tip_epoch, &chain.public_key)
                .unwrap()
        );
        assert!(
            !chain
                .db
                .db_read_access()
                .unwrap()
                .validator_node_is_active(None, chain.current_epoch(), &chain.public_key)
                .unwrap()
        );
        chain.check_spend(&registration).unwrap();
    }

    #[test]
    fn it_still_accepts_a_registration_replay_after_exit() {
        // KNOWN RESIDUAL (accepted): once a validator node's exit has taken effect, the original registration (same
        // signature, still within its max_epoch) can be resubmitted by anyone in a new output and is accepted. The
        // registration signature covers the network, sidechain, claim key and max_epoch, but nothing that ties it to
        // a single use. A short max_epoch is the mitigation. An exit, by contrast, is bound to the registration
        // instance through its activation_epoch.
        let mut chain = Chain::new();
        let (registration, activation_epoch) = chain.register_and_activate();
        chain.mine(chain.exit_features(activation_epoch));
        chain.mine_epochs(2);
        chain.check_registration(&registration).unwrap();
    }

    fn registration_of(output: &TransactionOutput) -> ValidatorNodeRegistration {
        output
            .features
            .sidechain_feature
            .as_ref()
            .and_then(|f| f.validator_node_registration())
            .unwrap()
            .clone()
    }

    /// Returns the info for `public_key` in `nodes`, checking that it carries `registration`'s data
    fn find_vn(
        nodes: Vec<ValidatorNodeRegistrationInfo>,
        public_key: &CompressedPublicKey,
        registration: &TransactionOutput,
    ) -> Option<ValidatorNodeRegistrationInfo> {
        let info = nodes.into_iter().find(|n| n.public_key == *public_key)?;
        assert_eq!(info.original_registration, registration_of(registration));
        assert_eq!(info.minimum_value_promise, registration.minimum_value_promise);
        Some(info)
    }

    #[test]
    fn validator_node_queries_include_an_exited_node_until_its_exit_takes_effect() {
        let mut chain = Chain::new();
        let (registration, activation_epoch) = chain.register_and_activate();
        chain.mine(chain.exit_features(activation_epoch));
        let exit_epoch = chain.tip_epoch() + VnEpoch(1);
        let pk = chain.public_key.clone();
        let activated_at = chain.epoch_height(activation_epoch);
        let before_exit = chain.tip_height();
        let after_exit = chain.epoch_height(exit_epoch);

        for _ in 0..2 {
            let db = chain.db.db_read_access().unwrap();
            assert!(
                find_vn(
                    db.fetch_active_validator_nodes(None, activated_at).unwrap(),
                    &pk,
                    &registration
                )
                .is_some()
            );
            assert!(
                find_vn(
                    db.fetch_active_validator_nodes(None, before_exit).unwrap(),
                    &pk,
                    &registration
                )
                .is_some()
            );
            assert!(
                find_vn(
                    db.fetch_active_validator_nodes(None, after_exit).unwrap(),
                    &pk,
                    &registration
                )
                .is_none()
            );
            assert!(
                find_vn(
                    db.fetch_all_active_validator_nodes(before_exit).unwrap(),
                    &pk,
                    &registration
                )
                .is_some()
            );
            assert!(
                find_vn(
                    db.fetch_all_active_validator_nodes(after_exit).unwrap(),
                    &pk,
                    &registration
                )
                .is_none()
            );
            // An exited validator node is still reported under the epoch it activated in
            assert!(
                find_vn(
                    db.fetch_validators_activating_in_epoch(None, activation_epoch).unwrap(),
                    &pk,
                    &registration
                )
                .is_some()
            );
            assert!(
                find_vn(
                    db.fetch_validators_exiting_in_epoch(None, exit_epoch).unwrap(),
                    &pk,
                    &registration
                )
                .is_some()
            );
            drop(db);
            // Same answers once the exit has taken effect
            chain.mine_epochs(2);
            assert!(chain.current_epoch() > exit_epoch);
        }
    }

    #[test]
    fn validator_node_queries_work_after_an_exited_node_reclaims_its_stake() {
        let mut chain = Chain::new();
        let (registration, wallet_output) = chain.mine_spendable(chain.registration_features());
        chain.mine_epochs(2);
        let activation_epoch = chain.activation_epoch().unwrap();
        chain.mine(chain.exit_features(activation_epoch));
        let exit_epoch = chain.tip_epoch() + VnEpoch(1);
        let before_exit = chain.tip_height();
        chain.mine_epochs(2);
        chain.spend(wallet_output);
        assert!(
            chain
                .db
                .fetch_unspent_output_hash_by_commitment(registration.commitment.clone())
                .unwrap()
                .is_none()
        );

        let pk = chain.public_key.clone();
        let db = chain.db.db_read_access().unwrap();
        assert!(
            find_vn(
                db.fetch_validators_exiting_in_epoch(None, exit_epoch).unwrap(),
                &pk,
                &registration
            )
            .is_some()
        );
        assert!(
            find_vn(
                db.fetch_all_active_validator_nodes(before_exit).unwrap(),
                &pk,
                &registration
            )
            .is_some()
        );
        assert!(
            find_vn(
                db.fetch_active_validator_nodes(None, before_exit).unwrap(),
                &pk,
                &registration
            )
            .is_some()
        );
        assert!(
            find_vn(
                db.fetch_validators_activating_in_epoch(None, activation_epoch).unwrap(),
                &pk,
                &registration
            )
            .is_some()
        );
    }

    #[test]
    fn the_epoch_root_after_a_re_mined_registration_is_the_same_on_a_pruned_database() {
        // register R -> exit -> reclaim (spend R) -> mine R again: the second instance has the same output hash and
        // commitment as the first, whose spent row is removed by pruning.
        let mut chain = Chain::new();
        let (registration, wallet_output) = chain.mine_spendable(chain.registration_features());
        chain.mine_epochs(2);
        let first_activation = chain.activation_epoch().unwrap();
        chain.mine(chain.exit_features(first_activation));
        let before_exit = chain.tip_height();
        chain.mine_epochs(2);
        chain.spend(wallet_output);
        chain.mine_output(registration.clone());
        assert_eq!(chain.registered_commitment(), Some(registration.commitment.clone()));
        chain.mine_epochs(2);
        assert!(chain.activation_epoch().unwrap() > first_activation);
        let pk = chain.public_key.clone();

        let archival = chain.next_epoch_boundary_block();
        let boundary = archival.header.height;
        let archival_nodes = chain.db.fetch_all_active_validator_nodes(boundary).unwrap();
        assert!(find_vn(archival_nodes.clone(), &pk, &registration).is_some());
        assert_eq!(archival.header.validator_node_size, archival_nodes.len() as u64);
        let archival_history = chain.db.fetch_all_active_validator_nodes(before_exit).unwrap();
        assert!(find_vn(archival_history.clone(), &pk, &registration).is_some());

        chain.db.prune_to_height(chain.tip_height()).unwrap();
        assert_eq!(chain.db.fetch_outputs(registration.hash()).unwrap().len(), 1);
        let last_header = chain.db.fetch_last_header().unwrap();
        let prev_block = chain.db.fetch_block(last_header.height, true).unwrap().into_block();
        let (script_key_id, wallet_payment_address) = default_coinbase_entities(&chain.key_manager);
        let (pruned, _) = create_next_block(
            &chain.db,
            &prev_block,
            vec![],
            &chain.key_manager,
            &script_key_id,
            &wallet_payment_address,
        );
        assert_eq!(pruned.header.validator_node_mr, archival.header.validator_node_mr);
        assert_eq!(pruned.header.validator_node_size, archival.header.validator_node_size);
        let pruned_history = chain.db.fetch_all_active_validator_nodes(before_exit).unwrap();
        assert_eq!(
            pruned_history.iter().map(|n| &n.public_key).collect::<Vec<_>>(),
            archival_history.iter().map(|n| &n.public_key).collect::<Vec<_>>()
        );
    }

    #[test]
    fn rewinding_an_exit_restores_the_original_registration() {
        let mut chain = Chain::new();
        let (registration, activation_epoch) = chain.register_and_activate();
        let height_activated = chain.tip_height();
        chain.mine(chain.exit_features(activation_epoch));
        chain.mine_epochs(2);
        let pk = chain.public_key.clone();
        assert!(
            find_vn(
                chain.db.fetch_active_validator_nodes(chain.tip_height(), None).unwrap(),
                &pk,
                &registration
            )
            .is_none()
        );

        chain.db.rewind_to_height(height_activated).unwrap();
        let entry = chain
            .db
            .db_read_access()
            .unwrap()
            .fetch_validator_node_entry(None, &pk)
            .unwrap()
            .unwrap();
        assert_eq!(entry.original_registration, registration_of(&registration));
        let db = chain.db.db_read_access().unwrap();
        assert!(
            find_vn(
                db.fetch_active_validator_nodes(None, height_activated).unwrap(),
                &pk,
                &registration
            )
            .is_some()
        );
        assert!(
            find_vn(
                db.fetch_validators_activating_in_epoch(None, activation_epoch).unwrap(),
                &pk,
                &registration
            )
            .is_some()
        );
    }
}

mod rewind_past_pruning_horizon {
    // Overflow in test code panics, which is the desired failure mode for a test.
    #![allow(clippy::arithmetic_side_effects)]
    #![allow(clippy::cast_possible_truncation)]
    use std::collections::VecDeque;

    use primitive_types::U512;
    use tari_common::configuration::Network;
    use tari_common_types::types::FixedHash;
    use tari_transaction_components::consensus::ConsensusConstantsBuilder;
    use tari_utilities::ByteArray;

    use super::*;
    use crate::{
        chain_storage::{
            AccumulatedDataRebuildStatus,
            AddBlockOutcome,
            BlockchainBackend,
            BlockchainCheckRequest,
            BlockchainDatabaseConfig,
            DbTransaction,
            HorizonStateTreeUpdate,
            HorizonSyncOutputCheckpoint,
            PendingChainRewind,
            Reorg,
            ResetPermission,
            Validators,
            lmdb_db::{MetadataKey, MetadataValue},
        },
        consensus::{BaseNodeConsensusManager, chain_strength_comparer::ChainStrengthComparerBuilder},
        test_helpers::blockchain::create_store_with_consensus_and_validators_and_config,
        validation::mocks::MockValidator,
    };

    const HORIZON: u64 = 3;
    const CHAIN_LEN: u64 = 8;
    /// Pruning waits until the tip is more than `pruning_interval` blocks past the horizon
    const PRUNED_HEIGHT: u64 = 4;

    type Tables = Vec<(&'static str, Vec<(Vec<u8>, Vec<u8>)>)>;

    fn create_db(pruning_horizon: u64) -> BlockchainDatabase<TempDatabase> {
        let network = Network::LocalNet;
        let rules = BaseNodeConsensusManager::builder(network)
            .add_consensus_constants(ConsensusConstantsBuilder::new(network).build())
            .on_ties(ChainStrengthComparerBuilder::new().by_height().build())
            .build()
            .unwrap();
        let validators = Validators::new(
            MockValidator::new(true),
            MockValidator::new(true),
            MockValidator::new(true),
        );
        let config = BlockchainDatabaseConfig {
            pruning_horizon,
            pruning_interval: 1,
            ..Default::default()
        };
        create_store_with_consensus_and_validators_and_config(rules, validators, config)
    }

    /// Mines `CHAIN_LEN` blocks with a coinbase each. The last but one spends the first coinbase, so that output is
    /// still unspent at every pruned height.
    fn add_chain(db: &BlockchainDatabase<TempDatabase>, key_manager: &KeyManager) -> Vec<Arc<Block>> {
        let (script_key_id, wallet_payment_address) = default_coinbase_entities(key_manager);
        let mut prev_block = Arc::new(db.fetch_genesis_block().block().clone());
        let mut first_coinbase = None;
        let mut blocks = Vec::new();
        for height in 1..=CHAIN_LEN {
            let mut transactions = vec![];
            if height == CHAIN_LEN - 1 {
                let output = first_coinbase.clone().unwrap();
                let (txns, _) =
                    schema_to_transaction(&[txn_schema!(from: vec![output], to: vec![50 * T])], key_manager);
                transactions = txns;
            }
            let (block, coinbase) = create_next_block(
                db,
                &prev_block,
                transactions,
                key_manager,
                &script_key_id,
                &wallet_payment_address,
            );
            db.add_block(block.clone()).unwrap().result.assert_added();
            if height == 1 {
                first_coinbase = Some(coinbase);
            }
            prev_block = block.clone();
            blocks.push(block);
        }
        let metadata = db.get_chain_metadata().unwrap();
        assert_eq!(metadata.best_block_height(), CHAIN_LEN);
        assert_eq!(metadata.pruned_height(), PRUNED_HEIGHT);
        blocks
    }

    fn dump(db: &BlockchainDatabase<TempDatabase>) -> Tables {
        db.db_read_access().unwrap().db().dump_tables_for_test()
    }

    fn table<'a>(tables: &'a Tables, name: &str) -> &'a Vec<(Vec<u8>, Vec<u8>)> {
        &tables.iter().find(|(table_name, _)| *table_name == name).unwrap().1
    }

    fn metadata_value(tables: &Tables, key: MetadataKey) -> Option<Vec<u8>> {
        let key = key.as_u32().to_ne_bytes().to_vec();
        table(tables, "metadata")
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
    }

    const ORPHAN_TABLES: [&str; 5] = [
        "orphans",
        "orphan_accumulated_data",
        "orphan_accumulated_data_v2",
        "orphan_chain_tips",
        "orphan_parent_map_index",
    ];

    #[tokio::test]
    async fn it_resets_a_pruned_node_to_the_state_of_a_fresh_database() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        add_chain(&db, &key_manager);
        let mut txn = DbTransaction::new();
        txn.insert_bad_block(FixedHash::from([7u8; 32]), 3, "test".to_string());
        txn.insert_reorg(Reorg::from_reorged_blocks(&VecDeque::new(), &[]));
        txn.set_horizon_sync_output_checkpoint(HorizonSyncOutputCheckpoint {
            checkpoint_height: 2,
            checkpoint_hash: FixedHash::from([1u8; 32]),
            sync_target_height: 4,
            sync_target_hash: FixedHash::from([2u8; 32]),
        });
        // A rebuild and a check in progress
        txn.set_accumulated_data_rebuild_status(AccumulatedDataRebuildStatus {
            is_rebuilt: false,
            last_rebuild_height: Some(3),
        });
        db.write(txn).unwrap();
        db.db_read_access()
            .unwrap()
            .update_blockchain_consistency_check_status(BlockchainCheckRequest::SetCheckResult {
                has_concluded: false,
                last_check_height: 3,
                current_height: CHAIN_LEN,
            })
            .unwrap();
        let before = dump(&db);
        let fresh_before = create_db(HORIZON);
        for key in [
            MetadataKey::AccumulatedDataRebuildStatus,
            MetadataKey::BlockchainConsistencyCheckStatus,
        ] {
            assert_ne!(metadata_value(&before, key), metadata_value(&dump(&fresh_before), key));
        }
        assert!(metadata_value(&before, MetadataKey::HorizonSyncOutputCheckpoint).is_some());
        assert!(!table(&before, "utxos").is_empty());

        // Reaches below the pruned height
        let removed = db.rewind_to_height(1).unwrap();

        // Only the blocks above the pruned height are returned
        let removed_heights = removed.iter().map(|b| b.height()).collect::<Vec<_>>();
        assert_eq!(removed_heights, vec![8, 7, 6, 5]);
        let fresh = create_db(HORIZON);
        assert_eq!(db.get_chain_metadata().unwrap(), fresh.get_chain_metadata().unwrap());
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 0);
        assert_eq!(db.get_chain_metadata().unwrap().pruned_height(), 0);
        assert_eq!(db.fetch_last_header().unwrap().height, 0);
        let after = dump(&db);
        for ((name, rows), (fresh_name, fresh_rows)) in after.iter().zip(dump(&fresh).iter()) {
            assert_eq!(name, fresh_name);
            if *name == "bad_blocks" || *name == "reorgs" {
                assert!(!rows.is_empty());
                assert_eq!(rows, table(&before, name), "{name} changed");
            } else {
                assert_eq!(rows, fresh_rows, "{name} differs from a fresh database");
            }
        }
        for key in [MetadataKey::MigrationVersion, MetadataKey::PruningHorizon] {
            assert_eq!(metadata_value(&after, key), metadata_value(&before, key));
        }
        assert!(metadata_value(&after, MetadataKey::HorizonSyncOutputCheckpoint).is_none());
        let stats = db.db_read_access().unwrap().db().stats_collector().current_stats();
        assert!(stats.get_metadata(&MetadataKey::HorizonSyncOutputCheckpoint).is_none());
        // The stats collector shows the statuses the reset stored
        let backend = db.db_read_access().unwrap();
        let stored = [
            (
                MetadataKey::PayrefRebuildStatus,
                MetadataValue::PayrefRebuildStatus(backend.fetch_payref_rebuild_status().unwrap()),
            ),
            (
                MetadataKey::BurnCommitmentRebuildStatus,
                MetadataValue::BurnCommitmentRebuildStatus(backend.fetch_burn_commitment_rebuild_status().unwrap()),
            ),
            (
                MetadataKey::AccumulatedDataRebuildStatus,
                MetadataValue::AccumulatedDataRebuildStatus(backend.fetch_accumulated_data_rebuild_status().unwrap()),
            ),
            (
                MetadataKey::AccumulatedDataCheckStatus,
                MetadataValue::BlockchainCheckStatus(backend.fetch_accumulated_data_check_status().unwrap().unwrap()),
            ),
            (
                MetadataKey::BlockchainConsistencyCheckStatus,
                MetadataValue::BlockchainCheckStatus(
                    backend.fetch_blockchain_consistency_check_status().unwrap().unwrap(),
                ),
            ),
        ];
        drop(backend);
        for (key, value) in stored {
            assert_eq!(stats.get_metadata(&key), Some(&value), "{key}");
        }
        let genesis = db.fetch_genesis_block();
        db.verify_horizon_sync_output_root(genesis.header().output_mr).unwrap();
    }

    #[tokio::test]
    async fn the_reset_database_syncs_again_from_genesis() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        add_chain(&db, &key_manager);
        db.rewind_to_height(1).unwrap();

        // Horizon sync restores the genesis output state the same way
        let genesis = db.fetch_genesis_block();
        assert!(genesis.block().body.inputs().is_empty());
        let mut txn = DbTransaction::new();
        txn.clear_horizon_sync_output_state();
        let mut updates = Vec::new();
        for output in genesis.block().body.outputs() {
            txn.insert_utxo(output.clone(), *genesis.hash(), 0, genesis.header().timestamp.as_u64());
            if output.is_burned() {
                continue;
            }
            let key: [u8; 32] = output.commitment.as_bytes().try_into().unwrap();
            updates.push(HorizonStateTreeUpdate {
                key: FixedHash::from(key),
                value: Some(output.smt_hash(0)),
                replaces_value: false,
            });
        }
        txn.apply_horizon_state_tree_updates(updates);
        db.write(txn).unwrap();
        db.verify_horizon_sync_output_root(genesis.header().output_mr).unwrap();

        let (script_key_id, wallet_payment_address) = default_coinbase_entities(&key_manager);
        let (block, _) = create_next_block(
            &db,
            genesis.block(),
            vec![],
            &key_manager,
            &script_key_id,
            &wallet_payment_address,
        );
        db.add_block(block).unwrap().result.assert_added();
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 1);
    }

    #[tokio::test]
    async fn a_rewind_down_to_the_pruned_height_keeps_the_chain() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let blocks = add_chain(&db, &key_manager);
        let first_coinbase = blocks[0].body.outputs()[0].commitment.clone();
        assert!(
            db.fetch_unspent_output_hash_by_commitment(first_coinbase.clone())
                .unwrap()
                .is_none()
        );

        let removed = db.rewind_to_height(PRUNED_HEIGHT).unwrap();

        let removed_heights = removed.iter().map(|b| b.height()).collect::<Vec<_>>();
        assert_eq!(removed_heights, vec![8, 7, 6, 5]);
        let metadata = db.get_chain_metadata().unwrap();
        assert_eq!(metadata.best_block_height(), PRUNED_HEIGHT);
        assert_eq!(metadata.pruned_height(), PRUNED_HEIGHT);
        assert_eq!(db.fetch_last_header().unwrap().height, PRUNED_HEIGHT);
        for block in &removed {
            db.fetch_orphan(*block.hash()).unwrap();
        }
        // The spend in block 7 is undone
        assert!(
            db.fetch_unspent_output_hash_by_commitment(first_coinbase)
                .unwrap()
                .is_some()
        );
        let tip = db.fetch_header(PRUNED_HEIGHT).unwrap().unwrap();
        db.verify_horizon_sync_output_root(tip.output_mr).unwrap();
    }

    /// Mines a fork of `len` blocks on block `fork_height` of `blocks` in a second database, and adds it to `db`. Every
    /// fork block but the last is weaker than the main chain. Returns the outcome of adding the last one.
    fn add_fork(
        db: &BlockchainDatabase<TempDatabase>,
        blocks: &[Arc<Block>],
        key_manager: &KeyManager,
        fork_height: u64,
        len: u64,
    ) -> AddBlockOutcome {
        let fork = create_fork(blocks, key_manager, fork_height, len);
        let (last, weaker) = fork.split_last().unwrap();
        for block in weaker {
            db.add_block(block.clone()).unwrap().result.assert_orphaned();
        }
        db.add_block(last.clone()).unwrap()
    }

    /// Mines a fork of `len` blocks on block `fork_height` of `blocks` in a second database
    fn create_fork(blocks: &[Arc<Block>], key_manager: &KeyManager, fork_height: u64, len: u64) -> Vec<Arc<Block>> {
        let fork_db = create_db(0);
        for block in blocks.iter().take(fork_height as usize) {
            fork_db.add_block(block.clone()).unwrap().result.assert_added();
        }
        let (script_key_id, wallet_payment_address) = default_coinbase_entities(key_manager);
        let mut prev_block = match fork_height {
            0 => Arc::new(fork_db.fetch_genesis_block().block().clone()),
            height => blocks[height as usize - 1].clone(),
        };
        let mut fork = Vec::new();
        for _ in 0..len {
            let (block, _) = create_next_block(
                &fork_db,
                &prev_block,
                vec![],
                key_manager,
                &script_key_id,
                &wallet_payment_address,
            );
            fork_db.add_block(block.clone()).unwrap().result.assert_added();
            prev_block = block.clone();
            fork.push(block);
        }
        fork
    }

    /// The reset is reported as a reorg to the genesis block, with nothing rejected, and leaves a fresh database
    fn assert_reset_to_genesis(db: &BlockchainDatabase<TempDatabase>, outcome: &AddBlockOutcome, num_removed: usize) {
        outcome.result.assert_reorg(1, num_removed);
        assert_eq!(outcome.result.added_blocks()[0].hash(), db.fetch_genesis_block().hash());
        assert!(outcome.rejected.is_empty());
        let fresh = create_db(HORIZON);
        assert_eq!(db.get_chain_metadata().unwrap(), fresh.get_chain_metadata().unwrap());
        assert_eq!(dump(db), dump(&fresh));
        assert!(db.fetch_bad_blocks().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_stronger_fork_below_the_pruned_height_resets_the_chain() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let blocks = add_chain(&db, &key_manager);

        // From height 2 to one block above the tip
        let outcome = add_fork(&db, &blocks, &key_manager, 2, CHAIN_LEN - 1);

        assert_reset_to_genesis(&db, &outcome, (CHAIN_LEN - PRUNED_HEIGHT) as usize);
    }

    #[tokio::test]
    async fn a_stronger_fork_from_genesis_resets_the_chain() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let blocks = add_chain(&db, &key_manager);

        let outcome = add_fork(&db, &blocks, &key_manager, 0, CHAIN_LEN + 1);

        assert_reset_to_genesis(&db, &outcome, (CHAIN_LEN - PRUNED_HEIGHT) as usize);
    }

    #[tokio::test]
    async fn a_reset_with_the_tip_at_the_pruned_height_is_still_a_reorg() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let blocks = add_chain(&db, &key_manager);
        db.rewind_to_height(PRUNED_HEIGHT).unwrap();
        db.cleanup_all_orphans().unwrap();
        let metadata = db.get_chain_metadata().unwrap();
        assert_eq!(metadata.best_block_height(), metadata.pruned_height());

        // From height 2 to one block above the tip, so no block above the pruned height is removed
        let outcome = add_fork(&db, &blocks, &key_manager, 2, PRUNED_HEIGHT - 1);

        assert_reset_to_genesis(&db, &outcome, 0);
    }

    /// The block tip is just above the pruned height while the validated headers are far ahead, to height 10. Returns
    /// the honest chain the headers come from, which is 12 blocks long.
    fn create_headers_ahead_of_blocks(
        db: &BlockchainDatabase<TempDatabase>,
        key_manager: &KeyManager,
    ) -> (Vec<Arc<Block>>, BlockchainDatabase<TempDatabase>) {
        let (script_key_id, wallet_payment_address) = default_coinbase_entities(key_manager);
        let honest = create_db(0);
        let mut prev_block = Arc::new(honest.fetch_genesis_block().block().clone());
        let mut blocks = Vec::new();
        for _ in 0..12 {
            let (block, _) = create_next_block(
                &honest,
                &prev_block,
                vec![],
                key_manager,
                &script_key_id,
                &wallet_payment_address,
            );
            honest.add_block(block.clone()).unwrap().result.assert_added();
            prev_block = block.clone();
            blocks.push(block);
        }
        for block in blocks.iter().take(5) {
            db.add_block(block.clone()).unwrap().result.assert_added();
        }
        let headers = (6..=10)
            .map(|height| honest.fetch_chain_header(height).unwrap())
            .collect();
        db.insert_valid_headers(headers).unwrap();
        let metadata = db.get_chain_metadata().unwrap();
        assert_eq!(metadata.best_block_height(), 5);
        assert_eq!(metadata.pruned_height(), 2);
        (blocks, honest)
    }

    #[tokio::test]
    async fn a_fork_that_would_reset_must_beat_the_header_tip() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, _) = create_headers_ahead_of_blocks(&db, &key_manager);
        let metadata = db.get_chain_metadata().unwrap();
        let before = dump(&db);

        // From height 1, stronger than the block tip but not the header tip
        let outcome = add_fork(&db, &blocks, &key_manager, 1, 5);

        outcome.result.assert_orphaned();
        assert!(outcome.rejected.is_empty());
        assert_eq!(db.get_chain_metadata().unwrap(), metadata);
        assert_eq!(db.fetch_last_header().unwrap().height, 10);
        assert_eq!(db.orphan_count().unwrap(), 0);
        assert_eq!(dump(&db), before);
    }

    fn lost_header_tip(db: &BlockchainDatabase<TempDatabase>) -> Option<tari_node_components::blocks::ChainHeader> {
        db.db_read_access().unwrap().fetch_lost_header_tip().unwrap()
    }

    /// A fork that does not reset the chain only has to beat the block tip, even if it deletes our headers, and the
    /// strongest of them is remembered
    #[tokio::test]
    async fn a_fork_above_the_pruned_height_only_has_to_beat_the_block_tip() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, honest) = create_headers_ahead_of_blocks(&db, &key_manager);

        // From height 3, stronger than the block tip but not the header tip
        let outcome = add_fork(&db, &blocks, &key_manager, 3, 3);

        outcome.result.assert_reorg(3, 2);
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 6);
        assert_eq!(lost_header_tip(&db), Some(honest.fetch_chain_header(10).unwrap()));
    }

    /// A header whose body is withheld does not stop an honest block of equal work at its height
    #[tokio::test]
    async fn an_unbacked_header_does_not_block_an_honest_block_at_its_height() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, honest) = create_headers_ahead_of_blocks(&db, &key_manager);
        db.clear_all_pending_headers().unwrap();
        db.insert_valid_headers(vec![honest.fetch_chain_header(6).unwrap()])
            .unwrap();

        let outcome = add_fork(&db, &blocks, &key_manager, 5, 1);

        assert!(outcome.result.is_added(), "{}", outcome.result);
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 6);
        assert_ne!(
            db.fetch_last_header().unwrap().hash(),
            *honest.fetch_chain_header(6).unwrap().hash()
        );
    }

    /// Lowering the header tip with a block on the block tip does not lower what a reset has to beat
    #[tokio::test]
    async fn a_reset_has_to_beat_the_headers_a_rewind_deleted() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, honest) = create_headers_ahead_of_blocks(&db, &key_manager);

        let outcome = add_fork(&db, &blocks, &key_manager, 5, 1);
        assert!(outcome.result.is_added(), "{}", outcome.result);
        assert_eq!(db.fetch_last_header().unwrap().height, 6);
        assert_eq!(lost_header_tip(&db), Some(honest.fetch_chain_header(10).unwrap()));
        let metadata = db.get_chain_metadata().unwrap();

        // From height 1, stronger than the new header tip at 6 but not the lost one at 10
        let outcome = add_fork(&db, &blocks, &key_manager, 1, 7);
        outcome.result.assert_orphaned();
        assert_eq!(db.get_chain_metadata().unwrap(), metadata);

        // Stronger than the lost header tip. Added from its tip down, so that it is only linked once it is complete:
        // linked block by block, it would be refused as soon as it beat the block tip.
        let fork = create_fork(&blocks, &key_manager, 1, 11);
        for block in fork.iter().skip(1).rev() {
            db.add_block(block.clone()).unwrap().result.assert_orphaned();
        }
        let outcome = db.add_block(fork[0].clone()).unwrap();
        // The blocks above the pruned height are reported removed
        outcome.result.assert_reorg(1, 4);
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 0);
        assert_eq!(lost_header_tip(&db), None);
    }

    #[tokio::test]
    async fn a_header_sync_rewind_that_would_reset_must_beat_the_header_tip() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, honest) = create_headers_ahead_of_blocks(&db, &key_manager);
        let split = blocks[0].hash();
        let before = dump(&db);

        // Weaker than the header tip at 10, and equal to it
        for height in [9, 10] {
            let pending_tip = honest.fetch_chain_header(height).unwrap();
            let rewind = db
                .rewind_for_pending_chain(split, pending_tip, ResetPermission::Allowed)
                .unwrap();
            assert!(matches!(rewind, PendingChainRewind::Refused), "{rewind:?}");
            assert_eq!(dump(&db), before);
        }

        // Stronger, but a reset is not allowed yet
        let pending_tip = honest.fetch_chain_header(12).unwrap();
        let rewind = db
            .rewind_for_pending_chain(split, pending_tip.clone(), ResetPermission::NotYet)
            .unwrap();
        assert!(matches!(rewind, PendingChainRewind::WouldReset), "{rewind:?}");
        assert_eq!(dump(&db), before);

        let rewind = db
            .rewind_for_pending_chain(split, pending_tip, ResetPermission::Allowed)
            .unwrap();

        assert!(matches!(rewind, PendingChainRewind::Reset(_)), "{rewind:?}");
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 0);
    }

    #[tokio::test]
    async fn a_header_sync_rewind_above_the_pruned_height_only_has_to_beat_the_block_tip() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, honest) = create_headers_ahead_of_blocks(&db, &key_manager);

        // From block 3, stronger than the block tip but not the header tip
        let pending_tip = honest.fetch_chain_header(6).unwrap();
        let rewind = db
            .rewind_for_pending_chain(blocks[2].hash(), pending_tip, ResetPermission::NotYet)
            .unwrap();

        match rewind {
            PendingChainRewind::Rewound(removed) => assert_eq!(removed.len(), 2),
            rewind => panic!("{rewind:?}"),
        }
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 3);
        assert_eq!(db.fetch_last_header().unwrap().height, 3);
        assert_eq!(lost_header_tip(&db), Some(honest.fetch_chain_header(10).unwrap()));
    }

    /// A rewind that must reset the chain is not done if it no longer would
    #[tokio::test]
    async fn a_header_sync_rewind_that_must_reset_does_nothing_if_it_would_not() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let (blocks, honest) = create_headers_ahead_of_blocks(&db, &key_manager);
        let before = dump(&db);

        let pending_tip = honest.fetch_chain_header(12).unwrap();
        let rewind = db
            .rewind_for_pending_chain(blocks[2].hash(), pending_tip, ResetPermission::Required)
            .unwrap();

        assert!(matches!(rewind, PendingChainRewind::NoLongerResets), "{rewind:?}");
        assert_eq!(dump(&db), before);
    }

    #[tokio::test]
    async fn a_bad_body_deletes_the_headers_from_its_height_up() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        let (_, honest) = create_headers_ahead_of_blocks(&db, &key_manager);
        let lost = honest.fetch_chain_header(12).unwrap();
        let mut txn = DbTransaction::new();
        txn.set_lost_header_tip(lost.clone());
        db.write(txn).unwrap();
        let metadata = db.get_chain_metadata().unwrap();
        let bad = db.fetch_chain_header(7).unwrap();

        db.insert_bad_body(*bad.hash(), 7, "test".to_string()).unwrap();

        assert!(db.bad_block_exists(*bad.hash()).unwrap().0);
        assert_eq!(db.fetch_last_header().unwrap().height, 6);
        assert_eq!(db.get_chain_metadata().unwrap(), metadata);
        // Headers proven bad are not remembered, and what was remembered stays
        assert_eq!(lost_header_tip(&db), Some(lost));
    }

    #[tokio::test]
    async fn a_bad_body_deletes_no_headers_unless_it_is_ours_above_the_block_tip() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        create_headers_ahead_of_blocks(&db, &key_manager);
        let metadata = db.get_chain_metadata().unwrap();

        // Not our header at that height
        db.insert_bad_body(FixedHash::from([9u8; 32]), 7, "test".to_string())
            .unwrap();
        assert_eq!(db.fetch_last_header().unwrap().height, 10);
        // At or below the block tip
        let block = db.fetch_chain_header(4).unwrap();
        db.insert_bad_body(*block.hash(), 4, "test".to_string()).unwrap();
        assert_eq!(db.fetch_last_header().unwrap().height, 10);
        assert_eq!(db.get_chain_metadata().unwrap(), metadata);
    }

    #[tokio::test]
    async fn a_failed_reset_leaves_the_database_untouched() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        add_chain(&db, &key_manager);
        let before = dump(&db);
        let metadata = db.get_chain_metadata().unwrap();

        // Fails after the tables are dropped, before the genesis block is stored
        let mut txn = DbTransaction::new();
        txn.reset_chain_to_genesis();
        txn.set_best_block(0, FixedHash::zero(), U512::zero(), FixedHash::zero(), 0);
        assert!(db.write(txn).is_err());

        assert_eq!(dump(&db), before);
        assert_eq!(db.get_chain_metadata().unwrap(), metadata);
    }

    #[tokio::test]
    async fn an_archival_node_never_resets() {
        let db = create_db(0);
        let key_manager = KeyManager::new_random().unwrap();
        let (script_key_id, wallet_payment_address) = default_coinbase_entities(&key_manager);
        let mut prev_block = Arc::new(db.fetch_genesis_block().block().clone());
        for _ in 0..CHAIN_LEN {
            let (block, _) = create_next_block(
                &db,
                &prev_block,
                vec![],
                &key_manager,
                &script_key_id,
                &wallet_payment_address,
            );
            db.add_block(block.clone()).unwrap().result.assert_added();
            prev_block = block;
        }

        let removed = db.rewind_to_height(0).unwrap();

        assert_eq!(removed.len(), CHAIN_LEN as usize);
        // A reset would have dropped the orphans the rewind keeps
        assert_eq!(db.orphan_count().unwrap(), CHAIN_LEN as usize);
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 0);
    }

    #[tokio::test]
    async fn a_reset_drops_the_orphans() {
        let db = create_db(HORIZON);
        let key_manager = KeyManager::new_random().unwrap();
        add_chain(&db, &key_manager);
        db.rewind_to_height(CHAIN_LEN - 2).unwrap();
        assert_eq!(db.orphan_count().unwrap(), 2);
        let before = dump(&db);
        for name in ["orphans", "orphan_chain_tips", "orphan_parent_map_index"] {
            assert!(!table(&before, name).is_empty(), "{name} is empty");
        }

        // The effective horizon is now 2 blocks
        db.rewind_to_height(PRUNED_HEIGHT - 1).unwrap();

        assert_eq!(db.orphan_count().unwrap(), 0);
        let after = dump(&db);
        for name in ORPHAN_TABLES {
            assert!(table(&after, name).is_empty(), "{name} is not empty");
        }
        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 0);
    }
}

mod rewind_headers_above_the_block_tip {
    use tari_common_types::types::FixedHash;
    use tari_node_components::blocks::ChainBlock;
    use tari_utilities::ByteArray;

    use super::*;
    use crate::{
        block_specs,
        blocks::UpdateBlockAccumulatedData,
        chain_storage::{DbTransaction, HorizonStateTreeUpdate, HorizonSyncOutputCheckpoint},
        test_helpers::blockchain::create_main_chain,
    };

    /// A node with the headers of a five block chain and no blocks past genesis, holding the outputs of the blocks at
    /// `heights` as horizon sync stores them
    fn headers_with_synced_outputs(heights: &[u64]) -> (BlockchainDatabase<TempDatabase>, Vec<Arc<ChainBlock>>) {
        let source = setup();
        let (names, chain) =
            create_main_chain(&source, block_specs!(["1->GB"], ["2->1"], ["3->2"], ["4->3"], ["5->4"]));
        let blocks = names
            .iter()
            .map(|name| chain.get(name).unwrap().clone())
            .collect::<Vec<_>>();
        let db = setup();
        let mut txn = DbTransaction::new();
        for block in &blocks {
            txn.insert_chain_header(block.to_chain_header());
        }
        for block in blocks.iter().filter(|block| heights.contains(&block.height())) {
            let mut updates = Vec::new();
            for output in block.block().body.outputs() {
                txn.insert_utxo(output.clone(), *block.hash(), block.height(), 0);
                updates.push(HorizonStateTreeUpdate {
                    key: FixedHash::try_from(output.commitment.as_bytes()).unwrap(),
                    value: Some(output.smt_hash(block.height())),
                    replaces_value: false,
                });
            }
            txn.apply_horizon_state_tree_updates(updates);
        }
        db.write(txn).unwrap();
        (db, blocks)
    }

    fn set_checkpoint(db: &BlockchainDatabase<TempDatabase>, checkpoint: &ChainBlock, target: &ChainBlock) {
        let mut txn = DbTransaction::new();
        txn.set_horizon_sync_output_checkpoint(HorizonSyncOutputCheckpoint {
            checkpoint_height: checkpoint.height(),
            checkpoint_hash: *checkpoint.hash(),
            sync_target_height: target.height(),
            sync_target_hash: *target.hash(),
        });
        db.write(txn).unwrap();
    }

    fn has_its_outputs(db: &BlockchainDatabase<TempDatabase>, block: &ChainBlock) -> bool {
        db.fetch_outputs_in_block(*block.hash()).unwrap().len() == block.block().body.outputs().len()
    }

    #[test]
    fn a_rewind_removes_the_synced_outputs_under_the_headers_it_deletes() {
        let (db, blocks) = headers_with_synced_outputs(&[1, 2, 3, 4, 5]);
        set_checkpoint(&db, &blocks[3], &blocks[4]);

        db.rewind_to_hash(*blocks[1].hash()).unwrap();

        assert_eq!(db.fetch_last_header().unwrap().height, 2);
        for block in &blocks[2..] {
            assert!(db.fetch_outputs_in_block(*block.hash()).unwrap().is_empty());
        }
        assert!(blocks[..2].iter().all(|block| has_its_outputs(&db, block)));
        // The output tree holds only the outputs up to the new tip
        db.verify_horizon_sync_output_root(blocks[1].header().output_mr)
            .unwrap();
        assert!(db.fetch_horizon_sync_output_checkpoint().unwrap().is_none());
    }

    #[test]
    fn a_rewind_keeps_a_checkpoint_below_the_target() {
        let (db, blocks) = headers_with_synced_outputs(&[1]);
        set_checkpoint(&db, &blocks[0], &blocks[1]);

        db.rewind_to_hash(*blocks[1].hash()).unwrap();

        assert_eq!(db.fetch_last_header().unwrap().height, 2);
        assert!(has_its_outputs(&db, &blocks[0]));
        db.verify_horizon_sync_output_root(blocks[0].header().output_mr)
            .unwrap();
        assert!(db.fetch_horizon_sync_output_checkpoint().unwrap().is_some());
    }

    #[test]
    fn an_interrupted_rewind_leaves_every_remaining_header_with_its_outputs() {
        let (db, blocks) = headers_with_synced_outputs(&[1, 2, 3, 4, 5]);
        set_checkpoint(&db, &blocks[4], &blocks[4]);
        // A kernel under header 3 without its block data fails the write that deletes that header
        let mut txn = DbTransaction::new();
        txn.insert_kernel(blocks[2].block().body.kernels()[0].clone(), *blocks[2].hash(), 0);
        db.write(txn).unwrap();

        assert!(db.rewind_to_hash(*blocks[0].hash()).is_err());

        let tip = db.fetch_last_header().unwrap().height;
        assert!(
            (3..5).contains(&tip),
            "the rewind deletes the headers above 3 before it fails, tip {tip}"
        );
        for block in &blocks {
            if block.height() <= tip {
                assert!(has_its_outputs(&db, block));
            } else {
                assert!(db.fetch_outputs_in_block(*block.hash()).unwrap().is_empty());
            }
        }
        // The first write clears the checkpoint
        assert!(db.fetch_horizon_sync_output_checkpoint().unwrap().is_none());

        let mut txn = DbTransaction::new();
        txn.delete_all_kernerls_in_block(*blocks[2].hash());
        db.write(txn).unwrap();
        db.rewind_to_hash(*blocks[0].hash()).unwrap();

        assert_eq!(db.fetch_last_header().unwrap().height, 1);
        assert!(has_its_outputs(&db, &blocks[0]));
        for block in &blocks[1..] {
            assert!(db.fetch_outputs_in_block(*block.hash()).unwrap().is_empty());
        }
        db.verify_horizon_sync_output_root(blocks[0].header().output_mr)
            .unwrap();
    }

    #[test]
    fn deleting_block_data_above_the_block_tip_keeps_the_headers() {
        let (db, blocks) = headers_with_synced_outputs(&[]);
        // Kernel sync stores each block's kernels with its block data
        let mut txn = DbTransaction::new();
        for block in &blocks[..3] {
            let kernels = block.block().body.kernels();
            let first_position = block
                .header()
                .kernel_mmr_size
                .saturating_sub(u64::try_from(kernels.len()).unwrap());
            for (position, kernel) in (first_position..).zip(kernels) {
                txn.insert_kernel(kernel.clone(), *block.hash(), position);
            }
            txn.update_block_accumulated_data(*block.hash(), UpdateBlockAccumulatedData::default());
        }
        db.write(txn).unwrap();

        db.delete_block_data_above_block_tip().unwrap();

        assert_eq!(db.fetch_last_header().unwrap().height, 5);
        for block in &blocks {
            assert!(db.fetch_kernels_in_block(*block.hash()).unwrap().is_empty());
            assert!(db.fetch_block_accumulated_data_by_height(block.height()).is_err());
        }
        // The first block can be added on the genesis block
        let block = blocks[0].clone();
        let mut txn = DbTransaction::new();
        txn.insert_tip_block_body(block.clone()).set_best_block(
            block.height(),
            *block.hash(),
            block.accumulated_data().total_accumulated_difficulty,
            block.header().prev_hash,
            block.header().timestamp.as_u64(),
        );
        db.write(txn).unwrap();
    }

    #[test]
    fn block_data_above_the_block_tip_without_a_header_is_an_error() {
        let (db, blocks) = headers_with_synced_outputs(&[]);
        let mut txn = DbTransaction::new();
        txn.update_block_accumulated_data(*blocks[0].hash(), UpdateBlockAccumulatedData::default());
        db.write(txn).unwrap();
        let mut txn = DbTransaction::new();
        for height in (2..=5).rev() {
            txn.delete_header(height);
        }
        db.write(txn).unwrap();
        // Only a damaged database loses the header of block data it holds
        db.db_read_access().unwrap().delete_header_row_for_test(1);

        assert!(matches!(
            db.delete_block_data_above_block_tip(),
            Err(ChainStorageError::DataInconsistencyDetected { .. })
        ));
    }
}

mod read_on_requested_chain {
    use super::*;
    use crate::{
        block_specs,
        chain_storage::NotServed,
        test_helpers::blockchain::{create_chained_blocks, create_main_chain},
    };

    /// A block's data is returned only if, under the same read lock, the block and the requested end block are on the
    /// chain and the end block's body is stored, and otherwise says which of these failed
    #[test]
    fn it_returns_block_data_only_on_the_requested_chain() {
        let db = setup();
        let (_, chain) = create_main_chain(&db, block_specs!(["A->GB"], ["B->A"], ["C->B"]));
        let (_, fork) = create_chained_blocks(
            &db,
            block_specs!(["B2->GB"], ["C2->B2"]),
            chain.get("A").unwrap().clone(),
        );
        let b = chain.get("B").unwrap();
        let c = chain.get("C").unwrap();
        let b2 = fork.get("B2").unwrap();
        let c2 = fork.get("C2").unwrap();
        // D and E are stored as headers only, above the block tip C, as header sync does
        let (_, headers_only) = create_chained_blocks(&db, block_specs!(["D->GB"], ["E->D"]), c.clone());
        let d = headers_only.get("D").unwrap();
        let e = headers_only.get("E").unwrap();
        db.insert_valid_headers(vec![d.to_chain_header(), e.to_chain_header()])
            .unwrap();
        assert_eq!(db.fetch_header(5).unwrap().unwrap().hash(), *e.hash());

        let kernels = db.fetch_kernels_in_block_on_chain(2, *b.hash(), 3, *c.hash()).unwrap();
        assert_eq!(kernels.as_ref(), Ok(b.block().body.kernels()));
        let (outputs, inputs, spent) = db
            .fetch_txos_in_block_on_chain(2, *b.hash(), 3, *c.hash())
            .unwrap()
            .unwrap();
        let outputs = outputs.into_iter().map(|(output, _)| output).collect::<Vec<_>>();
        assert_eq!(&outputs, b.block().body.outputs());
        assert_eq!(&inputs, b.block().body.inputs());
        assert_eq!(spent.len(), inputs.len());

        // The block is not on the chain (its data reads as empty), the end block is not on the chain, or the end height
        // is above the header tip; or the end block (and maybe the block) is stored as a header only
        for (height, hash, end_height, end_hash, reason) in [
            (2, b2.hash(), 3, c.hash(), NotServed::NotOnChain),
            (2, b.hash(), 3, c2.hash(), NotServed::NotOnChain),
            (2, b.hash(), 6, c.hash(), NotServed::NotOnChain),
            (2, b.hash(), 5, e.hash(), NotServed::BodyNotStored),
            (4, d.hash(), 4, d.hash(), NotServed::BodyNotStored),
        ] {
            assert_eq!(
                db.fetch_kernels_in_block_on_chain(height, *hash, end_height, *end_hash)
                    .unwrap(),
                Err(reason)
            );
            assert_eq!(
                db.fetch_txos_in_block_on_chain(height, *hash, end_height, *end_hash)
                    .unwrap()
                    .unwrap_err(),
                reason
            );
        }
    }
}
