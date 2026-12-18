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
use std::{
    cmp,
    cmp::{Ordering, max, min},
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    convert::TryFrom,
    mem,
    ops::{Bound, RangeBounds},
    sync::{
        Arc,
        RwLock,
        RwLockReadGuard,
        RwLockWriteGuard,
        atomic::{self, AtomicBool},
    },
    time::{Duration, Instant},
};

use blake2::Blake2b;
use digest::consts::U32;
use jmt::{
    JellyfishMerkleTree,
    KeyHash,
    OwnedValue,
    Version,
    storage::{LeafNode, Node, NodeKey, TreeReader},
};
use log::*;
use primitive_types::U512;
use serde::{Deserialize, Serialize};
use tari_common_types::{
    chain_metadata::ChainMetadata,
    epoch::VnEpoch,
    payment_reference::generate_payment_reference,
    types::{
        BadBlock,
        BlockHash,
        CompressedCommitment,
        CompressedPublicKey,
        CompressedSignature,
        FixedHash,
        HashOutput,
        UncompressedCommitment,
    },
};
use tari_hashing::TransactionHashDomain;
use tari_mmr::{Hash, MerkleMountainRange, MerkleProof, common::LeafIndex, pruned_hashset::PrunedHashSet};
use tari_node_components::blocks::{
    Block,
    BlockHeader,
    BlockHeaderAccumulatedData,
    BlockHeaderValidationError,
    ChainBlock,
    ChainHeader,
    HistoricalBlock,
    NewBlockTemplate,
};
use tari_sidechain::{BurnOutputProof, MmrInclusionProof, OutputHashPreimage};
use tari_transaction_components::{
    BanPeriod,
    consensus::{ConsensusConstants, DomainSeparatedConsensusHasher},
    tari_proof_of_work::{Difficulty, PowAlgorithm},
    transaction_components::{TransactionInput, TransactionKernel, TransactionOutput},
    validation::helpers::is_all_unique_and_sorted,
};
use tari_utilities::{ByteArray, epoch_time::EpochTime, hex::Hex};

use super::{
    AccumulatedDataRebuildStatus,
    BlockchainCheckRequest,
    BurnCommitmentRebuildStatus,
    CheckFailure,
    MinedInfo,
    PayrefRebuildStatus,
    ValidatorNodeRegistrationInfo,
    smt_hasher::SmtHasher,
};
use crate::{
    InputMmrHasherBlake256,
    PrunedInputMmr,
    PrunedKernelMmr,
    PrunedOutputMmr,
    block_output_mr_hash_from_pruned_mmr,
    blocks::{
        BlockAccumulatedData,
        BlockHeaderAccumulatedDataBuilder,
        UpdateBlockAccumulatedData,
        genesis_block::VALIDATOR_MR_EMPTY_PLACEHOLDER_HASH,
    },
    chain_storage::{
        AddBlockOutcome,
        BlockAddResult,
        BlockchainBackend,
        DbBasicStats,
        DbTotalSizeStats,
        HorizonData,
        InputMinedInfo,
        MmrTree,
        Optional,
        OrNotFound,
        RejectedBlock,
        Reorg,
        TargetDifficulties,
        consts::{
            BACKGROUND_PRUNING_CHUNK_SIZE,
            BACKGROUND_PRUNING_THRESHOLD,
            BLOCKCHAIN_DATABASE_ORPHAN_STORAGE_CAPACITY,
            BLOCKCHAIN_DATABASE_PRUNED_MODE_PRUNING_INTERVAL,
            BLOCKCHAIN_DATABASE_PRUNING_HORIZON,
        },
        db_transaction::{DbKey, DbTransaction, DbValue, HorizonStateTreeUpdate, HorizonSyncOutputCheckpoint},
        error::ChainStorageError,
        lmdb_db::{BREATHING_TIME_MS_MAX, BREATHING_TIME_MS_MIN, BlockchainCheckStatus},
        smt_hasher::ValidatorNodeJmtHasher,
        utxo_mined_info::OutputMinedInfo,
    },
    common::rolling_vec::RollingVec,
    consensus::{BaseNodeConsensusManager, chain_strength_comparer::ChainStrengthComparer},
    input_mr_hash_from_pruned_mmr,
    kernel_mr_hash_from_pruned_mmr,
    proof_of_work::{
        AchievedTargetDifficulty,
        MAX_BACKOFF_RUN_LOOKBACK,
        PowBackoffTracker,
        TargetDifficultyWindow,
        monero_rx::MergeMineError,
        randomx_factory::RandomXFactory,
    },
    validation::{
        CandidateBlockValidator,
        DifficultyCalculator,
        HeaderChainContext,
        HeaderChainLinkedValidator,
        InternalConsistencyValidator,
        ValidationError,
        header::HeaderFullValidator,
        helpers::calc_median_timestamp,
        tari_rx_vm_key_height,
    },
};

const LOG_TARGET: &str = "c::cs::database";

/// Pause between heights in the accumulated data rebuild below the GHSA-3qmx-q9pv-f3m4 activation height, where
/// the walk may be a hundred thousand heights long and none of it is urgent.
const REBUILD_THROTTLE_MS: u64 = 100;
/// Pause between heights at and above the activation height. Much shorter, because that suffix is the part that
/// has to be repaired before the node can be trusted to compare chain strength, and it is short in practice - but
/// not zero, because each strict height runs a RandomX-backed validation and takes the backend write lock.
const STRICT_REBUILD_THROTTLE_MS: u64 = 10;
/// How many times the consistency check re-checks a height whose corruption does not hold under the rewind's write
/// lock before it gives up on that height.
const MAX_CONSISTENCY_RECHECKS: u32 = 3;
/// About how many headers, outputs and kernels one write of a header rewind, or of removing block data above the block
/// tip, removes. Horizon sync commits batches of
/// this many outputs, so a write this size is known to fit. Tests use a small size to rewind in several writes.
const HEADER_REWIND_WRITE_SIZE: usize = if cfg!(test) { 4 } else { 10_000 };
/// Configuration for the BlockchainDatabase.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockchainDatabaseConfig {
    pub orphan_storage_capacity: usize,
    pub pruning_horizon: u64,
    pub pruning_interval: u64,
    pub track_reorgs: bool,
    pub cleanup_orphans_at_startup: bool,
    pub clear_bad_blocks_at_startup: bool,
}

impl Default for BlockchainDatabaseConfig {
    fn default() -> Self {
        Self {
            orphan_storage_capacity: BLOCKCHAIN_DATABASE_ORPHAN_STORAGE_CAPACITY,
            pruning_horizon: BLOCKCHAIN_DATABASE_PRUNING_HORIZON,
            pruning_interval: BLOCKCHAIN_DATABASE_PRUNED_MODE_PRUNING_INTERVAL,
            track_reorgs: false,
            cleanup_orphans_at_startup: true,
            clear_bad_blocks_at_startup: true,
        }
    }
}

/// The Tari RandomX VM key of a header's own chain, as far as the chains we hold tell
#[derive(Debug, Clone, PartialEq)]
pub enum CandidateVmKey {
    /// The key, found along the header's own chain
    Held(FixedHash),
    /// We hold the header's parent, but the header's height does not follow it
    WrongHeight { parent_height: u64 },
    /// We hold the header's parent, but the header's key is older than the oldest key asked for
    KeyTooOld,
    /// An ancestor of the header is not held
    UnknownAncestry,
}

/// A placeholder struct that contains the two validators that the database uses to decide whether or not a block is
/// eligible to be added to the database. The `block` validator should perform a full consensus check. The `orphan`
/// validator needs to check that the block is internally consistent, but can't know whether the PoW is sufficient,
/// for example.
/// The `GenesisBlockValidator` is used to check that the chain builds on the correct genesis block.
/// The `ChainTipValidator` is used to check that the accounting balance and MMR states of the chain state is valid.
pub struct Validators<B> {
    pub block: Arc<dyn CandidateBlockValidator<B>>,
    pub header: Arc<dyn HeaderChainLinkedValidator<B>>,
    pub orphan: Arc<dyn InternalConsistencyValidator>,
}

impl<B: BlockchainBackend> Validators<B> {
    pub fn new(
        block: impl CandidateBlockValidator<B> + 'static,
        header: impl HeaderChainLinkedValidator<B> + 'static,
        orphan: impl InternalConsistencyValidator + 'static,
    ) -> Self {
        Self {
            block: Arc::new(block),
            header: Arc::new(header),
            orphan: Arc::new(orphan),
        }
    }
}

impl<B> Clone for Validators<B> {
    fn clone(&self) -> Self {
        Validators {
            block: Arc::clone(&self.block),
            header: Arc::clone(&self.header),
            orphan: Arc::clone(&self.orphan),
        }
    }
}

// Private macro that pulls out all the boiler plate of extracting a DB query result from its variants
macro_rules! fetch {
    ($db:ident, $key_val:expr, $key_var:ident) => {{
        let key = DbKey::$key_var($key_val);
        match $db.fetch(&key) {
            Ok(None) => Err(key.to_value_not_found_error()),
            Ok(Some(DbValue::$key_var(k))) => Ok(*k),
            Ok(Some(other)) => unexpected_result(key, other),
            Err(e) => log_error(key, e),
        }
    }};
}

// Private macro that pulls out all the boiler plate of extracting a DB query result from its variants.
// Differs from `fetch` in that it will not error if not found, but instead returns an Option
macro_rules! try_fetch {
    ($db:ident, $key_val:expr, $key_var:ident) => {{
        let key = DbKey::$key_var($key_val);
        match $db.fetch(&key) {
            Ok(None) => Ok(None),
            Ok(Some(DbValue::$key_var(k))) => Ok(Some(*k)),
            Ok(Some(other)) => unexpected_result(key, other),
            Err(e) => log_error(key, e),
        }
    }};
}

/// A generic blockchain storage mechanism. This struct defines the API for storing and retrieving Tari blockchain
/// components without being opinionated about the actual backend used.
///
/// `BlockChainDatabase` is thread-safe, since the backend must implement `Sync` and `Send`.
///
/// You typically don't interact with `BlockChainDatabase` directly, since it doesn't enforce any consensus rules; it
/// only really stores and fetches blockchain components. To create an instance of `BlockchainDatabase', you must
/// provide it with the backend it is going to use; for example, for a memory-backed DB:
pub struct BlockchainDatabase<B> {
    db: Arc<RwLock<B>>,
    validators: Validators<B>,
    config: BlockchainDatabaseConfig,
    consensus_manager: BaseNodeConsensusManager,
    difficulty_calculator: Arc<DifficultyCalculator>,
    disable_add_block_flag: Arc<AtomicBool>,
    is_background_pruning: Arc<AtomicBool>,
}

#[allow(clippy::ptr_arg)]
impl<B> BlockchainDatabase<B>
where B: BlockchainBackend
{
    /// Creates a new `BlockchainDatabase` using the provided backend.
    pub fn new(
        db: B,
        consensus_manager: BaseNodeConsensusManager,
        validators: Validators<B>,
        config: BlockchainDatabaseConfig,
        difficulty_calculator: DifficultyCalculator,
    ) -> Result<Self, ChainStorageError> {
        trace!(target: LOG_TARGET, "BlockchainDatabase config: {config:?}");
        let blockchain_db = BlockchainDatabase {
            db: Arc::new(RwLock::new(db)),
            validators,
            config,
            consensus_manager,
            difficulty_calculator: Arc::new(difficulty_calculator),
            disable_add_block_flag: Arc::new(AtomicBool::new(false)),
            is_background_pruning: Arc::new(AtomicBool::new(false)),
        };
        Ok(blockchain_db)
    }

    pub fn start_new(
        db: B,
        consensus_manager: BaseNodeConsensusManager,
        validators: Validators<B>,
        config: BlockchainDatabaseConfig,
        difficulty_calculator: DifficultyCalculator,
    ) -> Result<Self, ChainStorageError> {
        let blockchain_db = BlockchainDatabase {
            db: Arc::new(RwLock::new(db)),
            validators,
            config,
            consensus_manager,
            difficulty_calculator: Arc::new(difficulty_calculator),
            disable_add_block_flag: Arc::new(AtomicBool::new(false)),
            is_background_pruning: Arc::new(AtomicBool::new(false)),
        };
        blockchain_db.start()?;
        Ok(blockchain_db)
    }

    pub fn start(&self) -> Result<(), ChainStorageError> {
        let (is_empty, config) = {
            let db = self.db_read_access()?;
            (db.is_empty()?, &self.config)
        };
        let genesis_block = Arc::new(self.consensus_manager.get_genesis_block());
        if is_empty {
            info!(
                target: LOG_TARGET,
                "Blockchain db is empty. Adding genesis block {}.",
                genesis_block.block().body.to_counts_string()
            );
            let mut txn = DbTransaction::new();
            self.write(txn)?;
            txn = DbTransaction::new();
            self.insert_block(genesis_block.clone())?;
            let (kernel_sum, total_utxo_sum) = genesis_horizon_sums(&genesis_block)?;
            txn.update_block_accumulated_data(*genesis_block.hash(), UpdateBlockAccumulatedData {
                kernel_sum: Some(kernel_sum.clone()),
                ..Default::default()
            });
            txn.set_pruned_height(0);
            txn.set_horizon_data(kernel_sum, total_utxo_sum);
            self.write(txn)?;
            self.store_pruning_horizon(config.pruning_horizon)?;
        } else if !self.chain_block_or_orphan_block_exists(genesis_block.accumulated_data().hash)? {
            // Check the genesis block in the DB.
            error!(
                target: LOG_TARGET,
                "Genesis block in database does not match the supplied genesis block in the code! Hash in the code \
                 {:?}, hash in the database {:?}",
                self.fetch_chain_header(0)?.hash(),
                genesis_block.accumulated_data().hash
            );
            return Err(ChainStorageError::CorruptedDatabase(
                "Genesis block in database does not match the supplied genesis block in the code! Please delete and \
                 resync your blockchain database."
                    .into(),
            ));
        } else {
            info!(
                target: LOG_TARGET,
                "Blockchain db is not empty. Genesis block already exists in the database."
            );
        }

        self.rewind_off_non_checkpointed_chain()?;

        if config.cleanup_orphans_at_startup {
            match self.cleanup_all_orphans() {
                Ok(_) => info!(target: LOG_TARGET, "Orphan database cleaned out at startup.",),
                Err(e) => warn!(
                    target: LOG_TARGET,
                    "Orphan database could not be cleaned out at startup: ({e:?})."
                ),
            }
        }

        // Orphan chain tips written by older versions may be indexed with the wrong work, or point at orphans that
        // are gone
        match self.db_write_access()?.repair_orphan_chain_tips() {
            Ok(0) => {},
            Ok(repaired) => info!(target: LOG_TARGET, "Repaired {repaired} orphan chain tip(s) at startup."),
            Err(e) => warn!(target: LOG_TARGET, "Orphan chain tips could not be repaired at startup: ({e:?})."),
        }

        if config.clear_bad_blocks_at_startup {
            match self.clear_all_bad_blocks() {
                Ok(_) => info!(target: LOG_TARGET, "Bad blocks cleaned out at startup.",),
                Err(e) => warn!(
                    target: LOG_TARGET,
                    "Bad blocks could not be cleaned out at startup: ({e:?})."
                ),
            }
        }

        let pruning_horizon = self.get_chain_metadata()?.pruning_horizon();
        if config.pruning_horizon != pruning_horizon {
            debug!(
                target: LOG_TARGET,
                "Updating pruning horizon from {} to {}.", pruning_horizon, config.pruning_horizon,
            );
            self.store_pruning_horizon(config.pruning_horizon)?;
        }

        if !config.track_reorgs {
            self.clear_all_reorgs()?;
        }

        self.rebuild_payref_indexes_background_task()?;
        self.rebuild_accumulated_data_background_task()?;
        self.rebuild_burn_commitment_index_background_task()?;
        self.initialize_blockchain_check_tasks()?;
        self.prune_database_background_task()?;

        Ok(())
    }

    /// Rewinds a stored chain that this release no longer accepts below the derived Monero coinbase activation height
    /// (see `consensus::checkpoints`): one that misses a checkpoint, or that has a block above the last checkpoint
    /// with a target over the pre-fork cap. Such a chain was accepted by an older release; it is rewound to the last
    /// checkpoint it does have, so that sync can replace the rest.
    fn rewind_off_non_checkpointed_chain(&self) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        let Some(height) = non_checkpointed_chain_rewind_height(&*db, &self.consensus_manager)? else {
            return Ok(());
        };
        warn!(
            target: LOG_TARGET,
            "The stored chain does not match this release's checkpoints below the derived Monero coinbase activation \
             height. Rewinding to height {height}, the last checkpoint it matches."
        );
        rewind_to_height(&mut *db, height)?;
        Ok(())
    }

    /// If there are more than `BACKGROUND_PRUNING_THRESHOLD` blocks to prune, this spawns a background task that
    /// prunes in chunks of `BACKGROUND_PRUNING_CHUNK_SIZE` blocks. Each chunk acquires and releases the write lock
    /// independently, allowing normal node operations to proceed between chunks. Only one background pruning task
    /// can run at a time, controlled by the `is_background_pruning` flag.
    pub fn prune_database_background_task(&self) -> Result<(), ChainStorageError> {
        let metadata = {
            let db = self.db_read_access()?;
            db.fetch_chain_metadata()?
        };

        if !metadata.is_pruned_node() {
            return Ok(());
        }

        let pruning_horizon = self.config.pruning_horizon;
        let prune_to_height_target = metadata.best_block_height().saturating_sub(pruning_horizon);
        let blocks_to_prune = prune_to_height_target.saturating_sub(metadata.pruned_height());

        if blocks_to_prune <= BACKGROUND_PRUNING_THRESHOLD {
            return Ok(());
        }

        // Use compare_exchange to ensure only one background pruning task runs at a time
        if self
            .is_background_pruning
            .compare_exchange(false, true, atomic::Ordering::SeqCst, atomic::Ordering::SeqCst)
            .is_err()
        {
            debug!(
                target: LOG_TARGET,
                "Background pruning task is already running, skipping."
            );
            return Ok(());
        }

        info!(
            target: LOG_TARGET,
            "Starting background database pruning: {} blocks to prune (from height {} to {})",
            blocks_to_prune,
            metadata.pruned_height(),
            prune_to_height_target,
        );

        let db_rw_lock = self.db.clone();
        let is_pruning_flag = self.is_background_pruning.clone();

        tokio::task::spawn(async move {
            loop {
                // Allow other tasks to breathe between chunks
                tokio::time::sleep(Duration::from_millis(BREATHING_TIME_MS_MIN)).await;

                let db = db_rw_lock.clone();
                // Use a single write lock for both the metadata check and the prune operation to
                // avoid TOCTOU issues where state changes between a read lock and write lock.
                let res = tokio::task::spawn_blocking(move || -> Result<bool, ChainStorageError> {
                    let mut db = db.write().map_err(|e| {
                        ChainStorageError::AccessError(format!("Write lock on blockchain backend failed: {e:?}"))
                    })?;
                    let metadata = db.fetch_chain_metadata()?;
                    let target = metadata.best_block_height().saturating_sub(pruning_horizon);
                    let blocks_remaining = target.saturating_sub(metadata.pruned_height());
                    if blocks_remaining <= BACKGROUND_PRUNING_THRESHOLD {
                        return Ok(true);
                    }
                    let chunk_end = metadata
                        .pruned_height()
                        .saturating_add(BACKGROUND_PRUNING_CHUNK_SIZE)
                        .min(target);
                    prune_to_height(&mut *db, chunk_end)?;
                    info!(
                        target: LOG_TARGET,
                        "Background pruning: completed chunk up to height {} (target: {})",
                        chunk_end, target,
                    );
                    Ok(false)
                })
                .await;

                match res {
                    Ok(Ok(true)) => {
                        break;
                    },
                    Ok(Ok(false)) => {
                        // Continue to next chunk
                    },
                    Ok(Err(e)) => {
                        error!(
                            target: LOG_TARGET,
                            "Background pruning failed: {e}",
                        );
                        break;
                    },
                    Err(e) => {
                        error!(
                            target: LOG_TARGET,
                            "Background pruning task panicked: {e}",
                        );
                        break;
                    },
                }
            }

            is_pruning_flag.store(false, atomic::Ordering::SeqCst);
            info!(target: LOG_TARGET, "Background pruning task completed.");
        });

        Ok(())
    }

    /// This function will rebuild the accumulated data in the background if they are corrupt, up to the last stored
    /// chain header.
    pub fn rebuild_accumulated_data_background_task(&self) -> Result<(), ChainStorageError> {
        let initial_status = {
            let db = self.db_read_access()?;
            db.fetch_accumulated_data_rebuild_status()?
        };
        debug!(target: LOG_TARGET, "[AccData] Rebuilding accumulated data status: {initial_status:?}");
        if initial_status.is_rebuilt {
            debug!(target: LOG_TARGET, "[AccData] Accumulated data has already been rebuilt.");
            return Ok(());
        }

        let db_rw_lock = self.db.clone();
        let rules = self.consensus_manager.clone();
        // At and above this height the stored accumulated data was computed under rules that have since changed
        // (GHSA-3qmx-q9pv-f3m4, and the `difficulty_block_window` the activation entry may carry with it), so the
        // walk cannot merely recompute there - it has to re-validate, and rewind if a block no longer holds up.
        // `UNSCHEDULED_ACTIVATION_HEIGHT` on a network without the fork means strict mode never engages.
        let strict_from_height = rules.bipartite_cuckaroo_activation_height();

        tokio::task::spawn(run_accumulated_data_rebuild(
            db_rw_lock,
            rules,
            initial_status,
            strict_from_height,
        ));

        Ok(())
    }

    /// Rebuilds the burn commitment index in the background so that node startup is not blocked. New databases (and
    /// ones that have already finished) short-circuit immediately; otherwise a tokio task walks the blocks from the
    /// last rebuilt height to the chain tip, indexing the burn kernels in each block. Blocks added or re-orged in
    /// after this process starts already populate the index via the live insert path, so they do not need to be
    /// processed here.
    pub fn rebuild_burn_commitment_index_background_task(&self) -> Result<(), ChainStorageError> {
        let initial_status = {
            let db = self.db_read_access()?;
            db.fetch_burn_commitment_rebuild_status()?
        };
        debug!(target: LOG_TARGET, "[BurnIndex] Burn commitment index rebuild status: {initial_status:?}");
        if initial_status.is_rebuilt {
            debug!(target: LOG_TARGET, "[BurnIndex] Burn commitment index has already been rebuilt.");
            return Ok(());
        }

        // The rebuild runs on a tokio task. When the database is constructed outside a runtime (e.g. tooling or tests),
        // there is nothing to spawn onto; the rebuild status is left as-is so it runs on the next startup under a
        // runtime (a base node always runs under tokio).
        if tokio::runtime::Handle::try_current().is_err() {
            debug!(
                target: LOG_TARGET,
                "[BurnIndex] No tokio runtime available; deferring burn commitment index rebuild to the next startup."
            );
            return Ok(());
        }

        // Fix the target height at the tip as of now. Blocks beyond this are populated by the live insert path.
        let target_height = {
            let db = self.db_read_access()?;
            db.fetch_chain_metadata()?.best_block_height()
        };
        let db_rw_lock = self.db.clone();

        tokio::task::spawn(async move {
            let start_height = initial_status.last_rebuild_height.unwrap_or_default();
            let mut last_status = initial_status.clone();
            debug!(
                target: LOG_TARGET,
                "[BurnIndex] Starting burn commitment index rebuild for heights {start_height} to {target_height}"
            );

            for height in start_height..=target_height {
                // Add a small tokio sleep to allow other tasks to run more freely, mirroring the other rebuild tasks.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let finalize = height == target_height;
                let db = db_rw_lock.clone();
                // We use `spawn_blocking` with `.await` here to ensure that the async spawned task will be able to
                // shut down when base node shutdown is triggered.
                let res =
                    tokio::task::spawn_blocking(move || process_burn_commitment_index_for_height(db, height, finalize))
                        .await;
                match res {
                    Ok(Ok(current_status)) => {
                        last_status = current_status;
                    },
                    Ok(Err(e)) => {
                        error!(
                            target: LOG_TARGET,
                            "[BurnIndex] Burn commitment index rebuild failed. Initial status: {initial_status:?}. \
                            Last updated status: {last_status:?} ({e})"
                        );
                        break;
                    },
                    Err(e) => {
                        error!(
                            target: LOG_TARGET,
                            "[BurnIndex] Burn commitment index rebuild failed. Initial status: {initial_status:?}. \
                            Last updated status: {last_status:?} ({e})"
                        );
                        break;
                    },
                }
                if finalize || last_status.is_rebuilt {
                    debug!(
                        target: LOG_TARGET,
                        "[BurnIndex] Burn commitment index rebuild completed, Final status: {last_status:?}"
                    );
                    break;
                }
            }
        });

        Ok(())
    }

    /// This function will check the accumulated data in the background, up to the last stored chain header, and correct
    /// any corrupt accumulated data it finds.
    #[allow(clippy::too_many_lines)]
    pub fn check_accumulated_data_background_task(&self) -> Result<(), ChainStorageError> {
        // We cannot check the accumulated data if the migration background task has not completed
        let accumulated_data_rebuild_status = {
            let db = self.db_read_access()?;
            db.fetch_accumulated_data_rebuild_status()?
        };
        if !accumulated_data_rebuild_status.is_rebuilt {
            warn!(target: LOG_TARGET, "[AccData check] Accumulated data migration task in progress, cannot continue.");
            return Err(ChainStorageError::AccDataMigrationStillInProgress);
        }

        // Now we can continue with the accumulated data check
        let check_status = self.fetch_accumulated_data_check_status()?;

        let initial_status = if let Some(status) = check_status {
            if status.checked_status().0 {
                debug!(target: LOG_TARGET, "[AccData check] Accumulated data check has concluded.");
                return Ok(());
            }
            if status.is_running() {
                debug!(target: LOG_TARGET, "[AccData check] Accumulated data check is already busy.");
                return Ok(());
            }
            debug!(target: LOG_TARGET, "[AccData check] Accumulated data check in progress: {status:?}.");
            status
        } else {
            return Ok(());
        };

        {
            let db = self.db_write_access()?;
            db.update_accumulated_data_check_status(BlockchainCheckRequest::SetRunState(true))?;
        }
        let db_rw_lock = self.db.clone();
        let rules = self.consensus_manager.clone();

        tokio::task::spawn(async move {
            let clear_flags = |db: Arc<RwLock<B>>, has_concluded: bool, last_failure: Option<CheckFailure>| match db
                .write()
            {
                Ok(db) => {
                    if let Err(e) = db.update_accumulated_data_check_status(BlockchainCheckRequest::ClearRunningFlags {
                        has_concluded,
                        last_failure,
                    }) {
                        error!(
                            target: LOG_TARGET,
                            "[Blockchain check] Failed to clear the db consistency check status run flags: {e:?}"
                        );
                    }
                },
                Err(e) => {
                    error!(target: LOG_TARGET, "[Blockchain check] Write lock on blockchain db failed: {e:?}");
                },
            };

            let difficulty_calculator = DifficultyCalculator::new(rules.clone(), RandomXFactory::new(1));
            // The genesis block will not be at fault - start at height 1 if no data exists.
            let start_height = initial_status.last_check_height.unwrap_or(1);
            let mut last_status = initial_status.clone();
            debug!(
                target: LOG_TARGET,
                "[AccData check] Start checking accumulated data from height {start_height}"

            );

            let mut height = start_height;
            let sleep_ms = last_status
                .breathing_time_ms
                .clamp(BREATHING_TIME_MS_MIN, BREATHING_TIME_MS_MAX);
            let autocorrect_enabled = initial_status.autocorrect_enabled();
            loop {
                // Add a small tokio sleep to allow other tasks to run more freely - this will push out the check a bit.
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                let db = db_rw_lock.clone();
                let difficulty_calculator = difficulty_calculator.clone();
                // We use `spawn_blocking` with `.await` here to ensure that the async spawned task will be able to
                // shut down when base node shutdown is triggered
                let cc = rules.consensus_constants(height).clone();
                let res = tokio::task::spawn_blocking(move || {
                    verify_accumulated_data_for_height(db, difficulty_calculator, height, &cc, autocorrect_enabled)
                })
                .await;
                match res {
                    Ok(Ok(current_status)) => {
                        last_status = current_status;
                    },
                    Ok(ref _err @ Err(ChainStorageError::CorruptedDatabase(ref e))) => {
                        error!(
                            target: LOG_TARGET,
                            "[AccData check] Accumulated data check found corruption. Initial \
                            status: {initial_status:?}. Last updated status: {last_status:?}. ({e})"
                        );
                        info!(
                            target: LOG_TARGET,
                            "[AccData check] Autocorrect flag is disabled - re-run with autocorrect flag enabled",
                        );
                        clear_flags(
                            db_rw_lock.clone(),
                            true,
                            Some(CheckFailure {
                                corrupt_db: true,
                                error: e.to_string(),
                            }),
                        );
                        break;
                    },
                    Ok(Err(e)) => {
                        error!(
                            target: LOG_TARGET,
                            "[AccData check] Checking accumulated data failed. Initial status: {initial_status:?}. \
                            Last updated status: {last_status:?} ({e})"
                        );
                        clear_flags(
                            db_rw_lock.clone(),
                            false,
                            Some(CheckFailure {
                                corrupt_db: false,
                                error: e.to_string(),
                            }),
                        );
                        break;
                    },
                    Err(e) => {
                        error!(
                            target: LOG_TARGET,
                            "[AccData check] Checking accumulated data failed. Initial status: {initial_status:?}. \
                            Last updated status: {last_status:?} ({e})",
                        );
                        clear_flags(
                            db_rw_lock.clone(),
                            false,
                            Some(CheckFailure {
                                corrupt_db: false,
                                error: e.to_string(),
                            }),
                        );
                        break;
                    },
                }

                if last_status.checked_status().0 || last_status.stop_if_running {
                    clear_flags(db_rw_lock.clone(), true, None);
                    if last_status.checked_status().0 {
                        debug!(
                            target: LOG_TARGET,
                            "[AccData check] Accumulated data check from height {start_height} completed, Final status: \
                            {last_status:?}"
                        );
                    } else {
                        debug!(
                            target: LOG_TARGET,
                            "[AccData check] Accumulated data check stopped as requested, Final status: {last_status:?}"
                        );
                    }
                    break;
                }
                height = height.saturating_add(1);
            }
        });

        Ok(())
    }

    /// This function will check the blockchain consistency in the background, up to the last stored chain header, and
    /// correct any corrupt accumulated data it finds.
    #[allow(clippy::too_many_lines)]
    pub fn check_blockchain_consistency_background_task(&self) -> Result<(), ChainStorageError> {
        // We cannot check the accumulated data if the migration background task has not completed
        let accumulated_data_rebuild_status = {
            let db = self.db_read_access()?;
            db.fetch_accumulated_data_rebuild_status()?
        };
        if !accumulated_data_rebuild_status.is_rebuilt {
            warn!(target: LOG_TARGET, "[Blockchain check] Accumulated data migration task in progress, cannot continue.");
            return Err(ChainStorageError::AccDataMigrationStillInProgress);
        }

        // Now we can continue with the accumulated data check
        let check_status = self.fetch_blockchain_consistency_check_status()?;

        let initial_status = if let Some(status) = check_status {
            if status.checked_status().0 {
                debug!(target: LOG_TARGET, "[Blockchain check] Blockchain consistency check has concluded.");
                return Ok(());
            }
            if status.is_running() {
                debug!(target: LOG_TARGET, "[Blockchain check] Blockchain consistency check is already busy.");
                return Ok(());
            }
            debug!(target: LOG_TARGET, "[Blockchain check] Blockchain consistency check in progress: {status:?}.");
            status
        } else {
            return Ok(());
        };

        {
            let db = self.db_write_access()?;
            db.update_blockchain_consistency_check_status(BlockchainCheckRequest::SetRunState(true))?;
        }
        let db_rw_lock = self.db.clone();
        let validators = self.validators.clone();

        tokio::task::spawn(async move {
            let clear_flags =
                |db: Arc<RwLock<B>>, has_concluded: bool, last_failure: Option<CheckFailure>| match db.write() {
                    Ok(db) => {
                        if let Err(e) =
                            db.update_blockchain_consistency_check_status(BlockchainCheckRequest::ClearRunningFlags {
                                has_concluded,
                                last_failure,
                            })
                        {
                            error!(
                                target: LOG_TARGET,
                                "[Blockchain check] Failed to clear the db consistency check status run flags: {e:?}"
                            );
                        }
                    },
                    Err(e) => {
                        error!(target: LOG_TARGET, "[Blockchain check] Write lock on blockchain db failed: {e:?}");
                    },
                };

            // The genesis block will not be at fault - start at height 1 if no data exists.
            let start_height = initial_status.last_check_height.unwrap_or(1);
            let mut last_status = initial_status.clone();
            debug!(
                target: LOG_TARGET,
                "[Blockchain check] Start checking blockchain consistency from height {start_height}"
            );

            let mut height = start_height;
            let mut retry_count = 0u32;
            let sleep_ms = last_status
                .breathing_time_ms
                .clamp(BREATHING_TIME_MS_MIN, BREATHING_TIME_MS_MAX);
            loop {
                // Add a small tokio sleep to allow other tasks to run more freely - this will push out the check a bit.
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                let db = db_rw_lock.clone();
                let check_validators = validators.clone();
                let full_validation = initial_status.full_validation_enabled();
                // We use `spawn_blocking` with `.await` here to ensure that the async spawned task will be able to
                // shut down when base node shutdown is triggered
                let res = tokio::task::spawn_blocking(move || {
                    verify_blockchain_consistency_for_height(db, &check_validators, height, full_validation)
                })
                .await;
                // `Some(reason)` when the height has to be checked again.
                let retry = match res {
                    Ok(Ok(Some(current_status))) => {
                        last_status = current_status;
                        retry_count = 0;
                        None
                    },
                    Ok(Ok(None)) => {
                        debug!(
                            target: LOG_TARGET,
                            "[Blockchain check] The header at height {height} changed while it was checked; checking \
                            it again."
                        );
                        Some(format!("the header at height {height} changed while it was checked"))
                    },
                    Ok(Err((ChainStorageError::CorruptedDatabase(e), mut verdict_height, failed_body))) => {
                        error!(
                            target: LOG_TARGET,
                            "[Blockchain check] Blockchain consistency check found unrecoverable corruption. Initial \
                            status: {initial_status:?}. Last updated status: {last_status:?}. ({e})"
                        );
                        let (not_reproduced, outcome) = if initial_status.autocorrect_enabled() {
                            let rewind_db = db_rw_lock.clone();
                            let rewind_validators = validators.clone();
                            let res = tokio::task::spawn_blocking(move || {
                                if let Ok(mut db) = rewind_db.write() {
                                    rewind_if_still_corrupt(&mut *db, &rewind_validators, height, failed_body)
                                } else {
                                    Ok(RewindOutcome::RecheckFailed(ChainStorageError::AccessError(
                                        "Write lock on blockchain backend failed".into(),
                                    )))
                                }
                            })
                            .await;
                            match res {
                                Ok(Ok(RewindOutcome::Rewound {
                                    corrupt_height,
                                    best_block_height,
                                })) => {
                                    verdict_height = corrupt_height;
                                    let best_block =
                                        best_block_height.map_or_else(|| "unknown".to_string(), |h| h.to_string());
                                    info!(target: LOG_TARGET,
                                        "[Blockchain check] Rewound the blockchain below height {corrupt_height} after \
                                        unrecoverable corruption; the best block is now at height {best_block}.",
                                    );
                                    (
                                        None,
                                        format!(
                                            "rewound below height {corrupt_height}; the best block is now at height \
                                             {best_block}"
                                        ),
                                    )
                                },
                                Ok(Ok(RewindOutcome::NotReproduced)) => {
                                    warn!(target: LOG_TARGET,
                                        "[Blockchain check] Corruption at height {height} no longer reproduces under \
                                        the write lock; the chain changed under the check. Not rewinding.",
                                    );
                                    (
                                        Some(format!(
                                            "corruption reported at height {height} ({e}) did not hold under the \
                                             write lock"
                                        )),
                                        String::new(),
                                    )
                                },
                                Ok(Ok(RewindOutcome::RecheckFailed(recheck_error))) => {
                                    warn!(target: LOG_TARGET,
                                        "[Blockchain check] Re-checking height {height} under the write lock before \
                                        rewinding failed: {recheck_error}. Not rewinding.",
                                    );
                                    (
                                        Some(format!(
                                            "corruption reported at height {height} ({e}) could not be re-checked \
                                             under the write lock: {recheck_error}"
                                        )),
                                        String::new(),
                                    )
                                },
                                Ok(Ok(RewindOutcome::NotRewound(reason))) => {
                                    error!(target: LOG_TARGET,
                                        "[Blockchain check] Corruption at height {height} was not rewound: {reason}",
                                    );
                                    (None, format!("corruption not rewound: {reason}"))
                                },
                                Ok(Err(rewind_error)) => {
                                    error!(target: LOG_TARGET,
                                        "[Blockchain check] Rewind after unrecoverable corruption at height {height} \
                                        failed: {rewind_error}",
                                    );
                                    (
                                        None,
                                        format!("rewind failed: {rewind_error} (the chain may be partly rewound)"),
                                    )
                                },
                                Err(join_error) => {
                                    error!(target: LOG_TARGET,
                                        "[Blockchain check] Rewind task join error after unrecoverable corruption at \
                                        height {height}: {join_error}",
                                    );
                                    (
                                        None,
                                        format!(
                                            "rewind task failed: {join_error} (whether the chain was rewound is \
                                             unknown)"
                                        ),
                                    )
                                },
                            }
                        } else {
                            info!(
                                target: LOG_TARGET,
                                "[Blockchain check] Autocorrect flag is disabled - manually rewind to height {}",
                                verdict_height.saturating_sub(1),
                            );
                            (None, "autocorrect disabled, not rewound".to_string())
                        };
                        if not_reproduced.is_some() {
                            not_reproduced
                        } else {
                            // Leaves `last_check_height` just below the corrupt height, which is what the status
                            // report and a resumed check work from.
                            match db_rw_lock.write() {
                                Ok(db) => {
                                    let current_height = db
                                        .fetch_last_header()
                                        .map(|header| header.height)
                                        .unwrap_or(verdict_height);
                                    let res = db.update_blockchain_consistency_check_status(
                                        BlockchainCheckRequest::SetCheckResult {
                                            has_concluded: false,
                                            last_check_height: verdict_height.saturating_sub(1),
                                            current_height,
                                        },
                                    );
                                    if let Err(e) = res {
                                        error!(
                                            target: LOG_TARGET,
                                            "[Blockchain check] Failed to record the corrupt height {verdict_height}: \
                                            {e:?}"
                                        );
                                    }
                                },
                                Err(e) => {
                                    error!(
                                        target: LOG_TARGET,
                                        "[Blockchain check] Write lock on blockchain db failed: {e:?}"
                                    );
                                },
                            }
                            clear_flags(
                                db_rw_lock.clone(),
                                true,
                                Some(CheckFailure {
                                    corrupt_db: true,
                                    error: format!("{e}; {outcome}"),
                                }),
                            );
                            break;
                        }
                    },
                    Ok(Err((e, _, _))) => {
                        error!(
                            target: LOG_TARGET,
                            "[Blockchain check] Checking blockchain consistency failed. Initial status: \
                            {initial_status:?}. Last updated status: {last_status:?} ({e})"
                        );
                        clear_flags(
                            db_rw_lock.clone(),
                            false,
                            Some(CheckFailure {
                                corrupt_db: false,
                                error: e.to_string(),
                            }),
                        );
                        break;
                    },
                    Err(e) => {
                        error!(
                            target: LOG_TARGET,
                            "[Blockchain check] Checking blockchain consistency failed. Initial status: \
                            {initial_status:?}. Last updated status: {last_status:?} ({e})",
                        );
                        clear_flags(
                            db_rw_lock.clone(),
                            false,
                            Some(CheckFailure {
                                corrupt_db: false,
                                error: e.to_string(),
                            }),
                        );
                        break;
                    },
                };

                if let Some(reason) = retry {
                    retry_count = retry_count.saturating_add(1);
                    let stop_requested = match db_rw_lock.read() {
                        Ok(db) => matches!(
                            db.fetch_blockchain_consistency_check_status(),
                            Ok(Some(status)) if status.stop_if_running
                        ),
                        Err(_) => false,
                    };
                    let error = if stop_requested {
                        format!("Stopped before height {height} was resolved: {reason}")
                    } else if retry_count >= MAX_CONSISTENCY_RECHECKS {
                        format!("Gave up on height {height} after {retry_count} attempts: {reason}")
                    } else {
                        continue;
                    };
                    clear_flags(
                        db_rw_lock.clone(),
                        false,
                        Some(CheckFailure {
                            corrupt_db: false,
                            error,
                        }),
                    );
                    break;
                }

                if last_status.checked_status().0 || last_status.stop_if_running {
                    clear_flags(db_rw_lock.clone(), true, None);
                    if last_status.checked_status().0 {
                        debug!(
                            target: LOG_TARGET,
                            "[Blockchain check] Blockchain consistency check from height {start_height} completed, \
                            Final status: {last_status:?}"
                        );
                    } else {
                        debug!(
                            target: LOG_TARGET,
                            "[Blockchain check] Blockchain consistency check stopped as requested, Final status: \
                            {last_status:?}"
                        );
                    }
                    break;
                }
                height = height.saturating_add(1);
            }
        });

        Ok(())
    }

    fn initialize_blockchain_check_tasks(&self) -> Result<(), ChainStorageError> {
        let db = self.db_write_access()?;
        db.update_accumulated_data_check_status(BlockchainCheckRequest::SetRunState(false))?;
        db.update_blockchain_consistency_check_status(BlockchainCheckRequest::SetRunState(false))?;

        Ok(())
    }

    /// Initialize and start the accumulated-data check (difficulty only).
    pub fn request_accumulated_data_check(
        &self,
        auto_correct: bool,
        breathing_time_ms: u64,
    ) -> Result<(), ChainStorageError> {
        {
            if self
                .fetch_accumulated_data_check_status()?
                .unwrap_or_default()
                .is_running()
            {
                return Err(ChainStorageError::InvalidOperation(
                    "[Blockchain check] Cannot start a new accumulated data check while one is already running."
                        .to_string(),
                ));
            }

            let db = self.db_write_access()?;
            db.update_accumulated_data_check_status(BlockchainCheckRequest::ResumeCheck)?;
            db.update_accumulated_data_check_status(BlockchainCheckRequest::SetAutoCorrect(auto_correct))?;
            db.update_accumulated_data_check_status(BlockchainCheckRequest::SetBreathingTime(breathing_time_ms))?;
            trace!(
                target: LOG_TARGET,
                "[AccData check] Requested accumulated data check: auto_correct({auto_correct})"
            );
        }
        self.check_accumulated_data_background_task()
    }

    /// Initialize and start the chain consistency check (blocks+headers; full or light).
    pub fn request_blockchain_consistency_check(
        &self,
        full_validation: bool,
        auto_correct: bool,
        breathing_time_ms: u64,
    ) -> Result<(), ChainStorageError> {
        {
            if self
                .fetch_blockchain_consistency_check_status()?
                .unwrap_or_default()
                .is_running()
            {
                return Err(ChainStorageError::InvalidOperation(
                    "[Blockchain check] Cannot start a new blockchain consistency check while one is already running."
                        .to_string(),
                ));
            }

            let db = self.db_write_access()?;
            db.update_blockchain_consistency_check_status(BlockchainCheckRequest::ResumeCheck)?;
            db.update_blockchain_consistency_check_status(BlockchainCheckRequest::SetFullValidation(full_validation))?;
            db.update_blockchain_consistency_check_status(BlockchainCheckRequest::SetAutoCorrect(auto_correct))?;
            db.update_blockchain_consistency_check_status(BlockchainCheckRequest::SetBreathingTime(breathing_time_ms))?;
            trace!(
                target: LOG_TARGET,
                "[Blockchain check] Requested blockchain consistency check: auto_correct({auto_correct}), \
                full_validation({full_validation})"
            );
        }
        self.check_blockchain_consistency_background_task()
    }

    /// Stop the accumulated data check task.
    pub fn stop_running_accumulated_data_check_task(&self) -> Result<(), ChainStorageError> {
        let db = self.db_write_access()?;
        db.update_accumulated_data_check_status(BlockchainCheckRequest::SetStopIfRunning(true))?;
        trace!(target: LOG_TARGET, "[AccData check] Requested stop");
        Ok(())
    }

    /// Stop the blockchain consistency task.
    pub fn stop_running_blockchain_consistency_check_task(&self) -> Result<(), ChainStorageError> {
        let db = self.db_write_access()?;
        db.update_blockchain_consistency_check_status(BlockchainCheckRequest::SetStopIfRunning(true))?;
        trace!(target: LOG_TARGET, "[Blockchain check] Requested stop");
        Ok(())
    }

    /// Reset the accumulated data check counters.
    pub fn reset_accumulated_data_check_db_counters(&self) -> Result<(), ChainStorageError> {
        let acc_diff_status = self.fetch_accumulated_data_check_status()?;
        if let Some(acc_diff) = acc_diff_status &&
            acc_diff.is_running()
        {
            return Err(ChainStorageError::InvalidOperation(
                "[AccData check] Cannot reset counters while a check is running.".to_string(),
            ));
        }
        let db = self.db_write_access()?;
        db.update_accumulated_data_check_status(BlockchainCheckRequest::ResetAllCounters)?;
        trace!(target: LOG_TARGET, "[AccData check] Requested reset counters");
        Ok(())
    }

    /// Reset the blockchain consistency check counters.
    pub fn reset_blockchain_consistency_check_db_counters(&self) -> Result<(), ChainStorageError> {
        let consistency_status = self.fetch_blockchain_consistency_check_status()?;
        if let Some(consistency) = consistency_status &&
            consistency.is_running()
        {
            return Err(ChainStorageError::InvalidOperation(
                "[Blockchain check] Cannot reset counters while a check is running.".to_string(),
            ));
        }
        let db = self.db_write_access()?;
        db.update_blockchain_consistency_check_status(BlockchainCheckRequest::ResetAllCounters)?;
        trace!(target: LOG_TARGET, "[Blockchain check] Requested reset counters");
        Ok(())
    }

    /// Fetch the current status of the accumulated data check task.
    pub fn fetch_accumulated_data_check_status(&self) -> Result<Option<BlockchainCheckStatus>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_accumulated_data_check_status()
    }

    /// Fetch the current status of the blockchain consistency check task.
    pub fn fetch_blockchain_consistency_check_status(
        &self,
    ) -> Result<Option<BlockchainCheckStatus>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_blockchain_consistency_check_status()
    }

    /// This function will rebuild the payref indexes in the background if they are not already rebuilt.
    pub fn rebuild_payref_indexes_background_task(&self) -> Result<(), ChainStorageError> {
        let initial_status = {
            let db = self.db_read_access()?;
            db.fetch_payref_rebuild_status()?
        };
        if initial_status.is_rebuilt {
            debug!(target: LOG_TARGET, "[PayRef] Payref indexes has already been rebuilt.");
            return Ok(());
        }

        // If we had a previous start metadata, we will use that to continue the rebuild, otherwise we will use the
        // current chain metadata to set a new target rebuild height. All new or re-orged blocks added to the database
        // after this process started will have the correct payref indexes and therefor do not need to be processed.
        let metadata_at_start = if let Some(metadata) = initial_status.metadata_at_start.clone() {
            metadata
        } else {
            let db = self.db_read_access()?;
            db.fetch_chain_metadata()?
        };
        let db_rw_lock = self.db.clone();

        tokio::task::spawn(async move {
            let start_height = initial_status.last_rebuild_height.unwrap_or_default();
            let mut last_status = initial_status.clone();
            debug!(
                target: LOG_TARGET,
                "[PayRef] Starting index rebuilding for heights {} to {}",
                start_height, metadata_at_start.best_block_height()
            );

            let mut initialize_stats = Some(metadata_at_start.best_block_height());
            for height in start_height..=metadata_at_start.best_block_height() {
                // Add a small tokio sleep to allow other tasks to run more freely - this will push out the rebuild a
                // bit, for example, 80_000 blocks will take at least 8_000 seconds longer, just over two hours.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let finalize = height == metadata_at_start.best_block_height();
                let metadata = metadata_at_start.clone();
                let db = db_rw_lock.clone();
                // We use `spawn_blocking` with `.await` here to ensure that the async spawned task will be able to
                // shut down when base node shutdown is triggered
                let res = tokio::task::spawn_blocking(move || {
                    process_payref_for_height(db, height, metadata, initialize_stats, finalize)
                })
                .await;
                match res {
                    Ok(Ok(current_status)) => {
                        last_status = current_status;
                    },
                    Ok(Err(e)) => {
                        error!(
                            target: LOG_TARGET,
                            "[PayRef] Index rebuilding failed. Initial status: {initial_status:?}. Last updated status: {last_status:?} ({e})"
                        );
                        break;
                    },
                    Err(e) => {
                        error!(
                            target: LOG_TARGET,
                            "[PayRef] Index rebuilding failed. Initial status: {initial_status:?}. Last updated status: {last_status:?} ({e})"
                        );
                        break;
                    },
                }
                if initialize_stats.is_some() {
                    initialize_stats = None;
                }
                if finalize || last_status.is_rebuilt {
                    debug!(
                        target: LOG_TARGET,
                        "[PayRef] Starting index rebuilding completed, Final status: {last_status:?}",
                    );
                    break;
                }
            }
        });

        Ok(())
    }

    /// Get the genesis block form the consensus manager
    pub fn fetch_genesis_block(&self) -> ChainBlock {
        self.consensus_manager.get_genesis_block()
    }

    /// Returns a reference to the consensus cosntants at the current height
    pub fn consensus_constants(&self) -> Result<&ConsensusConstants, ChainStorageError> {
        let height = self.get_height()?;
        Ok(self.rules().consensus_constants(height))
    }

    /// Returns a reference to the consensus rules
    pub fn rules(&self) -> &BaseNodeConsensusManager {
        &self.consensus_manager
    }

    // Be careful about making this method public. Rather use `db_and_metadata_read_access`
    // so that metadata and db are read in the correct order so that deadlocks don't occur
    pub fn db_read_access(&self) -> Result<RwLockReadGuard<'_, B>, ChainStorageError> {
        self.db.read().map_err(|e| {
            error!(
                target: LOG_TARGET,
                "An attempt to get a read lock on the blockchain backend failed. {e:?}"
            );
            ChainStorageError::AccessError("Read lock on blockchain backend failed".into())
        })
    }

    #[cfg(test)]
    pub fn test_db_write_access(&self) -> Result<RwLockWriteGuard<'_, B>, ChainStorageError> {
        self.db.write().map_err(|e| {
            error!(
                target: LOG_TARGET,
                "An attempt to get a write lock on the blockchain backend failed. {e:?}"
            );
            ChainStorageError::AccessError("Write lock on blockchain backend failed".into())
        })
    }

    fn db_write_access(&self) -> Result<RwLockWriteGuard<'_, B>, ChainStorageError> {
        self.db.write().map_err(|e| {
            error!(
                target: LOG_TARGET,
                "An attempt to get a write lock on the blockchain backend failed. {e:?}"
            );
            ChainStorageError::AccessError("Write lock on blockchain backend failed".into())
        })
    }

    pub(crate) fn is_add_block_disabled(&self) -> bool {
        self.disable_add_block_flag.load(atomic::Ordering::SeqCst)
    }

    pub(crate) fn set_disable_add_block_flag(&self) {
        self.disable_add_block_flag.store(true, atomic::Ordering::SeqCst);
    }

    pub(crate) fn clear_disable_add_block_flag(&self) {
        self.disable_add_block_flag.store(false, atomic::Ordering::SeqCst);
    }

    pub fn write(&self, transaction: DbTransaction) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        db.write(transaction)
    }

    /// Returns the height of the current longest chain. This method will only fail if there's a fairly serious
    /// synchronisation problem on the database. You can try calling [BlockchainDatabase::try_recover_metadata] in
    /// that case to re-sync the metadata; or else just exit the program.
    pub fn get_height(&self) -> Result<u64, ChainStorageError> {
        let db = self.db_read_access()?;
        Ok(db.fetch_chain_metadata()?.best_block_height())
    }

    /// Return the accumulated proof of work of the longest chain.
    /// The proof of work is returned as the product of total difficulties of all PoW algorithms
    pub fn get_accumulated_difficulty(&self) -> Result<U512, ChainStorageError> {
        let db = self.db_read_access()?;
        Ok(db.fetch_chain_metadata()?.accumulated_difficulty())
    }

    /// Returns a copy of the current blockchain database metadata
    pub fn get_chain_metadata(&self) -> Result<ChainMetadata, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_chain_metadata()
    }

    /// Returns the mined info for every output with this hash, one entry per header it is indexed under. A hash can be
    /// indexed under more than one header, for example across reorg history.
    pub fn fetch_outputs(&self, output_hash: HashOutput) -> Result<Vec<OutputMinedInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_outputs(&output_hash)
    }

    /// Returns the mined info for every input spending this output hash, one entry per header it is indexed under. A
    /// hash can be indexed under more than one header, for example across reorg history.
    pub fn fetch_inputs(&self, output_hash: HashOutput) -> Result<Vec<InputMinedInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_inputs(&output_hash)
    }

    /// Returns the mined info for the given payment reference
    pub fn fetch_mined_info_by_payref(&self, payref: FixedHash) -> Result<MinedInfo, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_mined_info_by_payref(&payref)
    }

    /// Returns the mined info for the given output hash, one entry per header it is indexed under.
    pub fn fetch_mined_info_by_output_hash(
        &self,
        output_hash: HashOutput,
    ) -> Result<Vec<MinedInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_mined_info_by_output_hash(&output_hash)
    }

    pub fn fetch_unspent_output_hash_by_commitment(
        &self,
        commitment: CompressedCommitment,
    ) -> Result<Option<HashOutput>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_unspent_output_hash_by_commitment(&commitment)
    }

    /// Return a list of matching utxos, with each being `None` if not found. If found, the transaction
    /// output, and a boolean indicating if the UTXO was spent as of the current tip.
    pub fn fetch_outputs_with_spend_status_at_tip(
        &self,
        hashes: Vec<HashOutput>,
    ) -> Result<Vec<Option<(TransactionOutput, bool)>>, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_outputs_with_spend_status_up_to(&*db, hashes, u64::MAX)
    }

    /// The TXOs of block `hash` at `height`: its outputs with their spend state at `end_hash`, its inputs, and for
    /// each input the stored instance it spent, or why they are not served (see [`read_on_requested_chain`]).
    pub fn fetch_txos_in_block_on_chain(
        &self,
        height: u64,
        hash: HashOutput,
        end_height: u64,
        end_hash: HashOutput,
    ) -> Result<Result<BlockTxos, NotServed>, ChainStorageError> {
        let db = self.db_read_access()?;
        read_on_requested_chain(&*db, height, &hash, end_height, &end_hash, |db| {
            let outputs = db.fetch_outputs_in_block_with_spend_state(&hash, Some(&end_hash))?;
            let inputs = db.fetch_inputs_in_block(&hash)?;
            let mut spent = Vec::with_capacity(inputs.len());
            for input in &inputs {
                // The instance this block's input spent, which is not necessarily the latest one
                let instance = db
                    .fetch_mined_info_by_output_hash(&input.output_hash())?
                    .into_iter()
                    .find(|info| info.input.as_ref().is_some_and(|i| i.header_hash == hash))
                    .and_then(|info| info.output);
                spent.push(instance);
            }
            Ok((outputs, inputs, spent))
        })
    }

    /// The kernels of block `hash` at `height`, or why they are not served (see [`read_on_requested_chain`]).
    pub fn fetch_kernels_in_block_on_chain(
        &self,
        height: u64,
        hash: HashOutput,
        end_height: u64,
        end_hash: HashOutput,
    ) -> Result<Result<Vec<TransactionKernel>, NotServed>, ChainStorageError> {
        let db = self.db_read_access()?;
        read_on_requested_chain(&*db, height, &hash, end_height, &end_hash, |db| {
            db.fetch_kernels_in_block(&hash)
        })
    }

    pub fn fetch_kernel_by_excess_sig(
        &self,
        excess_sig: CompressedSignature,
    ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_kernel_by_excess_sig(&excess_sig)
    }

    pub fn fetch_kernels_in_block(&self, hash: HashOutput) -> Result<Vec<TransactionKernel>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_kernels_in_block(&hash)
    }

    pub fn fetch_bad_blocks(&self) -> Result<Vec<BadBlock>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_bad_blocks()
    }

    pub fn clear_all_bad_blocks(&self) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        db.clear_all_bad_blocks()
    }

    pub fn fetch_outputs_in_block_with_spend_state(
        &self,
        header_hash: HashOutput,
        spend_status_at_header: Option<HashOutput>,
    ) -> Result<Vec<(TransactionOutput, bool)>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_outputs_in_block_with_spend_state(&header_hash, spend_status_at_header.as_ref())
    }

    pub fn fetch_outputs_in_block(&self, header_hash: HashOutput) -> Result<Vec<TransactionOutput>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_outputs_in_block(&header_hash)
    }

    pub fn fetch_inputs_in_block(&self, header_hash: HashOutput) -> Result<Vec<TransactionInput>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_inputs_in_block(&header_hash)
    }

    /// Returns the number of UTXOs in the current unspent set
    pub fn utxo_count(&self) -> Result<usize, ChainStorageError> {
        let db = self.db_read_access()?;
        db.utxo_count()
    }

    /// Returns the block header at the given block height.
    pub fn fetch_header(&self, height: u64) -> Result<Option<BlockHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        match fetch_header(&*db, height) {
            Ok(header) => Ok(Some(header)),
            Err(err) if err.is_value_not_found() => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Returns the block headers at two heights, read under one read lock so that both come from the same chain.
    pub fn fetch_header_pair(
        &self,
        first_height: u64,
        second_height: u64,
    ) -> Result<(Option<BlockHeader>, Option<BlockHeader>), ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_header_pair(&*db, first_height, second_height)
    }

    /// Returns the outputs of the block with `header_hash`, the block headers at two heights, and the current best
    /// block height, all read under one read lock so that they come from the same chain.
    pub fn fetch_outputs_in_block_and_header_pair(
        &self,
        header_hash: HashOutput,
        first_height: u64,
        second_height: u64,
    ) -> Result<(Vec<TransactionOutput>, Option<BlockHeader>, Option<BlockHeader>, u64), ChainStorageError> {
        let db = self.db_read_access()?;
        let outputs = db.fetch_outputs_in_block(&header_hash)?;
        let (first, second) = fetch_header_pair(&*db, first_height, second_height)?;
        let best_block_height = db.fetch_chain_metadata()?.best_block_height();
        Ok((outputs, first, second, best_block_height))
    }

    /// The outputs of block `hash` at `height`, or why they are not served (see [`read_on_requested_chain`]).
    pub(crate) fn fetch_outputs_in_block_on_chain(
        &self,
        height: u64,
        hash: HashOutput,
        end_height: u64,
        end_hash: HashOutput,
    ) -> Result<Result<Vec<TransactionOutput>, NotServed>, ChainStorageError> {
        let db = self.db_read_access()?;
        let metadata = db.fetch_chain_metadata()?;
        if !committed_outputs_are_consistent(&*db, &metadata)? {
            return Ok(Err(NotServed::OutputRebuild));
        }
        read_on_requested_chain(&*db, height, &hash, end_height, &end_hash, |db| {
            db.fetch_outputs_in_block(&hash)
        })
    }

    /// Validates that `start_hash` and `end_hash` exist, have stored block bodies at or below the committed tip, and
    /// that committed outputs are not currently being rebuilt by horizon sync.
    pub(crate) fn validate_sync_utxos_by_block_range(
        &self,
        start_hash: HashOutput,
        end_hash: HashOutput,
    ) -> Result<Result<(Option<BlockHeader>, Option<BlockHeader>), NotServed>, ChainStorageError> {
        let db = self.db_read_access()?;
        let metadata = db.fetch_chain_metadata()?;
        if !committed_outputs_are_consistent(&*db, &metadata)? {
            return Ok(Err(NotServed::OutputRebuild));
        }
        let tip_height = metadata.best_block_height();
        let start_header = fetch_header_by_block_hash(&*db, start_hash)?;
        let end_header = fetch_header_by_block_hash(&*db, end_hash)?;
        if start_header.as_ref().is_some_and(|h| h.height > tip_height) ||
            end_header.as_ref().is_some_and(|h| h.height > tip_height)
        {
            return Ok(Err(NotServed::BodyNotStored));
        }
        Ok(Ok((start_header, end_header)))
    }

    /// Returns the block header at `height` only if `height` is at or below the committed block tip.
    pub(crate) fn fetch_committed_header(&self, height: u64) -> Result<Option<BlockHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        let tip_height = db.fetch_chain_metadata()?.best_block_height();
        if height > tip_height {
            return Ok(None);
        }
        match fetch_header(&*db, height) {
            Ok(header) => Ok(Some(header)),
            Err(err) if err.is_value_not_found() => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Returns the current chain metadata and, for each signature, the committed block header containing its kernel (if
    /// mined at or below the committed tip), all read under one read lock.
    pub(crate) fn fetch_committed_kernels_info(
        &self,
        excess_sigs: Vec<CompressedSignature>,
    ) -> Result<CommittedKernelsInfo, ChainStorageError> {
        let db = self.db_read_access()?;
        let metadata = db.fetch_chain_metadata()?;
        let tip_height = metadata.best_block_height();
        let mut results = Vec::with_capacity(excess_sigs.len());
        for excess_sig in &excess_sigs {
            let mined = match db.fetch_kernel_by_excess_sig(excess_sig)? {
                Some((_, block_hash)) => {
                    fetch_committed_header_by_hash(&*db, &block_hash, tip_height)?.map(|header| (block_hash, header))
                },
                None => None,
            };
            results.push(mined);
        }
        Ok((metadata, results))
    }

    /// Returns the unspent outputs at the committed tip for `hashes`, or `Ok(None)` if committed outputs are currently
    /// being rebuilt by horizon sync.
    pub(crate) fn fetch_committed_unspent_outputs(
        &self,
        hashes: Vec<HashOutput>,
    ) -> Result<Option<Vec<TransactionOutput>>, ChainStorageError> {
        let db = self.db_read_access()?;
        let metadata = db.fetch_chain_metadata()?;
        if !committed_outputs_are_consistent(&*db, &metadata)? {
            return Ok(None);
        }
        let tip_height = metadata.best_block_height();
        let statuses = fetch_outputs_with_spend_status_up_to(&*db, hashes, tip_height)?;
        let outputs = statuses
            .into_iter()
            .flatten()
            .filter_map(|(output, spent)| (!spent).then_some(output))
            .collect();
        Ok(Some(outputs))
    }

    /// Returns the chain metadata and latest committed mined info for `hashes`, or `Ok(None)` if committed outputs are
    /// currently being rebuilt by horizon sync.
    pub(crate) fn fetch_committed_outputs_mined_info(
        &self,
        hashes: Vec<HashOutput>,
    ) -> Result<Option<CommittedOutputsMinedInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        let metadata = db.fetch_chain_metadata()?;
        if !committed_outputs_are_consistent(&*db, &metadata)? {
            return Ok(None);
        }
        let tip_height = metadata.best_block_height();
        let mut result = Vec::with_capacity(hashes.len());
        for hash in hashes {
            result.push(fetch_latest_committed_output(&*db, &hash, tip_height)?);
        }
        Ok(Some((metadata, result)))
    }

    /// Returns the chain metadata and latest committed lifecycle for `hashes`, checking that `must_include_header` (if
    /// given) is on the committed chain and that committed outputs are not being rebuilt by horizon sync.
    pub(crate) fn fetch_committed_latest_mined_infos(
        &self,
        hashes: Vec<HashOutput>,
        must_include_header: Option<HashOutput>,
    ) -> Result<Result<CommittedQueryDeletedResult, NotServed>, ChainStorageError> {
        let db = self.db_read_access()?;
        let metadata = db.fetch_chain_metadata()?;
        if !committed_outputs_are_consistent(&*db, &metadata)? {
            return Ok(Err(NotServed::OutputRebuild));
        }
        let tip_height = metadata.best_block_height();
        if let Some(required_hash) = must_include_header &&
            fetch_committed_header_by_hash(&*db, &required_hash, tip_height)?.is_none()
        {
            return Ok(Err(NotServed::NotOnChain));
        }
        let mut result = Vec::with_capacity(hashes.len());
        for hash in hashes {
            let mut committed_infos = Vec::new();
            for info in db.fetch_mined_info_by_output_hash(&hash)? {
                if let Some(clean) = sanitize_committed_mined_info(&*db, info, tip_height)? {
                    committed_infos.push(clean);
                }
            }
            result.push(MinedInfo::latest(committed_infos));
        }
        Ok(Ok((metadata, result)))
    }

    /// Returns the block header at the given block height.
    pub fn fetch_chain_header(&self, height: u64) -> Result<ChainHeader, ChainStorageError> {
        let db = self.db_read_access()?;
        let chain_header = db.fetch_chain_header_by_height(height)?;
        Ok(chain_header)
    }

    pub fn fetch_header_containing_kernel_mmr(&self, mmr_position: u64) -> Result<ChainHeader, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_header_containing_kernel_mmr(mmr_position)
    }

    /// Find the first matching header in a list of block hashes, returning the index of the match and the BlockHeader.
    /// Or None if not found.
    pub fn find_headers_after_hash<I: IntoIterator<Item = HashOutput>>(
        &self,
        ordered_hashes: I,
        count: u64,
    ) -> Result<Option<(usize, Vec<BlockHeader>)>, ChainStorageError> {
        let db = self.db_read_access()?;
        for (i, hash) in ordered_hashes.into_iter().enumerate() {
            if hash.len() != 32 {
                return Err(ChainStorageError::InvalidArguments {
                    func: "find_headers_after_hash",
                    arg: "ordered_hashes",
                    message: format!(
                        "Hash at index {} was an invalid length. Expected 32 but got {}",
                        i,
                        hash.len()
                    ),
                });
            }

            match fetch_header_by_block_hash(&*db, hash)? {
                Some(header) => {
                    if count == 0 {
                        return Ok(Some((i, Vec::new())));
                    }

                    let end_height =
                        header
                            .height
                            .checked_add(count)
                            .ok_or_else(|| ChainStorageError::InvalidArguments {
                                func: "find_headers_after_hash",
                                arg: "count",
                                message: "count + block height will overflow u64".into(),
                            })?;
                    let headers = fetch_headers(&*db, header.height.saturating_add(1), end_height)?;
                    return Ok(Some((i, headers)));
                },
                None => continue,
            };
        }
        Ok(None)
    }

    pub fn fetch_block_timestamps(&self, start_hash: HashOutput) -> Result<RollingVec<EpochTime>, ChainStorageError> {
        let start_header =
            self.fetch_header_by_block_hash(start_hash)?
                .ok_or_else(|| ChainStorageError::ValueNotFound {
                    entity: "BlockHeader",
                    field: "start_hash",
                    value: start_hash.to_hex(),
                })?;
        let constants = self.consensus_manager.consensus_constants(start_header.height);
        let timestamp_window = constants.median_timestamp_count();
        let start_window = start_header.height.saturating_sub(timestamp_window as u64);

        let timestamps = self
            .fetch_headers(start_window..=start_header.height)?
            .iter()
            .map(|h| h.timestamp)
            .collect::<Vec<_>>();

        let mut rolling = RollingVec::new(timestamp_window);
        rolling.extend(timestamps);
        Ok(rolling)
    }

    /// Fetch the accumulated data stored for this header
    pub fn fetch_header_accumulated_data(
        &self,
        hash: HashOutput,
    ) -> Result<Option<BlockHeaderAccumulatedData>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_header_accumulated_data(&hash)
    }

    /// Store the provided headers. This function does not do any validation and assumes the inserted header has already
    /// been validated.
    pub fn insert_valid_headers(&self, headers: Vec<ChainHeader>) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        insert_headers(&mut *db, headers)
    }

    /// Returns the set of block headers between `start` and up to and including `end_inclusive`
    pub fn fetch_headers<T: RangeBounds<u64>>(&self, bounds: T) -> Result<Vec<BlockHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        let (start, mut end) = convert_to_option_bounds(bounds);
        if end.is_none() {
            // `(n..)` means fetch block headers until this node's tip
            end = Some(db.fetch_last_header()?.height);
        }
        let (start, end) = (start.unwrap_or(0), end.unwrap());

        if start > end {
            return Ok(Vec::new());
        }

        fetch_headers(&*db, start, end)
    }

    /// Returns the set of block headers between `start` and up to and including `end_inclusive`
    pub fn fetch_chain_headers<T: RangeBounds<u64>>(&self, bounds: T) -> Result<Vec<ChainHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        let (start, mut end) = convert_to_option_bounds(bounds);
        if end.is_none() {
            // `(n..)` means fetch block headers until this node's tip
            end = Some(db.fetch_last_header()?.height);
        }
        let (start, end) = (start.unwrap_or(0), end.unwrap());

        fetch_chain_headers(&*db, start, end)
    }

    /// Returns the block header corresponding to the provided BlockHash
    pub fn fetch_header_by_block_hash(&self, hash: HashOutput) -> Result<Option<BlockHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_header_by_block_hash(&*db, hash)
    }

    /// As [`Self::fetch_header_by_block_hash`], together with the chain metadata read under the same lock, so that the
    /// header height can be compared with the tip consistently
    pub fn fetch_header_by_block_hash_with_metadata(
        &self,
        hash: HashOutput,
    ) -> Result<(Option<BlockHeader>, ChainMetadata), ChainStorageError> {
        let db = self.db_read_access()?;
        Ok((fetch_header_by_block_hash(&*db, hash)?, db.fetch_chain_metadata()?))
    }

    /// Returns a connected header in the main chain by block hash
    pub fn fetch_chain_header_by_block_hash(&self, hash: HashOutput) -> Result<Option<ChainHeader>, ChainStorageError> {
        let db = self.db_read_access()?;

        if let Some(header) = fetch_header_by_block_hash(&*db, hash)? {
            let accumulated_data =
                db.fetch_header_accumulated_data(&hash)?
                    .ok_or_else(|| ChainStorageError::ValueNotFound {
                        entity: "BlockHeaderAccumulatedData",
                        field: "hash",
                        value: hash.to_hex(),
                    })?;

            let height = header.height;
            let header = ChainHeader::try_construct(header, accumulated_data).ok_or_else(|| {
                ChainStorageError::DataInconsistencyDetected {
                    function: "fetch_chain_header_by_block_hash",
                    details: format!(
                        "Mismatch between header and accumulated data for header {hash} ({height}). This indicates an \
                         inconsistency in the blockchain database"
                    ),
                }
            })?;
            Ok(Some(header))
        } else {
            Ok(None)
        }
    }

    /// Returns the header at the tip of the chain according to local chain metadata
    pub fn fetch_tip_header(&self) -> Result<ChainHeader, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_tip_header()
    }

    /// Fetches the last  header that was added, might be past the tip, as the block body between this last  header and
    /// actual tip might not have been added yet
    pub fn fetch_last_header(&self) -> Result<BlockHeader, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_last_header()
    }

    /// Fetches the last chain header that was added, might be past the tip, as the block body between this last chain
    /// header and actual tip might not have been added yet
    pub fn fetch_last_chain_header(&self) -> Result<ChainHeader, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_last_chain_header()
    }

    /// Returns the sum of all kernels
    pub fn fetch_kernel_commitment_sum(&self, at_hash: &HashOutput) -> Result<CompressedCommitment, ChainStorageError> {
        Ok(self.fetch_block_accumulated_data(*at_hash)?.kernel_sum().clone())
    }

    /// Returns `n` hashes from height _h - offset_ where _h_ is the tip header height back to `h - n - offset`.
    pub fn fetch_block_hashes_from_header_tip(
        &self,
        n: usize,
        offset: usize,
    ) -> Result<Vec<HashOutput>, ChainStorageError> {
        if n == 0 {
            return Ok(Vec::new());
        }

        let db = self.db_read_access()?;
        let tip_header = db.fetch_last_header()?;
        let end_height = match tip_header.height.checked_sub(offset as u64) {
            Some(h) => h,
            None => {
                return Ok(Vec::new());
            },
        };
        let start = end_height.saturating_sub((n as u64).saturating_sub(1));
        let headers = fetch_headers(&*db, start, end_height)?;
        Ok(headers.into_iter().map(|h| h.hash()).rev().collect())
    }

    pub fn fetch_block_accumulated_data(&self, at_hash: HashOutput) -> Result<BlockAccumulatedData, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_block_accumulated_data(&at_hash)?
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "BlockAccumulatedData",
                field: "at_hash",
                value: at_hash.to_hex(),
            })
    }

    pub fn fetch_block_accumulated_data_by_height(
        &self,
        height: u64,
    ) -> Result<BlockAccumulatedData, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_block_accumulated_data_by_height(height).or_not_found(
            "BlockAccumulatedData",
            "height",
            height.to_string(),
        )
    }

    /// Returns the orphan block with the given hash.
    pub fn fetch_orphan(&self, hash: HashOutput) -> Result<Block, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_orphan(&*db, hash)
    }

    pub fn orphan_count(&self) -> Result<usize, ChainStorageError> {
        let db = self.db_read_access()?;
        db.orphan_count()
    }

    /// Returns the set of target difficulties for the specified proof of work algorithm. The calculated target
    /// difficulty will be for the given height i.e calculated from the previous header backwards until the target
    /// difficulty window is populated according to consensus constants for the given height.
    pub fn fetch_target_difficulty_for_next_block(
        &self,
        pow_algo: PowAlgorithm,
        current_block_hash: HashOutput,
    ) -> Result<TargetDifficultyWindow, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_target_difficulty_for_next_block(&*db, &self.consensus_manager, pow_algo, &current_block_hash)
    }

    pub fn fetch_target_difficulties_for_next_block(
        &self,
        current_block_hash: HashOutput,
    ) -> Result<TargetDifficulties, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_target_difficulties_for_next_block(&*db, &self.consensus_manager, &current_block_hash)
    }

    /// Returns the target difficulty the proof of work of the given block had to clear, i.e. its stored (unadjusted)
    /// target difficulty with the TIP-RFC-MT-0004 same-algorithm backoff applied. This is not stored, so it is
    /// recomputed from the PoW algorithms of the preceding headers. It equals the stored target where no backoff
    /// applies.
    pub fn fetch_adjusted_target_difficulty(&self, block_hash: HashOutput) -> Result<Difficulty, ChainStorageError> {
        let db = self.db_read_access()?;
        adjusted_target_difficulty(&*db, &self.consensus_manager, &block_hash)
    }

    pub fn prepare_new_block(&self, template: NewBlockTemplate) -> Result<Block, ChainStorageError> {
        let NewBlockTemplate { header, mut body, .. } = template;
        if header.height == 0 {
            return Err(ChainStorageError::InvalidArguments {
                func: "prepare_new_block",
                arg: "template",
                message: "Invalid height for NewBlockTemplate: must be greater than 0".to_string(),
            });
        }

        body.sort();
        let mut header = BlockHeader::from(header);
        let prev_block_height = header.height.saturating_sub(1);
        let min_height = header.height.saturating_sub(
            self.consensus_manager
                .consensus_constants(header.height)
                .median_timestamp_count() as u64,
        );

        let db = self.db_read_access()?;
        let tip_header = db.fetch_tip_header()?;
        if header.height != tip_header.height().saturating_add(1) {
            return Err(ChainStorageError::InvalidArguments {
                func: "prepare_new_block",
                arg: "template",
                message: format!(
                    "Expected new block template height to be {} but was {}",
                    tip_header.height().saturating_add(1),
                    header.height
                ),
            });
        }
        if header.prev_hash != *tip_header.hash() {
            return Err(ChainStorageError::InvalidArguments {
                func: "prepare_new_block",
                arg: "template",
                message: format!(
                    "Expected new block template previous hash to be set to the current tip hash ({}) but was {}",
                    tip_header.hash(),
                    header.prev_hash,
                ),
            });
        }

        let timestamps = fetch_headers(&*db, min_height, prev_block_height)?
            .iter()
            .map(|h| h.timestamp)
            .collect::<Vec<_>>();
        if timestamps.is_empty() {
            return Err(ChainStorageError::DataInconsistencyDetected {
                function: "prepare_new_block",
                details: format!(
                    "No timestamps were returned within heights {} - {} by the database despite the tip header height \
                     being {}",
                    min_height,
                    prev_block_height,
                    tip_header.height()
                ),
            });
        }

        let median_timestamp = calc_median_timestamp(&timestamps)?;
        // If someone advanced the median timestamp such that the local time is less than the median timestamp, we need
        // to increase the timestamp to be greater than the median timestamp otherwise the block wont be accepted by
        // nodes, they cannot increase it by more than the FTL so there is an upperbound here
        while median_timestamp >= header.timestamp {
            header.timestamp = median_timestamp
                .checked_add(EpochTime::from(1))
                .ok_or(ChainStorageError::UnexpectedResult("Timestamp overflowed".to_string()))?;
        }
        let mut block = Block { header, body };
        let roots = calculate_mmr_roots(&*db, self.rules(), &block)?;
        block.header.kernel_mr = roots.kernel_mr;
        block.header.kernel_mmr_size = roots.kernel_mmr_size;
        block.header.input_mr = roots.input_mr;
        block.header.output_mr = roots.output_mr;
        block.header.block_output_mr = roots.block_output_mr;
        block.header.output_smt_size = roots.output_smt_size;
        block.header.validator_node_mr = roots.validator_node_mr;
        block.header.validator_node_size = roots.validator_node_size;
        Ok(block)
    }

    /// `calculate_mmr_roots` takes a _pre-sorted_ block body and calculates the MMR roots for it.
    pub fn calculate_mmr_roots(&self, block: Block) -> Result<(Block, MmrRoots), ChainStorageError> {
        let db = self.db_read_access()?;
        if !block.body.is_sorted() {
            return Err(ChainStorageError::InvalidBlock(
                "calculate_mmr_roots expected a sorted block body, however the block body was not sorted".to_string(),
            ));
        };
        // let mut smt = self.smt_write_access()?;
        let mmr_roots = match calculate_mmr_roots(&*db, self.rules(), &block) {
            Ok(v) => v,
            Err(e) => {
                // if let ChainStorageError::CannotCalculateNonTipMmr(_) = e {
                //     warn!(target: LOG_TARGET, "Cannot calculate non tip MMR, this is expected if the block is not in
                // the main chain. SMT will be reset to the tip.");     // Do not recalc smt, it has not
                // changed.     return Err(e);
                // }
                // some error happend, lets reset the smt to its starting state
                // warn!(target: LOG_TARGET, "Reloading SMT into memory from stored db via calculate root due to '{}'",
                // e); *smt = db.calculate_tip_smt()?;
                return Err(e);
            },
        };
        Ok((block, mmr_roots))
    }

    /// Fetches the total merkle mountain range node count up to the specified height.
    pub fn fetch_mmr_size(&self, tree: MmrTree) -> Result<u64, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_mmr_size(tree)
    }

    pub fn get_validator_node(
        &self,
        sidechain_pk: Option<CompressedPublicKey>,
        public_key: CompressedPublicKey,
    ) -> Result<Option<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.get_validator_node(sidechain_pk.as_ref(), public_key)
    }

    /// Tries to add a block to the longest chain.
    ///
    /// The block is added to the longest chain if and only if
    ///   * Block block is not already in the database, AND
    ///   * The block is next in the chain, AND
    ///   * The Validator passes
    ///   * There are no problems with the database backend (e.g. disk full)
    ///
    /// If the block is _not_ next in the chain, the block will be added to the orphan pool if the orphan validator
    /// passes, and then the database is checked for whether there has been a chain reorganisation.
    ///
    /// # Returns
    ///
    /// An error is returned if
    /// * there was a problem accessing the database,
    /// * the validation fails, and the main chain did not change
    ///
    /// Otherwise the function returns successfully, with the outcome's `result` one of
    ///   * `BlockExists`: the block has already been added; No action was taken.
    ///   * `Ok`: One block was added to the main chain, and all validation checks passed
    ///   * `OrphanBlock`: The main chain did not change. The block was added as an orphan.
    ///   * `ChainReorg`: The main chain was reorganised.
    ///
    /// `result` is the net change from the tip before the call. The block that was added need not be part of it: a
    /// reorg can fail on another block, after which the node keeps the strongest valid chain it holds. The blocks that
    /// failed are listed in the outcome's `rejected`, each with whether the sender of this block is to blame for it.
    ///
    /// If an error does occur while writing the new block parts, all changes are reverted before returning. Once the
    /// main chain has changed, an error is never returned: the change is.
    pub fn add_block(&self, candidate_block: Arc<Block>) -> Result<AddBlockOutcome, ChainStorageError> {
        let timer = Instant::now();

        let block_hash = candidate_block.hash();
        if self.is_add_block_disabled() {
            warn!(
                target: LOG_TARGET,
                "add_block is disabled, node busy syncing. Ignoring candidate block #{} ({})",
                candidate_block.header.height,
                block_hash,
            );
            return Err(ChainStorageError::AddBlockOperationLocked);
        }

        let new_height = candidate_block.header.height;
        // This is important, we ask for a write lock to disable all read access to the db. The sync process sets
        // the add_block disable flag,  but we can have a race condition between the two especially
        // since the orphan validation can take some time during big blocks as it does Rangeproof and
        // metadata signature validation. Because the sync process first acquires a read_lock then a
        // write_lock, and the RWLock will be prioritised, the add_block write lock will be given out
        // before the sync write_lock.
        trace!(
            target: LOG_TARGET,
            "[add_block] waiting for write access to add block block #{} '{}'",
            new_height,
            block_hash.to_hex(),
        );
        let before_lock = timer.elapsed();
        let mut db = self.db_write_access()?;
        let after_lock = timer.elapsed();
        trace!(
            target: LOG_TARGET,
            "[add_block] acquired write access db lock for block #{} '{}' in {:.2?}",
            new_height,
            block_hash.to_hex(),
            after_lock.saturating_sub(before_lock),
        );

        // If this is true, we already got the header in our database due to header-sync, between us starting the
        // process of processing an incoming block and now getting a write-lock on the database. Block-sync will
        // download the body for us, so we can safely exit here.
        if db.contains(&DbKey::HeaderHash(block_hash))? {
            return Ok(AddBlockOutcome {
                result: BlockAddResult::BlockExists,
                rejected: vec![],
            });
        }
        let (is_bad_block, reason) = db.bad_block_exists(block_hash)?;
        if is_bad_block {
            return Err(ChainStorageError::ValidationError {
                source: ValidationError::BadBlockFound {
                    hash: block_hash.to_hex(),
                    reason,
                },
            });
        }

        // the only fast check we can perform that is slightly expensive to fake is a min difficulty check, this is
        // done as soon as we receive the block before we do any processing on it. A proper proof of
        // work is done as soon as we can link it to the main chain. Full block validation only happens
        // when the proof of work is higher than the main chain and we want to add the block to the main
        // chain.
        let outcome = add_block(
            &mut *db,
            &self.config,
            &self.consensus_manager,
            &*self.validators.block,
            &*self.validators.header,
            self.consensus_manager.chain_strength_comparer(),
            candidate_block,
        )?;

        // If blocks were added and the node is in pruned mode, perform pruning. The chain change is already committed
        // here, so a failure from now on is logged rather than returned: returning it would hide the change (and any
        // rejected block) from the caller.
        if outcome.result.was_chain_modified() {
            match db.fetch_chain_metadata() {
                Ok(metadata) => info!(
                    target: LOG_TARGET,
                    "Best chain is now at height: {}",
                    metadata.best_block_height()
                ),
                Err(e) => warn!(target: LOG_TARGET, "Failed to fetch chain metadata after adding a block: {e}"),
            }
            // Skip inline pruning if background pruning is already handling it
            if self.is_background_pruning.load(atomic::Ordering::SeqCst) {
                debug!(
                    target: LOG_TARGET,
                    "Background pruning is active, skipping inline prune_database_if_needed."
                );
            } else {
                if let Err(e) =
                    prune_database_if_needed(&mut *db, self.config.pruning_horizon, self.config.pruning_interval)
                {
                    warn!(target: LOG_TARGET, "Failed to prune the database after adding a block: {e}");
                }
            }
        }

        // Clean up orphan pool
        if let Err(e) = cleanup_orphans(&mut *db, self.config.orphan_storage_capacity) {
            warn!(target: LOG_TARGET, "Failed to clean up orphans: {e}");
        }

        debug!(
            target: LOG_TARGET,
            "[add_block] released write access db lock for block #{} in {:.2?}, `add_block` result: {}, {} block(s) \
             rejected",
            new_height, timer.elapsed().saturating_sub(after_lock), outcome.result, outcome.rejected.len()
        );
        Ok(outcome)
    }

    /// Clean out the entire orphan pool
    pub fn cleanup_orphans(&self) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        cleanup_orphans(&mut *db, self.config.orphan_storage_capacity)?;
        Ok(())
    }

    pub fn clear_all_pending_headers(&self) -> Result<usize, ChainStorageError> {
        let db = self.db_write_access()?;
        db.clear_all_pending_headers()
    }

    /// Clean out the entire orphan pool
    pub fn cleanup_all_orphans(&self) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        cleanup_orphans(&mut *db, 0)?;
        Ok(())
    }

    fn insert_block(&self, block: Arc<ChainBlock>) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;

        let mut txn = DbTransaction::new();
        insert_best_block(&mut txn, block)?;
        db.write(txn)
    }

    fn store_pruning_horizon(&self, pruning_horizon: u64) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        store_pruning_horizon(&mut *db, pruning_horizon)
    }

    /// Prunes the blockchain up to and including the given height
    pub fn prune_to_height(&self, height: u64) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        prune_to_height(&mut *db, height)
    }

    /// Fetch a block from the blockchain database.
    ///
    /// # Returns
    /// This function returns an [HistoricalBlock] instance, which can be converted into a standard [Block], but also
    /// contains some additional information given its retrospective perspective that will be of interest to block
    /// explorers. For example, we know whether the outputs of this block have subsequently been spent or not and how
    /// many blocks have been mined on top of this block.
    ///
    /// `fetch_block` can return a `ChainStorageError` in the following cases:
    /// * There is an access problem on the back end.
    /// * The height is beyond the current chain tip.
    /// * The height is lower than the block at the pruning horizon.
    pub fn fetch_block(&self, height: u64, compact: bool) -> Result<HistoricalBlock, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_block(&*db, height, compact)
    }

    /// Returns the set of blocks according to the bounds
    pub fn fetch_blocks<T: RangeBounds<u64>>(
        &self,
        bounds: T,
        compact: bool,
    ) -> Result<Vec<HistoricalBlock>, ChainStorageError> {
        let db = self.db_read_access()?;
        let (mut start, mut end) = convert_to_option_bounds(bounds);

        let metadata = db.fetch_chain_metadata()?;

        if start.is_none() {
            // `(..n)` means fetch blocks with the lowest height possible until `n`
            start = Some(metadata.pruned_height());
        }
        if end.is_none() {
            // `(n..)` means fetch blocks until this node's tip
            end = Some(metadata.best_block_height());
        }

        let (start, end) = (start.unwrap(), end.unwrap());

        if end > metadata.best_block_height() {
            return Err(ChainStorageError::ValueNotFound {
                entity: "Block",
                field: "end height",
                value: end.to_string(),
            });
        }

        trace!(target: LOG_TARGET, "Fetching blocks {start}-{end}");
        let blocks = fetch_blocks(&*db, start, end, compact)?;
        trace!(target: LOG_TARGET, "Fetched {} block(s)", blocks.len());

        Ok(blocks)
    }

    /// Attempt to fetch the block corresponding to the provided hash from the main chain
    pub fn fetch_block_by_hash(
        &self,
        hash: BlockHash,
        compact: bool,
    ) -> Result<Option<HistoricalBlock>, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_block_by_hash(&*db, hash, compact)
    }

    /// Attempt to fetch the block corresponding to the provided hash from the main chain
    pub fn fetch_orphan_blocks(&self) -> Result<Vec<ChainHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_orphan_blocks(&*db)
    }

    /// Attempt to fetch the block corresponding to the provided kernel hash from the main chain, if the block is past
    /// pruning horizon, it will return Ok<None>
    pub fn fetch_block_with_kernel(
        &self,
        excess_sig: CompressedSignature,
    ) -> Result<Option<HistoricalBlock>, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_block_by_kernel_signature(&*db, excess_sig)
    }

    /// Attempt to fetch the block corresponding to the provided utxo hash from the main chain, if the block is past
    /// pruning horizon, it will return Ok<None>
    pub fn fetch_block_with_utxo(
        &self,
        commitment: CompressedCommitment,
    ) -> Result<Option<HistoricalBlock>, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_block_by_utxo_commitment(&*db, &commitment)
    }

    /// Returns true if this block exists in the chain, or is orphaned.
    pub fn chain_block_or_orphan_block_exists(&self, hash: BlockHash) -> Result<bool, ChainStorageError> {
        let db = self.db_read_access()?;
        // we need to check if the block accumulated data exists, and the header might exist without a body
        Ok(db.fetch_block_accumulated_data(&hash)?.is_some() || db.contains(&DbKey::OrphanBlock(hash))?)
    }

    /// Returns true if this block header in the chain, or is orphaned.
    pub fn chain_header_or_orphan_exists(&self, hash: BlockHash) -> Result<bool, ChainStorageError> {
        let db = self.db_read_access()?;
        Ok(db.contains(&DbKey::HeaderHash(hash))? || db.contains(&DbKey::OrphanBlock(hash))?)
    }

    /// The Tari RandomX VM key for `header`, resolved along its own chain when its ancestry is held (on the main chain
    /// or in the orphan pool). Nothing past the parent is read when `header`'s height does not follow it, or its key
    /// height is below `oldest_key_height`.
    pub fn fetch_vm_key_for_held_ancestry(
        &self,
        header: BlockHeader,
        oldest_key_height: u64,
    ) -> Result<CandidateVmKey, ChainStorageError> {
        let db = self.db_read_access()?;
        let Some(parent) = fetch_header_if_held(&*db, &header.prev_hash)? else {
            return Ok(CandidateVmKey::UnknownAncestry);
        };
        if header.height != parent.height().saturating_add(1) {
            return Ok(CandidateVmKey::WrongHeight {
                parent_height: parent.height(),
            });
        }
        if tari_rx_vm_key_height(header.height) < oldest_key_height {
            return Ok(CandidateVmKey::KeyTooOld);
        }
        match get_vm_key_above_parent(&*db, header.height, parent) {
            Ok((vm_key, _)) => Ok(CandidateVmKey::Held(vm_key)),
            // An orphan further down is gone, so the ancestry is not held after all
            Err(ChainStorageError::ValueNotFound { .. }) => Ok(CandidateVmKey::UnknownAncestry),
            Err(e) => Err(e),
        }
    }

    /// The header with `hash`, on the main chain or in the orphan pool, if we hold it
    pub fn fetch_held_header(&self, hash: HashOutput) -> Result<Option<ChainHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        fetch_header_if_held(&*db, &hash)
    }

    /// The lowest height at which a committed header used the monero `seed`, or `None` if none has
    pub fn fetch_monero_seed_height(&self, seed: Vec<u8>) -> Result<Option<u64>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_monero_seed_height(&seed)
    }

    /// Returns true if this block exists in the chain, or is orphaned.
    pub fn bad_block_exists(&self, hash: BlockHash) -> Result<(bool, String), ChainStorageError> {
        let db = self.db_read_access()?;
        db.bad_block_exists(hash)
    }

    /// Atomically commit the provided transaction to the database backend. This function does not update the metadata.
    pub fn commit(&self, txn: DbTransaction) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        db.write(txn)
    }

    /// Rewind the blockchain state to the block height given and return the blocks that were removed and orphaned.
    ///
    /// The operation will fail if
    /// * The block height is in the future
    pub fn rewind_to_height(&self, height: u64) -> Result<Vec<Arc<ChainBlock>>, ChainStorageError> {
        let mut db = self.db_write_access()?;
        rewind_to_height(&mut *db, height)
    }

    /// Rewind the blockchain state to the block hash making the block at that hash the new tip.
    /// Returns the removed blocks.
    ///
    /// The operation will fail if the block hash does not exist. On a pruned node, a block below the pruned height
    /// resets the chain to the genesis block instead, as `rewind_to_height` does.
    pub fn rewind_to_hash(&self, hash: BlockHash) -> Result<Vec<Arc<ChainBlock>>, ChainStorageError> {
        let mut db = self.db_write_access()?;
        rewind_to_hash(&mut *db, hash)
    }

    /// Rewinds to `split_hash` to make way for a header chain ending at `pending_tip`. A rewind that would reset this
    /// pruned node to the genesis block is refused unless the pending chain is stronger than the chain a reset has to
    /// beat, and is done only as `reset` allows; none of these refusals writes anything. Checked under the same lock as
    /// the rewind, so nothing can move in between.
    pub(crate) fn rewind_for_pending_chain(
        &self,
        split_hash: BlockHash,
        pending_tip: ChainHeader,
        reset: ResetPermission,
    ) -> Result<PendingChainRewind, ChainStorageError> {
        let mut db = self.db_write_access()?;
        let comparer = self.consensus_manager.chain_strength_comparer();
        if let Some(reference) = reset_reference(&*db, comparer, split_hash)? {
            if comparer.compare(&pending_tip, &reference) != Ordering::Greater {
                return Ok(PendingChainRewind::Refused);
            }
            if reset == ResetPermission::NotYet {
                return Ok(PendingChainRewind::WouldReset);
            }
        } else {
            if reset == ResetPermission::Required {
                return Ok(PendingChainRewind::NoLongerResets);
            }
            remember_lost_header_tip(&mut *db, comparer, split_hash)?;
        }
        let (blocks, was_reset) = rewind_or_reset_to_hash(&mut *db, split_hash)?;
        if was_reset {
            Ok(PendingChainRewind::Reset(blocks))
        } else {
            Ok(PendingChainRewind::Rewound(blocks))
        }
    }

    /// Records the block `hash` at `height`, whose committed body failed validation, as bad. If it is our header at
    /// that height above the block tip, the headers from it up are deleted in the same write: the chain they describe
    /// is invalid from that block on.
    pub(crate) fn insert_bad_body(
        &self,
        hash: BlockHash,
        height: u64,
        reason: String,
    ) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        let mut txn = DbTransaction::new();
        txn.delete_orphan(hash);
        txn.insert_bad_block(hash, height, reason);
        let best_block_height = db.fetch_chain_metadata()?.best_block_height();
        let is_our_header = db
            .fetch_chain_header_by_height(height)
            .optional()?
            .is_some_and(|header| *header.hash() == hash);
        if height > best_block_height && is_our_header {
            let last_header_height = db.fetch_last_header()?.height;
            for header_height in (height..=last_header_height).rev() {
                txn.delete_header(header_height);
            }
        }
        db.write(txn)
    }

    /// The chain a chain from the split at `split_hash` has to beat, if replacing ours would reset this pruned node to
    /// the genesis block
    pub(crate) fn reset_reference(&self, split_hash: BlockHash) -> Result<Option<ChainHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        reset_reference(&*db, self.consensus_manager.chain_strength_comparer(), split_hash)
    }

    /// This method will compare all chain tips the node currently knows about. This includes
    /// all tips in the orphan pool and the main active chain. It will swap the main active
    /// chain to the highest pow chain
    /// This is typically used after a sync, which commits blocks without linking the orphans held on them, and when
    /// an attempted sync failed to sync to the expected height and we are not sure if the new chain is higher than
    /// the old one. Orphans that build on any main chain block with a body at or above the pruned height are linked
    /// first, so that they are among the tips.
    ///
    /// Returns the net change to the main chain, and the blocks that failed on the way, for the caller to publish.
    pub fn swap_to_highest_pow_chain(&self) -> Result<AddBlockOutcome, ChainStorageError> {
        let mut db = self.db_write_access()?;
        // Failing to link them only delays them to the next sync, so the swap still runs
        if let Err(e) = link_held_orphans(&mut *db, &*self.validators.header, &self.consensus_manager) {
            warn!(target: LOG_TARGET, "Failed to link the orphans held on main chain blocks: {e}");
        }
        // No block is being added, so a block that fails here is nobody's fault that we could act on. Each failure is
        // logged where it happens.
        swap_to_highest_pow_chain(
            &mut *db,
            &self.config,
            &self.consensus_manager,
            &*self.validators.block,
            self.consensus_manager.chain_strength_comparer(),
            None,
        )
    }

    pub fn fetch_horizon_data(&self) -> Result<HorizonData, ChainStorageError> {
        let db = self.db_read_access()?;
        Ok(db.fetch_horizon_data()?.unwrap_or_default())
    }

    pub fn fetch_horizon_sync_output_checkpoint(
        &self,
    ) -> Result<Option<HorizonSyncOutputCheckpoint>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_horizon_sync_output_checkpoint()
    }

    pub fn verify_horizon_sync_output_root(&self, expected_root: HashOutput) -> Result<(), ChainStorageError> {
        let db = self.db_read_access()?;
        db.verify_horizon_sync_output_root(expected_root)
    }

    pub fn fetch_output_smt_leaf_count(&self) -> Result<u64, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_output_smt_leaf_count()
    }

    /// Removes the kernels, inputs and block accumulated data that kernel sync stored for blocks above the block tip,
    /// keeping their headers, so that the blocks can be added on the tip. Works from the top down in writes of about
    /// `HEADER_REWIND_WRITE_SIZE` rows, taking the write lock for each write only.
    pub fn delete_block_data_above_block_tip(&self) -> Result<(), ChainStorageError> {
        let mut next_height = u64::MAX;
        loop {
            let mut db = self.db_write_access()?;
            let best_block_height = db.fetch_chain_metadata()?.best_block_height();
            // Kernel sync stores block data from the block after the tip up, and this removes it top down, so any left
            // includes the block after the tip
            if db
                .fetch_block_accumulated_data_by_height(best_block_height.saturating_add(1))?
                .is_none()
            {
                return Ok(());
            }
            // The chain may have changed since the last write, so start again from the top if there is nothing left
            // below where it stopped
            let last_header_height = db.fetch_last_header()?.height;
            let mut height = cmp::min(next_height, last_header_height);
            if height <= best_block_height {
                height = last_header_height;
            }
            // Block data above the tip with no header above it is never removed, so this would not get anywhere
            if height <= best_block_height {
                return Err(ChainStorageError::DataInconsistencyDetected {
                    function: "delete_block_data_above_block_tip",
                    details: format!(
                        "Block data is stored at height {} above the block tip, which has no header",
                        best_block_height.saturating_add(1)
                    ),
                });
            }
            let mut txn = DbTransaction::new();
            let mut write_size = 0usize;
            while height > best_block_height && write_size < HEADER_REWIND_WRITE_SIZE {
                let header = fetch_header(&*db, height)?;
                write_size = write_size
                    .saturating_add(1)
                    .saturating_add(queue_block_data_removal(&*db, &mut txn, &header)?);
                height = height.saturating_sub(1);
            }
            if !txn.operations().is_empty() {
                db.write(txn)?;
            }
            next_height = height;
        }
    }

    /// Whether the output tables and the output tree hold exactly what inserting the genesis block leaves
    pub fn output_state_is_genesis(&self) -> Result<bool, ChainStorageError> {
        let db = self.db_read_access()?;
        output_state_is_genesis(&*db, &self.fetch_genesis_block())
    }

    /// Clears all output state and restores the genesis outputs. Clean up only finds outputs under canonical blocks,
    /// so this is what guarantees a sync from height 1 starts from the genesis state.
    pub fn reset_output_state_to_genesis(&self) -> Result<(), ChainStorageError> {
        let genesis_block = self.fetch_genesis_block();
        let mut db = self.db_write_access()?;
        if output_state_is_genesis(&*db, &genesis_block)? {
            debug!(target: LOG_TARGET, "Output state is already the genesis state");
            return Ok(());
        }
        let genesis_header_hash = *genesis_block.hash();
        let genesis_timestamp = genesis_block.block().header.timestamp.as_u64();
        let spent = genesis_spent_output_hashes(&genesis_block);
        // Cleared in its own write. If the restore below does not happen, the empty state is not the genesis state, so
        // the next attempt, which starts from height 1 as there is no checkpoint, resets again.
        let mut txn = DbTransaction::new();
        txn.clear_horizon_sync_output_state();
        db.write(txn)?;
        let mut txn = DbTransaction::new();
        let mut state_tree_updates = Vec::new();
        for output in genesis_block.block().body.outputs() {
            txn.insert_utxo(output.clone(), genesis_header_hash, 0, genesis_timestamp);
            if output.is_burned() {
                continue;
            }
            if spent.contains(&output.hash()) {
                // Spent by the genesis block itself
                txn.delete_utxo_commitment_index_entry(output.commitment.clone());
                continue;
            }
            let key_bytes: [u8; 32] = output.commitment.as_bytes().try_into().expect("Malformed commitment");
            state_tree_updates.push(HorizonStateTreeUpdate {
                key: FixedHash::from(key_bytes),
                value: Some(output.smt_hash(0)),
                replaces_value: false,
            });
        }
        if !state_tree_updates.is_empty() {
            txn.apply_horizon_state_tree_updates(state_tree_updates);
        }
        db.write(txn)?;

        db.verify_horizon_sync_output_root(genesis_block.header().output_mr)
            .inspect_err(|e| {
                if let ChainStorageError::InvalidOperation(e) = e {
                    error!(target: LOG_TARGET, "Output state does not match the genesis block after resetting it: {e}");
                }
            })
    }

    pub fn get_stats(&self) -> Result<DbBasicStats, ChainStorageError> {
        let lock = self.db_read_access()?;
        lock.get_stats()
    }

    /// Returns total size information about each internal database. This call may be very slow and will obtain a read
    /// lock for the duration.
    pub fn fetch_total_size_stats(&self) -> Result<DbTotalSizeStats, ChainStorageError> {
        let lock = self.db_read_access()?;
        lock.fetch_total_size_stats()
    }

    pub fn fetch_all_reorgs(&self) -> Result<Vec<Reorg>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_all_reorgs()
    }

    pub fn clear_all_reorgs(&self) -> Result<(), ChainStorageError> {
        let mut db = self.db_write_access()?;
        let mut txn = DbTransaction::new();
        txn.clear_all_reorgs();
        db.write(txn)
    }

    pub fn fetch_all_active_validator_nodes(
        &self,
        height: u64,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_all_active_validator_nodes(height)
    }

    pub fn fetch_all_orphans(&self) -> Result<Vec<ChainHeader>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_all_orphans()
    }

    pub fn fetch_active_validator_nodes(
        &self,
        height: u64,
        sidechain_pk: Option<CompressedPublicKey>,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_active_validator_nodes(sidechain_pk.as_ref(), height)
    }

    pub fn fetch_validators_activating_in_epoch(
        &self,
        sidechain_pk: Option<CompressedPublicKey>,
        epoch: VnEpoch,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_validators_activating_in_epoch(sidechain_pk.as_ref(), epoch)
    }

    pub fn fetch_validators_exiting_in_epoch(
        &self,
        sidechain_pk: Option<CompressedPublicKey>,
        epoch: VnEpoch,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let db = self.db_read_access()?;
        db.fetch_validators_exiting_in_epoch(sidechain_pk.as_ref(), epoch)
    }

    /// Generates a proof that the burn output with the given commitment was mined, against the `block_output_mr` of
    /// the block it was mined in. This needs the full block body, so a pruned node can only generate it for blocks
    /// above its pruned height.
    pub fn generate_burn_output_proof(
        &self,
        commitment: CompressedCommitment,
    ) -> Result<BurnOutputProof, ChainStorageError> {
        const OPERATION: &str = "generate_burn_output_proof";
        let db = self.db_read_access()?;

        let (_, block_hash) =
            db.fetch_kernel_by_burn_commitment(&commitment)?
                .ok_or_else(|| ChainStorageError::ValueNotFound {
                    entity: "Burn",
                    field: "commitment",
                    value: commitment.to_hex(),
                })?;

        let header = fetch_header_by_block_hash(&*db, block_hash)?.ok_or_else(|| {
            ChainStorageError::DataInconsistencyDetected {
                function: OPERATION,
                details: format!(
                    "Burn kernel for commitment {} found, but header {block_hash} not found",
                    commitment.to_hex()
                ),
            }
        })?;
        let pruned_height = db.fetch_chain_metadata()?.pruned_height();
        // Horizon sync does not download the body of the block at the pruned height, and pruning removes spent
        // outputs from the bodies of blocks at or below it.
        if pruned_height > 0 && header.height <= pruned_height {
            return Err(ChainStorageError::BlockBodyPruned {
                height: header.height,
                pruned_height,
            });
        }

        let block = fetch_block_by_hash(&*db, block_hash, true)?
            .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                function: OPERATION,
                details: format!("Header {block_hash} found, but its block was not"),
            })?
            .into_block();

        // Rebuild the block output MMRs as in `calculate_mmr_roots`
        let mut block_output_mmr = OutputMmr::new(Vec::new());
        let mut normal_output_mmr = OutputMmr::new(Vec::new());
        let mut burn = None;
        for output in block.body.outputs() {
            if output.features.is_coinbase() {
                block_output_mmr.push(output.hash().to_vec())?;
            } else {
                if output.is_burned() && output.commitment == commitment {
                    burn = Some((output, normal_output_mmr.get_leaf_count()?));
                }
                normal_output_mmr.push(output.hash().to_vec())?;
            }
        }
        let normal_output_mr = FixedHash::try_from(normal_output_mmr.get_merkle_root()?)?;
        let normal_output_mr_leaf_index = block_output_mmr.get_leaf_count()?;
        block_output_mmr.push(normal_output_mr.to_vec())?;

        let (burn_output, burn_leaf_index) = burn.ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
            function: OPERATION,
            details: format!(
                "Burn kernel for commitment {} found in block #{}, but the block has no matching burn output",
                commitment.to_hex(),
                header.height
            ),
        })?;
        let block_output_mr = FixedHash::try_from(block_output_mmr.get_merkle_root()?)?;
        if block_output_mr != header.block_output_mr {
            return Err(ChainStorageError::DataInconsistencyDetected {
                function: OPERATION,
                details: format!(
                    "Block output MR {} rebuilt from the body of block #{} does not match the header's {}",
                    block_output_mr, header.height, header.block_output_mr
                ),
            });
        }

        info!(
            target: LOG_TARGET,
            "Generated burn output proof for commitment {} in block #{} ({})",
            commitment.to_hex(),
            header.height,
            block_hash,
        );

        Ok(BurnOutputProof {
            block_hash: block_hash.into(),
            block_height: header.height,
            output: OutputHashPreimage::from(burn_output),
            normal_output_proof: mmr_inclusion_proof(&normal_output_mmr, burn_leaf_index)?,
            normal_output_mr: normal_output_mr.into(),
            block_output_proof: mmr_inclusion_proof(&block_output_mmr, normal_output_mr_leaf_index)?,
        })
    }
}

type OutputMmr = MerkleMountainRange<InputMmrHasherBlake256, Vec<Hash>>;

/// A block's outputs with their spend state, its inputs, and for each input the stored instance it spent
pub type BlockTxos = (
    Vec<(TransactionOutput, bool)>,
    Vec<TransactionInput>,
    Vec<Option<OutputMinedInfo>>,
);

fn mmr_inclusion_proof(mmr: &OutputMmr, leaf_index: usize) -> Result<MmrInclusionProof, ChainStorageError> {
    let proof = MerkleProof::for_leaf_node(mmr, LeafIndex(leaf_index))?;
    let to_fixed_hashes = |hashes: Vec<Hash>| -> Result<Vec<tari_sidechain::FixedHash>, _> {
        hashes
            .into_iter()
            .map(|hash| FixedHash::try_from(hash).map(Into::into))
            .collect()
    };
    Ok(MmrInclusionProof {
        leaf_index: leaf_index as u64,
        mmr_size: proof.mmr_size as u64,
        path: to_fixed_hashes(proof.path)?,
        peaks: to_fixed_hashes(proof.peaks)?,
    })
}

fn unexpected_result<T>(request: DbKey, response: DbValue) -> Result<T, ChainStorageError> {
    let msg = format!("Unexpected result for database query {request}. Response: {response}");
    error!(target: LOG_TARGET, "{msg}");
    Err(ChainStorageError::UnexpectedResult(msg))
}

/// Container struct for MMR roots
#[derive(Debug, Clone)]
pub struct MmrRoots {
    pub kernel_mr: FixedHash,
    pub kernel_mmr_size: u64,
    pub input_mr: FixedHash,
    pub output_mr: FixedHash,
    pub block_output_mr: FixedHash,
    pub output_smt_size: u64,
    pub validator_node_mr: FixedHash,
    pub validator_node_size: u64,
}

impl std::fmt::Display for MmrRoots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "MMR Roots")?;
        writeln!(f, "Input MR        : {}", self.input_mr)?;
        writeln!(f, "Kernel MR       : {}", self.kernel_mr)?;
        writeln!(f, "Kernel MMR Size : {}", self.kernel_mmr_size)?;
        writeln!(f, "Output MR       : {}", self.output_mr)?;
        writeln!(f, "Block Output MR : {}", self.block_output_mr)?;
        writeln!(f, "Output SMT Size : {}", self.output_smt_size)?;
        writeln!(f, "Validator MR    : {}", self.validator_node_mr)?;
        Ok(())
    }
}

/// Returns whether `block`'s body is the canonical body its header commits to: its kernel, input and block output MMR
/// roots and its kernel MMR size match the header, and its inputs, outputs and kernels are each sorted and unique. The
/// roots cover every kernel, input (including its input data and script signature) and output of the body, but not the
/// order of coinbase outputs among the other outputs, so the sorting is required too. A body that matches is the body
/// that was mined, and a validation failure of that body is a failure of the block itself. A body that does not match
/// says nothing about the block: a peer can relay an honest header with a body of its own.
///
/// Unlike [calculate_mmr_roots] this needs no state other than the parent's kernel MMR, and it works on compact inputs.
/// Returns false if the parent's kernel MMR is not available.
pub fn body_matches_header<T: BlockchainBackend>(db: &T, block: &Block) -> Result<bool, ChainStorageError> {
    if !inputs_and_outputs_match_header(block)? {
        return Ok(false);
    }
    let header = &block.header;
    let Some(BlockAccumulatedData { kernels, .. }) = db.fetch_block_accumulated_data(&header.prev_hash)? else {
        return Ok(false);
    };
    let mut kernel_mmr = PrunedKernelMmr::new(kernels);
    for kernel in block.body.kernels() {
        kernel_mmr.push(kernel.hash().to_vec())?;
    }
    Ok(header.kernel_mr == kernel_mr_hash_from_pruned_mmr(&kernel_mmr)? &&
        header.kernel_mmr_size == kernel_mmr.get_leaf_count()? as u64)
}

/// The part of [body_matches_header] that needs no state at all: whether the body's inputs, outputs and kernels are
/// each sorted and unique, and its inputs and outputs are the ones the header's input and block output MMR roots commit
/// to. The kernels are not checked against the header.
pub fn inputs_and_outputs_match_header(block: &Block) -> Result<bool, ChainStorageError> {
    let body = &block.body;
    if !is_all_unique_and_sorted(body.inputs()) ||
        !is_all_unique_and_sorted(body.outputs()) ||
        !is_all_unique_and_sorted(body.kernels())
    {
        return Ok(false);
    }
    let header = &block.header;
    let mut input_mmr = PrunedInputMmr::new(PrunedHashSet::default());
    for input in block.body.inputs() {
        input_mmr.push(input.canonical_hash().to_vec())?;
    }
    // As in `calculate_mmr_roots`
    let mut block_output_mmr = PrunedOutputMmr::new(PrunedHashSet::default());
    let mut normal_output_mmr = PrunedOutputMmr::new(PrunedHashSet::default());
    for output in block.body.outputs() {
        if output.features.is_coinbase() {
            block_output_mmr.push(output.hash().to_vec())?;
        } else {
            normal_output_mmr.push(output.hash().to_vec())?;
        }
    }
    block_output_mmr.push(normal_output_mmr.get_merkle_root()?.to_vec())?;

    Ok(header.input_mr == input_mr_hash_from_pruned_mmr(&input_mmr)? &&
        header.block_output_mr == block_output_mr_hash_from_pruned_mmr(&block_output_mmr)?)
}

#[allow(clippy::too_many_lines)]
#[allow(clippy::similar_names)]
pub fn calculate_mmr_roots<T: BlockchainBackend>(
    db: &T,
    rules: &BaseNodeConsensusManager,
    block: &Block,
) -> Result<MmrRoots, ChainStorageError> {
    let header = &block.header;
    let body = &block.body;

    let (smt_reader, current_version) = db.create_smt_reader()?;
    let metadata = db.fetch_chain_metadata()?;
    if header.prev_hash != *metadata.best_block_hash() {
        return Err(ChainStorageError::CannotCalculateNonTipMmr(format!(
            "Block (#{}) is not building on tip, previous hash is {} but the current tip is #{} {}",
            header.height,
            header.prev_hash,
            metadata.best_block_height(),
            metadata.best_block_hash(),
        )));
    }

    let BlockAccumulatedData { kernels, .. } =
        db.fetch_block_accumulated_data(&header.prev_hash)?
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "BlockAccumulatedData",
                field: "header_hash",
                value: header.prev_hash.to_hex(),
            })?;

    let mut kernel_mmr = PrunedKernelMmr::new(kernels);
    let mut input_mmr = PrunedInputMmr::new(PrunedHashSet::default());
    let mut block_output_mmr = PrunedOutputMmr::new(PrunedHashSet::default());
    let mut normal_output_mmr = PrunedOutputMmr::new(PrunedHashSet::default());
    let output_smt = JellyfishMerkleTree::<_, SmtHasher>::new(&smt_reader);

    for kernel in body.kernels() {
        kernel_mmr.push(kernel.hash().to_vec())?;
    }

    let mut batch = Vec::with_capacity(body.outputs().len().saturating_add(body.inputs().len()));
    for output in body.outputs() {
        if output.features.is_coinbase() {
            block_output_mmr.push(output.hash().to_vec())?;
        } else {
            normal_output_mmr.push(output.hash().to_vec())?;
        }
        if !output.is_burned() {
            let smt_key = KeyHash(output.commitment.as_bytes().try_into().expect("commitment is 32 bytes"));
            let smt_value = output.smt_hash(header.height);

            batch.push((smt_key, Some(smt_value.to_vec())));
        }
    }
    block_output_mmr.push(normal_output_mmr.get_merkle_root()?.to_vec())?;

    for input in body.inputs() {
        input_mmr.push(input.canonical_hash().to_vec())?;
        let smt_key = KeyHash(
            input
                .commitment()?
                .as_bytes()
                .try_into()
                .expect("Commitment is 32 bytes"),
        );
        batch.push((smt_key, None));
    }

    let block_height = block.header.height;
    let epoch_len = rules.consensus_constants(block_height).epoch_length();
    let tip_header = fetch_header(db, block_height.saturating_sub(1))?;
    let (validator_node_mr, validator_node_size) = if block_height.is_multiple_of(epoch_len) {
        // At epoch boundary, the MR is rebuilt from the current validator set
        let validator_nodes = db.fetch_all_active_validator_nodes(block_height)?;
        (calculate_validator_node_mr(&validator_nodes)?, validator_nodes.len())
    } else {
        // MR is unchanged except for epoch boundary
        // Active validator set never changes within epochs, so we can reuse the previous block VN MR
        // TODO: fetch a count for the active validator set
        (tip_header.validator_node_mr, 0)
    };

    let block_output_mr = block_output_mr_hash_from_pruned_mmr(&block_output_mmr)?;

    let (output_smt_root, changes) = output_smt
        .put_value_set(batch, current_version.saturating_add(1))
        .map_err(ChainStorageError::JellyfishMerkleTreeError)?;

    let mut size = tip_header.output_smt_size;
    size = size.saturating_add(changes.node_stats.first().map(|s| s.new_leaves).unwrap_or(0) as u64);
    size = size.saturating_sub(changes.node_stats.first().map(|s| s.stale_leaves).unwrap_or(0) as u64);

    let mmr_roots = MmrRoots {
        kernel_mr: kernel_mr_hash_from_pruned_mmr(&kernel_mmr)?,
        kernel_mmr_size: kernel_mmr.get_leaf_count()? as u64,
        input_mr: input_mr_hash_from_pruned_mmr(&input_mmr)?,
        output_mr: FixedHash::from(output_smt_root.0),
        block_output_mr,
        output_smt_size: size,
        validator_node_mr,
        validator_node_size: validator_node_size as u64,
    };
    Ok(mmr_roots)
}

pub fn calculate_validator_node_mr(
    validator_nodes: &[ValidatorNodeRegistrationInfo],
) -> Result<FixedHash, ChainStorageError> {
    if validator_nodes.is_empty() {
        return Ok(VALIDATOR_MR_EMPTY_PLACEHOLDER_HASH);
    }

    struct EmptyJmtStore;

    impl TreeReader for EmptyJmtStore {
        fn get_node_option(&self, _node_key: &NodeKey) -> anyhow::Result<Option<Node>> {
            Ok(None)
        }

        fn get_value_option(&self, _max_version: Version, _key_hash: KeyHash) -> anyhow::Result<Option<OwnedValue>> {
            Ok(None)
        }

        fn get_rightmost_leaf(&self) -> anyhow::Result<Option<(NodeKey, LeafNode)>> {
            Ok(None)
        }
    }
    fn hash_node((pk, s): &(&CompressedPublicKey, &[u8; 32])) -> KeyHash {
        KeyHash(
            DomainSeparatedConsensusHasher::<TransactionHashDomain, Blake2b<U32>>::new("validator_node")
                .chain(pk)
                .chain(s)
                .finalize()
                .into(),
        )
    }

    fn hash_sid(sid: Option<&CompressedPublicKey>) -> KeyHash {
        KeyHash(
            DomainSeparatedConsensusHasher::<TransactionHashDomain, Blake2b<U32>>::new("validator_node_sid")
                .chain(&sid)
                .finalize()
                .into(),
        )
    }

    // TODO: update validator JMTs as outputs are added to the blockchain
    // Alternatively, we could use the utxo JMT for inclusion proofs
    let mut validator_sets = Vec::<(Option<&CompressedPublicKey>, Vec<(&CompressedPublicKey, &[u8; 32])>)>::new();
    for ValidatorNodeRegistrationInfo {
        public_key: pk,
        sidechain_id,
        shard_key,
        ..
    } in validator_nodes
    {
        // NOTE: this depends on validator_nodes being ordered by sidechain ID (we happen to know this is the case, i.e
        // the natural LMDB order)
        match validator_sets.last_mut() {
            Some((sid, set)) if *sid == sidechain_id.as_ref() => {
                // If the last entry has the same sidechain ID, we can just push to it
                set.push((pk, shard_key));
            },
            Some(_) | None => {
                // If there are no entries or the sidechain id has changed, we create a new one
                validator_sets.push((sidechain_id.as_ref(), vec![(pk, shard_key)]));
            },
        }
    }
    let mut roots = Vec::with_capacity(validator_sets.len());
    for (sidechain_pk, set) in validator_sets {
        let sidechain_mt = JellyfishMerkleTree::<_, ValidatorNodeJmtHasher>::new(&EmptyJmtStore);
        let (root, _) = sidechain_mt
            .put_value_set(
                set.iter()
                    .map(|pk_and_shard_key| (hash_node(pk_and_shard_key), Some(vec![]))),
                1,
            )
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
        roots.push((hash_sid(sidechain_pk), root));
    }

    let root_mt = JellyfishMerkleTree::<_, ValidatorNodeJmtHasher>::new(&EmptyJmtStore);
    let (root_hash, _) = root_mt
        .put_value_set(roots.into_iter().map(|(sid, root)| (sid, Some(root.0.to_vec()))), 1)
        .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
    Ok(FixedHash::from(root_hash.0))
}

pub fn fetch_header<T: BlockchainBackend>(db: &T, block_num: u64) -> Result<BlockHeader, ChainStorageError> {
    fetch!(db, block_num, HeaderHeight)
}

fn fetch_header_pair<T: BlockchainBackend>(
    db: &T,
    first_height: u64,
    second_height: u64,
) -> Result<(Option<BlockHeader>, Option<BlockHeader>), ChainStorageError> {
    let mut headers = [None, None];
    for (header, height) in headers.iter_mut().zip([first_height, second_height]) {
        *header = match fetch_header(db, height) {
            Ok(found) => Some(found),
            Err(err) if err.is_value_not_found() => None,
            Err(err) => return Err(err),
        };
    }
    let [first, second] = headers;
    Ok((first, second))
}

/// Returns true if the chain whose headers at the fetched block's height and at the end height are `header_at_height`
/// and `end_header` has the fetched block at its height and the requested end block at the end height. Both headers
/// must come from the same chain state; the fetched block is then an ancestor of the requested end block.
pub fn is_on_requested_chain(
    block_hash: &FixedHash,
    header_at_height: Option<&BlockHeader>,
    end_header: Option<&BlockHeader>,
    end_hash: &FixedHash,
) -> bool {
    header_at_height.is_some_and(|header| header.hash() == *block_hash) &&
        end_header.is_some_and(|header| header.hash() == *end_hash)
}

/// Why a block's data read with [`BlockchainDatabase::fetch_kernels_in_block_on_chain`] or
/// [`BlockchainDatabase::fetch_txos_in_block_on_chain`] is not served
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotServed {
    /// The block or the requested end block is not on the chain
    NotOnChain,
    /// The requested end block is above the best block, so the bodies up to it are not all stored
    BodyNotStored,
    /// Committed output tables are currently being rebuilt by horizon sync
    OutputRebuild,
}

pub(crate) type CommittedKernelsInfo = (ChainMetadata, Vec<Option<(HashOutput, BlockHeader)>>);
pub(crate) type CommittedOutputsMinedInfo = (ChainMetadata, Vec<Option<OutputMinedInfo>>);
pub(crate) type CommittedQueryDeletedResult = (ChainMetadata, Vec<MinedInfo>);

fn fetch_committed_header_by_hash<T: BlockchainBackend>(
    db: &T,
    hash: &FixedHash,
    tip_height: u64,
) -> Result<Option<BlockHeader>, ChainStorageError> {
    let Some(header) = fetch_header_by_block_hash(db, *hash)? else {
        return Ok(None);
    };
    if header.height > tip_height {
        return Ok(None);
    }
    Ok(Some(header))
}

/// Returns `true` only when the output tables and output JMT match `metadata`'s committed tip and no horizon-sync
/// output rebuild checkpoint is active.
fn committed_outputs_are_consistent<T: BlockchainBackend>(
    db: &T,
    metadata: &ChainMetadata,
) -> Result<bool, ChainStorageError> {
    if db.fetch_horizon_sync_output_checkpoint()?.is_some() {
        return Ok(false);
    }
    let Some(best_header) =
        fetch_committed_header_by_hash(db, metadata.best_block_hash(), metadata.best_block_height())?
    else {
        return Ok(false);
    };
    match db.verify_horizon_sync_output_root(best_header.output_mr) {
        Ok(()) => Ok(true),
        Err(ChainStorageError::InvalidOperation(msg)) => {
            debug!(
                target: LOG_TARGET,
                "Committed output root does not match best block #{} ({}): {msg}",
                metadata.best_block_height(),
                metadata.best_block_hash().to_hex(),
            );
            Ok(false)
        },
        Err(err) => Err(err),
    }
}

fn fetch_latest_committed_output<T: BlockchainBackend>(
    db: &T,
    hash: &FixedHash,
    tip_height: u64,
) -> Result<Option<OutputMinedInfo>, ChainStorageError> {
    let mut committed = Vec::new();
    for info in db.fetch_outputs(hash)? {
        if tip_height == u64::MAX || fetch_committed_header_by_hash(db, &info.header_hash, tip_height)?.is_some() {
            committed.push(info);
        }
    }
    committed.sort_by_key(|o| o.mined_height);
    Ok(committed.into_iter().next_back())
}

fn fetch_outputs_with_spend_status_up_to<T: BlockchainBackend>(
    db: &T,
    hashes: Vec<HashOutput>,
    tip_height: u64,
) -> Result<Vec<Option<(TransactionOutput, bool)>>, ChainStorageError> {
    let (smt_reader, current_version) = db.create_smt_reader()?;
    let smt = JellyfishMerkleTree::<_, SmtHasher>::new(&smt_reader);
    let mut result = Vec::with_capacity(hashes.len());
    for hash in hashes {
        let output = fetch_latest_committed_output(db, &hash, tip_height)?;
        trace!(
            target: LOG_TARGET,
            "fetch_outputs_with_spend_status_up_to: hash: {}, output: {:?}",
            hash.to_hex(),
            output
        );
        if let Some(mined_info) = output {
            let key_bytes: [u8; 32] = mined_info
                .output
                .commitment
                .as_bytes()
                .try_into()
                .map_err(|_| ChainStorageError::UnexpectedResult("Commitment must be 32 bytes".to_string()))?;
            let smt_key = KeyHash(key_bytes);
            let expected_value = mined_info.output.smt_hash(mined_info.mined_height);
            let stored_value = smt
                .get(smt_key, current_version)
                .map_err(ChainStorageError::JellyfishMerkleTreeError)?
                .and_then(|bytes| bincode::deserialize::<Option<Vec<u8>>>(&bytes).ok())
                .flatten();
            let spent = stored_value.as_deref() != Some(expected_value.as_slice());
            trace!(
                target: LOG_TARGET,
                "fetch_outputs_with_spend_status_up_to: smt_key: {smt_key:?}, spent: {spent}"
            );
            result.push(Some((mined_info.output, spent)));
        } else {
            result.push(None);
        }
    }
    Ok(result)
}

fn sanitize_committed_mined_info<T: BlockchainBackend>(
    db: &T,
    info: MinedInfo,
    tip_height: u64,
) -> Result<Option<MinedInfo>, ChainStorageError> {
    let output = match info.output {
        Some(o) if fetch_committed_header_by_hash(db, &o.header_hash, tip_height)?.is_some() => Some(o),
        _ => None,
    };
    let input = match info.input {
        Some(i) if fetch_committed_header_by_hash(db, &i.header_hash, tip_height)?.is_some() => Some(i),
        _ => None,
    };
    if output.is_some() || input.is_some() {
        Ok(Some(MinedInfo { input, output }))
    } else {
        Ok(None)
    }
}

/// Runs `read` for block `hash` and checks under the same read lock, so that no write can commit in between, that the
/// block is at `height`, the end header `end_hash` is at `end_height`, and the block bodies up to `end_height` are
/// stored. Returns why not otherwise: a block that is no longer on the chain, or whose header is stored without its
/// body (e.g. during header sync), reads as empty or fails, and its data must not be served. A failed read that is
/// served keeps its error.
fn read_on_requested_chain<T: BlockchainBackend, R>(
    db: &T,
    height: u64,
    hash: &FixedHash,
    end_height: u64,
    end_hash: &FixedHash,
    read: impl FnOnce(&T) -> Result<R, ChainStorageError>,
) -> Result<Result<R, NotServed>, ChainStorageError> {
    let res = read(db);
    let (header_at_height, end_header) = fetch_header_pair(db, height, end_height)?;
    if !is_on_requested_chain(hash, header_at_height.as_ref(), end_header.as_ref(), end_hash) {
        return Ok(Err(NotServed::NotOnChain));
    }
    // Bodies are stored up to the best block, so a header above it may have no body
    if end_height > db.fetch_chain_metadata()?.best_block_height() {
        return Ok(Err(NotServed::BodyNotStored));
    }
    res.map(Ok)
}

pub fn fetch_headers<T: BlockchainBackend>(
    db: &T,
    mut start: u64,
    mut end_inclusive: u64,
) -> Result<Vec<BlockHeader>, ChainStorageError> {
    let is_reversed = start > end_inclusive;

    if is_reversed {
        mem::swap(&mut end_inclusive, &mut start);
    }

    // Allow the headers to be returned in reverse order
    #[allow(clippy::cast_possible_truncation)]
    let mut headers = Vec::with_capacity(end_inclusive.saturating_sub(start) as usize);
    for h in start..=end_inclusive {
        match db.fetch(&DbKey::HeaderHeight(h))? {
            Some(DbValue::HeaderHeight(header)) => {
                headers.push(*header);
            },
            Some(_) => unreachable!(),
            None => break,
        }
    }

    if is_reversed {
        Ok(headers.into_iter().rev().collect())
    } else {
        Ok(headers)
    }
}

pub fn fetch_chain_headers<T: BlockchainBackend>(
    db: &T,
    start: u64,
    end_inclusive: u64,
) -> Result<Vec<ChainHeader>, ChainStorageError> {
    if start > end_inclusive {
        return Err(ChainStorageError::InvalidQuery(
            "end_inclusive must be greater than start".to_string(),
        ));
    }

    #[allow(clippy::cast_possible_truncation)]
    let mut headers = Vec::with_capacity(end_inclusive.saturating_sub(start) as usize);
    for h in start..=end_inclusive {
        match db.fetch_chain_header_by_height(h) {
            Ok(header) => {
                headers.push(header);
            },
            Err(ChainStorageError::ValueNotFound { .. }) => break,
            Err(e) => return Err(e),
        }
    }

    Ok(headers)
}

fn insert_headers<T: BlockchainBackend>(db: &mut T, headers: Vec<ChainHeader>) -> Result<(), ChainStorageError> {
    let mut txn = DbTransaction::new();
    headers.into_iter().for_each(|chain_header| {
        txn.insert_chain_header(chain_header);
    });
    db.write(txn)
}

fn fetch_header_by_block_hash<T: BlockchainBackend>(
    db: &T,
    hash: BlockHash,
) -> Result<Option<BlockHeader>, ChainStorageError> {
    try_fetch!(db, hash, HeaderHash)
}

fn fetch_orphan<T: BlockchainBackend>(db: &T, hash: BlockHash) -> Result<Block, ChainStorageError> {
    fetch!(db, hash, OrphanBlock)
}

fn add_block<T: BlockchainBackend>(
    db: &mut T,
    config: &BlockchainDatabaseConfig,
    consensus_manager: &BaseNodeConsensusManager,
    block_validator: &dyn CandidateBlockValidator<T>,
    header_validator: &dyn HeaderChainLinkedValidator<T>,
    chain_strength_comparer: &dyn ChainStrengthComparer,
    candidate_block: Arc<Block>,
    // smt_writer: &mut LmdbTreeWriter,
) -> Result<AddBlockOutcome, ChainStorageError> {
    let candidate_hash = candidate_block.hash();
    let mut outcome = handle_possible_reorg(
        db,
        config,
        consensus_manager,
        block_validator,
        header_validator,
        chain_strength_comparer,
        candidate_block,
        // smt,
    )?;
    // When the main chain did not change and the block being added was dropped, the failure is the whole story, so it
    // is returned as an error: the block was not accepted. If its sender is to blame that is the error it always was
    // (or `AncestorBlockInvalid`); if not, `HeldBlockInvalid`, which is not a ban. After a chain change the rejection
    // is reported in the outcome instead, because the change has to reach the caller too. The blamed rejection
    // comes first: at most one rejection can be to blame, as the first block to blame that fails takes the
    // candidate down.
    if !outcome.result.was_chain_modified() {
        let index = outcome
            .rejected
            .iter()
            .position(|rejection| rejection.blame_sender)
            .or_else(|| {
                outcome
                    .rejected
                    .iter()
                    .position(|rejection| rejection.dropped_candidate)
            });
        if let Some(index) = index {
            let rejection = outcome.rejected.swap_remove(index);
            return Err(rejection.into_error(candidate_hash));
        }
    }
    Ok(outcome)
}

/// Adds a new block onto the chain tip and sets it to the best block.
fn insert_best_block(txn: &mut DbTransaction, block: Arc<ChainBlock>) -> Result<(), ChainStorageError> {
    let block_hash = block.accumulated_data().hash;
    debug!(
        target: LOG_TARGET,
        "Storing new block #{} `{}`",
        block.header().height,
        block_hash,
    );
    let height = block.height();
    let timestamp = block.header().timestamp().as_u64();
    let accumulated_difficulty = block.accumulated_data().total_accumulated_difficulty;
    let expected_prev_best_block = block.block().header.prev_hash;
    txn.insert_chain_header(block.to_chain_header())
        .insert_tip_block_body(block)
        .set_best_block(
            height,
            block_hash,
            accumulated_difficulty,
            expected_prev_best_block,
            timestamp,
        );

    Ok(())
}

/// The genesis block's kernel sum and UTXO sum, which a fresh database stores as its block accumulated data and
/// horizon data.
// Ristretto point arithmetic on commitments, not integer arithmetic: cannot overflow.
#[allow(clippy::arithmetic_side_effects)]
fn genesis_horizon_sums(
    genesis: &ChainBlock,
) -> Result<(CompressedCommitment, CompressedCommitment), ChainStorageError> {
    let body = &genesis.block().body;
    let mut input_sum = UncompressedCommitment::default();
    for input in body.inputs() {
        input_sum = &input_sum + &input.commitment()?.to_commitment()?;
    }
    let mut output_sum = UncompressedCommitment::default();
    for output in body.outputs() {
        output_sum = &output_sum + &output.commitment.to_commitment()?;
    }
    let total_utxo_sum = CompressedCommitment::from_commitment(&output_sum - &input_sum);
    let mut kernel_sum = UncompressedCommitment::default();
    for kernel in body.kernels() {
        kernel_sum = &kernel_sum + &kernel.excess.to_commitment()?;
    }
    Ok((CompressedCommitment::from_commitment(kernel_sum), total_utxo_sum))
}

/// Replaces the whole chain with the genesis block in one write, leaving the database as `BlockchainDatabase::start`
/// leaves an empty one. Bad blocks, reorgs, the migration version and the pruning horizon are kept.
fn reset_chain_to_genesis<T: BlockchainBackend>(db: &mut T) -> Result<(), ChainStorageError> {
    let genesis = Arc::new(db.fetch_genesis_block());
    let genesis_hash = *genesis.hash();
    let (kernel_sum, total_utxo_sum) = genesis_horizon_sums(&genesis)?;
    let mut txn = DbTransaction::new();
    txn.reset_chain_to_genesis();
    insert_best_block(&mut txn, genesis)?;
    txn.update_block_accumulated_data(genesis_hash, UpdateBlockAccumulatedData {
        kernel_sum: Some(kernel_sum.clone()),
        ..Default::default()
    });
    txn.set_pruned_height(0);
    txn.set_horizon_data(kernel_sum, total_utxo_sum);
    db.write(txn)
}

/// The outputs the genesis block's own inputs spend. Inserting the genesis block keeps their rows but removes them
/// from the commitment index and the output tree.
fn genesis_spent_output_hashes(genesis_block: &ChainBlock) -> BTreeSet<FixedHash> {
    genesis_block
        .block()
        .body
        .inputs()
        .iter()
        .map(|input| input.output_hash())
        .collect()
}

/// Whether a genesis output is indexed and in the output tree after inserting the genesis block
fn is_unspent_genesis_output(output: &TransactionOutput, spent: &BTreeSet<FixedHash>) -> bool {
    !output.is_burned() && !spent.contains(&output.hash())
}

/// Whether the output tables and the output tree hold exactly what inserting the genesis block leaves
fn output_state_is_genesis<T: BlockchainBackend>(
    db: &T,
    genesis_block: &ChainBlock,
) -> Result<bool, ChainStorageError> {
    match db.verify_horizon_sync_output_root(genesis_block.header().output_mr) {
        Ok(()) => {},
        Err(ChainStorageError::InvalidOperation(_)) => return Ok(false),
        Err(e) => return Err(e),
    }
    let outputs = genesis_block.block().body.outputs();
    let spent = genesis_spent_output_hashes(genesis_block);
    let unspent = outputs
        .iter()
        .filter(|output| is_unspent_genesis_output(output, &spent))
        .count();
    // The tables `insert_output` writes and the output tree values, by their table names
    let mut tables_checked = 0usize;
    for stat in db.get_stats()?.db_stats() {
        let expected = match stat.name {
            "utxos" | "txos_hash_to_index" | "payref_to_output_index" => outputs.len(),
            "utxo_commitment_index" | "jmt_values_data" => unspent,
            _ => continue,
        };
        if stat.entries != expected {
            return Ok(false);
        }
        tables_checked = tables_checked.saturating_add(1);
    }
    if tables_checked != 5 {
        return Ok(false);
    }
    // With the counts matching, every genesis output being stored as expected leaves no room for anything else
    let genesis_hash = *genesis_block.hash();
    for output in outputs {
        let hash = output.hash();
        let stored = db
            .fetch_outputs(&hash)?
            .iter()
            .any(|row| row.header_hash == genesis_hash);
        let indexed_hash = if output.is_burned() {
            None
        } else {
            db.fetch_unspent_output_hash_by_commitment(&output.commitment)?
        };
        let expected_hash = is_unspent_genesis_output(output, &spent).then_some(hash);
        let has_payref = db
            .fetch_mined_info_by_payref(&generate_payment_reference(&genesis_hash, &hash))
            .is_ok();
        if !stored || indexed_hash != expected_hash || !has_payref {
            return Ok(false);
        }
    }
    Ok(true)
}

fn store_pruning_horizon<T: BlockchainBackend>(db: &mut T, pruning_horizon: u64) -> Result<(), ChainStorageError> {
    let mut txn = DbTransaction::new();
    txn.set_pruning_horizon(pruning_horizon);
    db.write(txn)
}

/// One header that belongs in a difficulty window, plus its position in the walk so that the backoff run can be
/// replayed over it in the right order.
struct WindowHeader {
    /// Index into [`DifficultyWindowWalk::algos`]
    index: usize,
    height: u64,
    algo: PowAlgorithm,
    timestamp: EpochTime,
    target_difficulty: Difficulty,
}

/// The result of walking the chain backwards far enough to fill the difficulty window(s).
///
/// Only the PoW algorithm of each walked header is retained (one byte each), because that is all the backoff run
/// needs; the full headers are deliberately *not* buffered. The walk can run all the way to genesis when one
/// permitted algorithm is under-mined, so buffering whole headers would make this a memory amplification vector for
/// any caller reachable over gRPC.
struct DifficultyWindowWalk {
    /// PoW algorithm of every walked header, newest first.
    algos: Vec<PowAlgorithm>,
    /// The headers that belong in a difficulty window, newest first. Bounded by `algo count * window capacity`.
    window: Vec<WindowHeader>,
}

/// The single database operation the difficulty window walk needs. Factored into its own trait so that the walk and
/// its replay - which are consensus critical and must agree with the incremental header sync path - can be tested
/// against an in-memory chain.
pub(crate) trait ChainHeaderSource {
    fn fetch_chain_header(&self, hash: &HashOutput) -> Result<ChainHeader, ChainStorageError>;
}

impl<T: BlockchainBackend> ChainHeaderSource for T {
    fn fetch_chain_header(&self, hash: &HashOutput) -> Result<ChainHeader, ChainStorageError> {
        // The block may be in the chained orphan pool or in the main chain
        self.fetch_chain_header_in_all_chains(hash)
    }
}

/// Walks the chain backwards from `start_header`, recording the PoW algorithm of every header and the data of the
/// headers that belong in a difficulty window, plus [`MAX_BACKOFF_RUN_LOOKBACK`] further headers of lookback.
///
/// The lookback is what makes the TIP-RFC-MT-0004 backoff modifier of the *oldest* window entry exact: if the whole
/// lookback is a single algorithm, the run is at least `MAX_BACKOFF_RUN_LOOKBACK + 1` long and the modifier is capped
/// anyway, so no deeper walk is ever required.
fn walk_difficulty_window<T, F>(
    db: &T,
    start_header: ChainHeader,
    mut take: F,
) -> Result<DifficultyWindowWalk, ChainStorageError>
where
    T: ChainHeaderSource + ?Sized,
    // Returns (belongs in a window, all windows are now full)
    F: FnMut(PowAlgorithm) -> (bool, bool),
{
    let mut walk = DifficultyWindowWalk {
        algos: Vec::new(),
        window: Vec::new(),
    };
    let mut header = start_header;
    let mut prev_hash;
    loop {
        let algo = header.header().pow.pow_algo;
        let (in_window, is_full) = take(algo);
        if in_window {
            walk.window.push(WindowHeader {
                index: walk.algos.len(),
                height: header.height(),
                algo,
                timestamp: header.header().timestamp(),
                target_difficulty: header.accumulated_data().target_difficulty,
            });
        }
        walk.algos.push(algo);
        let height = header.height();
        prev_hash = header.header().prev_hash;
        if height == 0 || is_full {
            break;
        }
        header = db.fetch_chain_header(&prev_hash)?;
    }

    let mut height = header.height();
    for _ in 0..MAX_BACKOFF_RUN_LOOKBACK {
        if height == 0 {
            break;
        }
        header = db.fetch_chain_header(&prev_hash)?;
        walk.algos.push(header.header().pow_algo());
        height = header.height();
        prev_hash = header.header().prev_hash;
    }

    Ok(walk)
}

/// Replays a backward walk oldest -> newest, so that each window entry's backoff modifier is derived from its own
/// predecessors, and hands each window entry to `add`. Returns the seeded tracker.
fn replay_difficulty_window<F>(
    walk: &DifficultyWindowWalk,
    mut add: F,
) -> Result<PowBackoffTracker, ChainStorageError>
where
    F: FnMut(&WindowHeader, &PowBackoffTracker) -> Result<(), ChainStorageError>,
{
    let mut tracker = PowBackoffTracker::new();
    let mut window = walk.window.iter().rev().peekable();
    for (index, algo) in walk.algos.iter().enumerate().rev() {
        if window.peek().is_some_and(|entry| entry.index == index) {
            let entry = window.next().expect("just peeked");
            add(entry, &tracker)?;
        }
        tracker.push(*algo);
    }
    Ok(tracker)
}

#[allow(clippy::ptr_arg)]
pub fn fetch_target_difficulty_for_next_block<T: BlockchainBackend>(
    db: &T,
    consensus_manager: &BaseNodeConsensusManager,
    pow_algo: PowAlgorithm,
    current_block_hash: &HashOutput,
) -> Result<TargetDifficultyWindow, ChainStorageError> {
    target_difficulty_for_next_block(db, consensus_manager, pow_algo, current_block_hash)
}

pub(crate) fn target_difficulty_for_next_block<T: ChainHeaderSource + ?Sized>(
    db: &T,
    consensus_manager: &BaseNodeConsensusManager,
    pow_algo: PowAlgorithm,
    current_block_hash: &HashOutput,
) -> Result<TargetDifficultyWindow, ChainStorageError> {
    let start_header = db.fetch_chain_header(current_block_hash)?;
    let next_height = start_header.height().saturating_add(1);
    let constants = consensus_manager.consensus_constants(next_height);
    let capacity = difficulty_window_capacity(constants)?;
    let mut target_difficulties = consensus_manager
        .new_target_difficulty(pow_algo, next_height)
        .map_err(ChainStorageError::UnexpectedResult)?;

    // Pass 1: walk backwards, marking the headers of this algorithm that belong in the window.
    let mut count = 0usize;
    let walk = walk_difficulty_window(db, start_header, |algo| {
        let in_window = algo == pow_algo && count < capacity;
        if in_window {
            count = count.saturating_add(1);
        }
        (in_window, count >= capacity)
    })?;

    // Pass 2: replay oldest -> newest so that each block's backoff modifier is derived from its own predecessors.
    let tracker = replay_difficulty_window(&walk, |entry, tracker| {
        let adjusted_target = tracker.adjusted_target(
            entry.algo,
            entry.target_difficulty,
            consensus_manager.consensus_constants(entry.height),
        );
        // LWMA works with the "newest" value being at the back of the array
        target_difficulties.add_back(entry.timestamp, entry.target_difficulty, adjusted_target);
        Ok(())
    })?;
    target_difficulties.set_next_modifier(tracker.modifier_for(pow_algo, constants.pow_backoff_cap()));

    Ok(target_difficulties)
}

/// Pairs every header at or above `start` with its backoff adjusted target difficulty, the same value
/// [`BlockchainDatabase::fetch_adjusted_target_difficulty`] returns for it.
///
/// `headers` must be consecutive main chain headers ordered by height, starting up to [`MAX_BACKOFF_RUN_LOOKBACK`]
/// headers below `start` (or at genesis). The headers below `start` only seed the backoff run and are not returned.
/// Reading them in the same call as the rest means a reorg cannot seed the run from a different chain.
pub fn adjusted_target_difficulties_in_range(
    headers: Vec<ChainHeader>,
    start: u64,
    consensus_manager: &BaseNodeConsensusManager,
) -> Vec<(ChainHeader, Difficulty)> {
    let mut tracker = PowBackoffTracker::new();
    let mut result = Vec::with_capacity(headers.len());
    for header in headers {
        let algo = header.header().pow_algo();
        if header.height() >= start {
            let target = header.accumulated_data().target_difficulty;
            // Genesis has no proof of work to clear, so it shows its stored target unchanged
            let adjusted = if header.height() == 0 {
                target
            } else {
                tracker.adjusted_target(algo, target, consensus_manager.consensus_constants(header.height()))
            };
            result.push((header, adjusted));
        }
        tracker.push(algo);
    }
    result
}

/// Recomputes the backoff adjusted target difficulty of the block with the given hash. See
/// [`BlockchainDatabase::fetch_adjusted_target_difficulty`].
pub(crate) fn adjusted_target_difficulty<T: ChainHeaderSource + ?Sized>(
    db: &T,
    consensus_manager: &BaseNodeConsensusManager,
    block_hash: &HashOutput,
) -> Result<Difficulty, ChainStorageError> {
    let header = db.fetch_chain_header(block_hash)?;
    // Genesis has no proof of work to clear. Its stored target is below the minimum difficulty, which clamping would
    // otherwise raise, so show it unchanged.
    if header.height() == 0 {
        return Ok(header.accumulated_data().target_difficulty);
    }
    // The block itself is the only window entry; the walk adds the lookback needed for its backoff run.
    let walk = walk_difficulty_window(db, header, |_| (true, true))?;
    let mut adjusted = None;
    replay_difficulty_window(&walk, |entry, tracker| {
        adjusted = Some(tracker.adjusted_target(
            entry.algo,
            entry.target_difficulty,
            consensus_manager.consensus_constants(entry.height),
        ));
        Ok(())
    })?;
    adjusted.ok_or_else(|| ChainStorageError::UnexpectedResult("Block missing from its own walk".to_string()))
}

#[allow(clippy::ptr_arg)]
pub fn fetch_target_difficulties_for_next_block<T: BlockchainBackend>(
    db: &T,
    consensus_manager: &BaseNodeConsensusManager,
    current_block_hash: &HashOutput,
) -> Result<TargetDifficulties, ChainStorageError> {
    target_difficulties_for_next_block(db, consensus_manager, current_block_hash)
}

pub(crate) fn target_difficulties_for_next_block<T: ChainHeaderSource + ?Sized>(
    db: &T,
    consensus_manager: &BaseNodeConsensusManager,
    current_block_hash: &HashOutput,
) -> Result<TargetDifficulties, ChainStorageError> {
    let start_header = db.fetch_chain_header(current_block_hash)?;
    let next_height = start_header.height().saturating_add(1);
    let constants = consensus_manager.consensus_constants(next_height);
    let capacity = difficulty_window_capacity(constants)?;
    let mut targets =
        TargetDifficulties::new(consensus_manager, next_height).map_err(ChainStorageError::UnexpectedResult)?;

    // Pass 1: walk backwards, marking the headers that belong in one of the per-algorithm windows.
    let mut counts: HashMap<PowAlgorithm, usize> = constants
        .current_permitted_pow_algos()
        .into_iter()
        .map(|algo| (algo, 0usize))
        .collect();
    let walk = walk_difficulty_window(db, start_header, |algo| {
        let in_window = match counts.get_mut(&algo) {
            Some(count) if *count < capacity => {
                *count = count.saturating_add(1);
                true
            },
            _ => false,
        };
        (in_window, counts.values().all(|count| *count >= capacity))
    })?;

    // Pass 2: replay oldest -> newest so that each block's backoff modifier is derived from its own predecessors.
    // `TargetDifficulties` owns an equivalent tracker, so the window entries are pushed through it and the headers
    // that are not in any window only advance the run.
    let mut next_index = walk.algos.len();
    for entry in walk.window.iter().rev() {
        for index in (entry.index.saturating_add(1)..next_index).rev() {
            targets.push_algo(*walk.algos.get(index).expect("index is in range"));
        }
        targets
            .add_back_parts(
                entry.algo,
                entry.timestamp,
                entry.target_difficulty,
                consensus_manager.consensus_constants(entry.height),
            )
            .map_err(ChainStorageError::UnexpectedResult)?;
        next_index = entry.index;
    }
    for index in (0..next_index).rev() {
        targets.push_algo(*walk.algos.get(index).expect("index is in range"));
    }

    Ok(targets)
}

fn difficulty_window_capacity(constants: &ConsensusConstants) -> Result<usize, ChainStorageError> {
    Ok(usize::try_from(constants.difficulty_block_window())
        .map_err(|e| ChainStorageError::UnexpectedResult(format!("difficulty block window exceeds usize::MAX: {e}")))?
        .saturating_add(1))
}

fn fetch_block<T: BlockchainBackend>(db: &T, height: u64, compact: bool) -> Result<HistoricalBlock, ChainStorageError> {
    let mark = Instant::now();
    let (tip_height, _is_pruned) = check_for_valid_height(db, height)?;
    let chain_header = db.fetch_chain_header_by_height(height)?;
    let (header, accumulated_data) = chain_header.into_parts();
    let kernels = db.fetch_kernels_in_block(&accumulated_data.hash)?;
    let outputs = db.fetch_outputs_in_block(&accumulated_data.hash)?;
    // Fetch inputs from the backend and populate their spent_output data if available
    let inputs = db
        .fetch_inputs_in_block(&accumulated_data.hash)?
        .into_iter()
        .map(|mut compact_input| {
            if compact {
                return Ok(compact_input);
            }
            // Only the output's contents are used to hydrate the input, and those are identical for
            // every index entry of the same output hash, so taking any entry is equivalent.
            let utxo_mined_info = match db
                .fetch_outputs(&compact_input.output_hash())
                .map(|o| o.into_iter().next())
            {
                Ok(Some(o)) => o,
                Ok(None) => {
                    return Err(ChainStorageError::InvalidBlock(
                        "An Input in a block doesn't contain a matching spending output".to_string(),
                    ));
                },
                Err(e) => return Err(e),
            };

            compact_input.add_output_data(utxo_mined_info.output);
            Ok(compact_input)
        })
        .collect::<Result<Vec<TransactionInput>, _>>()?;

    let block = header
        .into_builder()
        .add_inputs(inputs)
        .add_outputs(outputs)
        .add_kernels(kernels)
        .build();
    trace!(
        target: LOG_TARGET,
        "Fetched block at height:{} in {:.0?}",
        height,
        mark.elapsed()
    );
    Ok(HistoricalBlock::new(
        block,
        tip_height.saturating_sub(height).saturating_add(1),
        accumulated_data,
    ))
}

fn fetch_blocks<T: BlockchainBackend>(
    db: &T,
    start: u64,
    end_inclusive: u64,
    compact: bool,
) -> Result<Vec<HistoricalBlock>, ChainStorageError> {
    (start..=end_inclusive).map(|i| fetch_block(db, i, compact)).collect()
}

fn fetch_block_by_kernel_signature<T: BlockchainBackend>(
    db: &T,
    excess_sig: CompressedSignature,
) -> Result<Option<HistoricalBlock>, ChainStorageError> {
    match db.fetch_kernel_by_excess_sig(&excess_sig) {
        Ok(kernel) => match kernel {
            Some((_kernel, hash)) => fetch_block_by_hash(db, hash, false),
            None => Ok(None),
        },
        Err(_) => Err(ChainStorageError::ValueNotFound {
            entity: "Kernel",
            field: "Excess sig",
            value: excess_sig.get_signature().to_hex(),
        }),
    }
}

fn fetch_block_by_utxo_commitment<T: BlockchainBackend>(
    db: &T,
    commitment: &CompressedCommitment,
) -> Result<Option<HistoricalBlock>, ChainStorageError> {
    let output = db.fetch_unspent_output_hash_by_commitment(commitment)?;
    match output {
        // The hash came from the commitment index; if it is indexed under several headers, take the
        // last-mined entry.
        Some(hash) => {
            let mut outputs = db.fetch_outputs(&hash)?;
            outputs.sort_by_key(|o| o.mined_height);
            match outputs.into_iter().next_back() {
                Some(mined_info) => fetch_block_by_hash(db, mined_info.header_hash, false),
                None => Ok(None),
            }
        },
        None => Ok(None),
    }
}

fn fetch_block_by_hash<T: BlockchainBackend>(
    db: &T,
    hash: BlockHash,
    compact: bool,
) -> Result<Option<HistoricalBlock>, ChainStorageError> {
    if let Some(header) = fetch_header_by_block_hash(db, hash)? {
        return Ok(Some(fetch_block(db, header.height, compact)?));
    }
    Ok(None)
}

fn fetch_orphan_blocks<T: BlockchainBackend>(db: &T) -> Result<Vec<ChainHeader>, ChainStorageError> {
    db.fetch_all_orphans()
}

fn check_for_valid_height<T: BlockchainBackend>(db: &T, height: u64) -> Result<(u64, bool), ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    let tip_height = metadata.best_block_height();
    if height > tip_height {
        return Err(ChainStorageError::InvalidQuery(format!(
            "Cannot get block at height {height}. Chain tip is at {tip_height}"
        )));
    }
    let pruned_height = metadata.pruned_height();
    Ok((tip_height, height < pruned_height))
}

/// The height to rewind the stored chain to so that it matches the checkpoints, or `None` if it already does. See
/// `BlockchainDatabase::rewind_off_non_checkpointed_chain`.
fn non_checkpointed_chain_rewind_height<T: BlockchainBackend>(
    db: &T,
    rules: &BaseNodeConsensusManager,
) -> Result<Option<u64>, ChainStorageError> {
    let header_tip = db.fetch_last_header()?.height;
    let checkpoints = rules.checkpoints();
    let stored = checkpoints
        .get(..checkpoints.partition_point(|c| c.height <= header_tip))
        .unwrap_or_default();
    let matches = |index: usize| -> Result<bool, ChainStorageError> {
        let checkpoint = stored
            .get(index)
            .ok_or_else(|| ChainStorageError::InvalidOperation(format!("Checkpoint index {index} out of range")))?;
        Ok(fetch_header(db, checkpoint.height)?.hash() == checkpoint.hash)
    };
    let checkpoint_height_before =
        |index: usize| index.checked_sub(1).and_then(|i| stored.get(i)).map_or(0, |c| c.height);

    // Each header commits to the one before it, so once a stored header misses a checkpoint every later checkpoint is
    // missed too, and the first miss can be found by bisection
    if let Some(last) = stored.len().checked_sub(1) &&
        !matches(last)?
    {
        if !matches(0)? {
            return Ok(Some(0));
        }
        let (mut matched, mut missed) = (0usize, last);
        while missed.saturating_sub(matched) > 1 {
            let mid = matched.saturating_add(missed.saturating_sub(matched) / 2);
            if matches(mid)? {
                matched = mid;
            } else {
                missed = mid;
            }
        }
        return Ok(Some(checkpoint_height_before(missed)));
    }

    // Above the last checkpoint and below the activation height, the caps are what bounds a chain's work. A network
    // without checkpoints has no fork to protect and no caps.
    if checkpoints.is_empty() {
        return Ok(None);
    }
    let last_checkpoint_height = stored.last().map_or(0, |c| c.height);
    let end = header_tip.min(rules.derived_monero_coinbase_activation_height().saturating_sub(1));
    for height in last_checkpoint_height.saturating_add(1)..=end {
        let header = db.fetch_chain_header_by_height(height)?;
        if !meets_pre_fork_rules(rules, header.header(), header.accumulated_data()) {
            return Ok(Some(last_checkpoint_height));
        }
    }
    Ok(None)
}

/// Whether a block has the checkpoint hash at its height, if there is one, and a target within the pre-fork cap if it
/// is below the derived Monero coinbase activation height (see `consensus::checkpoints`). `HeaderFullValidator`
/// enforces both on new headers; this is for blocks already held, which an older release may have accepted without
/// them. A network without checkpoints has no caps either, so nothing is checked there.
fn meets_pre_fork_rules(
    rules: &BaseNodeConsensusManager,
    header: &BlockHeader,
    accumulated_data: &BlockHeaderAccumulatedData,
) -> bool {
    if rules.checkpoints().is_empty() {
        return true;
    }
    let height = header.height;
    if rules
        .checkpoint_at(height)
        .is_some_and(|checkpoint| checkpoint.hash != accumulated_data.hash)
    {
        return false;
    }
    height >= rules.derived_monero_coinbase_activation_height() ||
        accumulated_data.target_difficulty <= rules.consensus_constants(height).max_pow_difficulty(header.pow_algo())
}

/// Removes blocks from the db from current tip to specified height.
/// Returns the blocks removed, ordered from tip to height.
///
/// On a pruned node, a rewind that reaches below the pruned height resets the chain to the genesis block in one
/// write instead, and returns only the blocks above the pruned height.
pub(crate) fn rewind_to_height<T: BlockchainBackend>(
    db: &mut T,
    target_height: u64,
) -> Result<Vec<Arc<ChainBlock>>, ChainStorageError> {
    rewind_or_reset_to_height(db, target_height).map(|(removed_blocks, _)| removed_blocks)
}

/// As `rewind_to_height`, and also returns whether the chain was reset to the genesis block
#[allow(clippy::too_many_lines)]
fn rewind_or_reset_to_height<T: BlockchainBackend>(
    db: &mut T,
    target_height: u64,
) -> Result<(Vec<Arc<ChainBlock>>, bool), ChainStorageError> {
    let last_header = db.fetch_last_header()?;
    // Delete headers
    let last_header_height = last_header.height;
    let metadata = db.fetch_chain_metadata()?;
    let last_block_height = metadata.best_block_height();
    // We use the cmp::max value here because we'll only delete headers here and leave remaining headers to be deleted
    // with the whole block
    let steps_back = last_header_height
        .checked_sub(cmp::max(last_block_height, target_height))
        .ok_or_else(|| {
            ChainStorageError::InvalidQuery(format!(
                "Cannot rewind to height ({}) that is greater than the tip header height {}.",
                cmp::max(target_height, last_block_height),
                last_header_height
            ))
        })?;

    if rewind_resets_chain(&metadata, target_height) {
        let effective_pruning_horizon = last_block_height.saturating_sub(metadata.pruned_height());
        warn!(
            target: LOG_TARGET,
            "WARNING, reorg past pruning horizon (more than {effective_pruning_horizon} blocks back), resetting the \
             chain to the genesis block"
        );
        // Only the blocks above the pruned height can be rebuilt; the pruned ones are not returned.
        let mut removed_blocks = Vec::with_capacity(usize::try_from(effective_pruning_horizon).unwrap_or(usize::MAX));
        for h in 0..effective_pruning_horizon {
            let block = fetch_block(db, last_block_height.saturating_sub(h), false)?;
            removed_blocks.push(Arc::new(block.try_into_chain_block()?));
        }
        reset_chain_to_genesis(db)?;
        return Ok((removed_blocks, true));
    }

    if steps_back > 0 {
        info!(
            target: LOG_TARGET,
            "Rewinding headers from height {} to {}",
            last_header_height,
            last_header_height.saturating_sub(steps_back)
        );
    }
    // We might have more headers than blocks, so we first see if we need to delete the extra headers.
    let new_header_tip = last_header_height.saturating_sub(steps_back);
    let mut txn = DbTransaction::new();
    // The checkpoint's outputs sit under headers up to its target, which are about to go
    if db.fetch_horizon_sync_output_checkpoint()?.is_some_and(|checkpoint| {
        cmp::max(checkpoint.checkpoint_height, checkpoint.sync_target_height) > new_header_tip
    }) {
        txn.clear_horizon_sync_output_checkpoint();
    }
    let mut write_size = 0usize;
    for height in (new_header_tip.saturating_add(1)..=last_header_height).rev() {
        info!(
            target: LOG_TARGET,
            "Rewinding headers at height {}",
            height,
        );
        let header = fetch_header(db, height)?;
        let header_hash = header.hash();
        // A failed horizon sync leaves outputs, and kernels with their block data, under headers above the block tip
        let outputs = db.fetch_outputs_in_block(&header_hash)?;
        if !outputs.is_empty() {
            txn.prune_synced_outputs(header_hash, &outputs);
        }
        write_size = write_size
            .saturating_add(outputs.len())
            .saturating_add(1)
            .saturating_add(queue_block_data_removal(db, &mut txn, &header)?);
        txn.delete_header(height);
        // Each write removes whole heights from the top, so an interrupted rewind leaves a shorter consistent chain
        if write_size >= HEADER_REWIND_WRITE_SIZE {
            db.write(mem::take(&mut txn))?;
            write_size = 0;
        }
    }
    if !txn.operations().is_empty() {
        db.write(txn)?;
    }
    // Delete blocks
    let steps_back = last_block_height.saturating_sub(target_height);
    // No blocks to remove, no need to update the best block
    if steps_back == 0 {
        return Ok((vec![], false));
    }

    let mut removed_blocks = Vec::with_capacity(usize::try_from(steps_back).unwrap_or(usize::MAX));
    info!(
        target: LOG_TARGET,
        "Rewinding blocks from height {last_block_height} to {target_height}"
    );

    db.set_stats_total_height(steps_back);
    for h in 0..steps_back {
        if h % 50 == 0 {
            db.update_stats_progress(h);
        }
        let mut txn = DbTransaction::new();
        let block_height = last_block_height.saturating_sub(h);
        info!(target: LOG_TARGET, "Deleting block {block_height}");
        let block = fetch_block(db, block_height, false)?;
        let block = Arc::new(block.try_into_chain_block()?);
        let block_hash = *block.hash();
        txn.delete_tip_block(block_hash);
        txn.delete_header(block_height);
        if !db.contains(&DbKey::OrphanBlock(*block.hash()))? {
            // Because we know we will remove blocks we can't recover, this will be a destructive rewind, so we
            // can't recover from this apart from resync from another peer. Failure here
            // should not be common as this chain has a valid proof of work that has been
            // tested at this point in time.
            txn.insert_chained_orphan(block.clone());
        }
        let block_total_accumulated_difficulty = block.accumulated_data().total_accumulated_difficulty;
        removed_blocks.push(block);
        // Set best block to one before, to keep DB consistent
        let chain_header = db.fetch_chain_header_by_height(block_height.saturating_sub(1))?;
        let metadata = db.fetch_chain_metadata()?;
        let expected_block_hash = *metadata.best_block_hash();
        txn.set_best_block(
            chain_header.height(),
            chain_header.accumulated_data().hash,
            chain_header.accumulated_data().total_accumulated_difficulty,
            expected_block_hash,
            chain_header.timestamp(),
        );
        // The rewound tip is the new orphan chain tip, with its own work.
        if h == 0 {
            debug!(target: LOG_TARGET, "Inserting new orphan chain tip: {block_hash}");
            txn.insert_orphan_chain_tip(block_hash, block_total_accumulated_difficulty);
        }
        // Update metadata
        debug!(
            target: LOG_TARGET,
            "Updating best block to height (#{}), total accumulated difficulty: {}",
            chain_header.height(),
            chain_header.accumulated_data().total_accumulated_difficulty
        );
        // This write operation is inside the loop to reduce the size of the write operation; this previously caused
        // issues.
        db.write(txn)?;
    }

    Ok((removed_blocks, false))
}

/// Queues the removal of the kernels, inputs and block accumulated data stored for the block of `header` without its
/// body, as kernel sync leaves them above the block tip. Returns about how many rows that removes.
fn queue_block_data_removal<T: BlockchainBackend>(
    db: &T,
    txn: &mut DbTransaction,
    header: &BlockHeader,
) -> Result<usize, ChainStorageError> {
    if db.fetch_block_accumulated_data_by_height(header.height)?.is_none() {
        return Ok(0);
    }
    let header_hash = header.hash();
    txn.delete_block_accumulated_data(header.height);
    txn.delete_all_kernerls_in_block(header_hash);
    txn.delete_all_inputs_in_block(header_hash);
    let kernels = header
        .kernel_mmr_size
        .saturating_sub(fetch_header(db, header.height.saturating_sub(1))?.kernel_mmr_size);
    Ok(usize::try_from(kernels).unwrap_or(usize::MAX).saturating_add(1))
}

/// Whether rewinding to `target_height` reaches below a pruned node's pruned height, which resets the chain to the
/// genesis block
fn rewind_resets_chain(metadata: &ChainMetadata, target_height: u64) -> bool {
    let effective_pruning_horizon = metadata.best_block_height().saturating_sub(metadata.pruned_height());
    metadata.is_pruned_node() && metadata.best_block_height().saturating_sub(target_height) > effective_pruning_horizon
}

/// The chain a chain from the split at `split_hash` has to beat, if replacing ours would reset this pruned node to the
/// genesis block: the stronger of our header tip and the strongest header we validated and then lost to a rewind.
/// A reset loses everything we hold, so it needs a chain stronger than all of it.
fn reset_reference<T: BlockchainBackend>(
    db: &T,
    comparer: &dyn ChainStrengthComparer,
    split_hash: BlockHash,
) -> Result<Option<ChainHeader>, ChainStorageError> {
    if !rewind_would_reset(db, split_hash)? {
        return Ok(None);
    }
    let header_tip = db.fetch_last_chain_header()?;
    match db.fetch_lost_header_tip()? {
        Some(lost) if comparer.compare(&lost, &header_tip) == Ordering::Greater => Ok(Some(lost)),
        _ => Ok(Some(header_tip)),
    }
}

/// Before a rewind to the split at `split_hash` deletes headers we hold above our block tip, remember the strongest of
/// them, so that losing them cannot lower what a later reset has to beat
fn remember_lost_header_tip<T: BlockchainBackend>(
    db: &mut T,
    comparer: &dyn ChainStrengthComparer,
    split_hash: BlockHash,
) -> Result<(), ChainStorageError> {
    let split = fetch_header_by_block_hash(&*db, split_hash)?.ok_or(ChainStorageError::ValueNotFound {
        entity: "BlockHeader",
        field: "block_hash",
        value: split_hash.to_hex(),
    })?;
    let best_block_height = db.fetch_chain_metadata()?.best_block_height();
    let header_tip = db.fetch_last_chain_header()?;
    if header_tip.height() <= cmp::max(best_block_height, split.height) {
        return Ok(());
    }
    if let Some(lost) = db.fetch_lost_header_tip()? &&
        comparer.compare(&lost, &header_tip) != Ordering::Less
    {
        return Ok(());
    }
    let mut txn = DbTransaction::new();
    txn.set_lost_header_tip(header_tip);
    db.write(txn)
}

/// Whether rewinding to the block `block_hash` would reset the chain to the genesis block
fn rewind_would_reset<T: BlockchainBackend>(db: &T, block_hash: BlockHash) -> Result<bool, ChainStorageError> {
    let target_header = fetch_header_by_block_hash(db, block_hash)?.ok_or(ChainStorageError::ValueNotFound {
        entity: "BlockHeader",
        field: "block_hash",
        value: block_hash.to_hex(),
    })?;
    Ok(rewind_resets_chain(&db.fetch_chain_metadata()?, target_header.height))
}

fn rewind_to_hash<T: BlockchainBackend>(
    db: &mut T,
    block_hash: BlockHash,
) -> Result<Vec<Arc<ChainBlock>>, ChainStorageError> {
    rewind_or_reset_to_hash(db, block_hash).map(|(removed_blocks, _)| removed_blocks)
}

/// As `rewind_to_hash`, and also returns whether the chain was reset to the genesis block
fn rewind_or_reset_to_hash<T: BlockchainBackend>(
    db: &mut T,
    block_hash: BlockHash,
) -> Result<(Vec<Arc<ChainBlock>>, bool), ChainStorageError> {
    let block_hash_hex = block_hash.to_hex();
    let target_header = fetch_header_by_block_hash(&*db, block_hash)?.ok_or(ChainStorageError::ValueNotFound {
        entity: "BlockHeader",
        field: "block_hash",
        value: block_hash_hex,
    })?;
    rewind_or_reset_to_height(db, target_header.height)
}

/// How far above the GHSA-3qmx-q9pv-f3m4 activation height a node's own tip has to be before the deep reorg
/// anchor ([`reorg_reintroduces_pre_ghsa_blocks`]) engages.
///
/// The anchor is the only rule in the advisory's set that is not a function of the candidate blocks alone: it
/// asks where *our* tip is. Two honest nodes are never at the same height, so any such rule can make them decide
/// the same fork differently, and this one decides it permanently - the loser discards the fork, long-bans the
/// peers serving it and needs a resync. The window is what confines that disagreement to forks no honest chain
/// produces: a refusal requires the refusing node's tip to be at least `WINDOW` blocks above the activation
/// height while the fork reaches below it, so every refused reorg is at least `WINDOW + 2` blocks deep. Below
/// that depth every node agrees, whatever its tip.
///
/// 360 was chosen because:
///
///   * it is `coinbase_min_maturity` at the MainNet activation height - the depth at which the protocol already treats
///     a block as settled, since a deeper reorg would unspend matured coinbases and break far more than fork choice. A
///     chain that can reorg this deep has bigger problems than this rule;
///   * it is four times the 90 block LWMA `difficulty_block_window`, and twice that window's span in chain blocks on a
///     two algorithm chain, so a refused fork covers a full difficulty adjustment on both algorithms;
///   * observed reorgs are one to three blocks deep, so it leaves two orders of magnitude of headroom;
///   * at the effective block times of the two scheduled networks it is about 12 hours on MainNet and 3 hours on
///     Esmeralda, and far below the thousand-plus block forks the attack this anchors against contemplates.
///
/// **The cost is real and is accepted deliberately:** for `WINDOW` blocks after the activation height the anchor
/// does not engage, and a fork rooted in the pre-fork range can still replace the chain. That exposure is not
/// what decides the attack, though. The same fork is available for the entire unbounded period *before* the
/// activation height, so an attacker able to mount it can mount it a day early and the anchor never sees it
/// either way. What the anchor buys is that the pre-fork range is sealed permanently after the window closes,
/// and buying that at the cost of partitioning honest nodes on routine reorgs would be a bad trade.
///
/// The anchor only protects a node whose own tip is past the window. A node still syncing the pre-fork range, or one
/// whose tip is inside the window, is protected instead by the checkpoints in `consensus::checkpoints`, which fix the
/// block hash at regular heights below the activation height, and by the caps on the pre-fork RandomXM and Cuckaroo
/// targets in the consensus constants, which bound how much work a forged chain between two checkpoints can claim.
pub const GHSA_DEEP_REORG_CONFIRMATION_WINDOW: u64 = 360;

/// GHSA-3qmx-q9pv-f3m4 deep reorg anchor: is this reorg trying to put blocks written under the advisory's
/// *pre-fork* proof of work rules onto a chain that has already moved past the fork?
///
/// # Why this is needed at all
///
/// Every one of the advisory's consensus rules is gated on the *block's own* height, which is what makes them a
/// fork rather than a retroactive invalidation of history. Below the activation height the forgeable legacy Monero
/// coinbase sponge and the merged-namespace Cuckaroo verifier are still the rules, and they stay the rules
/// forever, because the blocks that were mined under them are on chain and cannot be re-validated.
///
/// That grandfathering is safe for history. It is not safe for the *future* of a chain that has passed the fork,
/// because nothing else in the system bounds how far back a reorg may reach:
///
///   * the accumulator credits `achieved_target.target()` rather than the achieved difficulty
///     (`blocks/accumulated_data.rs`), so a block that did no work still counts for the full target;
///   * fork choice is pure `total_accumulated_difficulty`, with height only a tiebreak
///     (`consensus/chain_strength_comparer.rs`);
///   * there is no reorg depth cap, and before the pre-fork checkpoints and caps (below) MainNet RandomXM had
///     `max_difficulty = Difficulty::max()` and there was no consensus checkpoint.
///
/// So an attacker forks below the activation height, re-uses one real high difficulty Monero solution to mint
/// blocks for free under the legacy rules, ramps the LWMA target, out-accumulates the honest chain and unwinds
/// everything above the fork point - including blocks mined after the fork under the new rules. On a pruned node
/// a rewind below the pruned height additionally resets the chain to the genesis block.
///
/// # The rule
///
/// Once our tip is at least [`GHSA_DEEP_REORG_CONFIRMATION_WINDOW`] blocks above the activation height, refuse a
/// reorg whose *lowest newly added block* is below that height.
///
/// Three things about that phrasing are deliberate:
///
///   * It is stated in terms of the blocks being **added**, not the fork point. Those are the blocks that would be
///     validated under the weaker rules, and they are the only thing the attack can get for free. A fork point at
///     `activation - 1` whose first added block is at the activation height adds nothing that is not subject to the new
///     rules, so there is nothing to refuse.
///   * **The confirmation window is what keeps honest nodes together.** Without it the rule is an absolute height
///     boundary, and an absolute boundary splits the network at exactly the place it is least affordable. Take a three
///     block reorg across the fork, with our tip at the activation height, the fork point two blocks below it and added
///     blocks from `activation - 1` upwards. A node at the activation height would refuse it while its neighbour, one
///     block behind, accepts it. The refusal is not a deferral either: the fork is discarded, the header sync half of
///     the anchor long-bans every peer serving it, and the node only recovers by resyncing from scratch. Reorgs two or
///     three deep are routine on a two algorithm chain with two minute blocks, so an absolute boundary would strand
///     nodes on ordinary chain activity. With the window, a refusal implies a reorg at least
///     `GHSA_DEEP_REORG_CONFIRMATION_WINDOW + 2` blocks deep, because the refusing node's tip is that far above the
///     fork point. Every reorg the network treats as ordinary is therefore accepted by every node no matter where its
///     tip is, and disagreement is confined to forks far deeper than honest chain activity produces. The price is
///     stated plainly in the constant's own documentation: for that many blocks after the activation height the node is
///     still exposed to the attack.
///   * It rides the existing activation height, derived from the consensus constants
///     (`BaseNodeConsensusManager::derived_monero_coinbase_activation_height`). There is no new consensus constant and
///     no second height to coordinate. On a network where the advisory's fork is unscheduled the activation height is
///     `u64::MAX`, so the (saturating) engagement height is `u64::MAX` too and no reachable tip reaches it, and on
///     LocalNet the activation height is 0, so `lowest_new_block_height < 0` is never true and it is equally inert. It
///     also keeps the rule inert for a node syncing history: a node below the engagement height applies the pre-fork
///     rules and reorgs freely inside the pre-fork range, exactly as it must to reconstruct history, with the
///     checkpoints and the pre-fork caps (see [`GHSA_DEEP_REORG_CONFIRMATION_WINDOW`]) bounding what it can be fed.
///
/// # This is a consensus rule
///
/// It changes chain selection, and unlike the advisory's other rules it is not a function of the candidate
/// blocks alone - two nodes at different heights can decide a fork differently. That is the trade-off the window
/// bounds rather than removes. A node that refuses the majority chain stays on its own fork permanently and has
/// to be resynced; the log message at the refusal site says so.
pub fn reorg_reintroduces_pre_ghsa_blocks(
    local_tip_height: u64,
    lowest_new_block_height: u64,
    ghsa_activation_height: u64,
) -> bool {
    local_tip_height >= ghsa_activation_height.saturating_add(GHSA_DEEP_REORG_CONFIRMATION_WINDOW) &&
        lowest_new_block_height < ghsa_activation_height
}

// Checks whether we should add the block as an orphan. If it is the case, the orphan block is added and the chain
// is reorganised if necessary.
fn handle_possible_reorg<T: BlockchainBackend>(
    db: &mut T,
    config: &BlockchainDatabaseConfig,
    consensus_manager: &BaseNodeConsensusManager,
    block_validator: &dyn CandidateBlockValidator<T>,
    header_validator: &dyn HeaderChainLinkedValidator<T>,
    chain_strength_comparer: &dyn ChainStrengthComparer,
    candidate_block: Arc<Block>,
    // smt_writer: &mut LmdbTreeWriter,
) -> Result<AddBlockOutcome, ChainStorageError> {
    let timer = Instant::now();
    let height = candidate_block.header.height;
    let hash = candidate_block.header.hash();
    let candidate_body_received =
        insert_orphan_and_find_new_tips(db, candidate_block, header_validator, consensus_manager)?;
    let after_orphans = timer.elapsed();
    let res = swap_to_highest_pow_chain(
        db,
        config,
        consensus_manager,
        block_validator,
        chain_strength_comparer,
        Some(CandidateBlock {
            hash,
            body_received: candidate_body_received,
        }),
    );
    trace!(
        target: LOG_TARGET,
        "[handle_possible_reorg] block #{}, insert_orphans in {:.2?}, swap_to_highest in {:.2?} '{}'",
        height,
        after_orphans,
        timer.elapsed().saturating_sub(after_orphans),
        hash.to_hex(),
    );
    res
}

/// Validate and add the blocks of a fork chain on top of the current tip, which the caller has rewound to the fork
/// point.
///
/// Every block is committed as soon as it validates, so on an error the blocks before the one that failed are left
/// on the main chain, and it is up to the caller to keep them or restore the previous chain. A block that fails body
/// validation is returned as `ChainStorageError::HeldBlockInvalid`, whichever block of the chain it is, with whether
/// its body is the one its header commits to. The failed block is left in the orphan pool, for the caller to delete
/// together with everything built on it.
///
/// `validated` holds the blocks that already passed body validation earlier in the same call; they are not validated
/// again (see `swap_to_highest_pow_chain`), and every block that passes is added to it.
fn reorganize_chain<T: BlockchainBackend>(
    backend: &mut T,
    block_validator: &dyn CandidateBlockValidator<T>,
    new_chain_from_fork: &VecDeque<Arc<ChainBlock>>,
    validated: &mut HashSet<HashOutput>,
) -> Result<(), ChainStorageError> {
    for block in new_chain_from_fork {
        let block_hash = *block.hash();
        let chain_metadata = backend.fetch_chain_metadata()?;
        let result = if validated.contains(&block_hash) {
            Ok(())
        } else {
            block_validator.validate_body_with_metadata(backend, block, &chain_metadata)
        };
        if let Err(e) = result {
            warn!(
                target: LOG_TARGET,
                "Orphan block {} ({}) failed validation during chain reorg: {:?}",
                block.header().height,
                block_hash,
                e
            );
            // Only a block whose body is the one its header commits to is memoised as bad. The body of an orphan was
            // supplied by a peer and never checked against the header, so a fake body under an honest header must
            // not get the honest block blacklisted. The orphan is deleted either way (by the caller), so the honest
            // block can be fetched again.
            let body_matches = body_matches_header(backend, block.block()).unwrap_or(false);
            if e.get_ban_reason()
                .is_some_and(|reason| reason.ban_duration != BanPeriod::Short)
            {
                if body_matches {
                    let mut txn = DbTransaction::new();
                    txn.insert_bad_block(block.header().hash(), block.header().height, e.to_string());
                    backend.write(txn)?;
                } else {
                    debug!(
                        target: LOG_TARGET,
                        "Block {} ({}) body does not match its header, not marking it as bad",
                        block.header().height,
                        block_hash
                    );
                }
            }
            return Err(ChainStorageError::HeldBlockInvalid {
                hash: block_hash,
                body_verified: body_matches,
                // Who sent the body is the caller's to work out
                sent_body_failed: false,
                source: e,
            });
        }

        validated.insert(block_hash);
        let mut txn = DbTransaction::new();
        txn.delete_orphan(block_hash);
        insert_best_block(&mut txn, block.clone())?;
        // Failed to store the block - this should typically never happen unless there is a bug in the validator
        // (e.g. does not catch a double spend). The caller restores the chain.
        backend.write(txn)?;
    }

    Ok(())
}

/// The GHSA-3qmx-q9pv-f3m4 deep reorg anchor as `swap_to_highest_pow_chain` applies it. Returns `true` if the
/// swap was refused, in which case the fork has been discarded and the caller must not reorg.
///
/// See [`reorg_reintroduces_pre_ghsa_blocks`] for the rule and why it is phrased in terms of the lowest added
/// block rather than the fork point.
fn refuse_reorg_below_ghsa_activation<T: BlockchainBackend>(
    db: &mut T,
    consensus_manager: &BaseNodeConsensusManager,
    tip_header: &ChainHeader,
    best_fork_header: &ChainHeader,
    reorg_chain: &VecDeque<Arc<ChainBlock>>,
) -> Result<bool, ChainStorageError> {
    let lowest_new_block = match reorg_chain.front() {
        Some(block) => block,
        None => return Ok(false),
    };
    let activation_height = consensus_manager.derived_monero_coinbase_activation_height();
    if !reorg_reintroduces_pre_ghsa_blocks(tip_header.height(), lowest_new_block.height(), activation_height) {
        return Ok(false);
    }

    error!(
        target: LOG_TARGET,
        "REFUSED a deep reorg (GHSA-3qmx-q9pv-f3m4). A fork chain of {} block(s) starting at height {} ({}) would \
         have replaced our chain from there upwards, but the advisory's proof of work rules only become consensus \
         at height {} and our tip is already at {}. Blocks below that height are still validated with the pre-fork \
         verifiers the advisory describes as forgeable, so a chain rooted there can be minted at no proof of work \
         cost no matter how much accumulated difficulty it claims ({}). This fork is being discarded, not queued: \
         it will never be accepted by this node. If you believe it is the honest chain, this node's database is on \
         the wrong side of the fork and has to be resynced from scratch.",
        reorg_chain.len(),
        lowest_new_block.height(),
        lowest_new_block.hash(),
        activation_height,
        tip_header.height(),
        best_fork_header.accumulated_data().total_accumulated_difficulty,
    );

    // Drop the whole fork out of the orphan pool rather than leaving it to win `find_strongest_orphan_tip` again on
    // the next block: if it stayed, it would mask every legitimate fork behind it and the node would stop following
    // the chain at all.
    //
    // What has to go is the orphan *subtree* rooted at the lowest new block, not just `reorg_chain`.
    // `reorg_chain` is the single linking chain `get_orphan_link_main_chain` walked back to the main chain, but
    // `find_orphan_descendant_tips_of` registers a tip for *every* descendant, so the same fork can carry several
    // tips - an attacker announcing two near-equal tips on the refused fork costs nothing under exactly the
    // premise this rule exists for. Deleting only the linking chain would leave the sibling branches in
    // `orphans_db` and `orphan_chain_tips_db` with their parent gone, and the next `swap_to_highest_pow_chain`
    // that picked one of them would fail `get_orphan_link_main_chain` with `InvalidOperation` - an error that
    // propagates out of `add_block` before `cleanup_orphans` runs, so the node stops accepting blocks entirely
    // until it is restarted. The subtree is deleted in reverse discovery order, so every child goes before its
    // parent: each delete then either removes a tip or promotes a parent that is itself deleted later, and the
    // root's parent is in the main chain rather than the orphan pool, so the last delete promotes nothing and no
    // stale tip is left behind. (`LMDBDatabase::delete_orphan` promotes with `lmdb_replace` for the same reason:
    // a parent with two tip children is promoted once per child.)
    //
    // Nothing is recorded in `bad_blocks` here. It looks like the obvious anti-replay, and it was tried, but it
    // cannot work at this call site: the refusal runs *before* any rewind, so `best_block_height` is still our
    // tip, while the record would be at a height below the activation height - and `insert_bad_block_and_cleanup`
    // sweeps every record below `best_block_height - CLEAN_BAD_BLOCKS_BEFORE_REL_HEIGHT`, which is
    // `best_block_height` itself in a non-test build, in the same write transaction. The record would be deleted
    // the moment it was written. Making it survive would mean either a record the sweep never reclaims - an
    // unbounded, remotely triggered table, since minting distinct pre-activation forks is free to the attacker -
    // or widening the sweep for every other caller. Neither is worth it: re-announcing the fork just has it
    // orphaned, refused and dropped again, which is the same cost as any other orphan spam and is bounded by the
    // orphan pool's own capacity.
    let mut txn = DbTransaction::new();
    for hash in orphan_subtree_hashes(db, *lowest_new_block.hash())?.iter().rev() {
        txn.delete_orphan(*hash);
    }
    db.write(txn)?;
    Ok(true)
}

/// Every orphan in the subtree rooted at `root_hash`, parents before children.
///
/// `fetch_orphan_children_of` is the only index that answers "what is hanging off this orphan", and a fork can
/// branch, so the walk has to be transitive rather than a single chain. Returned in breadth first order; a
/// caller deleting the subtree reverses it, which puts every child before its parent.
pub(crate) fn orphan_subtree_hashes<T: BlockchainBackend>(
    db: &T,
    root_hash: HashOutput,
) -> Result<Vec<HashOutput>, ChainStorageError> {
    let mut ordered = Vec::new();
    let mut to_visit = VecDeque::new();
    to_visit.push_back(root_hash);
    while let Some(hash) = to_visit.pop_front() {
        ordered.push(hash);
        for child in db.fetch_orphan_children_of(hash)? {
            to_visit.push_back(child.header.hash());
        }
    }
    Ok(ordered)
}

/// Delete the orphans below `tip_hash` that are still held, down to the one whose parent is missing, together with
/// everything built on them.
fn delete_dangling_orphan_chain<T: BlockchainBackend>(
    db: &mut T,
    tip_hash: HashOutput,
) -> Result<(), ChainStorageError> {
    let mut root = tip_hash;
    while let Some(block) = db.fetch_orphan_chain_block(root)? {
        let parent = block.header().prev_hash;
        if db.fetch_orphan_chain_block(parent)?.is_none() {
            break;
        }
        root = parent;
    }
    let mut txn = DbTransaction::new();
    for hash in orphan_subtree_hashes(db, root)?.iter().rev() {
        txn.delete_orphan(*hash);
    }
    db.write(txn)
}

/// The block being added, as far as blame for a failed reorg is concerned
#[derive(Clone, Copy)]
struct CandidateBlock {
    hash: HashOutput,
    /// Whether the body held for the block is the one its sender just sent. If the block was already held, the body
    /// held for it may have come from someone else.
    body_received: bool,
}

/// Swap the main chain to the strongest valid chain the database holds, and return the net change.
///
/// A reorg onto the strongest orphan tip can fail on any block of the fork chain. The blocks before it are valid, so
/// they are kept if they alone are stronger than the chain they replaced and go back into the orphan pool otherwise,
/// and the failed block is dropped with every orphan built on it (see `swap_to_strongest_orphan_tip`). Another tip may
/// then be the strongest, so this repeats until no orphan tip is stronger than the main chain, or until a block fails
/// for a reason that is not its own fault (a local storage error, say), which could recur on every fork. Every failed
/// attempt deletes at least the block that failed, and every refused one at least the lowest block of its fork, so it
/// ends; the number of attempts is bounded by the orphan pool, and every failed one cost whoever made it a block's
/// worth of proof of work.
///
/// `candidate` is the block being added, if any. A failure is blamed on its sender only if the block that failed is
/// that block with the body its sender just sent, or that block or an ancestor of it with a body that matches its
/// header.
///
/// A block that passed body validation in an earlier attempt is not validated again when a later attempt applies it.
/// That is sound because the verdict is a function of the block and the chain it is applied on, and both are the same:
/// - the block's hash fixes its parent, so it is always applied on top of the same chain, and the chain state the
///   validator reads (the UTXO set, kernels, the seed height index and so on) is a function of that chain alone, since
///   every rewind undoes it exactly; nothing prunes the database while the write lock is held;
/// - the hash covers only the header, but the body is the same too: a validated block is committed to the main chain
///   (after `delete_orphan`), and if it is rewound later in the call, `rewind_to_height` puts that same stored body
///   back in the orphan pool. Nothing else writes an orphan with that hash while the write lock is held.
///
/// Without this an attacker holding n invalid tips on top of a k block prefix that is not stronger than our chain had
/// the prefix validated n times in one call.
#[allow(clippy::too_many_lines)]
fn swap_to_highest_pow_chain<T: BlockchainBackend>(
    db: &mut T,
    config: &BlockchainDatabaseConfig,
    consensus_manager: &BaseNodeConsensusManager,
    block_validator: &dyn CandidateBlockValidator<T>,
    chain_strength_comparer: &dyn ChainStrengthComparer,
    candidate: Option<CandidateBlock>,
) -> Result<AddBlockOutcome, ChainStorageError> {
    // The net change from the tip we started at: added lowest first, removed highest first, as in `BlockAddResult`
    let mut added: Vec<Arc<ChainBlock>> = Vec::new();
    let mut removed: Vec<Arc<ChainBlock>> = Vec::new();
    let mut rejected: Vec<RejectedBlock> = Vec::new();
    let mut validated = HashSet::new();
    let starting_tip_header = db.fetch_tip_header()?;
    let starting_tip = *starting_tip_header.hash();
    let mut was_reset = false;
    loop {
        let attempt = match swap_to_strongest_orphan_tip(
            db,
            config,
            consensus_manager,
            block_validator,
            chain_strength_comparer,
            candidate,
            &mut validated,
        ) {
            Ok(attempt) => attempt,
            // An earlier attempt changed the main chain, or dropped the block being added (and may have found its
            // sender to blame), and that must reach the caller rather than this error. The tip that failed is still
            // in the orphan pool and is tried again on the next block.
            Err(e)
                if !added.is_empty() ||
                    !removed.is_empty() ||
                    rejected.iter().any(|rejection| rejection.dropped_candidate) =>
            {
                error!(
                    target: LOG_TARGET,
                    "Failed to swap to the strongest orphan tip after an earlier attempt in the same call: {e}"
                );
                // The attempt that failed should have restored the chain it started from, but it failed, so check
                // that the database is where the earlier attempts left it before reporting their change. If it is
                // not, the change cannot be reported correctly, and the node needs attention.
                let expected_tip = match (added.last(), removed.last()) {
                    (Some(block), _) => *block.hash(),
                    (None, Some(block)) => block.header().prev_hash,
                    (None, None) => starting_tip,
                };
                let actual_tip = *db.fetch_tip_header()?.hash();
                if actual_tip != expected_tip {
                    error!(
                        target: LOG_TARGET,
                        "After a failed reorg attempt the tip is {actual_tip}, not {expected_tip} as expected. The \
                         chain change of this call cannot be reported; the node's database needs attention."
                    );
                    return Err(ChainStorageError::DataInconsistencyDetected {
                        function: "swap_to_highest_pow_chain",
                        details: format!(
                            "tip is {actual_tip} after a failed reorg attempt ({e}), expected {expected_tip}"
                        ),
                    });
                }
                break;
            },
            Err(e) => return Err(e),
        };
        let (attempt_removed, attempt_added, is_done) = match attempt {
            SwapAttempt::NoStrongerTip => (vec![], vec![], true),
            SwapAttempt::Refused => (vec![], vec![], false),
            SwapAttempt::Reorged {
                removed: attempt_removed,
                added: attempt_added,
            } => (attempt_removed, attempt_added, true),
            SwapAttempt::Reset {
                removed: attempt_removed,
            } => {
                was_reset = true;
                (attempt_removed, vec![], true)
            },
            SwapAttempt::Failed {
                removed: attempt_removed,
                added: attempt_added,
                rejected: rejection,
            } => {
                // A verdict that is not the block's fault (a local storage error, say) can recur for every fork we
                // try, so one such fault must not run through every stronger tip we hold: stop here. The failed
                // block's subtree has been dropped, as it always was on any error, so the next block does not pin on
                // it either.
                let is_local_fault = !is_block_fault(&rejection.error);
                rejected.push(rejection);
                (attempt_removed, attempt_added, is_local_fault)
            },
        };
        // Blocks are removed from the tip down, so a removed block is either the last one an earlier attempt added,
        // which undoes that, or the next one down on the chain we started with.
        for block in attempt_removed {
            if added.last().is_some_and(|last| last.hash() == block.hash()) {
                added.pop();
            } else {
                removed.push(block);
            }
        }
        // Likewise a block added back on top of the chain we started with undoes its removal
        for block in attempt_added {
            if removed.last().is_some_and(|last| last.hash() == block.hash()) {
                removed.pop();
            } else {
                added.push(block);
            }
        }
        if is_done {
            break;
        }
    }

    // After a reset the chain is the genesis block alone, which is reported as added so listeners see the new tip. It
    // is a reorg even if no removed block could be rebuilt.
    if was_reset {
        added = vec![Arc::new(db.fetch_genesis_block())];
        log_and_track_reorg(db, config, &starting_tip_header, &added, &removed);
    }
    // A reorg is required when any blocks are removed or more than one are added
    // see https://github.com/tari-project/tari/issues/2101
    let result = if was_reset || !removed.is_empty() || added.len() > 1 {
        BlockAddResult::ChainReorg { added, removed }
    } else {
        match added.pop() {
            Some(block) => BlockAddResult::Ok(block),
            None => BlockAddResult::OrphanBlock,
        }
    };
    Ok(AddBlockOutcome { result, rejected })
}

/// What `BlockchainDatabase::rewind_for_pending_chain` did
#[derive(Debug)]
pub enum PendingChainRewind {
    /// The chain was rewound to the split; these blocks were removed
    Rewound(Vec<Arc<ChainBlock>>),
    /// The rewind reset the chain to the genesis block; these blocks were removed
    Reset(Vec<Arc<ChainBlock>>),
    /// The rewind would have reset the chain and the pending chain is not stronger than the chain a reset has to beat,
    /// so nothing was done
    Refused,
    /// The rewind would have reset the chain, which was not allowed yet, so nothing was done
    WouldReset,
    /// Only a reset was allowed, and the rewind would no longer reset the chain, so nothing was done
    NoLongerResets,
}

/// Whether `BlockchainDatabase::rewind_for_pending_chain` may reset the chain
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetPermission {
    /// A rewind that would reset the chain is not done
    NotYet,
    /// The rewind may reset the chain
    Allowed,
    /// Only a reset is done: the pending headers no longer link to our chain except through the genesis block
    Required,
}

/// What one attempt to swap to the strongest orphan tip did
enum SwapAttempt {
    /// No orphan tip is stronger than the main chain. Nothing changed.
    NoStrongerTip,
    /// The strongest tip's fork was refused by the deep reorg anchor, would reset the chain without beating everything
    /// we hold, or does not link to the main chain, and was dropped. Nothing else changed.
    Refused,
    /// The rewind to the fork reset the chain to the genesis block, dropping the fork and every other orphan.
    /// `removed` holds only the blocks above the pruned height.
    Reset { removed: Vec<Arc<ChainBlock>> },
    /// The main chain was swapped to the strongest tip
    Reorged {
        removed: Vec<Arc<ChainBlock>>,
        added: Vec<Arc<ChainBlock>>,
    },
    /// A block of the fork chain failed validation and was dropped with every orphan built on it. If the blocks before
    /// it were stronger than the chain they replaced they are on the main chain, and `removed` and `added` say so;
    /// otherwise both are empty and the chain is as it was.
    Failed {
        removed: Vec<Arc<ChainBlock>>,
        added: Vec<Arc<ChainBlock>>,
        rejected: RejectedBlock,
    },
}

#[allow(clippy::too_many_lines)]
fn swap_to_strongest_orphan_tip<T: BlockchainBackend>(
    db: &mut T,
    config: &BlockchainDatabaseConfig,
    consensus_manager: &BaseNodeConsensusManager,
    block_validator: &dyn CandidateBlockValidator<T>,
    chain_strength_comparer: &dyn ChainStrengthComparer,
    candidate: Option<CandidateBlock>,
    validated: &mut HashSet<HashOutput>,
) -> Result<SwapAttempt, ChainStorageError> {
    let strongest_orphan_tips = db.fetch_strongest_orphan_chain_tips()?;
    if strongest_orphan_tips.is_empty() {
        // we have no orphan chain tips, we are on the best tip we have, so lets return ok
        remove_non_canonical_headers(db)?;
        return Ok(SwapAttempt::NoStrongerTip);
    }
    // Check the accumulated difficulty of the best fork chain compared to the main chain.
    let best_fork_header =
        find_strongest_orphan_tip(strongest_orphan_tips, chain_strength_comparer).ok_or_else(|| {
            // This should never happen because a block is always added to the orphan pool before
            // checking, but just in case
            warn!(
                target: LOG_TARGET,
                "Unable to find strongest orphan tip`. This should never happen.",
            );
            ChainStorageError::InvalidOperation("No chain tips found in orphan pool".to_string())
        })?;
    let tip_header = db.fetch_tip_header()?;
    match chain_strength_comparer.compare(&best_fork_header, &tip_header) {
        Ordering::Greater => {
            debug!(
                target: LOG_TARGET,
                "Fork chain (accum_diff:{}, hash:{}) is stronger than the current tip (#{} ({})).",
                best_fork_header.accumulated_data().total_accumulated_difficulty,
                best_fork_header.accumulated_data().hash,
                tip_header.height(),
                tip_header.hash(),
            );
        },
        Ordering::Less | Ordering::Equal => {
            debug!(
                target: LOG_TARGET,
                "Fork chain (accum_diff:{}, hash:{}) with block {} ({}) has a weaker difficulty.",
                best_fork_header.accumulated_data().total_accumulated_difficulty,
                best_fork_header.accumulated_data().hash,
                tip_header.header().height,
                tip_header.hash(),
            );
            remove_non_canonical_headers(db)?;
            return Ok(SwapAttempt::NoStrongerTip);
        },
    }

    let reorg_chain = match get_orphan_link_main_chain(db, best_fork_header.hash()) {
        Ok(reorg_chain) => reorg_chain,
        // An ancestor of the tip is gone from the orphan pool, so the fork can never be linked. Drop what is left of
        // it, so that it neither wins again nor stops the next tip from being tried.
        Err(ChainStorageError::InvalidOperation(e)) => {
            warn!(
                target: LOG_TARGET,
                "Orphan tip #{} ({}) does not link to the main chain, dropping it: {e}",
                best_fork_header.height(),
                best_fork_header.hash(),
            );
            delete_dangling_orphan_chain(db, *best_fork_header.hash())?;
            return Ok(SwapAttempt::Refused);
        },
        Err(e) => return Err(e),
    };
    let lowest_new_block = reorg_chain
        .front()
        .expect("The new orphan block should be in the queue")
        .clone();
    let fork_hash = lowest_new_block.header().prev_hash;

    // GHSA-3qmx-q9pv-f3m4 deep reorg anchor. This is the choke point for the gossip driven reorg path: it is the
    // first place where both halves of the question are known - our own tip, and the full set of blocks the swap
    // would add - and it is still *before* `reorganize_chain`, so nothing has been rewound and a pruned node has not
    // been reset to the genesis block. The header sync path does not come through here and is
    // anchored separately, in `HeaderSynchronizer::determine_sync_status`.
    if refuse_reorg_below_ghsa_activation(db, consensus_manager, &tip_header, &best_fork_header, &reorg_chain)? {
        remove_non_canonical_headers(db)?;
        return Ok(SwapAttempt::Refused);
    }

    // Orphans are held across restarts and a startup rewind moves the blocks it removes into the orphan pool, so a
    // fork can contain blocks accepted before the pre-fork checkpoints and caps existed. `reorganize_chain` only
    // checks bodies, so they are checked here, and the fork is dropped from the first block that fails.
    if let Some(block) = reorg_chain
        .iter()
        .find(|block| !meets_pre_fork_rules(consensus_manager, block.header(), block.accumulated_data()))
    {
        warn!(
            target: LOG_TARGET,
            "Refusing fork tip #{} ({}): block #{} ({}) does not match this release's checkpoints or pre-fork target \
             caps. Dropping it.",
            best_fork_header.height(),
            best_fork_header.hash(),
            block.height(),
            block.hash(),
        );
        let mut txn = DbTransaction::new();
        for hash in orphan_subtree_hashes(db, *block.hash())?.iter().rev() {
            txn.delete_orphan(*hash);
        }
        db.write(txn)?;
        remove_non_canonical_headers(db)?;
        return Ok(SwapAttempt::Refused);
    }

    // A fork that resets a pruned node to the genesis block also has to beat everything we hold, so that a short fork
    // cannot wipe a stronger header chain we validated. Drop it as the deep reorg anchor does.
    let reset_reference = reset_reference(db, chain_strength_comparer, fork_hash)?;
    if let Some(reference) = &reset_reference &&
        chain_strength_comparer.compare(&best_fork_header, reference) != Ordering::Greater
    {
        warn!(
            target: LOG_TARGET,
            "Refusing fork tip #{} ({}): it would reset the chain to the genesis block but is not stronger than our \
             header tip. Dropping it.",
            best_fork_header.height(),
            best_fork_header.hash(),
        );
        let mut txn = DbTransaction::new();
        for hash in orphan_subtree_hashes(db, *lowest_new_block.hash())?.iter().rev() {
            txn.delete_orphan(*hash);
        }
        db.write(txn)?;
        remove_non_canonical_headers(db)?;
        return Ok(SwapAttempt::Refused);
    }
    if reset_reference.is_none() {
        remember_lost_header_tip(db, chain_strength_comparer, fork_hash)?;
    }

    // Note: This will also remove ay surplus headers (i.e. headers that are not linked to any blocks)
    let (removed_blocks, was_reset) = rewind_or_reset_to_hash(db, fork_hash)?;
    debug!(
        target: LOG_TARGET,
        "Validate and add {} chain block(s) from block {}. Rewound blocks: [{}]",
        reorg_chain.len(),
        fork_hash,
        removed_blocks
            .iter()
            .map(|b| b.height().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
    // A rewind past a pruned node's horizon resets the chain to the genesis block, dropping the fork with it, so there
    // is nothing to apply. The main chain has still changed.
    if was_reset {
        warn!(
            target: LOG_TARGET,
            "The rewind to fork block {fork_hash} reset the chain to the genesis block; the fork is dropped and will \
             be synced again."
        );
        return Ok(SwapAttempt::Reset {
            removed: removed_blocks,
        });
    }
    match reorganize_chain(db, block_validator, &reorg_chain, validated) {
        Ok(()) => {
            let added_blocks = Vec::from(reorg_chain);
            log_and_track_reorg(db, config, &tip_header, &added_blocks, &removed_blocks);
            Ok(SwapAttempt::Reorged {
                removed: removed_blocks,
                added: added_blocks,
            })
        },
        Err(ChainStorageError::HeldBlockInvalid {
            hash,
            body_verified,
            source,
            ..
        }) => {
            let failed_index = reorg_chain
                .iter()
                .position(|block| *block.hash() == hash)
                .ok_or_else(|| {
                    ChainStorageError::UnexpectedResult(format!("Failed block {hash} is not in the reorg chain"))
                })?;
            let failed_height = reorg_chain
                .get(failed_index)
                .map(|block| block.height())
                .unwrap_or_default();
            let applied = reorg_chain.iter().take(failed_index).cloned().collect::<Vec<_>>();

            // The blocks before the failed one are valid. If they alone are a stronger chain than the one they
            // replaced, they are the strongest valid chain we know of so far, so they stay; nothing is validated
            // twice. Otherwise the previous chain goes back, and rewinding the valid blocks puts them back in the
            // orphan pool with their tip, where they can still win once something is built on them.
            let keep_applied = applied.last().is_some_and(|last| {
                chain_strength_comparer.compare(&last.to_chain_header(), &tip_header) == Ordering::Greater
            });
            let (removed, added) = if keep_applied {
                info!(
                    target: LOG_TARGET,
                    "Keeping {} validated block(s) of a failed reorg, they are stronger than the previous chain.",
                    applied.len()
                );
                log_and_track_reorg(db, config, &tip_header, &applied, &removed_blocks);
                (removed_blocks, applied)
            } else {
                info!(target: LOG_TARGET, "Restoring previous chain after failed reorg.");
                restore_reorged_chain(db, fork_hash, removed_blocks)?;
                (vec![], vec![])
            };

            // Drop the failed block and every orphan built on it, not just the rest of the linking chain: a sibling
            // branch left behind would point at a parent that is gone, and the next swap that picked it would fail
            // `get_orphan_link_main_chain` (see `refuse_reorg_below_ghsa_activation`). Children go before their
            // parents, so no deleted block is promoted to a tip; deleting the failed block itself promotes its parent
            // if that is an orphan, which is the tip of the valid blocks put back above.
            //
            // If the valid blocks were kept the main chain has already changed, and a storage error from here on must
            // not hide that change behind an error, so it is logged instead. At worst the failed block's descendants
            // are left behind, as they were before.
            let subtree = match orphan_subtree_hashes(db, hash) {
                Ok(subtree) => subtree,
                Err(e) if keep_applied => {
                    error!(target: LOG_TARGET, "Failed to find the orphans built on failed block {hash}: {e}");
                    vec![hash]
                },
                Err(e) => return Err(e),
            };
            // The block that failed, or a block built on it, is the block being added. Its sender is to blame if the
            // body that failed is the one it sent us, or if that body is the one the block was mined with (then the
            // block is invalid as mined, and an honest peer never relays it or builds on it). Either way only for a
            // verdict that is the block's fault: one that is ours (a storage error, say) proves nothing about it.
            let blame_sender = is_block_fault(&source) &&
                candidate.is_some_and(|candidate| {
                    (candidate.hash == hash && candidate.body_received) ||
                        (body_verified && subtree.contains(&candidate.hash))
                });
            let mut txn = DbTransaction::new();
            for orphan_hash in subtree.iter().rev() {
                txn.delete_orphan(*orphan_hash);
            }
            match db.write(txn) {
                Ok(()) => {},
                Err(e) if keep_applied => {
                    error!(target: LOG_TARGET, "Failed to drop failed block {hash} and the orphans built on it: {e}");
                },
                Err(e) => return Err(e),
            }
            warn!(
                target: LOG_TARGET,
                "Block #{failed_height} ({hash}) failed validation during a reorg and was dropped with {} orphan(s) \
                 built on it (body verified: {body_verified}, sender of the block being added to blame: \
                 {blame_sender}): {source}",
                subtree.len().saturating_sub(1),
            );

            Ok(SwapAttempt::Failed {
                removed,
                added,
                rejected: RejectedBlock {
                    hash,
                    height: failed_height,
                    error: source,
                    blame_sender,
                    body_verified,
                    dropped_candidate: candidate.is_some_and(|candidate| subtree.contains(&candidate.hash)),
                    sent_body_failed: candidate
                        .is_some_and(|candidate| candidate.hash == hash && candidate.body_received),
                },
            })
        },
        Err(e) => {
            warn!(
                target: LOG_TARGET,
                "Failed to commit reorg chain: {e:?}. Restoring last chain."
            );
            restore_reorged_chain(db, fork_hash, removed_blocks)?;
            Err(e)
        },
    }
}

/// Whether a body validation verdict is the block's fault, rather than ours (a storage error, say, or a malformed
/// query). The same split as `get_ban_reason`: a verdict that is not the block's fault is not a ban.
///
/// `verdict_can_change` also treats two ban-carrying header errors as changeable. One of them, `OldSeedHash`, does come
/// out of body validation (`BlockBodyFullValidator::check_monero_seed_height`), and here it is the block's fault: the
/// seed height index is rewound with the chain, so when the block is validated on top of its own parent the verdict
/// is a fact about the block's own chain, and it cannot change. (`verdict_can_change` is for header verdicts reached
/// against some other chain's view.) The others, `InvalidTimestampFutureTimeLimit` and
/// `InvalidTimestampFarBeyondFutureTimeLimit`, are header checks only. The second carries a ban and so would count as
/// the block's fault here, but it never comes out of body validation.
fn is_block_fault(err: &ValidationError) -> bool {
    err.get_ban_reason().is_some()
}

/// Log a reorg, and record it if `config.track_reorgs` is set
fn log_and_track_reorg<T: BlockchainBackend>(
    db: &mut T,
    config: &BlockchainDatabaseConfig,
    previous_tip: &ChainHeader,
    added: &[Arc<ChainBlock>],
    removed: &[Arc<ChainBlock>],
) {
    let num_added_blocks = added.len();
    let num_removed_blocks = removed.len();
    // reorg is required when any blocks are removed or more than one are added
    // see https://github.com/tari-project/tari/issues/2101
    if num_removed_blocks == 0 && num_added_blocks <= 1 {
        trace!(
            target: LOG_TARGET,
            "No reorg required. Number of blocks to remove: {num_removed_blocks}, to add: {num_added_blocks}."
        );
        return;
    }
    if config.track_reorgs {
        let mut txn = DbTransaction::new();
        txn.insert_reorg(Reorg::from_reorged_blocks(&added.iter().cloned().collect(), removed));
        if let Err(e) = db.write(txn) {
            error!(target: LOG_TARGET, "Failed to track reorg: {e}");
        }
    }

    let new_tip = added.last();
    log!(
        target: LOG_TARGET,
        if num_removed_blocks > 1 {
            Level::Warn
        } else {
            Level::Info
        }, // We want a warning if the number of removed blocks is at least 2.
        "Chain reorg required from {} to {} (accum_diff:{}, hash:{}) to (accum_diff:{}, hash:{}). Number of \
         blocks to remove: {}, to add: {}.",
        previous_tip.header().height,
        new_tip.map(|b| b.height()).unwrap_or_default(),
        previous_tip.accumulated_data().total_accumulated_difficulty,
        previous_tip.accumulated_data().hash,
        new_tip
            .map(|b| b.accumulated_data().total_accumulated_difficulty)
            .unwrap_or_default(),
        new_tip.map(|b| b.accumulated_data().hash).unwrap_or_default(),
        num_removed_blocks,
        num_added_blocks,
    );
}

// Trim non-canonical headers above best-block height, but keep aligned banked headers.
// Safety:
// - Deletes only headers above best-block height that do not have a canonical predecessor.
// - Never deletes blocks.
fn remove_non_canonical_headers<T: BlockchainBackend>(db: &mut T) -> Result<usize, ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    let best_block_height = metadata.best_block_height();
    let mut expected_prev_hash = *metadata.best_block_hash();

    // Find the first mismatch above best-block height
    let mut height = best_block_height.saturating_add(1);
    loop {
        let next_chain_header = match db.fetch_chain_header_by_height(height) {
            Ok(hdr) => hdr,
            Err(ChainStorageError::ValueNotFound { .. }) => break, // no more headers stored
            Err(e) => return Err(e),
        };

        if next_chain_header.header().prev_hash != expected_prev_hash {
            let last_chain_header_height = db.fetch_last_chain_header()?.height();
            // let's clear out all remaining headers that don't have a canonical predecessor
            // rewind to height will first delete the headers, then try to delete blocks, but if we call this to a
            // height above the current best block height, it will only trim the extra headers with no blocks
            rewind_to_height(db, max(height.saturating_sub(1), best_block_height))?;
            let removed =
                usize::try_from(last_chain_header_height.saturating_sub(height).saturating_add(1)).unwrap_or(0);
            debug!(target: LOG_TARGET, "Trimmed {removed} non-canonical header(s) starting at height {height}");
            return Ok(removed);
        }

        expected_prev_hash = *next_chain_header.hash();
        height = height.saturating_add(1);
    }

    // All banked headers align with the current best chain; nothing to do
    Ok(0)
}

/// Rewind the blocks a failed reorg added and put `previous_chain` back on top of `to_hash`.
///
/// The blocks the reorg added had all passed validation (the one that failed was never added), and the rewind puts
/// them back in the orphan pool, with the highest as a tip, so they can still become the main chain later.
fn restore_reorged_chain<T: BlockchainBackend>(
    db: &mut T,
    to_hash: HashOutput,
    previous_chain: Vec<Arc<ChainBlock>>,
) -> Result<(), ChainStorageError> {
    let reorged_chain = rewind_to_hash(db, to_hash)?;
    debug!(
        target: LOG_TARGET,
        "Removed {} blocks during chain restore: {:?}.",
        reorged_chain.len(),
        reorged_chain
            .iter()
            .map(|block| block.accumulated_data().hash)
            .collect::<Vec<_>>(),
    );
    let mut txn = DbTransaction::new();

    for block in previous_chain.into_iter().rev() {
        txn.delete_orphan(block.accumulated_data().hash);
        insert_best_block(&mut txn, block)?;
    }
    db.write(txn)?;
    Ok(())
}

// this is tricky as we need to find the vm_key hash for the candidate block, but it might not be in the current chain
// so we need to search for it.
fn get_vm_key_for_candidate_block<T: BlockchainBackend>(
    db: &mut T,
    candidate_block: Arc<Block>,
) -> Result<(FixedHash, u64), ChainStorageError> {
    get_vm_key_for_candidate_header(db, candidate_block.header.clone())
}

/// Returns the Tari RandomX VM key hash for a candidate header, and the highest height at which the candidate's
/// chain and the chain in the database are known to be the same chain.
///
/// The candidate may be an orphan that forks below the current tip, so both answers have to be found by walking the
/// candidate's own ancestry back until it meets the main chain. That meeting height is what any chain dependent
/// index in the database may be trusted up to (see [`HeaderChainContext::candidate_chain`]). The walk is bounded by
/// the orphan pool, and fails with `ValueNotFound` if an ancestor is not held.
fn get_vm_key_for_candidate_header<T: BlockchainBackend>(
    db: &T,
    header: BlockHeader,
) -> Result<(FixedHash, u64), ChainStorageError> {
    let parent = db.fetch_chain_header_in_all_chains(&header.prev_hash)?;
    get_vm_key_above_parent(db, header.height, parent)
}

/// The header with `hash`, on the main chain or in the orphan pool, or `None` if we do not hold it
fn fetch_header_if_held<T: BlockchainBackend>(
    db: &T,
    hash: &HashOutput,
) -> Result<Option<ChainHeader>, ChainStorageError> {
    match db.fetch_chain_header_in_all_chains(hash) {
        Ok(header) => Ok(Some(header)),
        Err(ChainStorageError::ValueNotFound { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// As [`get_vm_key_for_candidate_header`], for a candidate at `height` whose parent has been fetched already
fn get_vm_key_above_parent<T: BlockchainBackend>(
    db: &T,
    height: u64,
    parent: ChainHeader,
) -> Result<(FixedHash, u64), ChainStorageError> {
    let vm_height = tari_rx_vm_key_height(height);
    let mut vm_key = None;
    let mut h = parent;
    loop {
        let chain_header = db.fetch_chain_header_by_height(h.height()).optional()?;
        if chain_header.is_some_and(|c| *h.header() == *c.header()) {
            // The candidate's chain links back to the main chain here
            let vm_key = match vm_key {
                Some(vm_key) => vm_key,
                None => *db.fetch_chain_header_by_height(vm_height)?.hash(),
            };
            return Ok((vm_key, h.height()));
        }
        // The key block is below the candidate but above the fork, so it is the candidate's own chain's block
        if h.height() == vm_height {
            vm_key = Some(*h.hash());
        }
        h = db.fetch_chain_header_in_all_chains(&h.header().prev_hash)?;
    }
}

/// What a header validation failure on the orphan path means for the header and what is built on it
#[derive(Debug, PartialEq)]
enum HeaderFailure {
    /// Ours, not the header's: nothing is deleted, and the error is returned
    LocalFault,
    /// The verdict can change later or is not the header's own fault: the header is dropped, nothing built on it is
    /// and it is not marked bad
    NotAttributable,
    /// The header is invalid: it is dropped with everything built on it
    Invalid,
}

fn classify_header_failure(err: &ValidationError) -> HeaderFailure {
    match err {
        ValidationError::FatalStorageError(_) | ValidationError::StoredDataError(_) => HeaderFailure::LocalFault,
        // The future time limit can pass, and the seed age rule is measured against the chain the header is on, so
        // neither verdict belongs to the header alone. The others are local failures that say nothing about it.
        ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidTimestampFutureTimeLimit) |
        ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidTimestampFarBeyondFutureTimeLimit) |
        ValidationError::BlockHeaderError(BlockHeaderValidationError::OldSeedHash) |
        ValidationError::IncorrectNumberOfTimestampsProvided { .. } |
        ValidationError::MergeMineError(MergeMineError::RandomXVMFactoryError(_)) => HeaderFailure::NotAttributable,
        _ => HeaderFailure::Invalid,
    }
}

/// Insert the provided block into the orphan pool and record any new tips that were created.
///
/// Returns whether the block's body was stored by this call. It is not if the block was already held: the hash only
/// covers the header, so the body held for it may be one someone else sent, and it is that body a reorg validates.
#[allow(clippy::too_many_lines)]
fn insert_orphan_and_find_new_tips<T: BlockchainBackend>(
    db: &mut T,
    candidate_block: Arc<Block>,
    validator: &dyn HeaderChainLinkedValidator<T>,
    rules: &BaseNodeConsensusManager,
) -> Result<bool, ChainStorageError> {
    let hash = candidate_block.hash();

    // There cannot be any _new_ tips if we've seen this orphan block before
    if db.contains(&DbKey::OrphanBlock(hash))? {
        return Ok(false);
    }

    let (parent, parent_is_tip) = match db.fetch_orphan_chain_tip_by_hash(&candidate_block.header.prev_hash)? {
        Some(curr_parent) => {
            info!(
                target: LOG_TARGET,
                "New orphan ({hash}) extends a chain in the current candidate tip set"
            );
            (curr_parent, true)
        },
        None => match db
            .fetch_chain_header_in_all_chains(&candidate_block.header.prev_hash)
            .optional()?
        {
            // The main chain cannot be reached through a header above the best block unless it is a linked orphan,
            // so hold the block unlinked until the missing bodies arrive and the descendant walk links it.
            Some(curr_parent)
                if curr_parent.height() > db.fetch_chain_metadata()?.best_block_height() &&
                    db.fetch_orphan_chain_block(candidate_block.header.prev_hash)?.is_none() =>
            {
                info!(
                    target: LOG_TARGET,
                    "Orphan #{} ({}) has a parent header #{} above the best block with no linked body yet. Inserting \
                     as true orphan",
                    candidate_block.header.height,
                    hash,
                    curr_parent.height(),
                );
                let mut txn = DbTransaction::new();
                txn.insert_orphan(candidate_block);
                db.write(txn)?;
                return Ok(true);
            },
            Some(curr_parent) => {
                debug!(
                    target: LOG_TARGET,
                    "New orphan #{} ({}) does not have a parent in the current tip set. Parent is {}",
                    candidate_block.header.height,
                    hash,
                    curr_parent.hash(),
                );
                (curr_parent, false)
            },
            None => {
                if db.contains(&DbKey::OrphanBlock(hash))? {
                    info!(
                        target: LOG_TARGET,
                        "Orphan #{} ({}) already found in orphan database", candidate_block.header.height, hash
                    );
                } else {
                    info!(
                        target: LOG_TARGET,
                        "Orphan #{} ({}) was not connected to any previous headers. Inserting as true orphan",
                        candidate_block.header.height,
                        hash
                    );
                    let mut txn = DbTransaction::new();
                    txn.insert_orphan(candidate_block);
                    db.write(txn)?;
                }
                return Ok(true);
            },
        },
    };

    let expected_height = parent.height().saturating_add(1);
    // A header that is definitely invalid is marked bad, unless it already is, and the orphans held on it are
    // deleted, as the descendant walk does. Nothing else is written, so the parent stays a tip.
    let reject = |db: &mut T, e: ValidationError| -> Result<bool, ChainStorageError> {
        if classify_header_failure(&e) == HeaderFailure::Invalid && !matches!(e, ValidationError::BadBlockFound { .. })
        {
            let mut txn = DbTransaction::new();
            // The claimed height is untrusted and bad blocks are cleaned up by height, so the entry is recorded at
            // the height the candidate must have: either it has it, or it is being rejected for not having it
            txn.insert_bad_block(hash, expected_height, e.to_string());
            // The candidate itself is not held; `delete_orphan` ignores it
            for orphan_hash in orphan_subtree_hashes(db, hash)?.iter().rev() {
                txn.delete_orphan(*orphan_hash);
            }
            db.write(txn)?;
        }
        Err(e.into())
    };

    // The VM key lookup below cannot resolve a key height above the stored tip, so the height is checked first
    if candidate_block.header.height != expected_height {
        return reject(
            db,
            ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidHeight {
                expected: expected_height,
                actual: candidate_block.header.height,
            }),
        );
    }

    // validate the block header
    let mut prev_timestamps = get_previous_timestamps(db, &candidate_block.header, rules)?;
    let (vm_key, fork_height) = get_vm_key_for_candidate_block(db, candidate_block.clone())?;
    // The candidate is an orphan: the database holds the main chain, which is only the candidate's chain up to the
    // fork point. Anything recorded above it belongs to a chain this candidate is not on.
    //
    // No pending seeds are tracked for the orphan chain itself, so the seed age rule is deliberately best effort
    // here: it catches re-use of a seed from the shared history and misses re-use within the orphan chain. That
    // fails open, and block body validation applies the same rule with an exact view once the chain is committed.
    let chain_context = HeaderChainContext::candidate_chain(vm_key, fork_height, None);
    let result = validator.validate(
        db,
        &candidate_block.header,
        parent.header(),
        &prev_timestamps,
        None,
        chain_context,
    );
    let achieved_target_diff = match result {
        Ok(validated) => validated.achieved_target,
        Err(e) => return reject(db, e),
    };

    // Include the current block timestamp in the median window
    prev_timestamps.push(candidate_block.header.timestamp);

    let accumulated_data = BlockHeaderAccumulatedDataBuilder::from_previous(parent.accumulated_data())
        .with_hash(hash)
        .with_achieved_target_difficulty(achieved_target_diff)
        .with_total_kernel_offset(candidate_block.header.total_kernel_offset.clone())
        .build(rules.consensus_constants(candidate_block.header.height))?;

    let chain_block = ChainBlock::try_construct(candidate_block, accumulated_data).ok_or(
        ChainStorageError::UnexpectedResult("Somehow hash is missing from Chain block".to_string()),
    )?;
    let chain_header = chain_block.to_chain_header();

    // The candidate extends its parent's chain, and is its tip until the walk below finds its descendants, so a walk
    // that fails leaves a consistent tip set behind.
    let mut txn = DbTransaction::new();
    if parent_is_tip {
        txn.remove_orphan_chain_tip(chain_block.header().prev_hash);
    }
    txn.insert_orphan(chain_block.to_arc_block());
    txn.set_accumulated_data_for_orphan(chain_block.header().version, chain_block.accumulated_data().clone());
    // The candidate was not held, so a tip entry for it can only be a stale one
    txn.remove_orphan_chain_tip_if_exists(hash);
    txn.insert_orphan_chain_tip(hash, chain_block.accumulated_data().total_accumulated_difficulty);
    db.write(txn)?;
    let vm_key_height = tari_rx_vm_key_height(chain_header.height());
    find_orphan_descendant_tips_of(
        db,
        chain_header,
        prev_timestamps,
        validator,
        rules,
        (vm_key_height, vm_key),
        fork_height,
        false,
    )?;
    Ok(true)
}

/// Links the orphans held on main chain blocks with a body at or above the pruned height, and makes their descendants
/// orphan chain tips, as `insert_orphan_and_find_new_tips` does for a new orphan. Blocks committed by block sync never
/// walk their children.
fn link_held_orphans<T: BlockchainBackend>(
    db: &mut T,
    validator: &dyn HeaderChainLinkedValidator<T>,
    rules: &BaseNodeConsensusManager,
) -> Result<(), ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    let mut anchor_heights = Vec::new();
    for parent in db.fetch_parents_of_unlinked_orphans()? {
        // A reorg that forks below the pruned height cannot be applied, and orphans and headers above the best block
        // have no body on the main chain
        if let Some(header) = fetch_header_by_block_hash(db, parent)? &&
            header.height >= metadata.pruned_height() &&
            header.height <= metadata.best_block_height()
        {
            anchor_heights.push(header.height);
        }
    }
    anchor_heights.sort_unstable();
    for height in anchor_heights {
        let anchor = db.fetch_chain_header_by_height(height)?;
        let hash = *anchor.hash();
        if let Err(e) = link_held_orphans_on(db, anchor, validator, rules) {
            warn!(target: LOG_TARGET, "Failed to link the orphans held on #{height} ({hash}): {e}");
        }
    }
    Ok(())
}

fn link_held_orphans_on<T: BlockchainBackend>(
    db: &mut T,
    anchor: ChainHeader,
    validator: &dyn HeaderChainLinkedValidator<T>,
    rules: &BaseNodeConsensusManager,
) -> Result<(), ChainStorageError> {
    let mut prev_timestamps = get_previous_timestamps(db, anchor.header(), rules)?;
    prev_timestamps.push(anchor.header().timestamp);
    let vm_key_height = tari_rx_vm_key_height(anchor.height());
    let vm_key = *db.fetch_chain_header_by_height(vm_key_height)?.hash();
    let anchor_height = anchor.height();
    find_orphan_descendant_tips_of(
        db,
        anchor,
        prev_timestamps,
        validator,
        rules,
        (vm_key_height, vm_key),
        anchor_height,
        true,
    )
}

// Link the orphans that have `prev_chain_header` as an ancestor. Each child that links becomes an orphan chain tip in
// place of its parent as it is linked, so a walk that stops early leaves a consistent tip set behind.
#[allow(clippy::too_many_lines)]
fn find_orphan_descendant_tips_of<T: BlockchainBackend>(
    db: &mut T,
    prev_chain_header: ChainHeader,
    prev_timestamps: RollingVec<EpochTime>,
    validator: &dyn HeaderChainLinkedValidator<T>,
    rules: &BaseNodeConsensusManager,
    // The Tari RandomX VM key of this orphan chain, with the height of the block it is the hash of
    (vm_key_height, vm_key): (u64, FixedHash),
    // The highest height at which this orphan chain and the chain in the database are the same chain. Every
    // descendant found here is on the same orphan chain, so they all share it.
    fork_height: u64,
    // Linking a linked child fails, and only a main chain block can have one: an orphan's children link together
    skip_linked_children: bool,
) -> Result<(), ChainStorageError> {
    let mut to_visit = VecDeque::new();
    to_visit.push_back((
        prev_chain_header,
        prev_timestamps,
        (vm_key_height, vm_key),
        skip_linked_children,
    ));

    while let Some((parent_chain_header, parent_timestamps, (parent_vm_key_height, parent_vm_key), skip_linked)) =
        to_visit.pop_front()
    {
        let children = db.fetch_orphan_children_of(*parent_chain_header.hash())?;
        debug!(
            target: LOG_TARGET,
            "Found {} children of orphan {} ({})",
            children.len(),
            parent_chain_header.height(),
            parent_chain_header.hash()
        );

        for child in children {
            // A child whose accumulated data cannot be read, such as one with an unknown version, is treated as
            // unlinked so that header validation rejects it rather than every walk failing on it
            if skip_linked && matches!(db.fetch_orphan_chain_block(child.hash()), Ok(Some(_))) {
                continue;
            }
            debug!(
                target: LOG_TARGET,
                "Validating header #{} ({}), descendant of #{} ({})",
                child.header.height,
                child.hash(),
                parent_chain_header.height(),
                parent_chain_header.hash(),
            );

            // we need to validate the header here because it may never have been validated.
            // The VM key is looked up along this orphan chain when the child starts a new key epoch. A child at the
            // wrong height keeps the key it has, it fails `check_height` anyway.
            let mut child_vm_key = (parent_vm_key_height, parent_vm_key);
            let child_vm_key_height = tari_rx_vm_key_height(child.header.height);
            if child_vm_key_height != parent_vm_key_height &&
                child.header.height == parent_chain_header.height().saturating_add(1)
            {
                let (key, _) = get_vm_key_for_candidate_header(db, child.header.clone())?;
                child_vm_key = (child_vm_key_height, key);
            }
            match validator.validate(
                db,
                &child.header,
                parent_chain_header.header(),
                &parent_timestamps,
                None,
                // As in `insert_orphan_and_find_new_tips`: no pending seeds for the orphan chain, so the seed age rule
                // is deliberately best effort on this path and fails open, with body validation as the backstop.
                HeaderChainContext::candidate_chain(child_vm_key.1, fork_height, None),
            ) {
                Ok(validated) => {
                    let achieved_target = validated.achieved_target;
                    // Append the child timestamp - a RollingVec ensures that the number of timestamps can never be
                    // more than the median timestamp window size.
                    let mut prev_timestamps_for_children = parent_timestamps.clone();
                    prev_timestamps_for_children.push(child.header.timestamp);

                    let child_hash = child.hash();
                    let accum_data =
                        BlockHeaderAccumulatedDataBuilder::from_previous(parent_chain_header.accumulated_data())
                            .with_hash(child_hash)
                            .with_achieved_target_difficulty(achieved_target)
                            .with_total_kernel_offset(child.header.total_kernel_offset.clone())
                            .build(rules.consensus_constants(child.header.height))?;

                    let chain_header = ChainHeader::try_construct(child.header, accum_data).ok_or_else(|| {
                        ChainStorageError::InvalidOperation(format!(
                            "Attempt to create mismatched ChainHeader with hash {child_hash}"
                        ))
                    })?;

                    // Set/overwrite accumulated data for this orphan block
                    let mut txn = DbTransaction::new();
                    txn.set_accumulated_data_for_orphan(
                        chain_header.header().version,
                        chain_header.accumulated_data().clone(),
                    )
                    // A main chain parent is not a tip
                    .remove_orphan_chain_tip_if_exists(*parent_chain_header.hash())
                    .insert_orphan_chain_tip(child_hash, chain_header.accumulated_data().total_accumulated_difficulty);
                    db.write(txn)?;
                    to_visit.push_back((chain_header, prev_timestamps_for_children, child_vm_key, false));
                },
                Err(e) => {
                    let failure = classify_header_failure(&e);
                    warn!(
                        target: LOG_TARGET,
                        "Orphan {} has a header that failed validation ({failure:?}): {e:?}",
                        child.hash(),
                    );
                    let mut txn = DbTransaction::new();
                    match failure {
                        HeaderFailure::LocalFault => return Err(e.into()),
                        HeaderFailure::NotAttributable => {
                            txn.delete_orphan(child.hash());
                        },
                        HeaderFailure::Invalid => {
                            for hash in orphan_subtree_hashes(db, child.hash())?.iter().rev() {
                                txn.delete_orphan(*hash);
                            }
                        },
                    }
                    db.write(txn)?;
                },
            };
        }
    }
    Ok(())
}
fn get_previous_timestamps<T: BlockchainBackend>(
    db: &T,
    header: &BlockHeader,
    rules: &BaseNodeConsensusManager,
) -> Result<RollingVec<EpochTime>, ChainStorageError> {
    let median_timestamp_window_size = rules.consensus_constants(header.height).median_timestamp_count();
    let prev_height = usize::try_from(header.height)
        .map_err(|_| ChainStorageError::ConversionError("Block height overflowed usize".to_string()))?;

    let prev_timestamps_count = cmp::min(median_timestamp_window_size, prev_height);

    let mut newest_first = Vec::with_capacity(prev_timestamps_count);
    let mut curr_header = header.prev_hash;
    for _ in 0..prev_timestamps_count {
        let h = db.fetch_chain_header_in_all_chains(&curr_header)?;
        curr_header = h.header().prev_hash;
        newest_first.push(EpochTime::from(h.timestamp()));
        // A header that claims a greater height than its chain has runs out of ancestors here, and fails validation
        // on its height
        if h.height() == 0 {
            break;
        }
    }
    // Oldest first, so that pushing a newer timestamp evicts the oldest one
    newest_first.reverse();

    let mut timestamps = RollingVec::new(median_timestamp_window_size);
    timestamps.extend(newest_first);
    Ok(timestamps)
}

/// Gets all blocks ordered from the block that connects (via prev_hash) to the main chain, to the orphan tip.
#[allow(clippy::ptr_arg)]
fn get_orphan_link_main_chain<T: BlockchainBackend>(
    db: &T,
    orphan_tip: &HashOutput,
) -> Result<VecDeque<Arc<ChainBlock>>, ChainStorageError> {
    let mut chain: VecDeque<Arc<ChainBlock>> = VecDeque::new();
    let mut curr_hash = *orphan_tip;
    loop {
        let curr_block = db.fetch_orphan_chain_block(curr_hash)?.ok_or_else(|| {
            ChainStorageError::InvalidOperation(format!(
                "get_orphan_link_main_chain: Failed to fetch orphan chain block by hash {curr_hash}"
            ))
        })?;
        curr_hash = curr_block.header().prev_hash;
        chain.push_front(Arc::new(curr_block));

        // If this hash is part of the main chain, we're done - since curr_hash has already been set to the previous
        // hash, the chain Vec does not include the fork block in common with both chains
        if db.contains(&DbKey::HeaderHash(curr_hash))? {
            break;
        }
    }
    Ok(chain)
}

/// Find and return the orphan chain tip with the highest accumulated difficulty.
fn find_strongest_orphan_tip(
    orphan_chain_tips: Vec<ChainHeader>,
    chain_strength_comparer: &dyn ChainStrengthComparer,
) -> Option<ChainHeader> {
    let mut best_block_header: Option<ChainHeader> = None;
    for tip in orphan_chain_tips {
        best_block_header = match best_block_header {
            Some(current_best) => match chain_strength_comparer.compare(&current_best, &tip) {
                Ordering::Less => Some(tip),
                Ordering::Greater | Ordering::Equal => Some(current_best),
            },
            None => Some(tip),
        };
    }

    best_block_header
}

// Trim the orphan pool to `orphan_storage_capacity`, purging orphans at or below the pruning horizon first, then
// evicting unlinked orphans outside the tip window, stale linked orphans below the tip window, near-tip unlinked
// orphans (farthest from `best_block_height + 1` / `header_tip_height` first), and finally near-tip linked orphans
// (oldest first). Evicting any orphan cascades to its entire descendant subtree, so evicting a stale linked root
// also removes any near-tip linked descendants built on that deep fork.
fn cleanup_orphans<T: BlockchainBackend>(db: &mut T, orphan_storage_capacity: usize) -> Result<(), ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    let horizon_height = metadata.pruned_height_at_given_chain_tip(metadata.best_block_height());

    db.delete_oldest_orphans(horizon_height, orphan_storage_capacity)
}

fn prune_database_if_needed<T: BlockchainBackend>(
    db: &mut T,
    pruning_horizon: u64,
    pruning_interval: u64,
) -> Result<(), ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    if !metadata.is_pruned_node() {
        return Ok(());
    }

    let prune_to_height_target = metadata.best_block_height().saturating_sub(pruning_horizon);
    debug!(
        target: LOG_TARGET,
        "Blockchain height: {}, pruning horizon: {}, pruned height: {}, prune to height target: {}, pruning interval: {}",
        metadata.best_block_height(),
        metadata.pruning_horizon(),
        metadata.pruned_height(),
        prune_to_height_target,
        pruning_interval,
    );
    if metadata.pruned_height() < prune_to_height_target.saturating_sub(pruning_interval) {
        prune_to_height(db, prune_to_height_target)?;
    }

    Ok(())
}

fn prune_to_height<T: BlockchainBackend>(db: &mut T, target_horizon_height: u64) -> Result<(), ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    let last_pruned = metadata.pruned_height();
    if target_horizon_height < last_pruned {
        return Err(ChainStorageError::InvalidArguments {
            func: "prune_to_height",
            arg: "target_horizon_height",
            message: format!(
                "Target pruning horizon {target_horizon_height} is less than current pruning horizon {last_pruned}"
            ),
        });
    }

    if target_horizon_height == last_pruned {
        info!(
            target: LOG_TARGET,
            "Blockchain already pruned to height {target_horizon_height}"
        );
        return Ok(());
    }

    if target_horizon_height > metadata.best_block_height() {
        return Err(ChainStorageError::InvalidArguments {
            func: "prune_to_height",
            arg: "target_horizon_height",
            message: format!(
                "Target pruning horizon {} is greater than current block height {}",
                target_horizon_height,
                metadata.best_block_height()
            ),
        });
    }

    info!(
        target: LOG_TARGET,
        "Pruning blockchain database at height {target_horizon_height} (was={last_pruned})"
    );

    let mut txn = DbTransaction::new();
    for block_to_prune in last_pruned.saturating_add(1)..=target_horizon_height {
        let header = db.fetch_chain_header_by_height(block_to_prune)?;
        // Note, this could actually be done in one step instead of each block, since deleted is
        // accumulated

        txn.prune_outputs_spent_at_hash(*header.hash());
        txn.delete_all_inputs_in_block(*header.hash());
        // Write the transaction periodically so it wont run into the transaction size limit. 100 was a safe limit.
        if txn.operations().len() >= 100 {
            txn.set_pruned_height(block_to_prune);
            db.write(mem::take(&mut txn))?;
        }
    }

    txn.set_pruned_height(target_horizon_height);

    db.write(txn)?;
    Ok(())
}

fn log_error<T>(req: DbKey, err: ChainStorageError) -> Result<T, ChainStorageError> {
    error!(
        target: LOG_TARGET,
        "Database access error on request: {req}: {err}"
    );
    Err(err)
}

impl<T> Clone for BlockchainDatabase<T> {
    fn clone(&self) -> Self {
        BlockchainDatabase {
            db: self.db.clone(),
            validators: self.validators.clone(),
            config: self.config,
            consensus_manager: self.consensus_manager.clone(),
            difficulty_calculator: self.difficulty_calculator.clone(),
            disable_add_block_flag: self.disable_add_block_flag.clone(),
            is_background_pruning: self.is_background_pruning.clone(),
        }
    }
}

fn convert_to_option_bounds<T: RangeBounds<u64>>(bounds: T) -> (Option<u64>, Option<u64>) {
    let start = bounds.start_bound();
    let end = bounds.end_bound();
    use Bound::{Excluded, Included, Unbounded};
    let start = match start {
        Included(n) => Some(*n),
        Excluded(n) => Some(n.saturating_add(1)),
        Unbounded => None,
    };
    let end = match end {
        Included(n) => Some(*n),
        Excluded(n) => Some(n.saturating_sub(1)),
        // `(n..)` means fetch from the last block until `n`
        Unbounded => None,
    };

    (start, end)
}

// Process a batch of outputs in one block for PayRef migration
fn process_payref_for_height<B: BlockchainBackend>(
    db: Arc<RwLock<B>>,
    height: u64,
    metadata_at_start: ChainMetadata,
    initialize_stats: Option<u64>,
    finalize: bool,
) -> Result<PayrefRebuildStatus, ChainStorageError> {
    debug!(target: LOG_TARGET, "[PayRef] Processing index rebuilding for height {height}");

    let write_lock = db
        .write()
        .map_err(|_e| ChainStorageError::AccessError("Write lock on blockchain backend failed".into()))?;

    let status =
        write_lock.build_payref_indexes_for_height(height, metadata_at_start.clone(), initialize_stats, finalize)?;

    if finalize || status.is_rebuilt {
        debug!(
            target: LOG_TARGET,
            "[PayRef] Finalized index rebuilding for heights {} to {}",
            metadata_at_start.best_block_height(), height
        );
    }

    Ok(status)
}

// Process the burn commitment index rebuild for a single block height.
fn process_burn_commitment_index_for_height<B: BlockchainBackend>(
    db: Arc<RwLock<B>>,
    height: u64,
    finalize: bool,
) -> Result<BurnCommitmentRebuildStatus, ChainStorageError> {
    debug!(target: LOG_TARGET, "[BurnIndex] Processing burn commitment index rebuild for height {height}");

    let write_lock = db
        .write()
        .map_err(|_e| ChainStorageError::AccessError("Write lock on blockchain backend failed".into()))?;

    let status = write_lock.build_burn_commitment_index_for_height(height, finalize)?;

    if finalize || status.is_rebuilt {
        debug!(
            target: LOG_TARGET,
            "[BurnIndex] Finalized burn commitment index rebuild at height {height}"
        );
    }

    Ok(status)
}

/// Yield for one throttle interval, then process a single height off the blocking pool.
///
/// The throttle lets other tasks run: below the fork it pushes the rebuild out noticeably - 80,000 blocks take at
/// least 8,000 seconds longer, just over two hours - which is the accepted price of not monopolising the write
/// lock. The strict suffix is throttled far more lightly, because it is short in every case that exists today
/// (MainNet's tip is ~50 blocks above the fork), but not to zero: the strict path runs a RandomX-backed header
/// validation and holds the write lock to rewrite the data, so an Esmeralda-sized suffix (§5, if its tip ever
/// passes the activation height) would otherwise sit on the lock back to back for its whole duration.
///
/// `spawn_blocking` with `.await` rather than a plain blocking call, so the spawned task can still shut down when
/// the base node does.
async fn throttle_then_process_one_height<B: BlockchainBackend + 'static>(
    db_rw_lock: &Arc<RwLock<B>>,
    difficulty_calculator: &DifficultyCalculator,
    header_validator: &HeaderFullValidator,
    rules: &BaseNodeConsensusManager,
    height: u64,
    activation: u64,
) -> Result<Result<RebuildStep, ChainStorageError>, tokio::task::JoinError> {
    let throttle_ms = if height >= activation {
        STRICT_REBUILD_THROTTLE_MS
    } else {
        REBUILD_THROTTLE_MS
    };
    tokio::time::sleep(Duration::from_millis(throttle_ms)).await;

    let db = db_rw_lock.clone();
    let difficulty_calculator = difficulty_calculator.clone();
    let header_validator = header_validator.clone();
    let consensus_constants = rules.consensus_constants(height).clone();
    let rules = rules.clone();
    tokio::task::spawn_blocking(move || {
        process_accumulated_data_for_height(
            db,
            difficulty_calculator,
            &header_validator,
            &rules,
            height,
            &consensus_constants,
            activation,
        )
    })
    .await
}

/// The accumulated data rebuild walk itself, split out of `rebuild_accumulated_data_background_task` so that the
/// decision to spawn it and the walk it spawns can be read separately.
///
/// Climbs from the persisted watermark, one height per iteration, until a height reports itself as the last one.
/// The interesting part is what a single height can report - `RebuildStep::Processed`, `Retry`, `Resume`, or an
/// error - and the two bounds, `MAX_CONSECUTIVE_RETRIES` and `MAX_RESUMES`, on the two of those that can repeat.
/// Every way out other than `Processed` with `is_rebuilt: true` leaves `is_rebuilt: false`, so the next startup
/// resumes from the persisted watermark.
async fn run_accumulated_data_rebuild<B: BlockchainBackend + 'static>(
    db_rw_lock: Arc<RwLock<B>>,
    rules: BaseNodeConsensusManager,
    initial_status: AccumulatedDataRebuildStatus,
    strict_from_height: u64,
) {
    let difficulty_calculator = DifficultyCalculator::new(rules.clone(), RandomXFactory::new(1));
    let header_validator = HeaderFullValidator::new(rules.clone(), difficulty_calculator.clone());
    // The genesis block will not be at fault - start at height 1 if no data exists.
    let start_height = initial_status.last_rebuild_height.unwrap_or(1);
    let mut last_status = initial_status.clone();
    debug!(
        target: LOG_TARGET,
        "[AccData] Start rebuilding accumulated data from height {start_height} \
        (strict from height {strict_from_height})"
    );

    // The walk deliberately does not gate the add-block path while it runs, in either mode.
    // `disable_add_block_flag` would be the wrong instrument: the state machine sets it and clears it
    // around the whole header-sync to block-sync span, so two owners would silently overwrite each other -
    // this task's release would drop the state machine's gate mid-sync. And it is read in exactly one
    // place, the inbound propagated-block path; block sync and header sync never consult it.
    //
    // The write lock only makes a single operation atomic, so the strict path instead detects that the
    // chain moved under it and re-decides rather than proceeding - see
    // `process_accumulated_data_for_height_strict`, which compares both tips before it rewinds and comes
    // back as `RebuildStep::Retry` (a tip moved) or `RebuildStep::Resume` (this height's header moved) instead of
    // acting on a verdict it reached against a chain that is no longer there.
    let mut height = start_height;
    // A chain that is moving under the walk is normal (block sync appends, a reorg lands); a chain that
    // never settles long enough for one height to be validated against a stable state is not, and the
    // walk must not spin on it forever. After this many consecutive retries at the same height it stops,
    // leaving `is_rebuilt: false` so the next startup resumes from the persisted watermark.
    const MAX_CONSECUTIVE_RETRIES: u32 = 20;
    // A reorg that replaces a height the walk has already passed sends it back to the activation height,
    // because the walk is monotonic and cannot otherwise know that what it climbed is still there. A chain
    // reorganising that often is not one this walk can finish against, so the number of restarts is
    // bounded too; exceeding it stops with `is_rebuilt: false` and the next startup tries again.
    const MAX_RESUMES: u32 = 20;
    let mut retries: u32 = 0;
    let mut resumes: u32 = 0;
    loop {
        // Strict mode is decided per height, not per task, from `height >= strict_from_height`. That is what
        // keeps the pre-fork path intact: a node walking 150,000 blocks from an earlier migration keeps its
        // full throttle until it actually reaches the fork.
        let res = throttle_then_process_one_height(
            &db_rw_lock,
            &difficulty_calculator,
            &header_validator,
            &rules,
            height,
            strict_from_height,
        )
        .await;
        match res {
            Ok(Ok(RebuildStep::Processed(current_status))) => {
                last_status = current_status;
                retries = 0;
            },
            // A tip moved while this height was being validated, but the height itself is untouched. The
            // height is deliberately *not* skipped - the verdict was simply reached against a chain that
            // has moved on, so it is reached again.
            Ok(Ok(RebuildStep::Retry)) => {
                retries = retries.saturating_add(1);
                if retries >= MAX_CONSECUTIVE_RETRIES {
                    error!(
                        target: LOG_TARGET,
                        "[AccData] Height {height} changed underneath the rebuild \
                        {MAX_CONSECUTIVE_RETRIES} times in a row; stopping. The next startup will resume \
                        from the persisted watermark. Last updated status: {last_status:?}"
                    );
                    break;
                }
                continue;
            },
            // A reorg replaced the header at this height, so it may have replaced any part of the prefix
            // the walk has already climbed. Climb it again from `from` rather than carrying on, so that
            // `is_rebuilt: true` is only ever written about a chain this walk has actually walked.
            Ok(Ok(RebuildStep::Resume { from })) => {
                resumes = resumes.saturating_add(1);
                if resumes >= MAX_RESUMES {
                    error!(
                        target: LOG_TARGET,
                        "[AccData] The chain reorganised underneath the rebuild {MAX_RESUMES} times; \
                        stopping. The next startup will resume from the persisted watermark. Last updated \
                        status: {last_status:?}"
                    );
                    break;
                }
                debug!(
                    target: LOG_TARGET,
                    "[AccData] Resuming the rebuild from height {from} (was at {height}), restart \
                    {resumes} of {MAX_RESUMES}"
                );
                height = from;
                retries = 0;
                continue;
            },
            // Any failure that is not a permanent-verdict validation failure - lock poisoning, an LMDB
            // error, a `spawn_blocking` join error, a verdict that can legitimately come out differently
            // later - leaves `is_rebuilt: false`, so the next startup resumes from the persisted
            // watermark. Deliberately not a rewind: that would turn a slow clock or a transient read into
            // a multi-hour resync. Until that restart the database holds corrected data below the failure
            // height and stale data above it, which is transient and self-healing.
            Ok(Err(e)) => {
                error!(
                    target: LOG_TARGET,
                    "[AccData] Rebuilding accumulated data failed. Initial status: {initial_status:?}. \
                    Last updated status: {last_status:?} ({e})"
                );
                break;
            },
            Err(e) => {
                error!(
                    target: LOG_TARGET,
                    "[AccData] Rebuilding accumulated data failed. Initial status: {initial_status:?}. \
                    Last updated status: {last_status:?} ({e})",
                );
                break;
            },
        }

        if last_status.is_rebuilt {
            debug!(
                target: LOG_TARGET,
                "[AccData] Rebuilding accumulated data from height {start_height} completed, Final status: {last_status:?}"
            );
            break;
        }
        height = height.saturating_add(1);
    }
}

/// What the rebuild walk should do next after one height.
#[derive(Debug)]
enum RebuildStep {
    /// The height was validated and its accumulated data rewritten. `status` carries the persisted watermark, and
    /// `is_rebuilt` on it tells the walk whether that was the last height.
    Processed(AccumulatedDataRebuildStatus),
    /// A tip moved underneath this height while it was being validated, but the header at this height and its
    /// parent are still the ones that were validated. Nothing was written, the watermark was not advanced, and the
    /// *same* height has to be read and validated again.
    Retry,
    /// The header at this height, or its parent, is not the one that was validated: a reorg replaced it. The walk
    /// goes back to `from` and climbs again from there.
    ///
    /// Deliberately not "skip and carry on", and deliberately not "retry this height in place" either.
    ///
    /// Not a skip, because the replacement header is not re-validated by the path that put it there:
    /// `rewind_to_height` seeds the orphan pool with `insert_chained_orphan`, which stores the pre-fork accumulated
    /// data verbatim, `reorganize_chain` feeds those back through `insert_best_block` which writes
    /// `header.accumulated_data()` as it found it and re-validates only the body, `insert_orphan_and_find_new_tips`
    /// returns early for a hash already in the orphan pool so the header never goes through the validator, and
    /// `restore_reorged_chain` does it with no validation at all. Skipping would therefore leave a stale row in
    /// place, and because the next height chains `from_previous(prev.accumulated_data())` it would carry that stale
    /// value forward over the whole rest of the suffix - and then mark the walk finished.
    ///
    /// Not a retry in place either, because the walk only ever moves up, so "this header changed" is evidence
    /// about the whole prefix and not just about this height. A reorg that splits *below* the walk's current
    /// height replaces every height from the split upwards, and `rewind_to_height` stores the heights it removed
    /// as chained orphans carrying their unrepaired accumulated data. Retrying in place would re-validate this one
    /// height on the new branch, run on to the tip and latch `is_rebuilt: true` over a prefix that was repaired on
    /// a branch that is no longer there - and a later reorg back onto it (`restore_reorged_chain` validates
    /// nothing) would re-insert exactly those stale rows into the main chain with the repair already marked
    /// finished. Going back to `from` and climbing again is what makes the finish line a statement about the chain
    /// the walk actually ended on.
    Resume { from: u64 },
}

/// Process the accumulated data rebuild for the given height.
///
/// `height >= activation` selects between the two behaviours the walk needs, so the choice is per height and not
/// per task:
///
/// * below the fork - recompute the target with `check_achieved_and_target_difficulty` and rewrite the accumulated
///   data. The stored data was computed under the rules in force at that height, so the only thing being repaired is an
///   earlier corruption; a failure here is the caller's to log and stop on.
/// * at or above the fork ("strict") - the stored data may have been computed under rules that no longer apply, so the
///   header is put through the full header validator first. A header that no longer validates *for a reason that is a
///   permanent property of the block* is not a corruption to repair but a block this node should never have accepted,
///   and the chain is rewound below it.
///
/// `activation` is passed rather than an `Option` that is `None` below the fork, because both halves need it: the
/// pre-fork half can be the one that finishes the walk (on a chain that has since been rewound below the fork),
/// and finishing means purging the orphans at or above the activation height. See `finish_rebuild`.
fn process_accumulated_data_for_height<B: BlockchainBackend>(
    db: Arc<RwLock<B>>,
    difficulty_calculator: DifficultyCalculator,
    header_validator: &HeaderFullValidator,
    rules: &BaseNodeConsensusManager,
    height: u64,
    consensus_constants: &ConsensusConstants,
    activation: u64,
) -> Result<RebuildStep, ChainStorageError> {
    let strict = height >= activation;
    debug!(target: LOG_TARGET, "[AccData] Processing accumulated data rebuilding for height {height} (strict: {strict}, activation: {activation})");

    if strict {
        return process_accumulated_data_for_height_strict(
            db,
            header_validator,
            rules,
            height,
            consensus_constants,
            activation,
        );
    }

    let mut write_lock = db
        .write()
        .map_err(|_e| ChainStorageError::AccessError("Write lock on blockchain backend failed".into()))?;
    let last_chain_header = write_lock.fetch_last_chain_header()?;
    // Safety check to ensure we do not rebuild accumulated data for a height that has been reorged out.
    let height = min(height, last_chain_header.height());

    // Rebuild the accumulated data for the given height
    let chain_header = write_lock.fetch_chain_header_by_height(height)?;
    let header = chain_header.header().clone();
    let prev_chain_header = write_lock.fetch_chain_header_by_height(height.saturating_sub(1))?;

    let achieved_difficulty = difficulty_calculator.check_achieved_and_target_difficulty(&*write_lock, &header)?;

    let accumulated_data = BlockHeaderAccumulatedDataBuilder::from_previous(prev_chain_header.accumulated_data())
        .with_hash(header.hash())
        .with_achieved_target_difficulty(achieved_difficulty)
        .with_total_kernel_offset(header.total_kernel_offset.clone())
        .build(consensus_constants)?;

    // Made explicit for the same reason as in the strict half: `is_rebuilt: true` is one-way, so the orphan purge
    // has to be attached to it. The pre-fork half reaches this only on a chain whose *header* tip has fallen
    // below the activation height, which is precisely the case where a rewind has just filled the orphan pool
    // with post-fork blocks carrying unrepaired accumulated data.
    let is_final = height == last_chain_header.height();
    let status = write_lock.update_accumulated_difficulty(height, accumulated_data, last_chain_header, !is_final)?;
    if !is_final {
        return Ok(RebuildStep::Processed(status));
    }
    finish_rebuild(&mut *write_lock, height, activation).map(RebuildStep::Processed)
}

/// The strict half of `process_accumulated_data_for_height`, split out because it is the half that has to be
/// careful with the write lock, with what it is allowed to conclude, and with what it is allowed to leave behind.
///
/// The validation is the expensive part - `strict_validate_header` runs the full header validator, which spins up a
/// RandomX VM - and it is read-only, so it runs under the *read* lock. Holding the write lock across it would freeze
/// every gRPC query, RPC sync server and mempool read for the duration, per height, for the whole suffix.
///
/// Dropping the lock in between means the chain may move underneath us, so the write phase re-reads the state the
/// decision was taken against and compares it before acting. What has to match depends on the decision: rewriting
/// the accumulated data at `height` only needs `height` and its parent to be unchanged, while a *rewind* is a
/// statement about the whole chain above `height` and is only carried out against exactly the tips it was decided
/// against. A tip that moved under an otherwise stable height comes back as `RebuildStep::Retry` and the height is
/// validated again; a header that moved comes back as `RebuildStep::Resume` and the walk climbs the strict suffix
/// again, because the walk is monotonic and a reorg below it invalidates the prefix too.
fn process_accumulated_data_for_height_strict<B: BlockchainBackend>(
    db: Arc<RwLock<B>>,
    header_validator: &HeaderFullValidator,
    rules: &BaseNodeConsensusManager,
    height: u64,
    consensus_constants: &ConsensusConstants,
    activation: u64,
) -> Result<RebuildStep, ChainStorageError> {
    // Phase 1, under the read lock: pick the height, classify it, and validate the header there.
    let (header, prev_hash, snapshot, header_only, validation) = {
        let read_lock = db
            .read()
            .map_err(|_e| ChainStorageError::AccessError("Read lock on blockchain backend failed".into()))?;

        let snapshot = ChainTips::read(&*read_lock)?;

        // Which heights to repair, and where a rewind is legal, are two different questions. This is the first
        // one, and the answer is every height up to the *header* tip.
        //
        // Stopping at the block tip instead is wrong on the only path that matters here, the upgrade path. Header
        // sync running ahead of block sync is the ordinary steady state, not an edge case, and nothing ever goes
        // back over the headers it left behind: header sync neither re-validates nor rewrites a header it already
        // has, and takes the *stored* accumulated data at the split as its accumulation base; nothing at startup
        // rewinds headers above the block tip; and block sync writes the stored `BlockHeaderAccumulatedData` back
        // verbatim as each body arrives, promoting its `total_accumulated_difficulty` straight into chain
        // metadata. A node that upgraded with blocks at 350,020 and headers at 350,053 would therefore have
        // [350,000, 350,020] repaired and 350,021-350,053 left carrying the old binary's pre-fork-window targets -
        // chained off the repaired prefix, and with the walk marked finished so nothing ever returns to it.
        //
        // The second question is answered further down: a permanent verdict at a height above the block tip is
        // *not* rewound, because the guards that bound a rewind are all computed from the block tip. See
        // `StrictAction::StopHeaderOnly`.
        let header_only = height > snapshot.block_height;

        if height > snapshot.header_height {
            drop(read_lock);
            return resume_or_finish_above_the_header_tip(db, height, activation);
        }

        let header = read_lock.fetch_chain_header_by_height(height)?.header().clone();
        let prev_chain_header = read_lock.fetch_chain_header_by_height(height.saturating_sub(1))?;
        let validation = strict_validate_header(&*read_lock, header_validator, rules, &header, &prev_chain_header);
        (header, *prev_chain_header.hash(), snapshot, header_only, validation)
    };

    // Phase 2, under the write lock: confirm the state the decision was taken against still holds, then act.
    let mut write_lock = db
        .write()
        .map_err(|_e| ChainStorageError::AccessError("Write lock on blockchain backend failed".into()))?;
    let last_chain_header = write_lock.fetch_last_chain_header()?;
    let header_moved = height > last_chain_header.height() ||
        *write_lock.fetch_chain_header_by_height(height)?.hash() != header.hash() ||
        *write_lock
            .fetch_chain_header_by_height(height.saturating_sub(1))?
            .hash() !=
            prev_hash;
    let tips_moved = ChainTips::read(&*write_lock)? != snapshot;

    match decide_strict_action(header_moved, tips_moved, header_only, validation.as_ref().err()) {
        StrictAction::Retry => {
            info!(
                target: LOG_TARGET,
                "[AccData] A chain tip moved underneath height {height} while it was being validated; validating \
                it again rather than advancing past it."
            );
            return Ok(RebuildStep::Retry);
        },
        StrictAction::Resume => {
            info!(
                target: LOG_TARGET,
                "[AccData] The header at height {height} (or its parent) is no longer the one that was validated, \
                so a reorg replaced it while it was being validated. The split may be anywhere below this height, \
                and the heights the walk has already passed were repaired on a branch that may be gone, so the \
                strict suffix is walked again from the activation height {activation}."
            );
            return Ok(RebuildStep::Resume { from: activation });
        },
        StrictAction::StopHeaderOnly => {
            // Repairing a header-only height is well defined; rewinding at one is not. `rewind_to_height`
            // measures its block removals from the block tip, so every guard that bounds a rewind - the pruned
            // node refusal, the "how many blocks are about to go" accounting - is computed against a chain that
            // does not reach up here, while the header deletion it *would* perform is measured from the header
            // tip and could run tens of thousands of headers deep on one verdict. Stop instead, leaving
            // `is_rebuilt: false`. This is not a dead end: once block sync brings the body in, the same header is
            // reached again at a height where the rewind is a bounded, well defined operation.
            let e = validation.expect_err("StrictAction::StopHeaderOnly is only reached with a verdict");
            warn!(
                target: LOG_TARGET,
                "[AccData] The header at height {height} is above the block tip {} and no longer validates under \
                the current consensus rules ({e}). A rewind is not attempted at a header-only height, so the \
                rebuild stops here and resumes on the next startup.",
                snapshot.block_height
            );
            return Err(ChainStorageError::ValidationError { source: e });
        },
        StrictAction::Stop => {
            // Not a property of the block: a wall clock that is behind the network, a seed age rule that belongs
            // to the chain rather than to the header, a transient LMDB read, a missing row. Rewinding on these
            // would delete a perfectly good chain because a container had not finished talking to NTP yet. Stop
            // instead, leaving `is_rebuilt: false`, so the next startup resumes from the persisted watermark and
            // tries the same height again.
            let e = validation.expect_err("StrictAction::Stop is only reached with a verdict");
            warn!(
                target: LOG_TARGET,
                "[AccData] Validation of the block at height {height} could not be completed ({e}). This verdict \
                is not a permanent property of the block, so the rebuild stops here and resumes on the next \
                startup rather than rewinding the chain."
            );
            return Err(ChainStorageError::ValidationError { source: e });
        },
        StrictAction::Rewind => {
            let e = validation.expect_err("StrictAction::Rewind is only reached with a verdict");
            return rewind_below_invalid_header(&mut *write_lock, height, activation, &e).map(RebuildStep::Processed);
        },
        StrictAction::Rewrite => {},
    }

    let achieved_difficulty = validation.expect("StrictAction::Rewrite is only reached with a valid header");
    let prev_chain_header = write_lock.fetch_chain_header_by_height(height.saturating_sub(1))?;
    let accumulated_data = BlockHeaderAccumulatedDataBuilder::from_previous(prev_chain_header.accumulated_data())
        .with_hash(header.hash())
        .with_achieved_target_difficulty(achieved_difficulty)
        .with_total_kernel_offset(header.total_kernel_offset.clone())
        .build(consensus_constants)?;

    // The finish line used to be implicit: `update_accumulated_difficulty` writes
    // `is_rebuilt: height == last_chain_header.height()` itself. It is taken out here instead so the orphan purge
    // can be attached to it - see `finish_rebuild`. The predicate is unchanged, and so is the property it rests
    // on: `last_chain_header` was read under *this* write lock, which is still held, and `header_moved` has
    // already established that `height <= last_chain_header.height()` and that the header there is the one that
    // was validated. The walk therefore still cannot declare itself finished against a tip that has moved.
    //
    // Two transactions rather than one, and in this order on purpose. If the process dies between them the
    // accumulated data at `height` is correct and the status still says `is_rebuilt: false` with the watermark at
    // `height - 1`, so the next startup simply redoes this height. The reverse order could latch "finished" over
    // a height whose data was never written.
    let is_final = height == last_chain_header.height();
    let status = write_lock.update_accumulated_difficulty(height, accumulated_data, last_chain_header, !is_final)?;
    if !is_final {
        return Ok(RebuildStep::Processed(status));
    }
    finish_rebuild(&mut *write_lock, height, activation).map(RebuildStep::Processed)
}

/// What to do when the strict walk finds itself at a height above the header tip.
///
/// The walk only ever climbs, and the ordinary way it finishes is by rewriting the header tip itself, where
/// `update_accumulated_difficulty` records `is_rebuilt: height == last_chain_header.height()`. So arriving *above*
/// the header tip means the chain got shorter underneath the walk: a reorg replaced heights it had already
/// passed, and the branch it repaired them on is gone. Nothing may be concluded from that, least of all
/// "finished" - the strict suffix is walked again from the activation height.
///
/// The one exception is a chain that no longer reaches the fork at all. There is then no strict height left to
/// repair, and re-walking would only spin until the resume budget ran out.
///
/// The tip is re-read under the write lock rather than taken from the read phase's snapshot, so that the decision
/// to write `is_rebuilt: true` - a one-way latch - is never taken against a chain that has since grown back past
/// the activation height.
fn resume_or_finish_above_the_header_tip<B: BlockchainBackend>(
    db: Arc<RwLock<B>>,
    height: u64,
    activation: u64,
) -> Result<RebuildStep, ChainStorageError> {
    let mut write_lock = db
        .write()
        .map_err(|_e| ChainStorageError::AccessError("Write lock on blockchain backend failed".into()))?;
    let header_tip = write_lock.fetch_last_header()?.height;
    if header_tip >= activation {
        info!(
            target: LOG_TARGET,
            "[AccData] The strict rebuild reached height {height}, above the header tip {header_tip}, so the \
            chain grew shorter underneath it. Resuming from the activation height {activation} rather than \
            declaring the repair finished over a branch that is no longer there."
        );
        return Ok(RebuildStep::Resume { from: activation });
    }
    debug!(
        target: LOG_TARGET,
        "[AccData] The header tip {header_tip} is below the activation height {activation}; there is no post-fork \
        accumulated data left to repair."
    );
    // "No post-fork *chain* left" is not "no post-fork data left". Whatever shortened the chain below the
    // activation height did it with `rewind_to_height`, which keeps the heights it removed as chained orphans
    // carrying the accumulated data they had - stale, if the walk had not reached them. Latching here without
    // purging those would leave the strongest thing in the orphan pool holding an inflated
    // `total_accumulated_difficulty` from pre-fork targets, ready to be reorged straight back in with the repair
    // already marked finished.
    finish_rebuild(&mut *write_lock, header_tip, activation).map(RebuildStep::Processed)
}

/// What the write phase of a strict height should do, given the state the decision in the read phase was taken
/// against and the state the database is actually in now.
#[derive(Debug, PartialEq, Eq)]
enum StrictAction {
    /// The header is unchanged and it validated: rewrite its accumulated data.
    Rewrite,
    /// Re-read and re-validate the same height. Nothing may be written and the watermark may not advance.
    Retry,
    /// The header at this height is not the one that was validated. Go back to the activation height and climb
    /// again, so the finish line is a statement about the chain the walk actually ended on.
    Resume,
    /// The header is unchanged, it failed on a permanent property of the block, and the chain is exactly the one
    /// that verdict was reached against: rewind below it.
    Rewind,
    /// Stop the walk with `is_rebuilt` still false, so the next startup resumes from the persisted watermark.
    Stop,
    /// The same, for a permanent verdict at a height above the block tip, where a rewind is not a bounded
    /// operation. Split out from `Stop` only so the two can be told apart in the log and in the tests.
    StopHeaderOnly,
}

/// The whole write-phase decision, as a pure function so that every branch of it can be tested directly rather
/// than raced into existence.
///
/// * `header_moved` - the header at this height, or its parent, is not the one that was validated. The verdict,
///   whatever it was, belongs to a header that is no longer there, so nothing may be concluded from it. Critically this
///   is neither a skip nor a retry in place but a `Resume`, for the reasons on `RebuildStep::Resume`: the walk is
///   monotonic, so a changed header is evidence that a reorg may have replaced any part of the prefix the walk has
///   already climbed, and only re-climbing it makes `is_rebuilt: true` a statement about the chain the walk ended on.
/// * `tips_moved` - either chain tip changed, but this height and its parent did not. Only a rewind cares: rewriting
///   one height's accumulated data is a statement about that height, while a rewind is a statement about every block
///   above it, and must not be executed against a chain that is no longer the one it was decided against. This is what
///   stands in for the add-block gate that is deliberately not reintroduced: sync is not held off, it is detected.
/// * `header_only` - this height is above the block tip. Its accumulated data is repaired like any other, but a
///   permanent verdict here stops the walk instead of rewinding, because a rewind at a header-only height is not a
///   bounded operation. Ordered *after* the `tips_moved` row on purpose: `header_only` was read from the phase 1
///   snapshot, and the only rows that consult it are the ones where the snapshot has been confirmed to still hold.
fn decide_strict_action(
    header_moved: bool,
    tips_moved: bool,
    header_only: bool,
    verdict: Option<&ValidationError>,
) -> StrictAction {
    if header_moved {
        return StrictAction::Resume;
    }
    match verdict {
        None => StrictAction::Rewrite,
        Some(e) if verdict_can_change(e) => StrictAction::Stop,
        Some(_) if tips_moved => StrictAction::Retry,
        Some(_) if header_only => StrictAction::StopHeaderOnly,
        Some(_) => StrictAction::Rewind,
    }
}

/// The block tip and the header tip, as one comparable snapshot.
///
/// Both are needed: the block tip is what a rewind removes blocks down to, and the header tip is what it removes
/// *headers* down from, which during header sync can be tens of thousands of heights higher.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ChainTips {
    block_height: u64,
    block_hash: HashOutput,
    header_height: u64,
    header_hash: HashOutput,
}

impl ChainTips {
    fn read<B: BlockchainBackend>(db: &B) -> Result<Self, ChainStorageError> {
        let metadata = db.fetch_chain_metadata()?;
        let last_header = db.fetch_last_header()?;
        Ok(Self {
            block_height: metadata.best_block_height(),
            block_hash: *metadata.best_block_hash(),
            header_height: last_header.height,
            header_hash: last_header.hash(),
        })
    }
}

/// Whether a validation verdict is one that can legitimately come out differently later, and therefore must never
/// be allowed to destroy blocks.
///
/// This is the same notion the rest of the codebase already uses to decide whether a failed header may be memoed in
/// `bad_blocks` - see `BlockHeaderSyncValidator::blacklist_unless_verdict_can_change` and the equivalent match in
/// `insert_orphan_and_find_new_tips` - and it is reused rather than restated so the three cannot drift apart. A
/// verdict that can change stops the walk with `is_rebuilt` still false, so the next startup tries again.
///
/// The two named cases are the ones that are about the *environment* or the *chain* rather than the header:
/// `InvalidTimestampFutureTimeLimit` is measured against `Utc::now()`, so a node whose clock is more than the
/// future time limit slow - a VM resumed from suspend, a container that has not finished talking to NTP - fails it
/// on every recent header, and `OldSeedHash` is measured against the chain the header is on.
///
/// Everything else defers to `ValidationError::get_ban_reason`, whose `None` arm is precisely the set of verdicts
/// that are not the block's fault: `FatalStorageError` and `StoredDataError` (which are what *any*
/// `ChainStorageError` becomes when it crosses into validation, so a transient LMDB read failure lands here),
/// `IncorrectNumberOfTimestampsProvided`,
/// the missing-row errors, the hash/height mismatches that describe the query rather than the block, and a local
/// RandomX VM build failure (`MergeMineError::RandomXVMFactoryError`).
fn verdict_can_change(err: &ValidationError) -> bool {
    match err {
        ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidTimestampFutureTimeLimit) |
        ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidTimestampFarBeyondFutureTimeLimit) |
        ValidationError::BlockHeaderError(BlockHeaderValidationError::OldSeedHash) => true,
        e => e.get_ban_reason().is_none(),
    }
}

/// Run the full header validator over a header that is already committed to the main chain.
///
/// `target_difficulty: None` routes the validator through the same `check_achieved_and_target_difficulty` the
/// non-strict path calls, so the returned `AchievedTargetDifficulty` is identical - but it *additionally* enforces
/// the activation rules the difficulty calculator cannot see on its own (`require_canonical_randomxt_pow_data`,
/// `aux_chain_merkle_proof_depth_binding` and `strict_merkle_tree_parameter_decoding`). Without that, a block above
/// the activation height that is invalid for one of those three would pass the rebuild, and the node would stay on
/// a chain it would reject if it ever re-synced from scratch.
///
/// The chain context is built the same way the orphan path builds it. The header is on the main chain, so its
/// ancestry meets the main chain at `height - 1` and that is what the database may be trusted up to; anything
/// recorded at `height` itself is this header's own contribution and must not be read back as evidence against it.
///
/// Everything here is read-only, hence `&B`: the caller runs it under the read lock, because the RandomX work
/// inside the validator is much too long to hold the write lock across.
fn strict_validate_header<B: BlockchainBackend>(
    db: &B,
    header_validator: &HeaderFullValidator,
    rules: &BaseNodeConsensusManager,
    header: &BlockHeader,
    prev_chain_header: &ChainHeader,
) -> Result<AchievedTargetDifficulty, ValidationError> {
    let prev_timestamps = get_previous_timestamps(db, header, rules)?;
    let (vm_key, fork_height) = get_vm_key_for_candidate_header(db, header.clone())?;
    let chain_context = HeaderChainContext::candidate_chain(vm_key, fork_height, None);
    let validated = header_validator.validate(
        db,
        header,
        prev_chain_header.header(),
        &prev_timestamps,
        None,
        chain_context,
    )?;
    Ok(validated.achieved_target)
}

/// Decide whether the rewind that is about to be performed is one this node is able to perform. Returns an error -
/// and rewinds nothing - if it is not.
///
/// The one refusal is a pruned node whose history no longer reaches the rewind target: `rewind_to_height` turns a
/// rewind deeper than `best_block_height - pruned_height` into a reset of the whole chain to the genesis block, after
/// which the node has to sync again from scratch. A background task must never do that on its own.
///
/// Deliberately asked here, about the rewind actually being attempted, and deliberately *not* hoisted to the top of
/// the walk. An earlier revision hoisted it by expanding the condition for the deepest rewind the walk could ever
/// need, `activation - 1`: `tip - (activation - 1) > tip - pruned_height` reduces to `pruned_height >= activation`.
/// That predicate is independent of the tip, which is exactly what makes it useless as an up-front guard - on a
/// pruned node `pruned_height ~ tip - pruning_horizon`, so it is false at rollout and becomes *permanently* true
/// once the chain has advanced one pruning horizon past the fork. From then on every startup refused the repair at
/// its very first strict height, forever, logging that the node had to be resynced, on a node where in all
/// likelihood nothing failed validation and no rewind would ever have been attempted. Pruned nodes are the majority
/// of the network; excluding all of them permanently to pre-empt a rewind that is rare is the wrong trade.
///
/// What checking late costs is that `[activation, H-1]` is left with recomputed targets while `[H, tip]` still
/// carries the old ones. That is not a new state: `StrictAction::Stop`, `StrictAction::StopHeaderOnly` and the
/// consecutive-retry bound all produce it deliberately, and the up-front check produced it anyway whenever a pruner
/// crossed the activation height mid-walk. It is transient in all of those cases for the same reason - `is_rebuilt`
/// stays false, so the next startup resumes from the persisted watermark and walks the suffix again.
///
/// There is deliberately no cap on how many blocks the rewind may remove. An earlier revision had one, at 4,096
/// blocks, which is about five days of MainNet block time - so it would have refused precisely the late upgraders
/// the repair exists for, and been a wall-clock race against the fork.
fn refuse_if_rewind_is_impossible<B: BlockchainBackend>(db: &B, rewind_to: u64) -> Result<(), ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    let tip = metadata.best_block_height();
    let steps_back = tip.saturating_sub(rewind_to);
    let effective_pruning_horizon = tip.saturating_sub(metadata.pruned_height());
    if metadata.is_pruned_node() && steps_back > effective_pruning_horizon {
        error!(
            target: LOG_TARGET,
            "[AccData] The accumulated data repair needs to rewind this chain to height {rewind_to} \
            ({steps_back} blocks), which is past this pruned node's effective pruning horizon of \
            {effective_pruning_horizon}; `rewind_to_height` would turn that into a reset to the genesis block. Refusing \
            the rewind: the chain is left as it is and the repair stops unfinished, so it is attempted again on the \
            next startup. The blocks it needs are genuinely gone, so this node has to be resynced to complete it."
        );
        return Err(ChainStorageError::InvalidOperation(format!(
            "Accumulated data rebuild needs to rewind {steps_back} blocks to height {rewind_to}, past this pruned \
             node's effective pruning horizon of {effective_pruning_horizon}"
        )));
    }
    Ok(())
}

/// The write operations that finish the rebuild: purge `orphan_hashes`, then write `is_rebuilt: true` at
/// `height`.
///
/// Split out from `finish_rebuild` as a pure, infallible function so that the one caller which must not make a
/// fallible call between a rewind and its cleanup - `rewind_below_invalid_header` - can still share it.
///
/// The orphan *chain tip* entries are removed with `remove_orphan_chain_tip_if_exists` rather than left to
/// `delete_orphan`, which returns early when the block is absent from `orphans_db`, and rather than probed first
/// with `fetch_orphan_chain_tip_by_hash`, which returns `Ok(None)` for exactly the dangling-tip case that makes the
/// explicit removal necessary. Duplicates in `orphan_hashes` are harmless: both operations are idempotent.
fn finish_rebuild_txn(orphan_hashes: &[HashOutput], height: u64) -> (DbTransaction, AccumulatedDataRebuildStatus) {
    let status = AccumulatedDataRebuildStatus {
        is_rebuilt: true,
        last_rebuild_height: Some(height),
    };
    let mut txn = DbTransaction::new();
    for hash in orphan_hashes {
        txn.remove_orphan_chain_tip_if_exists(*hash);
        txn.delete_orphan(*hash);
    }
    txn.set_accumulated_data_rebuild_status(status.clone());
    (txn, status)
}

/// Write `is_rebuilt: true` at `height`, and in the same transaction purge every orphan at or above `activation`.
///
/// This is the only place the completion latch is written on the paths that finish by reaching the tip, and the
/// purge is what makes the latch mean something. `is_rebuilt: true` is one-way - the background task returns
/// immediately on it and nothing ever re-arms it - so whatever is true of the database when it is written stays
/// assumed forever.
///
/// The migration purges orphans at or above the activation height when it *arms* the rebuild, for the reason
/// spelled out there: a stale orphan tip carries a `total_accumulated_difficulty` built from pre-fork targets and
/// can win an `AccumulatedDifficultySquaredComparer` comparison it should lose. That purge alone is not enough,
/// because arming and finishing are not the same instant. The walk takes a minute or so on MainNet and much
/// longer on a node that is also still finishing an earlier rebuild, and any ordinary reorg in that window puts
/// the hazard straight back: `rewind_to_height` keeps the heights it removes as chained orphans via
/// `insert_chained_orphan`, which copies the main chain's accumulated data verbatim - unrepaired, if the walk had
/// not reached those heights yet. Hours later a reorg back onto that branch runs `restore_reorged_chain`, which
/// calls `insert_best_block` with the orphan's stored data and validates nothing, reinstating pre-fork-window
/// targets and an inflated `total_accumulated_difficulty` into the main chain with the repair already marked
/// finished.
///
/// So the invariant the latch is required to carry is: *when `is_rebuilt: true` is written, no orphan at or above
/// the activation height holds accumulated data this repair never looked at.* Re-running the arming purge here,
/// atomically with the status, is what establishes it. Discarding an orphan is safe: it is re-fetched if it ever
/// mattered.
///
/// There is exactly one walk - `rebuild_accumulated_data_background_task` has a single caller, at startup - so no
/// locking is needed to keep a second walk from re-populating the pool behind this one. The caller holds the
/// write lock across the read and the write, so nothing else can insert an orphan in between either.
fn finish_rebuild<B: BlockchainBackend>(
    write_lock: &mut B,
    height: u64,
    activation: u64,
) -> Result<AccumulatedDataRebuildStatus, ChainStorageError> {
    let orphan_hashes = write_lock.fetch_orphan_hashes_at_or_above(activation)?;
    if !orphan_hashes.is_empty() {
        info!(
            target: LOG_TARGET,
            "[AccData] Purging {} orphan(s) at or above the activation height {activation} in the same \
            transaction that marks the rebuild finished at height {height}",
            orphan_hashes.len()
        );
    }
    let (txn, status) = finish_rebuild_txn(&orphan_hashes, height);
    write_lock.write(txn)?;
    Ok(status)
}

/// Rewind the chain to just below `height`, because the block at `height` no longer validates under the rules that
/// are now in force, and finish the rebuild there.
///
/// There is deliberately nothing left for the walk to do afterwards - every height above the rewind point no longer
/// exists - so the status is written as rebuilt at `height - 1` and the caller terminates.
///
/// The outcome is a single one. `refuse_if_rewind_is_impossible` has already run, read-only, before this walk wrote
/// anything, so by the time execution reaches here the answer is "rewind", and the orphan cleanup and the status
/// that record it are committed in one transaction built without a single fallible call in it. That matters more
/// than it looks: the cleanup is the only thing standing between the repaired chain and an immediate reorg back
/// onto the blocks just removed. `rewind_to_height` inserts an orphan chain tip for the former tip carrying its
/// inflated pre-fork `total_accumulated_difficulty`, `swap_to_highest_pow_chain` ranks that above the repaired
/// (lower) main tip, and `reorganize_chain` validates only bodies while `insert_orphan_and_find_new_tips`
/// short-circuits on a hash already in the orphan pool - so the removed blocks would go straight back with their
/// stale accumulated data, and with the walk finished nothing would re-arm.
///
/// This is also a place `is_rebuilt: true` is written, so it owes the same invariant as `finish_rebuild`: every
/// orphan at or above the activation height goes too, not only the ones this rewind just created. Those are read
/// *before* the rewind so that the no-fallible-call property above still holds; the rewind creates no orphan that
/// is not already in `removed_blocks`, and every removed block is at or above `height` and so at or above the
/// activation height in any case, so the union of the two lists is exactly the set that must go.
fn rewind_below_invalid_header<B: BlockchainBackend>(
    write_lock: &mut B,
    height: u64,
    activation: u64,
    reason: &ValidationError,
) -> Result<AccumulatedDataRebuildStatus, ChainStorageError> {
    let rewind_to = height.saturating_sub(1);

    // Asked here, about this rewind, and nowhere else - see `refuse_if_rewind_is_impossible` for why hoisting it
    // to the top of the walk permanently excluded every pruned node.
    refuse_if_rewind_is_impossible(&*write_lock, rewind_to)?;

    let stale_orphans = write_lock.fetch_orphan_hashes_at_or_above(activation)?;
    let metadata = write_lock.fetch_chain_metadata()?;
    let tip = metadata.best_block_height();
    let header_tip = write_lock.fetch_last_header()?.height;
    warn!(
        target: LOG_TARGET,
        "[AccData] Block at height {height} no longer validates under the current consensus rules ({reason}); \
        rewinding the chain to height {rewind_to} ({} block(s), and {} header(s) from the header tip {header_tip})",
        tip.saturating_sub(rewind_to),
        header_tip.saturating_sub(cmp::max(tip, rewind_to)),
    );
    let removed_blocks = rewind_to_height(write_lock, rewind_to)?;

    // `rewind_to_height` keeps the blocks it removes as orphans, so an ordinary reorg can restore them. These are
    // being removed precisely because they do not validate, and their accumulated data was built from pre-fork
    // targets, so keeping them would leave an orphan tip whose inflated `total_accumulated_difficulty` can win an
    // `AccumulatedDifficultySquaredComparer` comparison it should lose. Delete them instead; anything that
    // genuinely mattered is re-fetched.
    //
    // One transaction, and not a single fallible call between the rewind and it: the chain being rewound, the
    // orphans being gone and the rebuild being finished are one outcome, never two thirds of one. `chain` and
    // `collect` are infallible, and `stale_orphans` was read before the rewind for exactly that reason.
    let orphan_hashes: Vec<HashOutput> = stale_orphans
        .into_iter()
        .chain(removed_blocks.iter().map(|block| *block.hash()))
        .collect();
    let (txn, status) = finish_rebuild_txn(&orphan_hashes, rewind_to);
    write_lock.write(txn)?;
    Ok(status)
}

// Verify accumulated data for the given height, fixing it if needed
fn verify_accumulated_data_for_height<B: BlockchainBackend>(
    db: Arc<RwLock<B>>,
    difficulty_calculator: DifficultyCalculator,
    height: u64,
    consensus_constants: &ConsensusConstants,
    autocorrect: bool,
) -> Result<BlockchainCheckStatus, ChainStorageError> {
    debug!(target: LOG_TARGET, "[AccData check] Checking accumulated data for height {height}");

    let read_lock = db
        .read()
        .map_err(|_e| ChainStorageError::AccessError("Read lock on blockchain backend failed".into()))?;
    let last_chain_header = read_lock.fetch_last_chain_header()?;
    // Safety check to ensure we do not check accumulated data for a height that has been reorged out.
    let height = min(height, last_chain_header.height());

    // Check the accumulated data for the given height
    let chain_header = read_lock.fetch_chain_header_by_height(height)?;
    let header = chain_header.header().clone();
    let prev_chain_header = read_lock.fetch_chain_header_by_height(height.saturating_sub(1))?;

    let achieved_difficulty = difficulty_calculator.check_achieved_and_target_difficulty(&*read_lock, &header)?;
    drop(read_lock);

    let calculated_accumulated_data =
        BlockHeaderAccumulatedDataBuilder::from_previous(prev_chain_header.accumulated_data())
            .with_hash(header.hash())
            .with_achieved_target_difficulty(achieved_difficulty)
            .with_total_kernel_offset(header.total_kernel_offset.clone())
            .build(consensus_constants)?;

    let current_accumulated_data = chain_header.accumulated_data();

    if &calculated_accumulated_data == current_accumulated_data {
        trace!(
            target: LOG_TARGET,
            "[AccData check] Accumulated data for height {height} is correct. No update needed."
        );
    } else if autocorrect {
        let write_lock = db
            .write()
            .map_err(|_e| ChainStorageError::AccessError("Write lock on blockchain backend failed".into()))?;
        write_lock.update_accumulated_difficulty(height, calculated_accumulated_data, last_chain_header, false)?;
        info!(
            target: LOG_TARGET,
            "[AccData check] Accumulated data for height {height} was corrupted, but rebuilt."
        );
    } else {
        return Err(ChainStorageError::CorruptedDatabase(format!(
            "Accumulated data for height {height} is corrupted."
        )));
    }

    let write_lock = db
        .write()
        .map_err(|_e| ChainStorageError::AccessError("Write lock on blockchain backend failed".into()))?;
    let last_chain_header = write_lock.fetch_last_chain_header()?;
    let status = write_lock.update_accumulated_data_check_status(BlockchainCheckRequest::SetCheckResult {
        has_concluded: height == last_chain_header.height(),
        last_check_height: height,
        current_height: last_chain_header.height(),
    })?;

    Ok(status)
}

// Log the rewind the consistency check is about to do, and call out a pruned node rewinding past its horizon,
// which `rewind_to_height` turns into a reset to the genesis block.
fn warn_before_consistency_rewind<B: BlockchainBackend>(db: &B, rewind_to: u64) -> Result<(), ChainStorageError> {
    let metadata = db.fetch_chain_metadata()?;
    let tip = metadata.best_block_height();
    let steps_back = tip.saturating_sub(rewind_to);
    let effective_pruning_horizon = tip.saturating_sub(metadata.pruned_height());
    if metadata.is_pruned_node() && steps_back > effective_pruning_horizon {
        error!(
            target: LOG_TARGET,
            "[Blockchain check] Autocorrect is rewinding this chain to height {rewind_to} ({steps_back} blocks), past \
            this pruned node's effective pruning horizon of {effective_pruning_horizon}. This wipes the chain to \
            height 0 and the node has to resync from scratch."
        );
    } else {
        warn!(
            target: LOG_TARGET,
            "[Blockchain check] Autocorrect is rewinding this chain to height {rewind_to} ({steps_back} blocks)."
        );
    }
    Ok(())
}

// A full-validation corruption verdict: the block whose body failed, so a later re-check can tell whether the
// verdict still applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FailedBody {
    height: u64,
    hash: HashOutput,
}

// Verify blockchain consistency for the given height. An error also carries the height it is about (clamped to the
// header tip once that is known) and, for a body validation failure, the block that failed. Returns `None`, without
// recording progress, when the header at the height changed before the result could be recorded, so the caller checks
// it again.
fn verify_blockchain_consistency_for_height<B: BlockchainBackend>(
    db: Arc<RwLock<B>>,
    validators: &Validators<B>,
    height: u64,
    full_validation: bool,
) -> Result<Option<BlockchainCheckStatus>, (ChainStorageError, u64, Option<FailedBody>)> {
    debug!(target: LOG_TARGET, "[Blockchain check] Checking blockchain data for height {height} with full_validation({full_validation})");

    let (height, checked_hash) = {
        let read_lock = db.read().map_err(|_e| {
            (
                ChainStorageError::AccessError("Read lock on blockchain backend failed".into()),
                height,
                None,
            )
        })?;
        let header_tip = read_lock
            .fetch_last_header()
            .map_err(|e| {
                (
                    corruption_unless_storage_error(e, "Could not fetch the header tip".into()),
                    height,
                    None,
                )
            })?
            .height;
        let height = min(height, header_tip);
        let block = check_linkage_at_height(&*read_lock, height).map_err(|e| (e, height, None))?;
        if full_validation && let Some(block) = block {
            validate_body_for_consistency(&*read_lock, validators, &block).map_err(|e| {
                let failed_body = FailedBody {
                    height,
                    hash: *block.hash(),
                };
                (e, height, Some(failed_body))
            })?;
        }
        let checked_hash = fetch_header(&*read_lock, height).map_err(|e| (e, height, None))?.hash();
        (height, checked_hash)
    };

    let write_lock = db.write().map_err(|_e| {
        (
            ChainStorageError::AccessError("Write lock on blockchain backend failed".into()),
            height,
            None,
        )
    })?;
    // A reorg between the check and here would record a height that was never checked.
    if fetch_header(&*write_lock, height).ok().map(|header| header.hash()) != Some(checked_hash) {
        return Ok(None);
    }
    let header_tip = write_lock.fetch_last_header().map_err(|e| (e, height, None))?.height;
    let status = write_lock
        .update_blockchain_consistency_check_status(BlockchainCheckRequest::SetCheckResult {
            has_concluded: height == header_tip,
            last_check_height: height,
            current_height: header_tip,
        })
        .map_err(|e| (e, height, None))?;

    Ok(Some(status))
}

// Storage and access failures say nothing about the stored data, so they are passed through and end the check without
// a rewind; anything else is reported as corruption.
fn corruption_unless_storage_error(e: ChainStorageError, context: String) -> ChainStorageError {
    if e.is_storage_access_failure() {
        e
    } else {
        ChainStorageError::CorruptedDatabase(format!("{context}: {e}"))
    }
}

// The light check at an already clamped height: header linkage, plus the block itself when its body should be
// stored. Returns that block.
fn check_linkage_at_height<B: BlockchainBackend>(db: &B, height: u64) -> Result<Option<ChainBlock>, ChainStorageError> {
    // Genesis has no parent to link to.
    if height == 0 {
        return Ok(None);
    }

    let metadata = db
        .fetch_chain_metadata()
        .map_err(|e| corruption_unless_storage_error(e, "Could not fetch chain metadata".into()))?;
    // Bodies only exist above the pruned height and up to the block tip; other heights are header-only.
    let block = if metadata.pruned_height() < height && height <= metadata.best_block_height() {
        let historical_block = fetch_block(db, height, false)
            .map_err(|e| corruption_unless_storage_error(e, format!("Could not fetch block for height {height}")))?;
        let block_hash = historical_block.block().hash();
        let accumulated_data_hash = historical_block.accumulated_data().hash;
        let chain_block = ChainBlock::try_construct(
            Arc::new(historical_block.block().clone()),
            historical_block.accumulated_data().clone(),
        )
        .ok_or_else(|| {
            ChainStorageError::CorruptedDatabase(format!(
                "Inconsistent hash in historical block: block hash {} vs. acc_data hash {}",
                block_hash, accumulated_data_hash
            ))
        })?;
        Some(chain_block)
    } else {
        None
    };
    let prev_height = height.saturating_sub(1);
    let prev_chain_header = db
        .fetch_chain_header_by_height(prev_height)
        .map_err(|e| corruption_unless_storage_error(e, format!("Could not fetch header for height {prev_height}")))?;
    let this_block_header = if let Some(ref block) = block {
        block.header().clone()
    } else {
        db.fetch_chain_header_by_height(height)
            .map_err(|e| corruption_unless_storage_error(e, format!("Could not fetch header for height {height}")))?
            .header()
            .clone()
    };

    // Simple consistency checks
    if &this_block_header.prev_hash != prev_chain_header.hash() {
        return Err(ChainStorageError::CorruptedDatabase(format!(
            "Block at height {height} has invalid previous hash"
        )));
    }
    if this_block_header.height != prev_chain_header.height().saturating_add(1) {
        return Err(ChainStorageError::CorruptedDatabase(format!(
            "Block at height {height} does not follow previous header height"
        )));
    }

    Ok(block)
}

// Full validation of a stored block body and its internal consistency.
fn validate_body_for_consistency<B: BlockchainBackend>(
    db: &B,
    validators: &Validators<B>,
    block: &ChainBlock,
) -> Result<(), ChainStorageError> {
    let height = block.height();
    let as_corruption = |e: ValidationError, what: &str| match e {
        ValidationError::FatalStorageError(_) => ChainStorageError::ValidationError { source: e },
        e => ChainStorageError::CorruptedDatabase(format!("{what} failed for height {height}: {e}")),
    };
    validators
        .block
        .validate_body_at_height(db, block)
        .map_err(|e| as_corruption(e, "Block body validation"))?;
    validators
        .orphan
        .validate_internal_consistency(block.block())
        .map_err(|e| as_corruption(e, "Block internal consistency validation"))?;
    Ok(())
}

// What the write-lock re-check before an autocorrect rewind found.
#[derive(Debug)]
enum RewindOutcome {
    // Still corrupt and rewound to just below `corrupt_height`. `best_block_height` is read back after the rewind,
    // because a pruned node rewinding past its horizon ends up at height 0.
    Rewound {
        corrupt_height: u64,
        best_block_height: Option<u64>,
    },
    // The corruption no longer reproduces.
    NotReproduced,
    // The re-check failed with a non-corruption error, so nothing was rewound.
    RecheckFailed(ChainStorageError),
    // The rewind could not start because of a further data error.
    NotRewound(String),
}

// Re-checks a height reported as corrupt under the caller's write lock and rewinds to just below the checked height
// only if it is still corrupt. The block body is only validated again when the earlier verdict came from body
// validation of the same block.
fn rewind_if_still_corrupt<B: BlockchainBackend>(
    db: &mut B,
    validators: &Validators<B>,
    height: u64,
    failed_body: Option<FailedBody>,
) -> Result<RewindOutcome, ChainStorageError> {
    let checked_height = match db.fetch_last_header() {
        Ok(header) => min(height, header.height),
        Err(e) if e.is_storage_access_failure() => return Ok(RewindOutcome::RecheckFailed(e)),
        Err(e) => return Ok(RewindOutcome::NotRewound(format!("the header tip is unreadable: {e}"))),
    };
    let recheck = match check_linkage_at_height(&*db, checked_height) {
        Ok(Some(block)) => {
            let same_block = Some(FailedBody {
                height: checked_height,
                hash: *block.hash(),
            });
            if failed_body == same_block {
                validate_body_for_consistency(&*db, validators, &block)
            } else {
                Ok(())
            }
        },
        Ok(None) => Ok(()),
        Err(e) => Err(e),
    };
    match recheck {
        Err(ChainStorageError::CorruptedDatabase(_)) => {},
        Err(e) => return Ok(RewindOutcome::RecheckFailed(e)),
        Ok(()) => return Ok(RewindOutcome::NotReproduced),
    }
    let rewind_to = checked_height.saturating_sub(1);
    match warn_before_consistency_rewind(&*db, rewind_to) {
        Ok(()) => {},
        Err(e) if e.is_storage_access_failure() => return Ok(RewindOutcome::RecheckFailed(e)),
        Err(e) => {
            return Ok(RewindOutcome::NotRewound(format!(
                "corruption confirmed under the write lock, but could not read chain metadata: {e}"
            )));
        },
    }
    // Only an error from the rewind itself is returned as `Err`, since it may have left the chain partly rewound.
    rewind_to_height(db, rewind_to)?;
    let best_block_height = db.fetch_chain_metadata().ok().map(|m| m.best_block_height());
    Ok(RewindOutcome::Rewound {
        corrupt_height: checked_height,
        best_block_height,
    })
}

#[cfg(test)]
mod test {
    // Overflow in test code panics, which is the desired failure mode for a test.
    #![allow(clippy::arithmetic_side_effects)]
    #![allow(clippy::indexing_slicing)]
    use std::{collections::HashMap, sync};

    use rand::seq::SliceRandom;
    use tari_common::configuration::Network;
    use tari_test_utils::unpack_enum;
    use tari_transaction_components::{
        consensus::{
            ConsensusConstantsBuilder,
            consensus_constants::{POW_BACKOFF_DISABLED, PowAlgorithmConstants, UNSCHEDULED_ACTIVATION_HEIGHT},
        },
        tari_proof_of_work::Difficulty,
        transaction_components::RangeProofType,
    };

    use super::*;
    use crate::{
        block_specs,
        consensus::chain_strength_comparer::strongest_chain,
        proof_of_work::{
            AchievedTargetDifficulty,
            AdjustedTarget,
            randomx_factory::RandomXVMFactoryError,
            sha3x_difficulty,
        },
        test_helpers::{
            BlockSpecs,
            blockchain::{
                TempDatabase,
                create_chained_blocks,
                create_main_chain,
                create_new_blockchain,
                create_orphan_chain,
                create_test_blockchain_db,
            },
        },
        validation::{ValidatedHeader, header::HeaderFullValidator, mocks::MockValidator},
    };

    #[test]
    fn lmdb_fetch_monero_seeds() {
        let db = create_test_blockchain_db();
        let seed = b"test1";
        {
            let db_read = db.db_read_access().unwrap();
            assert_eq!(db_read.fetch_monero_seed_first_seen_height(&seed[..]).unwrap(), 0);
        }
        {
            let mut txn = DbTransaction::new();
            txn.insert_monero_seed_height(seed.to_vec(), 5);
            let mut db_write = db.test_db_write_access().unwrap();
            assert!(db_write.write(txn).is_ok());
        }
        {
            let db_read = db.db_read_access().unwrap();
            assert_eq!(db_read.fetch_monero_seed_first_seen_height(&seed[..]).unwrap(), 5);
        }

        {
            let mut txn = DbTransaction::new();
            txn.insert_monero_seed_height(seed.to_vec(), 2);
            let mut db_write = db.db_write_access().unwrap();
            assert!(db_write.write(txn).is_ok());
        }
        {
            let db_read = db.db_read_access().unwrap();
            assert_eq!(db_read.fetch_monero_seed_first_seen_height(&seed[..]).unwrap(), 2);
        }
    }

    #[test]
    fn fetch_outputs_in_block_and_header_pair_reads_the_block_and_both_headers() {
        let db = create_new_blockchain();
        let (_, chain) = create_main_chain(&db, block_specs!(["A->GB"], ["B->A"], ["C->B"]));
        let b = chain.get("B").unwrap();

        let (outputs, header_at_height, end_header, best_block_height) =
            db.fetch_outputs_in_block_and_header_pair(*b.hash(), 2, 3).unwrap();
        assert_eq!(outputs, db.fetch_outputs_in_block(*b.hash()).unwrap());
        assert!(!outputs.is_empty());
        assert_eq!(header_at_height.unwrap().hash(), *b.hash());
        assert_eq!(end_header.unwrap().hash(), *chain.get("C").unwrap().hash());
        assert_eq!(best_block_height, 3);

        let (_, _, missing, best_block_height) = db.fetch_outputs_in_block_and_header_pair(*b.hash(), 2, 4).unwrap();
        assert!(missing.is_none());
        assert_eq!(best_block_height, 3);
    }

    #[test]
    fn fetch_outputs_in_block_on_chain_checks_chain_tip_and_output_rebuild() {
        let db = create_new_blockchain();
        let (_, chain) = create_main_chain(&db, block_specs!(["A->GB"], ["B->A"], ["C->B"]));
        let b = chain.get("B").unwrap();
        let c = chain.get("C").unwrap();

        let outputs = db
            .fetch_outputs_in_block_on_chain(2, *b.hash(), 3, *c.hash())
            .unwrap()
            .unwrap();
        assert_eq!(outputs, db.fetch_outputs_in_block(*b.hash()).unwrap());
        assert!(!outputs.is_empty());

        let (_, future) = create_chained_blocks(&db, block_specs!(["D->GB"]), c.clone());
        let d = future.get("D").unwrap();
        db.insert_valid_headers(vec![d.to_chain_header()]).unwrap();
        let res = db.fetch_outputs_in_block_on_chain(2, *b.hash(), 4, *d.hash()).unwrap();
        assert!(matches!(res, Err(NotServed::BodyNotStored)));

        let mut txn = DbTransaction::new();
        txn.clear_horizon_sync_output_state();
        db.write(txn).unwrap();
        let res = db.fetch_outputs_in_block_on_chain(2, *b.hash(), 3, *c.hash()).unwrap();
        assert!(matches!(res, Err(NotServed::OutputRebuild)));
    }

    #[test]
    fn fetch_outputs_with_spend_status_at_tip_checks_smt_leaf_value_when_commitment_is_reused() {
        let db = create_new_blockchain();
        let (_, chain) = create_main_chain(&db, block_specs!(["A->GB"], ["B->A"]));
        let a = chain.get("A").unwrap();
        let b = chain.get("B").unwrap();
        let output_x = a.block().body.outputs().first().unwrap().clone();
        let mut output_y = output_x.clone();
        output_y.sender_offset_public_key = CompressedPublicKey::default();
        assert_ne!(output_x.hash(), output_y.hash());

        let initial = db
            .fetch_outputs_with_spend_status_at_tip(vec![output_x.hash()])
            .unwrap();
        assert_eq!(initial, vec![Some((output_x.clone(), false))]);

        let key_bytes: [u8; 32] = output_y.commitment.as_bytes().try_into().unwrap();
        let mut txn = DbTransaction::new();
        txn.delete_utxo_commitment_index_entry(output_x.commitment.clone());
        txn.insert_utxo(output_y.clone(), *b.hash(), b.height(), b.header().timestamp.as_u64());
        txn.apply_horizon_state_tree_updates(vec![HorizonStateTreeUpdate {
            key: FixedHash::from(key_bytes),
            value: Some(output_y.smt_hash(b.height())),
            replaces_value: true,
        }]);
        db.write(txn).unwrap();

        let statuses = db
            .fetch_outputs_with_spend_status_at_tip(vec![output_x.hash(), output_y.hash()])
            .unwrap();
        assert_eq!(statuses, vec![Some((output_x, true)), Some((output_y, false))]);
    }

    /// A rewind past a pruned node's horizon keeps none of the blocks it removes, so it must not index an orphan chain
    /// tip for them either
    #[tokio::test]
    async fn a_rewind_past_the_pruning_horizon_leaves_no_orphan_chain_tip() {
        let config = BlockchainDatabaseConfig {
            pruning_horizon: 2,
            pruning_interval: 1,
            ..Default::default()
        };
        let validators = Validators::new(
            MockValidator::new(true),
            MockValidator::new(true),
            MockValidator::new(true),
        );
        let db = crate::test_helpers::blockchain::create_store_with_consensus_and_validators_and_config(
            create_consensus_rules(),
            validators,
            config,
        );
        let (_, chain) = create_main_chain(&db, block_specs!(["A->GB"], ["B->A"], ["C->B"], ["D->C"]));
        assert_eq!(db.get_chain_metadata().unwrap().pruned_height(), 2);
        // As if the outputs below the horizon had been spent, so the rewind can drop their headers
        let mut txn = DbTransaction::new();
        for name in ["A", "B"] {
            for output in chain.get(name).unwrap().block().body.outputs() {
                txn.prune_output_from_all_dbs(output.hash(), output.commitment.clone(), output.features.output_type);
            }
        }
        db.write(txn).unwrap();

        db.rewind_to_height(1).unwrap();

        assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 0);
        assert_eq!(
            db.test_db_write_access().unwrap().repair_orphan_chain_tips().unwrap(),
            0
        );
    }

    mod non_checkpointed_chain {
        use super::*;
        use crate::{
            consensus::{BaseNodeConsensusManager, checkpoints::Checkpoint},
            test_helpers::blockchain::create_custom_blockchain_at_path,
        };

        /// LocalNet rules with the derived Monero coinbase activation at height 100, so that the chains here are
        /// below it
        fn rules(checkpoints: Vec<Checkpoint>) -> BaseNodeConsensusManager {
            BaseNodeConsensusManager::builder(Network::LocalNet)
                .add_consensus_constants(
                    ConsensusConstantsBuilder::new(Network::LocalNet)
                        .with_derive_monero_coinbase_hasher(false)
                        .build(),
                )
                .add_consensus_constants(
                    ConsensusConstantsBuilder::new(Network::LocalNet)
                        .with_effective_from_height(100)
                        .build(),
                )
                .with_checkpoints(checkpoints)
                .build()
                .unwrap()
        }

        /// A LocalNet chain of five blocks, and the hash at each height
        fn chain() -> (BlockchainDatabase<TempDatabase>, Vec<FixedHash>) {
            let db = create_new_blockchain();
            create_main_chain(&db, block_specs!(["A->GB"], ["B->A"], ["C->B"], ["D->C"], ["E->D"]));
            let hashes = (0..=5).map(|h| db.fetch_header(h).unwrap().unwrap().hash()).collect();
            (db, hashes)
        }

        fn checkpoint(height: u64, hash: FixedHash) -> Checkpoint {
            Checkpoint { height, hash }
        }

        fn rewind_height(db: &BlockchainDatabase<TempDatabase>, checkpoints: Vec<Checkpoint>) -> Option<u64> {
            non_checkpointed_chain_rewind_height(&*db.db_read_access().unwrap(), &rules(checkpoints)).unwrap()
        }

        const WRONG: FixedHash = FixedHash::new([7u8; 32]);

        #[test]
        fn a_chain_matching_its_checkpoints_is_kept() {
            let (db, hashes) = chain();
            assert_eq!(
                rewind_height(&db, vec![checkpoint(2, hashes[2]), checkpoint(4, hashes[4])]),
                None
            );
            // Checkpoints above the header tip are not looked at
            assert_eq!(
                rewind_height(&db, vec![checkpoint(2, hashes[2]), checkpoint(9, WRONG)]),
                None
            );
            // Nor are any on a network without them
            assert_eq!(rewind_height(&db, vec![]), None);
        }

        #[test]
        fn a_chain_is_rewound_to_the_last_checkpoint_it_matches() {
            let (db, hashes) = chain();
            assert_eq!(
                rewind_height(&db, vec![checkpoint(2, hashes[2]), checkpoint(4, WRONG)]),
                Some(2)
            );
            assert_eq!(
                rewind_height(&db, vec![checkpoint(2, WRONG), checkpoint(4, WRONG)]),
                Some(0)
            );
            // Found by bisection over many checkpoints
            let checkpoints = (1u64..=5)
                .zip(hashes.iter().skip(1))
                .map(|(h, hash)| checkpoint(h, if h < 4 { *hash } else { WRONG }))
                .collect();
            assert_eq!(rewind_height(&db, checkpoints), Some(3));
        }

        #[test]
        fn a_chain_with_a_target_over_the_cap_above_the_last_checkpoint_is_rewound_to_it() {
            let db = create_new_blockchain();
            let max = rules(vec![])
                .consensus_constants(3)
                .max_pow_difficulty(PowAlgorithm::Sha3x);
            assert!(
                max < Difficulty::from_u64(2).unwrap(),
                "the test needs a block over the LocalNet cap"
            );
            create_main_chain(&db, block_specs!(["A->GB"], ["B->A"], ["C->B"], ["D->C"], ["E->D"]));
            // Store block C as an older release would have accepted it, with a target over the cap
            {
                let write = db.db_write_access().unwrap();
                let mut accum = write
                    .fetch_chain_header_by_height(3)
                    .unwrap()
                    .accumulated_data()
                    .clone();
                accum.target_difficulty = Difficulty::from_u64(2).unwrap();
                let last = write.fetch_chain_header_by_height(5).unwrap();
                write.update_accumulated_difficulty(3, accum, last, false).unwrap();
            }
            let hash = |h| db.fetch_header(h).unwrap().unwrap().hash();

            assert_eq!(rewind_height(&db, vec![checkpoint(1, hash(1))]), Some(1));
            // A checkpoint above the block covers it
            assert_eq!(rewind_height(&db, vec![checkpoint(4, hash(4))]), None);
        }

        /// A chain stored by a release without the checkpoints is rewound when the database is reopened with them,
        /// headers and blocks alike, and the blocks removed cannot come back through the orphan pool, which this
        /// store keeps across restarts (`cleanup_orphans_at_startup` is off)
        #[test]
        fn a_stored_chain_is_rewound_at_startup_and_stays_rewound() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            let (hashes, next_block) = {
                let db = create_custom_blockchain_at_path(&path, rules(vec![]), false);
                let (_, chain) =
                    create_main_chain(&db, block_specs!(["A->GB"], ["B->A"], ["C->B"], ["D->C"], ["E->D"]));
                let (_, next) = create_chained_blocks(&db, block_specs!(["F->GB"]), chain["E"].clone());
                let hashes: Vec<_> = (0..=5).map(|h| db.fetch_header(h).unwrap().unwrap().hash()).collect();
                (hashes, next["F"].clone())
            };

            let db = create_custom_blockchain_at_path(
                &path,
                rules(vec![checkpoint(2, hashes[2]), checkpoint(4, WRONG)]),
                true,
            );
            assert_eq!(db.fetch_last_header().unwrap().height, 2);
            assert_eq!(db.get_height().unwrap(), 2);

            // F extends the removed blocks C, D and E, which are held as orphans. The fork is cut at D, the first block
            // that misses a checkpoint, and dropped from there; C breaks no rule and is taken.
            db.add_block(next_block.to_arc_block()).unwrap();
            assert_eq!(db.get_height().unwrap(), 3);
            assert_eq!(db.fetch_tip_header().unwrap().hash(), &hashes[3]);
            for hash in [hashes[4], hashes[5], next_block.hash().to_owned()] {
                assert!(!db.chain_block_or_orphan_block_exists(hash).unwrap());
            }
        }
    }

    mod get_orphan_link_main_chain {
        use super::*;

        #[tokio::test]
        async fn it_gets_a_simple_link_to_genesis() {
            let db = create_new_blockchain();
            let genesis = db
                .fetch_block(0, true)
                .unwrap()
                .try_into_chain_block()
                .map(Arc::new)
                .unwrap();
            let (_, chain) =
                create_orphan_chain(&db, &[("A->GB", 1, 120), ("B->A", 1, 120), ("C->B", 1, 120)], genesis);
            let access = db.db_read_access().unwrap();
            let orphan_chain = get_orphan_link_main_chain(&*access, chain.get("C").unwrap().hash()).unwrap();
            assert_eq!(orphan_chain[2].hash(), chain.get("C").unwrap().hash());
            assert_eq!(orphan_chain[1].hash(), chain.get("B").unwrap().hash());
            assert_eq!(orphan_chain[0].hash(), chain.get("A").unwrap().hash());
            assert_eq!(orphan_chain.len(), 3);
        }

        #[tokio::test]
        async fn it_selects_a_large_reorg_chain() {
            let db = create_new_blockchain();
            // Main chain
            let (_, mainchain) = create_main_chain(&db, &[
                ("A->GB", 1, 120),
                ("B->A", 1, 120),
                ("C->B", 1, 120),
                ("D->C", 1, 120),
            ]);
            // Create reorg chain
            let fork_root = mainchain.get("B").unwrap().clone();
            let (_, reorg_chain) = create_orphan_chain(
                &db,
                &[
                    ("C2->GB", 2, 120),
                    ("D2->C2", 1, 120),
                    ("E2->D2", 1, 120),
                    ("F2->E2", 1, 120),
                ],
                fork_root,
            );
            let access = db.db_read_access().unwrap();
            let orphan_chain = get_orphan_link_main_chain(&*access, reorg_chain.get("F2").unwrap().hash()).unwrap();

            assert_eq!(orphan_chain[3].hash(), reorg_chain.get("F2").unwrap().hash());
            assert_eq!(orphan_chain[2].hash(), reorg_chain.get("E2").unwrap().hash());
            assert_eq!(orphan_chain[1].hash(), reorg_chain.get("D2").unwrap().hash());
            assert_eq!(orphan_chain[0].hash(), reorg_chain.get("C2").unwrap().hash());
            assert_eq!(orphan_chain.len(), 4);
        }

        #[test]
        fn it_errors_if_orphan_not_exist() {
            let db = create_new_blockchain();
            let access = db.db_read_access().unwrap();
            let err = get_orphan_link_main_chain(&*access, &FixedHash::zero()).unwrap_err();
            assert!(matches!(err, ChainStorageError::InvalidOperation(_)));
        }
    }

    /// `fork_height` is the one thing keeping the orphan path's chain dependent checks honest: it says how far down
    /// the candidate's chain and the chain in the database are the same chain, and everything the database recorded
    /// above it has to be ignored. Overstating it is expensive: this path writes headers that fail validation to the
    /// bad block list, which keeps rejecting them for as long as the list holds them.
    mod fork_height {
        use std::sync::Mutex;

        use super::*;
        use crate::{
            proof_of_work::AdjustedTarget,
            validation::{HeaderChainContext, ValidatedHeader},
        };

        /// A block that extends the tip agrees with the database all the way down to its parent.
        #[tokio::test]
        async fn it_reports_the_parent_height_for_a_block_that_extends_the_tip() {
            let db = create_new_blockchain();
            let (_, main_chain) = create_main_chain(&db, &[("A->GB", 1, 120), ("B->A", 1, 120)]);
            let tip = main_chain.get("B").unwrap().clone();
            let (_, next) = create_chained_blocks(&db, &[("C->GB", 1, 120)], tip);
            let candidate = next.get("C").unwrap().clone();

            let access = db.db_write_access().unwrap();
            let (_, fork_height) = get_vm_key_for_candidate_header(&*access, candidate.header().clone()).unwrap();
            assert_eq!(candidate.height(), 3);
            assert_eq!(fork_height, 2);
        }

        /// An orphan that forks below the tip agrees with the database only up to its fork point, however long the
        /// orphan chain above it grows.
        #[tokio::test]
        async fn it_reports_the_fork_point_for_an_orphan_that_forks_below_the_tip() {
            let db = create_new_blockchain();
            let (_, main_chain) = create_main_chain(&db, &[("A->GB", 1, 120), ("B->A", 1, 120), ("C->B", 1, 120)]);
            let fork_root = main_chain.get("A").unwrap().clone();
            let (_, orphan_chain) = create_chained_blocks(&db, &[("B2->GB", 1, 120), ("C2->B2", 1, 120)], fork_root);

            let validator = MockValidator::new(true);
            let mut access = db.db_write_access().unwrap();
            for name in ["B2", "C2"] {
                let block = orphan_chain.get(name).unwrap().clone();
                insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                    .unwrap();
            }

            let orphan_tip = orphan_chain.get("C2").unwrap().clone();
            assert_eq!(orphan_tip.height(), 3);
            let (_, fork_height) = get_vm_key_for_candidate_header(&*access, orphan_tip.header().clone()).unwrap();
            assert_eq!(fork_height, 1, "the orphan forks at A, not at its own parent");
        }

        /// The walk only ends where it meets the main chain, so a candidate whose ancestry is not held fails
        #[tokio::test]
        async fn it_fails_when_an_ancestor_is_not_held() {
            let db = create_new_blockchain();
            create_main_chain(&db, &[("A->GB", 1, 120), ("B->A", 1, 120)]);

            let mut header = BlockHeader::new(0);
            header.height = 3;
            header.prev_hash = FixedHash::from([7u8; 32]);

            let access = db.db_write_access().unwrap();
            let err = get_vm_key_for_candidate_header(&*access, header).unwrap_err();
            assert!(matches!(err, ChainStorageError::ValueNotFound { .. }), "{err:?}");
        }

        /// Captures the height a `HeaderChainContext` reports for a given Monero seed, so that a test can see what
        /// the orphan path actually handed to header validation.
        #[derive(Clone)]
        struct ContextSpy {
            seed: Vec<u8>,
            observed: Arc<Mutex<Vec<u64>>>,
        }

        impl ContextSpy {
            fn new(seed: Vec<u8>) -> Self {
                Self {
                    seed,
                    observed: Arc::new(Mutex::new(Vec::new())),
                }
            }

            fn observed(&self) -> Vec<u64> {
                self.observed.lock().unwrap().clone()
            }
        }

        impl<B: BlockchainBackend> HeaderChainLinkedValidator<B> for ContextSpy {
            fn validate(
                &self,
                db: &B,
                header: &BlockHeader,
                _: &BlockHeader,
                _: &[EpochTime],
                _: Option<AdjustedTarget>,
                chain_context: HeaderChainContext<'_>,
            ) -> Result<ValidatedHeader, ValidationError> {
                self.observed
                    .lock()
                    .unwrap()
                    .push(chain_context.monero_seed_first_seen_height(db, &self.seed)?);
                // Same as `MockValidator`: this assumes the consensus rules are the test rules.
                let difficulty_calculator = DifficultyCalculator::new(create_consensus_rules(), Default::default());
                let achieved_target = difficulty_calculator.check_achieved_and_target_difficulty(db, header)?;
                Ok(ValidatedHeader {
                    achieved_target,
                    monero_seed: None,
                })
            }
        }

        /// The regression this plumbing exists for: a seed the main chain first used *above* where an orphan forks
        /// is not that orphan's seed, so the seed age rule must not be able to see it. If it could, a legitimate
        /// fork would be rejected and - on this path - blacklisted forever.
        #[tokio::test]
        async fn an_orphan_cannot_see_a_seed_the_main_chain_first_used_above_the_fork_point() {
            let db = create_new_blockchain();
            let (_, main_chain) = create_main_chain(&db, &[("A->GB", 1, 120), ("B->A", 1, 120), ("C->B", 1, 120)]);

            // The main chain used this seed at height 2. Written straight to the index because that index, not the
            // block that filled it, is what the rule reads.
            let seed = vec![7u8; 32];
            {
                let mut txn = DbTransaction::new();
                txn.insert_monero_seed_height(seed.clone(), 2);
                let mut db_write = db.db_write_access().unwrap();
                db_write.write(txn).unwrap();
            }

            // The orphan forks at height 1, below that use of the seed.
            let fork_root = main_chain.get("A").unwrap().clone();
            let (_, orphan_chain) = create_chained_blocks(&db, &[("B2->GB", 1, 120), ("C2->B2", 1, 120)], fork_root);

            let spy = ContextSpy::new(seed.clone());
            let mut access = db.db_write_access().unwrap();
            for name in ["B2", "C2"] {
                let block = orphan_chain.get(name).unwrap().clone();
                insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &spy, &db.consensus_manager)
                    .unwrap();
            }

            let observed = spy.observed();
            assert!(!observed.is_empty(), "the orphan path must have validated a header");
            assert!(
                observed.iter().all(|height| *height == 0),
                "the orphan must not be able to see the main chain's seed, saw {observed:?}"
            );
            // The counterfactual: the index really does hold it, so a context that trusted the database outright
            // would have measured this orphan's headers against height 2.
            assert_eq!(access.fetch_monero_seed_first_seen_height(&seed).unwrap(), 2);
        }
    }

    mod insert_orphan_and_find_new_tips {
        use super::*;
        use crate::{
            proof_of_work::AdjustedTarget,
            test_helpers::create_chain_header,
            validation::{HeaderChainContext, ValidatedHeader, helpers::check_header_timestamp_greater_than_median},
        };

        /// A validator that fails every header, so that a test can see what the orphan path does with the verdict.
        struct AlwaysFails {
            /// Builds the verdict every header fails with.
            error: fn() -> ValidationError,
        }

        impl<B: BlockchainBackend> HeaderChainLinkedValidator<B> for AlwaysFails {
            fn validate(
                &self,
                _: &B,
                _: &BlockHeader,
                _: &BlockHeader,
                _: &[EpochTime],
                _: Option<AdjustedTarget>,
                _: HeaderChainContext<'_>,
            ) -> Result<ValidatedHeader, ValidationError> {
                Err((self.error)())
            }
        }

        fn orphan_of_genesis(db: &BlockchainDatabase<TempDatabase>) -> Arc<ChainBlock> {
            let genesis_block = db
                .fetch_block(0, true)
                .unwrap()
                .try_into_chain_block()
                .map(Arc::new)
                .unwrap();
            let (_, chain) = create_chained_blocks(db, &[("A->GB", 1u64, 120u64)], genesis_block);
            chain.get("A").unwrap().clone()
        }

        /// The seed age rule is measured against the chain a header is on, so the same header can be stale on one
        /// chain and fine on another. This path writes failed headers to the bad block list, which is consulted by
        /// `check_not_bad_block` on every later attempt, so a verdict that belongs to a chain rather than to the
        /// header must not be recorded there. `BlockHeaderSyncValidator` already behaves this way.
        #[tokio::test]
        async fn it_does_not_blacklist_a_seed_age_failure() {
            let db = create_new_blockchain();
            let block = orphan_of_genesis(&db);
            let mut access = db.db_write_access().unwrap();

            let err = insert_orphan_and_find_new_tips(
                &mut *access,
                block.to_arc_block(),
                &AlwaysFails {
                    error: || ValidationError::BlockHeaderError(BlockHeaderValidationError::OldSeedHash),
                },
                &db.consensus_manager,
            )
            .unwrap_err();
            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::BlockHeaderError(BlockHeaderValidationError::OldSeedHash)
                }),
                "expected the seed age failure to be returned, got {err:?}"
            );

            let (is_bad_block, reason) = access.bad_block_exists(*block.hash()).unwrap();
            assert!(!is_bad_block, "a seed age failure must not be blacklisted: {reason}");
        }

        /// The control for the test above: a verdict about the header alone is still recorded, so the assertion
        /// there is about `OldSeedHash` and not about this path having stopped blacklisting altogether.
        #[tokio::test]
        async fn it_still_blacklists_a_failure_that_is_about_the_header_alone() {
            let db = create_new_blockchain();
            let block = orphan_of_genesis(&db);
            let mut access = db.db_write_access().unwrap();

            insert_orphan_and_find_new_tips(
                &mut *access,
                block.to_arc_block(),
                &AlwaysFails {
                    error: || ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidNonce),
                },
                &db.consensus_manager,
            )
            .unwrap_err();

            let (is_bad_block, _) = access.bad_block_exists(*block.hash()).unwrap();
            assert!(
                is_bad_block,
                "an invalid nonce is the header's own fault and must be blacklisted"
            );
        }

        /// A RandomX VM that could not be built (for example a failed cache allocation) is a local failure, so the
        /// header must not be recorded as bad.
        #[tokio::test]
        async fn it_does_not_blacklist_a_randomx_vm_build_failure() {
            let db = create_new_blockchain();
            let block = orphan_of_genesis(&db);
            let mut access = db.db_write_access().unwrap();

            let err = insert_orphan_and_find_new_tips(
                &mut *access,
                block.to_arc_block(),
                &AlwaysFails {
                    error: || {
                        ValidationError::MergeMineError(MergeMineError::RandomXVMFactoryError(
                            RandomXVMFactoryError::PoisonedLockError,
                        ))
                    },
                },
                &db.consensus_manager,
            )
            .unwrap_err();
            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::MergeMineError(MergeMineError::RandomXVMFactoryError(_))
                }),
                "expected the RandomX VM build failure to be returned, got {err:?}"
            );

            let (is_bad_block, reason) = access.bad_block_exists(*block.hash()).unwrap();
            assert!(
                !is_bad_block,
                "a RandomX VM build failure must not be blacklisted: {reason}"
            );
        }

        #[tokio::test]
        async fn it_inserts_new_block_in_orphan_db_as_tip() {
            let db = create_new_blockchain();
            let validator = MockValidator::new(true);
            let genesis_block = db
                .fetch_block(0, true)
                .unwrap()
                .try_into_chain_block()
                .map(Arc::new)
                .unwrap();
            let (_, chain) = create_chained_blocks(&db, &[("A->GB", 1u64, 120u64)], genesis_block);
            let block = chain.get("A").unwrap().clone();
            let mut access = db.db_write_access().unwrap();
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();

            let maybe_block = access.fetch_orphan_chain_tip_by_hash(block.hash()).unwrap();
            assert_eq!(maybe_block.unwrap().header(), block.header());
        }

        #[tokio::test]
        async fn it_inserts_true_orphan_chain() {
            let db = create_new_blockchain();
            let validator = MockValidator::new(true);
            let (_, main_chain) = create_main_chain(&db, &[("A->GB", 1, 120), ("B->A", 1, 120)]);

            let block_b = main_chain.get("B").unwrap().clone();
            let (_, orphan_chain) = create_chained_blocks(
                &db,
                &[("C2->GB", 1, 120), ("D2->C2", 1, 120), ("E2->D2", 1, 120)],
                block_b,
            );
            let mut access = db.db_write_access().unwrap();

            let block_d2 = orphan_chain.get("D2").unwrap().clone();
            insert_orphan_and_find_new_tips(&mut *access, block_d2.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();

            let block_e2 = orphan_chain.get("E2").unwrap().clone();
            insert_orphan_and_find_new_tips(&mut *access, block_e2.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();

            let maybe_block = access.fetch_orphan_children_of(*block_d2.hash()).unwrap();
            assert_eq!(maybe_block[0], *block_e2.to_arc_block());
        }

        #[tokio::test]
        async fn it_correctly_handles_duplicate_blocks() {
            let db = create_new_blockchain();
            let validator = MockValidator::new(true);
            let (_, main_chain) = create_main_chain(&db, &[("A->GB", 1, 120)]);

            let fork_root = main_chain.get("A").unwrap().clone();
            let (_, orphan_chain) = create_chained_blocks(&db, &[("B2->GB", 1, 120)], fork_root);
            let mut access = db.db_write_access().unwrap();

            let block = orphan_chain.get("B2").unwrap().clone();
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();
            let fork_tip = access.fetch_orphan_chain_tip_by_hash(block.hash()).unwrap().unwrap();
            assert_eq!(fork_tip, block.to_chain_header());
            assert_eq!(fork_tip.accumulated_data().total_accumulated_difficulty, 3.into());
            let strongest_tips = access.fetch_strongest_orphan_chain_tips().unwrap().len();
            assert_eq!(strongest_tips, 1);

            // Insert again (block was received more than once), no new tips
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();
            let strongest_tips = access.fetch_strongest_orphan_chain_tips().unwrap().len();
            assert_eq!(strongest_tips, 1);
        }

        #[ignore]
        #[tokio::test]
        async fn it_correctly_detects_strongest_orphan_tips() {
            let db = create_new_blockchain();
            let validator = MockValidator::new(true);
            let (_, main_chain) = create_main_chain(&db, &[
                ("A->GB", 1, 120),
                ("B->A", 2, 120),
                ("C->B", 1, 120),
                ("D->C", 1, 120),
                ("E->D", 1, 120),
                ("F->E", 1, 120),
                ("G->F", 1, 120),
            ]);

            // Fork 1 (with 3 blocks)
            let fork_root_1 = main_chain.get("A").unwrap().clone();

            let (_, orphan_chain_1) = create_chained_blocks(
                &db,
                &[("B2->GB", 1, 120), ("C2->B2", 1, 120), ("D2->C2", 1, 120)],
                fork_root_1,
            );

            // Fork 2 (with 1 block)
            let fork_root_2 = main_chain.get("GB").unwrap().clone();
            let (_, orphan_chain_2) = create_chained_blocks(&db, &[("B3->GB", 1, 120)], fork_root_2);

            // Fork 3 (with 1 block)
            let fork_root_3 = main_chain.get("B").unwrap().clone();
            let (_, orphan_chain_3) = create_chained_blocks(&db, &[("B4->GB", 1, 120)], fork_root_3);

            // Add blocks to db
            let mut access = db.db_write_access().unwrap();

            // Fork 1 (add 3 blocks)
            let block = orphan_chain_1.get("B2").unwrap().clone();
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();
            let block = orphan_chain_1.get("C2").unwrap().clone();
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();
            let block = orphan_chain_1.get("D2").unwrap().clone();
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();
            let fork_tip_1 = access.fetch_orphan_chain_tip_by_hash(block.hash()).unwrap().unwrap();

            assert_eq!(fork_tip_1, block.to_chain_header());
            assert_eq!(fork_tip_1.accumulated_data().total_accumulated_difficulty, 5.into());

            // Fork 2 (add 1 block)
            let block = orphan_chain_2.get("B3").unwrap().clone();
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();
            let fork_tip_2 = access.fetch_orphan_chain_tip_by_hash(block.hash()).unwrap().unwrap();

            assert_eq!(fork_tip_2, block.to_chain_header());
            assert_eq!(fork_tip_2.accumulated_data().total_accumulated_difficulty, 2.into());

            // Fork 3 (add 1 block)
            let block = orphan_chain_3.get("B4").unwrap().clone();
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();
            let fork_tip_3 = access.fetch_orphan_chain_tip_by_hash(block.hash()).unwrap().unwrap();

            assert_eq!(fork_tip_3, block.to_chain_header());
            assert_eq!(fork_tip_3.accumulated_data().total_accumulated_difficulty, 5.into());

            assert_ne!(fork_tip_1, fork_tip_2);
            assert_ne!(fork_tip_1, fork_tip_3);

            // Test get strongest chain tips
            let strongest_tips = access.fetch_strongest_orphan_chain_tips().unwrap();
            assert_eq!(strongest_tips.len(), 2);
            let mut found_tip_1 = false;
            let mut found_tip_3 = false;
            for tip in &strongest_tips {
                if tip == &fork_tip_1 {
                    found_tip_1 = true;
                }
                if tip == &fork_tip_3 {
                    found_tip_3 = true;
                }
            }
            assert!(found_tip_1 && found_tip_3);

            // Insert again (block was received more than once), no new tips
            insert_orphan_and_find_new_tips(&mut *access, block.to_arc_block(), &validator, &db.consensus_manager)
                .unwrap();
            let strongest_tips = access.fetch_strongest_orphan_chain_tips().unwrap();
            assert_eq!(strongest_tips.len(), 2);
        }

        /// A fork delivered one block at a time grows past the local tip, so the ancestry walk of its newest block
        /// passes heights the main chain does not have yet.
        #[tokio::test]
        async fn it_accepts_a_fork_that_grows_past_the_tip_one_block_at_a_time() {
            let db = create_new_blockchain();
            let validator = MockValidator::new(true);
            let (_, main_chain) = create_main_chain(&db, block_specs!(["1a->GB"], ["2a->1a"], ["3a->2a"]));
            let fork_root = main_chain.get("1a").unwrap().clone();
            let (names, fork) = create_chained_blocks(
                &db,
                block_specs!(["2b->GB"], ["3b->2b"], ["4b->3b"], ["5b->4b"], ["6b->5b"]),
                fork_root,
            );

            let mut access = db.db_write_access().unwrap();
            for name in &names {
                let block = fork.get(name).unwrap().clone();
                let stored = insert_orphan_and_find_new_tips(
                    &mut *access,
                    block.to_arc_block(),
                    &validator,
                    &db.consensus_manager,
                )
                .unwrap();
                assert!(stored, "{name} must be stored");
                assert!(access.contains(&DbKey::OrphanBlock(*block.hash())).unwrap());
            }

            let fork_tip = fork.get("6b").unwrap().clone();
            assert_eq!(fork_tip.height(), 6);
            let tip = access.fetch_orphan_chain_tip_by_hash(fork_tip.hash()).unwrap();
            assert_eq!(tip.unwrap().header(), fork_tip.header());
        }

        /// Builds a main chain of `len` headers on top of genesis, with no block bodies.
        fn add_main_chain_headers(db: &BlockchainDatabase<TempDatabase>, len: u64) -> Vec<ChainHeader> {
            let mut headers = vec![db.fetch_chain_header(0).unwrap()];
            for _ in 0..len {
                let prev = headers.last().unwrap();
                let mut header = BlockHeader::from_previous(prev.header());
                header.timestamp = prev.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
                // The MMR size indexes need a unique key per header
                header.kernel_mmr_size += 1;
                header.output_smt_size += 1;
                headers.push(create_chain_header(header, prev.accumulated_data()));
            }
            db.insert_valid_headers(headers[1..].to_vec()).unwrap();
            set_best_block_to_last_header(db);
            headers
        }

        /// Makes the stored headers the main chain. Without this they sit above the best block and a fork built on
        /// them is held unlinked.
        fn set_best_block_to_last_header(db: &BlockchainDatabase<TempDatabase>) {
            let access = db.db_read_access().unwrap();
            let previous_best = *access.fetch_chain_metadata().unwrap().best_block_hash();
            let last = access.fetch_last_chain_header().unwrap();
            drop(access);
            let mut txn = DbTransaction::new();
            txn.set_best_block(
                last.height(),
                *last.hash(),
                last.accumulated_data().total_accumulated_difficulty,
                previous_best,
                last.timestamp(),
            );
            db.write(txn).unwrap();
        }

        /// The same, on a chain long enough that the fork crosses a RandomX VM key band boundary (2112) above the
        /// tip, so later blocks take their VM key from height 2048 while the walk still passes heights above the tip.
        #[tokio::test]
        async fn it_accepts_a_fork_that_grows_past_the_tip_across_a_vm_key_band_boundary() {
            let db = create_new_blockchain();
            let validator = MockValidator::new(true);
            let tip_height = 2105;
            let main_chain = add_main_chain_headers(&db, tip_height);
            assert_eq!(tari_rx_vm_key_height(tip_height + 10), 2048);

            let mut access = db.db_write_access().unwrap();
            let mut parent = main_chain[2100].header().clone();
            while parent.height < tip_height + 10 {
                let mut header = BlockHeader::from_previous(&parent);
                header.timestamp = parent.timestamp.checked_add(EpochTime::from(120)).unwrap();
                // Keeps the fork's hashes apart from the main chain's at the same heights
                header.nonce = 1;
                let block = Arc::new(header.clone().into_builder().build());
                let stored =
                    insert_orphan_and_find_new_tips(&mut *access, block, &validator, &db.consensus_manager).unwrap();
                assert!(stored, "block at height {} must be stored", header.height);
                assert!(access.contains(&DbKey::OrphanBlock(header.hash())).unwrap());
                parent = header;
            }

            let tip = access.fetch_orphan_chain_tip_by_hash(&parent.hash()).unwrap();
            assert_eq!(tip.unwrap().header(), &parent);
        }

        /// Records the Tari RandomX VM key header validation is given for each height, on top of the mock validator
        #[derive(Clone, Default)]
        struct VmKeySpy(Arc<sync::Mutex<Vec<(u64, FixedHash)>>>);

        impl<B: BlockchainBackend> HeaderChainLinkedValidator<B> for VmKeySpy {
            fn validate(
                &self,
                db: &B,
                header: &BlockHeader,
                prev_header: &BlockHeader,
                prev_timestamps: &[EpochTime],
                target: Option<AdjustedTarget>,
                chain_context: HeaderChainContext<'_>,
            ) -> Result<ValidatedHeader, ValidationError> {
                self.0.lock().unwrap().push((header.height, chain_context.vm_key()));
                MockValidator::new(true).validate(db, header, prev_header, prev_timestamps, target, chain_context)
            }
        }

        /// Main chain headers up to height 2105, and the headers of a fork from 2040 up to `fork_tip`, so the two
        /// chains hold different blocks at the VM key height 2048
        fn deep_fork(db: &BlockchainDatabase<TempDatabase>, fork_tip: u64) -> (Vec<ChainHeader>, Vec<BlockHeader>) {
            let main_chain = add_main_chain_headers(db, 2105);
            let mut fork = vec![];
            let mut parent = main_chain[2040].header().clone();
            while parent.height < fork_tip {
                let mut header = BlockHeader::from_previous(&parent);
                header.timestamp = parent.timestamp.checked_add(EpochTime::from(120)).unwrap();
                header.nonce = 1;
                fork.push(header.clone());
                parent = header;
            }
            assert_ne!(fork[7].hash(), *main_chain[2048].hash());
            (main_chain, fork)
        }

        /// A candidate on a fork below its VM key height takes the key from its own chain, and reports where the fork
        /// meets the main chain. The gossip prefilter resolves the same key, and none for an unknown ancestry.
        #[tokio::test]
        async fn a_deep_fork_takes_its_vm_key_from_its_own_chain() {
            let db = create_new_blockchain();
            let validator = MockValidator::new(true);
            let (_, fork) = deep_fork(&db, 2120);
            let fork_key = fork[7].hash();
            let candidate = BlockHeader::from_previous(fork.last().unwrap());
            assert_eq!(tari_rx_vm_key_height(candidate.height), 2048);
            {
                let mut access = db.db_write_access().unwrap();
                for header in &fork {
                    let block = Arc::new(header.clone().into_builder().build());
                    insert_orphan_and_find_new_tips(&mut *access, block, &validator, &db.consensus_manager).unwrap();
                }
                let (vm_key, fork_height) = get_vm_key_for_candidate_header(&*access, candidate.clone()).unwrap();
                assert_eq!(vm_key, fork_key);
                assert_eq!(fork_height, 2040);
            }

            assert_eq!(
                db.fetch_vm_key_for_held_ancestry(candidate.clone(), 0).unwrap(),
                CandidateVmKey::Held(fork_key)
            );
            let mut unknown = candidate;
            unknown.prev_hash = FixedHash::from([7u8; 32]);
            assert_eq!(
                db.fetch_vm_key_for_held_ancestry(unknown, 0).unwrap(),
                CandidateVmKey::UnknownAncestry
            );
        }

        /// Held orphans linked by the block that arrives last are validated with the VM key of their own chain
        #[tokio::test]
        async fn held_descendants_are_validated_with_the_vm_key_of_their_own_chain() {
            let db = create_new_blockchain();
            let validator = VmKeySpy::default();
            let (main_chain, fork) = deep_fork(&db, 2115);
            let mut access = db.db_write_access().unwrap();
            for header in fork.iter().rev() {
                let block = Arc::new(header.clone().into_builder().build());
                insert_orphan_and_find_new_tips(&mut *access, block, &validator, &db.consensus_manager).unwrap();
            }

            let keys = validator.0.lock().unwrap().clone();
            let key_at = |height| keys.iter().find(|(h, _)| *h == height).unwrap().1;
            assert_eq!(key_at(2112), *main_chain[0].hash());
            assert_eq!(key_at(2113), fork[7].hash());
            assert_eq!(key_at(2115), fork[7].hash());
            let tip = access
                .fetch_orphan_chain_tip_by_hash(&fork.last().unwrap().hash())
                .unwrap();
            assert!(tip.is_some());
        }

        /// Credits the header `cuckaroo` with Cuckaroo work and every other header with Sha3x work
        struct CreditsCuckaroo(FixedHash);

        impl<B: BlockchainBackend> HeaderChainLinkedValidator<B> for CreditsCuckaroo {
            fn validate(
                &self,
                _: &B,
                header: &BlockHeader,
                _: &BlockHeader,
                _: &[EpochTime],
                _: Option<AdjustedTarget>,
                _: HeaderChainContext<'_>,
            ) -> Result<ValidatedHeader, ValidationError> {
                let pow_algo = if header.hash() == self.0 {
                    PowAlgorithm::Cuckaroo
                } else {
                    PowAlgorithm::Sha3x
                };
                let difficulty = Difficulty::from_u64(10).unwrap();
                Ok(ValidatedHeader {
                    achieved_target: AchievedTargetDifficulty::try_construct(
                        pow_algo, difficulty, difficulty, difficulty,
                    )
                    .unwrap(),
                    monero_seed: None,
                })
            }
        }

        /// Held orphans are credited under the consensus constants of their own height, here the ones that count
        /// Cuckaroo work into the total from height 3
        #[tokio::test]
        async fn held_descendants_are_credited_under_the_constants_of_their_own_height() {
            let network = Network::LocalNet;
            let without_c29 = ConsensusConstantsBuilder::new(network)
                .with_consensus_constants(ConsensusConstants::esmeralda()[0].clone())
                .with_effective_from_height(0)
                .build();
            assert!(!without_c29.include_c29_accumulated_difficulty_into_total());
            let with_c29 = ConsensusConstantsBuilder::new(network)
                .with_effective_from_height(3)
                .build();
            assert!(with_c29.include_c29_accumulated_difficulty_into_total());
            let rules = BaseNodeConsensusManager::builder(network)
                .add_consensus_constants(without_c29)
                .add_consensus_constants(with_c29)
                .build()
                .unwrap();
            let db = crate::test_helpers::blockchain::create_custom_blockchain(rules.clone());
            let mut headers = vec![];
            let mut parent = db.fetch_chain_header(0).unwrap().header().clone();
            for _ in 0..3 {
                let mut header = BlockHeader::from_previous(&parent);
                header.timestamp = parent.timestamp.checked_add(EpochTime::from(120)).unwrap();
                headers.push(header.clone());
                parent = header;
            }
            let validator = CreditsCuckaroo(headers[0].hash());

            let mut access = db.db_write_access().unwrap();
            for header in headers.iter().rev() {
                let block = Arc::new(header.clone().into_builder().build());
                insert_orphan_and_find_new_tips(&mut *access, block, &validator, &rules).unwrap();
            }

            let tip = access
                .fetch_orphan_chain_tip_by_hash(&headers[2].hash())
                .unwrap()
                .unwrap();
            let accum = tip.accumulated_data();
            // Only X3 is at or above height 3, so only its total counts the Cuckaroo work: X1's 10 on top of
            // genesis' 1. The other algorithms' accumulated work is 1 except for Sha3x.
            let sha3x = U512::from(accum.accumulated_sha3x_difficulty.as_u128());
            assert_eq!(accum.total_accumulated_difficulty, sha3x * U512::from(11u64));
        }

        /// Checks only the median timestamp rule, on top of the mock validator.
        struct MedianTimestampValidator(MockValidator);

        impl<B: BlockchainBackend> HeaderChainLinkedValidator<B> for MedianTimestampValidator {
            fn validate(
                &self,
                db: &B,
                header: &BlockHeader,
                prev_header: &BlockHeader,
                prev_timestamps: &[EpochTime],
                target: Option<AdjustedTarget>,
                chain_context: HeaderChainContext<'_>,
            ) -> Result<ValidatedHeader, ValidationError> {
                check_header_timestamp_greater_than_median(header, prev_timestamps)?;
                self.0
                    .validate(db, header, prev_header, prev_timestamps, target, chain_context)
            }
        }

        /// Children that arrive before their parent are validated against the median of the 11 timestamps before
        /// each of them in height order.
        #[tokio::test]
        async fn it_keeps_valid_descendants_after_out_of_order_timestamps() {
            let db = create_new_blockchain();
            let validator = MedianTimestampValidator(MockValidator::new(true));
            let genesis = db.fetch_chain_header(0).unwrap();
            let genesis_ts = genesis.header().timestamp.as_u64();

            // A 120s main chain up to height 30, with height 20 1800s ahead of schedule
            let mut headers = vec![genesis];
            for height in 1..=30u64 {
                let prev = headers.last().unwrap();
                let mut header = BlockHeader::from_previous(prev.header());
                let offset = if height == 20 {
                    height * 120 + 1800
                } else {
                    height * 120
                };
                header.timestamp = EpochTime::from(genesis_ts + offset);
                // The MMR size indexes need a unique key per header
                header.kernel_mmr_size += 1;
                header.output_smt_size += 1;
                headers.push(create_chain_header(header, prev.accumulated_data()));
            }
            db.insert_valid_headers(headers[1..].to_vec()).unwrap();
            set_best_block_to_last_header(&db);

            // Heights 31, 32 and 33. The median before height 32 is 3120, so 3200 is valid there.
            let mut fork = vec![];
            let mut parent = headers[30].header().clone();
            for offset in [3720u64, 3200, 3960] {
                let mut header = BlockHeader::from_previous(&parent);
                header.timestamp = EpochTime::from(genesis_ts + offset);
                fork.push(header.clone());
                parent = header;
            }

            let mut access = db.db_write_access().unwrap();
            for header in fork.iter().rev() {
                let block = Arc::new(header.clone().into_builder().build());
                insert_orphan_and_find_new_tips(&mut *access, block, &validator, &db.consensus_manager).unwrap();
            }

            for header in &fork {
                assert!(
                    access.contains(&DbKey::OrphanBlock(header.hash())).unwrap(),
                    "orphan at height {} must be kept",
                    header.height
                );
            }
            let tip = access.fetch_orphan_chain_tip_by_hash(&fork[2].hash()).unwrap();
            assert_eq!(tip.unwrap().header(), &fork[2]);
        }

        /// A block whose parent is a header above the best block, and also a linked orphan that is no longer a tip,
        /// links through that orphan.
        #[tokio::test]
        async fn it_links_a_block_on_a_linked_orphan_above_the_best_block() {
            let db = create_new_blockchain();
            let validator = MockValidator::new(true);
            let mut headers = add_main_chain_headers(&db, 3);
            for _ in 0..3 {
                let prev = headers.last().unwrap();
                let mut header = BlockHeader::from_previous(prev.header());
                header.timestamp = prev.header().timestamp.checked_add(EpochTime::from(120)).unwrap();
                header.kernel_mmr_size += 1;
                header.output_smt_size += 1;
                headers.push(create_chain_header(header, prev.accumulated_data()));
            }
            db.insert_valid_headers(headers[4..].to_vec()).unwrap();
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), 3);

            let mut access = db.db_write_access().unwrap();
            for header in &headers[4..=5] {
                let block = Arc::new(header.header().clone().into_builder().build());
                assert!(
                    insert_orphan_and_find_new_tips(&mut *access, block, &validator, &db.consensus_manager).unwrap()
                );
            }
            let h4 = headers[4].hash();
            assert!(access.fetch_orphan_chain_block(*h4).unwrap().is_some());
            assert!(access.fetch_orphan_chain_tip_by_hash(h4).unwrap().is_none());

            let mut sibling = BlockHeader::from_previous(headers[4].header());
            sibling.timestamp = headers[4].header().timestamp.checked_add(EpochTime::from(60)).unwrap();
            sibling.nonce = 1;
            let block = Arc::new(sibling.clone().into_builder().build());
            assert!(insert_orphan_and_find_new_tips(&mut *access, block, &validator, &db.consensus_manager).unwrap());

            assert!(access.fetch_orphan_chain_block(sibling.hash()).unwrap().is_some());
            assert!(
                access
                    .fetch_orphan_chain_tip_by_hash(&sibling.hash())
                    .unwrap()
                    .is_some()
            );
        }
    }

    mod handle_possible_reorg {
        use super::*;

        /// A fork that is longer than the main chain but weaker is held as an orphan past the tip, then reorged to
        /// once it overtakes. Mixing Sha3x and RandomXT is what makes length and strength differ: the total
        /// accumulated difficulty is the product of the per-algorithm sums.
        #[tokio::test]
        async fn it_reorgs_to_a_fork_that_overtakes_only_after_growing_past_the_tip() {
            let mut test = TestHarness::setup();
            // The harness's own rules only permit Sha3x; the stock LocalNet rules permit every algorithm and carry
            // the production chain strength comparer (accumulated difficulty, then height, then per algorithm)
            test.consensus = crate::test_helpers::create_consensus_rules();
            let difficulty_calculator = DifficultyCalculator::new(test.consensus.clone(), Default::default());
            test.header_validator = Box::new(HeaderFullValidator::new(test.consensus.clone(), difficulty_calculator));
            let add_block = |block: Arc<Block>| {
                let mut access = test.db_write_access();
                handle_possible_reorg(
                    &mut *access,
                    &test.config,
                    &test.consensus,
                    &*test.post_orphan_body_validator,
                    &*test.header_validator,
                    test.consensus.chain_strength_comparer(),
                    block,
                )
                .map(|outcome| outcome.result)
            };

            // Sha3x 3 x RandomXT 2 = 6 at the tip (height 3)
            let (_, main_chain) = create_main_chain(
                &test.db,
                block_specs!(["1a->GB"], ["2a->1a", pow_algo: PowAlgorithm::RandomXT], ["3a->2a"]),
            );
            let fork_root = main_chain.get("1a").unwrap().clone();
            let (_, fork) = create_chained_blocks(
                &test.db,
                block_specs!(["2b->GB"], ["3b->2b"], ["4b->3b"], ["5b->4b"]),
                fork_root,
            );

            // 4b (one past the tip) is longer but weaker at 5 x 1
            for name in ["2b", "3b", "4b"] {
                let block = fork.get(name).unwrap().clone();
                add_block(block.to_arc_block()).unwrap().assert_orphaned();
            }
            // 5b (two past it) draws level at 6 x 1 and wins on height
            let block = fork.get("5b").unwrap().clone();
            add_block(block.to_arc_block()).unwrap().assert_reorg(4, 2);

            let tip = test.db.fetch_tip_header().unwrap();
            assert_eq!(tip.hash(), fork.get("5b").unwrap().hash());
        }

        #[ignore]
        #[tokio::test]
        async fn it_links_many_orphan_branches_to_main_chain() {
            let test = TestHarness::setup();
            let (_, main_chain) =
                create_main_chain(&test.db, block_specs!(["1a->GB"], ["2a->1a"], ["3a->2a"], ["4a->3a"]));
            let genesis = main_chain.get("GB").unwrap().clone();

            let fork_root = main_chain.get("1a").unwrap().clone();
            let (_, orphan_chain_b) = create_chained_blocks(
                &test.db,
                block_specs!(["2b->GB"], ["3b->2b"], ["4b->3b"], ["5b->4b"], ["6b->5b"]),
                fork_root,
            );

            // Add orphans out of height order
            for name in ["5b", "3b", "4b", "6b"] {
                let block = orphan_chain_b.get(name).unwrap();
                let result = test.handle_possible_reorg(block.to_arc_block()).unwrap();
                assert!(result.is_orphaned());
            }

            // Add chain c orphans branching from chain b
            let fork_root = orphan_chain_b.get("3b").unwrap().clone();
            let (_, orphan_chain_c) = create_chained_blocks(
                &test.db,
                block_specs!(["4c->GB"], ["5c->4c"], ["6c->5c"], ["7c->6c"]),
                fork_root,
            );

            for name in ["7c", "5c", "6c", "4c"] {
                let block = orphan_chain_c.get(name).unwrap();
                let result = test.handle_possible_reorg(block.to_arc_block()).unwrap();
                assert!(result.is_orphaned());
            }

            let fork_root = orphan_chain_c.get("6c").unwrap().clone();
            let (_, orphan_chain_d) = create_chained_blocks(
                &test.db,
                block_specs!(["7d->GB", difficulty: Difficulty::from_u64(10).unwrap()]),
                fork_root,
            );

            let block = orphan_chain_d.get("7d").unwrap();
            let result = test.handle_possible_reorg(block.to_arc_block()).unwrap();
            assert!(result.is_orphaned());

            // REORG
            // Now, connect the chain and check that 7d branch is the tip
            let block = orphan_chain_b.get("2b").unwrap();
            let result = test.handle_possible_reorg(block.to_arc_block()).unwrap();
            result.assert_reorg(6, 3);

            {
                // Check 2b was added
                let access = test.db_write_access();
                let block = orphan_chain_b.get("2b").unwrap().clone();
                assert!(access.contains(&DbKey::HeaderHash(*block.hash())).unwrap());

                // Check 7d is the tip
                let block = orphan_chain_d.get("7d").unwrap().clone();
                let tip = access.fetch_tip_header().unwrap();
                assert_eq!(tip.hash(), block.hash());
                let metadata = access.fetch_chain_metadata().unwrap();
                assert_eq!(metadata.best_block_hash(), block.hash());
                assert_eq!(metadata.best_block_height(), block.height());
                assert!(access.contains(&DbKey::HeaderHash(*block.hash())).unwrap());

                let mut all_blocks = main_chain
                    .into_iter()
                    .chain(orphan_chain_b)
                    .chain(orphan_chain_c)
                    .chain(orphan_chain_d)
                    .collect::<HashMap<_, _>>();
                all_blocks.insert("GB".to_string(), genesis);
                // Check the chain heights
                let expected_chain = ["GB", "1a", "2b", "3b", "4c", "5c", "6c", "7d"];
                for (height, name) in expected_chain.iter().enumerate() {
                    let expected_block = all_blocks.get(*name).unwrap();
                    unpack_enum!(
                        DbValue::HeaderHeight(found_block) =
                            access.fetch(&DbKey::HeaderHeight(height as u64)).unwrap().unwrap()
                    );
                    assert_eq!(*found_block, *expected_block.header());
                }
            }
        }

        #[ignore]
        #[tokio::test]
        async fn it_links_many_orphan_branches_to_main_chain_with_greater_reorg_than_median_timestamp_window() {
            let test = TestHarness::setup();
            // This test assumes a MTC of 11
            assert_eq!(test.consensus.consensus_constants(0).median_timestamp_count(), 11);
            let (_, main_chain) = create_main_chain(
                &test.db,
                block_specs!(
                    ["1a->GB"],
                    ["2a->1a"],
                    ["3a->2a"],
                    ["4a->3a"],
                    ["5a->4a"],
                    ["6a->5a"],
                    ["7a->6a"],
                    ["8a->7a"],
                    ["9a->8a"],
                    ["10a->9a"],
                    ["11a->10a"],
                    ["12a->11a"],
                    ["13a->12a"],
                ),
            );
            let genesis = main_chain.get("GB").unwrap().clone();
            let fork_root = main_chain.get("1a").unwrap().clone();
            let (_, orphan_chain_b) = create_chained_blocks(
                &test.db,
                block_specs!(
                    ["2b->GB"],
                    ["3b->2b"],
                    ["4b->3b"],
                    ["5b->4b"],
                    ["6b->5b"],
                    ["7b->6b"],
                    ["8b->7b"],
                    ["9b->8b"],
                    ["10b->9b"],
                    ["11b->10b"],
                    ["12b->11b", difficulty: Difficulty::from_u64(5).unwrap()]
                ),
                fork_root,
            );

            // Add orphans out of height order
            let mut unordered = vec!["3b", "4b", "5b", "6b", "7b", "8b", "9b", "10b", "11b", "12b"];
            unordered.shuffle(&mut rand::rng());
            for name in unordered {
                let block = orphan_chain_b.get(name).unwrap().clone();
                let result = test.handle_possible_reorg(block.to_arc_block()).unwrap();
                assert!(result.is_orphaned());
            }

            // Now, connect the chain and check that 12b branch is the tip
            let block = orphan_chain_b.get("2b").unwrap().clone();
            let result = test.handle_possible_reorg(block.to_arc_block()).unwrap();
            result.assert_reorg(11, 12);

            {
                // Check 2b was added
                let access = test.db_write_access();
                let block = orphan_chain_b.get("2b").unwrap().clone();
                assert!(access.contains(&DbKey::HeaderHash(*block.hash())).unwrap());

                // Check 12b is the tip
                let block = orphan_chain_b.get("12b").unwrap().clone();
                let tip = access.fetch_tip_header().unwrap();
                assert_eq!(tip.hash(), block.hash());
                let metadata = access.fetch_chain_metadata().unwrap();
                assert_eq!(metadata.best_block_hash(), block.hash());
                assert_eq!(metadata.best_block_height(), block.height());
                assert!(access.contains(&DbKey::HeaderHash(*block.hash())).unwrap());

                let mut all_blocks = main_chain.into_iter().chain(orphan_chain_b).collect::<HashMap<_, _>>();
                all_blocks.insert("GB".to_string(), genesis);
                // Check the chain heights
                let expected_chain = [
                    "GB", "1a", "2b", "3b", "4b", "5b", "6b", "7b", "8b", "9b", "10b", "11b", "12b",
                ];
                for (height, name) in expected_chain.iter().enumerate() {
                    let expected_block = all_blocks.get(*name).unwrap();
                    unpack_enum!(
                        DbValue::HeaderHeight(found_block) =
                            access.fetch(&DbKey::HeaderHeight(height as u64)).unwrap().unwrap()
                    );
                    assert_eq!(*found_block, *expected_block.header());
                }
            }
        }

        #[tokio::test]
        async fn it_errors_if_reorging_to_an_invalid_height() {
            let test = TestHarness::setup();
            let (_, main_chain) =
                create_main_chain(&test.db, block_specs!(["1a->GB"], ["2a->1a"], ["3a->2a"], ["4a->3a"]));

            let fork_root = main_chain.get("1a").unwrap().clone();
            let (_, orphan_chain_b) = create_chained_blocks(
                &test.db,
                block_specs!(["2b->GB", height: 10, difficulty: Difficulty::from_u64(10).unwrap()]),
                fork_root,
            );

            let block = orphan_chain_b.get("2b").unwrap().clone();
            let err = test.handle_possible_reorg(block.to_arc_block()).unwrap_err();
            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidHeight { .. })
                }),
                "{err:?}"
            );
        }

        /// A store whose header validator is the real one, with mock body validators
        fn create_store_with_full_header_validator() -> BlockchainDatabase<TempDatabase> {
            let rules = create_consensus_rules();
            let difficulty_calculator = DifficultyCalculator::new(rules.clone(), Default::default());
            let validators = Validators::new(
                MockValidator::new(true),
                HeaderFullValidator::new(rules.clone(), difficulty_calculator),
                MockValidator::new(true),
            );
            crate::test_helpers::blockchain::create_store_with_consensus_and_validators(rules, validators)
        }

        /// A held parent and a height whose VM key height is above the tip: the height is rejected before any VM key
        /// lookup, so the block is marked bad and the peer banned like any other wrong height
        #[tokio::test]
        async fn it_rejects_an_orphan_far_above_its_parent_as_invalid_height() {
            let db = create_store_with_full_header_validator();
            let (_, main_chain) = create_main_chain(&db, block_specs!(["1a->GB"], ["2a->1a"], ["3a->2a"]));
            let fork_root = main_chain.get("1a").unwrap().clone();

            assert_eq!(tari_rx_vm_key_height(3000), 2048);
            let (_, fork) = create_chained_blocks(
                &db,
                block_specs!(["2b->GB", height: 3000, difficulty: Difficulty::from_u64(10).unwrap()]),
                fork_root,
            );
            let block = fork.get("2b").unwrap().to_arc_block();
            let err = db.add_block(block.clone()).unwrap_err();
            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidHeight {
                        expected: 2,
                        actual: 3000,
                    })
                }),
                "{err:?}"
            );
            assert_eq!(err.get_ban_reason().map(|r| r.ban_duration), Some(BanPeriod::Long));
            assert!(db.bad_block_exists(block.hash()).unwrap().0);

            let err = db.add_block(block).unwrap_err();
            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::BadBlockFound { .. }
                }),
                "{err:?}"
            );
        }

        /// Held orphans whose parent arrives late and is invalid are deleted with it; only the parent is marked bad
        #[tokio::test]
        async fn an_invalid_parent_arriving_late_deletes_its_held_descendants() {
            let db = create_store_with_full_header_validator();
            let (_, main_chain) = create_main_chain(&db, block_specs!(["1a->GB"], ["2a->1a"], ["3a->2a"]));
            let fork_root = main_chain.get("1a").unwrap().clone();

            let (_, fork) = create_chained_blocks(
                &db,
                block_specs!(["P->GB", height: 10], ["C->P", height: 11], ["D->C", height: 12]),
                fork_root,
            );
            let block_p = fork.get("P").unwrap().to_arc_block();
            let block_c = fork.get("C").unwrap().to_arc_block();
            let block_d = fork.get("D").unwrap().to_arc_block();

            db.add_block(block_c.clone()).unwrap().result.assert_orphaned();
            db.add_block(block_d.clone()).unwrap().result.assert_orphaned();
            assert!(db.fetch_orphan(block_c.hash()).is_ok());
            assert!(db.fetch_orphan(block_d.hash()).is_ok());

            let err = db.add_block(block_p.clone()).unwrap_err();
            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidHeight {
                        expected: 2,
                        actual: 10,
                    })
                }),
                "{err:?}"
            );
            assert!(db.bad_block_exists(block_p.hash()).unwrap().0);

            assert!(db.fetch_orphan(block_c.hash()).is_err());
            assert!(db.fetch_orphan(block_d.hash()).is_err());
            let access = db.db_read_access().unwrap();
            assert!(access.fetch_orphan_children_of(block_p.hash()).unwrap().is_empty());
            assert!(
                access
                    .fetch_orphan_chain_tip_by_hash(&block_c.hash())
                    .unwrap()
                    .is_none()
            );
            assert!(
                access
                    .fetch_orphan_chain_tip_by_hash(&block_d.hash())
                    .unwrap()
                    .is_none()
            );
        }

        #[tokio::test]
        async fn it_rejects_an_orphan_whose_kernel_mmr_size_does_not_grow() {
            let rules = create_consensus_rules();
            let difficulty_calculator = DifficultyCalculator::new(rules.clone(), Default::default());
            let validators = Validators::new(
                MockValidator::new(true),
                HeaderFullValidator::new(rules.clone(), difficulty_calculator),
                MockValidator::new(true),
            );
            let db = crate::test_helpers::blockchain::create_store_with_consensus_and_validators(rules, validators);
            let (_, main_chain) = create_main_chain(&db, block_specs!(["1a->GB"], ["2a->1a"]));

            let fork_root = main_chain.get("1a").unwrap().clone();
            let (_, fork) = create_chained_blocks(&db, block_specs!(["2b->GB"]), fork_root.clone());
            let mut block = fork.get("2b").unwrap().block().clone();
            block.header.kernel_mmr_size = fork_root.header().kernel_mmr_size;
            let hash = block.hash();

            let err = db.add_block(Arc::new(block)).unwrap_err();
            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::BlockHeaderError(
                        BlockHeaderValidationError::KernelMmrSizeNotIncreasing { .. }
                    )
                }),
                "{err:?}"
            );
            assert!(
                !db.db_read_access()
                    .unwrap()
                    .contains(&DbKey::OrphanBlock(hash))
                    .unwrap()
            );
        }

        #[tokio::test]
        async fn it_allows_orphan_blocks_with_any_height() {
            let test = TestHarness::setup();
            let (_, main_chain) = create_main_chain(
                &test.db,
                block_specs!(["1a->GB", difficulty: Difficulty::from_u64(2).unwrap()]),
            );

            let fork_root = main_chain.get("GB").unwrap().clone();
            let (_, orphan_chain_b) = create_orphan_chain(&test.db, block_specs!(["1b->GB", height: 10]), fork_root);

            let block = orphan_chain_b.get("1b").unwrap().clone();
            test.handle_possible_reorg(block.to_arc_block())
                .unwrap()
                .assert_orphaned();
        }
    }

    #[tokio::test]
    async fn test_handle_possible_reorg_case1() {
        // Normal chain
        let (result, _blocks) = test_case_handle_possible_reorg(&[("A->GB", 1, 120), ("B->A", 1, 120)]).unwrap();
        result[0].assert_added();
        result[1].assert_added();
    }

    #[ignore]
    #[tokio::test]
    async fn test_handle_possible_reorg_case2() {
        let (result, blocks) =
            test_case_handle_possible_reorg(&[("A->GB", 1, 120), ("B->A", 1, 120), ("A2->GB", 3, 120)]).unwrap();
        result[0].assert_added();
        result[1].assert_added();
        result[2].assert_reorg(1, 2);
        assert_added_hashes_eq(&result[2], vec!["A2"], &blocks);
    }

    #[ignore]
    #[tokio::test]
    async fn test_handle_possible_reorg_case3() {
        // Switch to new chain and then reorg back
        let (result, blocks) =
            test_case_handle_possible_reorg(&[("A->GB", 1, 120), ("A2->GB", 2, 120), ("B->A", 2, 120)]).unwrap();
        result[0].assert_added();
        result[1].assert_reorg(1, 1);
        result[2].assert_reorg(2, 1);
        assert_added_hashes_eq(&result[2], vec!["A", "B"], &blocks);
    }

    #[ignore]
    #[tokio::test]
    async fn test_handle_possible_reorg_case4() {
        let (result, blocks) = test_case_handle_possible_reorg(&[
            ("A->GB", 1, 120),
            ("A2->GB", 2, 120),
            ("B->A", 2, 120),
            ("A3->GB", 4, 120),
            ("C->B", 2, 120),
        ])
        .unwrap();
        result[0].assert_added();
        result[1].assert_reorg(1, 1);
        result[2].assert_reorg(2, 1);
        result[3].assert_reorg(1, 2);
        result[4].assert_reorg(3, 1);

        assert_added_hashes_eq(&result[4], vec!["A", "B", "C"], &blocks);
    }

    #[ignore]
    #[tokio::test]
    async fn test_handle_possible_reorg_case5() {
        let (result, blocks) = test_case_handle_possible_reorg(&[
            ("A->GB", 1, 120),
            ("B->A", 1, 120),
            ("A2->GB", 3, 120),
            ("C->B", 1, 120),
            ("D->C", 2, 120),
            ("B2->A", 5, 120),
            ("D2->C", 6, 120),
            ("D3->C", 7, 120),
            ("D4->C", 8, 120),
        ])
        .unwrap();
        result[0].assert_added();
        result[1].assert_added();
        result[2].assert_reorg(1, 2);
        result[3].assert_orphaned();
        result[4].assert_reorg(4, 1);
        result[5].assert_reorg(1, 3);
        result[6].assert_reorg(3, 1);
        result[7].assert_reorg(1, 1);
        result[8].assert_reorg(1, 1);

        assert_added_hashes_eq(&result[5], vec!["B2"], &blocks);
        assert_difficulty_eq(&result[5], vec![7.into()]);

        assert_added_hashes_eq(&result[6], vec!["B", "C", "D2"], &blocks);
        assert_difficulty_eq(&result[6], vec![3.into(), 4.into(), 10.into()]);

        assert_added_hashes_eq(&result[7], vec!["D3"], &blocks);
        assert_difficulty_eq(&result[7], vec![11.into()]);

        assert_added_hashes_eq(&result[8], vec!["D4"], &blocks);
        assert_difficulty_eq(&result[8], vec![12.into()]);
    }

    #[tokio::test]
    // #[ignore = "This test originally created an SMT in memory and not using a database, that is not possible with the
    // \ JMT"]
    async fn test_handle_possible_reorg_case6_orphan_chain_link() {
        let db = create_new_blockchain();
        let (_, mainchain) = create_main_chain(&db, &[
            ("A->GB", 1, 120),
            ("B->A", 1, 120),
            ("C->B", 1, 120),
            ("D->C", 1, 120),
        ]);

        let mock_validator = MockValidator::new(true);
        let chain_strength_comparer = strongest_chain().by_sha3x_difficulty().build();

        let fork_block = mainchain.get("B").unwrap().clone();
        let (_, reorg_chain) = create_chained_blocks(
            &db,
            &[("C2->GB", 1, 120), ("D2->C2", 1, 120), ("E2->D2", 1, 120)],
            fork_block,
        );

        // Add true orphans
        let mut access = db.db_write_access().unwrap();
        let result = handle_possible_reorg(
            &mut *access,
            &Default::default(),
            &db.consensus_manager,
            &mock_validator,
            &mock_validator,
            &*chain_strength_comparer,
            reorg_chain.get("E2").unwrap().to_arc_block(),
        )
        .unwrap()
        .result;
        result.assert_orphaned();

        // Test adding a duplicate orphan
        let result = handle_possible_reorg(
            &mut *access,
            &Default::default(),
            &db.consensus_manager,
            &mock_validator,
            &mock_validator,
            &*chain_strength_comparer,
            reorg_chain.get("E2").unwrap().to_arc_block(),
        )
        .unwrap()
        .result;
        result.assert_orphaned();

        let result = handle_possible_reorg(
            &mut *access,
            &Default::default(),
            &db.consensus_manager,
            &mock_validator,
            &mock_validator,
            &*chain_strength_comparer,
            reorg_chain.get("D2").unwrap().to_arc_block(),
        )
        .unwrap()
        .result;
        result.assert_orphaned();

        let tip = access.fetch_last_header().unwrap();
        assert_eq!(&tip, mainchain.get("D").unwrap().header());

        let result = handle_possible_reorg(
            &mut *access,
            &Default::default(),
            &db.consensus_manager,
            &mock_validator,
            &mock_validator,
            &*chain_strength_comparer,
            reorg_chain.get("C2").unwrap().to_arc_block(),
        )
        .unwrap()
        .result;
        result.assert_reorg(3, 2);

        let tip = access.fetch_last_header().unwrap();
        assert_eq!(&tip, reorg_chain.get("E2").unwrap().header());
        check_whole_chain(&mut access);
    }

    #[tokio::test]
    async fn test_handle_possible_reorg_case7_fail_reorg() {
        let db = create_new_blockchain();
        let (_, mainchain) = create_main_chain(&db, &[
            ("A->GB", 1, 120),
            ("B->A", 1, 120),
            ("C->B", 1, 120),
            ("D->C", 1, 120),
        ]);

        let mock_validator = MockValidator::new(true);
        let chain_strength_comparer = strongest_chain().by_sha3x_difficulty().build();
        // we only need a smt, this one will not be technically correct, but due to the use of mockvalidators(true),
        // they will pass all mr tests
        let fork_block = mainchain.get("C").unwrap().clone();
        let (_, reorg_chain) = create_chained_blocks(&db, &[("D2->GB", 1, 120), ("E2->D2", 2, 120)], fork_block);

        // Add true orphans
        let mut access = db.db_write_access().unwrap();
        let result = handle_possible_reorg(
            &mut *access,
            &Default::default(),
            &db.consensus_manager,
            &mock_validator,
            &mock_validator,
            &*chain_strength_comparer,
            reorg_chain.get("E2").unwrap().to_arc_block(),
        )
        .unwrap()
        .result;
        result.assert_orphaned();

        // D2 is the block being added and fails, so its sender is to blame. (`add_block` reports that as an error.)
        let outcome = handle_possible_reorg(
            &mut *access,
            &Default::default(),
            &db.consensus_manager,
            &MockValidator::new(false),
            &mock_validator,
            &*chain_strength_comparer,
            reorg_chain.get("D2").unwrap().to_arc_block(),
        )
        .unwrap();
        outcome.result.assert_orphaned();
        assert_eq!(outcome.rejected.len(), 1);
        assert_eq!(outcome.rejected[0].hash, *reorg_chain.get("D2").unwrap().hash());
        assert!(outcome.rejected[0].blame_sender);
        // E2 was built on it, so it is gone too
        assert!(
            !access
                .contains(&DbKey::OrphanBlock(*reorg_chain.get("E2").unwrap().hash()))
                .unwrap()
        );

        // Restored chain
        let tip = access.fetch_last_header().unwrap();
        assert_eq!(&tip, mainchain.get("D").unwrap().header());

        check_whole_chain(&mut access);
    }

    /// A reorg that fails on a block of the fork chain: the node keeps the strongest valid chain it holds, drops the
    /// failed block with everything built on it, and blames the sender of the block being added only for that block or
    /// an ancestor of it whose body matches its header.
    mod failed_reorg {
        use std::sync::RwLock;

        use tari_transaction_components::aggregated_body::AggregateBody;

        use super::*;
        use crate::{
            chain_storage::consts::BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW,
            test_helpers::blockchain::{
                create_chained_blocks_with_range_proof_type,
                create_main_chain_with_range_proof_type,
                create_store_with_consensus_and_validators_and_config,
            },
        };

        /// A body validator that fails exactly the blocks in its lists: the first with a consensus error, which is a
        /// long ban, and the second with a storage error, which is not the block's fault. The third list records every
        /// block it is asked to validate.
        #[derive(Clone, Default)]
        struct FailsBlocks(
            Arc<RwLock<Vec<HashOutput>>>,
            Arc<RwLock<Vec<HashOutput>>>,
            Arc<RwLock<Vec<HashOutput>>>,
        );

        impl<B: BlockchainBackend> CandidateBlockValidator<B> for FailsBlocks {
            fn validate_body_with_metadata(
                &self,
                _: &B,
                block: &ChainBlock,
                _: &ChainMetadata,
            ) -> Result<(), ValidationError> {
                self.2.write().unwrap().push(*block.hash());
                if self.0.read().unwrap().contains(block.hash()) {
                    Err(ValidationError::ConsensusError("failed for the test".to_string()))
                } else if self.1.read().unwrap().contains(block.hash()) {
                    Err(ValidationError::FatalStorageError(
                        "a local fault for the test".to_string(),
                    ))
                } else {
                    Ok(())
                }
            }

            fn validate_body_at_height(&self, _: &B, _: &ChainBlock) -> Result<(), ValidationError> {
                Ok(())
            }
        }

        /// A header validator that fails the headers in its list with the error given for each, and otherwise credits
        /// a header with the proof of work it carries
        #[derive(Clone, Default)]
        struct FailsHeaders(Arc<RwLock<Vec<(HashOutput, HeaderError)>>>);

        type HeaderError = fn() -> ValidationError;

        impl<B: BlockchainBackend> HeaderChainLinkedValidator<B> for FailsHeaders {
            fn validate(
                &self,
                db: &B,
                header: &BlockHeader,
                prev_header: &BlockHeader,
                prev_timestamps: &[EpochTime],
                target_difficulty: Option<AdjustedTarget>,
                chain_context: HeaderChainContext<'_>,
            ) -> Result<ValidatedHeader, ValidationError> {
                let hash = header.hash();
                if let Some((_, error)) = self.0.read().unwrap().iter().find(|(failing, _)| *failing == hash) {
                    return Err(error());
                }
                PowCreditingHeaderValidator.validate(
                    db,
                    header,
                    prev_header,
                    prev_timestamps,
                    target_difficulty,
                    chain_context,
                )
            }
        }

        fn invalid_header() -> ValidationError {
            ValidationError::ConsensusError("invalid header for the test".to_string())
        }

        fn future_time_limit() -> ValidationError {
            ValidationError::BlockHeaderError(BlockHeaderValidationError::InvalidTimestampFutureTimeLimit)
        }

        fn local_fault() -> ValidationError {
            ValidationError::FatalStorageError("a local fault for the test".to_string())
        }

        fn stored_data_fault() -> ValidationError {
            ValidationError::StoredDataError("a missing row for the test".to_string())
        }

        /// Every block is credited with the proof of work it carries, which is 1 unless a test asks for more, and the
        /// strongest chain is the one with the most of it, so mostly the longest one; two chains with the same work
        /// are equal.
        struct Harness {
            db: BlockchainDatabase<TempDatabase>,
            failing: FailsBlocks,
            failing_headers: FailsHeaders,
        }

        impl Harness {
            fn new() -> Self {
                Self::with_orphan_capacity(BLOCKCHAIN_DATABASE_ORPHAN_STORAGE_CAPACITY)
            }

            fn with_orphan_capacity(orphan_storage_capacity: usize) -> Self {
                let network = Network::LocalNet;
                let rules = BaseNodeConsensusManager::builder(network)
                    .add_consensus_constants(ConsensusConstantsBuilder::new(network).build())
                    .on_ties(strongest_chain().by_sha3x_difficulty().build())
                    .build()
                    .unwrap();
                let failing = FailsBlocks::default();
                let failing_headers = FailsHeaders::default();
                let validators = Validators::new(failing.clone(), failing_headers.clone(), MockValidator::new(true));
                // Orphans are kept over a restart, so that a test can see what startup does to them
                let config = BlockchainDatabaseConfig {
                    orphan_storage_capacity,
                    cleanup_orphans_at_startup: false,
                    ..Default::default()
                };
                let db = create_store_with_consensus_and_validators_and_config(rules, validators, config);
                Self {
                    db,
                    failing,
                    failing_headers,
                }
            }

            /// Validating the header of `block` fails with `error`
            fn fail_header(&self, block: &Arc<ChainBlock>, error: HeaderError) {
                self.failing_headers.0.write().unwrap().push((*block.hash(), error));
            }

            /// The orphan chain tips the database would try first
            fn strongest_tips(&self) -> Vec<HashOutput> {
                self.db
                    .db_read_access()
                    .unwrap()
                    .fetch_strongest_orphan_chain_tips()
                    .unwrap()
                    .iter()
                    .map(|tip| *tip.hash())
                    .collect()
            }

            /// Index the orphan chain tip `hash` with `work`, as an older version could have
            fn index_tip(&self, hash: HashOutput, work: U512) {
                let mut txn = DbTransaction::new();
                txn.remove_orphan_chain_tip_if_exists(hash);
                txn.insert_orphan_chain_tip(hash, work);
                self.db.write(txn).unwrap();
            }

            fn work_of(&self, block: &Arc<ChainBlock>) -> U512 {
                self.db
                    .db_read_access()
                    .unwrap()
                    .fetch_orphan_chain_block(*block.hash())
                    .unwrap()
                    .unwrap()
                    .accumulated_data()
                    .total_accumulated_difficulty
            }

            /// A block on our tip, which the block's header commits to its body against. It is not added.
            fn build(&self, name: &'static str) -> Arc<ChainBlock> {
                self.build_with_difficulty(name, 1)
            }

            /// As `build`, mined to `difficulty`
            fn build_with_difficulty(&self, name: &'static str, difficulty: u64) -> Arc<ChainBlock> {
                let height = self.db.get_height().unwrap();
                let tip = Arc::new(
                    self.db
                        .fetch_block(height, true)
                        .unwrap()
                        .try_into_chain_block()
                        .unwrap(),
                );
                let (_, blocks) =
                    create_chained_blocks(&self.db, &[(leaked(format!("{name}->GB")), difficulty, 120)], tip);
                blocks.get(name).unwrap().clone()
            }

            fn add(&self, block: &Arc<ChainBlock>) -> AddBlockOutcome {
                self.db.add_block(block.to_arc_block()).unwrap()
            }

            /// Rewind to `height`, and forget the blocks that were above it: they are not in the orphan pool either
            fn forget_above(&self, height: u64) {
                self.db.rewind_to_height(height).unwrap();
                self.db.cleanup_all_orphans().unwrap();
                assert!(
                    self.db
                        .db_read_access()
                        .unwrap()
                        .fetch_strongest_orphan_chain_tips()
                        .unwrap()
                        .is_empty()
                );
            }

            fn fail(&self, block: &Arc<ChainBlock>) {
                self.failing.0.write().unwrap().push(*block.hash());
            }

            /// How many times the body of `block` was validated
            fn validations_of(&self, block: &Arc<ChainBlock>) -> usize {
                self.failing
                    .2
                    .read()
                    .unwrap()
                    .iter()
                    .filter(|hash| *hash == block.hash())
                    .count()
            }

            /// Validating `block` fails for a reason that is ours, not the block's
            fn fault_on(&self, block: &Arc<ChainBlock>) {
                self.failing.1.write().unwrap().push(*block.hash());
            }

            fn tip_hash(&self) -> HashOutput {
                *self.db.fetch_tip_header().unwrap().hash()
            }

            fn is_orphan(&self, block: &Arc<ChainBlock>) -> bool {
                self.db
                    .db_read_access()
                    .unwrap()
                    .contains(&DbKey::OrphanBlock(*block.hash()))
                    .unwrap()
            }

            fn is_orphan_tip(&self, block: &Arc<ChainBlock>) -> bool {
                self.db
                    .db_read_access()
                    .unwrap()
                    .fetch_orphan_chain_tip_by_hash(block.hash())
                    .unwrap()
                    .is_some()
            }

            fn is_bad(&self, block: &Arc<ChainBlock>) -> bool {
                self.db.bad_block_exists(*block.hash()).unwrap().0
            }
        }

        fn hashes(blocks: &[Arc<ChainBlock>]) -> Vec<HashOutput> {
            blocks.iter().map(|block| *block.hash()).collect()
        }

        /// The block's header with no body, which is not the body the header commits to
        fn without_body(block: &Arc<ChainBlock>) -> Arc<Block> {
            Arc::new(Block::new(block.header().clone(), AggregateBody::empty()))
        }

        /// F-1. Q holds back X, mined on Y, whose body matches its header but is invalid, and sends it first. P then
        /// relays Y, which links X. Y is valid and stronger than our chain, so it becomes the tip; X is dropped and
        /// recorded as bad, and P is not to blame.
        #[tokio::test]
        async fn a_held_invalid_child_does_not_stop_its_parent_or_blame_its_sender() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let y = h.build("Y");
            h.add(&y);
            let x = h.build("X");
            h.forget_above(1);
            h.fail(&x);

            h.add(&x).result.assert_orphaned();
            let outcome = h.add(&y);

            assert_eq!(outcome.result.assert_added().hash(), y.hash());
            assert_eq!(outcome.rejected.len(), 1);
            assert_eq!(outcome.rejected[0].hash, *x.hash());
            assert_eq!(outcome.rejected[0].height, x.height());
            assert!(!outcome.rejected[0].blame_sender);
            assert_eq!(h.tip_hash(), *y.hash());
            assert!(h.is_bad(&x));
            assert!(!h.is_orphan(&x));
        }

        /// As above, but Y alone is only as strong as our chain, so our chain stays. Y is not lost: it is back in the
        /// orphan pool as a tip, and a later child of it reorgs to it as usual.
        #[tokio::test]
        async fn a_valid_parent_that_is_not_stronger_goes_back_to_the_orphan_pool() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let y = h.build("Y");
            h.add(&y);
            let x = h.build("X");
            let y2 = h.build("Y2");
            h.forget_above(1);
            let b = h.build("B");
            h.add(&b);
            h.fail(&x);

            h.add(&x).result.assert_orphaned();
            let outcome = h.add(&y);

            outcome.result.assert_orphaned();
            assert_eq!(hashes_of_rejected(&outcome), vec![(*x.hash(), false)]);
            assert_eq!(h.tip_hash(), *b.hash());
            assert!(h.is_orphan(&y));
            assert!(h.is_orphan_tip(&y));
            assert!(!h.is_orphan(&x));
            assert!(h.is_bad(&x));

            let outcome = h.add(&y2);
            assert!(outcome.rejected.is_empty());
            let BlockAddResult::ChainReorg { added, removed } = outcome.result else {
                panic!("expected a reorg, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*y.hash(), *y2.hash()]);
            assert_eq!(hashes(&removed), vec![*b.hash()]);
            assert_eq!(h.tip_hash(), *y2.hash());
        }

        /// X has two branches built on it. When X fails, both go with it; a branch left behind would point at a parent
        /// that is gone, and the next block would fail `get_orphan_link_main_chain` with `InvalidOperation`.
        #[tokio::test]
        async fn every_branch_built_on_the_failed_block_is_dropped() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let y = h.build("Y");
            h.add(&y);
            let x = h.build("X");
            h.add(&x);
            let c1 = h.build("C1");
            let c2 = h.build("C2");
            h.add(&c2);
            let d2 = h.build("D2");
            h.forget_above(1);
            h.fail(&x);

            for block in [&d2, &c2, &c1, &x] {
                h.add(block).result.assert_orphaned();
            }
            let outcome = h.add(&y);

            assert_eq!(outcome.result.assert_added().hash(), y.hash());
            assert_eq!(hashes_of_rejected(&outcome), vec![(*x.hash(), false)]);
            for block in [&x, &c1, &c2, &d2] {
                assert!(!h.is_orphan(block));
                assert!(!h.is_orphan_tip(block));
            }
            assert!(
                h.db.db_read_access()
                    .unwrap()
                    .fetch_strongest_orphan_chain_tips()
                    .unwrap()
                    .is_empty()
            );

            // The node keeps accepting blocks
            let z = h.build("Z");
            assert_eq!(h.add(&z).result.assert_added().hash(), z.hash());
        }

        /// After X's branch is dropped, another tip built on Y is the strongest, and it is reorged to in the same call.
        /// The result is the net change from the tip the call started at, even though the first attempt restored it.
        #[tokio::test]
        async fn the_next_strongest_tip_is_tried_in_the_same_call() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let y = h.build("Y");
            h.add(&y);
            let x = h.build("X");
            h.add(&x);
            let x2 = h.build("X2");
            h.add(&x2);
            let x3 = h.build("X3");
            h.forget_above(2);
            let w = h.build("W");
            h.add(&w);
            let w2 = h.build("W2");
            h.forget_above(1);
            let b = h.build("B");
            h.add(&b);
            h.fail(&x);

            for block in [&x3, &x2, &x, &w2, &w] {
                h.add(block).result.assert_orphaned();
            }
            let outcome = h.add(&y);

            assert_eq!(hashes_of_rejected(&outcome), vec![(*x.hash(), false)]);
            let BlockAddResult::ChainReorg { added, removed } = outcome.result else {
                panic!("expected a reorg, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*y.hash(), *w.hash(), *w2.hash()]);
            assert_eq!(hashes(&removed), vec![*b.hash()]);
            assert_eq!(h.tip_hash(), *w2.hash());
            for block in [&x, &x2, &x3] {
                assert!(!h.is_orphan(block));
            }
        }

        /// The sender of C is to blame for C itself, and for an ancestor of C whose body matches its header, but not
        /// for an ancestor whose body was never checked against its header.
        #[tokio::test]
        async fn the_sender_is_blamed_for_its_block_and_its_verified_ancestors_only() {
            // A main chain G <- A <- B, and Y <- C on A: Y alone is only as strong as B, so it is held unvalidated
            // until C arrives
            fn setup() -> (Harness, Arc<ChainBlock>, Arc<ChainBlock>, Arc<ChainBlock>) {
                let h = Harness::new();
                let a = h.build("A");
                h.add(&a);
                let y = h.build("Y");
                h.add(&y);
                let c = h.build("C");
                h.forget_above(1);
                let b = h.build("B");
                h.add(&b);
                (h, b, y, c)
            }

            // An ancestor whose body matches its header: the sender relayed an invalid chain
            let (h, b, y, c) = setup();
            h.fail(&y);
            let outcome = h.add(&y);
            outcome.result.assert_orphaned();
            assert!(outcome.rejected.is_empty());
            let err = h.db.add_block(c.to_arc_block()).unwrap_err();
            let ChainStorageError::AncestorBlockInvalid {
                candidate,
                hash,
                height,
                ..
            } = &err
            else {
                panic!("expected AncestorBlockInvalid, got {err:?}");
            };
            assert_eq!((*candidate, *hash, *height), (*c.hash(), *y.hash(), y.height()));
            let ban_reason = err.get_ban_reason().unwrap();
            assert_eq!(ban_reason.ban_duration, BanPeriod::Long);
            assert!(ban_reason.reason.contains(&y.hash().to_hex()), "{}", ban_reason.reason);
            assert_eq!(h.tip_hash(), *b.hash());
            assert!(h.is_bad(&y));
            assert!(!h.is_orphan(&c));

            // An ancestor whose body does not match its header: someone else may have sent us that body
            let (h, b, y, c) = setup();
            h.fail(&y);
            h.db.add_block(without_body(&y)).unwrap().result.assert_orphaned();
            let err = h.db.add_block(c.to_arc_block()).unwrap_err();
            assert_dropped_without_blame(&err, &y);
            assert_eq!(h.tip_hash(), *b.hash());
            assert!(!h.is_bad(&y));
            assert!(!h.is_orphan(&y));
            assert!(!h.is_orphan(&c));

            // The block itself, whether or not its body matches its header
            let (h, _, y, c) = setup();
            h.fail(&y);
            h.fail(&c);
            h.add(&y).result.assert_orphaned();
            let err = h.db.add_block(c.to_arc_block()).unwrap_err();
            // Y fails first, as C's ancestor
            assert!(matches!(err, ChainStorageError::AncestorBlockInvalid { .. }), "{err:?}");
            let (h, _, y, c) = setup();
            h.fail(&c);
            h.add(&y).result.assert_orphaned();
            let err = h.db.add_block(c.to_arc_block()).unwrap_err();
            assert!(matches!(err, ChainStorageError::ValidationError { .. }), "{err:?}");
            assert!(h.is_bad(&c));
            let (h, _, y, c) = setup();
            h.fail(&c);
            h.add(&y).result.assert_orphaned();
            let err = h.db.add_block(without_body(&c)).unwrap_err();
            assert!(matches!(err, ChainStorageError::ValidationError { .. }), "{err:?}");
            assert!(!h.is_bad(&c));
        }

        /// V <- Y <- C on a fork, with V alone stronger than our tip. Y's body matches its header and is invalid, and C
        /// is the block being added: its sender relayed an invalid chain and is to blame, but V is valid and stronger,
        /// so the chain changes to V as well, and the outcome carries both.
        #[tokio::test]
        async fn a_blamed_rejection_is_reported_alongside_a_chain_change() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let v = h.build_with_difficulty("V", 5);
            h.add(&v);
            let y = h.build("Y");
            h.add(&y);
            let c = h.build("C");
            h.forget_above(1);
            let mut ours = vec![];
            for name in ["B", "B2", "B3", "B4", "B5", "B6"] {
                let block = h.build(name);
                h.add(&block);
                ours.push(block);
            }
            // V and Y are held: with 6 blocks above A our chain is stronger than V <- Y, so they are never tried
            h.add(&v).result.assert_orphaned();
            h.add(&y).result.assert_orphaned();
            // Our chain then falls back to B2 (as after a rewind), leaving V alone stronger than our tip but untried
            h.db.rewind_to_height(3).unwrap();
            let mut txn = DbTransaction::new();
            for block in ours.iter().skip(2).rev() {
                txn.delete_orphan(*block.hash());
            }
            h.db.write(txn).unwrap();
            assert_eq!(h.tip_hash(), *ours[1].hash());
            h.fail(&y);

            let outcome = h.add(&c);

            assert_eq!(hashes_of_rejected(&outcome), vec![(*y.hash(), true)]);
            let BlockAddResult::ChainReorg { added, removed } = outcome.result else {
                panic!("expected a reorg to V, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*v.hash()]);
            assert_eq!(hashes(&removed), vec![*ours[1].hash(), *ours[0].hash()]);
            assert_eq!(h.tip_hash(), *v.hash());
            assert!(h.is_bad(&y));
            assert!(!h.is_orphan(&y));
            assert!(!h.is_orphan(&c));
        }

        /// Puts `ours` back on top of A (height 1), then outweighs everything with six more blocks on top so that
        /// whatever is held next is never tried. Returns those six, to be dropped with `fall_back_to_height_3`.
        fn outweigh_with_our_chain(h: &Harness, ours: &[&Arc<ChainBlock>]) -> Vec<Arc<ChainBlock>> {
            h.forget_above(1);
            for block in ours {
                h.add(block).result.assert_added();
            }
            ["B3", "B4", "B5", "B6", "B7", "B8"]
                .into_iter()
                .map(|name| {
                    let block = h.build(name);
                    h.add(&block).result.assert_added();
                    block
                })
                .collect()
        }

        /// Our chain falls back to B2 at height 3 (as after a rewind), and the blocks above it are forgotten, leaving
        /// what is held untried
        fn fall_back_to_height_3(h: &Harness, extra: &[Arc<ChainBlock>]) {
            h.db.rewind_to_height(3).unwrap();
            let mut txn = DbTransaction::new();
            for block in extra.iter().rev() {
                txn.delete_orphan(*block.hash());
            }
            h.db.write(txn).unwrap();
        }

        /// As `a_blamed_rejection_is_reported_alongside_a_chain_change`, but Y fails for a fault of ours: the chain
        /// still changes to V, and C is still dropped, but nobody is blamed. The outcome is not an error, as the change
        /// has to reach the caller, and says that C was dropped.
        #[tokio::test]
        async fn a_dropped_block_is_reported_alongside_a_chain_change_without_blame() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let v = h.build_with_difficulty("V", 5);
            h.add(&v);
            let y = h.build("Y");
            h.add(&y);
            let c = h.build("C");
            h.forget_above(1);
            let mut ours = vec![];
            for name in ["B", "B2", "B3", "B4", "B5", "B6"] {
                let block = h.build(name);
                h.add(&block);
                ours.push(block);
            }
            h.add(&v).result.assert_orphaned();
            h.add(&y).result.assert_orphaned();
            fall_back_to_height_3(&h, &ours[2..]);
            h.fault_on(&y);

            let outcome = h.add(&c);

            assert_eq!(hashes_of_rejected(&outcome), vec![(*y.hash(), false)]);
            assert!(outcome.rejected[0].dropped_candidate);
            let BlockAddResult::ChainReorg { added, .. } = outcome.result else {
                panic!("expected a reorg to V, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*v.hash()]);
            assert_eq!(h.tip_hash(), *v.hash());
            assert!(!h.is_bad(&y));
            assert!(!h.is_orphan(&c));
        }

        /// One call keeps the valid prefix of a failed reorg, then reorgs to another tip that forks below both that
        /// prefix and the tip we started at. The net result has neither the kept-then-rewound prefix block nor
        /// anything else twice: our blocks above the fork removed, the other tip's blocks added.
        ///
        /// Our chain A <- B <- B2. Y (on B2) <- X (invalid) <- X2 is linked by Y. Z1 <- Z2 on A is held, untried,
        /// and outweighs Y alone but not Y <- X <- X2, so X2's chain is the one tried first.
        #[tokio::test]
        async fn a_kept_prefix_rewound_by_a_lower_fork_is_in_neither_list() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let b = h.build("B");
            h.add(&b);
            let b2 = h.build("B2");
            h.add(&b2);
            let y = h.build("Y");
            h.add(&y);
            let x = h.build("X");
            h.add(&x);
            let x2 = h.build_with_difficulty("X2", 5);
            h.forget_above(1);
            let z1 = h.build("Z1");
            h.add(&z1);
            let z2 = h.build_with_difficulty("Z2", 5);
            let extra = outweigh_with_our_chain(&h, &[&b, &b2]);
            for block in [&z2, &z1, &x2, &x] {
                h.add(block).result.assert_orphaned();
            }
            fall_back_to_height_3(&h, &extra);
            assert_eq!(h.tip_hash(), *b2.hash());
            h.fail(&x);

            let outcome = h.add(&y);

            assert_eq!(hashes_of_rejected(&outcome), vec![(*x.hash(), false)]);
            let BlockAddResult::ChainReorg { added, removed } = outcome.result else {
                panic!("expected a reorg to Z2, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*z1.hash(), *z2.hash()]);
            assert_eq!(hashes(&removed), vec![*b2.hash(), *b.hash()]);
            assert_eq!(h.tip_hash(), *z2.hash());
        }

        /// One call keeps the valid prefix of a failed reorg, which removed some of our blocks, then reorgs to a tip
        /// that extends our original chain. The removed blocks come back, so they are in neither list, and nor is
        /// the kept-then-rewound prefix: the net result is just the extension.
        ///
        /// Our chain A <- B <- B2. Y (on A) <- X (invalid) <- X2 is linked by Y, and Y alone outweighs B <- B2.
        /// K1 <- K2 on B2 is held, untried, and outweighs Y alone but not Y <- X <- X2.
        #[tokio::test]
        async fn removed_blocks_that_come_back_are_in_neither_list() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let b = h.build("B");
            h.add(&b);
            let b2 = h.build("B2");
            h.add(&b2);
            let k1 = h.build("K1");
            h.add(&k1);
            let k2 = h.build_with_difficulty("K2", 3);
            h.forget_above(1);
            let y = h.build_with_difficulty("Y", 3);
            h.add(&y);
            let x = h.build("X");
            h.add(&x);
            let x2 = h.build_with_difficulty("X2", 5);
            let extra = outweigh_with_our_chain(&h, &[&b, &b2]);
            for block in [&k2, &k1, &x2, &x] {
                h.add(block).result.assert_orphaned();
            }
            fall_back_to_height_3(&h, &extra);
            assert_eq!(h.tip_hash(), *b2.hash());
            h.fail(&x);

            let outcome = h.add(&y);

            assert_eq!(hashes_of_rejected(&outcome), vec![(*x.hash(), false)]);
            let BlockAddResult::ChainReorg { added, removed } = outcome.result else {
                panic!("expected a reorg to K2, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*k1.hash(), *k2.hash()]);
            assert!(removed.is_empty(), "{:?}", hashes(&removed));
            assert_eq!(h.tip_hash(), *k2.hash());
        }

        /// H on A, held while our chain A <- B <- B2 outweighs it, and then left stronger than our tip and untried
        /// when our chain falls back to A
        fn held_block_left_untried(h: &Harness, held: &Arc<Block>, b: &Arc<ChainBlock>, b2: &Arc<ChainBlock>) {
            h.db.add_block(held.clone()).unwrap().result.assert_orphaned();
            h.db.rewind_to_height(1).unwrap();
            let mut txn = DbTransaction::new();
            txn.delete_orphan(*b2.hash());
            txn.delete_orphan(*b.hash());
            h.db.write(txn).unwrap();
        }

        /// Q sends H with a body of its own, which is held. When P later sends the real H, the reorg validates the
        /// body that is held, not P's, so P is not to blame: H is reported as not added, but not as a ban. The held H
        /// is not marked bad, and is dropped, so the real H can be fetched again.
        #[tokio::test]
        async fn a_held_fake_body_does_not_get_the_sender_of_the_real_block_blamed() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let held = h.build("H");
            h.forget_above(1);
            let b = h.build("B");
            h.add(&b);
            let b2 = h.build("B2");
            h.add(&b2);
            held_block_left_untried(&h, &without_body(&held), &b, &b2);
            h.fail(&held);

            let err = h.db.add_block(held.to_arc_block()).unwrap_err();

            assert_dropped_without_blame(&err, &held);
            // The body that failed is not the one just sent, so a local block is not reported as failed either
            assert!(matches!(err, ChainStorageError::HeldBlockInvalid {
                sent_body_failed: false,
                ..
            }));
            assert!(!h.is_bad(&held));
            assert!(!h.is_orphan(&held));
            assert_eq!(h.tip_hash(), *a.hash());
        }

        /// The same, but the body held for H is the one its header commits to, and it is invalid: whoever sends H
        /// again sent an invalid block, so it is to blame.
        #[tokio::test]
        async fn a_held_verified_invalid_body_still_gets_the_sender_blamed() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let held = h.build("H");
            h.forget_above(1);
            let b = h.build("B");
            h.add(&b);
            let b2 = h.build("B2");
            h.add(&b2);
            held_block_left_untried(&h, &held.to_arc_block(), &b, &b2);
            h.fail(&held);

            let err = h.db.add_block(held.to_arc_block()).unwrap_err();

            assert!(matches!(err, ChainStorageError::ValidationError { .. }), "{err:?}");
            assert!(h.is_bad(&held));
            assert!(!h.is_orphan(&held));
            assert_eq!(h.tip_hash(), *a.hash());
        }

        /// A local fault (here a storage error) while validating X says nothing about X or about who sent Y. X's
        /// subtree is dropped, as on any error, but nobody is blamed, and no other fork is tried in the same call, so
        /// a fault that recurs cannot run through every stronger fork we hold.
        #[tokio::test]
        async fn a_local_fault_blames_nobody_and_stops_the_retries() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let y = h.build("Y");
            h.add(&y);
            let x = h.build("X");
            h.add(&x);
            let x2 = h.build_with_difficulty("X2", 5);
            h.forget_above(2);
            let w = h.build("W");
            h.add(&w);
            let w2 = h.build_with_difficulty("W2", 3);
            h.forget_above(1);
            h.fault_on(&x);

            for block in [&x2, &x, &w2, &w] {
                h.add(block).result.assert_orphaned();
            }
            let outcome = h.add(&y);

            assert_eq!(outcome.result.assert_added().hash(), y.hash());
            assert_eq!(hashes_of_rejected(&outcome), vec![(*x.hash(), false)]);
            assert!(matches!(
                outcome.rejected[0].error,
                ValidationError::FatalStorageError(_)
            ));
            assert!(!h.is_bad(&x));
            assert!(!h.is_orphan(&x));
            assert!(!h.is_orphan(&x2));
            // W <- W2 is stronger than Y alone, but is not tried in this call
            assert!(h.is_orphan_tip(&w2));
            assert!(h.is_orphan(&w));
            assert_eq!(h.tip_hash(), *y.hash());
        }

        /// A local fault on the block being added itself: no chain change, and nobody to blame, so the block is
        /// reported as not added, with an error that is not a ban
        #[tokio::test]
        async fn a_local_fault_on_the_block_being_added_is_not_its_fault() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let y = h.build("Y");
            h.fault_on(&y);

            let err = h.db.add_block(y.to_arc_block()).unwrap_err();

            assert_dropped_without_blame(&err, &y);
            assert!(matches!(err, ChainStorageError::HeldBlockInvalid {
                sent_body_failed: true,
                ..
            }));
            assert!(!h.is_bad(&y));
            assert!(!h.is_orphan(&y));
            assert_eq!(h.tip_hash(), *a.hash());
        }

        /// The block was dropped with `failed`, its sender not to blame: a `HeldBlockInvalid` error, which is no ban
        fn assert_dropped_without_blame(err: &ChainStorageError, failed: &Arc<ChainBlock>) {
            let ChainStorageError::HeldBlockInvalid { hash, .. } = err else {
                panic!("expected HeldBlockInvalid, got {err:?}");
            };
            assert_eq!(hash, failed.hash());
            assert!(err.get_ban_reason().is_none());
        }

        /// Three invalid tips X1, X2 and X3 on a two block prefix P1 <- P2 that is only as strong as our chain A <- B
        /// <- B2. Each is tried in turn in the one call, and the prefix is applied for each, but its bodies are
        /// validated once.
        #[tokio::test]
        async fn a_prefix_shared_by_several_failed_tips_is_validated_once() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let p1 = h.build("P1");
            h.add(&p1);
            let p2 = h.build("P2");
            h.add(&p2);
            let tips = [h.build("X1"), h.build("X2"), h.build("X3")];
            h.forget_above(1);
            for name in ["B", "B2"] {
                let block = h.build(name);
                h.add(&block);
            }
            for tip in &tips {
                h.fail(tip);
            }

            // P2 links the tips, and is a tip again as each failed tip is dropped
            for block in [&p1].into_iter().chain(&tips) {
                h.add(block).result.assert_orphaned();
            }
            // Count only what the call below validates
            h.failing.2.write().unwrap().clear();
            let outcome = h.add(&p2);

            outcome.result.assert_orphaned();
            assert_eq!(outcome.rejected.len(), 3);
            assert_eq!(h.validations_of(&p1), 1);
            assert_eq!(h.validations_of(&p2), 1);
            for tip in &tips {
                assert_eq!(h.validations_of(tip), 1);
                assert!(!h.is_orphan(tip));
            }
            assert!(h.is_orphan_tip(&p2));
        }

        /// Our chain A <- B <- B2, held on A a heavy Z2 whose parent Z1 has gone from the orphan pool, so that it does
        /// not link to the main chain. It is the strongest tip, so it is tried, and dropped, first.
        fn with_a_dangling_heavy_tip(h: &Harness) -> (Arc<ChainBlock>, Arc<ChainBlock>) {
            let a = h.build("A");
            h.add(&a);
            let z1 = h.build("Z1");
            h.add(&z1);
            let z2 = h.build_with_difficulty("Z2", 5);
            h.forget_above(1);
            let mut ours = vec![];
            for name in ["B", "B2", "B3", "B4", "B5", "B6", "B7", "B8"] {
                let block = h.build(name);
                h.add(&block);
                ours.push(block);
            }
            h.add(&z2).result.assert_orphaned();
            h.add(&z1).result.assert_orphaned();
            fall_back_to_height_3(h, &ours[2..]);
            let mut txn = DbTransaction::new();
            txn.delete_orphan(*z1.hash());
            h.db.write(txn).unwrap();
            (ours[1].clone(), z2)
        }

        /// A tip that does not link does not hide the blame found for the block being added
        #[tokio::test]
        async fn a_tip_that_does_not_link_does_not_hide_the_blame() {
            let h = Harness::new();
            let (b2, _) = with_a_dangling_heavy_tip(&h);
            let c = h.build("C");
            h.fail(&c);

            let err = h.db.add_block(c.to_arc_block()).unwrap_err();

            assert!(matches!(err, ChainStorageError::ValidationError { .. }), "{err:?}");
            assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
            assert_eq!(h.tip_hash(), *b2.hash());
        }

        /// A tip that does not link does not hide the chain change of a later attempt
        #[tokio::test]
        async fn a_tip_that_does_not_link_does_not_hide_a_chain_change() {
            let h = Harness::new();
            let (_, _) = with_a_dangling_heavy_tip(&h);
            let y = h.build("Y");
            h.add(&y);
            let x = h.build("X");
            h.forget_above(3);
            h.fail(&x);
            h.add(&x).result.assert_orphaned();

            let outcome = h.add(&y);

            assert_eq!(outcome.result.assert_added().hash(), y.hash());
            assert_eq!(hashes_of_rejected(&outcome), vec![(*x.hash(), false)]);
            assert_eq!(h.tip_hash(), *y.hash());
        }

        /// Holds on A the header of W, mined to `difficulty`, with an empty body that is not the one it commits to.
        /// Applying W then fails to store it (its output root does not match), which is an error, not a verdict on W.
        /// Our chain outweighs W while it is added, and then falls back to A <- B <- B2. Returns B2.
        fn with_a_held_block_that_cannot_be_stored(h: &Harness, difficulty: u64) -> Arc<ChainBlock> {
            let a = h.build("A");
            h.add(&a);
            let w = h.build_with_difficulty("W", difficulty);
            let extra = outweigh_with_our_chain(h, &[]);
            h.db.add_block(without_body(&w)).unwrap().result.assert_orphaned();
            fall_back_to_height_3(h, &extra[2..]);
            extra[1].clone()
        }

        /// An error in a later attempt does not swallow the blame found in an earlier one
        #[tokio::test]
        async fn an_error_after_a_blamed_failure_keeps_the_blame() {
            let h = Harness::new();
            let b2 = with_a_held_block_that_cannot_be_stored(&h, 3);
            let c = h.build_with_difficulty("C", 5);
            h.fail(&c);

            let err = h.db.add_block(c.to_arc_block()).unwrap_err();

            assert!(matches!(err, ChainStorageError::ValidationError { .. }), "{err:?}");
            assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
            assert_eq!(h.tip_hash(), *b2.hash());
        }

        /// An error in a later attempt does not hide the chain change of an earlier one, and the change reported is
        /// where the database actually is
        #[tokio::test]
        async fn an_error_after_a_chain_change_reports_the_change() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let w = h.build_with_difficulty("W", 4);
            let extra = outweigh_with_our_chain(&h, &[]);
            fall_back_to_height_3(&h, &extra[2..]);
            let y = h.build("Y");
            h.add(&y);
            let x = h.build_with_difficulty("X", 5);
            fall_back_to_height_3(&h, std::slice::from_ref(&y));
            // X and W are held while our chain is as strong as W, so neither is tried
            let q1 = h.build("Q1");
            h.add(&q1);
            let q2 = h.build("Q2");
            h.add(&q2);
            h.add(&x).result.assert_orphaned();
            h.db.add_block(without_body(&w)).unwrap().result.assert_orphaned();
            fall_back_to_height_3(&h, &[q1, q2]);
            h.fail(&x);

            // Y is kept when X fails, and W, still stronger than Y, cannot be stored
            let outcome = h.add(&y);

            assert_eq!(outcome.result.assert_added().hash(), y.hash());
            assert_eq!(hashes_of_rejected(&outcome), vec![(*x.hash(), false)]);
            assert_eq!(h.tip_hash(), *y.hash());
            assert!(h.is_orphan(&w));
        }

        /// An orphan's chain header is read without decoding its body, and is the one read with it
        #[tokio::test]
        async fn an_orphan_chain_header_is_read_without_its_body() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let f1 = h.build("F1");
            let b = h.build_with_difficulty("B", 2);
            h.add(&b);
            h.add(&f1).result.assert_orphaned();
            assert!(!f1.block().body.outputs().is_empty());

            let access = h.db.db_read_access().unwrap();
            let with_body = access.fetch_orphan_chain_block(*f1.hash()).unwrap().unwrap();
            let header_only = access.fetch_chain_header_in_all_chains(f1.hash()).unwrap();

            assert_eq!(header_only, with_body.to_chain_header());
        }

        /// Our chain A <- B <- B2, and on A an orphan F1 <- X <- X2, where X2 is not built. F1 is added to the main
        /// chain while X is built on it, then everything above A is forgotten. Returns F1, X and X2.
        fn with_a_fork_and_ours(
            h: &Harness,
            f1_difficulty: u64,
        ) -> (Arc<ChainBlock>, Arc<ChainBlock>, Arc<ChainBlock>) {
            let a = h.build("A");
            h.add(&a);
            let f1 = h.build_with_difficulty("F1", f1_difficulty);
            h.add(&f1);
            let x = h.build("X");
            h.add(&x);
            let x2 = h.build("X2");
            h.forget_above(1);
            for name in ["B", "B2"] {
                let block = h.build(name);
                h.add(&block);
            }
            (f1, x, x2)
        }

        /// An orphan X with an invalid header is held before its parent F1 arrives. X is dropped when F1 links it,
        /// and F1 is still the tip of its chain, so the node reorgs to it.
        #[tokio::test]
        async fn a_held_child_with_an_invalid_header_does_not_hide_its_parent() {
            let h = Harness::new();
            let (f1, x, _) = with_a_fork_and_ours(&h, 5);
            h.fail_header(&x, invalid_header);
            h.add(&x).result.assert_orphaned();

            let outcome = h.add(&f1);

            let BlockAddResult::ChainReorg { added, .. } = outcome.result else {
                panic!("expected a reorg to F1, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*f1.hash()]);
            assert!(!h.is_orphan(&x));
        }

        /// A block X with an invalid header on the orphan tip F1 is rejected, and F1 stays the tip
        #[tokio::test]
        async fn a_child_with_an_invalid_header_does_not_remove_its_parent_tip() {
            let h = Harness::new();
            let (f1, x, _) = with_a_fork_and_ours(&h, 1);
            h.add(&f1).result.assert_orphaned();
            assert!(h.is_orphan_tip(&f1));
            h.fail_header(&x, invalid_header);

            assert!(h.db.add_block(x.to_arc_block()).is_err());

            assert!(h.is_orphan_tip(&f1));
            assert!(!h.is_orphan(&x));
            assert!(h.is_bad(&x));
        }

        /// A held orphan X with an invalid header is dropped with everything built on it when its parent F1 arrives
        #[tokio::test]
        async fn a_held_child_with_an_invalid_header_is_dropped_with_its_descendants() {
            let h = Harness::new();
            let (f1, x, x2) = with_a_fork_and_ours(&h, 1);
            h.fail_header(&x, invalid_header);
            h.add(&x2).result.assert_orphaned();
            h.add(&x).result.assert_orphaned();

            h.add(&f1).result.assert_orphaned();

            assert!(!h.is_orphan(&x));
            assert!(!h.is_orphan(&x2));
            assert!(h.is_orphan_tip(&f1));
            assert!(!h.is_bad(&x));
        }

        /// A held orphan X that fails the future time limit could be valid later, so only X is dropped; X2 stays,
        /// and F1 is the tip of its chain
        #[tokio::test]
        async fn a_held_child_failing_the_future_time_limit_is_dropped_alone() {
            let h = Harness::new();
            let (f1, x, x2) = with_a_fork_and_ours(&h, 1);
            h.fail_header(&x, future_time_limit);
            h.add(&x2).result.assert_orphaned();
            h.add(&x).result.assert_orphaned();

            h.add(&f1).result.assert_orphaned();

            assert!(!h.is_orphan(&x));
            assert!(h.is_orphan(&x2));
            assert!(h.is_orphan_tip(&f1));
        }

        /// A local fault while validating the held orphan X says nothing about X: the error is returned and nothing
        /// is deleted. The walk failed after F1 was stored, and F1 is left the tip of its chain.
        #[tokio::test]
        async fn a_local_fault_on_a_held_child_deletes_nothing_and_leaves_its_parent_a_tip() {
            let h = Harness::new();
            let (f1, x, x2) = with_a_fork_and_ours(&h, 1);
            h.fail_header(&x, local_fault);
            h.add(&x2).result.assert_orphaned();
            h.add(&x).result.assert_orphaned();

            let err = h.db.add_block(f1.to_arc_block()).unwrap_err();

            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::FatalStorageError(_)
                }),
                "{err:?}"
            );
            assert!(h.is_orphan(&x));
            assert!(h.is_orphan(&x2));
            assert!(h.is_orphan_tip(&f1));
        }

        /// A stored data error is a local fault too: a missing or undecodable row says nothing about the header
        #[tokio::test]
        async fn a_stored_data_error_on_a_held_child_deletes_nothing() {
            let h = Harness::new();
            let (f1, x, x2) = with_a_fork_and_ours(&h, 1);
            h.fail_header(&x, stored_data_fault);
            h.add(&x2).result.assert_orphaned();
            h.add(&x).result.assert_orphaned();

            let err = h.db.add_block(f1.to_arc_block()).unwrap_err();

            assert!(
                matches!(err, ChainStorageError::ValidationError {
                    source: ValidationError::StoredDataError(_)
                }),
                "{err:?}"
            );
            assert!(h.is_orphan(&x));
            assert!(h.is_orphan(&x2));
            assert!(h.is_orphan_tip(&f1));
        }

        /// The fork F1 <- F2 arrives F2 first. Held is S, stronger than F1 alone and as strong as our chain A <- B <-
        /// B2. F2 is the tip of the fork with its own work, which beats S and our chain.
        #[tokio::test]
        async fn a_tip_linked_out_of_order_is_indexed_with_its_own_work() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let s = h.build_with_difficulty("S", 2);
            let f1 = h.build("F1");
            h.add(&f1);
            let f2 = h.build_with_difficulty("F2", 4);
            h.forget_above(1);
            let b = h.build("B");
            h.add(&b);
            let b2 = h.build("B2");
            h.add(&b2);
            h.add(&s).result.assert_orphaned();
            h.add(&f2).result.assert_orphaned();

            let outcome = h.add(&f1);

            let BlockAddResult::ChainReorg { added, removed } = outcome.result else {
                panic!("expected a reorg to F2, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*f1.hash(), *f2.hash()]);
            assert_eq!(hashes(&removed), vec![*b2.hash(), *b.hash()]);
        }

        /// A rewound tip B is indexed with its own work, so it beats the weaker orphan S once the chain is rewound
        #[tokio::test]
        async fn a_rewound_tip_is_indexed_with_its_own_work() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let s = h.build_with_difficulty("S", 2);
            let b = h.build_with_difficulty("B", 5);
            h.add(&b);
            h.add(&s).result.assert_orphaned();

            h.db.rewind_to_height(1).unwrap();

            assert_eq!(h.strongest_tips(), vec![*b.hash()]);
            h.db.swap_to_highest_pow_chain().unwrap();
            assert_eq!(h.tip_hash(), *b.hash());
        }

        /// Our chain outweighs the orphans T1 and T2 on A. Returns them.
        fn with_two_orphan_tips(h: &Harness) -> (Arc<ChainBlock>, Arc<ChainBlock>) {
            let a = h.build("A");
            h.add(&a);
            let t1 = h.build_with_difficulty("T1", 2);
            let t2 = h.build_with_difficulty("T2", 3);
            outweigh_with_our_chain(h, &[]);
            h.add(&t1).result.assert_orphaned();
            h.add(&t2).result.assert_orphaned();
            (t1, t2)
        }

        /// A tip whose orphan is gone is skipped, and a tip indexed with more work than its own is returned with its
        /// own; the next write drops the one and re-indexes the other
        #[tokio::test]
        async fn broken_tips_are_skipped_and_repaired_by_the_next_write() {
            let h = Harness::new();
            let (t1, t2) = with_two_orphan_tips(&h);
            h.index_tip(FixedHash::from([9u8; 32]), U512::MAX);
            h.index_tip(*t1.hash(), U512::MAX - 1);

            assert_eq!(h.strongest_tips(), vec![*t1.hash()]);
            h.db.write(DbTransaction::new()).unwrap();

            assert_eq!(h.strongest_tips(), vec![*t2.hash()]);
            assert_eq!(h.db.db_write_access().unwrap().repair_orphan_chain_tips().unwrap(), 0);
        }

        /// At startup every tip is re-indexed with its own work, which finds a tip indexed with less work than its
        /// own, and a tip whose orphan is gone is dropped
        #[tokio::test]
        async fn startup_repairs_every_orphan_chain_tip() {
            let h = Harness::new();
            let (t1, t2) = with_two_orphan_tips(&h);
            h.index_tip(*t2.hash(), U512::one());
            h.index_tip(FixedHash::from([9u8; 32]), U512::one());
            assert_eq!(h.strongest_tips(), vec![*t1.hash()]);

            h.db.start().unwrap();

            assert_eq!(h.strongest_tips(), vec![*t2.hash()]);
            assert_eq!(
                h.work_of(&t2),
                h.db.db_read_access()
                    .unwrap()
                    .fetch_orphan_chain_tip_by_hash(t2.hash())
                    .unwrap()
                    .unwrap()
                    .accumulated_data()
                    .total_accumulated_difficulty
            );
            assert_eq!(h.db.db_write_access().unwrap().repair_orphan_chain_tips().unwrap(), 0);
        }

        /// Evicting the oldest orphan F1 takes F2, built on it, along. Adding blocks keeps working, and F1 and F2
        /// can be received again.
        #[tokio::test]
        async fn evicting_an_orphan_evicts_what_is_built_on_it() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let f1 = h.build("F1");
            h.add(&f1);
            let f2 = h.build_with_difficulty("F2", 5);
            let extra = outweigh_with_our_chain(&h, &[]);
            h.add(&f1).result.assert_orphaned();
            h.add(&f2).result.assert_orphaned();

            h.db.db_write_access().unwrap().delete_oldest_orphans(0, 1).unwrap();

            assert!(!h.is_orphan(&f1));
            assert!(!h.is_orphan(&f2));
            fall_back_to_height_3(&h, &extra[2..]);
            h.add(&f1).result.assert_orphaned();
            let outcome = h.add(&f2);
            let BlockAddResult::ChainReorg { added, .. } = outcome.result else {
                panic!("expected a reorg to F2, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*f1.hash(), *f2.hash()]);
        }

        /// Near the tip, unlinked orphans are evicted before linked ones, even when they claim a greater height.
        #[tokio::test]
        async fn unlinked_orphans_are_evicted_before_linked_ones() {
            let h = Harness::new();
            let (f1, _x, x2) = with_a_fork_and_ours(&h, 1);
            h.add(&f1).result.assert_orphaned();
            h.add(&x2).result.assert_orphaned();

            h.db.db_write_access().unwrap().delete_oldest_orphans(0, 1).unwrap();

            assert!(h.is_orphan(&f1));
            assert!(!h.is_orphan(&x2));
        }

        /// On an archival node (`pruning_horizon = 0`), linked orphans older than the tip window age out before a new
        /// unlinked orphan at `tip + 1`.
        #[tokio::test]
        async fn stale_linked_orphans_are_evicted_before_near_tip_unlinked_ones() {
            let h = Harness::with_orphan_capacity(3);
            let tip_height = BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW + 10;
            let main_specs = (1..=tip_height)
                .map(|height| {
                    let name = if height == 1 {
                        leaked("M1->GB".to_string())
                    } else {
                        leaked(format!("M{height}->M{}", height - 1))
                    };
                    fixture_spec(name, 1, 120)
                })
                .collect::<Vec<_>>();
            let (_, mainchain) =
                create_main_chain_with_range_proof_type(&h.db, main_specs, Some(RangeProofType::RevealedValue));

            // Fill the orphan pool to capacity with three old, low-height linked fork orphans (heights 2, 3 and 4).
            let mut old_linked = Vec::new();
            for parent_height in [1u64, 2, 3] {
                let parent = mainchain.get(&format!("M{parent_height}")).unwrap().clone();
                let fork_name = leaked(format!("OLD{parent_height}"));
                let spec_name = leaked(format!("{fork_name}->GB"));
                let (_, fork) = create_chained_blocks_with_range_proof_type(
                    &h.db,
                    &[(spec_name, 1, 120)],
                    parent,
                    Some(RangeProofType::RevealedValue),
                );
                let block = fork.get(fork_name).unwrap().clone();
                h.add(&block).result.assert_orphaned();
                assert!(h.is_orphan_tip(&block));
                old_linked.push(block);
            }

            // Build an unlinked orphan at `tip + 1` whose parent at `tip_height` has not arrived yet, then add it so
            // `add_block`'s `cleanup_orphans` must evict one entry.
            let near_tip_parent_anchor = mainchain.get(&format!("M{}", tip_height - 1)).unwrap().clone();
            let (_, unseen_fork) = create_chained_blocks_with_range_proof_type(
                &h.db,
                &[("UNSEEN_P->GB", 1, 120), ("TIP_PLUS_ONE->UNSEEN_P", 1, 120)],
                near_tip_parent_anchor,
                Some(RangeProofType::RevealedValue),
            );
            let tip_plus_one = unseen_fork.get("TIP_PLUS_ONE").unwrap().clone();
            assert_eq!(tip_plus_one.height(), tip_height + 1);

            h.add(&tip_plus_one).result.assert_orphaned();

            // The oldest stale linked orphan (height 2) is evicted while the `tip + 1` unlinked orphan survives.
            assert!(!h.is_orphan(&old_linked[0]));
            assert!(h.is_orphan(&old_linked[1]));
            assert!(h.is_orphan(&old_linked[2]));
            assert!(h.is_orphan(&tip_plus_one));
        }

        /// Within the unlinked group, orphans claiming heights farther from the tip (including far-future heights) are
        /// evicted before honest out-of-order blocks near `tip + 1`.
        #[tokio::test]
        async fn far_from_tip_unlinked_orphans_are_evicted_before_near_tip_ones() {
            let h = Harness::with_orphan_capacity(2);
            let (_f1, _x, near_tip_unlinked) = with_a_fork_and_ours(&h, 1);
            assert_eq!(h.db.get_height().unwrap(), 3);
            assert_eq!(near_tip_unlinked.height(), 4);

            let make_unlinked_at_height = |claimed_height: u64, tag: u8| -> Arc<Block> {
                let mut header = near_tip_unlinked.header().clone();
                header.height = claimed_height;
                header.prev_hash = FixedHash::from([tag; 32]);
                Arc::new(Block::new(header, AggregateBody::empty()))
            };

            let moderate_future = make_unlinked_at_height(50, 0xAA);
            let far_future = make_unlinked_at_height(10_000, 0xBB);
            let moderate_hash = moderate_future.hash();
            let far_hash = far_future.hash();

            h.db.add_block(near_tip_unlinked.to_arc_block())
                .unwrap()
                .result
                .assert_orphaned();
            h.db.add_block(far_future).unwrap().result.assert_orphaned();
            // Adding a third unlinked orphan pushes the pool over capacity (2): the far-future orphan (10_000) is
            // evicted first, leaving `near_tip_unlinked` (4) and `moderate_future` (50).
            h.db.add_block(moderate_future).unwrap().result.assert_orphaned();

            assert!(h.is_orphan(&near_tip_unlinked));
            assert!(
                h.db.db_read_access()
                    .unwrap()
                    .contains(&DbKey::OrphanBlock(moderate_hash))
                    .unwrap()
            );
            assert!(
                !h.db
                    .db_read_access()
                    .unwrap()
                    .contains(&DbKey::OrphanBlock(far_hash))
                    .unwrap()
            );

            // Tightening capacity to 1 evicts `moderate_future` (distance 46) ahead of `near_tip_unlinked` (distance
            // 0), even though both are within `BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW`.
            h.db.db_write_access().unwrap().delete_oldest_orphans(0, 1).unwrap();

            assert!(h.is_orphan(&near_tip_unlinked));
            assert!(
                !h.db
                    .db_read_access()
                    .unwrap()
                    .contains(&DbKey::OrphanBlock(moderate_hash))
                    .unwrap()
            );
        }

        /// The strongest tip Z2 has lost its parent Z1. Trying it drops it, and the next tip V is tried.
        #[tokio::test]
        async fn a_tip_that_does_not_link_is_dropped_and_the_next_tip_tried() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let v = h.build_with_difficulty("V", 5);
            let z1 = h.build("Z1");
            h.add(&z1);
            let z2 = h.build_with_difficulty("Z2", 5);
            let extra = outweigh_with_our_chain(&h, &[]);
            for block in [&v, &z2, &z1] {
                h.add(block).result.assert_orphaned();
            }
            fall_back_to_height_3(&h, &extra[2..]);
            let z2_work = h.work_of(&z2);
            let mut txn = DbTransaction::new();
            txn.delete_orphan(*z1.hash());
            h.db.write(txn).unwrap();
            h.index_tip(*z2.hash(), z2_work);

            let outcome = h.db.swap_to_highest_pow_chain().unwrap();

            let BlockAddResult::ChainReorg { added, .. } = outcome.result else {
                panic!("expected a reorg to V, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*v.hash()]);
            assert!(!h.is_orphan(&z2));
            assert!(outcome.rejected.is_empty());
        }

        /// The public swap reports the change it made, for the caller to publish
        #[tokio::test]
        async fn the_public_swap_returns_the_change() {
            let h = Harness::new();
            let a = h.build("A");
            h.add(&a);
            let v = h.build_with_difficulty("V", 5);
            h.forget_above(1);
            let mut ours = vec![];
            for name in ["B", "B2", "B3", "B4", "B5", "B6"] {
                let block = h.build(name);
                h.add(&block);
                ours.push(block);
            }
            h.add(&v).result.assert_orphaned();
            fall_back_to_height_3(&h, &ours[2..]);

            let outcome = h.db.swap_to_highest_pow_chain().unwrap();

            let BlockAddResult::ChainReorg { added, removed } = outcome.result else {
                panic!("expected a reorg to V, got {}", outcome.result);
            };
            assert_eq!(hashes(&added), vec![*v.hash()]);
            assert_eq!(hashes(&removed), vec![*ours[1].hash(), *ours[0].hash()]);
            assert_eq!(h.tip_hash(), *v.hash());
        }

        fn hashes_of_rejected(outcome: &AddBlockOutcome) -> Vec<(HashOutput, bool)> {
            outcome
                .rejected
                .iter()
                .map(|rejection| (rejection.hash, rejection.blame_sender))
                .collect()
        }
    }

    // ---------------------------------------------------------------------------------------------------------
    // GHSA-3qmx-q9pv-f3m4 deep reorg anchor
    // ---------------------------------------------------------------------------------------------------------

    /// The rule itself, in isolation. Everything below exercises it through the real reorg path; this pins the
    /// properties it has to have, including the ones that are about the rule *not* firing.
    #[test]
    fn the_deep_reorg_anchor_only_fires_when_it_should() {
        const ACTIVATION: u64 = 10_000;
        const WINDOW: u64 = GHSA_DEEP_REORG_CONFIRMATION_WINDOW;

        // Fires: our tip is a full confirmation window past the fork and the fork chain would add blocks from
        // below it. The first case is the exact engagement height, the second a genuinely deep fork.
        assert!(reorg_reintroduces_pre_ghsa_blocks(
            ACTIVATION + WINDOW,
            ACTIVATION - 1,
            ACTIVATION
        ));
        assert!(reorg_reintroduces_pre_ghsa_blocks(ACTIVATION + 5_000, 1, ACTIVATION));

        // Does not fire inside the confirmation window, even though the fork reaches below the activation
        // height. This is the case that partitions honest nodes if the rule is written as an absolute boundary:
        // at tip `activation + 1` a node one block ahead of its neighbour would otherwise permanently refuse a
        // fork the neighbour accepts, and the refusal costs a resync.
        assert!(!reorg_reintroduces_pre_ghsa_blocks(
            ACTIVATION + 1,
            ACTIVATION - 1,
            ACTIVATION
        ));
        assert!(!reorg_reintroduces_pre_ghsa_blocks(
            ACTIVATION + WINDOW - 1,
            ACTIVATION - 1,
            ACTIVATION
        ));
        // ...including the three block reorg across the fork that started all this: tip at the activation
        // height, fork point two below it.
        assert!(!reorg_reintroduces_pre_ghsa_blocks(
            ACTIVATION,
            ACTIVATION - 1,
            ACTIVATION
        ));

        // Does not fire below the fork, which is what keeps initial sync - and ordinary pre-fork operation -
        // working: the node reorgs freely inside the pre-fork range because that range's rules are the pre-fork
        // rules for everyone.
        assert!(!reorg_reintroduces_pre_ghsa_blocks(ACTIVATION - 1, 1, ACTIVATION));
        assert!(!reorg_reintroduces_pre_ghsa_blocks(0, 0, ACTIVATION));

        // Does not fire on a reorg that only adds blocks from the activation height upwards, however far past
        // the window we are: those blocks are subject to the new rules and had to carry real work.
        assert!(!reorg_reintroduces_pre_ghsa_blocks(
            ACTIVATION + WINDOW,
            ACTIVATION,
            ACTIVATION
        ));
        assert!(!reorg_reintroduces_pre_ghsa_blocks(
            ACTIVATION + 100_000,
            ACTIVATION,
            ACTIVATION
        ));

        // Inert where the advisory's fork is unscheduled: the engagement height saturates at `u64::MAX`, which
        // no reachable tip reaches.
        for tip in [0, 1_000, u64::MAX - 1] {
            assert!(!reorg_reintroduces_pre_ghsa_blocks(
                tip,
                0,
                UNSCHEDULED_ACTIVATION_HEIGHT
            ));
        }
        // ...and inert on a network like LocalNet that has the rules from height 0, because no block is below it.
        for tip in [0, 1_000, u64::MAX] {
            assert!(!reorg_reintroduces_pre_ghsa_blocks(tip, 0, 0));
        }
    }

    /// The property the confirmation window exists for, stated directly: *no* reorg shallower than the window is
    /// ever refused, wherever the node's tip happens to be. That is what stops two honest nodes at different
    /// heights from deciding an ordinary reorg differently - the only forks they can disagree about are ones far
    /// deeper than honest chain activity produces.
    ///
    /// The depth of a reorg is `tip - fork point`, and the lowest block it adds sits at `fork point + 1`
    /// (`HeaderFullValidator::check_height` makes that an identity, and header sync computes it as
    /// `split_header.height + 1`), so depth `d` means `lowest_new = tip - d + 1`.
    #[test]
    fn the_deep_reorg_anchor_never_refuses_a_reorg_shallower_than_the_window() {
        const ACTIVATION: u64 = 10_000;
        const WINDOW: u64 = GHSA_DEEP_REORG_CONFIRMATION_WINDOW;

        for tip in [
            0,
            1,
            ACTIVATION - WINDOW,
            ACTIVATION - 2,
            ACTIVATION - 1,
            ACTIVATION,
            ACTIVATION + 1,
            ACTIVATION + WINDOW - 1,
            ACTIVATION + WINDOW,
            ACTIVATION + WINDOW + 1,
            ACTIVATION + 10 * WINDOW,
        ] {
            for depth in 1..=WINDOW {
                let lowest_new = tip.saturating_sub(depth) + 1;
                assert!(
                    !reorg_reintroduces_pre_ghsa_blocks(tip, lowest_new, ACTIVATION),
                    "a {depth} block reorg was refused at tip {tip} (lowest new block {lowest_new})"
                );
            }
        }
    }

    /// LocalNet constants with the advisory's rules scheduled at `activation` instead of on from height 0, so the
    /// anchor has a boundary to guard. Everything else is the stock LocalNet rule set, including the default
    /// chain strength comparer - accumulated difficulty first, height only as a tiebreak - because the whole
    /// point of the fork these tests build is that it is *shorter and heavier* than the chain it replaces, and a
    /// height ordering would never pick it.
    fn rules_with_ghsa_activation_at(activation: u64) -> BaseNodeConsensusManager {
        BaseNodeConsensusManager::builder(Network::LocalNet)
            .add_consensus_constants(
                ConsensusConstantsBuilder::new(Network::LocalNet)
                    .with_effective_from_height(0)
                    .with_derive_monero_coinbase_hasher(false)
                    .build(),
            )
            .add_consensus_constants(
                ConsensusConstantsBuilder::new(Network::LocalNet)
                    .with_effective_from_height(activation)
                    .with_derive_monero_coinbase_hasher(true)
                    .build(),
            )
            .build()
            .unwrap()
    }

    /// The main chain the deep reorg fixture builds has to be longer than the confirmation window before the
    /// anchor can engage at all, which is the only reason it is this long. Four blocks past the window leaves
    /// room for an activation height that is both above the fork chain's lowest block and a full window below
    /// the tip.
    const DEEP_REORG_FIXTURE_CHAIN_LEN: u64 = GHSA_DEEP_REORG_CONFIRMATION_WINDOW + 4;
    /// Every main chain block in the fixture is mined at difficulty 1 - the default `MockValidator` credits the
    /// LocalNet LWMA target, which never leaves its minimum on a chain of evenly spaced blocks - so the fork has
    /// to out-accumulate one unit per main chain block. The fork's blocks carry real proof of work instead, and
    /// `apply_deep_reorg_fork` credits them with it. `mine_to_difficulty` searches for a hash of *exactly* the
    /// requested difficulty, which costs about `difficulty^2` hashes and gives up at 20 000, so this stays well
    /// clear of that ceiling and buys the accumulated difficulty with more blocks instead.
    const DEEP_REORG_FIXTURE_FORK_DIFFICULTY: u64 = 30;
    /// Enough blocks at that difficulty to beat the whole main chain with room to spare.
    const DEEP_REORG_FIXTURE_FORK_LEN: u64 = DEEP_REORG_FIXTURE_CHAIN_LEN / DEEP_REORG_FIXTURE_FORK_DIFFICULTY + 2;

    fn leaked(name: String) -> &'static str {
        Box::leak(name.into_boxed_str())
    }

    fn fixture_spec(name: &'static str, difficulty: u64, block_time: u64) -> crate::test_helpers::BlockSpec {
        crate::test_helpers::BlockSpec::builder()
            .with_name(name)
            .with_block_time(block_time)
            .with_difficulty(Difficulty::from_u64(difficulty).unwrap())
            .finish()
    }

    /// `M1 -> M2 -> ... -> M{DEEP_REORG_FIXTURE_CHAIN_LEN}`, with a much heavier fork rooted at `M2` that
    /// *branches* at its tip: `... -> F{n} -> {E2, D3}`. The branch is not decoration.
    /// `find_orphan_descendant_tips_of` registers a chain tip for every descendant, so a refused fork can have
    /// several tips while `get_orphan_link_main_chain` only ever returns the one linking chain - and an attacker
    /// announcing two near-equal tips on the same refused fork costs nothing under the premise this rule exists
    /// for.
    ///
    /// Returns the harness pieces plus both chains.
    #[allow(clippy::type_complexity)]
    fn deep_reorg_fixture(
        activation: u64,
    ) -> (
        BlockchainDatabase<TempDatabase>,
        HashMap<String, Arc<ChainBlock>>,
        HashMap<String, Arc<ChainBlock>>,
    ) {
        let rules = rules_with_ghsa_activation_at(activation);
        assert_eq!(rules.derived_monero_coinbase_activation_height(), activation);
        let db = crate::test_helpers::blockchain::create_custom_blockchain(rules);

        // Revealed value coinbases: the chain has to be hundreds of blocks long and every validator in this
        // harness is a mock, so paying for a bullet proof per block buys nothing.
        let main_chain_specs = (1..=DEEP_REORG_FIXTURE_CHAIN_LEN)
            .map(|height| {
                let name = if height == 1 {
                    leaked("M1->GB".to_string())
                } else {
                    leaked(format!("M{height}->M{}", height - 1))
                };
                fixture_spec(name, 1, 120)
            })
            .collect::<Vec<_>>();
        let (_, mainchain) = crate::test_helpers::blockchain::create_main_chain_with_range_proof_type(
            &db,
            main_chain_specs,
            Some(RangeProofType::RevealedValue),
        );
        // Initial sync across the boundary: every block above was added one at a time through the very same
        // `handle_possible_reorg` path, with the tip crossing `activation` on the way. The anchor must not have
        // touched any of them.
        assert_eq!(
            db.get_chain_metadata().unwrap().best_block_height(),
            DEEP_REORG_FIXTURE_CHAIN_LEN,
            "syncing through the activation height must be unaffected"
        );

        // The fork's lowest block is at height 3, two below the fork point's successor... and the specs are
        // emitted in non-decreasing height order so that the fixture's shared Merkle tree is written in order.
        // `D3` shares its height with `E2` and gets a different block time so that it cannot collide with it.
        let last_linear_height = DEEP_REORG_FIXTURE_FORK_LEN + 1;
        let mut fork_specs = (0..DEEP_REORG_FIXTURE_FORK_LEN - 1)
            .map(|index| {
                let height = index + 3;
                let name = match index {
                    0 => leaked("C2->GB".to_string()),
                    1 => leaked(format!("F{height}->C2")),
                    _ => leaked(format!("F{height}->F{}", height - 1)),
                };
                fixture_spec(name, DEEP_REORG_FIXTURE_FORK_DIFFICULTY, 120)
            })
            .collect::<Vec<_>>();
        fork_specs.push(fixture_spec(
            leaked(format!("D3->F{last_linear_height}")),
            DEEP_REORG_FIXTURE_FORK_DIFFICULTY - 1,
            121,
        ));
        fork_specs.push(fixture_spec(
            leaked(format!("E2->F{last_linear_height}")),
            DEEP_REORG_FIXTURE_FORK_DIFFICULTY,
            120,
        ));

        let fork_block = mainchain.get("M2").unwrap().clone();
        let (_, reorg_chain) = crate::test_helpers::blockchain::create_chained_blocks_with_range_proof_type(
            &db,
            fork_specs,
            fork_block,
            Some(RangeProofType::RevealedValue),
        );
        assert_eq!(reorg_chain.get("C2").unwrap().height(), 3);
        assert_eq!(
            reorg_chain.get("E2").unwrap().height(),
            reorg_chain.get("D3").unwrap().height()
        );
        assert_ne!(
            reorg_chain.get("D3").unwrap().hash(),
            reorg_chain.get("E2").unwrap().hash()
        );
        (db, mainchain, reorg_chain)
    }

    /// The names of the fork blocks, tip first: `E2`, then its sibling `D3`, then the linear chain back down to
    /// `C2`.
    fn deep_reorg_fork_names_tip_first() -> Vec<String> {
        let mut names = vec!["E2".to_string(), "D3".to_string()];
        for index in (0..DEEP_REORG_FIXTURE_FORK_LEN - 1).rev() {
            let height = index + 3;
            names.push(if index == 0 {
                "C2".to_string()
            } else {
                format!("F{height}")
            });
        }
        names
    }

    /// A header validator that accepts every header and credits it with the proof of work the header actually
    /// carries.
    ///
    /// The default `MockValidator` credits the LWMA *target* difficulty computed from the LocalNet rules, which
    /// sits at its minimum of 1 for every evenly spaced block in this harness - so with it a fork can only win
    /// by being longer than the chain it replaces, and the fork here has to reach hundreds of blocks below a tip
    /// it is only a few blocks taller than. This one reports what `mine_to_difficulty` actually mined, so a
    /// short heavy fork is expressible. It is not more permissive than the mock it replaces: it accepts exactly
    /// the same headers.
    struct PowCreditingHeaderValidator;

    impl<B: BlockchainBackend> HeaderChainLinkedValidator<B> for PowCreditingHeaderValidator {
        fn validate(
            &self,
            _db: &B,
            header: &BlockHeader,
            _prev_header: &BlockHeader,
            _prev_timestamps: &[EpochTime],
            _target_difficulty: Option<AdjustedTarget>,
            _chain_context: HeaderChainContext<'_>,
        ) -> Result<ValidatedHeader, ValidationError> {
            let achieved = sha3x_difficulty(header)?;
            Ok(ValidatedHeader {
                achieved_target: AchievedTargetDifficulty::try_construct(
                    PowAlgorithm::Sha3x,
                    achieved,
                    achieved,
                    achieved,
                )
                .expect("achieved == target"),
                // This harness mines Sha3x only, so there is never a Monero seed to report.
                monero_seed: None,
            })
        }
    }

    /// Feeds the fork in tip-first (so the intermediate blocks are plain orphans) and returns the result of the
    /// call that links it to the main chain - the one that would perform the swap.
    fn apply_deep_reorg_fork(
        db: &BlockchainDatabase<TempDatabase>,
        reorg_chain: &HashMap<String, Arc<ChainBlock>>,
    ) -> BlockAddResult {
        let mock_validator = MockValidator::new(true);
        let header_validator = PowCreditingHeaderValidator;
        let chain_strength_comparer = strongest_chain().by_sha3x_difficulty().build();
        let mut access = db.db_write_access().unwrap();
        let mut names = deep_reorg_fork_names_tip_first();
        let linking_block = names.pop().expect("the fork is not empty");
        assert_eq!(linking_block, "C2");
        for name in names {
            handle_possible_reorg(
                &mut *access,
                &Default::default(),
                &db.consensus_manager,
                &mock_validator,
                &header_validator,
                &*chain_strength_comparer,
                reorg_chain.get(&name).unwrap().to_arc_block(),
            )
            .unwrap()
            .result
            .assert_orphaned();
        }
        handle_possible_reorg(
            &mut *access,
            &Default::default(),
            &db.consensus_manager,
            &mock_validator,
            &header_validator,
            &*chain_strength_comparer,
            reorg_chain.get(&linking_block).unwrap().to_arc_block(),
        )
        .unwrap()
        .result
    }

    /// The activation height that makes the fixture's tip land exactly on the anchor's engagement height: the
    /// fork's lowest block is at 3, so an activation height of 4 is above it, and the tip is
    /// `4 + GHSA_DEEP_REORG_CONFIRMATION_WINDOW`.
    const DEEP_REORG_FIXTURE_ENGAGED_ACTIVATION: u64 = 4;

    /// The attack this exists for: our tip is a full confirmation window past the activation height, and a
    /// heavier fork wants to replace the chain from *below* it, where the forgeable pre-fork verifiers are still
    /// the rules. Refused, and the fork is dropped rather than left to win the tip selection again on the next
    /// block.
    #[tokio::test]
    async fn deep_reorg_anchor_refuses_a_fork_rooted_below_the_activation_height() {
        let (db, mainchain, reorg_chain) = deep_reorg_fixture(DEEP_REORG_FIXTURE_ENGAGED_ACTIVATION);
        assert_eq!(
            db.get_chain_metadata().unwrap().best_block_height(),
            DEEP_REORG_FIXTURE_ENGAGED_ACTIVATION + GHSA_DEEP_REORG_CONFIRMATION_WINDOW,
            "the fixture must put the tip exactly on the anchor's engagement height"
        );

        let result = apply_deep_reorg_fork(&db, &reorg_chain);
        result.assert_orphaned();

        let access = db.db_write_access().unwrap();
        // The chain did not move.
        let tip = access.fetch_last_header().unwrap();
        assert_eq!(
            &tip,
            mainchain
                .get(&format!("M{DEEP_REORG_FIXTURE_CHAIN_LEN}"))
                .unwrap()
                .header()
        );
        // The whole fork - both branches, not just the chain that linked it to the main chain - is gone from the
        // orphan pool, so it cannot mask a legitimate fork behind it forever.
        for name in deep_reorg_fork_names_tip_first() {
            let hash = *reorg_chain.get(&name).unwrap().hash();
            assert!(
                !access.contains(&DbKey::OrphanBlock(hash)).unwrap(),
                "{name} is still an orphan"
            );
            assert!(
                access.fetch_orphan_chain_tip_by_hash(&hash).unwrap().is_none(),
                "{name} is still an orphan chain tip"
            );
        }
        // Nothing is recorded in `bad_blocks`, deliberately: see `refuse_reorg_below_ghsa_activation`. The
        // record cannot survive `insert_bad_block_and_cleanup`'s sweep at this call site in a non-test build -
        // the refusal runs before any rewind, so the sweep's threshold is our own tip, which is above the height
        // being recorded - and making it survive would trade a no-op for an unbounded, remotely grown table.
        let (is_bad, _) = access.bad_block_exists(*reorg_chain.get("C2").unwrap().hash()).unwrap();
        assert!(!is_bad, "the refusal must not pretend to record a bad block");
    }

    /// The same fork and the same tip, with the activation height moved up by one so that the tip is one block
    /// short of the anchor's engagement height. The fork still reaches below the activation height, so an
    /// absolute height boundary would refuse it - and would therefore disagree with every node one block behind
    /// this one, permanently. Inside the window it is allowed.
    #[tokio::test]
    async fn deep_reorg_anchor_allows_a_fork_below_the_activation_height_inside_the_confirmation_window() {
        let activation = DEEP_REORG_FIXTURE_ENGAGED_ACTIVATION + 1;
        let (db, _mainchain, reorg_chain) = deep_reorg_fixture(activation);
        assert_eq!(
            db.get_chain_metadata().unwrap().best_block_height(),
            activation + GHSA_DEEP_REORG_CONFIRMATION_WINDOW - 1,
            "the fixture must put the tip one block below the anchor's engagement height"
        );
        assert!(
            reorg_chain.get("C2").unwrap().height() < activation,
            "the fork must still reach below the activation height, or this tests nothing"
        );

        apply_deep_reorg_fork(&db, &reorg_chain).assert_reorg(
            usize::try_from(DEEP_REORG_FIXTURE_FORK_LEN).unwrap(),
            usize::try_from(DEEP_REORG_FIXTURE_CHAIN_LEN).unwrap() - 2,
        );

        let access = db.db_write_access().unwrap();
        let tip = access.fetch_last_header().unwrap();
        assert_eq!(&tip, reorg_chain.get("E2").unwrap().header());
    }

    /// The whole schedule moved above our tip: the node is still entirely inside the pre-fork range and the
    /// anchor must not engage. This is the case that would break every node syncing history if the rule were
    /// written against the node's *software* rather than its tip.
    #[tokio::test]
    async fn deep_reorg_anchor_is_inert_below_the_activation_height() {
        let (db, _mainchain, reorg_chain) = deep_reorg_fixture(DEEP_REORG_FIXTURE_CHAIN_LEN + 1);
        apply_deep_reorg_fork(&db, &reorg_chain).assert_reorg(
            usize::try_from(DEEP_REORG_FIXTURE_FORK_LEN).unwrap(),
            usize::try_from(DEEP_REORG_FIXTURE_CHAIN_LEN).unwrap() - 2,
        );

        let access = db.db_write_access().unwrap();
        let tip = access.fetch_last_header().unwrap();
        assert_eq!(&tip, reorg_chain.get("E2").unwrap().header());
    }

    /// The boundary case the rule is deliberately phrased to allow: the fork adds blocks from exactly the
    /// activation height upwards, so every block it adds is subject to the new rules and had to do real work.
    /// The tip is far past the engagement height here, so it is the "lowest added block" phrasing doing the
    /// work, not the window.
    #[tokio::test]
    async fn deep_reorg_anchor_allows_a_reorg_that_starts_at_the_activation_height() {
        let (db, _mainchain, reorg_chain) = deep_reorg_fixture(3);
        apply_deep_reorg_fork(&db, &reorg_chain).assert_reorg(
            usize::try_from(DEEP_REORG_FIXTURE_FORK_LEN).unwrap(),
            usize::try_from(DEEP_REORG_FIXTURE_CHAIN_LEN).unwrap() - 2,
        );

        let access = db.db_write_access().unwrap();
        let tip = access.fetch_last_header().unwrap();
        assert_eq!(&tip, reorg_chain.get("E2").unwrap().header());
    }

    /// On a network where the advisory's fork is unscheduled the activation height is `u64::MAX`, so the anchor
    /// can never engage and reorg behaviour is exactly what it is today.
    #[tokio::test]
    async fn deep_reorg_anchor_is_inert_on_an_unscheduled_network() {
        let (db, _mainchain, reorg_chain) = deep_reorg_fixture(UNSCHEDULED_ACTIVATION_HEIGHT);
        apply_deep_reorg_fork(&db, &reorg_chain).assert_reorg(
            usize::try_from(DEEP_REORG_FIXTURE_FORK_LEN).unwrap(),
            usize::try_from(DEEP_REORG_FIXTURE_CHAIN_LEN).unwrap() - 2,
        );

        let access = db.db_write_access().unwrap();
        let tip = access.fetch_last_header().unwrap();
        assert_eq!(&tip, reorg_chain.get("E2").unwrap().header());
    }

    /// A refusal must not wedge the node.
    ///
    /// The refused fork branches at its tip, so `get_orphan_link_main_chain` returns only the chain ending in
    /// `E2` and the sibling `D3` is not in it. Deleting just that chain leaves `D3` in `orphans_db` *and* in
    /// `orphan_chain_tips_db` with its parent deleted out from under it, still claiming more accumulated
    /// difficulty than our chain. `swap_to_highest_pow_chain` then selects it, `get_orphan_link_main_chain`
    /// fails with `InvalidOperation` because the parent is gone, and that error propagates out of `add_block`
    /// before `cleanup_orphans` ever runs - so the node rejects blocks until it is restarted.
    #[tokio::test]
    async fn deep_reorg_anchor_refused_fork_leaves_no_orphan_behind_and_the_node_keeps_accepting_blocks() {
        let (db, mainchain, reorg_chain) = deep_reorg_fixture(DEEP_REORG_FIXTURE_ENGAGED_ACTIVATION);
        let tip_name = format!("M{DEEP_REORG_FIXTURE_CHAIN_LEN}");
        // The next two blocks on the main chain, built before the refusal so that they are the only thing the
        // node is asked to do afterwards.
        let (_, next_blocks) = crate::test_helpers::blockchain::create_chained_blocks_with_range_proof_type(
            &db,
            &[("NEXT->GB", 1, 120), ("NEXT2->NEXT", 1, 120)],
            mainchain.get(&tip_name).unwrap().clone(),
            Some(RangeProofType::RevealedValue),
        );
        let next_block = next_blocks.get("NEXT").unwrap().clone();
        let next_next_block = next_blocks.get("NEXT2").unwrap().clone();

        apply_deep_reorg_fork(&db, &reorg_chain).assert_orphaned();

        {
            let access = db.db_write_access().unwrap();
            for name in deep_reorg_fork_names_tip_first() {
                let hash = *reorg_chain.get(&name).unwrap().hash();
                assert!(
                    !access.contains(&DbKey::OrphanBlock(hash)).unwrap(),
                    "{name} survived the refusal in the orphan pool"
                );
                assert!(
                    access.fetch_orphan_chain_tip_by_hash(&hash).unwrap().is_none(),
                    "{name} survived the refusal as an orphan chain tip"
                );
            }
            assert!(
                access.fetch_strongest_orphan_chain_tips().unwrap().is_empty(),
                "the refused fork left an orphan chain tip behind"
            );
        }

        // And the node is still a working node. The true orphan goes first on purpose: a block whose parent we
        // do not have is the commonest thing on the wire, and it is the case a leftover orphan tip wedges. A
        // true orphan registers no tip of its own, so a stale tip is then the *only* thing
        // `swap_to_highest_pow_chain` can find - it outweighs our chain, `get_orphan_link_main_chain` cannot
        // reach the main chain from it because its parent was deleted, and the resulting `InvalidOperation`
        // comes back out of `add_block`.
        db.add_block(next_next_block.to_arc_block())
            .unwrap()
            .result
            .assert_orphaned();
        db.add_block(next_block.to_arc_block()).unwrap();
        assert_eq!(
            db.get_chain_metadata().unwrap().best_block_height(),
            DEEP_REORG_FIXTURE_CHAIN_LEN + 2
        );
    }

    #[tokio::test]
    async fn test_handle_possible_reorg_target_difficulty_is_correct_case_1() {
        let (result, _blocks) = test_case_handle_possible_reorg(&[
            ("A->GB", 1, 12),
            ("B->A", 10, 40),
            ("C2->B", 20, 69),
            ("D2->C2", 40, 40),
        ])
        .unwrap();
        let mut expected_target_difficulties = vec![];
        expected_target_difficulties.extend(result[0].added_blocks());
        expected_target_difficulties.extend(result[1].added_blocks());
        expected_target_difficulties.extend(result[2].added_blocks());
        expected_target_difficulties.extend(result[3].added_blocks());

        let expected_target_difficulties: Vec<u64> = expected_target_difficulties
            .iter()
            .map(|b| b.accumulated_data().target_difficulty.as_u64())
            .collect();
        assert_eq!(expected_target_difficulties, vec![1, 10, 19, 24]);

        let (result, blocks) = test_case_handle_possible_reorg(&[
            ("A->GB", 1, 12),
            ("B->A", 10, 40),
            ("C->B", 30, 155),
            ("C2->B", 20, 69),
            ("D2->C2", 40, 40),
        ])
        .unwrap();

        result[0].assert_added();
        result[1].assert_added();
        result[2].assert_added();
        result[3].assert_orphaned();
        result[4].assert_reorg(2, 1);

        assert_added_hashes_eq(&result[4], vec!["C2", "D2"], &blocks);
        assert_target_difficulties_eq(&result[4], vec![19, 24]);
    }

    #[tokio::test]
    async fn test_handle_possible_reorg_banked_headers_not_aligned_with_propagated_block() {
        // env_logger::builder().filter_level(log::LevelFilter::Trace).init();  //  > ./target/output.log 2>&1
        // 1. Setup test harness and blockchain
        let test = TestHarness::setup();

        // 2. Create a chain: B1 -> B2 -> B3 -> H4 -> H5 (full blocks)
        let (_, main_chain) = create_main_chain(
            &test.db,
            block_specs!(
                ["B1->GB"],
                ["B2->B1"],
                ["B3->B2"],
                ["H4->B3"],
                ["H5->H4"],
                ["H6->H5"],
                ["H7->H6"]
            ),
        );

        // 3. Collect headers to "bank" (H4, H5, H6, H7)
        let banked_headers: Vec<_> = ["H4".to_string(), "H5".to_string(), "H6".to_string(), "H7".to_string()]
            .iter()
            .map(|n| main_chain.get(&n.clone()).unwrap().to_chain_header())
            .collect();

        // 4. Rewind to height 3 (removes H4, H5, H6, H7)
        let fork_root = main_chain.get("B3").unwrap().clone();
        assert!(
            banked_headers
                .iter()
                .all(|h| test.db.fetch_block_by_hash(*h.hash(), false).unwrap().is_some())
        );
        test.db.rewind_to_height(fork_root.height()).unwrap();
        test.db.cleanup_all_orphans().unwrap();
        assert!(
            banked_headers
                .iter()
                .all(|h| test.db.fetch_block_by_hash(*h.hash(), false).unwrap().is_none())
        );

        // 5. Add banked headers back in (headers only)
        test.db.insert_valid_headers(banked_headers.clone()).unwrap();
        assert!(
            banked_headers
                .iter()
                .all(|h| test.db.fetch_header_by_block_hash(*h.hash()).unwrap().is_some())
        );

        // 6. Create a new block that builds on the fork root (propagated block)
        let (_, reorg_chain) = create_chained_blocks(&test.db, block_specs!(["newB->GB"]), fork_root);
        let new_block = reorg_chain.get("newB").unwrap().clone().to_arc_block();

        // 7/ Reorg the blockchain to add the new block back in
        let result = test.handle_possible_reorg(new_block.clone());

        // 8. Assert that the new propagated block is in the db and banked headers are removed
        assert!(result.is_ok());
        assert!(test.db.fetch_block_by_hash(new_block.hash(), false).unwrap().is_some());
        assert!(
            banked_headers
                .iter()
                .all(|h| test.db.fetch_header_by_block_hash(*h.hash()).unwrap().is_none())
        );
    }

    #[tokio::test]
    async fn out_of_order_blocks_on_synced_ahead_headers_link_when_gap_fills() {
        let test = TestHarness::setup();
        let (_, main_chain) = create_main_chain(
            &test.db,
            block_specs!(
                ["B1->GB"],
                ["B2->B1"],
                ["B3->B2"],
                ["H4->B3"],
                ["H5->H4"],
                ["H6->H5"],
                ["K7->H6"],
                ["K8->K7"]
            ),
        );
        let b3 = main_chain.get("B3").unwrap().clone();
        let h4_block = main_chain.get("H4").unwrap().to_arc_block();
        let h5_block = main_chain.get("H5").unwrap().to_arc_block();
        let h6_block = main_chain.get("H6").unwrap().to_arc_block();
        let k7_block = main_chain.get("K7").unwrap().to_arc_block();
        let k8_block = main_chain.get("K8").unwrap().to_arc_block();
        let synced_ahead_headers: Vec<_> = ["H4", "H5", "H6"]
            .iter()
            .map(|name| main_chain.get(*name).unwrap().to_chain_header())
            .collect();

        // Baseline: with no headers above the best block, the out-of-order blocks link up once H4 arrives
        test.db.rewind_to_height(b3.height()).unwrap();
        test.db.cleanup_all_orphans().unwrap();
        for orphan in [&k8_block, &k7_block, &h6_block, &h5_block] {
            test.db.add_block(orphan.clone()).unwrap().result.assert_orphaned();
        }
        assert_eq!(test.db.orphan_count().unwrap(), 4);
        let control_h4 = test.db.add_block(h4_block.clone()).unwrap();
        assert!(matches!(control_h4.result, BlockAddResult::ChainReorg { .. }));
        assert_eq!(test.db.get_chain_metadata().unwrap().best_block_height(), 8);
        assert_eq!(test.db.fetch_last_header().unwrap().height, 8);
        assert_eq!(test.db.orphan_count().unwrap(), 0);

        // Same sequence with H4..H6 stored as headers above the best block
        test.db.rewind_to_height(b3.height()).unwrap();
        test.db.cleanup_all_orphans().unwrap();
        test.db.insert_valid_headers(synced_ahead_headers).unwrap();
        assert_eq!(test.db.get_chain_metadata().unwrap().best_block_height(), 3);
        assert_eq!(test.db.fetch_last_header().unwrap().height, 6);

        test.db.add_block(k8_block.clone()).unwrap().result.assert_orphaned();
        test.db.add_block(k7_block.clone()).unwrap().result.assert_orphaned();
        assert!(test.db.fetch_orphan(k7_block.hash()).is_ok());
        assert!(test.db.fetch_orphan(k8_block.hash()).is_ok());

        test.db.add_block(h6_block.clone()).unwrap().result.assert_orphaned();
        test.db.add_block(h5_block.clone()).unwrap().result.assert_orphaned();
        assert!(test.db.fetch_orphan(h6_block.hash()).is_ok());
        assert!(test.db.fetch_orphan(h5_block.hash()).is_ok());
        assert_eq!(test.db.orphan_count().unwrap(), 4);

        let h4_result = test.db.add_block(h4_block).unwrap();
        assert!(matches!(h4_result.result, BlockAddResult::ChainReorg { .. }));
        assert_eq!(test.db.get_chain_metadata().unwrap().best_block_height(), 8);
        assert_eq!(test.db.fetch_last_header().unwrap().height, 8);
        assert_eq!(test.db.orphan_count().unwrap(), 0);
    }

    #[tokio::test]
    async fn block_on_synced_ahead_header_is_held_without_tip() {
        let test = TestHarness::setup();
        let (_, main_chain) = create_main_chain(
            &test.db,
            block_specs!(
                ["B1->GB"],
                ["B2->B1"],
                ["B3->B2"],
                ["H4->B3"],
                ["H5->H4"],
                ["H6->H5"],
                ["K7->H6"]
            ),
        );
        let b3 = main_chain.get("B3").unwrap().clone();
        let k7_block = main_chain.get("K7").unwrap().to_arc_block();
        let synced_ahead_headers: Vec<_> = ["H4", "H5", "H6"]
            .iter()
            .map(|name| main_chain.get(*name).unwrap().to_chain_header())
            .collect();
        test.db.rewind_to_height(b3.height()).unwrap();
        test.db.cleanup_all_orphans().unwrap();
        test.db.insert_valid_headers(synced_ahead_headers).unwrap();

        test.db.add_block(k7_block.clone()).unwrap().result.assert_orphaned();

        assert!(test.db.fetch_orphan(k7_block.hash()).is_ok());
        assert!(
            test.db
                .db_read_access()
                .unwrap()
                .fetch_orphan_chain_tip_by_hash(&k7_block.hash())
                .unwrap()
                .is_none()
        );
        assert_eq!(test.db.get_chain_metadata().unwrap().best_block_height(), 3);
        assert_eq!(test.db.fetch_last_header().unwrap().height, 6);
    }

    #[tokio::test]
    async fn ascending_blocks_on_synced_ahead_headers_link_when_gap_fills() {
        let test = TestHarness::setup();
        let (_, main_chain) = create_main_chain(
            &test.db,
            block_specs!(
                ["B1->GB"],
                ["B2->B1"],
                ["B3->B2"],
                ["H4->B3"],
                ["H5->H4"],
                ["H6->H5"],
                ["K7->H6"]
            ),
        );
        let b3 = main_chain.get("B3").unwrap().clone();
        let h4_block = main_chain.get("H4").unwrap().to_arc_block();
        let synced_ahead_headers: Vec<_> = ["H4", "H5", "H6"]
            .iter()
            .map(|name| main_chain.get(*name).unwrap().to_chain_header())
            .collect();
        test.db.rewind_to_height(b3.height()).unwrap();
        test.db.cleanup_all_orphans().unwrap();
        test.db.insert_valid_headers(synced_ahead_headers).unwrap();

        // Each parent is a header above the best block whose body, if held, is not linked to the main chain
        for name in ["H5", "H6", "K7"] {
            let block = main_chain.get(name).unwrap().to_arc_block();
            test.db.add_block(block.clone()).unwrap().result.assert_orphaned();
        }
        for name in ["H5", "H6", "K7"] {
            let hash = main_chain.get(name).unwrap().to_arc_block().hash();
            assert!(test.db.fetch_orphan(hash).is_ok(), "{name} must be held");
            assert!(
                test.db
                    .db_read_access()
                    .unwrap()
                    .fetch_orphan_chain_tip_by_hash(&hash)
                    .unwrap()
                    .is_none(),
                "{name} must not be a tip"
            );
        }

        let h4_result = test.db.add_block(h4_block).unwrap();
        assert!(matches!(h4_result.result, BlockAddResult::ChainReorg { .. }));
        assert_eq!(test.db.get_chain_metadata().unwrap().best_block_height(), 7);
        assert_eq!(test.db.fetch_last_header().unwrap().height, 7);
        assert_eq!(test.db.orphan_count().unwrap(), 0);
    }

    #[tokio::test]
    async fn orphans_held_on_synced_blocks_link_after_block_sync() {
        let test = TestHarness::setup();
        let (_, main_chain) = create_main_chain(
            &test.db,
            block_specs!(
                ["B1->GB"],
                ["B2->B1"],
                ["B3->B2"],
                ["H4->B3"],
                ["H5->H4"],
                ["H6->H5"],
                ["K7->H6"],
                ["K8->K7"]
            ),
        );
        let b3 = main_chain.get("B3").unwrap().clone();
        let k7_block = main_chain.get("K7").unwrap().to_arc_block();
        let k8_block = main_chain.get("K8").unwrap().to_arc_block();
        let synced_ahead_headers: Vec<_> = ["H4", "H5", "H6"]
            .iter()
            .map(|name| main_chain.get(*name).unwrap().to_chain_header())
            .collect();
        test.db.rewind_to_height(b3.height()).unwrap();
        test.db.cleanup_all_orphans().unwrap();
        test.db.insert_valid_headers(synced_ahead_headers).unwrap();
        test.db.add_block(k7_block.clone()).unwrap().result.assert_orphaned();
        test.db.add_block(k8_block.clone()).unwrap().result.assert_orphaned();

        // Block sync commits the bodies directly, without walking the orphans held on them
        for name in ["H4", "H5", "H6"] {
            let block = main_chain.get(name).unwrap().clone();
            let mut txn = DbTransaction::new();
            txn.delete_orphan(*block.hash())
                .insert_tip_block_body(block.clone())
                .set_best_block(
                    block.height(),
                    *block.hash(),
                    block.accumulated_data().total_accumulated_difficulty,
                    block.header().prev_hash,
                    block.header().timestamp.as_u64(),
                );
            test.db.write(txn).unwrap();
        }
        assert_eq!(test.db.get_chain_metadata().unwrap().best_block_height(), 6);

        let outcome = test.db.swap_to_highest_pow_chain().unwrap();
        let added: Vec<_> = outcome.result.added_blocks().iter().map(|b| *b.hash()).collect();
        assert_eq!(added, vec![k7_block.hash(), k8_block.hash()]);
        assert!(outcome.rejected.is_empty());
        assert_eq!(test.db.get_chain_metadata().unwrap().best_block_height(), 8);
        assert_eq!(test.db.orphan_count().unwrap(), 0);

        // Nothing is held on the tip now, so the chain is unchanged and the tip does not become an orphan tip
        let outcome = test.db.swap_to_highest_pow_chain().unwrap();
        assert!(!outcome.result.was_chain_modified());
        assert_eq!(test.db.get_chain_metadata().unwrap().best_block_height(), 8);
        assert!(
            test.db
                .db_read_access()
                .unwrap()
                .fetch_orphan_chain_tip_by_hash(&k8_block.hash())
                .unwrap()
                .is_none()
        );
    }

    /// Holds `blocks` as orphans with no accumulated data, the way blocks are held on a header with no body yet
    fn hold_unlinked(db: &BlockchainDatabase<TempDatabase>, blocks: &[&Arc<ChainBlock>]) {
        let mut txn = DbTransaction::new();
        for block in blocks {
            txn.insert_orphan(block.to_arc_block());
        }
        db.write(txn).unwrap();
    }

    fn is_linked(db: &BlockchainDatabase<TempDatabase>, block: &ChainBlock) -> bool {
        db.db_read_access()
            .unwrap()
            .fetch_orphan_chain_block(*block.hash())
            .unwrap()
            .is_some()
    }

    fn is_orphan_tip(db: &BlockchainDatabase<TempDatabase>, block: &ChainBlock) -> bool {
        db.db_read_access()
            .unwrap()
            .fetch_orphan_chain_tip_by_hash(block.hash())
            .unwrap()
            .is_some()
    }

    #[tokio::test]
    async fn held_orphans_link_on_a_main_chain_block_with_a_linked_child() {
        let test = TestHarness::setup();
        let (_, main_chain) = create_main_chain(&test.db, block_specs!(["A1->GB"], ["A2->A1"], ["A3->A2"], ["A4->A3"]));
        let a1 = main_chain.get("A1").unwrap().clone();
        let (_, linked) = create_chained_blocks(&test.db, block_specs!(["L2->GB"]), a1.clone());
        let l2 = linked.get("L2").unwrap().clone();
        test.db.add_block(l2.to_arc_block()).unwrap().result.assert_orphaned();
        let l2_linked = test
            .db
            .db_read_access()
            .unwrap()
            .fetch_orphan_chain_block(*l2.hash())
            .unwrap()
            .unwrap();
        let (_, held) = create_chained_blocks(&test.db, block_specs!(["U2->GB"], ["U3->U2"]), a1);
        let (u2, u3) = (held.get("U2").unwrap(), held.get("U3").unwrap());
        hold_unlinked(&test.db, &[u2, u3]);

        let outcome = test.db.swap_to_highest_pow_chain().unwrap();

        assert!(!outcome.result.was_chain_modified());
        assert!(is_linked(&test.db, u2));
        assert!(!is_orphan_tip(&test.db, u2));
        assert!(is_orphan_tip(&test.db, u3));
        let l2_after = test
            .db
            .db_read_access()
            .unwrap()
            .fetch_orphan_chain_block(*l2.hash())
            .unwrap()
            .unwrap();
        assert_eq!(l2_after.accumulated_data(), l2_linked.accumulated_data());
        assert!(is_orphan_tip(&test.db, &l2));
    }

    #[tokio::test]
    async fn held_orphans_link_on_a_block_at_but_not_below_the_pruned_height() {
        let test = TestHarness::setup();
        let (_, main_chain) = create_main_chain(&test.db, block_specs!(["A1->GB"], ["A2->A1"], ["A3->A2"]));
        let (a1, a2) = (
            main_chain.get("A1").unwrap().clone(),
            main_chain.get("A2").unwrap().clone(),
        );
        let mut txn = DbTransaction::new();
        txn.set_pruned_height(a2.height());
        test.db.write(txn).unwrap();
        let (_, below) = create_chained_blocks(&test.db, block_specs!(["U2->GB"]), a1);
        let u2 = below.get("U2").unwrap();
        let (_, at) = create_chained_blocks(&test.db, block_specs!(["V3->GB"], ["V4->V3"]), a2);
        let (v3, v4) = (at.get("V3").unwrap(), at.get("V4").unwrap());
        hold_unlinked(&test.db, &[u2, v3, v4]);

        test.db.swap_to_highest_pow_chain().unwrap();

        assert_eq!(*test.db.get_chain_metadata().unwrap().best_block_hash(), *v4.hash());
        assert!(!is_linked(&test.db, u2));
        assert!(!is_orphan_tip(&test.db, u2));
    }

    #[tokio::test]
    async fn held_orphans_on_a_header_above_the_best_block_are_not_linked() {
        let test = TestHarness::setup();
        let (_, main_chain) = create_main_chain(
            &test.db,
            block_specs!(["B1->GB"], ["B2->B1"], ["B3->B2"], ["H4->B3"], ["H5->H4"]),
        );
        let b3 = main_chain.get("B3").unwrap().clone();
        let h5 = main_chain.get("H5").unwrap().clone();
        test.db.rewind_to_height(b3.height()).unwrap();
        test.db.cleanup_all_orphans().unwrap();
        test.db
            .insert_valid_headers(vec![main_chain.get("H4").unwrap().to_chain_header()])
            .unwrap();
        test.db.add_block(h5.to_arc_block()).unwrap().result.assert_orphaned();

        let outcome = test.db.swap_to_highest_pow_chain().unwrap();

        assert!(!outcome.result.was_chain_modified());
        assert_eq!(*test.db.get_chain_metadata().unwrap().best_block_hash(), *b3.hash());
        assert!(test.db.fetch_orphan(*h5.hash()).is_ok());
        assert!(!is_linked(&test.db, &h5));
        assert!(!is_orphan_tip(&test.db, &h5));
    }

    /// The real header validator, except that the header named in `fault` fails with a storage error, a local fault
    struct FaultingHeaderValidator {
        inner: HeaderFullValidator,
        fault: Arc<sync::Mutex<Option<HashOutput>>>,
    }

    impl HeaderChainLinkedValidator<TempDatabase> for FaultingHeaderValidator {
        fn validate(
            &self,
            db: &TempDatabase,
            header: &BlockHeader,
            prev_header: &BlockHeader,
            prev_timestamps: &[EpochTime],
            target_difficulty: Option<AdjustedTarget>,
            chain_context: HeaderChainContext<'_>,
        ) -> Result<ValidatedHeader, ValidationError> {
            if *self.fault.lock().unwrap() == Some(header.hash()) {
                return Err(ValidationError::FatalStorageError("test fault".to_string()));
            }
            HeaderChainLinkedValidator::validate(
                &self.inner,
                db,
                header,
                prev_header,
                prev_timestamps,
                target_difficulty,
                chain_context,
            )
        }
    }

    /// A store with mock body validators and a `FaultingHeaderValidator`, with a handle to set its fault
    fn create_store_with_faulting_header_validator()
    -> (BlockchainDatabase<TempDatabase>, Arc<sync::Mutex<Option<HashOutput>>>) {
        let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
        let fault = Arc::new(sync::Mutex::new(None));
        let validators = Validators::new(
            MockValidator::new(true),
            FaultingHeaderValidator {
                inner: HeaderFullValidator::new(
                    rules.clone(),
                    DifficultyCalculator::new(rules.clone(), Default::default()),
                ),
                fault: fault.clone(),
            },
            MockValidator::new(true),
        );
        let db = crate::test_helpers::blockchain::create_store_with_consensus_and_validators(rules, validators);
        (db, fault)
    }

    #[tokio::test]
    async fn held_orphans_link_on_one_main_chain_block_when_another_fails_to_link() {
        let (db, fault) = create_store_with_faulting_header_validator();
        let (_, main_chain) = create_main_chain(&db, block_specs!(["A1->GB"], ["A2->A1"], ["A3->A2"]));
        let (a1, a2) = (
            main_chain.get("A1").unwrap().clone(),
            main_chain.get("A2").unwrap().clone(),
        );
        // A1 is walked first and stops on X2 with a local fault
        let (_, faulting) = create_chained_blocks(&db, block_specs!(["X2->GB"]), a1);
        let x2 = faulting.get("X2").unwrap();
        *fault.lock().unwrap() = Some(*x2.hash());
        let (_, bad_fork) = create_chained_blocks(&db, block_specs!(["Y3->GB"]), a2.clone());
        let mut y3 = bad_fork.get("Y3").unwrap().block().clone();
        // Below the median of the previous timestamps
        y3.header.timestamp = EpochTime::from(0);
        let y3_hash = y3.hash();
        let (_, good_fork) = create_chained_blocks(&db, block_specs!(["G3->GB"], ["G4->G3"]), a2);
        let (g3, g4) = (good_fork.get("G3").unwrap(), good_fork.get("G4").unwrap());
        hold_unlinked(&db, &[x2, g3, g4]);
        let mut txn = DbTransaction::new();
        txn.insert_orphan(Arc::new(y3));
        db.write(txn).unwrap();

        let outcome = db.swap_to_highest_pow_chain().unwrap();

        let added: Vec<_> = outcome.result.added_blocks().iter().map(|b| *b.hash()).collect();
        assert_eq!(added, vec![*g3.hash(), *g4.hash()]);
        assert_eq!(*db.get_chain_metadata().unwrap().best_block_hash(), *g4.hash());
        assert!(db.fetch_orphan(*x2.hash()).is_ok());
        assert!(!is_linked(&db, x2));
        assert!(db.fetch_orphan(y3_hash).is_err());
    }

    #[tokio::test]
    async fn orphans_linked_before_a_walk_stops_are_tips() {
        let (db, fault) = create_store_with_faulting_header_validator();
        let (_, main_chain) = create_main_chain(&db, block_specs!(["A1->GB"], ["A2->A1"], ["A3->A2"]));
        let a1 = main_chain.get("A1").unwrap().clone();
        let (_, held) = create_chained_blocks(&db, block_specs!(["P2->GB"], ["P3->P2"], ["P4->P3"], ["P5->P4"]), a1);
        let [p2, p3, p4, p5] = ["P2", "P3", "P4", "P5"].map(|name| held.get(name).unwrap());
        *fault.lock().unwrap() = Some(*p5.hash());
        hold_unlinked(&db, &[p2, p3, p4, p5]);

        let outcome = db.swap_to_highest_pow_chain().unwrap();

        let added: Vec<_> = outcome.result.added_blocks().iter().map(|b| *b.hash()).collect();
        assert_eq!(added, vec![*p2.hash(), *p3.hash(), *p4.hash()]);
        assert_eq!(*db.get_chain_metadata().unwrap().best_block_hash(), *p4.hash());
        assert!(db.fetch_orphan(*p5.hash()).is_ok());
        assert!(!is_linked(&db, p5));
    }

    #[tokio::test]
    async fn held_orphans_link_next_to_a_sibling_with_an_unknown_version() {
        let (db, _) = create_store_with_faulting_header_validator();
        let (_, main_chain) = create_main_chain(&db, block_specs!(["A1->GB"], ["A2->A1"]));
        let a2 = main_chain.get("A2").unwrap().clone();
        let (_, bad_fork) = create_chained_blocks(&db, block_specs!(["B3->GB"]), a2.clone());
        let mut b3 = bad_fork.get("B3").unwrap().block().clone();
        b3.header.version = u16::MAX;
        let b3_hash = b3.hash();
        let mut txn = DbTransaction::new();
        txn.insert_orphan(Arc::new(b3));
        db.write(txn).unwrap();
        let (_, good_fork) = create_chained_blocks(&db, block_specs!(["G3->GB"]), a2);
        let g3 = good_fork.get("G3").unwrap();
        hold_unlinked(&db, &[g3]);

        db.swap_to_highest_pow_chain().unwrap();

        assert_eq!(*db.get_chain_metadata().unwrap().best_block_hash(), *g3.hash());
        assert!(db.fetch_orphan(b3_hash).is_err());
    }

    #[ignore]
    #[tokio::test]
    async fn test_handle_possible_reorg_target_difficulty_is_correct_case_2() {
        // Test a straight chain to get the correct target difficulty. The block times must be reduced so that the
        // difficulty changes
        let (result, _blocks) = test_case_handle_possible_reorg(&[
            ("A->GB", 1, 12),
            ("B2->A", 10, 40),
            ("C2->B2", 20, 70),
            ("D2->C2", 25, 70),
            ("E2->D2", 30, 70),
        ])
        .unwrap();
        let mut expected_target_difficulties = vec![];
        expected_target_difficulties.extend(result[0].added_blocks());
        expected_target_difficulties.extend(result[1].added_blocks());
        expected_target_difficulties.extend(result[2].added_blocks());
        expected_target_difficulties.extend(result[3].added_blocks());
        expected_target_difficulties.extend(result[4].added_blocks());
        let expected_target_difficulties: Vec<u64> = expected_target_difficulties
            .iter()
            .map(|b| b.accumulated_data().target_difficulty.as_u64())
            .collect();
        assert_eq!(expected_target_difficulties, vec![1, 10, 19, 23, 26]);

        // Now do a reorg to make sure the target difficulties are the same
        let (result, blocks) = test_case_handle_possible_reorg(&[
            ("A->GB", 1, 12),
            ("B->A", 35, 200),
            ("C->B", 35, 200),
            ("B2->A", 10, 40),
            ("C2->B2", 20, 70),
            ("D2->C2", 25, 70),
            ("E2->D2", 30, 70),
        ])
        .unwrap();
        result[0].assert_added();
        result[1].assert_added();
        result[2].assert_added();
        result[3].assert_orphaned();
        result[4].assert_orphaned();
        result[5].assert_orphaned();
        result[6].assert_reorg(4, 2);

        assert_added_hashes_eq(&result[6], vec!["B2", "C2", "D2", "E2"], &blocks);
        assert_target_difficulties_eq(&result[6], vec![10, 19, 23, 26]);
    }

    #[ignore]
    #[tokio::test]
    async fn test_handle_possible_reorg_accum_difficulty_is_correct_case_1() {
        let (result, _blocks) = test_case_handle_possible_reorg(&[
            ("A0->GB", 1, 120), // Chain 0 at 2
            ("B0->A0", 1, 120), // Chain 0 at 3
            ("C0->B0", 1, 120), // Chain 0 at 4
            ("A1->C0", 2, 120), // Chain 1 at 6
            ("B1->A1", 2, 120), // Chain 1 at 8
            ("C1->B1", 2, 120), // Chain 1 at 10
            ("A2->C0", 2, 120), // Chain 2 at 6
            ("B2->A2", 2, 120), // Chain 2 at 8
            ("C2->B2", 2, 120), // Chain 2 at 10
            ("D2->C2", 1, 120), // Chain 2 at 11
            ("D1->C1", 1, 120), // Chain 1 at 11
            ("E1->D1", 1, 120), // Chain 1 at 12
            ("E2->D2", 1, 120), // Chain 2 at 12
        ])
        .unwrap();

        result[0].assert_added();
        result[1].assert_added();
        result[2].assert_added();

        assert_difficulty_eq(&result[0], vec![2.into()]);
        assert_difficulty_eq(&result[1], vec![3.into()]);
        assert_difficulty_eq(&result[2], vec![4.into()]);

        result[3].assert_added();
        result[4].assert_added();
        result[5].assert_added();

        assert_difficulty_eq(&result[3], vec![6.into()]);
        assert_difficulty_eq(&result[4], vec![8.into()]);
        assert_difficulty_eq(&result[5], vec![10.into()]);

        result[6].assert_orphaned();
        result[7].assert_orphaned();
        result[8].assert_orphaned();

        // ("D2->C2", 1, 120),   // Chain 2 at 11
        result[9].assert_reorg(4, 3);
        assert_difficulty_eq(&result[9], vec![6.into(), 8.into(), 10.into(), 11.into()]);

        // ("D1->C1", 1, 120),   // Chain 1 at 11
        result[10].assert_orphaned();

        // ("E1->D1", 1, 120),   // Chain 1 at 12
        result[11].assert_reorg(5, 4);
        assert_difficulty_eq(&result[11], vec![6.into(), 8.into(), 10.into(), 11.into(), 12.into()]);

        // ("E2->D2", 1, 120),   // Chain 2 at 12
        result[12].assert_orphaned();
    }

    fn check_whole_chain(db: &mut TempDatabase) {
        let mut h = db.fetch_chain_metadata().unwrap().best_block_height();
        while h > 0 {
            // fetch_chain_header_by_height will error if there are internal inconsistencies
            db.fetch_chain_header_by_height(h).unwrap();
            h -= 1;
        }
    }

    fn assert_added_hashes_eq(
        result: &BlockAddResult,
        block_names: Vec<&str>,
        blocks: &HashMap<String, Arc<ChainBlock>>,
    ) {
        let added = result.added_blocks();
        assert_eq!(
            added.iter().map(|b| b.hash()).collect::<Vec<_>>(),
            block_names
                .iter()
                .map(|b| blocks.get(*b).unwrap().hash())
                .collect::<Vec<_>>()
        );
    }

    fn assert_difficulty_eq(result: &BlockAddResult, values: Vec<U512>) {
        let accum_difficulty: Vec<U512> = result
            .added_blocks()
            .iter()
            .map(|cb| cb.accumulated_data().total_accumulated_difficulty)
            .collect();
        assert_eq!(accum_difficulty, values);
    }

    fn assert_target_difficulties_eq(result: &BlockAddResult, values: Vec<u64>) {
        let accum_difficulty: Vec<u64> = result
            .added_blocks()
            .iter()
            .map(|cb| cb.accumulated_data().target_difficulty.as_u64())
            .collect();
        assert_eq!(accum_difficulty, values);
    }

    struct TestHarness {
        db: BlockchainDatabase<TempDatabase>,
        config: BlockchainDatabaseConfig,
        consensus: BaseNodeConsensusManager,
        chain_strength_comparer: Box<dyn ChainStrengthComparer>,
        post_orphan_body_validator: Box<dyn CandidateBlockValidator<TempDatabase>>,
        header_validator: Box<dyn HeaderChainLinkedValidator<TempDatabase>>,
    }

    impl TestHarness {
        pub fn setup() -> Self {
            let consensus = create_consensus_rules();
            let db = create_new_blockchain();
            let difficulty_calculator = DifficultyCalculator::new(consensus.clone(), Default::default());
            let header_validator = Box::new(HeaderFullValidator::new(consensus.clone(), difficulty_calculator));
            let post_orphan_body_validator = Box::new(MockValidator::new(true));
            let chain_strength_comparer = strongest_chain().by_sha3x_difficulty().build();
            Self {
                db,
                config: Default::default(),
                consensus,
                chain_strength_comparer,
                header_validator,
                post_orphan_body_validator,
            }
        }

        pub fn db_write_access(&self) -> sync::RwLockWriteGuard<'_, TempDatabase> {
            self.db.db_write_access().unwrap()
        }

        pub fn handle_possible_reorg(&self, block: Arc<Block>) -> Result<BlockAddResult, ChainStorageError> {
            let mut access = self.db_write_access();
            handle_possible_reorg(
                &mut *access,
                &self.config,
                &self.consensus,
                &*self.post_orphan_body_validator,
                &*self.header_validator,
                &*self.chain_strength_comparer,
                block,
            )
            .map(|outcome| outcome.result)
        }
    }

    #[allow(clippy::type_complexity)]
    fn test_case_handle_possible_reorg<T: Into<BlockSpecs>>(
        blocks: T,
    ) -> Result<(Vec<BlockAddResult>, HashMap<String, Arc<ChainBlock>>), ChainStorageError> {
        let test = TestHarness::setup();
        let genesis_block = test
            .db
            .fetch_block(0, true)
            .unwrap()
            .try_into_chain_block()
            .map(Arc::new)
            .unwrap();
        let (block_names, chain) = { create_chained_blocks(&test.db, blocks, genesis_block) };

        let mut results = vec![];
        for name in block_names {
            let block = chain.get(&name.to_string()).unwrap();
            debug!(
                "Testing handle_possible_reorg for block {} ({}, parent = {})",
                block.height(),
                block.hash(),
                block.header().prev_hash,
            );
            results.push(test.handle_possible_reorg(block.to_arc_block()).unwrap());
        }
        Ok((results, chain))
    }

    // ---------------------------------------------------------------------------------------------------------
    // GHSA-3qmx-q9pv-f3m4 accumulated data repair: LMDB migration v8 plus the strict rebuild it arms
    // ---------------------------------------------------------------------------------------------------------

    /// These tests meet the migration the way the field meets it: a chain is built and brought to the state a
    /// pre-fork binary would have left it in, the database is closed, its migration version is put back, and it is
    /// reopened under the post-fork rules. Reopening is what runs the migration, and - when the migration arms the
    /// rebuild - what starts the background walk, so most of them are `#[tokio::test]`.
    mod c29_target_difficulty_repair {
        use std::{path::Path, time::Duration as StdDuration};

        use tari_transaction_components::consensus::ConsensusConstants;

        use super::*;
        use crate::{
            chain_storage::{AccumulatedDataRebuildStatus, lmdb_db::rewind_migration_version_for_test},
            test_helpers::blockchain::{
                create_custom_blockchain_at_path,
                create_main_chain_with_range_proof_type,
                create_orphan_chain,
            },
        };

        /// The window MainNet used before the fork, and the one its activation entry moves it to.
        const PRE_FORK_WINDOW: u64 = 90;
        const POST_FORK_WINDOW: u64 = 45;
        /// Above `PRE_FORK_WINDOW`, so the long window is full by the time the fork arrives. That is the only way
        /// the two windows can be averaging different samples, which is the whole mechanism under test.
        const ACTIVATION: u64 = 100;
        const CHAIN_LEN: u64 = 110;
        /// The version the migration must be put back to for the v8 block to run on reopen.
        const PRE_MIGRATION_VERSION: u64 = 8;

        /// Every block is mined to exactly this. `mine_to_difficulty` searches for an *exact* match against a
        /// 20,000 nonce budget, and the chance of hitting difficulty `d` on a given nonce is `1/(d(d+1))`, so the
        /// value has to stay low enough that 110 blocks in a row all land. It also has to stay above every target
        /// the LWMA can produce here, or a block would fail its own difficulty check during the rebuild.
        const ACHIEVED: u64 = 40;
        /// Keeps the LWMA off its lower clamp. Clamped targets are equal whatever the window length is, which
        /// would make the whole fixture vacuous.
        const MIN_TARGET: u64 = 15;
        /// A burst of fast blocks, placed so that it falls *inside* the 90 block window at the activation height
        /// and *outside* the 45 block one (which only reaches back to `ACTIVATION - POST_FORK_WINDOW`). Relying on
        /// a drift instead does not work: the LWMA damps a constant solve time away, and anything steep enough to
        /// survive the damping runs the target past `ACHIEVED` within a few blocks of the genesis block.
        const BURST: u64 = 40;
        const BURST_LEN: u64 = 14;

        fn constants(bipartite: bool, window: u64, from: u64) -> ConsensusConstants {
            ConsensusConstantsBuilder::new(Network::LocalNet)
                .clear_proof_of_work()
                // `BlockSpec` mines at a fixed difficulty regardless of the consensus target, so the backoff would
                // reject the second consecutive Sha3x block for not clearing its 2x target. MainNet leaves the cap
                // disabled across this fork in any case.
                .with_pow_backoff_cap(POW_BACKOFF_DISABLED)
                .add_proof_of_work(PowAlgorithm::Sha3x, PowAlgorithmConstants {
                    min_difficulty: Difficulty::from_u64(MIN_TARGET).unwrap(),
                    max_difficulty: Difficulty::max(),
                    target_time: 120,
                })
                .with_difficulty_block_window(window)
                .with_bipartite_cuckaroo_verification(bipartite)
                .with_effective_from_height(from)
                .build()
        }

        /// Two entries, the second carrying the fork: the bipartite verifier (which is what
        /// `bipartite_cuckaroo_activation_height` reads) and the narrower difficulty window, exactly as MainNet's
        /// `con_7` does.
        fn rules(activation: u64, post_fork_window: u64) -> BaseNodeConsensusManager {
            BaseNodeConsensusManager::builder(Network::LocalNet)
                .add_consensus_constants(constants(false, PRE_FORK_WINDOW, 0))
                .add_consensus_constants(constants(true, post_fork_window, activation))
                .build()
                .unwrap()
        }

        /// Rules in which nothing ever turns the bipartite verifier on, i.e. an unscheduled network.
        fn rules_unscheduled() -> BaseNodeConsensusManager {
            BaseNodeConsensusManager::builder(Network::LocalNet)
                .add_consensus_constants(constants(false, PRE_FORK_WINDOW, 0))
                .build()
                .unwrap()
        }

        /// Rules in which the base entry already carries the fix, i.e. LocalNet: activation height 0.
        fn rules_active_from_genesis() -> BaseNodeConsensusManager {
            BaseNodeConsensusManager::builder(Network::LocalNet)
                .add_consensus_constants(constants(true, POST_FORK_WINDOW, 0))
                .build()
                .unwrap()
        }

        /// A block time large enough that the block carrying it lands far beyond any plausible future time limit,
        /// whatever the genesis timestamp of the test fixture happens to be. A hundred years.
        const FAR_FUTURE_BLOCK_TIME: u64 = 100 * 365 * 24 * 60 * 60;

        /// `weak_height` is mined far below every target the LWMA produces, so it passes the mock validator that
        /// builds the chain and fails the real one the strict rebuild uses.
        ///
        /// `future_height` is given a block time far enough ahead that the block fails `check_timestamp_ftl`. The
        /// mock validator that builds the chain does not check the future time limit, so the block goes in
        /// regardless - which is exactly the shape of a node whose own clock is behind the network.
        fn chain_specs(weak_height: Option<u64>) -> Vec<crate::test_helpers::BlockSpec> {
            chain_specs_with(weak_height, None)
        }

        fn chain_specs_with(
            weak_height: Option<u64>,
            future_height: Option<u64>,
        ) -> Vec<crate::test_helpers::BlockSpec> {
            (1..=CHAIN_LEN)
                .map(|height| {
                    let name = if height == 1 {
                        leaked("M1->GB".to_string())
                    } else {
                        leaked(format!("M{height}->M{}", height - 1))
                    };
                    let block_time = if future_height == Some(height) {
                        FAR_FUTURE_BLOCK_TIME
                    } else if (BURST..BURST.saturating_add(BURST_LEN)).contains(&height) {
                        60
                    } else {
                        120
                    };
                    let difficulty = if weak_height == Some(height) { 2 } else { ACHIEVED };
                    fixture_spec(name, difficulty, block_time)
                })
                .collect()
        }

        fn stored_targets(db: &BlockchainDatabase<TempDatabase>) -> Vec<u64> {
            let access = db.db_read_access().unwrap();
            let tip = access.fetch_last_chain_header().unwrap().height();
            (0..=tip)
                .map(|h| {
                    access
                        .fetch_chain_header_by_height(h)
                        .unwrap()
                        .accumulated_data()
                        .target_difficulty
                        .as_u64()
                })
                .collect()
        }

        fn stored_accumulated_difficulties(db: &BlockchainDatabase<TempDatabase>) -> Vec<U512> {
            let access = db.db_read_access().unwrap();
            let tip = access.fetch_last_chain_header().unwrap().height();
            (0..=tip)
                .map(|h| {
                    access
                        .fetch_chain_header_by_height(h)
                        .unwrap()
                        .accumulated_data()
                        .total_accumulated_difficulty
                })
                .collect()
        }

        /// Walk the whole chain through the rebuild by hand, so the stored targets become the ones `rules` implies
        /// rather than the placeholders the mock header validator wrote while the chain was being built. Passing
        /// `u64::MAX` for `strict_from` keeps every height on the pre-fork path.
        fn rebuild_all(db: &BlockchainDatabase<TempDatabase>, rules: &BaseNodeConsensusManager, strict_from: u64) {
            let difficulty_calculator = DifficultyCalculator::new(rules.clone(), RandomXFactory::new(1));
            let validator = HeaderFullValidator::new(rules.clone(), difficulty_calculator.clone());
            for height in 1..=CHAIN_LEN {
                let cc = rules.consensus_constants(height).clone();
                process_accumulated_data_for_height(
                    db.db.clone(),
                    difficulty_calculator.clone(),
                    &validator,
                    rules,
                    height,
                    &cc,
                    strict_from,
                )
                .unwrap_or_else(|e| panic!("rebuild failed at height {height}: {e}"));
            }
        }

        /// Build a chain across the fork and leave it exactly as a pre-fork binary would have: every stored target
        /// recomputed with the long window. The database is left on disk with its migration version put back, so
        /// the caller can reopen it under post-fork rules and meet the migration.
        fn build_pre_fork_chain(
            path: &Path,
            weak_height: Option<u64>,
        ) -> (Vec<u64>, Vec<U512>, HashMap<String, Arc<ChainBlock>>) {
            build_pre_fork_chain_from(path, chain_specs(weak_height), weak_height.is_none())
        }

        fn build_pre_fork_chain_from(
            path: &Path,
            specs: Vec<crate::test_helpers::BlockSpec>,
            rebuild: bool,
        ) -> (Vec<u64>, Vec<U512>, HashMap<String, Arc<ChainBlock>>) {
            let rules = rules(ACTIVATION, PRE_FORK_WINDOW);
            let db = create_custom_blockchain_at_path(path, rules.clone(), false);
            let (_, chain) = create_main_chain_with_range_proof_type(&db, specs, Some(RangeProofType::RevealedValue));
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), CHAIN_LEN);
            if rebuild {
                rebuild_all(&db, &rules, u64::MAX);
            }
            let targets = stored_targets(&db);
            let accumulated = stored_accumulated_difficulties(&db);
            rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
            (targets, accumulated, chain)
        }

        fn mark_bad_block(db: &BlockchainDatabase<TempDatabase>, height: u64) {
            let access = db.db_read_access().unwrap();
            let header = access.fetch_chain_header_by_height(height).unwrap();
            let hash = *header.hash();
            drop(access);
            let mut txn = DbTransaction::new();
            txn.insert_bad_block(hash, height, "planted by a test".to_string());
            db.write(txn).unwrap();
        }

        /// Put the database into the ordinary upgrade-path shape: headers all the way to `CHAIN_LEN`, blocks
        /// stopping at `block_tip`. Header sync running ahead of block sync is the normal steady state on a node
        /// that is catching up, not an edge case, and it is the state in which the stale post-fork accumulated
        /// data this repair exists for is most likely to be sitting on disk.
        ///
        /// What makes a height "header only" to everything in the walk is `MetadataKey::ChainHeight`, which is
        /// what `set_best_block` moves; the bodies are left on disk because nothing under test reads them.
        fn set_block_tip_below_the_header_tip(db: &BlockchainDatabase<TempDatabase>, block_tip: u64) {
            let access = db.db_read_access().unwrap();
            let previous_best = *access.fetch_chain_metadata().unwrap().best_block_hash();
            let chain_header = access.fetch_chain_header_by_height(block_tip).unwrap();
            let hash = chain_header.accumulated_data().hash;
            let accumulated = chain_header.accumulated_data().total_accumulated_difficulty;
            let timestamp = chain_header.timestamp();
            drop(access);
            let mut txn = DbTransaction::new();
            txn.set_best_block(block_tip, hash, accumulated, previous_best, timestamp);
            db.write(txn).unwrap();
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), block_tip);
        }

        fn rebuild_status(db: &BlockchainDatabase<TempDatabase>) -> AccumulatedDataRebuildStatus {
            db.db_read_access()
                .unwrap()
                .fetch_accumulated_data_rebuild_status()
                .unwrap()
        }

        /// Wait for the background rebuild to report itself finished. The pre-fork path sleeps 100 ms per height,
        /// so a walk that starts well below the activation height genuinely takes seconds.
        async fn await_rebuild(db: &BlockchainDatabase<TempDatabase>) {
            for _ in 0..600 {
                if rebuild_status(db).is_rebuilt {
                    return;
                }
                tokio::time::sleep(StdDuration::from_millis(50)).await;
            }
            panic!("background rebuild did not finish: {:?}", rebuild_status(db));
        }

        /// Recompute every target at and above the activation height under `rules`, and report the heights where
        /// the answer differs from what is stored.
        fn divergences_from_stored(
            db: &BlockchainDatabase<TempDatabase>,
            rules: &BaseNodeConsensusManager,
            from_height: u64,
        ) -> Vec<(u64, u64, u64)> {
            let tip = db.db_read_access().unwrap().fetch_last_chain_header().unwrap().height();
            divergences_in_range(db, rules, from_height, tip)
        }

        /// The same, bounded above. Needed wherever the chain carries a header that cannot be recomputed at all -
        /// a block mined below every target the LWMA can produce fails its own difficulty check here, which is a
        /// panic rather than a divergence.
        fn divergences_in_range(
            db: &BlockchainDatabase<TempDatabase>,
            rules: &BaseNodeConsensusManager,
            from_height: u64,
            to_height: u64,
        ) -> Vec<(u64, u64, u64)> {
            let stored = stored_targets(db);
            let calculator = DifficultyCalculator::new(rules.clone(), RandomXFactory::new(1));
            let access = db.db_read_access().unwrap();
            let mut diverged = vec![];
            for height in from_height..=to_height {
                let header = access.fetch_chain_header_by_height(height).unwrap().header().clone();
                let achieved = calculator
                    .check_achieved_and_target_difficulty(&*access, &header)
                    .unwrap_or_else(|e| panic!("recompute failed at height {height}: {e}"));
                let stored_target = stored[usize::try_from(height).unwrap()];
                if achieved.target().as_u64() != stored_target {
                    diverged.push((height, stored_target, achieved.target().as_u64()));
                }
            }
            diverged
        }

        /// §6.1 - the bug this whole change exists for.
        ///
        /// A chain synced on a pre-fork binary stored each target computed with the 90 block window. Under the
        /// post-fork constants the same headers recompute to different targets at and above the activation height,
        /// and only there: below it the rules at each height are unchanged, so the stored values are still right.
        /// `target_difficulty` is the only quantity that accumulates, so leaving this alone corrupts chain strength
        /// for every block above the fork.
        #[test]
        fn stored_targets_diverge_from_recomputed_ones_above_the_activation_height() {
            // Deliberately built and inspected in a single open: this test is about the divergence itself, not
            // about the migration, and reopening would arm the rebuild and spawn a task there is no runtime for.
            let path = tari_test_utils::paths::create_temporary_data_path();
            let pre_fork = rules(ACTIVATION, PRE_FORK_WINDOW);
            let db = create_custom_blockchain_at_path(&path, pre_fork.clone(), true);
            create_main_chain_with_range_proof_type(&db, chain_specs(None), Some(RangeProofType::RevealedValue));
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), CHAIN_LEN);
            rebuild_all(&db, &pre_fork, u64::MAX);

            // Nothing diverges while the window is the one the targets were computed with.
            assert!(
                divergences_from_stored(&db, &rules(ACTIVATION, PRE_FORK_WINDOW), 1).is_empty(),
                "the pre-fork rules must reproduce their own stored targets"
            );

            // Narrowing the window at the activation height changes the answer above it...
            let post_fork = rules(ACTIVATION, POST_FORK_WINDOW);
            let diverged = divergences_from_stored(&db, &post_fork, ACTIVATION);
            assert!(
                diverged.len() >= 5,
                "expected the narrowed window to change several targets above the fork, got {diverged:?}"
            );

            // ...and nothing below it, because those heights keep the 90 block window.
            let below: Vec<_> = divergences_from_stored(&db, &post_fork, 1)
                .into_iter()
                .filter(|(height, _, _)| *height < ACTIVATION)
                .collect();
            assert!(below.is_empty(), "targets below the fork must not move, got {below:?}");
        }

        /// §6.2 - the repair, on a chain where every block still holds up.
        #[tokio::test]
        async fn the_rebuild_repairs_the_suffix_and_leaves_the_prefix_alone() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            let (targets_before, accumulated_before, _) = build_pre_fork_chain(&path, None);

            let post_fork = rules(ACTIVATION, POST_FORK_WINDOW);
            let db = create_custom_blockchain_at_path(&path, post_fork.clone(), true);
            // Opening under the post-fork rules runs the migration, which arms the rebuild just below the fork.
            assert_eq!(rebuild_status(&db).last_rebuild_height, Some(ACTIVATION - 1));
            await_rebuild(&db).await;

            let targets_after = stored_targets(&db);
            let accumulated_after = stored_accumulated_difficulties(&db);

            // The tip is untouched: nothing here failed, so nothing was rewound.
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), CHAIN_LEN);

            // Below the fork the rules at each height never changed, so the stored targets were already right.
            let prefix = usize::try_from(ACTIVATION).unwrap();
            assert_eq!(
                targets_before[..prefix],
                targets_after[..prefix],
                "targets below the fork must be byte identical"
            );

            // At and above it they have been rewritten to what the post-fork rules say...
            assert_ne!(targets_before[prefix..], targets_after[prefix..]);
            assert!(
                divergences_from_stored(&db, &post_fork, 1).is_empty(),
                "after the rebuild nothing may recompute to a different target"
            );

            // ...and because `target_difficulty` is what accumulates, the running total moved with them.
            assert_eq!(accumulated_before[..prefix], accumulated_after[..prefix]);
            assert_ne!(
                accumulated_before[usize::try_from(CHAIN_LEN).unwrap()],
                accumulated_after[usize::try_from(CHAIN_LEN).unwrap()],
                "total accumulated difficulty at the tip must be recomputed"
            );
        }

        /// §6.3 - a block above the fork whose proof of work no longer clears the corrected target.
        #[tokio::test]
        async fn a_block_that_no_longer_clears_its_target_rewinds_the_chain() {
            const WEAK: u64 = ACTIVATION + 3;

            let path = tari_test_utils::paths::create_temporary_data_path();
            let (_, _, chain) = build_pre_fork_chain(&path, Some(WEAK));
            let removed: Vec<_> = (WEAK..=CHAIN_LEN)
                .map(|h| *chain.get(&format!("M{h}")).unwrap().hash())
                .collect();

            let db = create_custom_blockchain_at_path(&path, rules(ACTIVATION, POST_FORK_WINDOW), true);
            await_rebuild(&db).await;

            assert_eq!(
                db.get_chain_metadata().unwrap().best_block_height(),
                WEAK - 1,
                "the chain must be rewound to exactly one below the offending block"
            );
            assert_eq!(
                db.db_read_access().unwrap().fetch_last_header().unwrap().height,
                WEAK - 1
            );
            assert_eq!(rebuild_status(&db), AccumulatedDataRebuildStatus {
                is_rebuilt: true,
                last_rebuild_height: Some(WEAK - 1),
            });

            // The rewind must not leave the blocks behind as orphans: their accumulated data was built from
            // pre-fork targets, and an orphan tip carrying that can win a comparison it should lose - which would
            // reorg the node straight back onto the chain it just rewound off, with the walk already finished and
            // nothing left to re-arm. The rewind, this cleanup and the status above are one committed outcome, so
            // observing any of them means observing all three.
            let access = db.db_read_access().unwrap();
            assert!(
                access.fetch_strongest_orphan_chain_tips().unwrap().is_empty(),
                "a strict rewind must not leave stale orphan tips behind"
            );
            for hash in &removed {
                assert!(
                    !access.contains(&DbKey::OrphanBlock(*hash)).unwrap(),
                    "a strict rewind must not leave the removed blocks behind as orphans"
                );
            }
        }

        /// §6.4 - the rewind has to be reachable by a rule the difficulty calculator cannot see.
        ///
        /// This is what §4.2 buys: the rebuild runs the *full* header validator, not just
        /// `check_achieved_and_target_difficulty`. Without it a block that is invalid for one of the activation
        /// rules would pass the repair, and the node would sit on a chain it would reject if it re-synced.
        #[tokio::test]
        async fn a_block_that_fails_a_non_difficulty_rule_rewinds_the_chain() {
            const BAD: u64 = ACTIVATION + 3;

            let path = tari_test_utils::paths::create_temporary_data_path();
            {
                let rules = rules(ACTIVATION, PRE_FORK_WINDOW);
                let db = create_custom_blockchain_at_path(&path, rules.clone(), false);
                create_main_chain_with_range_proof_type(&db, chain_specs(None), Some(RangeProofType::RevealedValue));
                rebuild_all(&db, &rules, u64::MAX);
                mark_bad_block(&db, BAD);

                // The difficulty calculator on its own is perfectly happy with this block - it clears its target.
                // Only the full validator's `check_not_bad_block` sees anything wrong, which is the point.
                let access = db.db_read_access().unwrap();
                let header = access.fetch_chain_header_by_height(BAD).unwrap().header().clone();
                DifficultyCalculator::new(rules.clone(), RandomXFactory::new(1))
                    .check_achieved_and_target_difficulty(&*access, &header)
                    .expect("the difficulty calculator alone cannot see this");
                drop(access);

                rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
            }

            let db = create_custom_blockchain_at_path(&path, rules(ACTIVATION, POST_FORK_WINDOW), true);
            await_rebuild(&db).await;

            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), BAD - 1);
            assert_eq!(rebuild_status(&db), AccumulatedDataRebuildStatus {
                is_rebuilt: true,
                last_rebuild_height: Some(BAD - 1),
            });
        }

        /// §6.5 - coexistence with a v5 rebuild that is still in flight.
        ///
        /// The `min` in the migration is load-bearing: overwriting a watermark that is below the activation height
        /// would silently abandon the rest of that repair. And strict mode is decided per height, not per task, so
        /// the part of the walk below the fork keeps its full throttle and its non-validating behaviour.
        #[tokio::test]
        async fn a_v5_rebuild_in_flight_is_not_abandoned_and_keeps_the_pre_fork_behaviour() {
            /// Well below the activation height, as a node part way through the earlier rebuild would be.
            const V5_WATERMARK: u64 = 50;

            let path = tari_test_utils::paths::create_temporary_data_path();
            let (targets_before, _, _) = build_pre_fork_chain(&path, None);
            {
                // Opened under rules the migration skips. An armed migration spawns the rebuild task, which holds
                // its own handle on the backend, so the LMDB environment would outlive this block and the next
                // open would fail on the file lock.
                let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), false);
                db.db_read_access()
                    .unwrap()
                    .set_accumulated_data_rebuild_status(AccumulatedDataRebuildStatus {
                        is_rebuilt: false,
                        last_rebuild_height: Some(V5_WATERMARK),
                    })
                    .unwrap();
                // A header below the fork that the full validator would reject. Strict mode must not reach it: if
                // it engaged for the whole task rather than per height, this would rewind the chain to
                // `V5_WATERMARK + 2` instead of running to completion.
                mark_bad_block(&db, V5_WATERMARK + 3);
                rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
            }

            let db = create_custom_blockchain_at_path(&path, rules(ACTIVATION, POST_FORK_WINDOW), true);

            // The migration must not raise the watermark past where the earlier rebuild had got to.
            assert_eq!(rebuild_status(&db), AccumulatedDataRebuildStatus {
                is_rebuilt: false,
                last_rebuild_height: Some(V5_WATERMARK),
            });

            await_rebuild(&db).await;

            // It ran to completion: the bad block below the fork was never looked at, because strict mode only
            // engages at and above the activation height.
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), CHAIN_LEN);

            // And it did the repair: the prefix is untouched, the suffix is now self-consistent.
            let targets_after = stored_targets(&db);
            let prefix = usize::try_from(ACTIVATION).unwrap();
            assert_eq!(targets_before[..prefix], targets_after[..prefix]);
            assert!(divergences_from_stored(&db, &rules(ACTIVATION, POST_FORK_WINDOW), 1).is_empty());
        }

        /// The skip path must not touch a rebuild that is still owed.
        ///
        /// Every migration block runs inside one `run_migrations` loop, so a database at version 5 arms the v5
        /// repair and then reaches this block in the same call. Marking the rebuild done here - because *this*
        /// fork has nothing to repair on this network - would latch `is_rebuilt: true` and silently abandon the
        /// v5 repair, on exactly the nodes that still need it.
        ///
        /// Each case needs its own database: leaving the in-flight status alone is the whole point, so the open
        /// under test arms the background walk, and that task holds the backend open past the end of the case.
        async fn skip_path_leaves_an_in_flight_rebuild_alone(case_rules: BaseNodeConsensusManager) {
            const IN_FLIGHT_WATERMARK: u64 = 50;

            let in_flight = AccumulatedDataRebuildStatus {
                is_rebuilt: false,
                last_rebuild_height: Some(IN_FLIGHT_WATERMARK),
            };

            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain(&path, None);
            {
                // Put the database into "the v5 repair is still in flight" and back to version 8. Opened under
                // rules the migration skips, and against a status that is already finished, so this open neither
                // arms nor spawns anything itself.
                let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), false);
                db.db_read_access()
                    .unwrap()
                    .set_accumulated_data_rebuild_status(in_flight.clone())
                    .unwrap();
                rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
            }

            let db = create_custom_blockchain_at_path(&path, case_rules, true);
            // Read synchronously, before the test yields: `#[tokio::test]` is a current-thread runtime, so the
            // rebuild task this open spawned cannot have run a single height yet.
            assert_eq!(
                rebuild_status(&db),
                in_flight,
                "the skip path must leave both the watermark and `is_rebuilt: false` untouched"
            );
        }

        /// A NextNet node at MigrationVersion 5: the fork is unscheduled, so the v8 block skips - in the same
        /// `run_migrations` call that armed the v5 repair three iterations earlier.
        #[tokio::test]
        async fn the_skip_path_leaves_an_in_flight_rebuild_alone_when_the_fork_is_unscheduled() {
            skip_path_leaves_an_in_flight_rebuild_alone(rules_unscheduled()).await;
        }

        /// The same, for a MainNet node whose tip has not reached 350,000 yet.
        #[tokio::test]
        async fn the_skip_path_leaves_an_in_flight_rebuild_alone_when_the_tip_is_below_the_fork() {
            skip_path_leaves_an_in_flight_rebuild_alone(rules(CHAIN_LEN + 50, POST_FORK_WINDOW)).await;
        }

        /// A *finished* rebuild must not drag the walk back over its stale watermark.
        ///
        /// `update_accumulated_difficulty` records `is_rebuilt: height == last_chain_header.height()`, so a
        /// completed rebuild leaves the watermark at the tip *as it was when it completed*. A MainNet node that
        /// finished the v5 rebuild at height 200,000 and then synced to 350,053 carries
        /// `{is_rebuilt: true, last_rebuild_height: Some(200_000)}`; folding that into the `min` would re-walk
        /// 150,000 already-correct heights at 100 ms each - over four hours - before reaching the fork.
        #[tokio::test]
        async fn a_finished_rebuild_with_a_stale_watermark_arms_at_the_activation_height() {
            const STALE_WATERMARK: u64 = 50;

            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain(&path, None);
            {
                let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), false);
                db.db_read_access()
                    .unwrap()
                    .set_accumulated_data_rebuild_status(AccumulatedDataRebuildStatus {
                        is_rebuilt: true,
                        last_rebuild_height: Some(STALE_WATERMARK),
                    })
                    .unwrap();
                rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
            }

            let db = create_custom_blockchain_at_path(&path, rules(ACTIVATION, POST_FORK_WINDOW), true);

            // Armed at the fork, not at the stale watermark: the finished rebuild is evidence about a tip that
            // has since moved, not about the prefix being unrepaired.
            assert_eq!(rebuild_status(&db), AccumulatedDataRebuildStatus {
                is_rebuilt: false,
                last_rebuild_height: Some(ACTIVATION - 1),
            });

            await_rebuild(&db).await;
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), CHAIN_LEN);
            assert!(divergences_from_stored(&db, &rules(ACTIVATION, POST_FORK_WINDOW), 1).is_empty());
        }

        /// A background task must never wipe a pruned node's chain.
        ///
        /// `rewind_to_height` turns a rewind that reaches past a pruned node's effective pruning horizon into a
        /// reset of the whole chain to the genesis block. `rewind_below_invalid_header` must recognise that case before
        /// it starts, refuse it, and leave the rebuild unfinished so the operator sees it again.
        #[tokio::test]
        async fn a_rewind_that_would_wipe_a_pruned_node_is_refused() {
            const INVALID_AT: u64 = ACTIVATION;

            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain(&path, None);
            let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), true);

            // Make it a pruned node with only a few blocks of history: `is_pruned_node()` reads the pruning
            // horizon, and the effective horizon is `tip - pruned_height`, so the rewind to `INVALID_AT - 1`
            // reaches well past it.
            let mut txn = DbTransaction::new();
            txn.set_pruning_horizon(5);
            txn.set_pruned_height(CHAIN_LEN - 5);
            db.write(txn).unwrap();

            let status_before = rebuild_status(&db);
            let result = {
                let mut access = db.db_write_access().unwrap();
                rewind_below_invalid_header(
                    &mut *access,
                    INVALID_AT,
                    ACTIVATION,
                    &ValidationError::ConsensusError("planted by a test".to_string()),
                )
            };

            assert!(
                result.is_err(),
                "the rewind must be refused, got {:?}",
                result.map(|s| format!("{s:?}"))
            );
            // Nothing was removed, and nothing claims the repair is finished.
            assert_eq!(
                db.get_chain_metadata().unwrap().best_block_height(),
                CHAIN_LEN,
                "a refused rewind must not touch the chain"
            );
            assert_eq!(
                db.db_read_access().unwrap().fetch_last_header().unwrap().height,
                CHAIN_LEN
            );
            assert_eq!(
                rebuild_status(&db),
                status_before,
                "a refused rewind must not mark the rebuild done"
            );
            assert!(
                db.db_read_access()
                    .unwrap()
                    .fetch_strongest_orphan_chain_tips()
                    .unwrap()
                    .is_empty(),
                "a refused rewind must not leave an orphan chain tip behind"
            );
        }

        /// Header sync ahead of block sync: the heights that have a header but no block yet must be armed for,
        /// and repaired, exactly like the ones that do.
        ///
        /// This is the shape of the upgrade path, not an exotic one. Nothing ever goes back over a header that is
        /// already on disk - header sync neither re-validates nor rewrites one, and takes the *stored* accumulated
        /// data at the split as its accumulation base - and block sync writes that stored value back verbatim as
        /// each body arrives, promoting it into chain metadata. So a post-fork header left holding the old
        /// binary's pre-fork-window target is not a transient state that block sync cleans up; it is the exact
        /// corruption this change exists to remove, and it would be chained off a repaired prefix.
        ///
        /// Two separate defects are covered here, because they compound. The block tip is below the activation
        /// height, so a migration that arms off `MetadataKey::ChainHeight` never arms at all; and once it does
        /// arm, a walk that stops at the block tip repairs nothing above it and latches `is_rebuilt: true`.
        #[tokio::test]
        async fn header_only_heights_above_the_block_tip_are_armed_for_and_repaired() {
            /// Below the fork, so the arming decision cannot be made from the block tip either.
            const BLOCK_TIP: u64 = ACTIVATION - 10;

            let path = tari_test_utils::paths::create_temporary_data_path();
            let (targets_before, _, _) = build_pre_fork_chain(&path, None);
            {
                // Opened under rules the migration skips, so this open neither arms nor spawns anything.
                let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), false);
                set_block_tip_below_the_header_tip(&db, BLOCK_TIP);
                rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
            }

            let post_fork = rules(ACTIVATION, POST_FORK_WINDOW);
            let db = create_custom_blockchain_at_path(&path, post_fork.clone(), true);

            // Armed, even though the block tip is ten heights below the fork.
            assert_eq!(
                rebuild_status(&db).last_rebuild_height,
                Some(ACTIVATION - 1),
                "the arming decision must be taken on the header tip, not the block tip"
            );
            await_rebuild(&db).await;

            // Every post-fork height was repaired, including the eleven that have no block.
            assert!(
                divergences_from_stored(&db, &post_fork, 1).is_empty(),
                "header-only heights must be repaired, not skipped"
            );
            assert_eq!(rebuild_status(&db), AccumulatedDataRebuildStatus {
                is_rebuilt: true,
                last_rebuild_height: Some(CHAIN_LEN),
            });

            // Repairing a header-only height rewrites it; it never removes it, and it never moves the block tip.
            assert_eq!(
                db.db_read_access().unwrap().fetch_last_header().unwrap().height,
                CHAIN_LEN
            );
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), BLOCK_TIP);

            // And the prefix below the fork is still byte identical.
            let prefix = usize::try_from(ACTIVATION).unwrap();
            assert_eq!(targets_before[..prefix], stored_targets(&db)[..prefix]);
        }

        /// A header above the block tip that no longer validates must stop the walk, not rewind it.
        ///
        /// Repairing a header-only height is well defined; rewinding at one is not. `rewind_to_height` measures
        /// its block removals from the block tip, so the pruned-node refusal and the "how many blocks are about
        /// to go" accounting are all computed against a chain that does not reach up here, while the headers it
        /// would delete are counted from the *header* tip and could run tens of thousands deep on one verdict.
        #[tokio::test]
        async fn a_permanent_verdict_above_the_block_tip_stops_instead_of_rewinding() {
            const WEAK: u64 = ACTIVATION + 3;
            /// Above the fork but below `WEAK`, so the walk enters strict mode on heights that have blocks and
            /// then meets the offending header at a height that does not.
            const BLOCK_TIP: u64 = ACTIVATION + 1;

            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain(&path, Some(WEAK));
            {
                let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), false);
                set_block_tip_below_the_header_tip(&db, BLOCK_TIP);
                rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
            }

            let db = create_custom_blockchain_at_path(&path, rules(ACTIVATION, POST_FORK_WINDOW), true);
            for _ in 0..600 {
                if rebuild_status(&db).last_rebuild_height == Some(WEAK - 1) {
                    break;
                }
                tokio::time::sleep(StdDuration::from_millis(50)).await;
            }
            // Give it long enough to do the wrong thing if it were going to.
            tokio::time::sleep(StdDuration::from_millis(500)).await;

            assert_eq!(
                db.db_read_access().unwrap().fetch_last_header().unwrap().height,
                CHAIN_LEN,
                "a header-only height must not delete a single header"
            );
            assert_eq!(
                db.get_chain_metadata().unwrap().best_block_height(),
                BLOCK_TIP,
                "a header-only height must not move the block tip"
            );
            assert_eq!(
                rebuild_status(&db),
                AccumulatedDataRebuildStatus {
                    is_rebuilt: false,
                    last_rebuild_height: Some(WEAK - 1),
                },
                "the walk must stop unfinished, so it is tried again once block sync has brought the body in"
            );
        }

        /// A pruned node whose pruned height has advanced past the fork must still be repaired.
        ///
        /// An earlier revision hoisted the pruned-node rewind refusal to the top of the walk, where the predicate
        /// reduces to `pruned_height >= activation`. That is independent of the tip, so on a pruned node - where
        /// `pruned_height ~ tip - pruning_horizon` - it is false at rollout and *permanently* true once the chain
        /// has advanced one pruning horizon past the fork. Every startup from then on refused the repair at its
        /// first strict height and left the node with its stale post-fork data, although nothing here fails
        /// validation and no rewind is ever attempted.
        #[tokio::test]
        async fn a_pruned_node_past_the_activation_height_is_still_repaired() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            let (targets_before, _, _) = build_pre_fork_chain(&path, None);
            let post_fork = rules(ACTIVATION, POST_FORK_WINDOW);
            // Opened under rules the migration skips, so the walk does not start on its own and the test drives
            // it. It has to be driven from the same open the pruned-node state is set up in: `start_new`
            // rewrites `pruning_horizon` from the config on every open, so a reopen would quietly turn this back
            // into an archival node and the test would pass without testing anything.
            let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), true);
            let mut txn = DbTransaction::new();
            txn.set_pruning_horizon(5);
            txn.set_pruned_height(CHAIN_LEN - 5);
            db.write(txn).unwrap();
            let metadata = db.get_chain_metadata().unwrap();
            assert!(metadata.is_pruned_node());
            assert!(
                metadata.pruned_height() >= ACTIVATION,
                "the point of the fixture is a pruned height that has advanced past the fork"
            );

            let difficulty_calculator = DifficultyCalculator::new(post_fork.clone(), RandomXFactory::new(1));
            let validator = HeaderFullValidator::new(post_fork.clone(), difficulty_calculator.clone());
            for height in ACTIVATION..=CHAIN_LEN {
                let step = process_accumulated_data_for_height(
                    db.db.clone(),
                    difficulty_calculator.clone(),
                    &validator,
                    &post_fork,
                    height,
                    &post_fork.consensus_constants(height).clone(),
                    ACTIVATION,
                )
                .unwrap_or_else(|e| {
                    panic!("a pruned node must not be refused the repair, but height {height} failed: {e}")
                });
                assert!(
                    matches!(step, RebuildStep::Processed(_)),
                    "height {height} was not repaired, got {step:?}"
                );
            }

            assert!(
                divergences_from_stored(&db, &post_fork, 1).is_empty(),
                "a pruned node's post-fork targets must be repaired like any other node's"
            );
            assert_eq!(
                db.get_chain_metadata().unwrap().best_block_height(),
                CHAIN_LEN,
                "nothing here fails validation, so nothing may be rewound"
            );
            let prefix = usize::try_from(ACTIVATION).unwrap();
            assert_eq!(targets_before[..prefix], stored_targets(&db)[..prefix]);
        }

        /// A walk that finds itself above the header tip has been overtaken by a reorg that shortened the chain.
        /// It must not call that "finished".
        ///
        /// The walk only ever climbs, so the ordinary way it ends is by rewriting the header tip itself. Arriving
        /// *above* the header tip therefore means the branch it repaired the heights below on is gone, and the
        /// heights that replaced them were not re-validated by whatever put them there. Latching
        /// `is_rebuilt: true` here would mark the repair finished over a suffix that was never repaired, one-way,
        /// with nothing left to re-arm it.
        #[tokio::test]
        async fn a_walk_that_climbs_above_the_header_tip_resumes_instead_of_finishing() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain(&path, None);
            let post_fork = rules(ACTIVATION, POST_FORK_WINDOW);
            // Opened under rules the migration skips, so the walk does not start on its own and the test drives it.
            let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), true);
            let status_before = rebuild_status(&db);

            let difficulty_calculator = DifficultyCalculator::new(post_fork.clone(), RandomXFactory::new(1));
            let validator = HeaderFullValidator::new(post_fork.clone(), difficulty_calculator.clone());
            let step = process_accumulated_data_for_height(
                db.db.clone(),
                difficulty_calculator.clone(),
                &validator,
                &post_fork,
                CHAIN_LEN + 1,
                &post_fork.consensus_constants(CHAIN_LEN + 1).clone(),
                ACTIVATION,
            )
            .unwrap();

            match step {
                RebuildStep::Resume { from } => assert_eq!(
                    from, ACTIVATION,
                    "the whole strict suffix has to be climbed again, because the split may be anywhere in it"
                ),
                other => panic!("expected the walk to resume, got {other:?}"),
            }
            assert_eq!(
                rebuild_status(&db),
                status_before,
                "a resume must not write a status, least of all a finished one"
            );

            // The one case where there is genuinely nothing left: the chain no longer reaches the fork at all.
            // Re-walking there would only spin until the resume budget ran out, so this really is finished.
            let far_fork = rules(CHAIN_LEN + 5, POST_FORK_WINDOW);
            let step = process_accumulated_data_for_height(
                db.db.clone(),
                DifficultyCalculator::new(far_fork.clone(), RandomXFactory::new(1)),
                &validator,
                &far_fork,
                CHAIN_LEN + 6,
                &far_fork.consensus_constants(CHAIN_LEN + 6).clone(),
                CHAIN_LEN + 5,
            )
            .unwrap();
            match step {
                RebuildStep::Processed(status) => assert_eq!(status, AccumulatedDataRebuildStatus {
                    is_rebuilt: true,
                    last_rebuild_height: Some(CHAIN_LEN),
                }),
                other => panic!("expected the walk to finish, got {other:?}"),
            }
        }

        /// The write-phase decision, branch by branch.
        ///
        /// Raced into existence it would be untestable, so it is a pure function and this is the whole truth
        /// table. The rows that matter most are the ones earlier revisions got wrong: a moved header is never a
        /// skip and never a retry in place, a permanent verdict reached against tips that have since moved is a
        /// `Retry` and never a rewind, and a permanent verdict above the block tip is never a rewind at all.
        #[test]
        fn the_write_phase_decision_covers_every_branch() {
            let permanent = ValidationError::ConsensusError("a permanent property of the block".to_string());
            let can_change = ValidationError::FatalStorageError("a transient read".to_string());

            // Nothing moved and the header validated: rewrite its accumulated data. Whether the height has a
            // block or only a header makes no difference - repairing accumulated data is the same operation.
            assert_eq!(decide_strict_action(false, false, false, None), StrictAction::Rewrite);
            assert_eq!(decide_strict_action(false, false, true, None), StrictAction::Rewrite);

            // The header at this height (or its parent) is not the one that was validated. Whatever the verdict
            // was, it belongs to a header that is no longer there. Never a skip: the replacement is not
            // re-validated by the reorg paths that put it there, so skipping would leave a stale row in place and
            // chain it forward over the rest of the suffix. And never a retry in place either: the walk is
            // monotonic, so a reorg that split below this height replaced heights it has already passed, and only
            // climbing them again makes the finish line true of the chain the walk ended on.
            assert_eq!(decide_strict_action(true, false, false, None), StrictAction::Resume);
            assert_eq!(
                decide_strict_action(true, false, false, Some(&permanent)),
                StrictAction::Resume
            );
            assert_eq!(
                decide_strict_action(true, true, false, Some(&permanent)),
                StrictAction::Resume
            );
            assert_eq!(
                decide_strict_action(true, true, false, Some(&can_change)),
                StrictAction::Resume
            );
            assert_eq!(
                decide_strict_action(true, true, true, Some(&permanent)),
                StrictAction::Resume
            );

            // A permanent verdict against exactly the chain it was reached on, at a height that has a block:
            // rewind.
            assert_eq!(
                decide_strict_action(false, false, false, Some(&permanent)),
                StrictAction::Rewind
            );

            // The same verdict, but sync or a reorg moved a tip while the header was being validated. A rewind is
            // a statement about every block above this height, so it must not be executed against a chain that is
            // no longer the one it was decided against. This is what stands in for the add-block gate that is
            // deliberately not reintroduced. Checked before `header_only`, because `header_only` was read from
            // the same snapshot and a moved tip is exactly what invalidates it.
            assert_eq!(
                decide_strict_action(false, true, false, Some(&permanent)),
                StrictAction::Retry
            );
            assert_eq!(
                decide_strict_action(false, true, true, Some(&permanent)),
                StrictAction::Retry
            );

            // The same verdict again, at a height above the block tip. The repair applies there, but a rewind
            // does not: `rewind_to_height` measures its block removals from the block tip, so every guard that
            // bounds one is computed against a chain that does not reach up here, while the headers it would
            // delete are counted from the header tip. Stop and let block sync bring the body in.
            assert_eq!(
                decide_strict_action(false, false, true, Some(&permanent)),
                StrictAction::StopHeaderOnly
            );

            // A verdict that can come out differently later never destroys blocks, moved tips or not, block or
            // no block.
            assert_eq!(
                decide_strict_action(false, false, false, Some(&can_change)),
                StrictAction::Stop
            );
            assert_eq!(
                decide_strict_action(false, true, false, Some(&can_change)),
                StrictAction::Stop
            );
            assert_eq!(
                decide_strict_action(false, false, true, Some(&can_change)),
                StrictAction::Stop
            );
        }

        /// Which verdicts are a permanent property of the block, and which are not.
        ///
        /// The discriminator is deliberately the one the codebase already has - `get_ban_reason() == None`, plus
        /// the two chain/environment dependent cases `BlockHeaderSyncValidator::blacklist_unless_verdict_can_change`
        /// and `insert_orphan_and_find_new_tips` already special-case - so that the three cannot drift apart.
        #[test]
        fn only_permanent_verdicts_are_allowed_to_destroy_blocks() {
            // A wall clock behind the network: a VM resumed from suspend, a container before NTP settles. This
            // fails on every recent header, and rewinding on it would delete the whole post-fork suffix for a
            // clock problem.
            assert!(verdict_can_change(&ValidationError::BlockHeaderError(
                BlockHeaderValidationError::InvalidTimestampFutureTimeLimit
            )));
            // The same verdict further ahead than a slow clock explains: the peer is held to it, the block is not.
            assert!(verdict_can_change(&ValidationError::BlockHeaderError(
                BlockHeaderValidationError::InvalidTimestampFarBeyondFutureTimeLimit
            )));
            // Measured against the chain the header is on, not against the header.
            assert!(verdict_can_change(&ValidationError::BlockHeaderError(
                BlockHeaderValidationError::OldSeedHash
            )));
            // Every `ChainStorageError` becomes this when it crosses into validation, so a transient LMDB read
            // failure inside `get_previous_timestamps` or `check_not_bad_block` lands here.
            assert!(verdict_can_change(&ValidationError::FatalStorageError(
                "transient".to_string()
            )));
            assert!(verdict_can_change(
                &ValidationError::IncorrectNumberOfTimestampsProvided {
                    expected: 11,
                    actual: 3
                }
            ));
            assert!(verdict_can_change(&ValidationError::HeaderHashMismatch(
                "mismatch".to_string()
            )));
            assert!(verdict_can_change(&ValidationError::HeaderHeightMismatch(
                "7 != 8".to_string()
            )));
            // A local RandomX VM build failure, such as a failed cache allocation.
            assert!(verdict_can_change(&ValidationError::MergeMineError(
                MergeMineError::RandomXVMFactoryError(RandomXVMFactoryError::PoisonedLockError)
            )));

            // ...and the ones that really are about this block and cannot come out differently later.
            assert!(!verdict_can_change(&ValidationError::ConsensusError(
                "nope".to_string()
            )));
            assert!(!verdict_can_change(&ValidationError::BadBlockFound {
                hash: FixedHash::zero().to_hex(),
                reason: "already known bad".to_string(),
            }));
            assert!(!verdict_can_change(&ValidationError::BlockHeaderError(
                BlockHeaderValidationError::InvalidHeight { expected: 5, actual: 9 }
            )));
        }

        /// A verdict that can change must stop the walk, not rewind the chain.
        ///
        /// The block above the fork is dated a century into the future, which is what a node whose own clock is
        /// far behind the network sees on every recent header. Before this, *every* `ValidationError` rewound -
        /// including this one - so such a node would boot, walk to the fork, delete its whole post-fork suffix and
        /// latch `is_rebuilt: true`, leaving it to resync across a fork most of its peers have not taken yet.
        #[tokio::test]
        async fn a_verdict_that_can_change_stops_the_walk_instead_of_rewinding() {
            const FUTURE: u64 = ACTIVATION + 3;

            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain_from(&path, chain_specs_with(None, Some(FUTURE)), true);

            let db = create_custom_blockchain_at_path(&path, rules(ACTIVATION, POST_FORK_WINDOW), true);
            // The walk repairs up to the block below the offending one and then stops.
            for _ in 0..600 {
                if rebuild_status(&db).last_rebuild_height == Some(FUTURE - 1) {
                    break;
                }
                tokio::time::sleep(StdDuration::from_millis(50)).await;
            }
            // Give it long enough to do the wrong thing if it were going to.
            tokio::time::sleep(StdDuration::from_millis(500)).await;

            assert_eq!(
                db.get_chain_metadata().unwrap().best_block_height(),
                CHAIN_LEN,
                "a verdict that can change must not rewind a single block"
            );
            assert_eq!(
                db.db_read_access().unwrap().fetch_last_header().unwrap().height,
                CHAIN_LEN,
                "a verdict that can change must not delete a single header"
            );
            assert_eq!(
                rebuild_status(&db),
                AccumulatedDataRebuildStatus {
                    is_rebuilt: false,
                    last_rebuild_height: Some(FUTURE - 1),
                },
                "the walk must stop unfinished so the next startup retries the same height"
            );
        }

        /// A pruned node that genuinely cannot perform the rewind repairs everything up to it and then stops.
        ///
        /// The refusal is asked about the rewind actually being attempted, so a pruned node is not excluded from
        /// the repair for a rewind that may never happen - it gets the whole repair up to the height that needs
        /// one. What it does not get is the rewind, and the walk stops there with `is_rebuilt` still false.
        ///
        /// Leaving `[activation, H-1]` rewritten and `[H, tip]` stale is the accepted outcome here, not a new
        /// one: `StrictAction::Stop`, `StrictAction::StopHeaderOnly` and the consecutive-retry bound all produce
        /// it deliberately, and it is transient for the same reason - the next startup resumes from the
        /// persisted watermark.
        #[tokio::test]
        async fn a_pruned_node_that_cannot_rewind_repairs_up_to_the_refusal_and_stops() {
            const WEAK: u64 = ACTIVATION + 3;

            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain(&path, Some(WEAK));
            let post_fork = rules(ACTIVATION, POST_FORK_WINDOW);
            // Driven by hand, and from the same open the pruned-node state is set up in - see
            // `a_pruned_node_past_the_activation_height_is_still_repaired`.
            let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), true);
            // A pruned node whose history no longer reaches `WEAK - 1`.
            let mut txn = DbTransaction::new();
            txn.set_pruning_horizon(5);
            txn.set_pruned_height(CHAIN_LEN - 5);
            db.write(txn).unwrap();

            let difficulty_calculator = DifficultyCalculator::new(post_fork.clone(), RandomXFactory::new(1));
            let validator = HeaderFullValidator::new(post_fork.clone(), difficulty_calculator.clone());
            let step_at = |height: u64| {
                process_accumulated_data_for_height(
                    db.db.clone(),
                    difficulty_calculator.clone(),
                    &validator,
                    &post_fork,
                    height,
                    &post_fork.consensus_constants(height).clone(),
                    ACTIVATION,
                )
            };
            for height in ACTIVATION..WEAK {
                step_at(height).unwrap_or_else(|e| {
                    panic!("the repair must not be refused before the rewind, got {e} at {height}")
                });
            }
            let refused = step_at(WEAK);
            assert!(
                refused.is_err(),
                "the rewind this pruned node cannot perform must be refused, got {:?}",
                refused.map(|s| format!("{s:?}"))
            );

            // The refusal is about the rewind, so everything below it was still repaired.
            let diverged_below_the_refusal = divergences_in_range(&db, &post_fork, ACTIVATION, WEAK - 1);
            assert!(
                diverged_below_the_refusal.is_empty(),
                "a pruned node must still be repaired up to the height that needs a rewind, got \
                 {diverged_below_the_refusal:?}"
            );

            // And the rewind itself was refused, so not a block and not a header went.
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), CHAIN_LEN);
            assert_eq!(
                db.db_read_access().unwrap().fetch_last_header().unwrap().height,
                CHAIN_LEN
            );
            assert_eq!(
                rebuild_status(&db),
                AccumulatedDataRebuildStatus {
                    is_rebuilt: false,
                    last_rebuild_height: Some(WEAK - 1),
                },
                "a refused rewind must leave the repair unfinished"
            );
            assert!(
                db.db_read_access()
                    .unwrap()
                    .fetch_strongest_orphan_chain_tips()
                    .unwrap()
                    .is_empty(),
                "a refused rewind must not leave an orphan chain tip behind"
            );
        }

        /// The walk climbs to the header tip, and a height that has only a header is repaired like any other.
        ///
        /// The companion to `header_only_heights_above_the_block_tip_are_armed_for_and_repaired`, driven by hand
        /// so that the single step at the header-only height can be inspected directly: it must come back
        /// `Processed`, with the accumulated data rewritten, and with the header still there.
        #[tokio::test]
        async fn the_strict_walk_repairs_up_to_the_header_tip() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain(&path, None);
            let post_fork = rules(ACTIVATION, POST_FORK_WINDOW);
            // Opened under rules the migration skips, so the walk does not start on its own and the test drives it.
            let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), true);

            // Drop the tip *block* but keep its header, which is exactly the shape header sync leaves behind.
            {
                let access = db.db_read_access().unwrap();
                let tip = access.fetch_chain_header_by_height(CHAIN_LEN).unwrap();
                let new_tip = access.fetch_chain_header_by_height(CHAIN_LEN - 1).unwrap();
                let expected_best = *access.fetch_chain_metadata().unwrap().best_block_hash();
                drop(access);
                let mut txn = DbTransaction::new();
                txn.delete_tip_block(*tip.hash());
                txn.set_best_block(
                    new_tip.height(),
                    new_tip.accumulated_data().hash,
                    new_tip.accumulated_data().total_accumulated_difficulty,
                    expected_best,
                    new_tip.timestamp(),
                );
                db.write(txn).unwrap();
            }
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), CHAIN_LEN - 1);
            assert_eq!(
                db.db_read_access().unwrap().fetch_last_header().unwrap().height,
                CHAIN_LEN,
                "the header must survive so that this really is a header-only height"
            );

            let difficulty_calculator = DifficultyCalculator::new(post_fork.clone(), RandomXFactory::new(1));
            let validator = HeaderFullValidator::new(post_fork.clone(), difficulty_calculator.clone());
            let step = process_accumulated_data_for_height(
                db.db.clone(),
                difficulty_calculator,
                &validator,
                &post_fork,
                CHAIN_LEN,
                &post_fork.consensus_constants(CHAIN_LEN).clone(),
                ACTIVATION,
            )
            .unwrap();

            match step {
                RebuildStep::Processed(status) => assert_eq!(
                    status,
                    AccumulatedDataRebuildStatus {
                        is_rebuilt: true,
                        last_rebuild_height: Some(CHAIN_LEN),
                    },
                    "the walk must repair the header-only height and finish at the header tip"
                ),
                other => panic!("expected the header-only height to be repaired, got {other:?}"),
            }
            // Repairing it rewrites it; it does not remove it, and it does not move the block tip.
            assert_eq!(
                db.db_read_access().unwrap().fetch_last_header().unwrap().height,
                CHAIN_LEN,
                "repairing a header-only height must not delete it"
            );
            assert_eq!(db.get_chain_metadata().unwrap().best_block_height(), CHAIN_LEN - 1);
            assert!(
                divergences_from_stored(&db, &post_fork, CHAIN_LEN).is_empty(),
                "the header-only height's target must have been recomputed under the post-fork rules"
            );
        }

        /// The orphan cleanup after a rewind may not be able to fail part way, so it may not probe first.
        ///
        /// `remove_orphan_chain_tip` fails the whole transaction on a hash that is not a tip, and the obvious
        /// guard - `fetch_orphan_chain_tip_by_hash` - returns `Err(ValueNotFound)` rather than `Ok(None)` for a
        /// tip entry whose orphan block is missing, which is the very case the guard was there for.
        #[tokio::test]
        async fn removing_an_orphan_chain_tip_that_is_not_there_is_not_an_error() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            build_pre_fork_chain(&path, None);
            let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), true);

            let mut txn = DbTransaction::new();
            txn.remove_orphan_chain_tip(FixedHash::zero());
            assert!(
                db.write(txn).is_err(),
                "the strict variant must still fail, or the `if_exists` one would be pointless"
            );

            let mut txn = DbTransaction::new();
            txn.remove_orphan_chain_tip_if_exists(FixedHash::zero());
            db.write(txn).unwrap();
        }

        /// §6.6 - the three cases where there is nothing to repair.
        #[tokio::test]
        async fn the_migration_is_a_no_op_where_there_is_nothing_to_repair() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            let (targets_before, _, _) = build_pre_fork_chain(&path, None);

            let cases: Vec<(&str, BaseNodeConsensusManager)> = vec![
                // Igor / Stagenet / NextNet: no entry ever turns the verifier on.
                ("unscheduled", rules_unscheduled()),
                // LocalNet: the base entry carries the rule, so nothing was mined under the old rules.
                ("active from genesis", rules_active_from_genesis()),
                // Esmeralda today: the chain has not reached the fork.
                ("tip below activation", rules(CHAIN_LEN + 50, POST_FORK_WINDOW)),
            ];

            // What `build_pre_fork_chain` left behind: a rebuild that ran to completion at the tip.
            let status_before = AccumulatedDataRebuildStatus {
                is_rebuilt: true,
                last_rebuild_height: Some(CHAIN_LEN),
            };

            for (name, case_rules) in cases {
                let db = create_custom_blockchain_at_path(&path, case_rules, false);
                assert_eq!(
                    rebuild_status(&db),
                    status_before,
                    "{name}: the migration must arm nothing and leave the status exactly as it found it"
                );
                assert_eq!(
                    db.get_chain_metadata().unwrap().best_block_height(),
                    CHAIN_LEN,
                    "{name}"
                );
                assert_eq!(stored_targets(&db), targets_before, "{name}: nothing may be rewritten");
                rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
            }

            // The control: with the fork actually scheduled and reached, the same database *is* armed.
            let db = create_custom_blockchain_at_path(&path, rules(ACTIVATION, POST_FORK_WINDOW), true);
            assert_eq!(rebuild_status(&db).last_rebuild_height, Some(ACTIVATION - 1));
            assert!(!rebuild_status(&db).is_rebuilt);
            await_rebuild(&db).await;
        }

        /// §6.7 - orphans at or above the fork are purged, orphans below it are left alone.
        ///
        /// A stale orphan tip carries a `total_accumulated_difficulty` built from pre-fork targets and can win an
        /// accumulated difficulty comparison it should lose, reorging the node onto a stale-target side chain the
        /// moment the main chain is repaired.
        #[tokio::test]
        async fn orphans_at_or_above_the_activation_height_are_purged() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            let (_, _, chain) = build_pre_fork_chain(&path, None);

            let (below_hashes, above_hashes) = {
                // See the note in the v5 coexistence test: an armed migration would keep this environment open.
                let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), false);

                // Forks off height 50 and off height 105, so the orphans themselves sit at 51/52 and 106/107.
                let (_, below) = create_orphan_chain(
                    &db,
                    &[("LO1->GB", 1, 120), ("LO2->LO1", 1, 120)][..],
                    chain.get("M50").unwrap().clone(),
                );
                let (_, above) = create_orphan_chain(
                    &db,
                    &[("HO1->GB", 1, 120), ("HO2->HO1", 1, 120)][..],
                    chain.get("M105").unwrap().clone(),
                );
                let below_hashes: Vec<_> = ["LO1", "LO2"].iter().map(|n| *below.get(*n).unwrap().hash()).collect();
                let above_hashes: Vec<_> = ["HO1", "HO2"].iter().map(|n| *above.get(*n).unwrap().hash()).collect();

                // `create_orphan_chain` chains the orphans but does not record either branch as a tip, and the tip
                // entry is the half that actually matters here - it is what carries the stale
                // `total_accumulated_difficulty` into a chain strength comparison.
                let mut txn = DbTransaction::new();
                for (name, chain) in [("LO2", &below), ("HO2", &above)] {
                    let block = chain.get(name).unwrap();
                    txn.insert_orphan_chain_tip(*block.hash(), block.accumulated_data().total_accumulated_difficulty);
                }
                db.write(txn).unwrap();

                let access = db.db_read_access().unwrap();
                for hash in below_hashes.iter().chain(above_hashes.iter()) {
                    assert!(access.contains(&DbKey::OrphanBlock(*hash)).unwrap());
                }
                assert!(
                    access
                        .fetch_orphan_chain_tip_by_hash(&below_hashes[1])
                        .unwrap()
                        .is_some()
                );
                assert!(
                    access
                        .fetch_orphan_chain_tip_by_hash(&above_hashes[1])
                        .unwrap()
                        .is_some()
                );
                drop(access);

                rewind_migration_version_for_test(db.db_read_access().unwrap().db(), PRE_MIGRATION_VERSION).unwrap();
                (below_hashes, above_hashes)
            };

            let db = create_custom_blockchain_at_path(&path, rules(ACTIVATION, POST_FORK_WINDOW), true);
            {
                let access = db.db_read_access().unwrap();
                for hash in &above_hashes {
                    assert!(
                        !access.contains(&DbKey::OrphanBlock(*hash)).unwrap(),
                        "an orphan at or above the fork must be purged"
                    );
                }
                for hash in &below_hashes {
                    assert!(
                        access.contains(&DbKey::OrphanBlock(*hash)).unwrap(),
                        "an orphan below the fork must be left alone"
                    );
                }
                // The stale tip is gone and the pre-fork one is untouched. `delete_orphan` promotes a parent when
                // it removes a tip, but both purged orphans are above the fork, so the promotion is itself purged
                // and the branch leaves no tip behind at all.
                assert!(
                    access
                        .fetch_orphan_chain_tip_by_hash(&above_hashes[1])
                        .unwrap()
                        .is_none(),
                    "the stale orphan chain tip above the fork must be purged"
                );
                for hash in &above_hashes {
                    assert!(access.fetch_orphan_chain_tip_by_hash(hash).unwrap().is_none());
                }
                assert!(
                    access
                        .fetch_orphan_chain_tip_by_hash(&below_hashes[1])
                        .unwrap()
                        .is_some(),
                    "the pre-fork orphan chain tip must be left alone"
                );
            }
            await_rebuild(&db).await;
        }

        /// A reorg that lands while the walk is still climbing must not leave a stale orphan behind once the walk
        /// finishes.
        ///
        /// The migration's orphan purge runs once, at arming. On a real node the walk then takes a minute or so
        /// (longer on a node still finishing an earlier rebuild), and an ordinary reorg anywhere in that window
        /// re-creates exactly what the purge exists to remove: `rewind_to_height` stores the heights it removes
        /// as chained orphans via `insert_chained_orphan`, which copies the main chain's accumulated data
        /// verbatim - unrepaired, if the walk had not reached those heights yet. Because `is_rebuilt: true` is a
        /// one-way latch with nothing to re-arm it, a reorg back onto that branch hours later would run
        /// `restore_reorged_chain`, which validates nothing, and reinstate pre-fork-window targets and an
        /// inflated `total_accumulated_difficulty` into the main chain for good.
        ///
        /// So the purge is re-run in the transaction that writes the latch, and this is the test of that: the
        /// latch has to be a statement about the orphan pool, not only about the main chain.
        #[tokio::test]
        async fn a_reorg_during_the_walk_leaves_no_stale_orphan_behind() {
            let path = tari_test_utils::paths::create_temporary_data_path();
            let (_, _, chain) = build_pre_fork_chain(&path, None);
            let post_fork = rules(ACTIVATION, POST_FORK_WINDOW);
            // Opened under rules the migration skips, so neither the arming purge nor the background walk runs on
            // its own. The whole point is that the orphan arrives *after* arming, so the test drives the walk by
            // hand and plants the orphan part way through it.
            let db = create_custom_blockchain_at_path(&path, rules_unscheduled(), true);

            let difficulty_calculator = DifficultyCalculator::new(post_fork.clone(), RandomXFactory::new(1));
            let validator = HeaderFullValidator::new(post_fork.clone(), difficulty_calculator.clone());
            let walk = |height: u64| {
                process_accumulated_data_for_height(
                    db.db.clone(),
                    difficulty_calculator.clone(),
                    &validator,
                    &post_fork,
                    height,
                    &post_fork.consensus_constants(height).clone(),
                    ACTIVATION,
                )
                .unwrap_or_else(|e| panic!("the walk failed at height {height}: {e}"))
            };

            // Climb the strict suffix, but stop one short of the tip: the walk is still in flight.
            for height in ACTIVATION..CHAIN_LEN {
                let step = walk(height);
                assert!(
                    matches!(step, RebuildStep::Processed(_)),
                    "height {height} was not repaired, got {step:?}"
                );
            }
            assert!(
                !rebuild_status(&db).is_rebuilt,
                "the fixture is only meaningful while the walk is unfinished"
            );

            // The reorg lands. What it leaves behind is a chained orphan branch carrying accumulated data the
            // walk never looked at, plus the chain tip entry that is what actually carries the stale
            // `total_accumulated_difficulty` into a chain strength comparison. One branch above the activation
            // height and one below it, so the test can tell a purge from a wipe.
            let (below_hash, above_hash) = {
                let (_, below) =
                    create_orphan_chain(&db, &[("LO1->GB", 1, 120)][..], chain.get("M50").unwrap().clone());
                let (_, above) =
                    create_orphan_chain(&db, &[("HO1->GB", 1, 120)][..], chain.get("M105").unwrap().clone());
                let below = below.get("LO1").unwrap().clone();
                let above = above.get("HO1").unwrap().clone();
                let mut txn = DbTransaction::new();
                txn.insert_orphan_chain_tip(*below.hash(), below.accumulated_data().total_accumulated_difficulty);
                txn.insert_orphan_chain_tip(*above.hash(), above.accumulated_data().total_accumulated_difficulty);
                db.write(txn).unwrap();
                (*below.hash(), *above.hash())
            };
            {
                let access = db.db_read_access().unwrap();
                for hash in [&below_hash, &above_hash] {
                    assert!(access.contains(&DbKey::OrphanBlock(*hash)).unwrap());
                    assert!(access.fetch_orphan_chain_tip_by_hash(hash).unwrap().is_some());
                }
            }

            // The last height finishes the walk.
            let step = walk(CHAIN_LEN);
            match step {
                RebuildStep::Processed(status) => assert_eq!(status, AccumulatedDataRebuildStatus {
                    is_rebuilt: true,
                    last_rebuild_height: Some(CHAIN_LEN),
                }),
                other => panic!("expected the walk to finish, got {other:?}"),
            }

            let access = db.db_read_access().unwrap();
            assert!(
                !access.contains(&DbKey::OrphanBlock(above_hash)).unwrap(),
                "an orphan at or above the fork that appeared after arming must be purged before the latch is written"
            );
            assert!(
                access.fetch_orphan_chain_tip_by_hash(&above_hash).unwrap().is_none(),
                "the stale orphan chain tip is the half that wins a comparison it should lose; it must go too"
            );
            assert!(
                access.contains(&DbKey::OrphanBlock(below_hash)).unwrap(),
                "an orphan below the fork was computed under rules that have not changed and must be left alone"
            );
            assert!(
                access.fetch_orphan_chain_tip_by_hash(&below_hash).unwrap().is_some(),
                "the pre-fork orphan chain tip must be left alone"
            );
        }
    }

    mod blockchain_consistency_check {
        use tari_transaction_components::{
            tari_amount::MicroMinotari,
            test_helpers::schema_to_transaction,
            txn_schema,
        };

        use super::*;
        use crate::{
            block_spec,
            test_helpers::blockchain::{TestBlockchain, create_store_with_consensus},
        };

        /// B1..B6, where B3 spends the B1 coinbase.
        fn create_chain_with_spend() -> TestBlockchain {
            let rules = create_consensus_rules();
            let db = create_store_with_consensus(rules.clone());
            let mut blockchain = TestBlockchain::new(db, rules);
            let (_, coinbase_1) = blockchain.add_next_tip(block_spec!("B1")).unwrap();
            blockchain.add_next_tip(block_spec!("B2")).unwrap();
            let (txs, _) = schema_to_transaction(
                &[txn_schema!(from: vec![coinbase_1], to: vec![MicroMinotari(500_000)])],
                &blockchain.km,
            );
            let txs = txs.iter().map(|t| (**t).clone()).collect();
            blockchain.add_next_tip(block_spec!("B3", transactions: txs)).unwrap();
            blockchain.add_next_tip(block_spec!("B4")).unwrap();
            blockchain.add_next_tip(block_spec!("B5")).unwrap();
            blockchain.add_next_tip(block_spec!("B6")).unwrap();
            blockchain
        }

        fn check(
            blockchain: &TestBlockchain,
            height: u64,
            full_validation: bool,
        ) -> Result<BlockchainCheckStatus, ChainStorageError> {
            verify_blockchain_consistency_for_height(
                blockchain.db().db.clone(),
                &blockchain.db().validators,
                height,
                full_validation,
            )
            .map_err(|(e, _, _)| e)
            .map(|status| status.expect("the header did not change during the check"))
        }

        fn rewind(blockchain: &TestBlockchain, height: u64, failed_body: Option<FailedBody>) -> RewindOutcome {
            let db = blockchain.db();
            rewind_if_still_corrupt(&mut *db.db_write_access().unwrap(), &db.validators, height, failed_body).unwrap()
        }

        /// Makes the stored body of `name` fail full validation by damaging its kernel's index row.
        fn damage_kernel_index(blockchain: &TestBlockchain, name: &'static str) -> FailedBody {
            let block = blockchain.get_block_and_smt_by_name(name).unwrap();
            let excess_sig = &block.block().body.kernels()[0].excess_sig;
            blockchain
                .db()
                .db_read_access()
                .unwrap()
                .write_undecodable_kernel_index_for_test(excess_sig);
            FailedBody {
                height: block.height(),
                hash: *block.hash(),
            }
        }

        #[test]
        fn archival_chain_passes_full_check() {
            let blockchain = create_chain_with_spend();
            for height in 1..=6 {
                check(&blockchain, height, true).unwrap();
            }
        }

        #[test]
        fn pruned_bodies_pass_full_check() {
            let blockchain = create_chain_with_spend();
            let mut txn = DbTransaction::new();
            txn.set_pruning_horizon(2);
            blockchain.db().write(txn).unwrap();
            blockchain.db().prune_to_height(4).unwrap();
            assert!(blockchain.db().get_chain_metadata().unwrap().is_pruned_node());

            for height in 1..=6 {
                check(&blockchain, height, true).unwrap();
            }
        }

        #[test]
        fn headers_ahead_of_block_tip_pass_check() {
            let mut blockchain = create_chain_with_spend();
            let (b7, _) = blockchain.create_chained_block(block_spec!("B7", parent: "B6"));
            blockchain
                .db()
                .insert_valid_headers(vec![b7.to_chain_header()])
                .unwrap();
            assert_eq!(blockchain.db().get_chain_metadata().unwrap().best_block_height(), 6);

            for full_validation in [false, true] {
                let status = check(&blockchain, 7, full_validation).unwrap();
                let (has_concluded, last_check_height, current_height) = status.checked_status();
                assert!(has_concluded);
                assert_eq!(last_check_height, 7);
                assert_eq!(current_height, 7);
            }
        }

        #[test]
        fn header_not_linked_to_previous_is_corruption() {
            let mut blockchain = create_chain_with_spend();
            let b1 = blockchain.get_block_and_smt_by_name("B1").unwrap();
            let (b7, _) = blockchain.create_chained_block(block_spec!("B7", parent: "B6"));
            let mut header = b7.header().clone();
            header.prev_hash = *b1.hash();
            let mut accumulated_data = b7.accumulated_data().clone();
            accumulated_data.hash = header.hash();
            let unlinked = ChainHeader::try_construct(header, accumulated_data).unwrap();
            blockchain
                .db()
                .db_read_access()
                .unwrap()
                .insert_unlinked_header_for_test(&unlinked);

            for full_validation in [false, true] {
                let err = check(&blockchain, 7, full_validation).unwrap_err();
                assert!(matches!(err, ChainStorageError::CorruptedDatabase(_)), "{err:?}");
            }

            // Asked past the header tip, the re-check clamps to height 7 and rewinds to just below it.
            let outcome = rewind(&blockchain, 9, None);
            assert!(
                matches!(outcome, RewindOutcome::Rewound {
                    corrupt_height: 7,
                    best_block_height: Some(6)
                }),
                "{outcome:?}"
            );
            assert_eq!(blockchain.db().fetch_last_header().unwrap().height, 6);
            check(&blockchain, 6, true).unwrap();
        }

        #[test]
        fn missing_header_accumulated_data_is_corruption() {
            let mut blockchain = create_chain_with_spend();
            let (b7, _) = blockchain.create_chained_block(block_spec!("B7", parent: "B6"));
            blockchain
                .db()
                .insert_valid_headers(vec![b7.to_chain_header()])
                .unwrap();
            blockchain
                .db()
                .db_read_access()
                .unwrap()
                .delete_header_accumulated_data_for_test(b7.header());

            let err = check(&blockchain, 7, false).unwrap_err();
            assert!(matches!(err, ChainStorageError::CorruptedDatabase(_)), "{err:?}");
        }

        #[test]
        fn undecodable_header_accumulated_data_is_corruption() {
            let mut blockchain = create_chain_with_spend();
            let (b7, _) = blockchain.create_chained_block(block_spec!("B7", parent: "B6"));
            blockchain
                .db()
                .insert_valid_headers(vec![b7.to_chain_header()])
                .unwrap();
            blockchain
                .db()
                .db_read_access()
                .unwrap()
                .write_undecodable_header_accumulated_data_for_test(b7.header());

            let err = check(&blockchain, 7, false).unwrap_err();
            assert!(matches!(err, ChainStorageError::CorruptedDatabase(_)), "{err:?}");
        }

        #[test]
        fn undecodable_tip_header_is_confirmed_but_not_rewound() {
            let mut blockchain = create_chain_with_spend();
            let (b7, _) = blockchain.create_chained_block(block_spec!("B7", parent: "B6"));
            blockchain
                .db()
                .insert_valid_headers(vec![b7.to_chain_header()])
                .unwrap();
            blockchain
                .db()
                .db_read_access()
                .unwrap()
                .write_undecodable_header_for_test(7);

            let err = check(&blockchain, 7, false).unwrap_err();
            assert!(matches!(err, ChainStorageError::CorruptedDatabase(_)), "{err:?}");
            let outcome = rewind(&blockchain, 7, None);
            assert!(matches!(outcome, RewindOutcome::NotRewound(_)), "{outcome:?}");
            assert_eq!(blockchain.db().get_chain_metadata().unwrap().best_block_height(), 6);
        }

        #[test]
        fn undecodable_kernel_index_row_is_corruption_in_full_check() {
            let blockchain = create_chain_with_spend();
            damage_kernel_index(&blockchain, "B3");

            check(&blockchain, 3, false).unwrap();
            let err = check(&blockchain, 3, true).unwrap_err();
            assert!(matches!(err, ChainStorageError::CorruptedDatabase(_)), "{err:?}");
        }

        #[test]
        fn body_verdict_rewinds_only_while_the_same_block_is_still_bad() {
            let blockchain = create_chain_with_spend();
            let b5 = blockchain.get_block_and_smt_by_name("B5").unwrap();
            let b6 = blockchain.get_block_and_smt_by_name("B6").unwrap();

            // A different block is stored at the height now.
            let other_block = FailedBody {
                height: 6,
                hash: *b5.hash(),
            };
            let outcome = rewind(&blockchain, 6, Some(other_block));
            assert!(matches!(outcome, RewindOutcome::NotReproduced), "{outcome:?}");

            // The same block is stored, but its body validates now.
            let same_block = FailedBody {
                height: 6,
                hash: *b6.hash(),
            };
            let outcome = rewind(&blockchain, 6, Some(same_block));
            assert!(matches!(outcome, RewindOutcome::NotReproduced), "{outcome:?}");
            assert_eq!(blockchain.db().get_chain_metadata().unwrap().best_block_height(), 6);

            // The same block is stored and its body is still bad.
            let failed_body = damage_kernel_index(&blockchain, "B6");
            let outcome = rewind(&blockchain, 6, Some(failed_body));
            assert!(
                matches!(outcome, RewindOutcome::Rewound {
                    corrupt_height: 6,
                    best_block_height: Some(5)
                }),
                "{outcome:?}"
            );
            assert_eq!(blockchain.db().get_chain_metadata().unwrap().best_block_height(), 5);
        }

        #[test]
        fn body_verdict_at_a_now_pruned_height_does_not_rewind() {
            let blockchain = create_chain_with_spend();
            let b4 = blockchain.get_block_and_smt_by_name("B4").unwrap();
            let mut txn = DbTransaction::new();
            txn.set_pruning_horizon(2);
            blockchain.db().write(txn).unwrap();
            blockchain.db().prune_to_height(4).unwrap();
            assert!(blockchain.db().get_chain_metadata().unwrap().pruned_height() >= 4);

            let failed_body = FailedBody {
                height: 4,
                hash: *b4.hash(),
            };
            let outcome = rewind(&blockchain, 4, Some(failed_body));
            assert!(matches!(outcome, RewindOutcome::NotReproduced), "{outcome:?}");
            assert_eq!(blockchain.db().get_chain_metadata().unwrap().best_block_height(), 6);
        }

        #[tokio::test]
        async fn corruption_at_the_resume_height_is_recorded_below_it() {
            let mut blockchain = create_chain_with_spend();
            let b1 = blockchain.get_block_and_smt_by_name("B1").unwrap();
            let (b7, _) = blockchain.create_chained_block(block_spec!("B7", parent: "B6"));
            let mut header = b7.header().clone();
            header.prev_hash = *b1.hash();
            let mut accumulated_data = b7.accumulated_data().clone();
            accumulated_data.hash = header.hash();
            let unlinked = ChainHeader::try_construct(header, accumulated_data).unwrap();
            let db = blockchain.db();
            db.db_read_access().unwrap().insert_unlinked_header_for_test(&unlinked);
            // A previous run got as far as height 7, so this one resumes there.
            db.db_write_access()
                .unwrap()
                .update_blockchain_consistency_check_status(BlockchainCheckRequest::SetCheckResult {
                    has_concluded: false,
                    last_check_height: 7,
                    current_height: 7,
                })
                .unwrap();

            db.request_blockchain_consistency_check(false, false, 1).unwrap();
            let mut status = db.fetch_blockchain_consistency_check_status().unwrap().unwrap();
            for _ in 0..500 {
                if !status.is_running() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
                status = db.fetch_blockchain_consistency_check_status().unwrap().unwrap();
            }

            assert!(!status.is_running());
            assert!(status.last_failure.as_ref().unwrap().corrupt_db, "{status:?}");
            assert_eq!(status.last_check_height, Some(6));
        }

        #[test]
        fn genesis_only_database_passes_check() {
            let db = create_store_with_consensus(create_consensus_rules());
            for full_validation in [false, true] {
                let status =
                    verify_blockchain_consistency_for_height(db.db.clone(), &db.validators, 1, full_validation)
                        .map_err(|(e, _, _)| e)
                        .unwrap()
                        .unwrap();
                let (has_concluded, last_check_height, current_height) = status.checked_status();
                assert!(has_concluded);
                assert_eq!(last_check_height, 0);
                assert_eq!(current_height, 0);
            }
            let outcome =
                rewind_if_still_corrupt(&mut *db.db_write_access().unwrap(), &db.validators, 1, None).unwrap();
            assert!(matches!(outcome, RewindOutcome::NotReproduced), "{outcome:?}");
        }

        #[test]
        fn stale_corruption_verdict_does_not_rewind() {
            let blockchain = create_chain_with_spend();
            let outcome = rewind(&blockchain, 6, None);
            assert!(matches!(outcome, RewindOutcome::NotReproduced), "{outcome:?}");
            assert_eq!(blockchain.db().get_chain_metadata().unwrap().best_block_height(), 6);
            assert_eq!(blockchain.db().fetch_last_header().unwrap().height, 6);
        }
    }

    fn create_consensus_rules() -> BaseNodeConsensusManager {
        BaseNodeConsensusManager::builder(Network::LocalNet)
            .add_consensus_constants(
                ConsensusConstantsBuilder::new(Network::LocalNet)
                    .clear_proof_of_work()
                    // `BlockSpec` mines every block at a hardcoded difficulty (1 by default) regardless of the
                    // consensus target, so under TIP-RFC-MT-0004 the second consecutive Sha3x block would correctly
                    // be rejected for not clearing its 2x target. That is a property of the test harness, not of the
                    // reorg behaviour under test, so switch the backoff off here.
                    .with_pow_backoff_cap(POW_BACKOFF_DISABLED)
                    .add_proof_of_work(PowAlgorithm::Sha3x, PowAlgorithmConstants {
                        min_difficulty: Difficulty::min(),
                        max_difficulty: Difficulty::from_u64(100).expect("valid difficulty"),
                        target_time: 120,
                    })
                    .build(),
            )
            .build()
            .unwrap()
    }
}
