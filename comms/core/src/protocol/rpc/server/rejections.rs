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
    peers: Mutex<HashMap<NodeId, VecDeque<Instant>>>,
}

impl RejectionCounter {
    pub fn new(max_rejections: usize, window: Duration) -> Self {
        Self {
            max_rejections,
            window,
            peers: Mutex::new(HashMap::new()),
        }
    }

    /// Records a rejection for `node_id`. Returns true, and forgets the peer, if it has now had `max_rejections`
    /// within the window.
    pub fn record(&self, node_id: &NodeId) -> bool {
        let now = Instant::now();
        let mut peers = self.peers.lock().unwrap_or_else(PoisonError::into_inner);
        // Drops every peer whose last rejection is outside the window, so the map only holds recent offenders
        peers.retain(|_, times| times.back().is_some_and(|t| now.duration_since(*t) < self.window));
        let times = peers.entry(node_id.clone()).or_default();
        while times.front().is_some_and(|t| now.duration_since(*t) >= self.window) {
            times.pop_front();
        }
        times.push_back(now);
        if times.len() < self.max_rejections {
            return false;
        }
        peers.remove(node_id);
        true
    }

    /// Forgets the rejections of `node_id`, after a request from it succeeded
    pub fn reset(&self, node_id: &NodeId) {
        self.peers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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
}
