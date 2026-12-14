//  Copyright 2026, The Tari Project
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

use std::{collections::HashMap, sync::Mutex, time::Instant};

use crate::peer_manager::NodeId;

/// Decides, per request, whether the server decodes it. Consulted after the request passes its decode budget and
/// before prost allocates anything for it (see [RpcServerBuilder::with_admission](super::RpcServerBuilder)).
pub trait RpcAdmission: Send + Sync {
    /// Returns false to refuse the request with `RpcStatusCode::Busy`. `items` is the number of embedded message
    /// instances the decode budget counted. A refusal should still cost the peer something, since checking the budget
    /// scanned `wire_len` bytes.
    fn admit(&self, peer: &NodeId, method: u32, wire_len: usize, items: usize) -> bool;

    /// Charges the peer for a request that failed its decode budget, whose `wire_len` bytes were scanned
    fn charge(&self, peer: &NodeId, wire_len: usize);
}

/// What a request is charged per embedded message instance, on top of its wire length.
/// shortcut: one flat estimate of a decoded instance's heap size for every message type; charge per type if a cheap
/// type's requests start being refused.
pub const DECODE_ITEM_COST_BYTES: usize = 256;

/// A per-peer token bucket of decode bytes. Each request costs its wire length plus [DECODE_ITEM_COST_BYTES] per
/// counted item; a peer whose bucket cannot cover the cost is refused until it refills. A refused request, or one over
/// its decode budget, is still charged its wire length, which the decode budget check scanned.
pub struct PeerDecodeTokenBucket {
    capacity: f64,
    refill_per_sec: f64,
    /// Each peer's tokens and when they were last updated
    buckets: Mutex<HashMap<NodeId, (f64, Instant)>>,
}

impl PeerDecodeTokenBucket {
    pub fn new(capacity_bytes: u64, refill_bytes_per_sec: u64) -> Self {
        Self {
            capacity: capacity_bytes as f64,
            refill_per_sec: refill_bytes_per_sec as f64,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn level(&self, (tokens, last): (f64, Instant), now: Instant) -> f64 {
        (tokens + now.saturating_duration_since(last).as_secs_f64() * self.refill_per_sec).min(self.capacity)
    }

    /// Refills the peer's bucket to `now`, then takes what `spend` returns for its current level
    fn spend_at(&self, peer: &NodeId, now: Instant, spend: impl FnOnce(f64) -> f64) {
        let mut buckets = acquire_lock!(self.buckets);
        if !buckets.contains_key(peer) {
            // A full bucket is the same as no bucket, so this only keeps peers that spent recently
            buckets.retain(|_, bucket| self.level(*bucket, now) < self.capacity);
        }
        let bucket = buckets.entry(peer.clone()).or_insert((self.capacity, now));
        let level = self.level(*bucket, now);
        *bucket = (level - spend(level), now);
    }

    fn admit_at(&self, peer: &NodeId, wire_len: usize, items: usize, now: Instant) -> bool {
        let cost = wire_len.saturating_add(items.saturating_mul(DECODE_ITEM_COST_BYTES)) as f64;
        let mut admitted = false;
        self.spend_at(peer, now, |level| {
            // A request costing more than the whole bucket is admitted once it is full, leaving the peer in debt, so
            // that no valid request is refused forever. Debt only grows while the peer keeps sending, and refills
            // once it stops.
            admitted = level >= cost.min(self.capacity);
            if admitted { cost } else { wire_len as f64 }
        });
        admitted
    }
}

impl RpcAdmission for PeerDecodeTokenBucket {
    fn admit(&self, peer: &NodeId, _method: u32, wire_len: usize, items: usize) -> bool {
        self.admit_at(peer, wire_len, items, Instant::now())
    }

    fn charge(&self, peer: &NodeId, wire_len: usize) {
        self.spend_at(peer, Instant::now(), |_| wire_len as f64);
    }
}

#[cfg(test)]
mod test {
    use std::time::Duration;

    use super::*;

    fn peer(n: u8) -> NodeId {
        NodeId::try_from(&[n; 13][..]).unwrap()
    }

    fn secs(now: Instant, secs: u64) -> Instant {
        now.checked_add(Duration::from_secs(secs)).unwrap()
    }

    #[test]
    fn refuses_until_the_bucket_refills() {
        let bucket = PeerDecodeTokenBucket::new(1000, 100);
        let now = Instant::now();
        assert!(bucket.admit_at(&peer(1), 600, 0, now));
        // Other peers have their own bucket
        assert!(bucket.admit_at(&peer(2), 600, 0, now));
        // 400 left + 1s * 100/s
        assert!(!bucket.admit_at(&peer(1), 800, 0, secs(now, 1)));
        // Refused at 500, charged 800: -300 + 10s * 100/s
        assert!(bucket.admit_at(&peer(1), 700, 0, secs(now, 11)));
        assert!(!bucket.admit_at(&peer(1), 1, 0, secs(now, 11)));
    }

    #[test]
    fn a_refused_request_is_charged_its_wire_length_and_the_peer_recovers() {
        let bucket = PeerDecodeTokenBucket::new(1000, 100);
        let now = Instant::now();
        assert!(bucket.admit_at(&peer(1), 900, 0, now));
        // 100 left: refused for its items, charged only its 50 wire bytes
        assert!(!bucket.admit_at(&peer(1), 50, 1, now));
        assert!(bucket.admit_at(&peer(1), 50, 0, now));
        assert!(!bucket.admit_at(&peer(1), 1, 0, now));
        // Refusals drive the level below zero...
        assert!(!bucket.admit_at(&peer(1), 499, 0, now));
        // ...and it refills once the peer stops: -500 + 10s * 100/s
        assert!(bucket.admit_at(&peer(1), 500, 0, secs(now, 10)));
    }

    #[test]
    fn a_request_larger_than_the_bucket_is_admitted_when_full_and_leaves_a_debt() {
        let bucket = PeerDecodeTokenBucket::new(1000, 100);
        let now = Instant::now();
        assert!(bucket.admit_at(&peer(1), 1500, 0, now));
        // -500 + 10s * 100/s
        assert!(bucket.admit_at(&peer(1), 500, 0, secs(now, 10)));
        assert!(!bucket.admit_at(&peer(1), 1, 0, secs(now, 10)));
    }

    #[test]
    fn full_buckets_are_dropped() {
        let bucket = PeerDecodeTokenBucket::new(1000, 100);
        let now = Instant::now();
        assert!(bucket.admit_at(&peer(1), 500, 0, now));
        assert!(bucket.admit_at(&peer(2), 500, 0, secs(now, 1)));
        assert_eq!(acquire_lock!(bucket.buckets).len(), 2);
        // peer 1 is full again by now, peer 2 is not
        assert!(bucket.admit_at(&peer(3), 1, 0, secs(now, 5)));
        let buckets = acquire_lock!(bucket.buckets);
        assert!(!buckets.contains_key(&peer(1)));
        assert!(buckets.contains_key(&peer(2)));
    }

    #[test]
    fn a_charge_takes_the_wire_length() {
        let bucket = PeerDecodeTokenBucket::new(1000, 0);
        bucket.charge(&peer(1), 600);
        assert!(!bucket.admit(&peer(1), 0, 401, 0));
        // The refusal took 401 more
        assert!(!bucket.admit(&peer(1), 0, 0, 1));
        assert!(bucket.admit(&peer(2), 0, 1000, 0));
    }

    #[test]
    fn charges_wire_length_and_items() {
        let bucket = PeerDecodeTokenBucket::new(1000 + 2 * DECODE_ITEM_COST_BYTES as u64, 0);
        assert!(bucket.admit(&peer(1), 0, 1000, 2));
        assert!(!bucket.admit(&peer(1), 0, 1, 0));
    }
}
