// Copyright 2022 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

use tari_common_types::{
    chain_metadata::ChainMetadata,
    epoch::VnEpoch,
    types::{BadBlock, CompressedCommitment, CompressedPublicKey, CompressedSignature, FixedHash, HashOutput},
};
use tari_node_components::blocks::{Block, BlockHeader, BlockHeaderAccumulatedData, ChainBlock, ChainHeader};
use tari_transaction_components::transaction_components::{TransactionInput, TransactionKernel, TransactionOutput};

use super::{
    AccumulatedDataRebuildStatus,
    BlockchainCheckRequest,
    BurnCommitmentRebuildStatus,
    MinedInfo,
    PayrefRebuildStatus,
    ValidatorNodeEntry,
    ValidatorNodeRegistrationInfo,
    lmdb_db::lmdb_tree_reader::OwnedLmdbTreeReader,
};
use crate::{
    blocks::BlockAccumulatedData,
    chain_storage::{
        ChainStorageError,
        DbBasicStats,
        DbKey,
        DbTotalSizeStats,
        DbTransaction,
        DbValue,
        HorizonData,
        HorizonSyncOutputCheckpoint,
        InputMinedInfo,
        MmrTree,
        OutputMinedInfo,
        Reorg,
        lmdb_db::BlockchainCheckStatus,
    },
};

/// Identify behaviour for Blockchain database backends. Implementations must support `Send` and `Sync` so that
/// `BlockchainDatabase` can be thread-safe. The backend *must* also execute transactions atomically; i.e., every
/// operation within it must succeed, or they all fail. Failure to support this contract could lead to
/// synchronisation issues in your database backend.
///
/// Data is passed to and from the backend via the [DbKey], [DbValue], and [DbValueKey] enums. This strategy allows
/// us to keep the reading and writing API extremely simple. Extending the types of data that the backends can handle
/// will entail adding to those enums, and the backends, while this trait can remain unchanged.
#[allow(clippy::ptr_arg)]
pub trait BlockchainBackend: Send + Sync + 'static {
    /// Commit the transaction given to the backend. If there is an error, the transaction must be rolled back, and
    /// the error condition returned. On success, every operation in the transaction will have been committed, and
    /// the function will return `Ok(())`.
    fn write(&mut self, tx: DbTransaction) -> Result<(), ChainStorageError>;
    /// Fetch a value from the backend corresponding to the given key. If the value is not found, `get` must return
    /// `Ok(None)`. It should only error if there is an access or integrity issue with the underlying backend.
    fn fetch(&self, key: &DbKey) -> Result<Option<DbValue>, ChainStorageError>;
    /// Checks to see whether the given key exists in the backend. This function should only fail if there is an
    /// access or integrity issue with the backend.
    fn contains(&self, key: &DbKey) -> Result<bool, ChainStorageError>;

    /// Fetches data that is calculated and accumulated for blocks that have been
    /// added to a chain of headers
    fn fetch_chain_header_by_height(&self, height: u64) -> Result<ChainHeader, ChainStorageError>;

    /// Fetches data that is calculated and accumulated for blocks that have been
    /// added to a chain of headers
    fn fetch_header_accumulated_data(
        &self,
        hash: &HashOutput,
    ) -> Result<Option<BlockHeaderAccumulatedData>, ChainStorageError>;

    fn fetch_chain_header_in_all_chains(&self, hash: &HashOutput) -> Result<ChainHeader, ChainStorageError>;

    fn fetch_header_containing_kernel_mmr(&self, mmr_position: u64) -> Result<ChainHeader, ChainStorageError>;

    /// Used to determine if the database is empty, i.e. a brand new database.
    /// This is called to decide if the genesis block should be created.
    fn is_empty(&self) -> Result<bool, ChainStorageError>;

    /// Returns the genesis block of the network this database was opened for.
    fn fetch_genesis_block(&self) -> ChainBlock;

    /// Returns the strongest header validated and then deleted by a rewind, if any.
    fn fetch_lost_header_tip(&self) -> Result<Option<ChainHeader>, ChainStorageError>;

    /// Fetch accumulated data like MMR peaks and deleted hashmap
    fn fetch_block_accumulated_data(
        &self,
        header_hash: &HashOutput,
    ) -> Result<Option<BlockAccumulatedData>, ChainStorageError>;

    fn fetch_block_accumulated_data_by_height(
        &self,
        height: u64,
    ) -> Result<Option<BlockAccumulatedData>, ChainStorageError>;

    /// Fetch all the kernels in a block
    fn fetch_kernels_in_block(&self, header_hash: &HashOutput) -> Result<Vec<TransactionKernel>, ChainStorageError>;

    /// Fetch all bad blocks
    fn fetch_bad_blocks(&self) -> Result<Vec<BadBlock>, ChainStorageError>;

    /// clears all bad blocks
    fn clear_all_bad_blocks(&mut self) -> Result<(), ChainStorageError>;

    /// Fetch a kernel with this excess signature  and returns a `TransactionKernel` and the hash of the block that it
    /// is in
    fn fetch_kernel_by_excess_sig(
        &self,
        excess_sig: &CompressedSignature,
    ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError>;

    /// Fetch the kernel with this excess and the hash of the block it is in, if any. Backed by the unique kernel
    /// excess index, so at most one kernel in the chain has a given excess.
    fn fetch_kernel_by_excess(
        &self,
        excess: &CompressedCommitment,
    ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError>;

    /// Fetch the burn kernel that carries this burn commitment, along with the hash of the block it is in, if any.
    /// Backed by the burn commitment index, this is used to enforce that a burn commitment appears at most once in the
    /// chain.
    fn fetch_kernel_by_burn_commitment(
        &self,
        burn_commitment: &CompressedCommitment,
    ) -> Result<Option<(TransactionKernel, HashOutput)>, ChainStorageError>;

    /// Fetch all UTXOs and spends in the block
    fn fetch_outputs_in_block_with_spend_state(
        &self,
        header_hash: &HashOutput,
        spend_status_at_header: Option<&HashOutput>,
    ) -> Result<Vec<(TransactionOutput, bool)>, ChainStorageError>;

    /// Returns the mined info for every output indexed under the given output hash. A hash may be
    /// indexed under more than one header (e.g. across reorgs), so callers that need a specific block
    /// should filter the result by `header_hash`; an output is unique within a single block. An empty
    /// vector means the output was not found.
    fn fetch_outputs(&self, output_hash: &HashOutput) -> Result<Vec<OutputMinedInfo>, ChainStorageError>;

    /// Returns true if [`Self::fetch_outputs`] would return any output for the given output hash, without reading the
    /// outputs.
    fn contains_output_hash(&self, output_hash: &HashOutput) -> Result<bool, ChainStorageError>;

    /// Returns the mined info for every input indexed under the given output hash. A hash may be
    /// indexed under more than one header (e.g. across reorgs), so callers that need a specific block
    /// should filter the result by `header_hash`; an input is unique within a single block. An empty
    /// vector means the input was not found.
    fn fetch_inputs(&self, output_hash: &HashOutput) -> Result<Vec<InputMinedInfo>, ChainStorageError>;

    /// Returns the unspent TransactionOutput output that matches the given commitment if it exists in the current UTXO
    /// set, otherwise None is returned.
    fn fetch_unspent_output_hash_by_commitment(
        &self,
        commitment: &CompressedCommitment,
    ) -> Result<Option<HashOutput>, ChainStorageError>;

    /// Fetch mined info by PayRef (Payment Reference)
    fn fetch_mined_info_by_payref(&self, payref: &FixedHash) -> Result<MinedInfo, ChainStorageError>;

    /// Fetch mined info for every index entry under the given output hash. A hash may be indexed under
    /// more than one header (e.g. across reorgs), so this returns one entry per header.
    fn fetch_mined_info_by_output_hash(&self, output_hash: &HashOutput) -> Result<Vec<MinedInfo>, ChainStorageError>;

    /// Fetch all outputs in a block
    fn fetch_outputs_in_block(&self, header_hash: &HashOutput) -> Result<Vec<TransactionOutput>, ChainStorageError>;

    /// Fetch all inputs in a block
    fn fetch_inputs_in_block(&self, header_hash: &HashOutput) -> Result<Vec<TransactionInput>, ChainStorageError>;

    /// Fetches the total merkle mountain range node count upto the specified height.
    fn fetch_mmr_size(&self, tree: MmrTree) -> Result<u64, ChainStorageError>;

    /// Returns the number of blocks in the block orphan pool.
    fn orphan_count(&self) -> Result<usize, ChainStorageError>;
    /// Returns the stored header with the highest corresponding height.
    fn fetch_last_header(&self) -> Result<BlockHeader, ChainStorageError>;

    /// Clear all headers that are beyond the current height of longest chain, returning the number of headers that were
    /// deleted.
    fn clear_all_pending_headers(&self) -> Result<usize, ChainStorageError>;
    /// Returns the stored header and accumulated data with the highest height.
    fn fetch_last_chain_header(&self) -> Result<ChainHeader, ChainStorageError>;
    /// Returns the stored header with the highest corresponding height.
    fn fetch_tip_header(&self) -> Result<ChainHeader, ChainStorageError>;
    /// Returns the stored chain metadata.
    fn fetch_chain_metadata(&self) -> Result<ChainMetadata, ChainStorageError>;
    /// Returns the stored payref rebuild status.
    fn fetch_payref_rebuild_status(&self) -> Result<PayrefRebuildStatus, ChainStorageError>;
    /// Returns the stored accumulated data rebuild status.
    fn fetch_accumulated_data_rebuild_status(&self) -> Result<AccumulatedDataRebuildStatus, ChainStorageError>;
    /// Stores the accumulated data rebuild status verbatim.
    ///
    /// [`BlockchainBackend::update_accumulated_difficulty`] derives the status from the height it just wrote, which
    /// covers the ordinary forward walk. The strict-mode rewind path has no height to write - every height from the
    /// failure upwards has just been deleted - so it needs to record where the walk stopped directly.
    fn set_accumulated_data_rebuild_status(
        &self,
        status: AccumulatedDataRebuildStatus,
    ) -> Result<(), ChainStorageError>;
    /// Returns the stored burn commitment index rebuild status.
    fn fetch_burn_commitment_rebuild_status(&self) -> Result<BurnCommitmentRebuildStatus, ChainStorageError>;
    /// Resets the stored blockchain consistency check status.
    fn update_blockchain_consistency_check_status(
        &self,
        request: BlockchainCheckRequest,
    ) -> Result<BlockchainCheckStatus, ChainStorageError>;
    /// Resets the stored accumulated data check status.
    fn update_accumulated_data_check_status(
        &self,
        request: BlockchainCheckRequest,
    ) -> Result<BlockchainCheckStatus, ChainStorageError>;
    /// Returns the stored blockchain consistency check status.
    fn fetch_blockchain_consistency_check_status(&self) -> Result<Option<BlockchainCheckStatus>, ChainStorageError>;
    /// Returns the stored accumulated data check status.
    fn fetch_accumulated_data_check_status(&self) -> Result<Option<BlockchainCheckStatus>, ChainStorageError>;
    /// Builds the payref indexes for a given block height, with stats.
    fn build_payref_indexes_for_height(
        &self,
        height: u64,
        metadata_at_start: ChainMetadata,
        initialize_stats: Option<u64>,
        finalize: bool,
    ) -> Result<PayrefRebuildStatus, ChainStorageError>;
    /// Builds the burn commitment index entries for the block at the given height, updating the rebuild status.
    fn build_burn_commitment_index_for_height(
        &self,
        height: u64,
        finalize: bool,
    ) -> Result<BurnCommitmentRebuildStatus, ChainStorageError>;
    /// Builds the payref indexes for a given block height, with stats.
    fn update_accumulated_difficulty(
        &self,
        height: u64,
        header_accum_data: BlockHeaderAccumulatedData,
        last_chain_header: ChainHeader,
        update_meta_data_db: bool,
    ) -> Result<AccumulatedDataRebuildStatus, ChainStorageError>;
    /// Returns the UTXO count
    fn utxo_count(&self) -> Result<usize, ChainStorageError>;
    /// Returns the kernel count
    fn kernel_count(&self) -> Result<usize, ChainStorageError>;

    /// Fetches an current tip orphan by hash or returns None if the orphan is not found or is not a tip of any
    /// alternate chain
    fn fetch_orphan_chain_tip_by_hash(&self, hash: &HashOutput) -> Result<Option<ChainHeader>, ChainStorageError>;
    /// Fetches strongest currently stored orphan tips, if none are stored, returns an empty vec.
    fn fetch_strongest_orphan_chain_tips(&self) -> Result<Vec<ChainHeader>, ChainStorageError>;
    /// Re-index every orphan chain tip with the work in its accumulated data, and drop the tips whose orphan or
    /// accumulated data is gone. Returns how many tips were changed.
    fn repair_orphan_chain_tips(&mut self) -> Result<usize, ChainStorageError>;
    /// Fetch all orphans that have `hash` as a previous hash
    fn fetch_orphan_children_of(&self, hash: HashOutput) -> Result<Vec<Block>, ChainStorageError>;

    fn fetch_orphan_chain_block(&self, hash: HashOutput) -> Result<Option<ChainBlock>, ChainStorageError>;

    /// Fetch the hash of every orphan block at or above `height`.
    ///
    /// Deliberately not `fetch_all_orphans`, which reconstructs a `ChainHeader` per orphan and therefore fails
    /// outright on an orphan that has no accumulated data stored (an unchained one). The callers of this are
    /// purging orphans, so an orphan with no accumulated data is one of the things they want to find, not a
    /// reason to give up.
    fn fetch_orphan_hashes_at_or_above(&self, height: u64) -> Result<Vec<HashOutput>, ChainStorageError>;

    /// Fetch the distinct hashes of the parents of the orphans that have no accumulated data (unlinked orphans)
    fn fetch_parents_of_unlinked_orphans(&self) -> Result<Vec<HashOutput>, ChainStorageError>;

    /// Trim the orphan pool to `orphan_storage_capacity`, purging orphans at or below `horizon_height` first, then
    /// evicting unlinked orphans outside the tip window, stale linked orphans below the tip window, near-tip unlinked
    /// orphans (farthest from `best_block_height + 1` / `header_tip_height` first), and finally near-tip linked
    /// orphans (oldest first). Evicting any orphan cascades to its entire descendant subtree, so evicting a stale
    /// linked root also removes any near-tip linked descendants built on that deep fork.
    fn delete_oldest_orphans(
        &mut self,
        horizon_height: u64,
        orphan_storage_capacity: usize,
    ) -> Result<(), ChainStorageError>;

    /// This gets the monero seed_height. This will return 0, if the seed is unkown
    fn fetch_monero_seed_first_seen_height(&self, seed: &[u8]) -> Result<u64, ChainStorageError> {
        Ok(self.fetch_monero_seed_height(seed)?.unwrap_or(0))
    }

    /// The lowest height at which a committed header used the monero `seed`, or `None` if none has
    fn fetch_monero_seed_height(&self, seed: &[u8]) -> Result<Option<u64>, ChainStorageError>;

    fn fetch_horizon_data(&self) -> Result<Option<HorizonData>, ChainStorageError>;

    /// Fetch the horizon sync output checkpoint, if one is stored.
    /// This records up to which block height output tranches have been fully committed during horizon sync,
    /// coupled with the sync target so the checkpoint is never reused for a different `to_header`.
    fn fetch_horizon_sync_output_checkpoint(&self) -> Result<Option<HorizonSyncOutputCheckpoint>, ChainStorageError>;

    /// Verify that the JMT output root at the given version matches the expected root.
    fn verify_horizon_sync_output_root(&self, expected_root: HashOutput) -> Result<(), ChainStorageError>;

    /// Fetch the number of leaves in the output tree at the current JMT version.
    fn fetch_output_smt_leaf_count(&self) -> Result<u64, ChainStorageError>;

    /// Returns basic database stats for each internal database, such as number of entries and page sizes. This call may
    /// not apply to every database implementation.
    fn get_stats(&self) -> Result<DbBasicStats, ChainStorageError>;
    /// Returns total size information about each internal database. This call may be very slow and will obtain a read
    /// lock for the duration.
    fn fetch_total_size_stats(&self) -> Result<DbTotalSizeStats, ChainStorageError>;

    /// Check if a block hash is in the bad block list
    fn bad_block_exists(&self, block_hash: HashOutput) -> Result<(bool, String), ChainStorageError>;

    /// Fetches all tracked reorgs
    fn fetch_all_reorgs(&self) -> Result<Vec<Reorg>, ChainStorageError>;

    /// Fetches the validator node set for the given height ordered according to height of registration and canonical
    /// block body ordering.
    fn fetch_all_active_validator_nodes(
        &self,
        height: u64,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError>;

    /// Fetches the validator node set for the given height ordered according to height of registration and canonical
    /// block body ordering.
    fn fetch_active_validator_nodes(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        height: u64,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError>;

    fn fetch_validators_activating_in_epoch(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        epoch: VnEpoch,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError>;

    fn fetch_validators_exiting_in_epoch(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        epoch: VnEpoch,
    ) -> Result<Vec<ValidatorNodeRegistrationInfo>, ChainStorageError>;
    /// Returns true if the validator node registration UTXO exists
    fn validator_node_exists(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        current_epoch: VnEpoch,
        validator_node_pk: &CompressedPublicKey,
    ) -> Result<bool, ChainStorageError>;
    /// Returns true if the validator node is registered and currently active
    fn validator_node_is_active(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        end_epoch: VnEpoch,
        validator_node_pk: &CompressedPublicKey,
    ) -> Result<bool, ChainStorageError>;

    /// Returns the stored validator node entry for the given sidechain and public key if the validator node is in the
    /// registered validator node set. A validator node that has already been queued to exit is NOT returned.
    fn fetch_validator_node_entry(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
    ) -> Result<Option<ValidatorNodeEntry>, ChainStorageError>;

    /// Returns true if validator node `public_key` has an exit queued, created by the registration output with
    /// `commitment`, that has not taken effect by `epoch`.
    fn validator_node_has_pending_exit(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
        commitment: &CompressedCommitment,
        epoch: VnEpoch,
    ) -> Result<bool, ChainStorageError>;

    /// Returns the validator node for the given sidechain and public key if it exists
    fn get_validator_node(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: CompressedPublicKey,
    ) -> Result<Option<ValidatorNodeRegistrationInfo>, ChainStorageError>;

    /// Creates a reader to construct a JMT
    fn create_smt_reader(&self) -> Result<(OwnedLmdbTreeReader<'_>, u64), ChainStorageError>;

    /// Stats reporting methods for long-running operations
    /// Set the total number of steps for progress tracking
    fn set_stats_total_height(&self, total: u64);
    /// Update the current progress step
    fn update_stats_progress(&self, current: u64);

    fn fetch_all_orphans(&self) -> Result<Vec<ChainHeader>, ChainStorageError>;
}
