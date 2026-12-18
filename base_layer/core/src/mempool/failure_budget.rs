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

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use tari_comms::peer_manager::NodeId;

/// The most peers a [FailureBudget] tracks
pub(crate) const MAX_FAILURE_BUDGET_PEERS: usize = 1024;
/// The window a [FailureBudget] charges failures over
pub(crate) const FAILURE_BUDGET_WINDOW: Duration = Duration::from_secs(10 * 60);
/// A peer's [FailureBudget] per window, in maximum weight transactions
pub(crate) const FAILURE_BUDGET_MAX_WEIGHT_TXS: u64 = 10;
/// Why a peer over its [FailureBudget] is banned
pub(crate) const FAILURE_BUDGET_BAN_REASON: &str = "too many failed transactions";

/// The weight of the transactions each peer sent that internal consistency validation rejected, and that the peer was
/// not banned for (e.g. an input script that reads the height, or any rejection on a path that does not ban). Such a
/// failure costs the node the internal validation, so a peer that sends more than [FAILURE_BUDGET_MAX_WEIGHT_TXS]
/// maximum weight transactions' worth of them in a [FAILURE_BUDGET_WINDOW] gets a short ban. One budget, held by the
/// [Mempool](crate::mempool::Mempool), is shared by gossip, the mempool and wallet RPCs and mempool sync.
///
/// Each peer has a fixed window, starting at its first charge after its previous window ended, so a peer can spend up
/// to twice its budget around the end of a window. A peer over its budget stays over it until its window ends, so
/// every further charge in the window (from transactions still in flight, or sent after a short ban expires) bans it
/// again. At most [MAX_FAILURE_BUDGET_PEERS] peers are tracked; the least recently charged is forgotten to make room
/// for another.
#[derive(Default)]
pub(crate) struct FailureBudget {
    peers: HashMap<NodeId, PeerFailures>,
}

struct PeerFailures {
    window_start: Instant,
    spent: u64,
    last_charged: Instant,
}

impl FailureBudget {
    /// Charges `weight` to `peer` at `now`. Returns true if the peer is over `budget` in its current window.
    pub(crate) fn charge(&mut self, peer: &NodeId, weight: u64, budget: u64, now: Instant) -> bool {
        if !self.peers.contains_key(peer) &&
            self.peers.len() >= MAX_FAILURE_BUDGET_PEERS &&
            let Some(oldest) = self
                .peers
                .iter()
                .min_by_key(|(_, failures)| failures.last_charged)
                .map(|(id, _)| id.clone())
        {
            self.peers.remove(&oldest);
        }
        let failures = self.peers.entry(peer.clone()).or_insert(PeerFailures {
            window_start: now,
            spent: 0,
            last_charged: now,
        });
        if now.saturating_duration_since(failures.window_start) >= FAILURE_BUDGET_WINDOW {
            failures.window_start = now;
            failures.spent = 0;
        }
        failures.spent = failures.spent.saturating_add(weight);
        failures.last_charged = now;
        failures.spent > budget
    }

    /// The weight charged to `peer` in its current window
    pub(crate) fn spent(&self, peer: &NodeId) -> u64 {
        self.peers.get(peer).map_or(0, |failures| failures.spent)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    fn peer(i: usize) -> NodeId {
        NodeId::from_key(&i.to_le_bytes().to_vec())
    }

    #[test]
    fn budget_is_restored_after_the_window() {
        let mut budget = FailureBudget::default();
        let start = Instant::now();
        for _ in 0..10 {
            assert!(!budget.charge(&peer(0), 10, 100, start));
        }
        assert!(budget.charge(&peer(0), 1, 100, start + FAILURE_BUDGET_WINDOW / 2));
        // Still over budget for the rest of the window, even for a charge of nothing
        assert!(budget.charge(&peer(0), 0, 100, start + FAILURE_BUDGET_WINDOW / 2));
        assert!(budget.charge(
            &peer(0),
            0,
            100,
            start + FAILURE_BUDGET_WINDOW - Duration::from_millis(1)
        ));

        let later = start + FAILURE_BUDGET_WINDOW;
        for _ in 0..10 {
            assert!(!budget.charge(&peer(0), 10, 100, later));
        }
        assert!(budget.charge(&peer(0), 1, 100, later));
    }

    #[test]
    fn at_most_the_max_peers_are_tracked_forgetting_the_least_recently_charged() {
        let mut budget = FailureBudget::default();
        let start = Instant::now();
        for i in 0..MAX_FAILURE_BUDGET_PEERS * 2 {
            let now = start + Duration::from_millis(u64::try_from(i).unwrap());
            assert!(!budget.charge(&peer(i), 1, 100, now));
            // Peer 0 is charged most recently, so it is never forgotten
            assert!(!budget.charge(&peer(0), 0, 100, now));
            assert!(budget.peers.len() <= MAX_FAILURE_BUDGET_PEERS);
        }
        assert!(budget.peers.contains_key(&peer(0)));
        assert!(!budget.peers.contains_key(&peer(1)));
        assert!(budget.peers.contains_key(&peer(MAX_FAILURE_BUDGET_PEERS * 2 - 1)));
    }
}
