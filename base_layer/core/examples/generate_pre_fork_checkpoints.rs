// Copyright 2026. The Tari Project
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

//! Regenerates a pre-fork checkpoint table (`src/consensus/checkpoints/<network>.txt`) from a synced base node's
//! database, and recomputes the pre-fork RandomXM and Cuckaroo target caps from the stored target difficulties.
//!
//! ```text
//! cargo run --release -p tari_core --example generate_pre_fork_checkpoints -- <mainnet|esmeralda> <db-path> > table.txt
//! ```
//!
//! `<db-path>` is the directory holding `data.mdb`, e.g. `~/.tari/mainnet/data/base_node/db`. **Stop the node first,
//! or point this at a copy of the database made while the node was stopped.** The node opens LMDB with `MDB_NOLOCK`
//! and does its own locking inside its process, so it does not see readers in other processes and can reuse pages
//! this tool is reading. The database is opened read-only, so this tool never writes to it.
//!
//! The table is written to stdout. The tool exits non-zero if the recomputed caps differ from the consensus
//! constants, or the table differs from the one compiled into `tari_core`, so running it against an independently
//! synced node is a full check of both.
use std::{collections::HashMap, env, process, str::FromStr};

use lmdb_zero::{Database, DatabaseOptions, EnvBuilder, ReadTransaction, open};
use primitive_types::U512;
use serde::Deserialize;
use tari_common::configuration::Network;
use tari_common_types::types::{FixedHash, PrivateKey};
use tari_core::{
    consensus::checkpoints::{
        Checkpoint,
        ESMERALDA_CHECKPOINT_SPACING,
        MAINNET_CHECKPOINT_SPACING,
        network_checkpoints,
    },
    proof_of_work::PowBackoffTracker,
};
use tari_node_components::blocks::BlockHeader;
use tari_transaction_components::{
    consensus::consensus_constants::{
        ConsensusConstants,
        ESMERALDA_PRE_FORK_MAX_CUCKAROO_TARGET,
        ESMERALDA_PRE_FORK_MAX_RANDOMXM_TARGET,
        MAINNET_PRE_FORK_MAX_CUCKAROO_TARGET,
        MAINNET_PRE_FORK_MAX_RANDOMXM_TARGET,
    },
    tari_proof_of_work::{AccumulatedDifficulty, Difficulty, PowAlgorithm},
};
use tari_utilities::hex::Hex;

/// Heights per read transaction
const CHUNK: u64 = 20_000;

/// Mirrors `LmdbRowBlockHeaderAccumulatedDataV1`, which is private to `chain_storage`. The stored hash is compared
/// with the header's own hash, so a layout change cannot go unnoticed.
#[derive(Deserialize)]
struct AccumulatedDataV1 {
    hash: FixedHash,
    _total_kernel_offset: PrivateKey,
    _achieved_difficulty: Difficulty,
    _total_accumulated_difficulty: U512,
    _accumulated_monero_randomx_difficulty: AccumulatedDifficulty,
    _accumulated_tari_randomx_difficulty: AccumulatedDifficulty,
    _accumulated_sha3x_difficulty: AccumulatedDifficulty,
    target_difficulty: Difficulty,
}

/// Mirrors `LmdbRowBlockHeaderAccumulatedDataV2`; see `AccumulatedDataV1`
#[derive(Deserialize)]
struct AccumulatedDataV2 {
    hash: FixedHash,
    _total_kernel_offset: PrivateKey,
    _achieved_difficulty: Difficulty,
    _total_accumulated_difficulty: U512,
    _accumulated_monero_randomx_difficulty: AccumulatedDifficulty,
    _accumulated_tari_randomx_difficulty: AccumulatedDifficulty,
    _accumulated_sha3x_difficulty: AccumulatedDifficulty,
    _accumulated_cuckaroo_difficulty: AccumulatedDifficulty,
    target_difficulty: Difficulty,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("generate_pre_fork_checkpoints: {err}");
        process::exit(1);
    }
}

#[allow(clippy::too_many_lines)]
fn run() -> Result<(), String> {
    const USAGE: &str = "usage: generate_pre_fork_checkpoints <mainnet|esmeralda> <db-path>";
    let argv: Vec<String> = env::args().collect();
    let network = Network::from_str(argv.get(1).ok_or(USAGE)?).map_err(|e| format!("unknown network: {e}"))?;
    let db_path = argv.get(2).ok_or(USAGE)?;
    // Header hashes are domain separated by network, so this has to happen before any header is hashed
    Network::set_current(network).map_err(|n| format!("network was already set to {n}"))?;

    let (spacing, randomxm_cap, cuckaroo_cap) = match network {
        Network::MainNet => (
            MAINNET_CHECKPOINT_SPACING,
            MAINNET_PRE_FORK_MAX_RANDOMXM_TARGET,
            MAINNET_PRE_FORK_MAX_CUCKAROO_TARGET,
        ),
        Network::Esmeralda => (
            ESMERALDA_CHECKPOINT_SPACING,
            ESMERALDA_PRE_FORK_MAX_RANDOMXM_TARGET,
            ESMERALDA_PRE_FORK_MAX_CUCKAROO_TARGET,
        ),
        _ => return Err(format!("{network} has no checkpoint table")),
    };
    let caps = HashMap::from([
        (PowAlgorithm::RandomXM, randomxm_cap),
        (PowAlgorithm::Cuckaroo, cuckaroo_cap),
    ]);
    let constants = ConsensusConstants::for_network(network);
    let activation = ConsensusConstants::derived_monero_coinbase_activation_height(&constants);
    let last_height = activation.saturating_sub(1);

    let mut builder = EnvBuilder::new().map_err(|e| e.to_string())?;
    builder.set_maxdbs(64).map_err(|e| e.to_string())?;
    builder.set_mapsize(1 << 40).map_err(|e| e.to_string())?;
    // SAFETY: the environment is opened read-only, and the usage above requires that no node has it open for writing.
    // A node writing concurrently could reuse pages under this reader (it opens with `MDB_NOLOCK`), which would give
    // wrong reads, not corrupt the database.
    let env = unsafe { builder.open(db_path, open::RDONLY | open::NOTLS, 0o600) }.map_err(|e| e.to_string())?;
    let open_db =
        |name: &str| Database::open(&env, Some(name), &DatabaseOptions::defaults()).map_err(|e| format!("{name}: {e}"));
    let headers_db = open_db("headers")?;
    let accum_v1_db = open_db("header_accumulated_data")?;
    let accum_v2_db = open_db("header_accumulated_data_v2")?;

    let mut table = format!(
        "# {network} block hashes every {spacing} blocks below the derived Monero coinbase activation height \
         ({activation}),\n# and of the last block below it. Generated by \
         base_layer/core/examples/generate_pre_fork_checkpoints.rs.\n# Format: <height> <block hash>\n"
    );
    let mut checkpoints = Vec::new();
    // The highest target per algorithm, and the highest adjusted (TIP-004 backoff) target among blocks whose entry's
    // maximum is the cap. A block whose entry kept a lower maximum of its own was already clamped by that maximum.
    let mut max_target: HashMap<PowAlgorithm, u64> = HashMap::new();
    let mut max_adjusted_at_cap: HashMap<PowAlgorithm, u64> = HashMap::new();
    let mut tracker = PowBackoffTracker::new();
    let mut height = 1u64;
    while height <= last_height {
        let txn = ReadTransaction::new(&env).map_err(|e| e.to_string())?;
        let access = txn.access();
        let chunk_end = height.saturating_add(CHUNK).min(activation);
        while height < chunk_end {
            let key = height.to_ne_bytes();
            let header: BlockHeader = bincode::deserialize(
                access
                    .get::<[u8], [u8]>(&headers_db, &key[..])
                    .map_err(|e| format!("header {height}: {e}; is the node synced past {activation}?"))?,
            )
            .map_err(|e| format!("header {height}: {e}"))?;
            let hash = header.hash();
            let (stored_hash, target) = match access.get::<[u8], [u8]>(&accum_v2_db, &key[..]) {
                Ok(row) => {
                    let row: AccumulatedDataV2 = bincode::deserialize(row).map_err(|e| format!("{height}: {e}"))?;
                    (row.hash, row.target_difficulty)
                },
                Err(_) => {
                    let row = access
                        .get::<[u8], [u8]>(&accum_v1_db, &key[..])
                        .map_err(|e| format!("accumulated data {height}: {e}"))?;
                    let row: AccumulatedDataV1 = bincode::deserialize(row).map_err(|e| format!("{height}: {e}"))?;
                    (row.hash, row.target_difficulty)
                },
            };
            if stored_hash != hash {
                return Err(format!(
                    "accumulated data at {height} is for {stored_hash}, header hashes to {hash}"
                ));
            }
            let target = target.as_u64();
            let algo = header.pow.pow_algo;
            let at_height = constants
                .iter()
                .rev()
                .find(|c| c.effective_from_height() <= height)
                .ok_or("no consensus constants")?;
            let modifier = tracker.modifier_for(algo, at_height.pow_backoff_cap());
            tracker.push(algo);
            let highest = max_target.entry(algo).or_default();
            *highest = (*highest).max(target);
            if let Some(cap) = caps.get(&algo) &&
                at_height.max_pow_difficulty(algo).as_u64() >= *cap
            {
                let highest = max_adjusted_at_cap.entry(algo).or_default();
                *highest = (*highest).max(target.saturating_mul(modifier));
            }
            if height.is_multiple_of(spacing) || height == last_height {
                table.push_str(&format!("{height} {}\n", hash.to_hex()));
                checkpoints.push(Checkpoint { height, hash });
            }
            height = height.saturating_add(1);
        }
    }
    print!("{table}");

    let mut ok = true;
    for (algo, cap) in caps {
        let highest = max_target.get(&algo).copied().unwrap_or_default();
        let highest_adjusted = max_adjusted_at_cap.get(&algo).copied().unwrap_or_default();
        let recomputed = highest.max(highest_adjusted);
        eprintln!(
            "{network} {algo}: highest target {highest}, highest adjusted target at the cap {highest_adjusted}, cap \
             in the consensus constants {cap}"
        );
        if recomputed != cap {
            eprintln!("MISMATCH: the {algo} cap should be {recomputed}");
            ok = false;
        }
    }
    if checkpoints != network_checkpoints(network) {
        eprintln!("MISMATCH: the compiled-in {network} checkpoint table differs from this database");
        ok = false;
    }
    if ok {
        eprintln!("{network}: caps and the compiled-in table match this database");
        Ok(())
    } else {
        Err("mismatch with the compiled-in values".to_string())
    }
}
