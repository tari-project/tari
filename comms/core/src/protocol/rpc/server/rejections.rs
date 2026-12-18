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
    peers: Mutex<Peers>,
}

#[derive(Default)]
struct Peers {
    entries: HashMap<NodeId, PeerRejections>,
    /// The number of peers left by the last prune. The map is pruned again once it has doubled, so pruning costs O(1)
    /// per rejection amortised.
    pruned_len: usize,
}

#[derive(Default)]
struct PeerRejections {
    /// The time of each rejection within the window, oldest first. Once tripped, only the time of the trip.
    times: VecDeque<Instant>,
    /// The peer reached the limit (and a ban was asked for) within the window. Until the window passes nothing more
    /// is counted, so a peer that stays connected (its ban still queued, or allow-listed) is not banned again and
    /// again.
    tripped: bool,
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

    /// Records a rejection for `node_id`. Returns true if it has now had `max_rejections` within the window, and then
    /// not again for that peer until the window has passed. Never true (and nothing is recorded) if `max_rejections`
    /// is 0.
    pub fn record(&self, node_id: &NodeId) -> bool {
        if self.max_rejections == 0 {
            return false;
        }
        let now = Instant::now();
        let mut guard = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        let peers = &mut *guard;
        let within_window = |t: &Instant| now.duration_since(*t) < self.window;
        if peers.entries.len() >= cmp::max(MIN_PRUNE_LEN, peers.pruned_len.saturating_mul(2)) {
            // Drops every peer whose last rejection (or trip) is outside the window, so the map only holds recent
            // offenders
            peers
                .entries
                .retain(|_, peer| peer.times.back().is_some_and(within_window));
            peers.pruned_len = peers.entries.len();
        }
        let peer = peers.entries.entry(node_id.clone()).or_default();
        if peer.tripped {
            if peer.times.back().is_some_and(within_window) {
                return false;
            }
            peer.tripped = false;
        }
        while peer.times.front().is_some_and(|t| !within_window(t)) {
            peer.times.pop_front();
        }
        peer.times.push_back(now);
        if peer.times.len() < self.max_rejections {
            return false;
        }
        peer.tripped = true;
        peer.times.clear();
        peer.times.push_back(now);
        true
    }

    /// Forgets the rejections of `node_id`, after a request from it succeeded. A trip is kept until its window passes.
    pub fn reset(&self, node_id: &NodeId) {
        let mut peers = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        if peers.entries.get(node_id).is_some_and(|peer| !peer.tripped) {
            peers.entries.remove(node_id);
        }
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
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_trips_once_per_window() {
        let counter = RejectionCounter::new(3, Duration::from_secs(60));
        let peer = node_id(1);
        let trips = (0..6).filter(|_| counter.record(&peer)).count();
        assert_eq!(trips, 1);
        // A success does not clear the trip
        counter.reset(&peer);
        assert!(!counter.record(&peer));

        // Once the window has passed, the peer starts again from zero
        time::advance(Duration::from_secs(60)).await;
        assert!(!counter.record(&peer));
        assert!(!counter.record(&peer));
        assert!(counter.record(&peer));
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
        assert_eq!(peers.entries.len(), 1);
        assert_eq!(peers.pruned_len, 0);
    }
}
