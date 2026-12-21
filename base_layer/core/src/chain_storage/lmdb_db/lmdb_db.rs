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

//! # LMDB Database with Integrated Stats Collection
//!
//! This module provides an LMDB-based blockchain database with built-in statistics collection
//! for monitoring database operations and migrations.
//!
//! ## Stats Collection
//!
//! Every `LMDBDatabase` instance automatically includes a `StatsCollector` that tracks:
//! - Migration progress during database creation
//! - Operation statistics (operations per second, progress percentage)
//! - Real-time updates via tokio watch channels
//!
//! ## Usage Example
//!
//! ```no_run
//! # use std::path::Path;
//! # use tokio::sync::watch;
//! # use tari_storage::lmdb_store::LMDBConfig;
//! # use crate::consensus::ConsensusManager;
//! # use crate::chain_storage::lmdb_db::stats_collector::DatabaseStats;
//! // Create database with automatic stats collection
//! let db = create_lmdb_database(
//!     Path::new("./test_db"),
//!     LMDBConfig::default(),
//!     ConsensusManager::default(),
//! )?;
//!
//! // Access the stats collector
//! let stats_collector = db.stats_collector();
//!
//! // Subscribe to progress updates
//! let progress_receiver = stats_collector.subscribe();
//!
//! // Subscribe additional receivers for different consumers
//! let ui_receiver = stats_collector.subscribe_sender();
//! let logging_receiver = stats_collector.subscribe_sender();
//!
//! // Check current progress
//! let current_progress = stats_collector.progress_percentage();
//! let ops_per_second = stats_collector.operations_per_second();
//! println!(
//!     "Progress: {:.1}%, Ops/sec: {:.2}",
//!     current_progress, ops_per_second
//! );
//!
//! // Alternative: Create database with external stats channel
//! let (stats_sender, mut stats_receiver) = watch::channel(DatabaseStats::default());
//! let db_with_channel = create_lmdb_database_with_stats_channel(
//!     Path::new("./test_db_with_channel"),
//!     LMDBConfig::default(),
//!     ConsensusManager::default(),
//!     Some(stats_sender),
//! )?;
//!
//! // The stats_receiver will automatically receive updates from the database
//! // as operations are performed
//! ```
//!
//! The stats collector is automatically updated during:
//! - Database migrations
//! - Metadata updates

// CompressedPublicKey used in BTreeSet triggers this warning, which is not applicable here
#![allow(clippy::mutable_key_type)]

use std::{
    cmp::{Reverse, max, min},
    collections::HashSet,
    convert::TryFrom,
    fmt,
    fs::{self, File},
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

use fs2::FileExt;
use jmt::{JellyfishMerkleTree, KeyHash, storage::TreeWriter};
use lmdb_zero::{
    ConstTransaction,
    Database,
    DatabaseOptions,
    EnvBuilder,
    Environment,
    Error as LmdbError,
    LmdbResultExt,
    ReadTransaction,
    WriteTransaction,
    error::NOTFOUND,
    open,
    traits::{AsLmdbBytes, CreateCursor},
};
use log::*;
use primitive_types::{U256, U512};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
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
        PrivateKey,
        UncompressedCommitment,
    },
};
use tari_node_components::blocks::{Block, BlockHeader, BlockHeaderAccumulatedData, ChainBlock, ChainHeader};
use tari_storage::lmdb_store::{BYTES_PER_MB, LMDBBuilder, LMDBConfig, LMDBStore, db};
use tari_transaction_components::{
    MicroMinotari,
    aggregated_body::AggregateBody,
    consensus::{
        ConsensusConstants,
        consensus_constants::{BlockVersion, UNSCHEDULED_ACTIVATION_HEIGHT},
    },
    tari_proof_of_work::{AccumulatedDifficulty, Difficulty, PowAlgorithm},
    transaction_components::{
        OutputType,
        SideChainFeatureData,
        SideChainId,
        SpentOutput,
        TransactionInput,
        TransactionKernel,
        TransactionOutput,
        ValidatorNodeRegistration,
    },
};
use tari_utilities::{
    ByteArray,
    hex::{Hex, to_hex},
};
use tokio::sync::watch;

use super::{
    lmdb_tree_reader::{LmdbTreeReader, OwnedLmdbTreeReader},
    lmdb_tree_writer::LmdbTreeWriter,
    stats_collector::{DatabaseStats, LMDBStatsCollector, MigrationPhase},
};
use crate::{
    PrunedKernelMmr,
    blocks::{BlockAccumulatedData, UpdateBlockAccumulatedData},
    chain_storage::{
        BlockchainBackend,
        ChainTipData,
        DbBasicStats,
        DbSize,
        HorizonData,
        InputMinedInfo,
        MinedInfo,
        MmrTree,
        Optional,
        Reorg,
        ValidatorNodeEntry,
        ValidatorNodeRegistrationInfo,
        blockchain_database::orphan_subtree_hashes,
        consts::BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW,
        db_transaction::{
            DbKey,
            DbTransaction,
            DbValue,
            HorizonStateTreeUpdate,
            HorizonSyncOutputCheckpoint,
            WriteOperation,
        },
        error::{ChainStorageError, OrNotFound},
        lmdb_db::{
            TransactionInputRowData,
            TransactionInputRowDataRef,
            TransactionKernelRowData,
            TransactionOutputRowData,
            composite_key::{CompositeKey, InputKey, OutputKey},
            helpers::deserialize,
            lmdb::{
                fetch_db_entry_sizes,
                lmdb_all,
                lmdb_clear,
                lmdb_delete,
                lmdb_delete_each_where,
                lmdb_delete_if_exists,
                lmdb_delete_key_value,
                lmdb_delete_keys_starting_with,
                lmdb_delete_typed,
                lmdb_exists,
                lmdb_exists_typed,
                lmdb_fetch_matching_after,
                lmdb_filter_map_values,
                lmdb_first_after,
                lmdb_get,
                lmdb_get_multiple,
                lmdb_get_single_or_vec,
                lmdb_get_typed,
                lmdb_insert,
                lmdb_insert_dup,
                lmdb_insert_into_vec,
                lmdb_insert_typed,
                lmdb_last,
                lmdb_len,
                lmdb_replace,
                lmdb_write_index_entries,
            },
            row_data::block_header_accumulated_data::{
                LmdbRowBlockHeaderAccumulatedDataV1,
                LmdbRowBlockHeaderAccumulatedDataV2,
            },
            validator_node_store::ValidatorNodeStore,
        },
        smt_hasher::SmtHasher,
        stats::DbTotalSizeStats,
        utxo_mined_info::OutputMinedInfo,
    },
    consensus::BaseNodeConsensusManager,
    proof_of_work::monero_rx::MoneroPowData,
};

type DatabaseRef = Arc<Database<'static>>;
pub(crate) struct TypedDatabaseRef<TKeyType: AsLmdbBytes + ?Sized, TValueType: DeserializeOwned + Serialize> {
    pub db: DatabaseRef,
    _marker_k: std::marker::PhantomData<TKeyType>,
    _marker_v: std::marker::PhantomData<TValueType>,
    pub name: &'static str,
}

impl<TKeyType: AsLmdbBytes + ?Sized, TValueType: DeserializeOwned + Serialize> TypedDatabaseRef<TKeyType, TValueType> {
    pub fn new(db: DatabaseRef, name: &'static str) -> Self {
        Self {
            db,
            _marker_k: std::marker::PhantomData,
            name,
            _marker_v: std::marker::PhantomData,
        }
    }
}

pub const LOG_TARGET: &str = "c::cs::lmdb_db::lmdb_db";

/// Fixed safety margin added on top of a write transaction's estimated serialized size when pre-growing
/// the LMDB map. Covers derived writes not present in the transaction's operations (most notably the
/// output SMT/JMT node churn produced while applying a block) and LMDB copy-on-write page overhead, so a
/// transaction can be applied in a single resize instead of resize-and-replaying the whole transaction.
const TXN_RESIZE_SAFETY_MARGIN_BYTES: usize = 128 * BYTES_PER_MB;

const LMDB_DB_METADATA: &str = "metadata";
const LMDB_DB_HEADERS: &str = "headers";
const LMDB_DB_HEADER_ACCUMULATED_DATA: &str = "header_accumulated_data";
const LMDB_DB_HEADER_ACCUMULATED_DATA_V2: &str = "header_accumulated_data_v2";
const LMDB_DB_BLOCK_ACCUMULATED_DATA: &str = "mmr_peak_data";
const LMDB_DB_BLOCK_HASHES: &str = "block_hashes";
const LMDB_DB_UTXOS: &str = "utxos";
const LMDB_DB_INPUTS: &str = "inputs";
const LMDB_DB_TXOS_HASH_TO_INDEX: &str = "txos_hash_to_index";
const LMDB_DB_KERNELS: &str = "kernels";
const LMDB_DB_KERNEL_EXCESS_INDEX: &str = "kernel_excess_index";
const LMDB_DB_KERNEL_EXCESS_SIG_INDEX: &str = "kernel_excess_sig_index";
const LMDB_DB_KERNEL_MMR_SIZE_INDEX: &str = "kernel_mmr_size_index";
const LMDB_DB_BURN_COMMITMENT_INDEX: &str = "burn_commitment_index";
const LMDB_DB_DELETED_TXO_HASH_TO_HEADER_INDEX: &str = "deleted_txo_hash_to_header_index";
const LMDB_DB_UTXO_COMMITMENT_INDEX: &str = "utxo_commitment_index";
const LMDB_DB_UNIQUE_ID_INDEX: &str = "unique_id_index";
const LMDB_DB_CONTRACT_ID_INDEX: &str = "contract_index";
const LMDB_DB_PAYREF_TO_OUTPUT_INDEX: &str = "payref_to_output_index";
const LMDB_DB_ORPHANS: &str = "orphans";
const LMDB_DB_MONERO_SEED_HEIGHT: &str = "monero_seed_height";
const LMDB_DB_MONERO_SEED_HEIGHT_INDEX: &str = "monero_seed_height_index";
const LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA: &str = "orphan_accumulated_data";
const LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA_V2: &str = "orphan_accumulated_data_v2";
const LMDB_DB_ORPHAN_CHAIN_TIPS: &str = "orphan_chain_tips";
const LMDB_DB_ORPHAN_PARENT_MAP_INDEX: &str = "orphan_parent_map_index";
const LMDB_DB_BAD_BLOCK_LIST: &str = "bad_blocks";
const LMDB_DB_REORGS: &str = "reorgs";
const LMDB_DB_VALIDATOR_NODES: &str = "validator_nodes";
const LMDB_DB_VALIDATOR_NODES_ACTIVATION: &str = "validator_nodes_activation_queue";
const LMDB_DB_VALIDATOR_NODES_EXIT: &str = "validator_nodes_exit";
const LMDB_DB_VALIDATOR_NODES_CANCELLED: &str = "validator_nodes_cancelled";
/// Retired: code template registrations are no longer indexed. Only opened by the v9 migration, which drops it.
const LMDB_DB_TEMPLATE_REGISTRATIONS: &str = "template_registrations";
const LMDB_DB_UTXO_SMT: &str = "utxo_smt";
const LMDB_DB_JMT_VALUE_DATA_V1: &str = "jmt_value_data";
const LMDB_DB_JMT_VALUE_DATA_V2: &str = "jmt_values_data";
const LMDB_DB_JMT_NODE_DATA_V1: &str = "jmt_node_data";
const LMDB_DB_JMT_NODE_DATA_V2: &str = "jmt_nodes_data";
const LMDB_DB_JMT_UNIQUE_KEY_DATA: &str = "jmt_unique_key_data";

/// Returns the list of all LMDB database names used by Tari.
/// This is the authoritative source for database names to avoid duplication.
pub fn get_all_database_names() -> Vec<&'static str> {
    vec![
        LMDB_DB_METADATA,
        LMDB_DB_HEADERS,
        LMDB_DB_HEADER_ACCUMULATED_DATA,
        LMDB_DB_HEADER_ACCUMULATED_DATA_V2,
        LMDB_DB_BLOCK_ACCUMULATED_DATA,
        LMDB_DB_BLOCK_HASHES,
        LMDB_DB_UTXOS,
        LMDB_DB_INPUTS,
        LMDB_DB_TXOS_HASH_TO_INDEX,
        LMDB_DB_KERNELS,
        LMDB_DB_KERNEL_EXCESS_INDEX,
        LMDB_DB_KERNEL_EXCESS_SIG_INDEX,
        LMDB_DB_KERNEL_MMR_SIZE_INDEX,
        LMDB_DB_BURN_COMMITMENT_INDEX,
        LMDB_DB_UTXO_COMMITMENT_INDEX,
        LMDB_DB_CONTRACT_ID_INDEX,
        LMDB_DB_UNIQUE_ID_INDEX,
        LMDB_DB_PAYREF_TO_OUTPUT_INDEX,
        LMDB_DB_DELETED_TXO_HASH_TO_HEADER_INDEX,
        LMDB_DB_ORPHANS,
        LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA,
        LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA_V2,
        LMDB_DB_MONERO_SEED_HEIGHT,
        LMDB_DB_MONERO_SEED_HEIGHT_INDEX,
        LMDB_DB_ORPHAN_CHAIN_TIPS,
        LMDB_DB_ORPHAN_PARENT_MAP_INDEX,
        LMDB_DB_BAD_BLOCK_LIST,
        LMDB_DB_REORGS,
        LMDB_DB_VALIDATOR_NODES,
        LMDB_DB_VALIDATOR_NODES_ACTIVATION,
        LMDB_DB_VALIDATOR_NODES_EXIT,
        LMDB_DB_VALIDATOR_NODES_CANCELLED,
        LMDB_DB_UTXO_SMT,
        LMDB_DB_JMT_VALUE_DATA_V2,
        LMDB_DB_JMT_NODE_DATA_V2,
    ]
}

/// Returns the names of retired LMDB databases that may still exist in databases that have not yet been migrated.
/// These are not opened by a running node, but diagnostic tools can use them to inspect older databases.
pub fn get_legacy_database_names() -> Vec<&'static str> {
    vec![
        LMDB_DB_TEMPLATE_REGISTRATIONS,
        LMDB_DB_JMT_VALUE_DATA_V1,
        LMDB_DB_JMT_NODE_DATA_V1,
        LMDB_DB_JMT_UNIQUE_KEY_DATA,
    ]
}

/// HeaderHash(32), mmr_pos(8), hash(32)
type KernelKey = CompositeKey<72>;
/// Core database creation logic shared between public functions.
///
/// Exposed `pub(crate)` so tests can open an LMDB at a known path with the exact same
/// database list and flags as the production code path — used by the byte-level fixture
/// comparison test in `chain_storage::tests::lmdb_unit_tests`.
pub(crate) fn build_lmdb_store<P: AsRef<Path>>(
    path: P,
    config: LMDBConfig,
) -> Result<(LMDBStore, File), ChainStorageError> {
    let flags = db::CREATE;
    debug!(target: LOG_TARGET, "Creating LMDB database at {:?}", path.as_ref());
    fs::create_dir_all(&path)?;

    let file_lock = acquire_exclusive_file_lock(path.as_ref())?;

    let env_flags = if config.no_read_ahead() {
        open::NOLOCK | open::NORDAHEAD
    } else {
        open::NOLOCK
    };
    let lmdb_store = LMDBBuilder::new()
        .set_path(path)
        // NOLOCK - No lock required because we manage the DB locking using a RwLock
        .set_env_flags(env_flags)
        .set_env_config(config)
        .set_max_number_of_databases(40)
        .add_database(LMDB_DB_METADATA, flags | db::INTEGERKEY)
        .add_database(LMDB_DB_HEADERS, flags | db::INTEGERKEY)
        .add_database(LMDB_DB_HEADER_ACCUMULATED_DATA, flags | db::INTEGERKEY)
        .add_database(LMDB_DB_HEADER_ACCUMULATED_DATA_V2, flags | db::INTEGERKEY)
        .add_database(LMDB_DB_BLOCK_ACCUMULATED_DATA, flags | db::INTEGERKEY)
        .add_database(LMDB_DB_BLOCK_HASHES, flags)
        .add_database(LMDB_DB_UTXOS, flags)
        .add_database(LMDB_DB_INPUTS, flags)
        .add_database(LMDB_DB_TXOS_HASH_TO_INDEX, flags)
        .add_database(LMDB_DB_KERNELS, flags)
        .add_database(LMDB_DB_KERNEL_EXCESS_INDEX, flags)
        .add_database(LMDB_DB_KERNEL_EXCESS_SIG_INDEX, flags)
        .add_database(LMDB_DB_KERNEL_MMR_SIZE_INDEX, flags)
        .add_database(LMDB_DB_BURN_COMMITMENT_INDEX, flags)
        .add_database(LMDB_DB_UTXO_COMMITMENT_INDEX, flags)
        .add_database(LMDB_DB_UNIQUE_ID_INDEX, flags)
        .add_database(LMDB_DB_CONTRACT_ID_INDEX, flags)
        .add_database(LMDB_DB_PAYREF_TO_OUTPUT_INDEX, flags)
        .add_database(LMDB_DB_DELETED_TXO_HASH_TO_HEADER_INDEX, flags)
        .add_database(LMDB_DB_ORPHANS, flags)
        .add_database(LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA, flags)
        .add_database(LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA_V2, flags)
        .add_database(LMDB_DB_MONERO_SEED_HEIGHT, flags)
        .add_database(LMDB_DB_MONERO_SEED_HEIGHT_INDEX, flags)
        .add_database(LMDB_DB_ORPHAN_CHAIN_TIPS, flags)
        .add_database(LMDB_DB_ORPHAN_PARENT_MAP_INDEX, flags | db::DUPSORT)
        .add_database(LMDB_DB_BAD_BLOCK_LIST, flags)
        .add_database(LMDB_DB_REORGS, flags | db::INTEGERKEY)
        .add_database(LMDB_DB_VALIDATOR_NODES, flags)
        .add_database(LMDB_DB_VALIDATOR_NODES_ACTIVATION, flags | db::DUPSORT | db::DUPFIXED)
        .add_database(LMDB_DB_VALIDATOR_NODES_EXIT, flags)
        .add_database(LMDB_DB_VALIDATOR_NODES_CANCELLED, flags)
        .add_database(LMDB_DB_UTXO_SMT, flags)
        .add_database(LMDB_DB_JMT_VALUE_DATA_V2, flags)
        .add_database(LMDB_DB_JMT_NODE_DATA_V2, flags)
        .build()
        .map_err(|err| ChainStorageError::CriticalError(format!("Could not create LMDB store:{err}")))?;
    debug!(target: LOG_TARGET, "LMDB database creation successful");

    Ok((lmdb_store, file_lock))
}

/// Create a simple read-only LMDB environment for basic statistics.
/// This opens the environment directly without trying to set up databases, avoiding permission issues.
pub fn create_readonly_lmdb_environment<P: AsRef<Path>>(path: P) -> Result<Arc<Environment>, ChainStorageError> {
    let path_ref = path.as_ref();
    debug!(target: LOG_TARGET, "Opening LMDB environment in read-only mode at {path_ref:?}");

    if !path_ref.exists() {
        return Err(ChainStorageError::CriticalError(format!(
            "Database path does not exist: {}",
            path_ref.display()
        )));
    }

    // Open LMDB environment directly in read-only mode (like the original working approach)
    let path_str = path_ref
        .to_str()
        .ok_or_else(|| ChainStorageError::CriticalError("Invalid path".to_string()))?;

    let env = unsafe {
        let mut builder = EnvBuilder::new()
            .map_err(|err| ChainStorageError::CriticalError(format!("Failed to create EnvBuilder: {err}")))?;
        builder
            .set_maxdbs(50)
            .map_err(|err| ChainStorageError::CriticalError(format!("Failed to set maxdbs: {err}")))?;
        let flags = open::NOLOCK | open::RDONLY | open::NOTLS;
        builder.open(path_str, flags, 0o644).map_err(|err| {
            ChainStorageError::CriticalError(format!(
                "Could not open LMDB environment in read-only mode: {} (path: {})",
                err,
                path_ref.display()
            ))
        })?
    };

    let env = Arc::new(env);

    debug!(target: LOG_TARGET, "LMDB read-only environment access successful");
    Ok(env)
}

pub fn create_lmdb_database<P: AsRef<Path>>(
    path: P,
    config: LMDBConfig,
    consensus_manager: BaseNodeConsensusManager,
) -> Result<LMDBDatabase, ChainStorageError> {
    open_lmdb_database_with_compaction(path.as_ref(), config, consensus_manager, None)
}

pub fn create_lmdb_database_with_stats_channel<P: AsRef<Path>>(
    path: P,
    config: LMDBConfig,
    consensus_manager: BaseNodeConsensusManager,
    stats_sender: Option<watch::Sender<DatabaseStats>>,
) -> Result<LMDBDatabase, ChainStorageError> {
    open_lmdb_database_with_compaction(path.as_ref(), config, consensus_manager, stats_sender)
}

/// Open the LMDB env, run migrations, and — if the on-disk file contains enough free pages to
/// be worth reclaiming — compact the env into a fresh file and reopen it.
///
/// The compaction trigger is decoupled from any specific migration: it inspects the LMDB env's
/// own page accounting (`mdb_env_info` + per-DB `mdb_stat`) and only fires when free pages
/// inside `data.mdb` exceed both an absolute and a fractional threshold. This means the JMT v1
/// → v2 migration (and any future migration that drops databases) is reclaimed automatically,
/// and so is incidental long-term fragmentation, without coupling the compaction step to a
/// specific migration version.
///
/// The compaction step writes a fresh `data.mdb` next to the original via `mdb_env_copy2` with
/// `MDB_CP_COMPACT`, then atomically swaps it in. The original is renamed to `data.mdb.bak` as a
/// safety net: if any of the swap/reopen steps fail the operator can restore it manually.
fn open_lmdb_database_with_compaction(
    path: &Path,
    config: LMDBConfig,
    consensus_manager: BaseNodeConsensusManager,
    stats_sender: Option<watch::Sender<DatabaseStats>>,
) -> Result<LMDBDatabase, ChainStorageError> {
    let env_path = path.to_path_buf();
    let (lmdb_store, file_lock) = build_lmdb_store(&env_path, config.clone())?;
    let db = LMDBDatabase::new(&lmdb_store, file_lock, consensus_manager.clone(), stats_sender.clone())?;

    match should_compact_lmdb_env(&db, config.compaction_min_free_bytes()) {
        Ok(false) => return Ok(db),
        Ok(true) => {},
        Err(e) => {
            // Don't block startup if we can't evaluate fragmentation - just skip compaction and
            // log so an operator can investigate.
            warn!(
                target: LOG_TARGET,
                "[COMPACTION] Could not evaluate LMDB fragmentation, skipping compact step: {e}"
            );
            return Ok(db);
        },
    }

    compact_and_reopen_lmdb_database(db, lmdb_store, env_path, config, consensus_manager, stats_sender)
}

/// Decide whether the LMDB env has enough free pages inside `data.mdb` to make a compact-copy
/// worth running. The trigger threshold is configurable via
/// [`LMDBConfig::compaction_min_free_bytes`].
///
/// Uses LMDB's own page accounting rather than the file size on disk: `mdb_env_info` reports the
/// highest used page number (`last_pgno`), and `mdb_stat` for each named database reports the
/// branch/leaf/overflow page counts it holds. The difference, minus the two fixed meta pages, is
/// the count of pages currently in the free-list - exactly the bytes an `MDB_CP_COMPACT` copy
/// would reclaim. This avoids the false-positive that comparing file size to live data would hit
/// on a freshly-allocated sparse file with a large `mapsize`.
fn should_compact_lmdb_env(db: &LMDBDatabase, min_free_bytes: u64) -> Result<bool, ChainStorageError> {
    let env_info = db
        .env
        .info()
        .map_err(|e| ChainStorageError::AccessError(format!("Could not read LMDB env info: {e}")))?;
    let env_stat = db
        .env
        .stat()
        .map_err(|e| ChainStorageError::AccessError(format!("Could not read LMDB env stat: {e}")))?;
    let psize = u64::from(env_stat.psize);
    // (last_pgno + 1) * psize is the high-water-mark bytes the env has allocated inside data.mdb.
    let total_used_pages = (env_info.last_pgno as u64).saturating_add(1);

    let read_txn = db.read_transaction()?;
    let mut live_pages: u64 = 0;
    for (name, db_handle) in db.all_dbs() {
        let stat = read_txn
            .db_stat(db_handle)
            .map_err(|e| ChainStorageError::AccessError(format!("Could not read db_stat for `{name}`: {e}")))?;
        live_pages = live_pages
            .saturating_add(stat.branch_pages as u64)
            .saturating_add(stat.leaf_pages as u64)
            .saturating_add(stat.overflow_pages as u64);
    }
    // Two fixed meta pages always exist in any LMDB env.
    const META_PAGES: u64 = 2;
    let free_pages = total_used_pages.saturating_sub(live_pages).saturating_sub(META_PAGES);
    let free_bytes = free_pages.saturating_mul(psize);
    let trigger = free_bytes >= min_free_bytes;
    let mb = BYTES_PER_MB as u64;
    info!(
        target: LOG_TARGET,
        "[COMPACTION]  free={} MB, thresholds={} MB  -> compact={}",
        free_bytes.checked_div(mb).unwrap_or(0),
        min_free_bytes.checked_div(mb).unwrap_or(0),
        trigger
    );
    Ok(trigger)
}

/// Compact the env behind `db` into a new file and reopen the database against the compacted copy.
#[allow(clippy::too_many_lines)]
fn compact_and_reopen_lmdb_database(
    db: LMDBDatabase,
    lmdb_store: LMDBStore,
    env_path: PathBuf,
    config: LMDBConfig,
    consensus_manager: BaseNodeConsensusManager,
    stats_sender: Option<watch::Sender<DatabaseStats>>,
) -> Result<LMDBDatabase, ChainStorageError> {
    info!(
        target: LOG_TARGET,
        "[MIGRATIONS] Compacting LMDB env at {} to reclaim free pages inside data.mdb",
        env_path.display()
    );

    // Emit a phase=LmdbCompact update through the readiness channel before the long-running
    // env.copy call so clients can show "Compacting LMDB" instead of a stuck progress bar.
    publish_compaction_progress(stats_sender.as_ref(), MigrationPhase::LmdbCompact, 0, 0);
    println!(
        "Compacting LMDB env at {} to reclaim free pages inside data.mdb",
        env_path.display()
    );

    let original_data = env_path.join("data.mdb");
    let original_lock = env_path.join("lock.mdb");
    let backup_data = env_path.join("data.mdb.bak");
    let compact_dir = env_path.join(".compact_tmp");

    // Pre-flight: ensure no stale temp directory from a previous interrupted run.
    if compact_dir.exists() {
        fs::remove_dir_all(&compact_dir).map_err(|e| {
            ChainStorageError::AccessError(format!(
                "Could not remove stale compaction tempdir {}: {e}",
                compact_dir.display()
            ))
        })?;
    }
    fs::create_dir_all(&compact_dir).map_err(|e| {
        ChainStorageError::AccessError(format!(
            "Could not create compaction tempdir {}: {e}",
            compact_dir.display()
        ))
    })?;

    // Measure the current data.mdb size: it is the upper bound on the free disk space the
    // compacted copy can need (the free-space pre-flight below uses it as the requirement).
    let original_size = fs::metadata(&original_data)
        .map_err(|e| ChainStorageError::AccessError(format!("Could not stat {}: {e}", original_data.display())))?
        .len();
    let pre_size_mb = original_size.checked_div(BYTES_PER_MB as u64).unwrap_or(0);
    info!(
        target: LOG_TARGET,
        "[MIGRATIONS] Pre-compaction data.mdb size: {pre_size_mb} MB"
    );
    println!("[MIGRATIONS] Pre-compaction data.mdb size: {pre_size_mb} MB");

    // Confirm the volume has room for the compacted copy before touching anything destructive.
    // `mdb_env_copy2(COMPACT)` writes a brand-new file at most the size of the current data.mdb,
    // so `original_size` is the upper bound of free space we need. Compaction is a best-effort
    // space reclaim — the original data.mdb is fully usable as-is — so running out of disk must
    // NEVER fail node startup. Warn clearly and continue with the un-compacted database.
    match fs2::available_space(&env_path) {
        Ok(available) if available < original_size => {
            let _unused = fs::remove_dir_all(&compact_dir);
            let available_mb = available.checked_div(BYTES_PER_MB as u64).unwrap_or(0);
            warn!(
                target: LOG_TARGET,
                "[COMPACTION] Insufficient free disk space to compact LMDB ({available_mb} MB free, \
                 {pre_size_mb} MB required at {}); skipping compaction and continuing normally",
                env_path.display()
            );
            println!(
                "[COMPACTION] Insufficient free disk space to compact LMDB ({available_mb} MB free, {pre_size_mb} MB \
                 required); skipping compaction and continuing normally"
            );
            return Ok(db);
        },
        Ok(_) => {},
        Err(e) => {
            // Couldn't read free space (unusual). Don't block startup on a diagnostic call — the
            // copy step below is itself non-fatal on failure and will clean up after itself.
            warn!(
                target: LOG_TARGET,
                "[COMPACTION] Could not determine free disk space at {}: {e}; attempting compaction anyway",
                env_path.display()
            );
        },
    }

    // Write the compacted copy. This uses an internal long-lived read transaction; we run
    // single-threaded at startup so nothing else is writing.
    let compacted_size = match db.compact_copy_env(&compact_dir) {
        Ok(size) => size,
        Err(e) => {
            // The copy failed — most often the device running out of space mid-copy (a TOCTOU
            // race with the pre-flight check above), but any copy error lands here. The original
            // data.mdb is untouched — the copy writes into `.compact_tmp` — so the node continues
            // normally with the un-compacted database. Never fail startup here.
            warn!(
                target: LOG_TARGET,
                "[COMPACTION] LMDB compact-copy failed (often insufficient disk space): {e}; \
                 skipping compaction and continuing normally with the un-compacted database"
            );
            println!(
                "[COMPACTION] LMDB compact-copy failed (often insufficient disk space): {e}; skipping compaction and \
                 continuing normally with the un-compacted database"
            );
            let _unused = fs::remove_dir_all(&compact_dir);
            return Ok(db);
        },
    };
    let post_size_mb = compacted_size.checked_div(BYTES_PER_MB as u64).unwrap_or(0);
    info!(
        target: LOG_TARGET,
        "[MIGRATIONS] Compacted data.mdb size: {post_size_mb} MB (reclaimed {} MB)",
        pre_size_mb.saturating_sub(post_size_mb)
    );
    // The env.copy call is monolithic, so once it returns we report 100% for the
    // LMDB-compact phase. `current_height` and `total_height` use MB as units, which
    // matches the progress bar shown for the JMT rebuild phase (entries, not MB) - the
    // `phase` field tells the client which unit to render.
    publish_compaction_progress(
        stats_sender.as_ref(),
        MigrationPhase::LmdbCompact,
        pre_size_mb,
        pre_size_mb,
    );
    println!(
        "[MIGRATIONS] Compacted data.mdb size: {post_size_mb} MB (reclaimed {} MB)",
        pre_size_mb.saturating_sub(post_size_mb)
    );

    // Drop every Arc<Environment> reference so the OS lets us swap data.mdb. `LMDBDatabase`,
    // `LMDBStore` and the chain_storage `file_lock` together hold all of them in this process.
    drop(db);
    drop(lmdb_store);

    // Rename data.mdb -> data.mdb.bak (atomic on the same filesystem). On Windows, the
    // pre-existing backup is removed first because rename-over is not always atomic.
    if backup_data.exists() {
        fs::remove_file(&backup_data).map_err(|e| {
            ChainStorageError::AccessError(format!(
                "Could not remove stale backup file {}: {e}",
                backup_data.display()
            ))
        })?;
    }
    fs::rename(&original_data, &backup_data).map_err(|e| {
        let _unused = fs::remove_dir_all(&compact_dir);
        ChainStorageError::AccessError(format!(
            "Could not rename {} -> {}: {e}",
            original_data.display(),
            backup_data.display()
        ))
    })?;

    // Move the compacted file into place. If this fails we restore the backup so the caller can
    // retry the migration on a subsequent startup.
    let new_data = compact_dir.join("data.mdb");
    if let Err(e) = fs::rename(&new_data, &original_data) {
        warn!(
            target: LOG_TARGET,
            "[MIGRATIONS] Could not move compacted data.mdb into place: {e}; restoring backup"
        );
        let _unused = fs::rename(&backup_data, &original_data);
        let _unused = fs::remove_dir_all(&compact_dir);
        return Err(ChainStorageError::AccessError(format!(
            "Could not rename compacted file into place: {e}"
        )));
    }

    // Stale lock.mdb from the old env confuses some platforms; LMDB recreates it on reopen.
    let _unused = fs::remove_file(&original_lock);
    let _unused = fs::remove_dir_all(&compact_dir);

    // Reopen against the compacted file.
    let (new_store, new_lock) = build_lmdb_store(&env_path, config).inspect_err(|_| {
        // Best-effort restore so the operator isn't left with a missing data.mdb.
        if !original_data.exists() {
            let _unused = fs::rename(&backup_data, &original_data);
        }
    })?;
    let new_db = LMDBDatabase::new(&new_store, new_lock, consensus_manager, stats_sender).inspect_err(|_| {
        if !original_data.exists() {
            let _unused = fs::rename(&backup_data, &original_data);
        }
    })?;

    // Everything succeeded: drop the backup. If this fails it's not fatal — operators can
    // remove the .bak manually.
    if let Err(e) = fs::remove_file(&backup_data) {
        warn!(
            target: LOG_TARGET,
            "[MIGRATIONS] Could not remove backup file {}: {e}",
            backup_data.display()
        );
    }

    info!(
        target: LOG_TARGET,
        "[MIGRATIONS] LMDB compaction complete: {pre_size_mb} MB -> {post_size_mb} MB"
    );
    println!("[MIGRATIONS] LMDB compaction complete: {pre_size_mb} MB -> {post_size_mb} MB");
    Ok(new_db)
}

/// Push a single `DatabaseStats` update for the LMDB-compaction phase through the readiness
/// `watch::Sender`. We can't use the in-process `LMDBStatsCollector` here because the
/// `LMDBDatabase` owning it is dropped before the swap/reopen — the readiness handler's sender
/// is the one channel that survives across the rebuild.
fn publish_compaction_progress(
    stats_sender: Option<&watch::Sender<DatabaseStats>>,
    phase: MigrationPhase,
    current: u64,
    total: u64,
) {
    let Some(sender) = stats_sender else {
        return;
    };
    // Preserve current_db_version / target_db_version / metadata so the gRPC consumer still
    // sees the migration version transition alongside the phase update.
    let mut stats = sender.borrow().clone();
    stats.migration_stats.phase = phase;
    stats.migration_stats.current_height = current;
    stats.migration_stats.total_height = total;
    stats.migration_stats.progress_percentage = if total > 0 {
        (current as f64 / total as f64) * 100.0
    } else {
        0.0
    };
    stats.last_updated = Instant::now();
    stats.timestamp = chrono::Utc::now().timestamp_millis() as u64;
    if let Err(e) = sender.send(stats) {
        warn!(
            target: LOG_TARGET,
            "[MIGRATIONS] Could not publish compaction phase to readiness channel: {e}"
        );
    }
}

/// A stored key and value
#[cfg(test)]
type TableRow = (Vec<u8>, Vec<u8>);

/// This is a lmdb-based blockchain database for persistent storage of the chain state.
pub struct LMDBDatabase {
    env: Arc<Environment>,
    env_config: LMDBConfig,
    metadata_db: DatabaseRef,
    /// Maps height -> BlockHeader
    headers_db: DatabaseRef,
    header_accumulated_data_db: TypedDatabaseRef<u64, LmdbRowBlockHeaderAccumulatedDataV1>,
    header_accumulated_data_v2_db: TypedDatabaseRef<u64, LmdbRowBlockHeaderAccumulatedDataV2>,
    /// Maps height -> BlockAccumulatedData
    block_accumulated_data_db: DatabaseRef,
    /// Maps block_hash -> height
    block_hashes_db: DatabaseRef,
    /// Maps OutputKey -> TransactionOutputRowData
    utxos_db: DatabaseRef,
    /// Maps InputKey -> TransactionInputRowData
    inputs_db: DatabaseRef,
    /// Maps OutputHash -> <mmr_pos, OutputKey>
    txos_hash_to_index_db: DatabaseRef,
    /// Maps KernelKey -> TransactionKernelRowData
    kernels_db: DatabaseRef,
    /// Maps excess -> <block_hash, mmr_pos, kernel_hash>
    kernel_excess_index: DatabaseRef,
    /// Maps excess_sig -> <block_hash, mmr_pos, kernel_hash>
    kernel_excess_sig_index: DatabaseRef,
    /// Maps kernel_mmr_size -> height
    kernel_mmr_size_index: DatabaseRef,
    /// Maps burn_commitment -> <block_hash, mmr_pos, kernel_hash> for every burn kernel on the main chain.
    /// Used to enforce that a burn commitment may only ever appear once in the chain. Burn commitments live
    /// on kernels, which are never pruned, so this index is identical on archival and pruned nodes.
    burn_commitment_index: DatabaseRef,
    /// Maps commitment -> output_hash
    utxo_commitment_index: DatabaseRef,
    /// Maps unique_id -> output_hash
    unique_id_index: DatabaseRef,
    /// Maps <contract_id, output_type> -> (block_hash, output_hash)
    /// and  <block_hash, output_type, contract_id> -> output_hash
    contract_index: DatabaseRef,
    /// Maps payment_reference[32] -> output_hash[32] for fast PayRef lookup
    payref_to_output_index: DatabaseRef,
    /// Maps output hash-> <block_hash, input_hash>
    deleted_txo_hash_to_header_index: DatabaseRef,
    /// Maps block_hash -> Block
    orphans_db: DatabaseRef,
    /// Typed database for orphans
    orphans_typed: TypedDatabaseRef<[u8], Block>,
    /// Maps randomx_seed -> height
    monero_seed_height_db: DatabaseRef,
    /// Maps block height -> randomx_seed
    monero_seed_height_index_db: DatabaseRef,
    /// Maps block_hash -> BlockHeaderAccumulatedData
    orphan_header_accumulated_data_db: TypedDatabaseRef<[u8], LmdbRowBlockHeaderAccumulatedDataV1>,
    /// Maps block_hash -> BlockHeaderAccumulatedData for blockchain v2
    orphan_header_accumulated_data_v2_db: TypedDatabaseRef<[u8], LmdbRowBlockHeaderAccumulatedDataV2>,
    /// Stores the orphan tip block hashes
    orphan_chain_tips_db: DatabaseRef,
    /// Maps parent_block_hash -> block_hash
    orphan_parent_map_index: DatabaseRef,
    /// Stores bad blocks by block_hash and height
    bad_blocks: DatabaseRef,
    /// Stores reorgs by epochtime and Reorg
    reorgs: DatabaseRef,
    /// Maps <SID, VN PK> -> ValidatorNodeEntry
    validator_nodes: DatabaseRef,
    /// Maps <SID, Epoch> -> \[PK\]
    validator_nodes_activation_queue: DatabaseRef,
    /// Maps <VN Public Key, Height, Commitment> -> ValidatorNodeEntry
    validator_nodes_exit_queue: DatabaseRef,
    /// Maps <spent registration output hash> -> ValidatorNodeEntry removed when a pending registration was cancelled
    /// by spending its output, so that rewinding the spend can restore it
    validator_nodes_cancelled: DatabaseRef,
    /// Stores a cache of the sparse merkle tree on the latest mod 1000 height
    utxo_smt: DatabaseRef,
    jmt_value_data: DatabaseRef,
    jmt_node_data: DatabaseRef,
    _file_lock: Arc<File>,
    consensus_manager: BaseNodeConsensusManager,
    stats_collector: LMDBStatsCollector,
    /// Orphan chain tips found broken by a read, to be repaired by the next write
    orphan_tip_repairs: Mutex<Vec<HashOutput>>,
}

impl LMDBDatabase {
    pub fn new(
        store: &LMDBStore,
        file_lock: File,
        consensus_manager: BaseNodeConsensusManager,
        stats_sender: Option<watch::Sender<DatabaseStats>>,
    ) -> Result<Self, ChainStorageError> {
        let env = store.env();
        let mut db = Self {
            metadata_db: get_database(store, LMDB_DB_METADATA)?,
            headers_db: get_database(store, LMDB_DB_HEADERS)?,
            header_accumulated_data_db: TypedDatabaseRef::new(
                get_database(store, LMDB_DB_HEADER_ACCUMULATED_DATA)?,
                LMDB_DB_HEADER_ACCUMULATED_DATA,
            ),
            header_accumulated_data_v2_db: TypedDatabaseRef::new(
                get_database(store, LMDB_DB_HEADER_ACCUMULATED_DATA_V2)?,
                LMDB_DB_HEADER_ACCUMULATED_DATA_V2,
            ),
            block_accumulated_data_db: get_database(store, LMDB_DB_BLOCK_ACCUMULATED_DATA)?,
            block_hashes_db: get_database(store, LMDB_DB_BLOCK_HASHES)?,
            utxos_db: get_database(store, LMDB_DB_UTXOS)?,
            inputs_db: get_database(store, LMDB_DB_INPUTS)?,
            txos_hash_to_index_db: get_database(store, LMDB_DB_TXOS_HASH_TO_INDEX)?,
            kernels_db: get_database(store, LMDB_DB_KERNELS)?,
            kernel_excess_index: get_database(store, LMDB_DB_KERNEL_EXCESS_INDEX)?,
            kernel_excess_sig_index: get_database(store, LMDB_DB_KERNEL_EXCESS_SIG_INDEX)?,
            kernel_mmr_size_index: get_database(store, LMDB_DB_KERNEL_MMR_SIZE_INDEX)?,
            burn_commitment_index: get_database(store, LMDB_DB_BURN_COMMITMENT_INDEX)?,
            utxo_commitment_index: get_database(store, LMDB_DB_UTXO_COMMITMENT_INDEX)?,
            unique_id_index: get_database(store, LMDB_DB_UNIQUE_ID_INDEX)?,
            contract_index: get_database(store, LMDB_DB_CONTRACT_ID_INDEX)?,
            payref_to_output_index: get_database(store, LMDB_DB_PAYREF_TO_OUTPUT_INDEX)?,
            deleted_txo_hash_to_header_index: get_database(store, LMDB_DB_DELETED_TXO_HASH_TO_HEADER_INDEX)?,
            orphans_db: get_database(store, LMDB_DB_ORPHANS)?,
            orphans_typed: TypedDatabaseRef::new(get_database(store, LMDB_DB_ORPHANS)?, LMDB_DB_ORPHANS),
            orphan_header_accumulated_data_db: TypedDatabaseRef::new(
                get_database(store, LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA)?,
                LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA,
            ),
            orphan_header_accumulated_data_v2_db: TypedDatabaseRef::new(
                get_database(store, LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA_V2)?,
                LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA_V2,
            ),
            monero_seed_height_db: get_database(store, LMDB_DB_MONERO_SEED_HEIGHT)?,
            monero_seed_height_index_db: get_database(store, LMDB_DB_MONERO_SEED_HEIGHT_INDEX)?,
            orphan_chain_tips_db: get_database(store, LMDB_DB_ORPHAN_CHAIN_TIPS)?,
            orphan_parent_map_index: get_database(store, LMDB_DB_ORPHAN_PARENT_MAP_INDEX)?,
            bad_blocks: get_database(store, LMDB_DB_BAD_BLOCK_LIST)?,
            reorgs: get_database(store, LMDB_DB_REORGS)?,
            validator_nodes: get_database(store, LMDB_DB_VALIDATOR_NODES)?,
            validator_nodes_activation_queue: get_database(store, LMDB_DB_VALIDATOR_NODES_ACTIVATION)?,
            validator_nodes_exit_queue: get_database(store, LMDB_DB_VALIDATOR_NODES_EXIT)?,
            validator_nodes_cancelled: get_database(store, LMDB_DB_VALIDATOR_NODES_CANCELLED)?,
            utxo_smt: get_database(store, LMDB_DB_UTXO_SMT)?,
            jmt_value_data: get_database(store, LMDB_DB_JMT_VALUE_DATA_V2)?,
            jmt_node_data: get_database(store, LMDB_DB_JMT_NODE_DATA_V2)?,
            env,
            env_config: store.env_config(),
            _file_lock: Arc::new(file_lock),
            consensus_manager,
            stats_collector: LMDBStatsCollector::new(),
            orphan_tip_repairs: Mutex::new(Vec::new()),
        };

        // If a stats sender was provided, add it to the collector
        if let Some(sender) = stats_sender {
            db.stats_collector.add_sender(sender);
        }

        run_migrations(&mut db)?;

        Ok(db)
    }

    /// Copy the environment to `dest_dir` with `MDB_CP_COMPACT`. The destination directory must
    /// already exist and be empty; the env writes `data.mdb` (and optionally `lock.mdb`) into it.
    /// Returns the size of the freshly-compacted `data.mdb` for logging.
    pub fn compact_copy_env(&self, dest_dir: &Path) -> Result<u64, ChainStorageError> {
        let dest_str = dest_dir
            .to_str()
            .ok_or_else(|| ChainStorageError::CriticalError("compact_copy_env: non-utf8 path".to_string()))?;
        self.env
            .copy(dest_str, lmdb_zero::copy::COMPACT)
            .map_err(|e| ChainStorageError::AccessError(format!("env.copy(COMPACT) failed: {e}")))?;
        let copied = dest_dir.join("data.mdb");
        let size = fs::metadata(&copied)
            .map_err(|e| {
                ChainStorageError::AccessError(format!("Could not stat compacted file {}: {e}", copied.display()))
            })?
            .len();
        Ok(size)
    }

    /// Get a reference to the stats collector
    pub fn stats_collector(&self) -> &LMDBStatsCollector {
        &self.stats_collector
    }

    /// Try to establish a read lock on the LMDB database. If an exclusive write lock has been previously acquired, this
    /// method will block until that lock is released.
    fn read_transaction(&self) -> Result<ReadTransaction<'_>, ChainStorageError> {
        ReadTransaction::new(&*self.env).map_err(Into::into)
    }

    /// Try to establish an exclusive write lock on the LMDB database. This method will block until an exclusive lock is
    /// obtained or an LMDB error is encountered (http://www.lmdb.tech/doc/group__mdb.html#gad7ea55da06b77513609efebd44b26920).
    fn write_transaction(&self) -> Result<WriteTransaction<'_>, ChainStorageError> {
        WriteTransaction::new(&*self.env).map_err(Into::into)
    }

    #[allow(clippy::too_many_lines)]
    fn apply_db_transaction(&mut self, txn: &DbTransaction) -> Result<(), ChainStorageError> {
        #[allow(clippy::enum_glob_use)]
        use WriteOperation::*;

        let number_of_operations = txn.operations().len();
        let write_txn = self.write_transaction()?;
        for (i, op) in txn.operations().iter().enumerate() {
            trace!(
                target: LOG_TARGET,
                "[apply_db_transaction] WriteOperation: {} ({} of {})",
                op,
                i.saturating_add(1),
                number_of_operations
            );
            match op {
                InsertOrphanBlock(block) => self.insert_orphan_block(&write_txn, block)?,
                InsertChainHeader { header } => {
                    self.insert_header(&write_txn, header.header(), header.accumulated_data())?;
                },
                InsertTipBlockBody { block } => {
                    self.insert_tip_block_body(&write_txn, block.header(), block.block().body.clone())?;
                },
                InsertKernel {
                    header_hash,
                    kernel,
                    mmr_position,
                } => {
                    self.insert_kernel(&write_txn, header_hash, kernel, *mmr_position)?;
                },
                InsertOutput {
                    header_hash,
                    header_height,
                    timestamp,
                    output,
                } => {
                    self.insert_output(&write_txn, header_hash, *header_height, *timestamp, output)?;
                },
                DeleteHeader(height) => {
                    self.delete_header(&write_txn, *height)?;
                },
                DeleteOrphan(hash) => {
                    self.delete_orphan(&write_txn, hash)?;
                },
                DeleteOrphanChainTip(hash) => {
                    lmdb_delete(
                        &write_txn,
                        &self.orphan_chain_tips_db,
                        hash.deref(),
                        "orphan_chain_tips_db",
                    )?;
                },
                DeleteOrphanChainTipIfExists(hash) => {
                    lmdb_delete_if_exists(&write_txn, &self.orphan_chain_tips_db, hash.deref())?;
                },
                SetAccumulatedDataRebuildStatus(status) => {
                    lmdb_replace(
                        &write_txn,
                        &self.metadata_db,
                        &MetadataKey::AccumulatedDataRebuildStatus.as_u32(),
                        &MetadataValue::AccumulatedDataRebuildStatus(status.clone()),
                        None,
                    )?;
                },
                InsertOrphanChainTip(hash, total_accumulated_difficulty) => {
                    lmdb_insert(
                        &write_txn,
                        &self.orphan_chain_tips_db,
                        hash.deref(),
                        &ChainTipData {
                            hash: *hash,
                            total_accumulated_difficulty: *total_accumulated_difficulty,
                        },
                        "orphan_chain_tips_db",
                    )?;
                },
                DeleteTipBlock(hash) => {
                    self.delete_tip_block_body(&write_txn, hash)?;
                },
                DeleteBlockAccumulatedData(height) => {
                    lmdb_delete(
                        &write_txn,
                        &self.block_accumulated_data_db,
                        height,
                        "block_accumulated_data_db",
                    )?;
                },
                InsertMoneroSeedHeight(data, height) => {
                    self.insert_monero_seed_height(&write_txn, data, *height)?;
                },
                SetAccumulatedDataForOrphan { version, data } => {
                    self.set_accumulated_data_for_orphan(&write_txn, *version, data)?;
                },
                InsertChainOrphanBlock(chain_block) => {
                    self.insert_orphan_block(&write_txn, chain_block.block())?;
                    self.set_accumulated_data_for_orphan(
                        &write_txn,
                        chain_block.header().version,
                        chain_block.accumulated_data(),
                    )?;
                },
                UpdateBlockAccumulatedData { header_hash, values } => {
                    self.update_block_accumulated_data(&write_txn, header_hash, values.clone())?;
                },
                PruneOutputsSpentAtHash { block_hash } => {
                    self.prune_outputs_spent_at_hash(&write_txn, block_hash)?;
                },
                PruneOutputFromAllDbs {
                    output_hash,
                    commitment,
                    output_type,
                } => {
                    self.prune_output_from_all_dbs(&write_txn, output_hash, commitment, *output_type)?;
                },
                DeleteAllKernelsInBlock { block_hash } => {
                    self.delete_all_kernels_in_block(&write_txn, block_hash)?;
                },
                DeleteAllInputsInBlock { block_hash } => {
                    self.delete_all_inputs_in_block(&write_txn, block_hash)?;
                },
                SetBestBlock {
                    height,
                    hash,
                    accumulated_difficulty,
                    expected_prev_best_block,
                    timestamp,
                } => {
                    // for security we check that the best block does exist, and we check the previous value
                    // we dont want to check this if the prev block has never been set, this means a empty hash of 32
                    // bytes.
                    trace!(target: LOG_TARGET,
                        "Setting new best block as height: {height}"
                    );
                    if *height > 0 {
                        let prev = fetch_best_block(&write_txn, &self.metadata_db)?;
                        if *expected_prev_best_block != prev {
                            return Err(ChainStorageError::InvalidOperation(format!(
                                "There was a change in best_block, the best block is suppose to be: ({}), but it \
                                 currently is: ({})",
                                expected_prev_best_block.to_hex(),
                                prev.to_hex(),
                            )));
                        };
                    }
                    if !lmdb_exists(&write_txn, &self.block_hashes_db, hash.as_slice())? {
                        // we dont care about the header or the height, we just want to know its there.
                        return Err(ChainStorageError::InvalidOperation(format!(
                            "There is no Blockheader hash ({}) in db",
                            expected_prev_best_block.to_hex(),
                        )));
                    };
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::ChainHeight,
                        &MetadataValue::ChainHeight(*height),
                    )?;
                    self.set_metadata(&write_txn, MetadataKey::BestBlock, &MetadataValue::BestBlock(*hash))?;
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::AccumulatedWork,
                        &MetadataValue::AccumulatedWork(*accumulated_difficulty),
                    )?;
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::BestBlockTimestamp,
                        &MetadataValue::BestBlockTimestamp(*timestamp),
                    )?;
                },
                SetPruningHorizonConfig(pruning_horizon) => {
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::PruningHorizon,
                        &MetadataValue::PruningHorizon(*pruning_horizon),
                    )?;
                },
                SetPrunedHeight { height } => {
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::PrunedHeight,
                        &MetadataValue::PrunedHeight(*height),
                    )?;
                },
                SetHorizonData { horizon_data } => {
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::HorizonData,
                        &MetadataValue::HorizonData(horizon_data.clone()),
                    )?;
                },
                ApplyHorizonStateTreeUpdates { updates } => {
                    self.apply_horizon_state_tree_updates(&write_txn, updates)?;
                },
                InsertBadBlock { hash, height, reason } => {
                    self.insert_bad_block_and_cleanup(&write_txn, hash, *height, reason.to_string())?;
                },
                InsertReorg { reorg } => {
                    lmdb_replace(&write_txn, &self.reorgs, &reorg.local_time.timestamp(), &reorg, None)?;
                },
                ClearAllReorgs => {
                    lmdb_clear(&write_txn, &self.reorgs)?;
                },
                PruneOutputCopy {
                    header_hash,
                    output_hash,
                    commitment,
                    output_type,
                } => {
                    self.prune_output_copy(&write_txn, header_hash, output_hash, commitment, *output_type)?;
                },
                DeleteUtxoCommitmentIndexEntry { commitment } => {
                    lmdb_delete(
                        &write_txn,
                        &self.utxo_commitment_index,
                        commitment.as_bytes(),
                        "utxo_commitment_index",
                    )?;
                },
                ClearHorizonSyncOutputState => {
                    // The tables `insert_output` writes, and the output tree. Emptied with `mdb_drop` rather than row
                    // by row; the databases themselves are kept.
                    let mut access = write_txn.access();
                    for db in [
                        &self.utxos_db,
                        &self.utxo_commitment_index,
                        &self.payref_to_output_index,
                        &self.txos_hash_to_index_db,
                        &self.jmt_node_data,
                        &self.jmt_value_data,
                    ] {
                        access.clear_db(db)?;
                    }
                    drop(access);
                    lmdb_delete(
                        &write_txn,
                        &self.metadata_db,
                        &MetadataKey::JMTVersion.as_u32(),
                        "metadata_db",
                    )
                    .optional()?;
                },
                SetLostHeaderTip(header) => {
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::LostHeaderTip,
                        &MetadataValue::LostHeaderTip(LostHeaderTip {
                            header: header.header().clone(),
                            accumulated_data: header.accumulated_data().into(),
                        }),
                    )?;
                },
                ResetChainToGenesis => {
                    // Every table that holds chain state, emptied with `mdb_drop`. Bad blocks, reorgs, the legacy
                    // `utxo_smt` and the unused unique id and contract indexes are kept.
                    let mut access = write_txn.access();
                    for db in [
                        &self.headers_db,
                        &self.header_accumulated_data_db.db,
                        &self.header_accumulated_data_v2_db.db,
                        &self.block_accumulated_data_db,
                        &self.block_hashes_db,
                        &self.utxos_db,
                        &self.inputs_db,
                        &self.txos_hash_to_index_db,
                        &self.kernels_db,
                        &self.kernel_excess_index,
                        &self.kernel_excess_sig_index,
                        &self.kernel_mmr_size_index,
                        &self.burn_commitment_index,
                        &self.utxo_commitment_index,
                        &self.payref_to_output_index,
                        &self.deleted_txo_hash_to_header_index,
                        &self.monero_seed_height_db,
                        &self.monero_seed_height_index_db,
                        &self.validator_nodes,
                        &self.validator_nodes_activation_queue,
                        &self.validator_nodes_exit_queue,
                        &self.validator_nodes_cancelled,
                        &self.jmt_value_data,
                        &self.jmt_node_data,
                        &self.orphans_db,
                        &self.orphan_header_accumulated_data_db.db,
                        &self.orphan_header_accumulated_data_v2_db.db,
                        &self.orphan_chain_tips_db,
                        &self.orphan_parent_map_index,
                    ] {
                        access.clear_db(db)?;
                    }
                    drop(access);
                    // The best block, pruned height and horizon data are rewritten by the genesis operations that
                    // follow; the migration version and pruning horizon are kept. The genesis output tree write
                    // re-creates the JMT version.
                    for key in [
                        MetadataKey::JMTVersion,
                        MetadataKey::HorizonSyncOutputCheckpoint,
                        MetadataKey::LostHeaderTip,
                    ] {
                        lmdb_delete(&write_txn, &self.metadata_db, &key.as_u32(), "metadata_db").optional()?;
                        self.stats_collector.remove_metadata(key);
                    }
                    // The statuses the migrations and startup store for a new database, so no rebuild runs again
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::PayrefRebuildStatus,
                        &MetadataValue::PayrefRebuildStatus(PayrefRebuildStatus {
                            is_rebuilt: true,
                            ..Default::default()
                        }),
                    )?;
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::BurnCommitmentRebuildStatus,
                        &MetadataValue::BurnCommitmentRebuildStatus(BurnCommitmentRebuildStatus {
                            is_rebuilt: true,
                            last_rebuild_height: None,
                        }),
                    )?;
                    self.set_metadata(
                        &write_txn,
                        MetadataKey::AccumulatedDataRebuildStatus,
                        &MetadataValue::AccumulatedDataRebuildStatus(AccumulatedDataRebuildStatus {
                            is_rebuilt: true,
                            last_rebuild_height: None,
                        }),
                    )?;
                    for key in [
                        MetadataKey::AccumulatedDataCheckStatus,
                        MetadataKey::BlockchainConsistencyCheckStatus,
                    ] {
                        self.set_metadata(
                            &write_txn,
                            key,
                            &MetadataValue::BlockchainCheckStatus(BlockchainCheckStatus::default()),
                        )?;
                    }
                },
                SetHorizonSyncOutputCheckpoint { checkpoint } => match checkpoint {
                    Some(cp) => {
                        self.set_metadata(
                            &write_txn,
                            MetadataKey::HorizonSyncOutputCheckpoint,
                            &MetadataValue::HorizonSyncOutputCheckpoint(cp.clone()),
                        )?;
                    },
                    None => {
                        let _unused = lmdb_delete(
                            &write_txn,
                            &self.metadata_db,
                            &MetadataKey::HorizonSyncOutputCheckpoint.as_u32(),
                            "metadata_db",
                        );
                    },
                },
            }
        }
        write_txn.commit()?;

        Ok(())
    }

    fn all_dbs(&self) -> [(&'static str, &DatabaseRef); 34] {
        [
            (LMDB_DB_METADATA, &self.metadata_db),
            (LMDB_DB_HEADERS, &self.headers_db),
            (LMDB_DB_HEADER_ACCUMULATED_DATA, &self.header_accumulated_data_db.db),
            (
                LMDB_DB_HEADER_ACCUMULATED_DATA_V2,
                &self.header_accumulated_data_v2_db.db,
            ),
            (LMDB_DB_BLOCK_ACCUMULATED_DATA, &self.block_accumulated_data_db),
            (LMDB_DB_BLOCK_HASHES, &self.block_hashes_db),
            (LMDB_DB_UTXOS, &self.utxos_db),
            (LMDB_DB_INPUTS, &self.inputs_db),
            (LMDB_DB_TXOS_HASH_TO_INDEX, &self.txos_hash_to_index_db),
            (LMDB_DB_KERNELS, &self.kernels_db),
            (LMDB_DB_KERNEL_EXCESS_INDEX, &self.kernel_excess_index),
            (LMDB_DB_KERNEL_EXCESS_SIG_INDEX, &self.kernel_excess_sig_index),
            (LMDB_DB_KERNEL_MMR_SIZE_INDEX, &self.kernel_mmr_size_index),
            (LMDB_DB_UTXO_COMMITMENT_INDEX, &self.utxo_commitment_index),
            (LMDB_DB_CONTRACT_ID_INDEX, &self.contract_index),
            (LMDB_DB_UNIQUE_ID_INDEX, &self.unique_id_index),
            (LMDB_DB_PAYREF_TO_OUTPUT_INDEX, &self.payref_to_output_index),
            (
                LMDB_DB_DELETED_TXO_HASH_TO_HEADER_INDEX,
                &self.deleted_txo_hash_to_header_index,
            ),
            (LMDB_DB_ORPHANS, &self.orphans_db),
            (
                LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA,
                &self.orphan_header_accumulated_data_db.db,
            ),
            (
                LMDB_DB_ORPHAN_HEADER_ACCUMULATED_DATA_V2,
                &self.orphan_header_accumulated_data_v2_db.db,
            ),
            (LMDB_DB_MONERO_SEED_HEIGHT, &self.monero_seed_height_db),
            (LMDB_DB_MONERO_SEED_HEIGHT_INDEX, &self.monero_seed_height_index_db),
            (LMDB_DB_ORPHAN_CHAIN_TIPS, &self.orphan_chain_tips_db),
            (LMDB_DB_ORPHAN_PARENT_MAP_INDEX, &self.orphan_parent_map_index),
            (LMDB_DB_BAD_BLOCK_LIST, &self.bad_blocks),
            (LMDB_DB_REORGS, &self.reorgs),
            (LMDB_DB_VALIDATOR_NODES, &self.validator_nodes),
            (
                LMDB_DB_VALIDATOR_NODES_ACTIVATION,
                &self.validator_nodes_activation_queue,
            ),
            (LMDB_DB_VALIDATOR_NODES_EXIT, &self.validator_nodes_exit_queue),
            (LMDB_DB_VALIDATOR_NODES_CANCELLED, &self.validator_nodes_cancelled),
            (LMDB_DB_UTXO_SMT, &self.utxo_smt),
            (LMDB_DB_JMT_VALUE_DATA_V2, &self.jmt_value_data),
            (LMDB_DB_JMT_NODE_DATA_V2, &self.jmt_node_data),
        ]
    }

    fn insert_output(
        &self,
        txn: &WriteTransaction<'_>,
        header_hash: &HashOutput,
        header_height: u64,
        header_timestamp: u64,
        output: &TransactionOutput,
    ) -> Result<(), ChainStorageError> {
        let output_hash = output.hash();

        let output_key = OutputKey::new(header_hash, &output_hash)?;

        if !output.is_burned() {
            lmdb_insert(
                txn,
                &self.utxo_commitment_index,
                output.commitment.as_bytes(),
                &output_hash,
                "utxo_commitment_index",
            )?;
        }

        // Generate PayRef and add to index
        let payref = Self::generate_payment_reference_for_output(header_hash, &output_hash);
        let payref_needs_to_be_inserted = if header_height == 0 {
            // this is a special edge case where we are reinserting genesis outputs that where spent, their payref might
            // already exist, so let's delete it first, then we can readd it safely
            let exists = lmdb_exists(txn, &self.payref_to_output_index, payref.as_slice())?;
            !exists
        } else {
            true
        };
        if payref_needs_to_be_inserted {
            lmdb_insert(
                txn,
                &self.payref_to_output_index,
                payref.as_slice(),
                &output_hash,
                "payref_to_output_index",
            )?;
        }

        // Append to the index vector rather than overwriting: the same output hash can be associated
        // with more than one header (e.g. across reorgs), so a key may map to multiple indexes.
        lmdb_insert_into_vec(
            txn,
            &self.txos_hash_to_index_db,
            output_hash.as_slice(),
            output_key.clone().convert_to_comp_key().to_vec(),
            "txos_hash_to_index_db",
        )?;
        lmdb_insert(
            txn,
            &self.utxos_db,
            &output_key.convert_to_comp_key(),
            &TransactionOutputRowData {
                output: output.clone(),
                header_hash: *header_hash,
                hash: output_hash,
                mined_height: header_height,
                mined_timestamp: header_timestamp,
            },
            LMDB_DB_UTXOS,
        )?;

        Ok(())
    }

    fn update_payref(
        &self,
        txn: &WriteTransaction<'_>,
        header_hash: &HashOutput,
        output_hash: &HashOutput,
    ) -> Result<(), ChainStorageError> {
        // Generate PayRef and add to index
        let payref = Self::generate_payment_reference_for_output(header_hash, output_hash);
        lmdb_replace(txn, &self.payref_to_output_index, payref.as_slice(), output_hash, None)?;

        Ok(())
    }

    /// Generate payment reference (PayRef) for an output using shared utility
    /// PayRef = Blake2b_256(block_hash || output_hash) using domain separation
    pub(crate) fn generate_payment_reference_for_output(
        header_hash: &HashOutput,
        output_hash: &HashOutput,
    ) -> FixedHash {
        generate_payment_reference(header_hash, output_hash)
    }

    fn insert_kernel(
        &self,
        txn: &WriteTransaction<'_>,
        header_hash: &HashOutput,
        kernel: &TransactionKernel,
        mmr_position: u64,
    ) -> Result<(), ChainStorageError> {
        let hash = kernel.hash();
        let key = KernelKey::try_from_parts(&[
            header_hash.as_slice(),
            mmr_position.to_be_bytes().as_slice(),
            hash.as_slice(),
        ])?;

        lmdb_insert(
            txn,
            &self.kernel_excess_index,
            kernel.excess.as_bytes(),
            &(*header_hash, mmr_position, hash),
            "kernel_excess_index",
        )?;

        let mut excess_sig_key = Vec::<u8>::with_capacity(32 * 2);
        excess_sig_key.extend(kernel.excess_sig.get_compressed_public_nonce().as_bytes());
        excess_sig_key.extend(kernel.excess_sig.get_signature().as_bytes());
        lmdb_insert(
            txn,
            &self.kernel_excess_sig_index,
            excess_sig_key.as_slice(),
            &(*header_hash, mmr_position, hash),
            "kernel_excess_sig_index",
        )?;
        if kernel.is_burned() &&
            let Some(burn_commitment) = kernel.burn_commitment.as_ref()
        {
            lmdb_insert(
                txn,
                &self.burn_commitment_index,
                burn_commitment.as_bytes(),
                &(*header_hash, mmr_position, hash),
                "burn_commitment_index",
            )?;
        }

        lmdb_insert(
            txn,
            &self.kernels_db,
            &key,
            &TransactionKernelRowData {
                kernel: kernel.clone(),
                header_hash: *header_hash,
                mmr_position,
                hash,
            },
            "kernels_db",
        )
    }

    fn input_with_output_data(
        &self,
        txn: &ConstTransaction<'_>,
        input: TransactionInput,
    ) -> Result<TransactionInput, ChainStorageError> {
        let input_with_output_data = match input.spent_output {
            SpentOutput::OutputData { .. } => input,
            // Only the output's contents are used here, and those are identical for every index entry of
            // the same output hash (the hash commits to the contents), so taking any entry is equivalent.
            SpentOutput::OutputHash(output_hash) => match self
                .fetch_outputs_in_txn(txn, output_hash.as_slice())
                .map(|outputs| outputs.into_iter().next())
            {
                Ok(Some(utxo_mined_info)) => TransactionInput {
                    version: input.version,
                    spent_output: SpentOutput::create_from_output(utxo_mined_info.output),
                    input_data: input.input_data,
                    script_signature: input.script_signature,
                },
                Ok(None) => {
                    error!(
                        target: LOG_TARGET,
                        "Could not retrieve output data from input's output_hash `{}`",
                        output_hash.to_hex()
                    );
                    return Err(ChainStorageError::ValueNotFound {
                        entity: "UTXO",
                        field: "hash",
                        value: output_hash.to_hex(),
                    });
                },
                Err(e) => {
                    error!(
                        target: LOG_TARGET,
                        "Could not retrieve output data from input's output_hash `{}` ({})",
                        output_hash.to_hex(), e
                    );
                    return Err(e);
                },
            },
        };
        Ok(input_with_output_data)
    }

    fn insert_input(
        &self,
        txn: &WriteTransaction<'_>,
        height: u64,
        header_timestamp: u64,
        header_hash: &HashOutput,
        input: TransactionInput,
    ) -> Result<(), ChainStorageError> {
        let input_with_output_data = self.input_with_output_data(txn, input)?;
        lmdb_delete(
            txn,
            &self.utxo_commitment_index,
            input_with_output_data.commitment()?.as_bytes(),
            "utxo_commitment_index",
        )?;

        let hash = input_with_output_data.canonical_hash();
        let output_hash = input_with_output_data.output_hash();
        let key = InputKey::new(header_hash, &hash)?;
        // Append to the index vector rather than overwriting: the same output hash can be spent in
        // more than one header context (e.g. across reorgs), so a key may map to multiple indexes.
        lmdb_insert_into_vec(
            txn,
            &self.deleted_txo_hash_to_header_index,
            output_hash.as_slice(),
            key.clone().convert_to_comp_key().to_vec(),
            "deleted_txo_hash_to_header_index",
        )?;

        lmdb_insert(
            txn,
            &self.inputs_db,
            &key.convert_to_comp_key(),
            &TransactionInputRowDataRef {
                input: &input_with_output_data.to_compact(),
                header_hash,
                spent_timestamp: header_timestamp,
                spent_height: height,
                hash: &hash,
            },
            "inputs_db",
        )?;

        Ok(())
    }

    fn set_metadata(
        &self,
        txn: &WriteTransaction<'_>,
        k: MetadataKey,
        v: &MetadataValue,
    ) -> Result<(), ChainStorageError> {
        lmdb_replace(txn, &self.metadata_db, &k.as_u32(), v, None)?;
        self.stats_collector.update_metadata(k, v);
        Ok(())
    }

    fn insert_orphan_block(&self, txn: &WriteTransaction<'_>, block: &Block) -> Result<(), ChainStorageError> {
        let k = block.hash();
        lmdb_insert_dup(txn, &self.orphan_parent_map_index, block.header.prev_hash.deref(), &k)?;
        lmdb_insert(txn, &self.orphans_db, k.as_slice(), &block, "orphans_db")?;

        Ok(())
    }

    /// Queue an orphan chain tip that a read found broken, for the next write to repair
    fn queue_orphan_tip_repair(&self, hash: HashOutput) {
        if let Ok(mut repairs) = self.orphan_tip_repairs.lock() {
            repairs.push(hash);
        }
    }

    /// The writes that make each of the orphan chain tips `hashes` agree with its accumulated data: a tip whose
    /// orphan or accumulated data is gone is dropped, and one indexed with other work is re-indexed.
    fn orphan_chain_tip_repairs(&self, hashes: &[HashOutput]) -> Result<DbTransaction, ChainStorageError> {
        let txn = self.read_transaction()?;
        let mut repairs = DbTransaction::new();
        for hash in hashes {
            let Some(tip) = lmdb_get::<_, ChainTipData>(&txn, &self.orphan_chain_tips_db, hash.as_slice())? else {
                continue;
            };
            let accumulated_data = match lmdb_get::<_, Block>(&txn, &self.orphans_db, hash.as_slice())? {
                Some(orphan) => self.fetch_orphan_header_accumulated_data(&txn, orphan.version(), hash.as_slice())?,
                None => None,
            };
            match accumulated_data {
                None => {
                    warn!(target: LOG_TARGET, "Dropping orphan chain tip {hash}, its orphan block is gone");
                    repairs.remove_orphan_chain_tip_if_exists(*hash);
                },
                Some(data) if data.total_accumulated_difficulty != tip.total_accumulated_difficulty => {
                    info!(target: LOG_TARGET, "Re-indexing orphan chain tip {hash} with its own accumulated difficulty");
                    repairs.remove_orphan_chain_tip_if_exists(*hash);
                    repairs.insert_orphan_chain_tip(*hash, data.total_accumulated_difficulty);
                },
                Some(_) => {},
            }
        }
        Ok(repairs)
    }

    fn set_accumulated_data_for_orphan(
        &self,
        txn: &WriteTransaction<'_>,
        blockchain_version: u16,
        accumulated_data: &BlockHeaderAccumulatedData,
    ) -> Result<(), ChainStorageError> {
        if !lmdb_exists(txn, &self.orphans_db, accumulated_data.hash.as_slice())? {
            return Err(ChainStorageError::InvalidOperation(format!(
                "set_accumulated_data_for_orphan: orphan {} does not exist",
                accumulated_data.hash.to_hex()
            )));
        }
        let blockchain_version =
            BlockVersion::try_from(blockchain_version).map_err(|e| ChainStorageError::InvalidArguments {
                func: "set_accumulated_data_for_orphan",
                arg: "blockchain_version",
                message: format!("Invalid blockchain version: {blockchain_version} :{e}"),
            })?;
        let hash = accumulated_data.hash;
        match blockchain_version {
            BlockVersion::V0 | BlockVersion::V1 => {
                let db = &self.orphan_header_accumulated_data_db;

                let row: LmdbRowBlockHeaderAccumulatedDataV1 = accumulated_data.into();
                lmdb_insert_typed(txn, db, hash.as_slice(), &row)?;
            },
            BlockVersion::V2 => {
                let db = &self.orphan_header_accumulated_data_v2_db;
                let row: LmdbRowBlockHeaderAccumulatedDataV2 = accumulated_data.into();

                lmdb_insert_typed(txn, db, hash.as_slice(), &row)?;
            },
        }

        Ok(())
    }

    /// Inserts the header and header accumulated data.
    fn insert_header(
        &self,
        txn: &WriteTransaction<'_>,
        header: &BlockHeader,
        accum_data: &BlockHeaderAccumulatedData,
    ) -> Result<(), ChainStorageError> {
        if let Some(current_header_at_height) = lmdb_get::<_, BlockHeader>(txn, &self.headers_db, &header.height)? {
            let hash = current_header_at_height.hash();
            if hash != accum_data.hash {
                return Err(ChainStorageError::InvalidOperation(format!(
                    "There is a different header stored at height {} already. New header ({}), current header: ({})",
                    header.height,
                    accum_data.hash.to_hex(),
                    current_header_at_height.hash().to_hex(),
                )));
            }
            return Err(ChainStorageError::InvalidOperation(format!(
                "The header at height {} already exists. Existing header hash: {}",
                header.height,
                hash.to_hex()
            )));
        }

        // Check that the current height is still header.height - 1 and that no other threads have inserted
        if let Some(ref last_header) = self.fetch_last_header_in_txn(txn)? {
            if last_header.height != header.height.saturating_sub(1) {
                return Err(ChainStorageError::InvalidOperation(format!(
                    "Attempted to insert a header out of order. The last header height is {} but attempted to insert \
                     a header with height {}",
                    last_header.height, header.height,
                )));
            }

            // Possibly remove this check later
            let hash = last_header.hash();
            if hash != header.prev_hash {
                return Err(ChainStorageError::InvalidOperation(format!(
                    "Attempted to insert a block header at height {} that didn't form a chain. Previous block \
                     hash:{}, new block's previous hash:{}",
                    header.height,
                    hash.to_hex(),
                    header.prev_hash.to_hex()
                )));
            }
        } else if header.height != 0 {
            return Err(ChainStorageError::InvalidOperation(format!(
                "The first header inserted must have height 0. Height provided: {}",
                header.height
            )));
        } else {
            // we can continue
        }

        if header.pow_algo() == PowAlgorithm::RandomXM {
            let monero_header = MoneroPowData::from_header(header, &self.consensus_manager).map_err(|e| {
                ChainStorageError::InvalidArguments {
                    func: "insert_best_block",
                    arg: "block",
                    message: format!("block contained invalid or malformed monero PoW data: {e}"),
                }
            })?;
            let vm_key = monero_header.randomx_key.to_vec();
            trace!(
                target: LOG_TARGET,
                "inserting monero vm key: {} for height {}",vm_key.to_hex(), header.height
            );
            self.insert_monero_seed_height(txn, &vm_key, header.height)?;
        }

        let version: BlockVersion = header
            .version
            .try_into()
            .map_err(|e| ChainStorageError::InvalidArguments {
                func: "insert_header",
                arg: "version",
                message: format!("Invalid blockchain version: {} :{}", header.version, e),
            })?;

        match version {
            BlockVersion::V0 | BlockVersion::V1 => {
                let row: LmdbRowBlockHeaderAccumulatedDataV1 = accum_data.into();
                lmdb_insert_typed(txn, &self.header_accumulated_data_db, &header.height, &row)?;
            },
            BlockVersion::V2 => {
                let row: LmdbRowBlockHeaderAccumulatedDataV2 = accum_data.into();
                lmdb_insert_typed(txn, &self.header_accumulated_data_v2_db, &header.height, &row)?;
            },
        }

        lmdb_insert(
            txn,
            &self.block_hashes_db,
            header.hash().as_slice(),
            &header.height,
            "block_hashes_db",
        )?;
        lmdb_insert(txn, &self.headers_db, &header.height, header, "headers_db")?;
        lmdb_insert(
            txn,
            &self.kernel_mmr_size_index,
            &header.kernel_mmr_size.to_be_bytes(),
            &header.height,
            "kernel_mmr_size_index",
        )?;
        Ok(())
    }

    fn delete_header(&self, txn: &WriteTransaction<'_>, height: u64) -> Result<(), ChainStorageError> {
        if self.fetch_block_accumulated_data(txn, height)?.is_some() {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Attempted to delete header at height {height} while block accumulated data still exists"
            )));
        }

        let header =
            self.fetch_last_header_in_txn(txn)
                .or_not_found("BlockHeader", "height", "last_header".to_string())?;
        if header.height != height {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Attempted to delete a header at height {} that was not the last header (which is at height {}). \
                 Headers must be deleted in reverse order.",
                height, header.height
            )));
        }

        let version = header.version;
        let block_version = BlockVersion::try_from(version).map_err(|e| ChainStorageError::InvalidArguments {
            func: "delete_header",
            arg: "version",
            message: format!("Invalid blockchain version: {version} :{e}"),
        })?;
        let hash = header.hash();

        // Check that there are no utxos or kernels linked to this.
        if !lmdb_fetch_matching_after::<TransactionKernelRowData>(txn, &self.kernels_db, hash.as_slice())?.is_empty() {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Cannot delete header {} ({}) because there are kernels linked to it",
                header.height,
                hash.to_hex()
            )));
        }
        if !lmdb_fetch_matching_after::<TransactionOutputRowData>(txn, &self.utxos_db, hash.as_slice())?.is_empty() {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Cannot delete header at height {} ({}) because there are UTXOs linked to it",
                height,
                hash.to_hex()
            )));
        }

        lmdb_delete(txn, &self.block_hashes_db, hash.as_slice(), "block_hashes_db")?;
        lmdb_delete(txn, &self.headers_db, &height, "headers_db")?;
        match block_version {
            BlockVersion::V0 | BlockVersion::V1 => {
                lmdb_delete_typed(txn, &self.header_accumulated_data_db, &height)?;
            },
            BlockVersion::V2 => {
                lmdb_delete_typed(txn, &self.header_accumulated_data_v2_db, &height)?;
            },
        }
        lmdb_delete(
            txn,
            &self.kernel_mmr_size_index,
            &header.kernel_mmr_size.to_be_bytes(),
            "kernel_mmr_size_index",
        )?;

        let monero_seed: Option<Vec<u8>> = lmdb_get(txn, &self.monero_seed_height_index_db, &height)?;
        if let Some(seed) = monero_seed {
            lmdb_delete(
                txn,
                &self.monero_seed_height_index_db,
                &height,
                "monero_seed_height_index_db",
            )?;
            lmdb_delete(txn, &self.monero_seed_height_db, &seed, "monero_seed_height_db")?;
        }

        Ok(())
    }

    fn delete_tip_block_body(
        &self,
        write_txn: &WriteTransaction<'_>,
        block_hash: &HashOutput,
    ) -> Result<(), ChainStorageError> {
        let hash_hex = block_hash.to_hex();
        debug!(target: LOG_TARGET, "Deleting block `{hash_hex}`");
        debug!(target: LOG_TARGET, "Deleting UTXOs...");
        let height = self
            .fetch_height_from_hash(write_txn, block_hash)
            .or_not_found("Block", "hash", hash_hex)?;
        let next_height = height.saturating_add(1);
        if self.fetch_block_accumulated_data(write_txn, next_height)?.is_some() {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Attempted to delete block at height {height} while next block still exists"
            )));
        }

        lmdb_delete(
            write_txn,
            &self.block_accumulated_data_db,
            &height,
            "block_accumulated_data_db",
        )?;

        self.tip_delete_block_inputs_outputs(write_txn, block_hash, height)?;

        self.delete_block_kernels(write_txn, block_hash.as_slice())?;

        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn tip_delete_block_inputs_outputs(
        &self,
        txn: &WriteTransaction<'_>,
        block_hash: &HashOutput,
        height: u64,
    ) -> Result<(), ChainStorageError> {
        let smt_reader = LmdbTreeReader::new(txn, self.jmt_node_data.clone(), self.jmt_value_data.clone());

        let output_smt = JellyfishMerkleTree::<_, SmtHasher>::new(&smt_reader);
        let output_rows =
            lmdb_delete_keys_starting_with::<TransactionOutputRowData>(txn, &self.utxos_db, block_hash.as_slice())?;
        debug!(target: LOG_TARGET, "Deleted {} outputs...", output_rows.len());
        let inputs =
            lmdb_delete_keys_starting_with::<TransactionInputRowData>(txn, &self.inputs_db, block_hash.as_slice())?;
        debug!(target: LOG_TARGET, "Deleted {} input(s)...", inputs.len());
        let mut batch = Vec::new();
        let constants = self.get_consensus_constants(height);

        for (_, utxo) in &output_rows {
            let output_hash = utxo.hash;
            let payref = Self::generate_payment_reference_for_output(block_hash, &output_hash);
            trace!(target: LOG_TARGET, "Deleting UTXO `{output_hash}` with payref `{payref}`");
            self.remove_index_entry_for_header(
                txn,
                &self.txos_hash_to_index_db,
                utxo.hash.as_slice(),
                block_hash,
                "txos_hash_to_index_db",
            )?;
            match lmdb_delete(
                txn,
                &self.payref_to_output_index,
                payref.as_slice(),
                "payref_to_output_index",
            ) {
                Ok(()) => {
                    debug!(target: LOG_TARGET, "Deleted PayRef during reorg for output {}", output_hash.to_hex())
                },
                Err(ChainStorageError::ValueNotFound { .. }) => {
                    // some outputs may not have a PayRef yet if this happens during a migration, which is possible. So
                    // we can ignore this error
                },
                Err(e) => {
                    error!(target: LOG_TARGET, "Failed to delete PayRef during reorg for output {}: {}", output_hash.to_hex(), e);
                    return Err(e);
                },
            }

            // The sidechain effects are undone for every output, including one spent in this same block: applying the
            // block ran `handle_sidechain_utxo` for every output, whether or not it was also spent here.
            if let Some(sidechain_features) = utxo.output.features.sidechain_feature.as_ref() {
                match &sidechain_features.data {
                    SideChainFeatureData::ValidatorNodeRegistration(vn_reg) => {
                        // Every later block has been rewound already, so the entry this output created should be back
                        // in the registered set (an exit is undone with `undo_exit`, and a spend never removes it).
                        // Checked by commitment, and tolerant so that an unexpected state cannot abort the reorg.
                        if !self.validator_node_store(txn).delete_registration(
                            sidechain_features.sidechain_public_key(),
                            vn_reg.public_key(),
                            &utxo.output.commitment,
                        )? {
                            warn!(
                                target: LOG_TARGET,
                                "Rewinding validator node registration {} in block {}: no matching validator node \
                                 entry to remove",
                                vn_reg.public_key(),
                                block_hash.to_hex()
                            );
                        }
                    },
                    SideChainFeatureData::CodeTemplateRegistration(_) | SideChainFeatureData::ConfidentialOutput(_) => {
                        // Nothing to do
                    },
                    SideChainFeatureData::ValidatorNodeExit(vn_exit) => {
                        // The exit must be on or after the next epoch
                        let min_epoch = constants.block_height_to_epoch(height).saturating_add(VnEpoch(1));
                        self.validator_node_store(txn).undo_exit(
                            sidechain_features.sidechain_public_key(),
                            min_epoch,
                            vn_exit.public_key(),
                        )?;
                    },
                }
            }

            // If an output was already spent in the block, it was never created as unspent, so don't delete it as it
            // does not exist here
            if inputs.iter().any(|(_, r)| r.input.output_hash() == output_hash) {
                trace!(target: LOG_TARGET, "Not deleting UTXO `{output_hash}` - immediate spend");
                continue;
            }

            // If an output was burned, it was never created as an unspent utxo
            if utxo.output.is_burned() {
                trace!(target: LOG_TARGET, "Not deleting UTXO `{output_hash}` - burned");
                continue;
            }

            let smt_key = KeyHash(
                utxo.output
                    .commitment()
                    .as_bytes()
                    .try_into()
                    .expect("Key hash is always 32 bytes"),
            );
            batch.push((smt_key, None));

            // Delete the output from the UTXO commitment index
            lmdb_delete(
                txn,
                &self.utxo_commitment_index,
                utxo.output.commitment.as_bytes(),
                "utxo_commitment_index",
            )?;
        }
        // Move inputs in this block back into the unspent set, any outputs spent within this block they will be removed
        // by deleting all the block's outputs below. A spend that cancelled a pending validator node registration is
        // undone by restoring the recorded entry.
        for (_, row) in inputs {
            // If input spends an output in this block, don't add it to the utxo set
            let output_hash = row.input.output_hash();

            self.remove_index_entry_for_header(
                txn,
                &self.deleted_txo_hash_to_header_index,
                output_hash.as_slice(),
                block_hash,
                "deleted_txo_hash_to_header_index",
            )?;
            if output_rows.iter().any(|(_, r)| r.hash == output_hash) {
                continue;
            }

            let mut input = row.input.clone();

            let utxo_mined_info = self
                .fetch_outputs_in_txn(txn, output_hash.as_slice())?
                .into_iter()
                .last()
                .ok_or_else(|| ChainStorageError::ValueNotFound {
                    entity: "UTXO",
                    field: "hash",
                    value: output_hash.to_hex(),
                })?;

            if utxo_mined_info
                .output
                .features
                .sidechain_feature
                .as_ref()
                .is_some_and(|f| f.validator_node_registration().is_some()) &&
                self.validator_node_store(txn)
                    .undo_cancel_registration(block_hash.as_slice(), output_hash.as_slice())?
            {
                debug!(
                    target: LOG_TARGET,
                    "Restored validator node registration {} whose cancelling spend was rewound",
                    output_hash.to_hex()
                );
            }

            let smt_key = KeyHash(
                utxo_mined_info
                    .output
                    .commitment
                    .as_bytes()
                    .try_into()
                    .expect("Key hash is always 32 bytes"),
            );

            let smt_node = utxo_mined_info.output.smt_hash(utxo_mined_info.mined_height).to_vec();
            batch.push((smt_key, Some(smt_node)));

            input.add_output_data(utxo_mined_info.output);

            lmdb_insert(
                txn,
                &self.utxo_commitment_index,
                input.commitment()?.as_bytes(),
                &output_hash,
                "utxo_commitment_index",
            )?;
            trace!(target: LOG_TARGET, "Input moved to UTXO set: {input}");
        }
        let k = MetadataKey::JMTVersion;
        let val = match lmdb_get(txn, &self.metadata_db, &k.as_u32())? {
            Some(MetadataValue::JMTVersion(v)) => v.saturating_add(1),
            _ => 0u64,
        };

        let prev_height = height.saturating_sub(1);
        let new_tip_header = self.fetch_chain_header_by_height(prev_height)?;
        let (root, ops) = output_smt
            .put_value_set(batch, val)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
        if root.0.as_slice() != new_tip_header.header().output_mr.as_slice() {
            error!(
                target: LOG_TARGET,
                "Deleting block, new smt root(#{}) did not match expected (#{}) smt root",
                    hex::encode(root.0.as_slice()),
                    new_tip_header.header().output_mr.to_hex(),
            );
            return Err(ChainStorageError::InvalidOperation(format!(
                "Deleting block, new smt root(#{}) did not match expected (#{}) smt root",
                hex::encode(root.0.as_slice()),
                new_tip_header.header().output_mr.to_hex(),
            )));
        }
        let smt_writer = LmdbTreeWriter::new(
            txn,
            self.jmt_node_data.clone(),
            self.jmt_value_data.clone(),
            self.metadata_db.clone(),
        );
        smt_writer
            .write_node_batch(&ops.node_batch)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
        smt_writer
            .cleanup_stale(&ops.stale_node_index_batch)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;

        Ok(())
    }

    fn delete_block_kernels(&self, txn: &WriteTransaction<'_>, block_hash: &[u8]) -> Result<(), ChainStorageError> {
        let kernels = lmdb_delete_keys_starting_with::<TransactionKernelRowData>(txn, &self.kernels_db, block_hash)?;
        debug!(target: LOG_TARGET, "Deleted {} kernels...", kernels.len());
        for (_, kernel) in kernels {
            trace!(
                target: LOG_TARGET,
                "Deleting excess `{}`",
                kernel.kernel.excess.to_hex()
            );
            lmdb_delete(
                txn,
                &self.kernel_excess_index,
                kernel.kernel.excess.as_bytes(),
                "kernel_excess_index",
            )?;
            let mut excess_sig_key = Vec::<u8>::new();
            excess_sig_key.extend(kernel.kernel.excess_sig.get_compressed_public_nonce().as_bytes());
            excess_sig_key.extend(kernel.kernel.excess_sig.get_signature().as_bytes());
            trace!(
                target: LOG_TARGET,
                "Deleting excess signature `{}`",
                to_hex(&excess_sig_key)
            );
            lmdb_delete(
                txn,
                &self.kernel_excess_sig_index,
                excess_sig_key.as_slice(),
                "kernel_excess_sig_index",
            )?;
            // Remove the burn commitment index entry, but only if it still points at the kernel being deleted.
            if kernel.kernel.is_burned() &&
                let Some(burn_commitment) = kernel.kernel.burn_commitment.as_ref()
            {
                lmdb_delete_if_exists(txn, &self.burn_commitment_index, burn_commitment.as_bytes())?;
            }
        }
        Ok(())
    }

    fn delete_orphan(&self, txn: &WriteTransaction<'_>, hash: &HashOutput) -> Result<(), ChainStorageError> {
        let orphan = match lmdb_get::<_, Block>(txn, &self.orphans_db, hash.as_slice())? {
            Some(orphan) => orphan,
            None => {
                // delete_orphan is idempotent
                debug!(
                    target: LOG_TARGET,
                    "delete_orphan: request to delete orphan block {} that was not found.",
                    hash.to_hex()
                );
                return Ok(());
            },
        };

        let parent_hash = orphan.header.prev_hash;
        lmdb_delete_key_value(txn, &self.orphan_parent_map_index, parent_hash.as_slice(), &hash)?;

        // Orphan is a tip hash
        if lmdb_exists(txn, &self.orphan_chain_tips_db, hash.as_slice())? {
            // We get rid of the orphan tip
            lmdb_delete(txn, &self.orphan_chain_tips_db, hash.as_slice(), "orphan_chain_tips_db")?;
            // If an orphan parent exists, it must be promoted
            if let Some(orphan) = lmdb_get_typed(txn, &self.orphans_typed, parent_hash.as_slice())? {
                // Parent becomes a tip hash
                let orphan_parent_accum: Option<BlockHeaderAccumulatedData> =
                    self.fetch_orphan_header_accumulated_data(txn, orphan.header.version, parent_hash.as_slice())?;
                match orphan_parent_accum {
                    Some(val) => {
                        // `lmdb_replace` rather than `lmdb_insert`: the promotion has to be idempotent. A parent
                        // with more than one child that is a tip - an ordinary branched fork - is promoted once
                        // per child deleted, and `lmdb_insert` fails the second time with `KeyExists`, aborting
                        // the whole write transaction. The value written is the same either way, because it is
                        // derived from the parent's own accumulated data.
                        lmdb_replace(
                            txn,
                            &self.orphan_chain_tips_db,
                            parent_hash.as_slice(),
                            &ChainTipData {
                                hash: parent_hash,
                                total_accumulated_difficulty: val.total_accumulated_difficulty,
                            },
                            None,
                        )?;
                    },
                    None => {
                        warn!(
                            target: LOG_TARGET,
                            "Empty 'BlockHeaderAccumulatedData' for parent hash '{}'",
                            parent_hash.to_hex()
                        );
                    },
                }
            }
        }

        if lmdb_exists_typed(txn, &self.orphan_header_accumulated_data_db, hash.as_slice())? {
            lmdb_delete_typed(txn, &self.orphan_header_accumulated_data_db, hash.as_slice())?;
        }

        if lmdb_exists_typed(txn, &self.orphan_header_accumulated_data_v2_db, hash.as_slice())? {
            lmdb_delete_typed(txn, &self.orphan_header_accumulated_data_v2_db, hash.as_slice())?;
        }

        lmdb_delete(txn, &self.orphans_db, hash.as_slice(), "orphans_db")?;
        Ok(())
    }

    // Break function up into smaller pieces
    #[allow(clippy::too_many_lines)]
    // Ristretto point arithmetic on commitments, not integer arithmetic: cannot overflow.
    #[allow(clippy::arithmetic_side_effects)]
    fn insert_tip_block_body(
        &self,
        txn: &WriteTransaction<'_>,
        header: &BlockHeader,
        body: AggregateBody,
    ) -> Result<(), ChainStorageError> {
        let smt_reader = LmdbTreeReader::new(txn, self.jmt_node_data.clone(), self.jmt_value_data.clone());
        let output_smt = JellyfishMerkleTree::<_, SmtHasher>::new(&smt_reader);
        if self
            .fetch_block_accumulated_data(txn, header.height.saturating_add(1))?
            .is_some()
        {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Attempted to insert block at height {} while next block already exists",
                header.height
            )));
        }
        let block_hash = header.hash();
        trace!(
            target: LOG_TARGET,
            "Inserting block body for header `{}`: {}",
            block_hash.to_hex(),
            body.to_counts_string()
        );

        // Check that the database has not been changed by another thread
        // 1. The header we are inserting for matches the header at that height
        let current_header_at_height = lmdb_get::<_, BlockHeader>(txn, &self.headers_db, &header.height).or_not_found(
            "BlockHeader",
            "height",
            header.height.to_string(),
        )?;
        let hash = current_header_at_height.hash();
        if hash != block_hash {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Could not insert this block body because there is a different header stored at height {}. New header \
                 ({}), current header: ({})",
                header.height,
                hash.to_hex(),
                block_hash.to_hex()
            )));
        }
        let prev_height = header.height.saturating_sub(1);
        // We make this 1 to circumvent networks thats dont have genesis funds, as they will only have a jmt root from
        // height 1
        if header.height > 1 {
            let k = MetadataKey::JMTVersion;
            let current_jmt_version = match lmdb_get(txn, &self.metadata_db, &k.as_u32())? {
                Some(MetadataValue::JMTVersion(v)) => v,
                _ => 0u64,
            };
            let root = output_smt
                .get_root_hash(current_jmt_version)
                .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
            let prev_header = lmdb_get::<_, BlockHeader>(txn, &self.headers_db, &prev_height).or_not_found(
                "BlockHeader",
                "height",
                prev_height.to_string(),
            )?;
            if prev_header.output_mr.as_slice() != root.0.as_slice() {
                return Err(ChainStorageError::InvalidOperation(format!(
                    "The output merkle root of the current tip header at height {} does not match the stored JMT \
                     root. Header: {}, calculated: {}",
                    prev_header.height,
                    prev_header.output_mr.to_hex(),
                    hex::encode(root.0.as_slice())
                )));
            }
        }

        let (inputs, outputs, kernels) = body.dissolve();

        let data = if header.height == 0 {
            BlockAccumulatedData::default()
        } else {
            self.fetch_block_accumulated_data(txn, prev_height)?
                .ok_or_else(|| ChainStorageError::ValueNotFound {
                    entity: "BlockAccumulatedData",
                    field: "height",
                    value: prev_height.to_string(),
                })?
        };

        let mut total_kernel_sum = UncompressedCommitment::default();
        let BlockAccumulatedData {
            kernels: pruned_kernel_set,
            ..
        } = data;

        let mut kernel_mmr = PrunedKernelMmr::new(pruned_kernel_set);

        for kernel in kernels {
            total_kernel_sum = &total_kernel_sum + &kernel.excess.to_commitment()?;
            let pos =
                u64::try_from(kernel_mmr.push(kernel.hash().to_vec())?).map_err(|_| ChainStorageError::OutOfRange)?;
            trace!(
                target: LOG_TARGET,
                "Inserting kernel `{}`",
                kernel.excess_sig.get_signature().to_hex()
            );
            self.insert_kernel(txn, &block_hash, &kernel, pos)?;
        }

        let mut batch = Vec::with_capacity(outputs.len().saturating_add(inputs.len()));
        for output in outputs {
            trace!(
                target: LOG_TARGET,
                "Inserting output (`{}`, `{}`)",
                output.commitment.to_hex(),
                output.hash()
            );
            if !output.is_burned() {
                let smt_key = KeyHash(
                    output
                        .commitment
                        .as_bytes()
                        .try_into()
                        .expect("Key hash is always 32 bytes"),
                );
                let smt_node = output.smt_hash(header.height).to_vec();

                batch.push((smt_key, Some(smt_node)));
            }

            if output.features.output_type.is_sidechain_type() || output.is_burned_to_sidechain() {
                self.handle_sidechain_utxo(txn, header, &output)?;
            }
            self.insert_output(txn, &block_hash, header.height, header.timestamp().as_u64(), &output)?;
        }

        // unique_id_index expects inputs to be inserted before outputs
        for input in inputs {
            let input_with_output_data = self.input_with_output_data(txn, input)?;
            // let smt_key = NodeKey::try_from(input_with_output_data.commitment()?.as_bytes())?;
            let smt_key = KeyHash(
                input_with_output_data
                    .commitment()?
                    .as_bytes()
                    .try_into()
                    .expect("Key hash is always 32 bytes"),
            );
            batch.push((smt_key, None));

            // Spending a registration output that is still pending activation cancels the registration: its entry is
            // removed from the registered set and recorded against the spent output so that rewinding the spend
            // restores it. Validation rejects spending an active registration (see
            // `check_validator_node_registration_spend`), and a registration whose exit has taken effect is no longer
            // in the registered set, so for those this is a no-op.
            let features = input_with_output_data.features()?;
            if let Some(sidechain_feature) = features.sidechain_feature.as_ref() &&
                let Some(vn_reg) = sidechain_feature.validator_node_registration()
            {
                let output_hash = input_with_output_data.output_hash();
                if self.validator_node_store(txn).cancel_registration(
                    sidechain_feature.sidechain_public_key(),
                    vn_reg.public_key(),
                    input_with_output_data.commitment()?,
                    block_hash.as_slice(),
                    output_hash.as_slice(),
                )? {
                    info!(
                        target: LOG_TARGET,
                        "Validator node registration {} cancelled by spending output {} in block {}",
                        vn_reg.public_key(),
                        output_hash.to_hex(),
                        current_header_at_height.height,
                    );
                }
            }
            trace!(
                target: LOG_TARGET,
                "Inserting input (`{}`, `{}`)",
                input_with_output_data.commitment()?.to_hex(),
                input_with_output_data.output_hash().to_hex()
            );
            self.insert_input(
                txn,
                current_header_at_height.height,
                current_header_at_height.timestamp.as_u64(),
                &block_hash,
                input_with_output_data,
            )?;
        }
        let k = MetadataKey::JMTVersion;
        let val = match lmdb_get(txn, &self.metadata_db, &k.as_u32())? {
            Some(MetadataValue::JMTVersion(v)) => v.saturating_add(1),
            _ => 0u64,
        };
        let (root, ops) = output_smt
            .put_value_set(batch, val)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;

        if header.output_mr.as_slice() != root.0.as_slice() {
            warn!(
                target: LOG_TARGET,
                "The output merkle root in the header at height {} does not match the calculated root. Header: {}, calculated: {}",
                header.height,
                header.output_mr.to_hex(),
                root.0.to_hex()
            );
            return Err(ChainStorageError::InvalidOperation(format!(
                "The output merkle root in the header at height {} does not match the calculated root. Header: {}, \
                 calculated:
            {}",
                header.height,
                header.output_mr.to_hex(),
                root.0.to_hex()
            )));
        }
        let smt_writer = LmdbTreeWriter::new(
            txn,
            self.jmt_node_data.clone(),
            self.jmt_value_data.clone(),
            self.metadata_db.clone(),
        );

        smt_writer
            .write_node_batch(&ops.node_batch)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
        smt_writer
            .cleanup_stale(&ops.stale_node_index_batch)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;

        self.insert_block_accumulated_data(
            txn,
            header.height,
            &BlockAccumulatedData::new(
                kernel_mmr.get_pruned_hash_set()?,
                CompressedCommitment::from_commitment(total_kernel_sum),
            ),
        )?;

        Ok(())
    }

    fn validator_node_store<'a, T: Deref<Target = ConstTransaction<'a>>>(
        &'a self,
        txn: &'a T,
    ) -> ValidatorNodeStore<'a, T> {
        ValidatorNodeStore::new(
            txn,
            self.validator_nodes.clone(),
            self.validator_nodes_activation_queue.clone(),
            self.validator_nodes_exit_queue.clone(),
            self.validator_nodes_cancelled.clone(),
        )
    }

    fn handle_sidechain_utxo(
        &self,
        txn: &WriteTransaction<'_>,
        header: &BlockHeader,
        output: &TransactionOutput,
    ) -> Result<(), ChainStorageError> {
        let sidechain_feature = output.features.sidechain_feature.as_ref().ok_or_else(|| {
            ChainStorageError::InvalidOperation(
                "Output does not have a sidechain feature but is a sidechain type".to_string(),
            )
        })?;
        match &sidechain_feature.data {
            SideChainFeatureData::ValidatorNodeRegistration(vn_reg) => {
                self.insert_validator_node(
                    txn,
                    header,
                    &output.commitment,
                    output.minimum_value_promise,
                    sidechain_feature.sidechain_id(),
                    vn_reg,
                )?;
            },
            SideChainFeatureData::CodeTemplateRegistration(_) | SideChainFeatureData::ConfidentialOutput(_) => {
                // Nothing to do
            },
            SideChainFeatureData::ValidatorNodeExit(exit) => {
                let store = self.validator_node_store(txn);
                let sidechain_pk = sidechain_feature.sidechain_id().map(|id| id.public_key());
                info!(
                    target: LOG_TARGET,
                    "ValidatorNodeExit in {}: public_key: {}, sidechain_public_key: {:?}",
                    header.height,
                    exit.public_key(),
                    sidechain_pk.map(|pk| pk.to_hex()),
                );
                let constants = self.get_consensus_constants(header.height);
                let next_epoch = constants
                    .block_height_to_epoch(header.height)
                    .saturating_add(VnEpoch(1));
                let exit_epoch = store.get_next_exit_epoch(
                    sidechain_pk,
                    next_epoch,
                    usize::try_from(constants.vn_registration_max_exits_per_epoch())
                        .map_err(|_| ChainStorageError::OutOfRange)?,
                )?;
                store.exit(sidechain_pk, exit.public_key(), exit_epoch)?;
            },
        }

        Ok(())
    }

    fn insert_validator_node(
        &self,
        txn: &WriteTransaction<'_>,
        header: &BlockHeader,
        commitment: &CompressedCommitment,
        minimum_value_promise: MicroMinotari,
        sidechain_id: Option<&SideChainId>,
        vn_reg: &ValidatorNodeRegistration,
    ) -> Result<(), ChainStorageError> {
        let store = self.validator_node_store(txn);
        let constants = self.get_consensus_constants(header.height);
        let current_epoch = constants.block_height_to_epoch(header.height);

        let sidechain_pk = sidechain_id.map(|id| id.public_key());

        let shard_key = vn_reg.derive_shard_key(
            None,
            current_epoch,
            constants.validator_node_registration_shuffle_interval(),
            &header.prev_hash,
        );

        let activation_epoch = store.get_next_activation_epoch(
            sidechain_pk,
            current_epoch,
            constants.vn_registration_max_vns_initial_epoch() as usize,
            constants.vn_registration_max_vns_per_epoch() as usize,
        )?;

        info!(
            target: LOG_TARGET,
            "Inserting ValidatorNode: public_key: {}, activation_epoch: {}, registration_epoch: {}, shard_key: {}, \
             commitment: {}, sidechain_public_key: {:?}, minimum_value_promise: {}",
            vn_reg.public_key(),
            activation_epoch,
            current_epoch,
            to_hex(&shard_key),
            commitment.to_compressed_key(),
            sidechain_pk.map(|pk| pk.to_hex()),
            minimum_value_promise
        );

        let validator_node = ValidatorNodeEntry {
            shard_key,
            activation_epoch,
            registration_epoch: current_epoch,
            public_key: vn_reg.public_key().clone(),
            commitment: commitment.clone(),
            sidechain_public_key: sidechain_pk.cloned(),
            minimum_value_promise,
            original_registration: vn_reg.clone(),
        };

        store.insert(&validator_node)?;
        Ok(())
    }

    #[allow(clippy::ptr_arg)]
    fn insert_block_accumulated_data(
        &self,
        txn: &WriteTransaction<'_>,
        header_height: u64,
        data: &BlockAccumulatedData,
    ) -> Result<(), ChainStorageError> {
        lmdb_insert(
            txn,
            &self.block_accumulated_data_db,
            &header_height,
            data,
            "block_accumulated_data_db",
        )
    }

    fn update_block_accumulated_data(
        &self,
        write_txn: &WriteTransaction<'_>,
        header_hash: &HashOutput,
        values: UpdateBlockAccumulatedData,
    ) -> Result<(), ChainStorageError> {
        let height = self.fetch_height_from_hash(write_txn, header_hash).or_not_found(
            "BlockHash",
            "hash",
            header_hash.to_hex(),
        )?;

        let mut block_accum_data = self
            .fetch_block_accumulated_data(write_txn, height)?
            .unwrap_or_default();

        if let Some(kernel_sum) = values.kernel_sum {
            block_accum_data.kernel_sum = kernel_sum;
        }
        if let Some(kernel_hash_set) = values.kernel_hash_set {
            block_accum_data.kernels = kernel_hash_set;
        }

        lmdb_replace(
            write_txn,
            &self.block_accumulated_data_db,
            &height,
            &block_accum_data,
            None,
        )?;
        Ok(())
    }

    fn insert_monero_seed_height(
        &self,
        write_txn: &WriteTransaction<'_>,
        seed: &Vec<u8>,
        height: u64,
    ) -> Result<(), ChainStorageError> {
        let current_height = lmdb_get(write_txn, &self.monero_seed_height_db, seed)?;
        match current_height {
            Some(current_height) => {
                if height < current_height {
                    lmdb_replace(write_txn, &self.monero_seed_height_db, seed, &height, None)?;
                    lmdb_delete(
                        write_txn,
                        &self.monero_seed_height_index_db,
                        &current_height,
                        "monero_seed_height_index_db",
                    )?;
                    lmdb_insert(
                        write_txn,
                        &self.monero_seed_height_index_db,
                        &height,
                        seed,
                        "monero_seed_height_index_db",
                    )?;
                };
            },
            None => {
                lmdb_insert(
                    write_txn,
                    &self.monero_seed_height_db,
                    seed,
                    &height,
                    "monero_seed_height_db",
                )?;
                lmdb_insert(
                    write_txn,
                    &self.monero_seed_height_index_db,
                    &height,
                    seed,
                    "monero_seed_height_index_db",
                )?;
            },
        }

        Ok(())
    }

    fn delete_all_inputs_in_block(
        &self,
        txn: &WriteTransaction<'_>,
        block_hash: &BlockHash,
    ) -> Result<(), ChainStorageError> {
        let inputs = lmdb_delete_keys_starting_with::<TransactionInput>(txn, &self.inputs_db, block_hash.as_slice())?;
        debug!(target: LOG_TARGET, "Deleted {} input(s)", inputs.len());
        Ok(())
    }

    fn header_hash_from_output_index_key(key_bytes: &[u8]) -> Result<FixedHash, ChainStorageError> {
        let mut buffer = [0u8; 32];
        buffer.copy_from_slice(key_bytes.get(0..32).ok_or(ChainStorageError::InvalidOperation(
            "Key bytes for output hash are too short".to_string(),
        ))?);
        Ok(FixedHash::from(buffer))
    }

    /// Removes the index entry (or entries) belonging to `header_hash` from the vector stored at
    /// `lmdb_key`, leaving any entries for other headers intact, and deletes the key entirely only once
    /// no entries remain. Each stored entry is a composite key prefixed with its 32-byte header hash,
    /// so entries are matched on that prefix. Both the legacy single-entry and the current vector
    /// storage formats are handled, and an already-absent key is tolerated (treated as a no-op) so the
    /// operation is idempotent across retried reorgs/prunes.
    fn remove_index_entry_for_header(
        &self,
        txn: &WriteTransaction<'_>,
        db: &DatabaseRef,
        lmdb_key: &[u8],
        header_hash: &HashOutput,
        table_name: &'static str,
    ) -> Result<(), ChainStorageError> {
        let mut entries = lmdb_get_single_or_vec::<_, Vec<u8>>(txn, db, lmdb_key)?;
        // Keep only the entries belonging to other headers.
        entries.retain(|entry| entry.get(0..32) != Some(header_hash.as_slice()));
        // Write back canonically: removing the last entry deletes the key (tolerating an already-absent
        // key), dropping to a single entry restores the legacy single-entry format.
        lmdb_write_index_entries(txn, db, lmdb_key, &entries, table_name)
    }

    fn delete_payref_index_entry(
        &self,
        write_txn: &WriteTransaction<'_>,
        header_hash: &HashOutput,
        output_hash: &HashOutput,
    ) -> Result<(), ChainStorageError> {
        let payref = Self::generate_payment_reference_for_output(header_hash, output_hash);
        trace!(target: LOG_TARGET, "Pruning output from 'payref_to_output_index': key '{}'", payref.to_hex());
        match lmdb_delete(
            write_txn,
            &self.payref_to_output_index,
            payref.as_slice(),
            "payref_to_output_index",
        ) {
            Ok(()) => Ok(()),
            Err(ChainStorageError::ValueNotFound { .. }) => {
                // Payref may not exist for older outputs created before the payref feature.
                Ok(())
            },
            Err(e) => Err(e),
        }
    }

    fn prune_outputs_spent_at_hash(
        &self,
        write_txn: &WriteTransaction<'_>,
        block_hash: &HashOutput,
    ) -> Result<(), ChainStorageError> {
        let inputs =
            lmdb_fetch_matching_after::<TransactionInputRowData>(write_txn, &self.inputs_db, block_hash.as_slice())?;

        for (_input_key, input_data) in inputs {
            let input = input_data.input;
            // From 'utxo_commitment_index::utxo_commitment_index'
            if let SpentOutput::OutputData { commitment, .. } = input.spent_output.clone() {
                trace!(target: LOG_TARGET, "Pruning output from 'utxo_commitment_index': key '{}'", commitment.to_hex());
                lmdb_delete(
                    write_txn,
                    &self.utxo_commitment_index,
                    commitment.as_bytes(),
                    "utxo_commitment_index",
                )?;
            }
            let output_hash = input.output_hash();
            // Prune only the instance this input spent; a later instance of the same output is still live.
            let spent_instance = self
                .fetch_mined_info_by_output_hash_in_txn(write_txn, &output_hash)?
                .into_iter()
                .find(|info| info.input.as_ref().is_some_and(|i| i.header_hash == *block_hash))
                .and_then(|info| info.output);
            if let Some(instance) = spent_instance {
                let header_hash = instance.header_hash;
                let key = OutputKey::new(&header_hash, &output_hash)?;
                trace!(target: LOG_TARGET, "Pruning output from 'utxos_db': key '{}'", key.0);
                lmdb_delete(write_txn, &self.utxos_db, &key.convert_to_comp_key(), LMDB_DB_UTXOS)?;

                self.delete_payref_index_entry(write_txn, &header_hash, &output_hash)?;

                trace!(
                    target: LOG_TARGET,
                    "Pruning index entry from 'txos_hash_to_index_db': key '{}', header '{}'",
                    output_hash.to_hex(),
                    header_hash.to_hex(),
                );
                self.remove_index_entry_for_header(
                    write_txn,
                    &self.txos_hash_to_index_db,
                    output_hash.as_slice(),
                    &header_hash,
                    "txos_hash_to_index_db",
                )?;
            } else {
                // An index entry at or before the spend without its row is a missing row, not a pruned instance.
                for key_bytes in lmdb_get_single_or_vec::<_, Vec<u8>>(
                    write_txn,
                    &self.txos_hash_to_index_db,
                    output_hash.as_slice(),
                )? {
                    let header_hash = Self::header_hash_from_output_index_key(&key_bytes)?;
                    let mined_height = self.fetch_height_from_hash(write_txn, &header_hash)?;
                    if mined_height.is_some_and(|h| h <= input_data.spent_height) &&
                        lmdb_get::<_, TransactionOutputRowData>(write_txn, &self.utxos_db, &key_bytes)?.is_none()
                    {
                        lmdb_delete(write_txn, &self.utxos_db, &key_bytes, LMDB_DB_UTXOS)?;
                    }
                }
            }
            self.remove_index_entry_for_header(
                write_txn,
                &self.deleted_txo_hash_to_header_index,
                output_hash.as_slice(),
                block_hash,
                "deleted_txo_hash_to_header_index",
            )?;
        }

        Ok(())
    }

    fn prune_output_from_all_dbs(
        &self,
        write_txn: &WriteTransaction<'_>,
        output_hash: &HashOutput,
        commitment: &CompressedCommitment,
        output_type: OutputType,
    ) -> Result<(), ChainStorageError> {
        // A hash may map to multiple indexes; collect them all so every associated row is pruned.
        let key_entries =
            lmdb_get_single_or_vec::<_, Vec<u8>>(write_txn, &self.txos_hash_to_index_db, output_hash.as_slice())?;

        // The commitment index is pruned even when the hash->index mapping is already gone: a previous partial prune
        // can leave a stale commitment entry behind, which would otherwise keep resolving to this output hash.
        if !matches!(output_type, OutputType::Burn) {
            trace!(target: LOG_TARGET, "Pruning output from 'utxo_commitment_index': key '{}'", commitment.to_hex());
            if key_entries.is_empty() {
                lmdb_delete_if_exists(write_txn, &self.utxo_commitment_index, commitment.as_bytes())?;
            } else {
                lmdb_delete(
                    write_txn,
                    &self.utxo_commitment_index,
                    commitment.as_bytes(),
                    "utxo_commitment_index",
                )?;
            }
        }

        if key_entries.is_empty() {
            // The output is already absent. This is expected during horizon sync when a previous attempt
            // pruned this STXO but failed before cleanup could restore it, so the retry finds it gone.
            debug!(
                target: LOG_TARGET,
                "prune_output_from_all_dbs: output {} not found, skipping (already pruned)",
                output_hash.to_hex()
            );
            return Ok(());
        }

        for key_bytes in key_entries {
            let header_hash = Self::header_hash_from_output_index_key(&key_bytes)?;
            let key = OutputKey::new(&header_hash, output_hash)?;
            trace!(target: LOG_TARGET, "Pruning output from 'utxos_db': key '{}'", key.0);
            lmdb_delete(write_txn, &self.utxos_db, &key.convert_to_comp_key(), LMDB_DB_UTXOS)?;
            self.delete_payref_index_entry(write_txn, &header_hash, output_hash)?;

            // Remove only this header's index entry; the key is deleted once its last entry is gone.
            trace!(target: LOG_TARGET, "Pruning index entry from 'txos_hash_to_index_db': key '{}', header '{}'", output_hash.to_hex(), header_hash.to_hex());
            self.remove_index_entry_for_header(
                write_txn,
                &self.txos_hash_to_index_db,
                output_hash.as_slice(),
                &header_hash,
                "txos_hash_to_index_db",
            )?;
        }

        Ok(())
    }

    /// Prunes the row of an output stored under `header_hash` and the index entries for that row. The commitment
    /// index is only cleared if it points at this output; copies under other blocks are left alone.
    fn prune_output_copy(
        &self,
        write_txn: &WriteTransaction<'_>,
        header_hash: &HashOutput,
        output_hash: &HashOutput,
        commitment: &CompressedCommitment,
        output_type: OutputType,
    ) -> Result<(), ChainStorageError> {
        if !matches!(output_type, OutputType::Burn) &&
            lmdb_get::<_, HashOutput>(write_txn, &self.utxo_commitment_index, commitment.as_bytes())?.as_ref() ==
                Some(output_hash)
        {
            lmdb_delete(
                write_txn,
                &self.utxo_commitment_index,
                commitment.as_bytes(),
                "utxo_commitment_index",
            )?;
        }
        let key = OutputKey::new(header_hash, output_hash)?;
        lmdb_delete(write_txn, &self.utxos_db, &key.convert_to_comp_key(), LMDB_DB_UTXOS)?;
        self.delete_payref_index_entry(write_txn, header_hash, output_hash)?;
        self.remove_index_entry_for_header(
            write_txn,
            &self.txos_hash_to_index_db,
            output_hash.as_slice(),
            header_hash,
            "txos_hash_to_index_db",
        )
    }

    fn apply_horizon_state_tree_updates(
        &self,
        write_txn: &WriteTransaction<'_>,
        updates: &[HorizonStateTreeUpdate],
    ) -> Result<(), ChainStorageError> {
        let reader = LmdbTreeReader::new(write_txn, self.jmt_node_data.clone(), self.jmt_value_data.clone());
        let writer = LmdbTreeWriter::new(
            write_txn,
            self.jmt_node_data.clone(),
            self.jmt_value_data.clone(),
            self.metadata_db.clone(),
        );

        let output_smt = JellyfishMerkleTree::<_, SmtHasher>::new(&reader);
        let batch = updates
            .iter()
            .map(|update| (KeyHash(update.key.into_array()), update.value.map(|v| v.to_vec())))
            .collect::<Vec<_>>();

        let k = MetadataKey::JMTVersion;
        let val = match lmdb_get(write_txn, &self.metadata_db, &k.as_u32())? {
            Some(MetadataValue::JMTVersion(v)) => v.saturating_add(1),
            _ => 0u64,
        };
        let (_root, ops) = output_smt
            .put_value_set(batch, val)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;

        // A tranche can spend a commitment and mine it again, which replaces the existing value for that key.
        for update in updates.iter().filter(|update| update.replaces_value) {
            lmdb_delete_if_exists(write_txn, &self.jmt_value_data, update.key.as_slice())?;
        }
        writer
            .write_node_batch(&ops.node_batch)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
        writer
            .cleanup_stale(&ops.stale_node_index_batch)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;

        Ok(())
    }

    fn delete_all_kernels_in_block(
        &self,
        txn: &WriteTransaction<'_>,
        block_hash: &BlockHash,
    ) -> Result<(), ChainStorageError> {
        self.delete_block_kernels(txn, block_hash.as_slice())?;
        debug!(target: LOG_TARGET, "Deleted kernels in block {}", block_hash.to_hex());
        Ok(())
    }

    #[allow(clippy::ptr_arg)]
    fn fetch_orphan(&self, txn: &ConstTransaction<'_>, hash: &HashOutput) -> Result<Option<Block>, ChainStorageError> {
        let val: Option<Block> = lmdb_get(txn, &self.orphans_db, hash.deref())?;
        Ok(val)
    }

    fn fetch_orphan_header_accumulated_data(
        &self,
        txn: &ConstTransaction<'_>,
        block_version: u16,
        hash: &[u8],
    ) -> Result<Option<BlockHeaderAccumulatedData>, ChainStorageError> {
        let block_version =
            BlockVersion::from_u16(block_version).ok_or_else(|| ChainStorageError::InvalidArguments {
                message: format!("Invalid block version: {block_version}"),
                func: "fetch_orphan_header_accumulated_data",
                arg: "block_version",
            })?;
        match block_version {
            BlockVersion::V0 | BlockVersion::V1 => {
                Ok(lmdb_get_typed(txn, &self.orphan_header_accumulated_data_db, hash)?.map(|r| r.into()))
            },
            BlockVersion::V2 => {
                Ok(lmdb_get_typed(txn, &self.orphan_header_accumulated_data_v2_db, hash)?.map(|r| r.into()))
            },
        }
    }

    #[allow(clippy::ptr_arg)]
    fn fetch_block_accumulated_data(
        &self,
        txn: &ConstTransaction<'_>,
        height: u64,
    ) -> Result<Option<BlockAccumulatedData>, ChainStorageError> {
        lmdb_get(txn, &self.block_accumulated_data_db, &height)
    }

    #[allow(clippy::ptr_arg)]
    fn fetch_height_from_hash(
        &self,
        txn: &ConstTransaction<'_>,
        header_hash: &HashOutput,
    ) -> Result<Option<u64>, ChainStorageError> {
        lmdb_get(txn, &self.block_hashes_db, header_hash.as_slice())
    }

    fn fetch_header_accumulated_data_by_height(
        &self,
        txn: &ReadTransaction,
        height: u64,
        block_version: u16,
    ) -> Result<Option<BlockHeaderAccumulatedData>, ChainStorageError> {
        let block_version =
            BlockVersion::from_u16(block_version).ok_or_else(|| ChainStorageError::InvalidArguments {
                message: format!("Invalid block version: {block_version}"),
                func: "fetch_header_accumulated_data_by_height",
                arg: "block_version",
            })?;
        match block_version {
            BlockVersion::V0 | BlockVersion::V1 => {
                Ok(lmdb_get_typed(txn, &self.header_accumulated_data_db, &height)?.map(|r| r.into()))
            },
            BlockVersion::V2 => {
                Ok(lmdb_get_typed(txn, &self.header_accumulated_data_v2_db, &height)?.map(|r| r.into()))
            },
        }
    }

    fn fetch_last_header_in_txn(&self, txn: &ConstTransaction<'_>) -> Result<Option<BlockHeader>, ChainStorageError> {
        lmdb_last(txn, &self.headers_db)
    }

    fn insert_bad_block_and_cleanup(
        &self,
        txn: &WriteTransaction<'_>,
        hash: &HashOutput,
        height: u64,
        reason: String,
    ) -> Result<(), ChainStorageError> {
        #[cfg(test)]
        const CLEAN_BAD_BLOCKS_BEFORE_REL_HEIGHT: u64 = 10000;
        #[cfg(not(test))]
        const CLEAN_BAD_BLOCKS_BEFORE_REL_HEIGHT: u64 = 0;

        debug!(target: LOG_TARGET, "New bad block - height: {}, hash: {}, reason: {}", height, hash.to_hex(), reason);
        lmdb_replace(txn, &self.bad_blocks, hash.deref(), &(height, reason), None)?;
        // Clean up bad blocks that are far from the tip
        let metadata = fetch_metadata(txn, &self.metadata_db)?;
        let deleted_before_height = metadata
            .best_block_height()
            .saturating_sub(CLEAN_BAD_BLOCKS_BEFORE_REL_HEIGHT);
        if deleted_before_height == 0 {
            return Ok(());
        }

        let num_deleted = lmdb_delete_each_where::<[u8], (u64, String), _>(txn, &self.bad_blocks, |_, (v, _)| {
            Some(v < deleted_before_height)
        })?;
        debug!(target: LOG_TARGET, "Cleaned out {num_deleted} stale bad blocks");

        Ok(())
    }

    /// Fetches every output indexed under `output_hash`. A hash may map to multiple indexes (e.g. the
    /// same output mined under different headers across reorgs), so this returns one entry per index
    /// that still resolves to a row in `utxos_db`, in index order. An empty vector means no output was
    /// found.
    fn fetch_outputs_in_txn(
        &self,
        txn: &ConstTransaction<'_>,
        output_hash: &[u8],
    ) -> Result<Vec<OutputMinedInfo>, ChainStorageError> {
        let mut outputs = Vec::new();
        for key in lmdb_get_single_or_vec::<_, Vec<u8>>(txn, &self.txos_hash_to_index_db, output_hash)? {
            if let Some(TransactionOutputRowData {
                output: o,
                mined_height,
                header_hash,
                mined_timestamp,
                ..
            }) = lmdb_get::<_, TransactionOutputRowData>(txn, &self.utxos_db, &key)?
            {
                outputs.push(OutputMinedInfo {
                    output: o,
                    mined_height,
                    header_hash,
                    mined_timestamp,
                });
            }
        }
        Ok(outputs)
    }

    /// Fetches every input indexed under `output_hash`. A hash may map to multiple indexes (e.g. the
    /// same output spent under different headers across reorgs), so this returns one entry per index
    /// that still resolves to a row in `inputs_db`, in index order. An empty vector means no input was
    /// found.
    fn fetch_inputs_in_txn(
        &self,
        txn: &ConstTransaction<'_>,
        output_hash: &[u8],
    ) -> Result<Vec<InputMinedInfo>, ChainStorageError> {
        let mut inputs = Vec::new();
        for key in lmdb_get_single_or_vec::<_, Vec<u8>>(txn, &self.deleted_txo_hash_to_header_index, output_hash)? {
            if let Some(TransactionInputRowData {
                input: i,
                spent_height: height,
                header_hash,
                spent_timestamp,
                ..
            }) = lmdb_get::<_, TransactionInputRowData>(txn, &self.inputs_db, &key)?
            {
                inputs.push(InputMinedInfo {
                    input: i,
                    spent_height: height,
                    header_hash,
                    spent_timestamp,
                });
            }
        }
        Ok(inputs)
    }

    // Fetch mined info by PayRef (Payment Reference)
    fn fetch_mined_info_by_payref_in_txn(
        &self,
        txn: &ConstTransaction<'_>,
        payref: &FixedHash,
    ) -> Result<MinedInfo, ChainStorageError> {
        // If we find the output hash for the given PayRef, we can fetch the mined info
        if let Some(output_hash) = lmdb_get::<_, HashOutput>(txn, &self.payref_to_output_index, payref.as_slice())? {
            // A hash may be mined under multiple headers; the PayRef (= H(header_hash || output_hash))
            // identifies a single header, so return the entry whose output produces this PayRef.
            let mined_info = self
                .fetch_mined_info_by_output_hash_in_txn(txn, &output_hash)?
                .into_iter()
                .find(|info| {
                    info.output
                        .as_ref()
                        .is_some_and(|o| generate_payment_reference(&o.header_hash, &output_hash) == *payref)
                })
                .unwrap_or(MinedInfo {
                    input: None,
                    output: None,
                });

            return Ok(mined_info);
        }

        // If we don't find the output hash, we check if the PayRef index is rebuilt
        let MetadataValue::PayrefRebuildStatus(status) =
            lmdb_get::<_, MetadataValue>(txn, &self.metadata_db, &MetadataKey::PayrefRebuildStatus.as_u32())?
                .unwrap_or(MetadataValue::PayrefRebuildStatus(PayrefRebuildStatus::default()))
        else {
            return Ok(MinedInfo {
                input: None,
                output: None,
            });
        };
        if status.is_rebuilt {
            return Ok(MinedInfo {
                input: None,
                output: None,
            });
        }

        trace!(target: LOG_TARGET, "Payref index is not completed yet, current status: {status:?}");
        Err(ChainStorageError::PayRefIndexNotAvailable {
            current_height: status.last_rebuild_height.unwrap_or_default(),
            start_height: if let Some(metadata) = status.metadata_at_start {
                metadata.best_block_height()
            } else {
                0
            },
            target_height: self.fetch_chain_metadata()?.best_block_height(),
        })
    }

    /// Fetches every lifecycle of `output_hash`, ordered by height. An identical output can be mined again once it
    /// has been spent, so each input is paired with the latest instance mined at or before it, and each instance with
    /// at most one input. An input whose instance has been pruned is returned without an output.
    fn fetch_mined_info_by_output_hash_in_txn(
        &self,
        txn: &ConstTransaction<'_>,
        output_hash: &HashOutput,
    ) -> Result<Vec<MinedInfo>, ChainStorageError> {
        let mut outputs = self.fetch_outputs_in_txn(txn, output_hash.as_slice())?;
        outputs.sort_by_key(|o| o.mined_height);
        let mut inputs = self.fetch_inputs_in_txn(txn, output_hash.as_slice())?;
        inputs.sort_by_key(|i| i.spent_height);

        let mut results = outputs
            .into_iter()
            .map(|output| MinedInfo {
                input: None,
                output: Some(output),
            })
            .collect::<Vec<_>>();
        // Both lists are sorted, so `next` only moves forward: it is the first instance mined after the input.
        let mut unpaired = Vec::new();
        let mut next = 0usize;
        for input in inputs {
            while results
                .get(next)
                .and_then(|info| info.output.as_ref())
                .is_some_and(|o| o.mined_height <= input.spent_height)
            {
                next = next.saturating_add(1);
            }
            match next.checked_sub(1).and_then(|i| results.get_mut(i)) {
                Some(info) if info.input.is_none() => info.input = Some(input),
                _ => unpaired.push(MinedInfo {
                    input: Some(input),
                    output: None,
                }),
            }
        }
        results.extend(unpaired);
        results.sort_by_key(|info| match (&info.output, &info.input) {
            (Some(output), _) => output.mined_height,
            (None, Some(input)) => input.spent_height,
            (None, None) => 0,
        });

        Ok(results)
    }

    fn get_consensus_constants(&self, height: u64) -> &ConsensusConstants {
        self.consensus_manager.consensus_constants(height)
    }

    #[cfg(test)]
    pub(crate) fn create_write_txn(&self) -> WriteTransaction<'_> {
        self.write_transaction().expect("Failed to create write transaction")
    }

    /// Every stored key and value, by table name.
    #[cfg(test)]
    pub(crate) fn dump_tables_for_test(&self) -> Vec<(&'static str, Vec<TableRow>)> {
        let txn = self.read_transaction().unwrap();
        let access = txn.access();
        let mut tables = Vec::new();
        // `all_dbs` leaves out the burn commitment index
        let burn_commitment_index = [(LMDB_DB_BURN_COMMITMENT_INDEX, &self.burn_commitment_index)];
        for (name, db) in self.all_dbs().into_iter().chain(burn_commitment_index) {
            let mut cursor = txn.cursor(&**db).unwrap();
            let mut rows = Vec::new();
            while let Some((key, value)) = cursor.next::<[u8], [u8]>(&access).to_opt().unwrap() {
                rows.push((key.to_vec(), value.to_vec()));
            }
            tables.push((name, rows));
        }
        tables
    }

    /// Deletes an output row but leaves its index entries, as a damaged database would.
    #[cfg(test)]
    pub(crate) fn delete_output_row_for_test(&self, header_hash: &HashOutput, output_hash: &HashOutput) {
        let txn = self.create_write_txn();
        let key = OutputKey::new(header_hash, output_hash).unwrap();
        lmdb_delete(&txn, &self.utxos_db, &key.convert_to_comp_key(), LMDB_DB_UTXOS).unwrap();
        txn.commit().unwrap();
    }

    /// Stores a header and its accumulated data at the next header height without checking that it links to the
    /// header below, as a damaged database would.
    #[cfg(test)]
    pub(crate) fn insert_unlinked_header_for_test(&self, chain_header: &ChainHeader) {
        let txn = self.create_write_txn();
        let header = chain_header.header();
        match BlockVersion::try_from(header.version).unwrap() {
            BlockVersion::V0 | BlockVersion::V1 => {
                let row: LmdbRowBlockHeaderAccumulatedDataV1 = chain_header.accumulated_data().into();
                lmdb_insert_typed(&txn, &self.header_accumulated_data_db, &header.height, &row).unwrap();
            },
            BlockVersion::V2 => {
                let row: LmdbRowBlockHeaderAccumulatedDataV2 = chain_header.accumulated_data().into();
                lmdb_insert_typed(&txn, &self.header_accumulated_data_v2_db, &header.height, &row).unwrap();
            },
        }
        lmdb_insert(&txn, &self.headers_db, &header.height, header, "headers_db").unwrap();
        lmdb_insert(
            &txn,
            &self.block_hashes_db,
            header.hash().as_slice(),
            &header.height,
            "block_hashes_db",
        )
        .unwrap();
        lmdb_insert(
            &txn,
            &self.kernel_mmr_size_index,
            &header.kernel_mmr_size.to_be_bytes(),
            &header.height,
            "kernel_mmr_size_index",
        )
        .unwrap();
        txn.commit().unwrap();
    }

    /// Deletes the accumulated data row of a stored header, as a damaged database would.
    #[cfg(test)]
    pub(crate) fn delete_header_accumulated_data_for_test(&self, header: &BlockHeader) {
        let txn = self.create_write_txn();
        match BlockVersion::try_from(header.version).unwrap() {
            BlockVersion::V0 | BlockVersion::V1 => {
                lmdb_delete_typed(&txn, &self.header_accumulated_data_db, &header.height).unwrap();
            },
            BlockVersion::V2 => {
                lmdb_delete_typed(&txn, &self.header_accumulated_data_v2_db, &header.height).unwrap();
            },
        }
        txn.commit().unwrap();
    }

    /// Deletes the header row at `height` and nothing that belongs to it, as a damaged database would.
    #[cfg(test)]
    pub(crate) fn delete_header_row_for_test(&self, height: u64) {
        let txn = self.create_write_txn();
        lmdb_delete(&txn, &self.headers_db, &height, "headers_db").unwrap();
        txn.commit().unwrap();
    }

    /// Overwrites the accumulated data row of a stored header with bytes that do not decode.
    #[cfg(test)]
    pub(crate) fn write_undecodable_header_accumulated_data_for_test(&self, header: &BlockHeader) {
        let txn = self.create_write_txn();
        let db = match BlockVersion::try_from(header.version).unwrap() {
            BlockVersion::V0 | BlockVersion::V1 => &self.header_accumulated_data_db.db,
            BlockVersion::V2 => &self.header_accumulated_data_v2_db.db,
        };
        txn.access()
            .put(db, &header.height, &[0xffu8], lmdb_zero::put::Flags::empty())
            .unwrap();
        txn.commit().unwrap();
    }

    /// Overwrites the header row at `height` with bytes that do not decode.
    #[cfg(test)]
    pub(crate) fn write_undecodable_header_for_test(&self, height: u64) {
        let txn = self.create_write_txn();
        txn.access()
            .put(&self.headers_db, &height, &[0xffu8], lmdb_zero::put::Flags::empty())
            .unwrap();
        txn.commit().unwrap();
    }

    /// Overwrites the excess signature index row of a kernel with bytes that do not decode.
    #[cfg(test)]
    pub(crate) fn write_undecodable_kernel_index_for_test(&self, excess_sig: &CompressedSignature) {
        let txn = self.create_write_txn();
        let mut key = Vec::<u8>::new();
        key.extend(excess_sig.get_compressed_public_nonce().as_bytes());
        key.extend(excess_sig.get_signature().as_bytes());
        txn.access()
            .put(
                &self.kernel_excess_sig_index,
                key.as_slice(),
                &[0xffu8],
                lmdb_zero::put::Flags::empty(),
            )
            .unwrap();
        txn.commit().unwrap();
    }

    #[cfg(test)]
    pub(crate) fn create_lmdb_tree_writer<'a: 'b, 'b>(&self, txn: &'a WriteTransaction<'b>) -> LmdbTreeWriter<'a> {
        LmdbTreeWriter::new(
            txn,
            self.jmt_node_data.clone(),
            self.jmt_value_data.clone(),
            self.metadata_db.clone(),
        )
    }
}

/// The directory `create_recovery_lmdb_database` moves the existing store into, and the one `--rebuild-db` reads it
/// back from. It is inside the node's own database directory, so no other account can create it first.
pub fn recovery_lmdb_path<P: AsRef<Path>>(path: P) -> PathBuf {
    path.as_ref().join("temp_recovery")
}

pub fn create_recovery_lmdb_database<P: AsRef<Path>>(path: P) -> Result<(), ChainStorageError> {
    let new_path = recovery_lmdb_path(&path);
    let _result = fs::create_dir_all(&new_path);

    let data_file = path.as_ref().join("data.mdb");

    let new_data_file = new_path.join("data.mdb");

    // A store already here was left by a rebuild that did not finish, and the store in `path` is then only as far as
    // that rebuild got. Moving it over the left-over one would throw away the only complete copy. A rebuild killed
    // while it compacted the store leaves it as `data.mdb.bak`, with or without the compacted copy in `.compact_tmp`.
    if let Some(left_over) = ["data.mdb", "data.mdb.bak", ".compact_tmp"]
        .iter()
        .map(|name| new_path.join(name))
        .find(|left_over| left_over.exists())
    {
        return Err(ChainStorageError::CriticalError(format!(
            "{} was left by a rebuild that did not finish and may be the only complete copy of the chain. Move the \
             store in it back to {} to rebuild from it, or delete it to rebuild from the current store",
            left_over.display(),
            data_file.display()
        )));
    }

    fs::rename(data_file, new_data_file)
        .map_err(|err| ChainStorageError::CriticalError(format!("Could not copy LMDB store:{err}")))?;
    Ok(())
}

fn acquire_exclusive_file_lock(db_path: &Path) -> Result<File, ChainStorageError> {
    let lock_file_path = db_path.join(".chain_storage_file.lock");

    let file = File::create(lock_file_path)?;
    // Attempt to acquire exclusive OS level Write Lock
    if let Err(e) = file.try_lock_exclusive() {
        error!(
            target: LOG_TARGET,
            "Could not acquire exclusive write lock on database lock file: {e:?}"
        );
        return Err(ChainStorageError::CannotAcquireFileLock);
    }

    Ok(file)
}

impl BlockchainBackend for LMDBDatabase {
    fn create_smt_reader(&self) -> Result<(OwnedLmdbTreeReader<'_>, u64), ChainStorageError> {
        let read_tx = self.read_transaction()?;
        let k = MetadataKey::JMTVersion;
        let val = match lmdb_get(&read_tx, &self.metadata_db, &k.as_u32())? {
            Some(MetadataValue::JMTVersion(v)) => v,
            _ => 0u64,
        };
        let smt_reader = OwnedLmdbTreeReader::new(read_tx, self.jmt_node_data.clone(), self.jmt_value_data.clone());

        Ok((smt_reader, val))
    }

    fn write(&mut self, txn: DbTransaction) -> Result<(), ChainStorageError> {
        let tip_repairs = std::mem::take(self.orphan_tip_repairs.get_mut().unwrap_or_else(|e| e.into_inner()));
        if !tip_repairs.is_empty() {
            // Best effort: a tip that is still broken is found again by the next read
            if let Err(e) = self
                .orphan_chain_tip_repairs(&tip_repairs)
                .and_then(|repairs| self.write(repairs))
            {
                warn!(target: LOG_TARGET, "Failed to repair orphan chain tips: {e}");
            }
        }
        if txn.operations().is_empty() {
            return Ok(());
        }

        // Ensure there will be enough space in the database to apply the whole transaction (and, for a
        // block, replace the SMT) before it is attempted; this is more efficient than relying on an error
        // if the LMDB environment map size was reached mid-write, with cleanup, resize and re-try
        // afterwards. Sizing from the estimated transaction bytes plus a fixed margin lets large writes -
        // block bodies as well as bulk output/kernel batches from blockchain/horizon sync, which carry no
        // block-insert operation - grow the map in a single resize instead of resize-and-replaying the
        // whole transaction several times.
        let estimated_txn_bytes = txn.estimated_serialized_size();
        let headroom = estimated_txn_bytes.saturating_add(TXN_RESIZE_SAFETY_MARGIN_BYTES);
        let (mapsize, size_used_bytes, size_left_bytes) = LMDBStore::get_stats(&self.env)?;
        trace!(
            target: LOG_TARGET,
            "[apply_db_transaction] {} operation(s), mapsize: {} MB, used: {} MB, remaining: {} MB, estimated txn: {} \
             MB, headroom: {} MB",
            txn.operations().len(),
            mapsize / BYTES_PER_MB,
            size_used_bytes / BYTES_PER_MB,
            size_left_bytes / BYTES_PER_MB,
            estimated_txn_bytes / BYTES_PER_MB,
            headroom / BYTES_PER_MB
        );
        unsafe {
            LMDBStore::resize_if_required(&self.env, &self.env_config, Some(headroom))?;
        }

        let mark = Instant::now();
        // Resize this many times before assuming something is not right (up to 1 GB)
        let max_resizes = 1024usize
            .saturating_mul(BYTES_PER_MB)
            .checked_div(self.env_config.grow_size_bytes())
            .unwrap_or(1)
            .max(1);
        for i in 0..max_resizes {
            let num_operations = txn.operations().len();
            match self.apply_db_transaction(&txn) {
                Ok(_) => {
                    trace!(
                        target: LOG_TARGET,
                        "Database completed {} operation(s) in {:.0?}",
                        num_operations,
                        mark.elapsed()
                    );

                    return Ok(());
                },
                Err(ChainStorageError::DbResizeRequired(size_that_could_not_be_written)) => {
                    info!(
                        target: LOG_TARGET,
                        "Database resize required (resized {} time(s) in this transaction)",
                        i.saturating_add(1)
                    );
                    // SAFETY: This depends on the thread safety of the caller. Technically, `write` is unsafe too
                    // however we happen to know that `LmdbDatabase` is wrapped in an exclusive write lock in
                    // BlockchainDatabase, so we know there are no other threads taking out LMDB transactions when this
                    // is called.
                    unsafe {
                        LMDBStore::resize(&self.env, &self.env_config, size_that_could_not_be_written)?;
                    }
                },
                Err(ChainStorageError::JellyfishMerkleTreeError(jmt_err)) => {
                    match jmt_err.downcast_ref::<ChainStorageError>() {
                        Some(ChainStorageError::DbResizeRequired(size_that_could_not_be_written)) => {
                            info!(
                                target: LOG_TARGET,
                                "Database resize required (resized {} time(s) in this transaction)",
                                i.saturating_add(1)
                            );
                            // SAFETY: This depends on the thread safety of the caller. Technically, `write` is unsafe
                            // too however we happen to know that `LmdbDatabase` is wrapped
                            // in an exclusive write lock in BlockchainDatabase, so we know
                            // there are no other threads taking out LMDB transactions when this
                            // is called.
                            unsafe {
                                LMDBStore::resize(&self.env, &self.env_config, *size_that_could_not_be_written)?;
                            }
                        },
                        _ => {
                            error!(target: LOG_TARGET, "Failed to apply DB transaction: {jmt_err:?}");
                            return Err(ChainStorageError::JellyfishMerkleTreeError(jmt_err));
                        },
                    }
                },
                Err(e) => {
                    error!(target: LOG_TARGET, "Failed to apply DB transaction: {e:?}");
                    return Err(e);
                },
            }
        }

        Err(ChainStorageError::DbTransactionTooLarge(txn.operations().len()))
    }

    fn fetch(&self, key: &DbKey) -> Result<Option<DbValue>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let res = match key {
            DbKey::HeaderHeight(k) => {
                let val: Option<BlockHeader> = lmdb_get(&txn, &self.headers_db, k)?;
                val.map(|val| DbValue::HeaderHeight(Box::new(val)))
            },
            DbKey::HeaderHash(hash) => {
                let k: Option<u64> = self.fetch_height_from_hash(&txn, hash)?;
                match k {
                    Some(k) => {
                        trace!(
                            target: LOG_TARGET,
                            "Header with hash:{} found at height:{}",
                            hash.to_hex(),
                            k
                        );
                        let val: Option<BlockHeader> = lmdb_get(&txn, &self.headers_db, &k)?;
                        val.map(|val| DbValue::HeaderHash(Box::new(val)))
                    },
                    None => {
                        trace!(
                            target: LOG_TARGET,
                            "Header with hash:{} not found in block_hashes_db",
                            hash.to_hex()
                        );
                        None
                    },
                }
            },
            DbKey::OrphanBlock(k) => self
                .fetch_orphan(&txn, k)?
                .map(|val| DbValue::OrphanBlock(Box::new(val))),
        };
        Ok(res)
    }

    fn contains(&self, key: &DbKey) -> Result<bool, ChainStorageError> {
        let txn = self.read_transaction()?;
        let tip_height = self.fetch_chain_metadata()?.best_block_height();
        Ok(match key {
            DbKey::HeaderHeight(k) => {
                let exist = lmdb_exists(&txn, &self.headers_db, k)?;
                exist & (tip_height >= *k)
            },
            DbKey::HeaderHash(h) => {
                let height: u64 = match lmdb_get(&txn, &self.block_hashes_db, h.deref())? {
                    Some(height) => height,
                    None => return Ok(false),
                };
                height <= tip_height
            },
            DbKey::OrphanBlock(k) => lmdb_exists(&txn, &self.orphans_db, k.deref())?,
        })
    }

    fn fetch_chain_header_by_height(&self, height: u64) -> Result<ChainHeader, ChainStorageError> {
        let txn = self.read_transaction()?;

        let header: BlockHeader =
            lmdb_get(&txn, &self.headers_db, &height)?.ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "BlockHeader",
                field: "height",
                value: height.to_string(),
            })?;

        let accum_data = self
            .fetch_header_accumulated_data_by_height(&txn, height, header.version)?
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "BlockHeaderAccumulatedData",
                field: "height",
                value: height.to_string(),
            })?;

        let height = header.height;
        let chain_header = ChainHeader::try_construct(header, accum_data).ok_or_else(|| {
            ChainStorageError::DataInconsistencyDetected {
                function: "fetch_chain_header_by_height",
                details: format!("Mismatch in accumulated data at height #{height}"),
            }
        })?;

        Ok(chain_header)
    }

    fn fetch_header_accumulated_data(
        &self,
        hash: &HashOutput,
    ) -> Result<Option<BlockHeaderAccumulatedData>, ChainStorageError> {
        let txn = self.read_transaction()?;
        if let Some(height) = self.fetch_height_from_hash(&txn, hash)? {
            if let Some(header) = lmdb_get::<_, BlockHeader>(&txn, &self.headers_db, &height)? {
                self.fetch_header_accumulated_data_by_height(&txn, header.height, header.version)
            } else {
                Ok(None)
            }
        } else {
            Ok(None)
        }
    }

    fn fetch_chain_header_in_all_chains(&self, hash: &HashOutput) -> Result<ChainHeader, ChainStorageError> {
        let txn = self.read_transaction()?;

        let height: Option<u64> = self.fetch_height_from_hash(&txn, hash)?;
        if let Some(h) = height {
            let chain_header = self.fetch_chain_header_by_height(h)?;
            return Ok(chain_header);
        }

        // A stored orphan is a bincode `Block`, whose header comes first, so the header is decoded on its own and the
        // body is never read
        if let Some(header) = lmdb_get::<_, BlockHeader>(&txn, &self.orphans_db, hash.deref())? {
            let orphan_accum = self
                .fetch_orphan_header_accumulated_data(&txn, header.version, hash.deref())?
                .ok_or_else(|| ChainStorageError::ValueNotFound {
                    entity: "orphan header accumulated data",
                    field: "hash",
                    value: hash.to_hex(),
                })?;
            let chain_header = ChainHeader::try_construct(header, orphan_accum).ok_or_else(|| {
                ChainStorageError::DataInconsistencyDetected {
                    function: "fetch_chain_header_in_all_chains",
                    details: format!("accumulated data mismatch for orphan header {}", hash.to_hex()),
                }
            })?;
            return Ok(chain_header);
        }

        Err(ChainStorageError::ValueNotFound {
            entity: "chain header (in chain_header_in_all_chains)",
            field: "hash",
            value: hash.to_hex(),
        })
    }

    fn fetch_header_containing_kernel_mmr(&self, mmr_position: u64) -> Result<ChainHeader, ChainStorageError> {
        let txn = self.read_transaction()?;
        // LMDB returns the height at the position, so we have to offset the position by 1 so that the mmr_position arg
        // is an index starting from 0
        let mmr_position = mmr_position.saturating_add(1);

        let height = lmdb_first_after::<_, u64>(&txn, &self.kernel_mmr_size_index, &mmr_position.to_be_bytes())?
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "kernel_mmr_size_index",
                field: "mmr_position",
                value: mmr_position.to_string(),
            })?;

        let header: BlockHeader =
            lmdb_get(&txn, &self.headers_db, &height)?.ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "BlockHeader",
                field: "height",
                value: height.to_string(),
            })?;

        let accum_data = self
            .fetch_header_accumulated_data_by_height(&txn, height, header.version)?
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "BlockHeaderAccumulatedData",
                field: "height",
                value: height.to_string(),
            })?;

        let chain_header = ChainHeader::try_construct(header, accum_data).ok_or_else(|| {
            ChainStorageError::DataInconsistencyDetected {
                function: "fetch_header_containing_kernel_mmr",
                details: format!("Accumulated data mismatch at height #{height}"),
            }
        })?;
        Ok(chain_header)
    }

    fn is_empty(&self) -> Result<bool, ChainStorageError> {
        let txn = self.read_transaction()?;
        Ok(lmdb_len(&txn, &self.headers_db)? == 0)
    }

    fn fetch_genesis_block(&self) -> ChainBlock {
        self.consensus_manager.get_genesis_block()
    }

    fn fetch_block_accumulated_data(
        &self,
        header_hash: &HashOutput,
    ) -> Result<Option<BlockAccumulatedData>, ChainStorageError> {
        let txn = self.read_transaction()?;
        if let Some(height) = self.fetch_height_from_hash(&txn, header_hash)? {
            self.fetch_block_accumulated_data(&txn, height)
        } else {
            Ok(None)
        }
    }

    fn fetch_block_accumulated_data_by_height(
        &self,
        height: u64,
    ) -> Result<Option<BlockAccumulatedData>, ChainStorageError> {
        let txn = self.read_transaction()?;
        self.fetch_block_accumulated_data(&txn, height)
    }

    fn fetch_kernels_in_block(&self, header_hash: &HashOutput) -> Result<Vec<TransactionKernel>, ChainStorageError> {
        let txn = self.read_transaction()?;
        Ok(lmdb_fetch_matching_after(&txn, &self.kernels_db, header_hash.deref())?
            .into_iter()
            .map(|(_, f): (Vec<u8>, TransactionKernelRowData)| f.kernel)
            .collect())
    }

    fn fetch_bad_blocks(&self) -> Result<Vec<BadBlock>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let bad_blocks: Vec<(FixedHash, (u64, String))> = lmdb_filter_map_values(&txn, &self.bad_blocks, Some)?;
        Ok(bad_blocks
            .iter()
            .map(|(hash, (height, reason))| BadBlock {
                hash: *hash,
                height: *height,
                reason: reason.clone(),
            })
            .collect())
    }

    fn clear_all_bad_blocks(&mut self) -> Result<(), ChainStorageError> {
        let write_txn = self.write_transaction()?;
        lmdb_clear(&write_txn, &self.bad_blocks)?;
        write_txn.commit()?;
        Ok(())
    }

    fn fetch_kernel_by_excess_sig(
        &self,
        excess_sig: &CompressedSignature,
    ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let mut key = Vec::<u8>::new();
        key.extend(excess_sig.get_compressed_public_nonce().as_bytes());
        key.extend(excess_sig.get_signature().as_bytes());
        if let Some((header_hash, mmr_position, hash)) =
            lmdb_get::<_, (HashOutput, u64, HashOutput)>(&txn, &self.kernel_excess_sig_index, key.as_slice())?
        {
            let key = KernelKey::try_from_parts(&[
                header_hash.as_slice(),
                mmr_position.to_be_bytes().as_slice(),
                hash.as_slice(),
            ])?;
            Ok(lmdb_get(&txn, &self.kernels_db, &key)?
                .map(|kernel: TransactionKernelRowData| (kernel.kernel, header_hash)))
        } else {
            Ok(None)
        }
    }

    fn fetch_kernel_by_excess(
        &self,
        excess: &CompressedCommitment,
    ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError> {
        let txn = self.read_transaction()?;
        if let Some((header_hash, mmr_position, hash)) =
            lmdb_get::<_, (HashOutput, u64, HashOutput)>(&txn, &self.kernel_excess_index, excess.as_bytes())?
        {
            let key = KernelKey::try_from_parts(&[
                header_hash.as_slice(),
                mmr_position.to_be_bytes().as_slice(),
                hash.as_slice(),
            ])?;
            Ok(lmdb_get(&txn, &self.kernels_db, &key)?
                .map(|kernel: TransactionKernelRowData| (kernel.kernel, header_hash)))
        } else {
            Ok(None)
        }
    }

    fn fetch_kernel_by_burn_commitment(
        &self,
        burn_commitment: &CompressedCommitment,
    ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError> {
        let txn = self.read_transaction()?;
        if let Some((header_hash, mmr_position, hash)) =
            lmdb_get::<_, (HashOutput, u64, HashOutput)>(&txn, &self.burn_commitment_index, burn_commitment.as_bytes())?
        {
            let key = KernelKey::try_from_parts(&[
                header_hash.as_slice(),
                mmr_position.to_be_bytes().as_slice(),
                hash.as_slice(),
            ])?;
            Ok(lmdb_get(&txn, &self.kernels_db, &key)?
                .map(|kernel: TransactionKernelRowData| (kernel.kernel, header_hash)))
        } else {
            Ok(None)
        }
    }

    fn fetch_outputs_in_block_with_spend_state(
        &self,
        header_hash: &HashOutput,
        spend_status_at_header: Option<&HashOutput>,
    ) -> Result<Vec<(TransactionOutput, bool)>, ChainStorageError> {
        let txn = self.read_transaction()?;

        let rows = lmdb_fetch_matching_after::<TransactionOutputRowData>(&txn, &self.utxos_db, header_hash.deref())?;
        let mut outputs = Vec::with_capacity(rows.len());
        if let Some(status_header_hash) = spend_status_at_header {
            let header_height =
                self.fetch_height_from_hash(&txn, status_header_hash)?
                    .ok_or(ChainStorageError::ValueNotFound {
                        entity: "Header",
                        field: "hash",
                        value: status_header_hash.to_hex(),
                    })?;
            for (_, row) in rows {
                // Only the spend of the instance mined in this block counts, not that of an earlier or later one.
                let hash = row.output.hash();
                let inputs = self.fetch_inputs_in_txn(&txn, hash.as_slice())?;
                let spent = if inputs.is_empty() {
                    false
                } else if lmdb_get_single_or_vec::<_, Vec<u8>>(&txn, &self.txos_hash_to_index_db, hash.as_slice())?
                    .len() <=
                    1
                {
                    // With a single instance, it is paired with the first spend at or after it was mined.
                    inputs
                        .iter()
                        .any(|i| i.spent_height >= row.mined_height && i.spent_height <= header_height)
                } else {
                    self.fetch_mined_info_by_output_hash_in_txn(&txn, &hash)?
                        .into_iter()
                        .any(|info| {
                            info.output.as_ref().is_some_and(|o| o.header_hash == *header_hash) &&
                                info.input.as_ref().is_some_and(|i| i.spent_height <= header_height)
                        })
                };
                outputs.push((row.output, spent));
            }
        } else {
            outputs.extend(rows.into_iter().map(|(_, row)| (row.output, false)));
        }

        Ok(outputs)
    }

    fn fetch_outputs(&self, output_hash: &HashOutput) -> Result<Vec<OutputMinedInfo>, ChainStorageError> {
        let txn = self.read_transaction()?;
        self.fetch_outputs_in_txn(&txn, output_hash.as_slice())
    }

    fn contains_output_hash(&self, output_hash: &HashOutput) -> Result<bool, ChainStorageError> {
        let txn = self.read_transaction()?;
        // As `fetch_outputs_in_txn`: an index key counts only if its row still exists
        for key in lmdb_get_single_or_vec::<_, Vec<u8>>(&txn, &self.txos_hash_to_index_db, output_hash.as_slice())? {
            if lmdb_exists(&txn, &self.utxos_db, &key)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn fetch_inputs(&self, output_hash: &HashOutput) -> Result<Vec<InputMinedInfo>, ChainStorageError> {
        let txn = self.read_transaction()?;
        self.fetch_inputs_in_txn(&txn, output_hash.as_slice())
    }

    fn fetch_unspent_output_hash_by_commitment(
        &self,
        commitment: &CompressedCommitment,
    ) -> Result<Option<HashOutput>, ChainStorageError> {
        let txn = self.read_transaction()?;
        lmdb_get::<_, HashOutput>(&txn, &self.utxo_commitment_index, commitment.as_bytes())
    }

    fn fetch_mined_info_by_payref(&self, payref: &FixedHash) -> Result<MinedInfo, ChainStorageError> {
        let txn = self.read_transaction()?;
        self.fetch_mined_info_by_payref_in_txn(&txn, payref)
    }

    fn fetch_mined_info_by_output_hash(&self, output_hash: &HashOutput) -> Result<Vec<MinedInfo>, ChainStorageError> {
        let txn = self.read_transaction()?;
        self.fetch_mined_info_by_output_hash_in_txn(&txn, output_hash)
    }

    fn fetch_outputs_in_block(&self, header_hash: &HashOutput) -> Result<Vec<TransactionOutput>, ChainStorageError> {
        let txn = self.read_transaction()?;
        lmdb_fetch_matching_after(&txn, &self.utxos_db, header_hash.as_slice()).map(|rows| {
            rows.into_iter()
                .map(|(_, row): (Vec<u8>, TransactionOutputRowData)| row.output)
                .collect()
        })
    }

    fn fetch_inputs_in_block(&self, header_hash: &HashOutput) -> Result<Vec<TransactionInput>, ChainStorageError> {
        let txn = self.read_transaction()?;
        Ok(
            lmdb_fetch_matching_after(&txn, &self.inputs_db, header_hash.as_slice())?
                .into_iter()
                .map(|(_, f): (_, TransactionInputRowData)| f.input)
                .collect(),
        )
    }

    fn fetch_mmr_size(&self, tree: MmrTree) -> Result<u64, ChainStorageError> {
        let txn = self.read_transaction()?;
        match tree {
            MmrTree::Kernel => Ok(lmdb_len(&txn, &self.kernels_db)? as u64),
        }
    }

    /// Returns the number of blocks in the block orphan pool.
    fn orphan_count(&self) -> Result<usize, ChainStorageError> {
        let txn = self.read_transaction()?;
        let count = lmdb_len(&txn, &self.orphans_db)?;
        trace!(target: LOG_TARGET, "Get orphan count ...({count})");
        Ok(count)
    }

    /// Finds and returns the last stored header.
    fn fetch_last_header(&self) -> Result<BlockHeader, ChainStorageError> {
        let txn = self.read_transaction()?;
        self.fetch_last_header_in_txn(&txn)?.ok_or_else(|| {
            ChainStorageError::InvalidOperation("Cannot fetch last header because database is empty".to_string())
        })
    }

    /// Finds and returns the last stored header.
    fn fetch_last_chain_header(&self) -> Result<ChainHeader, ChainStorageError> {
        let txn = self.read_transaction()?;
        let header = self.fetch_last_header_in_txn(&txn)?.ok_or_else(|| {
            ChainStorageError::InvalidOperation("Cannot fetch last header because database is empty".to_string())
        })?;
        let height = header.height;
        let accumulated_data = self
            .fetch_header_accumulated_data_by_height(&txn, height, header.version)?
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "BlockHeaderAccumulatedData",
                field: "height",
                value: height.to_string(),
            })?;

        let chain_header = ChainHeader::try_construct(header, accumulated_data).ok_or_else(|| {
            ChainStorageError::DataInconsistencyDetected {
                function: "fetch_tip_header",
                details: format!("Accumulated data mismatch at height #{height}"),
            }
        })?;

        Ok(chain_header)
    }

    fn fetch_tip_header(&self) -> Result<ChainHeader, ChainStorageError> {
        let txn = self.read_transaction()?;

        let metadata = self.fetch_chain_metadata()?;
        let height = metadata.best_block_height();
        let header: BlockHeader =
            lmdb_get(&txn, &self.headers_db, &height)?.ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "Header",
                field: "height",
                value: height.to_string(),
            })?;
        let accumulated_data = self
            .fetch_header_accumulated_data_by_height(&txn, metadata.best_block_height(), header.version)?
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "BlockHeaderAccumulatedData",
                field: "height",
                value: height.to_string(),
            })?;
        let chain_header = ChainHeader::try_construct(header, accumulated_data).ok_or_else(|| {
            ChainStorageError::DataInconsistencyDetected {
                function: "fetch_tip_header",
                details: format!("Accumulated data mismatch at height #{height}"),
            }
        })?;
        Ok(chain_header)
    }

    // Returns the metadata of the chain.
    fn fetch_chain_metadata(&self) -> Result<ChainMetadata, ChainStorageError> {
        let txn = self.read_transaction()?;
        let metadata = fetch_metadata(&txn, &self.metadata_db)?;
        Ok(metadata)
    }

    // Returns the payref rebuild status.
    fn fetch_payref_rebuild_status(&self) -> Result<PayrefRebuildStatus, ChainStorageError> {
        let txn = self.read_transaction()?;

        let val: Option<MetadataValue> = lmdb_get(&txn, &self.metadata_db, &MetadataKey::PayrefRebuildStatus.as_u32())?;
        match val {
            Some(MetadataValue::PayrefRebuildStatus(status)) => Ok(status),
            _ => Ok(PayrefRebuildStatus::default()),
        }
    }

    // Returns the accumulated data rebuild status.
    fn fetch_accumulated_data_rebuild_status(&self) -> Result<AccumulatedDataRebuildStatus, ChainStorageError> {
        let txn = self.read_transaction()?;

        let val: Option<MetadataValue> = lmdb_get(
            &txn,
            &self.metadata_db,
            &MetadataKey::AccumulatedDataRebuildStatus.as_u32(),
        )?;
        match val {
            Some(MetadataValue::AccumulatedDataRebuildStatus(status)) => Ok(status),
            _ => Ok(AccumulatedDataRebuildStatus::default()),
        }
    }

    fn set_accumulated_data_rebuild_status(
        &self,
        status: AccumulatedDataRebuildStatus,
    ) -> Result<(), ChainStorageError> {
        let write_txn = self.write_transaction()?;
        lmdb_replace(
            &write_txn,
            &self.metadata_db,
            &MetadataKey::AccumulatedDataRebuildStatus.as_u32(),
            &MetadataValue::AccumulatedDataRebuildStatus(status),
            None,
        )?;
        write_txn.commit()?;
        Ok(())
    }

    // Returns the burn commitment index rebuild status.
    fn fetch_burn_commitment_rebuild_status(&self) -> Result<BurnCommitmentRebuildStatus, ChainStorageError> {
        let txn = self.read_transaction()?;

        let val: Option<MetadataValue> = lmdb_get(
            &txn,
            &self.metadata_db,
            &MetadataKey::BurnCommitmentRebuildStatus.as_u32(),
        )?;
        match val {
            Some(MetadataValue::BurnCommitmentRebuildStatus(status)) => Ok(status),
            _ => Ok(BurnCommitmentRebuildStatus::default()),
        }
    }

    // Updates the stored blockchain consistency check status, maintaining currently active values where applicable, or
    // creating a default set if it does not exist yet.
    fn update_accumulated_data_check_status(
        &self,
        request: BlockchainCheckRequest,
    ) -> Result<BlockchainCheckStatus, ChainStorageError> {
        let write_txn = self.write_transaction()?;
        update_blockchain_check_status_inner(write_txn, request, DbCheckType::AccumulatedData, &self.metadata_db)
    }

    // Updates the stored accumulated data check status, maintaining currently active values where applicable, or
    // creating a default set if it does not exist yet.
    fn update_blockchain_consistency_check_status(
        &self,
        request: BlockchainCheckRequest,
    ) -> Result<BlockchainCheckStatus, ChainStorageError> {
        let write_txn = self.write_transaction()?;
        update_blockchain_check_status_inner(write_txn, request, DbCheckType::ChainConsistency, &self.metadata_db)
    }

    // Returns the blockchain consistency check status.
    fn fetch_accumulated_data_check_status(&self) -> Result<Option<BlockchainCheckStatus>, ChainStorageError> {
        let txn = self.read_transaction()?;
        fetch_blockchain_check_status_inner(&txn, &self.metadata_db, DbCheckType::AccumulatedData)
    }

    // Returns the accumulated data check status.
    fn fetch_blockchain_consistency_check_status(&self) -> Result<Option<BlockchainCheckStatus>, ChainStorageError> {
        let txn = self.read_transaction()?;
        fetch_blockchain_check_status_inner(&txn, &self.metadata_db, DbCheckType::ChainConsistency)
    }

    // Builds the payref indexes for a given block height, with stats.
    fn build_payref_indexes_for_height(
        &self,
        height: u64,
        metadata_at_start: ChainMetadata,
        initialize_stats: Option<u64>,
        finalize: bool,
    ) -> Result<PayrefRebuildStatus, ChainStorageError> {
        unsafe {
            LMDBStore::resize_if_required(&self.env, &self.env_config, None)?;
        }
        let write_txn = self.write_transaction()?;
        let best_block_height = self.fetch_chain_metadata()?.best_block_height();
        if height > best_block_height {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Cannot build payref indexes for height {height} which is greater than the current best block height \
                 {best_block_height}"
            )));
        }

        if let Some(height) = initialize_stats {
            self.set_stats_total_height(height);
        }

        // Get all outputs for this block
        let binding = self.fetch_chain_header_by_height(height)?;
        let header = binding.header();
        let block_hash = header.hash();
        let output_data: Vec<(Vec<u8>, TransactionOutputRowData)> =
            lmdb_fetch_matching_after(&write_txn, &self.utxos_db, block_hash.as_slice())?;

        // Update the payref index for each output
        for (_, output) in &output_data {
            self.update_payref(&write_txn, &block_hash, &output.hash)?;
        }

        // Update the status in the metadata database
        let status = PayrefRebuildStatus {
            is_rebuilt: finalize || height == best_block_height,
            last_rebuild_height: Some(height),
            metadata_at_start: Some(metadata_at_start.clone()),
        };
        lmdb_replace(
            &write_txn,
            &self.metadata_db,
            &MetadataKey::PayrefRebuildStatus.as_u32(),
            &MetadataValue::PayrefRebuildStatus(status.clone()),
            None,
        )?;

        if height.is_multiple_of(50) {
            self.update_stats_progress(height);
        }

        write_txn.commit()?;

        Ok(status)
    }

    // Builds the burn commitment index entries for all burn kernels in the block at the given height, and persists the
    // rebuild status. Mirrors `build_payref_indexes_for_height` but keyed on kernels rather than outputs.
    fn build_burn_commitment_index_for_height(
        &self,
        height: u64,
        finalize: bool,
    ) -> Result<BurnCommitmentRebuildStatus, ChainStorageError> {
        unsafe {
            LMDBStore::resize_if_required(&self.env, &self.env_config, None)?;
        }
        let write_txn = self.write_transaction()?;
        let best_block_height = self.fetch_chain_metadata()?.best_block_height();
        if height > best_block_height {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Cannot build burn commitment index for height {height} which is greater than the current best block \
                 height {best_block_height}"
            )));
        }

        // Fetch the kernel rows for this block (the row carries the mmr_position needed for the index value).
        let binding = self.fetch_chain_header_by_height(height)?;
        let block_hash = binding.header().hash();
        let kernels: Vec<(Vec<u8>, TransactionKernelRowData)> =
            lmdb_fetch_matching_after(&write_txn, &self.kernels_db, block_hash.as_slice())?;

        for (_, row) in &kernels {
            // Mirror the live insert predicate: only burn kernels are indexed.
            if row.kernel.is_burned() &&
                let Some(burn_commitment) = row.kernel.burn_commitment.as_ref()
            {
                lmdb_replace(
                    &write_txn,
                    &self.burn_commitment_index,
                    burn_commitment.as_bytes(),
                    &(row.header_hash, row.mmr_position, row.hash),
                    None,
                )?;
            }
        }

        let status = BurnCommitmentRebuildStatus {
            is_rebuilt: finalize || height == best_block_height,
            last_rebuild_height: Some(height),
        };
        lmdb_replace(
            &write_txn,
            &self.metadata_db,
            &MetadataKey::BurnCommitmentRebuildStatus.as_u32(),
            &MetadataValue::BurnCommitmentRebuildStatus(status.clone()),
            None,
        )?;

        write_txn.commit()?;

        Ok(status)
    }

    fn update_accumulated_difficulty(
        &self,
        height: u64,
        header_accumulated_data: BlockHeaderAccumulatedData,
        last_chain_header: ChainHeader,
        update_meta_data_db: bool,
    ) -> Result<AccumulatedDataRebuildStatus, ChainStorageError> {
        let write_txn = self.write_transaction()?;
        let header = self.fetch_chain_header_by_height(height)?;
        let block_version =
            BlockVersion::from_u16(header.header().version).ok_or_else(|| ChainStorageError::InvalidArguments {
                message: format!("Invalid block version: {}", header.header().version),
                func: "update_accumulated_difficulty",
                arg: "block_version",
            })?;

        match block_version {
            BlockVersion::V0 | BlockVersion::V1 => {
                lmdb_replace(
                    &write_txn,
                    &self.header_accumulated_data_db.db,
                    &height,
                    &LmdbRowBlockHeaderAccumulatedDataV1::from(&header_accumulated_data),
                    None,
                )?;
            },
            BlockVersion::V2 => {
                lmdb_replace(
                    &write_txn,
                    &self.header_accumulated_data_v2_db.db,
                    &height,
                    &LmdbRowBlockHeaderAccumulatedDataV2::from(&header_accumulated_data),
                    None,
                )?;
            },
        }

        // Update the status in the metadata database
        let status = AccumulatedDataRebuildStatus {
            is_rebuilt: height == last_chain_header.height(),
            last_rebuild_height: Some(height),
        };
        if update_meta_data_db {
            lmdb_replace(
                &write_txn,
                &self.metadata_db,
                &MetadataKey::AccumulatedDataRebuildStatus.as_u32(),
                &MetadataValue::AccumulatedDataRebuildStatus(status.clone()),
                None,
            )?;
        }

        write_txn.commit()?;

        Ok(status)
    }

    fn utxo_count(&self) -> Result<usize, ChainStorageError> {
        let txn = self.read_transaction()?;
        lmdb_len(&txn, &self.utxo_commitment_index)
    }

    fn kernel_count(&self) -> Result<usize, ChainStorageError> {
        let txn = self.read_transaction()?;
        lmdb_len(&txn, &self.kernels_db)
    }

    fn fetch_orphan_chain_tip_by_hash(&self, hash: &HashOutput) -> Result<Option<ChainHeader>, ChainStorageError> {
        trace!(target: LOG_TARGET, "Call to fetch_orphan_chain_tips()");
        let txn = self.read_transaction()?;
        if !lmdb_exists(&txn, &self.orphan_chain_tips_db, hash.as_slice())? {
            return Ok(None);
        }

        // A tip whose orphan or accumulated data is gone is no tip, and is dropped by the next write
        let Some(orphan) = lmdb_get::<_, Block>(&txn, &self.orphans_db, hash.as_slice())? else {
            self.queue_orphan_tip_repair(*hash);
            return Ok(None);
        };
        let Some(accumulated_data) =
            self.fetch_orphan_header_accumulated_data(&txn, orphan.header.version, hash.as_slice())?
        else {
            self.queue_orphan_tip_repair(*hash);
            return Ok(None);
        };

        let height = orphan.header.height;
        let chain_header = ChainHeader::try_construct(orphan.header, accumulated_data).ok_or_else(|| {
            ChainStorageError::DataInconsistencyDetected {
                function: "fetch_orphan_chain_tip_by_hash",
                details: format!("Accumulated data mismatch at height #{height}"),
            }
        })?;
        Ok(Some(chain_header))
    }

    fn fetch_strongest_orphan_chain_tips(&self) -> Result<Vec<ChainHeader>, ChainStorageError> {
        trace!(target: LOG_TARGET, "Call to fetch_strongest_orphan_chain_tips() ...");
        let timer = Instant::now();
        let txn = self.read_transaction()?;
        let mut tips: Vec<ChainTipData> = lmdb_filter_map_values(&txn, &self.orphan_chain_tips_db, Some)?;
        // Strongest first. A tip whose orphan or accumulated data is gone is skipped, and the next strongest are
        // returned if all of the strongest are; a tip indexed with other work than its own is returned with its own.
        // Either is repaired by the next write.
        tips.sort_by_key(|tip| Reverse(tip.total_accumulated_difficulty));
        let mut chain_tips = Vec::new();
        let mut strongest = None;
        for chain_tip in &tips {
            if strongest.is_some_and(|strongest| chain_tip.total_accumulated_difficulty < strongest) {
                break;
            }
            let Some(orphan) = lmdb_get::<_, Block>(&txn, &self.orphans_db, chain_tip.hash.as_slice())? else {
                self.queue_orphan_tip_repair(chain_tip.hash);
                continue;
            };
            let Some(accumulated_data) =
                self.fetch_orphan_header_accumulated_data(&txn, orphan.version(), chain_tip.hash.as_slice())?
            else {
                self.queue_orphan_tip_repair(chain_tip.hash);
                continue;
            };
            if accumulated_data.total_accumulated_difficulty != chain_tip.total_accumulated_difficulty {
                self.queue_orphan_tip_repair(chain_tip.hash);
            }

            let height = orphan.header.height;
            let chain_header = ChainHeader::try_construct(orphan.header, accumulated_data).ok_or_else(|| {
                ChainStorageError::DataInconsistencyDetected {
                    function: "fetch_strongest_orphan_chain_tips",
                    details: format!("Accumulated data mismatch at height #{height}"),
                }
            })?;
            chain_tips.push(chain_header);
            strongest = Some(chain_tip.total_accumulated_difficulty);
        }
        trace!(target: LOG_TARGET, "Call to fetch_strongest_orphan_chain_tips() ({}) completed in {:.2?}", chain_tips.len(), timer.elapsed());
        Ok(chain_tips)
    }

    fn repair_orphan_chain_tips(&mut self) -> Result<usize, ChainStorageError> {
        let hashes = {
            let txn = self.read_transaction()?;
            lmdb_filter_map_values(&txn, &self.orphan_chain_tips_db, |tip: ChainTipData| Some(tip.hash))?
        };
        let repairs = self.orphan_chain_tip_repairs(&hashes)?;
        let repaired = repairs
            .operations()
            .iter()
            .filter(|op| matches!(op, WriteOperation::DeleteOrphanChainTipIfExists(_)))
            .count();
        self.write(repairs)?;
        Ok(repaired)
    }

    fn fetch_orphan_children_of(&self, parent_hash: HashOutput) -> Result<Vec<Block>, ChainStorageError> {
        trace!(
            target: LOG_TARGET,
            "Call to fetch_orphan_children_of({})",
            parent_hash.to_hex()
        );
        let txn = self.read_transaction()?;
        let orphan_hashes: Vec<HashOutput> =
            lmdb_get_multiple(&txn, &self.orphan_parent_map_index, parent_hash.as_slice())?;
        let mut res = Vec::with_capacity(orphan_hashes.len());
        for hash in orphan_hashes {
            res.push(lmdb_get(&txn, &self.orphans_db, hash.as_slice())?.ok_or_else(|| {
                ChainStorageError::ValueNotFound {
                    entity: "Orphan",
                    field: "hash",
                    value: hash.to_hex(),
                }
            })?)
        }
        Ok(res)
    }

    fn fetch_orphan_hashes_at_or_above(&self, height: u64) -> Result<Vec<HashOutput>, ChainStorageError> {
        let txn = self.read_transaction()?;
        lmdb_filter_map_values(&txn, &self.orphans_db, |block: Block| {
            if block.header.height >= height {
                Some(block.hash())
            } else {
                None
            }
        })
    }

    fn fetch_parents_of_unlinked_orphans(&self) -> Result<Vec<HashOutput>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let mut parents = Vec::new();
        for (parent, hash) in lmdb_all::<HashOutput>(&txn, &self.orphan_parent_map_index)? {
            if lmdb_exists_typed(&txn, &self.orphan_header_accumulated_data_db, hash.as_slice())? ||
                lmdb_exists_typed(&txn, &self.orphan_header_accumulated_data_v2_db, hash.as_slice())?
            {
                continue;
            }
            parents.push(HashOutput::try_from(parent).map_err(|e| ChainStorageError::ConversionError(e.to_string()))?);
        }
        // The index is sorted by parent, so the children of a parent are adjacent
        parents.dedup();
        Ok(parents)
    }

    fn fetch_orphan_chain_block(&self, hash: HashOutput) -> Result<Option<ChainBlock>, ChainStorageError> {
        let txn = self.read_transaction()?;
        match lmdb_get::<_, Block>(&txn, &self.orphans_db, hash.as_slice())? {
            Some(block) => match self.fetch_orphan_header_accumulated_data(&txn, block.version(), hash.deref())? {
                Some(accumulated_data) => {
                    let chain_block =
                        ChainBlock::try_construct(Arc::new(block), accumulated_data).ok_or_else(|| {
                            ChainStorageError::DataInconsistencyDetected {
                                function: "fetch_orphan_chain_block",
                                details: format!("Accumulated data mismatch for hash {}", hash.to_hex()),
                            }
                        })?;
                    Ok(Some(chain_block))
                },
                None => Ok(None),
            },
            None => Ok(None),
        }
    }

    fn delete_oldest_orphans(
        &mut self,
        horizon_height: u64,
        orphan_storage_capacity: usize,
    ) -> Result<(), ChainStorageError> {
        let orphan_count = self.orphan_count()?;
        let num_over_limit = orphan_count.saturating_sub(orphan_storage_capacity);
        if num_over_limit == 0 {
            return Ok(());
        }
        debug!(
            target: LOG_TARGET,
            "Orphan block storage limit of {orphan_storage_capacity} reached, performing cleanup of {num_over_limit} entries."
        );

        let mut orphans = Vec::with_capacity(orphan_count);

        let (best_block_height, header_tip_height) = {
            let read_txn = self.read_transaction()?;
            let best_block_height = fetch_chain_height(&read_txn, &self.metadata_db)?;
            let header_tip_height = max(
                best_block_height,
                self.fetch_last_header_in_txn(&read_txn)?
                    .map_or(best_block_height, |header| header.height),
            );

            for (height, block_hash) in lmdb_filter_map_values(&read_txn, &self.orphans_db, |block: Block| {
                Some((block.header.height, block.hash()))
            })? {
                let is_linked = lmdb_exists_typed(
                    &read_txn,
                    &self.orphan_header_accumulated_data_db,
                    block_hash.as_slice(),
                )? || lmdb_exists_typed(
                    &read_txn,
                    &self.orphan_header_accumulated_data_v2_db,
                    block_hash.as_slice(),
                )?;
                orphans.push((height, is_linked, block_hash));
            }
            (best_block_height, header_tip_height)
        };

        orphans.sort_by_key(|&(height, is_linked, _)| {
            orphan_eviction_rank(height, is_linked, horizon_height, best_block_height, header_tip_height)
        });
        // Each orphan goes with everything built on it, children first, so no chain is left without its parent
        let mut evicted = HashSet::new();
        let mut txn = DbTransaction::new();
        for (height, _is_linked, block_hash) in orphans {
            if evicted.contains(&block_hash) {
                continue;
            }
            if height > horizon_height && evicted.len() >= num_over_limit {
                break;
            }
            let subtree = orphan_subtree_hashes(self, block_hash)?;
            debug!(
                target: LOG_TARGET,
                "Discarding orphan block #{} ({}) with {} orphan(s) built on it.",
                height,
                block_hash.to_hex(),
                subtree.len().saturating_sub(1)
            );
            for hash in subtree.iter().rev() {
                if evicted.insert(*hash) {
                    txn.delete_orphan(*hash);
                }
            }
        }
        self.write(txn)?;

        Ok(())
    }

    fn fetch_monero_seed_height(&self, seed: &[u8]) -> Result<Option<u64>, ChainStorageError> {
        let txn = self.read_transaction()?;
        lmdb_get(&txn, &self.monero_seed_height_db, seed)
    }

    fn fetch_horizon_data(&self) -> Result<Option<HorizonData>, ChainStorageError> {
        let txn = self.read_transaction()?;
        Ok(Some(fetch_horizon_data(&txn, &self.metadata_db)?))
    }

    fn fetch_lost_header_tip(&self) -> Result<Option<ChainHeader>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let val: Option<MetadataValue> = lmdb_get(&txn, &self.metadata_db, &MetadataKey::LostHeaderTip.as_u32())?;
        match val {
            Some(MetadataValue::LostHeaderTip(lost)) => {
                ChainHeader::try_construct(lost.header, lost.accumulated_data.into())
                    .map(Some)
                    .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                        function: "fetch_lost_header_tip",
                        details: "The stored header and accumulated data do not match".to_string(),
                    })
            },
            _ => Ok(None),
        }
    }

    fn fetch_horizon_sync_output_checkpoint(&self) -> Result<Option<HorizonSyncOutputCheckpoint>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let val: Option<MetadataValue> = lmdb_get(
            &txn,
            &self.metadata_db,
            &MetadataKey::HorizonSyncOutputCheckpoint.as_u32(),
        )?;
        match val {
            Some(MetadataValue::HorizonSyncOutputCheckpoint(cp)) => Ok(Some(cp)),
            _ => Ok(None),
        }
    }

    fn verify_horizon_sync_output_root(&self, expected_root: HashOutput) -> Result<(), ChainStorageError> {
        let txn = self.read_transaction()?;
        let k = MetadataKey::JMTVersion;
        let val = match lmdb_get(&txn, &self.metadata_db, &k.as_u32())? {
            Some(MetadataValue::JMTVersion(v)) => v,
            _ => 0u64,
        };

        let reader = OwnedLmdbTreeReader::new(txn, self.jmt_node_data.clone(), self.jmt_value_data.clone());
        let output_smt = JellyfishMerkleTree::<_, SmtHasher>::new(&reader);
        let root = match output_smt
            .get_root_hash_option(val)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?
        {
            Some(root) => root.0,
            // The tree writer deletes null nodes, so an empty tree has no root node at any version. jmt keeps the
            // empty-tree hash private, so it is computed from an empty update, which is never written.
            None => {
                output_smt
                    .put_value_set(Vec::<(KeyHash, Option<Vec<u8>>)>::new(), 0)
                    .map_err(ChainStorageError::JellyfishMerkleTreeError)?
                    .0
                    .0
            },
        };
        if root.as_slice() != expected_root.as_slice() {
            return Err(ChainStorageError::InvalidOperation(format!(
                "Horizon sync output root mismatch at version {val}. Expected {}, got {}",
                expected_root.to_hex(),
                root.to_hex()
            )));
        }
        Ok(())
    }

    fn fetch_output_smt_leaf_count(&self) -> Result<u64, ChainStorageError> {
        let txn = self.read_transaction()?;
        let k = MetadataKey::JMTVersion;
        let val = match lmdb_get(&txn, &self.metadata_db, &k.as_u32())? {
            Some(MetadataValue::JMTVersion(v)) => v,
            _ => 0u64,
        };

        let reader = OwnedLmdbTreeReader::new(txn, self.jmt_node_data.clone(), self.jmt_value_data.clone());
        let output_smt = JellyfishMerkleTree::<_, SmtHasher>::new(&reader);
        // The tree writer deletes null nodes, so an empty tree has no root node and jmt errors on its leaf count
        if output_smt
            .get_root_hash_option(val)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?
            .is_none()
        {
            return Ok(0);
        }
        let leaf_count = output_smt
            .get_leaf_count(val)
            .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
        Ok(leaf_count as u64)
    }

    fn get_stats(&self) -> Result<DbBasicStats, ChainStorageError> {
        let global = self.env.stat()?;
        let env_info = self.env.info()?;

        let txn = self.read_transaction()?;
        let db_stats = self
            .all_dbs()
            .iter()
            .map(|(name, db)| txn.db_stat(db).map(|s| (*name, s)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(DbBasicStats::new(global, env_info, db_stats))
    }

    fn fetch_total_size_stats(&self) -> Result<DbTotalSizeStats, ChainStorageError> {
        let txn = self.read_transaction()?;
        self.all_dbs()
            .iter()
            .map(|(name, db)| {
                fetch_db_entry_sizes(&txn, db).map(|(num_entries, total_key_size, total_value_size)| DbSize {
                    name,
                    num_entries,
                    total_key_size,
                    total_value_size,
                })
            })
            .collect()
    }

    fn bad_block_exists(&self, block_hash: HashOutput) -> Result<(bool, String), ChainStorageError> {
        let txn = self.read_transaction()?;
        // We do this to ensure backwards compatibility on older exising dbs that did not store a reason
        let exist = lmdb_exists(&txn, &self.bad_blocks, block_hash.deref())?;
        match lmdb_get::<_, (u64, String)>(&txn, &self.bad_blocks, block_hash.deref()) {
            Ok(Some((height, reason))) => {
                trace!(
                    target: LOG_TARGET,
                    "Bad block exists at height: {height}, hash: {block_hash}, reason: {reason}"
                );
                Ok((true, reason))
            },
            Ok(None) => Ok((false, "".to_string())),
            Err(e @ (ChainStorageError::AccessError(_) | ChainStorageError::ConversionError(_))) => {
                if exist {
                    Ok((true, "No reason recorded".to_string()))
                } else {
                    Err(e)
                }
            },
            Err(e) => Err(e),
        }
    }

    fn clear_all_pending_headers(&self) -> Result<usize, ChainStorageError> {
        let txn = self.write_transaction()?;
        let last_header = match self.fetch_last_header_in_txn(&txn)? {
            Some(h) => h,
            None => {
                return Ok(0);
            },
        };
        let metadata = fetch_metadata(&txn, &self.metadata_db)?;

        if metadata.best_block_height() == last_header.height {
            return Ok(0);
        }

        let start = metadata.best_block_height().saturating_add(1);
        let end = last_header.height;

        let mut num_deleted = 0usize;
        for h in (start..=end).rev() {
            self.delete_header(&txn, h)?;
            num_deleted = num_deleted.saturating_add(1);
        }
        txn.commit()?;
        Ok(num_deleted)
    }

    fn fetch_all_reorgs(&self) -> Result<Vec<Reorg>, ChainStorageError> {
        let txn = self.read_transaction()?;
        lmdb_filter_map_values(&txn, &self.reorgs, Some)
    }

    fn fetch_all_orphans(&self) -> Result<Vec<ChainHeader>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let mut headers = Vec::new();
        let orphans: Vec<(Vec<u8>, HashOutput)> = lmdb_all(&txn, &self.orphan_parent_map_index)?;
        for (_parent, hash) in orphans {
            if let Some(orphan) = lmdb_get_typed(&txn, &self.orphans_typed, hash.deref())? {
                let orphan_accum = self
                    .fetch_orphan_header_accumulated_data(&txn, orphan.header.version, hash.deref())?
                    .ok_or_else(|| ChainStorageError::ValueNotFound {
                        entity: "orphan header accumulated data",
                        field: "hash",
                        value: hash.to_hex(),
                    })?;
                let chain_header = ChainHeader::try_construct(orphan.header, orphan_accum).ok_or_else(|| {
                    ChainStorageError::DataInconsistencyDetected {
                        function: "fetch_chain_header_in_all_chains",
                        details: format!("accumulated data mismatch for orphan header {}", hash.to_hex()),
                    }
                })?;
                headers.push(chain_header);
            }
        }
        Ok(headers)
    }

    fn fetch_all_active_validator_nodes(
        &self,
        height: u64,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let vn_store = self.validator_node_store(&txn);
        let constants = self.consensus_manager.consensus_constants(height);

        // Get the current epoch for the height
        let end_epoch = constants.block_height_to_epoch(height);
        let vns = vn_store.get_entire_vn_set(end_epoch)?;

        let mut nodes = Vec::with_capacity(vns.len());
        for node in vns {
            nodes.push(ValidatorNodeRegistrationInfo {
                public_key: node.public_key,
                sidechain_id: node.sidechain_public_key,
                shard_key: node.shard_key,
                activation_epoch: node.activation_epoch,
                original_registration: node.original_registration,
                minimum_value_promise: node.minimum_value_promise,
            });
        }

        Ok(nodes)
    }

    fn fetch_active_validator_nodes(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        height: u64,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let vn_store = self.validator_node_store(&txn);
        let constants = self.consensus_manager.consensus_constants(height);

        // Get the current epoch for the height
        let end_epoch = constants.block_height_to_epoch(height);
        let vns = vn_store.get_vn_set(sidechain_pk, VnEpoch::zero(), end_epoch)?;

        let mut nodes = Vec::with_capacity(vns.len());
        for node in vns {
            nodes.push(ValidatorNodeRegistrationInfo {
                public_key: node.public_key,
                sidechain_id: node.sidechain_public_key,
                shard_key: node.shard_key,
                activation_epoch: node.activation_epoch,
                original_registration: node.original_registration,
                minimum_value_promise: node.minimum_value_promise,
            });
        }

        Ok(nodes)
    }

    fn fetch_validators_activating_in_epoch(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        epoch: VnEpoch,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let vn_store = self.validator_node_store(&txn);
        let vns = vn_store.get_activating_in_epoch(sidechain_pk, epoch)?;
        let mut nodes = Vec::with_capacity(vns.len());
        for node in vns {
            nodes.push(ValidatorNodeRegistrationInfo {
                public_key: node.public_key,
                sidechain_id: node.sidechain_public_key,
                shard_key: node.shard_key,
                activation_epoch: node.activation_epoch,
                original_registration: node.original_registration,
                minimum_value_promise: node.minimum_value_promise,
            });
        }
        Ok(nodes)
    }

    fn fetch_validators_exiting_in_epoch(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        epoch: VnEpoch,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let vn_store = self.validator_node_store(&txn);
        let vns = vn_store.get_exiting_in_epoch(sidechain_pk, epoch)?;
        let mut nodes = Vec::with_capacity(vns.len());
        for node in vns {
            nodes.push(ValidatorNodeRegistrationInfo {
                public_key: node.public_key,
                sidechain_id: node.sidechain_public_key,
                shard_key: node.shard_key,
                activation_epoch: node.activation_epoch,
                original_registration: node.original_registration,
                minimum_value_promise: node.minimum_value_promise,
            });
        }
        Ok(nodes)
    }

    fn validator_node_exists(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        end_epoch: VnEpoch,
        validator_node_pk: &CompressedPublicKey,
    ) -> Result<bool, ChainStorageError> {
        let txn = self.read_transaction()?;
        let vn_store = self.validator_node_store(&txn);

        // Get the current epoch for the height
        let is_active = vn_store.vn_exists(sidechain_pk, validator_node_pk, end_epoch)?;
        Ok(is_active)
    }

    fn validator_node_is_active(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        end_epoch: VnEpoch,
        validator_node_pk: &CompressedPublicKey,
    ) -> Result<bool, ChainStorageError> {
        let txn = self.read_transaction()?;
        let vn_store = self.validator_node_store(&txn);

        // Get the current epoch for the height
        let is_active = vn_store.is_vn_active(sidechain_pk, validator_node_pk, end_epoch)?;
        Ok(is_active)
    }

    fn fetch_validator_node_entry(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
    ) -> Result<Option<ValidatorNodeEntry>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let store = self.validator_node_store(&txn);
        store.get(sidechain_pk, public_key)
    }

    fn validator_node_has_pending_exit(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
        commitment: &CompressedCommitment,
        epoch: VnEpoch,
    ) -> Result<bool, ChainStorageError> {
        let txn = self.read_transaction()?;
        let store = self.validator_node_store(&txn);
        store.has_pending_exit(sidechain_pk, public_key, commitment, epoch)
    }

    fn get_validator_node(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: CompressedPublicKey,
    ) -> Result<Option<ValidatorNodeRegistrationInfo>, ChainStorageError> {
        let txn = self.read_transaction()?;
        let store = self.validator_node_store(&txn);
        let Some(vn) = store.get(sidechain_pk, &public_key)? else {
            return Ok(None);
        };

        let hash = self
            .fetch_unspent_output_hash_by_commitment(&vn.commitment)?
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "UTXO (in fetch_unspent_output_hash_by_commitment)",
                field: "commitment",
                value: vn.commitment.to_hex(),
            })?;
        // The commitment is unique in the UTXO set; if several index entries exist, take the last mined.
        let mut outputs = self.fetch_outputs(&hash)?;
        outputs.sort_by_key(|o| o.mined_height);
        let output = outputs
            .into_iter()
            .next_back()
            .ok_or_else(|| ChainStorageError::ValueNotFound {
                entity: "UTXO (in fetch_unspent_output_hash_by_commitment)",
                field: "hash",
                value: hash.to_hex(),
            })?;

        let reg = output
            .output
            .features
            .sidechain_feature
            .as_ref()
            .and_then(|f| f.validator_node_registration())
            .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                function: "get_validator_node",
                details: "Output does not have a sidechain feature".to_string(),
            })?;

        Ok(Some(ValidatorNodeRegistrationInfo {
            public_key,
            sidechain_id: sidechain_pk.cloned(),
            shard_key: vn.shard_key,
            activation_epoch: vn.activation_epoch,
            original_registration: reg.clone(),
            minimum_value_promise: vn.minimum_value_promise,
        }))
    }

    fn set_stats_total_height(&self, total: u64) {
        self.stats_collector.set_total_height(total);
    }

    fn update_stats_progress(&self, current: u64) {
        self.stats_collector.update_migration_progress(current);
    }
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum DbCheckType {
    ChainConsistency,
    AccumulatedData,
}

// Returns the blockchain check status - inner.
fn fetch_blockchain_check_status_inner(
    txn: &ConstTransaction<'_>,
    db: &Database,
    check_type: DbCheckType,
) -> Result<Option<BlockchainCheckStatus>, ChainStorageError> {
    let metadata_key = match check_type {
        DbCheckType::ChainConsistency => MetadataKey::BlockchainConsistencyCheckStatus,
        DbCheckType::AccumulatedData => MetadataKey::AccumulatedDataCheckStatus,
    };
    let res: Result<Option<MetadataValue>, ChainStorageError> = lmdb_get(txn, db, &metadata_key.as_u32());

    match res {
        Ok(Some(MetadataValue::BlockchainCheckStatus(s))) => Ok(Some(s)),
        Ok(Some(other)) => {
            error!(target: LOG_TARGET, "Unexpected variant under key {metadata_key}: {other}");
            Ok(None)
        },
        Ok(None) => Ok(None),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("InvalidTagEncoding") || msg.contains("tag for enum is not valid") {
                error!(target: LOG_TARGET, "Decode failed for {metadata_key}: {e}. Treating as missing.");
                Ok(None)
            } else {
                Err(e)
            }
        },
    }
}

// Updates the stored blockchain check status, maintaining currently active values where applicable, or
// creating a default set if it does not exist yet (either chain consistency or accumulated data).
fn update_blockchain_check_status_inner(
    write_txn: WriteTransaction<'_>,
    request: BlockchainCheckRequest,
    check_type: DbCheckType,
    metadata_db: &Database,
) -> Result<BlockchainCheckStatus, ChainStorageError> {
    let current_status = fetch_blockchain_check_status_inner(&write_txn, metadata_db, check_type)?.unwrap_or_default();
    let status = match request {
        BlockchainCheckRequest::ResetAllCounters => BlockchainCheckStatus { ..Default::default() },
        BlockchainCheckRequest::ResumeCheck => BlockchainCheckStatus {
            has_concluded: Some(false),
            last_failure: None,
            stop_if_running: false,
            ..current_status
        },
        BlockchainCheckRequest::SetBreathingTime(breathing_time_ms) => BlockchainCheckStatus {
            breathing_time_ms,
            ..current_status
        },
        BlockchainCheckRequest::SetRunState(val) => BlockchainCheckStatus {
            run_state: if val { RunState::Running } else { RunState::Stopped },
            ..current_status
        },
        BlockchainCheckRequest::SetStopIfRunning(val) => BlockchainCheckStatus {
            stop_if_running: val,
            ..current_status
        },
        BlockchainCheckRequest::SetAutoCorrect(val) => BlockchainCheckStatus {
            correction_mode: if val {
                CorrectionMode::AutoCorrect
            } else {
                CorrectionMode::None
            },
            ..current_status
        },
        BlockchainCheckRequest::SetFullValidation(val) => BlockchainCheckStatus {
            validation_mode: if val {
                ValidationMode::Full
            } else {
                ValidationMode::Light
            },
            ..current_status
        },
        BlockchainCheckRequest::ClearRunningFlags {
            has_concluded,
            last_failure,
        } => BlockchainCheckStatus {
            has_concluded: Some(has_concluded),
            run_state: RunState::Stopped,
            stop_if_running: false,
            last_failure,
            ..current_status
        },
        BlockchainCheckRequest::SetCheckResult {
            has_concluded,
            last_check_height,
            current_height,
        } => BlockchainCheckStatus {
            has_concluded: Some(has_concluded),
            last_check_height: Some(last_check_height),
            current_height: Some(current_height),
            last_failure: None,
            ..current_status
        },
    };

    let metadata_key = match check_type {
        DbCheckType::ChainConsistency => MetadataKey::BlockchainConsistencyCheckStatus,
        DbCheckType::AccumulatedData => MetadataKey::AccumulatedDataCheckStatus,
    };
    lmdb_replace(
        &write_txn,
        metadata_db,
        &metadata_key.as_u32(),
        &MetadataValue::BlockchainCheckStatus(status.clone()),
        None,
    )?;
    write_txn.commit()?;
    Ok(status)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum OrphanEvictionRank {
    AtOrBelowHorizon {
        height: u64,
    },
    FarUnlinked {
        rev_tip_distance: Reverse<u64>,
        height: u64,
    },
    StaleLinked {
        height: u64,
    },
    NearTipUnlinked {
        rev_tip_distance: Reverse<u64>,
        height: u64,
    },
    NearTipLinked {
        height: u64,
    },
}

fn orphan_eviction_rank(
    height: u64,
    is_linked: bool,
    horizon_height: u64,
    best_block_height: u64,
    header_tip_height: u64,
) -> OrphanEvictionRank {
    if height <= horizon_height {
        return OrphanEvictionRank::AtOrBelowHorizon { height };
    }
    let next_height = best_block_height.saturating_add(1);
    let upper_tip = max(next_height, header_tip_height);
    let tip_distance = if height < next_height {
        next_height.saturating_sub(height)
    } else {
        height.saturating_sub(upper_tip)
    };
    if is_linked {
        if height.saturating_add(BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW) < best_block_height {
            OrphanEvictionRank::StaleLinked { height }
        } else {
            OrphanEvictionRank::NearTipLinked { height }
        }
    } else if tip_distance > BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW {
        OrphanEvictionRank::FarUnlinked {
            rev_tip_distance: Reverse(tip_distance),
            height,
        }
    } else {
        OrphanEvictionRank::NearTipUnlinked {
            rev_tip_distance: Reverse(tip_distance),
            height,
        }
    }
}

// Fetch the chain metadata
fn fetch_metadata(txn: &ConstTransaction<'_>, db: &Database) -> Result<ChainMetadata, ChainStorageError> {
    Ok(ChainMetadata::new(
        fetch_chain_height(txn, db)?,
        fetch_best_block(txn, db)?,
        fetch_pruning_horizon(txn, db)?,
        fetch_pruned_height(txn, db)?,
        fetch_accumulated_work(txn, db)?,
        fetch_best_block_timestamp(txn, db)?,
    )?)
}

// Fetches the chain height from the provided metadata db.
fn fetch_chain_height(txn: &ConstTransaction<'_>, db: &Database) -> Result<u64, ChainStorageError> {
    let k = MetadataKey::ChainHeight;
    let val: Option<MetadataValue> = lmdb_get(txn, db, &k.as_u32())?;
    match val {
        Some(MetadataValue::ChainHeight(height)) => Ok(height),
        _ => Err(ChainStorageError::ValueNotFound {
            entity: "ChainMetadata",
            field: "ChainHeight",
            value: "".to_string(),
        }),
    }
}

/// Fetches the effective pruned height from the provided metadata db.
fn fetch_pruned_height(txn: &ConstTransaction<'_>, db: &Database) -> Result<u64, ChainStorageError> {
    let k = MetadataKey::PrunedHeight;
    let val: Option<MetadataValue> = lmdb_get(txn, db, &k.as_u32())?;
    match val {
        Some(MetadataValue::PrunedHeight(height)) => Ok(height),
        _ => Ok(0),
    }
}

/// Fetches the horizon data from the provided metadata db.
fn fetch_horizon_data(txn: &ConstTransaction<'_>, db: &Database) -> Result<HorizonData, ChainStorageError> {
    let k = MetadataKey::HorizonData;
    let val: Option<MetadataValue> = lmdb_get(txn, db, &k.as_u32())?;
    match val {
        Some(MetadataValue::HorizonData(data)) => Ok(data),
        None => Err(ChainStorageError::ValueNotFound {
            entity: "HorizonData",
            field: "metadata",
            value: "".to_string(),
        }),
        Some(k) => Err(ChainStorageError::DataInconsistencyDetected {
            function: "fetch_horizon_data",
            details: format!("Received incorrect value {k:?} for key horizon data"),
        }),
    }
}
// Fetches the best block hash from the provided metadata db.
fn fetch_best_block(txn: &ConstTransaction<'_>, db: &Database) -> Result<BlockHash, ChainStorageError> {
    let k = MetadataKey::BestBlock;
    let val: Option<MetadataValue> = lmdb_get(txn, db, &k.as_u32())?;
    match val {
        Some(MetadataValue::BestBlock(best_block)) => Ok(best_block),
        _ => Err(ChainStorageError::ValueNotFound {
            entity: "ChainMetadata",
            field: "BestBlock",
            value: "".to_string(),
        }),
    }
}

// Fetches the timestamp of the best block from the provided metadata db.
fn fetch_best_block_timestamp(txn: &ConstTransaction<'_>, db: &Database) -> Result<u64, ChainStorageError> {
    let k = MetadataKey::BestBlockTimestamp;
    let val: Option<MetadataValue> = lmdb_get(txn, db, &k.as_u32())?;
    match val {
        Some(MetadataValue::BestBlockTimestamp(timestamp)) => Ok(timestamp),
        _ => Err(ChainStorageError::ValueNotFound {
            entity: "ChainMetadata",
            field: "BestBlockTimestamp",
            value: "".to_string(),
        }),
    }
}

// Fetches the accumulated work from the provided metadata db.
fn fetch_accumulated_work(txn: &ConstTransaction<'_>, db: &Database) -> Result<U512, ChainStorageError> {
    let k = MetadataKey::AccumulatedWork;

    let val: Option<MetadataValue> = lmdb_get(txn, db, &k.as_u32())?;
    match val {
        Some(MetadataValue::AccumulatedWork(accumulated_difficulty)) => Ok(accumulated_difficulty),
        _ => Err(ChainStorageError::ValueNotFound {
            entity: "ChainMetadata",
            field: "AccumulatedWork",
            value: "".to_string(),
        }),
    }
}

// Fetches the pruning horizon from the provided metadata db.
fn fetch_pruning_horizon(txn: &ConstTransaction<'_>, db: &Database) -> Result<u64, ChainStorageError> {
    let k = MetadataKey::PruningHorizon;
    let val: Option<MetadataValue> = lmdb_get(txn, db, &k.as_u32())?;
    match val {
        Some(MetadataValue::PruningHorizon(pruning_horizon)) => Ok(pruning_horizon),
        _ => Ok(0),
    }
}

fn get_database(store: &LMDBStore, name: &str) -> Result<DatabaseRef, ChainStorageError> {
    let handle = store
        .get_handle(name)
        .ok_or_else(|| ChainStorageError::CriticalError(format!("Could not get `{name}` database")))?;
    Ok(handle.db())
}

#[derive(Debug, Clone, PartialEq, Eq, Copy, Hash)]
pub enum MetadataKey {
    ChainHeight,
    BestBlock,
    AccumulatedWork,
    PruningHorizon,
    PrunedHeight,
    HorizonData,
    BestBlockTimestamp,
    MigrationVersion,
    PayrefRebuildStatus,
    AccumulatedDataRebuildStatus,
    AccumulatedDataCheckStatus,
    BlockchainConsistencyCheckStatus,
    HorizonSyncOutputCheckpoint,
    JMTVersion,
    BurnCommitmentRebuildStatus,
    LostHeaderTip,
}

impl MetadataKey {
    #[inline]
    pub fn as_u32(self) -> u32 {
        self as u32
    }
}

impl fmt::Display for MetadataKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetadataKey::ChainHeight => write!(f, "Current chain height"),
            MetadataKey::AccumulatedWork => write!(f, "Total accumulated work"),
            MetadataKey::PruningHorizon => write!(f, "Pruning horizon"),
            MetadataKey::PrunedHeight => write!(f, "Effective pruned height"),
            MetadataKey::BestBlock => write!(f, "Chain tip block hash"),
            MetadataKey::HorizonData => write!(f, "Database info"),
            MetadataKey::BestBlockTimestamp => write!(f, "Chain tip block timestamp"),
            MetadataKey::MigrationVersion => write!(f, "Migration version"),
            MetadataKey::PayrefRebuildStatus => write!(f, "Payref rebuild status"),
            MetadataKey::AccumulatedDataRebuildStatus => write!(f, "Accumulated data rebuild status"),
            MetadataKey::AccumulatedDataCheckStatus => write!(f, "Accumulated data check status"),
            MetadataKey::BlockchainConsistencyCheckStatus => write!(f, "Blockchain check status"),
            MetadataKey::HorizonSyncOutputCheckpoint => write!(f, "Horizon sync output checkpoint"),
            MetadataKey::JMTVersion => write!(f, "JMT written version"),
            MetadataKey::BurnCommitmentRebuildStatus => write!(f, "Burn commitment index rebuild status"),
            MetadataKey::LostHeaderTip => write!(f, "Strongest header lost to a rewind"),
        }
    }
}

/// Payref rebuild status - for new base nodes or once rebuilt, this will be set to true
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct PayrefRebuildStatus {
    /// Whether the payref index has been rebuilt fully - the indexes only need to be rebuilt once
    /// and up to the current chain height. This will automatically be added to new blocks.
    pub is_rebuilt: bool,
    /// The height of the block at which the last rebuild was done
    pub last_rebuild_height: Option<u64>,
    /// The chain metadata at the start of the rebuild process
    pub metadata_at_start: Option<ChainMetadata>,
}

/// Accumulated difficulty rebuild status - for new base nodes or once rebuilt, this will be set to true
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct AccumulatedDataRebuildStatus {
    /// Whether accumulated data has been rebuilt fully - it only need to be rebuilt once
    /// and up to the current chain height. This will automatically be added to new blocks.
    pub is_rebuilt: bool,
    /// The height of the block at which the last rebuild was done
    pub last_rebuild_height: Option<u64>,
}

/// Burn commitment index rebuild status - for new base nodes or once rebuilt, this will be set to true.
/// The burn commitment index is built in a background task from existing kernels so that node startup is not blocked;
/// new blocks populate the index automatically via the live insert path.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
pub struct BurnCommitmentRebuildStatus {
    /// Whether the burn commitment index has been rebuilt fully - it only needs to be rebuilt once and up to the
    /// current chain height.
    pub is_rebuilt: bool,
    /// The height of the block at which the last rebuild was done
    pub last_rebuild_height: Option<u64>,
}

/// Breathing time minimum (ms) for check_db
pub const BREATHING_TIME_MS_MIN: u64 = 1;
/// Breathing time maximum (ms) for check_db
pub const BREATHING_TIME_MS_MAX: u64 = 1000;
// Breathing time default (ms) for check_db
const BREATHING_TIME_MS_DEFAULT: u64 = 10;

/// Blockchain consistency check status - this will be re-initialized when a new check is requested
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BlockchainCheckStatus {
    /// Whether the blockchain check has been concluded or stopped.
    #[serde(default)]
    pub has_concluded: Option<bool>,
    /// The height of the block at which the last check was done.
    #[serde(default)]
    pub last_check_height: Option<u64>,
    /// The current best block height when the last check was done.
    #[serde(default)]
    pub current_height: Option<u64>,
    /// Milli-seconds 'breathing time' between consecutive checks - very short breathing time may starve other critical
    /// tasks (minimum 1ms, maximum 1000ms, default 10ms).
    #[serde(default)]
    pub breathing_time_ms: u64,
    /// A flag to indicate if the background task is running.
    #[serde(default)]
    pub run_state: RunState,
    /// A flag to indicate if the background task should stop running.
    #[serde(default)]
    pub stop_if_running: bool,
    /// A flag to indicate if the check should be a full (slower) or light (faster) validation where applicable.
    #[serde(default)]
    pub validation_mode: ValidationMode,
    /// A flag to indicate if the blockchain db should be fixed when issues are detected - this could mean rewind to
    /// the last known good height or fix in place where possible.
    #[serde(default)]
    pub correction_mode: CorrectionMode,
    /// The last failure message if the check failed
    #[serde(default)]
    pub last_failure: Option<CheckFailure>,
}

impl Default for BlockchainCheckStatus {
    fn default() -> Self {
        Self {
            has_concluded: None,
            last_check_height: None,
            current_height: None,
            breathing_time_ms: BREATHING_TIME_MS_DEFAULT,
            run_state: RunState::Stopped,
            stop_if_running: false,
            validation_mode: ValidationMode::Light,
            correction_mode: CorrectionMode::None,
            last_failure: None,
        }
    }
}

impl BlockchainCheckStatus {
    /// Returns true if the blockchain check is currently running
    pub fn is_running(&self) -> bool {
        matches!(self.run_state, RunState::Running)
    }

    /// Returns true if auto-correction is enabled
    pub fn autocorrect_enabled(&self) -> bool {
        matches!(self.correction_mode, CorrectionMode::AutoCorrect)
    }

    /// Returns true if full validation is enabled
    pub fn full_validation_enabled(&self) -> bool {
        matches!(self.validation_mode, ValidationMode::Full)
    }
}

/// Validation mode for blockchain checks
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub enum ValidationMode {
    #[default]
    Light,
    Full,
}

/// Correction mode for blockchain checks
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub enum CorrectionMode {
    #[default]
    None,
    AutoCorrect,
}

/// Run state for blockchain checks
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub enum RunState {
    #[default]
    Stopped,
    Running,
}

impl BlockchainCheckStatus {
    /// Returns the blockchain consistency checked status (has_concluded, last_check_height, current_height) if set,
    /// otherwise returns (true, 0, 0) if not set
    pub fn checked_status(&self) -> (bool, u64, u64) {
        (
            self.has_concluded.unwrap_or(true),
            self.last_check_height.unwrap_or_default(),
            self.current_height.unwrap_or_default(),
        )
    }
}

/// Details about a blockchain check failure
#[derive(Clone, Debug, Serialize, Deserialize, Default, Eq, PartialEq)]
pub struct CheckFailure {
    /// Whether the database was found to be corrupt or did the check fail due to some other reason
    pub corrupt_db: bool,
    /// The failure message
    pub error: String,
}

/// Integrity check status - this will be re-initialized when a new check is requested
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BlockchainCheckRequest {
    /// Request to reset the all counters so that a fresh new background check can be started
    ResetAllCounters,
    /// Request to reset the counters so that the previous background check can be resumed
    ResumeCheck,
    /// Set the breathing time between checks (minimum is 1 ms)
    SetBreathingTime(u64),
    /// Request to set the 'run_state' flag
    SetRunState(bool),
    /// Request to set the 'stop_if_running' flag
    SetStopIfRunning(bool),
    /// Request to set the 'correction_mode' flag
    SetAutoCorrect(bool),
    /// Request to set the 'validation_mode' flag
    SetFullValidation(bool),
    /// Request to set the 'run_state' and 'stop_if_running' flags to 'false', 'has_concluded' and 'last_failure' as
    /// provided
    ClearRunningFlags {
        has_concluded: bool,
        last_failure: Option<CheckFailure>,
    },
    /// Request to set the 'has_concluded', 'last_check_height' and 'current_height' fields
    SetCheckResult {
        has_concluded: bool,
        last_check_height: u64,
        current_height: u64,
    },
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub enum MetadataValue {
    ChainHeight(u64),
    BestBlock(BlockHash),
    AccumulatedWork(U512),
    PruningHorizon(u64),
    PrunedHeight(u64),
    HorizonData(HorizonData),
    BestBlockTimestamp(u64),
    MigrationVersion(u64),
    PayrefRebuildStatus(PayrefRebuildStatus),
    AccumulatedDataRebuildStatus(AccumulatedDataRebuildStatus),
    BlockchainCheckStatus(BlockchainCheckStatus),
    HorizonSyncOutputCheckpoint(HorizonSyncOutputCheckpoint),
    JMTVersion(u64),
    BurnCommitmentRebuildStatus(BurnCommitmentRebuildStatus),
    LostHeaderTip(LostHeaderTip),
}

/// The strongest header validated and then deleted by a rewind, so that a reset to the genesis block has to beat it
/// even though the header is no longer stored
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct LostHeaderTip {
    header: BlockHeader,
    accumulated_data: LmdbRowBlockHeaderAccumulatedDataV2,
}

impl fmt::Display for MetadataValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetadataValue::ChainHeight(h) => write!(f, "Chain height is {h}"),
            MetadataValue::AccumulatedWork(d) => write!(f, "Total accumulated work is {d}"),
            MetadataValue::PruningHorizon(h) => write!(f, "Pruning horizon is {h}"),
            MetadataValue::PrunedHeight(height) => write!(f, "Effective pruned height is {height}"),
            MetadataValue::BestBlock(hash) => write!(f, "Chain tip block hash is {hash}"),
            MetadataValue::HorizonData(_) => write!(f, "Horizon data"),
            MetadataValue::BestBlockTimestamp(timestamp) => write!(f, "Chain tip block timestamp is {timestamp}"),
            MetadataValue::MigrationVersion(n) => write!(f, "Migration version {n}"),
            MetadataValue::PayrefRebuildStatus(status) => {
                write!(f, "Payref indexes has been rebuilt - {}", status.is_rebuilt)
            },
            MetadataValue::AccumulatedDataRebuildStatus(status) => {
                write!(f, "Accumulated data has been rebuilt - {}", status.is_rebuilt)
            },
            MetadataValue::BlockchainCheckStatus(status) => {
                write!(f, "Blockchain has been checked - {:?}", status.has_concluded)
            },
            MetadataValue::HorizonSyncOutputCheckpoint(cp) => write!(
                f,
                "Horizon sync output checkpoint at height {} targeting height {}",
                cp.checkpoint_height, cp.sync_target_height
            ),
            MetadataValue::JMTVersion(version) => write!(f, "JMT version is {version}"),
            MetadataValue::BurnCommitmentRebuildStatus(status) => {
                write!(f, "Burn commitment index has been rebuilt - {}", status.is_rebuilt)
            },
            MetadataValue::LostHeaderTip(lost) => {
                write!(f, "Strongest header lost to a rewind is #{}", lost.header.height)
            },
        }
    }
}

/// Rewind the recorded migration version, so that reopening the same directory runs the migrations from
/// `version` again.
///
/// Migrations are the one piece of startup behaviour a test cannot reach by building a database and looking at it:
/// they run once, inside `LMDBDatabase::new`, and a database built by a test is already at the current version by
/// the time the test can touch it. Meeting a migration the way the field meets it - an existing chain, opened by a
/// binary that has moved on - means putting the version back first.
#[cfg(test)]
pub(crate) fn rewind_migration_version_for_test(db: &LMDBDatabase, version: u64) -> Result<(), ChainStorageError> {
    let txn = db.write_transaction()?;
    lmdb_replace(
        &txn,
        &db.metadata_db,
        &MetadataKey::MigrationVersion.as_u32(),
        &MetadataValue::MigrationVersion(version),
        None,
    )?;
    txn.commit()?;
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn run_migrations(db: &mut LMDBDatabase) -> Result<(), ChainStorageError> {
    let _unused = verify_metadata_keys(db);

    const MIGRATION_VERSION: u64 = 10;
    db.stats_collector().set_target_db_version(MIGRATION_VERSION);
    let txn = db.read_transaction()?;
    let k = MetadataKey::MigrationVersion;
    let val = lmdb_get::<_, MetadataValue>(&txn, &db.metadata_db, &k.as_u32())?;
    let last_migrated_version = match val {
        Some(MetadataValue::MigrationVersion(n)) => n,
        Some(_) | None => 0,
    };
    info!(
        target: LOG_TARGET,
        "[MIGRATIONS] Blockchain database is at v{last_migrated_version} (required version: {MIGRATION_VERSION})"
    );
    drop(txn);

    let mut payref_index_done = false;

    for migrate_from_version in last_migrated_version..MIGRATION_VERSION {
        db.stats_collector().set_current_db_version(migrate_from_version);
        unsafe {
            LMDBStore::resize_if_required(&db.env, &db.env_config, None)?;
        }

        // MIGRATION: Accumulated difficulty migration after the 3rd mining algorithm was introduced
        if migrate_from_version == 0 {
            let txn = db.read_transaction()?;

            let chain_height = match fetch_chain_height(&txn, &db.metadata_db) {
                Ok(v) => v,
                Err(_) => {
                    // if the chain height does not exist, then we know we dont have a db
                    continue;
                },
            };

            let k = MetadataKey::AccumulatedWork;

            let val: Option<OldMetadataValue> = lmdb_get(&txn, &db.metadata_db, &k.as_u32())?;
            if val.is_some() {
                let accum_data = match val {
                    Some(OldMetadataValue::AccumulatedWork(accumulated_difficulty)) => {
                        Ok(U512::from(accumulated_difficulty))
                    },
                    _ => Err(ChainStorageError::ValueNotFound {
                        entity: "ChainMetadata",
                        field: "AccumulatedWork",
                        value: "".to_string(),
                    }),
                }?;
                let txn = db.write_transaction()?;
                lmdb_replace(
                    &txn,
                    &db.metadata_db,
                    &k.as_u32(),
                    &MetadataValue::AccumulatedWork(accum_data),
                    None,
                )?;
                txn.commit()?;
                info!(
                    target: LOG_TARGET,
                    "[MIGRATIONS] v{migrate_from_version}: Replaced tip accumulated data "
                );
            }

            let txn = db.write_transaction()?;

            db.set_stats_total_height(chain_height);
            for height in 0..=chain_height {
                let block_accum_data: V0BLockHeaderAccumulatedData =
                    lmdb_get(&txn, &db.header_accumulated_data_db.db, &height)?.ok_or_else(|| {
                        ChainStorageError::ValueNotFound {
                            entity: "BlockAccumulatedData",
                            field: "height",
                            value: height.to_string(),
                        }
                    })?;
                let new_block_accum_data = LmdbRowBlockHeaderAccumulatedDataV1 {
                    hash: block_accum_data.hash,
                    total_kernel_offset: block_accum_data.total_kernel_offset,
                    achieved_difficulty: block_accum_data.achieved_difficulty,
                    total_accumulated_difficulty: U512::from(block_accum_data.total_accumulated_difficulty),
                    accumulated_monero_randomx_difficulty: block_accum_data.accumulated_randomx_difficulty,
                    accumulated_tari_randomx_difficulty: AccumulatedDifficulty::min(),
                    accumulated_sha3x_difficulty: block_accum_data.accumulated_sha3x_difficulty,
                    target_difficulty: block_accum_data.target_difficulty,
                };

                lmdb_replace(
                    &txn,
                    &db.header_accumulated_data_db.db,
                    &height,
                    &new_block_accum_data,
                    None,
                )?;

                // Update stats progress
                if height % 50 == 0 {
                    db.update_stats_progress(height);
                }
            }
            txn.commit()?;
            let txn = db.write_transaction()?;
            info!(
                target: LOG_TARGET,
                "[MIGRATIONS] v{migrate_from_version}: Replaced accumulated data for blocks"
            );
            let orphan_headers_accum_data: Vec<(Vec<u8>, V0BLockHeaderAccumulatedData)> =
                lmdb_all(&txn, &db.orphan_header_accumulated_data_db.db)?;
            for (hash, orphan_header_accum_data) in orphan_headers_accum_data {
                let new_orphan_block_accum_data = LmdbRowBlockHeaderAccumulatedDataV1 {
                    hash: orphan_header_accum_data.hash,
                    total_kernel_offset: orphan_header_accum_data.total_kernel_offset,
                    achieved_difficulty: orphan_header_accum_data.achieved_difficulty,
                    total_accumulated_difficulty: U512::from(orphan_header_accum_data.total_accumulated_difficulty),
                    accumulated_monero_randomx_difficulty: orphan_header_accum_data.accumulated_randomx_difficulty,
                    accumulated_tari_randomx_difficulty: AccumulatedDifficulty::min(),
                    accumulated_sha3x_difficulty: orphan_header_accum_data.accumulated_sha3x_difficulty,
                    target_difficulty: orphan_header_accum_data.target_difficulty,
                };
                lmdb_replace(
                    &txn,
                    &db.orphan_header_accumulated_data_db.db,
                    &hash,
                    &new_orphan_block_accum_data,
                    None,
                )?;
            }
            txn.commit()?;
            let txn = db.write_transaction()?;
            info!(
                target: LOG_TARGET,
                "[MIGRATIONS] v{migrate_from_version}: Replaced accumulated data for orphan blocks"
            );
            let orphan_chain_tips: Vec<(Vec<u8>, OldChainTipData)> = lmdb_all(&txn, &db.orphan_chain_tips_db)?;

            for (parent_hash, val) in orphan_chain_tips {
                let val = ChainTipData {
                    hash: val.hash,
                    total_accumulated_difficulty: U512::from(val.total_accumulated_difficulty),
                };
                lmdb_replace(&txn, &db.orphan_chain_tips_db, &parent_hash, &val, None)?;
            }
            txn.commit()?;
        }

        // MIGRATION: Total accumulated difficulty migration - will be done in v5
        if migrate_from_version == 1 {
            info!(
                target: LOG_TARGET,
                "[MIGRATIONS] v{migrate_from_version}: Skipping migration; this will run in v5"
            );
            continue;
        }

        // MIGRATION: Add payref index, rebuild payref index to recover deleted payrefs
        // Note: For previously running base nodes `last_migrated_version` was incremented beyond `MIGRATION_VERSION` up
        //       to `migrate_from_version == 4`. This migration also fix the error introduced with the original payref
        //       migration where it was only added for outputs in the unspent set, resulting in missing payrefs.
        if (migrate_from_version == 2 || migrate_from_version == 3 || migrate_from_version == 4) && !payref_index_done {
            info!(target: LOG_TARGET, "[MIGRATIONS] v{migrate_from_version}: Starting PayRef migration management");

            // Set the payref rebuild status to done for new databases or to default for existing databases
            let write_txn = db.write_transaction()?;
            match fetch_chain_height(&write_txn, &db.metadata_db) {
                Ok(_) => {
                    let status_key = lmdb_get::<_, MetadataValue>(
                        &write_txn,
                        &db.metadata_db,
                        &MetadataKey::PayrefRebuildStatus.as_u32(),
                    )?
                    .unwrap_or(MetadataValue::PayrefRebuildStatus(PayrefRebuildStatus::default()));
                    if let MetadataValue::PayrefRebuildStatus(status) = status_key &&
                        status.is_rebuilt
                    {
                        info!(
                            target: LOG_TARGET,
                            "[MIGRATIONS] v{migrate_from_version}: PayRef index already rebuilt in the background"
                        );
                        payref_index_done = true;
                        continue;
                    }
                    info!(
                        target: LOG_TARGET,
                        "[MIGRATIONS] v{migrate_from_version}: Resetting PayRef index rebuild status to enable the background task to run"
                    );
                    lmdb_replace(
                        &write_txn,
                        &db.metadata_db,
                        &MetadataKey::PayrefRebuildStatus.as_u32(),
                        &MetadataValue::PayrefRebuildStatus(PayrefRebuildStatus::default()),
                        None,
                    )?;
                },
                Err(_) => {
                    info!(
                        target: LOG_TARGET,
                        "[MIGRATIONS] v{migrate_from_version}: Setting PayRef index rebuild status as rebuilt for new blockchains"
                    );
                    lmdb_replace(
                        &write_txn,
                        &db.metadata_db,
                        &MetadataKey::PayrefRebuildStatus.as_u32(),
                        &MetadataValue::PayrefRebuildStatus(PayrefRebuildStatus {
                            is_rebuilt: true,
                            ..Default::default()
                        }),
                        None,
                    )?;
                },
            };
            write_txn.commit()?;

            payref_index_done = true;
            info!(target: LOG_TARGET, "[MIGRATIONS] v{migrate_from_version}: PayRef migration management completed");
        }

        // MIGRATION: Total accumulated difficulty migration - re-calculate accumulated difficulties from the last known
        // good accumulated difficulty
        if migrate_from_version == 5 {
            let known_good_difficulties = get_correct_accumulated_difficulty();
            let current_height = {
                let txn = db.read_transaction()?;
                // New blockchains will not have a chain height, so we default to 0
                fetch_chain_height(&txn, &db.metadata_db).unwrap_or(0)
            };

            if known_good_difficulties.is_empty() ||
                current_height < known_good_difficulties.first().expect("is checked").0
            {
                // This will happen only happen if the db is below the fork height of the RxT fork
                info!(
                    target: LOG_TARGET,
                    "[MIGRATIONS] v{migrate_from_version}: No migration to perform for this network version"
                );

                info!(
                    target: LOG_TARGET,
                    "[MIGRATIONS] v{migrate_from_version}: Setting accumulated data rebuild status as rebuilt for new blockchains"
                );
                let write_txn = db.write_transaction()?;
                lmdb_replace(
                    &write_txn,
                    &db.metadata_db,
                    &MetadataKey::AccumulatedDataRebuildStatus.as_u32(),
                    &MetadataValue::AccumulatedDataRebuildStatus(AccumulatedDataRebuildStatus {
                        is_rebuilt: true,
                        last_rebuild_height: None,
                    }),
                    None,
                )?;
                write_txn.commit()?;

                continue;
            }

            let mut last_correct_height = known_good_difficulties.first().expect("is checked").0.saturating_sub(1);
            for (height, correct_difficulty) in known_good_difficulties {
                let txn = db.read_transaction()?;

                if let Ok(header) = db.fetch_chain_header_by_height(height) {
                    let accum_data =
                        db.fetch_header_accumulated_data_by_height(&txn, height, header.header().version)?;

                    match accum_data {
                        Some(accum_data) if accum_data.total_accumulated_difficulty == correct_difficulty => {
                            info!(
                                target: LOG_TARGET,
                                "[MIGRATIONS] v{migrate_from_version}: Block height {height} has correct accumulated difficulty"
                            );
                            last_correct_height = height;
                        },
                        Some(_) => {
                            info!(
                                target: LOG_TARGET,
                                "[MIGRATIONS] v{migrate_from_version}: Block height {height} has incorrect accumulated difficulty"
                            );
                            break;
                        },
                        None => {
                            info!(
                                target: LOG_TARGET,
                                "[MIGRATIONS] v{migrate_from_version}: No accumulated difficulty found for block height {height}"
                            );
                            break;
                        },
                    }
                } else {
                    break;
                }
            }

            let status = AccumulatedDataRebuildStatus {
                is_rebuilt: false,
                last_rebuild_height: Some(last_correct_height),
            };
            info!(
                target: LOG_TARGET,
                "[MIGRATIONS] v{migrate_from_version}: Set accumulated difficulty rebuild status to enable the background task to run: {status:?}"
            );
            let write_txn = db.write_transaction()?;
            lmdb_replace(
                &write_txn,
                &db.metadata_db,
                &MetadataKey::AccumulatedDataRebuildStatus.as_u32(),
                &MetadataValue::AccumulatedDataRebuildStatus(status),
                None,
            )?;
            write_txn.commit()?;
        }

        // MIGRATION: Rebuild the JMT on disk. The v1 layout used three databases
        // (jmt_value_data, jmt_node_data, jmt_unique_key_data) with key encodings and stored
        // payloads that are incompatible with v2 (which uses jmt_values_data + jmt_nodes_data).
        // Rather than translating the old data, we re-derive the JMT from the canonical UTXO set:
        // insert every unspent UTXO into a fresh tree, write it to the v2 tables, then drop the
        // legacy tables entirely so their pages return to disk. The pages freed by dropping the
        // legacy tables stay inside data.mdb until the env is compact-copied, which is now
        // handled by the file-fragmentation check in `open_lmdb_database_with_compaction` rather
        // than a migration-side flag.
        if migrate_from_version == 6 {
            migrate_jmt_v1_to_v2(db)?;
        }

        // MIGRATION: Populate the burn commitment index from the existing kernels. The unique-burn-commitment consensus
        // rule looks up new burns in this index, so already-synced databases must have it populated from their
        // historical kernels before the rule can be enforced. To avoid blocking node startup we do not build it inline
        // here; instead we (re)set the rebuild status so the `rebuild_burn_commitment_index_background_task`
        // repopulates it asynchronously. Kernels (and therefore burn commitments) are retained permanently even
        // by pruned nodes, so this produces an identical index on archival and pruned nodes.
        if migrate_from_version == 7 {
            let write_txn = db.write_transaction()?;
            match fetch_chain_height(&write_txn, &db.metadata_db) {
                Ok(_) => {
                    // Existing database: reset the status to the default so the background task runs and backfills the
                    // index from the historical kernels.
                    info!(
                        target: LOG_TARGET,
                        "[MIGRATIONS] v{migrate_from_version}: Resetting burn commitment index rebuild status to enable the background task to run"
                    );
                    lmdb_replace(
                        &write_txn,
                        &db.metadata_db,
                        &MetadataKey::BurnCommitmentRebuildStatus.as_u32(),
                        &MetadataValue::BurnCommitmentRebuildStatus(BurnCommitmentRebuildStatus::default()),
                        None,
                    )?;
                },
                Err(_) => {
                    // New database: there is nothing to backfill, so mark the index as already rebuilt.
                    info!(
                        target: LOG_TARGET,
                        "[MIGRATIONS] v{migrate_from_version}: Setting burn commitment index rebuild status as rebuilt for new blockchains"
                    );
                    lmdb_replace(
                        &write_txn,
                        &db.metadata_db,
                        &MetadataKey::BurnCommitmentRebuildStatus.as_u32(),
                        &MetadataValue::BurnCommitmentRebuildStatus(BurnCommitmentRebuildStatus {
                            is_rebuilt: true,
                            last_rebuild_height: None,
                        }),
                        None,
                    )?;
                },
            }
            write_txn.commit()?;
        }

        // MIGRATION: Repair `target_difficulty`, and everything that accumulates out of it, at and above the
        // GHSA-3qmx-q9pv-f3m4 activation height.
        //
        // That activation entry is a consensus change which is retroactive for any node that already synced past
        // it. The entry may also move `difficulty_block_window` (MainNet takes it from 90 to 45 at height 350,000,
        // to halve the recovery time from the hash rate the fix costs the network), so a node that walked those
        // heights on a pre-fork binary computed each target under the old window and persisted it, while the new
        // binary computes a different answer for the same header.
        //
        // This is worse than a stale display field, because `target_difficulty` is the only quantity that
        // accumulates: `BlockHeaderAccumulatedDataBuilder::build` sums the unadjusted per-algo target into
        // `total_accumulated_difficulty`, so one wrong entry corrupts chain strength for every block above it. It
        // is also self-propagating, because `target_difficulty_for_next_block` reads stored targets out of the
        // window as its inputs, so a wrong entry poisons the next `difficulty_block_window` targets as well.
        //
        // Rather than walking the chain inline and holding up startup, this arms the existing
        // `rebuild_accumulated_data_background_task` by pushing its watermark back to just below the activation
        // height. That task already recomputes and rewrites the accumulated data per height, resumably, and it
        // gains a strict mode at and above the activation height: full header validation, and a rewind if a block
        // no longer validates under the post-fork rules.
        //
        // Deliberately not wrapped in `continue` on the skip path, unlike the earlier migrations: skipping the version
        // bump below would leave the database at version 8 and re-run this block on the next startup.
        if migrate_from_version == 8 {
            let activation = ConsensusConstants::bipartite_cuckaroo_activation_height(
                db.consensus_manager.consensus_constants_vec(),
            );
            // The tip that decides whether there is anything to repair is the *header* tip, not the block tip.
            // `fetch_chain_height` reads `MetadataKey::ChainHeight`, which is the height of the last *block*, and
            // header sync routinely runs ahead of block sync - that is its normal steady state, not an edge case.
            // A node whose blocks stop at 349,990 while its headers already reach 350,053 has post-fork
            // accumulated data on disk, written by the old binary under the old window, and skipping here would
            // leave it there forever: header sync never re-validates or rewrites a header it already has, and
            // block sync writes the stored `BlockHeaderAccumulatedData` back verbatim as each body arrives,
            // promoting its inflated `total_accumulated_difficulty` straight into chain metadata.
            //
            // `max` rather than just the header tip so that a database which somehow has a block tip above its
            // last header still arms rather than silently skipping.
            let tip = {
                let txn = db.read_transaction()?;
                let block_tip = fetch_chain_height(&txn, &db.metadata_db).ok();
                let header_tip = db.fetch_last_header_in_txn(&txn)?.map(|header| header.height);
                block_tip.into_iter().chain(header_tip).max()
            };

            // Reasons there is nothing to repair:
            // - The fork is not scheduled on this network (Igor / Stagenet / NextNet), so no stored target was ever
            //   computed under rules that have since changed.
            // - The fork is active from height 0 (LocalNet), so nothing was ever mined under the old rules.
            // - There is no chain, or the highest header this node holds has not reached the fork (Esmeralda today).
            //   Everything synced from here on is computed under the new rules by the normal add-block and header sync
            //   paths.
            // `==` rather than `>=`: `UNSCHEDULED_ACTIVATION_HEIGHT` is `u64::MAX`, so the two are the same
            // test and clippy rejects the inequality as absurd.
            let skip_reason = if activation == UNSCHEDULED_ACTIVATION_HEIGHT {
                Some("the fork is not scheduled on this network".to_string())
            } else if activation == 0 {
                Some("the fork has been active since the genesis block".to_string())
            } else {
                match tip {
                    None => Some("this database holds no chain".to_string()),
                    Some(tip) if tip < activation => Some(format!(
                        "the highest header {tip} is below the activation height {activation}"
                    )),
                    Some(_) => None,
                }
            };

            let existing = db.fetch_accumulated_data_rebuild_status()?;

            if let Some(reason) = skip_reason {
                // The skip path must leave the row exactly as it found it. Every migration block runs inside the
                // same `run_migrations` loop, so a database at version 5 reaches this block in the same call that
                // armed the v5 repair a few iterations earlier, and `is_rebuilt: true` is a one-way latch - the
                // background task returns immediately on it and nothing ever sets it back. Writing "rebuilt" here
                // because *this* fork has nothing to repair would therefore silently abandon an unrelated repair
                // that is still owed, on exactly the nodes that need it: a NextNet node at v5 (unscheduled fork),
                // or a MainNet node whose tip is still below 350,000.
                info!(
                    target: LOG_TARGET,
                    "[MIGRATIONS] v{migrate_from_version}: No accumulated data repair needed - {reason} \
                    (leaving the rebuild status untouched: {existing:?})"
                );
            } else {
                // The `min` is load-bearing, but only against a rebuild that is still in flight. A node part way
                // through the v5 rebuild carries a watermark far below the activation height, and overwriting it
                // with `activation - 1` would silently abandon the rest of that repair; taking the minimum lets
                // that walk continue uninterrupted and roll into strict mode by itself once it reaches the
                // activation height.
                //
                // A *finished* rebuild is the opposite case and must not be folded in.
                // `update_accumulated_difficulty` records `is_rebuilt: height == last_chain_header.height()`, so
                // the watermark a completed rebuild leaves behind is the tip as it was when that rebuild
                // finished, which may be a hundred thousand blocks below today's tip. Folding that in would send
                // the walk back over a prefix that is already correct - heights below the fork were computed
                // under rules that have not changed - at 100 ms per height.
                let watermark = if existing.is_rebuilt {
                    activation.saturating_sub(1)
                } else {
                    min(
                        existing.last_rebuild_height.unwrap_or(u64::MAX),
                        activation.saturating_sub(1),
                    )
                };
                let status = AccumulatedDataRebuildStatus {
                    is_rebuilt: false,
                    last_rebuild_height: Some(watermark),
                };
                info!(
                    target: LOG_TARGET,
                    "[MIGRATIONS] v{migrate_from_version}: Arming the accumulated data rebuild from height \
                    {watermark} for the fork at height {activation} (previous status: {existing:?})"
                );
                let write_txn = db.write_transaction()?;
                lmdb_replace(
                    &write_txn,
                    &db.metadata_db,
                    &MetadataKey::AccumulatedDataRebuildStatus.as_u32(),
                    &MetadataValue::AccumulatedDataRebuildStatus(status),
                    None,
                )?;
                write_txn.commit()?;

                // Purge every orphan at or above the activation height, along with its accumulated data, its
                // parent-map entry and its chain tip entry (`delete_orphan` does all four, and promotes the parent
                // to a tip where that applies).
                //
                // A stale orphan tip carries a `total_accumulated_difficulty` built from pre-fork targets, and can
                // therefore win an `AccumulatedDifficultySquaredComparer` comparison it should lose - the node
                // would reorg onto a stale-target side chain the moment the main chain is repaired. Discarding an
                // orphan is safe: it is re-fetched if it ever mattered. Orphans below the activation height are
                // left alone; their accumulated data was computed under the rules in force at their height.
                //
                // This is only the *first* of two purges. Arming and finishing are hours apart on a real node, and
                // an ordinary reorg in between seeds the orphan pool with exactly the same hazard all over again -
                // `rewind_to_height` stores the heights it removes as chained orphans carrying their unrepaired
                // accumulated data. So the walk runs the same scan again in the transaction that writes
                // `is_rebuilt: true` (`finish_rebuild` in `blockchain_database.rs`), which is what makes the latch
                // a statement about the orphan pool and not only about the main chain. Both purges go through
                // `fetch_orphan_hashes_at_or_above` so the two can never drift apart.
                let orphan_hashes: Vec<HashOutput> = db.fetch_orphan_hashes_at_or_above(activation)?;
                if orphan_hashes.is_empty() {
                    info!(
                        target: LOG_TARGET,
                        "[MIGRATIONS] v{migrate_from_version}: No orphans at or above height {activation} to purge"
                    );
                } else {
                    let write_txn = db.write_transaction()?;
                    for hash in &orphan_hashes {
                        db.delete_orphan(&write_txn, hash)?;
                    }
                    write_txn.commit()?;
                    info!(
                        target: LOG_TARGET,
                        "[MIGRATIONS] v{migrate_from_version}: Purged {} orphan(s) at or above height {activation}",
                        orphan_hashes.len()
                    );
                }
            }
        }

        // MIGRATION: Drop the retired `template_registrations` table. Code template registrations are no longer
        // indexed, and new databases never create the table.
        if migrate_from_version == 9 {
            drop_template_registrations_db(db)?;
        }

        // Let's update the migration version
        {
            let migrated_to_version = migrate_from_version.saturating_add(1);
            let txn = db.write_transaction()?;
            info!(
                target: LOG_TARGET, "[MIGRATIONS] Migrated database from version {migrate_from_version} to version {migrated_to_version}"
            );
            lmdb_replace(
                &txn,
                &db.metadata_db,
                &k.as_u32(),
                &MetadataValue::MigrationVersion(migrated_to_version),
                None,
            )?;
            txn.commit()?;
        }
    }
    Ok(())
}

fn drop_template_registrations_db(db: &LMDBDatabase) -> Result<(), ChainStorageError> {
    let name = LMDB_DB_TEMPLATE_REGISTRATIONS;
    match Database::open(db.env.clone(), Some(name), &DatabaseOptions::defaults()) {
        Ok(legacy) => {
            legacy.delete().map_err(|e| {
                ChainStorageError::AccessError(format!("Failed to delete legacy database `{name}`: {e}"))
            })?;
            info!(target: LOG_TARGET, "[MIGRATIONS] v9: Dropped legacy database `{name}`");
            Ok(())
        },
        Err(LmdbError::Code(code)) if code == NOTFOUND => Ok(()),
        Err(e) => Err(ChainStorageError::AccessError(format!(
            "Could not open legacy database `{name}`: {e}"
        ))),
    }
}

/// Rebuild the JMT from the canonical UTXO set under the new v2 layout and drop the legacy
/// v1 databases.
///
/// The v1 (`jmt_value_data`, `jmt_node_data`, `jmt_unique_key_data`) and v2
/// (`jmt_values_data`, `jmt_nodes_data`) tables differ in both key encoding *and* stored payload,
/// so the rows cannot be copied across. Instead this migration:
///
/// 1. Walks `utxo_commitment_index` to enumerate every unspent UTXO commitment.
/// 2. Splits the commitments into fixed-size chunks. For each chunk we resolve the mined output, compute
///    `output.smt_hash(mined_height)`, and apply the chunk as one JMT version in its own write transaction so the LMDB
///    env can resize between commits.
/// 3. The chunked write transactions are wrapped in a retry loop that reacts to `DbResizeRequired` by growing the LMDB
///    map and reapplying the failed chunk.
/// 4. Deletes the three legacy v1 tables with `Database::delete` so their pages are reclaimed.
///
/// On a fresh database (no v1 tables present) the function is a no-op.
///
/// Number of LMDB rows written per write transaction when flushing the rebuilt JMT to disk.
/// Smaller chunks bound the LMDB map growth per commit; the migration runs single-threaded so no
/// other writers are blocked on these commits.
const JMT_MIGRATION_LMDB_WRITE_CHUNK: usize = 50_000;

#[allow(clippy::too_many_lines)]
fn migrate_jmt_v1_to_v2(db: &mut LMDBDatabase) -> Result<bool, ChainStorageError> {
    info!(target: LOG_TARGET, "[MIGRATIONS] v6: Starting JMT v1 → v2 rebuild");

    // Open the legacy v1 databases by name. We deliberately avoid registering these in
    // `build_lmdb_store` so that fresh nodes don't create them and migrated nodes can drop them
    // permanently.
    let open_v1 = |name: &'static str| -> Result<Option<Database<'static>>, ChainStorageError> {
        match Database::open(db.env.clone(), Some(name), &DatabaseOptions::defaults()) {
            Ok(opened) => Ok(Some(opened)),
            Err(LmdbError::Code(code)) if code == NOTFOUND => Ok(None),
            Err(e) => Err(ChainStorageError::AccessError(format!(
                "Could not open legacy database `{name}`: {e}"
            ))),
        }
    };

    let v1_value_data = open_v1(LMDB_DB_JMT_VALUE_DATA_V1)?;
    let v1_node_data = open_v1(LMDB_DB_JMT_NODE_DATA_V1)?;
    let v1_unique_key_data = open_v1(LMDB_DB_JMT_UNIQUE_KEY_DATA)?;

    if v1_value_data.is_none() && v1_node_data.is_none() && v1_unique_key_data.is_none() {
        info!(
            target: LOG_TARGET,
            "[MIGRATIONS] v6: No v1 JMT tables present, nothing to migrate"
        );
        return Ok(false);
    }

    println!("Starting JMT v1 → v2 rebuild");

    // Snapshot and resolve every unspent UTXO to a JMT `(KeyHash, smt_hash)` entry in a single
    // long-lived read transaction. The original implementation opened a fresh read transaction
    // per chunk and re-looked-up the output_hash from `utxo_commitment_index` even though the
    // cursor had already yielded it - both costs are eliminated here.
    let entries = collect_jmt_migration_entries(db)?;
    let total = entries.len();
    db.stats_collector().set_migration_phase(MigrationPhase::JmtRebuild);
    db.set_stats_total_height(total as u64);
    info!(
        target: LOG_TARGET,
        "[MIGRATIONS] v6: {total} unspent UTXOs will be inserted into the new JMT as a single bulk build"
    );

    // Safety: clear the v2 JMT tables and reset the JMTVersion counter before applying any
    // batches. This protects against a previous migration attempt that crashed partway through
    // and left stale node/value rows behind - replaying batches over those would produce a
    // corrupt tree or trip the duplicate-key check in `LmdbTreeWriter`.
    {
        let write_txn = db.write_transaction()?;
        let cleared_nodes = lmdb_clear(&write_txn, &db.jmt_node_data)?;
        let cleared_values = lmdb_clear(&write_txn, &db.jmt_value_data)?;
        if cleared_nodes > 0 || cleared_values > 0 {
            warn!(
                target: LOG_TARGET,
                "[MIGRATIONS] v6: Cleared {cleared_nodes} stale JMT nodes and {cleared_values} stale JMT values \
                 from the v2 tables (likely a partially-completed prior migration)"
            );
        }
        lmdb_delete(
            &write_txn,
            &db.metadata_db,
            &MetadataKey::JMTVersion.as_u32(),
            "metadata",
        )
        .optional()?;
        write_txn.commit()?;
    }

    if total == 0 {
        info!(
            target: LOG_TARGET,
            "[MIGRATIONS] v6: utxo_commitment_index is empty; skipping JMT bulk build"
        );
    } else {
        // Build the entire JMT in memory in a single `batch_put_value_sets` call at version 0.
        // The previous implementation inserted one chunk per JMT version (0, 1, 2, …) which
        // forced the tree to re-traverse the on-disk state via `LmdbTreeReader` for every chunk
        // and emit a stale-node entry for every internal node it had to copy - an O(T·log T)
        // write-amplification across the whole migration. With one version against a freshly
        // cleared tree the reader is consulted only for the pre-genesis root, no stale nodes are
        // produced, and the cache-friendly `batch_insert_at` path is used.
        println!("Building rebuilt JMT in memory for {total} entries...");
        let ops = {
            let read_txn = db.read_transaction()?;
            let reader = LmdbTreeReader::new(&read_txn, db.jmt_node_data.clone(), db.jmt_value_data.clone());
            let tree = JellyfishMerkleTree::<_, SmtHasher>::new(&reader);
            let (_root_hashes, ops) = tree
                .batch_put_value_sets(vec![entries], None, 0)
                .map_err(ChainStorageError::JellyfishMerkleTreeError)?;
            ops
        };
        let node_count = ops.node_batch.nodes().len();
        let value_count = ops.node_batch.values().len();
        info!(
            target: LOG_TARGET,
            "[MIGRATIONS] v6: in-memory JMT built ({node_count} nodes, {value_count} values); flushing to LMDB"
        );
        println!("JMT built in memory: {node_count} nodes, {value_count} values. Flushing to LMDB.");

        flush_migration_node_batch_chunked(db, &ops.node_batch, JMT_MIGRATION_LMDB_WRITE_CHUNK, total as u64)?;
    }

    // Persist the final JMTVersion. We just inserted at version 0, so 0 is also the highest
    // stored version - on-line writers read this value and pass `version + 1` to the next
    // `put_value_set`.
    {
        let write_txn = db.write_transaction()?;
        // SAFETY: this migration runs single-threaded on startup, before any other
        // BlockchainBackend traffic, so there are no concurrent write transactions.
        unsafe {
            LMDBStore::resize_if_required(&db.env, &db.env_config, None)?;
        }
        lmdb_replace(
            &write_txn,
            &db.metadata_db,
            &MetadataKey::JMTVersion.as_u32(),
            &MetadataValue::JMTVersion(0),
            None,
        )?;
        write_txn.commit()?;
    }

    println!("deleting old jmt database tables");
    // Drop each legacy v1 database. `Database::delete` consumes the handle and calls
    // `mdb_drop` with the delete flag, returning the pages to the LMDB free list.
    let delete_legacy = |name: &'static str, opt: Option<Database<'static>>| -> Result<(), ChainStorageError> {
        if let Some(legacy) = opt {
            legacy.delete().map_err(|e| {
                ChainStorageError::AccessError(format!("Failed to delete legacy database `{name}`: {e}"))
            })?;
            info!(target: LOG_TARGET, "[MIGRATIONS] v6: Dropped legacy database `{name}`");
        }
        Ok(())
    };
    delete_legacy(LMDB_DB_JMT_VALUE_DATA_V1, v1_value_data)?;
    println!("deleted old jmt value data");
    delete_legacy(LMDB_DB_JMT_NODE_DATA_V1, v1_node_data)?;
    println!("deleted old jmt node data");
    delete_legacy(LMDB_DB_JMT_UNIQUE_KEY_DATA, v1_unique_key_data)?;
    println!("deleted old jmt unique key data");
    println!("JMT rebuild complete");

    info!(target: LOG_TARGET, "[MIGRATIONS] v6: JMT v1 → v2 rebuild complete");
    Ok(true)
}

/// Snapshot every entry of `utxo_commitment_index`, resolve each commitment to its UTXO data and
/// compute the JMT payload (`smt_hash(mined_height)`), all within a single LMDB read transaction.
///
/// Walks the index in fixed-size chunks rather than buffering the whole snapshot up front, then
/// resolves and hashes each chunk inline before pulling the next one. lmdb-zero only permits one
/// live `ConstAccessor` per transaction, so the cursor and the per-output `fetch_outputs_in_txn`
/// lookups cannot share an accessor — closing the cursor after each chunk releases it without
/// closing the read transaction, and `MDB_SET_RANGE` on the next iteration restores cursor
/// position past the last drained key.
fn collect_jmt_migration_entries(db: &LMDBDatabase) -> Result<Vec<(KeyHash, Vec<u8>)>, ChainStorageError> {
    // Sized to amortise cursor/accessor open-close (a handful of µs each) over a meaningful batch
    // without holding more than a few hundred KB of `(commitment, output_hash)` pairs in memory at
    // once. With ~5M UTXOs this caps the peak chunk buffer at ~512 KB instead of ~320 MB.
    const CHUNK_SIZE: usize = 8192;

    let read_txn = db.read_transaction()?;
    let expected = lmdb_len(&read_txn, &db.utxo_commitment_index)?;
    let mut entries: Vec<(KeyHash, Vec<u8>)> = Vec::with_capacity(expected);
    let mut chunk: Vec<([u8; 32], HashOutput)> = Vec::with_capacity(CHUNK_SIZE);
    // Log progress at ~5% intervals so an operator can see the migration is making forward
    // progress on chains with millions of UTXOs - this loop is dominated by Blake2b over each
    // output and can take many seconds end-to-end.
    let log_every = max(1, expected / 20);
    let mut next_log = log_every;
    // Cursor position is restored each chunk by seeking to the last drained commitment and
    // stepping one past it. `None` means start from `MDB_FIRST`.
    let mut resume_after: Option<[u8; 32]> = None;

    loop {
        chunk.clear();
        let drained_to_end = {
            let mut cursor = (&read_txn).cursor(db.utxo_commitment_index.clone()).map_err(|e| {
                ChainStorageError::AccessError(format!("Could not open cursor on utxo_commitment_index: {e}"))
            })?;
            let access = read_txn.access();
            let mut entry = match resume_after.as_ref() {
                None => cursor.first::<[u8], [u8]>(&access).to_opt().map_err(|e| {
                    ChainStorageError::AccessError(format!("Failed to read first utxo_commitment_index entry: {e}"))
                })?,
                Some(key) => {
                    // `seek_range_k` lands on the first key >= seek key; since `key` is still in
                    // this read txn's snapshot it lands on exactly that key, and we step past it.
                    let landed = cursor
                        .seek_range_k::<[u8], [u8]>(&access, key.as_slice())
                        .to_opt()
                        .map_err(|e| {
                            ChainStorageError::AccessError(format!(
                                "Failed to seek cursor on utxo_commitment_index: {e}"
                            ))
                        })?;
                    if landed.is_some() {
                        cursor.next::<[u8], [u8]>(&access).to_opt().map_err(|e| {
                            ChainStorageError::AccessError(format!(
                                "Failed to advance cursor on utxo_commitment_index: {e}"
                            ))
                        })?
                    } else {
                        None
                    }
                },
            };
            while let Some((commitment, output_hash_bytes)) = entry {
                if commitment.len() != 32 {
                    return Err(ChainStorageError::CriticalError(format!(
                        "utxo_commitment_index key has unexpected length {}",
                        commitment.len()
                    )));
                }
                let mut commitment_bytes = [0u8; 32];
                commitment_bytes.copy_from_slice(commitment);
                let output_hash: HashOutput = deserialize(output_hash_bytes).map_err(|e| {
                    ChainStorageError::ConversionError(format!(
                        "Failed to deserialize HashOutput from utxo_commitment_index: {e}"
                    ))
                })?;
                chunk.push((commitment_bytes, output_hash));
                if chunk.len() == CHUNK_SIZE {
                    break;
                }
                entry = cursor.next::<[u8], [u8]>(&access).to_opt().map_err(|e| {
                    ChainStorageError::AccessError(format!("Failed to advance cursor on utxo_commitment_index: {e}"))
                })?;
            }
            chunk.len() < CHUNK_SIZE
        };

        for (commitment, output_hash) in &chunk {
            // The commitment is unique in the UTXO set; if several entries exist, take the last mined.
            let mut outputs = db.fetch_outputs_in_txn(&read_txn, output_hash.as_slice())?;
            outputs.sort_by_key(|o| o.mined_height);
            let utxo_info = outputs
                .into_iter()
                .next_back()
                .ok_or_else(|| ChainStorageError::ValueNotFound {
                    entity: "TransactionOutput",
                    field: "output_hash",
                    value: output_hash.to_hex(),
                })?;
            let smt_node = utxo_info.output.smt_hash(utxo_info.mined_height).to_vec();
            entries.push((KeyHash(*commitment), smt_node));

            if entries.len() >= next_log {
                info!(
                    target: LOG_TARGET,
                    "[MIGRATIONS] v6: collected {}/{} JMT entries",
                    entries.len(),
                    expected,
                );
                next_log = next_log.saturating_add(log_every);
            }
        }

        if drained_to_end {
            break;
        }
        resume_after = chunk.last().map(|(c, _)| *c);
    }

    Ok(entries)
}

/// Flush a pre-computed `NodeBatch` to the v2 JMT tables in chunked write transactions.
///
/// The destination tables are freshly cleared before this is called, so each row is written with
/// a single `lmdb_replace` rather than the `get`/`delete`/`insert` sequence in
/// [`LmdbTreeWriter::write_node_batch`]. Each chunk commits in its own transaction so the LMDB
/// map can be resized between commits.
fn flush_migration_node_batch_chunked(
    db: &LMDBDatabase,
    node_batch: &jmt::storage::NodeBatch,
    chunk_size: usize,
    total_entries: u64,
) -> Result<(), ChainStorageError> {
    let max_resizes = max(
        8,
        1024usize
            .saturating_mul(BYTES_PER_MB)
            .checked_div(db.env_config.grow_size_bytes())
            .unwrap_or(1),
    );
    let mut resize_attempts = 0usize;

    let total_nodes = node_batch.nodes().len();
    let mut written_nodes = 0usize;
    let mut nodes_iter = node_batch.nodes().iter();
    loop {
        // Pre-serialise the next chunk of (lmdb_key, node) pairs so we can replay the whole chunk
        // on a `MapFull` retry without rerunning borsh.
        let mut chunk: Vec<(Vec<u8>, &jmt::storage::Node)> = Vec::with_capacity(chunk_size);
        for (node_key, node) in nodes_iter.by_ref().take(chunk_size) {
            if matches!(node, jmt::storage::Node::Null) {
                // The pre-genesis null root is not persisted; `LmdbTreeReader` returns None for
                // missing keys which is semantically equivalent.
                continue;
            }
            let mut lmdb_key: Vec<u8> = Vec::with_capacity(64);
            borsh::BorshSerialize::serialize(node_key, &mut lmdb_key)
                .map_err(|e| ChainStorageError::AccessError(format!("Could not serialise JMT node key: {e}")))?;
            chunk.push((lmdb_key, node));
        }
        if chunk.is_empty() {
            break;
        }

        flush_jmt_chunk(
            db,
            &chunk,
            "jmt node",
            &mut resize_attempts,
            max_resizes,
            |txn, key, node| lmdb_replace(txn, &db.jmt_node_data, key, *node, None),
        )?;

        written_nodes = written_nodes.saturating_add(chunk.len());
        info!(
            target: LOG_TARGET,
            "[MIGRATIONS] v6: Wrote {written_nodes}/{total_nodes} JMT nodes"
        );
    }

    let total_values = node_batch.values().len();
    let mut written_values = 0usize;
    let mut values_iter = node_batch.values().iter();
    loop {
        let mut chunk: Vec<(Vec<u8>, &Option<Vec<u8>>)> = Vec::with_capacity(chunk_size);
        for (value_key, value) in values_iter.by_ref().take(chunk_size) {
            if value.is_none() {
                // Defensive: a fresh bulk build never produces deletions, but skip them if any.
                continue;
            }
            chunk.push((value_key.1.0.to_vec(), value));
        }
        if chunk.is_empty() {
            break;
        }

        flush_jmt_chunk(
            db,
            &chunk,
            "jmt value",
            &mut resize_attempts,
            max_resizes,
            |txn, key, value| {
                let val_bytes = bincode::serialize::<Option<Vec<u8>>>(*value)
                    .map_err(|e| ChainStorageError::AccessError(format!("Could not serialise JMT value: {e}")))?;
                lmdb_replace(txn, &db.jmt_value_data, key, &val_bytes, None)
            },
        )?;

        written_values = written_values.saturating_add(chunk.len());
        let progress = (written_values as u64).min(total_entries);
        db.update_stats_progress(progress);
        info!(
            target: LOG_TARGET,
            "[MIGRATIONS] v6: Wrote {written_values}/{total_values} JMT values"
        );
        println!("Wrote {written_values}/{total_values} JMT values to disk");
    }

    Ok(())
}

/// Commit a single chunk of rows to one of the JMT tables, retrying with an LMDB resize on
/// `MapFull`. Used by [`flush_migration_node_batch_chunked`] for both the node and value tables.
fn flush_jmt_chunk<T, F>(
    db: &LMDBDatabase,
    chunk: &[(Vec<u8>, T)],
    label: &str,
    resize_attempts: &mut usize,
    max_resizes: usize,
    mut write_one: F,
) -> Result<(), ChainStorageError>
where
    F: FnMut(&WriteTransaction<'_>, &[u8], &T) -> Result<(), ChainStorageError>,
{
    loop {
        // SAFETY: the migration runs single-threaded on startup before any other
        // BlockchainBackend traffic, so there are no concurrent write transactions.
        unsafe {
            LMDBStore::resize_if_required(
                &db.env,
                &db.env_config,
                Some(max(db.env_config.grow_size_bytes(), TXN_RESIZE_SAFETY_MARGIN_BYTES)),
            )?;
        }
        let write_txn = db.write_transaction()?;
        let mut chunk_err: Option<ChainStorageError> = None;
        for (lmdb_key, value) in chunk {
            if let Err(e) = write_one(&write_txn, lmdb_key.as_slice(), value) {
                chunk_err = Some(e);
                break;
            }
        }
        match chunk_err {
            None => match write_txn.commit() {
                Ok(()) => return Ok(()),
                Err(lmdb_zero::Error::Code(code)) if code == lmdb_zero::error::MAP_FULL => {
                    *resize_attempts = resize_attempts.saturating_add(1);
                    if *resize_attempts >= max_resizes {
                        return Err(ChainStorageError::DbTransactionTooLarge(chunk.len()));
                    }
                    info!(
                        target: LOG_TARGET,
                        "[MIGRATIONS] v6: LMDB map full while committing {label} chunk ({} entries), resizing (attempt {})",
                        chunk.len(), *resize_attempts
                    );
                    unsafe {
                        LMDBStore::resize(&db.env, &db.env_config, None)?;
                    }
                },
                Err(e) => {
                    return Err(ChainStorageError::AccessError(format!(
                        "Failed to commit {label} chunk: {e}"
                    )));
                },
            },
            Some(ChainStorageError::DbResizeRequired(size_hint)) => {
                drop(write_txn);
                *resize_attempts = resize_attempts.saturating_add(1);
                if *resize_attempts >= max_resizes {
                    return Err(ChainStorageError::DbTransactionTooLarge(chunk.len()));
                }
                info!(
                    target: LOG_TARGET,
                    "[MIGRATIONS] v6: LMDB map full while writing {label} chunk, resizing (attempt {})",
                    *resize_attempts
                );
                unsafe {
                    LMDBStore::resize(&db.env, &db.env_config, size_hint)?;
                }
            },
            Some(e) => return Err(e),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Default, Clone, PartialEq, Eq)]
pub struct V0BLockHeaderAccumulatedData {
    /// The block hash.
    pub hash: HashOutput,
    /// The total accumulated offset for all kernels in the block.
    pub total_kernel_offset: PrivateKey,
    /// The achieved difficulty for solving the current block using the specified proof of work algorithm.
    pub achieved_difficulty: Difficulty,
    /// The total accumulated difficulty for all blocks since Genesis, but not including this block, tracked
    /// separately.
    pub total_accumulated_difficulty: U256,
    /// The total accumulated difficulty for RandomX proof of work for all blocks since Genesis,
    /// but not including this block, tracked separately.
    pub accumulated_randomx_difficulty: AccumulatedDifficulty,
    /// The total accumulated difficulty for SHA3 proof of work for all blocks since Genesis,
    /// but not including this block, tracked separately.
    pub accumulated_sha3x_difficulty: AccumulatedDifficulty,
    /// The target difficulty for solving the current block using the specified proof of work algorithm.
    pub target_difficulty: Difficulty,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Deserialize, Serialize)]
enum OldMetadataValue {
    ChainHeight(u64),
    BestBlock(BlockHash),
    AccumulatedWork(U256),
    PruningHorizon(u64),
    PrunedHeight(u64),
    HorizonData(HorizonData),
    BestBlockTimestamp(u64),
    MigrationVersion(u64),
}

#[derive(Debug, Serialize, Deserialize, Default, Clone, PartialEq, Eq)]
pub struct OldChainTipData {
    pub hash: HashOutput,
    pub total_accumulated_difficulty: U256,
}

#[allow(clippy::too_many_lines)]
fn get_correct_accumulated_difficulty() -> Vec<(u64, U512)> {
    #[cfg(tari_target_network_mainnet)]
    {
        vec![
            (
                14999,
                U512::from_dec_str("230963847231029670329787338266632060").expect("should not fail"),
            ),
            (
                16000,
                U512::from_dec_str("37870972808147006178902366165325544920691850526080").expect("should not fail"),
            ),
            (
                17000,
                U512::from_dec_str("123219722351554302645774736761840507999792186766920").expect("should not fail"),
            ),
            (
                18000,
                U512::from_dec_str("245169616636012105701848119083014332169855273375890").expect("should not fail"),
            ),
            (
                19000,
                U512::from_dec_str("428081108397470519627923902616128115025981546384670").expect("should not fail"),
            ),
            (
                20000,
                U512::from_dec_str("678404434598953994059276298108149917133080906779800").expect("should not fail"),
            ),
            (
                25000,
                U512::from_dec_str("2848714208117432014041537974181019255249272708543168").expect("should not fail"),
            ),
            (
                30000,
                U512::from_dec_str("7445352534331511537751978092464091639927366287858786").expect("should not fail"),
            ),
            (
                35000,
                U512::from_dec_str("14575494757878298872922138985541725762118585153680928").expect("should not fail"),
            ),
            (
                40000,
                U512::from_dec_str("24732016131529262416409832837626439412726761478440678").expect("should not fail"),
            ),
            (
                45000,
                U512::from_dec_str("37645722902153444907674044881609534165391192997301184").expect("should not fail"),
            ),
            (
                50000,
                U512::from_dec_str("53629989244920642656635842337207001577966619119804840").expect("should not fail"),
            ),
            (
                55000,
                U512::from_dec_str("73553231411992126692611941944278939908854881313823308").expect("should not fail"),
            ),
            (
                60000,
                U512::from_dec_str("96066111969358704467018539111557064475512637546744500").expect("should not fail"),
            ),
            (
                65000,
                U512::from_dec_str("122329204015869322552594573890763356522390865852518912").expect("should not fail"),
            ),
            (
                66000,
                U512::from_dec_str("127798908941293764804359619945328469097858898047617420").expect("should not fail"),
            ),
            (
                67000,
                U512::from_dec_str("133125643547966461551777199550825388308048635582895712").expect("should not fail"),
            ),
            (
                68000,
                U512::from_dec_str("139045167411840330538632079640917550928226767744777496").expect("should not fail"),
            ),
            (
                69000,
                U512::from_dec_str("145071463074257999779272218665263985719041319673857255").expect("should not fail"),
            ),
        ]
    }
    #[cfg(tari_target_network_nextnet)]
    {
        vec![
            (
                1499,
                U512::from_dec_str("17340317256602964156796").expect("should not fail"),
            ),
            (
                2000,
                U512::from_dec_str("267045542397987769905169797604842").expect("should not fail"),
            ),
            (
                3000,
                U512::from_dec_str("2261524423095838119669981829692352").expect("should not fail"),
            ),
            (
                4000,
                U512::from_dec_str("11229058627725787145292215785505760").expect("should not fail"),
            ),
            (
                4800,
                U512::from_dec_str("49610895958773428108251250718910840").expect("should not fail"),
            ),
        ]
    }
    #[cfg(not(any(tari_target_network_mainnet, tari_target_network_nextnet)))]
    vec![]
}

// This function scans all metadata keys in the LMDB metadata database, deserializes their values, and logs their
// status. If a key is corrupt and not essential, it is deleted. The function helps maintain metadata integrity by
// cleaning up non-critical corrupt entries.
fn verify_metadata_keys(db: &LMDBDatabase) -> Result<(), ChainStorageError> {
    let mut corrupt_keys: Vec<Vec<u8>> = Vec::new();

    {
        let txn = db.read_transaction()?;
        let access = txn.access();
        let mut cursor = txn.cursor(&*db.metadata_db).map_err(|e| {
            error!(target: LOG_TARGET, "Could not get read cursor from lmdb: {e:?}");
            ChainStorageError::AccessError(e.to_string())
        })?;

        debug!(
            target: LOG_TARGET,
            "{:>6} | {:<40} | {:<35} | Summary",
            "Key", "MetadataKey (if known)", "Stored Variant"
        );
        debug!(target: LOG_TARGET, "{}", "-".repeat(110));

        let mut row = cursor.first::<[u8], [u8]>(&access).to_opt()?;

        while let Some((key_bytes, value_bytes)) = row {
            let (raw_key_str, key_name, _metadata_key) = decode_metadata_key_bytes(key_bytes);

            match deserialize::<MetadataValue>(value_bytes) {
                Ok(val) => {
                    debug!(
                        target: LOG_TARGET,
                        "{:>6} | {:<40} | {:<35} | {}",
                        raw_key_str,
                        key_name,
                        variant_name(&val),
                        summarize_value(&val)
                    );
                },
                Err(e) => {
                    debug!(
                        target: LOG_TARGET,
                        "{:>6} | {:<40} | {:<35} | {}",
                        raw_key_str, key_name, "(DECODE ERROR)", e
                    );
                    // Save a copy of the raw key to process later
                    corrupt_keys.push(key_bytes.to_vec());
                },
            }

            row = cursor.next::<[u8], [u8]>(&access).to_opt()?;
        }
    }

    // Report on corrupt keys and auto-delete non-essential ones
    if !corrupt_keys.is_empty() {
        let txn = db.write_transaction()?;
        for key in corrupt_keys {
            let (raw_key_str, key_name, metadata_key) = decode_metadata_key_bytes(&key);
            let hex_key = to_hex(&key);
            error!(
                target: LOG_TARGET,
                "Found corrupt metadata entry {raw_key_str}/{key_name}/{metadata_key:?} with key bytes: 0x{hex_key}",
            );

            match metadata_key {
                // Essential keys
                Some(MetadataKey::ChainHeight) |
                Some(MetadataKey::BestBlock) |
                Some(MetadataKey::AccumulatedWork) |
                Some(MetadataKey::PruningHorizon) |
                Some(MetadataKey::PrunedHeight) |
                Some(MetadataKey::HorizonData) |
                Some(MetadataKey::BestBlockTimestamp) |
                Some(MetadataKey::MigrationVersion) => {
                    warn!(
                        target: LOG_TARGET,
                        "Manual intervention is required to fix the corrupt essential metadata entry {metadata_key:?}.",
                    );
                },
                // Non-essential keys that can be auto-deleted
                Some(MetadataKey::PayrefRebuildStatus) |
                Some(MetadataKey::AccumulatedDataRebuildStatus) |
                Some(MetadataKey::AccumulatedDataCheckStatus) |
                Some(MetadataKey::BlockchainConsistencyCheckStatus) |
                Some(MetadataKey::HorizonSyncOutputCheckpoint) |
                Some(MetadataKey::JMTVersion) |
                Some(MetadataKey::BurnCommitmentRebuildStatus) |
                Some(MetadataKey::LostHeaderTip) => {
                    warn!(
                        target: LOG_TARGET,
                        "Removed corrupt metadata entry {metadata_key:?} with key bytes: 0x{hex_key}",
                    );
                    let _unused = lmdb_delete(&txn, &db.metadata_db, key.as_slice(), "metadata_db");
                },
                // Unknown keys that can be auto-deleted
                None => {
                    warn!(
                        target: LOG_TARGET,
                        "Removed corrupt metadata entry {raw_key_str}/{key_name} with key bytes: 0x{hex_key}",
                    );
                    let _unused = lmdb_delete(&txn, &db.metadata_db, key.as_slice(), "metadata_db");
                },
            }
        }
        txn.commit()?;
    }

    Ok(())
}

// Decode u32 key if it is 4 bytes; else show hex
fn decode_metadata_key_bytes(key_bytes: &[u8]) -> (String, String, Option<MetadataKey>) {
    let (raw_key_str, key_name, metadata_key) = if key_bytes.len() == 4 {
        let mut b = [0u8; 4];
        b.copy_from_slice(key_bytes);
        let k = u32::from_ne_bytes(b);
        let metadata_key = num_to_key(k);
        let name = metadata_key
            .map(|kk| format!("{kk:?}"))
            .unwrap_or_else(|| "(unknown)".to_string());
        (k.to_string(), name, metadata_key)
    } else {
        (format!("0x{}", to_hex(key_bytes)), "(unknown)".to_string(), None)
    };
    (raw_key_str, key_name, metadata_key)
}

fn num_to_key(n: u32) -> Option<MetadataKey> {
    match n {
        0 => Some(MetadataKey::ChainHeight),
        1 => Some(MetadataKey::BestBlock),
        2 => Some(MetadataKey::AccumulatedWork),
        3 => Some(MetadataKey::PruningHorizon),
        4 => Some(MetadataKey::PrunedHeight),
        5 => Some(MetadataKey::HorizonData),
        6 => Some(MetadataKey::BestBlockTimestamp),
        7 => Some(MetadataKey::MigrationVersion),
        8 => Some(MetadataKey::PayrefRebuildStatus),
        9 => Some(MetadataKey::AccumulatedDataRebuildStatus),
        10 => Some(MetadataKey::AccumulatedDataCheckStatus),
        11 => Some(MetadataKey::BlockchainConsistencyCheckStatus),
        12 => Some(MetadataKey::HorizonSyncOutputCheckpoint),
        13 => Some(MetadataKey::JMTVersion),
        14 => Some(MetadataKey::BurnCommitmentRebuildStatus),
        15 => Some(MetadataKey::LostHeaderTip),
        _ => None,
    }
}

fn variant_name(v: &MetadataValue) -> &'static str {
    match v {
        MetadataValue::ChainHeight(_) => "ChainHeight",
        MetadataValue::BestBlock(_) => "BestBlock",
        MetadataValue::AccumulatedWork(_) => "AccumulatedWork",
        MetadataValue::PruningHorizon(_) => "PruningHorizon",
        MetadataValue::PrunedHeight(_) => "PrunedHeight",
        MetadataValue::HorizonData(_) => "HorizonData",
        MetadataValue::BestBlockTimestamp(_) => "BestBlockTimestamp",
        MetadataValue::MigrationVersion(_) => "MigrationVersion",
        MetadataValue::PayrefRebuildStatus(_) => "PayrefRebuildStatus",
        MetadataValue::AccumulatedDataRebuildStatus(_) => "AccumulatedDataRebuildStatus",
        MetadataValue::BlockchainCheckStatus(_) => "BlockchainCheckStatus",
        MetadataValue::HorizonSyncOutputCheckpoint(_) => "HorizonSyncOutputCheckpoint",
        MetadataValue::JMTVersion(_) => "JMTVersion",
        MetadataValue::BurnCommitmentRebuildStatus(_) => "BurnCommitmentRebuildStatus",
        MetadataValue::LostHeaderTip(_) => "LostHeaderTip",
    }
}

fn summarize_value(v: &MetadataValue) -> String {
    match v {
        MetadataValue::ChainHeight(h) => format!("{h}"),
        MetadataValue::BestBlock(hash) => format!("{hash}"),
        MetadataValue::AccumulatedWork(w) => format!("{w}"),
        MetadataValue::PruningHorizon(h) => format!("{h}"),
        MetadataValue::PrunedHeight(h) => format!("{h}"),
        MetadataValue::HorizonData(v) => format!("{v:?}"),
        MetadataValue::BestBlockTimestamp(ts) => format!("timestamp={ts}"),
        MetadataValue::MigrationVersion(v) => format!("migration={v}"),
        MetadataValue::PayrefRebuildStatus(s) => format!("{s:?}"),
        MetadataValue::AccumulatedDataRebuildStatus(s) => format!("{s:?}"),
        MetadataValue::BlockchainCheckStatus(s) => format!("{s:?}"),
        MetadataValue::HorizonSyncOutputCheckpoint(cp) => {
            format!("{} targeting {}", cp.checkpoint_height, cp.sync_target_height)
        },
        MetadataValue::JMTVersion(v) => format!("{v}"),
        MetadataValue::BurnCommitmentRebuildStatus(s) => format!("{s:?}"),
        MetadataValue::LostHeaderTip(lost) => format!("#{} {}", lost.header.height, lost.header.hash()),
    }
}

#[cfg(test)]
mod bad_block_test {
    use lmdb_zero::put;

    use super::*;
    use crate::test_helpers::{blockchain::TempDatabase, create_consensus_rules};

    #[test]
    fn undecodable_legacy_bad_block_row_has_no_reason() {
        let temp = TempDatabase::from_path_with_rules(
            tari_test_utils::paths::create_temporary_data_path(),
            create_consensus_rules(),
        );
        let db = temp.db();
        let hash = HashOutput::from([7u8; 32]);
        let txn = db.write_transaction().unwrap();
        txn.access()
            .put(&db.bad_blocks, hash.deref(), &[0xffu8], put::Flags::empty())
            .unwrap();
        txn.commit().unwrap();

        let (exists, reason) = db.bad_block_exists(hash).unwrap();
        assert!(exists);
        assert_eq!(reason, "No reason recorded");
    }
}

#[cfg(test)]
mod template_registrations_migration_test {
    use lmdb_zero::put;

    use super::*;
    use crate::test_helpers::{blockchain::TempDatabase, create_consensus_rules};

    fn legacy_table_exists(db: &LMDBDatabase) -> bool {
        match Database::open(
            db.env.clone(),
            Some(LMDB_DB_TEMPLATE_REGISTRATIONS),
            &DatabaseOptions::defaults(),
        ) {
            Ok(_) => true,
            Err(LmdbError::Code(code)) if code == NOTFOUND => false,
            Err(e) => panic!("Could not open `{LMDB_DB_TEMPLATE_REGISTRATIONS}`: {e}"),
        }
    }

    #[test]
    fn v9_migration_drops_the_template_registrations_table() {
        let path = tari_test_utils::paths::create_temporary_data_path();
        {
            let mut temp = TempDatabase::from_path_with_rules(&path, create_consensus_rules());
            temp.disable_delete_on_drop();
            let db = temp.db();
            assert!(!legacy_table_exists(db), "a new database must not create the table");

            // Put the database back to how a node running the previous release left it
            let legacy = Database::open(
                db.env.clone(),
                Some(LMDB_DB_TEMPLATE_REGISTRATIONS),
                &DatabaseOptions::new(db::CREATE | db::DUPSORT),
            )
            .unwrap();
            let txn = db.write_transaction().unwrap();
            txn.access()
                .put(&legacy, b"key", b"value", put::Flags::empty())
                .unwrap();
            txn.commit().unwrap();
            drop(legacy);
            assert!(legacy_table_exists(db));
            rewind_migration_version_for_test(db, 9).unwrap();
        }

        let temp = TempDatabase::from_path_with_rules(&path, create_consensus_rules());
        assert!(!legacy_table_exists(temp.db()));
    }
}

#[cfg(test)]
mod recovery_path_test {
    use super::*;

    #[test]
    fn recovery_store_is_inside_the_database_directory() {
        let db_dir = tempfile::tempdir().unwrap();
        let recovery = recovery_lmdb_path(db_dir.path());
        assert_eq!(recovery.parent(), Some(db_dir.path()));
    }

    /// `--rebuild-db` reads the old store back from `recovery_lmdb_path`, so it has to be where it was moved to.
    #[test]
    fn create_recovery_moves_the_store_to_the_recovery_path() {
        let db_dir = tempfile::tempdir().unwrap();
        fs::write(db_dir.path().join("data.mdb"), b"old store").unwrap();

        create_recovery_lmdb_database(db_dir.path()).unwrap();

        assert!(!db_dir.path().join("data.mdb").exists());
        let moved = recovery_lmdb_path(db_dir.path()).join("data.mdb");
        assert_eq!(fs::read(moved).unwrap(), b"old store");
    }

    /// After an interrupted rebuild the left-over store is the complete one and `data.mdb` only holds the blocks the
    /// rebuild got through. A second rebuild must not move the partial store over it.
    #[test]
    fn create_recovery_refuses_to_replace_a_left_over_store() {
        let db_dir = tempfile::tempdir().unwrap();
        let recovery = recovery_lmdb_path(db_dir.path());
        fs::create_dir_all(&recovery).unwrap();
        fs::write(recovery.join("data.mdb"), b"complete store").unwrap();
        fs::write(db_dir.path().join("data.mdb"), b"partial store").unwrap();

        let err = create_recovery_lmdb_database(db_dir.path()).unwrap_err();

        assert!(err.to_string().contains("did not finish"), "{err}");
        assert_eq!(fs::read(recovery.join("data.mdb")).unwrap(), b"complete store");
        assert_eq!(fs::read(db_dir.path().join("data.mdb")).unwrap(), b"partial store");
    }

    /// A rebuild killed between the two renames of the compaction step leaves the complete store as `data.mdb.bak`,
    /// and possibly the compacted copy in `.compact_tmp`, but no `data.mdb`.
    #[test]
    fn create_recovery_refuses_to_run_over_an_interrupted_compaction() {
        for left_over in ["data.mdb.bak", ".compact_tmp/data.mdb"] {
            let db_dir = tempfile::tempdir().unwrap();
            let recovery = recovery_lmdb_path(db_dir.path());
            let left_over = recovery.join(left_over);
            fs::create_dir_all(left_over.parent().unwrap()).unwrap();
            fs::write(&left_over, b"complete store").unwrap();
            fs::write(db_dir.path().join("data.mdb"), b"partial store").unwrap();

            let err = create_recovery_lmdb_database(db_dir.path()).unwrap_err();

            assert!(err.to_string().contains("did not finish"), "{err}");
            assert_eq!(fs::read(&left_over).unwrap(), b"complete store");
            assert_eq!(fs::read(db_dir.path().join("data.mdb")).unwrap(), b"partial store");
            assert!(!recovery.join("data.mdb").exists());
        }
    }
}

#[cfg(test)]
mod orphan_eviction_rank_test {
    #![allow(clippy::arithmetic_side_effects)]

    use super::*;

    fn assert_strictly_increasing_ranks(
        horizon_height: u64,
        best_block_height: u64,
        header_tip_height: u64,
        cases: &[(&str, u64, bool, OrphanEvictionRank)],
    ) {
        let mut prev: Option<(&str, OrphanEvictionRank)> = None;
        for &(label, height, is_linked, expected) in cases {
            let actual = orphan_eviction_rank(height, is_linked, horizon_height, best_block_height, header_tip_height);
            assert_eq!(actual, expected, "unexpected rank for case `{label}`");
            if let Some((prev_label, prev_rank)) = prev {
                assert!(
                    prev_rank < actual,
                    "expected `{prev_label}` ({prev_rank:?}) to be evicted before `{label}` ({actual:?})"
                );
            }
            prev = Some((label, actual));
        }
    }

    #[test]
    fn orphan_eviction_rank_orders_tiers() {
        let horizon = 50;
        let best = 500;
        let next = best + 1;

        // Normal synced tier order (`header_tip_height == best_block_height`):
        // - `AtOrBelowHorizon` < `FarUnlinked` < `StaleLinked` < `NearTipUnlinked` < `NearTipLinked`.
        // - Unlinked `height == best` gets distance 1 from `best + 1`, so both `best + 1` (distance 0) and `best + 2`
        //   (distance 1, greater height) stay ahead of it.
        let tier_cases = [
            ("horizon_older_linked", 10, true, OrphanEvictionRank::AtOrBelowHorizon {
                height: 10,
            }),
            (
                "far_unlinked_extreme_future",
                10_000,
                false,
                OrphanEvictionRank::FarUnlinked {
                    rev_tip_distance: Reverse(10_000 - next),
                    height: 10_000,
                },
            ),
            (
                "stale_linked_older",
                horizon + 1,
                true,
                OrphanEvictionRank::StaleLinked { height: horizon + 1 },
            ),
            (
                "near_unlinked_at_best_minus_one",
                best - 1,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(2),
                    height: best - 1,
                },
            ),
            (
                "near_unlinked_at_best_plus_three",
                best + 3,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(2),
                    height: best + 3,
                },
            ),
            (
                "near_unlinked_at_best",
                best,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(1),
                    height: best,
                },
            ),
            (
                "near_unlinked_at_best_plus_two",
                best + 2,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(1),
                    height: best + 2,
                },
            ),
            (
                "near_unlinked_at_best_plus_one",
                best + 1,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(0),
                    height: best + 1,
                },
            ),
            (
                "near_linked_at_tip",
                best + 1,
                true,
                OrphanEvictionRank::NearTipLinked { height: best + 1 },
            ),
        ];
        assert_strictly_increasing_ranks(horizon, best, best, &tier_cases);
    }

    #[test]
    fn orphan_eviction_rank_orders_window_boundaries() {
        let w = BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW;
        let horizon = 50;
        let best = 500;
        let next = best + 1;

        // Exact `horizon` and `BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW` (`w`) boundary transitions:
        // - `FarUnlinked` (`tip_distance == w + 1`) is evicted before `StaleLinked` (`height == best - w - 1`).
        // - Linked `height == best - w` sits on the inside edge of `NearTipLinked`, above `NearTipUnlinked`.
        let boundary_cases = [
            (
                "horizon_boundary_unlinked",
                horizon,
                false,
                OrphanEvictionRank::AtOrBelowHorizon { height: horizon },
            ),
            (
                "far_unlinked_below_window_boundary",
                next - (w + 1),
                false,
                OrphanEvictionRank::FarUnlinked {
                    rev_tip_distance: Reverse(w + 1),
                    height: next - (w + 1),
                },
            ),
            (
                "far_unlinked_above_window_boundary",
                next + w + 1,
                false,
                OrphanEvictionRank::FarUnlinked {
                    rev_tip_distance: Reverse(w + 1),
                    height: next + w + 1,
                },
            ),
            (
                "stale_linked_older",
                horizon + 1,
                true,
                OrphanEvictionRank::StaleLinked { height: horizon + 1 },
            ),
            (
                "stale_linked_just_outside_window",
                best - w - 1,
                true,
                OrphanEvictionRank::StaleLinked { height: best - w - 1 },
            ),
            (
                "near_unlinked_lower_window_boundary",
                next - w,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(w),
                    height: next - w,
                },
            ),
            (
                "near_unlinked_upper_window_boundary",
                next + w,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(w),
                    height: next + w,
                },
            ),
            (
                "near_unlinked_at_best_plus_one",
                best + 1,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(0),
                    height: best + 1,
                },
            ),
            (
                "near_linked_at_exact_window_boundary",
                best - w,
                true,
                OrphanEvictionRank::NearTipLinked { height: best - w },
            ),
        ];
        assert_strictly_increasing_ranks(horizon, best, best, &boundary_cases);
    }

    #[test]
    fn orphan_eviction_rank_handles_synced_ahead_header_tip() {
        let w = BLOCKCHAIN_DATABASE_ORPHAN_TIP_WINDOW;
        let horizon = 50;
        let best = 500;
        let header_tip = 550;

        // Synced-ahead headers case (`header_tip_height > best_block_height`):
        // Unlinked block bodies within `(best + 1)..=header_tip` all get distance 0, while `claimed_height == best`
        // still gets distance 1 and the upper `tip_distance == w` boundary shifts to `header_tip + w`.
        let synced_ahead_cases = [
            (
                "synced_ahead_far_above_header_tip",
                header_tip + w + 1,
                false,
                OrphanEvictionRank::FarUnlinked {
                    rev_tip_distance: Reverse(w + 1),
                    height: header_tip + w + 1,
                },
            ),
            (
                "synced_ahead_stale_linked",
                best - w - 1,
                true,
                OrphanEvictionRank::StaleLinked { height: best - w - 1 },
            ),
            (
                "synced_ahead_upper_window_boundary",
                header_tip + w,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(w),
                    height: header_tip + w,
                },
            ),
            (
                "synced_ahead_claiming_best",
                best,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(1),
                    height: best,
                },
            ),
            (
                "synced_ahead_header_tip_plus_one",
                header_tip + 1,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(1),
                    height: header_tip + 1,
                },
            ),
            (
                "synced_ahead_span_start_best_plus_one",
                best + 1,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(0),
                    height: best + 1,
                },
            ),
            (
                "synced_ahead_span_end_header_tip",
                header_tip,
                false,
                OrphanEvictionRank::NearTipUnlinked {
                    rev_tip_distance: Reverse(0),
                    height: header_tip,
                },
            ),
            (
                "synced_ahead_near_linked_boundary",
                best - w,
                true,
                OrphanEvictionRank::NearTipLinked { height: best - w },
            ),
        ];
        assert_strictly_increasing_ranks(horizon, best, header_tip, &synced_ahead_cases);
    }
}
