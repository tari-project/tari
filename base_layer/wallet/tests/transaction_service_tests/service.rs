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
use std::{collections::HashMap, mem::size_of, sync::Arc, time::Duration};

use blake2::Blake2b;
use chacha20poly1305::{Key, KeyInit, XChaCha20Poly1305};
use chrono::{Days, Utc};
use digest::consts::{U32, U64};
use minotari_wallet::{
    base_node_service::{
        BaseNodeServiceInitializer,
        handle::{BaseNodeEvent, BaseNodeServiceHandle},
        service::BaseNodeState,
    },
    connectivity_service::{WalletConnectivityHandle, WalletConnectivityInitializer, WalletConnectivityInterface},
    output_manager_service::{
        OutputManagerServiceInitializer,
        UtxoSelectionCriteria,
        config::OutputManagerServiceConfig,
        error::{OutputManagerError, OutputManagerStorageError},
        handle::{OutputManagerEvent, OutputManagerHandle},
        service::OutputManagerService,
        storage::{
            OutputSource,
            OutputStatus,
            database::{OutputBackendQuery, OutputManagerBackend, OutputManagerDatabase},
            models::{DbWalletOutput, KnownOneSidedPaymentScript},
            sqlite_db::{OutputManagerSqliteDatabase, ReceivedOutputInfoForBatch, SpentOutputInfoForBatch},
        },
    },
    storage::{
        database::WalletDatabase,
        sqlite_db::wallet::WalletSqliteDatabase,
        sqlite_utilities::{WalletDbConnection, run_migration_and_create_sqlite_connection},
    },
    test_utils::{make_wallet_database_memory_connection, random_string},
    transaction_service::{
        TransactionServiceInitializer,
        config::TransactionServiceConfig,
        error::{TransactionServiceError, TransactionStorageError},
        handle::{TransactionEvent, TransactionServiceHandle},
        service::TransactionService,
        storage::{
            database::{DbKeyValuePair, TransactionBackend, TransactionDatabase, WriteOperation},
            models::{CompletedTransaction, TxCancellationReason, WalletTransaction},
            sqlite_db::TransactionServiceSqliteDatabase,
        },
    },
    util::watch::Watch,
    utxo_scanner_service::{
        handle::{UtxoScannerEvent, UtxoScannerHandle},
        imported_output_source_address,
        initializer::UtxoScannerServiceInitializer,
        service::ScannedBlock,
        uxto_scanner_service_builder::{UtxoScannerMode, UtxoScannerServiceBuilder},
    },
};
use rand::Rng;
use tari_common_sqlite::{
    DbProfile,
    connection::{DbConnection, DbConnectionUrl},
};
use tari_common_types::{
    chain_metadata::ChainMetadata,
    seeds::cipher_seed::CipherSeed,
    tari_address::{TariAddress, TariAddressFeatures},
    transaction::{LegacyImportStatus, LegacyTransactionStatus, TransactionDirection, TxId},
    types::{
        ComAndPubSignature,
        CompressedCommitment,
        CompressedPublicKey,
        CompressedSignature,
        FixedHash,
        HashOutput,
        PrivateKey,
    },
};
use tari_comms::{
    PeerConnection,
    multiaddr::Multiaddr,
    peer_manager::{NodeIdentity, PeerFeatures},
    protocol::rpc::{NamedProtocolService, mock::MockRpcServer},
    test_utils::node_identity::build_node_identity,
    transports::MemoryTransport,
};
use tari_core::base_node::{
    proto::wallet_rpc::{TxLocation, TxQueryResponse},
    rpc::BaseNodeWalletRpcServer,
};
use tari_crypto::{commitment::HomomorphicCommitmentFactory, hashing::DomainSeparatedHasher, keys::SecretKey as SK};
use tari_hashing::OfflineSigningPayloadHashDomain;
use tari_node_components::blocks::BlockHeader as NodeBlockHeader;
use tari_p2p::Network;
use tari_script::{
    CompressedCheckSigSchnorrSignature,
    ExecutionStack,
    Opcode,
    StackItem,
    TariScript,
    inputs,
    push_pubkey_script,
};
use tari_service_framework::{RegisterHandle, StackBuilder, reply_channel};
use tari_shutdown::{Shutdown, ShutdownSignal};
use tari_test_utils::random;
use tari_transaction_components::{
    consensus::{ConsensusConstantsBuilder, ConsensusManager},
    crypto_factories::CryptoFactories,
    fee::{Fee, addressed_output_memo, recipient_output_features_and_scripts_size},
    key_manager::{
        ConfidentialOutputHasher,
        RecoveryProvenance,
        TariKeyAndId,
        TariKeyId,
        TransactionKeyManagerInterface,
    },
    offline_signing::{
        ConfirmationMode,
        ConfirmedPayload,
        OfflinePayload,
        PayloadSummary,
        PaymentRecipient,
        models::{
            PayloadIntegritySignature,
            PrepareOneSidedTransactionForSigningResult,
            SignedOneSidedTransactionResult,
            SignedOneSidedWithdrawMultisigTransactionResult,
            SignedTransactionResult,
            TransactionResult,
        },
        one_sided_signer::{multisig_pending_output, withdraw_pending_output},
        prepare_withdraw_multisig_transaction,
        present_payload_summary,
    },
    rpc::models::{TipInfoResponse, TxSubmissionRejectionReason, TxSubmissionResponse},
    tari_amount::*,
    transaction_builder::{TransactionBuilder, TransactionBuilderError},
    transaction_components::{
        EncryptedData,
        KernelBuilder,
        OutputFeatures,
        RangeProofType,
        Transaction,
        TransactionOutput,
        WalletOutput,
        WalletOutputBuilder,
        covenants::Covenant,
        memo_field::{MemoField, TxType},
        one_sided::{
            diffie_hellman_stealth_domain_hasher,
            public_key_to_output_encryption_key,
            public_key_to_output_spending_key,
        },
    },
    validation::transaction::TransactionInternalConsistencyValidator,
};
use tari_transaction_key_manager::{
    legacy_key_manager::{
        LegacyTransactionKeyManagerInitializer,
        LegacyTransactionKeyManagerInterface,
        LegacyTransactionKeyManagerWrapper,
        MemoryKeyManager,
        create_new_random_key_manager,
        wallet_types::{LegacyWalletType, ProvidedKeysWallet},
    },
    storage::sqlite_db::TransactionKeyManagerSqliteDatabase,
};
use tari_utilities::{ByteArray, SafePassword, epoch_time::EpochTime};
use tempfile::tempdir;
use tokio::{
    sync::{broadcast, broadcast::channel},
    task,
    time::sleep,
};
use url::Url;

use crate::support::{
    base_node_http_service_mock::{HttpBaseNodeMock, MockHttpClientFactory},
    comms_rpc::{BaseNodeWalletRpcMockService, BaseNodeWalletRpcMockState, UtxosByBlock},
    utils::make_input,
};

pub fn get_next_memory_address() -> Multiaddr {
    let port = MemoryTransport::acquire_next_memsocket_port();
    format!("/memory/{port}").parse().unwrap()
}

pub type MemoryDBKeyManager = LegacyTransactionKeyManagerWrapper<TransactionKeyManagerSqliteDatabase<DbConnection>>;

fn confirmed<P: OfflinePayload>(summary: PayloadSummary<P>) -> ConfirmedPayload<P> {
    let c = present_payload_summary(
        &summary,
        ConfirmationMode::NonInteractive,
        &mut Vec::new(),
        &mut std::io::empty(),
    )
    .unwrap();
    summary.confirm(c).unwrap()
}

async fn setup_transaction_service(
    node_identity: Arc<NodeIdentity>,
    consensus_manager: ConsensusManager,
    factories: CryptoFactories,
    db_connection: WalletDbConnection,
    shutdown_signal: ShutdownSignal,
) -> (
    TransactionServiceHandle,
    OutputManagerHandle<MemoryDBKeyManager>,
    WalletConnectivityHandle<MockHttpClientFactory>,
    MemoryDBKeyManager,
    OutputManagerSqliteDatabase,
) {
    let passphrase = SafePassword::from("My lovely secret passphrase");
    let db = WalletDatabase::new(WalletSqliteDatabase::new(db_connection.clone(), passphrase).unwrap());

    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let key_ga = Key::from_slice(&key);
    let cipher = XChaCha20Poly1305::new(key_ga);

    let ts_backend = TransactionServiceSqliteDatabase::new(db_connection.clone(), cipher.clone());
    let oms_backend = OutputManagerSqliteDatabase::new(db_connection.clone());

    let connection = DbConnection::connect_url(
        &DbConnectionUrl::MemoryShared(random_string(8)),
        Some(5),
        DbProfile::KeyMaterial,
    )
    .unwrap();
    let cipher = CipherSeed::random();
    let mut key = [0u8; size_of::<Key>()];
    rand::rng().fill_bytes(&mut key);
    let key_ga = Key::from_slice(&key);
    let db_cipher = XChaCha20Poly1305::new(key_ga);
    let kms_backend = TransactionKeyManagerSqliteDatabase::init(connection, db_cipher);
    let wallet_type = Arc::new(LegacyWalletType::ProvidedKeys(ProvidedKeysWallet {
        public_spend_key: CompressedPublicKey::from_secret_key(node_identity.secret_key()),
        private_spend_key: Some(node_identity.secret_key().clone()),
        view_key: SK::random(&mut rand::rng()),
        private_comms_key: Some(node_identity.secret_key().clone()),
        birthday: None,
    }));
    let http_node_url = Url::parse("http://127.0.0.1:5434").unwrap();
    let wallet_connectivity_service_mock = WalletConnectivityHandle::new(MockHttpClientFactory::default());
    let handles = StackBuilder::new(shutdown_signal)
        .add_initializer(RegisterHandle::new(wallet_connectivity_service_mock))
        .add_initializer(OutputManagerServiceInitializer::<
            OutputManagerSqliteDatabase,
            MemoryDBKeyManager,
            MockHttpClientFactory,
        >::new(
            OutputManagerServiceConfig::default(),
            oms_backend.clone(),
            factories.clone(),
            Network::LocalNet.into(),
        ))
        .add_initializer(LegacyTransactionKeyManagerInitializer::<
            TransactionKeyManagerSqliteDatabase<_>,
        >::new_with_legacy_storage(
            kms_backend, cipher, factories.clone(), wallet_type.clone()
        ))
        .add_initializer(TransactionServiceInitializer::<
            _,
            MemoryDBKeyManager,
            MockHttpClientFactory,
        >::new(
            TransactionServiceConfig {
                broadcast_monitoring_timeout: Duration::from_secs(5),
                chain_monitoring_timeout: Duration::from_secs(5),
                num_confirmations_required: 0,
                ..Default::default()
            },
            ts_backend,
            node_identity.clone(),
            Network::LocalNet,
            consensus_manager,
            factories.clone(),
            wallet_type,
        ))
        .add_initializer(BaseNodeServiceInitializer::<MockHttpClientFactory>::new())
        .add_initializer(WalletConnectivityInitializer::<MockHttpClientFactory>::new(
            "http://localhost:9001".parse().unwrap(),
            "http://localhost:9001".parse().unwrap(),
        ))
        .add_initializer(UtxoScannerServiceInitializer::<_, MemoryDBKeyManager>::new(
            db,
            Network::LocalNet,
            14,
            http_node_url.clone(),
            http_node_url,
            1,
        ))
        .build()
        .await
        .unwrap();

    let output_manager_handle = handles.expect_handle::<OutputManagerHandle<MemoryDBKeyManager>>();
    let key_manager_handle = handles.expect_handle::<MemoryDBKeyManager>();
    let transaction_service_handle = handles.expect_handle::<TransactionServiceHandle>();
    let connectivity_service_handle = handles.expect_handle::<WalletConnectivityHandle<MockHttpClientFactory>>();

    (
        transaction_service_handle,
        output_manager_handle,
        connectivity_service_handle,
        key_manager_handle,
        oms_backend,
    )
}

/// This struct holds a collection of interfaces that can be used in tests to interact with a Transaction Service that
/// is constructed without a comms layer, base node etc
pub struct TransactionServiceNoCommsInterface {
    transaction_service_handle: TransactionServiceHandle,
    output_manager_service_handle: OutputManagerHandle<MemoryKeyManager>,
    key_manager_handle: MemoryKeyManager,
    _shutdown: Shutdown,
    _mock_rpc_server: MockRpcServer<BaseNodeWalletRpcServer<BaseNodeWalletRpcMockService>>,
    base_node_identity: Arc<NodeIdentity>,
    base_node_rpc_mock_state: BaseNodeWalletRpcMockState,
    _rpc_server_connection: PeerConnection,
    output_manager_service_event_publisher: broadcast::Sender<Arc<OutputManagerEvent>>,
    base_node_service_event_publisher: broadcast::Sender<Arc<BaseNodeEvent>>,
    ts_db: TransactionServiceSqliteDatabase,
    oms_db: OutputManagerDatabase<OutputManagerSqliteDatabase>,
    wallet_db: WalletDatabase<WalletSqliteDatabase>,
    base_node_mock: HttpBaseNodeMock,
}

/// This utility function creates a Transaction service without using the Service Framework Stack and exposes all the
/// streams for testing purposes.
#[allow(clippy::type_complexity)]
async fn setup_transaction_service_no_comms(
    factories: CryptoFactories,
    db_connection: WalletDbConnection,
    config: Option<TransactionServiceConfig>,
) -> TransactionServiceNoCommsInterface {
    setup_transaction_service_no_comms_with_oms_config(
        factories,
        db_connection,
        config,
        OutputManagerServiceConfig::default(),
    )
    .await
}

/// As [`setup_transaction_service_no_comms`], with the output manager configured by `oms_config`.
#[allow(clippy::type_complexity)]
async fn setup_transaction_service_no_comms_with_oms_config(
    factories: CryptoFactories,
    db_connection: WalletDbConnection,
    config: Option<TransactionServiceConfig>,
    oms_config: OutputManagerServiceConfig,
) -> TransactionServiceNoCommsInterface {
    let (oms_request_sender, oms_request_receiver) = reply_channel::unbounded();

    let (output_manager_service_event_publisher, _) = broadcast::channel(200);

    let (ts_request_sender, ts_request_receiver) = reply_channel::unbounded();
    let (event_publisher, _) = channel(100);
    let transaction_service_handle = TransactionServiceHandle::new(ts_request_sender, event_publisher.clone());

    let service = BaseNodeWalletRpcMockService::new();
    let base_node_rpc_mock_state = service.get_state();

    let server = BaseNodeWalletRpcServer::new(service);
    let protocol_name = server.as_protocol_name();

    let node_identity = build_node_identity(PeerFeatures::COMMUNICATION_NODE);

    let mut mock_rpc_server = MockRpcServer::new(server, node_identity.clone());

    mock_rpc_server.serve();

    let rpc_server_connection = mock_rpc_server
        .create_connection(node_identity.to_peer(), protocol_name.into())
        .await;

    let consensus_manager = ConsensusManager::builder(Network::LocalNet).build();
    let constants = ConsensusConstantsBuilder::new(Network::LocalNet).build();

    let shutdown = Shutdown::new();

    let (sender, _receiver_bns) = reply_channel::unbounded();
    let (base_node_service_event_publisher, _) = broadcast::channel(100);

    let base_node_service_handle = BaseNodeServiceHandle::new(sender, base_node_service_event_publisher.clone());

    let passphrase = SafePassword::from("My lovely secret passphrase");
    let wallet =
        WalletSqliteDatabase::new(db_connection.clone(), passphrase).expect("Should be able to create wallet database");
    let cipher = wallet.cipher();
    let wallet_db = WalletDatabase::new(wallet);

    let ts_service_db = TransactionServiceSqliteDatabase::new(db_connection.clone(), cipher.clone());
    let ts_db = TransactionDatabase::new(ts_service_db.clone());
    let key_manager = create_new_random_key_manager().await.unwrap();
    let oms_db = OutputManagerDatabase::new(OutputManagerSqliteDatabase::new(db_connection));
    let (event_sender, _) = broadcast::channel(200);
    let recovery_message_watch = Watch::new("unset".to_string());
    let one_sided_message_watch = Watch::new("unset".to_string());

    let scanner_handle = UtxoScannerHandle::new(event_sender.clone(), one_sided_message_watch, recovery_message_watch);
    let mock_http = MockHttpClientFactory::default();
    let mock_https_server = mock_http.get_client();

    let wallet_connectivity_service_mock = WalletConnectivityHandle::new(mock_http);
    let output_manager_service = OutputManagerService::new(
        oms_config,
        oms_request_receiver,
        oms_db.clone(),
        output_manager_service_event_publisher.clone(),
        factories.clone(),
        constants,
        shutdown.to_signal(),
        base_node_service_handle.clone(),
        Network::LocalNet,
        wallet_connectivity_service_mock.clone(),
        key_manager.clone(),
        scanner_handle,
    )
    .await
    .unwrap();

    let output_manager_service_handle =
        OutputManagerHandle::new(oms_request_sender, output_manager_service_event_publisher.clone());

    let test_config = config.unwrap_or(TransactionServiceConfig {
        broadcast_monitoring_timeout: Duration::from_secs(5),
        chain_monitoring_timeout: Duration::from_secs(5),
        direct_send_timeout: Duration::from_secs(5),
        broadcast_send_timeout: Duration::from_secs(5),
        transaction_resend_period: Duration::from_secs(200),
        resend_response_cooldown: Duration::from_secs(200),
        pending_transaction_cancellation_timeout: Duration::from_secs(300),
        transaction_mempool_resubmission_window: Duration::from_secs(2),
        max_tx_query_batch_size: 2,
        ..Default::default()
    });
    let (event_sender, _) = broadcast::channel(200);
    let recovery_message_watch = Watch::new("unset".to_string());
    let one_sided_message_watch = Watch::new("unset".to_string());

    let scanner_handle = UtxoScannerHandle::new(event_sender.clone(), one_sided_message_watch, recovery_message_watch);
    let ts_service = TransactionService::new(
        test_config,
        ts_db.clone(),
        ts_request_receiver,
        output_manager_service_handle.clone(),
        key_manager.clone(),
        wallet_connectivity_service_mock.clone(),
        event_publisher,
        node_identity.clone(),
        Network::LocalNet,
        consensus_manager,
        factories,
        shutdown.to_signal(),
        base_node_service_handle,
        key_manager.get_legacy_wallet_type(),
        scanner_handle,
    )
    .await
    .unwrap();
    task::spawn(async move { output_manager_service.start().await.unwrap() });
    task::spawn(async move { ts_service.start().await.unwrap() });
    TransactionServiceNoCommsInterface {
        transaction_service_handle,
        output_manager_service_handle,
        key_manager_handle: key_manager,
        _shutdown: shutdown,
        _mock_rpc_server: mock_rpc_server,
        base_node_identity: node_identity,
        base_node_rpc_mock_state,
        _rpc_server_connection: rpc_server_connection,
        output_manager_service_event_publisher,
        base_node_service_event_publisher,
        ts_db: ts_service_db,
        oms_db,
        wallet_db,
        base_node_mock: mock_https_server,
    }
}

#[tokio::test]
async fn large_coin_split_transaction() {
    // env_logger::builder().filter_level(log::LevelFilter::Trace).init();  //  > ./target/output.log 2>&1

    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    // Alice's parameters
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    let base_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    log::info!(
        "large_coin_split_transaction: Alice: '{}', Base: '{}'",
        alice_node_identity.node_id().short_str(),
        base_node_identity.node_id().short_str()
    );

    let db_connection = make_wallet_database_memory_connection();

    let shutdown = Shutdown::new();
    let (mut alice_ts, mut alice_oms, _alice_connectivity, key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity.clone(),
        consensus_manager,
        factories.clone(),
        db_connection,
        shutdown.to_signal(),
    )
    .await;

    let initial_wallet_value = 20 * T;
    let uo1 = make_input(
        &mut rand::rng(),
        initial_wallet_value,
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );

    alice_oms.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    let fee_per_gram = MicroMinotari::from(1);
    let split_count = 499;
    let (tx_id, coin_split_tx, amount) = alice_oms
        .create_coin_split(vec![], 10000.into(), split_count, fee_per_gram)
        .await
        .unwrap();
    assert_eq!(coin_split_tx.body.inputs().len(), 1);
    assert_eq!(coin_split_tx.body.outputs().len(), split_count + 1);

    alice_ts
        .submit_transaction(
            tx_id,
            coin_split_tx,
            amount,
            MemoField::new_open_from_string("large coin-split", TxType::CoinSplit).unwrap(),
        )
        .await
        .expect("Alice sending coin-split tx");

    let completed_tx = alice_ts
        .get_completed_transaction(tx_id)
        .await
        .expect("Could not find tx");

    let fees = completed_tx.fee;

    assert_eq!(
        alice_oms.get_balance().await.unwrap().pending_incoming_balance,
        initial_wallet_value - fees
    );

    // The payment id should match the finalized and recovered tx fee
    let mut payment_id_verified = false;
    for output in completed_tx.transaction.body.outputs() {
        if let Ok(payment_id) = key_manager_handle.extract_payment_id_from_encrypted_data(
            output.encrypted_data(),
            output.commitment(),
            None,
        ) {
            assert_eq!(completed_tx.fee, payment_id.get_fee().unwrap());
            payment_id_verified = true;
            break;
        }
    }
    assert!(payment_id_verified);
}

#[tokio::test]
async fn single_transaction_burn_tari() {
    // let _ = env_logger::builder().filter_level(log::LevelFilter::Debug).is_test(true).try_init();
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    // Alice's parameters
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    let base_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    log::info!(
        "single_transaction_burn_tari: Alice: '{}', Base: '{}'",
        alice_node_identity.node_id().short_str(),
        base_node_identity.node_id().short_str()
    );

    let db_connection = make_wallet_database_memory_connection();

    let shutdown = Shutdown::new();
    let (mut alice_ts, mut alice_oms, _alice_connectivity, key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity.clone(),
        consensus_manager,
        factories.clone(),
        db_connection,
        shutdown.to_signal(),
    )
    .await;
    let initial_wallet_value = 25000.into();
    let uo1 = make_input(
        &mut rand::rng(),
        initial_wallet_value,
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );

    // Burn output
    alice_oms.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();
    let burn_value = 10000.into();
    let (claim_private_key, claim_public_key) = CompressedPublicKey::random_keypair(&mut rand::rng());
    // Burn towards a specific sidechain so the ownership proof is bound to it (tari-ootle#445).
    let sidechain_deployment_key = PrivateKey::random(&mut rand::rng());
    let (tx_id, burn_proof) = alice_ts
        .burn_tari(
            burn_value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
            Some(claim_public_key.clone()),
            Some(sidechain_deployment_key.clone()),
        )
        .await
        .expect("Alice sending burn tx");
    let burn_proof = burn_proof.expect("Burn proof should be present");

    // Verify final balance

    let completed_tx = alice_ts
        .get_completed_transaction(tx_id)
        .await
        .expect("Could not find tx");

    let fees = completed_tx.fee;

    let balance = alice_oms.get_balance().await.unwrap();

    eprintln!("Balance after burn: {:#?}", balance);

    assert_eq!(
        balance.pending_incoming_balance,
        initial_wallet_value - burn_value - fees
    );

    // The payment id should match the finalized and recovered tx fee
    let mut payment_id_verified = false;
    for output in completed_tx.transaction.body.outputs() {
        if let Ok(payment_id) = key_manager_handle.extract_payment_id_from_encrypted_data(
            output.encrypted_data(),
            output.commitment(),
            None,
        ) {
            assert_eq!(completed_tx.fee, payment_id.get_fee().unwrap());
            payment_id_verified = true;
            break;
        }
    }
    assert!(payment_id_verified);

    // The claim_public_key field of the proof echoes the user-supplied L2 account pubkey.
    assert_eq!(burn_proof.claim_public_key, claim_public_key);

    // The ownership proof commits to the stealth claim key C = H(R·p)·G + P, not P. Recompute
    // C here from R (= sender_offset_public_key on the proof) and p (= claim_private_key) to
    // verify the signature.
    let r_pub = burn_proof.sender_offset_public_key.to_public_key().unwrap();
    let dh_shared = CompressedPublicKey::new_from_pk(&r_pub * &claim_private_key);
    let stealth_hash = diffie_hellman_stealth_domain_hasher(&dh_shared);
    let scalar = PrivateKey::from_uniform_bytes(stealth_hash.as_ref()).unwrap();
    let stealth_claim_public_key = CompressedPublicKey::new_from_pk(
        CompressedPublicKey::from_secret_key(&scalar).to_public_key().unwrap() +
            &claim_public_key.to_public_key().unwrap(),
    );
    // The challenge is also bound to the target sidechain's public key (= the deployment key's
    // public key, as recorded on-chain by SideChainId::sign).
    let sidechain_id = Some(CompressedPublicKey::from_secret_key(&sidechain_deployment_key));
    let challenge_bytes = ConfidentialOutputHasher::new("commitment_signature")
        .chain(&burn_proof.commitment)
        .chain(&stealth_claim_public_key)
        .chain(&sidechain_id)
        .finalize();
    let ownership_proof = burn_proof.ownership_proof.to_schnorr_signature().unwrap();
    let commit_value = factories
        .commitment
        .commit_value(&PrivateKey::default(), burn_value.as_u64());
    let signer_pk = burn_proof.commitment.to_commitment().unwrap().as_public_key() - commit_value.as_public_key();
    assert!(ownership_proof.verify(&signer_pk, challenge_bytes));
}

#[tokio::test]
async fn send_one_sided_transaction_to_other() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    // Alice's parameters
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    // Bob's parameters
    let bob_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    let base_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    log::info!(
        "manage_single_transaction: Alice: '{}', Bob: '{}', Base: '{}'",
        alice_node_identity.node_id().short_str(),
        bob_node_identity.node_id().short_str(),
        base_node_identity.node_id().short_str()
    );

    let db_connection = make_wallet_database_memory_connection();

    let shutdown = Shutdown::new();
    let (mut alice_ts, mut alice_oms, _alice_connectivity, key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity,
        consensus_manager,
        factories.clone(),
        db_connection,
        shutdown.to_signal(),
    )
    .await;

    let mut alice_event_stream = alice_ts.get_event_stream();

    let initial_wallet_value = 25000.into();
    let uo1 = make_input(
        &mut rand::rng(),
        initial_wallet_value,
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );
    let mut alice_oms_clone = alice_oms.clone();
    alice_oms_clone.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    let value = 10000.into();
    let mut alice_ts_clone = alice_ts.clone();
    let random_pvt_key = PrivateKey::random(&mut rand::rng());
    let bob_view_key = CompressedPublicKey::from_secret_key(&random_pvt_key);
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_view_key,
        bob_node_identity.public_key().clone(),
        network,
    )
    .unwrap();
    let tx_id = alice_ts_clone
        .send_one_sided_transaction(
            bob_address,
            value,
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            20.into(),
            MemoField::new_open_from_string("SEE IF YOU CAN CATCH THIS ONE..... SIDED TX!", TxType::PaymentToOther)
                .unwrap(),
        )
        .await
        .expect("Alice sending one-sided tx to Bob");

    let completed_tx = alice_ts
        .get_completed_transaction(tx_id)
        .await
        .expect("Could not find completed one-sided tx");

    let fees = completed_tx.fee;

    assert_eq!(
        alice_oms.get_balance().await.unwrap().pending_incoming_balance,
        initial_wallet_value - value - fees
    );

    let delay = sleep(Duration::from_secs(30));
    tokio::pin!(delay);
    let mut found = false;
    loop {
        tokio::select! {
            event = alice_event_stream.recv() => {
                if let TransactionEvent::TransactionCompletedImmediately(id) = &*event.unwrap()
                    && id == &tx_id
                {
                    found = true;
                    break;
                }
            },
            () = &mut delay => {
                break;
            },
        }
    }
    assert!(found, "'TransactionCompletedImmediately(_)' event not found");

    // The payment id should match the finalized and recovered tx fee
    let mut payment_id_verified = false;
    let bob_view_key_id = key_manager_handle
        .create_encrypted_key(random_pvt_key.clone(), None)
        .unwrap();
    for output in completed_tx.transaction.body.outputs() {
        let shared_secret = key_manager_handle
            .get_diffie_hellman_shared_secret(&bob_view_key_id, &output.sender_offset_public_key)
            .unwrap();
        let encryption_key = public_key_to_output_encryption_key(&shared_secret).unwrap();
        if let Ok((_, _, payment_id)) =
            EncryptedData::decrypt_data(&encryption_key, output.commitment(), output.encrypted_data())
        {
            assert_eq!(completed_tx.fee, payment_id.get_fee().unwrap());
            payment_id_verified = true;
            break;
        }
    }
    assert!(payment_id_verified);
}

#[tokio::test]
async fn send_one_sided_transaction_refuses_identity_and_non_point_address_keys() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));
    let shutdown = Shutdown::new();
    let (mut alice_ts, mut alice_oms, _alice_connectivity, key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity,
        consensus_manager,
        factories,
        make_wallet_database_memory_connection(),
        shutdown.to_signal(),
    )
    .await;
    let uo1 = make_input(
        &mut rand::rng(),
        25000.into(),
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );
    alice_oms.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    let valid_key = CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng()));
    let identity = CompressedPublicKey::default();
    let not_a_point = CompressedPublicKey::new(&[0xffu8; 32]);
    let dual = |view: &CompressedPublicKey, spend: &CompressedPublicKey| {
        TariAddress::new_dual_address_with_default_features(view.clone(), spend.clone(), network).unwrap()
    };
    let cases = [
        (TariAddress::default(), "identity"),
        (dual(&identity, &valid_key), "view key is the identity point"),
        (dual(&valid_key, &identity), "spend key is the identity point"),
        (dual(&not_a_point, &valid_key), "view key is not a valid point"),
        (dual(&valid_key, &not_a_point), "spend key is not a valid point"),
    ];
    for (address, expected) in cases {
        let result = alice_ts
            .send_one_sided_transaction(
                address,
                1000.into(),
                UtxoSelectionCriteria::default(),
                OutputFeatures::default(),
                20.into(),
                MemoField::new_empty(),
            )
            .await;
        match result {
            Err(TransactionServiceError::InvalidAddress(msg)) => assert!(msg.contains(expected), "{msg}"),
            other => panic!("expected an invalid address for '{expected}', got {other:?}"),
        }
    }
    assert_eq!(
        alice_oms.get_balance().await.unwrap().pending_outgoing_balance,
        0.into()
    );
}

#[tokio::test]
async fn recover_one_sided_transaction() {
    // env_logger::builder().filter_level(log::LevelFilter::Trace).init(); //  > ./target/output.log 2>&1
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    // Alice's parameters
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    // Bob's parameters
    let bob_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    let base_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    log::info!(
        "manage_single_transaction: Alice: '{}', Bob: '{}', Base: '{}'",
        alice_node_identity.node_id().short_str(),
        bob_node_identity.node_id().short_str(),
        base_node_identity.node_id().short_str()
    );

    let alice_connection = make_wallet_database_memory_connection();
    let shutdown = Shutdown::new();
    let (mut alice_ts, alice_oms, _alice_connectivity, alice_key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity,
        consensus_manager.clone(),
        factories.clone(),
        alice_connection,
        shutdown.to_signal(),
    )
    .await;

    let bob_connection = make_wallet_database_memory_connection();
    let (_bob_ts, mut bob_oms, _bob_connectivity, bob_key_manager_handle, _bob_db) = setup_transaction_service(
        bob_node_identity.clone(),
        consensus_manager,
        factories.clone(),
        bob_connection,
        shutdown.to_signal(),
    )
    .await;
    let script = push_pubkey_script(bob_node_identity.public_key());
    let known_script = KnownOneSidedPaymentScript {
        script_hash: script.as_hash::<Blake2b<U32>>().unwrap().to_vec(),
        script_key_id: bob_key_manager_handle
            .create_encrypted_key(bob_node_identity.secret_key().clone(), None)
            .unwrap(),
        script,
        input: ExecutionStack::default(),
        script_lock_height: 0,
    };
    let mut cloned_bob_oms = bob_oms.clone();
    cloned_bob_oms.add_known_script(known_script).await.unwrap();

    let initial_wallet_value = 25000.into();
    let uo1 = make_input(
        &mut rand::rng(),
        initial_wallet_value,
        &OutputFeatures::default(),
        alice_key_manager_handle.key_manager(),
    );
    let mut alice_oms_clone = alice_oms;
    alice_oms_clone.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    log::info!("Starting one-sided transaction");

    let value = 10000.into();
    let mut alice_ts_clone = alice_ts.clone();
    let bob_view_key = bob_key_manager_handle.get_view_key();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_view_key.pub_key,
        bob_node_identity.public_key().clone(),
        network,
    )
    .unwrap();
    let tx_id = alice_ts_clone
        .send_one_sided_transaction(
            bob_address,
            value,
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect("Alice sending one-sided tx to Bob");

    log::info!("One-sided transaction sent");

    let completed_tx = alice_ts
        .get_completed_transaction(tx_id)
        .await
        .expect("Could not find completed one-sided tx");
    let outputs = completed_tx.transaction.body.outputs().clone();

    let recovered_outputs_1 = bob_oms
        .scan_outputs_for_one_sided_payments(outputs.clone())
        .await
        .unwrap();
    // Bob should be able to claim 1 output.
    assert_eq!(1, recovered_outputs_1.len());
    assert_eq!(value, recovered_outputs_1[0].output.value());

    // The payment id should match the finalized and recovered tx fee
    let shared_secret = bob_key_manager_handle
        .get_diffie_hellman_shared_secret(
            &bob_view_key.key_id,
            &recovered_outputs_1[0]
                .output
                .to_transaction_output()
                .unwrap()
                .sender_offset_public_key,
        )
        .unwrap();
    let encryption_key = public_key_to_output_encryption_key(&shared_secret).unwrap();
    let (_, _, payment_id) = EncryptedData::decrypt_data(
        &encryption_key,
        recovered_outputs_1[0].output.commitment(),
        recovered_outputs_1[0].output.encrypted_data(),
    )
    .unwrap();
    assert_eq!(completed_tx.fee, payment_id.get_fee().unwrap());

    // Should ignore already existing outputs
    let recovered_outputs_2 = bob_oms.scan_outputs_for_one_sided_payments(outputs).await.unwrap();
    assert!(recovered_outputs_2.is_empty());
}

/// An output of `value` carrying `memo`, encrypted under `recovery_key` (the builder's own view key when `None`).
fn output_with_memo<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    sender_offset: TariKeyAndId,
    commitment_mask: TariKeyId,
    recovery_key: Option<TariKeyId>,
    script: TariScript,
    value: MicroMinotari,
    memo: MemoField,
) -> WalletOutput {
    let script_key = key_manager.get_random_key(None, None).unwrap();
    WalletOutputBuilder::new(value, commitment_mask)
        .with_script(script)
        .with_features(OutputFeatures::default())
        .with_input_data(ExecutionStack::default())
        .with_script_key(script_key.key_id)
        .encrypt_data_for_recovery(key_manager, recovery_key.as_ref(), memo)
        .unwrap()
        .with_sender_offset_public_key(sender_offset.pub_key)
        .sign_metadata_signature(key_manager, &sender_offset.key_id)
        .unwrap()
        .try_build(key_manager)
        .unwrap()
}

/// A stealth one-sided output from `sender` to the wallet with view key `view_key` and spend key `spend_key`.
fn stealth_output_with_memo<KM: TransactionKeyManagerInterface>(
    sender: &KM,
    view_key: &CompressedPublicKey,
    spend_key: &CompressedPublicKey,
    value: MicroMinotari,
    memo: MemoField,
) -> TransactionOutput {
    let sender_offset = sender.get_random_key(None, None).unwrap();
    let shared_secret = sender
        .get_diffie_hellman_shared_secret(&sender_offset.key_id, view_key)
        .unwrap();
    let commitment_mask = sender
        .create_encrypted_key(public_key_to_output_spending_key(&shared_secret).unwrap(), None)
        .unwrap();
    let encryption_key = sender
        .create_encrypted_key(public_key_to_output_encryption_key(&shared_secret).unwrap(), None)
        .unwrap();
    let script = push_pubkey_script(
        &sender
            .stealth_address_script_spending_key(&commitment_mask, spend_key)
            .unwrap(),
    );
    output_with_memo(
        sender,
        sender_offset,
        commitment_mask,
        Some(encryption_key),
        script,
        value,
        memo,
    )
    .to_transaction_output()
    .unwrap()
}

#[tokio::test]
async fn imported_one_sided_output_uses_recovered_value_and_direction() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    let bob_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));
    let shutdown = Shutdown::new();
    let (mut bob_ts, mut bob_oms, _bob_connectivity, bob_key_manager_handle, _bob_db) = setup_transaction_service(
        bob_node_identity.clone(),
        consensus_manager,
        factories,
        make_wallet_database_memory_connection(),
        shutdown.to_signal(),
    )
    .await;
    let bob_view_key = bob_key_manager_handle.get_view_key().pub_key;
    let bob_spend_key = bob_key_manager_handle.get_spend_key().pub_key;
    let bob_one_sided_address = TariAddress::new_dual_address(
        bob_view_key.clone(),
        bob_spend_key.clone(),
        network,
        TariAddressFeatures::create_one_sided_only(),
        None,
    )
    .unwrap();

    let alice_key_manager = create_new_random_key_manager().await.unwrap();
    let alice_address = TariAddress::new_dual_address_with_default_features(
        alice_key_manager.get_view_key().pub_key,
        alice_key_manager.get_spend_key().pub_key,
        network,
    )
    .unwrap();
    let third_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        network,
    )
    .unwrap();

    let transaction_info_memo = MemoField::new_transaction_info(
        alice_address,
        1_000_000_000_000.into(),
        5_000.into(),
        false,
        TxType::PaymentToOther,
        vec![FixedHash::from([7u8; 32])],
        b"ref".to_vec(),
    )
    .unwrap();
    let address_and_data_memo = MemoField::new_address_and_data(
        third_address.clone(),
        5_000.into(),
        true,
        TxType::PaymentToOther,
        b"ref".to_vec(),
    )
    .unwrap();

    let cases = [
        (transaction_info_memo, TariAddress::default(), false),
        (address_and_data_memo, third_address, true),
    ];
    for (memo, expected_source, expected_claimed) in cases {
        let output = stealth_output_with_memo(
            &alice_key_manager,
            &bob_view_key,
            &bob_spend_key,
            MicroMinotari(10_000),
            memo,
        );
        let recovered = bob_oms
            .scan_outputs_for_one_sided_payments(vec![output.clone()])
            .await
            .unwrap();
        assert_eq!(recovered.len(), 1);
        let recovered = &recovered[0];
        assert_eq!(recovered.provenance, RecoveryProvenance::DiffieHellman);

        let source_address =
            imported_output_source_address(&recovered.output, recovered.provenance, &bob_one_sided_address);
        let tx_id = bob_ts
            .import_utxo_with_status(
                recovered.output.value(),
                source_address,
                LegacyImportStatus::OneSidedUnconfirmed,
                None,
                None,
                output.clone(),
                recovered.output.payment_id().clone(),
                None,
                0,
                recovered.provenance,
                false,
            )
            .await
            .unwrap()
            .unwrap();

        let tx = bob_ts.get_completed_transaction(tx_id).await.unwrap();
        assert_eq!(tx.direction, TransactionDirection::Inbound);
        assert_eq!(tx.amount, MicroMinotari(10_000));
        assert_eq!(tx.fee, MicroMinotari::zero());
        assert!(tx.sent_output_hashes.is_empty());
        assert_eq!(tx.received_output_hashes, vec![output.hash()]);
        assert_eq!(tx.destination_address, bob_one_sided_address);
        assert_eq!(tx.source_address, expected_source);
        assert_eq!(tx.source_address_claimed, expected_claimed);
        assert_eq!(tx.payment_id.payment_id_as_bytes(), b"ref".to_vec());
    }
}

/// A burn, a multisig deposit or an output the wallet cannot spend alone is never recorded as received funds; a user
/// import is, and the wallet's own burn keeps its outbound record.
#[tokio::test]
async fn only_funds_the_wallet_can_spend_alone_are_recorded_as_received() {
    use tari_transaction_components::transaction_components::OutputType;

    let network = Network::LocalNet;
    let bob_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));
    let shutdown = Shutdown::new();
    let (mut bob_ts, _bob_oms, _bob_connectivity, bob_key_manager_handle, _bob_db) = setup_transaction_service(
        bob_node_identity,
        ConsensusManager::builder(network).build(),
        CryptoFactories::default(),
        make_wallet_database_memory_connection(),
        shutdown.to_signal(),
    )
    .await;
    let recipient_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        network,
    )
    .unwrap();
    let output = |memo: MemoField| {
        let (commitment_mask, script_key) = bob_key_manager_handle
            .get_next_commitment_mask_and_script_key()
            .unwrap();
        output_with_memo(
            &bob_key_manager_handle,
            bob_key_manager_handle.get_random_key(None, None).unwrap(),
            commitment_mask.key_id,
            None,
            push_pubkey_script(&script_key.pub_key),
            MicroMinotari(7_000),
            memo,
        )
        .to_transaction_output()
        .unwrap()
    };
    let mut received_burn = output(MemoField::new_empty());
    received_burn.features.output_type = OutputType::Burn;
    let mut multisig_deposit = output(MemoField::new_empty());
    multisig_deposit.script = TariScript::new(vec![
        Opcode::CheckMultiSigVerify(
            1,
            1,
            vec![recipient_address.public_spend_key().clone()],
            Box::new([0u8; 32]),
        ),
        Opcode::PushPubKey(Box::default()),
    ])
    .unwrap();
    let burn_memo = MemoField::new_transaction_info(
        recipient_address.clone(),
        7_000.into(),
        25.into(),
        false,
        TxType::Burn,
        vec![],
        vec![],
    )
    .unwrap();
    let mut own_burn = output(burn_memo.clone());
    own_burn.features.output_type = OutputType::Burn;
    let mut with_covenant = output(MemoField::new_empty());
    with_covenant.covenant = tari_transaction_components::covenant!(identity()).unwrap();
    let mut nop = output(MemoField::new_empty());
    nop.script = TariScript::new(vec![Opcode::Nop]).unwrap();
    let dh = RecoveryProvenance::DiffieHellman;
    let inbound = Some(TransactionDirection::Inbound);

    // (output, memo, provenance, user import, the direction of the record made, if any)
    for (output, memo, provenance, user_import, recorded) in [
        (received_burn, MemoField::new_empty(), dh, false, None),
        (multisig_deposit, MemoField::new_empty(), dh, false, None),
        (with_covenant, MemoField::new_empty(), dh, false, None),
        (nop.clone(), MemoField::new_empty(), dh, false, None),
        // A user import supplies its keys, so its Nop script is fine
        (nop, MemoField::new_empty(), dh, true, inbound),
        (
            own_burn,
            burn_memo,
            RecoveryProvenance::OwnViewKey,
            false,
            Some(TransactionDirection::Outbound),
        ),
    ] {
        let tx_id = bob_ts
            .import_utxo_with_status(
                MicroMinotari(7_000),
                TariAddress::default(),
                LegacyImportStatus::OneSidedUnconfirmed,
                None,
                None,
                output,
                memo,
                None,
                0,
                provenance,
                user_import,
            )
            .await
            .unwrap();
        // A refused record comes back as no transaction
        let made = match tx_id {
            Some(tx_id) => Some(bob_ts.get_completed_transaction(tx_id).await.unwrap().direction),
            None => None,
        };
        assert_eq!(made, recorded);
    }
}

#[tokio::test]
async fn imported_change_output_keeps_transaction_info_details() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    let bob_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));
    let shutdown = Shutdown::new();
    let (mut bob_ts, _bob_oms, _bob_connectivity, bob_key_manager_handle, _bob_db) = setup_transaction_service(
        bob_node_identity.clone(),
        consensus_manager,
        factories,
        make_wallet_database_memory_connection(),
        shutdown.to_signal(),
    )
    .await;
    let bob_one_sided_address = TariAddress::new_dual_address(
        bob_key_manager_handle.get_view_key().pub_key,
        bob_key_manager_handle.get_spend_key().pub_key,
        network,
        TariAddressFeatures::create_one_sided_only(),
        None,
    )
    .unwrap();
    let recipient_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        network,
    )
    .unwrap();
    let sent_hash = FixedHash::from([9u8; 32]);
    let memo = MemoField::new_transaction_info(
        recipient_address.clone(),
        3_000.into(),
        25.into(),
        false,
        TxType::PaymentToOther,
        vec![sent_hash],
        vec![],
    )
    .unwrap();

    let (commitment_mask, script_key) = bob_key_manager_handle
        .get_next_commitment_mask_and_script_key()
        .unwrap();
    let change = output_with_memo(
        &bob_key_manager_handle,
        bob_key_manager_handle.get_random_key(None, None).unwrap(),
        commitment_mask.key_id,
        None,
        push_pubkey_script(&script_key.pub_key),
        MicroMinotari(7_000),
        memo,
    );
    let output = change.to_transaction_output().unwrap();
    let (_, value, recovered_memo, provenance) = bob_key_manager_handle
        .try_output_key_recovery(
            &output.commitment,
            &output.encrypted_data,
            &output.sender_offset_public_key,
        )
        .unwrap()
        .unwrap();
    assert_eq!(provenance, RecoveryProvenance::OwnViewKey);

    let source_address = imported_output_source_address(&change, provenance, &bob_one_sided_address);
    let tx_id = bob_ts
        .import_utxo_with_status(
            value,
            source_address,
            LegacyImportStatus::Imported,
            None,
            None,
            output,
            recovered_memo,
            None,
            0,
            provenance,
            false,
        )
        .await
        .unwrap()
        .unwrap();

    let tx = bob_ts.get_completed_transaction(tx_id).await.unwrap();
    assert_eq!(tx.direction, TransactionDirection::Outbound);
    assert_eq!(tx.amount, MicroMinotari(3_000));
    assert_eq!(tx.destination_address, recipient_address);
    assert_eq!(tx.fee, MicroMinotari(25));
    assert_eq!(tx.sent_output_hashes, vec![sent_hash]);
    assert_eq!(tx.source_address, bob_one_sided_address);
    assert!(!tx.source_address_claimed);

    // An inbound memo type records the recovered value, not the memo amount
    let coin_join_memo = MemoField::new_transaction_info(
        bob_one_sided_address.clone(),
        4_000.into(),
        10.into(),
        false,
        TxType::CoinJoin,
        vec![],
        vec![],
    )
    .unwrap();
    let (commitment_mask, script_key) = bob_key_manager_handle
        .get_next_commitment_mask_and_script_key()
        .unwrap();
    let joined = output_with_memo(
        &bob_key_manager_handle,
        bob_key_manager_handle.get_random_key(None, None).unwrap(),
        commitment_mask.key_id,
        None,
        push_pubkey_script(&script_key.pub_key),
        MicroMinotari(6_000),
        coin_join_memo,
    );
    let output = joined.to_transaction_output().unwrap();
    let (_, value, recovered_memo, provenance) = bob_key_manager_handle
        .try_output_key_recovery(
            &output.commitment,
            &output.encrypted_data,
            &output.sender_offset_public_key,
        )
        .unwrap()
        .unwrap();
    assert_eq!(provenance, RecoveryProvenance::OwnViewKey);
    let source_address = imported_output_source_address(&joined, provenance, &bob_one_sided_address);
    let tx_id = bob_ts
        .import_utxo_with_status(
            value,
            source_address,
            LegacyImportStatus::Imported,
            None,
            None,
            output,
            recovered_memo,
            None,
            0,
            provenance,
            false,
        )
        .await
        .unwrap()
        .unwrap();

    let tx = bob_ts.get_completed_transaction(tx_id).await.unwrap();
    assert_eq!(tx.direction, TransactionDirection::Inbound);
    assert_eq!(tx.amount, MicroMinotari(6_000));
    assert!(!tx.source_address_claimed);
}

#[tokio::test]
async fn recover_stealth_one_sided_transaction() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    // Alice's parameters
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    // Bob's parameters
    let bob_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    let base_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    log::info!(
        "manage_single_transaction: Alice: '{}', Bob: '{}', Base: '{}'",
        alice_node_identity.node_id().short_str(),
        bob_node_identity.node_id().short_str(),
        base_node_identity.node_id().short_str()
    );

    let alice_connection = make_wallet_database_memory_connection();
    let shutdown = Shutdown::new();
    let (mut alice_ts, alice_oms, _alice_connectivity, alice_key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity,
        consensus_manager.clone(),
        factories.clone(),
        alice_connection,
        shutdown.to_signal(),
    )
    .await;

    let bob_connection = make_wallet_database_memory_connection();
    let (_bob_ts, mut bob_oms, _bob_connectivity, bob_key_manager_handle, _bob_db) = setup_transaction_service(
        bob_node_identity.clone(),
        consensus_manager,
        factories.clone(),
        bob_connection,
        shutdown.to_signal(),
    )
    .await;

    let bob_view_key = bob_key_manager_handle.get_view_key();

    let initial_wallet_value = 25000.into();
    let uo1 = make_input(
        &mut rand::rng(),
        initial_wallet_value,
        &OutputFeatures::default(),
        alice_key_manager_handle.key_manager(),
    );
    let mut alice_oms_clone = alice_oms;
    alice_oms_clone.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    let value = 10000.into();
    let mut alice_ts_clone = alice_ts.clone();

    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_view_key.pub_key,
        bob_node_identity.public_key().clone(),
        network,
    )
    .unwrap();
    let tx_id = alice_ts_clone
        .send_one_sided_to_stealth_address_transaction(
            bob_address,
            value,
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect("Alice sending one-sided tx to Bob");

    let completed_tx = alice_ts
        .get_completed_transaction(tx_id)
        .await
        .expect("Could not find completed one-sided tx");
    let outputs = completed_tx.transaction.body.outputs().clone();

    let recovered_outputs_1 = bob_oms
        .scan_outputs_for_one_sided_payments(outputs.clone())
        .await
        .unwrap();
    // Bob should be able to claim 1 output.
    assert_eq!(1, recovered_outputs_1.len());
    assert_eq!(value, recovered_outputs_1[0].output.value());

    // The payment id should match the finalized and recovered tx fee
    let shared_secret = bob_key_manager_handle
        .get_diffie_hellman_shared_secret(
            &bob_view_key.key_id,
            &recovered_outputs_1[0]
                .output
                .to_transaction_output()
                .unwrap()
                .sender_offset_public_key,
        )
        .unwrap();
    let encryption_key = public_key_to_output_encryption_key(&shared_secret).unwrap();
    let (_, _, payment_id) = EncryptedData::decrypt_data(
        &encryption_key,
        recovered_outputs_1[0].output.commitment(),
        recovered_outputs_1[0].output.encrypted_data(),
    )
    .unwrap();
    assert_eq!(completed_tx.fee, payment_id.get_fee().unwrap());

    // Should ignore already existing outputs
    let recovered_outputs_2 = bob_oms.scan_outputs_for_one_sided_payments(outputs).await.unwrap();
    assert!(recovered_outputs_2.is_empty());
}

#[tokio::test]
async fn test_htlc_send_and_claim() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    // Alice's parameters
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    let base_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));
    log::info!(
        "manage_single_transaction: Alice: '{}', Base: '{}'",
        alice_node_identity.node_id().short_str(),
        base_node_identity.node_id().short_str()
    );

    let alice_connection = make_wallet_database_memory_connection();

    let shutdown = Shutdown::new();
    let (mut alice_ts, mut alice_oms, alice_connectivity, key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity,
        consensus_manager.clone(),
        factories.clone(),
        alice_connection,
        shutdown.to_signal(),
    )
    .await;
    alice_connectivity
        .obtain_base_node_wallet_rpc_client()
        .await
        .set_tip_info(TipInfoResponse {
            metadata: Some(
                ChainMetadata::new(0, HashOutput::zero(), 0, 0, 1.into(), EpochTime::now().as_u64()).unwrap(),
            ),
            is_synced: true,
        })
        .await
        .unwrap();

    let bob_temp_dir = tempdir().unwrap();
    let bob_db_path_string = bob_temp_dir.path().to_str().unwrap().to_string();
    let bob_db_name = format!("{}.sqlite3", random::string(8).as_str());
    let bob_db_path = format!("{bob_db_path_string}/{bob_db_name}");
    let bob_connection = run_migration_and_create_sqlite_connection(&bob_db_path, 16).unwrap();
    let mut bob_ts_interface = setup_transaction_service_no_comms(factories.clone(), bob_connection, None).await;

    log::info!(
        "manage_single_transaction: Bob: '{}'",
        bob_ts_interface.base_node_identity.node_id().short_str(),
    );

    let mut alice_event_stream = alice_ts.get_event_stream();

    let initial_wallet_value = 25000.into();
    let uo1 = make_input(
        &mut rand::rng(),
        initial_wallet_value,
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );
    alice_oms.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    let value = 10000.into();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_ts_interface.key_manager_handle.get_view_key().pub_key,
        bob_ts_interface.key_manager_handle.get_spend_key().pub_key,
        network,
    )
    .unwrap();
    let (tx_id, pre_image, output) = alice_ts
        .send_sha_atomic_swap_transaction(
            bob_address,
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect("Alice sending HTLC transaction");

    let completed_tx = alice_ts
        .get_completed_transaction(tx_id)
        .await
        .expect("Could not find completed HTLC tx");

    let fees = completed_tx.fee;

    assert_eq!(
        alice_oms.get_balance().await.unwrap().pending_incoming_balance,
        initial_wallet_value - fees
    );

    let delay = sleep(Duration::from_secs(30));
    tokio::pin!(delay);
    loop {
        tokio::select! {
            event = alice_event_stream.recv() => {
                if let TransactionEvent::TransactionCompletedImmediately(id) = &*event.unwrap()
                    && id == &tx_id
                {
                    break;
                }
            },
            () = &mut delay => {
                break;
            },
        }
    }
    let hash = output.hash();
    let bob_oms = &mut bob_ts_interface.output_manager_service_handle;

    // A base node answering with some other output for the requested hash is refused.
    let other_output = completed_tx
        .transaction
        .body
        .outputs()
        .iter()
        .find(|o| o.hash() != hash)
        .unwrap()
        .clone();
    bob_ts_interface
        .base_node_mock
        .set_utxos(vec![(hash, other_output)])
        .await;
    let err = bob_oms
        .create_claim_sha_atomic_swap_transaction(hash, pre_image.clone(), 20.into())
        .await
        .unwrap_err();
    assert!(matches!(err, OutputManagerError::BaseNodeClientError(_)), "got {err:?}");

    // The HTLC is refused with a pre-image it is not locked to.
    bob_ts_interface.base_node_mock.set_utxos(vec![(hash, output)]).await;
    let wrong_pre_image = CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng()));
    let err = bob_oms
        .create_claim_sha_atomic_swap_transaction(hash, wrong_pre_image, 20.into())
        .await
        .unwrap_err();
    assert!(matches!(err, OutputManagerError::InvalidArgument(_)), "got {err:?}");
    assert_eq!(
        bob_oms.get_balance().await.unwrap().pending_incoming_balance,
        MicroMinotari::zero()
    );

    let (tx_id_htlc, _htlc_fee, htlc_amount, tx) = bob_ts_interface
        .output_manager_service_handle
        .create_claim_sha_atomic_swap_transaction(hash, pre_image, 20.into())
        .await
        .unwrap();
    // The claimed HTLC output was never in Bob's output DB; the claim records only its change.
    let claim_outputs = bob_ts_interface
        .output_manager_service_handle
        .fetch_outputs_by_tx_id(tx_id_htlc)
        .await
        .unwrap();
    let [claim_change] = claim_outputs.as_slice() else {
        panic!("expected only the claim's change output, got {claim_outputs:?}");
    };
    assert_eq!(claim_change.source, OutputSource::AtomicSwap);
    assert_eq!(claim_change.wallet_output.value(), htlc_amount);
    // The pre-image unlocks the claim branch at any height.
    TransactionInternalConsistencyValidator::new(false, consensus_manager, factories)
        .validate(&tx, None, None, 0)
        .expect("the claim must validate");

    bob_ts_interface
        .transaction_service_handle
        .submit_transaction(tx_id_htlc, tx, htlc_amount, MemoField::new_empty())
        .await
        .unwrap();
    assert_eq!(
        bob_ts_interface
            .output_manager_service_handle
            .get_balance()
            .await
            .unwrap()
            .pending_incoming_balance,
        htlc_amount
    );
}

#[tokio::test]
async fn test_htlc_send_and_refund() {
    use minotari_wallet::output_manager_service::{
        commitment_mask::blocks_revival,
        exclusive_spend::stored_output_exclusively_spendable,
    };

    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));
    let shutdown = Shutdown::new();
    let (mut alice_ts, mut alice_oms, alice_connectivity, key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity,
        consensus_manager.clone(),
        factories.clone(),
        make_wallet_database_memory_connection(),
        shutdown.to_signal(),
    )
    .await;
    alice_connectivity
        .obtain_base_node_wallet_rpc_client()
        .await
        .set_tip_info(TipInfoResponse {
            metadata: Some(
                ChainMetadata::new(0, HashOutput::zero(), 0, 0, 1.into(), EpochTime::now().as_u64()).unwrap(),
            ),
            is_synced: true,
        })
        .await
        .unwrap();

    let uo1 = make_input(
        &mut rand::rng(),
        25000.into(),
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );
    alice_oms.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    let bob_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        network,
    )
    .unwrap();
    let value = 10000.into();
    let (_tx_id, pre_image, output) = alice_ts
        .send_sha_atomic_swap_transaction(
            bob_address,
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect("Alice sending HTLC transaction");

    // The HTLC output is mined and unspent, and so spendable by the refund.
    let hash = output.hash();
    alice_db.mark_outputs_as_unspent(vec![(hash, true)]).unwrap();
    // The stored HTLC is the wallet's own: it passes the stored-output check and may be revived
    let stored = alice_oms
        .get_outputs_by_commitments(vec![output.commitment.clone()])
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(matches!(
        stored_output_exclusively_spendable(
            &key_manager_handle,
            stored.source,
            &stored.commitment,
            stored.wallet_output.encrypted_data(),
            stored.wallet_output.features().output_type,
            stored.wallet_output.script(),
            stored.wallet_output.covenant(),
        ),
        Ok(Ok(()))
    ));
    assert!(!blocks_revival(&key_manager_handle, &stored, "test"));
    let balance_before = alice_oms.get_balance().await.unwrap();
    assert_eq!(balance_before.available_balance, value);

    // The sender knows the pre-image, but the claim branch is locked to the recipient's spend key.
    alice_connectivity
        .obtain_base_node_wallet_rpc_client()
        .await
        .set_utxos(vec![(hash, output)])
        .await;
    let err = alice_oms
        .create_claim_sha_atomic_swap_transaction(hash, pre_image, 20.into())
        .await
        .unwrap_err();
    assert!(matches!(err, OutputManagerError::InvalidArgument(_)), "got {err:?}");
    assert_eq!(alice_oms.get_balance().await.unwrap(), balance_before);

    let (refund_tx_id, fee, refund_amount, refund_tx) =
        alice_oms.create_htlc_refund_transaction(hash, 20.into()).await.unwrap();
    assert_eq!(refund_amount, value - fee);
    // The send locks the refund branch until 720 blocks past the base node's tip height, which is 0 here.
    let validator = TransactionInternalConsistencyValidator::new(false, consensus_manager, factories);
    validator
        .validate(&refund_tx, None, None, 719)
        .expect_err("the refund must not validate before the lock height");
    validator
        .validate(&refund_tx, None, None, 720)
        .expect("the refund must validate at the lock height");

    let outputs = alice_oms.fetch_outputs_by_tx_id(refund_tx_id).await.unwrap();
    let htlc = outputs
        .iter()
        .find(|o| o.hash == hash)
        .expect("HTLC output is spent by the refund");
    assert_eq!(htlc.status, OutputStatus::EncumberedToBeSpent);
    let change = outputs.iter().find(|o| o.hash != hash).expect("refund change output");
    assert_eq!(change.source, OutputSource::HtlcRefund);
    assert_eq!(change.payment_id.get_type(), TxType::HtlcAtomicSwapRefund);
    assert_eq!(change.status, OutputStatus::EncumberedToBeReceived);
    assert_eq!(change.wallet_output.value(), refund_amount);

    let balance_after = alice_oms.get_balance().await.unwrap();
    assert_eq!(balance_after.available_balance, MicroMinotari::zero());
    assert_eq!(
        balance_after.pending_incoming_balance,
        balance_before.pending_incoming_balance + refund_amount
    );

    // A normal output is not an HTLC, so it is refused and left unspent.
    let uo2 = make_input(
        &mut rand::rng(),
        5000.into(),
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );
    alice_oms.add_output(uo2.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo2.output_hash(), true)])
        .unwrap();
    let balance_before = alice_oms.get_balance().await.unwrap();
    let err = alice_oms
        .create_htlc_refund_transaction(uo2.output_hash(), 20.into())
        .await
        .unwrap_err();
    assert!(matches!(err, OutputManagerError::InvalidArgument(_)), "got {err:?}");
    assert_eq!(alice_oms.get_balance().await.unwrap(), balance_before);
    assert!(
        alice_oms
            .get_unspent_outputs()
            .await
            .unwrap()
            .iter()
            .any(|o| o.hash == uo2.output_hash())
    );
}

#[tokio::test]
async fn test_htlc_send_and_claim_payment_id_fee() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    // Alice's parameters
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));

    let bob_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));
    log::info!(
        "manage_single_transaction: Alice: '{}', Base: '{}'",
        alice_node_identity.node_id().short_str(),
        bob_node_identity.node_id().short_str()
    );

    let alice_connection = make_wallet_database_memory_connection();

    let shutdown = Shutdown::new();
    let (mut alice_ts, mut alice_oms, alice_connectivity, key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity,
        consensus_manager.clone(),
        factories.clone(),
        alice_connection,
        shutdown.to_signal(),
    )
    .await;
    alice_connectivity
        .obtain_base_node_wallet_rpc_client()
        .await
        .set_tip_info(TipInfoResponse {
            metadata: Some(
                ChainMetadata::new(0, HashOutput::zero(), 0, 0, 1.into(), EpochTime::now().as_u64()).unwrap(),
            ),
            is_synced: true,
        })
        .await
        .unwrap();

    let bob_connection = make_wallet_database_memory_connection();
    let (_bob_ts_interface, _bob_oms, _bob_connectivity, bob_key_manager_handle, _bob_db) = setup_transaction_service(
        bob_node_identity.clone(),
        consensus_manager,
        factories.clone(),
        bob_connection.clone(),
        shutdown.to_signal(),
    )
    .await;

    log::info!(
        "manage_single_transaction: Bob: '{}'",
        bob_node_identity.node_id().short_str(),
    );

    let initial_wallet_value = 25000.into();
    let uo1 = make_input(
        &mut rand::rng(),
        initial_wallet_value,
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );
    alice_oms.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    let value = 10000.into();

    let bob_view_key = bob_key_manager_handle.get_view_key();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_view_key.pub_key,
        bob_node_identity.public_key().clone(),
        network,
    )
    .unwrap();

    let (tx_id, _pre_image, _output) = alice_ts
        .send_sha_atomic_swap_transaction(
            bob_address.clone(),
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect("Alice sending HTLC transaction");

    let completed_tx = alice_ts
        .get_completed_transaction(tx_id)
        .await
        .expect("Could not find completed HTLC tx");

    let fees = completed_tx.fee;

    assert_eq!(
        alice_oms.get_balance().await.unwrap().pending_incoming_balance,
        initial_wallet_value - fees
    );

    // The payment id should match the finalized and recovered tx fee
    let mut payment_id_verified = false;
    for output in completed_tx.transaction.body.outputs() {
        let shared_secret = bob_key_manager_handle
            .get_diffie_hellman_shared_secret(&bob_view_key.key_id, &output.sender_offset_public_key)
            .unwrap();
        let encryption_key = public_key_to_output_encryption_key(&shared_secret).unwrap();
        if let Ok((_, _, payment_id)) =
            EncryptedData::decrypt_data(&encryption_key, output.commitment(), output.encrypted_data())
        {
            assert_eq!(completed_tx.fee, payment_id.get_fee().unwrap());
            payment_id_verified = true;
            break;
        }
    }
    assert!(payment_id_verified);
}

#[tokio::test]
async fn test_htlc_send_refund_lock_height_uses_tip_and_fails_closed() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    let alice_node_identity = Arc::new(NodeIdentity::random(
        &mut rand::rng(),
        get_next_memory_address(),
        PeerFeatures::COMMUNICATION_NODE,
    ));
    let shutdown = Shutdown::new();
    let (mut alice_ts, mut alice_oms, alice_connectivity, key_manager_handle, alice_db) = setup_transaction_service(
        alice_node_identity,
        consensus_manager.clone(),
        factories.clone(),
        make_wallet_database_memory_connection(),
        shutdown.to_signal(),
    )
    .await;

    let initial_wallet_value: MicroMinotari = 25000.into();
    let uo1 = make_input(
        &mut rand::rng(),
        initial_wallet_value,
        &OutputFeatures::default(),
        key_manager_handle.key_manager(),
    );
    alice_oms.add_output(uo1.clone(), None).await.unwrap();
    alice_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true)])
        .unwrap();

    let bob_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        network,
    )
    .unwrap();
    let value: MicroMinotari = 10000.into();

    // 1. Fail closed when the base node tip query errors (tip info not configured / unreachable node).
    let err = alice_ts
        .send_sha_atomic_swap_transaction(
            bob_address.clone(),
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect_err("HTLC send must fail closed when tip height cannot be queried");
    assert!(matches!(err, TransactionServiceError::ServiceError(_)), "got {err:?}");
    assert_eq!(
        alice_oms.get_balance().await.unwrap().available_balance,
        initial_wallet_value
    );

    // 2. Fail closed when the base node returns `TipInfoResponse { metadata: None, .. }`.
    alice_connectivity
        .obtain_base_node_wallet_rpc_client()
        .await
        .set_tip_info(TipInfoResponse {
            metadata: None,
            is_synced: false,
        })
        .await
        .unwrap();
    let err = alice_ts
        .send_sha_atomic_swap_transaction(
            bob_address.clone(),
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect_err("HTLC send must fail closed when tip metadata is None");
    assert!(matches!(err, TransactionServiceError::ServiceError(_)), "got {err:?}");
    assert_eq!(
        alice_oms.get_balance().await.unwrap().available_balance,
        initial_wallet_value
    );

    // 3. Fail closed when the base node has chain metadata set alongside `is_synced: false`.
    let tip_height = 5000;
    alice_connectivity
        .obtain_base_node_wallet_rpc_client()
        .await
        .set_tip_info(TipInfoResponse {
            metadata: Some(
                ChainMetadata::new(
                    tip_height,
                    HashOutput::zero(),
                    0,
                    0,
                    1.into(),
                    EpochTime::now().as_u64(),
                )
                .unwrap(),
            ),
            is_synced: false,
        })
        .await
        .unwrap();
    let err = alice_ts
        .send_sha_atomic_swap_transaction(
            bob_address.clone(),
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect_err("HTLC send must fail closed when the base node is not synced");
    assert!(matches!(err, TransactionServiceError::ServiceError(_)), "got {err:?}");
    assert_eq!(
        alice_oms.get_balance().await.unwrap().available_balance,
        initial_wallet_value
    );

    // 4. If the caller cancels while the tip lookup is pending, do not build or submit the HTLC when the lookup
    //    finishes; also reject concurrent sends while a tip lookup is already in flight.
    let rpc_mock = alice_connectivity.obtain_base_node_wallet_rpc_client().await;
    rpc_mock
        .set_tip_info(TipInfoResponse {
            metadata: Some(
                ChainMetadata::new(
                    tip_height,
                    HashOutput::zero(),
                    0,
                    0,
                    1.into(),
                    EpochTime::now().as_u64(),
                )
                .unwrap(),
            ),
            is_synced: true,
        })
        .await
        .unwrap();
    rpc_mock.set_tip_info_delay(Some(Duration::from_millis(250))).await;

    let mut alice_ts_concurrent = alice_ts.clone();
    let bob_for_cancelled = bob_address.clone();
    let cancelled_send = tokio::spawn(async move {
        tokio::time::timeout(
            Duration::from_millis(50),
            alice_ts_concurrent.send_sha_atomic_swap_transaction(
                bob_for_cancelled,
                value,
                UtxoSelectionCriteria::default(),
                20.into(),
                MemoField::new_empty(),
            ),
        )
        .await
    });
    sleep(Duration::from_millis(20)).await;
    let in_flight_err = alice_ts
        .send_sha_atomic_swap_transaction(
            bob_address.clone(),
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect_err("second HTLC send while a tip lookup is in flight must be rejected");
    assert!(
        matches!(in_flight_err, TransactionServiceError::ServiceError(_)),
        "got {in_flight_err:?}"
    );
    cancelled_send
        .await
        .unwrap()
        .expect_err("caller timeout must fire before delayed tip lookup returns");
    sleep(Duration::from_millis(300)).await;
    assert_eq!(
        alice_oms.get_balance().await.unwrap().available_balance,
        initial_wallet_value
    );
    assert_eq!(rpc_mock.submit_transaction_calls().await, 0);
    rpc_mock.set_tip_info_delay(None).await;

    // 5. With `last_scanned_height` still unset (0), anchor the refund lock height to the live tip (5000 + 720 = 5720).
    let (_tx_id, _pre_image, output) = alice_ts
        .send_sha_atomic_swap_transaction(
            bob_address,
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect("HTLC send must succeed once chain tip metadata is available");

    let hash = output.hash();
    alice_db.mark_outputs_as_unspent(vec![(hash, true)]).unwrap();
    let (_refund_tx_id, _fee, _refund_amount, refund_tx) =
        alice_oms.create_htlc_refund_transaction(hash, 20.into()).await.unwrap();

    let validator = TransactionInternalConsistencyValidator::new(false, consensus_manager, factories);
    validator
        .validate(&refund_tx, None, None, tip_height + 719)
        .expect_err("the refund must not validate before tip_height + 720");
    validator
        .validate(&refund_tx, None, None, tip_height + 720)
        .expect("the refund must validate at tip_height + 720");
}

#[tokio::test]
async fn test_htlc_send_uses_cached_chain_metadata_and_clears_on_outage() {
    let network = Network::LocalNet;
    let consensus_manager = ConsensusManager::builder(network).build();
    let factories = CryptoFactories::default();
    let mut ts_interface =
        setup_transaction_service_no_comms(factories.clone(), make_wallet_database_memory_connection(), None).await;

    let per_utxo_value: MicroMinotari = 25000.into();
    let uo1 = make_input(
        &mut rand::rng(),
        per_utxo_value,
        &OutputFeatures::default(),
        ts_interface.key_manager_handle.key_manager(),
    );
    let uo2 = make_input(
        &mut rand::rng(),
        per_utxo_value,
        &OutputFeatures::default(),
        ts_interface.key_manager_handle.key_manager(),
    );
    ts_interface
        .output_manager_service_handle
        .add_output(uo1.clone(), None)
        .await
        .unwrap();
    ts_interface
        .output_manager_service_handle
        .add_output(uo2.clone(), None)
        .await
        .unwrap();
    ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo1.output_hash(), true), (uo2.output_hash(), true)])
        .unwrap();
    let initial_balance = ts_interface
        .output_manager_service_handle
        .get_balance()
        .await
        .unwrap()
        .available_balance;

    let bob_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        network,
    )
    .unwrap();
    let value: MicroMinotari = 10000.into();

    // Leave `base_node_mock` tip info unset so any cache miss falls through to an RPC error.
    // 1. Cached metadata with `is_synced: Some(false)` must not be used; fallback lookup fails closed.
    ts_interface
        .base_node_service_event_publisher
        .send(Arc::new(BaseNodeEvent::BaseNodeStateChanged(BaseNodeState {
            chain_metadata: Some(
                ChainMetadata::new(8000, HashOutput::zero(), 0, 0, 1.into(), EpochTime::now().as_u64()).unwrap(),
            ),
            is_synced: Some(false),
            updated: None,
            latency: None,
        })))
        .unwrap();
    sleep(Duration::from_millis(50)).await;
    let err = ts_interface
        .transaction_service_handle
        .send_sha_atomic_swap_transaction(
            bob_address.clone(),
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect_err("unsynced cached metadata must not be used");
    assert!(matches!(err, TransactionServiceError::ServiceError(_)), "got {err:?}");
    assert_eq!(
        ts_interface
            .output_manager_service_handle
            .get_balance()
            .await
            .unwrap()
            .available_balance,
        initial_balance
    );

    // 2. Cached metadata with `is_synced: Some(true)` is used directly without hitting the unset mock RPC.
    let cached_height = 4200;
    ts_interface
        .base_node_service_event_publisher
        .send(Arc::new(BaseNodeEvent::BaseNodeStateChanged(BaseNodeState {
            chain_metadata: Some(
                ChainMetadata::new(
                    cached_height,
                    HashOutput::zero(),
                    0,
                    0,
                    1.into(),
                    EpochTime::now().as_u64(),
                )
                .unwrap(),
            ),
            is_synced: Some(true),
            updated: None,
            latency: None,
        })))
        .unwrap();
    sleep(Duration::from_millis(50)).await;
    let (_tx_id, _pre_image, output) = ts_interface
        .transaction_service_handle
        .send_sha_atomic_swap_transaction(
            bob_address.clone(),
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect("synced cached metadata must allow HTLC send even while mock RPC tip is unset");

    let hash = output.hash();
    ts_interface.oms_db.mark_outputs_as_unspent(vec![(hash, true)]).unwrap();
    let (_refund_tx_id, _fee, _refund_amount, refund_tx) = ts_interface
        .output_manager_service_handle
        .create_htlc_refund_transaction(hash, 20.into())
        .await
        .unwrap();
    let validator = TransactionInternalConsistencyValidator::new(false, consensus_manager, factories);
    validator
        .validate(&refund_tx, None, None, cached_height + 719)
        .expect_err("the refund must not validate before cached_height + 720");
    validator
        .validate(&refund_tx, None, None, cached_height + 720)
        .expect("the refund must validate at cached_height + 720");

    // 3. Publishing `chain_metadata: None` clears the cache; the next send falls through to lookup and fails closed
    //    without spending the remaining unspent UTXO.
    let balance_before_outage_send = ts_interface
        .output_manager_service_handle
        .get_balance()
        .await
        .unwrap()
        .available_balance;
    assert!(balance_before_outage_send >= per_utxo_value);

    ts_interface
        .base_node_service_event_publisher
        .send(Arc::new(BaseNodeEvent::BaseNodeStateChanged(BaseNodeState {
            chain_metadata: None,
            is_synced: None,
            updated: None,
            latency: None,
        })))
        .unwrap();
    sleep(Duration::from_millis(50)).await;
    let err = ts_interface
        .transaction_service_handle
        .send_sha_atomic_swap_transaction(
            bob_address,
            value,
            UtxoSelectionCriteria::default(),
            20.into(),
            MemoField::new_empty(),
        )
        .await
        .expect_err("outage event must clear cached tip and fail closed when lookup errors");
    assert!(matches!(err, TransactionServiceError::ServiceError(_)), "got {err:?}");
    assert_eq!(
        ts_interface
            .output_manager_service_handle
            .get_balance()
            .await
            .unwrap()
            .available_balance,
        balance_before_outage_send
    );
}

#[tokio::test]
async fn startup_without_a_scanned_height_does_not_relock_confirmed_transactions() {
    let connection = make_wallet_database_memory_connection();
    // Same passphrase as the test setup, so the setup reuses this wallet's cipher
    let wallet =
        WalletSqliteDatabase::new(connection.clone(), SafePassword::from("My lovely secret passphrase")).unwrap();
    let mut tx = create_mock_completed_transaction(
        TariAddress::default(),
        TariAddress::default(),
        MicroMinotari::from(100),
        TransactionDirection::Inbound,
        "confirmed",
    );
    let tx_id = tx.tx_id;
    tx.status = LegacyTransactionStatus::MinedConfirmed;
    tx.mined_height = Some(10);
    tx.lock_height = 100;
    TransactionServiceSqliteDatabase::new(connection.clone(), wallet.cipher())
        .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
            tx_id,
            Box::new(tx),
        )))
        .unwrap();

    let mut ts_interface = setup_transaction_service_no_comms(CryptoFactories::default(), connection, None).await;
    // The startup check runs before the service handles requests
    let tx = ts_interface
        .transaction_service_handle
        .get_completed_transaction(tx_id)
        .await
        .unwrap();
    assert_eq!(tx.status, LegacyTransactionStatus::MinedConfirmed);
}

#[tokio::test]
async fn new_base_node_tip_moves_locked_transactions_to_confirmed() {
    let mut ts_interface = setup_transaction_service_no_comms(
        CryptoFactories::default(),
        make_wallet_database_memory_connection(),
        None,
    )
    .await;
    let mut tx_ids = Vec::new();
    for status in [
        LegacyTransactionStatus::MinedConfirmedLocked,
        LegacyTransactionStatus::CoinbaseConfirmedLocked,
    ] {
        let mut tx = create_mock_completed_transaction(
            TariAddress::default(),
            TariAddress::default(),
            MicroMinotari::from(100),
            TransactionDirection::Inbound,
            "locked",
        );
        tx_ids.push(tx.tx_id);
        tx.status = status;
        tx.mined_height = Some(10);
        tx.lock_height = 100;
        ts_interface
            .ts_db
            .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
                tx.tx_id,
                Box::new(tx),
            )))
            .unwrap();
    }
    let (mined_id, coinbase_id) = (tx_ids[0], tx_ids[1]);
    let mut handle = ts_interface.transaction_service_handle.clone();
    let mut statuses = async || {
        let mut statuses = Vec::new();
        for tx_id in [mined_id, coinbase_id] {
            let tx = handle.get_completed_transaction(tx_id).await.unwrap();
            statuses.push(tx.status);
        }
        statuses
    };
    // The round trip also waits for the service to subscribe to base node events.
    let locked = vec![
        LegacyTransactionStatus::MinedConfirmedLocked,
        LegacyTransactionStatus::CoinbaseConfirmedLocked,
    ];
    assert_eq!(statuses().await, locked);

    let mut event_stream = ts_interface.transaction_service_handle.get_event_stream();
    let new_tip = |height, is_synced| {
        Arc::new(BaseNodeEvent::BaseNodeStateChanged(BaseNodeState {
            chain_metadata: Some(
                ChainMetadata::new(height, HashOutput::zero(), 0, 0, 1.into(), EpochTime::now().as_u64()).unwrap(),
            ),
            is_synced,
            updated: None,
            latency: None,
        }))
    };
    // A tip from a node that is not synced is ignored; if it were used, the synced event below at the same height
    // would be skipped.
    for is_synced in [Some(false), None] {
        ts_interface
            .base_node_service_event_publisher
            .send(new_tip(100, is_synced))
            .unwrap();
    }
    sleep(Duration::from_millis(50)).await;
    assert_eq!(statuses().await, locked);

    // 100 unlocks, 99 relocks and 101 unlocks again; the coinbase is announced once.
    for height in [100, 99, 101] {
        ts_interface
            .base_node_service_event_publisher
            .send(new_tip(height, Some(true)))
            .unwrap();
    }
    let delay = sleep(Duration::from_secs(30));
    tokio::pin!(delay);
    let mut confirmed = Vec::new();
    let mut state_changes = Vec::new();
    while state_changes.len() < 3 {
        tokio::select! {
            event = event_stream.recv() => {
                match *event.unwrap() {
                    TransactionEvent::DetectedTransactionConfirmed { tx_id, is_valid: true } => confirmed.push(tx_id),
                    TransactionEvent::TransactionValidationStateChanged { faux: false, id } => state_changes.push(id),
                    _ => {},
                }
            },
            () = &mut delay => panic!("missing state change events after the new tips"),
        }
    }
    assert_eq!(confirmed, vec![coinbase_id]);
    assert_eq!(statuses().await, vec![
        LegacyTransactionStatus::MinedConfirmed,
        LegacyTransactionStatus::CoinbaseConfirmed
    ]);
}

#[tokio::test]
async fn test_set_num_confirmations() {
    let factories = CryptoFactories::default();

    let connection = make_wallet_database_memory_connection();

    let mut ts_interface = setup_transaction_service_no_comms(
        factories,
        connection,
        Some(TransactionServiceConfig {
            broadcast_monitoring_timeout: Duration::from_secs(20),
            chain_monitoring_timeout: Duration::from_secs(20),
            ..Default::default()
        }),
    )
    .await;

    let num_confirmations_required = ts_interface
        .transaction_service_handle
        .get_num_confirmations_required()
        .await
        .unwrap();
    assert_eq!(
        num_confirmations_required,
        TransactionServiceConfig::default().num_confirmations_required
    );

    for number in 1..10 {
        ts_interface
            .transaction_service_handle
            .set_num_confirmations_required(number)
            .await
            .unwrap();

        let num_confirmations_required = ts_interface
            .transaction_service_handle
            .get_num_confirmations_required()
            .await
            .unwrap();
        assert_eq!(num_confirmations_required, number);
    }
}

/// This test will check that the Transaction Service starts the tx broadcast protocol correctly and reacts correctly
/// to a tx being broadcast and to a tx being rejected.
#[tokio::test]
async fn transaction_service_tx_broadcast() {
    // let factories = CryptoFactories::default();

    // let alice_node_identity =
    //     NodeIdentity::random(&mut rand::rng(), get_next_memory_address(), PeerFeatures::COMMUNICATION_NODE);

    // let bob_node_identity =
    //     NodeIdentity::random(&mut rand::rng(), get_next_memory_address(), PeerFeatures::COMMUNICATION_NODE);
    // let connection = make_wallet_database_memory_connection();

    // let mut alice_ts_interface = setup_transaction_service_no_comms(factories.clone(), connection, None).await;
    // let mut alice_event_stream = alice_ts_interface.transaction_service_handle.get_event_stream();

    // alice_ts_interface
    //     .wallet_connectivity_service_mock
    //     .set_base_node(BaseNodePeerManager::new(0, vec![alice_ts_interface.base_node_identity.to_peer()]).unwrap());

    // let connection2 = make_wallet_database_memory_connection();
    // let mut bob_ts_interface = setup_transaction_service_no_comms(factories.clone(), connection2, None).await;

    // let alice_output_value = MicroMinotari(250000);

    // let uo = make_input(
    //     &mut rand::rng(),
    //     alice_output_value,
    //     &OutputFeatures::default(),
    //     &alice_ts_interface.key_manager_handle,
    // )
    // .await;
    // alice_ts_interface
    //     .output_manager_service_handle
    //     .add_output(uo.clone(), None)
    //     .await
    //     .unwrap();
    // alice_ts_interface
    //     .oms_db
    //     .mark_outputs_as_unspent(vec![(
    //         uo.hash(&alice_ts_interface.key_manager_handle).await.unwrap(),
    //         true,
    //     )])
    //     .unwrap();

    // let uo2 = make_input(
    //     &mut rand::rng(),
    //     alice_output_value,
    //     &OutputFeatures::default(),
    //     &alice_ts_interface.key_manager_handle,
    // )
    // .await;
    // alice_ts_interface
    //     .output_manager_service_handle
    //     .add_output(uo2.clone(), None)
    //     .await
    //     .unwrap();
    // alice_ts_interface
    //     .oms_db
    //     .mark_outputs_as_unspent(vec![(
    //         uo2.hash(&alice_ts_interface.key_manager_handle).await.unwrap(),
    //         true,
    //     )])
    //     .unwrap();

    // let amount_sent1 = 100000 * uT;

    // let bob_address = TariAddress::new_single_address_with_interactive_only(
    //     bob_node_identity.public_key().clone(),
    //     Network::LocalNet,
    // )
    // .unwrap();
    // // Send Tx1
    // let tx_id1 = alice_ts_interface
    //     .transaction_service_handle
    //     .send_transaction(
    //         bob_address.clone(),
    //         amount_sent1,
    //         UtxoSelectionCriteria::default(),
    //         OutputFeatures::default(),
    //         100 * uT,
    //         PaymentId::open_from_string("Testing Message", TxType::PaymentToOther),
    //     )
    //     .await
    //     .unwrap();
    // alice_ts_interface
    //     .outbound_service_mock_state
    //     .wait_call_count(2, Duration::from_secs(60))
    //     .await
    //     .expect("Alice call wait 1");
    // let (_, _body) = alice_ts_interface.outbound_service_mock_state.pop_call().await.unwrap();
    // let (_, body) = alice_ts_interface.outbound_service_mock_state.pop_call().await.unwrap();

    // let envelope_body = EnvelopeBody::decode(body.to_vec().as_slice()).unwrap();
    // let tx_sender_msg: TransactionSenderMessage = envelope_body
    //     .decode_part::<proto::TransactionSenderMessage>(1)
    //     .unwrap()
    //     .unwrap()
    //     .try_into()
    //     .unwrap();
    // match tx_sender_msg {
    //     TransactionSenderMessage::Single(_) => (),
    //     _ => {
    //         panic!("Transaction is the not a single rounder sender variant");
    //     },
    // };

    // bob_ts_interface
    //     .transaction_send_message_channel
    //     .send(create_dummy_message(
    //         tx_sender_msg.try_into().unwrap(),
    //         alice_node_identity.public_key(),
    //     ))
    //     .await
    //     .unwrap();
    // bob_ts_interface
    //     .outbound_service_mock_state
    //     .wait_call_count(2, Duration::from_secs(60))
    //     .await
    //     .expect("bob call wait 1");

    // let _result = bob_ts_interface.outbound_service_mock_state.pop_call().await.unwrap();
    // let call = bob_ts_interface.outbound_service_mock_state.pop_call().await.unwrap();

    // let envelope_body = EnvelopeBody::decode(&mut call.1.to_vec().as_slice()).unwrap();
    // let bob_tx_reply_msg1: RecipientSignedMessage = envelope_body
    //     .decode_part::<proto::RecipientSignedMessage>(1)
    //     .unwrap()
    //     .unwrap()
    //     .try_into()
    //     .unwrap();

    // // Send Tx2
    // let amount_sent2 = 100001 * uT;
    // let tx_id2 = alice_ts_interface
    //     .transaction_service_handle
    //     .send_transaction(
    //         bob_address,
    //         amount_sent2,
    //         UtxoSelectionCriteria::default(),
    //         OutputFeatures::default(),
    //         20 * uT,
    //         PaymentId::open_from_string("Testing Message2", TxType::PaymentToOther),
    //     )
    //     .await
    //     .unwrap();
    // alice_ts_interface
    //     .outbound_service_mock_state
    //     .wait_call_count(2, Duration::from_secs(60))
    //     .await
    //     .expect("Alice call wait 2");

    // let _result = alice_ts_interface.outbound_service_mock_state.pop_call().await.unwrap();
    // let call = alice_ts_interface.outbound_service_mock_state.pop_call().await.unwrap();
    // let tx_sender_msg = try_decode_sender_message(call.1.to_vec()).unwrap();

    // match tx_sender_msg {
    //     TransactionSenderMessage::Single(_) => (),
    //     _ => {
    //         panic!("Transaction is the not a single rounder sender variant");
    //     },
    // };

    // bob_ts_interface
    //     .transaction_send_message_channel
    //     .send(create_dummy_message(
    //         tx_sender_msg.try_into().unwrap(),
    //         alice_node_identity.public_key(),
    //     ))
    //     .await
    //     .unwrap();
    // bob_ts_interface
    //     .outbound_service_mock_state
    //     .wait_call_count(2, Duration::from_secs(60))
    //     .await
    //     .expect("Bob call wait 2");

    // let (_, _body) = bob_ts_interface.outbound_service_mock_state.pop_call().await.unwrap();
    // let (_, body) = bob_ts_interface.outbound_service_mock_state.pop_call().await.unwrap();

    // let envelope_body = EnvelopeBody::decode(body.to_vec().as_slice()).unwrap();
    // let bob_tx_reply_msg2: RecipientSignedMessage = envelope_body
    //     .decode_part::<proto::RecipientSignedMessage>(1)
    //     .unwrap()
    //     .unwrap()
    //     .try_into()
    //     .unwrap();

    // let balance = alice_ts_interface
    //     .output_manager_service_handle
    //     .get_balance()
    //     .await
    //     .unwrap();
    // assert_eq!(balance.available_balance, MicroMinotari(0));

    // // Give Alice the first of tx reply to start the broadcast process.
    // alice_ts_interface
    //     .transaction_ack_message_channel
    //     .send(create_dummy_message(
    //         bob_tx_reply_msg1.try_into().unwrap(),
    //         bob_node_identity.public_key(),
    //     ))
    //     .await
    //     .unwrap();

    // let delay = sleep(Duration::from_secs(60));
    // tokio::pin!(delay);
    // let mut tx1_received = false;
    // loop {
    //     tokio::select! {
    //         event = alice_event_stream.recv() => {
    //              if let TransactionEvent::ReceivedTransactionReply(tx_id) = &*event.unwrap(){
    //                 if tx_id == &tx_id1 {
    //                     tx1_received = true;
    //                     break;
    //                 }
    //             }
    //         },
    //         () = &mut delay => {
    //             break;
    //         },
    //     }
    // }
    // assert!(tx1_received);

    // let alice_completed_txs = alice_ts_interface
    //     .transaction_service_handle
    //     .get_completed_transactions(None, None, None, 0)
    //     .await
    //     .unwrap();
    // let alice_completed_tx1 = alice_completed_txs
    //     .iter()
    //     .find(|tx| tx.tx_id == tx_id1)
    //     .expect("Transaction must be in collection");

    // let tx1_fee = alice_completed_tx1.fee;

    // assert!(
    //     alice_completed_tx1.status == TransactionStatus::Completed ||
    //         alice_completed_tx1.status == TransactionStatus::Broadcast
    // );

    // let _transactions = alice_ts_interface
    //     .base_node_rpc_mock_state
    //     .wait_pop_submit_transaction_calls(1, Duration::from_secs(30))
    //     .await
    //     .expect("Should receive a tx submission");
    // let _schnorr_signatures = alice_ts_interface
    //     .base_node_rpc_mock_state
    //     .wait_pop_transaction_query_calls(1, Duration::from_secs(30))
    //     .await
    //     .expect("Should receive a tx query");

    // alice_ts_interface
    //     .base_node_rpc_mock_state
    //     .set_transaction_query_response(TxQueryResponse {
    //         location: TxLocation::Mined,
    //         best_block_hash: None,
    //         confirmations: TransactionServiceConfig::default().num_confirmations_required,
    //         is_synced: true,
    //         best_block_height: 0,
    //         mined_timestamp: None,
    //     });

    // let delay = sleep(Duration::from_secs(60));
    // tokio::pin!(delay);
    // let mut tx1_broadcast = false;
    // loop {
    //     tokio::select! {
    //         event = alice_event_stream.recv() => {
    //             println!("Event: {:?}", event);
    //              if let TransactionEvent::TransactionBroadcast(tx_id) = &*event.unwrap(){
    //                 if tx_id == &tx_id1 {
    //                     tx1_broadcast = true;
    //                     break;
    //                 }
    //             }
    //         },
    //         () = &mut delay => {
    //             break;
    //         },
    //     }
    // }
    // assert!(tx1_broadcast);

    // alice_ts_interface
    //     .transaction_ack_message_channel
    //     .send(create_dummy_message(
    //         bob_tx_reply_msg2.try_into().unwrap(),
    //         bob_node_identity.public_key(),
    //     ))
    //     .await
    //     .unwrap();

    // let delay = sleep(Duration::from_secs(60));
    // tokio::pin!(delay);
    // let mut tx2_received = false;
    // loop {
    //     tokio::select! {
    //         event = alice_event_stream.recv() => {
    //              if let TransactionEvent::ReceivedTransactionReply(tx_id) = &*event.unwrap(){
    //                 if tx_id == &tx_id2 {
    //                     tx2_received = true;
    //                     break;
    //                 }
    //             }
    //         },
    //         () = &mut delay => {
    //             break;
    //         },
    //     }
    // }
    // assert!(tx2_received);

    // alice_ts_interface
    //     .base_node_rpc_mock_state
    //     .set_submit_transaction_response(TxSubmissionResponse {
    //         accepted: false,
    //         rejection_reason: TxSubmissionRejectionReason::Orphan,
    //         is_synced: true,
    //     });

    // alice_ts_interface
    //     .base_node_rpc_mock_state
    //     .set_transaction_query_response(TxQueryResponse {
    //         location: TxLocation::NotStored,
    //         best_block_hash: None,
    //         confirmations: TransactionServiceConfig::default().num_confirmations_required,
    //         is_synced: true,
    //         best_block_height: 0,
    //         mined_timestamp: None,
    //     });

    // let alice_completed_txs = alice_ts_interface
    //     .transaction_service_handle
    //     .get_completed_transactions(None, None, None, 0)
    //     .await
    //     .unwrap();
    // let alice_completed_tx2 = alice_completed_txs
    //     .iter()
    //     .find(|tx| tx.tx_id == tx_id2)
    //     .expect("Transaction must be in collection");

    // assert!(
    //     alice_completed_tx2.status == TransactionStatus::Completed ||
    //         alice_completed_tx2.status == TransactionStatus::Broadcast
    // );

    // let _transactions = alice_ts_interface
    //     .base_node_rpc_mock_state
    //     .wait_pop_submit_transaction_calls(1, Duration::from_secs(30))
    //     .await
    //     .expect("Should receive a tx submission");

    // let delay = sleep(Duration::from_secs(60));
    // tokio::pin!(delay);
    // let mut tx2_cancelled = false;
    // loop {
    //     tokio::select! {
    //         event = alice_event_stream.recv() => {
    //              if let TransactionEvent::TransactionCancelled(tx_id, _) = &*event.unwrap(){
    //                 if tx_id == &tx_id2 {
    //                     tx2_cancelled = true;
    //                     break;
    //                 }
    //             }
    //         },
    //         () = &mut delay => {
    //             break;
    //         },
    //     }
    // }
    // assert!(tx2_cancelled);

    // // Check that the cancelled Tx value + change from tx1 is available
    // let balance = alice_ts_interface
    //     .output_manager_service_handle
    //     .get_balance()
    //     .await
    //     .unwrap();

    // assert_eq!(
    //     balance.pending_incoming_balance,
    //     alice_output_value - amount_sent1 - tx1_fee
    // );
    // assert_eq!(balance.available_balance, alice_output_value);
}

/// A submission the base node refuses by mempool policy is retried, and only cancelled once the wallet's submission
/// attempt budget (5) is spent
#[tokio::test]
async fn a_mempool_policy_refusal_is_retried_until_the_submission_budget_is_spent() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let config = TransactionServiceConfig {
        broadcast_monitoring_timeout: Duration::from_millis(10),
        ..Default::default()
    };
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories.clone(), connection, Some(config)).await;
    alice_ts_interface
        .base_node_mock
        .set_submit_transaction_response(TxSubmissionResponse {
            accepted: false,
            rejection_reason: TxSubmissionRejectionReason::MempoolPolicy,
            is_synced: true,
            details: None,
        })
        .await;

    let kernel = KernelBuilder::new()
        .with_excess(&CompressedCommitment::from_commitment(factories.commitment.zero()))
        .with_signature(CompressedSignature::default())
        .build()
        .unwrap();
    let tx = Transaction::new(
        vec![],
        vec![],
        vec![kernel],
        PrivateKey::random(&mut rand::rng()),
        PrivateKey::random(&mut rand::rng()),
    );
    let address = || {
        TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
            Network::LocalNet,
        )
        .unwrap()
    };
    let tx_id = TxId::from(1u64);
    let completed_tx = CompletedTransaction {
        tx_id,
        source_address: address(),
        destination_address: address(),
        amount: 5000 * uT,
        fee: MicroMinotari::from(20),
        transaction: tx.clone(),
        status: LegacyTransactionStatus::Completed,
        timestamp: Utc::now(),
        cancelled: None,
        direction: TransactionDirection::Outbound,
        send_count: 0,
        last_send_timestamp: None,
        transaction_signature: tx.first_kernel_excess_sig().unwrap().clone(),
        mined_height: None,
        mined_in_block: None,
        mined_timestamp: None,
        payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
        change_output_hashes: vec![],
        received_output_hashes: vec![],
        sent_output_hashes: vec![],
        lock_height: 0,
        rejection_reason: None,
        source_address_claimed: false,
    };
    alice_ts_interface
        .ts_db
        .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
            tx_id,
            Box::new(completed_tx),
        )))
        .unwrap();

    let mut event_stream = alice_ts_interface.transaction_service_handle.get_event_stream();
    alice_ts_interface
        .transaction_service_handle
        .restart_broadcast_protocols()
        .await
        .unwrap();

    let delay = sleep(Duration::from_secs(60));
    tokio::pin!(delay);
    let reason = loop {
        tokio::select! {
            event = event_stream.recv() => {
                if let TransactionEvent::TransactionCancelled(id, reason, _) = (*event.unwrap()).clone() &&
                    id == tx_id
                {
                    break reason;
                }
            },
            () = &mut delay => panic!("the transaction was not cancelled"),
        }
    };
    assert_eq!(reason, TxCancellationReason::InvalidTransaction);
    // Cancelled on the last of the budget's submissions, not before
    assert_eq!(alice_ts_interface.base_node_mock.submit_transaction_calls().await, 5);
}

#[tokio::test]
async fn broadcast_all_completed_transactions_on_startup() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();

    let mut alice_ts_interface = setup_transaction_service_no_comms(factories.clone(), connection, None).await;
    let db = alice_ts_interface.ts_db.clone();

    let kernel = KernelBuilder::new()
        .with_excess(&CompressedCommitment::from_commitment(factories.commitment.zero()))
        .with_signature(CompressedSignature::default())
        .build()
        .unwrap();

    let tx = Transaction::new(
        vec![],
        vec![],
        vec![kernel],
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
        tx_id: 1u64.into(),
        source_address,
        destination_address,
        amount: 5000 * uT,
        fee: MicroMinotari::from(20),
        transaction: tx.clone(),
        status: LegacyTransactionStatus::Completed,
        timestamp: Utc::now(),
        cancelled: None,
        direction: TransactionDirection::Outbound,
        send_count: 0,
        last_send_timestamp: None,
        transaction_signature: tx
            .first_kernel_excess_sig()
            .unwrap_or(&CompressedSignature::default())
            .clone(),
        mined_height: None,
        mined_in_block: None,
        mined_timestamp: None,
        payment_id: MemoField::new_open_from_string("Yo!", TxType::PaymentToOther).unwrap(),
        change_output_hashes: vec![],
        received_output_hashes: vec![],
        sent_output_hashes: vec![],
        lock_height: 0,
        rejection_reason: None,
        source_address_claimed: false,
    };

    let completed_tx2 = CompletedTransaction {
        tx_id: 2u64.into(),
        status: LegacyTransactionStatus::MinedConfirmed,
        ..completed_tx1.clone()
    };

    let completed_tx3 = CompletedTransaction {
        tx_id: 3u64.into(),
        status: LegacyTransactionStatus::Completed,
        ..completed_tx1.clone()
    };

    db.write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
        completed_tx1.tx_id,
        Box::new(completed_tx1),
    )))
    .unwrap();

    db.write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
        completed_tx2.tx_id,
        Box::new(completed_tx2),
    )))
    .unwrap();

    db.write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
        completed_tx3.tx_id,
        Box::new(completed_tx3),
    )))
    .unwrap();

    alice_ts_interface
        .base_node_rpc_mock_state
        .set_transaction_query_response(TxQueryResponse {
            location: TxLocation::Mined,
            best_block_hash: None,
            confirmations: TransactionServiceConfig::default().num_confirmations_required,
            is_synced: true,
            best_block_height: 0,
            mined_timestamp: None,
        });

    // Note: The event stream has to be assigned before the broadcast protocol is restarted otherwise the events will be
    // dropped
    let mut event_stream = alice_ts_interface.transaction_service_handle.get_event_stream();
    alice_ts_interface
        .transaction_service_handle
        .restart_broadcast_protocols()
        .await
        .unwrap();
    assert!(
        alice_ts_interface
            .transaction_service_handle
            .restart_broadcast_protocols()
            .await
            .is_ok()
    );

    let delay = sleep(Duration::from_secs(60));
    tokio::pin!(delay);
    let mut found1 = false;
    let mut found2 = false;
    let mut found3 = false;
    loop {
        tokio::select! {
            event = event_stream.recv() => {
                if let TransactionEvent::TransactionBroadcast(tx_id) = (*event.unwrap()).clone() {
                    if tx_id == 1u64 {
                        found1 = true
                    }
                    if tx_id == 2u64 {
                        found2 = true
                    }
                    if tx_id == 3u64 {
                        found3 = true
                    }
                    if found1 && found3 {
                        break;
                    }

                }
            },
            () = &mut delay => {
                break;
            },
        }
    }
    assert!(found1);
    assert!(!found2);
    assert!(found3);
}

#[tokio::test]
async fn test_update_faux_tx_on_oms_validation() {
    let factories = CryptoFactories::default();

    let connection = make_wallet_database_memory_connection();

    let mut alice_ts_interface = setup_transaction_service_no_comms(factories.clone(), connection, None).await;
    let alice_address = TariAddress::new_single_address_with_interactive_only(
        alice_ts_interface.base_node_identity.public_key().clone(),
        Network::LocalNet,
    )
    .unwrap();

    let uo_1 = make_input(
        &mut rand::rng().clone(),
        MicroMinotari::from(10000),
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    let uo_2 = make_input(
        &mut rand::rng().clone(),
        MicroMinotari::from(20000),
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    let uo_3 = make_input(
        &mut rand::rng().clone(),
        MicroMinotari::from(30000),
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );

    let tx_id_1 = alice_ts_interface
        .transaction_service_handle
        .import_utxo_with_status(
            MicroMinotari::from(10000),
            alice_address.clone(),
            LegacyImportStatus::Imported,
            None,
            None,
            uo_1.to_transaction_output().unwrap(),
            MemoField::new_open_from_string("blah", TxType::PaymentToOther).unwrap(),
            None,
            0,
            RecoveryProvenance::DiffieHellman,
            false,
        )
        .await
        .unwrap()
        .unwrap();
    let tx_id_2 = alice_ts_interface
        .transaction_service_handle
        .import_utxo_with_status(
            MicroMinotari::from(20000),
            alice_address.clone(),
            LegacyImportStatus::OneSidedUnconfirmed,
            None,
            None,
            uo_2.to_transaction_output().unwrap(),
            MemoField::new_open_from_string("one-sided 1", TxType::PaymentToOther).unwrap(),
            None,
            0,
            RecoveryProvenance::DiffieHellman,
            false,
        )
        .await
        .unwrap()
        .unwrap();
    let tx_id_3 = alice_ts_interface
        .transaction_service_handle
        .import_utxo_with_status(
            MicroMinotari::from(30000),
            alice_address,
            LegacyImportStatus::OneSidedConfirmed,
            None,
            None,
            uo_3.to_transaction_output().unwrap(),
            MemoField::new_open_from_string("one-sided 2", TxType::PaymentToOther).unwrap(),
            None,
            0,
            RecoveryProvenance::DiffieHellman,
            false,
        )
        .await
        .unwrap()
        .unwrap();

    for (tx_id, uo, height) in [(tx_id_1, uo_1, 10), (tx_id_2, uo_2, 10), (tx_id_3, uo_3, 5)] {
        alice_ts_interface
            .output_manager_service_handle
            .add_output_with_tx_id(tx_id, uo.clone(), None)
            .await
            .unwrap();
        alice_ts_interface
            .oms_db
            .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
            .unwrap();
        alice_ts_interface
            .oms_db
            .set_received_outputs_mined_height_and_statuses(vec![ReceivedOutputInfoForBatch {
                commitment: uo.commitment().clone(),
                mined_height: height,
                mined_in_block: FixedHash::zero(),
                confirmed: false,
                mined_timestamp: 0,
            }])
            .unwrap();
    }
    // set height to mined height
    let scanned_block = ScannedBlock {
        header_hash: HashOutput::zero(),
        height: 10,
        timestamp: Utc::now().naive_utc(),
    };
    let chain_metadata = ChainMetadata::new(10, HashOutput::zero(), 0, 0, 1.into(), EpochTime::now().as_u64()).unwrap();
    alice_ts_interface
        .base_node_mock
        .set_tip_info(TipInfoResponse {
            metadata: Some(chain_metadata),
            is_synced: false,
        })
        .await
        .unwrap();
    alice_ts_interface.wallet_db.save_scanned_block(scanned_block).unwrap();

    for tx_id in [tx_id_1, tx_id_2, tx_id_3] {
        let transaction = alice_ts_interface
            .transaction_service_handle
            .get_any_transaction(tx_id)
            .await
            .unwrap()
            .unwrap();
        if tx_id == tx_id_1 {
            if let WalletTransaction::Completed(tx) = &transaction {
                assert_eq!(tx.status, LegacyTransactionStatus::Imported);
            } else {
                panic!("Should find a complete Imported transaction");
            }
        }
        if tx_id == tx_id_2 {
            if let WalletTransaction::Completed(tx) = &transaction {
                assert_eq!(tx.status, LegacyTransactionStatus::OneSidedUnconfirmed);
            } else {
                panic!("Should find a complete FauxUnconfirmed transaction");
            }
        }
        if tx_id == tx_id_3 {
            if let WalletTransaction::Completed(tx) = &transaction {
                assert_eq!(tx.status, LegacyTransactionStatus::OneSidedConfirmed);
            } else {
                panic!("Should find a complete FauxConfirmed transaction");
            }
        }
    }
    // This will change the status of the imported transaction
    alice_ts_interface
        .output_manager_service_event_publisher
        .send(Arc::new(OutputManagerEvent::TxoValidationSuccess(1u64)))
        .unwrap();

    let mut found_imported = false;
    let mut found_faux_unconfirmed = false;
    let mut found_faux_confirmed = false;
    for _ in 0..20 {
        sleep(Duration::from_secs(1)).await;
        for tx_id in [tx_id_1, tx_id_2, tx_id_3] {
            let transaction = alice_ts_interface
                .transaction_service_handle
                .get_any_transaction(tx_id)
                .await
                .unwrap()
                .unwrap();
            if let WalletTransaction::Completed(tx) = transaction {
                if tx_id == tx_id_1 && tx.status == LegacyTransactionStatus::OneSidedUnconfirmed && !found_imported {
                    found_imported = true;
                }
                if tx_id == tx_id_2 &&
                    tx.status == LegacyTransactionStatus::OneSidedUnconfirmed &&
                    !found_faux_unconfirmed
                {
                    found_faux_unconfirmed = true;
                }
                if tx_id == tx_id_3 && tx.status == LegacyTransactionStatus::OneSidedConfirmed && !found_faux_confirmed
                {
                    found_faux_confirmed = true;
                }
            }
        }
        if found_imported && found_faux_unconfirmed && found_faux_confirmed {
            break;
        }
    }
    assert!(
        found_imported && found_faux_unconfirmed && found_faux_confirmed,
        "Should have found the updated statuses"
    );
}

#[tokio::test]
async fn test_update_coinbase_tx_on_oms_validation() {
    let factories = CryptoFactories::default();

    let connection = make_wallet_database_memory_connection();

    let mut alice_ts_interface = setup_transaction_service_no_comms(factories.clone(), connection, None).await;
    let alice_address = TariAddress::new_single_address_with_interactive_only(
        alice_ts_interface.base_node_identity.public_key().clone(),
        Network::LocalNet,
    )
    .unwrap();

    let uo_1 = make_input(
        &mut rand::rng().clone(),
        MicroMinotari::from(10000),
        &OutputFeatures::create_coinbase(5, None, RangeProofType::BulletProofPlus),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    let uo_2 = make_input(
        &mut rand::rng().clone(),
        MicroMinotari::from(20000),
        &OutputFeatures::create_coinbase(5, None, RangeProofType::BulletProofPlus),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    let uo_3 = make_input(
        &mut rand::rng().clone(),
        MicroMinotari::from(30000),
        &OutputFeatures::create_coinbase(5, None, RangeProofType::BulletProofPlus),
        alice_ts_interface.key_manager_handle.key_manager(),
    );

    let tx_id_1 = alice_ts_interface
        .transaction_service_handle
        .import_utxo_with_status(
            MicroMinotari::from(10000),
            alice_address.clone(),
            LegacyImportStatus::CoinbaseConfirmed,
            None,
            None,
            uo_1.to_transaction_output().unwrap(),
            MemoField::new_open_from_string("coinbase_confirmed", TxType::PaymentToOther).unwrap(),
            None,
            0,
            RecoveryProvenance::DiffieHellman,
            false,
        )
        .await
        .unwrap()
        .unwrap();
    let tx_id_2 = alice_ts_interface
        .transaction_service_handle
        .import_utxo_with_status(
            MicroMinotari::from(20000),
            alice_address.clone(),
            LegacyImportStatus::CoinbaseUnconfirmed,
            None,
            None,
            uo_2.to_transaction_output().unwrap(),
            MemoField::new_open_from_string("one-coinbase_unconfirmed 1", TxType::PaymentToOther).unwrap(),
            None,
            0,
            RecoveryProvenance::DiffieHellman,
            false,
        )
        .await
        .unwrap()
        .unwrap();
    let tx_id_3 = alice_ts_interface
        .transaction_service_handle
        .import_utxo_with_status(
            MicroMinotari::from(30000),
            alice_address,
            LegacyImportStatus::CoinbaseUnconfirmed,
            None,
            None,
            uo_3.to_transaction_output().unwrap(),
            MemoField::new_open_from_string("Coinbase_not_mined", TxType::PaymentToOther).unwrap(),
            None,
            0,
            RecoveryProvenance::DiffieHellman,
            false,
        )
        .await
        .unwrap()
        .unwrap();

    for (tx_id, uo) in [(tx_id_1, uo_1), (tx_id_2, uo_2), (tx_id_3, uo_3)] {
        alice_ts_interface
            .output_manager_service_handle
            .add_output_with_tx_id(tx_id, uo.clone(), None)
            .await
            .unwrap();
        if uo.value() == MicroMinotari::from(10000) {
            alice_ts_interface
                .oms_db
                .set_received_outputs_mined_height_and_statuses(vec![ReceivedOutputInfoForBatch {
                    commitment: uo.commitment().clone(),
                    mined_height: 5,
                    mined_in_block: FixedHash::zero(),
                    confirmed: false,
                    mined_timestamp: 0,
                }])
                .unwrap();
        }
        if uo.value() == MicroMinotari::from(20000) {
            alice_ts_interface
                .oms_db
                .set_received_outputs_mined_height_and_statuses(vec![ReceivedOutputInfoForBatch {
                    commitment: uo.commitment().clone(),
                    mined_height: 10,
                    mined_in_block: FixedHash::zero(),
                    confirmed: false,
                    mined_timestamp: 0,
                }])
                .unwrap();
        }
    }
    // set height to 10
    let scanned_block = ScannedBlock {
        header_hash: HashOutput::zero(),
        height: 10,
        timestamp: Utc::now().naive_utc(),
    };
    let chain_metadata = ChainMetadata::new(10, HashOutput::zero(), 0, 0, 1.into(), EpochTime::now().as_u64()).unwrap();
    alice_ts_interface
        .base_node_mock
        .set_tip_info(TipInfoResponse {
            metadata: Some(chain_metadata),
            is_synced: false,
        })
        .await
        .unwrap();
    alice_ts_interface.wallet_db.save_scanned_block(scanned_block).unwrap();

    for tx_id in [tx_id_1, tx_id_2, tx_id_3] {
        let transaction = alice_ts_interface
            .transaction_service_handle
            .get_any_transaction(tx_id)
            .await
            .unwrap()
            .unwrap();
        if tx_id == tx_id_1 {
            if let WalletTransaction::Completed(tx) = &transaction {
                assert_eq!(tx.status, LegacyTransactionStatus::CoinbaseConfirmed);
            } else {
                panic!("Should find a complete Imported transaction");
            }
        }
        if tx_id == tx_id_2 {
            if let WalletTransaction::Completed(tx) = &transaction {
                assert_eq!(tx.status, LegacyTransactionStatus::CoinbaseUnconfirmed);
            } else {
                panic!("Should find a complete FauxUnconfirmed transaction");
            }
        }
        if tx_id == tx_id_3 {
            if let WalletTransaction::Completed(tx) = &transaction {
                assert_eq!(tx.status, LegacyTransactionStatus::CoinbaseUnconfirmed);
            } else {
                panic!("Should find a complete FauxConfirmed transaction");
            }
        }
    }
    // This will change the status of the imported transaction
    alice_ts_interface
        .output_manager_service_event_publisher
        .send(Arc::new(OutputManagerEvent::TxoValidationSuccess(1u64)))
        .unwrap();
    let mut coinbase_confirmed = false;
    let mut coinbase_unconfirmed = false;
    let mut coinbase_unmined = false;
    for _ in 0..20 {
        sleep(Duration::from_secs(1)).await;
        for tx_id in [tx_id_1, tx_id_2, tx_id_3] {
            let transaction = alice_ts_interface
                .transaction_service_handle
                .get_any_transaction(tx_id)
                .await
                .unwrap()
                .unwrap();
            if let WalletTransaction::Completed(tx) = transaction {
                if tx_id == tx_id_1 && tx.status == LegacyTransactionStatus::CoinbaseConfirmed && !coinbase_confirmed {
                    coinbase_confirmed = true;
                }
                if tx_id == tx_id_2 &&
                    tx.status == LegacyTransactionStatus::CoinbaseUnconfirmed &&
                    !coinbase_unconfirmed
                {
                    coinbase_unconfirmed = true;
                }
                if tx_id == tx_id_3 &&
                    tx.status == LegacyTransactionStatus::CoinbaseNotInBlockChain &&
                    !coinbase_unmined
                {
                    coinbase_unmined = true;
                }
            }
        }
        if coinbase_confirmed && coinbase_unconfirmed && coinbase_unmined {
            break;
        }
    }
    assert!(
        coinbase_confirmed && coinbase_unconfirmed && coinbase_unmined,
        "Should have found the updated statuses"
    );
}

fn create_mock_completed_transaction(
    source_address: TariAddress,
    destination_address: TariAddress,
    amount: MicroMinotari,
    direction: TransactionDirection,
    description: &str,
) -> CompletedTransaction {
    CompletedTransaction {
        tx_id: TxId::new_random(),
        source_address,
        destination_address,
        amount,
        fee: MicroMinotari::from(123),
        transaction: Transaction::new(
            vec![],
            vec![],
            vec![],
            PrivateKey::random(&mut rand::rng()),
            PrivateKey::random(&mut rand::rng()),
        ),
        status: LegacyTransactionStatus::Completed,
        timestamp: Utc::now(),
        cancelled: None,
        direction,
        send_count: 0,
        last_send_timestamp: None,
        transaction_signature: CompressedSignature::default(),
        mined_height: None,
        mined_in_block: None,
        mined_timestamp: Utc::now().checked_add_days(Days::new(1)),
        payment_id: MemoField::new_open_from_string(description, TxType::PaymentToOther).unwrap(),
        change_output_hashes: vec![],
        received_output_hashes: vec![],
        sent_output_hashes: vec![],
        lock_height: 0,
        rejection_reason: None,
        source_address_claimed: false,
    }
}

#[tokio::test]
async fn test_completed_transactions_ordering() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories.clone(), connection, None).await;
    let tx_backend = alice_ts_interface.ts_db;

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

    for i in 1u32..5u32 {
        let completed_tx = create_mock_completed_transaction(
            source_address.clone(),
            destination_address.clone(),
            MicroMinotari::from(1000),
            TransactionDirection::Outbound,
            "Yo!",
        );

        tx_backend
            .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
                u64::from(i).into(),
                Box::new(completed_tx),
            )))
            .unwrap();
    }

    let alice_completed_transactions = alice_ts_interface
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();

    let mut mined_timestamps: Vec<_> = alice_completed_transactions
        .iter()
        .map(|tx| tx.mined_timestamp.unwrap_or_default())
        .collect();
    mined_timestamps.sort_by(|a, b| b.cmp(a));

    assert_eq!(alice_completed_transactions.len(), 4);
    assert_eq!(
        alice_completed_transactions
            .iter()
            .map(|tx| tx.mined_timestamp.unwrap_or_default())
            .collect::<Vec<_>>(),
        mined_timestamps
    );
}

/// `import_transaction` takes records decoded from client JSON (gRPC `import_transactions`), which bypass
/// `CompletedTransaction::new`. It must still refuse the status `new` refuses.
#[tokio::test]
async fn import_transaction_rejects_the_coinbase_status() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;
    let address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();
    let mut coinbase_tx = create_mock_completed_transaction(
        address.clone(),
        address.clone(),
        MicroMinotari::from(1000),
        TransactionDirection::Inbound,
        "coinbase",
    );
    coinbase_tx.status = LegacyTransactionStatus::Coinbase;
    let coinbase_tx_id = coinbase_tx.tx_id;
    // The record arrives as JSON, the same way gRPC `import_transactions` receives it
    let json = serde_json::to_string(&vec![WalletTransaction::Completed(coinbase_tx)]).unwrap();
    let decoded: Vec<WalletTransaction> = serde_json::from_str(&json).unwrap();
    let err = ts_interface
        .transaction_service_handle
        .import_transaction(decoded.into_iter().next().unwrap())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            TransactionServiceError::TransactionStorageError(TransactionStorageError::CoinbaseNotSupported)
        ),
        "unexpected error: {err:?}"
    );
    assert!(
        ts_interface
            .transaction_service_handle
            .get_any_transaction(coinbase_tx_id)
            .await
            .unwrap()
            .is_none()
    );

    // Any other status is still imported
    let completed_tx = create_mock_completed_transaction(
        address.clone(),
        address,
        MicroMinotari::from(1000),
        TransactionDirection::Inbound,
        "completed",
    );
    let completed_tx_id = completed_tx.tx_id;
    let imported_id = ts_interface
        .transaction_service_handle
        .import_transaction(WalletTransaction::Completed(completed_tx))
        .await
        .unwrap();
    assert_eq!(imported_id, completed_tx_id);
}

#[tokio::test]
async fn test_get_completed_transactions_by_addresses() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories.clone(), connection, None).await;

    let alice_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();
    let carol_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();

    let alice_to_bob_1 = create_mock_completed_transaction(
        alice_address.clone(),
        bob_address.clone(),
        MicroMinotari::from(100),
        TransactionDirection::Outbound,
        "Alice to Bob 1",
    );
    alice_ts_interface
        .ts_db
        .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
            alice_to_bob_1.tx_id,
            Box::new(alice_to_bob_1.clone()),
        )))
        .unwrap();
    let bob_to_alice_1 = create_mock_completed_transaction(
        bob_address.clone(),
        alice_address.clone(),
        MicroMinotari::from(200),
        TransactionDirection::Inbound,
        "Bob to Alice 1",
    );
    alice_ts_interface
        .ts_db
        .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
            bob_to_alice_1.tx_id,
            Box::new(bob_to_alice_1.clone()),
        )))
        .unwrap();
    let alice_to_bob_2 = create_mock_completed_transaction(
        alice_address.clone(),
        bob_address.clone(),
        MicroMinotari::from(300),
        TransactionDirection::Outbound,
        "Alice to Bob 2",
    );
    alice_ts_interface
        .ts_db
        .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
            alice_to_bob_2.tx_id,
            Box::new(alice_to_bob_2.clone()),
        )))
        .unwrap();
    let alice_to_carol_1 = create_mock_completed_transaction(
        alice_address.clone(),
        carol_address.clone(),
        MicroMinotari::from(400),
        TransactionDirection::Outbound,
        "Alice to Carol 1",
    );
    alice_ts_interface
        .ts_db
        .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
            alice_to_carol_1.tx_id,
            Box::new(alice_to_carol_1.clone()),
        )))
        .unwrap();

    let alice_to_bob_txs = alice_ts_interface
        .transaction_service_handle
        .get_completed_transactions_by_addresses(Some(alice_address.clone()), Some(bob_address.clone()))
        .await
        .unwrap();
    assert_eq!(alice_to_bob_txs.len(), 2);
    assert!(alice_to_bob_txs.iter().any(|tx| tx.tx_id == alice_to_bob_1.tx_id));
    assert!(alice_to_bob_txs.iter().any(|tx| tx.tx_id == alice_to_bob_2.tx_id));

    let from_alice_txs = alice_ts_interface
        .transaction_service_handle
        .get_completed_transactions_by_addresses(Some(alice_address.clone()), None)
        .await
        .unwrap();
    assert_eq!(from_alice_txs.len(), 3);
    assert!(from_alice_txs.iter().any(|tx| tx.tx_id == alice_to_bob_1.tx_id));
    assert!(from_alice_txs.iter().any(|tx| tx.tx_id == alice_to_bob_2.tx_id));
    assert!(from_alice_txs.iter().any(|tx| tx.tx_id == alice_to_carol_1.tx_id));

    let to_bob_txs = alice_ts_interface
        .transaction_service_handle
        .get_completed_transactions_by_addresses(None, Some(bob_address.clone()))
        .await
        .unwrap();
    assert_eq!(to_bob_txs.len(), 2);
    assert!(to_bob_txs.iter().any(|tx| tx.tx_id == alice_to_bob_1.tx_id));
    assert!(to_bob_txs.iter().any(|tx| tx.tx_id == alice_to_bob_2.tx_id));

    let all_txs = alice_ts_interface
        .transaction_service_handle
        .get_completed_transactions_by_addresses(None, None)
        .await
        .unwrap();
    assert_eq!(all_txs.len(), 4);
}

/// Test that verifies ReplaceByFee fails when the must_include UTXOs from the original
/// transaction are not found in the OutputManagerHandle. This simulates scenarios where
/// the original transaction's inputs have been spent or are no longer available.
#[tokio::test]
async fn replace_by_fee_fails_when_must_include_utxos_not_found() {
    let factories = CryptoFactories::default();
    let db_connection = make_wallet_database_memory_connection();

    let mut alice_ts_interface = setup_transaction_service_no_comms(factories.clone(), db_connection, None).await;

    // Create a completed transaction that references inputs that don't exist in the output manager
    // This simulates a transaction where the original inputs have been spent/removed

    let alice_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();

    let bob_address = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();

    // Create a mock completed transaction with fake input commitments that don't exist
    let tx_id = TxId::new_random();
    let amount = MicroMinotari::from(1000);

    // Create a fake transaction with inputs that won't be found in output manager
    let key_manager = &alice_ts_interface.key_manager_handle;

    // Create a fake input that doesn't exist in the output manager
    let fake_input = make_input(
        &mut rand::rng(),
        MicroMinotari::from(5000),
        &OutputFeatures::default(),
        key_manager.key_manager(),
    );

    // Build a transaction with this fake input
    let constants = ConsensusConstantsBuilder::new(Network::LocalNet).build();
    let mut builder = TransactionBuilder::new(constants, key_manager.clone(), Network::LocalNet).unwrap();

    builder.with_input(fake_input.clone()).unwrap();
    builder
        .with_fee_per_gram(MicroMinotari::from(5))
        .with_prevent_fee_gt_amount(false);

    // Add a recipient output
    builder
        .add_stealth_recipient(
            bob_address.clone(),
            amount,
            OutputFeatures::default(),
            MemoField::new_empty(),
        )
        .unwrap();
    builder.reserve_sender_offset_keys(&[]).unwrap();

    let finalized = builder.build().unwrap();
    let fee = finalized.transaction.body.get_total_fee().unwrap();
    let tx = finalized.transaction;

    // Create a completed transaction record
    let completed_tx = CompletedTransaction::new(
        tx_id,
        alice_address.clone(),
        bob_address.clone(),
        amount,
        fee,
        tx,
        LegacyTransactionStatus::Broadcast,
        Utc::now(),
        TransactionDirection::Outbound,
        None,
        None,
        MemoField::new_empty(),
        0,
    )
    .unwrap();

    // Insert the completed transaction into the database
    alice_ts_interface
        .ts_db
        .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
            tx_id,
            Box::new(completed_tx),
        )))
        .unwrap();

    // Now try to replace by fee - this should fail because the original inputs
    // are not in the output manager (they were never added)
    let fee_increase = MicroMinotari::from(100);
    let result = alice_ts_interface
        .transaction_service_handle
        .replace_by_fee(tx_id, fee_increase)
        .await;

    // The replace_by_fee should fail because the must_include UTXOs are not found
    assert!(
        result.is_err(),
        "ReplaceByFee should fail when must_include UTXOs are not found in output manager"
    );

    // Verify the error is related to UTXO selection failure
    let err = result.unwrap_err();
    // The error should be an OutputManagerError indicating no UTXOs were selected
    // because the must_include commitments don't exist
    assert!(
        matches!(
            err,
            minotari_wallet::transaction_service::error::TransactionServiceError::OutputManagerError(_)
        ),
        "Expected OutputManagerError, got: {:?}",
        err
    );
}

/// Sends 100_000 from a single 1_000_000 input, returning the input and the transaction id.
async fn replaceable_one_sided_transaction(ts: &mut TransactionServiceNoCommsInterface) -> (WalletOutput, TxId) {
    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari(1_000_000),
        &OutputFeatures::default(),
        ts.key_manager_handle.key_manager(),
    );
    ts.output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    ts.oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();
    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let tx_id = ts
        .transaction_service_handle
        .send_one_sided_transaction(
            bob_address,
            MicroMinotari(100_000),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(5),
            MemoField::new_empty(),
        )
        .await
        .unwrap();
    (uo, tx_id)
}

/// The statuses of the change outputs received in `tx_id`.
async fn change_statuses(ts: &mut TransactionServiceNoCommsInterface, tx_id: TxId) -> Vec<OutputStatus> {
    ts.output_manager_service_handle
        .fetch_outputs_by_tx_id(tx_id)
        .await
        .unwrap()
        .into_iter()
        .filter(|o| o.received_in_tx_id == Some(tx_id))
        .map(|o| o.status)
        .collect()
}

/// The original is left exactly as it was: not cancelled, its input locked to it and its change still pending.
async fn assert_original_intact(ts: &mut TransactionServiceNoCommsInterface, uo: &WalletOutput, tx_id: TxId) {
    let original = TransactionDatabase::new(ts.ts_db.clone())
        .get_completed_transaction_cancelled_or_not(tx_id)
        .unwrap();
    assert_eq!(original.cancelled, None);
    assert_eq!(
        output_status(ts, uo).await,
        (OutputStatus::EncumberedToBeSpent, Some(tx_id))
    );
    assert_eq!(change_statuses(ts, tx_id).await, vec![
        OutputStatus::EncumberedToBeReceived
    ]);
}

/// A fee increase the original's change cannot pay is refused, and the original is left untouched.
#[tokio::test]
async fn replace_by_fee_refuses_a_fee_increase_larger_than_the_change() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, tx_id) = replaceable_one_sided_transaction(&mut alice).await;

    let result = alice
        .transaction_service_handle
        .replace_by_fee(tx_id, MicroMinotari(1_000_000))
        .await;
    assert!(
        matches!(result, Err(TransactionServiceError::FeeIncreaseExceedsChange { .. })),
        "{result:?}"
    );
    assert_original_intact(&mut alice, &uo, tx_id).await;
}

/// A replacement that fails after its inputs were prepared, here because its fee exceeds the amount sent, leaves the
/// original untouched.
#[tokio::test]
async fn replace_by_fee_failing_to_build_leaves_the_original_intact() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, tx_id) = replaceable_one_sided_transaction(&mut alice).await;

    let result = alice
        .transaction_service_handle
        .replace_by_fee(tx_id, MicroMinotari(150_000))
        .await;
    assert!(
        matches!(
            result,
            Err(TransactionServiceError::TransactionBuilderError(
                TransactionBuilderError::FeeGreaterThanAmount { .. }
            ))
        ),
        "{result:?}"
    );
    assert_original_intact(&mut alice, &uo, tx_id).await;
}

/// A replacement that is built but cannot be swapped in, here because a child transaction already spends the
/// original's change, leaves the original untouched and no short-term lock behind.
#[tokio::test]
async fn replace_by_fee_failing_at_the_swap_leaves_the_original_intact() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, tx_id) = replaceable_one_sided_transaction(&mut alice).await;
    // Spending a pending change output needs as much available, else the selection reports the funds as pending
    let spare = make_input(
        &mut rand::rng(),
        MicroMinotari(1_000_000),
        &OutputFeatures::default(),
        alice.key_manager_handle.key_manager(),
    );
    alice
        .output_manager_service_handle
        .add_output(spare.clone(), None)
        .await
        .unwrap();
    alice
        .oms_db
        .mark_outputs_as_unspent(vec![(spare.output_hash(), true)])
        .unwrap();
    let key_manager = alice.key_manager_handle.key_manager();
    let own_address = TariAddress::new_dual_address_with_default_features(
        key_manager.get_view_key().pub_key,
        key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let child_tx_id = alice
        .transaction_service_handle
        .user_pay_for_fee(tx_id, own_address, MicroMinotari(5_000))
        .await
        .unwrap();
    let change_status = |outputs: Vec<DbWalletOutput>| {
        outputs
            .into_iter()
            .filter(|o| o.received_in_tx_id == Some(tx_id))
            .map(|o| (o.status, o.spent_in_tx_id))
            .collect::<Vec<_>>()
    };
    let change_before = change_status(
        alice
            .output_manager_service_handle
            .fetch_outputs_by_tx_id(tx_id)
            .await
            .unwrap(),
    );
    assert_eq!(change_before, vec![(
        OutputStatus::EncumberedToBeSpent,
        Some(child_tx_id)
    )]);

    let result = alice
        .transaction_service_handle
        .replace_by_fee(tx_id, MicroMinotari(1_000))
        .await;
    assert!(
        matches!(
            result,
            Err(TransactionServiceError::OutputManagerError(
                OutputManagerError::OutputManagerStorageError(OutputManagerStorageError::OutputAlreadySpent)
            ))
        ),
        "{result:?}"
    );

    let original = TransactionDatabase::new(alice.ts_db.clone())
        .get_completed_transaction_cancelled_or_not(tx_id)
        .unwrap();
    assert_eq!(original.cancelled, None);
    assert_eq!(
        output_status(&mut alice, &uo).await,
        (OutputStatus::EncumberedToBeSpent, Some(tx_id))
    );
    assert_eq!(
        change_status(
            alice
                .output_manager_service_handle
                .fetch_outputs_by_tx_id(tx_id)
                .await
                .unwrap()
        ),
        change_before
    );
    let short_term = alice
        .output_manager_service_handle
        .get_outputs_by_query(OutputBackendQuery {
            status: vec![
                OutputStatus::ShortTermEncumberedToBeSpent,
                OutputStatus::ShortTermEncumberedToBeReceived,
            ],
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(short_term.is_empty());
}

/// A replacement takes over the original's input, cancels its change and the original itself.
#[tokio::test]
async fn replace_by_fee_moves_the_inputs_and_cancels_the_original() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, tx_id) = replaceable_one_sided_transaction(&mut alice).await;
    let fee_increase = MicroMinotari(1_000);

    let new_tx_id = alice
        .transaction_service_handle
        .replace_by_fee(tx_id, fee_increase)
        .await
        .unwrap();

    let ts_db = TransactionDatabase::new(alice.ts_db.clone());
    let original = ts_db.get_completed_transaction_cancelled_or_not(tx_id).unwrap();
    assert_eq!(original.cancelled, Some(TxCancellationReason::Replaced));
    assert_eq!(original.rejection_reason, Some(format!("Replaced by {new_tx_id}")));
    assert_eq!(
        output_status(&mut alice, &uo).await,
        (OutputStatus::EncumberedToBeSpent, Some(new_tx_id))
    );
    assert_eq!(change_statuses(&mut alice, tx_id).await, vec![
        OutputStatus::CancelledInbound
    ]);
    assert_eq!(change_statuses(&mut alice, new_tx_id).await, vec![
        OutputStatus::EncumberedToBeReceived
    ]);
    let replacement = ts_db.get_completed_transaction_cancelled_or_not(new_tx_id).unwrap();
    assert!(replacement.transaction.body.get_total_fee().unwrap() >= original.fee + fee_increase);
}

/// A wallet holding `utxo_values`, with an unmined one-sided payment to Bob whose change is still to be received.
/// Returns the parent's tx id and its change output.
async fn pay_for_fee_parent(utxo_values: &[u64]) -> (TransactionServiceNoCommsInterface, TxId, DbWalletOutput) {
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(CryptoFactories::default(), connection, None).await;
    for value in utxo_values {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari(*value),
            &OutputFeatures::default(),
            alice.key_manager_handle.key_manager(),
        );
        alice
            .output_manager_service_handle
            .add_output(uo.clone(), None)
            .await
            .unwrap();
        alice
            .oms_db
            .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
            .unwrap();
    }
    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let parent_tx_id = alice
        .transaction_service_handle
        .send_one_sided_transaction(
            bob_address,
            MicroMinotari(100_000),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(5),
            MemoField::new_empty(),
        )
        .await
        .unwrap();
    let parent = alice
        .transaction_service_handle
        .get_completed_transaction(parent_tx_id)
        .await
        .unwrap();
    let commitments = parent
        .transaction
        .body
        .outputs()
        .iter()
        .map(|o| o.commitment().clone())
        .collect();
    let mut change = alice
        .output_manager_service_handle
        .get_outputs_by_commitments(commitments)
        .await
        .unwrap();
    assert_eq!(change.len(), 1);
    let change = change.remove(0);
    assert_eq!(change.status, OutputStatus::EncumberedToBeReceived);
    (alice, parent_tx_id, change)
}

/// The pay-for-fee child spends exactly the parent's change, sends all of it less the requested fee to the destination
/// and pays exactly that fee, with no change and no other wallet input.
async fn assert_pay_for_fee_sweeps_the_change(utxo_values: &[u64]) {
    let (mut alice, parent_tx_id, change) = pay_for_fee_parent(utxo_values).await;
    let dest = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();
    let fee = MicroMinotari(1_000);

    let child_tx_id = alice
        .transaction_service_handle
        .user_pay_for_fee(parent_tx_id, dest.clone(), fee)
        .await
        .unwrap();

    let child = alice
        .transaction_service_handle
        .get_completed_transaction(child_tx_id)
        .await
        .unwrap();
    let body = &child.transaction.body;
    let inputs = body
        .inputs()
        .iter()
        .map(|i| i.commitment().unwrap().clone())
        .collect::<Vec<_>>();
    assert_eq!(inputs, vec![change.commitment.clone()]);
    assert_eq!(body.outputs().len(), 1);
    assert_eq!(body.get_total_fee().unwrap(), fee);
    assert_eq!(child.fee, fee);
    assert_eq!(child.amount, change.wallet_output.value().saturating_sub(fee));
    assert_eq!(child.destination_address, dest);
}

#[tokio::test]
async fn user_pay_for_fee_sweeps_the_parents_change_when_it_is_the_only_utxo() {
    assert_pay_for_fee_sweeps_the_change(&[1_000_000]).await;
}

#[tokio::test]
async fn user_pay_for_fee_spends_no_other_utxo() {
    assert_pay_for_fee_sweeps_the_change(&[1_000_000, 2_000_000, 3_000_000]).await;
}

/// A fee the parent's change cannot pay is refused before the change is encumbered to the child.
#[tokio::test]
async fn user_pay_for_fee_refuses_a_fee_the_change_cannot_pay() {
    let (mut alice, parent_tx_id, change) = pay_for_fee_parent(&[1_000_000]).await;
    let dest = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();

    let result = alice
        .transaction_service_handle
        .user_pay_for_fee(parent_tx_id, dest, change.wallet_output.value())
        .await;
    assert!(
        matches!(
            result,
            Err(TransactionServiceError::OutputManagerError(
                OutputManagerError::FeeExceedsAvailable { .. }
            ))
        ),
        "got {result:?}"
    );

    let after = alice
        .output_manager_service_handle
        .get_outputs_by_commitments(vec![change.commitment.clone()])
        .await
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].status, OutputStatus::EncumberedToBeReceived);
    assert_eq!(after[0].received_in_tx_id, Some(parent_tx_id));
    assert_eq!(after[0].spent_in_tx_id, None);
}

/// A parent body that lists one of the wallet's other outputs does not make that output the parent's to sweep: only
/// outputs received in the parent's own send are, and anything else is refused before an output is encumbered.
#[tokio::test]
async fn user_pay_for_fee_refuses_an_output_the_parent_did_not_create() {
    let (mut alice, parent_tx_id, change) = pay_for_fee_parent(&[1_000_000, 2_000_000]).await;
    let unrelated = alice.output_manager_service_handle.get_unspent_outputs().await.unwrap();
    assert_eq!(unrelated.len(), 1);
    let unrelated = &unrelated[0];

    // A record of the parent's send whose body also lists the unrelated output
    let mut tampered = alice
        .transaction_service_handle
        .get_completed_transaction(parent_tx_id)
        .await
        .unwrap();
    tampered.tx_id = TxId::new_random();
    tampered
        .transaction
        .body
        .add_output(unrelated.wallet_output.to_transaction_output().unwrap());
    alice
        .ts_db
        .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
            tampered.tx_id,
            Box::new(tampered.clone()),
        )))
        .unwrap();

    let dest = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();
    let result = alice
        .transaction_service_handle
        .user_pay_for_fee(tampered.tx_id, dest, MicroMinotari(1_000))
        .await;
    assert!(
        matches!(result, Err(TransactionServiceError::InvalidArgument(_))),
        "got {result:?}"
    );

    let after = alice
        .output_manager_service_handle
        .get_outputs_by_commitments(vec![change.commitment.clone(), unrelated.commitment.clone()])
        .await
        .unwrap();
    for output in after {
        assert_eq!(output.spent_in_tx_id, None);
        let expected = if output.commitment == change.commitment {
            OutputStatus::EncumberedToBeReceived
        } else {
            OutputStatus::Unspent
        };
        assert_eq!(output.status, expected);
    }
}

/// A parent that copies the kernel of an earlier, mined send and lists that send's change still cannot sweep it: the
/// change was received in a different, mined transaction.
#[tokio::test]
async fn user_pay_for_fee_refuses_an_output_of_a_mined_transaction_with_a_copied_kernel() {
    let (mut alice, earlier_tx_id, change) = pay_for_fee_parent(&[1_000_000, 2_000_000]).await;
    let earlier = alice
        .transaction_service_handle
        .get_completed_transaction(earlier_tx_id)
        .await
        .unwrap();
    TransactionDatabase::new(alice.ts_db.clone())
        .set_transaction_mined_height(
            earlier_tx_id,
            10,
            FixedHash::zero(),
            0,
            true,
            LegacyTransactionStatus::MinedConfirmed,
            10,
        )
        .unwrap();
    alice.oms_db.mark_outputs_as_unspent(vec![(change.hash, true)]).unwrap();

    // One record with the earlier body verbatim, one with the same kernel and an output of its own added
    let extra = make_input(
        &mut rand::rng(),
        MicroMinotari(5_000),
        &OutputFeatures::default(),
        alice.key_manager_handle.key_manager(),
    );
    let mut altered = earlier.clone();
    altered
        .transaction
        .body
        .add_output(extra.to_transaction_output().unwrap());
    let dest = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();
    for mut forged in [earlier, altered] {
        forged.tx_id = TxId::new_random();
        alice
            .ts_db
            .write(WriteOperation::Insert(DbKeyValuePair::CompletedTransaction(
                forged.tx_id,
                Box::new(forged.clone()),
            )))
            .unwrap();
        let result = alice
            .transaction_service_handle
            .user_pay_for_fee(forged.tx_id, dest.clone(), MicroMinotari(1_000))
            .await;
        assert!(
            matches!(result, Err(TransactionServiceError::InvalidArgument(_))),
            "got {result:?}"
        );
    }

    let after = alice
        .output_manager_service_handle
        .get_outputs_by_commitments(vec![change.commitment.clone()])
        .await
        .unwrap();
    assert_eq!(after[0].status, OutputStatus::Unspent);
    assert_eq!(after[0].spent_in_tx_id, None);
}

/// Each recipient of a multi-recipient send has its own record of the one transaction, and pay-for-fee works from
/// any of them, though the change is received only under the first.
#[tokio::test]
async fn user_pay_for_fee_works_from_a_later_recipient_record() {
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(CryptoFactories::default(), connection, None).await;
    let uo = make_input(
        &mut rand::rng(),
        MicroMinotari(1_000_000),
        &OutputFeatures::default(),
        alice.key_manager_handle.key_manager(),
    );
    alice
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();
    let mut destinations = Vec::new();
    for _ in 0..2 {
        let key_manager = create_new_random_key_manager().await.unwrap();
        let address = TariAddress::new_dual_address_with_default_features(
            key_manager.get_view_key().pub_key,
            key_manager.get_spend_key().pub_key,
            Network::LocalNet,
        )
        .unwrap();
        destinations.push((address, MicroMinotari(100_000), MemoField::new_empty()));
    }
    let tx_ids = alice
        .transaction_service_handle
        .send_one_sided_multi_recipient_transaction(
            destinations.clone(),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(5),
        )
        .await
        .unwrap();
    assert_eq!(tx_ids.len(), 2);

    let child_tx_id = alice
        .transaction_service_handle
        .user_pay_for_fee(tx_ids[1], destinations[0].0.clone(), MicroMinotari(1_000))
        .await
        .unwrap();
    let child = alice
        .transaction_service_handle
        .get_completed_transaction(child_tx_id)
        .await
        .unwrap();
    assert_eq!(child.transaction.body.inputs().len(), 1);
    assert_eq!(child.transaction.body.get_total_fee().unwrap(), MicroMinotari(1_000));
}

/// Regression test for a bug where `TransactionServiceRequest::SignOneSidedWithdrawMultisigTransaction` re-derived
/// a fresh `TariKeyId::DHCommitmentMask{ private_key: view_key, public_key: sender_offset_public_key }` for every
/// withdrawn input, instead of using the key id already attached to the `WalletOutput`
/// (`WalletOutput::commitment_mask_key_id()`). For a real multisig-locked UTXO the attached key id is whatever the
/// wallet actually resolved when the output was recovered/created - e.g. a `TariKeyId::Encrypted{..}` wrapping a
/// freshly generated commitment-mask private key (the same shape produced by
/// `KeyManager::get_next_commitment_mask_and_script_key`, which every existing multisig test in
/// `tari_transaction_components::multisig::session::test` and `tari_transaction_components::offline_signing::test`
/// uses to build a "this UTXO is already in the wallet" fixture). Fabricating a brand new key id from the wallet's
/// raw view key computes a *different* public key than the one baked into the deposit's script `PushPubKey` opcode,
/// so the handler's own consistency check ("Script-spend key mismatch") fails for every such input.
///
/// This test builds a real multisig-scripted `WalletOutput` whose `commitment_mask_key_id` is a genuine
/// `TariKeyId::Encrypted{..}` (produced by the real key manager's `get_next_commitment_mask_and_script_key`/
/// `get_random_key`, not a hand-rolled fake), packages it into a `PrepareWithdrawMultisigTransactionResult` via the
/// same `prepare_withdraw_multisig_transaction` helper the wallet's `PrepareWithdrawMultisigTransaction` handler
/// uses, and dispatches `SignOneSidedWithdrawMultisigTransaction` against it through the real
/// `TransactionServiceHandle`. It must succeed.
#[tokio::test]
async fn sign_one_sided_withdraw_multisig_transaction_uses_the_outputs_own_commitment_mask_key_id() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let signed = sign_a_multisig_withdraw(&mut alice_ts_interface).await;
    assert_eq!(
        signed.signed_transaction.change_output.map(|o| o.value()),
        Some(MicroMinotari(1))
    );
}

/// A signed multisig withdraw goes back to the wallet through `BroadcastSignedOneSidedTransaction`, the only
/// broadcast request there is. The wallet must accept the file as the signer wrote it, and refuse it once a field
/// was changed.
#[tokio::test]
async fn a_signed_multisig_withdraw_is_broadcast_and_a_changed_one_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let signed = sign_a_multisig_withdraw(&mut alice_ts_interface).await;
    assert!(signed.payload_signature.is_some());
    let json = signed.to_json().unwrap();

    let mut changed: serde_json::Value = serde_json::from_str(&json).unwrap();
    changed["signed_transaction"]["change_output"]["value"] = 1_000_000.into();
    let err = alice_ts_interface
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(SignedTransactionResult::from_json(&changed.to_string()).unwrap())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("integrity check failed"), "{err}");
    assert!(
        alice_ts_interface
            .transaction_service_handle
            .get_completed_transactions(None, None, None, 10)
            .await
            .unwrap()
            .is_empty()
    );

    let tx_ids = alice_ts_interface
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(SignedTransactionResult::from_json(&json).unwrap())
        .await
        .unwrap();
    assert_eq!(tx_ids, vec![signed.signed_transaction.tx_id]);
    let completed = alice_ts_interface
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 10)
        .await
        .unwrap();
    assert_eq!(completed.iter().map(|tx| tx.tx_id).collect::<Vec<_>>(), vec![
        signed.signed_transaction.tx_id
    ]);
}

/// Sets `request` back to version 6 and signs it again with the wallet's key, as a wallet of that version wrote it.
fn as_version_6<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    request: &mut PrepareOneSidedTransactionForSigningResult,
) {
    request.version = "6.0.0".parse().unwrap();
    sign_request_again(key_manager, request);
}

/// Signs `request` again with the wallet's key, after its fields were changed.
fn sign_request_again<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    request: &mut PrepareOneSidedTransactionForSigningResult,
) {
    use blake2::Digest;

    let canonical = request.canonical_bytes().unwrap();
    let signing_key_id = request.payload_key_id.clone().unwrap_or(TariKeyId::ViewKey);
    let signing_pub = key_manager.get_public_key_at_key_id(&signing_key_id).unwrap();
    let nonce = key_manager.get_random_key(None, None).unwrap();
    let hash = DomainSeparatedHasher::<Blake2b<U64>, OfflineSigningPayloadHashDomain>::new()
        .chain_update(nonce.pub_key.as_bytes())
        .chain_update(signing_pub.as_bytes())
        .chain_update(&canonical)
        .finalize();
    let mut challenge = [0u8; 64];
    challenge.copy_from_slice(hash.as_ref());
    request.payload_signature = PayloadIntegritySignature {
        signature: key_manager
            .sign_with_nonce_and_challenge(&signing_key_id, &nonce.key_id, &challenge)
            .unwrap(),
    };
}

/// Prepares a withdraw from a multisig output of the wallet's own and signs it through the transaction service.
#[allow(clippy::arithmetic_side_effects)]
async fn sign_a_multisig_withdraw(
    alice_ts_interface: &mut TransactionServiceNoCommsInterface,
) -> SignedOneSidedWithdrawMultisigTransactionResult {
    let key_manager = alice_ts_interface.key_manager_handle.key_manager();
    let consensus_manager = ConsensusManager::builder(Network::LocalNet).build();
    let consensus_constants = consensus_manager.consensus_constants(0).clone();

    let own_address = TariAddress::new_dual_address_with_default_features(
        key_manager.get_view_key().pub_key,
        key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();

    // Build a real multisig-locked WalletOutput exactly like the existing
    // `spend_multisig_utxo_fee_estimate_counts_the_output_memo`/`offline_withdraw_multisign_is_valid` tests do: the
    // commitment mask key id is a genuine, freshly generated `TariKeyId::Encrypted{..}`, resolved through the real
    // key manager - not a fabricated `DHCommitmentMask`.
    let spend_key = key_manager.get_spend_key();
    let (commitment_mask, script_key) = key_manager.get_next_commitment_mask_and_script_key().unwrap();
    let sender_offset = key_manager.get_random_key(None, None).unwrap();

    let script_pubkey = key_manager
        .stealth_address_script_spending_key(&commitment_mask.key_id, &spend_key.pub_key)
        .unwrap();

    let party_pubkeys = vec![spend_key.pub_key.clone()];
    let script = TariScript::new(vec![
        Opcode::CheckMultiSigVerify(1, 1, party_pubkeys, Box::new([0u8; 32])),
        Opcode::PushPubKey(Box::new(script_pubkey)),
    ])
    .unwrap();

    let input_amount = MicroMinotari(100_000);
    let input = WalletOutputBuilder::new(input_amount, commitment_mask.key_id.clone())
        .with_script(script)
        .with_features(OutputFeatures::default())
        .with_input_data(ExecutionStack::default())
        .with_script_key(script_key.key_id)
        .encrypt_data_for_recovery(key_manager, None, MemoField::default())
        .unwrap()
        .with_sender_offset_public_key(sender_offset.pub_key.clone())
        .sign_metadata_signature(key_manager, &sender_offset.key_id)
        .unwrap()
        .try_build(key_manager)
        .unwrap();

    // The wallet only broadcasts a withdraw of an output it holds unspent
    alice_ts_interface
        .output_manager_service_handle
        .add_output(input.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(input.output_hash(), true)])
        .unwrap();

    // The commitment mask key id genuinely attached to the UTXO must not be re-derivable from the wallet's view
    // key and the output's sender offset public key - that is exactly the fabrication the old buggy handler did.
    let fabricated_key_id = TariKeyId::DHCommitmentMask {
        private_key: key_manager.get_view_key().key_id.clone().into(),
        public_key: input.sender_offset_public_key().clone(),
    };
    assert_ne!(
        input.commitment_mask_key_id(),
        &fabricated_key_id,
        "test fixture must not coincide with the buggy re-derivation, or it would not exercise the bug"
    );

    // Package the input into a `PrepareWithdrawMultisigTransactionResult` via the same helper the wallet's
    // `PrepareWithdrawMultisigTransaction` handler uses, so the payload signature is genuine.
    let fee_per_gram = MicroMinotari(5);
    let mut tx_builder =
        TransactionBuilder::new(consensus_constants.clone(), key_manager.clone(), Network::LocalNet).unwrap();
    tx_builder.with_fee_per_gram(fee_per_gram);
    tx_builder.with_input(input).unwrap();

    let fee_calculator = Fee::new(*consensus_constants.transaction_weight_params());
    let recipient_script = push_pubkey_script(&Default::default());
    let measured_memo = addressed_output_memo(
        MemoField::default(),
        own_address.clone(),
        MicroMinotari::zero(),
        TxType::PaymentToOther,
    )
    .unwrap();
    let features_and_scripts_byte_size = recipient_output_features_and_scripts_size(
        consensus_constants.transaction_weight_params(),
        &OutputFeatures::default(),
        &recipient_script,
        &Covenant::default(),
        &measured_memo,
    )
    .unwrap();
    // The offline signer only signs a transaction that leaves change, so leave one microminotari of it, as the
    // wallet's `PrepareWithdrawMultisigTransaction` handler does, measuring the change output with the memo and the
    // recipient declared the way the signer declares them.
    let mut probe = tx_builder.clone();
    probe.with_memo(measured_memo.clone());
    let measured_recipient = PaymentRecipient {
        amount: MicroMinotari::zero(),
        output_features: OutputFeatures::default(),
        address: own_address.clone(),
        payment_id: measured_memo.clone(),
    };
    let change_fee = probe
        .get_change_output_fee(&[
            withdraw_pending_output(&consensus_constants, &measured_recipient, &measured_memo).unwrap(),
        ])
        .unwrap();
    let fee = fee_calculator.calculate(fee_per_gram, 1, 1, 1, features_and_scripts_byte_size) + change_fee;
    let output_payment_id =
        addressed_output_memo(MemoField::default(), own_address.clone(), fee, TxType::PaymentToOther).unwrap();
    let total_amount = input_amount - fee - MicroMinotari(1);

    let prepared = prepare_withdraw_multisig_transaction(
        key_manager,
        TxId::new_random(),
        tx_builder,
        total_amount,
        output_payment_id,
        OutputFeatures::default(),
        own_address.clone(),
        own_address,
        None,
    )
    .unwrap();

    // Dispatch the real request through the transaction service. With the bug in place this fails with
    // "Script-spend key mismatch: script[1]=... derived(k')=...".
    let result = alice_ts_interface
        .transaction_service_handle
        .sign_one_sided_withdraw_multisig_transaction(confirmed(PayloadSummary::from_withdraw_multisig(prepared)))
        .await;

    result.unwrap_or_else(|e| {
        panic!(
            "expected SignOneSidedWithdrawMultisigTransaction to succeed using the output's own \
             commitment_mask_key_id, got: {e:?}"
        )
    })
}

/// Preparing a payload for the offline signer that would leave no change output has to be refused online too, with
/// the error the signer would give, and before any input is encumbered - the signer would only refuse it after the
/// operator had approved it, with the inputs left locked as pending.
#[tokio::test]
async fn prepare_one_sided_transaction_for_signing_refuses_a_payload_without_change() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let input_value = MicroMinotari(1_000_000);
    let uo = make_input(
        &mut rand::rng(),
        input_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let fee_per_gram = MicroMinotari(1);

    // Walk the amount down from the whole input until the selection stops refusing it for want of funds. The first
    // amount it accepts leaves less than a change output costs, so it must be refused for want of change.
    let mut amount = input_value;
    let (remainder, change_fee) = loop {
        let result = alice_ts_interface
            .transaction_service_handle
            .prepare_one_sided_transaction_for_signing(
                bob_address.clone(),
                amount,
                UtxoSelectionCriteria::default(),
                OutputFeatures::default(),
                fee_per_gram,
                MemoField::new_empty(),
                None,
            )
            .await;
        match result {
            Err(TransactionServiceError::OutputManagerError(OutputManagerError::NotEnoughFunds)) => {
                amount -= MicroMinotari(1);
            },
            Err(TransactionServiceError::OutputManagerError(OutputManagerError::TransactionBuilderError(
                TransactionBuilderError::OfflineTransactionRequiresChange { remainder, change_fee },
            ))) => break (remainder, change_fee),
            other => panic!("expected the prepare to be refused for want of change, got {other:?}"),
        }
    };
    assert!(remainder <= change_fee);

    // Nothing was locked: the input is still available and nothing is pending.
    let balance = alice_ts_interface
        .output_manager_service_handle
        .get_balance()
        .await
        .unwrap();
    assert_eq!(balance.available_balance, input_value);
    assert_eq!(balance.pending_outgoing_balance, MicroMinotari::zero());

    // Leaving one microminotari more than the change output costs prepares, and the signer agrees: it signs with that
    // microminotari as change.
    let amount = amount + remainder - change_fee - MicroMinotari(1);
    let prepared = alice_ts_interface
        .transaction_service_handle
        .prepare_one_sided_transaction_for_signing(
            bob_address,
            amount,
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            fee_per_gram,
            MemoField::new_empty(),
            None,
        )
        .await
        .unwrap();
    let signed = alice_ts_interface
        .transaction_service_handle
        .sign_one_sided_transaction(confirmed(PayloadSummary::from_one_sided(prepared)))
        .await
        .unwrap();
    assert_eq!(
        signed.signed_transaction.change_output.map(|o| o.value()),
        Some(MicroMinotari(1))
    );
}

/// A payload for the offline signer seeks change even when `force_change_output` is off: when the selection lands on
/// an exact match and the wallet has a spare output, it adds that output rather than leaving the signer nothing to
/// put change on. Without the spare output the same payment is refused, as above.
#[tokio::test]
async fn prepare_one_sided_transaction_for_signing_adds_an_input_to_get_change() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let oms_config = OutputManagerServiceConfig {
        force_change_output: false,
        ..Default::default()
    };
    let mut alice_ts_interface =
        setup_transaction_service_no_comms_with_oms_config(factories, connection, None, oms_config).await;

    let input_value = MicroMinotari(1_000_000);
    let uo = make_input(
        &mut rand::rng(),
        input_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let fee_per_gram = MicroMinotari(1);

    // Find an amount the single input pays for exactly, with nothing left for change.
    let mut amount = input_value;
    loop {
        let result = alice_ts_interface
            .transaction_service_handle
            .prepare_one_sided_transaction_for_signing(
                bob_address.clone(),
                amount,
                UtxoSelectionCriteria::default(),
                OutputFeatures::default(),
                fee_per_gram,
                MemoField::new_empty(),
                None,
            )
            .await;
        match result {
            Err(TransactionServiceError::OutputManagerError(OutputManagerError::NotEnoughFunds)) => {
                amount -= MicroMinotari(1);
            },
            Err(TransactionServiceError::OutputManagerError(OutputManagerError::TransactionBuilderError(
                TransactionBuilderError::OfflineTransactionRequiresChange { .. },
            ))) => break,
            other => panic!("expected the prepare to be refused for want of change, got {other:?}"),
        }
    }

    // A spare output, too small to pay for the amount on its own, so the exact match is still the selection's first
    // choice.
    let spare_value = MicroMinotari(100_000);
    let spare = make_input(
        &mut rand::rng(),
        spare_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(spare.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(spare.output_hash(), true)])
        .unwrap();

    let prepared = alice_ts_interface
        .transaction_service_handle
        .prepare_one_sided_transaction_for_signing(
            bob_address,
            amount,
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            fee_per_gram,
            MemoField::new_empty(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(prepared.info.inputs.len(), 2, "the spare output should have been added");
    let signed = alice_ts_interface
        .transaction_service_handle
        .sign_one_sided_transaction(confirmed(PayloadSummary::from_one_sided(prepared)))
        .await
        .unwrap();
    assert!(signed.signed_transaction.change_output.is_some());
}

/// As [`prepare_one_sided_transaction_for_signing_refuses_a_payload_without_change`], for the multisig deposit: a
/// deposit that would leave no change is refused online, before any input is encumbered, and one that leaves a
/// microminotari more than the change output costs prepares and signs with that microminotari as change.
#[tokio::test]
async fn prepare_deposit_multisig_transaction_refuses_a_payload_without_change() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let input_value = MicroMinotari(1_000_000);
    let uo = make_input(
        &mut rand::rng(),
        input_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let charlie_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let party_number = 2;
    let public_keys = vec![
        charlie_key_manager.get_spend_key().pub_key,
        alice_ts_interface.key_manager_handle.get_spend_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
    ];

    // Walk the amount down from the whole input until the selection stops refusing it for want of funds. The first
    // amount it accepts leaves less than a change output costs, so it must be refused for want of change.
    let mut amount = input_value;
    let (remainder, change_fee) = loop {
        let result = alice_ts_interface
            .transaction_service_handle
            .prepare_deposit_multisig_transaction(amount, party_number, public_keys.clone(), bob_address.clone(), None)
            .await;
        match result {
            Err(TransactionServiceError::OutputManagerError(OutputManagerError::NotEnoughFunds)) => {
                amount -= MicroMinotari(1);
            },
            Err(TransactionServiceError::OutputManagerError(OutputManagerError::TransactionBuilderError(
                TransactionBuilderError::OfflineTransactionRequiresChange { remainder, change_fee },
            ))) => break (remainder, change_fee),
            other => panic!("expected the deposit to be refused for want of change, got {other:?}"),
        }
    };
    assert!(remainder <= change_fee);

    // Nothing was locked: the input is still available and nothing is pending.
    let balance = alice_ts_interface
        .output_manager_service_handle
        .get_balance()
        .await
        .unwrap();
    assert_eq!(balance.available_balance, input_value);
    assert_eq!(balance.pending_outgoing_balance, MicroMinotari::zero());

    // Leaving one microminotari more than the change output costs prepares, and the signer agrees: it signs with that
    // microminotari as change.
    let amount = amount + remainder - change_fee - MicroMinotari(1);
    let prepared = alice_ts_interface
        .transaction_service_handle
        .prepare_deposit_multisig_transaction(amount, party_number, public_keys, bob_address, None)
        .await
        .unwrap();
    let signed = alice_ts_interface
        .transaction_service_handle
        .sign_one_sided_deposit_multisig_transaction(confirmed(PayloadSummary::from_multisig(prepared).unwrap()))
        .await
        .unwrap();
    assert_eq!(
        signed.signed_transaction.change_output.map(|o| o.value()),
        Some(MicroMinotari(1))
    );
}

/// A payment id the recipient's memo can carry but the change memo cannot means no change output can be built. The
/// online prepare must refuse it before any input is locked, rather than leave the signer to fail after approval.
#[tokio::test]
async fn prepare_one_sided_transaction_for_signing_refuses_a_payment_id_the_change_memo_cannot_carry() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let input_value = MicroMinotari(1_000_000);
    let uo = make_input(
        &mut rand::rng(),
        input_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();

    let result = alice_ts_interface
        .transaction_service_handle
        .prepare_one_sided_transaction_for_signing(
            bob_address,
            MicroMinotari(100_000),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(1),
            MemoField::new_open_from_string(&"x".repeat(200), TxType::PaymentToOther).unwrap(),
            None,
        )
        .await;
    assert!(
        matches!(
            result,
            Err(TransactionServiceError::OutputManagerError(
                OutputManagerError::TransactionBuilderError(TransactionBuilderError::InvalidMemo(_))
            ))
        ),
        "expected the prepare to be refused for the change memo, got {result:?}"
    );

    let balance = alice_ts_interface
        .output_manager_service_handle
        .get_balance()
        .await
        .unwrap();
    assert_eq!(balance.available_balance, input_value);
    assert_eq!(balance.pending_outgoing_balance, MicroMinotari::zero());
}

/// The builder makes change once the surplus exceeds the change output's fee, but branch-and-bound only reports
/// change once the surplus also pays for another input. A payload for the offline signer whose surplus falls between
/// the two already has change, so no spare input may be added to it.
#[tokio::test]
async fn prepare_one_sided_transaction_for_signing_adds_no_input_when_the_builder_finds_change() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let input_value = MicroMinotari(1_000_000);
    let uo = make_input(
        &mut rand::rng(),
        input_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let fee_per_gram = MicroMinotari(1);

    // Find the amount the single input pays for exactly, as above.
    let mut amount = input_value;
    let (remainder, change_fee) = loop {
        let result = alice_ts_interface
            .transaction_service_handle
            .prepare_one_sided_transaction_for_signing(
                bob_address.clone(),
                amount,
                UtxoSelectionCriteria::default(),
                OutputFeatures::default(),
                fee_per_gram,
                MemoField::new_empty(),
                None,
            )
            .await;
        match result {
            Err(TransactionServiceError::OutputManagerError(OutputManagerError::NotEnoughFunds)) => {
                amount -= MicroMinotari(1);
            },
            Err(TransactionServiceError::OutputManagerError(OutputManagerError::TransactionBuilderError(
                TransactionBuilderError::OfflineTransactionRequiresChange { remainder, change_fee },
            ))) => break (remainder, change_fee),
            other => panic!("expected the prepare to be refused for want of change, got {other:?}"),
        }
    };

    // A spare output the selection could add, as in the forced-change test.
    let spare = make_input(
        &mut rand::rng(),
        MicroMinotari(100_000),
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(spare.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(spare.output_hash(), true)])
        .unwrap();

    // One microminotari more than the change output costs: the builder makes change, but the surplus is far too
    // small to pay for another input as well.
    let amount = amount + remainder - change_fee - MicroMinotari(1);
    let prepared = alice_ts_interface
        .transaction_service_handle
        .prepare_one_sided_transaction_for_signing(
            bob_address,
            amount,
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            fee_per_gram,
            MemoField::new_empty(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(prepared.info.inputs.len(), 1, "no spare input should have been added");
    let signed = alice_ts_interface
        .transaction_service_handle
        .sign_one_sided_transaction(confirmed(PayloadSummary::from_one_sided(prepared)))
        .await
        .unwrap();
    assert_eq!(
        signed.signed_transaction.change_output.map(|o| o.value()),
        Some(MicroMinotari(1))
    );
}

/// The offline signer refuses a transaction whose fee exceeds the amount it sends, so the online prepare has to
/// refuse it too, with the same error and before any input is locked, rather than leave it to fail after approval.
#[tokio::test]
async fn prepare_one_sided_transaction_for_signing_refuses_an_amount_below_the_fee() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let input_value = MicroMinotari(1_000_000);
    let uo = make_input(
        &mut rand::rng(),
        input_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();

    // No transaction pays a fee of a single microminotari, so this amount is below any fee.
    let result = alice_ts_interface
        .transaction_service_handle
        .prepare_one_sided_transaction_for_signing(
            bob_address,
            MicroMinotari(1),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(1),
            MemoField::new_empty(),
            None,
        )
        .await;
    assert!(
        matches!(
            result,
            Err(TransactionServiceError::OutputManagerError(
                OutputManagerError::TransactionBuilderError(TransactionBuilderError::FeeGreaterThanAmount { .. })
            ))
        ),
        "expected the prepare to be refused for a fee greater than the amount, got {result:?}"
    );

    let balance = alice_ts_interface
        .output_manager_service_handle
        .get_balance()
        .await
        .unwrap();
    assert_eq!(balance.available_balance, input_value);
    assert_eq!(balance.pending_outgoing_balance, MicroMinotari::zero());
}

/// As [`prepare_one_sided_transaction_for_signing_refuses_an_amount_below_the_fee`], for the multisig deposit.
#[tokio::test]
async fn prepare_deposit_multisig_transaction_refuses_an_amount_below_the_fee() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let input_value = MicroMinotari(1_000_000);
    let uo = make_input(
        &mut rand::rng(),
        input_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let public_keys = vec![
        alice_ts_interface.key_manager_handle.get_spend_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
    ];

    // No transaction pays a fee of a single microminotari, so this amount is below any fee.
    let result = alice_ts_interface
        .transaction_service_handle
        .prepare_deposit_multisig_transaction(MicroMinotari(1), 2, public_keys, bob_address, None)
        .await;
    assert!(
        matches!(
            result,
            Err(TransactionServiceError::OutputManagerError(
                OutputManagerError::TransactionBuilderError(TransactionBuilderError::FeeGreaterThanAmount { .. })
            ))
        ),
        "expected the deposit to be refused for a fee greater than the amount, got {result:?}"
    );

    let balance = alice_ts_interface
        .output_manager_service_handle
        .get_balance()
        .await
        .unwrap();
    assert_eq!(balance.available_balance, input_value);
    assert_eq!(balance.pending_outgoing_balance, MicroMinotari::zero());
}

/// A deposit no spend could ever meet the threshold of is refused before any input is locked.
#[tokio::test]
async fn prepare_deposit_multisig_transaction_refuses_an_unmeetable_threshold() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice_ts_interface = setup_transaction_service_no_comms(factories, connection, None).await;

    let input_value = MicroMinotari(1_000_000);
    let uo = make_input(
        &mut rand::rng(),
        input_value,
        &OutputFeatures::default(),
        alice_ts_interface.key_manager_handle.key_manager(),
    );
    alice_ts_interface
        .output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    alice_ts_interface
        .oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    for (m, n) in [(0u8, 2usize), (3, 2), (1, 0), (2, 14), (2, 33)] {
        let err = alice_ts_interface
            .transaction_service_handle
            .prepare_deposit_multisig_transaction(
                MicroMinotari(100_000),
                m,
                vec![bob_key_manager.get_spend_key().pub_key; n],
                bob_address.clone(),
                None,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid multisig threshold"), "{m} of {n}: {err}");
    }

    let balance = alice_ts_interface
        .output_manager_service_handle
        .get_balance()
        .await
        .unwrap();
    assert_eq!(balance.available_balance, input_value);
    assert_eq!(balance.pending_outgoing_balance, MicroMinotari::zero());
}

/// Adds a 1-of-1 multisig output over the wallet's own spend key to the wallet, as `Unspent`.
async fn add_unspent_multisig_output(
    ts: &mut TransactionServiceNoCommsInterface,
    amount: MicroMinotari,
) -> WalletOutput {
    let key_manager = ts.key_manager_handle.key_manager();
    let spend_key = key_manager.get_spend_key();
    let (commitment_mask, script_key) = key_manager.get_next_commitment_mask_and_script_key().unwrap();
    let sender_offset = key_manager.get_random_key(None, None).unwrap();
    let script_pubkey = key_manager
        .stealth_address_script_spending_key(&commitment_mask.key_id, &spend_key.pub_key)
        .unwrap();
    let script = TariScript::new(vec![
        Opcode::CheckMultiSigVerify(1, 1, vec![spend_key.pub_key.clone()], Box::new([0u8; 32])),
        Opcode::PushPubKey(Box::new(script_pubkey)),
    ])
    .unwrap();
    let output = WalletOutputBuilder::new(amount, commitment_mask.key_id)
        .with_script(script)
        .with_features(OutputFeatures::default())
        .with_input_data(ExecutionStack::default())
        .with_script_key(script_key.key_id)
        .encrypt_data_for_recovery(key_manager, None, MemoField::default())
        .unwrap()
        .with_sender_offset_public_key(sender_offset.pub_key.clone())
        .sign_metadata_signature(key_manager, &sender_offset.key_id)
        .unwrap()
        .try_build(key_manager)
        .unwrap();
    ts.output_manager_service_handle
        .add_output(output.clone(), None)
        .await
        .unwrap();
    ts.oms_db
        .mark_outputs_as_unspent(vec![(output.output_hash(), true)])
        .unwrap();
    output
}

async fn output_status(
    ts: &mut TransactionServiceNoCommsInterface,
    output: &WalletOutput,
) -> (OutputStatus, Option<TxId>) {
    let outputs = ts
        .output_manager_service_handle
        .get_outputs_by_commitments(vec![output.commitment().clone()])
        .await
        .unwrap();
    (outputs[0].status, outputs[0].spent_in_tx_id)
}

/// The multisig input of a prepared withdrawal is locked until the withdrawal is cancelled, across restarts, so it can
/// be neither prepared again nor counted as available.
#[tokio::test]
async fn prepare_withdraw_multisig_transaction_locks_the_multisig_input() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let amount = MicroMinotari(100_000);
    let output = add_unspent_multisig_output(&mut alice, amount).await;
    let key_manager = alice.key_manager_handle.key_manager();
    let own_address = TariAddress::new_dual_address_with_default_features(
        key_manager.get_view_key().pub_key,
        key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let balance = alice.output_manager_service_handle.get_balance().await.unwrap();
    assert_eq!(balance.available_balance, amount);

    let prepare = |mut handle: TransactionServiceHandle| {
        let (commitment, address) = (output.commitment().clone(), own_address.clone());
        async move {
            handle
                .prepare_withdraw_multisig_transaction(
                    commitment,
                    vec![CompressedCheckSigSchnorrSignature::default()],
                    address,
                    None,
                )
                .await
        }
    };
    let prepared = prepare(alice.transaction_service_handle.clone()).await.unwrap();
    assert_eq!(
        output_status(&mut alice, &output).await,
        (OutputStatus::EncumberedToBeSpent, Some(prepared.tx_id))
    );
    let balance = alice.output_manager_service_handle.get_balance().await.unwrap();
    assert_eq!(balance.available_balance, MicroMinotari::zero());
    assert!(prepare(alice.transaction_service_handle.clone()).await.is_err());

    // What a restart clears does not release it.
    alice
        .output_manager_service_handle
        .clear_short_term_encumberances()
        .await
        .unwrap();
    assert_eq!(
        output_status(&mut alice, &output).await,
        (OutputStatus::EncumberedToBeSpent, Some(prepared.tx_id))
    );

    alice
        .output_manager_service_handle
        .cancel_pending_transaction(prepared.tx_id)
        .await
        .unwrap();
    assert_eq!(output_status(&mut alice, &output).await.0, OutputStatus::Unspent);
}

/// A multisig input sent online is locked under the returned transaction, so it cannot be sent a second time.
#[tokio::test]
async fn send_multisig_utxo_locks_the_multisig_input() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let output = add_unspent_multisig_output(&mut alice, MicroMinotari(100_000)).await;
    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();

    let tx_id = alice
        .transaction_service_handle
        .send_multisig_utxo(output.commitment().clone(), bob_address.clone(), vec![
            CompressedCheckSigSchnorrSignature::default(),
        ])
        .await
        .unwrap();
    assert_eq!(
        output_status(&mut alice, &output).await,
        (OutputStatus::EncumberedToBeSpent, Some(tx_id))
    );

    let result = alice
        .transaction_service_handle
        .send_multisig_utxo(output.commitment().clone(), bob_address, vec![
            CompressedCheckSigSchnorrSignature::default(),
        ])
        .await;
    assert!(result.is_err());
    // The refused send recorded nothing to broadcast and left the input with the first transaction.
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert_eq!(completed.iter().map(|tx| tx.tx_id).collect::<Vec<_>>(), vec![tx_id]);
    assert_eq!(
        output_status(&mut alice, &output).await,
        (OutputStatus::EncumberedToBeSpent, Some(tx_id))
    );
}

/// Adds `count` `Unspent` inputs of 1 T to the wallet, then prepares and signs a one-sided payment of `amount` to a
/// random address. Returns the inputs, the prepared payload's tx_id and the signed payload.
async fn signed_one_sided_payload(
    ts: &mut TransactionServiceNoCommsInterface,
    count: usize,
    amount: MicroMinotari,
) -> (Vec<WalletOutput>, TxId, SignedOneSidedTransactionResult) {
    signed_one_sided_payload_of(ts, count, amount, false).await
}

/// As `signed_one_sided_payload`. With `version_6` the payload is one a version 6 wallet prepared, so the signer does
/// not sign its result and only the wallet's own checks stand between a changed file and its records.
async fn signed_one_sided_payload_of(
    ts: &mut TransactionServiceNoCommsInterface,
    count: usize,
    amount: MicroMinotari,
    version_6: bool,
) -> (Vec<WalletOutput>, TxId, SignedOneSidedTransactionResult) {
    let mut inputs = Vec::new();
    for _ in 0..count {
        let uo = make_input(
            &mut rand::rng(),
            MicroMinotari(1_000_000),
            &OutputFeatures::default(),
            ts.key_manager_handle.key_manager(),
        );
        ts.output_manager_service_handle
            .add_output(uo.clone(), None)
            .await
            .unwrap();
        ts.oms_db
            .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
            .unwrap();
        inputs.push(uo);
    }
    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let mut prepared = ts
        .transaction_service_handle
        .prepare_one_sided_transaction_for_signing(
            bob_address,
            amount,
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(1),
            MemoField::new_empty(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(prepared.info.inputs.len(), count);
    if version_6 {
        as_version_6(ts.key_manager_handle.key_manager(), &mut prepared);
    }
    let prepared_tx_id = prepared.tx_id;
    let signed = ts
        .transaction_service_handle
        .sign_one_sided_transaction(confirmed(PayloadSummary::from_one_sided(prepared)))
        .await
        .unwrap();
    assert_eq!(signed.payload_signature.is_none(), version_6);
    (inputs, prepared_tx_id, signed)
}

/// Prepares and signs a one-sided payment from a single input, then cancels the prepared payload the way gRPC
/// `CancelTransaction` does, so the input is `Unspent` again.
async fn signed_then_cancelled_one_sided_payload(
    ts: &mut TransactionServiceNoCommsInterface,
) -> (WalletOutput, SignedOneSidedTransactionResult) {
    let (mut inputs, prepared_tx_id, signed) = signed_one_sided_payload(ts, 1, MicroMinotari(100_000)).await;
    ts.transaction_service_handle
        .cancel_record_less_transaction(prepared_tx_id)
        .await
        .unwrap();
    let uo = inputs.remove(0);
    assert_eq!(output_status(ts, &uo).await, (OutputStatus::Unspent, None));
    (uo, signed)
}

/// Cancelling a tx_id that has no record and locks nothing is reported as not found.
#[tokio::test]
async fn cancelling_an_unknown_record_less_transaction_is_not_found() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let result = alice
        .transaction_service_handle
        .cancel_record_less_transaction(TxId::from(99u64))
        .await;
    assert!(
        matches!(
            result,
            Err(TransactionServiceError::OutputManagerError(
                OutputManagerError::OutputManagerStorageError(OutputManagerStorageError::ValueNotFound)
            ))
        ),
        "{result:?}"
    );
}

/// Submitting a signed payload whose prepared lock was cancelled locks its input again and moves it to the signed
/// transaction, so the spent input is not left counted as available. Submitting it again is refused and leaves that
/// lock alone.
#[tokio::test]
async fn submitting_a_cancelled_payload_locks_its_input_again() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, signed) = signed_then_cancelled_one_sided_payload(&mut alice).await;
    let new_tx_id = signed.signed_transaction.tx_id;

    alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(signed.clone().into())
        .await
        .unwrap();
    assert_eq!(
        output_status(&mut alice, &uo).await,
        (OutputStatus::EncumberedToBeSpent, Some(new_tx_id))
    );

    assert!(
        alice
            .transaction_service_handle
            .broadcast_signed_one_sided_transaction(signed.into())
            .await
            .is_err()
    );
    assert_eq!(
        output_status(&mut alice, &uo).await,
        (OutputStatus::EncumberedToBeSpent, Some(new_tx_id))
    );
}

/// A signed payload whose input has since been locked by another transaction is refused before anything is recorded.
#[tokio::test]
async fn submitting_a_payload_whose_input_is_locked_elsewhere_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, signed) = signed_then_cancelled_one_sided_payload(&mut alice).await;
    let other_tx_id = TxId::from(99u64);
    alice
        .output_manager_service_handle
        .encumber_outputs(other_tx_id, vec![uo.commitment().clone()])
        .await
        .unwrap();

    let result = alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(signed.into())
        .await;
    assert!(result.is_err());
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert!(completed.is_empty());
    assert_eq!(
        output_status(&mut alice, &uo).await,
        (OutputStatus::ShortTermEncumberedToBeSpent, Some(other_tx_id))
    );
}

/// A signed payload naming no recipients is refused before anything is locked or recorded.
#[tokio::test]
async fn submitting_a_payload_without_recipients_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, mut signed) = signed_then_cancelled_one_sided_payload(&mut alice).await;
    signed.request.info.recipients.clear();

    assert!(
        alice
            .transaction_service_handle
            .broadcast_signed_one_sided_transaction(signed.into())
            .await
            .is_err()
    );
    assert_eq!(output_status(&mut alice, &uo).await, (OutputStatus::Unspent, None));
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert!(completed.is_empty());
}

/// A signed payload whose prepared or signed tx_id names a transaction the wallet already recorded is refused before
/// anything is locked, and that transaction keeps its inputs.
#[tokio::test]
async fn submitting_a_payload_that_names_a_recorded_transaction_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (sent_inputs, _, sent) = signed_one_sided_payload(&mut alice, 1, MicroMinotari(100_000)).await;
    let recorded = sent.signed_transaction.tx_id;
    alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(sent.into())
        .await
        .unwrap();
    // A version 6 result is not signed, so its tx_id can be changed and only the wallet's records refuse it. The
    // request's tx_id is covered by the request's signature.
    let (mut inputs, prepared_tx_id, signed) =
        signed_one_sided_payload_of(&mut alice, 1, MicroMinotari(100_000), true).await;
    alice
        .transaction_service_handle
        .cancel_record_less_transaction(prepared_tx_id)
        .await
        .unwrap();
    let uo = inputs.remove(0);

    let mut naming_signed = signed.clone();
    naming_signed.signed_transaction.tx_id = recorded;
    let mut naming_prepared = signed;
    naming_prepared.request.tx_id = recorded;
    for (payload, reason) in [
        (naming_signed, "already been submitted or recorded"),
        (naming_prepared, "not one this wallet signed"),
    ] {
        let err = alice
            .transaction_service_handle
            .broadcast_signed_one_sided_transaction(payload.into())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(reason), "{err}");
        assert_eq!(output_status(&mut alice, &uo).await, (OutputStatus::Unspent, None));
        assert_eq!(
            output_status(&mut alice, &sent_inputs[0]).await,
            (OutputStatus::EncumberedToBeSpent, Some(recorded))
        );
    }
}

/// A signed payload whose sent outputs repeat, or are not outputs of its transaction, is refused before anything is
/// locked or recorded.
#[tokio::test]
async fn submitting_a_payload_with_unmatched_sent_outputs_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, signed) = signed_then_cancelled_one_sided_payload(&mut alice).await;

    let mut repeated = signed.clone();
    let recipient = repeated.request.info.recipients[0].clone();
    repeated.request.info.recipients.push(recipient);
    let sent_hash = repeated.signed_transaction.sent_hashes[0];
    repeated.signed_transaction.sent_hashes = vec![sent_hash, sent_hash];
    let mut foreign = signed;
    foreign.signed_transaction.sent_hashes[0] = FixedHash::zero();

    for payload in [repeated, foreign] {
        assert!(
            alice
                .transaction_service_handle
                .broadcast_signed_one_sided_transaction(payload.into())
                .await
                .is_err()
        );
        assert_eq!(output_status(&mut alice, &uo).await, (OutputStatus::Unspent, None));
    }
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert!(completed.is_empty());
}

/// A signed payload whose inputs are not the ones locked for it is refused: the payload's own inputs stay locked and
/// the other output it names stays `Unspent`.
#[tokio::test]
async fn submitting_a_payload_with_other_inputs_than_it_locked_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (inputs, prepared_tx_id, mut signed) = signed_one_sided_payload(&mut alice, 2, MicroMinotari(1_500_000)).await;
    let other = make_input(
        &mut rand::rng(),
        MicroMinotari(1_000_000),
        &OutputFeatures::default(),
        alice.key_manager_handle.key_manager(),
    );
    alice
        .output_manager_service_handle
        .add_output(other.clone(), None)
        .await
        .unwrap();
    alice
        .oms_db
        .mark_outputs_as_unspent(vec![(other.output_hash(), true)])
        .unwrap();
    let other_input = other
        .to_transaction_input(alice.key_manager_handle.key_manager())
        .unwrap();
    // One payload naming an `Unspent` output in B's place, one naming A twice.
    let mut repeated = signed.clone();
    let (body_inputs, _) = signed.signed_transaction.transaction.body.inputs_mut_with_outputs();
    *body_inputs
        .iter_mut()
        .find(|input| input.commitment().unwrap() == inputs[1].commitment())
        .unwrap() = other_input;
    let (body_inputs, _) = repeated.signed_transaction.transaction.body.inputs_mut_with_outputs();
    let first = body_inputs
        .iter()
        .find(|input| input.commitment().unwrap() == inputs[0].commitment())
        .unwrap()
        .clone();
    *body_inputs
        .iter_mut()
        .find(|input| input.commitment().unwrap() == inputs[1].commitment())
        .unwrap() = first;

    for payload in [signed, repeated] {
        assert!(
            alice
                .transaction_service_handle
                .broadcast_signed_one_sided_transaction(payload.into())
                .await
                .is_err()
        );
        assert_eq!(output_status(&mut alice, &other).await, (OutputStatus::Unspent, None));
        for input in &inputs {
            assert_eq!(
                output_status(&mut alice, input).await,
                (OutputStatus::EncumberedToBeSpent, Some(prepared_tx_id))
            );
        }
    }
}

/// `payload` with `edit` applied to its JSON form, the way a tampered file would carry it.
fn tampered(
    payload: &SignedOneSidedTransactionResult,
    edit: impl FnOnce(&mut serde_json::Value),
) -> SignedOneSidedTransactionResult {
    let mut json = serde_json::to_value(payload).unwrap();
    edit(&mut json);
    serde_json::from_value(json).unwrap()
}

/// A signed payload is refused, with nothing locked or recorded, if its change output does not open to its stated
/// value, is missing while its hash is listed, or its transaction spends nothing.
#[tokio::test]
async fn submitting_a_forged_payload_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, signed) = signed_then_cancelled_one_sided_payload(&mut alice).await;
    assert!(signed.signed_transaction.change_output.is_some());

    let forged_change_value = tampered(&signed, |json| {
        let value = json.pointer_mut("/signed_transaction/change_output/value").unwrap();
        *value = serde_json::json!(value.as_u64().unwrap() + 1_000_000);
    });
    let missing_change = tampered(&signed, |json| {
        *json.pointer_mut("/signed_transaction/change_output").unwrap() = serde_json::Value::Null;
    });
    let forged_change_hash = tampered(&signed, |json| {
        *json
            .pointer_mut("/signed_transaction/change_output/output_hash")
            .unwrap() = serde_json::to_value(FixedHash::zero()).unwrap();
    });
    let no_inputs = tampered(&signed, |json| {
        *json.pointer_mut("/signed_transaction/transaction/body/inputs").unwrap() = serde_json::json!([]);
    });

    for payload in [forged_change_value, forged_change_hash, missing_change, no_inputs] {
        assert!(
            alice
                .transaction_service_handle
                .broadcast_signed_one_sided_transaction(payload.into())
                .await
                .is_err()
        );
        assert_eq!(output_status(&mut alice, &uo).await, (OutputStatus::Unspent, None));
    }
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert!(completed.is_empty());
}

/// A result that comes back after its request has expired is accepted while the request's inputs are still locked for
/// it: expiry limits when the signer may sign, and refusing here would leave the inputs locked with nothing to
/// release them. Once the locks are released (the payload was cancelled), the expired result is refused, as the
/// inputs would have to be locked again. Nothing is locked or recorded then.
#[tokio::test]
async fn an_expired_result_is_accepted_while_its_inputs_are_locked() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    // A version 6 result is not signed, so the request in it can be given a past expiry and signed again
    let expire = |alice: &TransactionServiceNoCommsInterface, signed: &mut SignedOneSidedTransactionResult| {
        signed.request.expires_at = 1;
        sign_request_again(alice.key_manager_handle.key_manager(), &mut signed.request);
    };

    let (inputs, prepared_tx_id, mut signed) =
        signed_one_sided_payload_of(&mut alice, 1, MicroMinotari(100_000), true).await;
    expire(&alice, &mut signed);
    let new_tx_id = signed.signed_transaction.tx_id;
    assert_eq!(
        output_status(&mut alice, &inputs[0]).await,
        (OutputStatus::EncumberedToBeSpent, Some(prepared_tx_id))
    );
    alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(signed.into())
        .await
        .unwrap();
    assert_eq!(
        output_status(&mut alice, &inputs[0]).await,
        (OutputStatus::EncumberedToBeSpent, Some(new_tx_id))
    );
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert_eq!(completed.iter().map(|tx| tx.tx_id).collect::<Vec<_>>(), vec![new_tx_id]);

    let (inputs, prepared_tx_id, mut signed) =
        signed_one_sided_payload_of(&mut alice, 1, MicroMinotari(100_000), true).await;
    expire(&alice, &mut signed);
    alice
        .transaction_service_handle
        .cancel_record_less_transaction(prepared_tx_id)
        .await
        .unwrap();
    let err = alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(signed.into())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("belong to a payload that has expired"), "{err}");
    assert_eq!(
        output_status(&mut alice, &inputs[0]).await,
        (OutputStatus::Unspent, None)
    );
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert_eq!(completed.len(), 1);
}

/// A result changed on the way back fails `verify_signed_result`, which runs before anything else: the payload's
/// inputs stay locked for it, nothing is recorded, and the file as the signer wrote it is still accepted afterwards.
/// For an unsigned (version 6) result the wallet also refuses a change output whose `script_lock_height` or
/// `input_data`, which its hash does not cover, is not what the signer writes.
#[tokio::test]
async fn a_changed_result_neither_locks_nor_releases_its_inputs() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    for version_6 in [false, true] {
        let (inputs, prepared_tx_id, signed) =
            signed_one_sided_payload_of(&mut alice, 1, MicroMinotari(100_000), version_6).await;
        let unselectable = tampered(&signed, |json| {
            *json
                .pointer_mut("/signed_transaction/change_output/script_lock_height")
                .unwrap() = serde_json::json!(u64::MAX);
        });
        let other_input_data = tampered(&signed, |json| {
            let input_data = json
                .pointer_mut("/signed_transaction/change_output/input_data")
                .unwrap();
            *input_data = serde_json::to_value(ExecutionStack::new(vec![StackItem::Number(1)])).unwrap();
        });
        let reason = if version_6 {
            "script lock height or input data"
        } else {
            "signature is invalid"
        };
        for payload in [unselectable, other_input_data] {
            let err = alice
                .transaction_service_handle
                .broadcast_signed_one_sided_transaction(payload.into())
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains(reason), "{err}");
            assert_eq!(
                output_status(&mut alice, &inputs[0]).await,
                (OutputStatus::EncumberedToBeSpent, Some(prepared_tx_id))
            );
        }
        let completed = alice
            .transaction_service_handle
            .get_completed_transactions(None, None, None, 0)
            .await
            .unwrap();
        assert!(completed.iter().all(|tx| tx.tx_id != signed.signed_transaction.tx_id));

        let new_tx_id = signed.signed_transaction.tx_id;
        alice
            .transaction_service_handle
            .broadcast_signed_one_sided_transaction(signed.into())
            .await
            .unwrap();
        assert_eq!(
            output_status(&mut alice, &inputs[0]).await,
            (OutputStatus::EncumberedToBeSpent, Some(new_tx_id))
        );
    }
}

/// A payload whose inputs were locked again but cleared back to `Unspent` before the confirm (the startup clean-up of
/// short-term locks) can still be submitted.
#[tokio::test]
async fn submitting_a_payload_whose_relock_was_cleared_succeeds() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (uo, signed) = signed_then_cancelled_one_sided_payload(&mut alice).await;
    alice
        .output_manager_service_handle
        .encumber_outputs(signed.request.tx_id, vec![uo.commitment().clone()])
        .await
        .unwrap();
    alice
        .output_manager_service_handle
        .clear_short_term_encumberances()
        .await
        .unwrap();
    assert_eq!(output_status(&mut alice, &uo).await.0, OutputStatus::Unspent);
    let new_tx_id = signed.signed_transaction.tx_id;

    alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(signed.into())
        .await
        .unwrap();
    assert_eq!(
        output_status(&mut alice, &uo).await,
        (OutputStatus::EncumberedToBeSpent, Some(new_tx_id))
    );
}

/// A signed payload whose signed tx_id names another prepared payload's tx_id is refused, and both payloads keep
/// their locks.
#[tokio::test]
async fn submitting_a_payload_that_names_another_prepared_payload_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    // X's result is not signed (version 6), so only the wallet's records stand in the way of the changed tx_id
    let (x_inputs, x_tx_id, mut x_signed) =
        signed_one_sided_payload_of(&mut alice, 1, MicroMinotari(100_000), true).await;
    let (y_inputs, y_tx_id, _) = signed_one_sided_payload(&mut alice, 1, MicroMinotari(100_000)).await;
    x_signed.signed_transaction.tx_id = y_tx_id;

    let err = alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(x_signed.into())
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("which already has outputs"), "{err}");
    for (input, tx_id) in [(&x_inputs[0], x_tx_id), (&y_inputs[0], y_tx_id)] {
        assert_eq!(
            output_status(&mut alice, input).await,
            (OutputStatus::EncumberedToBeSpent, Some(tx_id))
        );
    }
}

/// A payload confirmed under its signed tx_id but never recorded (the wallet stopped before the record was written)
/// can be released with a record-less cancel and then submitted again.
#[tokio::test]
async fn a_confirmed_but_unrecorded_payload_can_be_released_and_submitted_again() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (inputs, prepared_tx_id, signed) = signed_one_sided_payload(&mut alice, 1, MicroMinotari(100_000)).await;
    let new_tx_id = signed.signed_transaction.tx_id;
    alice
        .output_manager_service_handle
        .confirm_pending_transaction(
            prepared_tx_id,
            Some(new_tx_id),
            signed
                .signed_transaction
                .change_output
                .clone()
                .map(|change| vec![change]),
        )
        .await
        .unwrap();
    alice
        .transaction_service_handle
        .cancel_record_less_transaction(new_tx_id)
        .await
        .unwrap();
    assert_eq!(
        output_status(&mut alice, &inputs[0]).await,
        (OutputStatus::Unspent, None)
    );

    alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(signed.into())
        .await
        .unwrap();
    assert_eq!(
        output_status(&mut alice, &inputs[0]).await,
        (OutputStatus::EncumberedToBeSpent, Some(new_tx_id))
    );
}

/// A record-less cancel of a transaction that has a record is refused and changes nothing.
#[tokio::test]
async fn a_record_less_cancel_of_a_recorded_transaction_is_refused() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (inputs, _, signed) = signed_one_sided_payload(&mut alice, 1, MicroMinotari(100_000)).await;
    let new_tx_id = signed.signed_transaction.tx_id;
    let change = signed.signed_transaction.change_output.clone().unwrap();
    alice
        .transaction_service_handle
        .broadcast_signed_one_sided_transaction(signed.into())
        .await
        .unwrap();
    let statuses = async |alice: &mut TransactionServiceNoCommsInterface| {
        alice
            .output_manager_service_handle
            .get_outputs_by_commitments(vec![inputs[0].commitment().clone(), change.commitment().clone()])
            .await
            .unwrap()
            .into_iter()
            .map(|o| (o.status, o.spent_in_tx_id, o.received_in_tx_id))
            .collect::<Vec<_>>()
    };
    let before = statuses(&mut alice).await;
    assert_eq!(before.len(), 2);

    let result = alice
        .transaction_service_handle
        .cancel_record_less_transaction(new_tx_id)
        .await;
    assert!(
        matches!(result, Err(TransactionServiceError::FailedToCancelTransaction(_))),
        "{result:?}"
    );
    assert_eq!(statuses(&mut alice).await, before);
}

/// A payload refused because one of its inputs has been spent elsewhere releases its other inputs, so they can be
/// prepared again, and records nothing.
#[tokio::test]
async fn a_refused_payload_releases_its_other_inputs() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let (inputs, prepared_tx_id, signed) = signed_one_sided_payload(&mut alice, 2, MicroMinotari(1_500_000)).await;
    alice
        .oms_db
        .mark_outputs_as_spent(vec![SpentOutputInfoForBatch {
            commitment: inputs[0].commitment().clone(),
            confirmed: true,
            mark_deleted_at_height: 1,
            mark_deleted_in_block: FixedHash::default(),
        }])
        .unwrap();
    assert_eq!(
        output_status(&mut alice, &inputs[1]).await,
        (OutputStatus::EncumberedToBeSpent, Some(prepared_tx_id))
    );

    assert!(
        alice
            .transaction_service_handle
            .broadcast_signed_one_sided_transaction(signed.into())
            .await
            .is_err()
    );
    assert_eq!(
        output_status(&mut alice, &inputs[1]).await,
        (OutputStatus::Unspent, None)
    );
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert!(completed.is_empty());
}

/// Input selection for a multisig deposit pays for the multisig script the output really carries. One input covers
/// the amount and the fee of an output with a plain script, but not the fee of the real multisig output, so the
/// selection must take a second input; and the memo kept in the wallet records the fee charged. Change is not forced,
/// so the second input is only taken if the selection itself finds the first one short.
#[tokio::test]
async fn create_multisig_utxo_sizes_the_fee_for_the_multisig_script() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let oms_config = OutputManagerServiceConfig {
        force_change_output: false,
        ..Default::default()
    };
    let mut alice = setup_transaction_service_no_comms_with_oms_config(factories, connection, None, oms_config).await;
    let input_value = MicroMinotari(1_000_000);
    let mut inputs = Vec::new();
    for _ in 0..2 {
        let uo = make_input(
            &mut rand::rng(),
            input_value,
            &OutputFeatures::default(),
            alice.key_manager_handle.key_manager(),
        );
        alice
            .output_manager_service_handle
            .add_output(uo.clone(), None)
            .await
            .unwrap();
        alice
            .oms_db
            .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
            .unwrap();
        inputs.push(uo);
    }

    let bob_key_manager = create_new_random_key_manager().await.unwrap();
    let bob_address = TariAddress::new_dual_address_with_default_features(
        bob_key_manager.get_view_key().pub_key,
        bob_key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    let public_keys = vec![bob_key_manager.get_spend_key().pub_key; 3];
    let party_number = 2;

    // The fee of spending one input into the multisig output, with no change.
    let consensus_constants = ConsensusManager::builder(Network::LocalNet)
        .build()
        .consensus_constants(0)
        .clone();
    let memo = MemoField::new_address_and_data(
        bob_address.clone(),
        MicroMinotari::zero(),
        true,
        TxType::PaymentToOther,
        vec![0; 16],
    )
    .unwrap();
    let mut probe = TransactionBuilder::new(
        consensus_constants.clone(),
        alice.key_manager_handle.key_manager().clone(),
        Network::LocalNet,
    )
    .unwrap();
    probe.with_fee_per_gram(MicroMinotari(1));
    probe.with_input(inputs[0].clone()).unwrap();
    let one_input_fee = probe
        .get_fee_estimate_with(&[multisig_pending_output(
            &consensus_constants,
            &bob_address,
            MicroMinotari::zero(),
            &OutputFeatures::default(),
            &memo,
            party_number,
            public_keys.len(),
        )
        .unwrap()])
        .unwrap();

    let tx_id = alice
        .transaction_service_handle
        .create_multisig_utxo(
            input_value - one_input_fee + MicroMinotari(1),
            party_number,
            public_keys,
            bob_address,
        )
        .await
        .unwrap();

    let completed = alice
        .transaction_service_handle
        .get_completed_transaction(tx_id)
        .await
        .unwrap();
    assert_eq!(completed.transaction.body.inputs().len(), 2);
    assert_eq!(
        completed.payment_id.get_fee(),
        Some(completed.transaction.body.get_total_fee().unwrap())
    );
}

/// A pending outbound transaction stored by an older version may no longer decode. It can still be cancelled, which
/// releases its inputs.
#[tokio::test]
async fn an_undecodable_pending_outbound_transaction_can_be_cancelled() {
    use diesel::{
        RunQueryDsl,
        sql_types::{BigInt, Binary},
    };
    use minotari_wallet::{
        legacy_transaction_protocol::SenderTransactionProtocol,
        transaction_service::storage::{database::TransactionDatabase, models::OutboundTransaction},
    };
    use tari_common_sqlite::sqlite_connection_pool::PooledDbConnection;
    use tari_common_types::encryption::encrypt_bytes_integral_nonce;
    use tari_utilities::Hidden;

    let factories = CryptoFactories::default();
    let db_connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, db_connection.clone(), None).await;

    // Encumber an input under the transaction
    let value = MicroMinotari::from(25000);
    let input = make_input(
        &mut rand::rng(),
        value,
        &OutputFeatures::default(),
        alice.key_manager_handle.key_manager(),
    );
    alice
        .output_manager_service_handle
        .add_output(input.clone(), None)
        .await
        .unwrap();
    alice
        .oms_db
        .mark_outputs_as_unspent(vec![(input.output_hash(), true)])
        .unwrap();
    let tx_id = TxId::from(77u64);
    alice
        .output_manager_service_handle
        .prepare_transaction_to_send(
            tx_id,
            MicroMinotari::from(10000),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari::from(5),
            TariScript::default(),
            Covenant::default(),
            MemoField::new_empty(),
        )
        .await
        .unwrap();
    alice
        .output_manager_service_handle
        .confirm_pending_transaction(tx_id, None, None)
        .await
        .unwrap();
    assert_eq!(
        alice
            .output_manager_service_handle
            .get_balance()
            .await
            .unwrap()
            .available_balance,
        MicroMinotari::zero()
    );

    // Store the pending outbound transaction, then replace its sender protocol with bytes that do not decode
    let destination = TariAddress::new_dual_address_with_default_features(
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng())),
        Network::LocalNet,
    )
    .unwrap();
    let ts_db = TransactionDatabase::new(alice.ts_db.clone());
    ts_db
        .add_pending_outbound_transaction(
            tx_id,
            OutboundTransaction::new(
                tx_id,
                destination,
                MicroMinotari::from(10000),
                MicroMinotari::from(100),
                SenderTransactionProtocol::new_placeholder(),
                LegacyTransactionStatus::Pending,
                MemoField::new_empty(),
                Utc::now(),
                false,
            ),
        )
        .unwrap();
    let cipher = WalletSqliteDatabase::new(db_connection.clone(), SafePassword::from("My lovely secret passphrase"))
        .unwrap()
        .cipher();
    // The outbound transaction encryption domain
    let domain = [
        b"OUTBOUND_TRANSACTION".as_slice(),
        tx_id.as_u64().to_le_bytes().as_slice(),
        b"sender_protocol",
    ]
    .concat();
    let garbage = encrypt_bytes_integral_nonce(&cipher, domain, Hidden::hide(vec![0xff; 16])).unwrap();
    let mut conn = db_connection.get_pooled_connection().unwrap();
    diesel::sql_query("UPDATE outbound_transactions SET sender_protocol = ? WHERE tx_id = ?")
        .bind::<Binary, _>(garbage)
        .bind::<BigInt, _>(tx_id.as_i64_wrapped())
        .execute(&mut conn)
        .unwrap();
    drop(conn);
    assert!(ts_db.get_any_transaction(tx_id).is_err());

    // Cancelling it marks the row cancelled and releases the input
    alice
        .transaction_service_handle
        .cancel_pending_transaction(tx_id)
        .await
        .unwrap();
    assert!(!ts_db.pending_outbound_transaction_exists(tx_id).unwrap());
    // The row is kept, and the cancelled list still loads without it
    let cancelled = alice
        .transaction_service_handle
        .get_cancelled_pending_outbound_transactions()
        .await
        .unwrap();
    assert!(cancelled.iter().all(|tx| tx.tx_id != tx_id));
    assert_eq!(
        alice
            .output_manager_service_handle
            .get_balance()
            .await
            .unwrap()
            .available_balance,
        value
    );
}

/// The base node sends a block with more outputs than its chunk size as several entries with the same height and
/// hash. An owned output that is only in a later chunk must still be found and imported.
#[tokio::test]
async fn utxo_scanner_imports_an_owned_output_found_only_in_a_later_chunk_of_a_block() {
    let factories = CryptoFactories::default();
    let ts_interface =
        setup_transaction_service_no_comms(factories, make_wallet_database_memory_connection(), None).await;
    let key_manager = &ts_interface.key_manager_handle;

    let value = MicroMinotari::from(1000);
    let commitment_mask_key = key_manager.get_random_key(None, None).unwrap();
    let script_key_id = TariKeyId::Derived {
        key: (&commitment_mask_key.key_id).into(),
    };
    let public_script_key = key_manager.get_public_key_at_key_id(&script_key_id).unwrap();
    let encrypted_data = key_manager
        .encrypt_data_for_recovery(
            &commitment_mask_key.key_id,
            None,
            value.as_u64(),
            MemoField::new_empty(),
        )
        .unwrap();
    let owned = WalletOutput::new_current_version(
        value,
        commitment_mask_key.key_id,
        OutputFeatures::default(),
        push_pubkey_script(&public_script_key),
        inputs!(public_script_key),
        script_key_id,
        CompressedPublicKey::default(),
        ComAndPubSignature::default(),
        0,
        Covenant::new(),
        encrypted_data,
        MicroMinotari::zero(),
        MemoField::new_empty(),
        key_manager,
    )
    .unwrap()
    .to_transaction_output()
    .unwrap();
    let other_key_manager = create_new_random_key_manager().await.unwrap();
    let not_owned = make_input(
        &mut rand::rng(),
        MicroMinotari::from(2000),
        &OutputFeatures::default(),
        other_key_manager.key_manager(),
    )
    .to_transaction_output()
    .unwrap();

    let header_at = |height| {
        let mut header = NodeBlockHeader::new(0);
        header.height = height;
        header
    };
    let genesis = header_at(0);
    let block_1 = header_at(1);
    let base_node = ts_interface.base_node_mock.clone();
    base_node
        .set_blocks(HashMap::from([(0, genesis.clone()), (1, block_1.clone())]))
        .await
        .unwrap();
    // Block 1 is served as two chunks: the first holds only the output that is not ours
    base_node
        .set_utxos_by_block(vec![UtxosByBlock {
            height: 1,
            header_hash: block_1.hash().to_vec(),
            utxos: vec![not_owned, owned],
        }])
        .await
        .unwrap();
    base_node.set_utxo_chunk_size(1).await;
    base_node
        .set_tip_info(TipInfoResponse {
            metadata: Some(ChainMetadata::new(1, block_1.hash(), 0, 0, 1.into(), EpochTime::now().as_u64()).unwrap()),
            is_synced: true,
        })
        .await
        .unwrap();
    base_node.set_mined_utxos(vec![], 1).await;
    ts_interface
        .wallet_db
        .save_scanned_block(ScannedBlock {
            header_hash: genesis.hash(),
            height: 0,
            timestamp: Utc::now().naive_utc(),
        })
        .unwrap();

    let shutdown = Shutdown::new();
    let (event_sender, mut events) = broadcast::channel(100);
    let scanner = UtxoScannerServiceBuilder::<MockHttpClientFactory>::default()
        .with_retry_limit(1)
        .with_mode(UtxoScannerMode::Recovery)
        .with_client_factory(MockHttpClientFactory::from_mock(base_node))
        .build_with_resources(
            ts_interface.wallet_db.clone(),
            ts_interface.output_manager_service_handle.clone(),
            ts_interface.transaction_service_handle.clone(),
            TariAddress::default(),
            shutdown.to_signal(),
            event_sender,
            0,
            key_manager.clone(),
        )
        .await
        .unwrap();
    scanner.run().await.unwrap();

    let recovered = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap() {
                UtxoScannerEvent::Completed {
                    num_recovered,
                    value_recovered,
                    ..
                } => break (num_recovered, value_recovered),
                UtxoScannerEvent::ScanningRoundFailed { error, .. } => panic!("scanning round failed: {error}"),
                _ => {},
            }
        }
    })
    .await
    .expect("the scan must complete");
    assert_eq!(recovered, (1, value));
}

async fn add_unspent_input(ts: &mut TransactionServiceNoCommsInterface, value: MicroMinotari) -> WalletOutput {
    let uo = make_input(
        &mut rand::rng(),
        value,
        &OutputFeatures::default(),
        ts.key_manager_handle.key_manager(),
    );
    ts.output_manager_service_handle
        .add_output(uo.clone(), None)
        .await
        .unwrap();
    ts.oms_db
        .mark_outputs_as_unspent(vec![(uo.output_hash(), true)])
        .unwrap();
    uo
}

async fn random_address() -> (TariAddress, CompressedPublicKey) {
    let key_manager = create_new_random_key_manager().await.unwrap();
    let address = TariAddress::new_dual_address_with_default_features(
        key_manager.get_view_key().pub_key,
        key_manager.get_spend_key().pub_key,
        Network::LocalNet,
    )
    .unwrap();
    (address, key_manager.get_spend_key().pub_key)
}

/// Makes every insert of a completed transaction fail, or with `after_first`, every insert after the first.
fn fail_completed_transaction_inserts(db_connection: &WalletDbConnection, after_first: bool) {
    use diesel::RunQueryDsl;
    use tari_common_sqlite::sqlite_connection_pool::PooledDbConnection;

    let condition = if after_first {
        "WHEN (SELECT COUNT(*) FROM completed_transactions) > 0"
    } else {
        ""
    };
    let mut conn = db_connection.get_pooled_connection().unwrap();
    diesel::sql_query(format!(
        "CREATE TRIGGER fail_insert BEFORE INSERT ON completed_transactions {condition} BEGIN SELECT RAISE(ABORT, \
         'forced'); END"
    ))
    .execute(&mut conn)
    .unwrap();
}

/// Sends that fail after their inputs were locked, here because the fee exceeds the amount sent, release them without
/// a restart, and leave another pending transaction's short-term lock alone.
#[tokio::test]
async fn a_send_failing_before_its_confirm_releases_only_its_own_inputs() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let other = add_unspent_input(&mut alice, MicroMinotari(1_000_000)).await;
    let other_tx_id = TxId::from(77u64);
    alice
        .output_manager_service_handle
        .prepare_transaction_to_send(
            other_tx_id,
            MicroMinotari(10_000),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(5),
            TariScript::default(),
            Covenant::default(),
            MemoField::new_empty(),
        )
        .await
        .unwrap();
    let other_locked = (OutputStatus::ShortTermEncumberedToBeSpent, Some(other_tx_id));
    assert_eq!(output_status(&mut alice, &other).await, other_locked);
    let input = add_unspent_input(&mut alice, MicroMinotari(1_000_000)).await;
    let (bob_address, bob_spend_key) = random_address().await;
    let mut handle = alice.transaction_service_handle.clone();

    let results = [
        handle
            .create_multisig_utxo(MicroMinotari(1), 1, vec![bob_spend_key], bob_address.clone())
            .await
            .map(|_| ()),
        handle
            .burn_tari(
                MicroMinotari(1),
                UtxoSelectionCriteria::default(),
                MicroMinotari(5),
                MemoField::new_empty(),
                None,
                None,
            )
            .await
            .map(|_| ()),
        handle
            .send_one_sided_transaction(
                bob_address,
                MicroMinotari(1),
                UtxoSelectionCriteria::default(),
                OutputFeatures::default(),
                MicroMinotari(5),
                MemoField::new_empty(),
            )
            .await
            .map(|_| ()),
    ];
    for result in results {
        assert!(
            matches!(
                result,
                Err(TransactionServiceError::TransactionBuilderError(
                    TransactionBuilderError::FeeGreaterThanAmount { .. }
                ))
            ),
            "{result:?}"
        );
    }
    assert_eq!(output_status(&mut alice, &input).await, (OutputStatus::Unspent, None));
    assert_eq!(output_status(&mut alice, &other).await, other_locked);
}

/// A send that fails after its confirm but before its record is written releases its inputs and cancels its change.
#[tokio::test]
async fn a_send_failing_before_its_record_is_written_releases_its_inputs() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection.clone(), None).await;
    let input = add_unspent_input(&mut alice, MicroMinotari(1_000_000)).await;
    let (bob_address, _) = random_address().await;
    fail_completed_transaction_inserts(&connection, false);

    let result = alice
        .transaction_service_handle
        .send_one_sided_multi_recipient_transaction(
            vec![(bob_address, MicroMinotari(100_000), MemoField::new_empty())],
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(5),
        )
        .await;
    assert!(
        matches!(result, Err(TransactionServiceError::TransactionStorageError(_))),
        "{result:?}"
    );
    assert_eq!(output_status(&mut alice, &input).await.0, OutputStatus::Unspent);
    let change = alice
        .output_manager_service_handle
        .get_outputs_by_query(OutputBackendQuery {
            status: vec![OutputStatus::CancelledInbound],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(change.len(), 1);
}

/// A send that fails once its record is written leaves its outputs to the transaction's own cancellation.
#[tokio::test]
async fn a_send_failing_after_its_record_is_written_keeps_its_inputs_locked() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection.clone(), None).await;
    let input = add_unspent_input(&mut alice, MicroMinotari(1_000_000)).await;
    let (bob_address, _) = random_address().await;
    let (carol_address, _) = random_address().await;
    fail_completed_transaction_inserts(&connection, true);

    let result = alice
        .transaction_service_handle
        .send_one_sided_multi_recipient_transaction(
            vec![
                (bob_address, MicroMinotari(100_000), MemoField::new_empty()),
                (carol_address, MicroMinotari(100_000), MemoField::new_empty()),
            ],
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(5),
        )
        .await;
    assert!(
        matches!(result, Err(TransactionServiceError::TransactionStorageError(_))),
        "{result:?}"
    );
    let completed = alice
        .transaction_service_handle
        .get_completed_transactions(None, None, None, 0)
        .await
        .unwrap();
    assert_eq!(completed.len(), 1);
    assert_eq!(
        output_status(&mut alice, &input).await,
        (OutputStatus::EncumberedToBeSpent, Some(completed[0].tx_id))
    );
    assert_eq!(change_statuses(&mut alice, completed[0].tx_id).await, vec![
        OutputStatus::EncumberedToBeReceived
    ]);
}

/// An offline payload that fails after its inputs were locked, here because its lifetime is over the maximum, releases
/// them.
#[tokio::test]
async fn a_payload_failing_after_its_lock_releases_its_inputs() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection, None).await;
    let input = add_unspent_input(&mut alice, MicroMinotari(1_000_000)).await;
    let (bob_address, _) = random_address().await;

    let result = alice
        .transaction_service_handle
        .prepare_one_sided_transaction_for_signing(
            bob_address,
            MicroMinotari(100_000),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(5),
            MemoField::new_empty(),
            Some(Duration::from_secs(8 * 24 * 60 * 60)),
        )
        .await;
    assert!(
        matches!(
            result,
            Err(TransactionServiceError::TransactionBuilderError(
                TransactionBuilderError::Other(_)
            ))
        ),
        "{result:?}"
    );
    assert_eq!(output_status(&mut alice, &input).await, (OutputStatus::Unspent, None));
}

/// A replacement that fails after its confirm keeps the inputs it took over locked, as the original may still be mined.
#[tokio::test]
async fn a_replacement_failing_after_its_confirm_keeps_the_inputs_locked() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection.clone(), None).await;
    let (uo, tx_id) = replaceable_one_sided_transaction(&mut alice).await;
    fail_completed_transaction_inserts(&connection, false);

    let result = alice
        .transaction_service_handle
        .replace_by_fee(tx_id, MicroMinotari(1_000))
        .await;
    assert!(
        matches!(result, Err(TransactionServiceError::TransactionStorageError(_))),
        "{result:?}"
    );
    assert_eq!(
        output_status(&mut alice, &uo).await.0,
        OutputStatus::EncumberedToBeSpent
    );
}

/// A pay-for-fee child that fails after its confirm does not release the parent's unmined change as `Unspent`.
#[tokio::test]
async fn a_pay_for_fee_child_failing_after_its_confirm_does_not_release_the_parents_change() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection.clone(), None).await;
    add_unspent_input(&mut alice, MicroMinotari(1_000_000)).await;
    let (bob_address, _) = random_address().await;
    let parent_tx_id = alice
        .transaction_service_handle
        .send_one_sided_transaction(
            bob_address.clone(),
            MicroMinotari(100_000),
            UtxoSelectionCriteria::default(),
            OutputFeatures::default(),
            MicroMinotari(5),
            MemoField::new_empty(),
        )
        .await
        .unwrap();
    fail_completed_transaction_inserts(&connection, true);

    let result = alice
        .transaction_service_handle
        .user_pay_for_fee(parent_tx_id, bob_address, MicroMinotari(1_000))
        .await;
    assert!(
        matches!(result, Err(TransactionServiceError::TransactionStorageError(_))),
        "{result:?}"
    );
    let change = alice
        .output_manager_service_handle
        .fetch_outputs_by_tx_id(parent_tx_id)
        .await
        .unwrap()
        .into_iter()
        .filter(|o| o.received_in_tx_id == Some(parent_tx_id))
        .collect::<Vec<_>>();
    assert_eq!(change.len(), 1);
    // Stuck under the unrecorded child until an output manager release can restore it (see the sweep shortcut)
    assert_eq!(change[0].status, OutputStatus::EncumberedToBeSpent);
    assert!(change[0].spent_in_tx_id.is_some_and(|id| id != parent_tx_id));
}

/// A burn that fails after adding its burned output keeps its inputs locked, as releasing them would leave that output
/// counted in the balance.
#[tokio::test]
async fn a_burn_failing_after_adding_its_output_keeps_its_inputs_locked() {
    let factories = CryptoFactories::default();
    let connection = make_wallet_database_memory_connection();
    let mut alice = setup_transaction_service_no_comms(factories, connection.clone(), None).await;
    let input = add_unspent_input(&mut alice, MicroMinotari(1_000_000)).await;
    fail_completed_transaction_inserts(&connection, false);

    let result = alice
        .transaction_service_handle
        .burn_tari(
            MicroMinotari(100_000),
            UtxoSelectionCriteria::default(),
            MicroMinotari(5),
            MemoField::new_empty(),
            None,
            None,
        )
        .await;
    assert!(
        matches!(result, Err(TransactionServiceError::TransactionStorageError(_))),
        "{result:?}"
    );
    assert_eq!(
        output_status(&mut alice, &input).await.0,
        OutputStatus::EncumberedToBeSpent
    );
}
