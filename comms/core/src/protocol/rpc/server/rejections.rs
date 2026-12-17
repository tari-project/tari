//  Copyright 2026. The Tari Project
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

use std::{
    cmp,
    collections::{HashMap, VecDeque},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use tokio::time::Instant;

use crate::peer_manager::NodeId;

/// Counts, per peer and across all of that peer's sessions on one server, the requests rejected before a handler ran,
/// so that a peer sending one bad request after another is banned. A single rejection is never enough: it can come
/// from a version mismatch or a client bug.
///
/// Only decode rejections count: a request over the request size limit, a request envelope that does not decode, and
/// a payload that does not decode or is over its decode budget. A handler's own `BadRequest` never does, and neither
/// may a refusal for load (e.g. a `Busy` admission refusal): that is the server's state, not the peer's behaviour.
pub(super) struct RejectionCounter {
    max_rejections: usize,
    window: Duration,
    /// The time of each of a peer's rejections within the window, oldest first
    peers: Mutex<Peers>,
}

#[derive(Default)]
struct Peers {
    times: HashMap<NodeId, VecDeque<Instant>>,
    /// The number of peers left by the last prune. The map is pruned again once it has doubled, so pruning costs O(1)
    /// per rejection amortised.
    pruned_len: usize,
}

/// Below this many peers the map is not worth pruning
const MIN_PRUNE_LEN: usize = 64;

impl RejectionCounter {
    pub fn new(max_rejections: usize, window: Duration) -> Self {
        Self {
            max_rejections,
            window,
            peers: Mutex::new(Peers::default()),
        }
    }

    /// Records a rejection for `node_id`. Returns true, and forgets the peer, if it has now had `max_rejections`
    /// within the window. Never true (and nothing is recorded) if `max_rejections` is 0.
    pub fn record(&self, node_id: &NodeId) -> bool {
        if self.max_rejections == 0 {
            return false;
        }
        let now = Instant::now();
        let mut guard = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        let peers = &mut *guard;
        if peers.times.len() >= cmp::max(MIN_PRUNE_LEN, peers.pruned_len.saturating_mul(2)) {
            // Drops every peer whose last rejection is outside the window, so the map only holds recent offenders
            peers
                .times
                .retain(|_, times| times.back().is_some_and(|t| now.duration_since(*t) < self.window));
            peers.pruned_len = peers.times.len();
        }
        let times = peers.times.entry(node_id.clone()).or_default();
        while times.front().is_some_and(|t| now.duration_since(*t) >= self.window) {
            times.pop_front();
        }
        times.push_back(now);
        if times.len() < self.max_rejections {
            return false;
        }
        peers.times.remove(node_id);
        true
    }

    /// Forgets the rejections of `node_id`, after a request from it succeeded
    pub fn reset(&self, node_id: &NodeId) {
        self.peers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .times
            .remove(node_id);
    }
}

#[cfg(test)]
mod test {
    use tokio::time;

    use super::*;

    fn node_id(byte: u8) -> NodeId {
        NodeId::try_from([byte; NodeId::byte_size()].as_slice()).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn bans_at_the_threshold_within_the_window() {
        let counter = RejectionCounter::new(3, Duration::from_secs(60));
        let peer = node_id(1);
        assert!(!counter.record(&peer));
        assert!(!counter.record(&peer));
        assert!(counter.record(&peer));
        // The peer starts again from zero after a ban
        assert!(!counter.record(&peer));
    }

    #[tokio::test(start_paused = true)]
    async fn rejections_outside_the_window_do_not_count() {
        let counter = RejectionCounter::new(3, Duration::from_secs(60));
        let peer = node_id(1);
        assert!(!counter.record(&peer));
        time::advance(Duration::from_secs(40)).await;
        assert!(!counter.record(&peer));
        time::advance(Duration::from_secs(30)).await;
        // The first rejection has left the window
        assert!(!counter.record(&peer));
        assert!(counter.record(&peer));
    }

    #[tokio::test(start_paused = true)]
    async fn a_reset_forgets_the_rejections() {
        let counter = RejectionCounter::new(2, Duration::from_secs(60));
        let peer = node_id(1);
        assert!(!counter.record(&peer));
        counter.reset(&peer);
        assert!(!counter.record(&peer));
        assert!(counter.record(&peer));
    }

    #[tokio::test(start_paused = true)]
    async fn peers_are_counted_separately() {
        let counter = RejectionCounter::new(2, Duration::from_secs(60));
        assert!(!counter.record(&node_id(1)));
        assert!(!counter.record(&node_id(2)));
        assert!(counter.record(&node_id(1)));
    }

    #[tokio::test(start_paused = true)]
    async fn zero_disables_the_ban() {
        let counter = RejectionCounter::new(0, Duration::from_secs(60));
        for _ in 0..3 {
            assert!(!counter.record(&node_id(1)));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stale_peers_are_pruned() {
        let counter = RejectionCounter::new(10, Duration::from_secs(60));
        let stale = u8::try_from(MIN_PRUNE_LEN).unwrap();
        for byte in 0..stale {
            assert!(!counter.record(&node_id(byte)));
        }
        time::advance(Duration::from_secs(61)).await;
        // The map is at the prune size, so this rejection prunes every stale peer
        assert!(!counter.record(&node_id(stale)));
        let peers = counter.peers.lock().unwrap();
        assert_eq!(peers.times.len(), 1);
        assert_eq!(peers.pruned_len, 0);
    }
}
