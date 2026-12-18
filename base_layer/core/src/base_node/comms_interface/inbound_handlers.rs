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

#[cfg(feature = "metrics")]
use std::convert::{TryFrom, TryInto};
use std::{
    cmp::{max, min},
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use log::*;
use strum_macros::Display;
use tari_common_types::types::{BlockHash, FixedHash, HashOutput, PrivateKey};
use tari_comms::{connectivity::ConnectivityRequester, peer_manager::NodeId, protocol::messaging::MAX_FRAME_LENGTH};
use tari_node_components::blocks::{
    Block,
    BlockBuilder,
    BlockHeader,
    BlockHeaderValidationError,
    ChainBlock,
    ChainHeader,
    NewBlock,
    NewBlockTemplate,
};
use tari_transaction_components::{
    aggregated_body::AggregateBody,
    consensus::{ConsensusConstants, consensus_constants::MAX_BLOCK_BODY_BYTES},
    helpers::borsh::SerializedSize,
    tari_proof_of_work::{Difficulty, PowAlgorithm, PowError},
    transaction_components::{Transaction, TransactionOutput},
};
use tari_utilities::hex::Hex;
use tokio::{
    sync::{RwLock, watch},
    task,
};

#[cfg(feature = "metrics")]
use crate::base_node::metrics;
use crate::{
    base_node::{
        comms_interface::{
            FetchMempoolTransactionsResponse,
            NodeCommsRequest,
            NodeCommsResponse,
            OutboundNodeCommsInterface,
            comms_response::ValidatorNodeChange,
            error::CommsInterfaceError,
            local_interface::BlockEventSender,
        },
        proto::MAX_EXCESS_SIGS_PER_REQUEST,
    },
    chain_storage::{
        AddBlockOutcome,
        BlockAddResult,
        BlockchainBackend,
        CandidateVmKey,
        ChainStorageError,
        DbKey,
        DbValue,
        MinedInfo,
        RejectedBlock,
        async_db::AsyncBlockchainDb,
        body_matches_header,
        inputs_and_outputs_match_header,
    },
    consensus::BaseNodeConsensusManager,
    mempool::{Mempool, MempoolLastSeen, select_disjoint_kernel_cover},
    proof_of_work::{
        AdjustedTarget,
        cuckaroo_pow::{check_cuckaroo_pow_data, cuckaroo_difficulty},
        monero_randomx_difficulty_with_vm,
        monero_rx::{MergeMineError, verify_header_at_rules_height},
        randomx_factory::{RandomXFactory, RandomXVMInstance},
        sha3x_difficulty,
        tari_randomx_difficulty,
    },
    validation::{
        TARI_RX_VM_KEY_BLOCK_SWAP,
        ValidationError,
        header::check_randomxt_pow_data,
        helpers,
        tari_rx_vm_key_height,
    },
};

const LOG_TARGET: &str = "c::bn::comms_interface::inbound_handler";
const MAX_REQUEST_BY_BLOCK_HASHES: usize = 100;
const MAX_REQUEST_BY_KERNEL_EXCESS_SIGS: usize = 100;
const MAX_REQUEST_BY_UTXO_HASHES: usize = 100;
const MAX_MEMPOOL_TIMEOUT: u64 = 150;
#[cfg(feature = "metrics")]
const DIFF_INDICATOR_LAG: u64 = 25;

/// How many held orphans `hydrate_block` walks back through, from a block's parent towards the main chain, to find the
/// outputs the block spends. A relayed fork block is normally a short way ahead of what we hold; a deeper fork is
/// resolved through sync, and the walk reads whole blocks, so it is kept short.
const MAX_ORPHAN_ANCESTORS: usize = 16;
/// The walk also stops once it has read this much orphan data (measured as the borsh size of each orphan), because
/// orphans can be up to the block body byte limit each.
const MAX_ORPHAN_ANCESTOR_BYTES: usize = 2 * MAX_BLOCK_BODY_BYTES;

/// The outputs of the held orphans that a block with parent `prev_hash` builds on: the parent if it is a held orphan,
/// its parent if that is one too, and so on, within [MAX_ORPHAN_ANCESTORS] and [MAX_ORPHAN_ANCESTOR_BYTES]. Orphans
/// are stored with their outputs bound to their headers by the arrival check, so these are the outputs those blocks
/// were mined with.
///
/// Also returns whether the walk ended at a block whose outputs we hold completely (see
/// [main_chain_outputs_are_complete]), i.e. whether every output an honest block on this chain could spend was found.
fn held_orphan_ancestor_outputs<B: BlockchainBackend>(
    db: &B,
    mut prev_hash: HashOutput,
) -> Result<(HashMap<HashOutput, TransactionOutput>, bool), ChainStorageError> {
    let mut outputs = HashMap::new();
    let mut orphans_read = 0usize;
    let mut bytes_read = 0usize;
    loop {
        if !db.contains(&DbKey::OrphanBlock(prev_hash))? {
            let complete = main_chain_outputs_are_complete(db, prev_hash)?;
            return Ok((outputs, complete));
        }
        if orphans_read >= MAX_ORPHAN_ANCESTORS || bytes_read >= MAX_ORPHAN_ANCESTOR_BYTES {
            return Ok((outputs, false));
        }
        let Some(DbValue::OrphanBlock(orphan)) = db.fetch(&DbKey::OrphanBlock(prev_hash))? else {
            return Ok((outputs, false));
        };
        orphans_read = orphans_read.saturating_add(1);
        bytes_read = bytes_read.saturating_add(orphan.get_serialized_size().unwrap_or(MAX_ORPHAN_ANCESTOR_BYTES));
        let (header, _, orphan_outputs, _) = orphan.dissolve();
        prev_hash = header.prev_hash;
        for output in orphan_outputs {
            outputs.entry(output.hash()).or_insert(output);
        }
    }
}

/// Whether `hash` is a block on our main chain for which we hold every output a child block could spend: at or below
/// our best block (header sync stores headers ahead of their bodies), and at or above our pruned height (a pruned node
/// deletes outputs spent at or below it, and an output spent on our chain after the block may still be spent by a
/// child of it).
fn main_chain_outputs_are_complete<B: BlockchainBackend>(db: &B, hash: HashOutput) -> Result<bool, ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    let height = match db.fetch(&DbKey::HeaderHash(hash))? {
        Some(DbValue::HeaderHash(header)) => header.height,
        _ => return Ok(false),
    };
    Ok(height >= metadata.pruned_height() && height <= metadata.best_block_height())
}

/// Room left in the messaging frame for the DHT envelope around a base node service response
const DHT_ENVELOPE_ALLOWANCE: usize = 64 * 1024;

/// An upper bound on how much larger the protobuf encoding of one block component (the header, an input, an output or a
/// kernel) is than its borsh encoding: field tags, length prefixes and wider varints, over a few dozen fields at most.
const PROTO_OVERHEAD_PER_ITEM: usize = 1024;

/// The room a requested excess signature takes in the `not_found` list of a mempool transactions response: 32 bytes
/// plus its protobuf tag and length prefix
const NOT_FOUND_SIG_BOUND: usize = 40;

/// The byte budget of a mempool transactions response, before room is reserved for its `not_found` list
const MEMPOOL_REPLY_BUDGET: usize = MAX_FRAME_LENGTH - DHT_ENVELOPE_ALLOWANCE;

// With room reserved for the largest `not_found` list, a full response still has about 320 KiB more than the block body
// byte limit
const _: () = assert!(
    MEMPOOL_REPLY_BUDGET - MAX_EXCESS_SIGS_PER_REQUEST * NOT_FOUND_SIG_BOUND > MAX_BLOCK_BODY_BYTES,
    "the mempool reply budget must fit the largest not_found list and a full block body"
);

/// An upper bound on how much larger the protobuf encoding of `body`, plus `extra_items` other components, is than
/// their borsh encoding
fn proto_overhead_bound(body: &AggregateBody, extra_items: usize) -> usize {
    body.inputs()
        .len()
        .saturating_add(body.outputs().len())
        .saturating_add(body.kernels().len())
        .saturating_add(extra_items)
        .saturating_mul(PROTO_OVERHEAD_PER_ITEM)
}

/// An upper bound on the size of the base node service response that carries `block`, computed without encoding (or
/// cloning) the block.
fn block_response_size_bound(block: &Block) -> Option<usize> {
    let borsh_bytes = block.get_serialized_size().ok()?;
    Some(borsh_bytes.saturating_add(proto_overhead_bound(&block.body, 1)))
}

/// An upper bound on the room `tx` takes in a base node service response, computed without encoding (or cloning) it
fn transaction_response_size_bound(tx: &Transaction) -> Option<usize> {
    let borsh_bytes = tx.get_serialized_size().ok()?;
    Some(borsh_bytes.saturating_add(proto_overhead_bound(&tx.body, 0)))
}

/// Keeps the leading `transactions` whose size bounds (by `size_bound`) add up to at most `budget`. The first one that
/// would go over it, and every one after it, is left out, with its kernel excess signatures added to `not_found`: a
/// requester that gets any back in `not_found` fetches the full block anyway, so a fuller partial reply gains nothing.
fn fit_mempool_reply(
    mut transactions: Vec<Arc<Transaction>>,
    mut not_found: Vec<PrivateKey>,
    budget: usize,
    size_bound: impl Fn(&Transaction) -> Option<usize>,
) -> (Vec<Arc<Transaction>>, Vec<PrivateKey>) {
    let mut used = 0usize;
    let fits = transactions
        .iter()
        .position(|tx| match size_bound(tx).and_then(|bytes| used.checked_add(bytes)) {
            Some(total) if total <= budget => {
                used = total;
                false
            },
            _ => true,
        })
        .unwrap_or(transactions.len());
    let trimmed = transactions.split_off(fits);
    not_found.extend(
        trimmed
            .iter()
            .flat_map(|tx| tx.body.kernels().iter().map(|k| k.excess_sig.get_signature().clone())),
    );
    (transactions, not_found)
}

/// The form in which to serve an orphan block. Orphans are stored with hydrated inputs, which lets a peer on another
/// chain accept the block even when it spends outputs that peer has never seen, so an orphan is served hydrated
/// whenever it fits in the messaging frame. The hydrated form of a block within the consensus byte limit can exceed the
/// frame, and then the orphan is served in the compact form that main chain blocks are served in.
fn orphan_block_to_serve(block: Block, max_frame_length: usize) -> Block {
    match block_response_size_bound(&block) {
        Some(bytes) if bytes.saturating_add(DHT_ENVELOPE_ALLOWANCE) <= max_frame_length => block,
        _ => block.to_compact(),
    }
}

/// The error that a block refused by chain storage is reported with.
///
/// The future time limit is measured from our own clock, and chain storage does not hold that verdict against the
/// block (`classify_header_failure`). Within the margin that a slow local clock can explain it is not held against the
/// peer that relayed the block either: a peer whose clock is ahead of ours has accepted the block and passes it on in
/// good faith. The block is refused all the same.
///
/// Such a block is neither stored nor recorded as bad. Within the margin it is remembered in `FtlRefusedBlocks` until
/// its timestamp is within the limit: while it is, it is dropped before any work is done on it, and a peer that sends
/// it again gets a short ban. No block is forgotten to make room for another: while `FtlRefusedBlocks` is full, a
/// further block within the margin is dropped once it has passed the minimum-difficulty check. A timestamp beyond the
/// margin (`InvalidTimestampFarBeyondFutureTimeLimit`) is not mapped here and keeps the long ban, which is what stops
/// its sender from sending it again.
fn refused_block_error(error: ChainStorageError, block_hash: BlockHash) -> CommsInterfaceError {
    match error {
        ChainStorageError::ValidationError {
            source: ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidTimestampFutureTimeLimit),
        } => CommsInterfaceError::BlockBeyondFutureTimeLimit { hash: block_hash },
        error => error.into(),
    }
}

/// Log the blocks that failed while `block` was added that its sender is not to blame for, and return the one that
/// dropped `block` itself, if any (it is the one its sender is to blame for, if there is one). A held block that failed
/// on its own account says nothing about who sent `block`, so it is only logged. It is already dropped, and recorded as
/// bad if its body matches its header.
fn log_unblamed_rejections(
    block: &Block,
    source_peer: Option<&NodeId>,
    rejected: Vec<RejectedBlock>,
) -> Option<RejectedBlock> {
    let mut dropped_block = None;
    for rejection in rejected {
        if rejection.blame_sender {
            dropped_block = Some(rejection);
        } else {
            if rejection.dropped_candidate && dropped_block.is_none() {
                dropped_block = Some(rejection);
                continue;
            }
            warn!(
                target: LOG_TARGET,
                "Block #{} ({}) from {} linked held block #{} ({}), which failed validation and was dropped. The sender \
                 is not to blame: {}",
                block.header.height,
                block.hash().to_hex(),
                source_peer
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "<local request>".to_string()),
                rejection.height,
                rejection.hash.to_hex(),
                rejection.error
            );
        }
    }
    dropped_block
}

/// Events that can be published on the Validated Block Event Stream
/// Broadcast is to notify subscribers if this is a valid propagated block event
#[derive(Debug, Clone, Display)]
pub enum BlockEvent {
    ValidBlockAdded(Arc<Block>, BlockAddResult),
    AddBlockValidationFailed {
        block: Arc<Block>,
        source_peer: Option<NodeId>,
    },
    /// Adding the block failed for a reason other than a validation error (e.g. a storage error at commit time).
    /// `source_peer` is `None` for a locally submitted block (e.g. a mined block template).
    AddBlockErrored {
        block: Arc<Block>,
        source_peer: Option<NodeId>,
    },
    BlockSyncComplete(Arc<ChainBlock>, u64),
    BlockSyncRewind(Vec<Arc<ChainBlock>>),
}

/// How many Tari RandomX blocks of unknown ancestry a peer may have checked against the main chain key in a burst. An
/// honest peer relays about one Tari RandomX block per block interval, which is minutes, so it never runs out.
const UNKNOWN_ANCESTRY_RANDOMX_CHECKS: u32 = 4;
/// How often a peer gets one such check back
const UNKNOWN_ANCESTRY_RANDOMX_CHECK_REFILL: Duration = Duration::from_secs(30);

/// Each peer's budget of RandomX checks against the main chain key, for blocks whose ancestry we do not hold. Such a
/// block is dropped without a ban, so without a budget a peer could have us hash them for free.
#[derive(Default)]
struct UnknownAncestryRandomXChecks {
    /// Checks left and when the last one was given back, by peer. A peer whose budget is full again is not kept.
    by_peer: HashMap<NodeId, (u32, Instant)>,
}

impl UnknownAncestryRandomXChecks {
    /// Take one of `peer`'s checks at `now`, or return false if it has none left
    fn try_take(&mut self, peer: &NodeId, now: Instant) -> bool {
        let refill_secs = UNKNOWN_ANCESTRY_RANDOMX_CHECK_REFILL.as_secs();
        let full_after_secs = refill_secs.saturating_mul(u64::from(UNKNOWN_ANCESTRY_RANDOMX_CHECKS));
        self.by_peer
            .retain(|_, (_, refilled)| now.saturating_duration_since(*refilled).as_secs() < full_after_secs);
        let (checks, refilled) = self
            .by_peer
            .entry(peer.clone())
            .or_insert((UNKNOWN_ANCESTRY_RANDOMX_CHECKS, now));
        let refills = now
            .saturating_duration_since(*refilled)
            .as_secs()
            .checked_div(refill_secs)
            .unwrap_or(0);
        if refills > 0 {
            let refills = u32::try_from(refills).unwrap_or(u32::MAX);
            *checks = min(UNKNOWN_ANCESTRY_RANDOMX_CHECKS, checks.saturating_add(refills));
            *refilled = now;
        }
        if *checks == 0 {
            return false;
        }
        *checks = checks.saturating_sub(1);
        true
    }
}

/// How many blocks that were refused for the future time limit are remembered at once. A block costs its sender the
/// minimum-difficulty proof of work, and it is forgotten once its timestamp is within the limit, which is at most one
/// future time limit offset after it was refused, so honest traffic never comes near this. No block is forgotten early
/// to make room: that would let a peer have a forgotten block validated again, and again after each time it is pushed
/// out.
const FTL_REFUSED_BLOCKS: usize = 32;
/// How many of the peers that sent such a block are remembered for it
const FTL_REFUSED_BLOCK_SENDERS: usize = 64;

/// A block that was refused for the future time limit, and who sent it
struct FtlRefusedBlock {
    /// The header timestamp. The block is forgotten once this is within the limit.
    timestamp: u64,
    senders: Vec<NodeId>,
}

/// The blocks that were refused because their timestamp is beyond the future time limit on our clock, by no more than
/// a slow clock explains. Such a block is neither stored nor recorded as bad, and the peer that relayed it is not
/// banned, so without this a peer could send it again and again and have it validated each time. While a block is
/// held here it is dropped before any work is done on it, and a peer that sends it a second time gets a short ban.
///
/// A block is only forgotten once its timestamp is within the limit. While `FTL_REFUSED_BLOCKS` are held, a further
/// block whose header timestamp is within the same margin is not validated either, and its sender is not banned. It
/// is dropped only after the minimum-difficulty check, so that a block with made-up proof of work keeps the long ban
/// and a block is only dropped for nothing once its sender has paid for it. So a block is validated at most once
/// while it is beyond the limit, however many others are sent with it.
///
/// For a block whose parent we hold, validating it would only refuse it again: the timestamp is all that the refusal
/// rests on. A block whose parent we do not hold is different. `add_block` keeps it as an orphan without validating
/// its header, so while `FTL_REFUSED_BLOCKS` are held, such a block within the margin is dropped where it would
/// otherwise have been kept. It is not recorded as bad, and it is taken again once there is room or its timestamp is
/// within the limit.
#[derive(Default)]
struct FtlRefusedBlocks {
    by_hash: HashMap<FixedHash, FtlRefusedBlock>,
}

impl FtlRefusedBlocks {
    /// Remember that block `hash` with header timestamp `timestamp` was refused, and that `peer` sent it. `ftl` is the
    /// future time limit now. When full, the block is not remembered: `no_room_for` has it dropped all the same, for as
    /// long as there is no room.
    fn record(&mut self, hash: FixedHash, timestamp: u64, peer: Option<&NodeId>, ftl: u64) {
        self.by_hash.retain(|_, block| block.timestamp > ftl);
        if !self.by_hash.contains_key(&hash) && self.by_hash.len() >= FTL_REFUSED_BLOCKS {
            return;
        }
        let block = self.by_hash.entry(hash).or_insert(FtlRefusedBlock {
            timestamp,
            senders: Vec::new(),
        });
        if let Some(peer) = peer {
            block.note_sender(peer);
        }
    }

    /// Whether block `hash` is held at the future time limit `ftl`, and if it is, whether `peer` has sent it before.
    /// `peer` is then remembered as one of its senders, if fewer than `FTL_REFUSED_BLOCK_SENDERS` are: a sender past
    /// that bound is not remembered, so it is taken for a new one each time.
    fn resent(&mut self, hash: &FixedHash, peer: &NodeId, ftl: u64) -> Option<FtlResend> {
        self.by_hash.retain(|_, block| block.timestamp > ftl);
        let block = self.by_hash.get_mut(hash)?;
        if block.senders.contains(peer) {
            return Some(FtlResend::BySamePeer);
        }
        block.note_sender(peer);
        Some(FtlResend::ByAnotherPeer)
    }

    /// Whether a block with header timestamp `timestamp` that is not held could not be remembered at the future time
    /// limit `ftl` if it were refused: it is within the margin, which ends at `ftl_clock_skew_limit`, and as many
    /// blocks are held as fit.
    fn no_room_for(&mut self, timestamp: u64, ftl: u64, ftl_clock_skew_limit: u64) -> bool {
        self.by_hash.retain(|_, block| block.timestamp > ftl);
        let within_margin = timestamp > ftl && timestamp <= ftl_clock_skew_limit;
        within_margin && self.by_hash.len() >= FTL_REFUSED_BLOCKS
    }
}

impl FtlRefusedBlock {
    fn note_sender(&mut self, peer: &NodeId) {
        if self.senders.len() < FTL_REFUSED_BLOCK_SENDERS && !self.senders.contains(peer) {
            self.senders.push(peer.clone());
        }
    }
}

/// Who sent a block that [`FtlRefusedBlocks`] holds
#[derive(Debug, PartialEq, Eq)]
enum FtlResend {
    /// A peer that is not remembered as one of its senders: an honest peer relays a block once
    ByAnotherPeer,
    /// A peer that was already refused for it
    BySamePeer,
}

/// The latest target difficulty of each permitted algorithm, as seen from one main-chain tip
struct MinDifficultyCache {
    tip_hash: FixedHash,
    // accumulated_data.target_difficulty of the most recent main-chain header of each algo;
    // None = not found within the cap
    targets: HashMap<PowAlgorithm, Option<Difficulty>>,
}

/// The InboundNodeCommsInterface is used to handle all received inbound requests from remote nodes.
pub struct InboundNodeCommsHandlers<B> {
    block_event_sender: BlockEventSender,
    blockchain_db: AsyncBlockchainDb<B>,
    mempool: Mempool,
    consensus_manager: BaseNodeConsensusManager,
    list_of_reconciling_blocks: Arc<RwLock<HashSet<HashOutput>>>,
    outbound_nci: OutboundNodeCommsInterface,
    connectivity: ConnectivityRequester,
    randomx_factory: RandomXFactory,
    // Long-lived subscription to the mempool's last-seen block (hash + height). Cloned per template request (cheap,
    // local) so we can wait for the mempool to catch up without re-subscribing or busy-polling.
    mempool_last_seen: watch::Receiver<MempoolLastSeen>,
    // Maximum time to wait for the mempool to catch up to the chain tip when building a new block template. Defaults
    // to MAX_MEMPOOL_TIMEOUT; overridable (mainly for tests) via `with_mempool_sync_timeout`.
    mempool_sync_timeout: Duration,
    unknown_ancestry_randomx_checks: Arc<Mutex<UnknownAncestryRandomXChecks>>,
    ftl_refused_blocks: Arc<Mutex<FtlRefusedBlocks>>,
    min_difficulty_cache: Arc<std::sync::RwLock<Option<MinDifficultyCache>>>,
}

impl<B> InboundNodeCommsHandlers<B>
where B: BlockchainBackend + 'static
{
    /// Construct a new InboundNodeCommsInterface.
    pub fn new(
        block_event_sender: BlockEventSender,
        blockchain_db: AsyncBlockchainDb<B>,
        mempool: Mempool,
        consensus_manager: BaseNodeConsensusManager,
        outbound_nci: OutboundNodeCommsInterface,
        connectivity: ConnectivityRequester,
        randomx_factory: RandomXFactory,
    ) -> Self {
        let mempool_last_seen = mempool.subscribe_last_seen();
        Self {
            block_event_sender,
            blockchain_db,
            mempool,
            consensus_manager,
            list_of_reconciling_blocks: Arc::new(RwLock::new(HashSet::new())),
            outbound_nci,
            connectivity,
            randomx_factory,
            mempool_last_seen,
            mempool_sync_timeout: Duration::from_millis(MAX_MEMPOOL_TIMEOUT),
            unknown_ancestry_randomx_checks: Arc::new(Mutex::new(UnknownAncestryRandomXChecks::default())),
            ftl_refused_blocks: Arc::new(Mutex::new(FtlRefusedBlocks::default())),
            min_difficulty_cache: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    /// Override how long `GetNewBlockTemplate` will wait for the mempool to catch up to the chain tip. The production
    /// default (`MAX_MEMPOOL_TIMEOUT`) is intentionally short; tests use this to wait deterministically without racing
    /// that deadline.
    pub fn with_mempool_sync_timeout(mut self, timeout: Duration) -> Self {
        self.mempool_sync_timeout = timeout;
        self
    }

    /// Handle inbound node comms requests from remote nodes and local services.
    #[allow(clippy::too_many_lines)]
    pub async fn handle_request(&self, request: NodeCommsRequest) -> Result<NodeCommsResponse, CommsInterfaceError> {
        trace!(target: LOG_TARGET, "Handling remote request {request}");
        match request {
            NodeCommsRequest::GetChainMetadata => Ok(NodeCommsResponse::ChainMetadata(
                self.blockchain_db.get_chain_metadata().await?,
            )),
            NodeCommsRequest::GetTargetDifficultyNextBlock(algo) => {
                let header = self.blockchain_db.fetch_tip_header().await?;
                let constants = self.consensus_manager.consensus_constants(header.header().height);
                let target_difficulty = self
                    .get_target_difficulty_for_next_block(algo, constants, *header.hash())
                    .await?;
                Ok(NodeCommsResponse::TargetDifficulty(target_difficulty))
            },
            NodeCommsRequest::FetchHeaders(range) => {
                let headers = self.blockchain_db.fetch_chain_headers(range).await?;
                Ok(NodeCommsResponse::BlockHeaders(headers))
            },
            NodeCommsRequest::FetchHeadersByHashes(block_hashes) => {
                if block_hashes.len() > MAX_REQUEST_BY_BLOCK_HASHES {
                    return Err(CommsInterfaceError::InvalidRequest {
                        request: "FetchHeadersByHashes",
                        details: format!(
                            "Exceeded maximum block hashes request (max: {}, got:{})",
                            MAX_REQUEST_BY_BLOCK_HASHES,
                            block_hashes.len()
                        ),
                    });
                }
                let mut block_headers = Vec::with_capacity(block_hashes.len());
                for block_hash in block_hashes {
                    let block_hex = block_hash.to_hex();
                    match self.blockchain_db.fetch_chain_header_by_block_hash(block_hash).await? {
                        Some(block_header) => {
                            block_headers.push(block_header);
                        },
                        None => {
                            error!(target: LOG_TARGET, "Could not fetch headers with hashes:{block_hex}");
                            return Err(CommsInterfaceError::InternalError(format!(
                                "Could not fetch headers with hashes:{block_hex}"
                            )));
                        },
                    }
                }
                Ok(NodeCommsResponse::BlockHeaders(block_headers))
            },
            NodeCommsRequest::FetchMatchingUtxos(utxo_hashes) => {
                let mut res = Vec::with_capacity(utxo_hashes.len());
                for (output, spent) in (self
                    .blockchain_db
                    .fetch_outputs_with_spend_status_at_tip(utxo_hashes)
                    .await?)
                    .into_iter()
                    .flatten()
                {
                    if !spent {
                        res.push(output);
                    }
                }
                Ok(NodeCommsResponse::TransactionOutputs(res))
            },
            NodeCommsRequest::FetchMatchingBlocks { range, compact } => {
                let blocks = self.blockchain_db.fetch_blocks(range, compact).await?;
                Ok(NodeCommsResponse::HistoricalBlocks(blocks))
            },
            NodeCommsRequest::FetchBlocksByKernelExcessSigs(excess_sigs) => {
                if excess_sigs.len() > MAX_REQUEST_BY_KERNEL_EXCESS_SIGS {
                    return Err(CommsInterfaceError::InvalidRequest {
                        request: "FetchBlocksByKernelExcessSigs",
                        details: format!(
                            "Exceeded maximum number of kernel excess sigs in request (max: {}, got:{})",
                            MAX_REQUEST_BY_KERNEL_EXCESS_SIGS,
                            excess_sigs.len()
                        ),
                    });
                }
                let mut blocks = Vec::with_capacity(excess_sigs.len());
                for sig in excess_sigs {
                    let sig_hex = sig.get_signature().to_hex();
                    debug!(
                        target: LOG_TARGET,
                        "A peer has requested a block with kernel with sig {sig_hex}"
                    );
                    match self.blockchain_db.fetch_block_with_kernel(sig).await {
                        Ok(Some(block)) => blocks.push(block),
                        Ok(None) => warn!(
                            target: LOG_TARGET,
                            "Could not provide requested block containing kernel with sig {sig_hex} to peer because not \
                             stored"
                        ),
                        Err(e) => warn!(
                            target: LOG_TARGET,
                            "Could not provide requested block containing kernel with sig {sig_hex} to peer because: {e}"
                        ),
                    }
                }
                Ok(NodeCommsResponse::HistoricalBlocks(blocks))
            },
            NodeCommsRequest::FetchBlocksByUtxos(commitments) => {
                if commitments.len() > MAX_REQUEST_BY_UTXO_HASHES {
                    return Err(CommsInterfaceError::InvalidRequest {
                        request: "FetchBlocksByUtxos",
                        details: format!(
                            "Exceeded maximum number of utxo hashes in request (max: {}, got:{})",
                            MAX_REQUEST_BY_UTXO_HASHES,
                            commitments.len()
                        ),
                    });
                }
                let mut blocks = Vec::with_capacity(commitments.len());
                for commitment in commitments {
                    let commitment_hex = commitment.to_hex();
                    debug!(
                        target: LOG_TARGET,
                        "A peer has requested a block with commitment {commitment_hex}",
                    );
                    match self.blockchain_db.fetch_block_with_utxo(commitment).await {
                        Ok(Some(block)) => blocks.push(block),
                        Ok(None) => warn!(
                            target: LOG_TARGET,
                            "Could not provide requested block with commitment {commitment_hex} because not stored"
                        ),
                        Err(e) => warn!(
                            target: LOG_TARGET,
                            "Could not provide requested block with commitment {commitment_hex} because: {e}"
                        ),
                    }
                }
                Ok(NodeCommsResponse::HistoricalBlocks(blocks))
            },
            NodeCommsRequest::GetHeaderByHash(hash) => {
                let header = self.blockchain_db.fetch_chain_header_by_block_hash(hash).await?;
                Ok(NodeCommsResponse::BlockHeader(header))
            },
            NodeCommsRequest::GetBlockByHash(hash) => {
                let block = self.blockchain_db.fetch_block_by_hash(hash, false).await?;
                Ok(NodeCommsResponse::HistoricalBlock(Box::new(block)))
            },
            NodeCommsRequest::GetNewBlockTemplate(request) => {
                // We need the mempool to have seen the latest base node tip before we can be confident the template is
                // correct. Rather than busy-polling the mempool, we wait on its last-seen subscription. If the mempool
                // advances *past* our captured tip (a newer block was added while we were preparing), the tip - and any
                // template built on it - is stale, so we re-fetch a fresher tip and try again. The whole operation is
                // bounded by a single overall deadline, after which we proceed with whatever tip we have.
                //
                // Clone the long-lived subscription (set up at startup). Cloning marks the new receiver as having seen
                // the current value, so we read it first and only then wait for the *next* change - an update landing
                // between the read and the wait cannot be missed.
                let mut last_seen_rx = self.mempool_last_seen.clone();
                let deadline = Instant::now()
                    .checked_add(self.mempool_sync_timeout)
                    .unwrap_or_else(Instant::now);

                let best_block_header;
                let is_mempool_synced;
                // The tip height evaluated on the previous iteration; lets us tell whether a re-fetch actually advanced
                // the tip, so we only re-fetch on genuine progress (and wait otherwise) instead of spinning.
                let mut prev_tip_height: Option<u64> = None;
                loop {
                    let header = self.blockchain_db.fetch_tip_header().await?;
                    let tip_hash = *header.hash();
                    let tip_height = header.height();
                    // MempoolLastSeen is Copy, so this releases the receiver borrow immediately (never held over
                    // .await).
                    let seen = *last_seen_rx.borrow_and_update();

                    // A default hash means the mempool has not processed any block yet, so there is nothing to wait
                    // for.
                    if seen.hash == tip_hash || seen.hash == FixedHash::default() {
                        best_block_header = header;
                        is_mempool_synced = true;
                        break;
                    }

                    // Mempool is ahead of our tip: a newer block landed. Re-fetch a fresher tip, but only if the last
                    // re-fetch made progress - otherwise fall through and wait for the next mempool update so we don't
                    // spin re-fetching an unchanged tip.
                    if seen.height > tip_height && prev_tip_height != Some(tip_height) && Instant::now() < deadline {
                        prev_tip_height = Some(tip_height);
                        continue;
                    }

                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        best_block_header = header;
                        is_mempool_synced = false;
                        break;
                    }
                    prev_tip_height = Some(tip_height);
                    // `changed()` errors only once the mempool (sender) is dropped, in which case we stop waiting.
                    match tokio::time::timeout(remaining, last_seen_rx.changed()).await {
                        Ok(Ok(())) => continue,
                        Ok(Err(_)) | Err(_) => {
                            best_block_header = header;
                            is_mempool_synced = false;
                            break;
                        },
                    }
                }

                if !is_mempool_synced {
                    warn!(
                        target: LOG_TARGET,
                        "Mempool out of sync - last seen hash '{}' does not match the tip hash '{}'. This condition \
                         should auto correct with the next block template request",
                        last_seen_rx.borrow().hash, best_block_header.hash()
                    );
                }
                let mut header = BlockHeader::from_previous(best_block_header.header());
                let constants = self.consensus_manager.consensus_constants(header.height);
                header.version = constants.blockchain_version().into();
                header.pow.pow_algo = request.algo;

                let constants_weight = constants.max_block_transaction_weight();
                let asking_weight = if request.max_weight > constants_weight || request.max_weight == 0 {
                    constants_weight
                } else {
                    request.max_weight
                };

                debug!(
                    target: LOG_TARGET,
                    "Fetching transactions with a maximum weight of {asking_weight} for the template"
                );
                let transactions = self
                    .mempool
                    .retrieve(asking_weight, header.height, header.prev_hash)
                    .await?
                    .into_iter()
                    .map(|tx| Arc::try_unwrap(tx).unwrap_or_else(|tx| (*tx).clone()))
                    .collect::<Vec<_>>();

                debug!(
                    target: LOG_TARGET,
                    "Adding {} transaction(s) to new block template",
                    transactions.len(),
                );

                let prev_hash = header.prev_hash;
                let height = header.height;

                let block = header.into_builder().with_transactions(transactions).build();
                let block_hash = block.hash();
                let block_template = NewBlockTemplate::from_block(
                    block,
                    self.get_target_difficulty_for_next_block(request.algo, constants, prev_hash)
                        .await?
                        .adjusted,
                    self.consensus_manager.get_block_reward_at(height),
                    is_mempool_synced,
                )?;

                debug!(target: LOG_TARGET,
                    "New block template requested and prepared at height: #{}, target difficulty: {}, block hash: `{}`, weight: {}, {}",
                    block_template.header.height,
                    block_template.target_difficulty,
                    block_hash.to_hex(),
                    block_template
                        .body
                        .calculate_weight(constants.transaction_weight_params())
                        .map_err(|e| CommsInterfaceError::InternalError(e.to_string()))?,
                    block_template.body.to_counts_string()
                );

                Ok(NodeCommsResponse::NewBlockTemplate(block_template))
            },
            NodeCommsRequest::GetNewBlock(block_template) => {
                let height = block_template.header.height;
                let target_difficulty = block_template.target_difficulty;
                let block = self.blockchain_db.prepare_new_block(block_template).await?;
                let constants = self.consensus_manager.consensus_constants(block.header.height);
                debug!(target: LOG_TARGET,
                    "Prepared block: #{}, target difficulty: {}, block hash: `{}`, weight: {}, {}",
                    height,
                    target_difficulty,
                    block.hash().to_hex(),
                    block
                        .body
                        .calculate_weight(constants.transaction_weight_params())
                        .map_err(|e| CommsInterfaceError::InternalError(e.to_string()))?,
                    block.body.to_counts_string()
                );
                Ok(NodeCommsResponse::NewBlock {
                    success: true,
                    error: None,
                    block: Some(block),
                })
            },
            NodeCommsRequest::GetBlockFromAllChains(hash) => {
                let block_hex = hash.to_hex();
                debug!(
                    target: LOG_TARGET,
                    "A peer has requested a block with hash {block_hex}"
                );

                #[allow(clippy::blocks_in_conditions)]
                let maybe_block = match self
                    .blockchain_db
                    .fetch_block_by_hash(hash, true)
                    .await
                    .unwrap_or_else(|e| {
                        warn!(
                            target: LOG_TARGET,
                            "Could not provide requested block {block_hex} to peer because: {e}",
                        );

                        None
                    }) {
                    None => self.blockchain_db.fetch_orphan(hash).await.map_or_else(
                        |e| {
                            warn!(
                                target: LOG_TARGET,
                                "Could not provide requested block {block_hex} to peer because: {e}"
                            );

                            None
                        },
                        |block| Some(orphan_block_to_serve(block, MAX_FRAME_LENGTH)),
                    ),
                    Some(block) => Some(block.into_block()),
                };

                Ok(NodeCommsResponse::Block(Box::new(maybe_block)))
            },
            NodeCommsRequest::FetchKernelByExcessSig(signature) => {
                let kernels = match self.blockchain_db.fetch_kernel_by_excess_sig(signature).await {
                    Ok(Some((kernel, _))) => vec![kernel],
                    Ok(None) => vec![],
                    Err(err) => {
                        error!(target: LOG_TARGET, "Could not fetch kernel {err}");
                        return Err(err.into());
                    },
                };

                Ok(NodeCommsResponse::TransactionKernels(kernels))
            },
            NodeCommsRequest::FetchMempoolTransactionsByExcessSigs { excess_sigs } => {
                // Room is kept for every requested signature to come back in `not_found`
                let budget = MEMPOOL_REPLY_BUDGET.saturating_sub(excess_sigs.len().saturating_mul(NOT_FOUND_SIG_BOUND));
                let (matched, not_found) = self.mempool.retrieve_by_excess_sigs(excess_sigs).await?;
                let num_matched = matched.len();
                let (transactions, not_found) =
                    fit_mempool_reply(matched, not_found, budget, transaction_response_size_bound);
                if transactions.len() < num_matched {
                    debug!(
                        target: LOG_TARGET,
                        "Mempool transactions response over the messaging frame budget: {num_matched} matched, {} \
                         kept, {} left out",
                        transactions.len(),
                        num_matched.saturating_sub(transactions.len())
                    );
                }
                Ok(NodeCommsResponse::FetchMempoolTransactionsByExcessSigsResponse(
                    FetchMempoolTransactionsResponse {
                        transactions,
                        not_found,
                    },
                ))
            },
            NodeCommsRequest::FetchValidatorNodesKeys {
                height,
                validator_network,
            } => {
                let active_validator_nodes = self
                    .blockchain_db
                    .fetch_active_validator_nodes(height, validator_network)
                    .await?;
                Ok(NodeCommsResponse::FetchValidatorNodesKeysResponse(
                    active_validator_nodes,
                ))
            },
            NodeCommsRequest::GetValidatorNode {
                sidechain_id,
                public_key,
            } => {
                let vn = self.blockchain_db.get_validator_node(sidechain_id, public_key).await?;
                Ok(NodeCommsResponse::GetValidatorNode(vn))
            },
            NodeCommsRequest::FetchOutputsInBlockAndHeaderPair {
                block_hash,
                first_height,
                second_height,
            } => {
                let (outputs, first_header, second_header, best_block_height) = self
                    .blockchain_db
                    .fetch_outputs_in_block_and_header_pair(block_hash, first_height, second_height)
                    .await?;
                Ok(NodeCommsResponse::OutputsInBlockAndHeaderPair {
                    outputs,
                    first_header: Box::new(first_header),
                    second_header: Box::new(second_header),
                    best_block_height,
                })
            },
            NodeCommsRequest::FetchMinedInfoByPayRef(payref) => {
                let output_info = self.blockchain_db.fetch_mined_info_by_payref(payref).await?;
                Ok(NodeCommsResponse::MinedInfo(output_info))
            },
            NodeCommsRequest::FetchMinedInfoByOutputHash(output_hash) => {
                let infos = self.blockchain_db.fetch_mined_info_by_output_hash(output_hash).await?;
                Ok(NodeCommsResponse::MinedInfo(MinedInfo::latest(infos)))
            },
            NodeCommsRequest::FetchOutputMinedInfo(output_hash) => {
                // A hash may be indexed under multiple headers; return the last-mined output.
                let mut outputs = self.blockchain_db.fetch_outputs(output_hash).await?;
                outputs.sort_by_key(|o| o.mined_height);
                Ok(NodeCommsResponse::OutputMinedInfo(outputs.into_iter().next_back()))
            },
            NodeCommsRequest::CheckOutputSpentStatus(output_hash) => {
                // Only a spend of the latest mined instance marks the output as spent.
                let infos = self.blockchain_db.fetch_mined_info_by_output_hash(output_hash).await?;
                Ok(NodeCommsResponse::InputMinedInfo(MinedInfo::latest(infos).input))
            },
            NodeCommsRequest::FetchValidatorNodeChanges { epoch, sidechain_id } => {
                let added_validators = self
                    .blockchain_db
                    .fetch_validators_activating_in_epoch(sidechain_id.clone(), epoch)
                    .await?;

                let exit_validators = self
                    .blockchain_db
                    .fetch_validators_exiting_in_epoch(sidechain_id.clone(), epoch)
                    .await?;

                info!(
                    target: LOG_TARGET,
                    "Fetched {} validators activating and {} validators exiting in epoch {}",
                    added_validators.len(),
                    exit_validators.len(),
                    epoch,
                );

                let mut node_changes = Vec::with_capacity(added_validators.len().saturating_add(exit_validators.len()));

                node_changes.extend(added_validators.into_iter().map(|vn| ValidatorNodeChange::Add {
                    registration: vn.original_registration.into(),
                    activation_epoch: vn.activation_epoch,
                    minimum_value_promise: vn.minimum_value_promise,
                    shard_key: vn.shard_key,
                }));

                node_changes.extend(exit_validators.into_iter().map(|vn| ValidatorNodeChange::Remove {
                    public_key: vn.public_key,
                }));

                Ok(NodeCommsResponse::FetchValidatorNodeChangesResponse(node_changes))
            },
        }
    }

    /// Handles a `NewBlock` message. Only a single `NewBlock` message can be handled at once to prevent extraneous
    /// requests for the full block.
    /// This may (asynchronously) block until the other request(s) complete or time out and so should typically be
    /// executed in a dedicated task.
    pub async fn handle_new_block_message(
        &mut self,
        new_block: NewBlock,
        source_peer: NodeId,
    ) -> Result<(), CommsInterfaceError> {
        let block_hash = new_block.header.hash();

        if self.blockchain_db.inner().is_add_block_disabled() {
            info!(
                target: LOG_TARGET,
                "Ignoring block message ({}) because add_block is locked",
                block_hash.to_hex()
            );
            return Ok(());
        }

        // The ban that follows a rejected proof of work records the peer and the error but not the block, so name
        // both here. The header is not linked to our chain yet, so its height is only the peer's claim.
        let log_pow_rejection = |e: &CommsInterfaceError| {
            if e.get_ban_reason().is_some() {
                warn!(
                    target: LOG_TARGET,
                    "{} (from peer {})",
                    helpers::pow_rejection_message(&block_hash, &new_block.header, true, e),
                    source_peer
                );
            }
        };

        // GHSA-3qmx-q9pv-f3m4. The canonical `pow_data` test reads at most one byte and needs no chain state, so it
        // runs before the existence and bad-block lookups, before `fetch_last_chain_header` and the backwards chain
        // walk in `check_min_block_difficulty`, and before the RandomX VM hash. A zero-extended variant is free for
        // an attacker to mint, so it must be as close to free for us to discard.
        if new_block.header.pow_algo() == PowAlgorithm::RandomXT {
            let constants = self.consensus_manager.consensus_constants(new_block.header.height);
            check_randomxt_pow_data(&new_block.header.pow, constants.require_canonical_randomxt_pow_data())
                .map_err(|e| CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::ProofOfWorkError(e)))
                .inspect_err(log_pow_rejection)?;
        }
        // The same pre-filter for Cuckaroo: the full header validator only accepts the canonical encoding, so a
        // re-encoded proof is rejected here before any lookup or cycle verification.
        if new_block.header.pow_algo() == PowAlgorithm::Cuckaroo {
            // The claimed height is safe only while the C29 parameters are the same at every height, so a false height
            // cannot loosen the check. If they ever change with height, this must use the corroborated rules height.
            let constants = self.consensus_manager.consensus_constants(new_block.header.height);
            check_cuckaroo_pow_data(
                &new_block.header.pow.pow_data,
                constants.cuckaroo_cycle_length(),
                constants.cuckaroo_edge_bits(),
            )
            .map_err(|e| CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::ProofOfWorkError(e)))
            .inspect_err(log_pow_rejection)?;
        }

        // Lets check if the block exists before we try and ask for a complete block
        if self.check_exists_and_not_bad_block(block_hash).await? {
            return Ok(());
        }
        // Nor one we refused for the future time limit and that is still beyond it: it is not stored or recorded as
        // bad, so the lookups above miss it. Dropped before the proof of work check, reconciliation and `add_block`.
        // Only a block that is held is dropped here. It passed the proof of work check when it was first sent.
        self.check_not_refused_for_future_time_limit(&new_block.header, &source_peer)?;

        // lets check that the difficulty at least matches 50% of the tip header. The max difficulty drop is 16%, thus
        // 50% is way more than that and in order to attack the node, you need 50% of the mining power. We cannot check
        // the target difficulty as orphan blocks dont have a target difficulty. All we care here is that bad
        // blocks are not free to make, and that they are more expensive to make then they are to validate. As
        // soon as a block can be linked to the main chain, a proper full proof of work check will
        // be done before any other validation.
        self.check_min_block_difficulty(&new_block, &source_peer)
            .await
            .inspect_err(log_pow_rejection)?;

        // Only now, with the proof of work paid for: a block that would be refused for the future time limit and that
        // there is no room to remember. Made-up proof of work was banned above, as it is when there is room.
        self.check_room_to_refuse_for_future_time_limit(&new_block.header, &source_peer)?;

        {
            // we use a double lock to make sure we can only reconcile one unique block at a time. We may receive the
            // same block from multiple peer near simultaneously. We should only reconcile each unique block once.
            let read_lock = self.list_of_reconciling_blocks.read().await;
            if read_lock.contains(&block_hash) {
                debug!(
                    target: LOG_TARGET,
                    "Block with hash `{}` is already being reconciled",
                    block_hash.to_hex()
                );
                return Ok(());
            }
        }
        {
            let mut write_lock = self.list_of_reconciling_blocks.write().await;
            if self.check_exists_and_not_bad_block(block_hash).await? {
                return Ok(());
            }

            if !write_lock.insert(block_hash) {
                debug!(
                    target: LOG_TARGET,
                    "Block with hash `{}` is already being reconciled",
                    block_hash.to_hex()
                );
                return Ok(());
            }
        }

        debug!(
            target: LOG_TARGET,
            "Block with hash `{}` is unknown. Constructing block from known mempool transactions / requesting missing \
             transactions from peer '{}'.",
            block_hash.to_hex(),
            source_peer
        );

        let result = self.reconcile_and_add_block(source_peer.clone(), new_block).await;

        {
            let mut write_lock = self.list_of_reconciling_blocks.write().await;
            write_lock.remove(&block_hash);
        }
        result?;
        Ok(())
    }

    /// Half the target difficulty of the most recent main-chain header of `algo` at or below `tip`, but never less than
    /// the algorithm's minimum, which is also what an algorithm not found within the cap gets
    async fn min_block_difficulty(
        &self,
        tip: ChainHeader,
        algo: PowAlgorithm,
        constants: &ConsensusConstants,
    ) -> Result<Difficulty, CommsInterfaceError> {
        let min_difficulty = constants.min_pow_difficulty(algo);
        let target = self.latest_target(tip, algo).await?;
        Ok(target
            .and_then(|target| target.checked_div_u64(2))
            .map_or(min_difficulty, |half| max(half, min_difficulty)))
    }

    /// The target difficulty of the most recent main-chain header of `algo`, from the cache when it is for `tip`
    async fn latest_target(
        &self,
        tip: ChainHeader,
        algo: PowAlgorithm,
    ) -> Result<Option<Difficulty>, CommsInterfaceError> {
        let tip_hash = *tip.hash();
        if let Some(cache) = self
            .min_difficulty_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|cache| cache.tip_hash == tip_hash)
        {
            return Ok(cache.targets.get(&algo).copied().flatten());
        }
        let constants = self
            .consensus_manager
            .consensus_constants(tip.height().saturating_add(1));
        let permitted = constants.current_permitted_pow_algos();
        // The window that defines each algorithm's difficulty, once per algorithm
        let cap = constants
            .difficulty_block_window()
            .saturating_mul(u64::try_from(permitted.len()).unwrap_or(u64::MAX));
        let (targets, linked) = latest_targets_per_algo(&self.blockchain_db, tip, &permitted, cap).await?;
        let target = targets.get(&algo).copied().flatten();
        // A walk that raced a tip change may have read headers from two chains
        if linked && *self.blockchain_db.fetch_last_chain_header().await?.hash() == tip_hash {
            *self.min_difficulty_cache.write().unwrap_or_else(|e| e.into_inner()) =
                Some(MinDifficultyCache { tip_hash, targets });
        }
        Ok(target)
    }

    /// Pre-validation anti-spam gate for a gossiped block announcement.
    ///
    /// This runs on an *unlinked* header: nothing here has checked that `new_block.header.height` follows from
    /// `prev_hash`, or that the header connects to our chain at all. The height is a peer's assertion.
    ///
    /// That matters because several consensus rules are height-gated, and the GHSA-3qmx-q9pv-f3m4 rules in
    /// particular replace verifiers that were forgeable - the merged-namespace Cuckaroo verifier and the Monero
    /// coinbase Keccak sponge that the sender chose. Selecting the constants from the claimed height let a peer
    /// name a pre-activation height and be handed the forgeable verifiers, clearing this gate at no proof of work
    /// cost whatsoever - which is precisely the thing the gate exists to prevent ("bad blocks are not free to
    /// make, and they are more expensive to make than they are to validate").
    ///
    /// So the rules are selected from `max(our tip height, the claimed height)`:
    ///
    ///   * the tip height is a fact about our own chain, so a peer cannot talk its way *below* our current rules;
    ///   * taking the max still honours a plausible claim above our tip - we may simply be behind - and cannot weaken
    ///     anything, because every flag these rules gate on is monotone in height: it goes false to true at the
    ///     activation entry and never back;
    ///   * so `max` is always the stricter of the two candidate rule sets, which is the right default for a gate.
    ///
    /// This is deliberately stricter than consensus and it is *not* consensus: it decides only whether we spend
    /// effort reconciling an announcement. Whether the block is ultimately accepted is decided later by the full
    /// validators, which run against the block's real, linked height.
    ///
    /// Being stricter here does reject announcements, and bans for them: `verify_header_at_rules_height` returns
    /// `Err` when the announcement does not satisfy the selected rules - on the `pow_data` wire format, on the
    /// depth 0 `aux_chain_merkle_proof` rule, and on strict merge mining parameter decoding - and all three of
    /// those are a long ban. The rules the max picks are
    /// only ever the *newer* ones, so the announcements this costs are exactly those written under the pre-fork
    /// rules and announced to a node whose own chain has already passed the fork. A block like that cannot
    /// become our tip by being announced anyway; if it is genuinely part of a better chain, that chain arrives
    /// through header and block sync, which do not come through this gate.
    async fn check_min_block_difficulty(
        &self,
        new_block: &NewBlock,
        source_peer: &NodeId,
    ) -> Result<(), CommsInterfaceError> {
        let tip = self.blockchain_db.fetch_last_chain_header().await?;
        let tip_height = tip.height();
        let rules_height = max(tip_height, new_block.header.height);
        let constants = self.consensus_manager.consensus_constants(rules_height);
        let min_difficulty = self
            .min_block_difficulty(tip, new_block.header.pow_algo(), constants)
            .await?;
        // Whether the proof of work is checked against the block's own chain
        let mut own_chain_checked = true;
        // The RandomXM key and VM, cached (if they are not already) only once the block's PoW passes
        let mut unpromoted_vm = None;
        let achieved = match new_block.header.pow_algo() {
            PowAlgorithm::RandomXM => {
                let (achieved, key, vm) = self
                    .monero_randomx_difficulty(&new_block.header, source_peer, tip_height, rules_height)
                    .await?;
                unpromoted_vm = Some((key, vm));
                achieved
            },
            PowAlgorithm::Sha3x => sha3x_difficulty(&new_block.header)?,
            PowAlgorithm::RandomXT => {
                // GHSA-3qmx-q9pv-f3m4, belt and braces. `handle_new_block_message` already applied this before any
                // database work; repeating it keeps the rule attached to the difficulty check itself, so a future
                // second caller of this function cannot inherit a gap.
                //
                // Note what the gating can and cannot promise here: `header.height` is peer supplied and has no
                // parent linkage yet, so a peer can claim a pre-fork height and turn the rule off. That only ever
                // makes the rule laxer, never stricter, and it is not free - `height` is covered by `mining_hash`,
                // which is bytes 3..35 of the RandomX blob, so lying about it destroys the proof of work and the
                // `achieved < min_difficulty` check below rejects the block anyway.
                check_randomxt_pow_data(&new_block.header.pow, constants.require_canonical_randomxt_pow_data())
                    .map_err(|e| {
                        CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::ProofOfWorkError(e))
                    })?;
                let (vm_key, ancestry_held) = fetch_tari_rx_vm_key(
                    &self.blockchain_db,
                    &self.unknown_ancestry_randomx_checks,
                    &new_block.header,
                    source_peer,
                    tip_height,
                )
                .await?;
                own_chain_checked = ancestry_held;
                let header = new_block.header.clone();
                let randomx_factory = self.randomx_factory.clone();
                task::spawn_blocking(move || tari_randomx_difficulty(&header, &randomx_factory, &vm_key))
                    .await
                    .map_err(|e| CommsInterfaceError::InternalError(format!("RandomX difficulty task failed: {e}")))??
            },
            PowAlgorithm::Cuckaroo => {
                // Same corroborated height as above, not the claimed one: `bipartite_cuckaroo_verification` is the
                // other half of what a peer could talk itself out of by naming a pre-activation height.
                let constants = self.consensus_manager.consensus_constants(rules_height);
                let cuckaroo_cycle = constants.cuckaroo_cycle_length();
                let edge_bits = constants.cuckaroo_edge_bits();
                cuckaroo_difficulty(
                    &new_block.header,
                    cuckaroo_cycle,
                    edge_bits,
                    constants.bipartite_cuckaroo_verification(),
                )?
            },
        };
        if achieved < min_difficulty {
            debug!(
                target: LOG_TARGET,
                "Block failed with invalid pow: {new_block}"
            );
            // Checked against the main chain's key, a block on a fork whose ancestry we do not hold fails whatever
            // its sender did, so it is dropped without a ban
            if !own_chain_checked {
                return Err(CommsInterfaceError::UnknownRandomXKey {
                    hash: new_block.header.hash(),
                    details: format!(
                        "achieved difficulty {achieved} is below {min_difficulty} under the main chain key"
                    ),
                });
            }
            return Err(CommsInterfaceError::InvalidBlockHeader(
                BlockHeaderValidationError::ProofOfWorkError(PowError::AchievedDifficultyBelowMin {
                    minimum: min_difficulty,
                    achieved,
                }),
            ));
        }
        if let Some((key, vm)) = unpromoted_vm {
            self.randomx_factory.promote(&key, vm);
        }
        Ok(())
    }

    /// The gossip gate's merge mined difficulty. A key that is neither cached nor a recent seed of our chain is built
    /// only for a block that passes `check_unknown_monero_key`. A VM that is not cached is built outside the VM cache,
    /// so the key and VM are returned with the difficulty for the caller to cache once the PoW passes.
    async fn monero_randomx_difficulty(
        &self,
        header: &BlockHeader,
        source_peer: &NodeId,
        tip_height: u64,
        rules_height: u64,
    ) -> Result<(Difficulty, Vec<u8>, RandomXVMInstance), CommsInterfaceError> {
        let gen_hash = *self.consensus_manager.get_genesis_block().hash();
        let monero_pow_data = verify_header_at_rules_height(header, &gen_hash, &self.consensus_manager, rules_height)?;
        let key = monero_pow_data.randomx_key().to_vec();
        let max_seed_age = self
            .consensus_manager
            .consensus_constants(tip_height)
            .max_randomx_seed_height();
        let known = self.randomx_factory.has_vm(&key) ||
            self.blockchain_db
                .fetch_monero_seed_height(key.clone())
                .await?
                .is_some_and(|seen| tip_height.saturating_sub(seen) <= max_seed_age);
        if !known {
            check_unknown_monero_key(
                &self.blockchain_db,
                &self.unknown_ancestry_randomx_checks,
                header,
                source_peer,
            )
            .await?;
        }
        // A RandomX VM build can take most of a second, so keep it off the tokio worker threads
        let randomx_factory = self.randomx_factory.clone();
        task::spawn_blocking(move || {
            let vm = randomx_factory.create_unpromoted(&key)?;
            let achieved = monero_randomx_difficulty_with_vm(&monero_pow_data, &vm)?;
            Ok::<_, MergeMineError>((achieved, key, vm))
        })
        .await
        .map_err(|e| CommsInterfaceError::InternalError(format!("RandomX difficulty task failed: {e}")))?
        .map_err(Into::into)
    }

    /// The future time limit now and the end of the margin beyond it, for a header that is not linked to our chain.
    ///
    /// The height is only the peer's claim. That is safe only while the future time limit is the same at every height,
    /// so that a false height cannot move it. `FtlRefusedBlocks` forgets every block whose timestamp is within the
    /// limit it is given, so if the limit ever changes with height, a peer could name a height with a later limit and
    /// empty it. This must then use a height the peer cannot choose.
    fn unlinked_future_time_limits(&self, header: &BlockHeader) -> (u64, u64) {
        let constants = self.consensus_manager.consensus_constants(header.height);
        (constants.ftl().as_u64(), constants.ftl_clock_skew_limit().as_u64())
    }

    /// Refuses a block that was already refused for the future time limit and is still beyond it, without doing any
    /// work on it. A peer that relays it for the first time is not banned, like the peer it was first refused for. A
    /// peer that sends it again is: an honest peer relays a block once.
    fn check_not_refused_for_future_time_limit(
        &self,
        header: &BlockHeader,
        source_peer: &NodeId,
    ) -> Result<(), CommsInterfaceError> {
        let hash = header.hash();
        let (ftl, _) = self.unlinked_future_time_limits(header);
        let resend = self
            .ftl_refused_blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resent(&hash, source_peer, ftl);
        match resend {
            None => Ok(()),
            Some(FtlResend::ByAnotherPeer) => {
                debug!(
                    target: LOG_TARGET,
                    "Block with hash `{}` from peer {} was already refused: its timestamp is beyond the future time \
                     limit on our clock",
                    hash.to_hex(),
                    source_peer
                );
                Err(CommsInterfaceError::BlockBeyondFutureTimeLimit { hash })
            },
            Some(FtlResend::BySamePeer) => {
                warn!(
                    target: LOG_TARGET,
                    "Peer {} sent block `{}` again after it was refused for the future time limit",
                    source_peer,
                    hash.to_hex()
                );
                Err(CommsInterfaceError::BlockBeyondFutureTimeLimitResent { hash })
            },
        }
    }

    /// Refuses a block within the margin beyond the future time limit while as many refused blocks are held as fit,
    /// without a ban: it could not be remembered, so it could be sent again and validated each time. The caller has
    /// checked its proof of work, so a block is only dropped here once its sender has paid for it.
    fn check_room_to_refuse_for_future_time_limit(
        &self,
        header: &BlockHeader,
        source_peer: &NodeId,
    ) -> Result<(), CommsInterfaceError> {
        let (ftl, ftl_clock_skew_limit) = self.unlinked_future_time_limits(header);
        let no_room = self
            .ftl_refused_blocks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .no_room_for(header.timestamp.as_u64(), ftl, ftl_clock_skew_limit);
        if !no_room {
            return Ok(());
        }
        let hash = header.hash();
        debug!(
            target: LOG_TARGET,
            "Block with hash `{}` from peer {} is dropped without being validated: its timestamp ({}) is beyond the \
             future time limit on our clock, and {} such blocks are already held",
            hash.to_hex(),
            source_peer,
            header.timestamp.as_u64(),
            FTL_REFUSED_BLOCKS
        );
        Err(CommsInterfaceError::BlockBeyondFutureTimeLimit { hash })
    }

    async fn check_exists_and_not_bad_block(&self, block: FixedHash) -> Result<bool, CommsInterfaceError> {
        if self.blockchain_db.chain_header_or_orphan_exists(block).await? {
            debug!(
                target: LOG_TARGET,
                "Block with hash `{}` already stored",
                block.to_hex()
            );
            return Ok(true);
        }
        let (is_bad_block, reason) = self.blockchain_db.bad_block_exists(block).await?;
        if is_bad_block {
            debug!(
                target: LOG_TARGET,
                "Block with hash `{}` already validated as a bad block due to `{}`",
                block.to_hex(), reason
            );
            return Err(CommsInterfaceError::KnownBadBlock {
                hash: block.to_hex(),
                reason,
            });
        }
        Ok(false)
    }

    async fn reconcile_and_add_block(
        &mut self,
        source_peer: NodeId,
        new_block: NewBlock,
    ) -> Result<(), CommsInterfaceError> {
        let block = self.reconcile_block(source_peer.clone(), new_block).await?;
        self.check_body_matches_header(&block)?;
        self.handle_block(block, Some(source_peer)).await?;
        Ok(())
    }

    /// A block from a peer may be stored as an orphan without being validated, so check that its body is the one its
    /// header commits to before it is handed on: completely if we hold its parent, otherwise as far as no chain state
    /// is needed (its inputs and outputs, but not its kernels, which are then checked when it is validated).
    fn check_body_matches_header(&self, block: &Block) -> Result<(), CommsInterfaceError> {
        let db = self.blockchain_db.inner().db_read_access()?;
        let matches = if db.fetch_block_accumulated_data(&block.header.prev_hash)?.is_some() {
            body_matches_header(&*db, block)?
        } else {
            inputs_and_outputs_match_header(block)?
        };
        if matches {
            Ok(())
        } else {
            Err(CommsInterfaceError::InvalidFullBlock {
                hash: block.hash(),
                details: "The block body is not the one its header commits to".to_string(),
            })
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn reconcile_block(
        &mut self,
        source_peer: NodeId,
        new_block: NewBlock,
    ) -> Result<Block, CommsInterfaceError> {
        let NewBlock {
            header,
            coinbase_kernels,
            coinbase_outputs,
            kernel_excess_sigs: excess_sigs,
        } = new_block;
        // If the block is empty, we dont have to ask for the block, as we already have the full block available
        // to us.
        if excess_sigs.is_empty() {
            let block_hash = header.hash();
            let block = BlockBuilder::new(header.version)
                .add_outputs(coinbase_outputs)
                .add_kernels(coinbase_kernels)
                .with_header(header)
                .build();
            // A block can have inputs and outputs without a kernel of its own (the excess is absorbed into the total
            // offset), and is then announced without excess signatures too. Its inputs and outputs are not in the
            // announcement, so fetch the full block.
            if !inputs_and_outputs_match_header(&block)? {
                debug!(
                    target: LOG_TARGET,
                    "Block {} has more than its coinbase. Requesting the full block from peer '{}'.",
                    block_hash.to_hex(),
                    source_peer
                );
                return self.request_full_block_from_peer(source_peer, block_hash).await;
            }
            return Ok(block);
        }

        let block_hash = header.hash();
        // We check the current tip and orphan status of the block because we cannot guarantee that mempool state is
        // correct and the mmr root calculation is only valid if the block is building on the tip.
        let current_meta = self.blockchain_db.get_chain_metadata().await?;
        if header.prev_hash != *current_meta.best_block_hash() {
            debug!(
                target: LOG_TARGET,
                "Orphaned block #{}: ({}), current tip is: #{} ({}). We need to fetch the complete block from peer: \
                 ({})",
                header.height,
                block_hash.to_hex(),
                current_meta.best_block_height(),
                current_meta.best_block_hash().to_hex(),
                source_peer,
            );
            #[allow(clippy::cast_possible_wrap)]
            #[cfg(feature = "metrics")]
            metrics::compact_block_tx_misses(header.height).set(excess_sigs.len() as i64);
            let block = self.request_full_block_from_peer(source_peer, block_hash).await?;
            return Ok(block);
        }

        // We know that the block is neither and orphan or a coinbase, so lets ask our mempool for the transactions
        let (known_transactions, missing_excess_sigs) = self.mempool.retrieve_by_excess_sigs(excess_sigs).await?;
        let known_transactions = known_transactions.into_iter().map(|tx| (*tx).clone()).collect();

        #[allow(clippy::cast_possible_wrap)]
        #[cfg(feature = "metrics")]
        metrics::compact_block_tx_misses(header.height).set(missing_excess_sigs.len() as i64);

        let mut builder = BlockBuilder::new(header.version)
            .add_outputs(coinbase_outputs)
            .add_kernels(coinbase_kernels)
            .with_transactions(known_transactions);

        if missing_excess_sigs.is_empty() {
            debug!(
                target: LOG_TARGET,
                "All transactions for block #{} ({}) found in mempool",
                header.height,
                block_hash.to_hex()
            );
        } else {
            debug!(
                target: LOG_TARGET,
                "Requesting {} unknown transaction(s) from peer '{}'.",
                missing_excess_sigs.len(),
                source_peer
            );

            let requested_excess_sigs = missing_excess_sigs.iter().cloned().collect::<HashSet<_>>();
            let FetchMempoolTransactionsResponse {
                transactions,
                not_found,
            } = self
                .outbound_nci
                .request_transactions_by_excess_sig(source_peer.clone(), missing_excess_sigs.clone())
                .await?;

            // Only keep transactions that we actually asked for. Anything else is dropped before it reaches the mempool
            // (or the reconstructed block); if that leaves the block incomplete, the MMR root check below falls back to
            // requesting the full block.
            let (transactions, num_unrequested) = retain_requested_transactions(transactions, &requested_excess_sigs);
            if num_unrequested > 0 {
                warn!(
                    target: LOG_TARGET,
                    "Peer {} returned {} transaction(s) for block #{} ({}) with kernels that were not requested. \
                     Ignoring them.",
                    source_peer,
                    num_unrequested,
                    header.height,
                    block_hash.to_hex(),
                );
            }

            // Add returned transactions to unconfirmed pool
            if !transactions.is_empty() {
                self.mempool.insert_all(transactions.clone()).await?;
            }

            if !not_found.is_empty() {
                warn!(
                    target: LOG_TARGET,
                    "Peer {} was not able to return all transactions for block #{} ({}). {} transaction(s) not found. \
                     Requesting full block.",
                    source_peer,
                    header.height,
                    block_hash.to_hex(),
                    not_found.len()
                );

                #[cfg(feature = "metrics")]
                metrics::compact_block_full_misses(header.height).inc();
                let block = self.request_full_block_from_peer(source_peer, block_hash).await?;
                return Ok(block);
            }

            // Overlapping transactions would duplicate kernels in the block. A signature this leaves uncovered fails
            // the MMR root check below, which falls back to the full block.
            let (transactions, _) = select_disjoint_kernel_cover(transactions, vec![], &missing_excess_sigs);
            builder = builder.with_transactions(
                transactions
                    .into_iter()
                    .map(|tx| Arc::try_unwrap(tx).unwrap_or_else(|tx| (*tx).clone()))
                    .collect(),
            );
        }

        // NB: Add the header last because `with_transactions` etc updates the current header, but we have the final one
        // already
        builder = builder.with_header(header.clone());
        let block = builder.build();

        // Perform a sanity check on the reconstructed block, if the MMR roots don't match then it's possible one or
        // more transactions in our mempool had the same excess/signature for a *different* transaction.
        // This is extremely unlikely, but still possible. In case of a mismatch, request the full block from the peer.
        let (block, mmr_roots) = match self.blockchain_db.calculate_mmr_roots(block).await {
            Err(_) => {
                let block = self.request_full_block_from_peer(source_peer, block_hash).await?;
                return Ok(block);
            },
            Ok(v) => v,
        };
        if let Err(e) = helpers::check_mmr_roots(&header, &mmr_roots) {
            warn!(
                target: LOG_TARGET,
                "Reconstructed block #{} ({}) failed MMR check validation!. Requesting full block. Error: {}",
                header.height,
                block_hash.to_hex(),
                e,
            );

            #[cfg(feature = "metrics")]
            metrics::compact_block_mmr_mismatch(header.height).inc();
            let block = self.request_full_block_from_peer(source_peer, block_hash).await?;
            return Ok(block);
        }

        // The block rebuilt from our mempool matches the header, so it is the block the peer announced. Reject it here
        // if its body is over the consensus byte limit, before it is handed on to be hydrated and added.
        let constants = self.consensus_manager.consensus_constants(header.height);
        if let Err(source) = helpers::check_block_body_size(&block, constants) {
            return Err(CommsInterfaceError::ChainStorageError(
                ChainStorageError::ValidationError { source },
            ));
        }

        Ok(block)
    }

    async fn request_full_block_from_peer(
        &mut self,
        source_peer: NodeId,
        block_hash: BlockHash,
    ) -> Result<Block, CommsInterfaceError> {
        match self
            .outbound_nci
            .request_blocks_by_hashes_from_peer(block_hash, Some(source_peer.clone()))
            .await
        {
            Ok(Some(block)) if block.hash() != block_hash => Err(CommsInterfaceError::InvalidFullBlock {
                hash: block_hash,
                details: format!("Peer sent block {} instead", block.hash()),
            }),
            Ok(Some(block)) => Ok(block),
            Ok(None) => {
                debug!(
                    target: LOG_TARGET,
                    "Peer `{source_peer}` failed to return the block that was requested."
                );
                Err(CommsInterfaceError::InvalidPeerResponse(format!(
                    "Invalid response from peer `{source_peer}`: Peer failed to provide the block that was propagated"
                )))
            },
            Err(CommsInterfaceError::UnexpectedApiResponse) => {
                debug!(
                    target: LOG_TARGET,
                    "Peer `{source_peer}` sent unexpected API response."
                );
                Err(CommsInterfaceError::UnexpectedApiResponse)
            },
            Err(e) => Err(e),
        }
    }

    /// Handle inbound blocks from remote nodes and local services.
    ///
    /// ## Arguments
    /// block - the block to store
    /// new_block_msg - propagate this new block message
    /// source_peer - the peer that sent this new block message, or None if the block was generated by a local miner
    pub async fn handle_block(
        &mut self,
        block: Block,
        source_peer: Option<NodeId>,
    ) -> Result<BlockHash, CommsInterfaceError> {
        let block_hash = block.hash();
        let block_height = block.header.height;

        info!(
            target: LOG_TARGET,
            "Block #{} ({}) received from {}",
            block_height,
            block_hash.to_hex(),
            source_peer
                .as_ref()
                .map(|p| format!("remote peer: {p}"))
                .unwrap_or_else(|| "local services".to_string())
        );
        debug!(target: LOG_TARGET, "Incoming block: {block}");
        let timer = Instant::now();
        let block = self.hydrate_block(block).await?;

        let add_block_result = self.blockchain_db.add_block(block.clone()).await;
        // Create block event on block event stream
        match add_block_result {
            Ok(AddBlockOutcome {
                result: block_add_result,
                rejected,
            }) => {
                debug!(
                    target: LOG_TARGET,
                    "Block #{} ({}) added ({}) to blockchain in {:.2?}",
                    block_height,
                    block_hash.to_hex(),
                    block_add_result,
                    timer.elapsed()
                );

                // The chain can change without this block becoming part of it: a reorg that failed on another block
                // keeps the strongest valid chain, which need not include this one. Only a block on our chain is
                // propagated.
                let should_propagate = block_add_result
                    .added_blocks()
                    .iter()
                    .any(|added| *added.hash() == block_hash);

                // A metrics failure must not stop the chain change from being published, or a ban from being reported
                #[cfg(feature = "metrics")]
                if let Err(e) = self.update_block_result_metrics(&block_add_result).await {
                    warn!(target: LOG_TARGET, "Failed to update block metrics: {e}");
                }

                // Listeners such as the mempool take a single added block from the event rather than the result, so
                // the event names the block that was actually added.
                let added_block = match &block_add_result {
                    BlockAddResult::Ok(added) => added.to_arc_block(),
                    _ => block.clone(),
                };
                self.publish_block_event(BlockEvent::ValidBlockAdded(added_block, block_add_result));

                if should_propagate {
                    debug!(
                        target: LOG_TARGET,
                        "Propagate block ({}) to network.",
                        block_hash.to_hex()
                    );
                    let exclude_peers = source_peer.iter().cloned().collect();
                    let new_block_msg = NewBlock::from(&*block);
                    if let Err(e) = self.outbound_nci.propagate_block(new_block_msg, exclude_peers).await {
                        warn!(
                            target: LOG_TARGET,
                            "Failed to propagate block ({}) to network: {}.",
                            block_hash.to_hex(), e
                        );
                    }
                }

                // The block was dropped, but the chain changed as well (the blocks before the one that failed were
                // valid and stronger). The change is published above, and the failure is reported as if nothing had
                // changed: as an invalid block if the sender is to blame, and otherwise as `HeldBlockInvalid`, without
                // a ban or an event.
                if let Some(rejection) = log_unblamed_rejections(&block, source_peer.as_ref(), rejected) {
                    let e = rejection.into_error(block_hash);
                    self.report_invalid_block(block, source_peer, &e);
                    return Err(e.into());
                }
                Ok(block_hash)
            },

            // Marked bad since we checked in `check_exists_and_not_bad_block`
            Err(ChainStorageError::ValidationError {
                source: ValidationError::BadBlockFound { hash, reason },
            }) => Err(CommsInterfaceError::KnownBadBlock { hash, reason }),

            Err(
                e @ (ChainStorageError::ValidationError { .. } |
                ChainStorageError::AncestorBlockInvalid { .. } |
                ChainStorageError::HeldBlockInvalid { .. }),
            ) => {
                self.report_invalid_block(block, source_peer, &e);
                Err(refused_block_error(e, block_hash))
            },

            Err(e @ ChainStorageError::AddBlockOperationLocked) => {
                // Nothing was attempted (the node is syncing), so this says nothing about the block or its
                // transactions. Publishing `AddBlockErrored` would make the mempool evict and re-validate a local
                // block's transactions under its write lock, which a miner client could trigger repeatedly.
                debug!(
                    target: LOG_TARGET,
                    "Block #{} ({}) not added: adding blocks is disabled while syncing",
                    block.header.height,
                    block.hash().to_hex()
                );
                Err(e.into())
            },

            Err(e) => {
                #[cfg(feature = "metrics")]
                metrics::rejected_blocks(block.header.height, &block.hash()).inc();

                self.publish_block_event(BlockEvent::AddBlockErrored { block, source_peer });
                Err(e.into())
            },
        }
    }

    /// Record that `block`, from `source_peer`, was rejected for `error`. `error` is a `ValidationError` for the block
    /// itself or an `AncestorBlockInvalid` for an ancestor, which the sender is to blame for, and the metric names
    /// whichever block was invalid. Or it is `HeldBlockInvalid`: the block was dropped with a block that failed during
    /// a reorg, but its sender is not to blame (the body that failed may not be the one it sent, or the verdict was
    /// a fault of ours). That is only logged: no metric and no event, as `AddBlockValidationFailed` or
    /// `AddBlockErrored` would make the mempool clear a local block's transactions for a failure that is not
    /// theirs.
    ///
    /// The one exception is a locally mined block whose own body failed for a fault of ours: `AddBlockErrored` is
    /// published for it, as for any other local block that fails for a reason other than a validation error, so that
    /// the mempool clears its transactions. A transaction that breaks every template it is in is cleared that way.
    ///
    /// A block beyond the future time limit on our clock comes in two forms. Within the margin a slow clock explains
    /// (`InvalidTimestampFutureTimeLimit`) it is not counted as an invalid block: it is logged, remembered in
    /// `FtlRefusedBlocks` and published as `AddBlockValidationFailed`. Beyond the margin
    /// (`InvalidTimestampFarBeyondFutureTimeLimit`) it is recorded like any other invalid block.
    fn report_invalid_block(&self, block: Arc<Block>, source_peer: Option<NodeId>, error: &ChainStorageError) {
        if let ChainStorageError::HeldBlockInvalid { sent_body_failed, .. } = error {
            if *sent_body_failed && source_peer.is_none() {
                self.publish_block_event(BlockEvent::AddBlockErrored {
                    block: block.clone(),
                    source_peer: None,
                });
            }
            warn!(
                target: LOG_TARGET,
                "Block #{} ({}) from {} not added: {}",
                block.header.height,
                block.hash().to_hex(),
                source_peer
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "<local request>".to_string()),
                error
            );
            return;
        }
        // Refused on our own clock, within the margin a slow clock explains: not an invalid block, and not counted as
        // one. A locally submitted block is still reported, so that the mempool returns its transactions.
        if matches!(error, ChainStorageError::ValidationError {
            source: ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidTimestampFutureTimeLimit),
        }) {
            warn!(
                target: LOG_TARGET,
                "Block #{} ({}) from {} not added: its timestamp ({}) is beyond the future time limit on our clock. \
                 If this repeats for blocks that other nodes accept, check the local clock",
                block.header.height,
                block.hash().to_hex(),
                source_peer
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "<local request>".to_string()),
                block.header.timestamp.as_u64(),
            );
            // Remembered until its timestamp is within the limit, so that it is not validated again before then
            let ftl = self
                .consensus_manager
                .consensus_constants(block.header.height)
                .ftl()
                .as_u64();
            self.ftl_refused_blocks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record(block.hash(), block.header.timestamp.as_u64(), source_peer.as_ref(), ftl);
            self.publish_block_event(BlockEvent::AddBlockValidationFailed { block, source_peer });
            return;
        }
        #[cfg(feature = "metrics")]
        {
            let (height, hash) = match error {
                ChainStorageError::AncestorBlockInvalid { hash, height, .. } => (*height, *hash),
                _ => (block.header.height, block.hash()),
            };
            metrics::rejected_blocks(height, &hash).inc();
        }
        warn!(
            target: LOG_TARGET,
            "Peer {} sent an invalid block: {}",
            source_peer
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "<local request>".to_string()),
            error
        );
        self.publish_block_event(BlockEvent::AddBlockValidationFailed { block, source_peer });
    }

    async fn hydrate_block(&mut self, block: Block) -> Result<Arc<Block>, CommsInterfaceError> {
        let block_hash = block.hash();
        let block_height = block.header.height;
        // Reject an oversized body before doing any work per input. The limit is measured on the compact form, so this
        // is the same check whether the inputs arrived compact or hydrated.
        if let Err(source) =
            helpers::check_block_body_size(&block, self.consensus_manager.consensus_constants(block_height))
        {
            return Err(CommsInterfaceError::ChainStorageError(
                ChainStorageError::ValidationError { source },
            ));
        }
        if block.body.inputs().is_empty() {
            debug!(
                target: LOG_TARGET,
                "Block #{} ({}) contains no inputs so nothing to hydrate",
                block_height,
                block_hash.to_hex(),
            );
            return Ok(Arc::new(block));
        }

        let timer = Instant::now();
        let (header, mut inputs, outputs, kernels) = block.dissolve();

        let db = self.blockchain_db.inner().db_read_access()?;
        // The hashes of the block's own outputs, computed on the first input that is not in the database
        let mut block_outputs: Option<HashMap<HashOutput, &TransactionOutput>> = None;
        // The outputs of the held orphans this block builds on, fetched on the first input found in neither
        let mut orphan_outputs: Option<HashMap<HashOutput, TransactionOutput>> = None;
        let mut orphan_search_complete = false;
        for input in &mut inputs {
            if !input.is_compact() {
                continue;
            }

            // Only the output's contents are used to hydrate the input, and those are identical for
            // every index entry of the same output hash, so taking any entry is equivalent.
            let output_hash = input.output_hash();
            if let Some(output_mined_info) = db.fetch_outputs(&output_hash)?.into_iter().next() {
                input.add_output_data(output_mined_info.output);
                continue;
            }
            // An output created and spent in the same block
            let block_outputs = block_outputs.get_or_insert_with(|| outputs.iter().map(|o| (o.hash(), o)).collect());
            if let Some(output) = block_outputs.get(&output_hash) {
                input.add_output_data((*output).clone());
                continue;
            }
            // An output created in a held orphan this block builds on, e.g. a fork block we hold whose child is relayed
            // to us by peers that have reorged to the fork
            if orphan_outputs.is_none() {
                let (outputs, complete) = held_orphan_ancestor_outputs(&*db, header.prev_hash)?;
                orphan_outputs = Some(outputs);
                orphan_search_complete = complete;
            }
            if let Some(output) = orphan_outputs.as_ref().and_then(|outputs| outputs.get(&output_hash)) {
                input.add_output_data(output.clone());
                continue;
            }

            let details = format!("Output {output_hash} to be spent does not exist in db");
            // A block whose parent is on our main chain, with its outputs complete, can only spend outputs from our
            // main chain or from itself, so it is invalid.
            if main_chain_outputs_are_complete(&*db, header.prev_hash)? {
                return Err(CommsInterfaceError::InvalidFullBlock {
                    hash: block_hash,
                    details,
                });
            }
            // A block on another chain can spend outputs from that chain that we have never seen, which says nothing
            // about the peer that sent it, so it is dropped without a ban. Unless we hold that chain all the way back
            // to complete main chain state: then an honest block would have resolved, and the search was not free,
            // so it is a short ban.
            return Err(CommsInterfaceError::UnknownSpentOutputs {
                hash: block_hash,
                details,
                fork_searched_to_main_chain: orphan_search_complete,
            });
        }
        debug!(
            target: LOG_TARGET,
            "Hydrated block #{} ({}) with {} input(s) in {:.2?}",
            block_height,
            block_hash.to_hex(),
            inputs.len(),
            timer.elapsed()
        );
        let block = Block::new(header, AggregateBody::new_unsorted(inputs, outputs, kernels));
        Ok(Arc::new(block))
    }

    fn publish_block_event(&self, event: BlockEvent) {
        if let Err(event) = self.block_event_sender.send(Arc::new(event)) {
            debug!(target: LOG_TARGET, "No event subscribers. Event {} dropped.", event.0)
        }
    }

    #[cfg(feature = "metrics")]
    async fn update_block_result_metrics(&self, block_add_result: &BlockAddResult) -> Result<(), CommsInterfaceError> {
        fn update_target_difficulty(block: &ChainBlock) {
            match block.header().pow_algo() {
                PowAlgorithm::Sha3x => {
                    metrics::target_difficulty_sha()
                        .set(i64::try_from(block.accumulated_data().target_difficulty.as_u64()).unwrap_or(i64::MAX));
                },
                PowAlgorithm::RandomXM => {
                    metrics::target_difficulty_monero_randomx()
                        .set(i64::try_from(block.accumulated_data().target_difficulty.as_u64()).unwrap_or(i64::MAX));
                },
                PowAlgorithm::RandomXT => {
                    metrics::target_difficulty_tari_randomx()
                        .set(i64::try_from(block.accumulated_data().target_difficulty.as_u64()).unwrap_or(i64::MAX));
                },
                PowAlgorithm::Cuckaroo => {
                    metrics::target_difficulty_cuckaroo()
                        .set(i64::try_from(block.accumulated_data().target_difficulty.as_u64()).unwrap_or(i64::MAX));
                },
            }
        }

        match block_add_result {
            BlockAddResult::Ok(block) => {
                update_target_difficulty(block);
                self.update_difficulty_indicators(block.height()).await?;
                #[allow(clippy::cast_possible_wrap)]
                metrics::tip_height().set(block.height() as i64);
                let utxo_set_size = self.blockchain_db.utxo_count().await?;
                metrics::utxo_set_size().set(utxo_set_size.try_into().unwrap_or(i64::MAX));
                metrics::reorg_blocks_added().set(0);
                metrics::reorg_blocks_removed().set(0);
            },
            BlockAddResult::ChainReorg { added, removed } => {
                if let Some(fork_height) = added.last().map(|b| b.height()) {
                    #[allow(clippy::cast_possible_wrap)]
                    metrics::tip_height().set(fork_height as i64);
                    metrics::reorg(fork_height, added.len(), removed.len()).inc();
                    #[allow(clippy::cast_possible_wrap)]
                    metrics::reorg_blocks_added().set(added.len() as i64);
                    #[allow(clippy::cast_possible_wrap)]
                    metrics::reorg_blocks_removed().set(removed.len() as i64);

                    let utxo_set_size = self.blockchain_db.utxo_count().await?;
                    metrics::utxo_set_size().set(utxo_set_size.try_into().unwrap_or(i64::MAX));
                }
                for block in added {
                    update_target_difficulty(block);
                    self.update_difficulty_indicators(block.height()).await?;
                }
            },
            BlockAddResult::OrphanBlock => {
                metrics::orphaned_blocks().inc();
                metrics::reorg_blocks_added().set(0);
                metrics::reorg_blocks_removed().set(0);
            },
            _ => {},
        }
        Ok(())
    }

    #[cfg(feature = "metrics")]
    async fn update_difficulty_indicators(&self, tip: u64) -> Result<(), CommsInterfaceError> {
        // Use canonical height from tip where reorgs are highly unlikely
        if tip <= DIFF_INDICATOR_LAG {
            // Not enough history yet; clear or skip
            metrics::accumulated_difficulty_indicator().set(0);
            metrics::target_difficulty_indicator().set(0);
            metrics::difficulty_indicator_height().set(0);
            metrics::target_difficulty().set(0);
            metrics::accumulated_difficulty_exp2().set(0);
            metrics::accumulated_difficulty_sig53().set(0);
            metrics::accumulated_difficulty_as_f64().set(0.0);
            return Ok(());
        }
        let height = tip.saturating_sub(DIFF_INDICATOR_LAG);
        let chain_header = self.blockchain_db.fetch_chain_header(height).await?;

        // Compute indicators in millibits as `log₂(value) * 1000` to make huge numbers fathomable in a time-series
        // graph with enough granularity
        let acc_diff_milli_bits = metrics::log2_u512(&chain_header.accumulated_data().total_accumulated_difficulty)
            .map(metrics::milli_bits)
            .unwrap_or(0);
        let target_diff_milli_bits =
            metrics::log2_u128(u128::from(chain_header.accumulated_data().target_difficulty.as_u64()))
                .map(metrics::milli_bits)
                .unwrap_or(0);
        let (acc_diff_exp2, acc_diff_sig53) =
            metrics::u512_exp2_sig53(&chain_header.accumulated_data().total_accumulated_difficulty).unwrap_or((0, 0));
        let acc_diff_as_f64 =
            metrics::approximate_u512_with_f64(&chain_header.accumulated_data().total_accumulated_difficulty)
                .unwrap_or(0.0);

        // Publish
        metrics::accumulated_difficulty_indicator().set(acc_diff_milli_bits);
        metrics::target_difficulty_indicator().set(target_diff_milli_bits);
        #[allow(clippy::cast_possible_wrap)]
        metrics::difficulty_indicator_height().set(height as i64);
        #[allow(clippy::cast_possible_wrap)]
        metrics::target_difficulty()
            .set(i64::try_from(chain_header.accumulated_data().target_difficulty.as_u64()).unwrap_or(i64::MAX));
        metrics::accumulated_difficulty_exp2().set(acc_diff_exp2);
        metrics::accumulated_difficulty_sig53().set(acc_diff_sig53);
        metrics::accumulated_difficulty_as_f64().set(acc_diff_as_f64);

        Ok(())
    }

    /// Returns both the unadjusted target difficulty and the backoff adjusted target for the next block.
    ///
    /// Miners must clear the *adjusted* target (TIP-RFC-MT-0004), so that is what goes into the block template and
    /// the gRPC miner data. Anything deriving a hash rate from the target must use the *unadjusted* one, otherwise a
    /// run of same-algorithm blocks inflates the reported hash rate by up to the backoff cap.
    async fn get_target_difficulty_for_next_block(
        &self,
        pow_algo: PowAlgorithm,
        constants: &ConsensusConstants,
        current_block_hash: HashOutput,
    ) -> Result<AdjustedTarget, CommsInterfaceError> {
        let target_difficulty = self
            .blockchain_db
            .fetch_target_difficulty_for_next_block(pow_algo, current_block_hash)
            .await?;

        let target = target_difficulty.calculate_pair(
            constants.min_pow_difficulty(pow_algo),
            constants.max_pow_difficulty(pow_algo),
        );
        trace!(
            target: LOG_TARGET,
            "Target difficulty {} (adjusted {}) for PoW {pow_algo}", target.base, target.adjusted
        );
        Ok(target)
    }

    pub async fn get_last_seen_hash(&self) -> Result<FixedHash, CommsInterfaceError> {
        self.mempool.get_last_seen_hash().await.map_err(|e| e.into())
    }
}

/// Keeps only the transactions whose kernel excess signatures are all in `requested` (and that have at least one
/// kernel). Returns the retained transactions and the number of transactions that were dropped.
fn retain_requested_transactions(
    transactions: Vec<Arc<Transaction>>,
    requested: &HashSet<PrivateKey>,
) -> (Vec<Arc<Transaction>>, usize) {
    let total = transactions.len();
    let retained = transactions
        .into_iter()
        .filter(|tx| {
            let kernels = tx.body.kernels();
            !kernels.is_empty() &&
                kernels
                    .iter()
                    .all(|kernel| requested.contains(kernel.excess_sig.get_signature()))
        })
        .collect::<Vec<_>>();
    let dropped = total.saturating_sub(retained.len());
    (retained, dropped)
}

#[cfg(test)]
thread_local! {
    static TARGET_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The target difficulty of the most recent of the at most `cap` main-chain headers ending at `tip` of each `permitted`
/// algorithm, `None` for one that none of them has. The walk follows `tip`'s own ancestry by hash; false when it
/// stopped at a parent that is no longer stored, which happens when the main chain changes under it.
async fn latest_targets_per_algo<B: BlockchainBackend + 'static>(
    db: &AsyncBlockchainDb<B>,
    tip: ChainHeader,
    permitted: &[PowAlgorithm],
    cap: u64,
) -> Result<(HashMap<PowAlgorithm, Option<Difficulty>>, bool), CommsInterfaceError> {
    #[cfg(test)]
    TARGET_WALKS.with(|walks| walks.set(walks.get().saturating_add(1)));
    let mut targets: HashMap<_, _> = permitted.iter().map(|algo| (*algo, None)).collect();
    let lowest = tip.height().saturating_sub(cap.saturating_sub(1));
    let mut header = tip;
    loop {
        if let Some(target @ None) = targets.get_mut(&header.header().pow_algo()) {
            *target = Some(header.accumulated_data().target_difficulty);
        }
        if header.height() <= lowest || targets.values().all(Option::is_some) {
            return Ok((targets, true));
        }
        match db.fetch_chain_header_by_block_hash(header.header().prev_hash).await? {
            Some(parent) => header = parent,
            None => return Ok((targets, false)),
        }
    }
}

/// The Tari RandomX VM key to hash `header` with, and whether it is the key of the block's own chain, whose ancestry we
/// hold. A block whose ancestry we do not hold takes the main chain's key and uses one of `peer`'s `checks`.
///
/// A key could cost us a RandomX VM build, so a block is dropped unhashed, without a ban, when nothing about it makes
/// that worth it: its key is above our header chain's tip at `tip_height` (also when it extends a held fork taller
/// than that chain; header sync brings such a fork if it gains work), older than our tip's with its ancestry unknown,
/// or more than one epoch older with it held (an honest fork at an epoch boundary is one epoch behind; checked at the
/// parent, before the rest of the ancestry is walked), or `peer` has no checks left. A held parent the block's height
/// does not follow is a ban.
async fn fetch_tari_rx_vm_key<B: BlockchainBackend + 'static>(
    db: &AsyncBlockchainDb<B>,
    checks: &Mutex<UnknownAncestryRandomXChecks>,
    header: &BlockHeader,
    peer: &NodeId,
    tip_height: u64,
) -> Result<(FixedHash, bool), CommsInterfaceError> {
    let key_height = tari_rx_vm_key_height(header.height);
    let tip_key_height = tari_rx_vm_key_height(tip_height.saturating_add(1));
    let drop_unhashed = |details: String| CommsInterfaceError::UnknownRandomXKey {
        hash: header.hash(),
        details,
    };
    if key_height > tip_height {
        return Err(drop_unhashed(format!(
            "its RandomX key at height {key_height} is above our tip at {tip_height}"
        )));
    }
    // An honest fork at an epoch boundary is keyed one epoch behind our tip, not more
    let oldest_held_key_height = tip_key_height.saturating_sub(TARI_RX_VM_KEY_BLOCK_SWAP);
    match db
        .fetch_vm_key_for_held_ancestry(header.clone(), oldest_held_key_height)
        .await?
    {
        CandidateVmKey::WrongHeight { parent_height } => Err(CommsInterfaceError::InvalidBlockHeader(
            BlockHeaderValidationError::InvalidHeight {
                expected: parent_height.saturating_add(1),
                actual: header.height,
            },
        )),
        CandidateVmKey::KeyTooOld => Err(drop_unhashed(format!(
            "its RandomX key at height {key_height} is more than an epoch older than our tip's at {tip_key_height}"
        ))),
        CandidateVmKey::Held(vm_key) => Ok((vm_key, true)),
        CandidateVmKey::UnknownAncestry => {
            if key_height < tip_key_height {
                return Err(drop_unhashed(format!(
                    "its RandomX key at height {key_height} is older than our tip's at {tip_key_height}"
                )));
            }
            let has_check = checks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_take(peer, Instant::now());
            if !has_check {
                return Err(drop_unhashed(
                    "the peer has no checks against the main chain key left".to_string(),
                ));
            }
            Ok((*db.fetch_chain_header(key_height).await?.hash(), false))
        },
    }
}

/// Gate for a merge mined block whose RandomX key is not a recent seed of our chain: building a VM for an arbitrary key
/// is expensive, so it needs its parent held, at the height that follows it, and one of `peer`'s checks
async fn check_unknown_monero_key<B: BlockchainBackend + 'static>(
    db: &AsyncBlockchainDb<B>,
    checks: &Mutex<UnknownAncestryRandomXChecks>,
    header: &BlockHeader,
    peer: &NodeId,
) -> Result<(), CommsInterfaceError> {
    let drop_unhashed = |details: &str| CommsInterfaceError::UnknownRandomXKey {
        hash: header.hash(),
        details: format!("its RandomX key is not a recent seed of our chain and {details}"),
    };
    let Some(parent) = db.fetch_held_header(header.prev_hash).await? else {
        return Err(drop_unhashed("its parent is not held"));
    };
    if header.height != parent.height().saturating_add(1) {
        return Err(CommsInterfaceError::InvalidBlockHeader(
            BlockHeaderValidationError::InvalidHeight {
                expected: parent.height().saturating_add(1),
                actual: header.height,
            },
        ));
    }
    let has_check = checks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .try_take(peer, Instant::now());
    if !has_check {
        return Err(drop_unhashed("the peer has no checks left"));
    }
    Ok(())
}

impl<B> Clone for InboundNodeCommsHandlers<B> {
    fn clone(&self) -> Self {
        Self {
            block_event_sender: self.block_event_sender.clone(),
            blockchain_db: self.blockchain_db.clone(),
            mempool: self.mempool.clone(),
            consensus_manager: self.consensus_manager.clone(),
            list_of_reconciling_blocks: self.list_of_reconciling_blocks.clone(),
            outbound_nci: self.outbound_nci.clone(),
            connectivity: self.connectivity.clone(),
            randomx_factory: self.randomx_factory.clone(),
            mempool_last_seen: self.mempool_last_seen.clone(),
            mempool_sync_timeout: self.mempool_sync_timeout,
            unknown_ancestry_randomx_checks: self.unknown_ancestry_randomx_checks.clone(),
            ftl_refused_blocks: self.ftl_refused_blocks.clone(),
            min_difficulty_cache: self.min_difficulty_cache.clone(),
        }
    }
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use tari_transaction_components::{MicroMinotari, key_manager::KeyManager, tx};

    use super::*;

    /// A block on a fork held below its VM key block 2048 is checked against the fork's key; a block whose ancestry
    /// is unknown is checked against the main chain's
    #[tokio::test]
    async fn the_tari_randomx_key_is_the_key_of_the_blocks_own_chain() {
        use tari_transaction_components::aggregated_body::AggregateBody;
        use tari_utilities::epoch_time::EpochTime;

        use crate::{
            chain_storage::DbTransaction,
            test_helpers::{blockchain::create_new_blockchain, create_chain_header},
        };

        let db = create_new_blockchain();
        let mut main_chain = vec![db.fetch_chain_header(0).unwrap()];
        while main_chain.len() <= 2105 {
            let prev = main_chain.last().unwrap();
            let mut header = BlockHeader::from_previous(prev.header());
            header.timestamp = prev.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
            // The MMR size indexes need a unique key per header
            header.kernel_mmr_size += 1;
            header.output_smt_size += 1;
            main_chain.push(create_chain_header(header, prev.accumulated_data()));
        }
        db.insert_valid_headers(main_chain[1..].to_vec()).unwrap();
        let mut txn = DbTransaction::new();
        let mut parent = main_chain[2040].clone();
        let mut fork_key = FixedHash::zero();
        while parent.height() < 2120 {
            let mut header = BlockHeader::from_previous(parent.header());
            header.timestamp = parent.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
            header.nonce = 1;
            let chain_header = create_chain_header(header, parent.accumulated_data());
            let block = Block::new(chain_header.header().clone(), AggregateBody::empty());
            let block = ChainBlock::try_construct(Arc::new(block), chain_header.accumulated_data().clone()).unwrap();
            if block.height() == 2048 {
                fork_key = *block.hash();
            }
            parent = chain_header;
            txn.insert_chained_orphan(Arc::new(block));
        }
        db.write(txn).unwrap();
        let db = AsyncBlockchainDb::from(db);
        let main_key = *main_chain[2048].hash();
        assert_ne!(fork_key, main_key);

        let header = BlockHeader::from_previous(parent.header());
        assert_eq!(tari_rx_vm_key_height(header.height), 2048);
        // Our tip is the last main chain header, 2105
        let checks = Mutex::new(UnknownAncestryRandomXChecks::default());
        let peer = NodeId::default();
        let held = fetch_tari_rx_vm_key(&db, &checks, &header, &peer, 2105).await.unwrap();
        assert_eq!(held, (fork_key, true));
        let mut unknown = header;
        unknown.prev_hash = FixedHash::from([7u8; 32]);
        let unknown = fetch_tari_rx_vm_key(&db, &checks, &unknown, &peer, 2105).await.unwrap();
        assert_eq!(unknown, (main_key, false));
    }

    /// A Tari RandomX block below the minimum difficulty costs its sender a ban only when it was checked against its
    /// own chain's key, which needs its ancestry; with the ancestry unknown it is dropped without one
    #[tokio::test]
    async fn a_randomx_block_with_an_unknown_ancestry_below_the_minimum_is_dropped_without_a_ban() {
        use tari_common::configuration::Network;
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tari_transaction_components::{
            BanPeriod,
            aggregated_body::AggregateBody,
            consensus::{ConsensusConstantsBuilder, consensus_constants::PowAlgorithmConstants},
            tari_proof_of_work::{Difficulty, ProofOfWork},
        };
        use tari_utilities::epoch_time::EpochTime;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            consensus::BaseNodeConsensusManager,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            test_helpers::blockchain::create_custom_blockchain,
            validation::mocks::MockValidator,
        };

        // No RandomX hash clears this minimum, under any key
        let unreachable = Difficulty::from_u64(u64::MAX).unwrap();
        let constants = ConsensusConstantsBuilder::new(Network::LocalNet)
            .add_proof_of_work(PowAlgorithm::RandomXT, PowAlgorithmConstants {
                min_difficulty: unreachable,
                max_difficulty: unreachable,
                target_time: 120,
            })
            .build();
        let rules = BaseNodeConsensusManager::builder(Network::LocalNet)
            .add_consensus_constants(constants)
            .build()
            .unwrap();
        let db = create_custom_blockchain(rules.clone());
        let genesis = db.fetch_chain_header(0).unwrap();
        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (block_event_sender, _) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            db.into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );
        let mut header = BlockHeader::from_previous(genesis.header());
        header.timestamp = genesis.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
        header.pow = ProofOfWork::new(PowAlgorithm::RandomXT);

        let held = NewBlock::from(&Block::new(header.clone(), AggregateBody::empty()));
        let peer = NodeId::default();
        let err = handlers.check_min_block_difficulty(&held, &peer).await.unwrap_err();
        assert!(
            matches!(
                err,
                CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::ProofOfWorkError(
                    PowError::AchievedDifficultyBelowMin { .. }
                ))
            ),
            "{err:?}"
        );
        assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);

        header.prev_hash = FixedHash::from([7u8; 32]);
        let unknown = NewBlock::from(&Block::new(header, AggregateBody::empty()));
        let err = handlers.check_min_block_difficulty(&unknown, &peer).await.unwrap_err();
        assert!(matches!(err, CommsInterfaceError::UnknownRandomXKey { .. }), "{err:?}");
        assert!(err.get_ban_reason().is_none());
    }

    /// A Cuckaroo block whose `pow_data` is not in canonical form is rejected, with a ban, before the existence and
    /// bad-block lookups: even with its hash already recorded as bad, the encoding error is what comes back.
    #[tokio::test]
    async fn a_non_canonical_cuckaroo_block_is_rejected_before_any_lookup() {
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tari_transaction_components::{BanPeriod, aggregated_body::AggregateBody, tari_proof_of_work::ProofOfWork};
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            chain_storage::DbTransaction,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            test_helpers::{blockchain::create_new_blockchain, create_consensus_rules},
            validation::mocks::MockValidator,
        };

        let db = create_new_blockchain();
        let genesis = db.fetch_chain_header(0).unwrap();
        let rules = create_consensus_rules();
        let constants = rules.consensus_constants(1);
        let size = crate::proof_of_work::cuckaroo_pow::cuckaroo_pow_data_size(
            constants.cuckaroo_cycle_length(),
            constants.cuckaroo_edge_bits(),
        );
        let block_with = |pow_data: Vec<u8>| {
            let mut header = BlockHeader::from_previous(genesis.header());
            header.pow = ProofOfWork {
                pow_algo: PowAlgorithm::Cuckaroo,
                pow_data: pow_data.try_into().unwrap(),
            };
            NewBlock::from(&Block::new(header, AggregateBody::empty()))
        };
        let canonical = block_with(vec![0u8; size]);
        let padded = block_with(vec![0u8; size + 1]);
        let mut txn = DbTransaction::new();
        for block in [&canonical, &padded] {
            txn.insert_bad_block(
                block.header.hash(),
                block.header.height,
                "planted by a test".to_string(),
            );
        }
        db.write(txn).unwrap();

        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (block_event_sender, _) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let mut handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            db.into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );
        let peer = NodeId::default();

        // Control: the canonical encoding passes the pre-filter and stops at the bad-block lookup
        let err = handlers
            .handle_new_block_message(canonical, peer.clone())
            .await
            .unwrap_err();
        assert!(matches!(err, CommsInterfaceError::KnownBadBlock { .. }), "{err:?}");

        let err = handlers.handle_new_block_message(padded, peer).await.unwrap_err();
        assert!(
            matches!(
                err,
                CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::ProofOfWorkError(
                    PowError::CuckarooPowDataSizeMismatch { .. }
                ))
            ),
            "{err:?}"
        );
        assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
    }

    /// Once a peer has used up its checks of unknown-ancestry RandomX blocks, the next one is dropped before it is
    /// hashed, without a ban. Blocks whose ancestry is held do not use the budget, and other peers keep theirs.
    #[tokio::test]
    async fn a_peer_out_of_unknown_ancestry_randomx_checks_has_its_block_dropped_unhashed() {
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tari_transaction_components::{aggregated_body::AggregateBody, tari_proof_of_work::ProofOfWork};
        use tari_utilities::epoch_time::EpochTime;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            test_helpers::{blockchain::create_new_blockchain, create_consensus_rules},
            validation::mocks::MockValidator,
        };

        // LocalNet's minimum Tari RandomX difficulty is the lowest there is, so every block that is hashed passes
        let db = create_new_blockchain();
        let genesis = db.fetch_chain_header(0).unwrap();
        let rules = create_consensus_rules();
        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (block_event_sender, _) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            db.into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );
        let mut header = BlockHeader::from_previous(genesis.header());
        header.timestamp = genesis.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
        header.pow = ProofOfWork::new(PowAlgorithm::RandomXT);
        let held = NewBlock::from(&Block::new(header.clone(), AggregateBody::empty()));
        header.prev_hash = FixedHash::from([7u8; 32]);
        let unknown = NewBlock::from(&Block::new(header, AggregateBody::empty()));
        let peer = NodeId::from_key(&vec![1u8; 32]);
        let other_peer = NodeId::from_key(&vec![2u8; 32]);

        for _ in 0..=UNKNOWN_ANCESTRY_RANDOMX_CHECKS {
            handlers.check_min_block_difficulty(&held, &peer).await.unwrap();
        }
        for _ in 0..UNKNOWN_ANCESTRY_RANDOMX_CHECKS {
            handlers.check_min_block_difficulty(&unknown, &peer).await.unwrap();
        }
        let err = handlers.check_min_block_difficulty(&unknown, &peer).await.unwrap_err();

        assert!(matches!(err, CommsInterfaceError::UnknownRandomXKey { .. }), "{err:?}");
        assert!(err.get_ban_reason().is_none());
        handlers.check_min_block_difficulty(&held, &peer).await.unwrap();
        handlers
            .check_min_block_difficulty(&unknown, &other_peer)
            .await
            .unwrap();
    }

    /// The gate on merge mined blocks whose RandomX key is not a recent seed of our chain
    mod randomxm_gate {
        use borsh::BorshSerialize;
        use monero::{blockdata::block::Block as MoneroBlock, consensus::Encodable};
        use tari_common::configuration::Network;
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tari_transaction_components::{
            BanPeriod,
            aggregated_body::AggregateBody,
            consensus::{ConsensusConstantsBuilder, consensus_constants::PowAlgorithmConstants},
            tari_proof_of_work::PowData,
        };
        use tari_utilities::{ByteArray, epoch_time::EpochTime};
        use tiny_keccak::{Hasher, Keccak};
        use tokio::sync::{broadcast, mpsc};

        use super::*;
        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            chain_storage::DbTransaction,
            mempool::MempoolConfig,
            proof_of_work::{
                monero_randomx_difficulty,
                monero_rx::{self, CoinbasePrefix, CoinbasePrefixMode, FixedByteArray, MoneroPowData},
            },
            test_helpers::{blockchain::create_custom_blockchain, create_chain_header},
            validation::mocks::MockValidator,
        };

        type TestHandlers = InboundNodeCommsHandlers<crate::test_helpers::blockchain::TempDatabase>;

        const TIP: u64 = 10;
        /// A seed first seen this many blocks below our tip is still recent
        const MAX_SEED_AGE: u64 = 3;

        struct Setup {
            handlers: TestHandlers,
            rules: BaseNodeConsensusManager,
            tip: BlockHeader,
            factory: RandomXFactory,
            builds: Arc<std::sync::atomic::AtomicUsize>,
        }

        /// Handlers on a chain of headers up to `TIP`, with both RandomX algorithms at `min_difficulty`, a factory
        /// caching `max_vms` VMs, and `seeds` recorded as first seen at their heights
        fn setup(min_difficulty: Difficulty, max_vms: usize, seeds: &[([u8; 32], u64)]) -> Setup {
            let pow = PowAlgorithmConstants {
                min_difficulty,
                max_difficulty: min_difficulty,
                target_time: 120,
            };
            let constants = ConsensusConstantsBuilder::new(Network::LocalNet)
                .clear_proof_of_work()
                .add_proof_of_work(PowAlgorithm::Sha3x, PowAlgorithmConstants {
                    min_difficulty: Difficulty::min(),
                    max_difficulty: Difficulty::min(),
                    target_time: 120,
                })
                .add_proof_of_work(PowAlgorithm::RandomXM, pow.clone())
                .add_proof_of_work(PowAlgorithm::RandomXT, pow)
                .with_max_randomx_seed_height(MAX_SEED_AGE)
                .build();
            let rules = BaseNodeConsensusManager::builder(Network::LocalNet)
                .add_consensus_constants(constants)
                .build()
                .unwrap();
            let db = create_custom_blockchain(rules.clone());
            let mut chain = vec![db.fetch_chain_header(0).unwrap()];
            while chain.len() as u64 <= TIP {
                let prev = chain.last().unwrap();
                let mut header = BlockHeader::from_previous(prev.header());
                header.timestamp = prev.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
                // The MMR size indexes need a unique key per header
                header.kernel_mmr_size = header.kernel_mmr_size.saturating_add(1);
                header.output_smt_size = header.output_smt_size.saturating_add(1);
                chain.push(create_chain_header(header, prev.accumulated_data()));
            }
            db.insert_valid_headers(chain[1..].to_vec()).unwrap();
            let mut txn = DbTransaction::new();
            for (seed, height) in seeds {
                txn.insert_monero_seed_height(seed.to_vec(), *height);
            }
            db.commit(txn).unwrap();
            let mempool = Mempool::new(
                MempoolConfig::default(),
                rules.clone(),
                Box::new(MockValidator::new(true)),
            );
            let (block_event_sender, _) = broadcast::channel(50);
            let (request_sender, _) = reply_channel::unbounded();
            let (block_sender, _) = mpsc::unbounded_channel();
            let (connectivity, _) = create_connectivity_mock();
            let factory = RandomXFactory::new(max_vms);
            let builds = factory.count_builds();
            let handlers = InboundNodeCommsHandlers::new(
                block_event_sender,
                db.into(),
                mempool,
                rules.clone(),
                OutboundNodeCommsInterface::new(request_sender, block_sender),
                connectivity,
                factory.clone(),
            );
            Setup {
                handlers,
                rules,
                tip: chain.last().unwrap().header().clone(),
                factory,
                builds,
            }
        }

        fn reachable() -> Difficulty {
            Difficulty::min()
        }

        /// No RandomX hash clears this minimum, under any key
        fn unreachable() -> Difficulty {
            Difficulty::from_u64(u64::MAX).unwrap()
        }

        impl Setup {
            /// A merge mined block on our tip keyed by `seed`
            fn on_tip(&self, seed: [u8; 32]) -> NewBlock {
                self.monero_block(BlockHeader::from_previous(&self.tip), seed)
            }

            /// A merge mined block keyed by `seed` whose parent we do not hold
            fn of_unknown_ancestry(&self, seed: [u8; 32]) -> NewBlock {
                let mut header = BlockHeader::from_previous(&self.tip);
                header.prev_hash = FixedHash::from([7u8; 32]);
                self.monero_block(header, seed)
            }

            /// Gives `header` merge mined PoW data that passes `verify_header`, keyed by `seed`. The PoW data commits
            /// to the header's merge mining hash, so every other field must already be final.
            fn monero_block(&self, mut header: BlockHeader, seed: [u8; 32]) -> NewBlock {
                let blocktemplate_blob = "0c0c8cd6a0fa057fe21d764e7abf004e975396a2160773b93712bf6118c3b4959ddd8ee0f76aad0000000002e1ea2701ffa5ea2701d5a299e2abb002028eb3066ced1b2cc82ea046f3716a48e9ae37144057d5fb48a97f941225a1957b2b0106225b7ec0a6544d8da39abe68d8bd82619b4a7c5bdae89c3783b256a8fa47820208f63aa86d2e857f070000";
                let bytes = hex::decode(blocktemplate_blob).unwrap();
                let mut mblock = monero_rx::deserialize::<MoneroBlock>(&bytes[..]).unwrap();
                let hash = monero::Hash::from_slice(header.merge_mining_hash().as_slice());
                monero_rx::insert_aux_chain_mr_and_info_into_block(&mut mblock, hash, 1, 0).unwrap();
                let hashes = monero_rx::create_ordered_transaction_hashes_from_block(&mblock);
                let merkle_root = monero_rx::tree_hash(&hashes).unwrap();
                let coinbase_merkle_proof = monero_rx::create_merkle_proof(&hashes, &hashes[0]).unwrap();
                let aux_hashes = vec![hash];
                let aux_chain_merkle_proof = monero_rx::create_merkle_proof(&aux_hashes, &aux_hashes[0]).unwrap();

                let coinbase = mblock.miner_tx.clone();
                let extra = coinbase.prefix.extra.clone();
                let mut encoder_prefix = Vec::new();
                coinbase.prefix.version.consensus_encode(&mut encoder_prefix).unwrap();
                coinbase
                    .prefix
                    .unlock_time
                    .consensus_encode(&mut encoder_prefix)
                    .unwrap();
                coinbase.prefix.inputs.consensus_encode(&mut encoder_prefix).unwrap();
                coinbase.prefix.outputs.consensus_encode(&mut encoder_prefix).unwrap();
                let coinbase_prefix = match CoinbasePrefixMode::for_height(&self.rules, header.height) {
                    CoinbasePrefixMode::Legacy => {
                        let mut keccak = Keccak::v256();
                        keccak.update(&encoder_prefix);
                        CoinbasePrefix::Legacy(keccak)
                    },
                    CoinbasePrefixMode::Derived => CoinbasePrefix::Prefix(encoder_prefix.try_into().unwrap()),
                };

                let monero_data = MoneroPowData {
                    header: mblock.header,
                    randomx_key: FixedByteArray::from_canonical_bytes(&seed).unwrap(),
                    transaction_count: u16::try_from(hashes.len()).unwrap(),
                    merkle_root,
                    coinbase_merkle_proof,
                    coinbase_tx_extra: extra,
                    coinbase_prefix,
                    aux_chain_merkle_proof,
                };
                let mut serialized = Vec::new();
                BorshSerialize::serialize(&monero_data, &mut serialized).unwrap();
                header.pow.pow_algo = PowAlgorithm::RandomXM;
                header.pow.pow_data = PowData::try_from(serialized).unwrap();
                NewBlock::from(&Block::new(header, AggregateBody::empty()))
            }

            /// How many VMs the factory has started building
            fn builds(&self) -> usize {
                self.builds.load(std::sync::atomic::Ordering::SeqCst)
            }

            fn checks_left(&self, peer: &NodeId) -> u32 {
                self.handlers
                    .unknown_ancestry_randomx_checks
                    .lock()
                    .unwrap()
                    .by_peer
                    .get(peer)
                    .map_or(UNKNOWN_ANCESTRY_RANDOMX_CHECKS, |(checks, _)| *checks)
            }
        }

        fn assert_dropped_without_ban(err: &CommsInterfaceError) {
            assert!(matches!(err, CommsInterfaceError::UnknownRandomXKey { .. }), "{err:?}");
            assert!(err.get_ban_reason().is_none());
        }

        #[tokio::test]
        async fn an_unknown_key_without_a_held_parent_is_dropped_unhashed() {
            let setup = setup(reachable(), 2, &[]);
            let peer = NodeId::default();

            let err = setup
                .handlers
                .check_min_block_difficulty(&setup.of_unknown_ancestry([1; 32]), &peer)
                .await
                .unwrap_err();

            assert_dropped_without_ban(&err);
            assert_eq!(setup.builds(), 0);
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS);
        }

        #[tokio::test]
        async fn an_unknown_key_at_the_wrong_height_for_its_parent_is_rejected_unhashed() {
            let setup = setup(reachable(), 2, &[]);
            let peer = NodeId::default();
            let mut header = BlockHeader::from_previous(&setup.tip);
            header.height = 5;

            let err = setup
                .handlers
                .check_min_block_difficulty(&setup.monero_block(header, [1; 32]), &peer)
                .await
                .unwrap_err();

            assert!(
                matches!(
                    err,
                    CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::InvalidHeight {
                        expected: 11,
                        actual: 5
                    })
                ),
                "{err:?}"
            );
            assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
            assert_eq!(setup.builds(), 0);
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS);
        }

        /// The PoW data parses, so its key is readable, but it no longer commits to the header
        #[tokio::test]
        async fn a_structurally_bad_block_spends_no_check() {
            let setup = setup(reachable(), 2, &[]);
            let peer = NodeId::default();
            let mut block = setup.on_tip([1; 32]);
            block.header.timestamp = block.header.timestamp.checked_add(EpochTime::from(1)).unwrap();

            let err = setup
                .handlers
                .check_min_block_difficulty(&block, &peer)
                .await
                .unwrap_err();

            assert!(matches!(err, CommsInterfaceError::MergeMineError(_)), "{err:?}");
            assert!(err.get_ban_reason().is_some());
            assert_eq!(setup.builds(), 0);
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS);
        }

        /// With the cache full of keys in use, blocks keyed by distinct unknown keys that fail their PoW are banned
        /// for it and leave every cached VM in place
        #[tokio::test]
        async fn failed_pow_under_unknown_keys_is_banned_and_evicts_nothing() {
            let setup = setup(unreachable(), 2, &[]);
            let cached = [[100u8; 32], [101u8; 32]];
            for key in &cached {
                setup.factory.create(key, None, None).unwrap();
            }
            let prefilled = setup.builds();
            let peer = NodeId::default();

            for i in 1..=3u8 {
                let err = setup
                    .handlers
                    .check_min_block_difficulty(&setup.on_tip([i; 32]), &peer)
                    .await
                    .unwrap_err();

                assert!(
                    matches!(
                        err,
                        CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::ProofOfWorkError(
                            PowError::AchievedDifficultyBelowMin { .. }
                        ))
                    ),
                    "{err:?}"
                );
                assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
                assert!(!setup.factory.has_vm(&[i; 32]));
                assert!(cached.iter().all(|key| setup.factory.has_vm(key)));
            }
            assert_eq!(setup.factory.get_count().unwrap(), 2);
            assert_eq!(setup.builds(), prefilled + 3);
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS - 3);
        }

        /// An unknown key whose block meets the minimum is cached, so it is known from then on: later blocks under it
        /// spend no check, and block validation finds its VM without building it again
        #[tokio::test]
        async fn an_unknown_key_that_meets_the_minimum_is_cached() {
            let setup = setup(reachable(), 2, &[]);
            let peer = NodeId::default();
            let block = setup.on_tip([1; 32]);

            setup.handlers.check_min_block_difficulty(&block, &peer).await.unwrap();
            assert!(setup.factory.has_vm(&[1; 32]));
            assert_eq!(setup.builds(), 1);
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS - 1);

            setup
                .handlers
                .check_min_block_difficulty(&setup.of_unknown_ancestry([1; 32]), &peer)
                .await
                .unwrap();
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS - 1);

            let gen_hash = *setup.rules.get_genesis_block().hash();
            monero_randomx_difficulty(&block.header, &setup.factory, &gen_hash, &setup.rules).unwrap();
            assert_eq!(setup.builds(), 1);
        }

        /// A seed our chain used recently builds without a check, even with the block's ancestry unknown, and is
        /// cached once a block under it passes; one our chain used too long ago is treated as unknown
        #[tokio::test]
        async fn only_a_recently_seen_seed_is_known() {
            let recent = [1u8; 32];
            let old = [2u8; 32];
            let setup = setup(reachable(), 2, &[
                (recent, TIP - MAX_SEED_AGE),
                (old, TIP - MAX_SEED_AGE - 1),
            ]);
            let peer = NodeId::default();

            // The first block's VM is cached once its PoW passes
            setup
                .handlers
                .check_min_block_difficulty(&setup.on_tip(recent), &peer)
                .await
                .unwrap();
            assert!(setup.factory.has_vm(&recent));
            setup
                .handlers
                .check_min_block_difficulty(&setup.of_unknown_ancestry(recent), &peer)
                .await
                .unwrap();
            assert_eq!(setup.builds(), 1);
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS);

            let err = setup
                .handlers
                .check_min_block_difficulty(&setup.of_unknown_ancestry(old), &peer)
                .await
                .unwrap_err();
            assert_dropped_without_ban(&err);
            assert_eq!(setup.builds(), 1);
            setup
                .handlers
                .check_min_block_difficulty(&setup.on_tip(old), &peer)
                .await
                .unwrap();
            assert_eq!(setup.builds(), 2);
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS - 1);
        }

        /// A recent seed whose VM is not cached spends no check, but is still built outside the cache: a block under
        /// it that fails its PoW is banned for it and evicts nothing
        #[tokio::test]
        async fn failed_pow_under_an_uncached_recent_seed_evicts_nothing() {
            let recent = [1u8; 32];
            let setup = setup(unreachable(), 2, &[(recent, TIP)]);
            let cached = [[100u8; 32], [101u8; 32]];
            for key in &cached {
                setup.factory.create(key, None, None).unwrap();
            }
            let prefilled = setup.builds();
            let peer = NodeId::default();

            let err = setup
                .handlers
                .check_min_block_difficulty(&setup.on_tip(recent), &peer)
                .await
                .unwrap_err();

            assert!(
                matches!(
                    err,
                    CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::ProofOfWorkError(
                        PowError::AchievedDifficultyBelowMin { .. }
                    ))
                ),
                "{err:?}"
            );
            assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
            assert!(!setup.factory.has_vm(&recent));
            assert!(cached.iter().all(|key| setup.factory.has_vm(key)));
            assert_eq!(setup.factory.get_count().unwrap(), 2);
            assert_eq!(setup.builds(), prefilled + 1);
            assert_eq!(setup.checks_left(&peer), UNKNOWN_ANCESTRY_RANDOMX_CHECKS);
        }

        /// Merge mined blocks under unknown keys and Tari RandomX blocks of unknown ancestry draw on one budget per
        /// peer, and a peer out of checks has its next unknown-key block dropped unhashed
        #[tokio::test]
        async fn both_randomx_algorithms_share_the_budget() {
            let setup = setup(reachable(), 2, &[]);
            let peer = NodeId::from_key(&vec![1u8; 32]);
            let other_peer = NodeId::from_key(&vec![2u8; 32]);
            let tari_rx_block = || randomx_block_of_unknown_ancestry(TIP + 1);

            setup
                .handlers
                .check_min_block_difficulty(&setup.on_tip([1; 32]), &peer)
                .await
                .unwrap();
            for _ in 1..UNKNOWN_ANCESTRY_RANDOMX_CHECKS {
                setup
                    .handlers
                    .check_min_block_difficulty(&tari_rx_block(), &peer)
                    .await
                    .unwrap();
            }
            let builds = setup.builds();
            let err = setup
                .handlers
                .check_min_block_difficulty(&tari_rx_block(), &peer)
                .await
                .unwrap_err();
            assert_dropped_without_ban(&err);
            assert_eq!(setup.builds(), builds);

            for _ in 0..UNKNOWN_ANCESTRY_RANDOMX_CHECKS {
                setup
                    .handlers
                    .check_min_block_difficulty(&tari_rx_block(), &other_peer)
                    .await
                    .unwrap();
            }
            let builds = setup.builds();
            let err = setup
                .handlers
                .check_min_block_difficulty(&setup.on_tip([2; 32]), &other_peer)
                .await
                .unwrap_err();
            assert_dropped_without_ban(&err);
            assert_eq!(setup.builds(), builds);
        }
    }

    /// A Tari RandomX block on a parent we hold, whose claimed height does not follow it, would pick its RandomX key by
    /// that height, so it is rejected, with a ban, before it is hashed
    #[tokio::test]
    async fn a_randomx_block_on_a_held_parent_at_the_wrong_height_is_rejected_unhashed() {
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tari_transaction_components::{BanPeriod, aggregated_body::AggregateBody, tari_proof_of_work::ProofOfWork};
        use tari_utilities::epoch_time::EpochTime;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            test_helpers::{blockchain::create_new_blockchain, create_chain_header, create_consensus_rules},
            validation::mocks::MockValidator,
        };

        // Our chain reaches 2200, so a block on it uses the key at 2048 while one claiming height 1000 would use the
        // key at 0. LocalNet's minimum Tari RandomX difficulty is the lowest there is, so every block that is
        // hashed passes.
        let db = create_new_blockchain();
        let mut main_chain = vec![db.fetch_chain_header(0).unwrap()];
        while main_chain.len() <= 2200 {
            let prev = main_chain.last().unwrap();
            let mut header = BlockHeader::from_previous(prev.header());
            header.timestamp = prev.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
            // The MMR size indexes need a unique key per header
            header.kernel_mmr_size += 1;
            header.output_smt_size += 1;
            main_chain.push(create_chain_header(header, prev.accumulated_data()));
        }
        db.insert_valid_headers(main_chain[1..].to_vec()).unwrap();
        let rules = create_consensus_rules();
        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (block_event_sender, _) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            db.into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );
        let mut header = BlockHeader::from_previous(main_chain[2200].header());
        header.timestamp = main_chain[2200]
            .header()
            .timestamp
            .checked_add(EpochTime::from(120))
            .unwrap();
        header.pow = ProofOfWork::new(PowAlgorithm::RandomXT);
        let peer = NodeId::default();

        let on_tip = NewBlock::from(&Block::new(header.clone(), AggregateBody::empty()));
        handlers.check_min_block_difficulty(&on_tip, &peer).await.unwrap();

        header.height = 1000;
        let low = NewBlock::from(&Block::new(header, AggregateBody::empty()));
        let err = handlers.check_min_block_difficulty(&low, &peer).await.unwrap_err();
        assert!(
            matches!(
                err,
                CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::InvalidHeight {
                    expected: 2201,
                    actual: 1000
                })
            ),
            "{err:?}"
        );
        assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
    }

    /// A Tari RandomX block of unknown ancestry whose key is older than the one a block on our tip uses is dropped
    /// unhashed, without a ban and without using the peer's budget. Blocks in our tip's key epoch, or the next one when
    /// its key block is already on our chain, are still checked.
    #[tokio::test]
    async fn a_randomx_block_of_unknown_ancestry_with_an_old_key_is_dropped_unhashed() {
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tari_transaction_components::{aggregated_body::AggregateBody, tari_proof_of_work::ProofOfWork};
        use tari_utilities::epoch_time::EpochTime;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            test_helpers::{blockchain::create_new_blockchain, create_chain_header, create_consensus_rules},
            validation::mocks::MockValidator,
        };

        // Our tip is at 4150, whose next block uses the key at 2048; the key block of the next epoch, 4096, is ours
        // too. LocalNet's minimum Tari RandomX difficulty is the lowest there is, so every block that is hashed
        // passes.
        let db = create_new_blockchain();
        let mut main_chain = vec![db.fetch_chain_header(0).unwrap()];
        while main_chain.len() <= 4150 {
            let prev = main_chain.last().unwrap();
            let mut header = BlockHeader::from_previous(prev.header());
            header.timestamp = prev.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
            // The MMR size indexes need a unique key per header
            header.kernel_mmr_size += 1;
            header.output_smt_size += 1;
            main_chain.push(create_chain_header(header, prev.accumulated_data()));
        }
        db.insert_valid_headers(main_chain[1..].to_vec()).unwrap();
        let rules = create_consensus_rules();
        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (block_event_sender, _) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            db.into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );
        let unknown_at = |height: u64| {
            let mut header = BlockHeader::from_previous(main_chain[2000].header());
            header.height = height;
            header.prev_hash = FixedHash::from([7u8; 32]);
            header.pow = ProofOfWork::new(PowAlgorithm::RandomXT);
            NewBlock::from(&Block::new(header, AggregateBody::empty()))
        };
        assert_eq!(tari_rx_vm_key_height(2000), 0);
        assert_eq!(tari_rx_vm_key_height(4151), 2048);
        assert_eq!(tari_rx_vm_key_height(4170), 4096);
        let peer = NodeId::from_key(&vec![1u8; 32]);

        for _ in 0..=UNKNOWN_ANCESTRY_RANDOMX_CHECKS {
            let err = handlers
                .check_min_block_difficulty(&unknown_at(2000), &peer)
                .await
                .unwrap_err();
            assert!(matches!(err, CommsInterfaceError::UnknownRandomXKey { .. }), "{err:?}");
            assert!(err.get_ban_reason().is_none());
        }
        // The whole budget is still there
        for height in [4151, 4151, 4170, 4170] {
            handlers
                .check_min_block_difficulty(&unknown_at(height), &peer)
                .await
                .unwrap();
        }
        let err = handlers
            .check_min_block_difficulty(&unknown_at(4151), &peer)
            .await
            .unwrap_err();
        assert!(matches!(err, CommsInterfaceError::UnknownRandomXKey { .. }), "{err:?}");
    }

    /// Handlers on a database whose chain is headers up to `tip`, with LocalNet's minimum Tari RandomX difficulty, the
    /// lowest there is, so every block that is hashed passes. Returns the chain's headers too.
    fn handlers_on_a_header_chain(
        tip: u64,
    ) -> (
        InboundNodeCommsHandlers<crate::test_helpers::blockchain::TempDatabase>,
        Vec<tari_node_components::blocks::ChainHeader>,
        AsyncBlockchainDb<crate::test_helpers::blockchain::TempDatabase>,
    ) {
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tari_utilities::epoch_time::EpochTime;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            test_helpers::{blockchain::create_new_blockchain, create_chain_header, create_consensus_rules},
            validation::mocks::MockValidator,
        };

        let db = create_new_blockchain();
        let mut chain = vec![db.fetch_chain_header(0).unwrap()];
        while chain.len() as u64 <= tip {
            let prev = chain.last().unwrap();
            let mut header = BlockHeader::from_previous(prev.header());
            header.timestamp = prev.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
            // The MMR size indexes need a unique key per header
            header.kernel_mmr_size = header.kernel_mmr_size.saturating_add(1);
            header.output_smt_size = header.output_smt_size.saturating_add(1);
            chain.push(create_chain_header(header, prev.accumulated_data()));
        }
        db.insert_valid_headers(chain[1..].to_vec()).unwrap();
        let db = AsyncBlockchainDb::from(db);
        let rules = create_consensus_rules();
        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (block_event_sender, _) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            db.clone(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );
        (handlers, chain, db)
    }

    /// A Tari RandomX block on `parent`, claiming `height`
    fn randomx_block_on(parent: &BlockHeader, height: u64) -> NewBlock {
        use tari_transaction_components::{aggregated_body::AggregateBody, tari_proof_of_work::ProofOfWork};

        let mut header = BlockHeader::from_previous(parent);
        header.height = height;
        header.pow = ProofOfWork::new(PowAlgorithm::RandomXT);
        NewBlock::from(&Block::new(header, AggregateBody::empty()))
    }

    /// A Tari RandomX block whose ancestry we do not hold, claiming `height`
    fn randomx_block_of_unknown_ancestry(height: u64) -> NewBlock {
        let mut block = randomx_block_on(&BlockHeader::new(0), height);
        block.header.prev_hash = FixedHash::from([7u8; 32]);
        block
    }

    /// Asserts that `peer` has all of its checks of unknown-ancestry blocks, keyed at our tip's key height by `height`
    async fn assert_whole_budget(
        handlers: &InboundNodeCommsHandlers<crate::test_helpers::blockchain::TempDatabase>,
        peer: &NodeId,
        height: u64,
    ) {
        for _ in 0..UNKNOWN_ANCESTRY_RANDOMX_CHECKS {
            handlers
                .check_min_block_difficulty(&randomx_block_of_unknown_ancestry(height), peer)
                .await
                .unwrap();
        }
        let err = handlers
            .check_min_block_difficulty(&randomx_block_of_unknown_ancestry(height), peer)
            .await
            .unwrap_err();
        assert!(matches!(err, CommsInterfaceError::UnknownRandomXKey { .. }), "{err:?}");
    }

    /// A block whose height does not follow its held parent is rejected at the parent, before the rest of its ancestry
    /// is walked: here the parent P is an orphan whose own parent we do not hold, which the walk would only have found
    /// further down
    #[tokio::test]
    async fn a_randomx_block_at_the_wrong_height_is_rejected_at_its_held_parent() {
        use tari_transaction_components::{BanPeriod, aggregated_body::AggregateBody};

        use crate::{chain_storage::DbTransaction, test_helpers::create_chain_header};

        let (handlers, chain, db) = handlers_on_a_header_chain(200);
        let mut header = BlockHeader::from_previous(chain[149].header());
        header.prev_hash = FixedHash::from([9u8; 32]);
        let p = create_chain_header(header, chain[149].accumulated_data());
        let block = Block::new(p.header().clone(), AggregateBody::empty());
        let block = ChainBlock::try_construct(Arc::new(block), p.accumulated_data().clone()).unwrap();
        let mut txn = DbTransaction::new();
        txn.insert_chained_orphan(Arc::new(block));
        db.write(txn).await.unwrap();
        let peer = NodeId::default();

        let err = handlers
            .check_min_block_difficulty(&randomx_block_on(p.header(), 100), &peer)
            .await
            .unwrap_err();

        assert!(
            matches!(
                err,
                CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::InvalidHeight {
                    expected: 151,
                    actual: 100
                })
            ),
            "{err:?}"
        );
        assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
        // At the right height the walk does go down, finds the ancestry is not held, and checks it as such
        handlers
            .check_min_block_difficulty(&randomx_block_on(p.header(), 151), &peer)
            .await
            .unwrap();
    }

    /// A block keyed above our tip is dropped unhashed, without a ban, without walking its ancestry and without using
    /// the peer's budget, whether or not we hold its parent
    #[tokio::test]
    async fn a_randomx_block_keyed_above_our_tip_is_dropped_unhashed() {
        let (handlers, chain, _) = handlers_on_a_header_chain(10);
        let peer = NodeId::default();
        assert_eq!(tari_rx_vm_key_height(5000), 4096);

        for block in [
            randomx_block_of_unknown_ancestry(5000),
            randomx_block_on(chain[10].header(), 5000),
        ] {
            let err = handlers.check_min_block_difficulty(&block, &peer).await.unwrap_err();
            assert!(matches!(err, CommsInterfaceError::UnknownRandomXKey { .. }), "{err:?}");
            assert!(err.get_ban_reason().is_none());
        }
        assert_whole_budget(&handlers, &peer, 11).await;
    }

    /// A block on a held parent keyed more than one epoch before our tip's key is dropped unhashed, without a ban; one
    /// keyed a single epoch before, as an honest fork at an epoch boundary is, is still checked
    #[tokio::test]
    async fn a_randomx_block_on_a_held_parent_two_epochs_behind_is_dropped_unhashed() {
        let (handlers, chain, _) = handlers_on_a_header_chain(4200);
        let peer = NodeId::default();
        assert_eq!(tari_rx_vm_key_height(4201), 4096);
        assert_eq!(tari_rx_vm_key_height(1001), 0);
        assert_eq!(tari_rx_vm_key_height(2200), 2048);

        let err = handlers
            .check_min_block_difficulty(&randomx_block_on(chain[1000].header(), 1001), &peer)
            .await
            .unwrap_err();
        assert!(matches!(err, CommsInterfaceError::UnknownRandomXKey { .. }), "{err:?}");
        assert!(err.get_ban_reason().is_none());

        handlers
            .check_min_block_difficulty(&randomx_block_on(chain[2199].header(), 2200), &peer)
            .await
            .unwrap();
        assert_whole_budget(&handlers, &peer, 4200).await;
    }

    /// A block on a held parent keyed more than one epoch before our tip is dropped at the parent, before the rest of
    /// its ancestry is walked. Here the parent P is an orphan whose own parent we do not hold: had the walk gone on, it
    /// would have found the ancestry not held and dropped the block for that instead.
    #[tokio::test]
    async fn a_randomx_block_two_epochs_behind_is_dropped_at_its_held_parent() {
        use tari_transaction_components::aggregated_body::AggregateBody;

        use crate::{chain_storage::DbTransaction, test_helpers::create_chain_header};

        let (handlers, chain, db) = handlers_on_a_header_chain(4200);
        let mut header = BlockHeader::from_previous(chain[999].header());
        header.prev_hash = FixedHash::from([9u8; 32]);
        let p = create_chain_header(header, chain[999].accumulated_data());
        let block = Block::new(p.header().clone(), AggregateBody::empty());
        let block = ChainBlock::try_construct(Arc::new(block), p.accumulated_data().clone()).unwrap();
        let mut txn = DbTransaction::new();
        txn.insert_chained_orphan(Arc::new(block));
        db.write(txn).await.unwrap();
        let peer = NodeId::default();

        let err = handlers
            .check_min_block_difficulty(&randomx_block_on(p.header(), 1001), &peer)
            .await
            .unwrap_err();

        let CommsInterfaceError::UnknownRandomXKey { details, .. } = &err else {
            panic!("expected UnknownRandomXKey, got {err:?}");
        };
        assert!(details.contains("more than an epoch older"), "{details}");
        assert!(err.get_ban_reason().is_none());
        handlers
            .check_min_block_difficulty(&randomx_block_on(chain[2199].header(), 2200), &peer)
            .await
            .unwrap();
        assert_whole_budget(&handlers, &peer, 4200).await;
    }

    /// A peer gets one check back every refill interval, up to the burst, and a peer whose budget is full again is
    /// forgotten
    #[test]
    fn unknown_ancestry_randomx_checks_refill_over_time() {
        let mut checks = UnknownAncestryRandomXChecks::default();
        let peer = NodeId::from_key(&vec![1u8; 32]);
        let start = Instant::now();
        for _ in 0..UNKNOWN_ANCESTRY_RANDOMX_CHECKS {
            assert!(checks.try_take(&peer, start));
        }
        assert!(!checks.try_take(&peer, start));

        let one_refill = start.checked_add(UNKNOWN_ANCESTRY_RANDOMX_CHECK_REFILL).unwrap();
        assert!(checks.try_take(&peer, one_refill));
        assert!(!checks.try_take(&peer, one_refill));

        let full_again = one_refill
            .checked_add(UNKNOWN_ANCESTRY_RANDOMX_CHECK_REFILL * UNKNOWN_ANCESTRY_RANDOMX_CHECKS)
            .unwrap();
        let other_peer = NodeId::from_key(&vec![2u8; 32]);
        assert!(checks.try_take(&other_peer, full_again));
        assert!(!checks.by_peer.contains_key(&peer));
    }

    fn create_tx(key_manager: &KeyManager) -> Arc<Transaction> {
        Arc::new(
            tx!(MicroMinotari(100_000), fee: MicroMinotari(5), inputs: 1, outputs: 1, key_manager)
                .expect("Failed to get tx")
                .0,
        )
    }

    fn excess_sig(tx: &Transaction) -> PrivateKey {
        tx.body.kernels()[0].excess_sig.get_signature().clone()
    }

    #[test]
    fn orphans_are_served_hydrated_unless_that_does_not_fit_the_messaging_frame() {
        use prost::Message;
        use tari_transaction_components::aggregated_body::AggregateBody;

        use crate::proto::{self, base_node::base_node_service_response::Response as ProtoNodeCommsResponse};

        // A block of real transactions, with hydrated inputs
        let key_manager = KeyManager::new_random().unwrap();
        let (mut inputs, mut outputs, mut kernels) = (vec![], vec![], vec![]);
        for _ in 0..3 {
            let tx = tx!(MicroMinotari(100_000), fee: MicroMinotari(5), inputs: 2, outputs: 3, &key_manager)
                .unwrap()
                .0;
            inputs.extend(tx.body.inputs().iter().cloned());
            outputs.extend(tx.body.outputs().iter().cloned());
            kernels.extend(tx.body.kernels().iter().cloned());
        }
        let block = Block::new(
            BlockHeader::new(0),
            AggregateBody::new_unsorted(inputs, outputs, kernels),
        );
        assert!(block.body.inputs().iter().all(|input| !input.is_compact()));

        // The bound really bounds the response that goes on the wire
        let bound = block_response_size_bound(&block).unwrap();
        let response_bytes = proto::base_node::BaseNodeServiceResponse {
            request_key: u64::MAX,
            response: Some(ProtoNodeCommsResponse::BlockResponse(
                Some(block.clone()).try_into().unwrap(),
            )),
            is_synced: true,
        }
        .encoded_len();
        assert!(response_bytes <= bound, "{response_bytes} > {bound}");

        // Fits, with room for the DHT envelope: served as stored
        let frame = bound + DHT_ENVELOPE_ALLOWANCE;
        let served = orphan_block_to_serve(block.clone(), frame);
        assert!(served.body.inputs().iter().all(|input| !input.is_compact()));

        // One byte short: served compact
        let served = orphan_block_to_serve(block.clone(), frame - 1);
        assert!(served.body.inputs().iter().all(|input| input.is_compact()));
        assert_eq!(served, block.to_compact());
    }

    /// A transaction with the kernels of `txs`, and no inputs or outputs
    fn with_kernels_of(txs: &[&Arc<Transaction>]) -> Arc<Transaction> {
        Arc::new(Transaction::new(
            vec![],
            vec![],
            txs.iter().flat_map(|tx| tx.body.kernels().clone()).collect(),
            Default::default(),
            Default::default(),
        ))
    }

    /// 100 bytes per kernel
    fn per_kernel_bound(tx: &Transaction) -> Option<usize> {
        Some(tx.body.kernels().len().saturating_mul(100))
    }

    #[test]
    fn a_mempool_reply_within_its_budget_is_kept_whole() {
        let key_manager = KeyManager::new_random().unwrap();
        let txs = (0..3).map(|_| create_tx(&key_manager)).collect::<Vec<_>>();
        let missing = excess_sig(&create_tx(&key_manager));
        for budget in [1000, 300] {
            let (kept, not_found) = fit_mempool_reply(txs.clone(), vec![missing.clone()], budget, per_kernel_bound);
            assert_eq!(kept, txs);
            assert_eq!(not_found, vec![missing.clone()]);
        }
    }

    #[test]
    fn a_mempool_reply_over_its_budget_stops_at_the_first_transaction_that_does_not_fit() {
        let key_manager = KeyManager::new_random().unwrap();
        let (t1, t2, a, b, t4) = (
            create_tx(&key_manager),
            create_tx(&key_manager),
            create_tx(&key_manager),
            create_tx(&key_manager),
            create_tx(&key_manager),
        );
        let t3 = with_kernels_of(&[&a, &b]);
        let missing = excess_sig(&create_tx(&key_manager));
        // t3 (200) takes the total over 350; t4 (100) would fit after t1 and t2, but is left out too
        let (kept, not_found) = fit_mempool_reply(
            vec![t1.clone(), t2.clone(), t3, t4.clone()],
            vec![missing.clone()],
            350,
            per_kernel_bound,
        );
        assert_eq!(kept, vec![t1, t2]);
        assert_eq!(not_found, vec![
            missing,
            excess_sig(&a),
            excess_sig(&b),
            excess_sig(&t4)
        ]);
    }

    #[test]
    fn a_single_transaction_larger_than_the_mempool_reply_budget_is_left_out() {
        let key_manager = KeyManager::new_random().unwrap();
        let (a, b) = (create_tx(&key_manager), create_tx(&key_manager));
        let (kept, not_found) = fit_mempool_reply(vec![with_kernels_of(&[&a, &b])], vec![], 150, per_kernel_bound);
        assert!(kept.is_empty());
        assert_eq!(not_found, vec![excess_sig(&a), excess_sig(&b)]);
    }

    #[test]
    fn a_transaction_whose_size_is_unknown_does_not_fit_the_mempool_reply() {
        let key_manager = KeyManager::new_random().unwrap();
        let txs = (0..3).map(|_| create_tx(&key_manager)).collect::<Vec<_>>();
        let unknown = excess_sig(&txs[1]);
        let (kept, not_found) = fit_mempool_reply(txs.clone(), vec![], usize::MAX, |tx| {
            (excess_sig(tx) != unknown).then_some(1)
        });
        assert_eq!(kept, vec![txs[0].clone()]);
        assert_eq!(not_found, vec![excess_sig(&txs[1]), excess_sig(&txs[2])]);
    }

    #[test]
    fn the_transaction_size_bound_covers_its_protobuf_encoding() {
        use prost::Message;

        let key_manager = KeyManager::new_random().unwrap();
        let simple = create_tx(&key_manager);
        let many_inputs = Arc::new(
            tx!(MicroMinotari(1_000_000), fee: MicroMinotari(5), inputs: 12, outputs: 1, &key_manager)
                .unwrap()
                .0,
        );
        let parts = (0..3)
            .map(|_| {
                tx!(MicroMinotari(100_000), fee: MicroMinotari(5), inputs: 2, outputs: 3, &key_manager)
                    .unwrap()
                    .0
            })
            .collect::<Vec<_>>();
        let aggregate = Arc::new(Transaction::new(
            parts.iter().flat_map(|tx| tx.body.inputs().clone()).collect(),
            parts.iter().flat_map(|tx| tx.body.outputs().clone()).collect(),
            parts.iter().flat_map(|tx| tx.body.kernels().clone()).collect(),
            Default::default(),
            Default::default(),
        ));
        assert!(aggregate.body.kernels().len() > 1);
        for tx in [simple, many_inputs, aggregate] {
            // The inputs are hydrated, as in the mempool
            assert!(tx.body.inputs().iter().all(|input| !input.is_compact()));
            let bound = transaction_response_size_bound(&tx).unwrap();
            let encoded = crate::proto::types::Transaction::try_from(tx).unwrap().encoded_len();
            assert!(encoded <= bound, "{encoded} > {bound}");
        }
    }

    /// The encoded size of the base node service response carrying `response`
    fn encoded_response_len(response: FetchMempoolTransactionsResponse) -> usize {
        use prost::Message;

        crate::proto::base_node::BaseNodeServiceResponse {
            request_key: u64::MAX,
            response: Some(
                NodeCommsResponse::FetchMempoolTransactionsByExcessSigsResponse(response)
                    .try_into()
                    .unwrap(),
            ),
            is_synced: true,
        }
        .encoded_len()
    }

    #[test]
    fn a_full_mempool_reply_with_the_largest_not_found_list_fits_the_messaging_frame() {
        use tari_crypto::keys::SecretKey;

        let key_manager = KeyManager::new_random().unwrap();
        let tx = create_tx(&key_manager);
        let count = MEMPOOL_REPLY_BUDGET / transaction_response_size_bound(&tx).unwrap() + 1;
        let (transactions, _) = fit_mempool_reply(
            vec![tx; count],
            vec![],
            MEMPOOL_REPLY_BUDGET - MAX_EXCESS_SIGS_PER_REQUEST * NOT_FOUND_SIG_BOUND,
            transaction_response_size_bound,
        );
        assert!(transactions.len() < count);
        let not_found = (0..MAX_EXCESS_SIGS_PER_REQUEST)
            .map(|_| PrivateKey::random(&mut rand::rng()))
            .collect();
        let bytes = encoded_response_len(FetchMempoolTransactionsResponse {
            transactions,
            not_found,
        });
        assert!(
            bytes + DHT_ENVELOPE_ALLOWANCE <= MAX_FRAME_LENGTH,
            "{bytes} + {DHT_ENVELOPE_ALLOWANCE} > {MAX_FRAME_LENGTH}"
        );
    }

    #[tokio::test]
    async fn the_mempool_transactions_reply_is_trimmed_to_the_messaging_frame() {
        use tari_common_types::types::{CompressedCommitment, CompressedSignature};
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_crypto::keys::SecretKey;
        use tari_service_framework::reply_channel;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            mempool::{MempoolConfig, TxStorageResponse},
            test_helpers::{blockchain::create_new_blockchain, create_consensus_rules, new_public_key},
            validation::mocks::MockValidator,
        };

        let rules = create_consensus_rules();
        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        // Three transactions, each padded with cheap kernels to over a third of the budget
        let key_manager = KeyManager::new_random().unwrap();
        let mut transactions = vec![];
        for _ in 0..3 {
            let base = create_tx(&key_manager);
            let template = base.body.kernels()[0].clone();
            let mut kernels = vec![template.clone()];
            kernels.extend((0..2500).map(|_| {
                let mut kernel = template.clone();
                kernel.excess = CompressedCommitment::from_compressed_key(new_public_key());
                kernel.excess_sig = CompressedSignature::new(
                    kernel.excess_sig.get_compressed_public_nonce().clone(),
                    PrivateKey::random(&mut rand::rng()),
                );
                kernel
            }));
            let tx = Arc::new(Transaction::new(
                base.body.inputs().clone(),
                base.body.outputs().clone(),
                kernels,
                base.offset.clone(),
                base.script_offset.clone(),
            ));
            assert_eq!(
                mempool.insert(tx.clone()).await.unwrap(),
                TxStorageResponse::UnconfirmedPool
            );
            transactions.push(tx);
        }
        let excess_sigs = transactions
            .iter()
            .flat_map(|tx| tx.body.kernels().iter().map(|k| k.excess_sig.get_signature().clone()))
            .collect::<Vec<_>>();
        let budget = MEMPOOL_REPLY_BUDGET - excess_sigs.len() * NOT_FOUND_SIG_BOUND;
        let total = transactions
            .iter()
            .map(|tx| transaction_response_size_bound(tx).unwrap())
            .sum::<usize>();
        assert!(total > budget);

        let (block_event_sender, _) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            create_new_blockchain().into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );
        let response = handlers
            .handle_request(NodeCommsRequest::FetchMempoolTransactionsByExcessSigs { excess_sigs })
            .await
            .unwrap();
        let NodeCommsResponse::FetchMempoolTransactionsByExcessSigsResponse(response) = response else {
            panic!("unexpected response {response}");
        };
        assert!(!response.transactions.is_empty());
        assert!(response.transactions.len() < transactions.len());
        assert!(!response.not_found.is_empty());
        let bytes = encoded_response_len(response);
        assert!(
            bytes + DHT_ENVELOPE_ALLOWANCE <= MAX_FRAME_LENGTH,
            "{bytes} + {DHT_ENVELOPE_ALLOWANCE} > {MAX_FRAME_LENGTH}"
        );
    }

    #[test]
    fn only_requested_transactions_are_retained() {
        let key_manager = KeyManager::new_random().unwrap();
        let requested1 = create_tx(&key_manager);
        let requested2 = create_tx(&key_manager);
        let unrequested = create_tx(&key_manager);
        // A transaction carrying a requested kernel alongside an unrequested one
        let mixed = Arc::new(Transaction::new(
            vec![],
            vec![],
            vec![
                requested1.body.kernels()[0].clone(),
                unrequested.body.kernels()[0].clone(),
            ],
            Default::default(),
            Default::default(),
        ));
        // A transaction with no kernels at all
        let empty = Arc::new(Transaction::new(
            vec![],
            vec![],
            vec![],
            Default::default(),
            Default::default(),
        ));
        let requested = [excess_sig(&requested1), excess_sig(&requested2)]
            .into_iter()
            .collect::<HashSet<_>>();

        let (retained, dropped) = retain_requested_transactions(
            vec![requested1.clone(), unrequested, requested2.clone(), mixed, empty],
            &requested,
        );
        assert_eq!(retained, vec![requested1.clone(), requested2.clone()]);
        assert_eq!(dropped, 3);

        // Nothing to drop
        let (retained, dropped) =
            retain_requested_transactions(vec![requested1.clone(), requested2.clone()], &requested);
        assert_eq!(retained, vec![requested1, requested2]);
        assert_eq!(dropped, 0);

        // Nothing requested
        let (retained, dropped) = retain_requested_transactions(vec![create_tx(&key_manager)], &HashSet::new());
        assert!(retained.is_empty());
        assert_eq!(dropped, 1);
    }

    #[tokio::test]
    async fn a_block_refused_while_syncing_publishes_no_add_block_errored() {
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            test_helpers::{blockchain::create_new_blockchain, create_consensus_rules},
            validation::mocks::MockValidator,
        };

        let db = create_new_blockchain();
        let block = db.fetch_block(0, false).unwrap().into_block();
        db.set_disable_add_block_flag();
        let rules = create_consensus_rules();
        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (block_event_sender, mut block_events) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let mut handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            db.into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );

        let result = handlers.handle_block(block, None).await;
        assert!(matches!(
            result,
            Err(CommsInterfaceError::ChainStorageError(
                ChainStorageError::AddBlockOperationLocked
            ))
        ));
        // No event, so the mempool is left untouched (no eviction and re-validation)
        assert!(block_events.try_recv().is_err());
    }

    type TempDb = crate::chain_storage::BlockchainDatabase<crate::test_helpers::blockchain::TempDatabase>;

    /// Relays a block on top of the genesis block to a node with the real header validator, so that the future time
    /// limit is checked. `timestamp` picks the block's timestamp from the consensus constants. Returns the error the
    /// block is refused with, the database and the block hash.
    async fn relay_block_with_timestamp(
        timestamp: impl FnOnce(&ConsensusConstants) -> u64,
    ) -> (CommsInterfaceError, TempDb, BlockHash) {
        let (mut handlers, db, block) = node_and_block_with_timestamp(timestamp);
        let block_hash = block.hash();
        let err = handlers.handle_block(block, Some(NodeId::default())).await.unwrap_err();
        (err, db, block_hash)
    }

    /// A node with the real header validator, and a block on top of its genesis block whose timestamp `timestamp`
    /// picks from the consensus constants.
    fn node_and_block_with_timestamp(
        timestamp: impl FnOnce(&ConsensusConstants) -> u64,
    ) -> (
        InboundNodeCommsHandlers<crate::test_helpers::blockchain::TempDatabase>,
        TempDb,
        Block,
    ) {
        node_with_rules_and_block_with_timestamp(crate::test_helpers::create_consensus_rules(), timestamp)
    }

    /// As [`node_and_block_with_timestamp`], for a node with the consensus rules `rules`
    fn node_with_rules_and_block_with_timestamp(
        rules: BaseNodeConsensusManager,
        timestamp: impl FnOnce(&ConsensusConstants) -> u64,
    ) -> (
        InboundNodeCommsHandlers<crate::test_helpers::blockchain::TempDatabase>,
        TempDb,
        Block,
    ) {
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            chain_storage::Validators,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            test_helpers::{
                BlockSpec,
                blockchain::{create_chained_blocks, create_store_with_consensus_and_validators},
            },
            validation::{DifficultyCalculator, header::HeaderFullValidator, mocks::MockValidator},
        };

        let validators = Validators::new(
            MockValidator::new(true),
            HeaderFullValidator::new(
                rules.clone(),
                DifficultyCalculator::new(rules.clone(), Default::default()),
            ),
            MockValidator::new(true),
        );
        let db = create_store_with_consensus_and_validators(rules.clone(), validators);
        let genesis = db
            .fetch_block(0, true)
            .unwrap()
            .try_into_chain_block()
            .map(Arc::new)
            .unwrap();
        // The block time is counted from the parent, which is the genesis block
        let block_time = timestamp(rules.consensus_constants(1))
            .checked_sub(genesis.header().timestamp.as_u64())
            .unwrap();
        let (_, blocks) = create_chained_blocks(
            &db,
            vec![
                BlockSpec::builder()
                    .with_name("1->GB")
                    .with_block_time(block_time)
                    .finish(),
            ],
            genesis,
        );
        let block = blocks.get("1").unwrap().block().clone();

        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (block_event_sender, _block_events) = broadcast::channel(50);
        let (request_sender, _) = reply_channel::unbounded();
        let (block_sender, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let handlers = InboundNodeCommsHandlers::new(
            block_event_sender,
            db.clone().into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(request_sender, block_sender),
            connectivity,
            RandomXFactory::new(1),
        );
        (handlers, db, block)
    }

    /// A block that was refused for the future time limit is not stored or recorded as bad. A peer that sends it
    /// again gets a short ban, and neither that copy nor one from another peer is validated again.
    #[tokio::test]
    async fn a_block_refused_for_the_future_time_limit_is_a_short_ban_when_sent_again() {
        use tari_transaction_components::BanPeriod;

        let (mut handlers, db, block) = node_and_block_with_timestamp(|constants| {
            let ftl = constants.ftl().as_u64();
            ftl + (constants.ftl_clock_skew_limit().as_u64() - ftl) / 2
        });
        let block_hash = block.hash();
        let peer = NodeId::from_key(&vec![1u8; 32]);
        let other_peer = NodeId::from_key(&vec![2u8; 32]);
        let mut block_events = handlers.block_event_sender.subscribe();

        // The first copy is validated and refused without a ban
        let err = handlers
            .handle_new_block_message(NewBlock::from(&block), peer.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CommsInterfaceError::BlockBeyondFutureTimeLimit { hash } if hash == block_hash),
            "{err:?}"
        );
        assert!(err.get_ban_reason().is_none(), "{err:?}");
        assert!(matches!(
            *block_events.try_recv().unwrap(),
            BlockEvent::AddBlockValidationFailed { .. }
        ));

        // The same peer sends it again
        let err = handlers
            .handle_new_block_message(NewBlock::from(&block), peer.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(err, CommsInterfaceError::BlockBeyondFutureTimeLimitResent { hash } if hash == block_hash),
            "{err:?}"
        );
        assert_eq!(
            err.get_ban_reason().map(|r| r.ban_duration),
            Some(BanPeriod::Short),
            "{err:?}"
        );

        // Another peer relays it for the first time, and then again
        let err = handlers
            .handle_new_block_message(NewBlock::from(&block), other_peer.clone())
            .await
            .unwrap_err();
        assert!(err.get_ban_reason().is_none(), "{err:?}");
        let err = handlers
            .handle_new_block_message(NewBlock::from(&block), other_peer)
            .await
            .unwrap_err();
        assert_eq!(
            err.get_ban_reason().map(|r| r.ban_duration),
            Some(BanPeriod::Short),
            "{err:?}"
        );

        // None of the three later copies reached `add_block`
        assert!(block_events.try_recv().is_err());
        assert_eq!(db.get_height().unwrap(), 0);
        assert!(!db.bad_block_exists(block_hash).unwrap().0);
    }

    /// While as many refused blocks are held as fit, none of them is forgotten to make room, so a peer cannot have two
    /// blocks push each other out and be validated again each time. A further block within the margin is dropped
    /// without being validated and without a ban, however often it is sent, but only once its proof of work has been
    /// checked: one below the minimum difficulty keeps the long ban.
    #[tokio::test]
    async fn a_block_beyond_the_future_time_limit_is_dropped_unvalidated_while_no_more_are_remembered() {
        use tari_common::configuration::Network;
        use tari_transaction_components::{
            BanPeriod,
            consensus::{ConsensusConstantsBuilder, consensus_constants::PowAlgorithmConstants},
            tari_proof_of_work::{Difficulty, ProofOfWork},
        };

        // No RandomX hash clears this minimum, so a Tari RandomX header stands in for made-up proof of work
        let unreachable = Difficulty::from_u64(u64::MAX).unwrap();
        let constants = ConsensusConstantsBuilder::new(Network::LocalNet)
            .add_proof_of_work(PowAlgorithm::RandomXT, PowAlgorithmConstants {
                min_difficulty: unreachable,
                max_difficulty: unreachable,
                target_time: 120,
            })
            .build();
        let rules = BaseNodeConsensusManager::builder(Network::LocalNet)
            .add_consensus_constants(constants)
            .build()
            .unwrap();
        let (mut handlers, db, block) = node_with_rules_and_block_with_timestamp(rules, |constants| {
            let ftl = constants.ftl().as_u64();
            ftl + (constants.ftl_clock_skew_limit().as_u64() - ftl) / 2
        });
        assert_ne!(block.header.pow_algo(), PowAlgorithm::RandomXT);
        let block_hash = block.hash();
        let peer = NodeId::from_key(&vec![1u8; 32]);
        let held = |n: usize| FixedHash::from([u8::try_from(n).unwrap().saturating_add(1); 32]);
        {
            let constants = handlers.consensus_manager.consensus_constants(0);
            let ftl = constants.ftl().as_u64();
            let mut refused = handlers.ftl_refused_blocks.lock().unwrap();
            for n in 0..FTL_REFUSED_BLOCKS {
                // All of them come within the limit before `block` does
                refused.record(held(n), block.header.timestamp.as_u64() - 1, Some(&peer), ftl);
            }
        }
        let mut block_events = handlers.block_event_sender.subscribe();

        for _ in 0..3 {
            let err = handlers
                .handle_new_block_message(NewBlock::from(&block), peer.clone())
                .await
                .unwrap_err();
            assert!(
                matches!(err, CommsInterfaceError::BlockBeyondFutureTimeLimit { hash } if hash == block_hash),
                "{err:?}"
            );
            assert!(err.get_ban_reason().is_none(), "{err:?}");
        }

        // The same header with proof of work below the minimum difficulty is not dropped for nothing: its timestamp is
        // within the margin and there is no room for it either, and its sender still gets the long ban
        let mut junk = block.clone();
        junk.header.pow = ProofOfWork::new(PowAlgorithm::RandomXT);
        assert_eq!(junk.header.timestamp, block.header.timestamp);
        for _ in 0..2 {
            let err = handlers
                .handle_new_block_message(NewBlock::from(&junk), peer.clone())
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    CommsInterfaceError::InvalidBlockHeader(BlockHeaderValidationError::ProofOfWorkError(
                        PowError::AchievedDifficultyBelowMin { .. }
                    ))
                ),
                "{err:?}"
            );
            assert_eq!(
                err.get_ban_reason().map(|r| r.ban_duration),
                Some(BanPeriod::Long),
                "{err:?}"
            );
        }

        // No copy reached `add_block`, and every block that was held still is
        assert!(block_events.try_recv().is_err());
        assert_eq!(db.get_height().unwrap(), 0);
        let refused = handlers.ftl_refused_blocks.lock().unwrap();
        assert_eq!(refused.by_hash.len(), FTL_REFUSED_BLOCKS);
        assert!((0..FTL_REFUSED_BLOCKS).all(|n| refused.by_hash.contains_key(&held(n))));
        assert!(!refused.by_hash.contains_key(&block_hash));
    }

    /// A refused block is forgotten once its timestamp is within the limit, and the cache does not grow past its
    /// bounds.
    #[test]
    fn ftl_refused_blocks_expire_and_are_bounded() {
        let peer = NodeId::from_key(&vec![1u8; 32]);
        let hash = |n: usize| FixedHash::from([u8::try_from(n).unwrap(); 32]);
        let mut refused = FtlRefusedBlocks::default();
        refused.record(hash(0), 1_100, Some(&peer), 1_000);
        assert_eq!(refused.resent(&hash(0), &peer, 1_099), Some(FtlResend::BySamePeer));
        assert_eq!(refused.resent(&hash(1), &peer, 1_099), None);
        // There is room for more, so a block that is not held goes on to be validated
        assert!(!refused.no_room_for(1_100, 1_099, 3_099));
        // Within the limit now: it is validated again
        assert_eq!(refused.resent(&hash(0), &peer, 1_100), None);
        assert!(refused.by_hash.is_empty());

        // When full, no block makes room for another
        let timestamp = |n: usize| 2_000 + u64::try_from(n).unwrap();
        for n in 0..=FTL_REFUSED_BLOCKS {
            refused.record(hash(n), timestamp(n), None, 1_000);
        }
        assert_eq!(refused.by_hash.len(), FTL_REFUSED_BLOCKS);
        assert_eq!(refused.resent(&hash(0), &peer, 1_000), Some(FtlResend::ByAnotherPeer));
        let last = FTL_REFUSED_BLOCKS;
        assert!(!refused.by_hash.contains_key(&hash(last)));
        // The block there is no room for is not held, so it is not a resend, however often it is sent. There is no
        // room for it, nor for any other block whose timestamp is within the margin.
        for _ in 0..2 {
            assert_eq!(refused.resent(&hash(last), &peer, 1_000), None);
            assert!(refused.no_room_for(timestamp(last), 1_000, 3_000));
        }
        assert!(refused.no_room_for(3_000, 1_000, 3_000));
        assert_eq!(refused.by_hash.len(), FTL_REFUSED_BLOCKS);
        // One within the limit, or beyond the margin, is not refused for the room: it goes on to be validated
        assert!(!refused.no_room_for(1_000, 1_000, 3_000));
        assert!(!refused.no_room_for(3_001, 1_000, 3_000));
        // Once a held block is within the limit there is room again
        assert!(!refused.no_room_for(timestamp(last), timestamp(0), 3_000));
        assert_eq!(refused.by_hash.len(), FTL_REFUSED_BLOCKS - 1);
        refused.record(hash(last), timestamp(last), Some(&peer), timestamp(0));
        assert_eq!(
            refused.resent(&hash(last), &peer, timestamp(0)),
            Some(FtlResend::BySamePeer)
        );
        // Back to the state the sender bound is tested in
        let mut refused = FtlRefusedBlocks::default();
        refused.record(hash(2), 2_002, None, 1_000);

        // Senders past the bound are not remembered, and the block is still dropped
        let sender = |n: usize| NodeId::from_key(&vec![u8::try_from(n).unwrap().saturating_add(100); 32]);
        for n in 0..=FTL_REFUSED_BLOCK_SENDERS {
            assert_eq!(
                refused.resent(&hash(2), &sender(n), 1_000),
                Some(FtlResend::ByAnotherPeer)
            );
        }
        assert_eq!(
            refused.by_hash.get(&hash(2)).unwrap().senders.len(),
            FTL_REFUSED_BLOCK_SENDERS
        );
        // So a remembered sender is a resend, and the one past the bound is taken for a new sender each time
        assert_eq!(refused.resent(&hash(2), &sender(0), 1_000), Some(FtlResend::BySamePeer));
        assert_eq!(
            refused.resent(&hash(2), &sender(FTL_REFUSED_BLOCK_SENDERS), 1_000),
            Some(FtlResend::ByAnotherPeer)
        );
    }

    /// A relayed block whose timestamp is beyond the future time limit on our clock, by no more than a slow clock can
    /// explain, is refused, and neither the block nor the peer that relayed it is held to it: the same block is within
    /// the limit on a clock that is ahead of ours
    #[tokio::test]
    async fn a_relayed_block_beyond_the_future_time_limit_is_refused_without_a_ban() {
        // Halfway between the limit and the end of the margin
        let (err, db, block_hash) = relay_block_with_timestamp(|constants| {
            let ftl = constants.ftl().as_u64();
            ftl + (constants.ftl_clock_skew_limit().as_u64() - ftl) / 2
        })
        .await;
        assert!(
            matches!(err, CommsInterfaceError::BlockBeyondFutureTimeLimit { hash } if hash == block_hash),
            "{err:?}"
        );
        assert!(err.get_ban_reason().is_none(), "{err:?}");
        // Refused, and not recorded as bad: it can be added once its timestamp is within the limit
        assert_eq!(db.get_height().unwrap(), 0);
        assert!(!db.bad_block_exists(block_hash).unwrap().0);
    }

    /// A relayed block whose timestamp is further ahead than a slow clock can explain is refused with the long ban.
    /// The block is not recorded as bad, so the ban is what stops its sender from sending it again.
    #[tokio::test]
    async fn a_relayed_block_far_beyond_the_future_time_limit_is_a_long_ban() {
        use tari_transaction_components::BanPeriod;

        // An hour past the end of the margin, and a hundred years past it
        for past_the_margin in [60 * 60, 100 * 365 * 24 * 60 * 60] {
            let (err, db, block_hash) =
                relay_block_with_timestamp(|constants| constants.ftl_clock_skew_limit().as_u64() + past_the_margin)
                    .await;
            assert!(
                matches!(
                    err,
                    CommsInterfaceError::ChainStorageError(ChainStorageError::ValidationError {
                        source: ValidationError::BlockHeaderError(
                            BlockHeaderValidationError::InvalidTimestampFarBeyondFutureTimeLimit
                        ),
                    })
                ),
                "{err:?}"
            );
            assert_eq!(
                err.get_ban_reason().map(|r| r.ban_duration),
                Some(BanPeriod::Long),
                "{err:?}"
            );
            assert_eq!(db.get_height().unwrap(), 0);
            assert!(!db.bad_block_exists(block_hash).unwrap().0);
        }
    }

    #[tokio::test]
    async fn duplicate_output_spent_status_ignores_previous_lifecycle() {
        use tari_comms::test_utils::mocks::create_connectivity_mock;
        use tari_service_framework::reply_channel;
        use tokio::sync::{broadcast, mpsc};

        use crate::{
            base_node::comms_interface::OutboundNodeCommsInterface,
            mempool::MempoolConfig,
            proof_of_work::randomx_factory::RandomXFactory,
            validation::mocks::MockValidator,
        };

        let (chain, ..) = crate::validation::block_body::test::duplicate_output_chain();
        let spent = chain.get_block_and_smt_by_name("3").unwrap();
        let hash = spent.block().body.inputs()[0].output_hash();
        let rules = chain.rules().clone();
        let mempool = Mempool::new(
            MempoolConfig::default(),
            rules.clone(),
            Box::new(MockValidator::new(true)),
        );
        let (events, _) = broadcast::channel(50);
        let (requests, _) = reply_channel::unbounded();
        let (blocks, _) = mpsc::unbounded_channel();
        let (connectivity, _) = create_connectivity_mock();
        let handlers = InboundNodeCommsHandlers::new(
            events,
            chain.db().clone().into(),
            mempool,
            rules,
            OutboundNodeCommsInterface::new(requests, blocks),
            connectivity,
            RandomXFactory::new(1),
        );
        assert!(matches!(
            handlers
                .handle_request(NodeCommsRequest::CheckOutputSpentStatus(hash))
                .await
                .unwrap(),
            NodeCommsResponse::InputMinedInfo(None)
        ));

        let b1 = chain.get_block_and_smt_by_name("1").unwrap();
        let b2 = chain.get_block_and_smt_by_name("2").unwrap();
        let b1_hash = b1.block().hash();
        let b2_hash = b2.block().hash();
        match handlers
            .handle_request(NodeCommsRequest::FetchOutputsInBlockAndHeaderPair {
                block_hash: b1_hash,
                first_height: b1.block().header.height,
                second_height: b2.block().header.height,
            })
            .await
            .unwrap()
        {
            NodeCommsResponse::OutputsInBlockAndHeaderPair {
                outputs,
                first_header,
                second_header,
                best_block_height,
            } => {
                assert_eq!(outputs.len(), b1.block().body.outputs().len());
                for expected in b1.block().body.outputs() {
                    assert!(outputs.contains(expected));
                }
                assert_eq!(first_header.unwrap().hash(), b1_hash);
                assert_eq!(second_header.unwrap().hash(), b2_hash);
                assert!(best_block_height >= b2.block().header.height);
            },
            other => panic!("Unexpected response: {other}"),
        }
    }

    /// A header on `prev` mined with `algo` whose target difficulty is `target`
    fn header_with_target(prev: &ChainHeader, algo: PowAlgorithm, target: u64, nonce: u64) -> ChainHeader {
        use tari_transaction_components::tari_proof_of_work::ProofOfWork;
        use tari_utilities::epoch_time::EpochTime;

        use crate::test_helpers::create_chain_header;

        let mut header = BlockHeader::from_previous(prev.header());
        header.timestamp = prev.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
        // The MMR size indexes need a unique key per header
        header.kernel_mmr_size = header.kernel_mmr_size.saturating_add(1);
        header.output_smt_size = header.output_smt_size.saturating_add(1);
        header.nonce = nonce;
        header.pow = ProofOfWork::new(algo);
        let (header, mut accumulated_data) = create_chain_header(header, prev.accumulated_data()).into_parts();
        accumulated_data.target_difficulty = Difficulty::from_u64(target).unwrap();
        ChainHeader::try_construct(header, accumulated_data).unwrap()
    }

    /// Extends `chain` with one header per algorithm in `algos`, the i-th at target `1000 + 10 * i`
    async fn extend_chain(
        db: &AsyncBlockchainDb<crate::test_helpers::blockchain::TempDatabase>,
        chain: &mut Vec<ChainHeader>,
        algos: &[PowAlgorithm],
    ) {
        let start = chain.len();
        for (algo, target) in algos.iter().zip((1000..).step_by(10)) {
            let header = header_with_target(chain.last().unwrap(), *algo, target, 0);
            chain.push(header);
        }
        db.insert_valid_headers(chain[start..].to_vec()).await.unwrap();
    }

    fn target_walks() -> usize {
        TARGET_WALKS.with(std::cell::Cell::get)
    }

    /// What the unbounded walk from the tip used to give: half the target of the most recent header of `algo`, never
    /// below the algorithm's minimum
    fn unbounded_min_difficulty(
        chain: &[ChainHeader],
        algo: PowAlgorithm,
        constants: &ConsensusConstants,
    ) -> Difficulty {
        let min_difficulty = constants.min_pow_difficulty(algo);
        chain
            .iter()
            .rev()
            .find(|header| header.header().pow_algo() == algo)
            .map_or(min_difficulty, |header| {
                max(
                    header
                        .accumulated_data()
                        .target_difficulty
                        .checked_div_u64(2)
                        .unwrap_or(min_difficulty),
                    min_difficulty,
                )
            })
    }

    const ALGOS: [PowAlgorithm; 4] = [
        PowAlgorithm::Sha3x,
        PowAlgorithm::RandomXM,
        PowAlgorithm::RandomXT,
        PowAlgorithm::Cuckaroo,
    ];

    /// On a mixed chain every algorithm gets half its most recent target, as the unbounded walk gave, from a single
    /// walk that later checks at the same tip reuse
    #[tokio::test]
    async fn min_difficulty_is_half_the_latest_target_from_one_walk_per_tip() {
        let (handlers, mut chain, db) = handlers_on_a_header_chain(0);
        // Storing a Monero RandomX header needs real merge-mining data, so that algorithm is left unmined
        let pattern = [
            ALGOS[0], ALGOS[3], ALGOS[0], ALGOS[2], ALGOS[3], ALGOS[2], ALGOS[0], ALGOS[2],
        ];
        extend_chain(&db, &mut chain, &pattern).await;
        let tip = chain.last().unwrap().clone();
        let constants = handlers.consensus_manager.consensus_constants(tip.height());

        let walks = target_walks();
        for algo in ALGOS {
            let min_difficulty = handlers
                .min_block_difficulty(tip.clone(), algo, constants)
                .await
                .unwrap();
            assert_eq!(
                min_difficulty,
                unbounded_min_difficulty(&chain, algo, constants),
                "{algo}"
            );
        }
        // Sha3x was last mined at height 7, the 7th header of the pattern, at target 1060
        let sha3x = handlers
            .min_block_difficulty(tip.clone(), PowAlgorithm::Sha3x, constants)
            .await
            .unwrap();
        assert_eq!(sha3x, Difficulty::from_u64(530).unwrap());
        assert_eq!(target_walks(), walks + 1);
    }

    /// A new header, and a reorg to another chain, change the tip, so the next check walks again and sees the new
    /// targets
    #[tokio::test]
    async fn a_new_tip_or_a_reorg_refreshes_the_cached_targets() {
        let (handlers, mut chain, db) = handlers_on_a_header_chain(0);
        extend_chain(&db, &mut chain, &[PowAlgorithm::Sha3x, PowAlgorithm::RandomXT]).await;
        let constants = handlers.consensus_manager.consensus_constants(0);
        let min_sha3x = |handlers: &InboundNodeCommsHandlers<_>, tip: ChainHeader| {
            let handlers = handlers.clone();
            async move {
                handlers
                    .min_block_difficulty(tip, PowAlgorithm::Sha3x, constants)
                    .await
                    .unwrap()
            }
        };

        let walks = target_walks();
        assert_eq!(
            min_sha3x(&handlers, chain.last().unwrap().clone()).await,
            Difficulty::from_u64(500).unwrap()
        );
        let new_tip = header_with_target(chain.last().unwrap(), PowAlgorithm::Sha3x, 5000, 0);
        db.insert_valid_headers(vec![new_tip.clone()]).await.unwrap();
        assert_eq!(min_sha3x(&handlers, new_tip).await, Difficulty::from_u64(2500).unwrap());
        assert_eq!(target_walks(), walks + 2);

        db.clear_all_pending_headers().await.unwrap();
        let reorged = header_with_target(&chain[0], PowAlgorithm::Sha3x, 7000, 1);
        db.insert_valid_headers(vec![reorged.clone()]).await.unwrap();
        assert_eq!(min_sha3x(&handlers, reorged).await, Difficulty::from_u64(3500).unwrap());
        assert_eq!(target_walks(), walks + 3);
    }

    /// An algorithm last mined further back than the cap gets its minimum difficulty, and is not looked for again at
    /// the same tip
    #[tokio::test]
    async fn an_algorithm_beyond_the_cap_gets_the_minimum_difficulty() {
        let (handlers, mut chain, db) = handlers_on_a_header_chain(0);
        let constants = handlers.consensus_manager.consensus_constants(1);
        let cap = usize::try_from(constants.difficulty_block_window())
            .unwrap()
            .saturating_mul(constants.current_permitted_pow_algos().len());
        let mut algos = vec![PowAlgorithm::RandomXT];
        algos.extend(std::iter::repeat_n(PowAlgorithm::Sha3x, cap));
        extend_chain(&db, &mut chain, &algos).await;
        let tip = chain.last().unwrap().clone();

        let walks = target_walks();
        for _ in 0..2 {
            let min_difficulty = handlers
                .min_block_difficulty(tip.clone(), PowAlgorithm::RandomXT, constants)
                .await
                .unwrap();
            assert_eq!(min_difficulty, constants.min_pow_difficulty(PowAlgorithm::RandomXT));
        }
        assert_eq!(target_walks(), walks + 1);
        // One header closer and the unbounded walk's answer is back in reach
        let below_tip = chain.iter().rev().nth(1).unwrap().clone();
        let min_difficulty = handlers
            .min_block_difficulty(below_tip, PowAlgorithm::RandomXT, constants)
            .await
            .unwrap();
        assert_eq!(
            min_difficulty,
            unbounded_min_difficulty(&chain, PowAlgorithm::RandomXT, constants)
        );
        assert_eq!(min_difficulty, Difficulty::from_u64(500).unwrap());
    }

    /// A chain shorter than the cap is walked down to genesis without error
    #[tokio::test]
    async fn a_chain_shorter_than_the_cap_is_walked_to_genesis() {
        let (handlers, mut chain, db) = handlers_on_a_header_chain(0);
        extend_chain(&db, &mut chain, &[PowAlgorithm::Sha3x, PowAlgorithm::Sha3x]).await;
        let tip = chain.last().unwrap().clone();
        let permitted = handlers
            .consensus_manager
            .consensus_constants(tip.height())
            .current_permitted_pow_algos();

        let (targets, linked) = latest_targets_per_algo(&db, tip, &permitted, u64::MAX).await.unwrap();
        assert!(linked);
        assert_eq!(targets.len(), 4);
        for algo in ALGOS {
            let expected = chain
                .iter()
                .rev()
                .find(|header| header.header().pow_algo() == algo)
                .map(|header| header.accumulated_data().target_difficulty);
            assert_eq!(targets[&algo], expected, "{algo}");
        }
    }

    /// A walk that reaches a parent which is not stored, as when the main chain changed under it, stops there and
    /// says so, without reading the stored header at that height
    #[tokio::test]
    async fn a_walk_stops_at_a_parent_that_is_not_stored() {
        let (handlers, mut chain, db) = handlers_on_a_header_chain(0);
        extend_chain(&db, &mut chain, &[PowAlgorithm::Sha3x, PowAlgorithm::RandomXT]).await;
        // A tip on a fork whose parent at height 2 is not stored
        let fork_parent = header_with_target(&chain[1], PowAlgorithm::Cuckaroo, 9000, 1);
        let fork_tip = header_with_target(&fork_parent, PowAlgorithm::Sha3x, 5000, 1);
        let permitted = handlers
            .consensus_manager
            .consensus_constants(fork_tip.height())
            .current_permitted_pow_algos();

        let (targets, linked) = latest_targets_per_algo(&db, fork_tip, &permitted, u64::MAX)
            .await
            .unwrap();
        assert!(!linked);
        assert_eq!(targets[&PowAlgorithm::Sha3x], Some(Difficulty::from_u64(5000).unwrap()));
        assert_eq!(targets[&PowAlgorithm::RandomXT], None);
    }
}
