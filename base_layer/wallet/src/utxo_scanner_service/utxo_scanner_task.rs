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

use std::{
    collections::HashMap,
    convert::TryInto,
    future::Future,
    time::{Duration, Instant},
};

use anyhow::anyhow;
use chrono::{DateTime, Utc};
use log::*;
use minotari_node_wallet_client::BaseNodeWalletClient;
use tari_common_types::{
    seeds::seed_words::get_birthday_from_unix_epoch_in_seconds,
    tari_address::TariAddress,
    transaction::{LegacyImportStatus, TxId},
    types::{BlockHash, FixedHash, HashOutput},
};
use tari_crypto::{compressed_commitment::CompressedCommitment, compressed_key::CompressedKey};
use tari_shutdown::ShutdownSignal;
use tari_transaction_components::{
    MicroMinotari,
    key_manager::{RecoveryProvenance, error::not_ours_if_invalid_key},
    rpc::models::MinimalUtxoSyncInfo,
    transaction_components::{
        EncryptedData,
        TransactionOutput,
        WalletOutput,
        one_sided::public_key_to_output_encryption_key,
    },
};
use tari_transaction_key_manager::legacy_key_manager::{
    LegacyTransactionKeyManagerInterface,
    wallet_types::LegacyWalletType,
};
use tari_utilities::{ByteArray, hex::Hex};
use tokio::{sync::broadcast, time::sleep};

use crate::{
    client::http_client_factory::HttpClientFactory,
    error::WalletError,
    storage::database::WalletBackend,
    transaction_service::{
        error::{TransactionServiceError, TransactionStorageError},
        protocols::check_faux_transaction_status::SAFETY_HEIGHT_MARGIN,
    },
    utxo_scanner_service::{
        RECOVERY_KEY,
        handle::UtxoScannerEvent,
        imported_output_source_address,
        service::{ScannedBlock, UtxoScannerResources},
        uxto_scanner_service_builder::UtxoScannerMode,
    },
};

pub const LOG_TARGET: &str = "wallet::utxo_scanning";

struct SyncResult {
    final_height: u64,
    num_recovered: u64,
    scanned_blocks: u64,
    value_recovered: MicroMinotari,
    elapsed: Duration,
    latency: Duration,
    node: String,
}

pub struct UtxoScannerTask<
    TBackend,
    TKeyManager,
    TWalletClientFactory: HttpClientFactory + Clone + Send + Sync + 'static,
> {
    pub(crate) resources: UtxoScannerResources<TBackend, TWalletClientFactory, TKeyManager>,
    pub(crate) event_sender: broadcast::Sender<UtxoScannerEvent>,
    pub(crate) retry_limit: usize,
    pub(crate) num_retries: usize,
    pub(crate) mode: UtxoScannerMode,
    pub(crate) shutdown_signal: ShutdownSignal,
    pub birthday_offset: u16,
    pub key_manager: TKeyManager,
    pub(crate) retry_backoff: Duration,
}
impl<TBackend, TKeyManager, TWalletClientFactory> UtxoScannerTask<TBackend, TKeyManager, TWalletClientFactory>
where
    TBackend: WalletBackend + 'static,
    TKeyManager: LegacyTransactionKeyManagerInterface,
    TWalletClientFactory: HttpClientFactory + Clone + Send + Sync + 'static,
{
    pub async fn run(mut self) -> Result<(), anyhow::Error> {
        if self.mode == UtxoScannerMode::Recovery {
            self.set_recovery_mode()?;
        }

        loop {
            if self.shutdown_signal.is_triggered() {
                return Ok(());
            }
            match self.attempt_sync().await {
                Ok(sync_result) => {
                    debug!(target: LOG_TARGET, "Scanned to height #{}", sync_result.final_height);
                    if sync_result.scanned_blocks > SAFETY_HEIGHT_MARGIN {
                        // if the TMS validates the transactions before the OMS does, it can invalidate some
                        // transactions, so we need to reset them to ensure we can revalidate them
                        let _result = self
                            .resources
                            .transaction_service
                            .revalidate_rejected_transactions()
                            .await;
                    }
                    self.num_retries = 0;
                    self.finalize(sync_result).await?;

                    return Ok(());
                },
                Err(e) => {
                    if self.shutdown_signal.is_triggered() {
                        debug!(target: LOG_TARGET, "UTXO scanning round stopped by shutdown: {e}");
                        return Ok(());
                    }
                    warn!(
                        target: LOG_TARGET,
                        "Failed to scan UTXO's from base node: {e}"
                    );
                    // `num_retries` counts consecutive failed attempts in this round, starting at 1 for the first
                    self.num_retries = self.num_retries.saturating_add(1);
                    self.publish_event(UtxoScannerEvent::ScanningRoundFailed {
                        num_retries: self.num_retries,
                        retry_limit: self.retry_limit,
                        error: e.to_string(),
                    });
                    // Give up on this round once a non-zero retry_limit is reached (`0` means unlimited retries).
                    if self.retry_limit > 0 && self.num_retries >= self.retry_limit {
                        return Err(e);
                    }
                    // Wait a bit of time otherwise we spam the node with requests, but do not hold the shutdown drain
                    // for it
                    tokio::select! {
                        biased;
                        _ = self.shutdown_signal.wait() => return Ok(()),
                        _ = sleep(self.retry_backoff) => {},
                    }
                    continue;
                },
            };
        }
    }

    async fn finalize(&mut self, sync_result: SyncResult) -> Result<(), anyhow::Error> {
        // this is a best effort, if this fails, its very likely that it's already busy with a validation. We have
        // updated the scanned, so we need to update txns
        let _result = self.resources.output_manager_service.validate_txos().await;
        let _result = self.resources.transaction_service.validate_transactions().await;
        let SyncResult {
            final_height,
            num_recovered,
            value_recovered,
            elapsed,
            latency,
            node: current_node,
            scanned_blocks: _,
        } = sync_result;
        self.publish_event(UtxoScannerEvent::Progress {
            current_height: final_height,
            tip_height: final_height,
            current_node: current_node.clone(),
            latency,
        });
        self.publish_event(UtxoScannerEvent::Completed {
            final_height,
            num_recovered,
            value_recovered,
            time_taken: elapsed,
            latency,
            current_node,
        });
        debug!(
            target: LOG_TARGET,
            "{:?}: Published events 'UtxoScannerEvent::Progress(..{})' and 'UtxoScannerEvent::Completed(..{})'",
            self.mode, final_height, final_height,
        );

        if self.mode == UtxoScannerMode::Recovery {
            // Presence of scanning keys are used to determine if a wallet is busy with recovery or not.
            self.clear_recovery_mode()?;
        }
        Ok(())
    }

    /// Try to instantiate a Base Node Wallet Service client.
    fn base_node_wallet_service_client(&self) -> Result<TWalletClientFactory::Client, anyhow::Error> {
        Ok(self.resources.client_factory.create_http_client())
    }

    async fn determine_next_block_to_scan(
        &self,
        last_scanned_block: &Option<ScannedBlock>,
        wallet_service_client: &TWalletClientFactory::Client,
    ) -> Result<ScannedBlock, anyhow::Error> {
        if let Some(last_scanned_block) = last_scanned_block {
            let next_header = find_next_header_to_scan(last_scanned_block.height, |h| {
                wallet_service_client.get_header_by_height(h)
            })
            .await?;
            let next_header_hash = next_header.hash;

            Ok(ScannedBlock {
                height: next_header.height,
                header_hash: next_header_hash,
                timestamp: Utc::now().naive_utc(),
            })
        } else {
            // The node does not know of any of our cached headers so we will start the scan anew from the
            // wallet birthday
            let wallet_birthday = match self.resources.db.get_wallet_type()? {
                Some(LegacyWalletType::ProvidedKeys(wallet)) => Some(wallet.birthday.unwrap_or_default()),
                Some(LegacyWalletType::Ledger(_)) => Some(0), // Ledger wallets have no birthday, so start from genesis
                _ => None,
            };
            let scanning_start_height_hash = self
                .get_scanning_start_header_height_hash(wallet_service_client, wallet_birthday)
                .await?;
            self.resources.db.clear_scanned_blocks()?;

            Ok(ScannedBlock {
                height: scanning_start_height_hash.height,
                header_hash: scanning_start_height_hash.header_hash,
                timestamp: Utc::now().naive_utc(),
            })
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn attempt_sync(&mut self) -> Result<SyncResult, anyhow::Error> {
        info!(target: LOG_TARGET, "Starting UTXO scanning task");

        let wallet_service_client = self.base_node_wallet_service_client()?;

        let timer = Instant::now();
        let mut total_num_recovered = 0;
        let mut total_value_recovered = MicroMinotari::zero();
        let mut scanned_blocks = 0;
        // Every base node round trip below is raced against shutdown, so a slow or silent base node cannot keep this
        // task (and its shutdown signal) alive past shutdown and hold the wallet's shutdown drain.
        let mut shutdown = self.shutdown_signal.clone();
        loop {
            if shutdown.is_triggered() {
                return Err(shutdown_error());
            }
            let (tip_hash, tip_height) =
                race_shutdown(&mut shutdown, self.get_chain_tip_header(&wallet_service_client)).await?;
            // Not raced as a whole: it clears reorged-out scanned blocks and then reports the reorg, which must not be
            // split by cancellation. It races its own base node requests instead.
            let last_scanned_block = self.get_last_scanned_block(&wallet_service_client, tip_height).await?;
            // check if we are already synced.
            if let Some(last_scanned_block) = &last_scanned_block &&
                last_scanned_block.header_hash == tip_hash
            {
                debug!(
                    target: LOG_TARGET,
                    "{:?}: Scanning complete to current tip (height: {}) in {:.2?}",
                    self.mode,
                    last_scanned_block.height,
                    timer.elapsed()
                );
                let latency = wallet_service_client
                    .get_last_request_latency()
                    .await
                    .unwrap_or_default();
                let node = wallet_service_client.get_address().await;
                return Ok(SyncResult {
                    final_height: last_scanned_block.height,
                    num_recovered: total_num_recovered,
                    value_recovered: total_value_recovered,
                    scanned_blocks,
                    elapsed: timer.elapsed(),
                    latency,
                    node,
                });
            }

            // Otherwise choose a starting point for the scan
            let next_block_to_scan = race_shutdown(
                &mut shutdown,
                self.determine_next_block_to_scan(&last_scanned_block, &wallet_service_client),
            )
            .await?;

            if shutdown.is_triggered() {
                return Err(shutdown_error());
            }

            info!(
                target: LOG_TARGET,
                "{:?}: Scanning UTXO's from height = {} to current tip_height = {} (starting header_hash: {})",
                self.mode,
                next_block_to_scan.height,
                tip_height,
                next_block_to_scan.header_hash.to_hex(),
            );

            let scan_result = self
                .scan_utxos_to_tip(
                    &wallet_service_client,
                    next_block_to_scan.header_hash,
                    tip_height,
                    tip_hash,
                )
                .await?;
            // On shutdown `scan_utxos_to_tip` persists the last fully scanned block and returns its partial result;
            // stop here rather than starting another round of base node requests
            if shutdown.is_triggered() {
                return Err(shutdown_error());
            }
            scanned_blocks = scanned_blocks.saturating_add(scan_result.blocks_scanned);
            total_num_recovered = total_num_recovered.saturating_add(scan_result.total_num_recovered);
            total_value_recovered = total_value_recovered.saturating_add(scan_result.total_value_recovered);
            debug!(
                target: LOG_TARGET,
                "Scanning round completed up to height {} in {:.2?} ({} outputs scanned)",
                tip_height,
                timer.elapsed(),
                scan_result.total_scanned,
            );
        }
    }

    async fn get_chain_tip_header(
        &self,
        client: &TWalletClientFactory::Client,
    ) -> Result<(BlockHash, u64), anyhow::Error> {
        let tip_info = client.get_tip_info().await?;
        let metadata = tip_info
            .metadata
            .ok_or_else(|| anyhow!("Base node returned tip info without chain metadata"))?;

        Ok((*metadata.best_block_hash(), metadata.best_block_height()))
    }

    async fn get_last_scanned_block(
        &mut self,
        client: &TWalletClientFactory::Client,
        current_tip_height: u64,
    ) -> Result<Option<ScannedBlock>, anyhow::Error> {
        let scanned_blocks = self.resources.db.get_scanned_blocks()?;
        debug!(
            target: LOG_TARGET,
            "{:?}: Found {} cached previously scanned blocks",
            self.mode,
            scanned_blocks.len()
        );

        if scanned_blocks.is_empty() {
            return Ok(None);
        }

        // Run through the cached blocks and check which are not found in the current chain anymore
        // Accumulate number of outputs and recovered Tari in the valid blocks
        // Assumption: The blocks are ordered and a reorg will occur to the most recent blocks. Once you have found a
        // valid block the blocks before it are also valid and don't need to be checked
        let mut last_missing_scanned_block = None;
        let mut found_scanned_block = None;
        for sb in scanned_blocks {
            // The scanned block has a higher height than the current tip, meaning the previously scanned block was
            // reorged out.
            if sb.height > current_tip_height {
                last_missing_scanned_block = Some(sb);
                continue;
            }

            let mut shutdown = self.shutdown_signal.clone();
            let header = race_shutdown(&mut shutdown, client.get_header_by_height(sb.height)).await?;
            match header {
                Some(header) if header.hash == sb.header_hash => {
                    found_scanned_block = Some(sb);
                    break;
                },
                _ => {
                    last_missing_scanned_block = Some(sb);
                },
            }
        }

        if last_missing_scanned_block.is_some() {
            let reorg_height = found_scanned_block.as_ref().map_or(0, |sb| sb.height.saturating_add(1));
            warn!(
                target: LOG_TARGET,
                "{:?}: Reorg detected on base node. Removing scanned blocks and unmining transactions from height \
                 {reorg_height}",
                self.mode,
            );
            self.resources.db.clear_scanned_blocks_from_and_higher(reorg_height)?;
            self.resources.transaction_service.process_reorg(reorg_height).await?;
        }

        if let Some(sb) = found_scanned_block {
            debug!(
                target: LOG_TARGET,
                "{:?}: Last scanned block found at height {} (Header Hash: {})",
                self.mode,
                sb.height,
                sb.header_hash.to_hex()
            );
            Ok(Some(ScannedBlock {
                height: sb.height,
                header_hash: sb.header_hash,
                timestamp: Utc::now().naive_utc(),
            }))
        } else {
            warn!(
                target: LOG_TARGET,
                "{:?}: Reorg detected on base node. No previously scanned block headers found, resuming scan from wallet \
                 birthday", self.mode
            );
            Ok(None)
        }
    }

    async fn finalize_pending_block(
        &mut self,
        client: &TWalletClientFactory::Client,
        pending: PendingBlock,
        tip_height: u64,
    ) -> Result<Option<(ScannedBlock, u64, MicroMinotari)>, anyhow::Error> {
        // Setting how often the progress event and log should occur during scanning. Defined in blocks
        const PROGRESS_REPORT_INTERVAL: u64 = 10;

        let mut num_recovered = 0;
        let mut value_recovered = MicroMinotari::zero();
        if pending.found_outputs.is_empty() {
            trace!(
                target: LOG_TARGET,
                "No recoverable outputs found in block at height {} with header hash {}",
                pending.height,
                pending.header_hash.to_hex()
            );
        } else {
            debug!(
                target: LOG_TARGET,
                "Found {} recoverable outputs in block at height {} with header hash {}",
                pending.found_outputs.len(),
                pending.height,
                pending.header_hash.to_hex()
            );
            // Race the block download against shutdown. Returning None leaves this block uncheckpointed so it is
            // rescanned in full on the next run.
            let block = tokio::select! {
                biased;
                _ = self.shutdown_signal.wait() => return Ok(None),
                block = client.get_utxos_by_block(pending.header_hash.to_vec()) => block?,
            };
            if block.height != pending.height || block.header_hash.as_slice() != pending.header_hash.as_slice() {
                return Err(anyhow!(
                    "Base node returned mismatched block UTXOs: requested height {} ({}) vs received height {} ({})",
                    pending.height,
                    pending.header_hash,
                    block.height,
                    BlockHash::try_from(block.header_hash.as_slice()).unwrap_or_default(),
                ));
            }

            let outputs = block
                .outputs
                .iter()
                .filter(|o| {
                    pending
                        .found_outputs
                        .iter()
                        .any(|f| f.commitment == o.commitment.as_bytes())
                })
                .cloned()
                .collect::<Vec<_>>();

            let imported_outputs = self.scan_for_outputs(outputs).await?;
            let (recovered_count, amount) = self
                .import_utxos_to_transaction_service(&imported_outputs, pending.height, pending.mined_timestamp)
                .await?;
            num_recovered = recovered_count;
            value_recovered = amount;
        }

        let scanned_block = ScannedBlock {
            header_hash: pending.header_hash,
            height: pending.height,
            timestamp: Utc::now().naive_utc(),
        };
        trace!(
            target: LOG_TARGET,
            "Saving scanned block at height {} with header hash {}",
            scanned_block.height,
            scanned_block.header_hash.to_hex()
        );
        self.resources.db.save_scanned_block(scanned_block.clone())?;

        if scanned_block.height > 0 && scanned_block.height.is_multiple_of(PROGRESS_REPORT_INTERVAL) {
            debug!(
                target: LOG_TARGET,
                "Scanned up to block {} with a current tip_height of {tip_height}",
                scanned_block.height
            );
            let latency = client.get_last_request_latency().await.unwrap_or_default();
            let node = client.get_address().await;
            self.publish_event(UtxoScannerEvent::Progress {
                current_height: scanned_block.height,
                tip_height,
                current_node: node,
                latency,
            });
        }

        Ok(Some((scanned_block, num_recovered, value_recovered)))
    }

    #[allow(clippy::too_many_lines)]
    async fn scan_utxos_to_tip(
        &mut self,
        client: &TWalletClientFactory::Client,
        start_header_hash: HashOutput,
        tip_height: u64,
        tip_hash: BlockHash,
    ) -> Result<ScanUtxosResult, anyhow::Error> {
        info!(
            target: LOG_TARGET,
            "Starting UTXO scanning from header hash {} to tip height {}",
            start_header_hash.to_hex(),
            tip_height
        );

        let mut total_scanned: usize = 0;
        let mut total_num_recovered: u64 = 0;
        let mut total_value_recovered = MicroMinotari::zero();
        let mut blocks_scanned: u64 = 0;
        let mut starting_header_vec = start_header_hash.to_vec();
        let mut last_finalized_block: Option<ScannedBlock> = None;

        loop {
            let expected_stream_start = starting_header_vec.clone();
            let mut stopped_by_shutdown = false;
            let mut stream_saw_blocks = false;
            let mut utxo_stream = client
                .sync_utxos_by_block(expected_stream_start.clone(), self.shutdown_signal.clone())
                .await?;

            let mut pending_block: Option<PendingBlock> = None;
            'pages: loop {
                // Race the next page against shutdown, so a slow base node does not keep this task (and its shutdown
                // signal) alive after shutdown. Only blocks proven complete before shutdown are persisted.
                let response = tokio::select! {
                    biased;
                    _ = self.shutdown_signal.wait() => {
                        stopped_by_shutdown = true;
                        break 'pages;
                    },
                    response = utxo_stream.recv() => match response {
                        Some(response) => response,
                        None => break 'pages,
                    },
                };
                if self.shutdown_signal.is_triggered() {
                    stopped_by_shutdown = true;
                    break 'pages;
                }

                let mut response = response?;
                response.blocks.sort_by_key(|a| a.height);
                for response in response.blocks {
                    // Processing a page is CPU-bound (trial-decrypting every output) and only awaits the network when
                    // finalizing blocks with owned outputs, so check for shutdown per chunk: a large page must not pin
                    // this task (and the wallet's shutdown drain). Any open `pending_block` is left unpersisted so all
                    // of its chunks are rescanned on the next run.
                    if self.shutdown_signal.is_triggered() {
                        stopped_by_shutdown = true;
                        break 'pages;
                    }
                    if !stream_saw_blocks {
                        if response.header_hash != expected_stream_start {
                            return Err(anyhow!(
                                "Base node UTXO sync stream started at unexpected header {} instead of requested {}",
                                BlockHash::try_from(response.header_hash.as_slice()).unwrap_or_default(),
                                BlockHash::try_from(expected_stream_start.as_slice()).unwrap_or_default(),
                            ));
                        }
                        stream_saw_blocks = true;
                    }

                    let block_hash: FixedHash = response.header_hash.clone().try_into()?;
                    #[allow(clippy::cast_possible_wrap)]
                    let mined_timestamp = DateTime::<Utc>::from_timestamp(response.mined_timestamp as i64, 0)
                        .unwrap_or(DateTime::<Utc>::MIN_UTC);

                    let reference_block = pending_block
                        .as_ref()
                        .map(|b| ScannedBlock {
                            header_hash: b.header_hash,
                            height: b.height,
                            timestamp: mined_timestamp.naive_utc(),
                        })
                        .or_else(|| last_finalized_block.clone());

                    // A block with more outputs than the base node's chunk size arrives as consecutive entries with
                    // the same height and hash; every chunk must be searched before the block is finalized once.
                    match validate_next_block_sequence(
                        reference_block.as_ref(),
                        response.height,
                        &response.header_hash,
                    )? {
                        BlockSequence::SameBlock => {
                            if pending_block.is_none() {
                                return Err(anyhow!(
                                    "Base node repeated already-finalized block at height {} across UTXO sync streams",
                                    response.height
                                ));
                            }
                        },
                        BlockSequence::NewBlock => {
                            if let Some(completed) = pending_block.take() {
                                match self.finalize_pending_block(client, completed, tip_height).await? {
                                    Some((scanned, recovered_count, recovered_value)) => {
                                        total_num_recovered = total_num_recovered.saturating_add(recovered_count);
                                        total_value_recovered = total_value_recovered.saturating_add(recovered_value);
                                        last_finalized_block = Some(scanned);
                                    },
                                    None => {
                                        stopped_by_shutdown = true;
                                        break 'pages;
                                    },
                                }
                            }
                            blocks_scanned = blocks_scanned.saturating_add(1);
                            pending_block = Some(PendingBlock {
                                header_hash: block_hash,
                                height: response.height,
                                mined_timestamp,
                                found_outputs: Vec::new(),
                            });
                        },
                    }

                    total_scanned = total_scanned.saturating_add(response.outputs.len());
                    let chunk_found = self.search_for_owned_outputs(response.outputs)?;
                    if let Some(pending) = pending_block.as_mut() {
                        pending.found_outputs.extend(chunk_found);
                    }
                }
                starting_header_vec = response.next_header_to_scan;
            }

            if self.shutdown_signal.is_triggered() {
                stopped_by_shutdown = true;
            }
            if !stopped_by_shutdown && let Some(completed) = pending_block.take() {
                match self.finalize_pending_block(client, completed, tip_height).await? {
                    Some((scanned, recovered_count, recovered_value)) => {
                        total_num_recovered = total_num_recovered.saturating_add(recovered_count);
                        total_value_recovered = total_value_recovered.saturating_add(recovered_value);
                        last_finalized_block = Some(scanned);
                    },
                    None => {
                        stopped_by_shutdown = true;
                    },
                }
            }
            if let Some(ref finalized) = last_finalized_block {
                self.resources
                    .db
                    .apply_sparse_scanned_blocks_schedule(finalized.height)?;
            }

            if stopped_by_shutdown {
                break;
            }

            if starting_header_vec.is_empty() {
                if let Some(ref previous_block) = last_finalized_block &&
                    (previous_block.height < tip_height || previous_block.header_hash != tip_hash)
                {
                    debug!(
                        target: LOG_TARGET,
                        "End state block mismatch - the base node state may have changed: expected height \
                        {tip_height} vs. actual {}, expected hash {tip_hash} vs. actual {}.",
                        previous_block.height, previous_block.header_hash,
                    );
                }
                // No more blocks to scan
                break;
            }

            if !stream_saw_blocks {
                return Err(anyhow!(
                    "Base node returned empty UTXO sync stream with non-empty next_header_to_scan {}",
                    BlockHash::try_from(starting_header_vec.as_slice()).unwrap_or_default()
                ));
            }
        }
        let result = ScanUtxosResult {
            total_scanned,
            total_num_recovered,
            total_value_recovered,
            blocks_scanned,
        };
        Ok(result)
    }

    fn search_for_owned_outputs(
        &mut self,
        outputs: Vec<MinimalUtxoSyncInfo>,
    ) -> Result<Vec<MinimalUtxoSyncInfo>, anyhow::Error> {
        let mut found_outputs: Vec<MinimalUtxoSyncInfo> = Vec::new();
        let start = Instant::now();
        let view_key = self.key_manager.get_view_key();
        for output in outputs {
            let commitment = CompressedCommitment::from_canonical_bytes(&output.commitment)
                .map_err(|e| anyhow!("Not a valid commitment: {}", e))?;

            let encrypted = EncryptedData::from_bytes(&output.encrypted_data)?;

            // Received output use the DH of view key and sender offset.
            let offset_pub_key = CompressedKey::from_canonical_bytes(&output.sender_offset_public_key)
                .map_err(|e| anyhow!("Sender offset is not a valid public key:{}", e))?;
            // A sender offset key that is the identity or not a point cannot carry a payment to us
            if let Some(shared_secret) = not_ours_if_invalid_key(
                self.key_manager
                    .get_diffie_hellman_shared_secret(&view_key.key_id, &offset_pub_key),
            )? {
                let recovery_key = public_key_to_output_encryption_key(&shared_secret)
                    .map_err(|e| anyhow!("Could not hash key :{}", e))?;
                if EncryptedData::decrypt_data(&recovery_key, &commitment, &encrypted)
                    .ok()
                    .is_some()
                {
                    found_outputs.push(output.clone());
                    continue;
                }
            }

            // Change outputs just use the view key.
            if let Ok(true) = self.key_manager.is_this_output_ours(&commitment, &encrypted, None) {
                found_outputs.push(output.clone());
            }
        }
        let scanned_time = start.elapsed();

        trace!(
            target: LOG_TARGET,
            "Scanned for outputs: outputs took {} ms",
            scanned_time.as_millis(),
        );
        Ok(found_outputs)
    }

    async fn scan_for_outputs(
        &mut self,
        outputs: Vec<TransactionOutput>,
    ) -> Result<Vec<(WalletOutput, LegacyImportStatus, TransactionOutput, RecoveryProvenance)>, anyhow::Error> {
        let start = Instant::now();
        let outputs_by_hash: HashMap<_, _> = outputs.iter().cloned().map(|o| (o.hash(), o)).collect();
        let mut found_outputs = Vec::new();

        found_outputs.append(
            &mut self
                .resources
                .output_manager_service
                .scan_outputs_for_one_sided_payments(outputs.clone().into_iter().collect())
                .await?
                .into_iter()
                .map(|ro| -> Result<_, anyhow::Error> {
                    let status = if ro.output.is_coinbase() {
                        LegacyImportStatus::CoinbaseUnconfirmed
                    } else {
                        LegacyImportStatus::OneSidedUnconfirmed
                    };
                    let output = outputs_by_hash
                        .get(&ro.hash)
                        .ok_or_else(|| anyhow!("Output '{}' not found", ro.hash.to_hex()))?;
                    Ok((ro.output, status, output.clone(), ro.provenance))
                })
                .collect::<Result<Vec<_>, _>>()?,
        );

        let output_without_one_sided: Vec<TransactionOutput> = outputs
            .iter()
            .filter(|o| !found_outputs.iter().any(|f| f.2.hash() == o.hash()))
            .cloned()
            .collect();

        let one_sided_time = start.elapsed();
        let start = Instant::now();
        found_outputs.append(
            &mut self
                .resources
                .output_manager_service
                .scan_outputs_for_multisig(output_without_one_sided.clone())
                .await?
                .into_iter()
                .map(|ro| -> Result<_, anyhow::Error> {
                    let status = LegacyImportStatus::Imported;
                    let output = outputs_by_hash
                        .get(&ro.hash)
                        .ok_or_else(|| anyhow!("Output '{}' not found", ro.hash.to_hex()))?;
                    Ok((ro.output, status, output.clone(), ro.provenance))
                })
                .collect::<Result<Vec<_>, _>>()?,
        );

        let other_outputs: Vec<TransactionOutput> = output_without_one_sided
            .iter()
            .filter(|o| !found_outputs.iter().any(|f| f.2.hash() == o.hash()))
            .cloned()
            .collect();

        found_outputs.append(
            &mut self
                .resources
                .output_manager_service
                .scan_for_recoverable_outputs(other_outputs)
                .await?
                .into_iter()
                .map(|ro| -> Result<_, anyhow::Error> {
                    let status = if ro.output.is_coinbase() {
                        LegacyImportStatus::CoinbaseUnconfirmed
                    } else {
                        LegacyImportStatus::Imported
                    };
                    let output = outputs_by_hash
                        .get(&ro.hash)
                        .ok_or_else(|| anyhow!("Output '{}' not found", ro.hash.to_hex()))?;
                    Ok((ro.output, status, output.clone(), ro.provenance))
                })
                .collect::<Result<Vec<_>, _>>()?,
        );
        let scanned_time = start.elapsed();
        trace!(
            target: LOG_TARGET,
            "{:?}: Scanned for outputs: outputs took {} ms , one-sided took {} ms",
            self.mode,
            scanned_time.as_millis(),
            one_sided_time.as_millis(),
        );

        Ok(found_outputs)
    }

    async fn import_utxos_to_transaction_service(
        &mut self,
        utxos: &[(WalletOutput, LegacyImportStatus, TransactionOutput, RecoveryProvenance)],
        current_height: u64,
        mined_timestamp: DateTime<Utc>,
    ) -> Result<(u64, MicroMinotari), anyhow::Error> {
        let mut num_recovered = 0u64;
        let mut total_amount = MicroMinotari::from(0);
        let view_key = self.key_manager.get_view_key().pub_key;
        for (wo, import_status, to, provenance) in utxos {
            let source_address =
                imported_output_source_address(wo, *provenance, &self.resources.one_sided_tari_address);
            match self
                .import_key_manager_utxo_to_transaction_service(
                    wo.clone(),
                    source_address,
                    import_status.clone(),
                    current_height,
                    mined_timestamp,
                    to.clone(),
                    *provenance,
                )
                .await
            {
                Ok(Some(_)) => {
                    num_recovered = num_recovered.saturating_add(1);
                    total_amount = total_amount.saturating_add(wo.value());
                },
                // Kept, but not received funds
                Ok(None) => {},
                Err(WalletError::TransactionServiceError(TransactionServiceError::TransactionStorageError(
                    TransactionStorageError::DuplicateOutput,
                ))) => {
                    info!(
                        target: LOG_TARGET,
                        "{:?}: Recoverer attempted to add a duplicate output to the database for faux transaction ({}); \
                         ignoring it as this is not a real error",
                        self.mode,
                        wo.calculate_tx_id(view_key.as_bytes())
                    );
                },
                Err(e) => return Err(e.into()),
            }
        }
        Ok((num_recovered, total_amount))
    }

    fn set_recovery_mode(&self) -> Result<(), anyhow::Error> {
        self.resources
            .db
            .set_client_key_value(RECOVERY_KEY.to_owned(), Utc::now().to_string())?;
        Ok(())
    }

    fn clear_recovery_mode(&self) -> Result<(), anyhow::Error> {
        let _ = self.resources.db.clear_client_value(RECOVERY_KEY.to_owned())?;
        Ok(())
    }

    fn publish_event(&self, event: UtxoScannerEvent) {
        let _size = self.event_sender.send(event);
    }

    /// A faux incoming transaction will be created to provide a record of the event of importing a scanned UTXO. The
    /// TxId of the generated transaction is returned.
    pub async fn import_key_manager_utxo_to_transaction_service(
        &mut self,
        wallet_output: WalletOutput,
        source_address: TariAddress,
        import_status: LegacyImportStatus,
        current_height: u64,
        mined_timestamp: DateTime<Utc>,
        scanned_output: TransactionOutput,
        provenance: RecoveryProvenance,
    ) -> Result<Option<TxId>, WalletError> {
        let tx_id = self
            .resources
            .transaction_service
            .import_utxo_with_status(
                wallet_output.value(),
                source_address,
                import_status.clone(),
                Some(current_height),
                Some(mined_timestamp),
                scanned_output,
                wallet_output.payment_id().clone(),
                None,
                wallet_output.max_lock_height(),
                provenance,
                false,
            )
            .await?;

        info!(
            target: LOG_TARGET,
            "{:?}: UTXO with value {},  imported into wallet as 'ImportStatus::{}'",
            self.mode, wallet_output.value(), import_status
        );

        Ok(tx_id)
    }

    async fn get_scanning_start_header_height_hash(
        &self,
        client: &TWalletClientFactory::Client,
        option_birthday: Option<u16>,
    ) -> Result<HeightHash, anyhow::Error> {
        let birthday = match option_birthday {
            Some(birthday) => birthday,
            None => self.resources.db.get_wallet_birthday()?,
        };
        let epoch_time_birthday = get_birthday_from_unix_epoch_in_seconds(birthday, 0);
        debug!(
            target: LOG_TARGET,
            "Wallet birthday is {birthday} at epoch time {epoch_time_birthday}"
        );
        let epoch_time_scanning_start = get_birthday_from_unix_epoch_in_seconds(birthday, self.birthday_offset);
        let now = u64::try_from(Utc::now().timestamp()).unwrap_or(0);
        let block_height_scanning_start = if is_birthday_in_the_future(birthday, now) {
            warn!(
                target: LOG_TARGET,
                "{:?}: Wallet birthday {} (epoch time {}) is in the future, scanning from height 0",
                self.mode, birthday, epoch_time_birthday
            );
            0
        } else {
            client.get_height_at_time(epoch_time_scanning_start).await?
        };
        let header = match client.get_header_by_height(block_height_scanning_start).await? {
            Some(header) => header,
            None => {
                warn!(
                    target: LOG_TARGET,
                    "No block header found at height {block_height_scanning_start} for birthday {birthday}"
                );
                return Err(anyhow!("No block header found at scanning start height"));
            },
        };
        let header_hash_scanning_start = header.hash;
        info!(
            target: LOG_TARGET,
            "Fresh wallet recovery/scanning: Wallet birthday '{}' at epoch time '{}' , scanning \
            from epoch time '{}' at block height '{}' with header hash '{}'",
            birthday,
            epoch_time_birthday,
            epoch_time_scanning_start,
            block_height_scanning_start,
            header_hash_scanning_start.to_hex(),
        );
        Ok(HeightHash {
            height: block_height_scanning_start,
            header_hash: header_hash_scanning_start,
        })
    }
}

/// Whether a wallet birthday lies after `now` (unix seconds), which no genuine seed can have
fn is_birthday_in_the_future(birthday: u16, now: u64) -> bool {
    get_birthday_from_unix_epoch_in_seconds(birthday, 0) > now
}

/// The most header requests made when looking for the next block to scan after the last scanned block
pub(crate) const MAX_BACKTRACK_HEADERS: u64 = 100;

/// Find the first header after `last_scanned_height` that the base node knows, stepping back one height at a time.
///
/// The base node not knowing the header after a block it confirmed a moment ago is a temporary race (a reorg to a
/// shorter chain between calls, or a load-balanced URL switching servers), so this fails the attempt rather than
/// falling back to genesis, which would start a full rescan that ignores the wallet birthday.
async fn find_next_header_to_scan<THeader, F, Fut>(
    last_scanned_height: u64,
    mut fetch_header: F,
) -> Result<THeader, anyhow::Error>
where
    F: FnMut(u64) -> Fut,
    Fut: Future<Output = Result<Option<THeader>, anyhow::Error>>,
{
    let mut height = last_scanned_height;
    for _ in 0..MAX_BACKTRACK_HEADERS {
        if let Some(header) = fetch_header(height.saturating_add(1)).await? {
            return Ok(header);
        }
        if height == 0 {
            return Err(anyhow!(
                "Base node has no header at height 1 while looking for the next block to scan after height \
                 {last_scanned_height}"
            ));
        }
        height = height.saturating_sub(1);
    }
    Err(anyhow!(
        "Base node has none of the headers at heights {}..={} while looking for the next block to scan",
        height.saturating_add(2),
        last_scanned_height.saturating_add(1),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockSequence {
    /// The entry starts a block that has not been seen in this stream yet
    NewBlock,
    /// The entry is a further chunk of the previous block (same height and hash)
    SameBlock,
}

fn validate_next_block_sequence(
    previous_block: Option<&ScannedBlock>,
    response_height: u64,
    response_header_hash: &[u8],
) -> Result<BlockSequence, anyhow::Error> {
    let Some(previous_block) = previous_block else {
        return Ok(BlockSequence::NewBlock);
    };
    if response_height < previous_block.height {
        // We do not accept blocks that go backwards in height - fork block re-validation forced.
        return Err(anyhow!(
            "Non-monotonic block heights received during UTXO scan: {} followed by {}",
            previous_block.height,
            response_height
        ));
    }
    if response_height > previous_block.height.saturating_add(1) {
        // Missing block(s) detected between previous_block and response height - fork block re-validation forced.
        return Err(anyhow!(
            "Non-consecutive block heights received during UTXO scan: {} followed by {}",
            previous_block.height,
            response_height
        ));
    }
    if response_height == previous_block.height {
        if response_header_hash != previous_block.header_hash.as_slice() {
            // Conflicting block detected for the same height - fork block re-validation forced.
            return Err(anyhow!(
                "Conflicting blocks for same height {} during UTXO scan: response {} vs expected {}",
                response_height,
                BlockHash::try_from(response_header_hash).unwrap_or_default(),
                previous_block.header_hash,
            ));
        }
        return Ok(BlockSequence::SameBlock);
    }
    Ok(BlockSequence::NewBlock)
}

struct HeightHash {
    height: u64,
    header_hash: HashOutput,
}

struct PendingBlock {
    header_hash: FixedHash,
    height: u64,
    mined_timestamp: DateTime<Utc>,
    found_outputs: Vec<MinimalUtxoSyncInfo>,
}

struct ScanUtxosResult {
    total_scanned: usize,
    total_num_recovered: u64,
    blocks_scanned: u64,
    total_value_recovered: MicroMinotari,
}

fn shutdown_error() -> anyhow::Error {
    anyhow!("Shutdown signal received, stopping UTXO scanning task")
}

/// Run `fut` unless shutdown happens first, in which case it is dropped and a shutdown error is returned.
async fn race_shutdown<T, F>(shutdown: &mut ShutdownSignal, fut: F) -> Result<T, anyhow::Error>
where F: Future<Output = Result<T, anyhow::Error>> {
    tokio::select! {
        biased;
        _ = shutdown.wait() => Err(shutdown_error()),
        res = fut => res,
    }
}

#[cfg(test)]
mod test {
    use std::{
        collections::HashMap,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use anyhow::{Error, anyhow};
    use chrono::Utc;
    use minotari_node_wallet_client::BaseNodeWalletClient;
    use tari_common_types::{
        chain_metadata::ChainMetadata,
        seeds::{cipher_seed::BIRTHDAY_GENESIS_FROM_UNIX_EPOCH, seed_words::get_birthday_from_unix_epoch_in_seconds},
        tari_address::TariAddress,
        types::{CompressedCommitment, FixedHash},
    };
    use tari_node_components::blocks::BlockHeader as NodeBlockHeader;
    use tari_service_framework::reply_channel;
    use tari_shutdown::{Shutdown, ShutdownSignal};
    use tari_transaction_components::{
        rpc::models::{
            self,
            BlockHeader,
            FeePerGramStat,
            GenerateBurnOutputProofResponse,
            GetUtxosDeletedInfoResponse,
            GetUtxosMinedInfoResponse,
            SyncUtxosByBlockResponseV0,
            TxSubmissionResponse,
        },
        transaction_components::{Transaction, TransactionOutput, WalletOutput},
    };
    use tari_transaction_key_manager::legacy_key_manager::{
        LegacyTransactionKeyManagerInterface,
        MemoryKeyManager,
        create_new_random_key_manager,
    };
    use tari_utilities::{ByteArray, SafePassword};
    use tokio::{
        sync::{broadcast, mpsc},
        time::timeout,
    };
    use url::Url;

    use super::{
        BlockSequence,
        MAX_BACKTRACK_HEADERS,
        ScannedBlock,
        UtxoScannerTask,
        is_birthday_in_the_future,
        validate_next_block_sequence,
    };
    use crate::{
        client::http_client_factory::HttpClientFactory,
        output_manager_service::handle::OutputManagerHandle,
        storage::{database::WalletDatabase, sqlite_db::wallet::WalletSqliteDatabase},
        test_utils::make_wallet_database_memory_connection,
        transaction_service::handle::TransactionServiceHandle,
        utxo_scanner_service::{
            handle::UtxoScannerEvent,
            service::{UtxoScannerResources, UtxoScannerService},
            uxto_scanner_service_builder::UtxoScannerMode,
        },
    };

    /// A base node that knows the headers in `headers` and, when `tip` is set, reports it as the chain tip. Without a
    /// tip every `get_tip_info` fails, like an unreachable node.
    #[derive(Clone, Default)]
    struct MockBaseNode {
        tip: Option<NodeBlockHeader>,
        headers: HashMap<u64, NodeBlockHeader>,
        header_requests: Arc<AtomicUsize>,
    }

    impl MockBaseNode {
        fn header_requests(&self) -> usize {
            self.header_requests.load(Ordering::SeqCst)
        }
    }

    fn header_at(height: u64) -> NodeBlockHeader {
        let mut header = NodeBlockHeader::new(0);
        header.height = height;
        header
    }

    #[async_trait::async_trait]
    impl BaseNodeWalletClient for MockBaseNode {
        async fn get_address(&self) -> String {
            "mock".to_string()
        }

        async fn is_online(&self) -> bool {
            self.tip.is_some()
        }

        async fn get_tip_info(&self) -> Result<models::TipInfoResponse, Error> {
            let tip = self.tip.as_ref().ok_or_else(|| anyhow!("base node unreachable"))?;
            Ok(models::TipInfoResponse {
                metadata: Some(ChainMetadata::new(tip.height, tip.hash(), 0, 0, 1.into(), 0)?),
                is_synced: true,
            })
        }

        async fn get_header_by_height(&self, height: u64) -> Result<Option<BlockHeader>, Error> {
            self.header_requests.fetch_add(1, Ordering::SeqCst);
            Ok(self.headers.get(&height).cloned().map(BlockHeader::from))
        }

        async fn get_height_at_time(&self, _epoch_time: u64) -> Result<u64, Error> {
            unimplemented!()
        }

        async fn get_utxos_by_block(&self, _header_hash: Vec<u8>) -> Result<models::GetUtxosByBlockResponse, Error> {
            unimplemented!()
        }

        async fn sync_utxos_by_block(
            &self,
            _start_header_hash: Vec<u8>,
            _shutdown: ShutdownSignal,
        ) -> Result<mpsc::Receiver<Result<SyncUtxosByBlockResponseV0, Error>>, Error> {
            unimplemented!()
        }

        async fn get_last_request_latency(&self) -> Option<Duration> {
            None
        }

        async fn get_utxos_mined_info(
            &self,
            _hashes: Vec<Vec<u8>>,
            _version: u32,
        ) -> Result<GetUtxosMinedInfoResponse, Error> {
            unimplemented!()
        }

        async fn fetch_utxo(&self, _hash: Vec<u8>) -> Result<Option<TransactionOutput>, Error> {
            unimplemented!()
        }

        async fn query_deleted_utxos(
            &self,
            _hashes: Vec<Vec<u8>>,
            _must_include_header: Vec<u8>,
        ) -> Result<GetUtxosDeletedInfoResponse, Error> {
            unimplemented!()
        }

        async fn submit_transaction(&self, _transaction: Transaction) -> Result<TxSubmissionResponse, Error> {
            unimplemented!()
        }

        async fn transaction_query(
            &self,
            _excess_sig_nonce: Vec<u8>,
            _excess_sig_sig: Vec<u8>,
        ) -> Result<models::TxQueryResponse, Error> {
            unimplemented!()
        }

        async fn get_mempool_fee_per_gram_stats(&self, _count: u64) -> Result<FeePerGramStat, Error> {
            unimplemented!()
        }

        async fn get_burn_output_proof(
            &self,
            _commitment: &CompressedCommitment,
        ) -> Result<GenerateBurnOutputProofResponse, Error> {
            unimplemented!()
        }
    }

    #[derive(Clone)]
    struct MockClientFactory(MockBaseNode);

    impl HttpClientFactory for MockClientFactory {
        type Client = MockBaseNode;

        fn create_http_client(&self) -> Self::Client {
            self.0.clone()
        }

        fn new(_node_url: Url, _seed_url: Url) -> Self {
            Self(MockBaseNode::default())
        }
    }

    type TestTask = UtxoScannerTask<WalletSqliteDatabase, MemoryKeyManager, MockClientFactory>;

    struct TestScanner {
        task: TestTask,
        events: broadcast::Receiver<UtxoScannerEvent>,
        db: WalletDatabase<WalletSqliteDatabase>,
        _shutdown: Shutdown,
    }

    /// A scanning-mode task built the way the service builds one for each round. The output manager and transaction
    /// services are not running, so their requests fail at once; the scanner treats the validation it asks of them
    /// after a round as best effort.
    async fn scanning_task(base_node: MockBaseNode, retry_limit: usize) -> TestScanner {
        let db = WalletDatabase::new(
            WalletSqliteDatabase::new(
                make_wallet_database_memory_connection(),
                SafePassword::from("utxo scanner test passphrase"),
            )
            .unwrap(),
        );
        let (oms_sender, _) = reply_channel::unbounded();
        let (oms_events, _) = broadcast::channel(1);
        let (tms_sender, _) = reply_channel::unbounded();
        let (tms_events, _) = broadcast::channel(1);
        let resources = UtxoScannerResources {
            db: db.clone(),
            output_manager_service: OutputManagerHandle::new(oms_sender, oms_events),
            transaction_service: TransactionServiceHandle::new(tms_sender, tms_events),
            one_sided_tari_address: TariAddress::default(),
            birthday_offset: 0,
            client_factory: MockClientFactory(base_node),
        };
        let shutdown = Shutdown::new();
        let (event_sender, events) = broadcast::channel(100);
        let service = UtxoScannerService::new(
            retry_limit,
            UtxoScannerMode::Scanning,
            resources,
            shutdown.to_signal(),
            60,
            event_sender,
            create_new_random_key_manager().await.unwrap(),
        );
        TestScanner {
            task: service.create_task(shutdown.to_signal()),
            events,
            db,
            _shutdown: shutdown,
        }
    }

    fn drain(events: &mut broadcast::Receiver<UtxoScannerEvent>) -> Vec<UtxoScannerEvent> {
        let mut drained = Vec::new();
        while let Ok(event) = events.try_recv() {
            drained.push(event);
        }
        drained
    }

    fn scanned_block(height: u64, header_hash: FixedHash) -> ScannedBlock {
        ScannedBlock {
            header_hash,
            height,
            timestamp: Utc::now().naive_utc(),
        }
    }

    #[test]
    fn a_birthday_after_now_is_in_the_future() {
        let now = BIRTHDAY_GENESIS_FROM_UNIX_EPOCH + 100 * 24 * 60 * 60;
        assert!(!is_birthday_in_the_future(0, now));
        assert!(!is_birthday_in_the_future(100, now));
        assert!(is_birthday_in_the_future(101, now));
        assert!(is_birthday_in_the_future(u16::MAX, now));
        assert_eq!(get_birthday_from_unix_epoch_in_seconds(100, 0), now);
    }

    #[tokio::test]
    async fn run_returns_an_error_once_the_retry_limit_is_reached() {
        let TestScanner {
            task,
            mut events,
            _shutdown,
            ..
        } = scanning_task(MockBaseNode::default(), 2).await;

        let result = timeout(Duration::from_secs(30), task.run())
            .await
            .expect("run() must stop retrying at the retry limit");

        assert!(result.is_err());
        let failures = drain(&mut events)
            .into_iter()
            .map(|event| match event {
                UtxoScannerEvent::ScanningRoundFailed {
                    num_retries,
                    retry_limit,
                    ..
                } => (num_retries, retry_limit),
                other => panic!("unexpected event {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(failures, vec![(1, 2), (2, 2)]);
    }

    #[tokio::test]
    async fn a_successful_round_publishes_progress_and_completed() {
        let tip = header_at(7);
        let base_node = MockBaseNode {
            tip: Some(tip.clone()),
            headers: HashMap::from([(7, tip.clone())]),
            ..Default::default()
        };
        let TestScanner {
            task,
            mut events,
            db,
            _shutdown,
        } = scanning_task(base_node, 2).await;
        db.save_scanned_block(scanned_block(7, tip.hash())).unwrap();

        task.run().await.unwrap();

        let events = drain(&mut events);
        assert!(
            matches!(events.as_slice(), [
                UtxoScannerEvent::Progress {
                    current_height: 7,
                    tip_height: 7,
                    ..
                },
                UtxoScannerEvent::Completed { final_height: 7, .. },
            ]),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn the_next_block_lookup_stops_stepping_back_at_height_zero() {
        let base_node = MockBaseNode {
            tip: Some(header_at(10)),
            ..Default::default()
        };
        let scanner = scanning_task(base_node.clone(), 2).await;

        let result = timeout(
            Duration::from_secs(5),
            scanner
                .task
                .determine_next_block_to_scan(&Some(scanned_block(5, FixedHash::zero())), &base_node),
        )
        .await
        .expect("the lookup must not hang once it reaches height 0");

        assert!(result.is_err());
        // Heights 6 down to 1
        assert_eq!(base_node.header_requests(), 6);
    }

    #[tokio::test]
    async fn the_next_block_lookup_steps_back_at_most_max_backtrack_headers() {
        let base_node = MockBaseNode {
            tip: Some(header_at(1_000)),
            ..Default::default()
        };
        let scanner = scanning_task(base_node.clone(), 2).await;

        let result = timeout(
            Duration::from_secs(5),
            scanner
                .task
                .determine_next_block_to_scan(&Some(scanned_block(900, FixedHash::zero())), &base_node),
        )
        .await
        .expect("the lookup must not hang");

        assert!(result.is_err());
        assert_eq!(
            base_node.header_requests(),
            usize::try_from(MAX_BACKTRACK_HEADERS).unwrap()
        );
    }

    #[tokio::test]
    async fn the_next_block_lookup_does_not_fall_back_to_genesis() {
        let base_node = MockBaseNode {
            tip: Some(header_at(10)),
            headers: HashMap::from([(0, header_at(0))]),
            ..Default::default()
        };
        let scanner = scanning_task(base_node.clone(), 2).await;

        let result = scanner
            .task
            .determine_next_block_to_scan(&Some(scanned_block(0, FixedHash::zero())), &base_node)
            .await;

        assert!(result.is_err(), "must not restart the scan from the genesis header");
        assert_eq!(base_node.header_requests(), 1);
    }

    #[test]
    fn a_further_chunk_of_the_previous_block_is_part_of_that_block() {
        let hash_a = FixedHash::from([0x11; FixedHash::byte_size()]);
        let hash_b = FixedHash::from([0x22; FixedHash::byte_size()]);
        let prev = scanned_block(10, hash_a);

        assert_eq!(
            validate_next_block_sequence(None, 0, hash_a.as_slice()).unwrap(),
            BlockSequence::NewBlock
        );
        assert_eq!(
            validate_next_block_sequence(Some(&prev), 11, hash_b.as_slice()).unwrap(),
            BlockSequence::NewBlock
        );
        assert_eq!(
            validate_next_block_sequence(Some(&prev), 10, hash_a.as_slice()).unwrap(),
            BlockSequence::SameBlock
        );

        assert!(validate_next_block_sequence(Some(&prev), 9, hash_b.as_slice()).is_err());
        assert!(validate_next_block_sequence(Some(&prev), 12, hash_b.as_slice()).is_err());
        assert!(validate_next_block_sequence(Some(&prev), 10, hash_b.as_slice()).is_err());
    }

    #[derive(Clone, Default)]
    struct ScriptedBaseNode {
        tips: Arc<tokio::sync::Mutex<std::collections::VecDeque<Result<models::TipInfoResponse, String>>>>,
        default_tip: Option<models::TipInfoResponse>,
        headers: HashMap<u64, NodeBlockHeader>,
        header_requests: Arc<AtomicUsize>,
        height_at_time_result: Option<Result<u64, String>>,
        streams: Arc<tokio::sync::Mutex<std::collections::VecDeque<Vec<SyncUtxosByBlockResponseV0>>>>,
        trigger_shutdown_after_first_page: Option<Shutdown>,
        utxos_by_block: HashMap<Vec<u8>, (u64, u64, Vec<TransactionOutput>)>,
        utxos_by_block_requests: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl BaseNodeWalletClient for ScriptedBaseNode {
        async fn get_address(&self) -> String {
            "scripted-mock".to_string()
        }

        async fn is_online(&self) -> bool {
            true
        }

        async fn get_tip_info(&self) -> Result<models::TipInfoResponse, Error> {
            if let Some(next) = self.tips.lock().await.pop_front() {
                return next.map_err(Error::msg);
            }
            self.default_tip.clone().ok_or_else(|| anyhow!("base node unreachable"))
        }

        async fn get_header_by_height(&self, height: u64) -> Result<Option<BlockHeader>, Error> {
            self.header_requests.fetch_add(1, Ordering::SeqCst);
            Ok(self.headers.get(&height).cloned().map(BlockHeader::from))
        }

        async fn get_height_at_time(&self, _epoch_time: u64) -> Result<u64, Error> {
            match &self.height_at_time_result {
                Some(Ok(h)) => Ok(*h),
                Some(Err(e)) => Err(Error::msg(e.clone())),
                None => Err(anyhow!("height_at_time not configured")),
            }
        }

        async fn get_utxos_by_block(&self, header_hash: Vec<u8>) -> Result<models::GetUtxosByBlockResponse, Error> {
            self.utxos_by_block_requests.fetch_add(1, Ordering::SeqCst);
            let (height, mined_timestamp, outputs) = self
                .utxos_by_block
                .get(&header_hash)
                .cloned()
                .ok_or_else(|| anyhow!("missing block utxos"))?;
            Ok(models::GetUtxosByBlockResponse {
                header_hash,
                height,
                outputs,
                mined_timestamp,
            })
        }

        async fn sync_utxos_by_block(
            &self,
            _start_header_hash: Vec<u8>,
            _shutdown: ShutdownSignal,
        ) -> Result<mpsc::Receiver<Result<SyncUtxosByBlockResponseV0, Error>>, Error> {
            let pages = self
                .streams
                .lock()
                .await
                .pop_front()
                .ok_or_else(|| anyhow!("no scripted sync stream remaining"))?;
            let trigger_shutdown = self.trigger_shutdown_after_first_page.clone();
            let (tx, rx) = mpsc::channel(1);
            tokio::spawn(async move {
                for (idx, page) in pages.into_iter().enumerate() {
                    if idx == 1 &&
                        let Some(sd) = trigger_shutdown.clone()
                    {
                        // Wait until page 0 has been consumed from the 1-slot channel and the scanner has processed
                        // it before firing shutdown ahead of page 1.
                        let _permit = tx.reserve().await;
                        tokio::task::yield_now().await;
                        sd.trigger();
                        break;
                    }
                    if tx.send(Ok(page)).await.is_err() {
                        break;
                    }
                }
            });
            Ok(rx)
        }

        async fn get_last_request_latency(&self) -> Option<Duration> {
            Some(Duration::from_millis(2))
        }

        async fn get_utxos_mined_info(
            &self,
            _hashes: Vec<Vec<u8>>,
            _version: u32,
        ) -> Result<GetUtxosMinedInfoResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn fetch_utxo(&self, _hash: Vec<u8>) -> Result<Option<TransactionOutput>, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn query_deleted_utxos(
            &self,
            _hashes: Vec<Vec<u8>>,
            _must_include_header: Vec<u8>,
        ) -> Result<GetUtxosDeletedInfoResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn submit_transaction(&self, _transaction: Transaction) -> Result<TxSubmissionResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn transaction_query(
            &self,
            _excess_sig_nonce: Vec<u8>,
            _excess_sig_sig: Vec<u8>,
        ) -> Result<models::TxQueryResponse, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn get_mempool_fee_per_gram_stats(&self, _count: u64) -> Result<FeePerGramStat, Error> {
            Err(anyhow!("unexpected call"))
        }

        async fn get_burn_output_proof(
            &self,
            _commitment: &CompressedCommitment,
        ) -> Result<GenerateBurnOutputProofResponse, Error> {
            Err(anyhow!("unexpected call"))
        }
    }

    #[derive(Clone)]
    struct ScriptedClientFactory(ScriptedBaseNode);

    impl HttpClientFactory for ScriptedClientFactory {
        type Client = ScriptedBaseNode;

        fn create_http_client(&self) -> Self::Client {
            self.0.clone()
        }

        fn new(_node_url: Url, _seed_url: Url) -> Self {
            Self(ScriptedBaseNode::default())
        }
    }

    struct ScriptedScanner {
        task: UtxoScannerTask<WalletSqliteDatabase, MemoryKeyManager, ScriptedClientFactory>,
        events: broadcast::Receiver<UtxoScannerEvent>,
        db: WalletDatabase<WalletSqliteDatabase>,
        reorgs: Arc<tokio::sync::Mutex<Vec<u64>>>,
        key_manager: MemoryKeyManager,
        _shutdown: Shutdown,
    }

    fn spawn_mock_oms(recoverable: Vec<(WalletOutput, TransactionOutput)>) -> OutputManagerHandle<MemoryKeyManager> {
        use futures::StreamExt;
        use tari_transaction_components::key_manager::RecoveryProvenance;

        use crate::output_manager_service::handle::{OutputManagerRequest, OutputManagerResponse, RecoveredOutput};

        let (oms_sender, mut oms_receiver) = reply_channel::unbounded();
        tokio::spawn(async move {
            while let Some(req_ctx) = oms_receiver.next().await {
                let (req, reply_tx) = req_ctx.split();
                let resp = match req {
                    OutputManagerRequest::ScanOutputs(outputs) => {
                        let matched = outputs
                            .iter()
                            .filter_map(|candidate| {
                                recoverable.iter().find_map(|(wo, to)| {
                                    (to.commitment == candidate.commitment).then(|| RecoveredOutput {
                                        output: wo.clone(),
                                        hash: candidate.hash(),
                                        provenance: RecoveryProvenance::OwnViewKey,
                                    })
                                })
                            })
                            .collect();
                        Ok(OutputManagerResponse::ScanOutputs(matched))
                    },
                    OutputManagerRequest::ScanOutputsForMultisig(_) => Ok(OutputManagerResponse::ScanOutputs(vec![])),
                    OutputManagerRequest::ScanForRecoverableOutputs(_) => {
                        Ok(OutputManagerResponse::RewoundOutputs(vec![]))
                    },
                    OutputManagerRequest::ValidateTxos => Ok(OutputManagerResponse::TxoValidationStarted(1)),
                    _ => Ok(OutputManagerResponse::ScanOutputs(vec![])),
                };
                let _ignore = reply_tx.send(resp);
            }
        });
        let (oms_events, _) = broadcast::channel(4);
        OutputManagerHandle::new(oms_sender, oms_events)
    }

    async fn scripted_scanner(
        base_node: ScriptedBaseNode,
        retry_limit: usize,
        shutdown: Shutdown,
        recoverable: Vec<(WalletOutput, TransactionOutput)>,
    ) -> ScriptedScanner {
        use futures::StreamExt;
        use tari_common_types::transaction::TxId;

        use crate::transaction_service::handle::{TransactionServiceRequest, TransactionServiceResponse};

        let db = WalletDatabase::new(
            WalletSqliteDatabase::new(
                make_wallet_database_memory_connection(),
                SafePassword::from("scripted utxo scanner passphrase"),
            )
            .unwrap(),
        );
        let key_manager = create_new_random_key_manager().await.unwrap();
        let output_manager_service = spawn_mock_oms(recoverable);

        let reorgs = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let reorgs_clone = reorgs.clone();
        let (tms_sender, mut tms_receiver) = reply_channel::unbounded();
        tokio::spawn(async move {
            let mut next_id = 1u64;
            while let Some(req_ctx) = tms_receiver.next().await {
                let (req, reply_tx) = req_ctx.split();
                let resp = match req {
                    TransactionServiceRequest::ProcessReorg { height } => {
                        reorgs_clone.lock().await.push(height);
                        Ok(TransactionServiceResponse::ReorgProcessed)
                    },
                    TransactionServiceRequest::ImportUtxoWithStatus { .. } => {
                        let id = TxId::from(next_id);
                        next_id = next_id.saturating_add(1);
                        Ok(TransactionServiceResponse::UtxoImported(id))
                    },
                    TransactionServiceRequest::ValidateTransactions => Ok(
                        TransactionServiceResponse::ValidationStarted(crate::OperationId::new_random()),
                    ),
                    TransactionServiceRequest::ReValidateRejectedTransactions => Ok(
                        TransactionServiceResponse::ValidationStarted(crate::OperationId::new_random()),
                    ),
                    _ => Ok(TransactionServiceResponse::ReorgProcessed),
                };
                let _ignore = reply_tx.send(resp);
            }
        });

        let (tms_events, _) = broadcast::channel(4);
        let resources = UtxoScannerResources {
            db: db.clone(),
            output_manager_service,
            transaction_service: TransactionServiceHandle::new(tms_sender, tms_events),
            one_sided_tari_address: TariAddress::default(),
            birthday_offset: 0,
            client_factory: ScriptedClientFactory(base_node),
        };
        let (event_sender, events) = broadcast::channel(100);
        let service = UtxoScannerService::new(
            retry_limit,
            UtxoScannerMode::Recovery,
            resources,
            shutdown.to_signal(),
            60,
            event_sender,
            key_manager.clone(),
        );
        let mut task = service.create_task(shutdown.to_signal());
        task.retry_backoff = Duration::from_millis(5);
        ScriptedScanner {
            task,
            events,
            db,
            reorgs,
            key_manager,
            _shutdown: shutdown,
        }
    }

    #[tokio::test]
    async fn zero_retry_limit_keeps_retrying_transient_failures_until_node_recovers() {
        let tip = header_at(7);
        let tip_meta = ChainMetadata::new(tip.height, tip.hash(), 0, 0, 1.into(), 0).unwrap();
        let node = ScriptedBaseNode {
            tips: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from([
                Err("transient outage 1".to_string()),
                Err("transient outage 2".to_string()),
                Ok(models::TipInfoResponse {
                    metadata: Some(tip_meta),
                    is_synced: true,
                }),
            ]))),
            headers: HashMap::from([(7, tip.clone())]),
            ..Default::default()
        };
        let mut scanner = scripted_scanner(node, 0, Shutdown::new(), vec![]).await;
        scanner.db.save_scanned_block(scanned_block(7, tip.hash())).unwrap();

        scanner
            .task
            .run()
            .await
            .expect("retry_limit == 0 must allow unlimited retries until recovery succeeds");

        let events = drain(&mut scanner.events);
        assert!(
            matches!(events.as_slice(), [
                UtxoScannerEvent::ScanningRoundFailed {
                    num_retries: 1,
                    retry_limit: 0,
                    ..
                },
                UtxoScannerEvent::ScanningRoundFailed {
                    num_retries: 2,
                    retry_limit: 0,
                    ..
                },
                UtxoScannerEvent::Progress {
                    current_height: 7,
                    tip_height: 7,
                    ..
                },
                UtxoScannerEvent::Completed { final_height: 7, .. },
            ]),
            "unexpected events: {events:?}"
        );
    }

    #[tokio::test]
    async fn missing_tip_metadata_errors_without_wiping_scanned_blocks_or_reorging_txs() {
        let h10 = header_at(10);
        let node = ScriptedBaseNode {
            default_tip: Some(models::TipInfoResponse {
                metadata: None,
                is_synced: false,
            }),
            headers: HashMap::from([(10, h10.clone())]),
            ..Default::default()
        };
        let mut scanner = scripted_scanner(node, 1, Shutdown::new(), vec![]).await;
        scanner.db.save_scanned_block(scanned_block(10, h10.hash())).unwrap();

        let res = scanner.task.attempt_sync().await;
        assert!(res.is_err(), "missing tip metadata must fail the sync attempt");
        assert_eq!(
            scanner
                .db
                .get_scanned_blocks()
                .unwrap()
                .iter()
                .map(|b| (b.height, b.header_hash))
                .collect::<Vec<_>>(),
            vec![(10, h10.hash())],
            "missing tip metadata must not wipe previously scanned blocks"
        );
        assert!(
            scanner.reorgs.lock().await.is_empty(),
            "missing tip metadata must not trigger a false genesis reorg"
        );
    }

    #[tokio::test]
    async fn transient_height_at_time_error_does_not_fall_back_to_genesis_scan() {
        let genesis = header_at(0);
        let node = ScriptedBaseNode {
            headers: HashMap::from([(0, genesis)]),
            height_at_time_result: Some(Err("transient HTTP 503".to_string())),
            ..Default::default()
        };
        let scanner = scripted_scanner(node.clone(), 1, Shutdown::new(), vec![]).await;
        scanner
            .db
            .set_master_seed(tari_common_types::seeds::cipher_seed::CipherSeed::random())
            .unwrap();

        let res = scanner.task.determine_next_block_to_scan(&None, &node).await;
        assert!(
            res.is_err(),
            "transient get_height_at_time failure must error instead of falling back to genesis"
        );
    }

    #[tokio::test]
    async fn reorg_across_sparse_pruned_gap_and_full_cache_reorg_report_ancestor_plus_one_or_zero() {
        let main_600 = header_at(600);
        let main_700 = header_at(700);
        let canonical_800 = header_at(800);
        let fork_800_hash = FixedHash::from([0xAA; FixedHash::byte_size()]);

        let node = ScriptedBaseNode {
            headers: HashMap::from([(600, main_600.clone()), (700, main_700.clone()), (800, canonical_800)]),
            ..Default::default()
        };

        // Case 1: sparse-pruned scanned_blocks [800, 700, 600] where a fork happened between 700 and 800.
        let mut scanner = scripted_scanner(node.clone(), 1, Shutdown::new(), vec![]).await;
        scanner
            .db
            .save_scanned_block(scanned_block(600, main_600.hash()))
            .unwrap();
        scanner
            .db
            .save_scanned_block(scanned_block(700, main_700.hash()))
            .unwrap();
        scanner
            .db
            .save_scanned_block(scanned_block(800, fork_800_hash))
            .unwrap();

        let ancestor = scanner
            .task
            .get_last_scanned_block(&node, 850)
            .await
            .unwrap()
            .expect("height 700 is still canonical");
        assert_eq!(ancestor.height, 700);
        assert_eq!(
            *scanner.reorgs.lock().await,
            vec![701],
            "reorg across sparse gap (700, 800] must unmine transactions from 701 upward"
        );
        assert_eq!(
            node.header_requests.load(Ordering::SeqCst),
            2,
            "must stop querying headers once common ancestor at 700 is found"
        );

        // Case 2: every cached sparse block was on the dead fork (found_scanned_block == None).
        let mut full_reorg_scanner = scripted_scanner(node.clone(), 1, Shutdown::new(), vec![]).await;
        full_reorg_scanner
            .db
            .save_scanned_block(scanned_block(800, fork_800_hash))
            .unwrap();
        let none_left = full_reorg_scanner
            .task
            .get_last_scanned_block(&node, 850)
            .await
            .unwrap();
        assert!(none_left.is_none());
        assert_eq!(
            *full_reorg_scanner.reorgs.lock().await,
            vec![0],
            "full-cache reorg with no surviving ancestor must process reorg from height 0"
        );
    }

    #[tokio::test]
    async fn shutdown_mid_multi_chunk_block_does_not_checkpoint_partial_block() {
        use tari_transaction_components::rpc::models::BlockUtxoInfo;

        let block_1 = header_at(1);
        let block_2 = header_at(2);

        // Block 1 (1 chunk) followed by Block 2 split across two pages; shutdown fires before page 2 (chunk 2 of
        // Block 2) is scanned. Block 1 must be saved, while partially scanned Block 2 must NOT be saved.
        let shutdown = Shutdown::new();
        let page_0 = SyncUtxosByBlockResponseV0 {
            blocks: vec![
                BlockUtxoInfo {
                    header_hash: block_1.hash().to_vec(),
                    height: 1,
                    outputs: vec![],
                    inputs: vec![],
                    mined_timestamp: 100,
                },
                BlockUtxoInfo {
                    header_hash: block_2.hash().to_vec(),
                    height: 2,
                    outputs: vec![],
                    inputs: vec![],
                    mined_timestamp: 200,
                },
            ],
            has_next_page: true,
            next_header_to_scan: vec![],
        };
        let page_1 = SyncUtxosByBlockResponseV0 {
            blocks: vec![BlockUtxoInfo {
                header_hash: block_2.hash().to_vec(),
                height: 2,
                outputs: vec![],
                inputs: vec![],
                mined_timestamp: 200,
            }],
            has_next_page: false,
            next_header_to_scan: vec![],
        };
        let node_shutdown = ScriptedBaseNode {
            streams: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from([vec![
                page_0, page_1,
            ]]))),
            trigger_shutdown_after_first_page: Some(shutdown.clone()),
            ..Default::default()
        };
        let mut scanner = scripted_scanner(node_shutdown.clone(), 1, shutdown, vec![]).await;
        scanner
            .task
            .scan_utxos_to_tip(&node_shutdown, block_1.hash(), 2, block_2.hash())
            .await
            .unwrap();

        let saved_heights = scanner
            .db
            .get_scanned_blocks()
            .unwrap()
            .into_iter()
            .map(|b| b.height)
            .collect::<Vec<_>>();
        assert_eq!(
            saved_heights,
            vec![1],
            "partially scanned multi-chunk Block 2 must not be persisted on shutdown"
        );
    }

    #[tokio::test]
    async fn multi_chunk_block_fetches_full_block_once_and_recovers_all_outputs() {
        use tari_transaction_components::{
            MicroMinotari,
            rpc::models::{BlockUtxoInfo, MinimalUtxoSyncInfo},
            test_helpers::{TestParams, UtxoTestParams},
            transaction_components::MemoField,
        };

        let block_2 = header_at(2);
        let km = create_new_random_key_manager().await.unwrap();
        let wo_a = TestParams::new(km.key_manager())
            .create_output(
                UtxoTestParams {
                    value: MicroMinotari::from(1_000),
                    payment_id: MemoField::new_empty(),
                    ..Default::default()
                },
                km.key_manager(),
            )
            .unwrap();
        let wo_b = TestParams::new(km.key_manager())
            .create_output(
                UtxoTestParams {
                    value: MicroMinotari::from(2_500),
                    payment_id: MemoField::new_empty(),
                    ..Default::default()
                },
                km.key_manager(),
            )
            .unwrap();
        let to_a = wo_a.to_transaction_output().unwrap();
        let to_b = wo_b.to_transaction_output().unwrap();
        let min_info = |to: &TransactionOutput| MinimalUtxoSyncInfo {
            output_hash: to.hash().to_vec(),
            commitment: to.commitment.as_bytes().to_vec(),
            encrypted_data: to.encrypted_data.as_bytes().to_vec(),
            sender_offset_public_key: to.sender_offset_public_key.to_vec(),
        };

        let multi_chunk_stream = SyncUtxosByBlockResponseV0 {
            blocks: vec![
                BlockUtxoInfo {
                    header_hash: block_2.hash().to_vec(),
                    height: 2,
                    outputs: vec![min_info(&to_a)],
                    inputs: vec![],
                    mined_timestamp: 200,
                },
                BlockUtxoInfo {
                    header_hash: block_2.hash().to_vec(),
                    height: 2,
                    outputs: vec![min_info(&to_b)],
                    inputs: vec![],
                    mined_timestamp: 200,
                },
            ],
            has_next_page: false,
            next_header_to_scan: vec![],
        };
        let node_complete = ScriptedBaseNode {
            streams: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from([vec![
                multi_chunk_stream,
            ]]))),
            utxos_by_block: HashMap::from([(block_2.hash().to_vec(), (2, 200, vec![to_a.clone(), to_b.clone()]))]),
            ..Default::default()
        };

        let mut complete_scanner = scripted_scanner(node_complete.clone(), 1, Shutdown::new(), vec![
            (wo_a, to_a),
            (wo_b, to_b),
        ])
        .await;
        complete_scanner.task.key_manager = km;

        let res = complete_scanner
            .task
            .scan_utxos_to_tip(&node_complete, block_2.hash(), 2, block_2.hash())
            .await
            .unwrap();
        assert_eq!(res.blocks_scanned, 1);
        assert_eq!(res.total_num_recovered, 2);
        assert_eq!(res.total_value_recovered, MicroMinotari::from(3_500));
        assert_eq!(
            node_complete.utxos_by_block_requests.load(Ordering::SeqCst),
            1,
            "full block UTXOs must be downloaded only once across all chunks of the same block"
        );
    }

    #[tokio::test]
    async fn cross_batch_sync_enforces_continuity_start_hash_and_non_empty_progress() {
        use tari_transaction_components::rpc::models::BlockUtxoInfo;

        let block_1 = header_at(1);
        let block_2 = header_at(2);
        let block_3 = header_at(3);

        // 1. Cross-batch height gap: batch 1 scans height 1, batch 2 skips height 2 and starts at height 3.
        let gap_node = ScriptedBaseNode {
            streams: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from([
                vec![SyncUtxosByBlockResponseV0 {
                    blocks: vec![BlockUtxoInfo {
                        header_hash: block_1.hash().to_vec(),
                        height: 1,
                        outputs: vec![],
                        inputs: vec![],
                        mined_timestamp: 100,
                    }],
                    has_next_page: false,
                    next_header_to_scan: block_3.hash().to_vec(),
                }],
                vec![SyncUtxosByBlockResponseV0 {
                    blocks: vec![BlockUtxoInfo {
                        header_hash: block_3.hash().to_vec(),
                        height: 3,
                        outputs: vec![],
                        inputs: vec![],
                        mined_timestamp: 300,
                    }],
                    has_next_page: false,
                    next_header_to_scan: vec![],
                }],
            ]))),
            ..Default::default()
        };
        let mut gap_scanner = scripted_scanner(gap_node.clone(), 1, Shutdown::new(), vec![]).await;
        assert!(
            gap_scanner
                .task
                .scan_utxos_to_tip(&gap_node, block_1.hash(), 3, block_3.hash())
                .await
                .is_err(),
            "cross-batch gap 1 -> 3 must be rejected"
        );

        // 2. Empty stream returning non-empty next_header_to_scan must error rather than spin.
        let empty_loop_node = ScriptedBaseNode {
            streams: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from([vec![
                SyncUtxosByBlockResponseV0 {
                    blocks: vec![],
                    has_next_page: false,
                    next_header_to_scan: block_1.hash().to_vec(),
                },
            ]]))),
            ..Default::default()
        };
        let mut empty_scanner = scripted_scanner(empty_loop_node.clone(), 1, Shutdown::new(), vec![]).await;
        let empty_res = timeout(
            Duration::from_millis(250),
            empty_scanner
                .task
                .scan_utxos_to_tip(&empty_loop_node, block_1.hash(), 1, block_1.hash()),
        )
        .await
        .expect("empty stream with non-empty cursor must not hang");
        assert!(empty_res.is_err());

        // 3. Mismatched start header hash on first returned block must be rejected.
        let wrong_start_node = ScriptedBaseNode {
            streams: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from([vec![
                SyncUtxosByBlockResponseV0 {
                    blocks: vec![BlockUtxoInfo {
                        header_hash: block_2.hash().to_vec(),
                        height: 1,
                        outputs: vec![],
                        inputs: vec![],
                        mined_timestamp: 100,
                    }],
                    has_next_page: false,
                    next_header_to_scan: vec![],
                },
            ]]))),
            ..Default::default()
        };
        let mut wrong_start_scanner = scripted_scanner(wrong_start_node.clone(), 1, Shutdown::new(), vec![]).await;
        assert!(
            wrong_start_scanner
                .task
                .scan_utxos_to_tip(&wrong_start_node, block_1.hash(), 1, block_1.hash())
                .await
                .is_err(),
            "mismatched initial header hash must be rejected"
        );
    }

    #[tokio::test]
    async fn cross_batch_repeated_finalized_block_and_mismatched_utxo_block_are_rejected() {
        use tari_transaction_components::{
            MicroMinotari,
            rpc::models::{BlockUtxoInfo, MinimalUtxoSyncInfo},
            test_helpers::{TestParams, UtxoTestParams},
            transaction_components::MemoField,
        };

        let block_1 = header_at(1);
        let block_2 = header_at(2);

        // 1. Batch 1 finalizes block 1 and sets next_header_to_scan back to block 1; batch 2 repeats block 1.
        let repeat_node = ScriptedBaseNode {
            streams: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from([
                vec![SyncUtxosByBlockResponseV0 {
                    blocks: vec![BlockUtxoInfo {
                        header_hash: block_1.hash().to_vec(),
                        height: 1,
                        outputs: vec![],
                        inputs: vec![],
                        mined_timestamp: 100,
                    }],
                    has_next_page: false,
                    next_header_to_scan: block_1.hash().to_vec(),
                }],
                vec![SyncUtxosByBlockResponseV0 {
                    blocks: vec![BlockUtxoInfo {
                        header_hash: block_1.hash().to_vec(),
                        height: 1,
                        outputs: vec![],
                        inputs: vec![],
                        mined_timestamp: 100,
                    }],
                    has_next_page: false,
                    next_header_to_scan: vec![],
                }],
            ]))),
            ..Default::default()
        };
        let mut repeat_scanner = scripted_scanner(repeat_node.clone(), 1, Shutdown::new(), vec![]).await;
        assert!(
            repeat_scanner
                .task
                .scan_utxos_to_tip(&repeat_node, block_1.hash(), 2, block_2.hash())
                .await
                .is_err(),
            "repeated already-finalized block across streams must be rejected"
        );

        // 2. get_utxos_by_block returning mismatched height must fail without checkpointing the block.
        let mut mismatch_scanner = scripted_scanner(ScriptedBaseNode::default(), 1, Shutdown::new(), vec![]).await;
        let km = mismatch_scanner.key_manager.clone();
        let wo = TestParams::new(km.key_manager())
            .create_output(
                UtxoTestParams {
                    value: MicroMinotari::from(1_000),
                    payment_id: MemoField::new_empty(),
                    ..Default::default()
                },
                km.key_manager(),
            )
            .unwrap();
        let to = wo.to_transaction_output().unwrap();
        let mismatch_node = ScriptedBaseNode {
            streams: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::from([vec![
                SyncUtxosByBlockResponseV0 {
                    blocks: vec![BlockUtxoInfo {
                        header_hash: block_1.hash().to_vec(),
                        height: 1,
                        outputs: vec![MinimalUtxoSyncInfo {
                            output_hash: to.hash().to_vec(),
                            commitment: to.commitment.as_bytes().to_vec(),
                            encrypted_data: to.encrypted_data.as_bytes().to_vec(),
                            sender_offset_public_key: to.sender_offset_public_key.to_vec(),
                        }],
                        inputs: vec![],
                        mined_timestamp: 100,
                    }],
                    has_next_page: false,
                    next_header_to_scan: vec![],
                },
            ]]))),
            // Wrong height (99 instead of 1) returned by get_utxos_by_block.
            utxos_by_block: HashMap::from([(block_1.hash().to_vec(), (99, 100, vec![to]))]),
            ..Default::default()
        };
        mismatch_scanner.task.key_manager = km;
        assert!(
            mismatch_scanner
                .task
                .scan_utxos_to_tip(&mismatch_node, block_1.hash(), 1, block_1.hash())
                .await
                .is_err(),
            "mismatched get_utxos_by_block height must error"
        );
        assert!(mismatch_scanner.db.get_scanned_blocks().unwrap().is_empty());
    }
}
