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
    cmp,
    convert::{TryFrom, TryInto},
    str::FromStr,
    sync::Arc,
};

use borsh::{BorshDeserialize, BorshSerialize};
use chrono::Utc;
use either::Either;
use futures::{SinkExt, channel::mpsc};
use log::*;
use minotari_app_grpc::{
    conversions::{
        aggregate_body::{check_body_counts, check_body_size},
        transaction_output::grpc_output_with_payref,
    },
    tari_rpc::{
        self,
        CalcType,
        ReadinessStatus,
        Sorting,
        readiness_status::{State as ReadinessState, Status as ReadinessStatusEnum},
    },
};
use tari_common_types::{
    epoch::VnEpoch,
    payment_reference::generate_payment_reference,
    tari_address::TariAddress,
    types::{
        CompressedCommitment,
        CompressedPublicKey,
        CompressedSignature,
        FixedHash,
        UncompressedCommitment,
        UncompressedPublicKey,
        UncompressedSignature,
    },
};
use tari_comms::{Bytes, CommsNode};
use tari_core::{
    base_node::{
        LocalNodeCommsInterface,
        StateMachineHandle,
        comms_interface::CommsInterfaceError,
        state_machine_service::states::StateInfo,
        tari_pulse_service::TariPulseHandle,
    },
    chain_storage::{ChainStorageError, ValidatorNodeRegistrationInfo, adjusted_target_difficulties_in_range},
    consensus::{BaseNodeConsensusManager, TokenValuesAtHeight},
    iterators::NonOverlappingIntegerPairIter,
    mempool::{TxStorageResponse, service::LocalMempoolService},
    proof_of_work::{AdjustedTarget, MAX_BACKOFF_RUN_LOOKBACK},
    validation::tari_rx_vm_key_height,
};
use tari_node_components::blocks::{Block, BlockHeader, NewBlockTemplate};
use tari_p2p::{auto_update::SoftwareUpdaterHandle, services::liveness::LivenessHandle};
use tari_transaction_components::{
    consensus::{ConsensusConstants, NetworkConsensus},
    generate_coinbase_with_wallet_output,
    key_manager::{KeyManager, TariKeyId, TransactionKeyManagerInterface, TxoStage},
    rpc::MAX_ALLOWED_QUERY_SIZE,
    tari_proof_of_work::{Difficulty, PowAlgorithm},
    transaction_components::{
        CoinBaseExtra,
        KernelBuilder,
        RangeProofType,
        Transaction,
        TransactionKernel,
        TransactionKernelVersion,
        memo_field::{MemoField, TxType},
    },
    validate_coinbase_request,
};
use tari_utilities::{ByteArray, hex::Hex, message_format::MessageFormat};
use tokio::{sync::Semaphore, task};
use tonic::{Request, Response, Status};

use crate::{
    BaseNodeConfig,
    builder::BaseNodeContext,
    grpc::{
        blocks::{
            GET_BLOCKS_CHANNEL_SIZE,
            GET_BLOCKS_MAX_CONCURRENT_STREAMS,
            GET_BLOCKS_PAGE_SIZE,
            GetBlocksStream,
            WarnLimiter,
            block_fees,
            block_heights,
            block_size,
            display_client_addr,
            get_blocks_channel,
            height_pages,
            resolve_requested_heights,
            stream_blocks,
            try_reserve_get_blocks_slot,
        },
        data_cache::DataCache,
        hash_rate::{HashRateMovingAverage, NANOS_PER_UNIT, display_u_decimal_value},
        helpers::{mean, median},
    },
    grpc_method::GrpcMethod,
};

const LOG_TARGET: &str = "minotari::base_node::grpc";
const GET_TOKENS_IN_CIRCULATION_MAX_HEIGHTS: usize = 1_000_000;
const GET_TOKENS_IN_CIRCULATION_CHANNEL_SIZE: usize = 1_000;
// The maximum number of difficulty ints that can be requested at a time. These will be streamed to the
// client, so memory is not really a concern here, but a malicious client could request a large
// number here to keep the node busy
const GET_DIFFICULTY_MAX_HEIGHTS: u64 = 10_000;
const GET_DIFFICULTY_PAGE_SIZE: usize = 1_000;
// The maximum number of headers a client can request at a time. If the client requests more than
// this, this is the maximum that will be returned.
const LIST_HEADERS_MAX_NUM_HEADERS: u64 = 10_000;
// The number of headers to request via the local interface at a time. These are then streamed to
// client.
const LIST_HEADERS_PAGE_SIZE: usize = 10;
// The `num_headers` value if none is provided.
const LIST_HEADERS_DEFAULT_NUM_HEADERS: u64 = 10;

const BLOCK_TIMING_MAX_BLOCKS: u64 = 10_000;
/// The maximum number of full blocks one GetBlockSize/GetBlockFees request loads into memory.
const BLOCK_GROUP_MAX_BLOCKS: u64 = 1_000;
/// The maximum number of blocks one GetSideChainUtxos request may scan.
const GET_SIDE_CHAIN_UTXOS_MAX_BLOCKS: u64 = 1_000;

const MINING_METHODS: &[GrpcMethod] = &[
    GrpcMethod::GetVersion,
    GrpcMethod::GetNewBlockTemplate,
    GrpcMethod::GetNewBlockWithCoinbases,
    GrpcMethod::GetNewBlockTemplateWithCoinbases,
    GrpcMethod::GetNewBlock,
    GrpcMethod::GetNewBlockBlob,
    GrpcMethod::GetNetworkDifficulty,
    GrpcMethod::GetNetworkState,
    GrpcMethod::SubmitBlock,
    GrpcMethod::SubmitBlockBlob,
    GrpcMethod::GetTipInfo,
    GrpcMethod::Identify,
    GrpcMethod::GetSyncProgress,
];

const SECOND_LAYER_METHODS: &[GrpcMethod] = &[
    GrpcMethod::GetVersion,
    GrpcMethod::GetConstants,
    GrpcMethod::GetMempoolTransactions,
    GrpcMethod::GetMempoolStats,
    GrpcMethod::ListHeaders,
    GrpcMethod::GetTipInfo,
    GrpcMethod::GetActiveValidatorNodes,
    GrpcMethod::GetValidatorNodeChanges,
    GrpcMethod::GetShardKey,
    GrpcMethod::GetHeaderByHash,
    GrpcMethod::GetSideChainUtxos,
];

fn enabled_grpc_methods_log_lines(config: &BaseNodeConfig) -> Vec<String> {
    let mut enabled: Vec<GrpcMethod> = Vec::new();
    for &method in config.grpc_server_allow_methods.as_slice() {
        if method != GrpcMethod::GetTemplateRegistrations && !enabled.contains(&method) {
            enabled.push(method);
        }
    }
    if config.mining_enabled {
        for &method in MINING_METHODS {
            if !enabled.contains(&method) {
                enabled.push(method);
            }
        }
    }
    if config.second_layer_grpc_enabled {
        for &method in SECOND_LAYER_METHODS {
            if !enabled.contains(&method) {
                enabled.push(method);
            }
        }
    }

    let mut lines = vec![format!("Enabled gRPC methods: {enabled:?}")];
    if config.mining_enabled {
        lines.push(format!("gRPC methods enabled by `mining_enabled`: {MINING_METHODS:?}"));
    }
    if config.second_layer_grpc_enabled {
        lines.push(format!(
            "gRPC methods enabled by `second_layer_grpc_enabled`: {SECOND_LAYER_METHODS:?}"
        ));
    }
    lines
}

fn log_enabled_grpc_methods(config: &BaseNodeConfig) {
    for line in enabled_grpc_methods_log_lines(config) {
        info!(target: LOG_TARGET, "{line}");
    }
}

pub struct BaseNodeGrpcServer {
    node_service: LocalNodeCommsInterface,
    mempool_service: LocalMempoolService,
    network: NetworkConsensus,
    state_machine_handle: StateMachineHandle,
    consensus_rules: BaseNodeConsensusManager,
    software_updater: SoftwareUpdaterHandle,
    comms: CommsNode,
    liveness: LivenessHandle,
    report_grpc_error: bool,
    /// `None` when the Tari Pulse service is disabled; consumers fall back to an inert healthy state.
    tari_pulse: Option<TariPulseHandle>,
    config: BaseNodeConfig,
    data_cache: DataCache,
    /// One permit per GetBlocks stream that may be served at once
    get_blocks_slots: Arc<Semaphore>,
    /// Limits the warnings about GetBlocks requests rejected because every stream slot is taken
    get_blocks_rejected_warnings: WarnLimiter,
    /// Limits the warnings about GetBlocks streams cut off because their client did not read
    get_blocks_cut_off_warnings: Arc<WarnLimiter>,
}

impl BaseNodeGrpcServer {
    pub fn from_base_node_context(ctx: &BaseNodeContext, config: BaseNodeConfig) -> Self {
        if config.grpc_enabled {
            log_enabled_grpc_methods(&config);
        }
        Self {
            node_service: ctx.local_node(),
            mempool_service: ctx.local_mempool(),
            network: ctx.network().into(),
            state_machine_handle: ctx.state_machine(),
            consensus_rules: ctx.consensus_rules().clone(),
            software_updater: ctx.software_updater(),
            comms: ctx.base_node_comms().clone(),
            liveness: ctx.liveness(),
            report_grpc_error: ctx.get_report_grpc_error(),
            tari_pulse: ctx.tari_pulse(),
            config,
            data_cache: DataCache::new(),
            get_blocks_slots: Arc::new(Semaphore::new(GET_BLOCKS_MAX_CONCURRENT_STREAMS)),
            get_blocks_rejected_warnings: WarnLimiter::default(),
            get_blocks_cut_off_warnings: Arc::default(),
        }
    }

    pub fn report_error_flag(&self) -> bool {
        self.report_grpc_error
    }

    fn is_method_enabled(&self, grpc_method: GrpcMethod) -> bool {
        if self.config.mining_enabled && MINING_METHODS.contains(&grpc_method) {
            return true;
        }
        if self.config.second_layer_grpc_enabled && SECOND_LAYER_METHODS.contains(&grpc_method) {
            return true;
        }
        self.config.grpc_server_allow_methods.contains(&grpc_method)
    }

    #[allow(clippy::result_large_err)]
    fn check_method_enabled(&self, method: GrpcMethod) -> Result<(), Status> {
        if !self.is_method_enabled(method) {
            warn!(
                target: LOG_TARGET,
                "`{method}` method called but it is not allowed. Allow it in the config file or start the node with a \
                different set of CLI options"
            );
            return Err(Status::permission_denied(format!(
                "`{method}` method not made available"
            )));
        }
        Ok(())
    }
}

/// Parse and check every coinbase entry before anything is built, with the same check the coinbase builder makes, so
/// one bad entry is reported by its index rather than failing deep inside the build.
fn coinbase_target_addresses(
    coinbases: &[tari_rpc::NewBlockCoinbase],
    consensus_constants: &ConsensusConstants,
) -> Result<Vec<TariAddress>, Status> {
    let mut addresses = Vec::with_capacity(coinbases.len());
    for (index, coinbase) in coinbases.iter().enumerate() {
        let address = TariAddress::from_str(&coinbase.address)
            .map_err(|e| Status::invalid_argument(format!("Coinbase {index} has an invalid address: {e}")))?;
        let extra = CoinBaseExtra::try_from(coinbase.coinbase_extra.clone())
            .map_err(|e| Status::invalid_argument(format!("Coinbase {index} has an invalid coinbase extra: {e}")))?;
        validate_coinbase_request(&address, &extra, consensus_constants)
            .map_err(|e| Status::invalid_argument(format!("Coinbase {index}: {e}")))?;
        addresses.push(address);
    }
    Ok(addresses)
}

pub fn obscure_error_if_true(report: bool, status: Status) -> Status {
    if report {
        status
    } else {
        warn!(target: LOG_TARGET, "Obscured status error: {status}");
        Status::new(status.code(), "Error has occurred. Details are obscured.")
    }
}

/// Normalises a block submitted through any node entry point by round-tripping it through the P2P protobuf
/// conversion (`Block` <-> `tari_core::proto::core::Block`), i.e. the conversion that blocks received from peers are
/// decoded with.
///
/// The P2P conversion is the canonical decode-time validator for every submission entry point (gRPC `submit_block`,
/// gRPC `submit_block_blob`): it enforces the invariants of every block component that a peer's block is held to, so
/// no entry point can hand the node a block that a peer could not have sent. On every value that
/// `minotari_app_grpc/tests/decoder_parity.rs` samples, the gRPC conversions (`minotari_app_grpc::conversions`), serde
/// and borsh make the same accept or reject decision as the P2P conversion; the round-trip keeps that true for fields
/// those tests do not sample, and it resets the compact input version, which serde and borsh carry but neither
/// protobuf family does.
///
/// The round-trip does not alter a valid block. Every header field survives (`block_output_mr` is always a 32-byte
/// hash on the domain side, which the P2P decoder requires), as does every kernel field,
/// every output field and every field of a full input, plus the `input_data` of compact inputs (an empty
/// `ExecutionStack` encodes to, and decodes from, empty bytes). The proto form carries no version for a compact
/// input, nor for the spent output behind a full input, so both come back as V0 (`get_current_version`). Only V0 is
/// valid on any network, so a valid block is unchanged; a block that used another version fails later on `input_mr`
/// rather than with a version error.
///
/// Failures are reported as `InvalidArgument("Malformed block: ..")`, obscured unless `report_error_flag` is set.
fn normalise_block_via_p2p_proto(block: Block, report_error_flag: bool) -> Result<Block, Status> {
    let malformed = |e: String| {
        obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument(format!("Malformed block: {e}")),
        )
    };
    let proto = tari_core::proto::core::Block::try_from(block).map_err(malformed)?;
    Block::try_from(proto).map_err(malformed)
}

/// Normalises a transaction submitted through any node entry point by round-tripping it through the P2P protobuf
/// conversion (`Transaction` <-> `tari_core::proto::types::Transaction`), i.e. the conversion that transactions
/// received from peers are decoded with.
///
/// As for blocks (see [`normalise_block_via_p2p_proto`]), the P2P conversion is the canonical decode-time validator
/// for every transaction submission entry point (gRPC and HTTP JSON-RPC `submit_transaction`), so the mempool is
/// never handed a transaction that a peer could not have sent. The round-trip does not alter a valid transaction:
/// the offsets and every kernel, output and input field survive, with the same V0 normalisation of compact-input and
/// spent-output versions described there.
///
/// Failures are reported as `InvalidArgument("Malformed transaction: ..")`, obscured unless `report_error_flag` is
/// set.
fn normalise_transaction_via_p2p_proto(
    transaction: Transaction,
    report_error_flag: bool,
) -> Result<Transaction, Status> {
    let malformed = |e: String| {
        obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument(format!("Malformed transaction: {e}")),
        )
    };
    let proto = tari_core::proto::types::Transaction::try_from(transaction).map_err(malformed)?;
    Transaction::try_from(proto).map_err(|e| malformed(e.to_string()))
}

/// Checks the repeated-field element budget of a client-supplied block template and converts it into a
/// [`NewBlockTemplate`].
fn decode_new_block_template(
    template: tari_rpc::NewBlockTemplate,
    consensus_rules: &BaseNodeConsensusManager,
    error_prefix: &str,
    report_error_flag: bool,
) -> Result<NewBlockTemplate, Status> {
    if let Some(body) = template.body.as_ref() {
        let height = template.header.as_ref().map_or(0, |h| h.height);
        let constants = consensus_rules.consensus_constants(height);
        check_body_size(body, constants, true).map_err(|s| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(format!("{error_prefix}: {s}")),
            )
        })?;
    }
    template.try_into().map_err(|s| {
        obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument(format!("{error_prefix}: {s}")),
        )
    })
}

/// Decodes the block of a gRPC `submit_block` request: checks element counts against consensus weight bounds, runs the
/// gRPC conversion, then [`normalise_block_via_p2p_proto`].
fn decode_submit_block_request(
    request: tari_rpc::Block,
    consensus_rules: &BaseNodeConsensusManager,
    report_error_flag: bool,
) -> Result<Block, Status> {
    if let Some(body) = request.body.as_ref() {
        let height = request.header.as_ref().map_or(0, |h| h.height);
        let constants = consensus_rules.consensus_constants(height);
        check_body_size(body, constants, true).map_err(|e| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(format!("Invalid block provided: {e}")),
            )
        })?;
    }
    let block = Block::try_from(request).map_err(|e| {
        obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument(format!("Invalid block provided: {e}")),
        )
    })?;
    normalise_block_via_p2p_proto(block, report_error_flag)
}

/// Decodes the transaction of a gRPC `submit_transaction` request: checks element counts against consensus weight
/// bounds with zero coinbase allowance, runs the gRPC conversion, then [`normalise_transaction_via_p2p_proto`].
fn decode_submit_transaction_request(
    request: tari_rpc::SubmitTransactionRequest,
    consensus_rules: &BaseNodeConsensusManager,
    report_error_flag: bool,
) -> Result<Transaction, Status> {
    if let Some(body) = request.transaction.as_ref().and_then(|t| t.body.as_ref()) {
        // Deliberately pick the consensus-constants set with the highest `max_block_transaction_weight` so this
        // pre-conversion bound stays conservative across hard-fork schedules without hitting the chain DB; the
        // mempool enforces the exact tip constants downstream.
        let constants = consensus_rules
            .consensus_constants_vec()
            .iter()
            .max_by_key(|c| c.max_block_transaction_weight())
            .unwrap_or_else(|| consensus_rules.consensus_constants(0));
        check_body_size(body, constants, false).map_err(|e| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(format!("Invalid transaction provided: {e}")),
            )
        })?;
    }
    let txn: Transaction = request
        .transaction
        .ok_or_else(|| obscure_error_if_true(report_error_flag, Status::invalid_argument("Transaction is empty")))?
        .try_into()
        .map_err(|e| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(format!("Invalid transaction provided: {e}")),
            )
        })?;
    normalise_transaction_via_p2p_proto(txn, report_error_flag)
}

/// Decodes the header and body blobs of a `submit_block_blob` request into a [`Block`].
///
/// The blobs are borsh-decoded, checked in `O(1)` against the consensus body weight element bounds at `header.height`,
/// and the resulting block is then normalised through the P2P protobuf conversion by [`normalise_block_via_p2p_proto`],
/// so this entry point accepts exactly the blocks a peer could send.
fn decode_block_blob(
    header_blob: &[u8],
    body_blob: &[u8],
    consensus_rules: &BaseNodeConsensusManager,
    report_error_flag: bool,
) -> Result<Block, Status> {
    let malformed = |e: String| {
        obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument(format!("Malformed block: {e}")),
        )
    };
    let mut header_bytes = header_blob;
    let mut body_bytes = body_blob;
    trace!(target: LOG_TARGET, "doing header");
    let header: BlockHeader = BorshDeserialize::deserialize(&mut header_bytes).map_err(|e| malformed(e.to_string()))?;
    trace!(target: LOG_TARGET, "doing body");
    let body: tari_transaction_components::aggregated_body::AggregateBody =
        BorshDeserialize::deserialize(&mut body_bytes).map_err(|e| malformed(e.to_string()))?;
    let constants = consensus_rules.consensus_constants(header.height);
    check_body_counts(
        body.inputs().len(),
        body.outputs().len(),
        body.kernels().len(),
        constants,
        true,
    )
    .map_err(malformed)?;
    normalise_block_via_p2p_proto(Block::new(header, body), report_error_flag)
}

/// Rejects a batch query that asks for more than `MAX_ALLOWED_QUERY_SIZE` items, so that a single call can never force
/// the node into an unbounded number of database lookups. `item_name` is used in the error message, e.g. "hashes".
fn check_query_size(len: usize, item_name: &str, report_error_flag: bool) -> Result<(), Status> {
    if len > MAX_ALLOWED_QUERY_SIZE {
        return Err(obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument(format!(
                "Exceeded maximum allowed query {item_name}. Requested: {len}, max: {MAX_ALLOWED_QUERY_SIZE}"
            )),
        ));
    }
    Ok(())
}

/// Caps the heights of a `GetTokensInCirculation` request at `GET_TOKENS_IN_CIRCULATION_MAX_HEIGHTS`, silently
/// dropping the rest. The heights are copied into a new vector so the (possibly much larger) decoded request buffer is
/// freed as soon as this returns; collecting from `into_iter()` would reuse the request's allocation in place.
fn cap_tokens_in_circulation_heights(heights: Vec<u64>) -> Vec<u64> {
    heights
        .iter()
        .take(GET_TOKENS_IN_CIRCULATION_MAX_HEIGHTS)
        .copied()
        .collect()
}

/// The heights a `GetTokensInCirculation` request asks for, in request order, given the capped request heights. An
/// empty request asks for the tip, and any height above the tip rejects the whole request so that the cost of a
/// request is bounded by the chain rather than chosen by the caller.
fn tokens_in_circulation_heights(heights: Vec<u64>, tip: u64, report_error_flag: bool) -> Result<Vec<u64>, Status> {
    if heights.is_empty() {
        return Ok(vec![tip]);
    }
    if let Some(height) = heights.iter().find(|h| **h > tip) {
        return Err(obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument(format!("Height {height} is above the chain tip {tip}")),
        ));
    }
    Ok(heights)
}

/// Looks up the token values for `height` in `values`, which must be sorted by height with no duplicates.
fn value_at_height_response(values: &[TokenValuesAtHeight], height: u64) -> Option<tari_rpc::ValueAtHeightResponse> {
    let index = values.binary_search_by_key(&height, |v| v.height).ok()?;
    let value = values.get(index)?;
    Some(tari_rpc::ValueAtHeightResponse {
        circulating_supply: value.circulating_supply.into(),
        height: value.height,
        mined_rewards: value.mined_rewards.into(),
        spendable_rewards: value.spendable_rewards.into(),
        spendable_pre_mine: value.spendable_pre_mine.into(),
        total_spendable: value.total_spendable.into(),
        total_pre_mine: value.total_pre_mine.into(),
        time_locked_pre_mine: value.time_locked_pre_mine.into(),
    })
}

pub async fn get_heights(
    request: &tari_rpc::HeightRequest,
    handler: LocalNodeCommsInterface,
) -> Result<(u64, u64), Status> {
    block_heights(handler, request.start_height, request.end_height, request.from_tip).await
}
impl BaseNodeGrpcServer {}

#[tonic::async_trait]
impl tari_rpc::base_node_server::BaseNode for BaseNodeGrpcServer {
    type FetchMatchingUtxosStream = mpsc::Receiver<Result<tari_rpc::FetchMatchingUtxosResponse, Status>>;
    type GetActiveValidatorNodesStream = mpsc::Receiver<Result<tari_rpc::GetActiveValidatorNodesResponse, Status>>;
    type GetBlocksStream = GetBlocksStream;
    type GetMempoolTransactionsStream = mpsc::Receiver<Result<tari_rpc::GetMempoolTransactionsResponse, Status>>;
    type GetNetworkDifficultyStream = mpsc::Receiver<Result<tari_rpc::NetworkDifficultyResponse, Status>>;
    type GetPeersStream = mpsc::Receiver<Result<tari_rpc::GetPeersResponse, Status>>;
    type GetSideChainUtxosStream = mpsc::Receiver<Result<tari_rpc::GetSideChainUtxosResponse, Status>>;
    type GetTokensInCirculationStream = mpsc::Receiver<Result<tari_rpc::ValueAtHeightResponse, Status>>;
    type ListHeadersStream = mpsc::Receiver<Result<tari_rpc::BlockHeaderResponse, Status>>;
    type SearchKernelsStream = mpsc::Receiver<Result<tari_rpc::HistoricalBlock, Status>>;
    type SearchPaymentReferencesStream = mpsc::Receiver<Result<tari_rpc::PaymentReferenceResponse, Status>>;
    type SearchPaymentReferencesViaOutputHashStream =
        mpsc::Receiver<Result<tari_rpc::PaymentReferenceResponse, Status>>;
    type SearchUtxosStream = mpsc::Receiver<Result<tari_rpc::HistoricalBlock, Status>>;

    #[allow(clippy::too_many_lines)]
    async fn get_network_difficulty(
        &self,
        request: Request<tari_rpc::HeightRequest>,
    ) -> Result<Response<Self::GetNetworkDifficultyStream>, Status> {
        self.check_method_enabled(GrpcMethod::GetNetworkDifficulty)?;
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        trace!(
            target: LOG_TARGET,
            "Incoming GRPC request for GetNetworkDifficulty: from_tip: {:?} start_height: {:?} end_height: {:?}",
            request.from_tip,
            request.start_height,
            request.end_height
        );
        let mut handler = self.node_service.clone();
        let (start_height, end_height) = get_heights(&request, handler.clone())
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, e))?;
        let num_requested = check_range_len(start_height, end_height, GET_DIFFICULTY_MAX_HEIGHTS)
            .map_err(|e| obscure_error_if_true(report_error_flag, e))?;
        let (mut tx, rx) = mpsc::channel(cmp::min(
            usize::try_from(num_requested).map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::internal(format!("Error converting u64 to usize '{e}'")),
                )
            })?,
            GET_DIFFICULTY_PAGE_SIZE,
        ));

        let mut sha3x_hash_rate_moving_average =
            HashRateMovingAverage::new(PowAlgorithm::Sha3x, self.consensus_rules.clone(), false);
        let mut monero_randomx_hash_rate_moving_average =
            HashRateMovingAverage::new(PowAlgorithm::RandomXM, self.consensus_rules.clone(), false);
        let mut tari_randomx_hash_rate_moving_average =
            HashRateMovingAverage::new(PowAlgorithm::RandomXT, self.consensus_rules.clone(), false);
        let mut cuckaroo_hash_rate_moving_average =
            HashRateMovingAverage::new(PowAlgorithm::Cuckaroo, self.consensus_rules.clone(), true);

        let page_iter =
            NonOverlappingIntegerPairIter::new(start_height, end_height.saturating_add(1), GET_DIFFICULTY_PAGE_SIZE)
                .map_err(|e| obscure_error_if_true(report_error_flag, Status::invalid_argument(e)))?;

        let consensus_rules = self.consensus_rules.clone();

        debug!(target: LOG_TARGET, "Starting GetNetworkDifficulty request from {start_height} to {end_height}");
        task::spawn(async move {
            for (start, end) in page_iter {
                // The adjusted difficulty of a block depends on the run of same-algorithm blocks before it, so every
                // page also reads the headers just before it to seed the backoff run.
                let lookback_start = start.saturating_sub(MAX_BACKOFF_RUN_LOOKBACK as u64);
                // headers are returned by height
                let headers = match handler.get_headers(lookback_start..=end).await {
                    Ok(headers) => headers,
                    Err(err) => {
                        warn!(target: LOG_TARGET, "Base node service error: {err:?}");
                        let _ = tx
                            .send(Err(obscure_error_if_true(
                                report_error_flag,
                                Status::internal("Internal error when fetching blocks"),
                            )))
                            .await;
                        return;
                    },
                };

                let headers = adjusted_target_difficulties_in_range(headers, start, &consensus_rules);

                if headers.is_empty() {
                    let _ = tx
                        .send(Err(obscure_error_if_true(
                            report_error_flag,
                            Status::invalid_argument(format!("No blocks found within range {start} - {end}")),
                        )))
                        .await;
                    return;
                }

                for (chain_header, adjusted_difficulty) in &headers {
                    let current_difficulty = chain_header.accumulated_data().target_difficulty;
                    let current_timestamp = chain_header.header().timestamp;
                    let current_height = chain_header.header().height;
                    let pow_algo = chain_header.header().pow.pow_algo;

                    // update the moving average calculation with the header data
                    let current_hash_rate_moving_average = match pow_algo {
                        PowAlgorithm::RandomXM => &mut monero_randomx_hash_rate_moving_average,
                        PowAlgorithm::RandomXT => &mut tari_randomx_hash_rate_moving_average,
                        PowAlgorithm::Sha3x => &mut sha3x_hash_rate_moving_average,
                        PowAlgorithm::Cuckaroo => &mut cuckaroo_hash_rate_moving_average,
                    };
                    current_hash_rate_moving_average.add(current_height, current_difficulty);

                    let sha3x_estimated_hash_rate = sha3x_hash_rate_moving_average.average();
                    let monero_randomx_estimated_hash_rate = monero_randomx_hash_rate_moving_average.average();
                    let tari_randomx_estimated_hash_rate = tari_randomx_hash_rate_moving_average.average();
                    let cuckaroo_estimated_hash_rate = cuckaroo_hash_rate_moving_average.average();
                    let estimated_hash_rate = sha3x_estimated_hash_rate
                        .saturating_add(monero_randomx_estimated_hash_rate)
                        .saturating_add(tari_randomx_estimated_hash_rate)
                        .saturating_add(cuckaroo_estimated_hash_rate);

                    let block = match handler.get_block(current_height, true).await {
                        Ok(block) => block,
                        Err(err) => {
                            warn!(target: LOG_TARGET, "Base node service error: {err:?}");
                            let _ = tx
                                .send(Err(obscure_error_if_true(
                                    report_error_flag,
                                    Status::internal(format!("Error fetching block at height {current_height}")),
                                )))
                                .await;
                            return;
                        },
                    };
                    if block.is_none() {
                        let _ = tx
                            .send(Err(obscure_error_if_true(
                                report_error_flag,
                                Status::internal(format!("Block not found at height {current_height}")),
                            )))
                            .await;
                        return;
                    }
                    let block = block.unwrap();
                    let coinbases = block.block().body.get_coinbase_outputs();

                    let cuckaroo_estimated_hash_rate_decimal = cuckaroo_hash_rate_moving_average.u_decimal_average();
                    trace!(
                        target: LOG_TARGET,
                        "Difficulties: #{}, sha3: {}, RmXM: {}, RmXT: {}, C29: {}",
                        current_height,
                        sha3x_estimated_hash_rate,
                        monero_randomx_estimated_hash_rate,
                        tari_randomx_estimated_hash_rate,
                        display_u_decimal_value(&cuckaroo_estimated_hash_rate_decimal),
                    );

                    let difficulty = tari_rpc::NetworkDifficultyResponse {
                        difficulty: current_difficulty.as_u64(),
                        estimated_hash_rate,
                        sha3x_estimated_hash_rate,
                        tari_randomx_estimated_hash_rate,
                        monero_randomx_estimated_hash_rate,
                        cuckaroo_estimated_hash_rate: Some(cuckaroo_estimated_hash_rate_decimal),
                        height: current_height,
                        timestamp: current_timestamp.as_u64(),
                        pow_algo: pow_algo.as_u64(),
                        num_coinbases: coinbases.len() as u64,
                        coinbase_extras: coinbases.iter().map(|c| c.features.coinbase_extra.to_vec()).collect(),
                        adjusted_difficulty: Some(adjusted_difficulty.as_u64()),
                    };

                    if let Err(err) = tx.send(Ok(difficulty)).await {
                        warn!(target: LOG_TARGET, "Error sending difficulties via GRPC:  {err}");
                        return;
                    }
                }
            }
        });

        trace!(
            target: LOG_TARGET,
            "Sending GetNetworkDifficulty response stream to client"
        );
        Ok(Response::new(rx))
    }

    #[allow(clippy::too_many_lines)]
    async fn get_network_state(
        &self,
        _request: Request<tari_rpc::GetNetworkStateRequest>,
    ) -> Result<Response<tari_rpc::GetNetworkStateResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetNetworkState)?;
        trace!(target: LOG_TARGET, "Incoming GRPC request for GetNetworkState");
        let report_error_flag = self.report_error_flag();
        let mut handler = self.node_service.clone();
        let metadata = handler.get_metadata().await.map_err(|e| {
            warn!(
                target: LOG_TARGET,
                "Could not get node tip: {e}"
            );
            obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
        })?;
        let reward = self
            .consensus_rules
            .get_block_reward_at(metadata.best_block_height())
            .as_u64();
        let enabled_algos = self
            .consensus_rules
            .consensus_constants(metadata.best_block_height())
            .current_permitted_pow_algos();
        let constants = self.consensus_rules.consensus_constants(metadata.best_block_height());
        let sha3x_estimated_hash_rate = if enabled_algos.contains(&PowAlgorithm::Sha3x) {
            match self
                .data_cache
                .get_sha3x_estimated_hash_rate(metadata.best_block_hash())
                .await
            {
                Some(hash_rate) => hash_rate,
                None => {
                    let target_difficulty = handler
                        .get_target_difficulty_for_next_block(PowAlgorithm::Sha3x)
                        .await
                        .inspect_err(|e| {
                            warn!(
                                target: LOG_TARGET,
                                "Could not get target difficulty for Sha3x: {e}"
                            );
                        })
                        .unwrap_or(AdjustedTarget::unadjusted(Difficulty::min()));
                    let target_time = constants.pow_target_block_interval(PowAlgorithm::Sha3x);
                    // The *unadjusted* target tracks the real hash rate; the adjusted one carries the same-algorithm
                    // backoff and would inflate the estimate by up to the backoff cap.
                    let estimated_hash_rate = target_difficulty.base.as_u64().checked_div(target_time).unwrap_or(0);
                    self.data_cache
                        .set_sha3x_estimated_hash_rate(estimated_hash_rate, *metadata.best_block_hash())
                        .await;
                    estimated_hash_rate
                },
            }
        } else {
            0
        };
        let monero_randomx_estimated_hash_rate = if enabled_algos.contains(&PowAlgorithm::RandomXM) {
            match self
                .data_cache
                .get_monero_randomx_estimated_hash_rate(metadata.best_block_hash())
                .await
            {
                Some(hash_rate) => hash_rate,
                None => {
                    let target_difficulty = handler
                        .get_target_difficulty_for_next_block(PowAlgorithm::RandomXM)
                        .await
                        .inspect_err(|e| {
                            warn!(
                                target: LOG_TARGET,
                                "Could not get target difficulty for Monero RandomX: {e}"
                            );
                        })
                        .unwrap_or(AdjustedTarget::unadjusted(Difficulty::min()));
                    let target_time = constants.pow_target_block_interval(PowAlgorithm::RandomXM);
                    // The *unadjusted* target tracks the real hash rate; the adjusted one carries the same-algorithm
                    // backoff and would inflate the estimate by up to the backoff cap.
                    let estimated_hash_rate = target_difficulty.base.as_u64().checked_div(target_time).unwrap_or(0);
                    self.data_cache
                        .set_monero_randomx_estimated_hash_rate(estimated_hash_rate, *metadata.best_block_hash())
                        .await;
                    estimated_hash_rate
                },
            }
        } else {
            0
        };

        let tari_randomx_estimated_hash_rate = if enabled_algos.contains(&PowAlgorithm::RandomXT) {
            match self
                .data_cache
                .get_tari_randomx_estimated_hash_rate(metadata.best_block_hash())
                .await
            {
                Some(hash_rate) => hash_rate,
                None => {
                    let target_difficulty = handler
                        .get_target_difficulty_for_next_block(PowAlgorithm::RandomXT)
                        .await
                        .inspect_err(|e| {
                            warn!(
                                target: LOG_TARGET,
                                "Could not get target difficulty for Tari RandomX: {e}"
                            );
                        })
                        .unwrap_or(AdjustedTarget::unadjusted(Difficulty::min()));
                    let target_time = constants.pow_target_block_interval(PowAlgorithm::RandomXT);
                    // The *unadjusted* target tracks the real hash rate; the adjusted one carries the same-algorithm
                    // backoff and would inflate the estimate by up to the backoff cap.
                    let estimated_hash_rate = target_difficulty.base.as_u64().checked_div(target_time).unwrap_or(0);
                    self.data_cache
                        .set_tari_randomx_estimated_hash_rate(estimated_hash_rate, *metadata.best_block_hash())
                        .await;
                    estimated_hash_rate
                },
            }
        } else {
            0
        };

        let cuckaroo_estimated_hash_rate = if enabled_algos.contains(&PowAlgorithm::Cuckaroo) {
            match self
                .data_cache
                .get_cuckaroo_estimated_hash_rate(metadata.best_block_hash())
                .await
            {
                Some(hash_rate) => hash_rate,
                None => {
                    let target_difficulty = handler
                        .get_target_difficulty_for_next_block(PowAlgorithm::Cuckaroo)
                        .await
                        .inspect_err(|e| {
                            warn!(
                                target: LOG_TARGET,
                                "Could not get target difficulty for Cuckaroo: {e}"
                            );
                        })
                        .unwrap_or(AdjustedTarget::unadjusted(Difficulty::min()));
                    let target_time = constants.pow_target_block_interval(PowAlgorithm::Cuckaroo);
                    // The *unadjusted* target tracks the real hash rate; see above.
                    let estimated_hash_rate_scaled = target_difficulty
                        .base
                        .as_u64()
                        .saturating_mul(NANOS_PER_UNIT) // We have to add scaling as this value can be < 1
                        .checked_div(target_time)
                        .unwrap_or(0);
                    let estimated_hash_rate = HashRateMovingAverage::average_as_u_decimal(estimated_hash_rate_scaled);
                    self.data_cache
                        .set_cuckaroo_estimated_hash_rate(estimated_hash_rate, *metadata.best_block_hash())
                        .await;
                    estimated_hash_rate
                },
            }
        } else {
            tari_rpc::UDecimalValue { units: 0, nanos: 0 }
        };

        let failed_checkpoints = self
            .tari_pulse
            .as_ref()
            .map(|handle| *handle.get_failed_checkpoints_notifier())
            .unwrap_or(false);
        let status_watch = self.state_machine_handle.get_status_info_watch();
        let (state, network_silence, initial_sync_achieved) = {
            let status = status_watch.borrow();
            let state: tari_rpc::BaseNodeState = (&status.state_info).into();
            let network_silence = matches!(&status.state_info, StateInfo::Listening(info) if info.is_network_silence());
            (state, network_silence, status.bootstrapped)
        };

        let mut connectivity = self.comms.connectivity();
        let connected_peers = connectivity
            .get_active_connections()
            .await
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?;

        let liveness_results = self.tari_pulse.as_ref().map(|handle| handle.get_liveness_checks());
        let empty_vec = Vec::new();
        let liveness_results_ref = liveness_results.as_deref().unwrap_or(&empty_vec);

        let mut liveness = Vec::new();
        for data in liveness_results_ref {
            let liveness_check = tari_rpc::LivenessResult {
                peer_node_id: data.peer.to_string().into_bytes(),
                discover_latency: data
                    .discovery_latency
                    .map(|v| u64::try_from(v.as_millis()).unwrap_or(u64::MAX))
                    .unwrap_or_else(|| u64::MAX),
                ping_latency: data
                    .ping_latency
                    .map(|v| u64::try_from(v.as_millis()).unwrap_or(u64::MAX))
                    .unwrap_or_else(|| u64::MAX),
            };
            liveness.push(liveness_check);
        }

        trace!(
            target: LOG_TARGET,
            "Difficulties: #{}, sha3: {}, RmXM: {}, RmXT: {}, C29: {}",
            metadata.best_block_height(),
            sha3x_estimated_hash_rate,
            monero_randomx_estimated_hash_rate,
            tari_randomx_estimated_hash_rate,
            display_u_decimal_value(&cuckaroo_estimated_hash_rate),
        );
        let response = tari_rpc::GetNetworkStateResponse {
            metadata: Some(metadata.into()),
            initial_sync_achieved,
            base_node_state: state.into(),
            network_silence,
            failed_checkpoints,
            reward,
            sha3x_estimated_hash_rate,
            monero_randomx_estimated_hash_rate,
            tari_randomx_estimated_hash_rate,
            cuckaroo_estimated_hash_rate: Some(cuckaroo_estimated_hash_rate),
            num_connections: connected_peers.len() as u64,
            liveness_results: liveness,
            readiness_status: Some(ReadinessStatus {
                status: Some(ReadinessStatusEnum::State(ReadinessState::Ready.into())),
                timestamp: Utc::now().timestamp_millis() as u64,
            }),
        };
        trace!(target: LOG_TARGET, "Sending GetNetworkState response to client");
        Ok(Response::new(response))
    }

    async fn get_mempool_transactions(
        &self,
        request: Request<tari_rpc::GetMempoolTransactionsRequest>,
    ) -> Result<Response<Self::GetMempoolTransactionsStream>, Status> {
        self.check_method_enabled(GrpcMethod::GetMempoolTransactions)?;
        let report_error_flag = self.report_error_flag();
        let _request = request.into_inner();
        trace!(target: LOG_TARGET, "Incoming GRPC request for GetMempoolTransactions",);

        let mut mempool = self.mempool_service.clone();
        let (mut tx, rx) = mpsc::channel(1000);

        task::spawn(async move {
            let transactions = match mempool.get_mempool_state().await {
                Err(err) => {
                    warn!(target: LOG_TARGET, "Error communicating with base node: {err}");
                    return;
                },
                Ok(data) => data,
            };
            for transaction in transactions.unconfirmed_pool {
                let transaction = match tari_rpc::Transaction::try_from(transaction) {
                    Ok(t) => t,
                    Err(e) => {
                        if tx
                            .send(Err(obscure_error_if_true(
                                report_error_flag,
                                Status::internal(format!("Error converting transaction: {e}")),
                            )))
                            .await
                            .is_err()
                        {
                            // Sender has closed i.e the connection has dropped/request was abandoned
                            warn!(
                                target: LOG_TARGET,
                                "[get_mempool_transactions] GRPC request cancelled while sending response"
                            );
                        }
                        return;
                    },
                };

                if tx
                    .send(Ok(tari_rpc::GetMempoolTransactionsResponse {
                        transaction: Some(transaction),
                    }))
                    .await
                    .is_err()
                {
                    // Sender has closed i.e the connection has dropped/request was abandoned
                    warn!(target: LOG_TARGET, "GRPC request cancelled while sending response");
                    return;
                }
            }
        });
        trace!(target: LOG_TARGET, "Sending GetMempool response stream to client");
        Ok(Response::new(rx))
    }

    // casting here is okay as a block cannot have more than u32 kernels
    #[allow(clippy::cast_possible_truncation)]
    #[allow(clippy::too_many_lines)]
    async fn list_headers(
        &self,
        request: Request<tari_rpc::ListHeadersRequest>,
    ) -> Result<Response<Self::ListHeadersStream>, Status> {
        self.check_method_enabled(GrpcMethod::ListHeaders)?;
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        trace!(
            target: LOG_TARGET,
            "Incoming GRPC request for ListHeaders: from_height: {}, num_headers:{}, sorting:{}",
            request.from_height,
            request.num_headers,
            request.sorting
        );

        let mut handler = self.node_service.clone();
        let tip = match handler.get_metadata().await {
            Err(err) => {
                warn!(target: LOG_TARGET, "Error communicating with base node: {err}");
                return Err(obscure_error_if_true(
                    report_error_flag,
                    Status::internal(err.to_string()),
                ));
            },
            Ok(data) => data.best_block_height(),
        };

        let sorting: Sorting = request.sorting();
        let num_headers = match request.num_headers {
            0 => LIST_HEADERS_DEFAULT_NUM_HEADERS,
            _ => request.num_headers,
        };

        let num_headers = cmp::min(num_headers, LIST_HEADERS_MAX_NUM_HEADERS);
        let (mut tx, rx) = mpsc::channel(LIST_HEADERS_PAGE_SIZE);

        let from_height = cmp::min(request.from_height, tip);

        let (header_range, is_reversed) = if from_height == 0 {
            match sorting {
                Sorting::Desc => {
                    let from = match tip.overflowing_sub(num_headers) {
                        (_, true) => 0,
                        (res, false) => res.saturating_add(1),
                    };
                    (from..=tip, true)
                },
                Sorting::Asc => (0..=num_headers.saturating_sub(1), false),
            }
        } else {
            match sorting {
                Sorting::Desc => {
                    let from = match from_height.overflowing_sub(num_headers) {
                        (_, true) => 0,
                        (res, false) => res.saturating_add(1),
                    };
                    (from..=from_height, true)
                },
                Sorting::Asc => {
                    let to = from_height.saturating_add(num_headers).saturating_sub(1);
                    (from_height..=to, false)
                },
            }
        };
        let consensus_rules = self.consensus_rules.clone();
        let page_iter = NonOverlappingIntegerPairIter::new(
            *header_range.start(),
            header_range.end().saturating_add(1),
            LIST_HEADERS_PAGE_SIZE,
        )
        .map_err(|e| obscure_error_if_true(report_error_flag, Status::invalid_argument(e)))?;
        task::spawn(async move {
            trace!(
                target: LOG_TARGET,
                "Starting base node request {}-{}",
                header_range.start(),
                header_range.end()
            );
            let page_iter = if is_reversed {
                Either::Left(page_iter.rev())
            } else {
                Either::Right(page_iter)
            };
            for (start, end) in page_iter {
                trace!(target: LOG_TARGET, "Page: {start}-{end}");
                let result_data = match handler.get_blocks(start..=end, true).await {
                    Err(err) => {
                        warn!(target: LOG_TARGET, "Internal base node service error: {err}");
                        return;
                    },
                    Ok(data) => {
                        if is_reversed {
                            data.into_iter()
                                .map(|chain_block| {
                                    let (block, acc_data, confirmations) = chain_block.dissolve();
                                    match consensus_rules
                                        .calculate_coinbase_and_fees(block.header.height, block.body.kernels())
                                    {
                                        Ok(total_block_reward) => Ok(tari_rpc::BlockHeaderResponse {
                                            difficulty: acc_data.achieved_difficulty.into(),
                                            num_transactions: block.body.kernels().len() as u32,
                                            confirmations,
                                            header: Some(block.header.into()),
                                            reward: total_block_reward.into(),
                                        }),
                                        Err(e) => {
                                            Err(obscure_error_if_true(report_error_flag, Status::internal(e))
                                                .to_string())
                                        },
                                    }
                                })
                                .rev()
                                .collect::<Result<Vec<_>, String>>()
                        } else {
                            data.into_iter()
                                .map(|chain_block| {
                                    let (block, acc_data, confirmations) = chain_block.dissolve();
                                    match consensus_rules
                                        .calculate_coinbase_and_fees(block.header.height, block.body.kernels())
                                    {
                                        Ok(total_block_reward) => Ok(tari_rpc::BlockHeaderResponse {
                                            difficulty: acc_data.achieved_difficulty.into(),
                                            num_transactions: block.body.kernels().len() as u32,
                                            confirmations,
                                            header: Some(block.header.into()),
                                            reward: total_block_reward.into(),
                                        }),
                                        Err(e) => {
                                            Err(obscure_error_if_true(report_error_flag, Status::internal(e))
                                                .to_string())
                                        },
                                    }
                                })
                                .collect::<Result<Vec<_>, String>>()
                        }
                    },
                };

                match result_data {
                    Err(e) => {
                        error!(target: LOG_TARGET, "No result headers transmitted due to error: {e}")
                    },
                    Ok(result_data) => {
                        let result_size = result_data.len();
                        trace!(target: LOG_TARGET, "Result headers: {result_size}");

                        for response in result_data {
                            // header wont be none here as we just filled it in above
                            trace!(
                                target: LOG_TARGET,
                                "Sending block header: {}",
                                response.header.as_ref().map( | h| h.height).unwrap_or(0)
                            );
                            if tx.send(Ok(response)).await.is_err() {
                                // Sender has closed i.e the connection has dropped/request was abandoned
                                warn!(
                                    target: LOG_TARGET,
                                    "[list_headers] GRPC request cancelled while sending response"
                                );
                                return;
                            }
                        }
                    },
                }
            }
        });

        trace!(target: LOG_TARGET, "Sending ListHeaders response stream to client");
        Ok(Response::new(rx))
    }

    #[allow(clippy::too_many_lines)]
    async fn get_new_block_template(
        &self,
        request: Request<tari_rpc::NewBlockTemplateRequest>,
    ) -> Result<Response<tari_rpc::NewBlockTemplateResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetNewBlockTemplate)?;
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        trace!(target: LOG_TARGET, "Incoming GRPC request for get new block template");
        trace!(target: LOG_TARGET, "Request {:?}", request);
        let algo = request
            .algo
            .map(|algo| u64::try_from(algo.pow_algo))
            .ok_or_else(|| obscure_error_if_true(report_error_flag, Status::invalid_argument("PoW algo not provided")))?
            .map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(format!("Invalid PoW algo '{e}'")),
                )
            })?;

        let algo = PowAlgorithm::try_from(algo).map_err(|e| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(format!("Invalid PoW algo '{e}'")),
            )
        })?;

        let mut handler = self.node_service.clone();
        let metadata = handler.get_metadata().await.map_err(|e| {
            warn!(
                target: LOG_TARGET,
                "Could not get node tip: {e}"
            );
            obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
        })?;

        let new_template = match algo {
            PowAlgorithm::Sha3x => {
                match self
                    .data_cache
                    .get_sha3x_new_block_template(metadata.best_block_hash())
                    .await
                {
                    Some(template) => template,
                    None => {
                        let new_template =
                            handler
                                .get_new_block_template(algo, request.max_weight)
                                .await
                                .map_err(|e| {
                                    warn!(
                                        target: LOG_TARGET,
                                        "Could not get new block template: {e}"
                                    );
                                    obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
                                })?;
                        self.data_cache
                            .set_sha3x_new_block_template(new_template.clone(), *metadata.best_block_hash())
                            .await;
                        new_template
                    },
                }
            },
            PowAlgorithm::RandomXM => {
                match self
                    .data_cache
                    .get_monero_randomx_new_block_template(metadata.best_block_hash())
                    .await
                {
                    Some(template) => template,
                    None => {
                        let new_template =
                            handler
                                .get_new_block_template(algo, request.max_weight)
                                .await
                                .map_err(|e| {
                                    warn!(
                                        target: LOG_TARGET,
                                        "Could not get new block template: {e}"
                                    );
                                    obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
                                })?;
                        self.data_cache
                            .set_monero_randomx_new_block_template(new_template.clone(), *metadata.best_block_hash())
                            .await;
                        new_template
                    },
                }
            },
            PowAlgorithm::RandomXT => {
                match self
                    .data_cache
                    .get_tari_randomx_new_block_template(metadata.best_block_hash())
                    .await
                {
                    Some(template) => template,
                    None => {
                        let new_template =
                            handler
                                .get_new_block_template(algo, request.max_weight)
                                .await
                                .map_err(|e| {
                                    warn!(
                                        target: LOG_TARGET,
                                        "Could not get new block template: {e}"
                                    );
                                    obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
                                })?;
                        self.data_cache
                            .set_tari_randomx_new_block_template(new_template.clone(), *metadata.best_block_hash())
                            .await;
                        new_template
                    },
                }
            },
            PowAlgorithm::Cuckaroo => {
                match self
                    .data_cache
                    .get_cuckaroo_new_block_template(metadata.best_block_hash())
                    .await
                {
                    Some(template) => template,
                    None => {
                        let new_template =
                            handler
                                .get_new_block_template(algo, request.max_weight)
                                .await
                                .map_err(|e| {
                                    warn!(
                                        target: LOG_TARGET,
                                        "Could not get new block template: {e}"
                                    );
                                    obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
                                })?;
                        self.data_cache
                            .set_cuckaroo_new_block_template(new_template.clone(), *metadata.best_block_hash())
                            .await;
                        new_template
                    },
                }
            },
        };

        let status_watch = self.state_machine_handle.get_status_info_watch();
        let pow = algo as i32;
        let response = tari_rpc::NewBlockTemplateResponse {
            miner_data: Some(tari_rpc::MinerData {
                reward: new_template.reward.into(),
                target_difficulty: new_template.target_difficulty.as_u64(),
                total_fees: new_template.total_fees.into(),
                algo: Some(tari_rpc::PowAlgo { pow_algo: pow }),
            }),
            new_block_template: Some(
                new_template
                    .try_into()
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e)))?,
            ),
            initial_sync_achieved: status_watch.borrow().bootstrapped,
        };

        trace!(target: LOG_TARGET, "Sending GetNewBlockTemplate response to client");
        Ok(Response::new(response))
    }

    async fn get_new_block(
        &self,
        request: Request<tari_rpc::NewBlockTemplate>,
    ) -> Result<Response<tari_rpc::GetNewBlockResult>, Status> {
        self.check_method_enabled(GrpcMethod::GetNewBlock)?;
        handle_get_new_block(
            self.node_service.clone(),
            &self.consensus_rules,
            request,
            self.report_error_flag(),
        )
        .await
    }

    #[allow(clippy::too_many_lines)]
    // Ristretto point/scalar and signature arithmetic, not integer arithmetic: cannot overflow.
    #[allow(clippy::arithmetic_side_effects)]
    async fn get_new_block_template_with_coinbases(
        &self,
        request: Request<tari_rpc::GetNewBlockTemplateWithCoinbasesRequest>,
    ) -> Result<Response<tari_rpc::GetNewBlockResult>, Status> {
        if !self.is_method_enabled(GrpcMethod::GetNewBlockTemplateWithCoinbases) {
            return Err(Status::permission_denied(
                "`GetNewBlockTemplateWithCoinbases` method not made available",
            ));
        }
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        let shares = request
            .coinbases
            .iter()
            .map(|c| c.value.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        debug!(target: LOG_TARGET, "Incoming GRPC request for get new block template with coinbases: {shares}");
        let algo = request
            .algo
            .map(|algo| u64::try_from(algo.pow_algo))
            .ok_or_else(|| obscure_error_if_true(report_error_flag, Status::invalid_argument("PoW algo not provided")))?
            .map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(format!("Invalid PoW algo '{e}'")),
                )
            })?;

        let algo = PowAlgorithm::try_from(algo).map_err(|e| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(format!("Invalid PoW algo '{e}'")),
            )
        })?;

        let mut handler = self.node_service.clone();
        let meta = handler
            .get_metadata()
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
        let constants_weight = self
            .consensus_rules
            .consensus_constants(meta.best_block_height().saturating_add(1))
            .max_block_transaction_weight();
        let asking_weight = if request.max_weight > constants_weight || request.max_weight == 0 {
            constants_weight
        } else {
            request.max_weight
        };

        let mut new_template = handler.get_new_block_template(algo, asking_weight).await.map_err(|e| {
            warn!(
                target: LOG_TARGET,
                "Could not get new block template: {e}"
            );
            obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
        })?;

        let pow = algo as i32;

        let miner_data = tari_rpc::MinerData {
            reward: new_template.reward.into(),
            target_difficulty: new_template.target_difficulty.as_u64(),
            total_fees: new_template.total_fees.into(),
            algo: Some(tari_rpc::PowAlgo { pow_algo: pow }),
        };

        let mut coinbases: Vec<tari_rpc::NewBlockCoinbase> = request.coinbases;
        if coinbases.len() as u64 >
            self.consensus_rules
                .consensus_constants(meta.best_block_height().saturating_add(1))
                .max_block_coinbase_count()
        {
            return Err(obscure_error_if_true(
                report_error_flag,
                Status::internal("Too many coinbases, breaking consensus".to_string()),
            ));
        }

        // let validate the coinbase amounts;
        let reward = u128::from(
            self.consensus_rules
                .calculate_coinbase_and_fees(new_template.header.height, new_template.body.kernels())
                .map_err(|_| {
                    obscure_error_if_true(
                        report_error_flag,
                        Status::internal("Could not calculate the amount of fees in the block".to_string()),
                    )
                })?
                .as_u64(),
        );

        // assume full coinbase reward in case of single coinbase with zero value
        if coinbases.len() == 1 && coinbases.first().expect("Already checked").value == 0 {
            coinbases.get_mut(0).expect("Already checked").value = 1;
        }

        let mut total_shares = 0u128;
        for coinbase in &coinbases {
            total_shares = total_shares.saturating_add(u128::from(coinbase.value));
        }
        let mut cur_share_sum = 0u128;
        let mut prev_coinbase_value = 0u128;
        for coinbase in &mut coinbases {
            cur_share_sum = cur_share_sum.saturating_add(u128::from(coinbase.value));
            coinbase.value = u64::try_from(
                (cur_share_sum.saturating_mul(reward))
                    .checked_div(total_shares)
                    .ok_or_else(|| {
                        obscure_error_if_true(report_error_flag, Status::internal("total shares are zero".to_string()))
                    })?
                    .saturating_sub(prev_coinbase_value),
            )
            .map_err(|_| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::internal("Single coinbase fees exceeded u64".to_string()),
                )
            })?;
            prev_coinbase_value = prev_coinbase_value.saturating_add(u128::from(coinbase.value));
        }

        let key_manager = KeyManager::new_random().map_err(|e| {
            obscure_error_if_true(report_error_flag, Status::internal(format!("Key manager error: '{e}'")))
        })?;
        let height = new_template.header.height;
        // The script key is not used in the Diffie-Hellmann protocol, so we assign default.
        let script_key_id = TariKeyId::default();

        let mut total_excess = UncompressedCommitment::default();
        let mut total_nonce = UncompressedPublicKey::default();
        let mut private_keys = Vec::new();
        let mut kernel_message = [0; 32];
        let mut last_kernel = Default::default();
        // Not obscured: it only describes the caller's own input, and the pool needs the index to drop the share
        let addresses = coinbase_target_addresses(&coinbases, self.consensus_rules.consensus_constants(height))?;
        for (coinbase, address) in coinbases.into_iter().zip(addresses) {
            let range_proof_type = if coinbase.revealed_value_proof {
                RangeProofType::RevealedValue
            } else {
                RangeProofType::BulletProofPlus
            };
            let (_, coinbase_output, coinbase_kernel, wallet_output) = generate_coinbase_with_wallet_output(
                0.into(),
                coinbase.value.into(),
                height,
                &CoinBaseExtra::try_from(coinbase.coinbase_extra)
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?,
                &key_manager,
                &script_key_id,
                &address,
                coinbase.stealth_payment,
                self.consensus_rules.consensus_constants(height),
                range_proof_type,
                MemoField::new_open(vec![], TxType::Coinbase).expect("empty user-data should always be valid"),
            )
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
            new_template.body.add_output(coinbase_output);
            let new_nonce = key_manager
                .get_random_key(None, None)
                .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
            total_nonce = &total_nonce +
                &new_nonce
                    .pub_key
                    .to_public_key()
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
            total_excess = &total_excess +
                &coinbase_kernel
                    .excess
                    .to_commitment()
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
            private_keys.push((wallet_output.commitment_mask_key_id().clone(), new_nonce.key_id));
            kernel_message = TransactionKernel::build_kernel_signature_message(
                TransactionKernelVersion::get_current_version(),
                coinbase_kernel.fee,
                coinbase_kernel.lock_height,
                &coinbase_kernel.features,
                &None,
            );
            last_kernel = coinbase_kernel;
        }
        let mut kernel_signature = UncompressedSignature::default();
        for (spending_key_id, nonce) in private_keys {
            kernel_signature = &kernel_signature +
                &key_manager
                    .get_partial_txo_kernel_signature(
                        &spending_key_id,
                        &nonce,
                        &CompressedPublicKey::new_from_pk(total_nonce.clone()),
                        &CompressedPublicKey::new_from_pk(total_excess.as_public_key().clone()),
                        TransactionKernelVersion::get_current_version(),
                        &kernel_message,
                        &last_kernel.features,
                        TxoStage::Output,
                    )
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?
                    .to_schnorr_signature()
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
        }
        let kernel_new = KernelBuilder::new()
            .with_fee(0.into())
            .with_features(last_kernel.features)
            .with_lock_height(last_kernel.lock_height)
            .with_excess(&CompressedCommitment::from_commitment(total_excess))
            .with_signature(CompressedSignature::new_from_schnorr(kernel_signature))
            .build()
            .unwrap();

        new_template.body.add_kernel(kernel_new);
        new_template.body.sort();

        let new_block = match handler.get_new_block(new_template).await {
            Ok(b) => b,
            Err(CommsInterfaceError::ChainStorageError(ChainStorageError::InvalidArguments { message, .. })) => {
                return Err(obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(message),
                ));
            },
            Err(CommsInterfaceError::ChainStorageError(ChainStorageError::CannotCalculateNonTipMmr(msg))) => {
                let status = Status::with_details(
                    tonic::Code::FailedPrecondition,
                    msg,
                    Bytes::from_static(b"CannotCalculateNonTipMmr"),
                );
                return Err(obscure_error_if_true(report_error_flag, status));
            },
            Err(e) => {
                return Err(obscure_error_if_true(
                    report_error_flag,
                    Status::internal(e.to_string()),
                ));
            },
        };
        let gen_hash = handler
            .get_header(0)
            .await
            .map_err(|_| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument("Tari genesis block not found".to_string()),
                )
            })?
            .ok_or_else(|| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::not_found("Tari genesis block not found".to_string()),
                )
            })?
            .hash()
            .to_vec();
        // construct response
        let block_hash = new_block.hash().to_vec();
        let mining_hash = match new_block.header.pow.pow_algo {
            PowAlgorithm::Sha3x => new_block.header.mining_hash().to_vec(),
            PowAlgorithm::RandomXT => new_block.header.mining_hash().to_vec(),
            PowAlgorithm::RandomXM => new_block.header.merge_mining_hash().to_vec(),
            PowAlgorithm::Cuckaroo => new_block.header.mining_hash().to_vec(),
        };
        let vm_key = *handler
            .get_header(tari_rx_vm_key_height(new_block.header.height))
            .await
            .map_err(|_| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::not_found("Tari block not found ".to_string()),
                )
            })?
            .ok_or_else(|| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::not_found("Tari block not found ".to_string()),
                )
            })?
            .hash();
        let block: Option<tari_rpc::Block> = Some(
            new_block
                .try_into()
                .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e)))?,
        );

        let response = tari_rpc::GetNewBlockResult {
            block_hash,
            block,
            merge_mining_hash: mining_hash,
            tari_unique_id: gen_hash,
            miner_data: Some(miner_data),
            vm_key: vm_key.to_vec(),
        };
        trace!(target: LOG_TARGET, "Sending GetNewBlock response to client");
        Ok(Response::new(response))
    }

    #[allow(clippy::too_many_lines)]
    // Ristretto point/scalar and signature arithmetic, not integer arithmetic: cannot overflow.
    #[allow(clippy::arithmetic_side_effects)]
    async fn get_new_block_with_coinbases(
        &self,
        request: Request<tari_rpc::GetNewBlockWithCoinbasesRequest>,
    ) -> Result<Response<tari_rpc::GetNewBlockResult>, Status> {
        if !self.is_method_enabled(GrpcMethod::GetNewBlockWithCoinbases) {
            return Err(Status::permission_denied(
                "`GetNewBlockWithCoinbasesRequest` method not made available",
            ));
        }
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        trace!(target: LOG_TARGET, "Incoming GRPC request for get new block with coinbases");
        let raw_template = request.new_template.ok_or_else(|| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument("Malformed block template provided".to_string()),
            )
        })?;
        let mut block_template = decode_new_block_template(
            raw_template,
            &self.consensus_rules,
            "Malformed block template provided",
            report_error_flag,
        )?;
        let mut coinbases: Vec<tari_rpc::NewBlockCoinbase> = request.coinbases;
        if coinbases.len() as u64 >
            self.consensus_rules
                .consensus_constants(block_template.header.height)
                .max_block_coinbase_count()
        {
            return Err(obscure_error_if_true(
                report_error_flag,
                Status::internal("Too many coinbases, breaking consensus".to_string()),
            ));
        }

        let mut handler = self.node_service.clone();

        // let validate the coinbase amounts;
        let reward = self
            .consensus_rules
            .calculate_coinbase_and_fees(block_template.header.height, block_template.body.kernels())
            .map_err(|_| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::internal("Could not calculate the amount of fees in the block".to_string()),
                )
            })?;

        // assume full coinbase reward in case of single coinbase with zero value
        if coinbases.len() == 1 && coinbases.first().expect("Already checked").value == 0 {
            coinbases.get_mut(0).expect("Already checked").value = reward.as_u64();
        }

        let mut amount = 0u64;
        for coinbase in &coinbases {
            amount = amount.saturating_add(coinbase.value);
        }

        if amount != reward.as_u64() {
            return Err(obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument("Malformed coinbase amounts".to_string()),
            ));
        }
        let key_manager = KeyManager::new_random().map_err(|s| {
            obscure_error_if_true(report_error_flag, Status::internal(format!("Key manager error: {s}")))
        })?;
        let height = block_template.header.height;
        // The script key is not used in the Diffie-Hellmann protocol, so we assign default.
        let script_key_id = TariKeyId::default();

        let mut total_excess = UncompressedCommitment::default();
        let mut total_nonce = UncompressedPublicKey::default();
        let mut private_keys = Vec::new();
        let mut kernel_message = [0; 32];
        let mut last_kernel = Default::default();
        // Not obscured: it only describes the caller's own input, and the pool needs the index to drop the share
        let addresses = coinbase_target_addresses(&coinbases, self.consensus_rules.consensus_constants(height))?;
        for (coinbase, address) in coinbases.into_iter().zip(addresses) {
            let range_proof_type = if coinbase.revealed_value_proof {
                RangeProofType::RevealedValue
            } else {
                RangeProofType::BulletProofPlus
            };
            let (_, coinbase_output, coinbase_kernel, wallet_output) = generate_coinbase_with_wallet_output(
                0.into(),
                coinbase.value.into(),
                height,
                &CoinBaseExtra::try_from(coinbase.coinbase_extra)
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?,
                &key_manager,
                &script_key_id,
                &address,
                coinbase.stealth_payment,
                self.consensus_rules.consensus_constants(height),
                range_proof_type,
                MemoField::new_open(vec![], TxType::Coinbase).expect("empty user-data should always be valid"),
            )
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
            block_template.body.add_output(coinbase_output);
            let new_nonce = key_manager
                .get_random_key(None, None)
                .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
            total_nonce = &total_nonce +
                &new_nonce
                    .pub_key
                    .to_public_key()
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
            total_excess = &total_excess +
                &coinbase_kernel
                    .excess
                    .to_commitment()
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
            private_keys.push((wallet_output.commitment_mask_key_id().clone(), new_nonce.key_id));
            kernel_message = TransactionKernel::build_kernel_signature_message(
                TransactionKernelVersion::get_current_version(),
                coinbase_kernel.fee,
                coinbase_kernel.lock_height,
                &coinbase_kernel.features,
                &None,
            );
            last_kernel = coinbase_kernel;
        }
        let mut kernel_signature = UncompressedSignature::default();
        for (spending_key_id, nonce) in private_keys {
            kernel_signature = &kernel_signature +
                &key_manager
                    .get_partial_txo_kernel_signature(
                        &spending_key_id,
                        &nonce,
                        &CompressedPublicKey::new_from_pk(total_nonce.clone()),
                        &CompressedPublicKey::new_from_pk(total_excess.as_public_key().clone()),
                        TransactionKernelVersion::get_current_version(),
                        &kernel_message,
                        &last_kernel.features,
                        TxoStage::Output,
                    )
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?
                    .to_schnorr_signature()
                    .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
        }
        let kernel_new = KernelBuilder::new()
            .with_fee(0.into())
            .with_features(last_kernel.features)
            .with_lock_height(last_kernel.lock_height)
            .with_excess(&CompressedCommitment::from_commitment(total_excess))
            .with_signature(CompressedSignature::new_from_schnorr(kernel_signature))
            .build()
            .unwrap();

        block_template.body.add_kernel(kernel_new);
        block_template.body.sort();

        let new_block = match handler.get_new_block(block_template).await {
            Ok(b) => b,
            Err(CommsInterfaceError::ChainStorageError(ChainStorageError::InvalidArguments { message, .. })) => {
                return Err(obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(message),
                ));
            },
            Err(CommsInterfaceError::ChainStorageError(ChainStorageError::CannotCalculateNonTipMmr(msg))) => {
                let status = Status::with_details(
                    tonic::Code::FailedPrecondition,
                    msg,
                    Bytes::from_static(b"CannotCalculateNonTipMmr"),
                );
                return Err(obscure_error_if_true(report_error_flag, status));
            },
            Err(e) => {
                return Err(obscure_error_if_true(
                    report_error_flag,
                    Status::internal(e.to_string()),
                ));
            },
        };
        let fees = new_block.body.get_total_fee().map_err(|_| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument("Invalid fees in block".to_string()),
            )
        })?;
        let algo = new_block.header.pow.pow_algo;
        let gen_hash = handler
            .get_header(0)
            .await
            .map_err(|_| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument("Tari genesis block not found".to_string()),
                )
            })?
            .ok_or_else(|| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::not_found("Tari genesis block not found".to_string()),
                )
            })?
            .hash()
            .to_vec();
        // construct response
        let block_hash = new_block.hash().to_vec();
        let mining_hash = match new_block.header.pow.pow_algo {
            PowAlgorithm::Sha3x => new_block.header.mining_hash().to_vec(),
            PowAlgorithm::RandomXT => new_block.header.mining_hash().to_vec(),
            PowAlgorithm::RandomXM => new_block.header.merge_mining_hash().to_vec(),
            PowAlgorithm::Cuckaroo => new_block.header.mining_hash().to_vec(),
        };
        let block: Option<tari_rpc::Block> = Some(
            new_block
                .try_into()
                .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e)))?,
        );

        let new_template = handler.get_new_block_template(algo, 0).await.map_err(|e| {
            warn!(
                target: LOG_TARGET,
                "Could not get new block template: {e}"
            );
            obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
        })?;

        let pow = algo as i32;

        let miner_data = tari_rpc::MinerData {
            reward: new_template.reward.into(),
            target_difficulty: new_template.target_difficulty.as_u64(),
            total_fees: fees.as_u64(),
            algo: Some(tari_rpc::PowAlgo { pow_algo: pow }),
        };
        let vm_key = *handler
            .get_header(tari_rx_vm_key_height(new_template.header.height))
            .await
            .map_err(|_| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::not_found("Tari block not found ".to_string()),
                )
            })?
            .ok_or_else(|| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::not_found("Tari block not found ".to_string()),
                )
            })?
            .hash();
        let response = tari_rpc::GetNewBlockResult {
            block_hash,
            block,
            merge_mining_hash: mining_hash,
            tari_unique_id: gen_hash,
            miner_data: Some(miner_data),
            vm_key: vm_key.to_vec(),
        };
        trace!(target: LOG_TARGET, "Sending GetNewBlock response to client");
        Ok(Response::new(response))
    }

    async fn get_new_block_blob(
        &self,
        request: Request<tari_rpc::NewBlockTemplate>,
    ) -> Result<Response<tari_rpc::GetNewBlockBlobResult>, Status> {
        self.check_method_enabled(GrpcMethod::GetNewBlockBlob)?;
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        trace!(target: LOG_TARGET, "Incoming GRPC request for get new block blob");
        let block_template = decode_new_block_template(
            request,
            &self.consensus_rules,
            "Invalid block template",
            report_error_flag,
        )?;

        let mut handler = self.node_service.clone();

        let new_block = match handler.get_new_block(block_template).await {
            Ok(b) => b,
            Err(CommsInterfaceError::ChainStorageError(ChainStorageError::InvalidArguments { message, .. })) => {
                return Err(obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(message),
                ));
            },
            Err(CommsInterfaceError::ChainStorageError(ChainStorageError::CannotCalculateNonTipMmr(msg))) => {
                let status = Status::with_details(
                    tonic::Code::FailedPrecondition,
                    msg,
                    Bytes::from_static(b"CannotCalculateNonTipMmr"),
                );
                return Err(obscure_error_if_true(report_error_flag, status));
            },
            Err(e) => {
                return Err(obscure_error_if_true(
                    report_error_flag,
                    Status::internal(e.to_string()),
                ));
            },
        };
        // construct response
        let block_hash = new_block.hash().to_vec();
        let mining_hash = match new_block.header.pow.pow_algo {
            PowAlgorithm::Sha3x => new_block.header.mining_hash().to_vec(),
            PowAlgorithm::RandomXT => new_block.header.mining_hash().to_vec(),
            PowAlgorithm::RandomXM => new_block.header.merge_mining_hash().to_vec(),
            PowAlgorithm::Cuckaroo => new_block.header.mining_hash().to_vec(),
        };
        let gen_hash = handler
            .get_header(0)
            .await
            .map_err(|_| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument("Tari genesis block not found".to_string()),
                )
            })?
            .ok_or_else(|| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::not_found("Tari genesis block not found".to_string()),
                )
            })?
            .hash()
            .to_vec();

        let (header, block_body) = new_block.into_header_body();
        let mut header_bytes = Vec::new();
        BorshSerialize::serialize(&header, &mut header_bytes)
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?;
        let mut block_body_bytes = Vec::new();
        BorshSerialize::serialize(&block_body, &mut block_body_bytes)
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?;
        let response = tari_rpc::GetNewBlockBlobResult {
            block_hash,
            header: header_bytes,
            block_body: block_body_bytes,
            merge_mining_hash: mining_hash,
            utxo_mr: header.output_mr.to_vec(),
            tari_unique_id: gen_hash,
        };
        trace!(target: LOG_TARGET, "Sending GetNewBlockBlob response to client");
        Ok(Response::new(response))
    }

    async fn submit_block(
        &self,
        request: Request<tari_rpc::Block>,
    ) -> Result<Response<tari_rpc::SubmitBlockResponse>, Status> {
        self.check_method_enabled(GrpcMethod::SubmitBlock)?;
        let report_error_flag = self.report_error_flag();
        let block = decode_submit_block_request(request.into_inner(), &self.consensus_rules, report_error_flag)?;
        let block_height = block.header.height;
        trace!(target: LOG_TARGET, "Miner submitted block: {block}");
        info!(
            target: LOG_TARGET,
            "Received SubmitBlock #{block_height} request from client"
        );

        let mut handler = self.node_service.clone();
        let block_hash = handler
            .submit_block(block)
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?
            .to_vec();

        trace!(
            target: LOG_TARGET,
            "Sending SubmitBlock #{block_height} response to client"
        );
        Ok(Response::new(tari_rpc::SubmitBlockResponse { block_hash }))
    }

    async fn submit_block_blob(
        &self,
        request: Request<tari_rpc::BlockBlobRequest>,
    ) -> Result<Response<tari_rpc::SubmitBlockResponse>, Status> {
        self.check_method_enabled(GrpcMethod::SubmitBlockBlob)?;
        let report_error_flag = self.report_error_flag();
        trace!(target: LOG_TARGET, "Received block blob from miner: {request:?}");
        let request = request.into_inner();
        trace!(target: LOG_TARGET, "request: {request:?}");
        let block = decode_block_blob(
            &request.header_blob,
            &request.body_blob,
            &self.consensus_rules,
            report_error_flag,
        )?;
        let block_height = block.header.height;
        trace!(target: LOG_TARGET, "Miner submitted block: {block}");
        info!(
            target: LOG_TARGET,
            "Received SubmitBlock #{block_height} request from client"
        );

        let mut handler = self.node_service.clone();
        let block_hash = handler
            .submit_block(block)
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?
            .to_vec();

        trace!(
            target: LOG_TARGET,
            "Sending SubmitBlock #{block_height} response to client"
        );
        Ok(Response::new(tari_rpc::SubmitBlockResponse { block_hash }))
    }

    async fn submit_transaction(
        &self,
        request: Request<tari_rpc::SubmitTransactionRequest>,
    ) -> Result<Response<tari_rpc::SubmitTransactionResponse>, Status> {
        self.check_method_enabled(GrpcMethod::SubmitTransaction)?;
        let report_error_flag = self.report_error_flag();
        let txn = decode_submit_transaction_request(request.into_inner(), &self.consensus_rules, report_error_flag)?;
        trace!(
            target: LOG_TARGET,
            "Received SubmitTransaction request from client ({} kernels, {} outputs, {} inputs)",
            txn.body.kernels().len(),
            txn.body.outputs().len(),
            txn.body.inputs().len()
        );

        let first_kernel_sig = txn.first_kernel_excess_sig().cloned();
        let mut handler = self.mempool_service.clone();
        let res = handler.submit_transaction(txn).await.map_err(|e| {
            error!(target: LOG_TARGET, "Error submitting:{e}");
            obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
        })?;
        let response = match res {
            TxStorageResponse::UnconfirmedPool => tari_rpc::SubmitTransactionResponse {
                result: tari_rpc::SubmitTransactionResult::Accepted.into(),
            },
            TxStorageResponse::ReorgPool |
            TxStorageResponse::NotStoredAlreadySpent |
            TxStorageResponse::NotStoredAlreadyMined => {
                // Only this exact transaction being in the chain counts as mined; anything else is a double spend
                let is_mined = match first_kernel_sig {
                    Some(sig) => !self
                        .node_service
                        .clone()
                        .get_kernel_by_excess_sig(sig)
                        .await
                        .map_err(|e| {
                            error!(target: LOG_TARGET, "Error looking up the rejected transaction's kernel: {e}");
                            obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
                        })?
                        .is_empty(),
                    None => false,
                };
                let result = if is_mined {
                    tari_rpc::SubmitTransactionResult::AlreadyMined
                } else {
                    tari_rpc::SubmitTransactionResult::Rejected
                };
                tari_rpc::SubmitTransactionResponse { result: result.into() }
            },
            TxStorageResponse::NotStored(_) |
            TxStorageResponse::NotStoredOrphan |
            TxStorageResponse::NotStoredConsensus(_) |
            TxStorageResponse::NotStoredFeeTooLow |
            TxStorageResponse::NotStoredValidatorNodeSlotTaken |
            TxStorageResponse::NotStoredTimeLocked => tari_rpc::SubmitTransactionResponse {
                result: tari_rpc::SubmitTransactionResult::Rejected.into(),
            },
            // Not a validation failure: it may be stored once the mempool changes
            TxStorageResponse::NotStoredMempoolPolicy(_) => tari_rpc::SubmitTransactionResponse {
                result: tari_rpc::SubmitTransactionResult::NotProcessableAtThisTime.into(),
            },
        };

        trace!(target: LOG_TARGET, "Sending SubmitTransaction response to client");
        Ok(Response::new(response))
    }

    async fn transaction_state(
        &self,
        request: Request<tari_rpc::TransactionStateRequest>,
    ) -> Result<Response<tari_rpc::TransactionStateResponse>, Status> {
        self.check_method_enabled(GrpcMethod::TransactionState)?;
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        let excess_sig: CompressedSignature = request
            .excess_sig
            .ok_or_else(|| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument("excess_sig not provided".to_string()),
                )
            })?
            .try_into()
            .map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(format!("excess_sig could not be converted '{e}'")),
                )
            })?;
        trace!(
            target: LOG_TARGET,
            "Received TransactionState request from client ({} excess_sig)",
            excess_sig
                .to_json()
                .unwrap_or_else(|e| format!("Failed to serialize signature '{e}'")),
        );
        let mut node_handler = self.node_service.clone();
        let mut mem_handler = self.mempool_service.clone();

        let base_node_response = node_handler
            .get_kernel_by_excess_sig(excess_sig.clone())
            .await
            .map_err(|e| {
                error!(target: LOG_TARGET, "Error submitting query:{e}");
                obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
            })?;

        if !base_node_response.is_empty() {
            let response = tari_rpc::TransactionStateResponse {
                result: tari_rpc::TransactionLocation::Mined.into(),
            };
            trace!(
                target: LOG_TARGET,
                "Sending Transaction state response to client {response:?}"
            );
            return Ok(Response::new(response));
        }

        // Base node does not yet know of kernel excess sig, lets ask the mempool
        let res = mem_handler
            .get_transaction_state_by_excess_sig(excess_sig.clone())
            .await
            .map_err(|e| {
                error!(target: LOG_TARGET, "Error submitting query:{e}");
                obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
            })?;
        let response = match res {
            TxStorageResponse::UnconfirmedPool => tari_rpc::TransactionStateResponse {
                result: tari_rpc::TransactionLocation::Mempool.into(),
            },
            TxStorageResponse::ReorgPool | TxStorageResponse::NotStoredAlreadySpent => {
                tari_rpc::TransactionStateResponse {
                    result: tari_rpc::TransactionLocation::Unknown.into(), /* We return Unknown here as the mempool
                                                                            * should not think its mined, but the
                                                                            * node does not think it is. */
                }
            },
            TxStorageResponse::NotStored(_) |
            TxStorageResponse::NotStoredConsensus(_) |
            TxStorageResponse::NotStoredOrphan |
            TxStorageResponse::NotStoredFeeTooLow |
            TxStorageResponse::NotStoredValidatorNodeSlotTaken |
            TxStorageResponse::NotStoredMempoolPolicy(_) |
            TxStorageResponse::NotStoredTimeLocked |
            TxStorageResponse::NotStoredAlreadyMined => tari_rpc::TransactionStateResponse {
                result: tari_rpc::TransactionLocation::NotStored.into(),
            },
        };

        trace!(
            target: LOG_TARGET,
            "Sending Transaction state response to client {response:?}"
        );
        Ok(Response::new(response))
    }

    async fn get_peers(
        &self,
        _request: Request<tari_rpc::GetPeersRequest>,
    ) -> Result<Response<Self::GetPeersStream>, Status> {
        self.check_method_enabled(GrpcMethod::GetPeers)?;
        let report_error_flag = self.report_error_flag();
        trace!(target: LOG_TARGET, "Incoming GRPC request for get all peers");

        let peers = self
            .comms
            .peer_manager()
            .all(None)
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;
        let peers: Vec<tari_rpc::Peer> = peers.into_iter().map(|p| p.into()).collect();
        let (mut tx, rx) = mpsc::channel(peers.len());
        task::spawn(async move {
            for peer in peers {
                let response = tari_rpc::GetPeersResponse { peer: Some(peer) };
                if tx.send(Ok(response)).await.is_err() {
                    warn!(
                        target: LOG_TARGET,
                        "[get_peers] Request was cancelled while sending a response"
                    );
                    return;
                }
            }
        });

        trace!(target: LOG_TARGET, "Sending peers response to client");
        Ok(Response::new(rx))
    }

    // Get current blocks for list of block heights - if the request is empty the tip block is returned
    async fn get_blocks(
        &self,
        request: Request<tari_rpc::GetBlocksRequest>,
    ) -> Result<Response<Self::GetBlocksStream>, Status> {
        self.check_method_enabled(GrpcMethod::GetBlocks)?;
        let remote_addr = request.remote_addr();
        // Held by the stream task for as long as it runs
        let slot = match try_reserve_get_blocks_slot(&self.get_blocks_slots) {
            Ok(slot) => slot,
            Err(status) => {
                if let Some(num_suppressed) = self.get_blocks_rejected_warnings.should_warn() {
                    warn!(
                        target: LOG_TARGET,
                        "[get_blocks] Rejected a request from {}: all {GET_BLOCKS_MAX_CONCURRENT_STREAMS} stream slots \
                         are taken ({num_suppressed} similar warning(s) suppressed)",
                        display_client_addr(remote_addr)
                    );
                }
                return Err(status);
            },
        };
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        trace!(
            target: LOG_TARGET,
            "[get_blocks] Serving {} height(s) to {}",
            request.heights.len(),
            display_client_addr(remote_addr)
        );
        trace!(
            target: LOG_TARGET,
            "Incoming GRPC request for GetBlocks: {:?}", request.heights
        );

        let heights = resolve_requested_heights(self.node_service.clone(), request.heights, report_error_flag).await?;

        // Only fetch the heights that were actually requested: sparse requests are grouped into maximal contiguous
        // runs and each run is paged individually, so the number of blocks hydrated is bounded by the number of
        // requested heights and not by the span between the lowest and highest requested height.
        let pages = height_pages(&heights, GET_BLOCKS_PAGE_SIZE)
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::invalid_argument(e)))?;

        let handler = self.node_service.clone();
        let (tx, cut_off, response) = get_blocks_channel(GET_BLOCKS_CHANNEL_SIZE);
        task::spawn(stream_blocks(
            handler,
            pages,
            tx,
            cut_off,
            report_error_flag,
            slot,
            remote_addr,
            self.get_blocks_cut_off_warnings.clone(),
        ));

        trace!(target: LOG_TARGET, "Sending GetBlocks response stream to client");
        Ok(Response::new(response))
    }

    async fn get_tip_info(
        &self,
        _request: Request<tari_rpc::Empty>,
    ) -> Result<Response<tari_rpc::TipInfoResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetTipInfo)?;
        let report_error_flag = self.report_error_flag();
        trace!(target: LOG_TARGET, "Incoming GRPC request for BN tip data");

        let mut handler = self.node_service.clone();
        let failed_checkpoints = self
            .tari_pulse
            .as_ref()
            .map(|handle| *handle.get_failed_checkpoints_notifier())
            .unwrap_or(false);

        let meta = handler
            .get_metadata()
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;

        // Determine if we are bootstrapped
        let status_watch = self.state_machine_handle.get_status_info_watch();
        let state: tari_rpc::BaseNodeState = (&status_watch.borrow().state_info).into();
        let response = tari_rpc::TipInfoResponse {
            metadata: Some(meta.into()),
            initial_sync_achieved: status_watch.borrow().bootstrapped,
            base_node_state: state.into(),
            failed_checkpoints,
        };

        trace!(target: LOG_TARGET, "Sending MetaData response to client");
        Ok(Response::new(response))
    }

    async fn search_kernels(
        &self,
        request: Request<tari_rpc::SearchKernelsRequest>,
    ) -> Result<Response<Self::SearchKernelsStream>, Status> {
        self.check_method_enabled(GrpcMethod::SearchKernels)?;
        let report_error_flag = self.report_error_flag();
        trace!(target: LOG_TARGET, "Incoming GRPC request for SearchKernels");
        let request = request.into_inner();
        check_query_size(request.signatures.len(), "signatures", report_error_flag)?;

        let kernels = request
            .signatures
            .into_iter()
            .map(|s| s.try_into())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(format!("Invalid signatures provided: {e}")),
                )
            })?;

        let mut handler = self.node_service.clone();

        let (mut tx, rx) = mpsc::channel(GET_BLOCKS_PAGE_SIZE);
        task::spawn(async move {
            let blocks = match handler.get_blocks_with_kernels(kernels).await {
                Err(err) => {
                    warn!(
                        target: LOG_TARGET,
                        "Error communicating with local base node: {err:?}"
                    );
                    return;
                },
                Ok(data) => data,
            };
            for block in blocks {
                let result = block.try_into().map_err(|err| {
                    obscure_error_if_true(
                        report_error_flag,
                        Status::internal(format!("Could not provide block:{err}")),
                    )
                });
                if tx.send(result).await.is_err() {
                    warn!(
                        target: LOG_TARGET,
                        "[search_kernels] Request was cancelled while sending a response"
                    );
                    return;
                }
            }
        });

        trace!(target: LOG_TARGET, "Sending SearchKernels response stream to client");
        Ok(Response::new(rx))
    }

    async fn search_utxos(
        &self,
        request: Request<tari_rpc::SearchUtxosRequest>,
    ) -> Result<Response<Self::SearchUtxosStream>, Status> {
        self.check_method_enabled(GrpcMethod::SearchUtxos)?;
        let report_error_flag = self.report_error_flag();
        trace!(target: LOG_TARGET, "Incoming GRPC request for SearchUtxos");
        let request = request.into_inner();
        check_query_size(request.commitments.len(), "commitments", report_error_flag)?;

        let outputs = request
            .commitments
            .into_iter()
            .map(|s| CompressedCommitment::from_canonical_bytes(&s))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(format!("Invalid commitments provided '{e}'")),
                )
            })?;

        let mut handler = self.node_service.clone();

        let (mut tx, rx) = mpsc::channel(GET_BLOCKS_PAGE_SIZE);
        task::spawn(async move {
            let blocks = match handler.fetch_blocks_with_utxos(outputs).await {
                Err(err) => {
                    warn!(
                        target: LOG_TARGET,
                        "Error communicating with local base node: {err:?}"
                    );
                    return;
                },
                Ok(data) => data,
            };
            for block in blocks {
                let result = block.try_into().map_err(|err| {
                    obscure_error_if_true(
                        report_error_flag,
                        Status::internal(format!("Could not provide block:{err}")),
                    )
                });
                if tx.send(result).await.is_err() {
                    warn!(
                        target: LOG_TARGET,
                        "[search_utxos] Request was cancelled while sending a response"
                    );
                    return;
                }
            }
        });

        trace!(target: LOG_TARGET, "Sending SearchUtxos response stream to client");
        Ok(Response::new(rx))
    }

    #[allow(clippy::useless_conversion)]
    async fn fetch_matching_utxos(
        &self,
        request: Request<tari_rpc::FetchMatchingUtxosRequest>,
    ) -> Result<Response<Self::FetchMatchingUtxosStream>, Status> {
        self.check_method_enabled(GrpcMethod::FetchMatchingUtxos)?;
        let report_error_flag = self.report_error_flag();
        trace!(target: LOG_TARGET, "Incoming GRPC request for FetchMatchingUtxos");
        let request = request.into_inner();
        check_query_size(request.hashes.len(), "hashes", report_error_flag)?;

        let hashes = request
            .hashes
            .into_iter()
            .map(|s| s.try_into())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(format!("Invalid hashes provided '{e}'")),
                )
            })?;

        let mut handler = self.node_service.clone();

        let (mut tx, rx) = mpsc::channel(GET_BLOCKS_PAGE_SIZE);
        task::spawn(async move {
            let outputs = match handler.fetch_matching_utxos(hashes).await {
                Err(err) => {
                    warn!(
                        target: LOG_TARGET,
                        "Error communicating with local base node: {err:?}"
                    );
                    let _ = tx
                        .send(Err(obscure_error_if_true(
                            report_error_flag,
                            Status::internal(format!("Error communicating with local base node: {err}")),
                        )))
                        .await;
                    return;
                },
                Ok(data) => data,
            };
            for output in outputs {
                match grpc_output_with_payref(output, None) {
                    Ok(output) => {
                        let resp = tari_rpc::FetchMatchingUtxosResponse { output: Some(output) };
                        if tx.send(Ok(resp)).await.is_err() {
                            warn!(
                                target: LOG_TARGET,
                                "[fetch_matching_utxos] Request was cancelled while sending a response"
                            );
                            return;
                        }
                    },
                    Err(err) => {
                        let _ = tx
                            .send(Err(obscure_error_if_true(
                                report_error_flag,
                                Status::internal(format!("Error communicating with local base node: {err}")),
                            )))
                            .await;
                        return;
                    },
                }
            }
        });

        trace!(
            target: LOG_TARGET,
            "Sending FindMatchingUtxos response stream to client"
        );
        Ok(Response::new(rx))
    }

    async fn get_block_timing(
        &self,
        request: Request<tari_rpc::HeightRequest>,
    ) -> Result<Response<tari_rpc::BlockTimingResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetBlockTiming)?;
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        trace!(
            target: LOG_TARGET,
            "Incoming GRPC request for GetBlockTiming: from_tip: {:?} start_height: {:?} end_height: {:?}",
            request.from_tip,
            request.start_height,
            request.end_height
        );

        let mut handler = self.node_service.clone();
        let (start, end) = get_heights(&request, handler.clone())
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, e))?;

        check_range_len(start, end, BLOCK_TIMING_MAX_BLOCKS).map_err(|e| {
            warn!(target: LOG_TARGET, "GetBlockTiming request rejected: {}", e.message());
            obscure_error_if_true(report_error_flag, e)
        })?;

        let headers = handler.get_headers(start..=end).await.map_err(|err| {
            obscure_error_if_true(
                report_error_flag,
                Status::internal(format!("Could not provide headers:{err}")),
            )
        })?;
        let headers = headers.into_iter().map(|h| h.into_header()).rev().collect::<Vec<_>>();

        let (max, min, avg) = BlockHeader::timing_stats(&headers);

        let response = tari_rpc::BlockTimingResponse { max, min, avg };
        trace!(target: LOG_TARGET, "Sending GetBlockTiming response to client");
        Ok(Response::new(response))
    }

    async fn get_constants(
        &self,
        request: Request<tari_rpc::BlockHeight>,
    ) -> Result<Response<tari_rpc::ConsensusConstants>, Status> {
        self.check_method_enabled(GrpcMethod::GetConstants)?;
        let report_error_flag = self.report_error_flag();
        trace!(target: LOG_TARGET, "Incoming GRPC request for GetConstants",);
        trace!(target: LOG_TARGET, "Sending GetConstants response to client");

        let block_height = request.into_inner().block_height;

        let consensus_manager = BaseNodeConsensusManager::builder(self.network.as_network())
            .build()
            .map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::unknown(format!("Could not retrieve consensus manager '{e}'")),
                )
            })?;
        let consensus_constants = consensus_manager.consensus_constants(block_height);

        Ok(Response::new(tari_rpc::ConsensusConstants::from(
            consensus_constants.clone(),
        )))
    }

    async fn get_block_size(
        &self,
        request: Request<tari_rpc::BlockGroupRequest>,
    ) -> Result<Response<tari_rpc::BlockGroupResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetBlockSize)?;
        let report_error_flag = self.report_error_flag();
        get_block_group(
            self.node_service.clone(),
            request,
            BlockGroupType::BlockSize,
            report_error_flag,
        )
        .await
    }

    async fn get_block_fees(
        &self,
        request: Request<tari_rpc::BlockGroupRequest>,
    ) -> Result<Response<tari_rpc::BlockGroupResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetBlockFees)?;
        let report_error_flag = self.report_error_flag();
        get_block_group(
            self.node_service.clone(),
            request,
            BlockGroupType::BlockFees,
            report_error_flag,
        )
        .await
    }

    async fn get_version(
        &self,
        _request: Request<tari_rpc::Empty>,
    ) -> Result<Response<tari_rpc::BaseNodeGetVersionResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetVersion)?;
        let resp = tari_rpc::BaseNodeGetVersionResponse {
            version: env!("CARGO_PKG_VERSION").to_string(),
            network: u32::from(self.network.as_network().as_byte()),
        };
        Ok(Response::new(resp))
    }

    async fn check_for_updates(
        &self,
        _request: Request<tari_rpc::Empty>,
    ) -> Result<Response<tari_rpc::SoftwareUpdate>, Status> {
        self.check_method_enabled(GrpcMethod::CheckForUpdates)?;
        let mut resp = tari_rpc::SoftwareUpdate::default();

        if let Some(ref update) = *self.software_updater.update_notifier().borrow() {
            resp.has_update = true;
            resp.version = update.version().to_string();
            resp.sha = update.to_hash_hex();
            resp.download_url = update.download_url().to_string();
        }

        Ok(Response::new(resp))
    }

    // Get tokens in circulations for list of block heights - if the request is empty the tip block height is used
    async fn get_tokens_in_circulation(
        &self,
        request: Request<tari_rpc::GetBlocksRequest>,
    ) -> Result<Response<Self::GetTokensInCirculationStream>, Status> {
        self.check_method_enabled(GrpcMethod::GetTokensInCirculation)?;
        let report_error_flag = self.report_error_flag();
        trace!(target: LOG_TARGET, "Incoming GRPC request for GetTokensInCirculation",);
        // Cap the heights before awaiting anything, so the decoded request buffer is not held across the await
        let heights = cap_tokens_in_circulation_heights(request.into_inner().heights);
        let tip = self
            .node_service
            .clone()
            .get_metadata()
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?
            .best_block_height();
        let heights = tokens_in_circulation_heights(heights, tip, report_error_flag)?;
        let mut unique_heights = heights.clone();
        let consensus_rules = self.consensus_rules.clone();

        let (mut tx, rx) = mpsc::channel(GET_TOKENS_IN_CIRCULATION_CHANNEL_SIZE);
        task::spawn(async move {
            // Sorting the heights and walking the emission schedule is CPU bound, so keep it off the async runtime
            // workers. The calculation stops early if the client goes away.
            let cancel_tx = tx.clone();
            let values = match task::spawn_blocking(move || {
                unique_heights.sort_unstable();
                unique_heights.dedup();
                consensus_rules.token_values_at_heights(&unique_heights, || cancel_tx.is_closed())
            })
            .await
            {
                Ok(Ok(values)) => values,
                Ok(Err(_)) if tx.is_closed() => {
                    debug!(
                        target: LOG_TARGET,
                        "[get_tokens_in_circulation] Request was cancelled while calculating token values"
                    );
                    return;
                },
                Ok(Err(e)) => {
                    warn!(target: LOG_TARGET, "[get_tokens_in_circulation] Could not calculate token values: {e}");
                    let _ignore = tx
                        .send(Err(obscure_error_if_true(
                            report_error_flag,
                            Status::internal(format!("Could not calculate token values: {e}")),
                        )))
                        .await;
                    return;
                },
                Err(e) => {
                    warn!(target: LOG_TARGET, "[get_tokens_in_circulation] Token value task failed: {e}");
                    let _ignore = tx
                        .send(Err(obscure_error_if_true(
                            report_error_flag,
                            Status::internal(format!("Token value task failed: {e}")),
                        )))
                        .await;
                    return;
                },
            };

            // Stream in request order, repeating duplicates, as the values were computed once per unique height
            for height in heights {
                let response = match value_at_height_response(&values, height) {
                    Some(response) => response,
                    None => {
                        let _ignore = tx
                            .send(Err(obscure_error_if_true(
                                report_error_flag,
                                Status::internal(format!("Token values for height {height} not found")),
                            )))
                            .await;
                        return;
                    },
                };
                if tx.send(Ok(response)).await.is_err() {
                    warn!(
                        target: LOG_TARGET,
                        "[get_tokens_in_circulation] Request was cancelled while sending a response"
                    );
                    return;
                }
            }
        });

        trace!(target: LOG_TARGET, "Sending GetTokensInCirculation response to client");
        Ok(Response::new(rx))
    }

    async fn get_sync_progress(
        &self,
        _request: Request<tari_rpc::Empty>,
    ) -> Result<Response<tari_rpc::SyncProgressResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetSyncProgress)?;
        let state = self
            .state_machine_handle
            .get_status_info_watch()
            .borrow()
            .state_info
            .clone();
        let short_desc = state.short_desc();

        let mut handler = self.node_service.clone();
        let report_error_flag = self.report_error_flag();
        let meta = handler
            .get_metadata()
            .await
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e.to_string())))?;

        let response = match state {
            StateInfo::HeaderSync(None) => tari_rpc::SyncProgressResponse {
                tip_height: 0,
                local_height: 0,
                state: tari_rpc::SyncState::HeaderStarting.into(),
                short_desc,
                initial_connected_peers: 0,
            },
            StateInfo::HeaderSync(Some(info)) => tari_rpc::SyncProgressResponse {
                tip_height: info.tip_height,
                local_height: info.local_height,
                state: tari_rpc::SyncState::Header.into(),
                short_desc,
                initial_connected_peers: 0,
            },
            StateInfo::Connecting(_) => tari_rpc::SyncProgressResponse {
                tip_height: 0,
                local_height: 0,
                state: tari_rpc::SyncState::BlockStarting.into(),
                short_desc,
                initial_connected_peers: 0,
            },
            StateInfo::BlockSync(info) => tari_rpc::SyncProgressResponse {
                tip_height: info.tip_height,
                local_height: info.local_height,
                state: tari_rpc::SyncState::Block.into(),
                short_desc,
                initial_connected_peers: 0,
            },
            _ => tari_rpc::SyncProgressResponse {
                tip_height: if state.is_synced() { meta.best_block_height() } else { 0 },
                local_height: if state.is_synced() { meta.best_block_height() } else { 0 },
                state: if state.is_synced() {
                    tari_rpc::SyncState::Done.into()
                } else {
                    tari_rpc::SyncState::Startup.into()
                },
                short_desc,
                initial_connected_peers: state.get_initial_connected_peers(),
            },
        };
        Ok(Response::new(response))
    }

    async fn get_sync_info(
        &self,
        _request: Request<tari_rpc::Empty>,
    ) -> Result<Response<tari_rpc::SyncInfoResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetSyncInfo)?;
        trace!(target: LOG_TARGET, "Incoming GRPC request for BN sync data");
        let response = self
            .state_machine_handle
            .get_status_info_watch()
            .borrow()
            .state_info
            .get_block_sync_info()
            .map(|info| {
                let node_ids = info.sync_peer.node_id().to_string().into_bytes();
                tari_rpc::SyncInfoResponse {
                    tip_height: info.tip_height,
                    local_height: info.local_height,
                    peer_node_id: vec![node_ids],
                }
            })
            .unwrap_or_default();

        trace!(target: LOG_TARGET, "Sending SyncData response to client");
        Ok(Response::new(response))
    }

    // casting here is okay as we cannot have more than u32 kernels in a block
    #[allow(clippy::cast_possible_truncation)]
    async fn get_header_by_hash(
        &self,
        request: Request<tari_rpc::GetHeaderByHashRequest>,
    ) -> Result<Response<tari_rpc::BlockHeaderResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetHeaderByHash)?;
        let report_error_flag = self.report_error_flag();
        let tari_rpc::GetHeaderByHashRequest { hash } = request.into_inner();
        let mut node_service = self.node_service.clone();
        let hash_hex = hash.to_hex();
        let block_hash = hash.try_into().map_err(|e| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(format!("Malformed block hash '{e}'")),
            )
        })?;
        let block = node_service
            .get_block_by_hash(block_hash)
            .await
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?
            .ok_or_else(|| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::not_found(format!("Header not found with hash `{hash_hex}`")),
                )
            })?;

        let (block, acc_data, confirmations) = block.dissolve();
        let total_block_reward = self
            .consensus_rules
            .calculate_coinbase_and_fees(block.header.height, block.body.kernels())
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::out_of_range(e)))?;

        let resp = tari_rpc::BlockHeaderResponse {
            difficulty: acc_data.achieved_difficulty.into(),
            num_transactions: block.body.kernels().len() as u32,
            confirmations,
            header: Some(block.header.into()),
            reward: total_block_reward.into(),
        };

        Ok(Response::new(resp))
    }

    async fn identify(&self, _: Request<tari_rpc::Empty>) -> Result<Response<tari_rpc::NodeIdentity>, Status> {
        self.check_method_enabled(GrpcMethod::Identify)?;
        let identity = self.comms.node_identity_ref();
        Ok(Response::new(tari_rpc::NodeIdentity {
            public_key: identity.public_key().to_vec(),
            public_addresses: identity.public_addresses().iter().map(|a| a.to_string()).collect(),
            node_id: identity.node_id().to_vec(),
        }))
    }

    async fn get_network_status(
        &self,
        _: Request<tari_rpc::Empty>,
    ) -> Result<Response<tari_rpc::NetworkStatusResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetNetworkStatus)?;
        let report_error_flag = self.report_error_flag();
        let status = self
            .comms
            .connectivity()
            .get_connectivity_status()
            .await
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?;

        let latency = self
            .liveness
            .clone()
            .get_network_avg_latency()
            .await
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?;

        let resp = tari_rpc::NetworkStatusResponse {
            status: tari_rpc::ConnectivityStatus::from(status) as i32,
            avg_latency_ms: latency
                .map(|l| u32::try_from(l.as_millis()).unwrap_or(u32::MAX))
                .unwrap_or(0),
            num_node_connections: u32::try_from(status.num_connected_nodes()).map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::internal(format!("Error converting usize to u32 '{e}'")),
                )
            })?,
        };

        Ok(Response::new(resp))
    }

    async fn list_connected_peers(
        &self,
        _: Request<tari_rpc::Empty>,
    ) -> Result<Response<tari_rpc::ListConnectedPeersResponse>, Status> {
        self.check_method_enabled(GrpcMethod::ListConnectedPeers)?;
        let report_error_flag = self.report_error_flag();
        let mut connectivity = self.comms.connectivity();
        let peer_manager = self.comms.peer_manager();
        let connected_peers = connectivity
            .get_active_connections()
            .await
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?;

        let node_ids = connected_peers
            .iter()
            .map(|c| c.peer_node_id())
            .cloned()
            .collect::<Vec<_>>();
        let peers = peer_manager
            .get_peers_by_node_ids(&node_ids)
            .await
            .map_err(|err| Status::internal(err.to_string()))?;
        if peers.len() != node_ids.len() {
            let mut error_response = Vec::new();
            node_ids.iter().for_each(|node_id| {
                if !peers.iter().any(|p| p.node_id == *node_id) {
                    warn!(target: LOG_TARGET, "Peer '{node_id}' not found");
                    error_response.push(format!("'{node_id}'"));
                }
            });
            if !error_response.is_empty() {
                return Err(Status::not_found(format!(
                    "Peer(s) not found: {}",
                    error_response.join(", ")
                )));
            }
        }

        let resp = tari_rpc::ListConnectedPeersResponse {
            connected_peers: peers.into_iter().map(Into::into).collect(),
        };

        Ok(Response::new(resp))
    }

    async fn get_mempool_stats(
        &self,
        _: Request<tari_rpc::Empty>,
    ) -> Result<Response<tari_rpc::MempoolStatsResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetMempoolStats)?;
        let report_error_flag = self.report_error_flag();
        let mut mempool_handle = self.mempool_service.clone();

        let mempool_stats = mempool_handle.get_mempool_stats().await.map_err(|e| {
            error!(target: LOG_TARGET, "Error submitting query:{e}");
            obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
        })?;

        let response = tari_rpc::MempoolStatsResponse {
            unconfirmed_txs: mempool_stats.unconfirmed_txs,
            reorg_txs: mempool_stats.reorg_txs,
            unconfirmed_weight: mempool_stats.unconfirmed_weight,
        };

        Ok(Response::new(response))
    }

    async fn get_shard_key(
        &self,
        request: Request<tari_rpc::GetShardKeyRequest>,
    ) -> Result<Response<tari_rpc::GetShardKeyResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetShardKey)?;
        let request = request.into_inner();
        let report_error_flag = self.report_error_flag();
        let mut handler = self.node_service.clone();
        let public_key = CompressedPublicKey::from_canonical_bytes(&request.public_key)
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::invalid_argument(e.to_string())))?;

        let epoch = request.epoch;

        let validator_node = handler
            .get_validator_node(None, public_key)
            .await
            .map_err(|e| {
                error!(target: LOG_TARGET, "Error {e}");
                obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
            })?
            .ok_or_else(|| Status::not_found("Validator node not found"))?;

        if validator_node.activation_epoch.as_u64() > epoch {
            return Err(Status::not_found(format!(
                "Validator node found but not active for epoch {epoch}"
            )));
        }

        Ok(Response::new(tari_rpc::GetShardKeyResponse {
            shard_key: validator_node.shard_key.to_vec(),
        }))
    }

    async fn get_active_validator_nodes(
        &self,
        request: Request<tari_rpc::GetActiveValidatorNodesRequest>,
    ) -> Result<Response<Self::GetActiveValidatorNodesStream>, Status> {
        self.check_method_enabled(GrpcMethod::GetActiveValidatorNodes)?;
        let request = request.into_inner();
        trace!(target: LOG_TARGET, "Incoming GRPC request for GetActiveValidatorNodes");

        let mut handler = self.node_service.clone();
        let (mut tx, rx) = mpsc::channel(1000);

        let sidechain_id = if request.sidechain_id.is_empty() {
            None
        } else {
            Some(
                CompressedPublicKey::from_canonical_bytes(&request.sidechain_id)
                    .map_err(|e| Status::invalid_argument(format!("Invalid sidechain_id '{e}'")))?,
            )
        };

        task::spawn(async move {
            let active_validator_nodes = match handler.get_active_validator_nodes(request.height, sidechain_id).await {
                Err(err) => {
                    warn!(target: LOG_TARGET, "Base node service error: {err}");
                    return;
                },
                Ok(data) => data,
            };

            for ValidatorNodeRegistrationInfo {
                public_key,
                sidechain_id,
                shard_key,
                activation_epoch,
                original_registration,
                minimum_value_promise,
            } in active_validator_nodes
            {
                let active_validator_node = tari_rpc::GetActiveValidatorNodesResponse {
                    public_key: public_key.to_vec(),
                    shard_key: shard_key.to_vec(),
                    sidechain_id: sidechain_id.as_ref().map(|n| n.to_vec()).unwrap_or_default(),
                    claim_public_key: original_registration.claim_public_key().to_vec(),
                    minimum_value_promise: minimum_value_promise.as_u64(),
                    activation_epoch: activation_epoch.as_u64(),
                };

                if tx.send(Ok(active_validator_node)).await.is_err() {
                    trace!(
                        target: LOG_TARGET,
                        "[get_active_validator_nodes] Client has disconnected before stream completed"
                    );
                    return;
                }
            }
        });
        trace!(
            target: LOG_TARGET,
            "Sending GetActiveValidatorNodes response stream to client"
        );
        Ok(Response::new(rx))
    }

    async fn get_side_chain_utxos(
        &self,
        request: Request<tari_rpc::GetSideChainUtxosRequest>,
    ) -> Result<Response<Self::GetSideChainUtxosStream>, Status> {
        self.check_method_enabled(GrpcMethod::GetSideChainUtxos)?;
        get_side_chain_utxos(self.node_service.clone(), request, self.report_error_flag()).await
    }

    #[allow(clippy::too_many_lines)]
    async fn search_payment_references_via_output_hash(
        &self,
        request: Request<tari_rpc::FetchMatchingUtxosRequest>,
    ) -> Result<Response<Self::SearchPaymentReferencesViaOutputHashStream>, Status> {
        self.check_method_enabled(GrpcMethod::SearchPaymentReferencesViaOutputHash)?;
        let report_error_flag = self.report_error_flag();
        let request = request.into_inner();
        trace!(
            target: LOG_TARGET,
            "Incoming GRPC request for SearchPaymentReferencesViaOutputHash: {} hashes",
            request.hashes.len()
        );
        check_query_size(request.hashes.len(), "hashes", report_error_flag)?;

        let hashes = request
            .hashes
            .into_iter()
            .map(|s| s.try_into())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                obscure_error_if_true(
                    report_error_flag,
                    Status::invalid_argument(format!("Invalid hashes provided '{e}'")),
                )
            })?;

        let mut node_service = self.node_service.clone();

        let (mut tx, rx) = mpsc::channel(GET_BLOCKS_PAGE_SIZE);
        task::spawn(async move {
            for output_hash in &hashes {
                let mut response = tari_rpc::PaymentReferenceResponse::default();
                match node_service.fetch_mined_info_by_output_hash(output_hash).await {
                    Ok(mined_info) => {
                        let has_output = mined_info.output.is_some();
                        let has_input = mined_info.input.is_some();
                        if let Some(output_info) = mined_info.output {
                            response.payment_reference_hex =
                                generate_payment_reference(&output_info.header_hash, output_hash).to_hex();
                            response.block_height = output_info.mined_height;
                            response.block_hash = output_info.header_hash.to_vec();
                            response.mined_timestamp = output_info.mined_timestamp;
                            response.commitment = output_info.output.commitment.to_vec();
                            response.min_value_promise = output_info.output.minimum_value_promise.as_u64();
                            response.output_hash = output_info.output.hash().to_vec();
                        }
                        if let Some(input_info) = mined_info.input {
                            response.is_spent = true;
                            response.spent_height = input_info.spent_height;
                            response.spent_block_hash = input_info.header_hash.to_vec();
                            response.spent_timestamp = input_info.spent_timestamp;
                            if response.output_hash.is_empty() {
                                response.output_hash = input_info.input.output_hash().to_vec();
                            }
                        }
                        if has_output || has_input {
                            trace!(
                                target: LOG_TARGET,
                                "GRPC request SearchPaymentReferencesViaOutputHash for {output_hash} found"
                            );
                            if tx.send(Ok(response)).await.is_err() {
                                return;
                            }
                        }
                    },
                    Err(e) => {
                        warn!(target: LOG_TARGET, "Error looking up mined info via output hash {output_hash}: {e}");
                        let error = obscure_error_if_true(
                            report_error_flag,
                            Status::internal(format!("Mined info via output hash  lookup error: {e}")),
                        );
                        if tx.send(Err(error)).await.is_err() {
                            break;
                        }
                    },
                }
            }
        });

        trace!(
            target: LOG_TARGET,
            "Sending SearchPaymentReferencesViaOutputHash response stream to client"
        );
        Ok(Response::new(rx))
    }

    #[allow(clippy::too_many_lines)]
    async fn search_payment_references(
        &self,
        request: Request<tari_rpc::SearchPaymentReferencesRequest>,
    ) -> Result<Response<Self::SearchPaymentReferencesStream>, Status> {
        self.check_method_enabled(GrpcMethod::SearchPaymentReferences)?;
        let request = request.into_inner();
        let report_error_flag = self.report_error_flag();

        trace!(
            target: LOG_TARGET,
            "Incoming GRPC request for SearchPaymentReferences: {} PayRefs",
            request.payment_reference_hex.len()
        );
        check_query_size(
            request
                .payment_reference_hex
                .len()
                .saturating_add(request.payment_reference_bytes.len()),
            "payment references",
            report_error_flag,
        )?;

        let (mut tx, rx) = mpsc::channel(100);
        let mut node_service = self.node_service.clone();

        task::spawn(async move {
            let mut payrefs = Vec::new();
            for payref_hex in request.payment_reference_hex {
                // Validate PayRef format (64 hex chars = 32 bytes)
                if payref_hex.len() != 64 || !payref_hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    let error = obscure_error_if_true(
                        report_error_flag,
                        Status::invalid_argument(format!("Invalid PayRef format: {payref_hex}")),
                    );
                    if tx.send(Err(error)).await.is_err() {
                        break;
                    }
                    continue;
                }

                // Convert hex to FixedHash
                let payref_bytes = match FixedHash::from_hex(&payref_hex) {
                    Ok(v) => v,
                    Err(e) => {
                        let error = obscure_error_if_true(
                            report_error_flag,
                            Status::invalid_argument(format!("Invalid PayRef hex: {payref_hex}, {e}")),
                        );
                        if tx.send(Err(error)).await.is_err() {
                            break;
                        }
                        continue;
                    },
                };
                payrefs.push(payref_bytes);
            }
            for payref_bytes in request.payment_reference_bytes {
                let payref_fixed_hash = match FixedHash::try_from(payref_bytes.clone()) {
                    Ok(v) => v,
                    Err(e) => {
                        let error = obscure_error_if_true(
                            report_error_flag,
                            Status::invalid_argument(format!("Invalid PayRef bytes {}, {}", payref_bytes.to_hex(), e)),
                        );
                        if tx.send(Err(error)).await.is_err() {
                            break;
                        }
                        continue;
                    },
                };
                payrefs.push(payref_fixed_hash);
            }
            for payref in payrefs {
                let mut response = tari_rpc::PaymentReferenceResponse::default();
                match node_service.fetch_mined_info_by_payref(&payref).await {
                    Ok(mined_info) => {
                        let has_output = mined_info.output.is_some();
                        let has_input = mined_info.input.is_some();
                        if let Some(output_info) = mined_info.output {
                            response.payment_reference_hex = payref.to_hex();
                            response.block_height = output_info.mined_height;
                            response.block_hash = output_info.header_hash.to_vec();
                            response.mined_timestamp = output_info.mined_timestamp;
                            response.commitment = output_info.output.commitment.to_vec();
                            response.min_value_promise = output_info.output.minimum_value_promise.as_u64();
                            response.output_hash = output_info.output.hash().to_vec();
                        }
                        if let Some(input_info) = mined_info.input {
                            response.is_spent = true;
                            response.spent_height = input_info.spent_height;
                            response.spent_block_hash = input_info.header_hash.to_vec();
                            response.spent_timestamp = input_info.spent_timestamp;
                            if response.output_hash.is_empty() {
                                response.output_hash = input_info.input.output_hash().to_vec();
                            }
                        }
                        if has_output || has_input {
                            trace!(target: LOG_TARGET, "GRPC request SearchPaymentReferences for {payref} found");
                            if tx.send(Ok(response)).await.is_err() {
                                return;
                            }
                        }
                    },
                    Err(e) => {
                        warn!(target: LOG_TARGET, "Error looking up PayRef {payref}: {e}");
                        let error = obscure_error_if_true(
                            report_error_flag,
                            Status::internal(format!("PayRef lookup error: {e}")),
                        );
                        if tx.send(Err(error)).await.is_err() {
                            break;
                        }
                    },
                }
            }
        });

        Ok(Response::new(rx))
    }

    async fn get_validator_node_changes(
        &self,
        request: Request<tari_rpc::GetValidatorNodeChangesRequest>,
    ) -> Result<Response<tari_rpc::GetValidatorNodeChangesResponse>, Status> {
        self.check_method_enabled(GrpcMethod::GetValidatorNodeChanges)?;
        let request = request.into_inner();
        trace!(target: LOG_TARGET, "Incoming GRPC request for GetValidatorNodeChanges");

        let mut handler = self.node_service.clone();

        let sidechain_id = Some(request.sidechain_id)
            .filter(|id| !id.is_empty())
            .map(|id| {
                CompressedPublicKey::from_canonical_bytes(&id)
                    .map_err(|e| Status::invalid_argument(format!("Invalid sidechain_id '{e}'")))
            })
            .transpose()?;

        let changes = handler
            .get_validator_node_changes(sidechain_id, VnEpoch(request.epoch))
            .await
            .map_err(|error| {
                warn!(target: LOG_TARGET, "Base node service error: {error}");
                Status::internal("Internal error!")
            })?
            .iter()
            .map(|node_change| node_change.into())
            .collect();

        Ok(Response::new(tari_rpc::GetValidatorNodeChangesResponse { changes }))
    }
}

/// Returns the number of blocks in `start..=end`, rejecting an inverted range or one longer than `max`.
fn check_range_len(start: u64, end: u64, max: u64) -> Result<u64, Status> {
    let count = end
        .checked_sub(start)
        .ok_or_else(|| Status::invalid_argument("Start height is more than end height"))?
        .saturating_add(1);
    if count > max {
        return Err(Status::invalid_argument(format!(
            "Requested {count} blocks, maximum is {max}"
        )));
    }
    Ok(count)
}

#[allow(clippy::too_many_lines)]
async fn handle_get_new_block(
    mut handler: LocalNodeCommsInterface,
    consensus_rules: &BaseNodeConsensusManager,
    request: Request<tari_rpc::NewBlockTemplate>,
    report_error_flag: bool,
) -> Result<Response<tari_rpc::GetNewBlockResult>, Status> {
    let request = request.into_inner();
    trace!(target: LOG_TARGET, "Incoming GRPC request for get new block");
    let block_template = decode_new_block_template(
        request,
        consensus_rules,
        "Malformed block template provided",
        report_error_flag,
    )?;
    let algo = block_template.header.pow.pow_algo;

    let new_block = match handler.get_new_block(block_template).await {
        Ok(b) => b,
        Err(CommsInterfaceError::ChainStorageError(ChainStorageError::InvalidArguments { message, .. })) => {
            return Err(obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(message),
            ));
        },
        Err(CommsInterfaceError::ChainStorageError(ChainStorageError::CannotCalculateNonTipMmr(msg))) => {
            let status = Status::with_details(
                tonic::Code::FailedPrecondition,
                msg,
                Bytes::from_static(b"CannotCalculateNonTipMmr"),
            );
            return Err(obscure_error_if_true(report_error_flag, status));
        },
        Err(e) => {
            return Err(obscure_error_if_true(
                report_error_flag,
                Status::internal(e.to_string()),
            ));
        },
    };

    let fees = new_block.body.get_total_fee().map_err(|_| {
        obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument("Invalid fees in block".to_string()),
        )
    })?;
    let gen_hash = handler
        .get_header(0)
        .await
        .map_err(|_| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument("Tari genesis block not found".to_string()),
            )
        })?
        .ok_or_else(|| {
            obscure_error_if_true(
                report_error_flag,
                Status::not_found("Tari genesis block not found".to_string()),
            )
        })?
        .hash()
        .to_vec();
    // construct response
    let block_hash = new_block.hash().to_vec();
    let mining_hash = match new_block.header.pow.pow_algo {
        PowAlgorithm::Sha3x => new_block.header.mining_hash().to_vec(),
        PowAlgorithm::RandomXM => new_block.header.merge_mining_hash().to_vec(),
        PowAlgorithm::RandomXT => new_block.header.mining_hash().to_vec(),
        PowAlgorithm::Cuckaroo => new_block.header.mining_hash().to_vec(),
    };
    let block: Option<tari_rpc::Block> = Some(
        new_block
            .try_into()
            .map_err(|e| obscure_error_if_true(report_error_flag, Status::internal(e)))?,
    );
    let new_template = handler.get_new_block_template(algo, 0).await.map_err(|e| {
        warn!(
            target: LOG_TARGET,
            "Could not get new block template: {e}"
        );
        obscure_error_if_true(report_error_flag, Status::internal(e.to_string()))
    })?;

    let pow = algo as i32;

    let miner_data = tari_rpc::MinerData {
        reward: new_template.reward.into(),
        target_difficulty: new_template.target_difficulty.as_u64(),
        total_fees: fees.as_u64(),
        algo: Some(tari_rpc::PowAlgo { pow_algo: pow }),
    };
    let vm_key = *handler
        .get_header(tari_rx_vm_key_height(new_template.header.height))
        .await
        .map_err(|_| {
            obscure_error_if_true(
                report_error_flag,
                Status::not_found("Tari block not found ".to_string()),
            )
        })?
        .ok_or_else(|| {
            obscure_error_if_true(
                report_error_flag,
                Status::not_found("Tari block not found ".to_string()),
            )
        })?
        .hash();
    let response = tari_rpc::GetNewBlockResult {
        block_hash,
        block,
        merge_mining_hash: mining_hash,
        tari_unique_id: gen_hash,
        miner_data: Some(miner_data),
        vm_key: vm_key.to_vec(),
    };
    trace!(target: LOG_TARGET, "Sending GetNewBlock response to client");
    Ok(Response::new(response))
}

enum BlockGroupType {
    BlockFees,
    BlockSize,
}

async fn get_block_group(
    mut handler: LocalNodeCommsInterface,
    request: Request<tari_rpc::BlockGroupRequest>,
    block_group_type: BlockGroupType,
    report_error_flag: bool,
) -> Result<Response<tari_rpc::BlockGroupResponse>, Status> {
    let request = request.into_inner();
    let calc_type_response = request.calc_type;
    let calc_type: CalcType = request.calc_type();
    let height_request: tari_rpc::HeightRequest = request.into();

    trace!(
        target: LOG_TARGET,
        "Incoming GRPC request for GetBlockSize: from_tip: {:?} start_height: {:?} end_height: {:?}",
        height_request.from_tip,
        height_request.start_height,
        height_request.end_height
    );

    let (start, end) = get_heights(&height_request, handler.clone())
        .await
        .map_err(|e| obscure_error_if_true(report_error_flag, e))?;

    check_range_len(start, end, BLOCK_GROUP_MAX_BLOCKS).map_err(|e| obscure_error_if_true(report_error_flag, e))?;

    let blocks = handler.get_blocks(start..=end, false).await.map_err(|err| {
        warn!(
            target: LOG_TARGET,
            "Error communicating with local base node: {err:?}"
        );
        obscure_error_if_true(
            report_error_flag,
            Status::internal(format!("Could not fetch blocks: {err}")),
        )
    })?;
    let extractor = match block_group_type {
        BlockGroupType::BlockFees => block_fees,
        BlockGroupType::BlockSize => block_size,
    };
    let values = blocks.iter().map(extractor).collect::<Vec<u64>>();
    let value = match calc_type {
        CalcType::Median => median(values).map(|v| vec![v]),
        CalcType::Mean => mean(values).map(|v| vec![v]),
        CalcType::Quantile => {
            return Err(obscure_error_if_true(
                report_error_flag,
                Status::unimplemented("Quantile has not been implemented"),
            ));
        },
        CalcType::Quartile => {
            return Err(obscure_error_if_true(
                report_error_flag,
                Status::unimplemented("Quartile has not been implemented"),
            ));
        },
    }
    .unwrap_or_default();
    trace!(
        target: LOG_TARGET,
        "Sending GetBlockSize response to client: {value:?}"
    );
    Ok(Response::new(tari_rpc::BlockGroupResponse {
        value,
        calc_type: calc_type_response,
    }))
}

#[allow(clippy::too_many_lines)]
async fn get_side_chain_utxos(
    mut node_service: LocalNodeCommsInterface,
    request: Request<tari_rpc::GetSideChainUtxosRequest>,
    report_error_flag: bool,
) -> Result<Response<mpsc::Receiver<Result<tari_rpc::GetSideChainUtxosResponse, Status>>>, Status> {
    let request = request.into_inner();
    trace!(target: LOG_TARGET, "Incoming GRPC request for GetSideChainUtxos");

    if request.count > GET_SIDE_CHAIN_UTXOS_MAX_BLOCKS {
        return Err(obscure_error_if_true(
            report_error_flag,
            Status::invalid_argument(format!(
                "Requested {} blocks, maximum is {GET_SIDE_CHAIN_UTXOS_MAX_BLOCKS}",
                request.count
            )),
        ));
    }

    let start_hash = Some(request.start_hash)
        .filter(|x| !x.is_empty())
        .map(FixedHash::try_from)
        .transpose()
        .map_err(|e| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument(format!("Invalid start_hash '{e}'")),
            )
        })?;

    let start_header = match start_hash {
        Some(hash) => node_service
            .get_header_by_hash(hash)
            .await
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?
            .ok_or_else(|| obscure_error_if_true(report_error_flag, Status::not_found("Start hash not found")))?,
        None => node_service
            .get_header(0)
            .await
            .map_err(|err| obscure_error_if_true(report_error_flag, Status::internal(err.to_string())))?
            .ok_or_else(|| {
                obscure_error_if_true(report_error_flag, Status::unavailable("Genesis block not available"))
            })?,
    };

    let (mut tx, rx) = mpsc::channel(10);

    if request.count == 0 {
        return Ok(Response::new(rx));
    }

    let start_height = start_header.height();
    let end_height = start_height
        .checked_add(request.count.saturating_sub(1))
        .ok_or_else(|| {
            obscure_error_if_true(
                report_error_flag,
                Status::invalid_argument("Request start height + count overflows u64"),
            )
        })?;

    task::spawn(async move {
        let mut current_hash = *start_header.hash();

        for height in start_height..=end_height {
            if tx.is_closed() {
                trace!(
                    target: LOG_TARGET,
                    "[get_side_chain_utxos] Client has disconnected before stream completed"
                );
                return;
            }

            let next_height = height.saturating_add(1);
            let (utxos, header_at_height, second_header, best_block_height) = match node_service
                .fetch_outputs_in_block_and_header_pair(current_hash, height, next_height)
                .await
            {
                Ok(res) => res,
                Err(e) => {
                    warn!(target: LOG_TARGET, "Base node service error: {e}");
                    let _ignore = tx
                        .send(Err(obscure_error_if_true(
                            report_error_flag,
                            Status::internal(e.to_string()),
                        )))
                        .await;
                    return;
                },
            };

            let is_on_main_chain = header_at_height
                .as_ref()
                .is_some_and(|header| header.height == height && header.hash() == current_hash);
            // Headers stored ahead of best_block_height during header sync do not have their bodies stored yet;
            // treat any height above best_block_height as not yet available so we never stream an empty block or
            // advertise an unstored next_block_hash.
            if is_on_main_chain && height > best_block_height {
                break;
            }
            let next_header = if height < u64::MAX && next_height <= best_block_height {
                second_header
            } else {
                None
            };
            let next_links_to_current = next_header
                .as_ref()
                .is_none_or(|header| header.prev_hash == current_hash);

            if !is_on_main_chain || !next_links_to_current {
                warn!(
                    target: LOG_TARGET,
                    "Block #{height} ({current_hash}) is not on the main chain during GetSideChainUtxos"
                );
                let _ignore = tx
                    .send(Err(obscure_error_if_true(
                        report_error_flag,
                        Status::aborted(format!("Block #{height} ({current_hash}) is not on the main chain")),
                    )))
                    .await;
                return;
            }

            let sidechain_outputs = utxos
                .into_iter()
                .filter(|u| u.features.output_type.is_sidechain_type() || u.is_burned_to_sidechain())
                .map(|o| grpc_output_with_payref(o, Some(current_hash)))
                .collect::<Result<Vec<_>, _>>();

            let next_hash = next_header.map(|header| header.hash());
            match sidechain_outputs {
                Ok(outputs) => {
                    let resp = tari_rpc::GetSideChainUtxosResponse {
                        block_info: Some(tari_rpc::BlockInfo {
                            height,
                            hash: current_hash.to_vec(),
                            next_block_hash: next_hash.map(|h| h.to_vec()).unwrap_or_default(),
                        }),
                        outputs,
                    };

                    if tx.send(Ok(resp)).await.is_err() {
                        trace!(
                            target: LOG_TARGET,
                            "[get_side_chain_utxos] Client has disconnected before stream completed"
                        );
                        return;
                    }
                },
                Err(e) => {
                    warn!(
                        target: LOG_TARGET,
                        "Error converting sidechain output for GRPC: {e}"
                    );
                    let _ignore = tx
                        .send(Err(obscure_error_if_true(
                            report_error_flag,
                            Status::internal(format!("Error converting sidechain output: {e}")),
                        )))
                        .await;
                    return;
                },
            }

            match next_hash {
                Some(hash) => {
                    current_hash = hash;
                },
                None => break,
            }
        }
    });
    trace!(
        target: LOG_TARGET,
        "Sending GetSideChainUtxos response stream to client"
    );
    Ok(Response::new(rx))
}

#[cfg(test)]
mod test {
    use tari_common::configuration::Network;
    use tari_common_types::types::{ComAndPubSignature, FixedHash, PrivateKey};
    use tari_core::blocks::genesis_block::get_genesis_block;
    use tari_script::{ExecutionStack, StackItem};
    use tari_transaction_components::{
        aggregated_body::AggregateBody,
        transaction_components::{
            KernelFeatures,
            SideChainFeature,
            SideChainFeatureData,
            TransactionInput,
            TransactionInputVersion,
            ValidatorNodeExit,
        },
    };

    use super::*;

    fn coinbase_to(address: &TariAddress) -> tari_rpc::NewBlockCoinbase {
        tari_rpc::NewBlockCoinbase {
            address: address.to_base58(),
            value: 1,
            stealth_payment: true,
            revealed_value_proof: false,
            coinbase_extra: vec![],
        }
    }

    /// Every coinbase entry is checked up front and a bad one is refused as an invalid argument naming its index.
    #[test]
    fn coinbase_target_addresses_refuses_a_bad_entry_by_index() {
        use tari_common_types::{tari_address::TariAddressFeatures, types::CompressedPublicKey};

        let constants = ConsensusConstants::mainnet().pop().unwrap();
        let refused_at = |coinbases: &[tari_rpc::NewBlockCoinbase], index: usize| {
            let status = coinbase_target_addresses(coinbases, &constants).unwrap_err();
            assert_eq!(status.code(), tonic::Code::InvalidArgument);
            assert!(
                status.message().contains(&format!("Coinbase {index}")),
                "{}",
                status.message()
            );
            status.message().to_string()
        };
        let key = || CompressedPublicKey::from_secret_key(&PrivateKey::from(7u64));
        let one_sided = |view: CompressedPublicKey, payment_id: Option<Vec<u8>>| {
            TariAddress::new_dual_address(
                view,
                key(),
                Network::LocalNet,
                TariAddressFeatures::create_one_sided_only(),
                payment_id,
            )
            .unwrap()
        };
        let good = one_sided(key(), None);
        let addresses = coinbase_target_addresses(&[coinbase_to(&good), coinbase_to(&good)], &constants).unwrap();
        assert_eq!(addresses, vec![good.clone(), good.clone()]);

        let single = TariAddress::new_single_address_with_interactive_only(key(), Network::LocalNet).unwrap();
        refused_at(&[coinbase_to(&good), coinbase_to(&single)], 1);

        let message = refused_at(&[coinbase_to(&one_sided(CompressedPublicKey::default(), None))], 0);
        assert!(message.contains("identity"), "{message}");

        let mut garbage = coinbase_to(&good);
        garbage.address = "not an address".to_string();
        refused_at(&[coinbase_to(&good), coinbase_to(&good), garbage], 2);

        // The payment id must fit the coinbase memo
        coinbase_target_addresses(&[coinbase_to(&one_sided(key(), Some(vec![1; 254])))], &constants).unwrap();
        for len in [255, 256] {
            let long = coinbase_to(&one_sided(key(), Some(vec![1; len])));
            let message = refused_at(&[coinbase_to(&good), long], 1);
            assert!(message.contains("payment id"), "{message}");
        }

        // The coinbase extra must fit the consensus limit
        assert_eq!(constants.coinbase_output_features_extra_max_length(), 256);
        let with_extra = |len: usize| tari_rpc::NewBlockCoinbase {
            coinbase_extra: vec![1; len],
            ..coinbase_to(&good)
        };
        coinbase_target_addresses(&[with_extra(256)], &constants).unwrap();
        let message = refused_at(&[coinbase_to(&good), with_extra(257)], 1);
        assert!(message.contains("coinbase extra"), "{message}");
    }

    /// A signed side-chain validator node exit feature.
    fn validator_node_exit_feature() -> SideChainFeature {
        SideChainFeature {
            data: SideChainFeatureData::ValidatorNodeExit(ValidatorNodeExit::signed(
                &PrivateKey::default(),
                Network::MainNet.as_byte(),
                None,
                VnEpoch(0),
                VnEpoch(1),
            )),
            sidechain_id: None,
        }
    }

    /// The mainnet genesis block with the given side-chain feature attached to its first output.
    fn genesis_with_sidechain_feature(feature: SideChainFeature) -> Block {
        let block = mainnet_genesis();
        let (inputs, mut outputs, kernels) = block.body.dissolve();
        outputs.first_mut().unwrap().features.sidechain_feature = Some(feature);
        Block::new(block.header, AggregateBody::new_unsorted(inputs, outputs, kernels))
    }

    /// A transaction made of the mainnet genesis outputs and kernels plus a compact input with an empty
    /// `ExecutionStack` (what a compact input carries when its `input_data` was not supplied).
    fn genesis_transaction() -> Transaction {
        let block = mainnet_genesis();
        let input = TransactionInput::new_with_output_hash(
            FixedHash::zero(),
            ExecutionStack::default(),
            ComAndPubSignature::default(),
        );
        let (_, outputs, kernels) = block.body.dissolve();
        Transaction::new(
            vec![input],
            outputs,
            kernels,
            block.header.total_kernel_offset,
            block.header.total_script_offset,
        )
    }

    #[test]
    fn a_valid_block_round_trips_unchanged_through_the_p2p_proto() {
        for block in [
            mainnet_genesis(),
            genesis_with_sidechain_feature(validator_node_exit_feature()),
        ] {
            let normalised = normalise_block_via_p2p_proto(block.clone(), true).unwrap();
            assert_eq!(normalised, block);
            assert_eq!(normalised.hash(), block.hash());
            assert_eq!(to_blobs(&normalised), to_blobs(&block));
        }
    }

    #[test]
    fn a_valid_transaction_round_trips_unchanged_through_the_p2p_proto() {
        let tx = genesis_transaction();
        assert!(!tx.body.outputs().is_empty());
        assert!(!tx.body.kernels().is_empty());

        let normalised = normalise_transaction_via_p2p_proto(tx.clone(), true).unwrap();

        assert_eq!(normalised, tx);
        assert_eq!(normalised.offset, tx.offset);
        assert_eq!(normalised.script_offset, tx.script_offset);
        assert_eq!(
            normalised.body.inputs().first().map(|i| &i.input_data),
            Some(&ExecutionStack::default())
        );
    }

    fn to_blobs(block: &Block) -> (Vec<u8>, Vec<u8>) {
        (
            borsh::to_vec(&block.header).unwrap(),
            borsh::to_vec(&block.body).unwrap(),
        )
    }

    fn mainnet_genesis() -> Block {
        get_genesis_block(Network::MainNet).block().clone()
    }

    #[test]
    fn a_valid_block_blob_round_trips_unchanged() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let block = mainnet_genesis();
        assert!(!block.body.outputs().is_empty());
        assert!(!block.body.kernels().is_empty());
        let (header_blob, body_blob) = to_blobs(&block);

        let decoded = decode_block_blob(&header_blob, &body_blob, &consensus_rules, true).unwrap();

        assert_eq!(decoded, block);
        assert_eq!(decoded.hash(), block.hash());
        assert_eq!(to_blobs(&decoded), (header_blob, body_blob));
    }

    #[test]
    fn the_input_data_of_a_compact_input_survives_the_round_trip() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let block = mainnet_genesis();
        let input = TransactionInput::new_with_output_hash(
            FixedHash::zero(),
            ExecutionStack::new(vec![StackItem::Number(42)]),
            ComAndPubSignature::default(),
        );
        let (_, outputs, kernels) = block.body.dissolve();
        let block = Block::new(block.header, AggregateBody::new_unsorted(vec![input], outputs, kernels));
        let (header_blob, body_blob) = to_blobs(&block);

        let decoded = decode_block_blob(&header_blob, &body_blob, &consensus_rules, true).unwrap();

        assert_eq!(decoded, block);
        assert_eq!(
            decoded.body.inputs().first().map(|i| &i.input_data),
            Some(&ExecutionStack::new(vec![StackItem::Number(42)]))
        );
    }

    // Since unknown kernel feature bits are also rejected by the borsh decoder, this test now fails on the borsh
    // step rather than on the proto round-trip. Most checks the P2P decoders
    // (`tari_core::proto::{block_header, transaction, sidechain_feature}`) apply have a borsh counterpart:
    // - canonical `total_kernel_offset` / `total_script_offset` scalars and 32-byte compressed commitments and keys
    //   (the tari_crypto borsh impls call the same `from_canonical_bytes`);
    // - known `PowAlgorithm`, kernel / input / output / output-features versions, `OutputType` and `RangeProofType`
    //   (all `#[borsh(use_discriminant = true)]`, so unknown discriminants fail);
    // - `KernelFeatures::from_bits`, the `PowData` / `CoinBaseExtra` / `MaxSizeString` / covenant length bounds,
    //   `EncryptedData::from_bytes` minimum length, and `TariScript::from_bytes` / `ExecutionStack::from_bytes` (the
    //   borsh decoders of those types apply the same checks, including the `MAX_SCRIPT_BYTES` cap on scripts).
    // `minotari_app_grpc/tests/decoder_parity.rs` checks, for a fixed set of sample values of the fields it lists, that
    // serde_json and both protobuf families (and borsh and bincode, where a sample can be expressed in them) make the
    // same accept or reject decision on a block or transaction. Fields and values it does not sample are not checked.
    #[test]
    fn a_kernel_with_an_unknown_feature_bit_is_rejected_as_invalid_argument() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let block = mainnet_genesis();
        let (inputs, outputs, mut kernels) = block.body.dissolve();
        kernels.first_mut().unwrap().features = KernelFeatures::from_bits_retain(0x04);
        let block = Block::new(block.header, AggregateBody::new_unsorted(inputs, outputs, kernels));
        let (header_blob, body_blob) = to_blobs(&block);

        let err = decode_block_blob(&header_blob, &body_blob, &consensus_rules, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
        assert!(err.message().starts_with("Malformed block: "), "{}", err.message());

        let err = decode_block_blob(&header_blob, &body_blob, &consensus_rules, false).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
        assert_eq!(err.message(), "Error has occurred. Details are obscured.");
    }

    #[test]
    fn a_truncated_blob_is_rejected_as_invalid_argument() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let (header_blob, body_blob) = to_blobs(&mainnet_genesis());

        let (_, truncated_header) = header_blob.split_last().unwrap();
        let (_, truncated_body) = body_blob.split_last().unwrap();

        let err = decode_block_blob(truncated_header, &body_blob, &consensus_rules, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
        let err = decode_block_blob(&header_blob, truncated_body, &consensus_rules, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
    }

    /// A transaction like [`genesis_transaction`] whose compact input has version V1. Serde and borsh carry the version
    /// of a compact input but neither protobuf family does, so the P2P round-trip turns it into V0: a block or
    /// transaction that skipped the round-trip would keep V1, which no peer could have sent.
    fn transaction_with_a_v1_compact_input() -> Transaction {
        let tx = genesis_transaction();
        let (mut inputs, outputs, kernels) = tx.body.dissolve();
        inputs.first_mut().unwrap().version = TransactionInputVersion::V1;
        Transaction::new(inputs, outputs, kernels, tx.offset, tx.script_offset)
    }

    fn first_input_version(body: &AggregateBody) -> TransactionInputVersion {
        body.inputs().first().unwrap().version
    }

    /// A block whose first kernel has an unknown feature bit, which the P2P conversion rejects
    fn block_with_an_unknown_kernel_feature_bit() -> Block {
        let block = mainnet_genesis();
        let (inputs, outputs, mut kernels) = block.body.dissolve();
        kernels.first_mut().unwrap().features = KernelFeatures::from_bits_retain(0x04);
        Block::new(block.header, AggregateBody::new_unsorted(inputs, outputs, kernels))
    }

    #[test]
    fn submit_block_blob_normalises_a_v1_compact_input_to_v0() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let block = mainnet_genesis();
        let tx = transaction_with_a_v1_compact_input();
        let block = Block::new(block.header, tx.body);
        assert_eq!(first_input_version(&block.body), TransactionInputVersion::V1);
        let (header_blob, body_blob) = to_blobs(&block);

        let decoded = decode_block_blob(&header_blob, &body_blob, &consensus_rules, true).unwrap();

        // Fails if `decode_block_blob` stops round-tripping through the P2P proto
        assert_eq!(first_input_version(&decoded.body), TransactionInputVersion::V0);
    }

    #[test]
    fn submit_block_blob_rejects_oversized_body_before_normalisation() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let block = mainnet_genesis();
        let constants = consensus_rules.consensus_constants(block.header.height);
        let max_kernels = usize::try_from(
            constants
                .max_block_transaction_weight()
                .checked_div(constants.transaction_weight_params().params().kernel_weight)
                .unwrap(),
        )
        .unwrap()
        .checked_add(1)
        .unwrap();
        let sample_kernel = block.body.kernels().first().unwrap().clone();
        // 1 kernel over the consensus block kernel limit (9,000 non-coinbase + 1 coinbase = 9,001 on MainNet).
        let oversized_body =
            AggregateBody::new_unsorted(vec![], vec![], vec![sample_kernel; max_kernels.checked_add(1).unwrap()]);
        let oversized_block = Block::new(block.header, oversized_body);
        let (header_blob, body_blob) = to_blobs(&oversized_block);

        let err = decode_block_blob(&header_blob, &body_blob, &consensus_rules, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
        assert!(
            err.message().contains("exceeds maximum block transaction weight"),
            "{}",
            err.message()
        );

        let err = decode_block_blob(&header_blob, &body_blob, &consensus_rules, false).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
        assert_eq!(err.message(), "Error has occurred. Details are obscured.");
    }

    /// The gRPC conversion currently makes the same accept or reject decision as the P2P one on every value
    /// `minotari_app_grpc/tests/decoder_parity.rs` samples, and neither carries the compact input version, so these
    /// tests pass with or without the P2P round-trip in `decode_submit_block_request`. They pin the handler's decode
    /// step as a whole; the round-trip is there for fields the parity tests do not sample.
    #[test]
    fn submit_block_decodes_through_the_p2p_proto() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let block = mainnet_genesis();
        let decoded = decode_submit_block_request(
            tari_rpc::Block::try_from(block.clone()).unwrap(),
            &consensus_rules,
            true,
        )
        .unwrap();
        assert_eq!(decoded, block);

        let tx = transaction_with_a_v1_compact_input();
        let block = Block::new(mainnet_genesis().header, tx.body);
        let decoded =
            decode_submit_block_request(tari_rpc::Block::try_from(block).unwrap(), &consensus_rules, true).unwrap();
        assert_eq!(first_input_version(&decoded.body), TransactionInputVersion::V0);

        let request = tari_rpc::Block::try_from(block_with_an_unknown_kernel_feature_bit()).unwrap();
        let err = decode_submit_block_request(request, &consensus_rules, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
    }

    #[test]
    fn submit_transaction_decodes_through_the_p2p_proto() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let request = |tx: Transaction| tari_rpc::SubmitTransactionRequest {
            transaction: Some(tari_rpc::Transaction::try_from(tx).unwrap()),
        };
        let tx = genesis_transaction();
        assert_eq!(
            decode_submit_transaction_request(request(tx.clone()), &consensus_rules, true).unwrap(),
            tx
        );

        let decoded =
            decode_submit_transaction_request(request(transaction_with_a_v1_compact_input()), &consensus_rules, true)
                .unwrap();
        assert_eq!(first_input_version(&decoded.body), TransactionInputVersion::V0);

        let block = block_with_an_unknown_kernel_feature_bit();
        let tx = Transaction::new(
            vec![],
            block.body.outputs().clone(),
            block.body.kernels().clone(),
            block.header.total_kernel_offset,
            block.header.total_script_offset,
        );
        let err = decode_submit_transaction_request(request(tx), &consensus_rules, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);

        let err = decode_submit_transaction_request(
            tari_rpc::SubmitTransactionRequest { transaction: None },
            &consensus_rules,
            true,
        )
        .unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
    }

    #[tokio::test]
    async fn get_new_block_rejects_oversized_body_before_prepare_new_block() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        use futures::StreamExt;
        use tari_core::base_node::comms_interface::{CommsInterfaceError, NodeCommsRequest};
        use tari_service_framework::reply_channel;

        let (request_tx, mut request_rx) = reply_channel::unbounded();
        let (block_tx, _block_rx) = reply_channel::unbounded();
        let (block_event_tx, _block_event_rx) = tokio::sync::broadcast::channel(1);
        let prepare_called = Arc::new(AtomicBool::new(false));
        let prepare_recorded = prepare_called.clone();
        task::spawn(async move {
            while let Some(request) = request_rx.next().await {
                let (request, reply) = request.split();
                if matches!(request, NodeCommsRequest::GetNewBlock(_)) {
                    prepare_recorded.store(true, Ordering::SeqCst);
                }
                let _result = reply.send(Err(CommsInterfaceError::UnexpectedApiResponse));
            }
        });
        let handler = LocalNodeCommsInterface::new(request_tx, block_tx, block_event_tx);
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let constants = consensus_rules.consensus_constants(1);
        let oversized_inputs = usize::try_from(
            constants
                .max_block_transaction_weight()
                .checked_div(constants.transaction_weight_params().params().input_weight)
                .unwrap(),
        )
        .unwrap()
        .checked_add(1)
        .unwrap();

        let template = tari_rpc::NewBlockTemplate {
            header: Some(tari_rpc::NewBlockHeaderTemplate {
                height: 1,
                prev_hash: vec![0u8; 32],
                total_kernel_offset: vec![0u8; 32],
                total_script_offset: vec![0u8; 32],
                pow: Some(tari_rpc::ProofOfWork {
                    pow_algo: 0,
                    pow_data: Vec::new(),
                }),
                ..Default::default()
            }),
            body: Some(tari_rpc::AggregateBody {
                inputs: vec![tari_rpc::TransactionInput::default(); oversized_inputs],
                ..Default::default()
            }),
            ..Default::default()
        };

        let status = handle_get_new_block(handler, &consensus_rules, Request::new(template), true)
            .await
            .unwrap_err();
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert!(status.message().contains("AggregateBody minimum weight"));
        assert!(!prepare_called.load(Ordering::SeqCst));
    }

    #[test]
    fn block_and_transaction_request_decoders_enforce_body_size_bounds() {
        let consensus_rules = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let constants = consensus_rules.consensus_constants(0);
        let max_tx_outputs = usize::try_from(
            constants
                .max_block_transaction_weight()
                .checked_div(constants.transaction_weight_params().params().output_weight)
                .unwrap(),
        )
        .unwrap();

        // A transaction gets zero coinbase allowance, so max_tx_outputs + 1 is rejected before element conversion.
        let tx_req = tari_rpc::SubmitTransactionRequest {
            transaction: Some(tari_rpc::Transaction {
                body: Some(tari_rpc::AggregateBody {
                    outputs: vec![tari_rpc::TransactionOutput::default(); max_tx_outputs.checked_add(1).unwrap()],
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };
        let err = decode_submit_transaction_request(tx_req, &consensus_rules, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
        assert!(err.message().contains("AggregateBody minimum weight"));

        let max_block_outputs = max_tx_outputs
            .checked_add(usize::try_from(constants.max_block_coinbase_count()).unwrap())
            .unwrap();
        let block_req = tari_rpc::Block {
            header: Some(tari_rpc::BlockHeader {
                height: 1,
                ..Default::default()
            }),
            body: Some(tari_rpc::AggregateBody {
                outputs: vec![tari_rpc::TransactionOutput::default(); max_block_outputs.checked_add(1).unwrap()],
                ..Default::default()
            }),
        };
        let err = decode_submit_block_request(block_req, &consensus_rules, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
        assert!(err.message().contains("AggregateBody minimum weight"));
    }

    #[test]
    fn tokens_in_circulation_heights_are_bounded_by_the_tip() {
        let err = tokens_in_circulation_heights(vec![5, 11, 3], 10, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
        assert!(err.message().contains("11"));
        assert!(err.message().contains("10"));

        let err = tokens_in_circulation_heights(vec![u64::MAX], 10, true).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);

        assert_eq!(tokens_in_circulation_heights(vec![], 10, true).unwrap(), vec![10]);
        assert_eq!(tokens_in_circulation_heights(vec![10, 0, 10], 10, true).unwrap(), vec![
            10, 0, 10
        ]);
    }

    #[test]
    fn tokens_in_circulation_heights_are_capped_in_a_fresh_vector() {
        let heights = cap_tokens_in_circulation_heights(vec![1; GET_TOKENS_IN_CIRCULATION_MAX_HEIGHTS + 1]);
        assert_eq!(heights.len(), GET_TOKENS_IN_CIRCULATION_MAX_HEIGHTS);
        assert!(heights.capacity() <= GET_TOKENS_IN_CIRCULATION_MAX_HEIGHTS);

        assert_eq!(cap_tokens_in_circulation_heights(vec![3, 1, 3]), vec![3, 1, 3]);
        assert!(cap_tokens_in_circulation_heights(vec![]).is_empty());
    }

    #[test]
    fn tokens_in_circulation_streams_in_request_order() {
        let consensus_manager = BaseNodeConsensusManager::builder(Network::MainNet).build().unwrap();
        let heights = tokens_in_circulation_heights(vec![1000, 5, 20_000, 5, 0, 1000], 20_000, true).unwrap();
        let mut unique_heights = heights.clone();
        unique_heights.sort_unstable();
        unique_heights.dedup();
        let values = consensus_manager
            .token_values_at_heights(&unique_heights, || false)
            .unwrap();

        let responses = heights
            .iter()
            .map(|height| value_at_height_response(&values, *height).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(responses.iter().map(|r| r.height).collect::<Vec<_>>(), vec![
            1000, 5, 20_000, 5, 0, 1000
        ]);
        for response in responses {
            let height = response.height;
            assert_eq!(response, tari_rpc::ValueAtHeightResponse {
                circulating_supply: consensus_manager
                    .total_tokens_circulating_at_height(height)
                    .unwrap()
                    .into(),
                height,
                mined_rewards: consensus_manager.block_rewards_mined_at_height(height).unwrap().into(),
                spendable_rewards: consensus_manager
                    .block_rewards_spendable_at_height(height)
                    .unwrap()
                    .into(),
                spendable_pre_mine: consensus_manager.pre_mine_spendable_at_height(height).unwrap().into(),
                total_spendable: consensus_manager
                    .total_tokens_spendable_at_height(height)
                    .unwrap()
                    .into(),
                total_pre_mine: consensus_manager.total_pre_mine_in_genesis_block().into(),
                time_locked_pre_mine: consensus_manager.time_locked_pre_mine(height).unwrap().into(),
            });
        }

        assert!(value_at_height_response(&values, 6).is_none());
    }

    /// A mock base node at `tip` that records every block range it is asked for and answers with one empty block per
    /// height, or with an error when `fail_fetch` is set.
    fn mock_node_service(
        tip: u64,
        fail_fetch: bool,
    ) -> (
        LocalNodeCommsInterface,
        std::sync::Arc<std::sync::Mutex<Vec<std::ops::RangeInclusive<u64>>>>,
    ) {
        use futures::StreamExt;
        use tari_common_types::chain_metadata::ChainMetadata;
        use tari_core::base_node::comms_interface::{CommsInterfaceError, NodeCommsRequest, NodeCommsResponse};
        use tari_node_components::blocks::{BlockHeaderAccumulatedData, HistoricalBlock};
        use tari_service_framework::reply_channel;

        let (request_tx, mut request_rx) = reply_channel::unbounded();
        let (block_tx, _block_rx) = reply_channel::unbounded();
        let (block_event_tx, _block_event_rx) = tokio::sync::broadcast::channel(1);
        let requested = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = requested.clone();
        task::spawn(async move {
            while let Some(request) = request_rx.next().await {
                let (request, reply) = request.split();
                let response = match request {
                    NodeCommsRequest::FetchMatchingBlocks { range, .. } => {
                        recorded.lock().unwrap().push(range.clone());
                        if fail_fetch {
                            Err(CommsInterfaceError::UnexpectedApiResponse)
                        } else {
                            let blocks = range
                                .map(|height| {
                                    let mut header = BlockHeader::new(0);
                                    header.height = height;
                                    HistoricalBlock::new(
                                        Block::new(header, AggregateBody::empty()),
                                        1,
                                        BlockHeaderAccumulatedData::genesis(FixedHash::zero(), PrivateKey::default()),
                                    )
                                })
                                .collect();
                            Ok(NodeCommsResponse::HistoricalBlocks(blocks))
                        }
                    },
                    NodeCommsRequest::GetChainMetadata => Ok(NodeCommsResponse::ChainMetadata(
                        ChainMetadata::new(tip, FixedHash::zero(), 0, 0, 1.into(), 0).unwrap(),
                    )),
                    _ => Err(CommsInterfaceError::UnexpectedApiResponse),
                };
                let _result = reply.send(response);
            }
        });
        (
            LocalNodeCommsInterface::new(request_tx, block_tx, block_event_tx),
            requested,
        )
    }

    fn block_group_request(from_tip: u64, start_height: u64, end_height: u64) -> Request<tari_rpc::BlockGroupRequest> {
        Request::new(tari_rpc::BlockGroupRequest {
            from_tip,
            start_height,
            end_height,
            calc_type: CalcType::Mean.into(),
        })
    }

    #[tokio::test]
    async fn block_group_rejects_a_range_over_the_limit_without_fetching() {
        let (handler, requested) = mock_node_service(2_000, false);
        let status = get_block_group(
            handler,
            block_group_request(0, 0, 1_000),
            BlockGroupType::BlockSize,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert!(requested.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn block_group_accepts_a_range_at_the_limit() {
        let (handler, requested) = mock_node_service(2_000, false);
        get_block_group(handler, block_group_request(0, 0, 999), BlockGroupType::BlockFees, true)
            .await
            .unwrap();
        assert_eq!(*requested.lock().unwrap(), vec![0..=999]);
    }

    #[tokio::test]
    async fn block_group_reports_a_fetch_error_as_internal() {
        let (handler, _requested) = mock_node_service(2_000, true);
        let status = get_block_group(handler, block_group_request(0, 0, 10), BlockGroupType::BlockSize, true)
            .await
            .unwrap_err();
        assert_eq!(status.code(), tonic::Code::Internal);
    }

    #[tokio::test]
    async fn block_group_limit_applies_to_the_from_tip_range() {
        let (handler, requested) = mock_node_service(2_000_000, false);
        let status = get_block_group(
            handler,
            block_group_request(5_000, 0, 0),
            BlockGroupType::BlockSize,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert!(requested.lock().unwrap().is_empty());

        let (handler, requested) = mock_node_service(2_000_000, false);
        get_block_group(handler, block_group_request(999, 0, 0), BlockGroupType::BlockSize, true)
            .await
            .unwrap();
        assert_eq!(*requested.lock().unwrap(), vec![1_999_001..=2_000_000]);
    }

    #[test]
    fn check_range_len_counts_both_ends() {
        let max = BLOCK_TIMING_MAX_BLOCKS;
        assert_eq!(
            check_range_len(1, 0, max).unwrap_err().code(),
            tonic::Code::InvalidArgument
        );
        assert_eq!(check_range_len(5, 5, max).unwrap(), 1);
        assert_eq!(check_range_len(0, max - 1, max).unwrap(), max);
        assert_eq!(
            check_range_len(0, max, max).unwrap_err().code(),
            tonic::Code::InvalidArgument
        );
        assert_eq!(check_range_len(u64::MAX - (max - 1), u64::MAX, max).unwrap(), max);
        assert_eq!(
            check_range_len(0, u64::MAX, max).unwrap_err().code(),
            tonic::Code::InvalidArgument
        );
        assert_eq!(
            check_range_len(0, GET_DIFFICULTY_MAX_HEIGHTS, GET_DIFFICULTY_MAX_HEIGHTS)
                .unwrap_err()
                .message(),
            format!(
                "Requested {} blocks, maximum is {GET_DIFFICULTY_MAX_HEIGHTS}",
                GET_DIFFICULTY_MAX_HEIGHTS + 1
            )
        );
    }

    #[test]
    fn enabled_grpc_methods_logs_mining_methods_when_mining_enabled_with_default_allow_list() {
        let mut config = BaseNodeConfig::default();
        config.mining_enabled = true;
        let lines = enabled_grpc_methods_log_lines(&config);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines.first().unwrap(),
            &format!("Enabled gRPC methods: {MINING_METHODS:?}")
        );
        assert_eq!(
            lines.get(1).unwrap(),
            &format!("gRPC methods enabled by `mining_enabled`: {MINING_METHODS:?}")
        );
        assert_eq!(MINING_METHODS.len(), 13);
    }

    #[test]
    fn enabled_grpc_methods_logs_only_custom_allow_list_when_flags_are_off() {
        let custom_list = vec![
            GrpcMethod::GetVersion,
            GrpcMethod::GetTipInfo,
            GrpcMethod::ListHeaders,
            GrpcMethod::GetTemplateRegistrations,
        ];
        let mut config = BaseNodeConfig::default();
        config.mining_enabled = false;
        config.second_layer_grpc_enabled = false;
        config.grpc_server_allow_methods = custom_list.into();
        let expected = vec![GrpcMethod::GetVersion, GrpcMethod::GetTipInfo, GrpcMethod::ListHeaders];
        let lines = enabled_grpc_methods_log_lines(&config);
        assert_eq!(lines, vec![format!("Enabled gRPC methods: {expected:?}")]);
    }

    #[test]
    fn enabled_grpc_methods_logs_second_layer_methods_when_second_layer_enabled_with_default_allow_list() {
        let mut config = BaseNodeConfig::default();
        config.second_layer_grpc_enabled = true;
        let lines = enabled_grpc_methods_log_lines(&config);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines.first().unwrap(),
            &format!("Enabled gRPC methods: {SECOND_LAYER_METHODS:?}")
        );
        assert_eq!(
            lines.get(1).unwrap(),
            &format!("gRPC methods enabled by `second_layer_grpc_enabled`: {SECOND_LAYER_METHODS:?}")
        );
        assert_eq!(SECOND_LAYER_METHODS.len(), 11);
    }

    #[test]
    fn enabled_grpc_methods_deduplicates_across_sources_and_logs_both_flag_lines() {
        let custom_list = vec![
            GrpcMethod::GetVersion,
            GrpcMethod::GetTipInfo,
            GrpcMethod::GetPeers,
            GrpcMethod::GetTemplateRegistrations,
        ];
        let mut config = BaseNodeConfig::default();
        config.mining_enabled = true;
        config.second_layer_grpc_enabled = true;
        config.grpc_server_allow_methods = custom_list.into();

        let mut expected_enabled = vec![GrpcMethod::GetVersion, GrpcMethod::GetTipInfo, GrpcMethod::GetPeers];
        for &m in MINING_METHODS.iter().chain(SECOND_LAYER_METHODS.iter()) {
            if !expected_enabled.contains(&m) {
                expected_enabled.push(m);
            }
        }
        assert!(!expected_enabled.contains(&GrpcMethod::GetTemplateRegistrations));

        let lines = enabled_grpc_methods_log_lines(&config);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines.first().unwrap(),
            &format!("Enabled gRPC methods: {expected_enabled:?}")
        );
        assert_eq!(
            lines.get(1).unwrap(),
            &format!("gRPC methods enabled by `mining_enabled`: {MINING_METHODS:?}")
        );
        assert_eq!(
            lines.get(2).unwrap(),
            &format!("gRPC methods enabled by `second_layer_grpc_enabled`: {SECOND_LAYER_METHODS:?}")
        );
    }

    #[derive(Clone)]
    struct MockSideChainBlock {
        header: BlockHeader,
        outputs: Vec<tari_transaction_components::transaction_components::TransactionOutput>,
    }

    fn build_mock_chain(heights: usize) -> Vec<MockSideChainBlock> {
        let genesis = mainnet_genesis();
        let regular_output = genesis.body.outputs().first().unwrap().clone();
        let mut sidechain_output = regular_output.clone();
        sidechain_output.features.output_type =
            tari_transaction_components::transaction_components::OutputType::ValidatorNodeRegistration;
        sidechain_output.features.sidechain_feature = Some(validator_node_exit_feature());

        let mut chain = Vec::with_capacity(heights);
        let mut prev_header: Option<BlockHeader> = None;
        for height in 0..heights {
            let mut header = match prev_header {
                None => {
                    let mut h = BlockHeader::new(0);
                    h.height = 0;
                    h
                },
                Some(ref prev) => BlockHeader::from_previous(prev),
            };
            header.nonce = u64::try_from(height).unwrap();
            let outputs = if height == 1 {
                vec![regular_output.clone(), sidechain_output.clone()]
            } else {
                vec![regular_output.clone()]
            };
            prev_header = Some(header.clone());
            chain.push(MockSideChainBlock { header, outputs });
        }
        chain
    }

    struct MockPauseHook {
        pause_at_height: u64,
        paused_tx: tokio::sync::oneshot::Sender<()>,
        resume_rx: tokio::sync::oneshot::Receiver<()>,
    }

    #[allow(clippy::type_complexity)]
    fn mock_side_chain_node_service(
        chain: std::sync::Arc<std::sync::Mutex<Vec<MockSideChainBlock>>>,
        fail_at_height: Option<u64>,
    ) -> (LocalNodeCommsInterface, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        mock_side_chain_node_service_with_options(chain, fail_at_height, None, None)
    }

    #[allow(clippy::type_complexity, clippy::too_many_lines)]
    fn mock_side_chain_node_service_with_options(
        chain: std::sync::Arc<std::sync::Mutex<Vec<MockSideChainBlock>>>,
        fail_at_height: Option<u64>,
        mut pause_hook: Option<MockPauseHook>,
        best_block_height_override: Option<u64>,
    ) -> (LocalNodeCommsInterface, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use futures::StreamExt;
        use tari_core::base_node::comms_interface::{CommsInterfaceError, NodeCommsRequest, NodeCommsResponse};
        use tari_node_components::blocks::{BlockHeaderAccumulatedData, ChainHeader};
        use tari_service_framework::reply_channel;

        let (request_tx, mut request_rx) = reply_channel::unbounded();
        let (block_tx, _block_rx) = reply_channel::unbounded();
        let (block_event_tx, _block_event_rx) = tokio::sync::broadcast::channel(1);
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = calls.clone();

        let to_chain_header = |header: BlockHeader| {
            let mut acc = BlockHeaderAccumulatedData::genesis(FixedHash::zero(), PrivateKey::default());
            acc.hash = header.hash();
            ChainHeader::try_construct(header, acc).unwrap()
        };

        task::spawn(async move {
            while let Some(request) = request_rx.next().await {
                let (request, reply) = request.split();
                let response = match request {
                    NodeCommsRequest::GetHeaderByHash(hash) => {
                        recorded.lock().unwrap().push("GetHeaderByHash".to_string());
                        let guard = chain.lock().unwrap();
                        let found = guard
                            .iter()
                            .find(|b| b.header.hash() == hash)
                            .map(|b| to_chain_header(b.header.clone()));
                        Ok(NodeCommsResponse::BlockHeader(found))
                    },
                    NodeCommsRequest::FetchHeaders(range) => {
                        recorded.lock().unwrap().push(format!("FetchHeaders({range:?})"));
                        let guard = chain.lock().unwrap();
                        let headers = range
                            .filter_map(|h| guard.iter().find(|b| b.header.height == h))
                            .map(|b| to_chain_header(b.header.clone()))
                            .collect();
                        Ok(NodeCommsResponse::BlockHeaders(headers))
                    },
                    NodeCommsRequest::FetchOutputsInBlockAndHeaderPair {
                        block_hash,
                        first_height,
                        second_height,
                    } => {
                        if let Some(hook) = pause_hook.take_if(|hook| hook.pause_at_height == first_height) {
                            let _sent = hook.paused_tx.send(());
                            let _resumed = hook.resume_rx.await;
                        }
                        recorded
                            .lock()
                            .unwrap()
                            .push(format!("FetchPair({first_height},{second_height})"));
                        if fail_at_height == Some(first_height) {
                            Err(CommsInterfaceError::UnexpectedApiResponse)
                        } else {
                            let guard = chain.lock().unwrap();
                            let best_block_height = best_block_height_override
                                .unwrap_or_else(|| guard.last().map(|b| b.header.height).unwrap_or(0));
                            let outputs = guard
                                .iter()
                                .find(|b| b.header.hash() == block_hash && b.header.height <= best_block_height)
                                .map(|b| b.outputs.clone())
                                .unwrap_or_default();
                            let first_header = guard
                                .iter()
                                .find(|b| b.header.height == first_height)
                                .map(|b| b.header.clone());
                            let second_header = guard
                                .iter()
                                .find(|b| b.header.height == second_height)
                                .map(|b| b.header.clone());
                            Ok(NodeCommsResponse::OutputsInBlockAndHeaderPair {
                                outputs,
                                first_header: Box::new(first_header),
                                second_header: Box::new(second_header),
                                best_block_height,
                            })
                        }
                    },
                    _ => Err(CommsInterfaceError::UnexpectedApiResponse),
                };
                let _result = reply.send(response);
            }
        });

        (
            LocalNodeCommsInterface::new(request_tx, block_tx, block_event_tx),
            calls,
        )
    }

    #[tokio::test]
    async fn side_chain_utxos_rejects_a_count_over_the_limit_without_fetching() {
        let chain = std::sync::Arc::new(std::sync::Mutex::new(build_mock_chain(4)));
        let (handler, calls) = mock_side_chain_node_service(chain.clone(), None);

        let over_limit = GET_SIDE_CHAIN_UTXOS_MAX_BLOCKS.saturating_add(1);
        let status = get_side_chain_utxos(
            handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: over_limit,
            }),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert_eq!(
            status.message(),
            format!("Requested {over_limit} blocks, maximum is {GET_SIDE_CHAIN_UTXOS_MAX_BLOCKS}")
        );
        assert!(calls.lock().unwrap().is_empty());

        let (handler, calls) = mock_side_chain_node_service(chain, None);
        let obscured = get_side_chain_utxos(
            handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: u64::MAX,
            }),
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(obscured.code(), tonic::Code::InvalidArgument);
        assert_eq!(obscured.message(), "Error has occurred. Details are obscured.");
        assert!(calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn side_chain_utxos_validates_start_hash_and_zero_count() {
        use futures::StreamExt;

        let chain = std::sync::Arc::new(std::sync::Mutex::new(build_mock_chain(3)));
        let (handler, calls) = mock_side_chain_node_service(chain.clone(), None);

        // Malformed start_hash fails before touching node_service
        let bad_hash = get_side_chain_utxos(
            handler.clone(),
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![1, 2, 3],
                count: 5,
            }),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(bad_hash.code(), tonic::Code::InvalidArgument);
        assert!(calls.lock().unwrap().is_empty());

        // Unknown start_hash returns NotFound
        let missing = get_side_chain_utxos(
            handler.clone(),
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![0xAA; 32],
                count: 0,
            }),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(missing.code(), tonic::Code::NotFound);

        // count == 0 returns an empty stream without scanning block outputs
        calls.lock().unwrap().clear();
        let mut rx = get_side_chain_utxos(
            handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: 0,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();
        assert!(rx.next().await.is_none());
        assert_eq!(*calls.lock().unwrap(), vec!["FetchHeaders(0..=0)"]);

        // Overflowing start_height + count - 1 is rejected with InvalidArgument
        let mut high_header = BlockHeader::new(0);
        high_header.height = u64::MAX;
        let high_hash = high_header.hash();
        let high_chain = std::sync::Arc::new(std::sync::Mutex::new(vec![MockSideChainBlock {
            header: high_header,
            outputs: vec![],
        }]));
        let (high_handler, _) = mock_side_chain_node_service(high_chain, None);
        let overflow = get_side_chain_utxos(
            high_handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: high_hash.to_vec(),
                count: 2,
            }),
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(overflow.code(), tonic::Code::InvalidArgument);
    }

    #[tokio::test]
    async fn side_chain_utxos_accepts_limit_filters_outputs_and_populates_block_info() {
        use futures::StreamExt;

        let blocks = build_mock_chain(4);
        let hashes: Vec<FixedHash> = blocks.iter().map(|b| b.header.hash()).collect();
        let chain = std::sync::Arc::new(std::sync::Mutex::new(blocks));
        let (handler, _) = mock_side_chain_node_service(chain, None);

        let rx = get_side_chain_utxos(
            handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: GET_SIDE_CHAIN_UTXOS_MAX_BLOCKS,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();

        let items: Vec<_> = rx.map(|r| r.unwrap()).collect().await;
        assert_eq!(items.len(), 4);

        for (idx, item) in items.iter().enumerate() {
            let info = item.block_info.as_ref().unwrap();
            assert_eq!(info.height, u64::try_from(idx).unwrap());
            assert_eq!(info.hash, hashes.get(idx).unwrap().to_vec());
            let expected_next = hashes
                .get(idx.saturating_add(1))
                .map(|h| h.to_vec())
                .unwrap_or_default();
            assert_eq!(info.next_block_hash, expected_next);
            if idx == 1 {
                assert_eq!(item.outputs.len(), 1);
            } else {
                assert!(item.outputs.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn side_chain_utxos_stops_at_best_block_when_headers_are_stored_ahead_of_bodies() {
        use futures::StreamExt;

        // 4 headers stored (heights 0..=3), but best_block_height is 1 (heights 2..=3 have headers only, no bodies).
        let blocks = build_mock_chain(4);
        let hashes: Vec<FixedHash> = blocks.iter().map(|b| b.header.hash()).collect();
        let header2_hash = *hashes.get(2).unwrap();
        let chain = std::sync::Arc::new(std::sync::Mutex::new(blocks));
        let (handler, _) = mock_side_chain_node_service_with_options(chain.clone(), None, None, Some(1));

        let rx = get_side_chain_utxos(
            handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: 4,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();

        let items: Vec<_> = rx.map(|r| r.unwrap()).collect().await;
        assert_eq!(items.len(), 2);
        let b0 = items.first().unwrap().block_info.as_ref().unwrap();
        assert_eq!(b0.height, 0);
        assert_eq!(b0.next_block_hash, hashes.get(1).unwrap().to_vec());

        // At best_block_height (1), next_block_hash must be empty rather than pointing to header-only height 2
        let b1 = items.get(1).unwrap().block_info.as_ref().unwrap();
        assert_eq!(b1.height, 1);
        assert!(b1.next_block_hash.is_empty());

        // Starting directly at a header-only height above best_block_height ends the stream cleanly with 0 items
        let (handler_above, _) = mock_side_chain_node_service_with_options(chain, None, None, Some(1));
        let rx_above = get_side_chain_utxos(
            handler_above,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: header2_hash.to_vec(),
                count: 2,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();
        let items_above: Vec<_> = rx_above.collect().await;
        assert!(items_above.is_empty());
    }

    #[tokio::test]
    async fn side_chain_utxos_propagates_storage_error_on_stream() {
        use futures::StreamExt;

        let chain = std::sync::Arc::new(std::sync::Mutex::new(build_mock_chain(3)));
        let (handler, _) = mock_side_chain_node_service(chain, Some(1));

        let mut rx = get_side_chain_utxos(
            handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: 3,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();

        let first = rx.next().await.unwrap().unwrap();
        assert_eq!(first.block_info.unwrap().height, 0);

        let second = rx.next().await.unwrap().unwrap_err();
        assert_eq!(second.code(), tonic::Code::Internal);
        assert!(rx.next().await.is_none());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn side_chain_utxos_aborts_on_mid_stream_reorg() {
        use futures::StreamExt;

        let mut blocks = build_mock_chain(3);
        let orphaned_b1_hash = blocks.get(1).unwrap().header.hash();
        let mut fork_b1 = BlockHeader::from_previous(&blocks.first().unwrap().header);
        fork_b1.nonce = 999;

        // Case 1: broken parent linkage between height #1 (`fork_b1`) and height #2 (still pointing at `orphaned_b1`)
        let chain = std::sync::Arc::new(std::sync::Mutex::new(blocks.clone()));
        let (handler, _) = mock_side_chain_node_service(chain.clone(), None);

        blocks.get_mut(1).unwrap().header = fork_b1.clone();
        assert_ne!(
            blocks.get(2).unwrap().header.prev_hash,
            blocks.get(1).unwrap().header.hash()
        );
        assert_eq!(blocks.get(2).unwrap().header.prev_hash, orphaned_b1_hash);
        *chain.lock().unwrap() = blocks;

        let mut rx = get_side_chain_utxos(
            handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: 3,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();

        let first = rx.next().await.unwrap().unwrap();
        assert_eq!(first.block_info.unwrap().height, 0);

        let aborted = rx.next().await.unwrap().unwrap_err();
        assert_eq!(aborted.code(), tonic::Code::Aborted);
        assert!(rx.next().await.is_none());

        // Case 2: height #1 is replaced by `fork_b1` after `start_header` (`start_b1`) was resolved, before the stream
        // task reads height #1 (`header_at_height.hash() != current_hash`).
        let mut rewound_blocks = build_mock_chain(2);
        let start_b1 = rewound_blocks.get(1).unwrap().clone();
        let start_b1_hash = start_b1.header.hash();
        let rewound_chain = std::sync::Arc::new(std::sync::Mutex::new(vec![rewound_blocks.remove(0), start_b1]));
        let (handler2, _) = mock_side_chain_node_service(rewound_chain.clone(), None);

        let mut rx2 = get_side_chain_utxos(
            handler2,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: start_b1_hash.to_vec(),
                count: 2,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();

        rewound_chain.lock().unwrap().get_mut(1).unwrap().header = fork_b1;

        let err = rx2.next().await.unwrap().unwrap_err();
        assert_eq!(err.code(), tonic::Code::Aborted);
        assert!(rx2.next().await.is_none());

        // Case 3: true between-block reorg — stream emits block #0 from a valid 3-block chain, pauses before fetching
        // height #1, then heights #1..=#2 are replaced with a valid competing fork carrying sidechain outputs.
        // Resuming must abort immediately without emitting an empty orphaned block #1 or competing-fork outputs.
        let initial_blocks = build_mock_chain(3);
        let b0 = initial_blocks.first().unwrap().clone();
        let original_b0_hash = b0.header.hash();
        let original_b1_hash = initial_blocks.get(1).unwrap().header.hash();
        let fork_sidechain_outputs = initial_blocks.get(1).unwrap().outputs.clone();

        let mut competing_b1_header = BlockHeader::from_previous(&b0.header);
        competing_b1_header.nonce = 1_001;
        let mut competing_b2_header = BlockHeader::from_previous(&competing_b1_header);
        competing_b2_header.nonce = 1_002;
        assert_eq!(competing_b1_header.prev_hash, original_b0_hash);
        assert_eq!(competing_b2_header.prev_hash, competing_b1_header.hash());
        assert_ne!(competing_b1_header.hash(), original_b1_hash);

        let (paused_tx, paused_rx) = tokio::sync::oneshot::channel();
        let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
        let live_chain = std::sync::Arc::new(std::sync::Mutex::new(initial_blocks));
        let (handler3, calls3) = mock_side_chain_node_service_with_options(
            live_chain.clone(),
            None,
            Some(MockPauseHook {
                pause_at_height: 1,
                paused_tx,
                resume_rx,
            }),
            None,
        );

        let mut rx3 = get_side_chain_utxos(
            handler3,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: 3,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();

        let streamed_b0 = rx3.next().await.unwrap().unwrap();
        let streamed_b0_info = streamed_b0.block_info.unwrap();
        assert_eq!(streamed_b0_info.height, 0);
        assert_eq!(streamed_b0_info.hash, original_b0_hash.to_vec());
        assert_eq!(streamed_b0_info.next_block_hash, original_b1_hash.to_vec());

        paused_rx.await.unwrap();

        *live_chain.lock().unwrap() = vec![
            b0,
            MockSideChainBlock {
                header: competing_b1_header,
                outputs: fork_sidechain_outputs.clone(),
            },
            MockSideChainBlock {
                header: competing_b2_header,
                outputs: fork_sidechain_outputs,
            },
        ];
        let _resumed = resume_tx.send(());

        let mid_stream_err = rx3.next().await.unwrap().unwrap_err();
        assert_eq!(mid_stream_err.code(), tonic::Code::Aborted);
        assert!(rx3.next().await.is_none());
        assert!(!calls3.lock().unwrap().iter().any(|c| c == "FetchPair(2,3)"));
    }

    #[tokio::test]
    async fn side_chain_utxos_stops_fetching_after_client_disconnects() {
        use futures::StreamExt;

        let chain = std::sync::Arc::new(std::sync::Mutex::new(build_mock_chain(50)));
        let (handler, calls) = mock_side_chain_node_service(chain, None);

        let mut rx = get_side_chain_utxos(
            handler,
            Request::new(tari_rpc::GetSideChainUtxosRequest {
                start_hash: vec![],
                count: 50,
            }),
            true,
        )
        .await
        .unwrap()
        .into_inner();

        let first = rx.next().await.unwrap().unwrap();
        assert_eq!(first.block_info.unwrap().height, 0);
        drop(rx);
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        // Bounded mpsc(10) buffers at most 11 items plus the initial header lookup, never scanning all 50 blocks.
        let total_pair_fetches = calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.starts_with("FetchPair("))
            .count();
        assert!(total_pair_fetches < 20, "expected early stop, got {total_pair_fetches}");
    }
}
