//  Copyright 2026, The Tari Project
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
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use tari_common_types::{chain_metadata::ChainMetadata, types::FixedHash};
use tari_comms::{
    connection_manager::ConnectionManagerError,
    connectivity::{ConnectivityError, ConnectivityRequester},
    peer_manager::{NodeId, PeerFeatures},
    protocol::rpc::{
        HandshakeRejectReason,
        NamedProtocolService,
        Request,
        Response,
        RpcError,
        RpcHandshakeError,
        RpcStatus,
        Streaming,
        mock::MockRpcServer,
    },
    test_utils::{
        mocks::{ConnectivityManagerMockState, create_connectivity_mock},
        node_identity::build_node_identity,
    },
};
use tari_node_components::blocks::{ChainBlock, ChainHeader};
use tari_transaction_components::transaction_components::RangeProofType;
use tari_utilities::ByteArray;
use tokio::sync::{mpsc, watch};

use super::synchronizer::{dial_failure_is_peer_caused, rpc_setup_failure_is_peer_caused};
use crate::{
    base_node::{
        chain_metadata_service::PeerChainMetadata,
        sync::{
            BlockSyncError,
            BlockSynchronizer,
            BlockchainSyncConfig,
            SyncPeer,
            mock_sync_peer::{
                MockSyncPeer,
                banned_peers,
                connect_mock_peer,
                connect_mock_peer_as,
                connect_refusing_mock_peer,
            },
            rpc::{BaseNodeSyncRpcServer, BaseNodeSyncService},
        },
    },
    blocks::UpdateBlockAccumulatedData,
    chain_storage::{BlockchainDatabase, DbTransaction, HorizonStateTreeUpdate, HorizonSyncOutputCheckpoint},
    proto,
    proto::base_node::{
        FindChainSplitRequest,
        FindChainSplitResponse,
        SyncBlocksRequest,
        SyncHeadersRequest,
        SyncKernelsRequest,
        SyncUtxosRequest,
        SyncUtxosResponse,
    },
    test_helpers::{
        BlockSpecs,
        blockchain::{
            TempDatabase,
            create_chained_blocks,
            create_chained_blocks_with_range_proof_type,
            create_main_chain,
            create_new_blockchain,
        },
    },
    validation::mocks::MockValidator,
};

/// Builds `specs` on the genesis block without adding them, and adds the header of `header_ahead` so that our header
/// chain is one block ahead of our blocks.
fn headers_ahead_of_blocks(
    specs: BlockSpecs,
    header_ahead: &str,
) -> (BlockchainDatabase<TempDatabase>, HashMap<String, Arc<ChainBlock>>) {
    let db = create_new_blockchain();
    let genesis = Arc::new(db.fetch_block(0, true).unwrap().try_into_chain_block().unwrap());
    let (_, chain) = create_chained_blocks(&db, specs, genesis);
    let block = chain.get(header_ahead).unwrap();
    let chain_header = ChainHeader::try_construct(block.header().clone(), block.accumulated_data().clone()).unwrap();
    db.insert_valid_headers(vec![chain_header]).unwrap();
    (db, chain)
}

fn claim_for(block: &ChainBlock) -> ChainMetadata {
    ChainMetadata::new(
        block.height(),
        *block.hash(),
        0,
        0,
        block.accumulated_data().total_accumulated_difficulty,
        0,
    )
    .unwrap()
}

fn short_deadline_config() -> BlockchainSyncConfig {
    BlockchainSyncConfig {
        rpc_deadline: Duration::from_secs(1),
        ..Default::default()
    }
}

async fn sync_blocks(
    db: &BlockchainDatabase<TempDatabase>,
    connectivity: ConnectivityRequester,
    config: BlockchainSyncConfig,
    sync_peers: Vec<SyncPeer>,
) -> Result<(), BlockSyncError> {
    sync_blocks_with_history(
        db,
        connectivity,
        config,
        sync_peers,
        &mut HashMap::new(),
        &mut HashMap::new(),
    )
    .await
}

async fn sync_blocks_with_history(
    db: &BlockchainDatabase<TempDatabase>,
    connectivity: ConnectivityRequester,
    config: BlockchainSyncConfig,
    mut sync_peers: Vec<SyncPeer>,
    attempts_without_block: &mut HashMap<NodeId, Vec<Instant>>,
    unavailable_peers: &mut HashMap<NodeId, Vec<Instant>>,
) -> Result<(), BlockSyncError> {
    let mut synchronizer = BlockSynchronizer::new(
        config,
        db.clone().into(),
        connectivity,
        &mut sync_peers,
        Arc::new(MockValidator::new(true)),
        attempts_without_block,
        unavailable_peers,
    );
    synchronizer.synchronize().await
}

/// A claim for `block`'s work that names a different best block, so a NotFound from the peer is not banned
fn claim_with_another_tip(block: &ChainBlock) -> ChainMetadata {
    ChainMetadata::new(
        block.height(),
        [9u8; 32].into(),
        0,
        0,
        block.accumulated_data().total_accumulated_difficulty,
        0,
    )
    .unwrap()
}

/// A peer that answers `sync_blocks` with NotFound
fn not_found_peer(db: &BlockchainDatabase<TempDatabase>) -> MockSyncPeer {
    let mut peer = MockSyncPeer::new(db, None);
    peer.sync_blocks_not_found = true;
    peer
}

#[tokio::test]
async fn a_peer_that_sends_no_block_in_time_is_banned_and_the_next_peer_is_tried() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block = chain.get("A").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut stalling = MockSyncPeer::new(&db, None);
    stalling.sync_blocks_stall = Duration::from_secs(30);
    let (stalling_peer, _stalling_server) = connect_mock_peer(&connectivity_mock, stalling, claim_for(block)).await;
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block.block().clone()];
    let (serving_peer, _serving_server) = connect_mock_peer(&connectivity_mock, serving, claim_for(block)).await;
    let config = short_deadline_config();
    let short_ban_period = config.short_ban_period;

    let timer = Instant::now();
    sync_blocks(&db, connectivity.clone(), config, vec![
        stalling_peer.clone(),
        serving_peer,
    ])
    .await
    .unwrap();
    let elapsed = timer.elapsed();

    // The budget until the first valid block is 2 x rpc_deadline
    assert!(elapsed >= Duration::from_secs(2), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(4), "{elapsed:?}");
    assert_eq!(db.get_height().unwrap(), 1);
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    let [(banned_peer, ban_duration, ban_reason)] = banned.as_slice() else {
        panic!("expected one ban, got {banned:?}");
    };
    assert_eq!(banned_peer, stalling_peer.node_id());
    assert_eq!(*ban_duration, short_ban_period);
    assert!(ban_reason.contains("did not deliver a valid block"), "{ban_reason}");
}

#[tokio::test]
async fn a_peer_whose_attempts_keep_ending_without_a_block_is_banned() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block = chain.get("A").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let peer_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let config = BlockchainSyncConfig::default();
    let short_ban_period = config.short_ban_period;
    let mut attempts_without_block = HashMap::new();

    for round in 0..3 {
        let service = not_found_peer(&db);
        let (peer, _server) = connect_mock_peer_as(
            peer_identity.clone(),
            &connectivity_mock,
            service,
            claim_with_another_tip(block),
        )
        .await;

        let err = sync_blocks_with_history(
            &db,
            connectivity.clone(),
            config.clone(),
            vec![peer],
            &mut attempts_without_block,
            &mut HashMap::new(),
        )
        .await
        .unwrap_err();

        assert!(matches!(err, BlockSyncError::NoMoreSyncPeers(_)), "{err}");
        let banned = banned_peers(connectivity.clone(), &connectivity_mock).await;
        if round < 2 {
            assert!(banned.is_empty(), "round {round}: {banned:?}");
            continue;
        }
        let [(banned_peer, ban_duration, ban_reason)] = banned.as_slice() else {
            panic!("expected one ban, got {banned:?}");
        };
        assert_eq!(banned_peer, peer_identity.node_id());
        assert_eq!(*ban_duration, short_ban_period);
        assert!(ban_reason.contains("without a block"), "{ban_reason}");
    }

    // Delivering a block resets the peer's count
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block.block().clone()];
    let (peer, _server) =
        connect_mock_peer_as(peer_identity.clone(), &connectivity_mock, serving, claim_for(block)).await;
    sync_blocks_with_history(
        &db,
        connectivity,
        config,
        vec![peer],
        &mut attempts_without_block,
        &mut HashMap::new(),
    )
    .await
    .unwrap();
    assert!(!attempts_without_block.contains_key(peer_identity.node_id()));
}

#[tokio::test]
async fn a_peer_whose_recent_attempts_ended_without_a_block_is_tried_after_the_others() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block = chain.get("A").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut stalling = MockSyncPeer::new(&db, None);
    stalling.sync_blocks_stall = Duration::from_secs(30);
    let (stalling_peer, _stalling_server) = connect_mock_peer(&connectivity_mock, stalling, claim_for(block)).await;
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block.block().clone()];
    let (serving_peer, _serving_server) = connect_mock_peer(&connectivity_mock, serving, claim_for(block)).await;
    let mut attempts_without_block = HashMap::new();
    attempts_without_block.insert(stalling_peer.node_id().clone(), vec![Instant::now()]);

    let timer = Instant::now();
    sync_blocks_with_history(
        &db,
        connectivity.clone(),
        short_deadline_config(),
        vec![stalling_peer, serving_peer],
        &mut attempts_without_block,
        &mut HashMap::new(),
    )
    .await
    .unwrap();

    // The stalling peer is listed first but tried last, so it is never reached
    assert!(timer.elapsed() < Duration::from_secs(1), "{:?}", timer.elapsed());
    assert_eq!(db.get_height().unwrap(), 1);
    assert!(banned_peers(connectivity, &connectivity_mock).await.is_empty());
}

#[tokio::test]
async fn a_busy_peer_is_recorded_as_unavailable_without_a_ban() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block = chain.get("A").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut busy = MockSyncPeer::new(&db, None);
    busy.busy = true;
    let (busy_peer, _busy_server) = connect_mock_peer(&connectivity_mock, busy, claim_for(block)).await;
    let busy_node_id = busy_peer.node_id().clone();
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block.block().clone()];
    let (serving_peer, _serving_server) = connect_mock_peer(&connectivity_mock, serving, claim_for(block)).await;
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();

    sync_blocks_with_history(
        &db,
        connectivity.clone(),
        BlockchainSyncConfig::default(),
        vec![busy_peer, serving_peer],
        &mut attempts_without_block,
        &mut unavailable_peers,
    )
    .await
    .unwrap();

    assert_eq!(db.get_height().unwrap(), 1);
    assert!(unavailable_peers.contains_key(&busy_node_id), "{unavailable_peers:?}");
    assert!(attempts_without_block.is_empty(), "{attempts_without_block:?}");
    assert!(banned_peers(connectivity, &connectivity_mock).await.is_empty());
}

#[tokio::test]
async fn a_peer_that_refuses_the_session_is_not_recorded_or_banned() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block = chain.get("A").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let (refusing_peer, _refusing_server) =
        connect_refusing_mock_peer(&connectivity_mock, MockSyncPeer::new(&db, None), claim_for(block)).await;
    let refusing_node_id = refusing_peer.node_id().clone();
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block.block().clone()];
    let (serving_peer, _serving_server) = connect_mock_peer(&connectivity_mock, serving, claim_for(block)).await;
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();

    sync_blocks_with_history(
        &db,
        connectivity.clone(),
        BlockchainSyncConfig::default(),
        vec![refusing_peer, serving_peer],
        &mut attempts_without_block,
        &mut unavailable_peers,
    )
    .await
    .unwrap();

    assert_eq!(db.get_height().unwrap(), 1);
    // A third party can make an honest peer refuse sessions, so the refusal must not demote it
    assert!(
        !unavailable_peers.contains_key(&refusing_node_id),
        "{unavailable_peers:?}"
    );
    assert!(attempts_without_block.is_empty(), "{attempts_without_block:?}");
    assert!(banned_peers(connectivity, &connectivity_mock).await.is_empty());
}

#[tokio::test]
async fn a_recently_unavailable_peer_is_tried_after_the_others() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block = chain.get("A").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut stalling = MockSyncPeer::new(&db, None);
    stalling.sync_blocks_stall = Duration::from_secs(30);
    let (stalling_peer, _stalling_server) = connect_mock_peer(&connectivity_mock, stalling, claim_for(block)).await;
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block.block().clone()];
    let (serving_peer, _serving_server) = connect_mock_peer(&connectivity_mock, serving, claim_for(block)).await;
    let mut unavailable_peers = HashMap::new();
    unavailable_peers.insert(stalling_peer.node_id().clone(), vec![Instant::now()]);

    let timer = Instant::now();
    sync_blocks_with_history(
        &db,
        connectivity.clone(),
        short_deadline_config(),
        vec![stalling_peer, serving_peer],
        &mut HashMap::new(),
        &mut unavailable_peers,
    )
    .await
    .unwrap();

    // The stalling peer is listed first but tried last, so it is never reached
    assert!(timer.elapsed() < Duration::from_secs(1), "{:?}", timer.elapsed());
    assert_eq!(db.get_height().unwrap(), 1);
    assert!(banned_peers(connectivity, &connectivity_mock).await.is_empty());
}

#[tokio::test]
async fn a_failure_on_our_side_is_not_recorded_against_the_peer() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block = chain.get("A").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    // The block is stored locally while the peer serves it, so storing it again fails on our side
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block.block().clone()];
    serving.blocks_to_add = vec![block.clone()];
    let (peer, _server) = connect_mock_peer(&connectivity_mock, serving, claim_for(block)).await;
    let mut attempts_without_block = HashMap::new();

    let err = sync_blocks_with_history(
        &db,
        connectivity.clone(),
        BlockchainSyncConfig::default(),
        vec![peer],
        &mut attempts_without_block,
        &mut HashMap::new(),
    )
    .await
    .unwrap_err();

    assert!(matches!(err, BlockSyncError::NoMoreSyncPeers(_)), "{err}");
    assert!(attempts_without_block.is_empty(), "{attempts_without_block:?}");
    assert!(banned_peers(connectivity, &connectivity_mock).await.is_empty());
}

#[tokio::test]
async fn not_found_from_a_peer_whose_claim_is_below_our_header_tip_is_not_recorded() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block = chain.get("A").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    // The peer claims only as much work as our best block, which is less than our header tip
    let local = db.get_chain_metadata().unwrap();
    assert!(local.accumulated_difficulty() < block.accumulated_data().total_accumulated_difficulty);
    let claim = ChainMetadata::new(1, [9u8; 32].into(), 0, 0, local.accumulated_difficulty(), 0).unwrap();
    let (peer, _server) = connect_mock_peer(&connectivity_mock, not_found_peer(&db), claim).await;
    let mut attempts_without_block = HashMap::new();

    let err = sync_blocks_with_history(
        &db,
        connectivity.clone(),
        BlockchainSyncConfig::default(),
        vec![peer],
        &mut attempts_without_block,
        &mut HashMap::new(),
    )
    .await
    .unwrap_err();

    assert!(matches!(err, BlockSyncError::NoMoreSyncPeers(_)), "{err}");
    assert!(attempts_without_block.is_empty(), "{attempts_without_block:?}");
    assert!(banned_peers(connectivity, &connectivity_mock).await.is_empty());
}

/// Builds blocks A and B as another node's main chain, and adds only their headers to a new database, so that our
/// header tip is two blocks ahead of our blocks. B is built once A is that node's tip: the test helpers only get a
/// block's MMR roots right when its parent is the tip.
fn two_headers_ahead_of_blocks() -> (BlockchainDatabase<TempDatabase>, Arc<ChainBlock>, Arc<ChainBlock>) {
    let other_node = create_new_blockchain();
    let (_, chain) = create_main_chain(&other_node, block_specs!(["A->GB"]));
    let block_a = chain.get("A").unwrap().clone();
    // "GB" names the root of the chain being built, here A
    let (_, chain) = create_chained_blocks(&other_node, block_specs!(["B->GB"]), block_a.clone());
    let block_b = chain.get("B").unwrap().clone();
    let db = create_new_blockchain();
    let headers = [&block_a, &block_b]
        .into_iter()
        .map(|block| ChainHeader::try_construct(block.header().clone(), block.accumulated_data().clone()).unwrap())
        .collect();
    db.insert_valid_headers(headers).unwrap();
    (db, block_a, block_b)
}

#[tokio::test]
async fn an_honest_peer_with_a_stronger_claim_than_our_header_tip_that_supplies_all_requested_blocks_is_not_banned() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"], ["B->A"]), "A");
    let block_a = chain.get("A").unwrap();
    let block_b = chain.get("B").unwrap();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block_a.block().clone()];
    let (peer, _server) = connect_mock_peer(&connectivity_mock, serving, claim_for(block_b)).await;

    sync_blocks(&db, connectivity.clone(), BlockchainSyncConfig::default(), vec![peer])
        .await
        .unwrap();

    assert_eq!(db.get_height().unwrap(), 1);
    assert!(banned_peers(connectivity, &connectivity_mock).await.is_empty());
}

#[tokio::test]
async fn a_peer_that_stops_before_our_header_tip_does_not_complete_block_sync_early() {
    let (db, block_a, _) = two_headers_ahead_of_blocks();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut partial = MockSyncPeer::new(&db, None);
    partial.blocks_to_serve = vec![block_a.block().clone()];
    let (partial_peer, _partial_server) = connect_mock_peer(&connectivity_mock, partial, claim_for(&block_a)).await;

    let err = sync_blocks(&db, connectivity.clone(), BlockchainSyncConfig::default(), vec![
        partial_peer.clone(),
    ])
    .await
    .unwrap_err();

    assert!(matches!(err, BlockSyncError::NoMoreSyncPeers(_)), "{err}");
    assert_eq!(db.get_height().unwrap(), 1);
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    let [(banned_peer, _, _)] = banned.as_slice() else {
        panic!("expected one ban, got {banned:?}");
    };
    assert_eq!(banned_peer, partial_peer.node_id());
}

#[tokio::test]
async fn a_peer_with_a_stronger_claim_that_stops_below_our_header_tip_is_banned_and_the_next_peer_completes() {
    let (db, block_a, block_b) = two_headers_ahead_of_blocks();
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut partial = MockSyncPeer::new(&db, None);
    partial.blocks_to_serve = vec![block_a.block().clone()];
    let b_difficulty = block_b.accumulated_data().total_accumulated_difficulty;
    let beyond_b = ChainMetadata::new(3, [9u8; 32].into(), 0, 0, b_difficulty + 1, 0).unwrap();
    let (partial_peer, _partial_server) = connect_mock_peer(&connectivity_mock, partial, beyond_b).await;
    // The mock serves its blocks whatever the requested start, so this peer only has what is left after A
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block_b.block().clone()];
    let (serving_peer, _serving_server) = connect_mock_peer(&connectivity_mock, serving, claim_for(&block_b)).await;
    let config = BlockchainSyncConfig::default();
    let short_ban_period = config.short_ban_period;

    sync_blocks(&db, connectivity.clone(), config, vec![
        partial_peer.clone(),
        serving_peer,
    ])
    .await
    .unwrap();

    assert_eq!(db.get_height().unwrap(), 2);
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    let [(banned_peer, ban_duration, ban_reason)] = banned.as_slice() else {
        panic!("expected one ban, got {banned:?}");
    };
    assert_eq!(banned_peer, partial_peer.node_id());
    assert_eq!(*ban_duration, short_ban_period);
    assert!(
        ban_reason.contains("did not supply all the requested blocks"),
        "{ban_reason}"
    );
}

/// Stores `block`'s kernels, block data and outputs under its header, as a horizon sync that failed after its kernel
/// sync and an output tranche leaves them
fn store_horizon_sync_leftovers(db: &BlockchainDatabase<TempDatabase>, block: &ChainBlock) {
    let mut txn = DbTransaction::new();
    let kernels = block.block().body.kernels();
    let first_position = block
        .header()
        .kernel_mmr_size
        .saturating_sub(u64::try_from(kernels.len()).unwrap());
    for (position, kernel) in (first_position..).zip(kernels) {
        txn.insert_kernel(kernel.clone(), *block.hash(), position);
    }
    txn.update_block_accumulated_data(*block.hash(), UpdateBlockAccumulatedData::default());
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
    db.write(txn).unwrap();
}

/// What a failed horizon sync left under our headers is removed before block sync from genesis, which then adds the
/// blocks it was left under
#[tokio::test]
async fn block_sync_from_genesis_removes_what_a_failed_horizon_sync_left() {
    let (db, block_a, block_b) = two_headers_ahead_of_blocks();
    store_horizon_sync_leftovers(&db, &block_a);
    store_horizon_sync_leftovers(&db, &block_b);
    let mut txn = DbTransaction::new();
    txn.set_horizon_sync_output_checkpoint(HorizonSyncOutputCheckpoint {
        checkpoint_height: block_a.height(),
        checkpoint_hash: *block_a.hash(),
        sync_target_height: block_b.height(),
        sync_target_hash: *block_b.hash(),
    });
    db.write(txn).unwrap();

    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block_a.block().clone(), block_b.block().clone()];
    let (peer, _server) = connect_mock_peer(&connectivity_mock, serving, claim_for(&block_b)).await;

    sync_blocks(&db, connectivity, BlockchainSyncConfig::default(), vec![peer])
        .await
        .unwrap();

    assert_eq!(db.get_height().unwrap(), 2);
    assert!(db.fetch_horizon_sync_output_checkpoint().unwrap().is_none());
    db.verify_horizon_sync_output_root(block_b.header().output_mr).unwrap();
}

/// A checkpoint whose tranches stored no outputs is cleared before block sync from genesis too
#[tokio::test]
async fn block_sync_from_genesis_clears_a_checkpoint_left_with_genesis_output_state() {
    let (db, chain) = headers_ahead_of_blocks(block_specs!(["A->GB"]), "A");
    let block_a = chain.get("A").unwrap();
    let mut txn = DbTransaction::new();
    txn.set_horizon_sync_output_checkpoint(HorizonSyncOutputCheckpoint {
        checkpoint_height: block_a.height(),
        checkpoint_hash: *block_a.hash(),
        sync_target_height: block_a.height(),
        sync_target_hash: *block_a.hash(),
    });
    db.write(txn).unwrap();
    assert!(db.output_state_is_genesis().unwrap());

    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let mut serving = MockSyncPeer::new(&db, None);
    serving.blocks_to_serve = vec![block_a.block().clone()];
    let (peer, _server) = connect_mock_peer(&connectivity_mock, serving, claim_for(block_a)).await;

    sync_blocks(&db, connectivity, BlockchainSyncConfig::default(), vec![peer])
        .await
        .unwrap();

    assert_eq!(db.get_height().unwrap(), 1);
    assert!(db.fetch_horizon_sync_output_checkpoint().unwrap().is_none());
}

#[test]
fn only_failures_the_peer_caused_are_recorded() {
    let busy = [
        RpcError::HandshakeError(RpcHandshakeError::Rejected(
            HandshakeRejectReason::NoServerSessionsAvailable("full"),
        )),
        RpcError::HandshakeError(RpcHandshakeError::Rejected(
            HandshakeRejectReason::NoClientSessionsAvailable("full"),
        )),
    ];
    for err in busy {
        assert!(!rpc_setup_failure_is_peer_caused(&err), "{err}");
    }
    assert!(rpc_setup_failure_is_peer_caused(&RpcError::ReplyTimeout));

    let our_ban =
        BlockSyncError::ConnectivityError(ConnectivityError::ConnectionFailed(ConnectionManagerError::PeerBanned));
    assert!(!dial_failure_is_peer_caused(&our_ban));
    let unreachable = BlockSyncError::ConnectivityError(ConnectivityError::ConnectionFailed(
        ConnectionManagerError::DialConnectFailedAllAddresses,
    ));
    assert!(dial_failure_is_peer_caused(&unreachable));
}

/// Our node holds the stronger fork F2..F4 as orphans before it has the body of H1, the block F2 builds on. Header
/// sync then fetches H1..H3 and block sync commits H1 and H2, so F2 hangs off a synced block that is not the tip.
/// With `sync_the_rest`, block sync later commits H3 as well.
#[allow(clippy::too_many_lines)]
async fn swap_after_block_sync_reorgs_onto_orphans_held_on_a_synced_block(sync_the_rest: bool) {
    use tari_common::configuration::Network;
    use tari_transaction_components::crypto_factories::CryptoFactories;

    use crate::{
        base_node::sync::HeaderSynchronizer,
        chain_storage::{BlockAddResult, Validators},
        consensus::BaseNodeConsensusManager,
        proof_of_work::randomx_factory::RandomXFactory,
        proto::base_node::FindChainSplitResponse,
        test_helpers::blockchain::create_store_with_consensus_and_validators,
        validation::{
            DifficultyCalculator,
            block_body::{BlockBodyFullValidator, BlockBodyInternalConsistencyValidator},
            header::HeaderFullValidator,
        },
    };

    fn mine_next_on_tip(peer_db: &BlockchainDatabase<TempDatabase>, parent: &Arc<ChainBlock>) -> Arc<ChainBlock> {
        let (_, chain) = create_chained_blocks(peer_db, block_specs!(["NEXT->GB"]), parent.clone());
        let block = chain.get("NEXT").unwrap().clone();
        assert!(matches!(
            peer_db.add_block(block.to_arc_block()).unwrap().result,
            BlockAddResult::Ok(_)
        ));
        block
    }

    let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
    let make_db = || {
        let validators = Validators::new(
            BlockBodyFullValidator::new(rules.clone(), true),
            HeaderFullValidator::new(
                rules.clone(),
                DifficultyCalculator::new(rules.clone(), RandomXFactory::default()),
            ),
            BlockBodyInternalConsistencyValidator::new(rules.clone(), true, CryptoFactories::default()),
        );
        create_store_with_consensus_and_validators(rules.clone(), validators)
    };
    let db = make_db();
    let peer_a = make_db();
    let peer_b = make_db();

    let gb_a = Arc::new(peer_a.fetch_block(0, true).unwrap().try_into_chain_block().unwrap());
    let h1 = mine_next_on_tip(&peer_a, &gb_a);
    let h2 = mine_next_on_tip(&peer_a, &h1);
    let h3 = mine_next_on_tip(&peer_a, &h2);

    assert!(matches!(
        peer_b.add_block(h1.to_arc_block()).unwrap().result,
        BlockAddResult::Ok(_)
    ));
    let f2 = mine_next_on_tip(&peer_b, &h1);
    let f3 = mine_next_on_tip(&peer_b, &f2);
    let f4 = mine_next_on_tip(&peer_b, &f3);
    assert!(f4.accumulated_data().total_accumulated_difficulty > h3.accumulated_data().total_accumulated_difficulty);

    for block in [&f2, &f3, &f4] {
        assert!(matches!(
            db.add_block(block.to_arc_block()).unwrap().result,
            BlockAddResult::OrphanBlock
        ));
    }

    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let split_reply = FindChainSplitResponse {
        headers: vec![
            h1.header().clone().into(),
            h2.header().clone().into(),
            h3.header().clone().into(),
        ],
        fork_hash_index: 0,
    };
    let header_mock = MockSyncPeer::new(&db, Some(split_reply));
    let h3_claim = ChainMetadata::new(
        h3.height(),
        *h3.hash(),
        0,
        0,
        h3.accumulated_data().total_accumulated_difficulty,
        h3.header().timestamp.as_u64(),
    )
    .unwrap();
    let (header_peer, _header_server) = connect_mock_peer(&connectivity_mock, header_mock, h3_claim.clone()).await;
    let mut header_peers = vec![header_peer];
    let mut chain_changes = HashMap::new();
    let mut unavailable_peers = HashMap::new();
    let local_metadata = db.get_chain_metadata().unwrap();
    let mut header_synchronizer = HeaderSynchronizer::new(
        BlockchainSyncConfig::default(),
        db.clone().into(),
        rules.clone(),
        connectivity.clone(),
        &mut header_peers,
        RandomXFactory::default(),
        local_metadata,
        &mut chain_changes,
        &mut unavailable_peers,
    );
    header_synchronizer.synchronize().await.unwrap();
    assert_eq!(db.fetch_last_chain_header().unwrap().height(), 3);

    let mut partial = MockSyncPeer::new(&db, None);
    partial.blocks_to_serve = vec![h1.block().clone(), h2.block().clone()];
    let (partial_peer, _partial_server) = connect_mock_peer(&connectivity_mock, partial, h3_claim.clone()).await;
    let mut sync_peers = vec![partial_peer];
    let mut attempts_without_block = HashMap::new();
    let mut synchronizer = BlockSynchronizer::new(
        BlockchainSyncConfig::default(),
        db.clone().into(),
        connectivity.clone(),
        &mut sync_peers,
        Arc::new(BlockBodyFullValidator::new(rules.clone(), true)),
        &mut attempts_without_block,
        &mut unavailable_peers,
    );
    let err = synchronizer.synchronize().await.unwrap_err();
    assert!(matches!(err, BlockSyncError::NoMoreSyncPeers(_)), "{err}");
    assert_eq!(db.get_height().unwrap(), 2);

    let mut _rest_server = None;
    if sync_the_rest {
        let mut rest = MockSyncPeer::new(&db, None);
        rest.blocks_to_serve = vec![h3.block().clone()];
        let (rest_peer, rest_server) = connect_mock_peer(&connectivity_mock, rest, h3_claim).await;
        _rest_server = Some(rest_server);
        let mut sync_peers = vec![rest_peer];
        let mut synchronizer = BlockSynchronizer::new(
            BlockchainSyncConfig::default(),
            db.clone().into(),
            connectivity,
            &mut sync_peers,
            Arc::new(BlockBodyFullValidator::new(rules, true)),
            &mut attempts_without_block,
            &mut unavailable_peers,
        );
        synchronizer.synchronize().await.unwrap();
        assert_eq!(db.get_height().unwrap(), 3);
    }

    db.swap_to_highest_pow_chain().unwrap();

    assert_eq!(*db.get_chain_metadata().unwrap().best_block_hash(), *f4.hash());
    for (height, block) in [(2, &f2), (3, &f3), (4, &f4)] {
        assert_eq!(db.fetch_header(height).unwrap().unwrap().hash(), *block.hash());
        assert!(
            db.fetch_orphan(*block.hash()).is_err(),
            "#{height} must not be an orphan"
        );
    }
}

#[tokio::test]
async fn swap_after_partial_block_sync_reorgs_onto_orphans_held_on_a_synced_block() {
    swap_after_block_sync_reorgs_onto_orphans_held_on_a_synced_block(false).await;
}

#[tokio::test]
async fn swap_after_full_block_sync_reorgs_onto_orphans_held_on_a_synced_block() {
    swap_after_block_sync_reorgs_onto_orphans_held_on_a_synced_block(true).await;
}

/// Builds a `count`-block main chain using `RevealedValue` range proofs on a scratch node and inserts only the valid
/// headers into a fresh local database so block sync can stream and validate slices across multiple rounds.
fn chain_headers_ahead_of_blocks(count: usize) -> (BlockchainDatabase<TempDatabase>, Vec<Arc<ChainBlock>>) {
    let other_node = create_new_blockchain();
    let mut prev = Arc::new(other_node.fetch_block(0, true).unwrap().try_into_chain_block().unwrap());
    let mut chain_blocks = Vec::with_capacity(count);
    for _ in 0..count {
        let (_, map) = create_chained_blocks_with_range_proof_type(
            &other_node,
            block_specs!(["N->GB"]),
            prev,
            Some(RangeProofType::RevealedValue),
        );
        let next = map.get("N").unwrap().clone();
        other_node.add_block(next.to_arc_block()).unwrap();
        chain_blocks.push(next.clone());
        prev = next;
    }

    let db = create_new_blockchain();
    let headers = chain_blocks
        .iter()
        .map(|block| ChainHeader::try_construct(block.header().clone(), block.accumulated_data().clone()).unwrap())
        .collect();
    db.insert_valid_headers(headers).unwrap();
    (db, chain_blocks)
}

struct StreamingChainPeer {
    genesis_hash: Vec<u8>,
    chain: Vec<Arc<ChainBlock>>,
    per_block_delay: Duration,
    empty_body_from_height: Option<u64>,
    stored_height_rx: Option<watch::Receiver<u64>>,
}

impl StreamingChainPeer {
    fn new(genesis_hash: Vec<u8>, chain: Vec<Arc<ChainBlock>>, per_block_delay: Duration) -> Self {
        Self {
            genesis_hash,
            chain,
            per_block_delay,
            empty_body_from_height: None,
            stored_height_rx: None,
        }
    }

    fn with_empty_body_from(mut self, height: u64) -> Self {
        self.empty_body_from_height = Some(height);
        self
    }

    fn with_stored_height_gate(mut self, stored_height_rx: watch::Receiver<u64>) -> Self {
        self.stored_height_rx = Some(stored_height_rx);
        self
    }
}

async fn wait_until_height_stored(
    stored_height_rx: &mut watch::Receiver<u64>,
    target_height: u64,
    tx: &mpsc::Sender<Result<proto::base_node::BlockBodyResponse, RpcStatus>>,
) -> bool {
    loop {
        let current = *stored_height_rx.borrow_and_update();
        if current >= target_height {
            return true;
        }
        tokio::select! {
            _ = tx.closed() => return false,
            res = stored_height_rx.changed() => {
                if res.is_err() {
                    return false;
                }
            },
        }
    }
}

#[tari_comms::async_trait]
impl BaseNodeSyncService for StreamingChainPeer {
    async fn sync_blocks(
        &self,
        request: Request<SyncBlocksRequest>,
    ) -> Result<Streaming<proto::base_node::BlockBodyResponse>, RpcStatus> {
        let message = request.into_message();
        let start_idx = if message.start_hash == self.genesis_hash {
            0
        } else {
            self.chain
                .iter()
                .position(|b| b.hash().as_slice() == message.start_hash.as_slice())
                .map(|i| i.saturating_add(1))
                .ok_or_else(|| RpcStatus::not_found("start hash not found"))?
        };
        let end_idx = self
            .chain
            .iter()
            .position(|b| b.hash().as_slice() == message.end_hash.as_slice())
            .ok_or_else(|| RpcStatus::not_found("end hash not found"))?;
        let slice = self
            .chain
            .get(start_idx..=end_idx)
            .ok_or_else(|| RpcStatus::bad_request("start after end"))?
            .to_vec();
        let delay = self.per_block_delay;
        let empty_body_from_height = self.empty_body_from_height;
        let mut stored_height_rx = self.stored_height_rx.clone();
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let mut prev_sent_height = None;
            for block in slice {
                if let (Some(prev_height), Some(height_rx)) = (prev_sent_height, stored_height_rx.as_mut()) &&
                    !wait_until_height_stored(height_rx, prev_height, &tx).await
                {
                    break;
                }
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let block_height = block.height();
                let mut response = proto::base_node::BlockBodyResponse::try_from(block.block().clone()).unwrap();
                if empty_body_from_height.is_some_and(|h| block_height >= h) {
                    response.body = None;
                }
                if tx.send(Ok(response)).await.is_err() {
                    break;
                }
                prev_sent_height = Some(block_height);
            }
        });
        Ok(Streaming::new(rx))
    }

    async fn sync_headers(
        &self,
        _: Request<SyncHeadersRequest>,
    ) -> Result<Streaming<proto::core::BlockHeader>, RpcStatus> {
        Err(RpcStatus::not_implemented("mock"))
    }

    async fn get_header_by_height(&self, _: Request<u64>) -> Result<Response<proto::core::BlockHeader>, RpcStatus> {
        Err(RpcStatus::not_implemented("mock"))
    }

    async fn find_chain_split(
        &self,
        _: Request<FindChainSplitRequest>,
    ) -> Result<Response<FindChainSplitResponse>, RpcStatus> {
        Err(RpcStatus::not_implemented("mock"))
    }

    async fn get_chain_metadata(&self, _: Request<()>) -> Result<Response<proto::base_node::ChainMetadata>, RpcStatus> {
        Err(RpcStatus::not_implemented("mock"))
    }

    async fn sync_kernels(
        &self,
        _: Request<SyncKernelsRequest>,
    ) -> Result<Streaming<proto::types::TransactionKernel>, RpcStatus> {
        Err(RpcStatus::not_implemented("mock"))
    }

    async fn sync_utxos(&self, _: Request<SyncUtxosRequest>) -> Result<Streaming<SyncUtxosResponse>, RpcStatus> {
        Err(RpcStatus::not_implemented("mock"))
    }
}

async fn connect_streaming_peer(
    connectivity_mock: &ConnectivityManagerMockState,
    service: StreamingChainPeer,
    claim: ChainMetadata,
) -> (SyncPeer, MockRpcServer<BaseNodeSyncRpcServer<StreamingChainPeer>>) {
    let peer_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let server = BaseNodeSyncRpcServer::new(service);
    let protocol_name = server.as_protocol_name();
    let mut mock_server = MockRpcServer::new(server, peer_identity.clone());
    mock_server.serve();
    let conn = mock_server
        .create_connection(peer_identity.to_peer(), protocol_name.into())
        .await;
    connectivity_mock.add_active_connection(conn).await;
    let sync_peer = SyncPeer::from(PeerChainMetadata::new(peer_identity.node_id().clone(), claim, None));
    (sync_peer, mock_server)
}

#[tokio::test]
async fn only_completing_slow_peer_avoids_short_ban_after_latency_backoff() {
    let (db, chain_blocks) = chain_headers_ahead_of_blocks(15);
    let genesis_hash = db.fetch_chain_header(0).unwrap().hash().to_vec();
    let tip_claim = claim_for(chain_blocks.last().unwrap());
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();

    let (peer_a, _server_a) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash.clone(), chain_blocks.clone(), Duration::from_millis(20)),
        tip_claim.clone(),
    )
    .await;
    let (peer_b, _server_b) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash, chain_blocks, Duration::from_millis(20)),
        tip_claim,
    )
    .await;

    let peer_a_id = peer_a.node_id().clone();
    let peer_b_id = peer_b.node_id().clone();

    // Round 1 exceeds `initial_max_sync_latency` (1ms) on both peers after 5 blocks each (reaching height 10);
    // backoff raises `max_latency` by 2s without banning either peer, and Round 2 streams the final 5 blocks to 15
    // on `peer_a`. Only `peer_a` avoids its deferred short ban; `peer_b` is still short-banned.
    let config = BlockchainSyncConfig {
        initial_max_sync_latency: Duration::from_millis(1),
        max_latency_increase: Duration::from_secs(2),
        ..Default::default()
    };
    let short_ban_period = config.short_ban_period;
    let mut sync_peers = vec![peer_a, peer_b];
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();
    let mut synchronizer = BlockSynchronizer::new(
        config,
        db.clone().into(),
        connectivity.clone(),
        &mut sync_peers,
        Arc::new(MockValidator::new(true)),
        &mut attempts_without_block,
        &mut unavailable_peers,
    );
    synchronizer.synchronize().await.unwrap();

    assert_eq!(db.get_height().unwrap(), 15);
    assert_eq!(sync_peers.len(), 1);
    assert_eq!(sync_peers.first().map(SyncPeer::node_id), Some(&peer_a_id));
    for peer in &sync_peers {
        assert!(!peer.connection().unwrap().is_strong());
    }
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    let [(banned_peer, ban_duration, ban_reason)] = banned.as_slice() else {
        panic!("expected unretried round-1 slow peer to receive a short ban, got {banned:?}");
    };
    assert_eq!(*banned_peer, peer_b_id);
    assert_eq!(*ban_duration, short_ban_period);
    assert!(
        ban_reason.contains("exceeded maximum permitted sync latency"),
        "{ban_reason}"
    );
}

#[tokio::test]
async fn single_slow_peer_is_short_banned_when_latency_backoff_aborts() {
    // A single slow peer (`sync_peers.len() < 2`) aborts latency backoff immediately and receives its deferred short
    // ban.
    let (db_single, chain_single) = chain_headers_ahead_of_blocks(6);
    let genesis_hash_single = db_single.fetch_chain_header(0).unwrap().hash().to_vec();
    let tip_single_claim = claim_for(chain_single.last().unwrap());
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let (stored_height_tx, stored_height_rx) = watch::channel(0u64);

    let (slow_single, _server_single) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash_single, chain_single, Duration::from_millis(15))
            .with_stored_height_gate(stored_height_rx),
        tip_single_claim,
    )
    .await;
    let single_node_id = slow_single.node_id().clone();
    let config = BlockchainSyncConfig {
        initial_max_sync_latency: Duration::from_micros(100),
        max_latency_increase: Duration::from_micros(100),
        ..Default::default()
    };
    let short_ban_period = config.short_ban_period;
    let mut single_peers = vec![slow_single];
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();
    let mut synchronizer = BlockSynchronizer::new(
        config,
        db_single.clone().into(),
        connectivity.clone(),
        &mut single_peers,
        Arc::new(MockValidator::new(true)),
        &mut attempts_without_block,
        &mut unavailable_peers,
    );
    synchronizer.on_progress(move |block, _tip_height, _peer| {
        stored_height_tx.send_replace(block.height());
    });
    let err = synchronizer.synchronize().await.unwrap_err();
    assert!(matches!(err, BlockSyncError::AllSyncPeersExceedLatency), "{err}");
    assert!(single_peers.is_empty());
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    let [(banned_peer, ban_duration, ban_reason)] = banned.as_slice() else {
        panic!("expected one short ban on <2 slow-peer abort, got {banned:?}");
    };
    assert_eq!(*banned_peer, single_node_id);
    assert_eq!(*ban_duration, short_ban_period);
    assert!(
        ban_reason.contains("exceeded maximum permitted sync latency"),
        "{ban_reason}"
    );
}

#[tokio::test]
async fn slow_peers_are_short_banned_when_latency_backoff_aborts() {
    // Two slow peers exhausting all `MAX_LATENCY_INCREASES` (5 increases = 6 rounds) both receive deferred short bans
    // when backoff gives up. Pace each streamed block until the previous block is stored so a busy CI runner cannot
    // drain pre-buffered blocks with near-zero measured gaps.
    let (db_pair, chain_pair) = chain_headers_ahead_of_blocks(62);
    let genesis_hash_pair = db_pair.fetch_chain_header(0).unwrap().hash().to_vec();
    let tip_pair_claim = claim_for(chain_pair.last().unwrap());
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();
    let (stored_height_tx, stored_height_rx) = watch::channel(0u64);

    let (slow_a, _server_a) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash_pair.clone(), chain_pair.clone(), Duration::from_millis(10))
            .with_stored_height_gate(stored_height_rx.clone()),
        tip_pair_claim.clone(),
    )
    .await;
    let (slow_b, _server_b) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash_pair, chain_pair, Duration::from_millis(10))
            .with_stored_height_gate(stored_height_rx),
        tip_pair_claim,
    )
    .await;
    let slow_a_id = slow_a.node_id().clone();
    let slow_b_id = slow_b.node_id().clone();
    let config = BlockchainSyncConfig {
        initial_max_sync_latency: Duration::from_micros(100),
        max_latency_increase: Duration::from_micros(100),
        ..Default::default()
    };
    let short_ban_period = config.short_ban_period;
    let mut pair_peers = vec![slow_a, slow_b];
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();
    let mut synchronizer = BlockSynchronizer::new(
        config,
        db_pair.clone().into(),
        connectivity.clone(),
        &mut pair_peers,
        Arc::new(MockValidator::new(true)),
        &mut attempts_without_block,
        &mut unavailable_peers,
    );
    synchronizer.on_progress(move |block, _tip_height, _peer| {
        stored_height_tx.send_replace(block.height());
    });
    let err = synchronizer.synchronize().await.unwrap_err();
    assert!(matches!(err, BlockSyncError::AllSyncPeersExceedLatency), "{err}");
    let synced_height = db_pair.get_height().unwrap();
    assert!(
        (1..62).contains(&synced_height),
        "expected partial progress below tip 62 before backoff abort, got {synced_height}"
    );
    assert!(pair_peers.is_empty());
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    assert_eq!(banned.len(), 2, "{banned:?}");
    assert!(
        banned
            .iter()
            .any(|(id, dur, _)| *id == slow_a_id && *dur == short_ban_period)
    );
    assert!(
        banned
            .iter()
            .any(|(id, dur, _)| *id == slow_b_id && *dur == short_ban_period)
    );
}

#[tokio::test]
async fn slow_peer_is_short_banned_when_fast_peer_completes_round() {
    let (db, chain_blocks) = chain_headers_ahead_of_blocks(12);
    let genesis_hash = db.fetch_chain_header(0).unwrap().hash().to_vec();
    let tip_claim = claim_for(chain_blocks.last().unwrap());
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();

    let (slow_peer, _slow_server) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash.clone(), chain_blocks.clone(), Duration::from_millis(150)),
        tip_claim.clone(),
    )
    .await;
    let (fast_peer, _fast_server) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash, chain_blocks, Duration::ZERO),
        tip_claim,
    )
    .await;
    let slow_id = slow_peer.node_id().clone();
    let fast_id = fast_peer.node_id().clone();

    let config = BlockchainSyncConfig {
        initial_max_sync_latency: Duration::from_millis(50),
        max_latency_increase: Duration::from_secs(2),
        ..Default::default()
    };
    let short_ban_period = config.short_ban_period;
    let mut sync_peers = vec![slow_peer, fast_peer];
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();
    let mut synchronizer = BlockSynchronizer::new(
        config,
        db.clone().into(),
        connectivity.clone(),
        &mut sync_peers,
        Arc::new(MockValidator::new(true)),
        &mut attempts_without_block,
        &mut unavailable_peers,
    );
    synchronizer.synchronize().await.unwrap();

    assert_eq!(db.get_height().unwrap(), 12);
    assert_eq!(sync_peers.len(), 1);
    assert_eq!(sync_peers.first().map(SyncPeer::node_id), Some(&fast_id));
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    let [(banned_peer, ban_duration, ban_reason)] = banned.as_slice() else {
        panic!("expected slow peer to receive a short ban when fast peer finished round, got {banned:?}");
    };
    assert_eq!(*banned_peer, slow_id);
    assert_eq!(*ban_duration, short_ban_period);
    assert!(
        ban_reason.contains("exceeded maximum permitted sync latency"),
        "{ban_reason}"
    );
}

#[tokio::test]
async fn slow_peer_unreachable_in_retry_round_is_still_short_banned_when_other_peer_completes() {
    let (db, chain_blocks) = chain_headers_ahead_of_blocks(15);
    let genesis_hash = db.fetch_chain_header(0).unwrap().hash().to_vec();
    let tip_claim = claim_for(chain_blocks.last().unwrap());
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();

    let (peer_m, _server_m) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash.clone(), chain_blocks.clone(), Duration::from_millis(20)),
        tip_claim.clone(),
    )
    .await;
    let (peer_b, _server_b) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash, chain_blocks, Duration::from_millis(20)),
        tip_claim,
    )
    .await;
    let peer_m_id = peer_m.node_id().clone();
    let peer_b_id = peer_b.node_id().clone();
    let mut peer_m_conn = connectivity
        .dial_peer(peer_m_id.clone(), tari_comms::RefKind::Weak)
        .await
        .unwrap();

    let config = BlockchainSyncConfig {
        initial_max_sync_latency: Duration::from_millis(1),
        max_latency_increase: Duration::from_secs(2),
        ..Default::default()
    };
    let short_ban_period = config.short_ban_period;
    let mut sync_peers = vec![peer_m, peer_b];
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();
    let mut synchronizer = BlockSynchronizer::new(
        config,
        db.clone().into(),
        connectivity.clone(),
        &mut sync_peers,
        Arc::new(MockValidator::new(true)),
        &mut attempts_without_block,
        &mut unavailable_peers,
    );
    let (m_done_tx, m_done_rx) = tokio::sync::oneshot::channel();
    let m_done_tx = std::sync::Mutex::new(Some(m_done_tx));
    synchronizer.on_progress(move |block, _tip_height, _peer| {
        if block.height() != 5 {
            return;
        }
        if let Some(tx) = m_done_tx.lock().unwrap().take() {
            tx.send(()).ok();
        }
    });
    let drop_peer_m = async {
        m_done_rx.await.unwrap();
        connectivity_mock.remove_active_connection(&peer_m_id).await;
        peer_m_conn
            .disconnect(tari_comms::Minimized::No, "round-2 drop")
            .await
            .unwrap();
    };
    let (sync_res, ()) = tokio::join!(synchronizer.synchronize(), drop_peer_m);
    sync_res.unwrap();

    assert_eq!(db.get_height().unwrap(), 15);
    assert_eq!(sync_peers.len(), 1);
    assert_eq!(sync_peers.first().map(SyncPeer::node_id), Some(&peer_b_id));
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    let [(banned_peer, ban_duration, ban_reason)] = banned.as_slice() else {
        panic!("expected dropped round-1 slow peer to receive a short ban, got {banned:?}");
    };
    assert_eq!(*banned_peer, peer_m_id);
    assert_eq!(*ban_duration, short_ban_period);
    assert!(
        ban_reason.contains("exceeded maximum permitted sync latency"),
        "{ban_reason}"
    );
}

#[tokio::test]
async fn deferred_slow_peer_hitting_already_synchronized_in_retry_round_is_still_short_banned() {
    // 10 blocks total: in Round 1, peer_b streams blocks 1..=5 and hits MaxLatencyExceeded; peer_a streams the
    // remaining blocks 6..=10 (reaching the header tip) and hits MaxLatencyExceeded after committing block 10.
    // Round 2 tries peer_b first, which immediately hits the "Blocks already synchronized" early Ok(()) without
    // storing any block (received_valid_block == false) and must still receive its deferred short ban.
    let (db, chain_blocks) = chain_headers_ahead_of_blocks(10);
    let genesis_hash = db.fetch_chain_header(0).unwrap().hash().to_vec();
    let tip_claim = claim_for(chain_blocks.last().unwrap());
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();

    let (peer_b, _server_b) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash.clone(), chain_blocks.clone(), Duration::from_millis(20)),
        tip_claim.clone(),
    )
    .await;
    let (peer_a, _server_a) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash, chain_blocks, Duration::from_millis(20)),
        tip_claim,
    )
    .await;
    let peer_b_id = peer_b.node_id().clone();
    let peer_a_id = peer_a.node_id().clone();

    let config = BlockchainSyncConfig {
        initial_max_sync_latency: Duration::from_millis(1),
        max_latency_increase: Duration::from_secs(2),
        ..Default::default()
    };
    let short_ban_period = config.short_ban_period;
    let mut sync_peers = vec![peer_b, peer_a];
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();
    let mut synchronizer = BlockSynchronizer::new(
        config,
        db.clone().into(),
        connectivity.clone(),
        &mut sync_peers,
        Arc::new(MockValidator::new(true)),
        &mut attempts_without_block,
        &mut unavailable_peers,
    );
    synchronizer.synchronize().await.unwrap();

    assert_eq!(db.get_height().unwrap(), 10);
    assert!(sync_peers.is_empty());
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    assert_eq!(banned.len(), 2, "{banned:?}");
    assert!(
        banned.iter().any(|(id, dur, reason)| {
            *id == peer_b_id && *dur == short_ban_period && reason.contains("exceeded maximum permitted sync latency")
        }),
        "expected peer_b to still be short-banned after zero-block already-synchronized Ok, got {banned:?}"
    );
    assert!(
        banned.iter().any(|(id, dur, reason)| {
            *id == peer_a_id && *dur == short_ban_period && reason.contains("exceeded maximum permitted sync latency")
        }),
        "{banned:?}"
    );
}

#[tokio::test]
async fn deferred_slow_peer_banned_for_other_error_in_retry_round_is_not_banned_twice() {
    let (db, chain_blocks) = chain_headers_ahead_of_blocks(15);
    let genesis_hash = db.fetch_chain_header(0).unwrap().hash().to_vec();
    let tip_claim = claim_for(chain_blocks.last().unwrap());
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_mock = connectivity_mock.spawn();

    let (peer_bad, _server_bad) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash.clone(), chain_blocks.clone(), Duration::from_millis(20))
            .with_empty_body_from(6),
        tip_claim.clone(),
    )
    .await;
    let (peer_good, _server_good) = connect_streaming_peer(
        &connectivity_mock,
        StreamingChainPeer::new(genesis_hash, chain_blocks, Duration::from_millis(20)),
        tip_claim,
    )
    .await;
    let peer_bad_id = peer_bad.node_id().clone();
    let peer_good_id = peer_good.node_id().clone();

    let config = BlockchainSyncConfig {
        initial_max_sync_latency: Duration::from_millis(1),
        max_latency_increase: Duration::from_secs(2),
        ..Default::default()
    };
    let long_ban_period = config.ban_period;
    let mut sync_peers = vec![peer_bad, peer_good];
    let mut attempts_without_block = HashMap::new();
    let mut unavailable_peers = HashMap::new();
    let mut synchronizer = BlockSynchronizer::new(
        config,
        db.clone().into(),
        connectivity.clone(),
        &mut sync_peers,
        Arc::new(MockValidator::new(true)),
        &mut attempts_without_block,
        &mut unavailable_peers,
    );
    synchronizer.synchronize().await.unwrap();

    assert_eq!(db.get_height().unwrap(), 15);
    assert_eq!(sync_peers.len(), 1);
    assert_eq!(sync_peers.first().map(SyncPeer::node_id), Some(&peer_good_id));
    let banned = banned_peers(connectivity, &connectivity_mock).await;
    let [(banned_peer, ban_duration, ban_reason)] = banned.as_slice() else {
        panic!("expected peer_bad to be banned exactly once (without a second deferred short ban), got {banned:?}");
    };
    assert_eq!(*banned_peer, peer_bad_id);
    assert_eq!(*ban_duration, long_ban_period);
    assert!(ban_reason.contains("invalid block body"), "{ban_reason}");
}
