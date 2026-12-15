// Copyright 2025 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

use std::{
    cmp,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use log::{debug, trace};
use serde_valid::{Validate, validation};
use tari_common_types::{
    types,
    types::{FixedHash, FixedHashSizeError},
};
use tari_transaction_components::{
    rpc::{
        models,
        models::{
            BlockUtxoInfo,
            GenerateBurnOutputProofResponse,
            GetUtxosByBlockRequest,
            GetUtxosByBlockResponse,
            MinimalUtxoSyncInfo,
            SyncUtxosByBlockRequest,
            SyncUtxosByBlockResponseV0,
            SyncUtxosByBlockResponseV1,
            TipInfoResponse,
            TxLocation,
            TxQueryResponse,
            TxSubmissionRejectionReason,
        },
    },
    transaction_components::TransactionOutput,
};
use tari_utilities::{ByteArray, ByteArrayError, hex::Hex};
use thiserror::Error;

use crate::{
    base_node::{
        StateMachineHandle,
        rpc::{BaseNodeWalletQueryService, HeightAtTimeError, classify_spent_rejection, height_at_time},
        state_machine_service::states::StateInfo,
    },
    chain_storage::{BlockchainBackend, ChainStorageError, MinedInfo, async_db::AsyncBlockchainDb},
    mempool::{MempoolServiceError, TxStorageResponse, service::MempoolHandle},
};

const LOG_TARGET: &str = "c::bn::rpc::query_service";
const SYNC_UTXOS_SPEND_TIP_SAFETY_LIMIT: u64 = 1000;
const WALLET_MAX_BLOCKS_PER_REQUEST: u64 = 100;
const MAX_UTXO_CHUNK_SIZE: usize = 2000;
/// The JSON a sync response may hold, as estimated by `block_response_bound`. A response ends at the block boundary
/// before it would go over, but a first block larger than this is sent whole.
const SYNC_RESPONSE_BYTE_BUDGET: usize = 16 * 1024 * 1024;
/// v0 encodes a byte as up to 4 JSON bytes ("255,"); v1's base64 is smaller
const JSON_BYTES_PER_BYTE: usize = 4;
/// Output hash, commitment and sender offset public key
const OUTPUT_FIXED_BYTES: usize = 3 * 32;
/// An output's JSON keys, brackets and separators
const PER_OUTPUT_OVERHEAD: usize = 128;
/// An input's brackets and separator
const PER_INPUT_OVERHEAD: usize = 8;
/// A chunk's header hash (4 * 32), height and timestamp (20 digits each), keys, brackets and separator
const PER_CHUNK_OVERHEAD: usize = 256;
const BUDGET_LOG_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Error)]
pub enum Error {
    #[error("Failed to get chain metadata: {0}")]
    FailedToGetChainMetadata(#[from] ChainStorageError),
    #[error("Header not found at height: {height}")]
    HeaderNotFound { height: u64 },
    #[error("Signature conversion error: {0}")]
    SignatureConversion(ByteArrayError),
    #[error("Mempool service error: {0}")]
    MempoolService(#[from] MempoolServiceError),
    #[error("Serde validation error: {0}")]
    SerdeValidation(#[from] validation::Errors),
    #[error("Hash conversion error: {0}")]
    HashConversion(#[from] FixedHashSizeError),
    #[error("Start header hash not found")]
    StartHeaderHashNotFound,
    #[error("End header hash not found")]
    EndHeaderHashNotFound,
    #[error("Header hash not found")]
    HeaderHashNotFound,
    #[error("Start header height {start_height} cannot be greater than the end header height {end_height}")]
    HeaderHeightMismatch { start_height: u64, end_height: u64 },
    #[error("Output not found")]
    OutputNotFound,
    #[error("Burn not found")]
    BurnNotFound,
    #[error("{0}")]
    BlockBodyPruned(String),
    #[error("A general error occurred: {0}")]
    General(anyhow::Error),
}

impl Error {
    fn general(err: impl Into<anyhow::Error>) -> Self {
        Error::General(err.into())
    }
}

pub struct Service<B> {
    db: AsyncBlockchainDb<B>,
    state_machine: StateMachineHandle,
    mempool: MempoolHandle,
    max_utxo_chunk_size: usize,
    max_response_bytes: usize,
    /// When a response cut short by the byte budget was last logged, and how many were since
    budget_cuts: Mutex<(Option<Instant>, u64)>,
}

/// An upper bound on the JSON (v0 or v1) of the chunks `fetch_utxos` makes for a block with these outputs and inputs
fn block_response_bound(outputs: &[TransactionOutput], inputs: &[FixedHash], chunk_size: usize) -> usize {
    let output_bytes = outputs
        .iter()
        .map(|output| {
            OUTPUT_FIXED_BYTES
                .saturating_add(output.encrypted_data().as_bytes().len())
                .saturating_mul(JSON_BYTES_PER_BYTE)
                .saturating_add(PER_OUTPUT_OVERHEAD)
        })
        .fold(0usize, usize::saturating_add);
    let input_bytes = inputs.len().saturating_mul(
        FixedHash::byte_size()
            .saturating_mul(JSON_BYTES_PER_BYTE)
            .saturating_add(PER_INPUT_OVERHEAD),
    );
    // An empty block still gets a placeholder chunk
    let chunks = outputs
        .len()
        .div_ceil(chunk_size)
        .max(inputs.len().div_ceil(chunk_size))
        .max(1);
    output_bytes
        .saturating_add(input_bytes)
        .saturating_add(chunks.saturating_mul(PER_CHUNK_OVERHEAD))
}

impl<B: BlockchainBackend + 'static> Service<B> {
    pub fn new(db: AsyncBlockchainDb<B>, state_machine: StateMachineHandle, mempool: MempoolHandle) -> Self {
        Self {
            db,
            state_machine,
            mempool,
            max_utxo_chunk_size: MAX_UTXO_CHUNK_SIZE,
            max_response_bytes: SYNC_RESPONSE_BYTE_BUDGET,
            budget_cuts: Mutex::new((None, 0)),
        }
    }

    fn log_budget_cut(&self, height: u64) {
        let now = Instant::now();
        let mut state = self.budget_cuts.lock().unwrap_or_else(PoisonError::into_inner);
        let (last, count) = &mut *state;
        *count = count.saturating_add(1);
        if last.is_some_and(|last| now.saturating_duration_since(last) < BUDGET_LOG_INTERVAL) {
            return;
        }
        *last = Some(now);
        debug!(
            target: LOG_TARGET,
            "Sync UTXO response ended before block {height} at the byte budget ({} times)",
            std::mem::take(count)
        );
    }

    pub async fn classify_spent_rejection(
        &self,
        first_kernel_sig: Option<&types::CompressedSignature>,
    ) -> Result<TxSubmissionRejectionReason, ChainStorageError> {
        classify_spent_rejection(&self.db, first_kernel_sig).await
    }

    fn state_machine(&self) -> StateMachineHandle {
        self.state_machine.clone()
    }

    fn db(&self) -> &AsyncBlockchainDb<B> {
        &self.db
    }

    fn mempool(&self) -> MempoolHandle {
        self.mempool.clone()
    }

    async fn fetch_kernel(&self, signature: types::CompressedSignature) -> Result<TxQueryResponse, Error> {
        let db = self.db();

        match db.fetch_kernel_by_excess_sig(signature.clone()).await? {
            None => (),
            Some((_, block_hash)) => match db.fetch_header_by_block_hash(block_hash).await? {
                None => (),
                Some(header) => {
                    let response = TxQueryResponse {
                        location: TxLocation::Mined,
                        mined_header_hash: Some(block_hash.to_vec()),
                        mined_height: Some(header.height),
                        mined_timestamp: Some(header.timestamp.as_u64()),
                    };
                    return Ok(response);
                },
            },
        };

        // If not in a block then check the mempool
        let mut mempool = self.mempool();
        let mempool_response = match mempool.get_tx_state_by_excess_sig(signature.clone()).await? {
            TxStorageResponse::UnconfirmedPool => TxQueryResponse {
                location: TxLocation::InMempool,
                mined_header_hash: None,
                mined_height: None,
                mined_timestamp: None,
            },
            TxStorageResponse::ReorgPool |
            TxStorageResponse::NotStoredOrphan |
            TxStorageResponse::NotStoredTimeLocked |
            TxStorageResponse::NotStoredAlreadySpent |
            TxStorageResponse::NotStoredConsensus(_) |
            TxStorageResponse::NotStored(_) |
            TxStorageResponse::NotStoredFeeTooLow |
            TxStorageResponse::NotStoredValidatorNodeSlotTaken |
            TxStorageResponse::NotStoredMempoolPolicy(_) |
            TxStorageResponse::NotStoredAlreadyMined => TxQueryResponse {
                location: TxLocation::NotStored,
                mined_timestamp: None,
                mined_height: None,
                mined_header_hash: None,
            },
        };

        Ok(mempool_response)
    }

    async fn fetch_utxos_by_block(&self, request: GetUtxosByBlockRequest) -> Result<GetUtxosByBlockResponse, Error> {
        request.validate()?;

        let hash = request.header_hash.clone().try_into()?;

        let header = self
            .db()
            .fetch_header_by_block_hash(hash)
            .await?
            .ok_or_else(|| Error::HeaderHashNotFound)?;

        // fetch utxos
        let outputs_with_statuses = self.db.fetch_outputs_in_block_with_spend_state(hash, None).await?;

        let outputs = outputs_with_statuses
            .into_iter()
            .map(|(output, _spent)| output)
            .collect::<Vec<TransactionOutput>>();

        // if its empty, we need to send an empty vec of outputs.
        let utxo_block_response = GetUtxosByBlockResponse {
            outputs,
            height: header.height,
            header_hash: hash.to_vec(),
            mined_timestamp: header.timestamp.as_u64(),
        };

        Ok(utxo_block_response)
    }

    /// `next_header_to_scan` in the response is the hash of the first block not included in this response; empty
    /// when the response reached the tip.
    #[allow(clippy::too_many_lines)]
    async fn fetch_utxos(&self, request: SyncUtxosByBlockRequest) -> Result<SyncUtxosByBlockResponseV0, Error> {
        // validate and fetch inputs
        request.validate()?;

        let hash = request.start_header_hash.clone().try_into()?;
        let start_header = self
            .db()
            .fetch_header_by_block_hash(hash)
            .await?
            .ok_or_else(|| Error::StartHeaderHashNotFound)?;

        let tip_header = self.db.fetch_tip_header().await?;
        // we only allow wallets to ask for a max of 100 blocks at a time and we want to cache the queries to ensure
        // they are in batch of 100 and we want to ensure they request goes to the nearest 100 block height so
        // we can cache all wallet's queries. The next multiple of 100 is excluded, so a batch that ends there hands
        // the wallet a cursor back on the 100-block grid.
        let increase = (start_header.height.saturating_add(WALLET_MAX_BLOCKS_PER_REQUEST) /
            WALLET_MAX_BLOCKS_PER_REQUEST)
            .saturating_mul(WALLET_MAX_BLOCKS_PER_REQUEST);
        let end_height = cmp::min(tip_header.header().height, increase.saturating_sub(1));
        // pagination
        let start_header_height = start_header
            .height
            .saturating_add(request.page.saturating_mul(request.limit));
        if start_header_height > tip_header.header().height {
            return Err(Error::HeaderHeightMismatch {
                start_height: start_header.height,
                end_height: tip_header.header().height,
            });
        }
        let start_header = self
            .db
            .fetch_header(start_header_height)
            .await?
            .ok_or_else(|| Error::HeaderNotFound {
                height: start_header_height,
            })?;
        // fetch utxos
        let mut utxos = vec![];
        let next_page_start_height = start_header.height.saturating_add(request.limit);
        let mut current_header = start_header;
        let mut fetched_chunks = 0u64;
        let mut response_bytes = 0usize;
        let spending_end_header_hash = self
            .db
            .fetch_header(
                tip_header
                    .header()
                    .height
                    .saturating_sub(SYNC_UTXOS_SPEND_TIP_SAFETY_LIMIT),
            )
            .await?
            .ok_or_else(|| Error::HeaderNotFound {
                height: tip_header
                    .header()
                    .height
                    .saturating_sub(SYNC_UTXOS_SPEND_TIP_SAFETY_LIMIT),
            })?
            .hash();
        let next_header_to_request;
        let has_next_page;
        loop {
            let current_header_hash = current_header.hash();
            trace!(
                target: LOG_TARGET,
                "current header = {} ({})",
                current_header.height,
                current_header_hash.to_hex()
            );
            let outputs = if request.exclude_spent {
                self.db
                    .fetch_outputs_in_block_with_spend_state(current_header_hash, Some(spending_end_header_hash))
                    .await?
                    .into_iter()
                    .filter(|(_, spent)| !spent)
                    .map(|(output, _spent)| output)
                    .collect::<Vec<TransactionOutput>>()
            } else {
                self.db
                    .fetch_outputs_in_block_with_spend_state(current_header_hash, None)
                    .await?
                    .into_iter()
                    .map(|(output, _spent)| output)
                    .collect::<Vec<TransactionOutput>>()
            };
            let mut inputs = if request.exclude_inputs {
                Vec::new()
            } else {
                self.db
                    .fetch_inputs_in_block(current_header_hash)
                    .await?
                    .into_iter()
                    .map(|input| input.output_hash())
                    .collect::<Vec<FixedHash>>()
            };
            let bound = block_response_bound(&outputs, &inputs, self.max_utxo_chunk_size);
            if !utxos.is_empty() && response_bytes.saturating_add(bound) > self.max_response_bytes {
                // The next request starts at this block, like the chunk limit case below
                self.log_budget_cut(current_header.height);
                next_header_to_request = current_header_hash.to_vec();
                has_next_page = false;
                break;
            }
            response_bytes = response_bytes.saturating_add(bound);
            if outputs.is_empty() && inputs.is_empty() {
                // No outputs or inputs in this block, put empty placeholder here so wallet knows this height has been
                // scanned This can happen if all the outputs are spent and exclude_spent is true
                let block_response = BlockUtxoInfo {
                    outputs: Vec::new(),
                    inputs: Vec::new(),
                    height: current_header.height,
                    header_hash: current_header_hash.to_vec(),
                    mined_timestamp: current_header.timestamp.as_u64(),
                };
                utxos.push(block_response);
                fetched_chunks = fetched_chunks.saturating_add(1);
            }
            for output_chunk in outputs.chunks(self.max_utxo_chunk_size) {
                let inputs_to_send = if inputs.is_empty() {
                    Vec::new()
                } else {
                    let num_to_drain = inputs.len().min(self.max_utxo_chunk_size);
                    inputs.drain(..num_to_drain).map(|h| h.to_vec()).collect()
                };

                let output_block_response = BlockUtxoInfo {
                    outputs: output_chunk
                        .iter()
                        .map(|output| MinimalUtxoSyncInfo {
                            output_hash: output.hash().to_vec(),
                            commitment: output.commitment().to_vec(),
                            encrypted_data: output.encrypted_data().as_bytes().to_vec(),
                            sender_offset_public_key: output.sender_offset_public_key.to_vec(),
                        })
                        .collect(),
                    inputs: inputs_to_send,
                    height: current_header.height,
                    header_hash: current_header_hash.to_vec(),
                    mined_timestamp: current_header.timestamp.as_u64(),
                };
                utxos.push(output_block_response);
                fetched_chunks = fetched_chunks.saturating_add(1);
            }
            // We might still have inputs left to send if they are more than the outputs
            for input_chunk in inputs.chunks(self.max_utxo_chunk_size) {
                let output_block_response = BlockUtxoInfo {
                    outputs: Vec::new(),
                    inputs: input_chunk.iter().map(|h| h.to_vec()).collect::<Vec<_>>().to_vec(),
                    height: current_header.height,
                    header_hash: current_header_hash.to_vec(),
                    mined_timestamp: current_header.timestamp.as_u64(),
                };
                utxos.push(output_block_response);
                fetched_chunks = fetched_chunks.saturating_add(1);
            }

            if current_header.height >= tip_header.header().height {
                next_header_to_request = vec![];
                has_next_page = (end_height.saturating_sub(current_header.height)) > 0;
                break;
            }
            // Below the tip, so the next header exists.
            let next_height = current_header.height.saturating_add(1);
            let next_header = self
                .db
                .fetch_header(next_height)
                .await?
                .ok_or_else(|| Error::HeaderNotFound { height: next_height })?;
            if fetched_chunks > request.limit {
                // This is a special edge case, our request has reached the page limit, but we are also not done with
                // the block. We also dont want to split up the block over two requests. So we need to ensure that we
                // remove the partial block we added so that it can be requested fully in the next request. We also dont
                // want to get in a loop where the block cannot fit into the page limit, so if the block is the same as
                // the first one, we send it whole even though it exceeds the page. If not we remove it and let it be
                // sent in the next request.
                if utxos
                    .first()
                    .ok_or(Error::General(anyhow::anyhow!("No utxos founds")))? // should never happen as we always add at least one block
                    .header_hash ==
                    current_header_hash.to_vec()
                {
                    // special edge case where the first block is also the last block we can send, so we send it
                    // whole and the next request starts after it
                    next_header_to_request = next_header.hash().to_vec();
                    has_next_page = false;
                    break;
                }
                next_header_to_request = current_header_hash.to_vec();
                while !utxos.is_empty() &&
                    utxos
                        .last()
                        .ok_or(Error::General(anyhow::anyhow!("No utxos found")))? // should never happen as we always add at least one block
                        .header_hash ==
                        current_header_hash.to_vec()
                {
                    utxos.pop();
                }
                has_next_page = false;
                break;
            }
            if next_height > end_height {
                next_header_to_request = next_header.hash().to_vec();
                has_next_page = (end_height.saturating_sub(current_header.height)) > 0;
                break; // Stop if we reach the end height
            }
            current_header = next_header;

            if current_header.height == next_page_start_height {
                // we are on the limit, stop here; end_height is the last block of the batch, so there is a next
                // page if it is not past it
                next_header_to_request = current_header.hash().to_vec();
                has_next_page = end_height >= current_header.height;
                break;
            }
        }
        Ok(SyncUtxosByBlockResponseV0 {
            blocks: utxos,
            has_next_page,
            next_header_to_scan: next_header_to_request,
        })
    }
}

#[async_trait::async_trait]
impl<B: BlockchainBackend + 'static> BaseNodeWalletQueryService for Service<B> {
    type Error = Error;

    async fn get_tip_info(&self) -> Result<TipInfoResponse, Self::Error> {
        let state_machine = self.state_machine();
        let status_watch = state_machine.get_status_info_watch();
        let is_synced = match status_watch.borrow().state_info {
            StateInfo::Listening(li) => li.is_synced(),
            _ => false,
        };

        let metadata = self.db.get_chain_metadata().await?;

        Ok(TipInfoResponse {
            metadata: Some(metadata),
            is_synced,
        })
    }

    async fn get_header_by_height(&self, height: u64) -> Result<models::BlockHeader, Self::Error> {
        let result = self
            .db
            .fetch_header(height)
            .await?
            .ok_or(Error::HeaderNotFound { height })?
            .into();
        Ok(result)
    }

    async fn get_height_at_time(&self, epoch_time: u64) -> Result<u64, Self::Error> {
        trace!(target: LOG_TARGET, "requested_epoch_time: {}", epoch_time);
        height_at_time(&self.db, epoch_time).await.map_err(|e| match e {
            HeightAtTimeError::HeaderNotFound(height) => Error::HeaderNotFound { height },
            HeightAtTimeError::Storage(e) => e.into(),
        })
    }

    async fn transaction_query(
        &self,
        signature: crate::base_node::rpc::models::Signature,
    ) -> Result<TxQueryResponse, Self::Error> {
        let signature = signature.try_into().map_err(Error::SignatureConversion)?;

        let response = self.fetch_kernel(signature).await?;

        Ok(response)
    }

    async fn sync_utxos_by_block_v0(
        &self,
        request: SyncUtxosByBlockRequest,
    ) -> Result<SyncUtxosByBlockResponseV0, Self::Error> {
        self.fetch_utxos(request).await
    }

    async fn sync_utxos_by_block_v1(
        &self,
        request: SyncUtxosByBlockRequest,
    ) -> Result<SyncUtxosByBlockResponseV1, Self::Error> {
        let v1 = self.fetch_utxos(request).await?;
        Ok(v1.into())
    }

    async fn get_utxos_by_block(
        &self,
        request: GetUtxosByBlockRequest,
    ) -> Result<GetUtxosByBlockResponse, Self::Error> {
        self.fetch_utxos_by_block(request).await
    }

    async fn get_utxos_mined_info(
        &self,
        request: models::GetUtxosMinedInfoRequest,
    ) -> Result<models::GetUtxosMinedInfoResponse, Self::Error> {
        request.validate()?;

        let mut utxos = vec![];
        let mut unmined_hashes = vec![];

        let tip_header = self.db().fetch_tip_header().await?;
        for hash in request.hashes {
            let hash: types::HashOutput = hash.try_into()?;
            let mut output_entries = self.db().fetch_outputs(hash).await?;
            output_entries.sort_by_key(|o| o.mined_height);
            let output = output_entries.into_iter().next_back();
            if let Some(output) = output {
                utxos.push(models::MinedUtxoInfo {
                    utxo_hash: hash.to_vec(),
                    mined_in_hash: output.header_hash.to_vec(),
                    mined_in_height: output.mined_height,
                    mined_in_timestamp: output.mined_timestamp,
                });
            } else {
                unmined_hashes.push(hash);
            }
        }

        // Version 2: also check mempool for unmined outputs
        let mempool_utxos = if request.version >= 2 && !unmined_hashes.is_empty() {
            let mut mempool = self.mempool();
            mempool
                .filter_outputs_in_mempool(unmined_hashes)
                .await?
                .into_iter()
                .map(|h| h.to_vec())
                .collect()
        } else {
            vec![]
        };

        Ok(models::GetUtxosMinedInfoResponse {
            utxos,
            best_block_hash: tip_header.hash().to_vec(),
            best_block_height: tip_header.height(),
            mempool_utxos,
        })
    }

    async fn get_utxos_deleted_info(
        &self,
        request: models::GetUtxosDeletedInfoRequest,
    ) -> Result<models::GetUtxosDeletedInfoResponse, Self::Error> {
        request.validate()?;

        let mut utxos = vec![];

        let must_include_header = request.must_include_header.clone().try_into()?;
        if self
            .db()
            .fetch_header_by_block_hash(must_include_header)
            .await?
            .is_none()
        {
            return Err(Error::HeaderHashNotFound);
        }

        let tip_header = self.db().fetch_tip_header().await?;
        for hash in request.hashes {
            let hash = hash.try_into()?;
            let info = MinedInfo::latest(self.db().fetch_mined_info_by_output_hash(hash).await?);

            if let Some(output) = info.output {
                // is it still unspent?
                if let Some(i) = info.input {
                    utxos.push(models::DeletedUtxoInfo {
                        utxo_hash: hash.to_vec(),
                        found_in_header: Some((output.mined_height, output.header_hash.to_vec())),
                        spent_in_header: Some((i.spent_height, i.header_hash.to_vec())),
                    });
                } else {
                    utxos.push(models::DeletedUtxoInfo {
                        utxo_hash: hash.to_vec(),
                        found_in_header: Some((output.mined_height, output.header_hash.to_vec())),
                        spent_in_header: None,
                    });
                }
            } else {
                utxos.push(models::DeletedUtxoInfo {
                    utxo_hash: hash.to_vec(),
                    found_in_header: None,
                    spent_in_header: None,
                });
            }
        }

        Ok(models::GetUtxosDeletedInfoResponse {
            utxos,
            best_block_hash: tip_header.hash().to_vec(),
            best_block_height: tip_header.height(),
        })
    }

    async fn get_utxos_deleted_info_v1(
        &self,
        request: models::GetUtxosDeletedInfoRequest,
    ) -> Result<models::GetUtxosDeletedInfoResponseV1, Self::Error> {
        request.validate()?;

        let mut utxos = Vec::with_capacity(request.hashes.len());

        let must_include_header = request.must_include_header.clone().try_into()?;
        if self
            .db()
            .fetch_header_by_block_hash(must_include_header)
            .await?
            .is_none()
        {
            return Err(Error::HeaderHashNotFound);
        }

        let tip_header = self.db().fetch_tip_header().await?;
        for hash in request.hashes {
            let hash = hash.try_into()?;
            let info = MinedInfo::latest(self.db().fetch_mined_info_by_output_hash(hash).await?);

            let utxo_info = if let Some(output) = info.output {
                let input = info.input;
                models::DeletedUtxoInfoV1 {
                    utxo_hash: hash.to_vec(),
                    found_in_header: Some((output.mined_height, output.header_hash.to_vec())),
                    spent_in_header: input.as_ref().map(|i| (i.spent_height, i.header_hash.to_vec())),
                    spent_timestamp: input.as_ref().map(|i| i.spent_timestamp),
                }
            } else {
                models::DeletedUtxoInfoV1 {
                    utxo_hash: hash.to_vec(),
                    found_in_header: None,
                    spent_in_header: None,
                    spent_timestamp: None,
                }
            };
            utxos.push(utxo_info);
        }

        Ok(models::GetUtxosDeletedInfoResponseV1 {
            utxos,
            best_block_hash: tip_header.hash().to_vec(),
            best_block_height: tip_header.height(),
        })
    }

    async fn generate_burn_output_proof(
        &self,
        commitment: types::CompressedCommitment,
    ) -> Result<GenerateBurnOutputProofResponse, Self::Error> {
        let proof = self
            .db()
            .generate_burn_output_proof(commitment)
            .await
            .map_err(|err| match err {
                ChainStorageError::ValueNotFound { .. } => Error::BurnNotFound,
                ChainStorageError::BlockBodyPruned { .. } => Error::BlockBodyPruned(err.to_string()),
                err => err.into(),
            })?;
        Ok(GenerateBurnOutputProofResponse { proof })
    }

    async fn get_utxo(&self, request: models::GetUtxoRequest) -> Result<Option<TransactionOutput>, Self::Error> {
        let hash: FixedHash = request.output_hash.try_into()?;
        let outputs = self.db().fetch_outputs_with_spend_status_at_tip(vec![hash]).await?;
        let output = match outputs.first() {
            Some(Some((output, _spent))) => Some(output.clone()),
            _ => return Err(Error::OutputNotFound),
        };
        Ok(output)
    }

    async fn get_mempool_fee_per_gram_stats(&self, count: usize) -> Result<Vec<models::FeePerGramStat>, Self::Error> {
        if count > 20 {
            return Err(Error::general(anyhow::anyhow!(
                "count must be less than or equal to 20"
            )));
        }

        let metadata = self.db.get_chain_metadata().await?;
        let stats = self
            .mempool()
            .get_fee_per_gram_stats(count, metadata.best_block_height())
            .await
            .map_err(Error::general)?;

        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use tari_common::configuration::Network;
    use tari_shutdown::Shutdown;

    use super::*;
    use crate::test_helpers::blockchain::create_new_blockchain_with_network;
    fn make_state_machine_handle() -> StateMachineHandle {
        use tokio::sync::{broadcast, watch};
        let (state_tx, _state_rx) = broadcast::channel(10);
        let (_status_tx, status_rx) =
            watch::channel(crate::base_node::state_machine_service::states::StatusInfo::new());
        let shutdown = Shutdown::new();
        StateMachineHandle::new(state_tx, status_rx, shutdown.to_signal())
    }

    fn make_mempool_handle() -> MempoolHandle {
        use crate::mempool::test_utils::mock::create_mempool_service_mock;
        let (handle, _state) = create_mempool_service_mock();
        handle
    }

    async fn make_service() -> Service<crate::test_helpers::blockchain::TempDatabase> {
        let db = create_new_blockchain_with_network(Network::LocalNet);
        let adb = AsyncBlockchainDb::from(db);
        let state_machine = make_state_machine_handle();
        let mempool = make_mempool_handle();
        Service::new(adb, state_machine, mempool)
    }

    #[tokio::test]
    async fn get_utxos_mined_info_rejects_oversized_query() {
        use crate::base_node::rpc::MAX_ALLOWED_QUERY_SIZE;

        let service = make_service().await;

        // One over the limit is rejected before any db work is done
        let err = service
            .get_utxos_mined_info(models::GetUtxosMinedInfoRequest {
                hashes: vec![vec![0u8; 32]; MAX_ALLOWED_QUERY_SIZE + 1],
                version: 1,
            })
            .await
            .unwrap_err();
        match err {
            Error::SerdeValidation(_) => {},
            other => panic!("unexpected error: {other:?}"),
        }

        // Exactly at the limit is accepted
        service
            .get_utxos_mined_info(models::GetUtxosMinedInfoRequest {
                hashes: vec![vec![0u8; 32]; MAX_ALLOWED_QUERY_SIZE],
                version: 1,
            })
            .await
            .expect("query at the limit should be accepted");
    }

    #[tokio::test]
    async fn get_utxos_deleted_info_rejects_oversized_query() {
        use crate::base_node::rpc::MAX_ALLOWED_QUERY_SIZE;

        let service = make_service().await;
        let genesis = service.db().fetch_header(0).await.unwrap().unwrap();

        let oversized = || models::GetUtxosDeletedInfoRequest {
            hashes: vec![vec![0u8; 32]; MAX_ALLOWED_QUERY_SIZE + 1],
            must_include_header: genesis.hash().to_vec(),
        };

        for err in [
            service.get_utxos_deleted_info(oversized()).await.unwrap_err(),
            service.get_utxos_deleted_info_v1(oversized()).await.unwrap_err(),
        ] {
            match err {
                Error::SerdeValidation(_) => {},
                other => panic!("unexpected error: {other:?}"),
            }
        }

        // Exactly at the limit is accepted
        service
            .get_utxos_deleted_info(models::GetUtxosDeletedInfoRequest {
                hashes: vec![vec![0u8; 32]; MAX_ALLOWED_QUERY_SIZE],
                must_include_header: genesis.hash().to_vec(),
            })
            .await
            .expect("query at the limit should be accepted");
    }

    #[tokio::test]
    async fn fetch_utxos_start_header_not_found() {
        let service = make_service().await;
        let req = SyncUtxosByBlockRequest {
            start_header_hash: vec![0xAB; 32],
            limit: 4,
            page: 0,
            exclude_spent: false,
            exclude_inputs: false,
            version: 0,
        };
        let err = service.fetch_utxos(req).await.unwrap_err();
        match err {
            Error::StartHeaderHashNotFound => {},
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn fetch_utxos_header_height_mismatch() {
        let service = make_service().await;
        let genesis = service.db().fetch_header(0).await.unwrap().unwrap();
        // page * limit moves start height beyond tip (0)
        let req = SyncUtxosByBlockRequest {
            start_header_hash: genesis.hash().to_vec(),
            limit: 1,
            page: 1,
            exclude_spent: false,
            exclude_inputs: false,
            version: 0,
        };
        let err = service.fetch_utxos(req).await.unwrap_err();
        match err {
            Error::HeaderHeightMismatch { .. } => {},
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn fetch_utxos_paginates_results() {
        use crate::test_helpers::blockchain::create_main_chain;

        // Build a small chain: GB -> A -> B -> C
        let db = create_new_blockchain_with_network(Network::LocalNet);
        let (_names, chain) = create_main_chain(&db, block_specs!(["A->GB"], ["B->A"], ["C->B"], ["D->C"]));

        // Construct the service over this DB
        let adb = AsyncBlockchainDb::from(db);
        let state_machine = make_state_machine_handle();
        let mempool = make_mempool_handle();
        let service = Service::new(adb, state_machine, mempool);

        // Use genesis as the start header hash
        let genesis = service.db().fetch_header(0).await.unwrap().unwrap();
        let g_hash = genesis.hash().to_vec();

        // Page 0, limit 1: should return only A (height 1) and next header should be B
        // genesis block in local net has 0 inputs and outputs
        let resp0 = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash.clone(),
                limit: 1,
                page: 0,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos page 0 should succeed");

        assert_eq!(resp0.blocks.len(), 1, "expected exactly one block in first page");
        assert_eq!(resp0.blocks[0].height, 0, "first page should start at genesis height");

        // Expect next_header_to_scan to be the hash of block A (height 1)
        let a_hash = chain.get("A").unwrap().hash().to_vec();
        assert_eq!(resp0.next_header_to_scan, a_hash, "next header should point to A");

        // Page 1, limit 1: should return only block A (height 1) and next header should be B
        let resp1 = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash.clone(),
                limit: 1,
                page: 1,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos page 1 should succeed");

        assert_eq!(resp1.blocks.len(), 1, "expected exactly one block in second page");
        assert_eq!(resp1.blocks[0].height, 1, "second page should start at height 1 (A)");

        // Expect next_header_to_scan to be the hash of block B (height 2)
        let b_hash = chain.get("B").unwrap().hash().to_vec();
        assert_eq!(resp1.next_header_to_scan, b_hash, "next header should point to B");

        // Page 2, limit 1: should return only block B (height 2) and next header should be C
        let resp2 = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash.clone(),
                limit: 1,
                page: 2,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos page 2 should succeed");

        assert_eq!(resp2.blocks.len(), 1, "expected exactly one block in third page");
        assert_eq!(resp2.blocks[0].height, 2, "third page should start at height 2 (B)");
        let c_hash = chain.get("C").unwrap().hash().to_vec();
        assert_eq!(resp2.next_header_to_scan, c_hash, "next header should point to C");

        // Page 3, limit 1: should return only block C (height 3) and next header should be empty (tip reached)
        let resp3 = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash.clone(),
                limit: 1,
                page: 3,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos page 3 should succeed");

        assert_eq!(resp3.blocks.len(), 1, "expected exactly one block in fourth page");
        assert_eq!(resp3.blocks[0].height, 3, "fourth page should start at height 3 (C)");
        let d_hash = chain.get("D").unwrap().hash().to_vec();
        assert_eq!(resp3.next_header_to_scan, d_hash, "next header should point to D");

        // Page 4, limit 1: should return only block C (height 3) and next header should be empty (tip reached)
        let resp4 = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash.clone(),
                limit: 1,
                page: 4,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos page 3 should succeed");

        assert_eq!(resp4.blocks.len(), 1, "expected exactly one block in fourth page");
        assert_eq!(resp4.blocks[0].height, 4, "fourth page should start at height 4 (D)");
        assert!(resp4.next_header_to_scan.is_empty(), "no next header at tip");
        let resp5 = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash,
                limit: 2,
                page: 0,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos should succeed");

        assert_eq!(resp5.blocks.len(), 2, "expected 2 blocks");
        assert_eq!(resp5.blocks[0].height, 0, "Should be block (GB)");
        assert_eq!(resp5.blocks[1].height, 1, "Should be block (A)");
        let b_hash = chain.get("B").unwrap().hash().to_vec();
        assert_eq!(resp5.next_header_to_scan, b_hash, "next header should point to B");
        assert!(resp5.has_next_page, "Should have more pages");
    }

    #[tokio::test]
    async fn large_fetch_utxo_paginates_results() {
        use crate::test_helpers::blockchain::create_main_chain;

        // Build a small chain: GB -> A -> B -> C
        let db = create_new_blockchain_with_network(Network::LocalNet);
        let (_names, chain) = create_main_chain(
            &db,
            block_specs!(
                ["1->GB"],
                ["2->1"],
                ["3->2"],
                ["4->3"],
                ["5->4"],
                ["6->5"],
                ["7->6"],
                ["8->7"],
                ["9->8"],
                ["10->9"],
                ["11->10"],
                ["12->11"]
            ),
        );

        // Construct the service over this DB
        let adb = AsyncBlockchainDb::from(db);
        let state_machine = make_state_machine_handle();
        let mempool = make_mempool_handle();
        let service = Service::new(adb, state_machine, mempool);

        // Use genesis as the start header hash
        let genesis = service.db().fetch_header(0).await.unwrap().unwrap();
        let g_hash = genesis.hash().to_vec();

        let resp = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash.clone(),
                limit: 10,
                page: 0,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos should succeed");

        assert_eq!(resp.blocks.len(), 10, "expected 10 blocks");
        assert_eq!(resp.blocks[0].height, 0, "Should be block (0)");
        assert_eq!(resp.blocks[1].height, 1, "Should be block (1)");
        assert_eq!(resp.blocks[2].height, 2, "Should be block (2)");
        assert_eq!(resp.blocks[3].height, 3, "Should be block (3)");
        assert_eq!(resp.blocks[4].height, 4, "Should be block (4)");
        assert_eq!(resp.blocks[5].height, 5, "Should be block (5)");
        assert_eq!(resp.blocks[6].height, 6, "Should be block (6)");
        assert_eq!(resp.blocks[7].height, 7, "Should be block (7)");
        assert_eq!(resp.blocks[8].height, 8, "Should be block (8)");
        assert_eq!(resp.blocks[9].height, 9, "Should be block (9)");
        let next_hash = chain.get("10").unwrap().hash().to_vec();
        assert_eq!(resp.next_header_to_scan, next_hash, "next header should point to 10");
        assert!(resp.has_next_page, "Should have more pages");
        let resp = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash,
                limit: 10,
                page: 1,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos should succeed");
        assert_eq!(resp.blocks.len(), 3, "expected 3 blocks");
        assert_eq!(resp.blocks[0].height, 10, "Should be block (10)");
        assert_eq!(resp.blocks[1].height, 11, "Should be block (11)");
        assert_eq!(resp.blocks[2].height, 12, "Should be block (12)");
        assert!(resp.next_header_to_scan.is_empty(), "Should be empty");
        assert!(!resp.has_next_page, "Should not have more pages");
    }

    // this will only run and work in esmeralda
    #[cfg(tari_target_network_testnet)]
    #[tokio::test]
    async fn large_utxo_handled_correctly() {
        use crate::test_helpers::blockchain::create_main_chain;

        // Build a small chain: GB -> A -> B -> C
        let db = create_new_blockchain_with_network(Network::Esmeralda);
        let (_names, _chain) = create_main_chain(
            &db,
            block_specs!(
                ["1->GB"],
                ["2->1"],
                ["3->2"],
                ["4->3"],
                ["5->4"],
                ["6->5"],
                ["7->6"],
                ["8->7"],
                ["9->8"],
                ["10->9"],
            ),
        );

        // Construct the service over this DB
        let adb = AsyncBlockchainDb::from(db);
        let state_machine = make_state_machine_handle();
        let mempool = make_mempool_handle();
        let mut service = Service::new(adb, state_machine, mempool);
        service.max_utxo_chunk_size = 500; // set small chunk size for testing

        // Use genesis as the start header hash
        let genesis = service.db().fetch_header(0).await.unwrap().unwrap();
        let g_hash = genesis.hash().to_vec();

        let resp = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                start_header_hash: g_hash.clone(),
                limit: 5,
                page: 0,
                exclude_spent: false,
                exclude_inputs: false,
                version: 0,
            })
            .await
            .expect("fetch_utxos should succeed");

        assert_eq!(resp.blocks.len(), 5, "expected 5 blocks");
        assert_eq!(resp.blocks[0].height, 0, "Should be block (0)");
        assert_eq!(resp.blocks[1].height, 0, "Should be block (0)");
        assert_eq!(resp.blocks[2].height, 1, "Should be block (1)");
        assert_eq!(resp.blocks[3].height, 2, "Should be block (2)");
        assert_eq!(resp.blocks[4].height, 3, "Should be block (3)");
        let header_4 = service.db().fetch_header(4).await.unwrap().unwrap();
        assert_eq!(
            header_4.hash().to_vec(),
            resp.next_header_to_scan,
            "next header should point to 4"
        );
        assert!(!resp.has_next_page, "Should have no more pages");
    }

    fn sync_request(start_header_hash: Vec<u8>, limit: u64) -> SyncUtxosByBlockRequest {
        SyncUtxosByBlockRequest {
            start_header_hash,
            limit,
            page: 0,
            exclude_spent: false,
            exclude_inputs: false,
            version: 0,
        }
    }

    #[tokio::test]
    async fn oversized_first_block_cursor_points_past_it() {
        use tari_transaction_components::{tari_amount::T, test_helpers::schema_to_transaction, txn_schema};

        use crate::{consensus::BaseNodeConsensusManager, test_helpers::blockchain::TestBlockchain};

        let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
        let mut blockchain = TestBlockchain::create(rules);
        let (_, coinbase_a) = blockchain.add_next_tip(block_spec!("A")).unwrap();
        blockchain.add_next_tip(block_spec!("B")).unwrap();
        // C has one input and several outputs, so with a chunk size of 1 it does not fit a page of 1
        let schema = txn_schema!(from: vec![coinbase_a], to: vec![1 * T]);
        let (txs, _) = schema_to_transaction(&[schema], &blockchain.km);
        let txs = txs.iter().map(|t| (**t).clone()).collect();
        let (block_c, _) = blockchain.add_next_tip(block_spec!("C", transactions: txs)).unwrap();
        let num_chunks = block_c.block().body.outputs().len();
        assert!(num_chunks > 1);

        let mut service = Service::new(
            blockchain.db().clone().into(),
            make_state_machine_handle(),
            make_mempool_handle(),
        );
        service.max_utxo_chunk_size = 1;

        // C is the tip: the whole block is sent and the cursor is empty
        let resp = service
            .fetch_utxos(sync_request(block_c.hash().to_vec(), 1))
            .await
            .unwrap();
        assert_eq!(resp.blocks.len(), num_chunks);
        assert!(resp.blocks.iter().all(|b| b.height == block_c.height()));
        assert!(resp.next_header_to_scan.is_empty());
        assert!(!resp.has_next_page);

        // Below the tip: the whole block is sent and the cursor points at the next block
        let (block_d, _) = blockchain.add_next_tip(block_spec!("D")).unwrap();
        let resp = service
            .fetch_utxos(sync_request(block_c.hash().to_vec(), 1))
            .await
            .unwrap();
        assert_eq!(resp.blocks.len(), num_chunks);
        assert!(resp.blocks.iter().all(|b| b.height == block_c.height()));
        assert_eq!(resp.next_header_to_scan, block_d.hash().to_vec());
        assert!(!resp.has_next_page);

        let resp = service
            .fetch_utxos(sync_request(resp.next_header_to_scan, 1))
            .await
            .unwrap();
        assert_eq!(resp.blocks[0].height, block_d.height());
    }

    #[tokio::test]
    async fn batch_ends_before_next_multiple_of_100() {
        use crate::{consensus::BaseNodeConsensusManager, test_helpers::blockchain::TestBlockchain};

        let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
        let mut blockchain = TestBlockchain::create(rules);
        // Tip exactly on the 100-block grid
        for i in 1..=WALLET_MAX_BLOCKS_PER_REQUEST {
            let name: &'static str = Box::leak(i.to_string().into_boxed_str());
            blockchain.add_next_tip(block_spec!(name)).unwrap();
        }
        let service = Service::new(
            blockchain.db().clone().into(),
            make_state_machine_handle(),
            make_mempool_handle(),
        );
        let header_hash = |height| blockchain.db().fetch_header(height).unwrap().unwrap().hash().to_vec();
        let hash_100 = header_hash(100);

        // Aligned start: the last page of the batch ends at 99 and points at 100
        let resp = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                page: 3,
                ..sync_request(header_hash(0), 25)
            })
            .await
            .unwrap();
        assert_eq!(resp.blocks.first().unwrap().height, 75);
        assert_eq!(resp.blocks.last().unwrap().height, 99);
        assert_eq!(resp.next_header_to_scan, hash_100);
        assert!(!resp.has_next_page);

        // Unaligned start: the batch also ends at 99 and points at 100
        let resp = service.fetch_utxos(sync_request(header_hash(95), 25)).await.unwrap();
        assert_eq!(resp.blocks.first().unwrap().height, 95);
        assert_eq!(resp.blocks.last().unwrap().height, 99);
        assert_eq!(resp.next_header_to_scan, hash_100);
        assert!(!resp.has_next_page);

        // A page that stops just before the last block of the batch still has a next page
        let resp = service.fetch_utxos(sync_request(header_hash(74), 25)).await.unwrap();
        assert_eq!(resp.blocks.first().unwrap().height, 74);
        assert_eq!(resp.blocks.last().unwrap().height, 98);
        assert_eq!(resp.next_header_to_scan, header_hash(99));
        assert!(resp.has_next_page);
        let resp = service
            .fetch_utxos(SyncUtxosByBlockRequest {
                page: 1,
                ..sync_request(header_hash(74), 25)
            })
            .await
            .unwrap();
        assert_eq!(resp.blocks.len(), 1);
        assert_eq!(resp.blocks[0].height, 99);
        assert_eq!(resp.next_header_to_scan, hash_100);
        assert!(!resp.has_next_page);

        // From the cursor the tip is reached and the cursor is empty
        let resp = service.fetch_utxos(sync_request(hash_100, 25)).await.unwrap();
        assert_eq!(resp.blocks.len(), 1);
        assert_eq!(resp.blocks[0].height, 100);
        assert!(resp.next_header_to_scan.is_empty());
        assert!(!resp.has_next_page);
    }

    #[tokio::test]
    async fn duplicate_output_deleted_queries_ignore_previous_lifecycle() {
        let (chain, ..) = crate::validation::block_body::test::duplicate_output_chain();
        let spent = chain.get_block_and_smt_by_name("3").unwrap();
        let remined = chain.get_block_and_smt_by_name("4").unwrap();
        let hash = spent.block().body.inputs()[0].output_hash();
        let service = Service::new(
            chain.db().clone().into(),
            make_state_machine_handle(),
            make_mempool_handle(),
        );
        let request = || models::GetUtxosDeletedInfoRequest {
            hashes: vec![hash.to_vec()],
            must_include_header: remined.hash().to_vec(),
        };
        let response = service.get_utxos_deleted_info(request()).await.unwrap();
        assert_eq!(response.utxos[0].found_in_header.as_ref().unwrap().0, remined.height());
        assert_eq!(response.utxos[0].spent_in_header, None);
        let response = service.get_utxos_deleted_info_v1(request()).await.unwrap();
        assert_eq!(response.utxos[0].found_in_header.as_ref().unwrap().0, remined.height());
        assert_eq!(response.utxos[0].spent_in_header, None);
        assert_eq!(response.utxos[0].spent_timestamp, None);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn empty_block_placeholders_count_towards_page_chunk_limit_across_batches() {
        use tari_common_types::types::{
            CompressedCommitment,
            CompressedPublicKey,
            CompressedSignature,
            PrivateKey,
            UncompressedPublicKey,
        };
        use tari_crypto::keys::{PublicKey as _, SecretKey as _};
        use tari_transaction_components::{
            test_helpers::schema_to_transaction,
            transaction_components::{KernelBuilder, KernelFeatures, RangeProofType, Transaction},
            txn_schema,
        };

        use crate::test_helpers::{
            BlockSpec,
            BlockSpecs,
            blockchain::{TestBlockchain, create_custom_blockchain},
            create_consensus_rules,
        };

        let rules = create_consensus_rules();
        let mut blockchain = TestBlockchain::new(create_custom_blockchain(rules.clone()), rules)
            .with_coinbase_range_proof_type(RangeProofType::RevealedValue);

        let (_, coinbase_1) = blockchain.add_next_tip(block_spec!("B1", parent: "GB")).unwrap();
        let (txs, _) = schema_to_transaction(
            &[txn_schema!(from: vec![coinbase_1], to: vec![1_000.into(), 2_000.into()])],
            &blockchain.km,
        );
        let two_output_txs = txs.into_iter().map(|t| (*t).clone()).collect::<Vec<_>>();

        let kernel_only_tx = || {
            let sk = PrivateKey::random(&mut rand::rng());
            let nonce_sk = PrivateKey::random(&mut rand::rng());
            let excess = CompressedCommitment::from_public_key(UncompressedPublicKey::from_secret_key(&sk));
            let sig = CompressedSignature::new(CompressedPublicKey::from_secret_key(&nonce_sk), sk);
            let kernel = KernelBuilder::new()
                .with_fee(0.into())
                .with_features(KernelFeatures::empty())
                .with_lock_height(0)
                .with_excess(&excess)
                .with_signature(sig)
                .build()
                .unwrap();
            Transaction::new(
                vec![],
                vec![],
                vec![kernel],
                PrivateKey::default(),
                PrivateKey::default(),
            )
        };

        let mut specs = Vec::with_capacity(114);
        for i in 2..=115u64 {
            let name = format!("B{}->B{}", i, i - 1);
            let mut builder = BlockSpec::builder().with_name(Box::leak(name.into_boxed_str()));
            match i {
                10..=15 => {
                    builder = builder.skip_coinbase().with_transactions(vec![kernel_only_tx()]);
                },
                31 => {
                    // Block 31 has its coinbase + 2 transaction outputs (3 outputs -> 2 chunks when max_utxo_chunk_size
                    // = 2). Starting at height 7 with limit = 25, blocks 7..=30 (including 6 empty
                    // blocks 10..=15) consume 24 chunks; block 31 adds 2 chunks -> 26 > 25, so block 31
                    // is deferred to the next cursor.
                    builder = builder.with_transactions(two_output_txs.clone());
                },
                _ => {},
            }
            specs.push(builder.finish());
        }
        blockchain.append_chain(BlockSpecs::from(specs)).unwrap();

        let adb = AsyncBlockchainDb::from(blockchain.db().clone());
        let mut service = Service::new(adb, make_state_machine_handle(), make_mempool_handle());
        service.max_utxo_chunk_size = 2;

        let start_height = 7u64;
        let tip_height = 115u64;
        let limit = 25u64;
        let mut start_header_hash = service
            .db()
            .fetch_header(start_height)
            .await
            .unwrap()
            .unwrap()
            .hash()
            .to_vec();

        let mut visited_heights = Vec::new();
        let mut first_page_heights = Vec::new();
        while !start_header_hash.is_empty() {
            let mut page = 0u64;
            let mut has_next_page = true;
            let mut next_round_hash = Vec::new();
            while has_next_page {
                let resp = service
                    .fetch_utxos(SyncUtxosByBlockRequest {
                        start_header_hash: start_header_hash.clone(),
                        limit,
                        page,
                        exclude_spent: false,
                        exclude_inputs: false,
                        version: 0,
                    })
                    .await
                    .unwrap();
                assert!(!resp.blocks.is_empty(), "non-empty page expected");
                if first_page_heights.is_empty() {
                    for b in resp.blocks.iter().filter(|b| (10..=15).contains(&b.height)) {
                        assert!(b.outputs.is_empty() && b.inputs.is_empty());
                    }
                    first_page_heights = resp.blocks.iter().map(|b| b.height).collect();
                }

                // Collect unique block heights within this response (a multi-chunk block shares a height within a
                // single response, never across separate responses).
                let mut response_heights = Vec::new();
                for block in &resp.blocks {
                    if let Some(&last_in_resp) = response_heights.last() {
                        assert!(
                            block.height == last_in_resp || block.height == last_in_resp + 1,
                            "non-consecutive height within response: {last_in_resp} followed by {}",
                            block.height
                        );
                        if block.height != last_in_resp {
                            response_heights.push(block.height);
                        }
                    } else {
                        response_heights.push(block.height);
                    }
                }
                if let Some(&prev) = visited_heights.last() {
                    assert_eq!(
                        response_heights[0],
                        prev + 1,
                        "next response must start strictly at {} after {prev}, got {}",
                        prev + 1,
                        response_heights[0]
                    );
                }
                visited_heights.extend(response_heights);

                has_next_page = resp.has_next_page;
                next_round_hash = resp.next_header_to_scan;
                if has_next_page {
                    page += 1;
                }
            }
            start_header_hash = next_round_hash;
        }

        assert_eq!(first_page_heights, (7..=30).collect::<Vec<u64>>());
        assert_eq!(visited_heights, (start_height..=tip_height).collect::<Vec<u64>>());
    }

    /// The chunks `fetch_utxos` makes for a block with these outputs and this many inputs, with every byte 255 (the
    /// longest v0 JSON) and the largest numbers
    fn worst_case_chunks(outputs: &[TransactionOutput], inputs: usize, chunk_size: usize) -> Vec<BlockUtxoInfo> {
        let chunks = outputs
            .len()
            .div_ceil(chunk_size)
            .max(inputs.div_ceil(chunk_size))
            .max(1);
        (0..chunks)
            .map(|i| BlockUtxoInfo {
                header_hash: vec![255; 32],
                height: u64::MAX,
                outputs: outputs
                    .iter()
                    .skip(i.saturating_mul(chunk_size))
                    .take(chunk_size)
                    .map(|output| MinimalUtxoSyncInfo {
                        output_hash: vec![255; 32],
                        commitment: vec![255; 32],
                        encrypted_data: vec![255; output.encrypted_data().as_bytes().len()],
                        sender_offset_public_key: vec![255; 32],
                    })
                    .collect(),
                inputs: vec![vec![255; 32]; inputs.saturating_sub(i.saturating_mul(chunk_size)).min(chunk_size)],
                mined_timestamp: u64::MAX,
            })
            .collect()
    }

    #[test]
    fn block_response_bound_covers_the_json() {
        use tari_transaction_components::transaction_components::encrypted_data::{
            EncryptedData,
            MAX_ENCRYPTED_DATA_SIZE,
        };

        let max_data_output = TransactionOutput {
            encrypted_data: EncryptedData::from_bytes(&[255; MAX_ENCRYPTED_DATA_SIZE]).unwrap(),
            ..Default::default()
        };
        let cases = [
            (vec![], 0, MAX_UTXO_CHUNK_SIZE),
            (
                vec![TransactionOutput::default(); 2 * MAX_UTXO_CHUNK_SIZE + 1],
                0,
                MAX_UTXO_CHUNK_SIZE,
            ),
            (vec![], 3 * MAX_UTXO_CHUNK_SIZE, MAX_UTXO_CHUNK_SIZE),
            (
                vec![max_data_output.clone(); 2 * MAX_UTXO_CHUNK_SIZE],
                5,
                MAX_UTXO_CHUNK_SIZE,
            ),
            (vec![max_data_output; 3], 5, 1),
        ];
        for (outputs, inputs, chunk_size) in cases {
            let bound = block_response_bound(&outputs, &vec![FixedHash::zero(); inputs], chunk_size);
            let v0 = SyncUtxosByBlockResponseV0 {
                blocks: worst_case_chunks(&outputs, inputs, chunk_size),
                has_next_page: false,
                next_header_to_scan: vec![],
            };
            let v0_len = serde_json::to_vec(&v0.blocks).unwrap().len();
            let v1_len = serde_json::to_vec(&SyncUtxosByBlockResponseV1::from(v0).blocks)
                .unwrap()
                .len();
            assert!(
                bound >= v0_len,
                "{} outputs, {inputs} inputs: {bound} < {v0_len}",
                outputs.len()
            );
            assert!(
                bound >= v1_len,
                "{} outputs, {inputs} inputs: {bound} < {v1_len}",
                outputs.len()
            );
        }
    }

    /// Bounds of the blocks at these heights, as `fetch_utxos` computes them
    fn block_bounds(blockchain: &crate::test_helpers::blockchain::TestBlockchain, heights: &[u64]) -> Vec<usize> {
        heights
            .iter()
            .map(|height| {
                let block = blockchain.db().fetch_block(*height, true).unwrap();
                let body = &block.block().body;
                let inputs = body
                    .inputs()
                    .iter()
                    .map(|input| input.output_hash())
                    .collect::<Vec<_>>();
                block_response_bound(body.outputs(), &inputs, MAX_UTXO_CHUNK_SIZE)
            })
            .collect()
    }

    async fn fetch(
        service: &Service<crate::test_helpers::blockchain::TempDatabase>,
        start: Vec<u8>,
    ) -> SyncUtxosByBlockResponseV0 {
        service.fetch_utxos(sync_request(start, 100)).await.unwrap()
    }

    #[tokio::test]
    async fn byte_budget_ends_the_response_at_a_block_boundary() {
        use tari_transaction_components::{tari_amount::T, test_helpers::schema_to_transaction, txn_schema};

        use crate::{consensus::BaseNodeConsensusManager, test_helpers::blockchain::TestBlockchain};

        let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
        let mut blockchain = TestBlockchain::create(rules);
        let (block_a, coinbase_a) = blockchain.add_next_tip(block_spec!("A")).unwrap();
        blockchain.add_next_tip(block_spec!("B")).unwrap();
        // C has an input and several outputs
        let schema = txn_schema!(from: vec![coinbase_a], to: vec![1 * T, 1 * T]);
        let (txs, _) = schema_to_transaction(&[schema], &blockchain.km);
        let txs = txs.iter().map(|t| (**t).clone()).collect();
        let (block_c, _) = blockchain.add_next_tip(block_spec!("C", transactions: txs)).unwrap();
        blockchain.add_next_tip(block_spec!("D")).unwrap();
        let bounds = block_bounds(&blockchain, &[1, 2, 3, 4]);

        let mut service = Service::new(
            blockchain.db().clone().into(),
            make_state_machine_handle(),
            make_mempool_handle(),
        );

        // Everything fits
        let resp = fetch(&service, block_a.hash().to_vec()).await;
        let heights = resp.blocks.iter().map(|b| b.height).collect::<Vec<_>>();
        assert_eq!(heights.first(), Some(&1));
        assert_eq!(heights.last(), Some(&4));
        assert!(resp.next_header_to_scan.is_empty());

        // C does not fit after A and B: the response ends before it and the next one starts at it
        service.max_response_bytes = bounds[0] + bounds[1] + bounds[2] - 1;
        let resp = fetch(&service, block_a.hash().to_vec()).await;
        assert!(resp.blocks.iter().all(|b| b.height <= 2), "no part of C is sent");
        assert_eq!(resp.blocks.last().unwrap().height, 2);
        assert_eq!(resp.next_header_to_scan, block_c.hash().to_vec());
        assert!(!resp.has_next_page);
        let mut heights = resp.blocks.iter().map(|b| b.height).collect::<Vec<_>>();

        // The next request carries on from C with no gap or repeat
        let resp = fetch(&service, resp.next_header_to_scan).await;
        heights.extend(resp.blocks.iter().map(|b| b.height));
        heights.dedup();
        assert_eq!(heights, vec![1, 2, 3, 4]);
        assert!(resp.next_header_to_scan.is_empty());
        assert_eq!(resp.blocks.first().unwrap().height, 3);
        assert_eq!(
            resp.blocks.iter().filter(|b| b.height == 3).count(),
            fetch(&service, block_c.hash().to_vec())
                .await
                .blocks
                .iter()
                .filter(|b| b.height == 3)
                .count()
        );

        // A first block over the budget is sent whole
        service.max_response_bytes = 1;
        let resp = fetch(&service, block_c.hash().to_vec()).await;
        assert!(resp.blocks.iter().all(|b| b.height == 3));
        let outputs: usize = resp.blocks.iter().map(|b| b.outputs.len()).sum();
        assert_eq!(outputs, block_c.block().body.outputs().len());
        assert_eq!(
            resp.next_header_to_scan,
            blockchain.db().fetch_header(4).unwrap().unwrap().hash().to_vec()
        );
        assert!(!resp.has_next_page);
    }

    #[tokio::test]
    async fn get_utxo_rejects_invalid_hash_length() {
        let service = make_service().await;

        for invalid_hash in [vec![], vec![0u8; 31], vec![0u8; 33]] {
            let err = service
                .get_utxo(models::GetUtxoRequest {
                    output_hash: invalid_hash,
                })
                .await
                .unwrap_err();
            match err {
                Error::HashConversion(_) => {},
                other => panic!("unexpected error: {other:?}"),
            }
        }
    }
}
