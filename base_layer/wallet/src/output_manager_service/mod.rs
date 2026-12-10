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

pub mod commitment_mask;
pub mod config;
pub mod error;
pub mod exclusive_spend;
pub mod exclusive_spend_migration;
pub mod handle;
pub mod invalid_mask_migration;

mod input_selection;
pub use input_selection::{RangeLimit, UtxoSelectionCriteria, UtxoSelectionFilter, UtxoSelectionOrdering};

mod recovery;
pub mod resources;
pub mod service;
pub mod storage;
mod tasks;

use std::{marker::PhantomData, sync::Arc};

use futures::future;
use log::*;
use tari_service_framework::{
    ServiceInitializationError,
    ServiceInitializer,
    ServiceInitializerContext,
    async_trait,
    reply_channel,
};
use tari_transaction_components::{
    consensus::{ConsensusConstantsBuilder, NetworkConsensus},
    crypto_factories::CryptoFactories,
    key_manager::SecretTransactionKeyManagerInterface,
    transaction_components::MAX_TRANSACTION_INPUTS,
};
use tari_transaction_key_manager::legacy_key_manager::LegacyTransactionKeyManagerInterface;
use tokio::sync::broadcast;

use crate::{
    base_node_service::handle::BaseNodeServiceHandle,
    client::http_client_factory::HttpClientFactory,
    connectivity_service::WalletConnectivityHandle,
    output_manager_service::{
        config::OutputManagerServiceConfig,
        handle::OutputManagerHandle,
        invalid_mask_migration::{InvalidOutputTransactionSink, MigrationFlagStore},
        service::OutputManagerService,
        storage::database::{OutputManagerBackend, OutputManagerDatabase},
    },
    utxo_scanner_service::handle::UtxoScannerHandle,
};

/// The maximum number of transaction inputs that can be created in a single transaction. This is kept in sync with the
/// consensus input limit ([`MAX_TRANSACTION_INPUTS`]) so that UTXO selection can consider every output a transaction is
/// allowed to spend; capping it lower causes spendable outputs to be hidden from selection while still counted in the
/// wallet balance.
#[allow(clippy::cast_possible_truncation)]
pub const TRANSACTION_INPUTS_LIMIT: u32 = MAX_TRANSACTION_INPUTS as u32;
/// The maximum number of transaction outputs that can be created in a single transaction, which must be comfortably
/// less than what can fit into one block.
pub const TRANSACTION_OUTPUTS_LIMIT: usize = 500;
const LOG_TARGET: &str = "wallet::output_manager_service::initializer";

pub struct OutputManagerServiceInitializer<T, TKeyManagerInterface, THttpClientFactory>
where T: OutputManagerBackend
{
    config: OutputManagerServiceConfig,
    backend: Option<T>,
    factories: CryptoFactories,
    network: NetworkConsensus,
    migration_flag_store: Option<Arc<dyn MigrationFlagStore>>,
    invalid_output_tx_sink: Option<Arc<dyn InvalidOutputTransactionSink>>,
    phantom_key_manager: PhantomData<TKeyManagerInterface>,
    phantom_http: PhantomData<THttpClientFactory>,
}

impl<T, TKeyManagerInterface, THttpClientFactory>
    OutputManagerServiceInitializer<T, TKeyManagerInterface, THttpClientFactory>
where
    T: OutputManagerBackend + 'static,
    THttpClientFactory: HttpClientFactory,
{
    pub fn new(
        config: OutputManagerServiceConfig,
        backend: T,
        factories: CryptoFactories,
        network: NetworkConsensus,
    ) -> Self {
        Self {
            config,
            backend: Some(backend),
            factories,
            network,
            migration_flag_store: None,
            invalid_output_tx_sink: None,
            phantom_key_manager: PhantomData,
            phantom_http: PhantomData,
        }
    }

    /// Have the service run the one-off commitment mask migration on start, recording completion in `store`.
    #[must_use]
    pub fn with_migration_flag_store(mut self, store: Arc<dyn MigrationFlagStore>) -> Self {
        self.migration_flag_store = Some(store);
        self
    }

    /// Let the commitment mask migration cancel the transactions coupled to outputs whose value is wrong.
    #[must_use]
    pub fn with_invalid_output_tx_sink(mut self, sink: Arc<dyn InvalidOutputTransactionSink>) -> Self {
        self.invalid_output_tx_sink = Some(sink);
        self
    }
}

#[async_trait]
impl<T, TKeyManagerInterface, THttpClientFactory> ServiceInitializer
    for OutputManagerServiceInitializer<T, TKeyManagerInterface, THttpClientFactory>
where
    T: OutputManagerBackend + 'static,
    TKeyManagerInterface: LegacyTransactionKeyManagerInterface + SecretTransactionKeyManagerInterface,
    THttpClientFactory: HttpClientFactory,
{
    async fn initialize(&mut self, context: ServiceInitializerContext) -> Result<(), ServiceInitializationError> {
        let (sender, receiver) = reply_channel::unbounded();
        let (publisher, _) = broadcast::channel(self.config.event_channel_size);

        // Register handle before waiting for handles to be ready
        let oms_handle = OutputManagerHandle::new(sender, publisher.clone());
        context.register_handle(oms_handle);

        let backend = self
            .backend
            .take()
            .expect("Cannot start Output Manager Service without setting a storage backend");
        let factories = self.factories.clone();
        let config = self.config.clone();
        // Via the builder so that entries gated on an unscheduled activation height are skipped: taking the last
        // entry raw would hand out fork rules that are not live on this network.
        let constants = ConsensusConstantsBuilder::new(self.network.as_network()).build();
        let network = self.network.as_network();
        let migration_flag_store = self.migration_flag_store.take();
        let invalid_output_tx_sink = self.invalid_output_tx_sink.take();
        context.spawn_when_ready(move |handles| async move {
            let base_node_service_handle = handles.expect_handle::<BaseNodeServiceHandle>();
            let connectivity = handles.expect_handle::<WalletConnectivityHandle<THttpClientFactory>>();
            let key_manager = handles.expect_handle::<TKeyManagerInterface>();
            let utxo_scanner_handle = handles.expect_handle::<UtxoScannerHandle>();

            let service = OutputManagerService::new(
                config,
                receiver,
                OutputManagerDatabase::new(backend),
                publisher,
                factories,
                constants,
                handles.get_shutdown_signal(),
                base_node_service_handle,
                network,
                connectivity,
                key_manager,
                utxo_scanner_handle,
            )
            .await
            .expect("Could not initialize Output Manager Service");
            let service = match migration_flag_store {
                Some(store) => service.with_migration_flag_store(store),
                None => service,
            };
            let service = match invalid_output_tx_sink {
                Some(sink) => service.with_invalid_output_tx_sink(sink),
                None => service,
            }
            .start();

            futures::pin_mut!(service);
            future::select(service, handles.get_shutdown_signal()).await;
            info!(target: LOG_TARGET, "Output manager service shutdown");
        });
        Ok(())
    }
}
