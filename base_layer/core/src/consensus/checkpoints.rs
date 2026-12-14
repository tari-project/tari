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

//! Hardcoded block hashes below the derived Monero coinbase activation height.
//!
//! Below that height RandomXM and Cuckaroo blocks are still validated under the older proof of work rules, so a
//! chain rooted there does not have to do the work its targets claim. The consensus constants cap those two
//! algorithms' targets at the highest value the real chain ever used below the activation height (see
//! `MAINNET_PRE_FORK_MAX_RANDOMXM_TARGET`), and this module pins the real chain itself: every `spacing` blocks, and at
//! the last block below the activation height, a header must have the hash recorded here.
//!
//! The two work together. A chain that differs from the real one below the activation height has to differ above
//! some checkpoint and is rejected at the next one, so it can only contain fewer than `spacing` blocks of its own.
//! The caps bound what each of those blocks can claim. The spacing per network is chosen so that the strongest such
//! chain, with every block at the cap, still has less accumulated difficulty than the real chain had when the tables
//! were generated, and the real chain only gets stronger.
//!
//! Because each header commits to its predecessor, pinning one hash pins every header below it. The checkpoints are
//! checked by `HeaderFullValidator` on every header at a checkpoint height, and against the stored chain at startup
//! (`BlockchainDatabase::start`).
//!
//! The tables are generated from a synced node's database by `examples/generate_pre_fork_checkpoints.rs`, which also
//! recomputes the target caps and checks them against the consensus constants.

use std::sync::LazyLock;

use tari_common::configuration::Network;
use tari_common_types::types::FixedHash;
use tari_utilities::hex::Hex;

/// Blocks between MainNet checkpoints
pub const MAINNET_CHECKPOINT_SPACING: u64 = 2_000;
/// Blocks between Esmeralda checkpoints. Esmeralda's chain has far less Cuckaroo work above its activation height
/// than MainNet's, so it needs them closer together.
pub const ESMERALDA_CHECKPOINT_SPACING: u64 = 200;

/// A block hash the chain must have at a height
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    pub height: u64,
    pub hash: FixedHash,
}

static MAINNET_CHECKPOINTS: LazyLock<Vec<Checkpoint>> =
    LazyLock::new(|| parse_checkpoints(include_str!("checkpoints/mainnet.txt")));
static ESMERALDA_CHECKPOINTS: LazyLock<Vec<Checkpoint>> =
    LazyLock::new(|| parse_checkpoints(include_str!("checkpoints/esmeralda.txt")));

/// The checkpoints of a network, sorted by height. Networks on which the derived Monero coinbase rules are not yet
/// active have none, and LocalNet has the rules from genesis.
pub fn network_checkpoints(network: Network) -> &'static [Checkpoint] {
    match network {
        Network::MainNet => &MAINNET_CHECKPOINTS,
        Network::Esmeralda => &ESMERALDA_CHECKPOINTS,
        Network::LocalNet | Network::Igor | Network::NextNet | Network::StageNet => &[],
    }
}

/// Parses `<height> <hash>` lines, ignoring blank lines and `#` comments. The tables are compiled in and checked by
/// the tests, so a malformed line is a build defect and panics.
fn parse_checkpoints(text: &str) -> Vec<Checkpoint> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut fields = line.split_whitespace();
            let height = fields
                .next()
                .and_then(|h| h.parse::<u64>().ok())
                .unwrap_or_else(|| panic!("invalid checkpoint height in line `{line}`"));
            let hash = fields
                .next()
                .and_then(|h| FixedHash::from_hex(h).ok())
                .unwrap_or_else(|| panic!("invalid checkpoint hash in line `{line}`"));
            assert!(fields.next().is_none(), "unexpected field in checkpoint line `{line}`");
            Checkpoint { height, hash }
        })
        .collect()
}

#[cfg(test)]
mod test {
    use tari_transaction_components::consensus::ConsensusConstants;

    use super::*;

    fn activation_height(network: Network) -> u64 {
        ConsensusConstants::derived_monero_coinbase_activation_height(&ConsensusConstants::for_network(network))
    }

    fn check_table(network: Network, spacing: u64) {
        let checkpoints = network_checkpoints(network);
        let activation = activation_height(network);
        let last_height = activation.checked_sub(1).expect("activation above genesis");
        let mut expected: Vec<u64> = (1..)
            .map(|i: u64| i.saturating_mul(spacing))
            .take_while(|h| *h < last_height)
            .collect();
        expected.push(last_height);
        let heights: Vec<u64> = checkpoints.iter().map(|c| c.height).collect();
        assert_eq!(heights, expected, "{network} checkpoint heights");
    }

    #[test]
    fn mainnet_checkpoints_cover_every_spacing_below_the_activation_height() {
        check_table(Network::MainNet, MAINNET_CHECKPOINT_SPACING);
        let last = network_checkpoints(Network::MainNet).last().expect("not empty");
        assert_eq!(last.height, 349_999);
        assert_eq!(
            last.hash.to_hex(),
            "021c6008e486fcb7cb046aa88215d5a7bdca47fe19cd0b7fc2eb462308c475ea"
        );
    }

    #[test]
    fn esmeralda_checkpoints_cover_every_spacing_below_the_activation_height() {
        check_table(Network::Esmeralda, ESMERALDA_CHECKPOINT_SPACING);
        let last = network_checkpoints(Network::Esmeralda).last().expect("not empty");
        assert_eq!(last.height, 899_999);
        assert_eq!(
            last.hash.to_hex(),
            "76152fbf5a196c0976273819cf684573e64cf6c5ae4464ef45ea0a32df73ea71"
        );
    }

    #[test]
    fn networks_without_the_fork_have_no_checkpoints() {
        for network in [Network::LocalNet, Network::Igor, Network::NextNet, Network::StageNet] {
            assert!(network_checkpoints(network).is_empty(), "{network}");
            // If a fork height gets scheduled here, this network needs a table once it is past it
            assert!(
                activation_height(network) == 0 || activation_height(network) == u64::MAX,
                "{network} has a scheduled activation height but no checkpoint table"
            );
        }
    }

    #[test]
    fn parse_ignores_comments_and_blank_lines() {
        let hash = FixedHash::from([7u8; 32]);
        let text = format!("# comment\n\n 10 {} \n", hash.to_hex());
        assert_eq!(parse_checkpoints(&text), vec![Checkpoint { height: 10, hash }]);
    }

    #[test]
    #[should_panic(expected = "invalid checkpoint hash")]
    fn parse_rejects_a_short_hash() {
        let _checkpoints = parse_checkpoints("10 abcd");
    }
}
