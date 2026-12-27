// Copyright 2021. The Tari Project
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

use std::fmt::Debug;

use tari_common_types::tari_address::TariAddress;
use tari_shutdown::ShutdownSignal;
use tari_transaction_key_manager::legacy_key_manager::LegacyTransactionKeyManagerInterface;
use tokio::sync::broadcast;

use crate::{
    WalletKeyManager,
    WalletSqlite,
    client::http_client_factory::HttpClientFactory,
    output_manager_service::handle::OutputManagerHandle,
    storage::{
        database::{WalletBackend, WalletDatabase},
        sqlite_db::wallet::WalletSqliteDatabase,
    },
    transaction_service::handle::TransactionServiceHandle,
    utxo_scanner_service::{
        handle::UtxoScannerEvent,
        service::{UtxoScannerResources, UtxoScannerService},
    },
};

#[derive(Default, Clone, PartialEq)]
pub enum UtxoScannerMode {
    #[default]
    Recovery,
    Scanning,
}

impl Debug for UtxoScannerMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UtxoScannerMode::Recovery => write!(f, "UtxoRecoveryMode"),
            UtxoScannerMode::Scanning => write!(f, "UtxoScanningMode"),
        }
    }
}

const DEFAULT_SCANNING_INTERVAL_SECS: u64 = 60;

#[derive(Debug, Clone)]
pub struct UtxoScannerServiceBuilder<TWalletClientFactory> {
    retry_limit: usize,
    mode: Option<UtxoScannerMode>,
    client_factory: Option<TWalletClientFactory>,
    scanning_interval: Option<u64>,
}

impl<T> Default for UtxoScannerServiceBuilder<T> {
    fn default() -> Self {
        Self {
            retry_limit: 0,
            mode: None,
            client_factory: None,
            scanning_interval: None,
        }
    }
}

impl<T: HttpClientFactory + Clone + Send + Sync + 'static> UtxoScannerServiceBuilder<T> {
    /// Set the maximum number of times we retry recovery. A failed recovery is counted as _all_ peers have failed.
    /// i.e. worst-case number of recovery attempts = number of sync peers * retry limit
    pub fn with_retry_limit(&mut self, limit: usize) -> &mut Self {
        self.retry_limit = limit;
        self
    }

    pub fn with_mode(&mut self, mode: UtxoScannerMode) -> &mut Self {
        self.mode = Some(mode);
        self
    }

    pub fn with_client_factory(&mut self, factory: T) -> &mut Self {
        self.client_factory = Some(factory);
        self
    }

    pub fn with_scanning_interval(&mut self, interval: u64) -> &mut Self {
        self.scanning_interval = Some(interval);
        self
    }

    pub async fn build_with_wallet(
        &mut self,
        wallet: &WalletSqlite,
        shutdown_signal: ShutdownSignal,
    ) -> Result<UtxoScannerService<WalletSqliteDatabase, WalletKeyManager, T>, anyhow::Error> {
        let one_sided_tari_address = wallet.get_wallet_one_sided_address()?;
        let client_factory = match &self.client_factory {
            Some(t) => t.clone(),
            None => {
                return Err(anyhow::anyhow!(
                    "Node URL must be set before building the UTXO scanner service."
                ));
            },
        };
        let resources = UtxoScannerResources {
            db: wallet.db.clone(),
            output_manager_service: wallet.output_manager_service.clone(),
            transaction_service: wallet.transaction_service.clone(),
            one_sided_tari_address,
            birthday_offset: wallet.config.birthday_offset,
            client_factory: client_factory.clone(),
        };

        let (event_sender, _) = broadcast::channel(2000);

        Ok(UtxoScannerService::new(
            self.retry_limit,
            self.mode.clone().unwrap_or_default(),
            resources,
            shutdown_signal,
            self.scanning_interval.unwrap_or(wallet.config.scanning_interval),
            event_sender,
            wallet.key_manager_service.clone(),
        ))
    }

    pub async fn build_with_resources<
        TBackend: WalletBackend + 'static,
        TKeyManager: LegacyTransactionKeyManagerInterface + 'static,
    >(
        &mut self,
        db: WalletDatabase<TBackend>,
        output_manager_service: OutputManagerHandle<TKeyManager>,
        transaction_service: TransactionServiceHandle,
        one_sided_tari_address: TariAddress,
        shutdown_signal: ShutdownSignal,
        event_sender: broadcast::Sender<UtxoScannerEvent>,
        birthday_offset: u16,
        key_manager: TKeyManager,
    ) -> Result<UtxoScannerService<TBackend, TKeyManager, T>, anyhow::Error> {
        let client_factory = match &self.client_factory {
            Some(factory) => factory.clone(),
            None => {
                return Err(anyhow::anyhow!(
                    "No client factory was set before building the UTXO scanner service."
                ));
            },
        };

        let resources = UtxoScannerResources {
            db,
            output_manager_service,
            transaction_service,
            one_sided_tari_address,
            birthday_offset,
            client_factory,
        };

        Ok(UtxoScannerService::new(
            self.retry_limit,
            self.mode.clone().unwrap_or_default(),
            resources,
            shutdown_signal,
            self.scanning_interval.unwrap_or(DEFAULT_SCANNING_INTERVAL_SECS),
            event_sender,
            key_manager,
        ))
    }
}

#[cfg(test)]
mod test {
    use std::sync::Arc;

    use tari_common::configuration::Network;
    use tari_common_types::seeds::cipher_seed::CipherSeed;
    use tari_comms::{peer_manager::PeerFeatures, test_utils::node_identity::build_node_identity};
    use tari_p2p::auto_update::AutoUpdateConfig;
    use tari_shutdown::Shutdown;
    use tari_transaction_components::{consensus::ConsensusManager, crypto_factories::CryptoFactories};
    use tari_transaction_key_manager::storage::sqlite_db::TransactionKeyManagerSqliteDatabase;
    use tari_utilities::SafePassword;
    use url::Url;

    use super::UtxoScannerServiceBuilder;
    use crate::{
        WalletSqlite,
        client::http_client_factory::{DefaultHttpClientFactory, HttpClientFactory},
        config::WalletConfig,
        output_manager_service::storage::{database::OutputManagerDatabase, sqlite_db::OutputManagerSqliteDatabase},
        storage::{database::WalletDatabase, sqlite_db::wallet::WalletSqliteDatabase},
        test_utils::make_wallet_database_memory_connection,
        transaction_service::storage::sqlite_db::TransactionServiceSqliteDatabase,
    };

    #[tokio::test]
    async fn build_with_wallet_honors_explicit_scanning_interval_and_falls_back_to_wallet_config() {
        let conn = make_wallet_database_memory_connection();
        let passphrase = SafePassword::from("builder-test-passphrase");
        let wallet_backend = WalletSqliteDatabase::new(conn.clone(), passphrase).unwrap();
        let cipher = wallet_backend.cipher();
        let wallet_db = WalletDatabase::new(wallet_backend);
        let oms_backend = OutputManagerSqliteDatabase::new(conn.clone());
        let oms_db = OutputManagerDatabase::new(oms_backend.clone());
        let tx_backend = TransactionServiceSqliteDatabase::new(conn.clone(), cipher.clone());
        let km_backend = TransactionKeyManagerSqliteDatabase::init(conn, cipher);

        let config = WalletConfig {
            network: Network::LocalNet,
            scanning_interval: 120,
            http_server_url: "http://127.0.0.1:18142".to_string(),
            fallback_http_server_url: "http://127.0.0.1:18143".to_string(),
            ..Default::default()
        };
        let shutdown = Shutdown::new();
        let wallet: WalletSqlite = WalletSqlite::start(
            config,
            AutoUpdateConfig::default(),
            build_node_identity(PeerFeatures::COMMUNICATION_CLIENT),
            ConsensusManager::builder(Network::LocalNet).build(),
            CryptoFactories::default(),
            wallet_db,
            oms_db,
            tx_backend,
            oms_backend,
            km_backend,
            shutdown.to_signal(),
            CipherSeed::random(),
            None,
        )
        .await
        .unwrap();

        let factory = DefaultHttpClientFactory::new(
            Url::parse("http://127.0.0.1:18142").unwrap(),
            Url::parse("http://127.0.0.1:18143").unwrap(),
        );

        let default_scanner = UtxoScannerServiceBuilder::default()
            .with_client_factory(factory.clone())
            .build_with_wallet(&wallet, shutdown.to_signal())
            .await
            .unwrap();
        assert_eq!(default_scanner.scanning_interval, 120);

        let custom_scanner = UtxoScannerServiceBuilder::default()
            .with_client_factory(factory)
            .with_scanning_interval(15)
            .build_with_wallet(&wallet, shutdown.to_signal())
            .await
            .unwrap();
        assert_eq!(custom_scanner.scanning_interval, 15);

        shutdown.trigger();
        let _ignore = Arc::strong_count(&wallet.node_identity);
    }
}
