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

use std::fmt::Display;

use chrono::NaiveDateTime;
use log::*;
use tari_common_types::{tari_address::TariAddress, types::HashOutput};
use tari_shutdown::ShutdownSignal;
use tari_transaction_key_manager::legacy_key_manager::LegacyTransactionKeyManagerInterface;
use tokio::{sync::broadcast, task};

use crate::{
    client::http_client_factory::HttpClientFactory,
    error::WalletError,
    output_manager_service::handle::OutputManagerHandle,
    storage::database::{WalletBackend, WalletDatabase},
    transaction_service::handle::TransactionServiceHandle,
    utxo_scanner_service::{
        handle::UtxoScannerEvent,
        utxo_scanner_task::UtxoScannerTask,
        uxto_scanner_service_builder::{UtxoScannerMode, UtxoScannerServiceBuilder},
    },
};

pub const LOG_TARGET: &str = "wallet::utxo_scanning";

// Keep all blocks within the most recent window (approximately 1 day of blocks).
pub const SCANNED_BLOCK_CACHE_SIZE: u64 = 720;
// Medium-depth boundary: keep every 100th block between this depth and SCANNED_BLOCK_CACHE_SIZE.
pub const SCANNED_BLOCK_CACHE_SIZE_MEDIUM: u64 = 10_000;
// Sparse-depth boundary: keep every 1000th block between this depth and MEDIUM, every 5000th beyond.
pub const SCANNED_BLOCK_CACHE_SIZE_SPARSE: u64 = 100_000;

pub struct UtxoScannerService<
    TBackend,
    TKeyManagerInterface,
    TWalletClientFactory: HttpClientFactory + Clone + Send + Sync + 'static,
> {
    pub(crate) resources: UtxoScannerResources<TBackend, TWalletClientFactory, TKeyManagerInterface>,
    pub(crate) retry_limit: usize,
    pub(crate) mode: UtxoScannerMode,
    pub(crate) shutdown_signal: ShutdownSignal,
    pub(crate) event_sender: broadcast::Sender<UtxoScannerEvent>,
    pub(crate) key_manager: TKeyManagerInterface,
    pub(crate) scanning_interval: u64,
}

impl<TBackend, TKeyManagerInterface: Clone, TWalletClientFactory>
    UtxoScannerService<TBackend, TKeyManagerInterface, TWalletClientFactory>
where
    TBackend: WalletBackend + 'static,
    TKeyManagerInterface: LegacyTransactionKeyManagerInterface + Clone + Send + Sync + 'static,
    TWalletClientFactory: HttpClientFactory + Clone + Send + Sync + 'static,
{
    pub fn new(
        retry_limit: usize,
        mode: UtxoScannerMode,
        resources: UtxoScannerResources<TBackend, TWalletClientFactory, TKeyManagerInterface>,
        shutdown_signal: ShutdownSignal,
        scanning_interval: u64,
        event_sender: broadcast::Sender<UtxoScannerEvent>,
        key_manager: TKeyManagerInterface,
    ) -> Self {
        debug!(target: LOG_TARGET, "{mode:?}: New scanning service created");
        Self {
            resources,
            retry_limit,
            mode,
            shutdown_signal,
            event_sender,
            key_manager,
            scanning_interval: scanning_interval.max(1),
        }
    }

    pub(crate) fn create_task(
        &self,
        shutdown_signal: ShutdownSignal,
    ) -> UtxoScannerTask<TBackend, TKeyManagerInterface, TWalletClientFactory> {
        UtxoScannerTask {
            resources: self.resources.clone(),
            event_sender: self.event_sender.clone(),
            retry_limit: self.retry_limit,
            num_retries: 0,
            mode: self.mode.clone(),
            shutdown_signal,
            birthday_offset: self.resources.birthday_offset,
            key_manager: self.key_manager.clone(),
            retry_backoff: std::time::Duration::from_secs(5),
        }
    }

    pub fn builder() -> UtxoScannerServiceBuilder<TWalletClientFactory> {
        UtxoScannerServiceBuilder::<TWalletClientFactory>::default()
    }

    pub fn get_event_receiver(&mut self) -> broadcast::Receiver<UtxoScannerEvent> {
        self.event_sender.subscribe()
    }

    #[allow(clippy::too_many_lines)]
    pub async fn run(self) -> Result<(), WalletError> {
        info!(target: LOG_TARGET, "{:?}: UTXO scanning service starting", self.mode);

        if self.mode == UtxoScannerMode::Recovery {
            let task = self.create_task(self.shutdown_signal.clone());
            task::spawn(async move {
                trace!(target: LOG_TARGET, "{:?}: Spawning new UTXO recovery task", self.mode);
                if let Err(err) = task.run().await {
                    error!(target: LOG_TARGET, "{:?}: Error scanning UTXOs: {}", self.mode, err);
                }
            });
            return Ok(());
        }

        let mut main_shutdown = self.shutdown_signal.clone();
        let mut scanning_interval = tokio::time::interval(std::time::Duration::from_secs(self.scanning_interval));
        scanning_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                biased;
                _ = main_shutdown.wait() => {
                    // this will stop the task if its running, and let that thread exit gracefully
                    info!(target: LOG_TARGET, "UTXO scanning service shutting down because it received the shutdown signal");
                    return Ok(());
                },
                _ = scanning_interval.tick() => {},
            }

            let local_shutdown = main_shutdown.clone();
            let task = self.create_task(local_shutdown);
            let task_join_handle = task::spawn(async move {
                if let Err(err) = task.run().await {
                    error!(target: LOG_TARGET, "Error scanning UTXOs: {err}");
                }
            });

            info!(target: LOG_TARGET, "UTXO scanning round started");
            // Wait for the round to complete or for shutdown. On shutdown do not wait for the round: it holds its own
            // shutdown signal and stops on its own, and this service must not keep the drain pending meanwhile.
            tokio::select! {
                biased;
                _ = main_shutdown.wait() => {
                    info!(
                        target: LOG_TARGET,
                        "UTXO scanning service shutting down because it received the shutdown signal; the in-progress \
                         scanning round will stop on its own"
                    );
                    return Ok(());
                },
                res = task_join_handle => match res {
                    Ok(_) => {
                        debug!(target: LOG_TARGET, "UTXO scanning round completed successfully");
                    },
                    Err(e) => {
                        error!(target: LOG_TARGET, "UTXO scanning round failed: {e}");
                    },
                },
            }
        }
    }
}

#[derive(Clone)]
pub struct UtxoScannerResources<TBackend, THttpClientFactory, TKeyManagerInterface>
where THttpClientFactory: HttpClientFactory + Clone + Send + Sync + 'static
{
    pub(crate) db: WalletDatabase<TBackend>,
    pub(crate) output_manager_service: OutputManagerHandle<TKeyManagerInterface>,
    pub(crate) transaction_service: TransactionServiceHandle,
    pub(crate) one_sided_tari_address: TariAddress,
    pub(crate) birthday_offset: u16,
    pub(crate) client_factory: THttpClientFactory,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScannedBlock {
    pub header_hash: HashOutput,
    pub height: u64,
    pub timestamp: NaiveDateTime,
}

impl Display for ScannedBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ScannedBlock {{ height: {}, header_hash: {}, timestamp: {} }}",
            self.height, self.header_hash, self.timestamp
        )
    }
}
