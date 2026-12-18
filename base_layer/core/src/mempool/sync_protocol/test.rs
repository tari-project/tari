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
use std::{
    fmt,
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use futures::{Sink, SinkExt, Stream, StreamExt};
use prost::Message;
use tari_common::configuration::Network;
use tari_comms::{
    Bytes,
    BytesMut,
    connectivity::ConnectivityEvent,
    framing,
    framing::CanonicalFraming,
    memsocket::MemorySocket,
    message::MessageExt,
    peer_manager::PeerFeatures,
    protocol::{ProtocolEvent, ProtocolNotification, ProtocolNotificationTx},
    test_utils::{
        mocks::{ConnectivityManagerMockState, create_connectivity_mock, create_peer_connection_mock_pair},
        node_identity::build_node_identity,
    },
};
use tari_shutdown::Shutdown;
use tari_transaction_components::{
    consensus::ConsensusConstantsBuilder,
    helpers::borsh::SerializedSize,
    key_manager::KeyManager,
    tari_amount::uT,
    test_helpers::create_tx,
    transaction_components::Transaction,
    validation::AggregatedBodyValidationError,
};
use tari_utilities::ByteArray;
use tokio::{
    sync::{broadcast, mpsc, watch},
    task,
};

use crate::{
    base_node::state_machine_service::states::StatusInfo,
    consensus::BaseNodeConsensusManager,
    mempool::{
        Mempool,
        MempoolConfig,
        MempoolServiceConfig,
        failure_budget::FAILURE_BUDGET_MAX_WEIGHT_TXS,
        proto,
        service::PeerBanPeriods,
        sync_protocol::{
            INVENTORY_INDEXES_MAX_DECODE_ITEMS,
            MAX_FRAME_SIZE,
            MAX_INBOUND_SYNCS_TOTAL,
            MAX_STREAM_FRAMES,
            MEMPOOL_SYNC_PROTOCOL,
            MempoolPeerProtocol,
            MempoolProtocolError,
            MempoolSyncProtocol,
            STREAM_ITEM_TIMEOUT,
            decode_frame,
        },
        sync_status::LocalSyncStatus,
        test_utils::{covenant_over_token_limit, transaction_proto_with_covenant},
        unconfirmed_pool::MAX_BLOCK_TEMPLATE_BODY_BYTES,
    },
    proto as shared_proto,
    validation::{
        ValidationError,
        mocks::{InternalFailureValidator, MockValidator},
    },
};

pub fn create_transactions(n: usize) -> Vec<Transaction> {
    let key_manager = KeyManager::new_random().unwrap();
    let mut transactions = Vec::new();
    for _i in 0..n {
        let (transaction, _, _) = create_tx(5000 * uT, 3 * uT, 1, 2, 1, 3, Default::default(), &key_manager)
            .expect("Failed to get transaction");
        transactions.push(transaction);
    }
    transactions
}

async fn new_mempool_with_transactions(n: usize) -> (Mempool, Vec<Transaction>) {
    let mempool = Mempool::new(
        Default::default(),
        BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap(),
        Box::new(MockValidator::new(true)),
    );

    let transactions = create_transactions(n);
    for txn in &transactions {
        mempool.insert(Arc::new(txn.clone())).await.unwrap();
    }

    (mempool, transactions)
}

async fn setup(
    num_txns: usize,
) -> (
    ProtocolNotificationTx<MemorySocket>,
    ConnectivityManagerMockState,
    Mempool,
    Vec<Transaction>,
    // Returned so the caller keeps it alive: dropping it shuts the protocol down.
    Shutdown,
) {
    let (mempool, transactions) = new_mempool_with_transactions(num_txns).await;
    let (protocol_notif_tx, connectivity_manager_mock_state, shutdown) = setup_with_mempool(mempool.clone()).await;
    (
        protocol_notif_tx,
        connectivity_manager_mock_state,
        mempool,
        transactions,
        shutdown,
    )
}

/// Runs the sync protocol over `mempool`, with a mock connectivity
async fn setup_with_mempool(
    mempool: Mempool,
) -> (
    ProtocolNotificationTx<MemorySocket>,
    ConnectivityManagerMockState,
    // Returned so the caller keeps it alive: dropping it shuts the protocol down.
    Shutdown,
) {
    let (protocol_notif_tx, protocol_notif_rx) = mpsc::channel(1);
    let (connectivity, connectivity_manager_mock) = create_connectivity_mock();
    let connectivity_manager_mock_state = connectivity_manager_mock.spawn();
    let (block_event_sender, _) = broadcast::channel(1);
    let block_receiver = block_event_sender.subscribe();
    let shutdown = Shutdown::new();
    let protocol = MempoolSyncProtocol::new(
        Default::default(),
        protocol_notif_rx,
        mempool,
        connectivity,
        PeerBanPeriods::default(),
        block_receiver,
        shutdown.to_signal(),
    );

    task::spawn(protocol.run());
    connectivity_manager_mock_state.wait_until_event_receivers_ready().await;
    (protocol_notif_tx, connectivity_manager_mock_state, shutdown)
}

#[tokio::test]
async fn empty_set() {
    let (_, connectivity_manager_state, mempool1, _, _shutdown) = setup(0).await;

    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let node2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (_node1_conn, node1_mock, node2_conn, _) =
        create_peer_connection_mock_pair(node1.to_peer(), node2.to_peer()).await;

    // This node connected to a peer, so it should open the substream
    connectivity_manager_state.publish_event(ConnectivityEvent::PeerConnected(node2_conn.into()));

    let substream = node1_mock.next_incoming_substream().await.unwrap();
    let framed = framing::canonical(substream, MAX_FRAME_SIZE);

    let (mempool2, _) = new_mempool_with_transactions(0).await;
    MempoolPeerProtocol::new(
        Default::default(),
        framed,
        MAX_FRAME_SIZE,
        node2.node_id().clone(),
        mempool2.clone(),
    )
    .start_responder()
    .await
    .unwrap();

    let transactions = mempool2.snapshot().await.unwrap();
    assert_eq!(transactions.len(), 0);

    let transactions = mempool1.snapshot().await.unwrap();
    assert_eq!(transactions.len(), 0);
}

#[tokio::test]
async fn synchronise() {
    let (_, connectivity_manager_state, mempool1, transactions1, _shutdown) = setup(5).await;

    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let node2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (_node1_conn, node1_mock, node2_conn, _) =
        create_peer_connection_mock_pair(node1.to_peer(), node2.to_peer()).await;

    // This node connected to a peer, so it should open the substream
    connectivity_manager_state.publish_event(ConnectivityEvent::PeerConnected(node2_conn.into()));

    let substream = node1_mock.next_incoming_substream().await.unwrap();
    let framed = framing::canonical(substream, MAX_FRAME_SIZE);

    let (mempool2, transactions2) = new_mempool_with_transactions(3).await;
    MempoolPeerProtocol::new(
        Default::default(),
        framed,
        MAX_FRAME_SIZE,
        node2.node_id().clone(),
        mempool2.clone(),
    )
    .start_responder()
    .await
    .unwrap();

    let transactions = get_snapshot(&mempool2).await;
    assert_eq!(transactions.len(), 8);
    assert!(transactions1.iter().all(|txn| transactions.contains(txn)));
    assert!(transactions2.iter().all(|txn| transactions.contains(txn)));

    let transactions = get_snapshot(&mempool1).await;
    assert_eq!(transactions.len(), 8);
    assert!(transactions1.iter().all(|txn| transactions.contains(txn)));
    assert!(transactions2.iter().all(|txn| transactions.contains(txn)));
}

#[tokio::test]
async fn duplicate_set() {
    let (_, connectivity_manager_state, mempool1, transactions1, _shutdown) = setup(2).await;
    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let node2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (_node1_conn, node1_mock, node2_conn, _) =
        create_peer_connection_mock_pair(node1.to_peer(), node2.to_peer()).await;

    // This node connected to a peer, so it should open the substream
    connectivity_manager_state.publish_event(ConnectivityEvent::PeerConnected(node2_conn.into()));

    let substream = node1_mock.next_incoming_substream().await.unwrap();
    let framed = framing::canonical(substream, MAX_FRAME_SIZE);

    let (mempool2, transactions2) = new_mempool_with_transactions(1).await;
    mempool2.insert(Arc::new(transactions1[0].clone())).await.unwrap();
    MempoolPeerProtocol::new(
        Default::default(),
        framed,
        MAX_FRAME_SIZE,
        node2.node_id().clone(),
        mempool2.clone(),
    )
    .start_responder()
    .await
    .unwrap();

    let transactions = get_snapshot(&mempool2).await;
    assert_eq!(transactions.len(), 3);
    assert!(transactions1.iter().all(|txn| transactions.contains(txn)));
    assert!(transactions2.iter().all(|txn| transactions.contains(txn)));

    let transactions = get_snapshot(&mempool1).await;
    assert_eq!(transactions.len(), 3);
    assert!(transactions1.iter().all(|txn| transactions.contains(txn)));
    assert!(transactions2.iter().all(|txn| transactions.contains(txn)));
}

#[tokio::test]
async fn responder() {
    let (protocol_notif, _, _, transactions1, _shutdown) = setup(2).await;

    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let node2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);

    let (sock_in, sock_out) = MemorySocket::new_pair();
    protocol_notif
        .send(ProtocolNotification::new(
            MEMPOOL_SYNC_PROTOCOL.clone(),
            ProtocolEvent::NewInboundSubstream(node1.node_id().clone(), sock_in),
        ))
        .await
        .unwrap();

    let (mempool2, transactions2) = new_mempool_with_transactions(1).await;
    mempool2.insert(Arc::new(transactions1[0].clone())).await.unwrap();
    let framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    MempoolPeerProtocol::new(
        Default::default(),
        framed,
        MAX_FRAME_SIZE,
        node2.node_id().clone(),
        mempool2.clone(),
    )
    .start_initiator()
    .await
    .unwrap();

    let transactions = get_snapshot(&mempool2).await;
    assert_eq!(transactions.len(), 3);
    assert!(transactions1.iter().all(|txn| transactions.contains(txn)));
    assert!(transactions2.iter().all(|txn| transactions.contains(txn)));

    // We cannot be sure that the mempool1 contains all the transactions at this point because the initiator protocol
    // can complete before the responder has inserted the final transaction. There is currently no mechanism to know
    // this.
}

#[tokio::test]
async fn initiator_messages() {
    let (protocol_notif, _, _, transactions1, _shutdown) = setup(2).await;

    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);

    let (sock_in, sock_out) = MemorySocket::new_pair();
    protocol_notif
        .send(ProtocolNotification::new(
            MEMPOOL_SYNC_PROTOCOL.clone(),
            ProtocolEvent::NewInboundSubstream(node1.node_id().clone(), sock_in),
        ))
        .await
        .unwrap();

    let mut transactions = create_transactions(2);
    transactions.push(transactions1[0].clone());
    let mut framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    // As the initiator, send an inventory
    let inventory = proto::TransactionInventory {
        items: transactions
            .iter()
            .map(|tx| tx.first_kernel_excess_sig().unwrap().get_signature().to_vec())
            .collect(),
    };
    write_message(&mut framed, inventory).await;
    // Expect 1 transaction, a "stop message" and indexes for missing transactions
    let transaction: proto::TransactionItem = read_message(&mut framed).await;
    assert!(transaction.transaction.is_some());
    let stop: proto::TransactionItem = read_message(&mut framed).await;
    assert!(stop.transaction.is_none());
    let indexes: proto::InventoryIndexes = read_message(&mut framed).await;
    assert_eq!(indexes.indexes, [0, 1]);
}

#[tokio::test]
async fn responder_messages() {
    let (_, connectivity_manager_state, _, transactions1, _shutdown) = setup(1).await;

    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let node2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (_node1_conn, node1_mock, node2_conn, _) =
        create_peer_connection_mock_pair(node1.to_peer(), node2.to_peer()).await;

    // This node connected to a peer, so it should open the substream
    connectivity_manager_state.publish_event(ConnectivityEvent::PeerConnected(node2_conn.into()));

    let substream = node1_mock.next_incoming_substream().await.unwrap();
    let mut framed = framing::canonical(substream, MAX_FRAME_SIZE);

    // Expect an inventory
    let inventory: proto::TransactionInventory = read_message(&mut framed).await;
    assert_eq!(inventory.items.len(), 1);
    // Send no transactions back
    let nothing = proto::TransactionItem::empty();
    write_message(&mut framed, nothing).await;
    // Send transaction indexes back
    let indexes = proto::InventoryIndexes { indexes: vec![0] };
    write_message(&mut framed, indexes).await;
    // Expect a single transaction back and a stop message
    let transaction: proto::TransactionItem = read_message(&mut framed).await;
    assert_eq!(
        transaction
            .transaction
            .unwrap()
            .body
            .unwrap()
            .kernels
            .remove(0)
            .excess_sig
            .unwrap()
            .signature,
        transactions1[0]
            .first_kernel_excess_sig()
            .unwrap()
            .get_signature()
            .to_vec()
    );
    let stop: proto::TransactionItem = read_message(&mut framed).await;
    assert!(stop.transaction.is_none());
    // Except stream to end
    assert!(framed.next().await.is_none());
}

async fn get_snapshot(mempool: &Mempool) -> Vec<Transaction> {
    mempool
        .snapshot()
        .await
        .unwrap()
        .iter()
        .map(|t| &**t)
        .cloned()
        .collect()
}

async fn read_message<S, T>(reader: &mut S) -> T
where
    S: Stream<Item = io::Result<BytesMut>> + Unpin,
    T: prost::Message + Default,
{
    let msg = reader.next().await.unwrap().unwrap();
    T::decode(&mut msg.freeze()).unwrap()
}

async fn write_message<S, T>(writer: &mut S, message: T)
where
    S: Sink<Bytes> + Unpin,
    S::Error: fmt::Debug,
    T: prost::Message,
{
    writer.send(message.to_encoded_bytes().into()).await.unwrap();
}

/// A peer that takes our inventory and then goes silent — it neither sends the terminator nor
/// closes the substream. This used to park the initiator forever on an unbounded `framed.next()`,
/// and because each initiator task holds a `Mempool` clone (and through its validator, a handle on
/// the blockchain database) a single such peer pinned the node's LMDB file lock for the life of the
/// process. In the cucumber suite that stopped a restarted node from ever opening its database.
///
/// Time is paused, so the inter-message deadline elapses instantly in test time. The outer deadline
/// is a watchdog: it is strictly longer than the one under test, so if the read ever becomes
/// unbounded again this fails with a clear message instead of hanging.
#[tokio::test(start_paused = true)]
async fn initiator_gives_up_when_a_peer_stalls_mid_transaction_stream() {
    let (mempool, _transactions) = new_mempool_with_transactions(1).await;
    let peer_node = build_node_identity(PeerFeatures::COMMUNICATION_NODE);

    let (sock_in, sock_out) = MemorySocket::new_pair();
    // Held for the whole test: dropping it would close the substream, which is the *other* way out
    // of the read loop and not what we are testing.
    let mut peer = framing::canonical(sock_in, MAX_FRAME_SIZE);

    let framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    let initiator = task::spawn(async move {
        MempoolPeerProtocol::new(
            Default::default(),
            framed,
            MAX_FRAME_SIZE,
            peer_node.node_id().clone(),
            mempool,
        )
        .start_initiator()
        .await
    });

    // Take the inventory the initiator sends, then answer nothing at all.
    let _inventory: proto::TransactionInventory = read_message(&mut peer).await;

    let result = tokio::time::timeout(Duration::from_secs(600), initiator)
        .await
        .expect("initiator never returned — the transaction stream read is unbounded again")
        .unwrap();

    assert!(
        matches!(result, Err(MempoolProtocolError::RecvTimeout)),
        "expected the inter-message deadline to fire, got {result:?}"
    );
}

/// Wraps a substream so that closing it never completes, modelling a peer that has stopped reading
/// but has not gone away. Reads, writes and flushes pass straight through.
struct StallingClose<T> {
    inner: T,
}

impl<T: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for StallingClose<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for StallingClose<T> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Pending
    }
}

/// Runs an initiator limited to `initial_sync_max_transactions` of 2 against a peer that streams `num_frames` frames:
/// two transactions, then frames that are not a valid `TransactionItem` (so the initiator only gets past them by not
/// decoding them), ending with the terminator if `terminate`. Returns the initiator's result.
async fn initiator_receiving_frames(num_frames: usize, terminate: bool) -> Result<(), MempoolProtocolError> {
    let (mempool, _transactions) = new_mempool_with_transactions(0).await;
    let peer_node = build_node_identity(PeerFeatures::COMMUNICATION_NODE);

    let (sock_in, sock_out) = MemorySocket::new_pair();
    let mut peer = framing::canonical(sock_in, MAX_FRAME_SIZE);

    let config = MempoolServiceConfig {
        initial_sync_max_transactions: 2,
        ..Default::default()
    };
    let framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    let initiator = task::spawn(async move {
        MempoolPeerProtocol::new(config, framed, MAX_FRAME_SIZE, peer_node.node_id().clone(), mempool)
            .start_initiator()
            .await
    });

    let _inventory: proto::TransactionInventory = read_message(&mut peer).await;
    for txn in &create_transactions(2) {
        write_message(&mut peer, transaction_item(txn)).await;
    }
    for _ in 2..num_frames - usize::from(terminate) {
        peer.feed(Bytes::from_static(&[0])).await.unwrap();
    }
    if terminate {
        peer.feed(Bytes::new()).await.unwrap();
    }
    peer.flush().await.unwrap();
    // Our inventory was empty, so we ask for nothing. Sending may fail once the initiator has closed the substream.
    peer.send(proto::InventoryIndexes::default().to_encoded_bytes().into())
        .await
        .ok();

    tokio::time::timeout(Duration::from_secs(60), initiator)
        .await
        .expect("initiator never returned")
        .unwrap()
}

/// A mempool whose validator rejects every transaction in internal validation, with a ban reason (which sync does not
/// act on), under rules for which `txn` is a maximum weight transaction
fn failing_mempool(txn: &Transaction) -> Mempool {
    mempool_failing_with(txn, || AggregatedBodyValidationError::InvalidAccountingBalance.into())
}

/// A mempool whose validator rejects every transaction in internal validation with `error`, under rules for which `txn`
/// is a maximum weight transaction
fn mempool_failing_with(txn: &Transaction, error: fn() -> ValidationError) -> Mempool {
    let constants = ConsensusConstantsBuilder::new(Network::LocalNet).build();
    let weight = txn.calculate_weight(constants.transaction_weight_params()).unwrap();
    let rules = BaseNodeConsensusManager::builder(Network::LocalNet)
        .add_consensus_constants(
            ConsensusConstantsBuilder::new(Network::LocalNet)
                .with_max_block_transaction_weight(weight)
                .build(),
        )
        .build()
        .unwrap();
    let mut config = MempoolConfig::default();
    config.unconfirmed_pool.min_fee = 0;
    Mempool::new(config, rules, Box::new(InternalFailureValidator(error)))
}

/// A peer that syncs from us is charged for the transactions it sends that internal validation rejects too. Once over
/// its budget it is banned, and the responder ends the session.
#[tokio::test]
async fn a_peer_syncing_from_us_over_its_failure_budget_is_banned() {
    let txn = create_transactions(1).remove(0);
    let (protocol_notif, connectivity_state, _shutdown) = setup_with_mempool(failing_mempool(&txn)).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (sock_in, sock_out) = MemorySocket::new_pair();
    protocol_notif
        .send(ProtocolNotification::new(
            MEMPOOL_SYNC_PROTOCOL.clone(),
            ProtocolEvent::NewInboundSubstream(peer.node_id().clone(), sock_in),
        ))
        .await
        .unwrap();
    let mut framed = framing::canonical(sock_out, MAX_FRAME_SIZE);

    // Announce transactions the responder does not have, so that it asks for all of them
    let count = FAILURE_BUDGET_MAX_WEIGHT_TXS + 1;
    let inventory = proto::TransactionInventory {
        items: (0..count).map(|i| vec![u8::try_from(i).unwrap(); 32]).collect(),
    };
    write_message(&mut framed, inventory).await;
    let stop: proto::TransactionItem = read_message(&mut framed).await;
    assert!(stop.transaction.is_none());
    let indexes: proto::InventoryIndexes = read_message(&mut framed).await;
    assert_eq!(indexes.indexes.len(), usize::try_from(count).unwrap());
    for _ in 0..count {
        write_message(&mut framed, transaction_item(&txn)).await;
    }

    // The responder bans us before it ends the session
    let end = tokio::time::timeout(Duration::from_secs(60), framed.next())
        .await
        .expect("responder never ended the session");
    assert!(!matches!(end, Some(Ok(_))), "{end:?}");
    assert_eq!(connectivity_state.take_banned_peers().await, vec![(
        peer.node_id().clone(),
        PeerBanPeriods::default().short,
        "too many failed transactions".to_string()
    )]);
}

/// Runs one initiator session against a peer that sends `txn` `count` times, then the terminator
async fn initiator_receiving_failing_transactions(
    mempool: Mempool,
    connectivity: tari_comms::connectivity::ConnectivityRequester,
    peer_node_id: tari_comms::peer_manager::NodeId,
    txn: &Transaction,
    count: u64,
) -> Result<(), MempoolProtocolError> {
    initiator_receiving_failing_transactions_with_status(
        mempool,
        connectivity,
        peer_node_id,
        txn,
        count,
        LocalSyncStatus::default(),
    )
    .await
}

async fn initiator_receiving_failing_transactions_with_status(
    mempool: Mempool,
    connectivity: tari_comms::connectivity::ConnectivityRequester,
    peer_node_id: tari_comms::peer_manager::NodeId,
    txn: &Transaction,
    count: u64,
    sync_status: LocalSyncStatus,
) -> Result<(), MempoolProtocolError> {
    let (sock_in, sock_out) = MemorySocket::new_pair();
    let mut peer = framing::canonical(sock_in, MAX_FRAME_SIZE);
    let framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    let initiator = task::spawn(
        MempoolPeerProtocol::new(Default::default(), framed, MAX_FRAME_SIZE, peer_node_id, mempool)
            .with_peer_bans(connectivity, PeerBanPeriods::default().short)
            .with_sync_status(sync_status)
            .start_initiator(),
    );
    let _inventory: proto::TransactionInventory = read_message(&mut peer).await;
    for _ in 0..count {
        peer.feed(transaction_item(txn).to_encoded_bytes().into())
            .await
            .unwrap();
    }
    peer.feed(Bytes::new()).await.unwrap();
    peer.flush().await.unwrap();
    // Sending may fail once the initiator has closed the substream
    peer.send(proto::InventoryIndexes::default().to_encoded_bytes().into())
        .await
        .ok();
    tokio::time::timeout(Duration::from_secs(60), initiator)
        .await
        .expect("initiator never returned")
        .unwrap()
}

/// Transactions a peer sends over mempool sync that internal validation rejects are charged to its failure budget,
/// across sessions. Once over it, the peer is banned and the session ends.
#[tokio::test]
async fn a_sync_peer_over_its_failure_budget_is_banned() {
    let txn = create_transactions(1).remove(0);
    let mempool = failing_mempool(&txn);
    let (mut connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_state = connectivity_mock.spawn();
    let peer_node_id = build_node_identity(PeerFeatures::COMMUNICATION_NODE).node_id().clone();

    initiator_receiving_failing_transactions(
        mempool.clone(),
        connectivity.clone(),
        peer_node_id.clone(),
        &txn,
        FAILURE_BUDGET_MAX_WEIGHT_TXS,
    )
    .await
    .unwrap();
    connectivity.get_connectivity_status().await.unwrap();
    assert!(connectivity_state.take_banned_peers().await.is_empty());

    let result =
        initiator_receiving_failing_transactions(mempool, connectivity.clone(), peer_node_id.clone(), &txn, 1).await;
    assert!(
        matches!(&result, Err(MempoolProtocolError::TooManyFailedTransactions(peer)) if *peer == peer_node_id),
        "got {result:?}"
    );
    // The mock handles requests in order, so once this is answered the ban is recorded
    connectivity.get_connectivity_status().await.unwrap();
    assert_eq!(connectivity_state.take_banned_peers().await, vec![(
        peer_node_id,
        PeerBanPeriods::default().short,
        "too many failed transactions".to_string()
    )]);
}

/// While the local node is not synced, a sync peer is not charged for the transactions it sends
#[tokio::test]
async fn a_sync_peer_is_not_charged_while_we_are_not_synced() {
    let txn = create_transactions(1).remove(0);
    let mempool = failing_mempool(&txn);
    let (mut connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_state = connectivity_mock.spawn();
    let peer_node_id = build_node_identity(PeerFeatures::COMMUNICATION_NODE).node_id().clone();
    let (_status_tx, status_rx) = watch::channel(StatusInfo::new());

    initiator_receiving_failing_transactions_with_status(
        mempool,
        connectivity.clone(),
        peer_node_id,
        &txn,
        FAILURE_BUDGET_MAX_WEIGHT_TXS + 1,
        LocalSyncStatus::new(status_rx),
    )
    .await
    .unwrap();
    connectivity.get_connectivity_status().await.unwrap();
    assert!(connectivity_state.take_banned_peers().await.is_empty());
}

/// Tip-dependent failures are not charged over mempool sync, as an honest peer's pool can hold transactions that
/// stopped passing height checks many blocks ago. The lock height is far beyond the tip, so gossip would charge these.
#[tokio::test]
async fn a_sync_peer_sending_tip_dependent_failures_is_not_banned() {
    let txn = create_transactions(1).remove(0);
    let mut kernels = txn.body.kernels().clone();
    kernels.iter_mut().for_each(|kernel| kernel.lock_height = u64::MAX);
    let txn = Transaction::new(
        txn.body.inputs().clone(),
        txn.body.outputs().clone(),
        kernels,
        txn.offset.clone(),
        txn.script_offset.clone(),
    );
    let mempool = mempool_failing_with(&txn, || AggregatedBodyValidationError::MaturityError.into());
    let (mut connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_state = connectivity_mock.spawn();
    let peer_node_id = build_node_identity(PeerFeatures::COMMUNICATION_NODE).node_id().clone();

    initiator_receiving_failing_transactions(
        mempool,
        connectivity.clone(),
        peer_node_id,
        &txn,
        FAILURE_BUDGET_MAX_WEIGHT_TXS + 1,
    )
    .await
    .unwrap();
    connectivity.get_connectivity_status().await.unwrap();
    assert!(connectivity_state.take_banned_peers().await.is_empty());
}

fn is_frame_ceiling_error(result: &Result<(), MempoolProtocolError>) -> bool {
    matches!(
        result,
        Err(MempoolProtocolError::TooManyTransactions {
            max: MAX_STREAM_FRAMES,
            ..
        })
    )
}

/// Past our own `initial_sync_max_transactions`, further frames are discarded without being decoded, but a peer that
/// never sends the terminator is still cut off after `MAX_STREAM_FRAMES`. The per-frame deadline cannot do this on its
/// own: it restarts for every frame.
#[tokio::test]
async fn initiator_cuts_off_a_peer_that_streams_past_the_frame_ceiling() {
    let result = initiator_receiving_frames(MAX_STREAM_FRAMES + 1, false).await;
    assert!(is_frame_ceiling_error(&result), "got {result:?}");
}

/// The terminator counts towards the frame ceiling: a stream of exactly `MAX_STREAM_FRAMES` frames including it
/// completes, and one more frame does not
#[tokio::test]
async fn the_terminator_counts_towards_the_frame_ceiling() {
    initiator_receiving_frames(MAX_STREAM_FRAMES, true).await.unwrap();
    let result = initiator_receiving_frames(MAX_STREAM_FRAMES + 1, true).await;
    assert!(is_frame_ceiling_error(&result), "got {result:?}");
}

/// A sync that exchanged everything successfully must still count as a success when only the
/// trailing `close()` fails. Reporting it as an error would skip `num_synched`, leaving the node
/// spawning initiators forever against a peer it has in fact already synced with.
#[tokio::test(start_paused = true)]
async fn successful_sync_still_succeeds_when_the_trailing_close_stalls() {
    let (protocol_notif, _, _, transactions1, _shutdown) = setup(2).await;

    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let node2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);

    let (sock_in, sock_out) = MemorySocket::new_pair();
    protocol_notif
        .send(ProtocolNotification::new(
            MEMPOOL_SYNC_PROTOCOL.clone(),
            ProtocolEvent::NewInboundSubstream(node1.node_id().clone(), sock_in),
        ))
        .await
        .unwrap();

    let (mempool2, _transactions2) = new_mempool_with_transactions(1).await;
    mempool2.insert(Arc::new(transactions1[0].clone())).await.unwrap();

    // Everything is exchanged normally; only the final close never completes.
    let framed = framing::canonical(StallingClose { inner: sock_out }, MAX_FRAME_SIZE);
    let started = tokio::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(3600),
        MempoolPeerProtocol::new(
            Default::default(),
            framed,
            MAX_FRAME_SIZE,
            node2.node_id().clone(),
            mempool2,
        )
        .start_initiator(),
    )
    .await
    .expect("initiator never returned — the trailing close is unbounded again");
    // The stalled close must not use up the per-frame deadline's worth of `PROTOCOL_TIMEOUT`
    assert!(started.elapsed() < STREAM_ITEM_TIMEOUT, "{:?}", started.elapsed());

    assert!(
        result.is_ok(),
        "a completed exchange must not be demoted to a failure by a stalled close, got {result:?}"
    );
}

/// `run()` must actually return when the shutdown signal fires, because everything that makes
/// shutdown deterministic — aborting the peer protocol tasks and waiting for them — happens after
/// the loop breaks. If the future were cut short instead of returning, that code would never run.
#[tokio::test]
async fn run_returns_when_shutdown_is_triggered() {
    let (protocol_notif_tx, protocol_notif_rx) = mpsc::channel(1);
    let (mempool, _transactions) = new_mempool_with_transactions(0).await;
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_state = connectivity_mock.spawn();
    let (block_event_sender, _) = broadcast::channel(1);
    let block_receiver = block_event_sender.subscribe();

    let shutdown = Shutdown::new();
    let protocol = MempoolSyncProtocol::<MemorySocket>::new(
        Default::default(),
        protocol_notif_rx,
        mempool,
        connectivity,
        PeerBanPeriods::default(),
        block_receiver,
        shutdown.to_signal(),
    );
    let running = task::spawn(protocol.run());
    connectivity_state.wait_until_event_receivers_ready().await;

    shutdown.trigger();

    tokio::time::timeout(Duration::from_secs(30), running)
        .await
        .expect("run() did not return after shutdown was triggered")
        .unwrap();

    drop(protocol_notif_tx);
}

/// Encodes a transaction as a stream item, as a peer would send it.
fn transaction_item(txn: &Transaction) -> proto::TransactionItem {
    proto::TransactionItem {
        transaction: Some(shared_proto::types::Transaction::try_from(Arc::new(txn.clone())).unwrap()),
    }
}

/// Drives the initiator side of an exchange until the protocol's responder task is parked waiting
/// for transactions from us, and hands back our end of the substream. Announcing a transaction the
/// responder does not have is what makes it ask, and therefore wait.
async fn park_responder_awaiting_transactions(
    protocol_notif: &ProtocolNotificationTx<MemorySocket>,
    peer: &tari_comms::NodeIdentity,
) -> CanonicalFraming<MemorySocket> {
    let mut framed = open_inbound_substream(protocol_notif, peer).await;

    let unknown = create_transactions(1);
    let inventory = proto::TransactionInventory {
        items: unknown
            .iter()
            .map(|tx| tx.first_kernel_excess_sig().unwrap().get_signature().to_vec())
            .collect(),
    };
    write_message(&mut framed, inventory).await;

    // Drain the transactions it sends us, up to and including the terminator, then its request for
    // the transaction it is missing. After this it is inside its read loop.
    loop {
        let item: proto::TransactionItem = read_message(&mut framed).await;
        if item.transaction.is_none() {
            break;
        }
    }
    let indexes: proto::InventoryIndexes = read_message(&mut framed).await;
    assert_eq!(indexes.indexes, vec![0]);
    framed
}

/// Hands the protocol a new inbound substream from `peer` and returns our end of it
async fn open_inbound_substream(
    protocol_notif: &ProtocolNotificationTx<MemorySocket>,
    peer: &tari_comms::NodeIdentity,
) -> CanonicalFraming<MemorySocket> {
    let (sock_in, sock_out) = MemorySocket::new_pair();
    protocol_notif
        .send(ProtocolNotification::new(
            MEMPOOL_SYNC_PROTOCOL.clone(),
            ProtocolEvent::NewInboundSubstream(peer.node_id().clone(), sock_in),
        ))
        .await
        .unwrap();
    framing::canonical(sock_out, MAX_FRAME_SIZE)
}

/// Asserts the protocol closed this substream without answering. A responder that ran would answer the inventory with
/// at least the terminator.
async fn assert_closed_unanswered(framed: &mut CanonicalFraming<MemorySocket>) {
    // Sending may fail once the substream is already closed
    framed
        .send(proto::TransactionInventory::default().to_encoded_bytes().into())
        .await
        .ok();
    let next = tokio::time::timeout(Duration::from_secs(5), framed.next())
        .await
        .expect("the substream was left open");
    assert!(next.is_none(), "expected the substream to be closed, got {next:?}");
}

/// Trickle items just inside the per-frame deadline until our end of the substream is closed,
/// then assert it was closed rather than still hanging open. Returns how long we kept it up.
async fn trickle_until_abandoned<T>(framed: &mut CanonicalFraming<T>, txn: &Transaction)
where T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin {
    let item = transaction_item(txn);
    // Keep feeding items *forever*, each gap inside STREAM_ITEM_TIMEOUT (240s) and the total
    // count far below the item cap (10_000). That is the whole point: neither of those bounds can
    // end this exchange, so if it ever ends it can only be the aggregate deadline.
    //
    // Never stop trickling of our own accord. An earlier version sent a fixed four items and then
    // waited for EOF, which passed even with PROTOCOL_TIMEOUT raised to 24h — once we fell silent,
    // the per-frame deadline closed the substream and the test read that as success. Ending the
    // loop ourselves is exactly what makes this test vacuous.
    //
    // PROTOCOL_TIMEOUT is 300s, so ~3 items should do it; the generous cap only bounds the failure
    // case, and 50 x 119s (~1.6h of virtual time) is far past any plausible aggregate bound.
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_secs(119)).await;
        if framed.send(item.to_encoded_bytes().into()).await.is_err() {
            // The peer task was dropped and took its end of the substream with it.
            return;
        }
    }
    panic!("kept trickling for 50 frames without being cut off — the aggregate deadline did not fire");
}

/// A responder that keeps receiving frames inside the per-frame deadline must still be abandoned
/// once the whole exchange exceeds `PROTOCOL_TIMEOUT`. Without an aggregate bound a peer can hold a
/// `Mempool` clone — and through it the blockchain database — for as long as it likes simply by
/// trickling.
#[tokio::test]
async fn responder_abandons_a_peer_that_exceeds_the_aggregate_deadline() {
    let (protocol_notif, _, _, _transactions, _shutdown) = setup(1).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let mut framed = park_responder_awaiting_transactions(&protocol_notif, &peer).await;

    // Set up over real time so socket round-trips cannot race the auto-advancing clock; only the
    // trickle below needs the clock moved.
    tokio::time::pause();
    let txn = create_transactions(1).remove(0);
    trickle_until_abandoned(&mut framed, &txn).await;
}

/// The same guarantee on the initiator side, which is the one that matters most: initiators are
/// serialised behind a single permit, so an unbounded exchange wedges mempool sync node-wide. This
/// also covers opening the substream, which is inside the deadline.
#[tokio::test]
async fn initiator_abandons_a_peer_that_exceeds_the_aggregate_deadline() {
    let (_, connectivity_manager_state, _, _transactions, _shutdown) = setup(1).await;
    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let node2 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (_node1_conn, node1_mock, node2_conn, _) =
        create_peer_connection_mock_pair(node1.to_peer(), node2.to_peer()).await;

    connectivity_manager_state.publish_event(ConnectivityEvent::PeerConnected(node2_conn.into()));

    let substream = node1_mock.next_incoming_substream().await.unwrap();
    let mut framed = framing::canonical(substream, MAX_FRAME_SIZE);
    // The initiator opens with its inventory and then waits for our transactions.
    let _inventory: proto::TransactionInventory = read_message(&mut framed).await;

    tokio::time::pause();
    let txn = create_transactions(1).remove(0);
    trickle_until_abandoned(&mut framed, &txn).await;
}

/// The M4 guarantee itself: by the time `run()` returns, the peer protocol tasks must be gone, not
/// merely told to stop. `JoinSet::drop` aborts without awaiting, so a peer task — and the `Mempool`
/// clone it holds — could otherwise outlive the service reporting itself shut down. If the task has
/// really been dropped, its end of the substream is closed and ours reads EOF.
#[tokio::test]
async fn peer_tasks_are_gone_by_the_time_run_returns() {
    let (protocol_notif_tx, protocol_notif_rx) = mpsc::channel(1);
    let (mempool, _transactions) = new_mempool_with_transactions(1).await;
    let (connectivity, connectivity_mock) = create_connectivity_mock();
    let connectivity_state = connectivity_mock.spawn();
    let (block_event_sender, _) = broadcast::channel(1);
    let block_receiver = block_event_sender.subscribe();

    let shutdown = Shutdown::new();
    let protocol = MempoolSyncProtocol::new(
        Default::default(),
        protocol_notif_rx,
        mempool,
        connectivity,
        PeerBanPeriods::default(),
        block_receiver,
        shutdown.to_signal(),
    );
    let running = task::spawn(protocol.run());
    connectivity_state.wait_until_event_receivers_ready().await;

    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let mut framed = park_responder_awaiting_transactions(&protocol_notif_tx, &peer).await;

    shutdown.trigger();
    tokio::time::timeout(Duration::from_secs(30), running)
        .await
        .expect("run() did not return after shutdown was triggered")
        .unwrap();

    // `run()` has returned. The peer task must already be gone, so this reads EOF rather than
    // blocking on a substream something is still holding.
    let next = tokio::time::timeout(Duration::from_secs(5), framed.next())
        .await
        .expect("peer task still held the substream after run() returned");
    assert!(
        next.is_none(),
        "expected EOF once the peer task was joined, got {next:?}"
    );
}

/// Only one initiator runs at a time, and the ones that miss the permit decline rather than queue.
///
/// Queueing was unbounded in practice: every reorg and `BlockSyncComplete` resets `num_synched` and
/// spawns an initiator per connection, and runs were observed with 155-218 parked on the permit,
/// each holding a `Mempool` clone and through it the node's blockchain database handle. Declining
/// costs nothing a waiter would have achieved — a waiter re-checks `num_synched` and usually
/// returns without doing anything — and the peer is retried on the next connectivity or block
/// event.
///
/// The discriminator is what happens *after* the permit is released. Simply observing that the
/// second peer gets no substream while the permit is held proves nothing: a queued initiator has
/// not opened one either. So this releases the permit and then checks the second peer is still not
/// contacted — which is only true if it gave up rather than waited its turn.
#[tokio::test]
async fn a_second_initiator_declines_instead_of_queueing_for_the_permit() {
    let (_, connectivity_manager_state, _, _transactions, _shutdown) = setup(1).await;

    let node1 = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let busy_peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let second_peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (_busy_conn, busy_mock, busy_peer_conn, _) =
        create_peer_connection_mock_pair(node1.to_peer(), busy_peer.to_peer()).await;
    let (_second_conn, second_mock, second_peer_conn, _) =
        create_peer_connection_mock_pair(node1.to_peer(), second_peer.to_peer()).await;

    // The first peer takes the permit and holds it: accept its substream and never answer, so its
    // exchange stays in flight.
    connectivity_manager_state.publish_event(ConnectivityEvent::PeerConnected(busy_peer_conn.into()));
    let substream = busy_mock.next_incoming_substream().await.unwrap();
    let mut busy_framed = framing::canonical(substream, MAX_FRAME_SIZE);
    let _inventory: proto::TransactionInventory = read_message(&mut busy_framed).await;

    // A second connection arrives while the permit is held.
    connectivity_manager_state.publish_event(ConnectivityEvent::PeerConnected(second_peer_conn.into()));
    tokio::task::yield_now().await;

    // Release the permit by tearing down the first exchange. A queued initiator would wake here and
    // open its substream; one that declined is already gone.
    drop(busy_framed);

    let opened = tokio::time::timeout(Duration::from_secs(5), second_mock.next_incoming_substream()).await;
    assert!(
        !matches!(opened, Ok(Some(_))),
        "second initiator opened a substream once the permit was released; it queued instead of declining"
    );
}

/// A peer gets one responder exchange at a time: a second concurrent substream is closed, and the first still completes
#[tokio::test]
async fn a_second_concurrent_responder_from_the_same_peer_is_closed() {
    let (protocol_notif, _, mempool, _transactions, _shutdown) = setup(1).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let mut first = park_responder_awaiting_transactions(&protocol_notif, &peer).await;

    let mut second = open_inbound_substream(&protocol_notif, &peer).await;
    assert_closed_unanswered(&mut second).await;

    let txn = create_transactions(1).remove(0);
    write_message(&mut first, transaction_item(&txn)).await;
    write_message(&mut first, proto::TransactionItem::empty()).await;
    assert!(first.next().await.is_none());
    assert!(get_snapshot(&mempool).await.contains(&txn));
}

/// Responder exchanges from all peers together are capped
#[tokio::test]
async fn a_responder_over_the_total_limit_is_closed() {
    let (protocol_notif, _, _, _transactions, _shutdown) = setup(1).await;
    let mut parked = Vec::new();
    for _ in 0..MAX_INBOUND_SYNCS_TOTAL {
        let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
        parked.push(park_responder_awaiting_transactions(&protocol_notif, &peer).await);
    }

    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let mut over_limit = open_inbound_substream(&protocol_notif, &peer).await;
    assert_closed_unanswered(&mut over_limit).await;
}

fn excess_sig_bytes(txn: &Transaction) -> Vec<u8> {
    txn.first_kernel_excess_sig().unwrap().get_signature().to_vec()
}

#[tokio::test]
async fn responder_streams_unmatched_transactions_and_requests_missing_indexes() {
    let (mempool, transactions) = new_mempool_with_transactions(3).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (sock_in, sock_out) = MemorySocket::new_pair();
    let responder = task::spawn(async move {
        MempoolPeerProtocol::new(
            Default::default(),
            framing::canonical(sock_in, MAX_FRAME_SIZE),
            MAX_FRAME_SIZE,
            peer.node_id().clone(),
            mempool,
        )
        .start_responder()
        .await
    });

    let mut framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    // Index 3 repeats index 0: only the first occurrence counts as held, so the repeat is missing.
    let inventory = proto::TransactionInventory {
        items: vec![
            excess_sig_bytes(&transactions[0]),
            vec![0xAA; 32],
            excess_sig_bytes(&transactions[2]),
            excess_sig_bytes(&transactions[0]),
        ],
    };
    write_message(&mut framed, inventory).await;

    // Only the transaction the peer did not list is streamed back
    let item: proto::TransactionItem = read_message(&mut framed).await;
    let streamed = item
        .transaction
        .unwrap()
        .body
        .unwrap()
        .kernels
        .remove(0)
        .excess_sig
        .unwrap();
    assert_eq!(streamed.signature, excess_sig_bytes(&transactions[1]));
    let stop: proto::TransactionItem = read_message(&mut framed).await;
    assert!(stop.transaction.is_none());

    let missing: proto::InventoryIndexes = read_message(&mut framed).await;
    assert_eq!(missing.indexes, vec![1, 3]);

    // Send nothing back and let the responder finish
    write_message(&mut framed, proto::TransactionItem::empty()).await;
    responder.await.unwrap().unwrap();
}

#[tokio::test]
async fn responder_rejects_an_inventory_item_that_is_not_an_excess_signature() {
    let (mempool, transactions) = new_mempool_with_transactions(2).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (sock_in, sock_out) = MemorySocket::new_pair();
    let responder = task::spawn(async move {
        MempoolPeerProtocol::new(
            Default::default(),
            framing::canonical(sock_in, MAX_FRAME_SIZE),
            MAX_FRAME_SIZE,
            peer.node_id().clone(),
            mempool,
        )
        .start_responder()
        .await
    });

    let mut framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    let inventory = proto::TransactionInventory {
        items: vec![excess_sig_bytes(&transactions[0]), vec![0xAA; 33]],
    };
    write_message(&mut framed, inventory).await;

    let err = responder.await.unwrap().unwrap_err();
    assert!(
        matches!(err, MempoolProtocolError::InvalidInventoryItem {
            index: 1,
            len: 33,
            expected: 32,
            ..
        }),
        "unexpected error: {err}"
    );
    // Nothing was streamed before the substream closed
    assert!(framed.next().await.is_none());
}

/// The wire bytes of field `tag` holding `contents`
fn len_field(tag: u32, contents: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(contents.len() + 16);
    prost::encoding::encode_key(tag, prost::encoding::WireType::LengthDelimited, &mut buf);
    prost::encoding::encode_varint(contents.len() as u64, &mut buf);
    buf.extend_from_slice(contents);
    buf
}

/// Empty elements of the repeated field `tag` (two bytes each on the wire) that fill a frame
fn frame_of_empty_elements(tag: u32) -> Vec<u8> {
    len_field(tag, &[]).repeat(MAX_FRAME_SIZE / 2 - 16)
}

/// Checks that prost alone accepts `flood` and the decode budget rejects it. Callers pass a flood just over the
/// budget, never a full frame: prost-decoding a full frame of empty elements costs hundreds of MB, and the lib tests
/// run in parallel.
fn assert_prost_accepts_but_budget_rejects<T>(flood: &[u8])
where T: prost::Message + Default + tari_comms::decode_budget::DecodeBudget {
    T::decode(flood).expect("prost alone accepts the flood");
    tari_comms::decode_budget::check_decode_budget::<T>(flood, shared_proto::MESSAGE_MAX_DECODE_ITEMS)
        .expect_err("the decode budget rejects the flood");
}

fn is_decode_budget_error(err: &MempoolProtocolError) -> bool {
    matches!(err, MempoolProtocolError::DecodeFailed { source, .. } if source.to_string().contains("decode budget"))
}

/// An inventory frame of empty items is rejected by the decode budget before prost decodes it. Prost alone would
/// accept it (~1.5M `Vec`s for a full frame), so the error being a decode-budget `DecodeFailed`, rather than
/// `InvalidInventoryItem`, shows the frame never reached prost.
#[tokio::test]
async fn responder_rejects_an_inventory_frame_of_empty_items_before_decoding_it() {
    // Inventory.items is tag 1
    assert_prost_accepts_but_budget_rejects::<proto::TransactionInventory>(
        &len_field(1, &[]).repeat(shared_proto::MESSAGE_MAX_DECODE_ITEMS + 1),
    );
    let inventory = frame_of_empty_elements(1);
    assert!(inventory.len() <= MAX_FRAME_SIZE);

    let (mempool, _) = new_mempool_with_transactions(1).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (sock_in, sock_out) = MemorySocket::new_pair();
    let responder = task::spawn(async move {
        MempoolPeerProtocol::new(
            Default::default(),
            framing::canonical(sock_in, MAX_FRAME_SIZE),
            MAX_FRAME_SIZE,
            peer.node_id().clone(),
            mempool,
        )
        .start_responder()
        .await
    });

    let mut framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    framed.send(Bytes::from(inventory)).await.unwrap();

    let err = responder.await.unwrap().unwrap_err();
    assert!(is_decode_budget_error(&err), "unexpected error: {err}");
    assert!(framed.next().await.is_none());
}

/// A peer that announces one unknown transaction and answers the request for it with a frame of empty inputs is
/// rejected by the decode budget; a legitimate transaction in the same place is inserted.
#[tokio::test]
async fn responder_rejects_a_transaction_frame_of_empty_inputs_before_decoding_it() {
    // TransactionItem.transaction (1) -> Transaction.body (2) -> AggregateBody.inputs (1)
    let item_of_empty_inputs = |count: usize| len_field(1, &len_field(2, &len_field(1, &[]).repeat(count)));
    assert_prost_accepts_but_budget_rejects::<proto::TransactionItem>(&item_of_empty_inputs(
        shared_proto::MESSAGE_MAX_DECODE_ITEMS + 1,
    ));
    // The frame actually sent fills MAX_FRAME_SIZE; it is only ever checked against the budget, never decoded
    let flood = item_of_empty_inputs(MAX_FRAME_SIZE / 2 - 32);
    assert!(flood.len() <= MAX_FRAME_SIZE);

    for send_flood in [true, false] {
        let (mempool, _) = new_mempool_with_transactions(1).await;
        let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
        let (sock_in, sock_out) = MemorySocket::new_pair();
        let responder_mempool = mempool.clone();
        let responder = task::spawn(async move {
            MempoolPeerProtocol::new(
                Default::default(),
                framing::canonical(sock_in, MAX_FRAME_SIZE),
                MAX_FRAME_SIZE,
                peer.node_id().clone(),
                responder_mempool,
            )
            .start_responder()
            .await
        });

        let mut framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
        let unknown = create_transactions(1).remove(0);
        let inventory = proto::TransactionInventory {
            items: vec![excess_sig_bytes(&unknown)],
        };
        write_message(&mut framed, inventory).await;
        loop {
            let item: proto::TransactionItem = read_message(&mut framed).await;
            if item.transaction.is_none() {
                break;
            }
        }
        let indexes: proto::InventoryIndexes = read_message(&mut framed).await;
        assert_eq!(indexes.indexes, vec![0]);

        if send_flood {
            framed.send(Bytes::from(flood.clone())).await.unwrap();
            let err = responder.await.unwrap().unwrap_err();
            assert!(is_decode_budget_error(&err), "unexpected error: {err}");
        } else {
            write_message(&mut framed, transaction_item(&unknown)).await;
            write_message(&mut framed, proto::TransactionItem::empty()).await;
            responder.await.unwrap().unwrap();
            let inserted = get_snapshot(&mempool).await;
            assert!(
                inserted
                    .iter()
                    .any(|tx| excess_sig_bytes(tx) == excess_sig_bytes(&unknown))
            );
        }
    }
}

/// The largest inventory one frame can carry: 32-byte items at 34 wire bytes each
const MAX_FRAME_INVENTORY_ITEMS: usize = MAX_FRAME_SIZE / 34;

/// An `InventoryIndexes` reply naming every item of the largest inventory a frame can carry decodes under its cap
#[test]
fn indexes_for_the_largest_inventory_a_frame_can_carry_round_trip() {
    let largest_inventory = proto::TransactionInventory {
        items: vec![vec![0xAA; 32]; MAX_FRAME_INVENTORY_ITEMS],
    };
    assert!(largest_inventory.encoded_len() <= MAX_FRAME_SIZE);

    #[allow(clippy::cast_possible_truncation)]
    let indexes = proto::InventoryIndexes {
        indexes: (0..MAX_FRAME_INVENTORY_ITEMS as u32).collect(),
    };
    let frame = BytesMut::from(indexes.encode_to_vec().as_slice());
    let charged =
        tari_comms::decode_budget::check_decode_budget::<proto::InventoryIndexes>(&frame, usize::MAX).unwrap();
    assert!(charged <= INVENTORY_INDEXES_MAX_DECODE_ITEMS, "{charged}");

    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let decoded: proto::InventoryIndexes =
        decode_frame(frame, INVENTORY_INDEXES_MAX_DECODE_ITEMS, peer.node_id()).unwrap();
    assert_eq!(decoded, indexes);
}

/// prost accepts `InventoryIndexes.indexes` unpacked (one varint per element), which the budget charges one item per
/// element: a full frame of them is rejected before prost decodes it
#[test]
fn an_unpacked_indexes_flood_is_rejected_before_decoding_it() {
    // `indexes` (tag 1) as a varint: two bytes per element
    let element = [0x08, 0x00];
    // Prost alone accepts unpacked indexes (checked on a small list; never prost-decode a full frame in a test)
    assert_eq!(
        proto::InventoryIndexes::decode(element.repeat(1_000).as_slice())
            .unwrap()
            .indexes
            .len(),
        1_000
    );

    let flood = element.repeat(MAX_FRAME_SIZE / 2);
    assert!(flood.len() <= MAX_FRAME_SIZE);
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let err = decode_frame::<proto::InventoryIndexes>(
        BytesMut::from(flood.as_slice()),
        INVENTORY_INDEXES_MAX_DECODE_ITEMS,
        peer.node_id(),
    )
    .unwrap_err();
    assert!(is_decode_budget_error(&err), "unexpected error: {err}");
}

/// Runs an initiator with a mempool of `num_transactions`, plays a responder that sends no transactions and replies
/// with `indexes`, and returns the initiator's result and the transactions it sent back
async fn initiator_answering_indexes(
    num_transactions: usize,
    indexes: Vec<u32>,
) -> (Result<(), MempoolProtocolError>, Vec<proto::TransactionItem>) {
    let (mempool, _transactions) = new_mempool_with_transactions(num_transactions).await;
    let peer_node = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (sock_in, sock_out) = MemorySocket::new_pair();
    let mut peer = framing::canonical(sock_in, MAX_FRAME_SIZE);
    let framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    let initiator = task::spawn(async move {
        MempoolPeerProtocol::new(
            Default::default(),
            framed,
            MAX_FRAME_SIZE,
            peer_node.node_id().clone(),
            mempool,
        )
        .start_initiator()
        .await
    });

    let inventory: proto::TransactionInventory = read_message(&mut peer).await;
    assert_eq!(inventory.items.len(), num_transactions);
    write_message(&mut peer, proto::TransactionItem::empty()).await;
    write_message(&mut peer, proto::InventoryIndexes { indexes }).await;

    let result = initiator.await.unwrap();
    let mut sent = Vec::new();
    while let Some(Ok(frame)) = peer.next().await {
        let item = proto::TransactionItem::decode(frame.freeze()).unwrap();
        if item.transaction.is_none() {
            break;
        }
        sent.push(item);
    }
    (result, sent)
}

/// A repeated index is sent once
#[tokio::test]
async fn the_initiator_sends_each_requested_transaction_once() {
    let (result, sent) = initiator_answering_indexes(2, vec![1, 1]).await;
    result.unwrap();
    assert_eq!(sent.len(), 1);
}

/// An index past the advertised inventory is rejected, and nothing is sent
#[tokio::test]
async fn the_initiator_rejects_an_index_it_did_not_advertise() {
    let (result, sent) = initiator_answering_indexes(2, vec![2]).await;
    assert!(
        matches!(
            result,
            Err(MempoolProtocolError::InventoryIndexOutOfRange { index: 2, max: 2, .. })
        ),
        "unexpected result: {result:?}"
    );
    assert!(sent.is_empty());
}

/// A reply asking for more indexes than inventory items were sent is rejected, and nothing is sent
#[tokio::test]
async fn the_initiator_rejects_more_indexes_than_it_sent_items() {
    let (result, sent) = initiator_answering_indexes(2, vec![0; 3]).await;
    assert!(
        matches!(
            result,
            Err(MempoolProtocolError::TooManyInventoryIndexes { count: 3, max: 2, .. })
        ),
        "unexpected result: {result:?}"
    );
    assert!(sent.is_empty());
}

/// A peer that answers the request for its announced transaction with one whose covenant is over the token limit is
/// cut off with `MessageConversionFailed` before the mempool sees it, and is not banned
#[tokio::test]
async fn responder_rejects_a_transaction_with_a_covenant_over_the_token_limit_without_a_ban() {
    let (protocol_notif, connectivity_manager_state, mempool, transactions, _shutdown) = setup(1).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let mut framed = park_responder_awaiting_transactions(&protocol_notif, &peer).await;

    let over_limit = proto::TransactionItem {
        transaction: Some(transaction_proto_with_covenant(&covenant_over_token_limit())),
    };
    write_message(&mut framed, over_limit).await;
    // The responder drops the exchange on the conversion error
    assert!(framed.next().await.is_none());

    assert_eq!(get_snapshot(&mempool).await.len(), transactions.len());
    assert!(connectivity_manager_state.take_banned_peers().await.is_empty());
}

/// The conversion error the responder above stops on
#[tokio::test]
async fn validate_and_insert_reports_a_covenant_over_the_token_limit_as_a_conversion_failure() {
    let (mempool, _) = new_mempool_with_transactions(0).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (sock, _other) = MemorySocket::new_pair();
    let mut protocol = MempoolPeerProtocol::new(
        Default::default(),
        framing::canonical(sock, MAX_FRAME_SIZE),
        MAX_FRAME_SIZE,
        peer.node_id().clone(),
        mempool.clone(),
    );
    let err = protocol
        .validate_and_insert_transaction(transaction_proto_with_covenant(&covenant_over_token_limit()))
        .await
        .unwrap_err();
    match err {
        MempoolProtocolError::MessageConversionFailed { message, .. } => {
            assert!(message.contains("exceeded the maximum of 128 tokens"), "{message}")
        },
        other => panic!("unexpected error: {other}"),
    }
    assert!(get_snapshot(&mempool).await.is_empty());
}

const _: () = assert!(MAX_FRAME_SIZE > MAX_BLOCK_TEMPLATE_BODY_BYTES);

/// A frame limit small enough that a test transaction can exceed it cheaply
const SMALL_FRAME_SIZE: usize = 64 * 1024;

/// `template` with its inputs replaced by `num_inputs` copies of its first one: a cheap way to make a large transaction
fn with_repeated_input(template: &Transaction, num_inputs: usize) -> Transaction {
    Transaction::new(
        vec![template.body.inputs()[0].clone(); num_inputs],
        template.body.outputs().clone(),
        template.body.kernels().clone(),
        Default::default(),
        Default::default(),
    )
}

/// A new transaction whose `TransactionItem` encodes to more than `size` bytes
fn transaction_encoding_larger_than(size: usize) -> Transaction {
    let template = create_transactions(1).remove(0);
    let input_size = template.body.inputs()[0].get_serialized_size().unwrap();
    let txn = with_repeated_input(&template, size / input_size + 1);
    assert!(transaction_item(&txn).encoded_len() > size);
    txn
}

/// Runs a full exchange between two mempools whose substream and protocol both use `max_frame_size`
async fn sync_with_frame_size(initiator: Mempool, responder: Mempool, max_frame_size: usize) {
    sync_with_configs(
        (initiator, Default::default()),
        (responder, Default::default()),
        max_frame_size,
    )
    .await;
}

/// Runs a full exchange between two mempools, each with its own config
async fn sync_with_configs(
    (initiator, initiator_config): (Mempool, MempoolServiceConfig),
    (responder, responder_config): (Mempool, MempoolServiceConfig),
    max_frame_size: usize,
) {
    let initiator_node = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let responder_node = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (sock_in, sock_out) = MemorySocket::new_pair();
    let mut responder = MempoolPeerProtocol::new(
        responder_config,
        framing::canonical(sock_in, max_frame_size),
        max_frame_size,
        initiator_node.node_id().clone(),
        responder,
    );
    let initiator = MempoolPeerProtocol::new(
        initiator_config,
        framing::canonical(sock_out, max_frame_size),
        max_frame_size,
        responder_node.node_id().clone(),
        initiator,
    );
    let (initiated, responded) = tokio::join!(initiator.start_initiator(), responder.start_responder());
    initiated.unwrap();
    responded.unwrap();
}

/// A pooled transaction too large for the frame is left out, and everything else is still exchanged both ways, whether
/// the node holding it streams its transactions as the responder or sends the requested ones as the initiator
#[tokio::test]
async fn a_transaction_over_the_frame_limit_is_skipped_and_the_sync_completes() {
    for a_initiates in [true, false] {
        let (mempool_a, normal_a) = new_mempool_with_transactions(2).await;
        let oversized = transaction_encoding_larger_than(SMALL_FRAME_SIZE);
        assert!(mempool_a.insert(Arc::new(oversized.clone())).await.unwrap().is_stored());
        let (mempool_b, normal_b) = new_mempool_with_transactions(2).await;

        if a_initiates {
            sync_with_frame_size(mempool_a.clone(), mempool_b.clone(), SMALL_FRAME_SIZE).await;
        } else {
            sync_with_frame_size(mempool_b.clone(), mempool_a.clone(), SMALL_FRAME_SIZE).await;
        }

        let in_b = get_snapshot(&mempool_b).await;
        assert_eq!(in_b.len(), 4, "a_initiates: {a_initiates}");
        assert!(normal_a.iter().chain(&normal_b).all(|tx| in_b.contains(tx)));
        assert!(!in_b.contains(&oversized));
        let in_a = get_snapshot(&mempool_a).await;
        assert_eq!(in_a.len(), 5, "a_initiates: {a_initiates}");
        assert!(normal_b.iter().all(|tx| in_a.contains(tx)));
    }
}

/// A peer configured for twice our `initial_sync_max_transactions` still syncs with us, whichever side initiates: we
/// ask for only our limit of its inventory as the responder, discard the rest of its stream as the initiator, and take
/// in at most our limit either way
#[tokio::test]
async fn a_peer_configured_for_more_transactions_still_syncs() {
    const OUR_MAX: usize = 2;
    let config = |initial_sync_max_transactions| MempoolServiceConfig {
        initial_sync_max_transactions,
        ..Default::default()
    };
    for we_initiate in [true, false] {
        let (ours, _) = new_mempool_with_transactions(0).await;
        let (theirs, their_txns) = new_mempool_with_transactions(2 * OUR_MAX).await;
        let us = (ours.clone(), config(OUR_MAX));
        let them = (theirs, config(2 * OUR_MAX));
        if we_initiate {
            sync_with_configs(us, them, MAX_FRAME_SIZE).await;
        } else {
            sync_with_configs(them, us, MAX_FRAME_SIZE).await;
        }

        let in_ours = get_snapshot(&ours).await;
        assert_eq!(in_ours.len(), OUR_MAX, "we_initiate: {we_initiate}");
        assert!(in_ours.iter().all(|tx| their_txns.contains(tx)));
    }
}

/// Spawns a responder limited to `initial_sync_max_transactions` of 2 over an empty mempool, sends it an inventory of
/// `num_items` unknown transactions and returns our end of the substream, its task and the indexes it asked for
async fn responder_limited_to_two(
    num_items: usize,
) -> (
    CanonicalFraming<MemorySocket>,
    task::JoinHandle<Result<(), MempoolProtocolError>>,
    Vec<u32>,
) {
    let (mempool, _) = new_mempool_with_transactions(0).await;
    let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
    let (sock_in, sock_out) = MemorySocket::new_pair();
    let config = MempoolServiceConfig {
        initial_sync_max_transactions: 2,
        ..Default::default()
    };
    let responder = task::spawn(async move {
        MempoolPeerProtocol::new(
            config,
            framing::canonical(sock_in, MAX_FRAME_SIZE),
            MAX_FRAME_SIZE,
            peer.node_id().clone(),
            mempool,
        )
        .start_responder()
        .await
    });

    let mut framed = framing::canonical(sock_out, MAX_FRAME_SIZE);
    let inventory = proto::TransactionInventory {
        items: (0..num_items).map(|i| vec![u8::try_from(i).unwrap(); 32]).collect(),
    };
    write_message(&mut framed, inventory).await;
    let stop: proto::TransactionItem = read_message(&mut framed).await;
    assert!(stop.transaction.is_none());
    let missing: proto::InventoryIndexes = read_message(&mut framed).await;
    (framed, responder, missing.indexes)
}

/// The responder only asks for the part of a longer inventory that is within its own limit
#[tokio::test]
async fn responder_asks_only_for_its_limit_of_a_longer_inventory() {
    let (mut framed, responder, indexes) = responder_limited_to_two(4).await;
    assert_eq!(indexes, vec![0, 1]);
    write_message(&mut framed, proto::TransactionItem::empty()).await;
    responder.await.unwrap().unwrap();
}

/// The responder takes no more transactions than it asked for
#[tokio::test]
async fn responder_rejects_more_transactions_than_it_asked_for() {
    // Fewer than its limit of 2, so it is the request and not the limit that caps what it takes
    let (mut framed, responder, indexes) = responder_limited_to_two(1).await;
    assert_eq!(indexes, vec![0]);
    let items = create_transactions(2)
        .iter()
        .map(transaction_item)
        .chain([proto::TransactionItem::empty()])
        .collect::<Vec<_>>();
    for item in items {
        // The responder may already have closed the substream
        framed.send(item.to_encoded_bytes().into()).await.ok();
    }
    let result = responder.await.unwrap();
    assert!(
        matches!(result, Err(MempoolProtocolError::TooManyTransactions { max: 1, .. })),
        "unexpected result: {result:?}"
    );
}

/// A skipped transaction does not use up one of the `initial_sync_max_transactions` slots
#[tokio::test]
async fn skipped_transactions_do_not_count_towards_the_send_cap() {
    let oversized = Arc::new(transaction_encoding_larger_than(SMALL_FRAME_SIZE));
    let normal = create_transactions(3);
    // The cap is 2: with three that fit, two are sent; with one that fits, it is sent
    for (num_normal, expected) in [(3, 2), (1, 1)] {
        let (mempool, _) = new_mempool_with_transactions(0).await;
        let peer = build_node_identity(PeerFeatures::COMMUNICATION_NODE);
        let (sock_in, sock_out) = MemorySocket::new_pair();
        let config = MempoolServiceConfig {
            initial_sync_max_transactions: 2,
            ..Default::default()
        };
        let mut protocol = MempoolPeerProtocol::new(
            config,
            framing::canonical(sock_in, SMALL_FRAME_SIZE),
            SMALL_FRAME_SIZE,
            peer.node_id().clone(),
            mempool,
        );
        let mut txns = vec![oversized.clone()];
        txns.extend(normal.iter().take(num_normal).cloned().map(Arc::new));
        protocol.write_transactions(txns).await.unwrap();

        let mut framed = framing::canonical(sock_out, SMALL_FRAME_SIZE);
        let mut sent = Vec::new();
        while let Some(txn) = read_message::<_, proto::TransactionItem>(&mut framed).await.transaction {
            sent.push(Transaction::try_from(txn).unwrap());
        }
        assert_eq!(sent, normal[..expected]);
    }
}

/// A transaction whose body is as large as the mempool admits fits in a frame
#[test]
fn the_frame_carries_a_transaction_at_the_admission_limit() {
    let template = create_transactions(1).remove(0);
    let input_size = template.body.inputs()[0].get_serialized_size().unwrap();
    let one_input_size = with_repeated_input(&template, 1).body.get_serialized_size().unwrap();
    let txn = with_repeated_input(
        &template,
        1 + (MAX_BLOCK_TEMPLATE_BODY_BYTES - one_input_size) / input_size,
    );
    let body_size = txn.body.get_serialized_size().unwrap();
    assert!(
        body_size <= MAX_BLOCK_TEMPLATE_BODY_BYTES && body_size + input_size > MAX_BLOCK_TEMPLATE_BODY_BYTES,
        "{body_size}"
    );
    assert!(transaction_item(&txn).encoded_len() <= MAX_FRAME_SIZE);
}
