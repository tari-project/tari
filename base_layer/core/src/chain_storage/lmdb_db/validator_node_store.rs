//  Copyright 2022. The Tari Project
//
//  Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
//  following conditions are met:
//
//  1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
//  disclaimer.
//
//  2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
//  following disclaimer in the documentation and/or other materials provided with the distribution.
//
//  3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
//  products derived from this software without specific prior written permission.
//
//  THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
//  INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
//  DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
//  SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//  SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
//  WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
//  USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

// CompressedPublicKey in BTreeSet results in a mutable key type, however there link is not applicable
#![allow(clippy::mutable_key_type)]

use std::{
    collections::{BTreeSet, HashMap},
    ops::Deref,
};

use lmdb_zero::{ConstTransaction, WriteTransaction};
use log::*;
use serde::de::DeserializeOwned;
use tari_common_types::{
    epoch::VnEpoch,
    types::{CompressedCommitment, CompressedPublicKey},
};
use tari_storage::lmdb_store::DatabaseRef;
use tari_utilities::ByteArray;

use crate::chain_storage::{
    ChainStorageError,
    ValidatorNodeEntry,
    lmdb_db::{
        composite_key::CompositeKey,
        cursors::{FromKeyBytes, LmdbReadCursor},
        lmdb::{lmdb_delete, lmdb_delete_key_value, lmdb_exists, lmdb_get, lmdb_insert, lmdb_insert_dup},
    },
};

const LOG_TARGET: &str = "c::cs::lmdb_db::validator_node_store";

const U64_SIZE: usize = size_of::<u64>();
const PK_SIZE: usize = 32;

/// <sid, pk>
type ValidatorNodeStoreKey = CompositeKey<{ PK_SIZE + PK_SIZE }>;
const VN_KEY_SECTIONS: [usize; 2] = [PK_SIZE, PK_SIZE];
/// <sid, epoch, pk>
type ExitQueueKey = CompositeKey<{ PK_SIZE + U64_SIZE + PK_SIZE }>;
const EXIT_QUEUE_KEY_SECTIONS: [usize; 3] = [PK_SIZE, U64_SIZE, PK_SIZE];
/// <sid, epoch> DUPSORT
type ActivationQueueKey = CompositeKey<{ PK_SIZE + U64_SIZE }>;
const ACTIVATION_QUEUE_KEY_SECTIONS: [usize; 2] = [PK_SIZE, U64_SIZE];

pub struct ValidatorNodeStore<'a, Txn> {
    txn: &'a Txn,
    db_validator_nodes: DatabaseRef,
    db_validator_activation_queue: DatabaseRef,
    db_validator_nodes_exit: DatabaseRef,
    /// <spending block hash, spent registration output hash> -> the entry removed when that pending registration was
    /// cancelled by spending its output in that block, kept so that rewinding the spend can restore it. Keyed by the
    /// spending block as well because a byte-identical registration output can be mined again after it was spent.
    db_validator_nodes_cancelled: DatabaseRef,
}

impl<'a, Txn: Deref<Target = ConstTransaction<'a>>> ValidatorNodeStore<'a, Txn> {
    pub fn new(
        txn: &'a Txn,
        db_validator_nodes: DatabaseRef,
        db_validator_activation_queue: DatabaseRef,
        db_validator_nodes_exit: DatabaseRef,
        db_validator_nodes_cancelled: DatabaseRef,
    ) -> Self {
        Self {
            txn,
            db_validator_nodes,
            db_validator_activation_queue,
            db_validator_nodes_exit,
            db_validator_nodes_cancelled,
        }
    }
}

impl ValidatorNodeStore<'_, WriteTransaction<'_>> {
    pub fn insert(&self, validator: &ValidatorNodeEntry) -> Result<(), ChainStorageError> {
        let key = create_activation_key(validator.sidechain_public_key.as_ref(), validator.activation_epoch);
        lmdb_insert_dup(
            self.txn,
            &self.db_validator_activation_queue,
            &key,
            &validator.public_key,
        )?;

        let key = create_vn_key(validator.sidechain_public_key.as_ref(), &validator.public_key);
        lmdb_insert(self.txn, &self.db_validator_nodes, &key, validator, "Validator node")?;

        Ok(())
    }

    pub fn delete(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
    ) -> Result<(), ChainStorageError> {
        let key = create_vn_key(sidechain_pk, public_key);
        let vn = lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes, &key)?.ok_or_else(|| {
            ChainStorageError::ValueNotFound {
                entity: "Validator node (delete)",
                field: "public key",
                value: public_key.to_string(),
            }
        })?;
        lmdb_delete(self.txn, &self.db_validator_nodes, &key, "validator_nodes")?;

        let key = create_activation_key(sidechain_pk, vn.activation_epoch);
        lmdb_delete_key_value(self.txn, &self.db_validator_activation_queue, &key, &vn.public_key)?;

        Ok(())
    }

    /// Removes the registered validator node `public_key` only if its entry was created by the registration output with
    /// `commitment`, returning whether it was removed. Used when rewinding the block that mined that registration.
    ///
    /// The set is keyed by sidechain + public key only, so the commitment check guarantees that an entry belonging to
    /// a different registration of the same validator node is never removed. A missing or non-matching entry is not an
    /// error, so that an unexpected state cannot abort a reorg; the caller logs it.
    pub fn delete_registration(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
        commitment: &CompressedCommitment,
    ) -> Result<bool, ChainStorageError> {
        let key = create_vn_key(sidechain_pk, public_key);
        match lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes, &key)? {
            Some(vn) if vn.commitment == *commitment => {
                self.delete(sidechain_pk, public_key)?;
                Ok(true)
            },
            _ => Ok(false),
        }
    }

    /// Cancels a pending registration: removes the entry for `public_key` if it was created by the output with
    /// `commitment`, and records the removed entry under (`block_hash`, `output_hash`), the block spending the output,
    /// so that [`Self::undo_cancel_registration`] can restore it when that block is rewound. Returns `false` (recording
    /// nothing) if there is no such entry, e.g. because the validator node has exited or a different registration
    /// instance is registered.
    pub fn cancel_registration(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
        commitment: &CompressedCommitment,
        block_hash: &[u8],
        output_hash: &[u8],
    ) -> Result<bool, ChainStorageError> {
        let key = create_vn_key(sidechain_pk, public_key);
        let Some(vn) = lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes, &key)? else {
            return Ok(false);
        };
        if vn.commitment != *commitment {
            return Ok(false);
        }
        self.delete(sidechain_pk, public_key)?;
        lmdb_insert(
            self.txn,
            &self.db_validator_nodes_cancelled,
            create_cancel_key(block_hash, output_hash).as_slice(),
            &vn,
            "validator_nodes_cancelled",
        )?;
        Ok(true)
    }

    /// Restores the entry removed by [`Self::cancel_registration`] for the spend of `output_hash` in `block_hash`, if
    /// there is one. Blocks are rewound tip-first, so the block that spent a registration is always rewound before the
    /// block that mined it, and a record is always consumed before its registration is removed.
    pub fn undo_cancel_registration(&self, block_hash: &[u8], output_hash: &[u8]) -> Result<bool, ChainStorageError> {
        let key = create_cancel_key(block_hash, output_hash);
        let Some(vn) = lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes_cancelled, key.as_slice())?
        else {
            return Ok(false);
        };
        lmdb_delete(
            self.txn,
            &self.db_validator_nodes_cancelled,
            key.as_slice(),
            "validator_nodes_cancelled",
        )?;
        self.insert(&vn)?;
        Ok(true)
    }

    pub fn exit(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        exit_node: &CompressedPublicKey,
        exit_epoch: VnEpoch,
    ) -> Result<(), ChainStorageError> {
        let vn_key = create_vn_key(sidechain_pk, exit_node);
        if !lmdb_exists(self.txn, &self.db_validator_nodes, &vn_key)? {
            return Err(ChainStorageError::ValueNotFound {
                entity: "Validator node (exit)",
                field: "public key",
                value: exit_node.to_string(),
            });
        }
        let vn = lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes, &vn_key)?
            .expect("Found node key but not node in db_validator_nodes");

        lmdb_delete(self.txn, &self.db_validator_nodes, &vn_key, "validator_nodes")?;

        let key = create_exit_queue_key(sidechain_pk, exit_epoch, exit_node);
        lmdb_insert(
            self.txn,
            &self.db_validator_nodes_exit,
            &key,
            &vn,
            "validator_nodes_exit",
        )?;
        Ok(())
    }

    pub fn undo_exit(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        min_epoch: VnEpoch,
        exit_node: &CompressedPublicKey,
    ) -> Result<(), ChainStorageError> {
        let sidechain_pk_bytes = sid_as_slice(sidechain_pk);
        let mut found = None;
        {
            let mut cursor = self.exit_queue_read_cursor()?;
            let epoch_prefix = create_exit_queue_prefix_key(sidechain_pk, min_epoch);
            if cursor.seek_range(&epoch_prefix)? {
                while let Some(key) = cursor.next_key()? {
                    let mut sections = key.section_iter(EXIT_QUEUE_KEY_SECTIONS);
                    let sidechain = sections
                        .next()
                        .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                            function: "ValidatorNodeStore::undo_exit",
                            details: "Malformed exit queue key".to_string(),
                        })?;
                    if sidechain != sidechain_pk_bytes {
                        break;
                    }
                    let _epoch =
                        sections
                            .next_be_u64()
                            .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                                function: "ValidatorNodeStore::undo_exit",
                                details: "Malformed exit queue key".to_string(),
                            })?;
                    let pk = sections
                        .next()
                        .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                            function: "ValidatorNodeStore::undo_exit",
                            details: "Malformed exit queue key".to_string(),
                        })?;
                    if pk == exit_node.as_bytes() {
                        let (_, vn) = cursor
                            .current()?
                            .expect("Cursor is not at a valid position in undo_exit");
                        found = Some((key, vn));
                        break;
                    }
                }
            }
        }
        let (exit_key, vn) = found.ok_or_else(|| ChainStorageError::ValueNotFound {
            entity: "Validator node (undo exit)",
            field: "public key (undo exit)",
            value: exit_node.to_string(),
        })?;

        lmdb_delete(
            self.txn,
            &self.db_validator_nodes_exit,
            &exit_key,
            "validator_nodes_exit",
        )?;

        // Re-insert. Since we know the node was already activated in the past, we do not need to re-insert into the
        // historical activation queue.
        let key = create_vn_key(sidechain_pk, &vn.public_key);
        lmdb_insert(self.txn, &self.db_validator_nodes, &key, &vn, "Validator node")?;

        Ok(())
    }
}

impl<'a, Txn: Deref<Target = ConstTransaction<'a>>> ValidatorNodeStore<'a, Txn> {
    fn activation_queue_read_cursor(
        &self,
    ) -> Result<LmdbReadCursor<'a, ActivationQueueKey, CompressedPublicKey>, ChainStorageError> {
        self.new_read_cursor(self.db_validator_activation_queue.clone())
    }

    fn exit_queue_read_cursor(
        &self,
    ) -> Result<LmdbReadCursor<'a, ExitQueueKey, ValidatorNodeEntry>, ChainStorageError> {
        self.new_read_cursor(self.db_validator_nodes_exit.clone())
    }

    fn registered_read_cursor(
        &self,
    ) -> Result<LmdbReadCursor<'a, ValidatorNodeStoreKey, ValidatorNodeEntry>, ChainStorageError> {
        self.new_read_cursor(self.db_validator_nodes.clone())
    }

    /// The number of validator nodes in the registered set (pending activation or active) for `sidechain_id`. Entries
    /// for other sidechains are not counted, so each sidechain has its own uncapped initial-validator phase.
    #[cfg(test)]
    pub fn count_registered(&self, sidechain_id: Option<&CompressedPublicKey>) -> Result<usize, ChainStorageError> {
        self.count_registered_up_to(sidechain_id, usize::MAX)
    }

    /// As [`Self::count_registered`], but stops counting at `limit`: the result is `min(count, limit)`. Callers that
    /// only need to know whether a threshold has been reached pass it as the limit so the scan stays O(limit) however
    /// large the registered set grows.
    pub fn count_registered_up_to(
        &self,
        sidechain_id: Option<&CompressedPublicKey>,
        limit: usize,
    ) -> Result<usize, ChainStorageError> {
        let sidechain_bytes = sid_as_slice(sidechain_id);
        let mut cursor = self.registered_read_cursor()?;
        if limit == 0 || !cursor.seek_range(sidechain_bytes)? {
            return Ok(0);
        }
        let mut count = 0usize;
        while let Some(key) = cursor.next_key()? {
            let sid = key.section_iter(VN_KEY_SECTIONS).next().ok_or_else(|| {
                ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::count_registered",
                    details: "Malformed validator node key".to_string(),
                }
            })?;
            if sid != sidechain_bytes {
                break;
            }
            count = count.saturating_add(1);
            if count >= limit {
                break;
            }
        }
        Ok(count)
    }

    fn new_read_cursor<K: FromKeyBytes, V: DeserializeOwned>(
        &self,
        db: DatabaseRef,
    ) -> Result<LmdbReadCursor<'a, K, V>, ChainStorageError> {
        let cursor = self.txn.cursor(db)?;
        let access = self.txn.access();
        let cursor = LmdbReadCursor::new(cursor, access);
        Ok(cursor)
    }

    /// Checks if the given validator node (by its public key and side chain ID)
    /// exists until a given `end_epoch`.
    pub fn vn_exists(
        &self,
        sidechain_id: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
        end_epoch: VnEpoch,
    ) -> Result<bool, ChainStorageError> {
        let key = create_vn_key(sidechain_id, public_key);
        let Some(vn) = lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes, &key)? else {
            return Ok(false);
        };

        Ok(vn.registration_epoch <= end_epoch)
    }

    /// Checks if the given validator node (by its public key and side chain ID)
    /// exists until a given `end_epoch`.
    pub fn is_vn_active(
        &self,
        sidechain_id: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
        end_epoch: VnEpoch,
    ) -> Result<bool, ChainStorageError> {
        let key = create_vn_key(sidechain_id, public_key);
        if let Some(vn) = lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes, &key)? {
            debug!(target: LOG_TARGET, "Found validator node in store: {} (activated: {}, end: {})", public_key, vn.activation_epoch, end_epoch);
            if vn.activation_epoch <= end_epoch {
                return Ok(true);
            }
        }

        debug!(target: LOG_TARGET, "Validator node not active under current store entry for {public_key}, checking exit queue");
        let Some(next_epoch) = end_epoch.as_u64().checked_add(1).map(VnEpoch) else {
            return Ok(false);
        };
        let prefix = create_exit_queue_prefix_key(sidechain_id, next_epoch);
        let mut cursor = self.exit_queue_read_cursor()?;
        if !cursor.seek_range(&prefix)? {
            return Ok(false);
        }
        let sidechain_bytes = sid_as_slice(sidechain_id);
        // TODO: This is O(n) where n is the number of validators in the exit queue for the sid after end_epoch.
        while let Some(key) = cursor.next_key()? {
            let mut sections = key.section_iter(EXIT_QUEUE_KEY_SECTIONS);
            let sidechain_pk = sections
                .next()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::is_vn_active",
                    details: "Malformed exit queue key".to_string(),
                })?;
            if sidechain_pk != sidechain_bytes {
                break;
            }

            let key_epoch = sections
                .next_be_u64()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::is_vn_active",
                    details: "Malformed exit queue key".to_string(),
                })?;

            let pk = sections
                .next()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::is_vn_active",
                    details: "Malformed exit queue key".to_string(),
                })?;
            if pk != public_key.as_bytes() {
                continue;
            }

            let (_, v) = cursor
                .current()?
                .expect("Cursor is not at a valid position in is_vn_active");

            debug!(target: LOG_TARGET, "Found validator node in exit queue: {public_key} (exit: {key_epoch}, end: {end_epoch})");
            return Ok(v.activation_epoch <= end_epoch);
        }

        debug!(target: LOG_TARGET, "Validator node not found in exit queue: {public_key}");
        Ok(false)
    }

    /// Returns true if the exit queue holds an exit for validator node `public_key` (in `sidechain_id`), created by the
    /// registration output with `commitment`, that has not taken effect by `end_epoch` (its exit epoch is later).
    ///
    /// Unlike [`Self::is_vn_active`], this is specific to one registration instance: a later registration of the same
    /// validator node is not matched.
    pub fn has_pending_exit(
        &self,
        sidechain_id: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
        commitment: &CompressedCommitment,
        end_epoch: VnEpoch,
    ) -> Result<bool, ChainStorageError> {
        // Exits at `end_epoch` or earlier have taken effect, so start at the next epoch
        let Some(next_epoch) = end_epoch.as_u64().checked_add(1).map(VnEpoch) else {
            return Ok(false);
        };
        let mut cursor = self.exit_queue_read_cursor()?;
        let prefix = create_exit_queue_prefix_key(sidechain_id, next_epoch);
        if !cursor.seek_range(&prefix)? {
            return Ok(false);
        }
        let sidechain_bytes = sid_as_slice(sidechain_id);
        // O(n) in the number of exits queued for the sidechain after `end_epoch`, like `is_vn_active`
        while let Some(key) = cursor.next_key()? {
            let mut sections = key.section_iter(EXIT_QUEUE_KEY_SECTIONS);
            let sid = sections
                .next()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::has_pending_exit",
                    details: "Malformed exit queue key".to_string(),
                })?;
            if sid != sidechain_bytes {
                break;
            }
            let _epoch = sections
                .next_be_u64()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::has_pending_exit",
                    details: "Malformed exit queue key".to_string(),
                })?;
            let pk = sections
                .next()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::has_pending_exit",
                    details: "Malformed exit queue key".to_string(),
                })?;
            if pk != public_key.as_bytes() {
                continue;
            }
            let (_, entry) = cursor
                .current()?
                .expect("Cursor is not at a valid position in has_pending_exit");
            if entry.commitment == *commitment {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn get_next_activation_epoch(
        &self,
        sidechain_id: Option<&CompressedPublicKey>,
        current_epoch: VnEpoch,
        initial_validators: usize,
        validators_per_epoch: usize,
    ) -> Result<VnEpoch, ChainStorageError> {
        // Node activates earliest in the next epoch
        let mut activation_epoch = current_epoch.saturating_add(VnEpoch(1));
        // If this sidechain has fewer than the initial validators, we activate all new validators in the next epoch.
        // The count is per sidechain: registrations on one sidechain must not end the initial phase of another.
        let len = self.count_registered_up_to(sidechain_id, initial_validators)?;
        if len < initial_validators {
            return Ok(activation_epoch);
        }

        if validators_per_epoch == 0 {
            return Err(ChainStorageError::InvalidQuery(
                "get_next_activation_epoch: validators_per_epoch is zero, an active epoch cannot be assigned to the \
                 validator"
                    .to_string(),
            ));
        }

        let sidechain_bytes = sid_as_slice(sidechain_id);
        let mut cursor = self.activation_queue_read_cursor()?;
        loop {
            let key = create_activation_key(sidechain_id, activation_epoch);
            if !cursor.seek_range(&key)? {
                break;
            }

            // next_key returns the landed key without moving the cursor, so count_dups below still counts it
            let landed = cursor
                .next_key()?
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::get_next_activation_epoch",
                    details: "seek_range returned true without a key".to_string(),
                })?;
            // No activations for this sidechain in this epoch
            let mut sections = landed.section_iter(ACTIVATION_QUEUE_KEY_SECTIONS);
            if sections.next() != Some(sidechain_bytes) || sections.next_be_u64() != Some(activation_epoch.as_u64()) {
                break;
            }

            // If there are less than the required number of validators in the queue for the epoch, we'll activate the
            // next validator in this epoch
            let num_queued = cursor.count_dups()?;
            if num_queued < validators_per_epoch {
                break;
            }
            activation_epoch = activation_epoch.as_u64().checked_add(1).map(VnEpoch).ok_or_else(|| {
                ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::get_next_activation_epoch",
                    details: "Activation epoch overflowed".to_string(),
                }
            })?;
        }

        Ok(activation_epoch)
    }

    /// Returns, for each validator node of sidechain `sid` with an exit at or after `end_epoch`, its first such exit
    /// queue entry, keyed by public key. The entry is `None` if that exit takes effect at `end_epoch`, i.e. the
    /// validator node is no longer active then.
    fn exits_from_epoch(
        &self,
        sid: &[u8; 32],
        end_epoch: VnEpoch,
    ) -> Result<HashMap<Vec<u8>, Option<ValidatorNodeEntry>>, ChainStorageError> {
        let mut exits = HashMap::new();
        let mut cursor = self.exit_queue_read_cursor()?;
        let prefix = create_exit_queue_prefix_key(Some(sid), end_epoch);
        if !cursor.seek_range(&prefix)? {
            return Ok(exits);
        }

        while let Some(key) = cursor.next_key()? {
            let mut sections = key.section_iter(EXIT_QUEUE_KEY_SECTIONS);
            let key_sid = sections
                .next()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::exits_from_epoch",
                    details: "Malformed exit queue key".to_string(),
                })?;

            if key_sid != sid {
                // No further entries for this sidechain
                break;
            }

            let key_epoch = sections
                .next_be_u64()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::exits_from_epoch",
                    details: "Malformed exit queue key".to_string(),
                })?;

            let key_pk = sections
                .next()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::exits_from_epoch",
                    details: "Malformed exit queue key".to_string(),
                })?;

            if exits.contains_key(key_pk) {
                continue;
            }
            let entry = if key_epoch > end_epoch.as_u64() {
                // PANIC: the current key exists because we are iterating over the keys in the exit queue
                let (_, v) = cursor
                    .current()?
                    .expect("Cursor is not at a valid position in exits_from_epoch");
                Some(v)
            } else {
                None
            };
            exits.insert(key_pk.to_vec(), entry);
        }

        Ok(exits)
    }

    /// Returns the entry for validator node `pk` (in sidechain `sid`) that activated in `activation_epoch`, if it is
    /// still registered or, according to `exits` (see [`Self::exits_from_epoch`]), it exits after the end epoch.
    ///
    /// An activation key belongs to one registration instance. `exit()` does not remove it, so after a validator
    /// node exits and registers again, its old activation key resolves (by public key) to the new entry. An entry is
    /// only returned under its own activation epoch, otherwise a re-registration would count as active from the
    /// old activation epoch onwards.
    fn get_by_activation(
        &self,
        sid: &[u8; 32],
        pk: &CompressedPublicKey,
        activation_epoch: VnEpoch,
        exits: &HashMap<Vec<u8>, Option<ValidatorNodeEntry>>,
    ) -> Result<Option<ValidatorNodeEntry>, ChainStorageError> {
        let key = create_vn_key_raw(sid, pk.as_bytes());
        if let Some(vn) = lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes, &key)? &&
            vn.activation_epoch == activation_epoch
        {
            return Ok(Some(vn));
        }
        // Not registered under this activation key, so look for its exit
        let exited = exits
            .get(pk.as_bytes())
            .cloned()
            .flatten()
            .filter(|vn| vn.activation_epoch == activation_epoch);
        Ok(exited)
    }

    /// Returns a set of <public key, shard id> tuples ordered by epoch of registration.
    /// This set contains no duplicates. If a duplicate registration is found, the last registration is included.
    pub fn get_entire_vn_set(&self, end_epoch: VnEpoch) -> Result<BTreeSet<ValidatorNodeEntry>, ChainStorageError> {
        // Nodes in db_validator_nodes are not ordered by epoch, meaning retreival until an end epoch will have to
        // search the entire database incl > end_epoch. Instead, we first gather all public keys from the
        // activation queue which is ordered by epoch.
        let selected_nodes = {
            let mut cursor = self.activation_queue_read_cursor()?;
            cursor.seek_first()?;

            let mut selected_nodes = Vec::new();
            while let Some(key) = cursor.next_key()? {
                let mut sections = key.section_iter(ACTIVATION_QUEUE_KEY_SECTIONS);
                let sidechain_pk = sections
                    .next()
                    .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                        function: "ValidatorNodeStore::get_entire_vn_set",
                        details: "Malformed activation queue key".to_string(),
                    })?;

                let activation_epoch =
                    sections
                        .next_be_u64()
                        .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                            function: "ValidatorNodeStore::get_entire_vn_set",
                            details: "Malformed activation queue key".to_string(),
                        })?;

                if activation_epoch > end_epoch.as_u64() {
                    // Continue because we want to find the next sidechain ID - ideally we'd seek to it but that would
                    // require an ordered sidechain index
                    continue;
                }
                let (_, pk) = cursor
                    .current()?
                    .expect("Cursor is not at a valid position in get_entire_vn_set");
                let count = cursor.count_dups()?;
                let mut pks = Vec::with_capacity(count);
                // Collect all the public keys for the <sid, epoch> pair
                pks.push(pk);
                while let Some((_, pk)) = cursor.next_dup()? {
                    pks.push(pk)
                }

                let mut sid = [0u8; 32];
                sid.copy_from_slice(sidechain_pk);
                selected_nodes.push((sid, VnEpoch(activation_epoch), pks));
            }
            selected_nodes
        };

        let mut nodes = BTreeSet::new();
        let mut exits_by_sid = HashMap::new();
        for (sid, key_activation_epoch, pks) in selected_nodes {
            if !exits_by_sid.contains_key(&sid) {
                exits_by_sid.insert(sid, self.exits_from_epoch(&sid, end_epoch)?);
            }
            let exits = exits_by_sid.get(&sid).expect("inserted above");
            for pk in pks {
                if let Some(vn) = self.get_by_activation(&sid, &pk, key_activation_epoch, exits)? {
                    nodes.insert(vn);
                }
            }
        }

        Ok(nodes)
    }

    /// Returns a set of <public key, shard id> tuples ordered by epoch of registration.
    /// This set contains no duplicates. If a duplicate registration is found, the last registration is included.
    pub fn get_vn_set(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        start_epoch: VnEpoch,
        end_epoch: VnEpoch,
    ) -> Result<BTreeSet<ValidatorNodeEntry>, ChainStorageError> {
        if end_epoch < start_epoch {
            return Err(ChainStorageError::InvalidQuery(format!(
                "get_vn_set: End epoch is less than start epoch: {end_epoch} < {start_epoch}"
            )));
        }

        let activations = {
            let mut cursor = self.activation_queue_read_cursor()?;
            let start_key = create_activation_key(sidechain_pk, start_epoch);
            if !cursor.seek_range(&start_key)? {
                return Ok(BTreeSet::new());
            }

            let mut activations = Vec::new();
            let sidechain_bytes = sid_as_slice(sidechain_pk);
            while let Some((key, pk)) = cursor.next()? {
                if key.get(..PK_SIZE).ok_or(ChainStorageError::InvalidOperation(
                    "Key bytes for output hash are too short".to_string(),
                ))? != sidechain_bytes
                {
                    // No further entries for this sidechain
                    break;
                }

                let activation_epoch = VnEpoch(key.to_be_u64(PK_SIZE)?);
                if activation_epoch < start_epoch {
                    continue;
                }
                if activation_epoch > end_epoch {
                    break;
                }
                activations.push((activation_epoch, pk));

                // Get remaining nodes from DUPSORT db within the same activation epoch
                while let Some((_, pk)) = cursor.next_dup()? {
                    activations.push((activation_epoch, pk));
                }
            }
            activations
        };

        let sid = sid_array(sidechain_pk);
        let exits = self.exits_from_epoch(&sid, end_epoch)?;
        let mut nodes = BTreeSet::new();
        for (activation_epoch, pk) in activations {
            if let Some(vn) = self.get_by_activation(&sid, &pk, activation_epoch, &exits)? {
                nodes.insert(vn);
            }
        }

        Ok(nodes)
    }

    pub fn get_activating_in_epoch(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        epoch: VnEpoch,
    ) -> Result<BTreeSet<ValidatorNodeEntry>, ChainStorageError> {
        let keys = {
            let mut cursor = self.activation_queue_read_cursor()?;
            let key = create_activation_key(sidechain_pk, epoch);
            if !cursor.seek_range(&key)? {
                return Ok(BTreeSet::new());
            }

            let num_keys = cursor.count_dups()?;
            let mut keys = Vec::with_capacity(num_keys);
            let sidechain_bytes = sid_as_slice(sidechain_pk);
            while let Some((key, pk)) = cursor.next_dup()? {
                if *key.get(..PK_SIZE).ok_or(ChainStorageError::InvalidOperation(
                    "Key bytes for output hash are too short".to_string(),
                ))? != *sidechain_bytes
                {
                    // No further entries for this sidechain
                    break;
                }
                if key.to_be_u64(PK_SIZE)? > epoch.as_u64() {
                    break;
                }

                keys.push(pk);
            }
            keys
        };

        debug!(target: LOG_TARGET, "Found {} activating validators in epoch {}", keys.len(), epoch);

        let sid = sid_array(sidechain_pk);
        let exits = self.exits_from_epoch(&sid, epoch)?;
        let mut validators = BTreeSet::new();
        for pk in keys {
            // An exited validator node is still reported under the epoch it activated in
            if let Some(vn) = self.get_by_activation(&sid, &pk, epoch, &exits)? {
                validators.insert(vn);
            }
        }

        Ok(validators)
    }

    pub fn get_exiting_in_epoch(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        epoch: VnEpoch,
    ) -> Result<BTreeSet<ValidatorNodeEntry>, ChainStorageError> {
        let mut cursor = self.exit_queue_read_cursor()?;
        let prefix = create_exit_queue_prefix_key(sidechain_pk, epoch);
        if !cursor.seek_range(&prefix)? {
            return Ok(BTreeSet::new());
        }

        let sidechain_bytes = sid_as_slice(sidechain_pk);
        let mut validators = BTreeSet::new();
        while let Some(key) = cursor.next_key()? {
            debug!(target: LOG_TARGET, "exit queue key: {key}");
            let mut sections = key.section_iter(EXIT_QUEUE_KEY_SECTIONS);
            let sid = sections
                .next()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::get_exiting_in_epoch",
                    details: "Malformed exit queue key".to_string(),
                })?;

            if sid != sidechain_bytes {
                // No further entries for this sidechain
                break;
            }

            let rec_epoch = sections
                .next_be_u64()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::get_exiting_in_epoch",
                    details: "Malformed exit queue key".to_string(),
                })?;
            if rec_epoch != epoch.as_u64() {
                debug!(target: LOG_TARGET, "No further entries for this epoch {epoch}, last rec epoch {rec_epoch}");
                // No further entries for this epoch
                break;
            }

            let (_, vn) = cursor
                .current()?
                .expect("Cursor is not at a valid position in get_exiting_in_epoch");
            debug!(target: LOG_TARGET, "Found exiting validator in epoch {}: {}", rec_epoch, vn.public_key);
            validators.insert(vn);
        }

        Ok(validators)
    }

    pub fn get_next_exit_epoch(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        epoch: VnEpoch,
        max_exits: usize,
    ) -> Result<VnEpoch, ChainStorageError> {
        if max_exits == 0 {
            return Err(ChainStorageError::InvalidQuery(
                "get_next_exit_epoch: max_exits is zero, an exit epoch cannot be assigned to the validator".to_string(),
            ));
        }

        let mut cursor = self.exit_queue_read_cursor()?;
        let prefix = create_exit_queue_prefix_key(sidechain_pk, epoch);
        if !cursor.seek_range(&prefix)? {
            return Ok(epoch);
        }

        let sidechain_bytes = sid_as_slice(sidechain_pk);
        let mut exit_count = 0usize;
        let mut exit_epoch = epoch;
        while let Some(key) = cursor.next_key()? {
            trace!(target: LOG_TARGET, "exit queue key: {key}");
            let mut sections = key.section_iter(EXIT_QUEUE_KEY_SECTIONS);
            let sid = sections
                .next()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::get_next_exit_epoch",
                    details: "Malformed exit queue key".to_string(),
                })?;

            if sid != sidechain_bytes {
                // No further entries for this sidechain
                break;
            }

            let rec_epoch = sections
                .next_be_u64()
                .ok_or_else(|| ChainStorageError::DataInconsistencyDetected {
                    function: "ValidatorNodeStore::get_next_exit_epoch",
                    details: "Malformed exit queue key".to_string(),
                })?;

            if rec_epoch == exit_epoch.as_u64() {
                exit_count = exit_count.saturating_add(1);
                if exit_count >= max_exits {
                    // Scan to the next epoch
                    exit_epoch = exit_epoch.as_u64().checked_add(1).map(VnEpoch).ok_or_else(|| {
                        ChainStorageError::DataInconsistencyDetected {
                            function: "ValidatorNodeStore::get_next_exit_epoch",
                            details: "Exit epoch overflowed".to_string(),
                        }
                    })?;
                    exit_count = 0;
                    if !cursor.seek_range(&create_exit_queue_prefix_key(sidechain_pk, exit_epoch))? {
                        break;
                    }
                }
            } else {
                // Epoch has changed - first check if the previous epoch was below the max_exits
                if exit_count < max_exits {
                    break;
                }
                exit_epoch = VnEpoch(rec_epoch);
                exit_count = 1;
            }
        }

        Ok(exit_epoch)
    }

    pub fn get(
        &self,
        sidechain_pk: Option<&CompressedPublicKey>,
        public_key: &CompressedPublicKey,
    ) -> Result<Option<ValidatorNodeEntry>, ChainStorageError> {
        let key = create_vn_key(sidechain_pk, public_key);
        let vn = lmdb_get::<_, ValidatorNodeEntry>(self.txn, &self.db_validator_nodes, &key)?;
        Ok(vn)
    }
}

fn create_vn_key(
    sidechain_pk: Option<&CompressedPublicKey>,
    public_key: &CompressedPublicKey,
) -> ValidatorNodeStoreKey {
    create_vn_key_raw(sid_as_slice(sidechain_pk), public_key.as_bytes())
}
fn create_vn_key_raw(sidechain_pk: &[u8], public_key: &[u8]) -> ValidatorNodeStoreKey {
    ValidatorNodeStoreKey::try_from_parts(&[sidechain_pk, public_key])
        .expect("create_vn_key_raw: Composite key length is incorrect")
}

fn create_exit_queue_key(
    sidechain_pk: Option<&CompressedPublicKey>,
    epoch: VnEpoch,
    public_key: &CompressedPublicKey,
) -> ExitQueueKey {
    ExitQueueKey::try_from_parts(&[
        sid_as_slice(sidechain_pk),
        epoch.to_be_bytes().as_slice(),
        public_key.as_bytes(),
    ])
    .expect("create_exit_queue_key: Composite key length is incorrect")
}

fn create_exit_queue_prefix_key<B: ByteArray>(sidechain_pk: Option<&B>, epoch: VnEpoch) -> [u8; PK_SIZE + U64_SIZE] {
    let mut buf = [0u8; PK_SIZE + U64_SIZE];
    if let Some(pk) = sidechain_pk {
        buf.get_mut(..PK_SIZE)
            .expect("Should exists")
            .copy_from_slice(pk.as_bytes());
    }
    buf.get_mut(PK_SIZE..)
        .expect("Should exists")
        .copy_from_slice(&epoch.to_be_bytes());
    buf
}

/// <spending block hash, spent output hash>
fn create_cancel_key(block_hash: &[u8], output_hash: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(block_hash.len().saturating_add(output_hash.len()));
    key.extend_from_slice(block_hash);
    key.extend_from_slice(output_hash);
    key
}

fn create_activation_key(sidechain_pk: Option<&CompressedPublicKey>, epoch: VnEpoch) -> ActivationQueueKey {
    ActivationQueueKey::try_from_parts(&[sid_as_slice(sidechain_pk), &epoch.to_be_bytes()])
        .expect("create_activation_key: Composite key length is incorrect")
}

fn sid_as_slice(sidechain_pk: Option<&CompressedPublicKey>) -> &[u8] {
    sidechain_pk.map_or([0u8; 32].as_slice(), |pk| pk.as_bytes())
}

fn sid_array(sidechain_pk: Option<&CompressedPublicKey>) -> [u8; PK_SIZE] {
    let mut sid = [0u8; PK_SIZE];
    sid.copy_from_slice(sid_as_slice(sidechain_pk));
    sid
}

#[cfg(test)]
mod tests {
    // Overflow in test code panics, which is the desired failure mode for a test.
    #![allow(clippy::arithmetic_side_effects)]
    #![allow(clippy::indexing_slicing)]
    use lmdb_zero::db;
    use tari_common_types::types::CompressedCommitment;
    use tari_test_utils::unpack_enum;

    use super::*;
    use crate::{
        chain_storage::tests::temp_db::TempLmdbDatabase,
        test_helpers::{make_hash, new_public_key},
    };

    const DBS: &[(&str, db::Flags)] = &[
        ("validator_node_store", db::CREATE),
        ("validator_node_activation_queue", db::DUPSORT),
        ("validator_node_exit_queue", db::CREATE),
        ("validator_node_cancelled", db::CREATE),
    ];

    fn create_store<'a, Txn: Deref<Target = ConstTransaction<'a>>>(
        db: &TempLmdbDatabase,
        txn: &'a Txn,
    ) -> ValidatorNodeStore<'a, Txn> {
        let store_db = db.get_db(DBS[0].0).clone();
        let activation_queue = db.get_db(DBS[1].0).clone();
        let exit_db = db.get_db(DBS[2].0).clone();
        let cancelled_db = db.get_db(DBS[3].0).clone();
        ValidatorNodeStore::new(txn, store_db, activation_queue, exit_db, cancelled_db)
    }

    mod count_registered {
        use super::*;

        #[test]
        fn it_counts_per_sidechain_and_keeps_the_initial_phase_per_sidechain() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let sidechain = new_public_key();
            // Three validator nodes on `sidechain`, all queued to activate in epoch 6
            insert_n_vns(&store, 6, 0, 3, Some(&sidechain));
            assert_eq!(store.count_registered(Some(&sidechain)).unwrap(), 3);
            assert_eq!(store.count_registered_up_to(Some(&sidechain), 2).unwrap(), 2);
            assert_eq!(store.count_registered_up_to(Some(&sidechain), 0).unwrap(), 0);
            assert_eq!(store.count_registered(None).unwrap(), 0);
            assert_eq!(store.count_registered(Some(&new_public_key())).unwrap(), 0);

            // `sidechain` is past its initial phase (2 initial validators) and epoch 6 is full (1 per epoch), so the
            // next activation there is pushed to epoch 7 ...
            let next = store
                .get_next_activation_epoch(Some(&sidechain), VnEpoch(5), 2, 1)
                .unwrap();
            assert_eq!(next, VnEpoch(7));
            // ... while the default sidechain, with no registrations, is still in its initial phase and activates in
            // the next epoch regardless of the other sidechain's registrations.
            let next = store.get_next_activation_epoch(None, VnEpoch(5), 2, 1).unwrap();
            assert_eq!(next, VnEpoch(6));
        }
    }

    mod get_next_activation_epoch {
        use super::*;

        /// A random sidechain key that sorts after the default (all zero) sidechain
        fn sidechain_after_default() -> CompressedPublicKey {
            loop {
                let pk = new_public_key();
                if pk.as_bytes()[0] != 0 {
                    return pk;
                }
            }
        }

        #[test]
        fn it_activates_in_an_empty_epoch_before_a_full_later_epoch() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let sidechain = new_public_key();
            insert_n_vns(&store, 10, 0, 2, Some(&sidechain));

            let next = store
                .get_next_activation_epoch(Some(&sidechain), VnEpoch(5), 1, 2)
                .unwrap();
            assert_eq!(next, VnEpoch(6));
        }

        #[test]
        fn it_ignores_a_full_epoch_on_a_later_sidechain() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let other = sidechain_after_default();
            // The default sidechain is past its initial phase, and the seek for it lands on `other`'s full epoch 6
            insert_n_vns(&store, 3, 0, 1, None);
            insert_n_vns(&store, 6, 0, 1, Some(&other));

            let next = store.get_next_activation_epoch(None, VnEpoch(5), 1, 1).unwrap();
            assert_eq!(next, VnEpoch(6));
        }

        #[test]
        fn it_activates_in_the_next_epoch_when_the_seek_passes_the_last_key() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let sidechain = new_public_key();
            insert_n_vns(&store, 3, 0, 1, Some(&sidechain));

            let next = store
                .get_next_activation_epoch(Some(&sidechain), VnEpoch(5), 1, 1)
                .unwrap();
            assert_eq!(next, VnEpoch(6));
        }

        #[test]
        fn it_skips_consecutive_full_epochs() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let sidechain = new_public_key();
            // Epochs 6, 7 and 8 are full, epoch 9 has room
            insert_n_vns(&store, 6, 0, 2, Some(&sidechain));
            insert_n_vns(&store, 7, 0, 2, Some(&sidechain));
            insert_n_vns(&store, 8, 0, 2, Some(&sidechain));
            insert_n_vns(&store, 9, 0, 1, Some(&sidechain));

            let next = store
                .get_next_activation_epoch(Some(&sidechain), VnEpoch(5), 1, 2)
                .unwrap();
            assert_eq!(next, VnEpoch(9));
        }

        #[test]
        fn it_does_not_count_another_sidechains_validators_in_the_same_epoch() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let other = sidechain_after_default();
            // Epoch 6 is full on the default sidechain; epoch 7 is full only on `other`
            insert_n_vns(&store, 6, 0, 2, None);
            insert_n_vns(&store, 7, 0, 2, Some(&other));

            let next = store.get_next_activation_epoch(None, VnEpoch(5), 1, 2).unwrap();
            assert_eq!(next, VnEpoch(7));
        }

        #[test]
        fn it_assigns_first_empty_epoch_and_stops_at_sidechain_boundary_in_get_next_activation_epoch() {
            // Same-sidechain empty epochs (6, 7, 8) are not skipped when a later epoch (9) is full.
            {
                let db = TempLmdbDatabase::with_dbs(DBS);
                let txn = db.write_transaction();
                let store = create_store(&db, &txn);

                // Register 2 VNs in epoch 1 so the default sidechain (`None`) completes its initial_validators=2 phase.
                insert_n_vns(&store, 1, 0, 2, None);
                // Queue 1 VN in epoch 9 (`validators_per_epoch = 1`), leaving epochs 6, 7, 8 empty.
                insert_n_vns(&store, 9, 0, 1, None);

                let assigned_epoch = store.get_next_activation_epoch(None, VnEpoch(5), 2, 1).unwrap();
                assert_eq!(assigned_epoch, VnEpoch(6));
            }

            // Cross-sidechain seek landing on another sidechain's full key stops at the sidechain boundary.
            {
                let db = TempLmdbDatabase::with_dbs(DBS);
                let txn = db.write_transaction();
                let store = create_store(&db, &txn);
                let sidechain = sidechain_after_default();

                // Default sidechain (`None`, prefix `[0u8; 32]`) has 2 VNs in epoch 1 (past initial_validators = 2).
                insert_n_vns(&store, 1, 0, 2, None);
                // `sidechain` (non-zero 32-byte key > `[0u8; 32]`) has 1 VN in epoch 6 (`>= validators_per_epoch = 1`).
                insert_n_vns(&store, 6, 0, 1, Some(&sidechain));

                let assigned_epoch = store.get_next_activation_epoch(None, VnEpoch(5), 2, 1).unwrap();
                assert_eq!(assigned_epoch, VnEpoch(6));
            }
        }
    }

    mod cancel_registration {
        use super::*;

        #[test]
        fn it_removes_the_entry_and_restores_it_on_undo() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let entry = insert_n_vns(&store, 3, 0, 1, None).remove(0);
            let output_hash = make_hash(b"registration output");
            let block = make_hash(b"spending block");

            // A different registration instance (commitment) does not cancel this entry
            let other = CompressedCommitment::from_compressed_key(new_public_key());
            assert!(
                !store
                    .cancel_registration(None, &entry.public_key, &other, &block, &output_hash)
                    .unwrap()
            );
            assert_eq!(store.get(None, &entry.public_key).unwrap(), Some(entry.clone()));

            assert!(
                store
                    .cancel_registration(None, &entry.public_key, &entry.commitment, &block, &output_hash)
                    .unwrap()
            );
            assert_eq!(store.get(None, &entry.public_key).unwrap(), None);
            assert_eq!(store.count_registered(None).unwrap(), 0);
            assert!(store.get_vn_set(None, VnEpoch(1), VnEpoch(5)).unwrap().is_empty());
            // Nothing left to cancel
            assert!(
                !store
                    .cancel_registration(None, &entry.public_key, &entry.commitment, &block, &output_hash)
                    .unwrap()
            );

            // The record is specific to the spending block
            assert!(
                !store
                    .undo_cancel_registration(&make_hash(b"other block"), &output_hash)
                    .unwrap()
            );
            assert!(store.undo_cancel_registration(&block, &output_hash).unwrap());
            assert_eq!(store.get(None, &entry.public_key).unwrap(), Some(entry.clone()));
            assert_eq!(store.get_vn_set(None, VnEpoch(1), VnEpoch(5)).unwrap().len(), 1);
            // The record is consumed
            assert!(!store.undo_cancel_registration(&block, &output_hash).unwrap());
        }

        #[test]
        fn a_re_mined_identical_registration_can_be_cancelled_again_and_both_cancels_undone_in_order() {
            // The same registration output (hash H) is mined in block A, cancelled in block B, mined again
            // byte-identically in block C and cancelled again in block D. Records are keyed by (spending block, H), so
            // the second cancel does not collide with the first, and rewinding D, C, B restores and removes the right
            // instances.
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let entry = insert_n_vns(&store, 3, 0, 1, None).remove(0);
            let h = make_hash(b"registration output H");
            let (block_b, block_d) = (make_hash(b"block B"), make_hash(b"block D"));

            assert!(
                store
                    .cancel_registration(None, &entry.public_key, &entry.commitment, &block_b, &h)
                    .unwrap()
            );
            // Block C re-mines H: a fresh entry for the same output (with a later activation epoch)
            let re_mined = ValidatorNodeEntry {
                activation_epoch: VnEpoch(7),
                ..entry.clone()
            };
            store.insert(&re_mined).unwrap();
            // Block D cancels it again: no key collision with block B's record
            assert!(
                store
                    .cancel_registration(None, &entry.public_key, &entry.commitment, &block_d, &h)
                    .unwrap()
            );
            assert_eq!(store.get(None, &entry.public_key).unwrap(), None);

            // Rewind D: the re-mined instance is back
            assert!(store.undo_cancel_registration(&block_d, &h).unwrap());
            assert_eq!(store.get(None, &entry.public_key).unwrap(), Some(re_mined));
            // Rewind C: the re-mined registration output is removed
            assert!(
                store
                    .delete_registration(None, &entry.public_key, &entry.commitment)
                    .unwrap()
            );
            assert_eq!(store.get(None, &entry.public_key).unwrap(), None);
            // Rewind B: the original instance is back, untouched by C's rewind
            assert!(store.undo_cancel_registration(&block_b, &h).unwrap());
            assert_eq!(store.get(None, &entry.public_key).unwrap(), Some(entry));
        }
    }

    fn insert_n_vns(
        store: &ValidatorNodeStore<'_, WriteTransaction<'_>>,
        start_epoch: u64,
        epoch_increment: u64,
        n: usize,
        sidechain_id: Option<&CompressedPublicKey>,
    ) -> Vec<ValidatorNodeEntry> {
        let mut nodes = Vec::with_capacity(n);
        for i in 0..n {
            let public_key = new_public_key();
            let shard_key = make_hash(public_key.as_bytes());
            let start_epoch = VnEpoch(start_epoch + (i as u64 * epoch_increment));
            let entry = ValidatorNodeEntry {
                public_key: public_key.clone(),
                shard_key,
                commitment: CompressedCommitment::from_compressed_key(new_public_key()),
                activation_epoch: start_epoch,
                sidechain_public_key: sidechain_id.cloned(),
                ..Default::default()
            };
            store.insert(&entry).unwrap();
            nodes.push(entry);
        }
        nodes.sort_by(|a, b| {
            a.sidechain_public_key
                .cmp(&b.sidechain_public_key)
                .then(a.shard_key.cmp(&b.shard_key))
        });
        nodes
    }

    mod insert {
        use super::*;

        #[test]
        fn it_inserts_validator_nodes() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 3, None);
            let set = store.get_vn_set(None, VnEpoch(1), VnEpoch(3)).unwrap();
            for (i, node) in set.iter().enumerate() {
                assert_eq!(*node, nodes[i]);
            }
            assert_eq!(set.len(), 3);
        }

        #[test]
        fn it_does_not_allow_duplicate_entries() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let p1 = new_public_key();
            let entry = ValidatorNodeEntry {
                shard_key: make_hash(p1.as_bytes()),
                public_key: p1,
                commitment: CompressedCommitment::from_compressed_key(new_public_key()),
                ..Default::default()
            };
            store.insert(&entry).unwrap();
            let err = store.insert(&entry).unwrap_err();
            unpack_enum!(ChainStorageError::KeyExists { .. } = err);
        }

        #[test]
        fn it_returns_key_exists_if_duplicate_inserted() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 3, None);
            // Node 0 and 1 re-register at height 4

            let s0 = make_hash(nodes[0].shard_key);
            let err = store
                .insert(&ValidatorNodeEntry {
                    public_key: nodes[0].public_key.clone(),
                    shard_key: s0,
                    commitment: CompressedCommitment::from_compressed_key(new_public_key().clone()),
                    ..Default::default()
                })
                .unwrap_err();
            assert!(matches!(err, ChainStorageError::KeyExists { .. }));
        }
    }

    mod get {
        use super::*;

        #[test]
        fn it_returns_the_validator_node() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 3, None);

            let s = store.get(None, &nodes[0].public_key).unwrap().unwrap();
            assert_eq!(s, nodes[0]);
        }
    }

    mod activating_in_epoch {
        use super::*;

        #[test]
        fn it_returns_vns_activating_in_epoch() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 3, None);
            let nodes2 = insert_n_vns(&store, 10, 0, 4, None);
            let sid = new_public_key();
            let nodes3 = insert_n_vns(&store, 1, 0, 3, Some(&sid));

            let epoch = VnEpoch(1);
            let activating = store.get_activating_in_epoch(None, epoch).unwrap();
            assert_eq!(activating.len(), 3);
            for (i, node) in activating.iter().enumerate() {
                assert_eq!(*node, nodes[i]);
            }

            for epoch in 2..10 {
                let activating = store.get_activating_in_epoch(None, VnEpoch(epoch)).unwrap();
                assert_eq!(activating.len(), 0);
            }

            let epoch = VnEpoch(10);
            let activating = store.get_activating_in_epoch(None, epoch).unwrap();
            assert_eq!(activating.len(), 4);
            for (i, node) in activating.iter().enumerate() {
                assert_eq!(*node, nodes2[i]);
            }

            let epoch = VnEpoch(1);
            let activating = store.get_activating_in_epoch(Some(&sid), epoch).unwrap();
            assert_eq!(activating.len(), 3);
            for (i, node) in activating.iter().enumerate() {
                assert_eq!(*node, nodes3[i]);
            }
        }
    }

    mod get_exiting_in_epoch {
        use super::*;
        use crate::test_helpers::make_hash2;

        #[test]
        fn it_returns_vns_exiting() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 3, None);
            let nodes2 = insert_n_vns(&store, 10, 0, 4, None);
            let sid = new_public_key();
            let nodes3 = insert_n_vns(&store, 1, 0, 3, Some(&sid));

            assert!(store.is_vn_active(None, &nodes[0].public_key, VnEpoch(1)).unwrap());
            assert!(!store.is_vn_active(None, &nodes2[0].public_key, VnEpoch(1)).unwrap());
            assert!(store.is_vn_active(None, &nodes2[0].public_key, VnEpoch(11)).unwrap());
            assert!(
                store
                    .is_vn_active(Some(&sid), &nodes3[0].public_key, VnEpoch(3))
                    .unwrap()
            );

            // Exit some nodes
            store.exit(None, &nodes[0].public_key, VnEpoch(11)).unwrap();
            store.exit(None, &nodes[0].public_key, VnEpoch(11)).unwrap_err();

            store.exit(None, &nodes[1].public_key, VnEpoch(11)).unwrap();
            store.exit(None, &nodes2[0].public_key, VnEpoch(110)).unwrap();
            store.exit(None, &nodes2[1].public_key, VnEpoch(110)).unwrap();
            store.exit(Some(&sid), &nodes3[0].public_key, VnEpoch(11)).unwrap();
            store.exit(Some(&sid), &nodes3[1].public_key, VnEpoch(11)).unwrap();

            let next_exit_epoch = store.get_next_exit_epoch(None, VnEpoch(11), 2).unwrap();
            assert_eq!(next_exit_epoch, VnEpoch(12));

            assert!(store.is_vn_active(None, &nodes[0].public_key, VnEpoch(9)).unwrap());
            assert!(!store.is_vn_active(None, &nodes[0].public_key, VnEpoch(12)).unwrap());

            let exiting = store.get_exiting_in_epoch(None, VnEpoch(11)).unwrap();
            assert_eq!(exiting.len(), 2);
            for (i, node) in exiting.iter().enumerate() {
                assert_eq!(*node, nodes[i]);
            }
            assert!(store.is_vn_active(None, &nodes[0].public_key, VnEpoch(10)).unwrap());
            assert!(!store.is_vn_active(None, &nodes[0].public_key, VnEpoch(11)).unwrap());

            let exiting = store.get_exiting_in_epoch(None, VnEpoch(110)).unwrap();
            assert_eq!(exiting.len(), 2);
            for (i, node) in exiting.iter().enumerate() {
                assert_eq!(*node, nodes2[i]);
            }
            assert!(store.is_vn_active(None, &nodes2[0].public_key, VnEpoch(109)).unwrap());
            assert!(!store.is_vn_active(None, &nodes2[0].public_key, VnEpoch(110)).unwrap());

            let exiting = store.get_exiting_in_epoch(Some(&sid), VnEpoch(10)).unwrap();
            assert_eq!(exiting.len(), 0);
            let exiting = store.get_exiting_in_epoch(Some(&sid), VnEpoch(11)).unwrap();
            assert_eq!(exiting.len(), 2);
            for (i, node) in exiting.iter().enumerate() {
                assert_eq!(*node, nodes3[i]);
            }
            assert!(
                store
                    .is_vn_active(Some(&sid), &nodes3[0].public_key, VnEpoch(10))
                    .unwrap()
            );
            assert!(
                !store
                    .is_vn_active(Some(&sid), &nodes3[0].public_key, VnEpoch(11))
                    .unwrap()
            );
        }

        #[test]
        fn it_returns_then_next_exit_epoch() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 3, None);
            let nodes2 = insert_n_vns(&store, 10, 0, 4, None);
            let sid = new_public_key();
            let nodes3 = insert_n_vns(&store, 1, 0, 3, Some(&sid));
            let nodes4 = insert_n_vns(&store, 1, 0, 3, None);

            // Empty
            let next_exit_epoch = store.get_next_exit_epoch(None, VnEpoch(10), 2).unwrap();
            assert_eq!(next_exit_epoch, VnEpoch(10));

            // Exit some nodes
            store.exit(None, &nodes[0].public_key, VnEpoch(11)).unwrap();
            store.exit(None, &nodes[1].public_key, VnEpoch(11)).unwrap();
            store.exit(None, &nodes2[0].public_key, VnEpoch(12)).unwrap();
            store.exit(None, &nodes2[1].public_key, VnEpoch(12)).unwrap();
            store.exit(None, &nodes4[0].public_key, VnEpoch(13)).unwrap();
            store.exit(None, &nodes4[1].public_key, VnEpoch(13)).unwrap();
            store.exit(Some(&sid), &nodes3[0].public_key, VnEpoch(11)).unwrap();
            store.exit(Some(&sid), &nodes3[1].public_key, VnEpoch(11)).unwrap();

            let next_exit_epoch = store.get_next_exit_epoch(None, VnEpoch(11), 2).unwrap();
            assert_eq!(next_exit_epoch, VnEpoch(14));

            store.undo_exit(None, VnEpoch(11), &nodes4[0].public_key).unwrap();
            assert!(
                store
                    .undo_exit(None, VnEpoch(11), &Default::default())
                    .unwrap_err()
                    .is_value_not_found()
            );
            assert!(
                store
                    .undo_exit(None, VnEpoch(110), &Default::default())
                    .unwrap_err()
                    .is_value_not_found()
            );

            let next_exit_epoch = store.get_next_exit_epoch(None, VnEpoch(11), 2).unwrap();
            assert_eq!(next_exit_epoch, VnEpoch(13));
        }

        #[test]
        fn it_allows_register_exit_register() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 3, None);
            // Exit some nodes
            store.exit(None, &nodes[0].public_key, VnEpoch(10)).unwrap();

            let public_key = nodes[0].public_key.clone();
            let shard_key = make_hash2(public_key.as_bytes(), [1u8]);
            let start_epoch = VnEpoch(15);
            let entry = ValidatorNodeEntry {
                public_key: public_key.clone(),
                shard_key,
                commitment: CompressedCommitment::from_compressed_key(new_public_key()),
                activation_epoch: start_epoch,
                sidechain_public_key: None,
                ..Default::default()
            };
            store.insert(&entry).unwrap();

            assert!(store.is_vn_active(None, &public_key, VnEpoch(15)).unwrap());

            let next_exit_epoch = store.get_next_exit_epoch(None, VnEpoch(15), 2).unwrap();
            assert_eq!(next_exit_epoch, VnEpoch(15));
        }

        #[test]
        fn undo_exit_returns_not_found_without_looping_when_seek_passes_last_exit_or_max_epoch() {
            use std::{sync::mpsc, thread, time::Duration};

            let (ready_tx, ready_rx) = mpsc::channel();
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                let db = TempLmdbDatabase::with_dbs(DBS);
                let txn = db.write_transaction();
                let store = create_store(&db, &txn);
                // Only default-sidechain exits exist, so seeking past epoch 13 reaches the end of the exit-queue
                // B-tree.
                let nodes = insert_n_vns(&store, 1, 0, 3, None);
                store.exit(None, &nodes[0].public_key, VnEpoch(11)).unwrap();
                store.exit(None, &nodes[1].public_key, VnEpoch(13)).unwrap();
                let _ignore = ready_tx.send(());

                let past_end = store.undo_exit(None, VnEpoch(110), &Default::default());
                assert!(past_end.unwrap_err().is_value_not_found());

                // Undoing an exit queued in a later epoch (13) from min_epoch (11) restores it and preserves epoch 11.
                store.undo_exit(None, VnEpoch(11), &nodes[1].public_key).unwrap();
                assert_eq!(store.get(None, &nodes[1].public_key).unwrap(), Some(nodes[1].clone()));
                assert_eq!(store.get_exiting_in_epoch(None, VnEpoch(13)).unwrap().len(), 0);
                assert_eq!(store.get_exiting_in_epoch(None, VnEpoch(11)).unwrap().len(), 1);

                // Also verify termination when another validator sits at VnEpoch(u64::MAX).
                store.exit(None, &nodes[2].public_key, VnEpoch(u64::MAX)).unwrap();
                let at_max = store.undo_exit(None, VnEpoch(u64::MAX), &Default::default());
                assert!(at_max.unwrap_err().is_value_not_found());

                let _ignore = tx.send(());
            });

            ready_rx.recv().expect("worker panicked during LMDB setup");
            rx.recv_timeout(Duration::from_secs(5))
                .expect("undo_exit hung instead of returning ValueNotFound");
        }

        #[test]
        fn is_vn_active_matches_set_queries_across_re_registration_and_multiple_exits() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let first = insert_n_vns(&store, 1, 0, 1, None).remove(0);
            let public_key = first.public_key.clone();
            store.exit(None, &public_key, VnEpoch(10)).unwrap();

            let second = ValidatorNodeEntry {
                public_key: public_key.clone(),
                shard_key: make_hash2(public_key.as_bytes(), [1u8]),
                commitment: CompressedCommitment::from_compressed_key(new_public_key()),
                activation_epoch: VnEpoch(15),
                registration_epoch: VnEpoch(12),
                sidechain_public_key: None,
                ..Default::default()
            };
            store.insert(&second).unwrap();

            // While the second registration is stored in db_validator_nodes (activating at 15), historical epochs
            // [1, 10) where the first registration was active must still report active, matching get_entire_vn_set.
            for epoch in [0u64, 1, 5, 9, 10, 12, 14, 15, 18] {
                let epoch = VnEpoch(epoch);
                let in_set = store
                    .get_entire_vn_set(epoch)
                    .unwrap()
                    .iter()
                    .any(|vn| vn.public_key == public_key);
                assert_eq!(
                    store.is_vn_active(None, &public_key, epoch).unwrap(),
                    in_set,
                    "is_vn_active disagreed with get_entire_vn_set at {epoch}"
                );
            }

            // Exit the second registration as well and check across both intervals and past the end of the exit queue.
            store.exit(None, &public_key, VnEpoch(20)).unwrap();
            for (epoch, expected) in [
                (0u64, false),
                (1, true),
                (9, true),
                (10, false),
                (14, false),
                (15, true),
                (19, true),
                (20, false),
                (25, false),
                (u64::MAX, false),
            ] {
                let epoch = VnEpoch(epoch);
                assert_eq!(
                    store.is_vn_active(None, &public_key, epoch).unwrap(),
                    expected,
                    "unexpected is_vn_active result at {epoch}"
                );
            }
        }

        #[test]
        fn max_epoch_exit_boundary_terminates_and_marks_exit_applied() {
            use std::{sync::mpsc, thread, time::Duration};

            let (ready_tx, ready_rx) = mpsc::channel();
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                let db = TempLmdbDatabase::with_dbs(DBS);
                let txn = db.write_transaction();
                let store = create_store(&db, &txn);
                let node = insert_n_vns(&store, 1, 0, 1, None).remove(0);
                store.exit(None, &node.public_key, VnEpoch(u64::MAX)).unwrap();
                let _ignore = ready_tx.send(());

                assert!(
                    store
                        .has_pending_exit(None, &node.public_key, &node.commitment, VnEpoch(u64::MAX - 1))
                        .unwrap()
                );
                assert!(
                    !store
                        .has_pending_exit(None, &node.public_key, &node.commitment, VnEpoch(u64::MAX))
                        .unwrap()
                );

                let err = store.get_next_exit_epoch(None, VnEpoch(u64::MAX), 1).unwrap_err();
                assert!(matches!(err, ChainStorageError::DataInconsistencyDetected { .. }));

                let _ignore = tx.send(());
            });

            ready_rx.recv().expect("worker panicked during LMDB setup");
            rx.recv_timeout(Duration::from_secs(5))
                .expect("get_next_exit_epoch hung at VnEpoch(u64::MAX)");
        }
    }

    mod get_entire_vn_set {
        use super::*;

        #[test]
        fn a_re_registration_is_not_active_before_its_own_activation_epoch() {
            // register (activates at 1) -> exit (at 10) -> register again (activates at 15). `exit()` leaves the old
            // activation key (1, pk) in place, and it resolves by public key to the new entry; in between the exit
            // and the new activation the validator node must not be in the set.
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 1, None);
            let public_key = nodes[0].public_key.clone();
            store.exit(None, &public_key, VnEpoch(10)).unwrap();
            let entry = ValidatorNodeEntry {
                public_key: public_key.clone(),
                shard_key: crate::test_helpers::make_hash2(public_key.as_bytes(), [1u8]),
                commitment: CompressedCommitment::from_compressed_key(new_public_key()),
                activation_epoch: VnEpoch(15),
                sidechain_public_key: None,
                ..Default::default()
            };
            store.insert(&entry).unwrap();

            // Still active under the first registration until its exit takes effect
            let set = store.get_entire_vn_set(VnEpoch(5)).unwrap();
            assert_eq!(set.len(), 1);
            assert_eq!(set.iter().next().unwrap().activation_epoch, VnEpoch(1));
            // Between the exit and the new activation: not in the set
            assert!(store.get_entire_vn_set(VnEpoch(12)).unwrap().is_empty());
            // These two must not report the second registration under the first's activation epoch either
            assert!(
                store
                    .get_vn_set(None, VnEpoch(0), VnEpoch(12))
                    .unwrap()
                    .iter()
                    .all(|vn| vn.activation_epoch != VnEpoch(15))
            );
            assert!(
                store
                    .get_activating_in_epoch(None, VnEpoch(1))
                    .unwrap()
                    .iter()
                    .all(|vn| vn.activation_epoch != VnEpoch(15))
            );
            // From the new activation epoch: in the set, once
            let set = store.get_entire_vn_set(VnEpoch(15)).unwrap();
            assert_eq!(set.len(), 1);
            assert_eq!(set.iter().next().unwrap().activation_epoch, VnEpoch(15));
            assert_eq!(store.get_activating_in_epoch(None, VnEpoch(15)).unwrap().len(), 1);
        }

        #[test]
        fn the_set_queries_agree_with_several_exited_validator_nodes() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let sidechain = new_public_key();
            let [a, b] = <[ValidatorNodeEntry; 2]>::try_from(insert_n_vns(&store, 1, 0, 2, None)).unwrap();
            let [c, d] = <[ValidatorNodeEntry; 2]>::try_from(insert_n_vns(&store, 2, 0, 2, None)).unwrap();
            let e = insert_n_vns(&store, 1, 0, 1, Some(&sidechain)).remove(0);
            store.exit(None, &a.public_key, VnEpoch(10)).unwrap();
            store.exit(None, &b.public_key, VnEpoch(20)).unwrap();
            store.exit(None, &d.public_key, VnEpoch(10)).unwrap();
            store.exit(Some(&sidechain), &e.public_key, VnEpoch(20)).unwrap();
            // d registers again
            let d2 = ValidatorNodeEntry {
                commitment: CompressedCommitment::from_compressed_key(new_public_key()),
                activation_epoch: VnEpoch(15),
                ..d.clone()
            };
            store.insert(&d2).unwrap();

            let keys = |set: BTreeSet<ValidatorNodeEntry>| {
                let mut keys = set
                    .into_iter()
                    .map(|vn| (vn.public_key, vn.activation_epoch))
                    .collect::<Vec<_>>();
                keys.sort();
                keys
            };
            let expected = |nodes: &[&ValidatorNodeEntry]| {
                let mut keys = nodes
                    .iter()
                    .map(|vn| (vn.public_key.clone(), vn.activation_epoch))
                    .collect::<Vec<_>>();
                keys.sort();
                keys
            };
            for (epoch, active) in [
                (5, vec![&a, &b, &c, &d]),
                (10, vec![&b, &c]),
                (15, vec![&b, &c, &d2]),
                (25, vec![&c, &d2]),
            ] {
                let epoch = VnEpoch(epoch);
                assert_eq!(
                    keys(store.get_vn_set(None, VnEpoch(0), epoch).unwrap()),
                    expected(&active)
                );
                let mut all = active.clone();
                if epoch < VnEpoch(20) {
                    all.push(&e);
                }
                assert_eq!(keys(store.get_entire_vn_set(epoch).unwrap()), expected(&all));
            }
            assert_eq!(
                keys(store.get_activating_in_epoch(None, VnEpoch(1)).unwrap()),
                expected(&[&a, &b])
            );
            assert_eq!(
                keys(store.get_activating_in_epoch(None, VnEpoch(2)).unwrap()),
                expected(&[&c, &d])
            );
            assert_eq!(
                keys(store.get_activating_in_epoch(None, VnEpoch(15)).unwrap()),
                expected(&[&d2])
            );
            assert_eq!(
                keys(store.get_activating_in_epoch(Some(&sidechain), VnEpoch(1)).unwrap()),
                expected(&[&e])
            );
        }

        #[test]
        fn it_returns_all_active_validators_at_given_epoch() {
            let db = TempLmdbDatabase::with_dbs(DBS);
            let txn = db.write_transaction();
            let store = create_store(&db, &txn);
            let nodes = insert_n_vns(&store, 1, 0, 3, None);
            let nodes2 = insert_n_vns(&store, 10, 0, 4, None);
            let sid = new_public_key();
            let nodes3 = insert_n_vns(&store, 1, 0, 3, Some(&sid));

            // Exit some nodes
            store.exit(None, &nodes[0].public_key, VnEpoch(11)).unwrap();
            store.exit(None, &nodes[1].public_key, VnEpoch(11)).unwrap();
            store.exit(None, &nodes2[0].public_key, VnEpoch(110)).unwrap();
            store.exit(None, &nodes2[1].public_key, VnEpoch(110)).unwrap();
            store.exit(Some(&sid), &nodes3[0].public_key, VnEpoch(11)).unwrap();
            store.exit(Some(&sid), &nodes3[1].public_key, VnEpoch(11)).unwrap();

            let set = store.get_entire_vn_set(VnEpoch(10)).unwrap();
            assert_eq!(set.len(), 10);
            let set = store.get_entire_vn_set(VnEpoch(11)).unwrap();
            assert_eq!(set.len(), 6);
            let set = store.get_entire_vn_set(VnEpoch(110)).unwrap();
            assert_eq!(set.len(), 4);

            // re-register
            store
                .insert(&ValidatorNodeEntry {
                    shard_key: nodes2[0].shard_key,
                    activation_epoch: VnEpoch(210),
                    registration_epoch: VnEpoch(210),
                    public_key: nodes2[0].public_key.clone(),
                    commitment: CompressedCommitment::from_compressed_key(new_public_key()),
                    sidechain_public_key: None,
                    minimum_value_promise: Default::default(),
                    original_registration: Default::default(),
                })
                .unwrap();

            store
                .insert(&ValidatorNodeEntry {
                    shard_key: nodes2[1].shard_key,
                    activation_epoch: VnEpoch(210),
                    registration_epoch: VnEpoch(210),
                    public_key: nodes2[1].public_key.clone(),
                    commitment: CompressedCommitment::from_compressed_key(new_public_key()),
                    sidechain_public_key: None,
                    minimum_value_promise: Default::default(),
                    original_registration: Default::default(),
                })
                .unwrap();
            // TODO: re-register with the same public key is not supported properly
            // let set = store.get_entire_vn_set(VnEpoch(110)).unwrap();
            // assert_eq!(set.len(), 4);

            // let set = store.get_entire_vn_set(VnEpoch(210)).unwrap();
            // assert_eq!(set.len(), 6);
        }
    }
}
