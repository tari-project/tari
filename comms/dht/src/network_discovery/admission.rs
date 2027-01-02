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

//! Per-source admission of new peer records. Join and Discovery gossip share one budget and OnConnect peer sync keeps
//! its own, so that a gossip flood relayed by honest neighbours cannot stop OnConnect between them.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tari_comms::peer_manager::NodeId;

use crate::{
    network_discovery::{NetworkDiscoveryConfig, NetworkDiscoveryError, discovering::MAX_HOSTILE_RELAYED_CLAIMS},
    peer_validator::DhtPeerValidatorError,
};

/// A budget shared by the concurrent tasks of one path (the DHT handler's Join and Discovery gossip, or network
/// discovery).
pub(crate) type SharedSourceBudget = Arc<Mutex<SourceBudget>>;

/// When each directly connected source last had new peer records stored, within `source_budget_window`. Identities
/// are free, so without this one source could fill the peer DB with fresh records and churn honest ones out.
#[derive(Debug, Default)]
pub(crate) struct SourceBudget {
    stored_at: HashMap<NodeId, VecDeque<(Instant, u64)>>,
    /// The new peers charged within the window, so that a peer delivered by several sources at once is charged once
    charged_peers: HashMap<NodeId, (Instant, u64)>,
    last_sweep: Option<Instant>,
    next_seq: u64,
}

#[derive(Debug)]
enum ChargeOutcome {
    Charged { at: Instant, seq: u64 },
    AlreadyCharged,
}

struct BudgetReservation {
    budget: SharedSourceBudget,
    source: NodeId,
    peer: NodeId,
    at: Instant,
    seq: u64,
}

/// Per-source budget slot held while persisting a newly validated peer record. Dropping it without calling
/// [`Self::commit`] refunds the reserved slot so a failed peer-DB write does not consume headroom.
pub(crate) struct SourceBudgetLease {
    reservation: Option<BudgetReservation>,
}

impl SourceBudgetLease {
    pub fn commit(mut self) {
        self.reservation = None;
    }
}

impl Drop for SourceBudgetLease {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            let mut budget = match reservation.budget.lock() {
                Ok(budget) => budget,
                Err(poisoned) => poisoned.into_inner(),
            };
            budget.refund(&reservation.source, &reservation.peer, reservation.at, reservation.seq);
        }
    }
}

impl SourceBudget {
    /// Returns true if `source` may still have a new peer record stored at `now`. Charges nothing.
    pub fn has_headroom(&self, source: &NodeId, now: Instant, config: &NetworkDiscoveryConfig) -> bool {
        let window = config.source_budget_window;
        let in_window = self.stored_at.get(source).map_or(0, |times| {
            times
                .iter()
                .filter(|(at, _)| now.saturating_duration_since(*at) < window)
                .count()
        });
        in_window < config.max_stored_per_source
    }

    /// Reserves a budget slot from `budget` for `source` to store the new peer `peer` at `now`. Returns `None`, and
    /// charges nothing, if `source` has already had `max_stored_per_source` records stored within the last
    /// `source_budget_window`. A peer already charged within the window (delivered by another source at the same time)
    /// is admitted without a charge.
    pub fn try_reserve(
        budget: &SharedSourceBudget,
        source: &NodeId,
        peer: &NodeId,
        now: Instant,
        config: &NetworkDiscoveryConfig,
    ) -> Option<SourceBudgetLease> {
        let Ok(mut guard) = budget.lock() else {
            return None;
        };
        let outcome = guard.charge_inner(source, peer, now, config)?;
        drop(guard);
        let reservation = match outcome {
            ChargeOutcome::Charged { at, seq } => Some(BudgetReservation {
                budget: Arc::clone(budget),
                source: source.clone(),
                peer: peer.clone(),
                at,
                seq,
            }),
            ChargeOutcome::AlreadyCharged => None,
        };
        Some(SourceBudgetLease { reservation })
    }

    /// Charges `source` for storing the new peer `peer` at `now`. Returns false, and charges nothing, if `source` has
    /// already had `max_stored_per_source` records stored within the last `source_budget_window`. A peer already
    /// charged within the window (delivered by another source at the same time) is admitted without a charge.
    #[cfg(test)]
    pub fn try_charge(
        &mut self,
        source: &NodeId,
        peer: &NodeId,
        now: Instant,
        config: &NetworkDiscoveryConfig,
    ) -> bool {
        self.charge_inner(source, peer, now, config).is_some()
    }

    fn charge_inner(
        &mut self,
        source: &NodeId,
        peer: &NodeId,
        now: Instant,
        config: &NetworkDiscoveryConfig,
    ) -> Option<ChargeOutcome> {
        let window = config.source_budget_window;
        self.sweep(now, window);
        if self
            .charged_peers
            .get(peer)
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) < window)
        {
            return Some(ChargeOutcome::AlreadyCharged);
        }
        let times = self.stored_at.entry(source.clone()).or_default();
        while times
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= window)
        {
            times.pop_front();
        }
        if times.len() >= config.max_stored_per_source {
            if times.is_empty() {
                self.stored_at.remove(source);
            }
            return None;
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        times.push_back((now, seq));
        self.charged_peers.insert(peer.clone(), (now, seq));
        Some(ChargeOutcome::Charged { at: now, seq })
    }

    fn refund(&mut self, source: &NodeId, peer: &NodeId, at: Instant, seq: u64) {
        if let Some(times) = self.stored_at.get_mut(source) {
            if let Some(pos) = times.iter().position(|&(_, entry_seq)| entry_seq == seq) {
                times.remove(pos);
            }
            if times.is_empty() {
                self.stored_at.remove(source);
            }
        }
        if self.charged_peers.get(peer) == Some(&(at, seq)) {
            self.charged_peers.remove(peer);
        }
    }

    /// Forgets expired charges at most once per window, which keeps both maps to the charges of about two windows.
    fn sweep(&mut self, now: Instant, window: Duration) {
        if self
            .last_sweep
            .is_some_and(|at| now.saturating_duration_since(at) < window)
        {
            return;
        }
        self.last_sweep = Some(now);
        let fresh = |at: &Instant| now.saturating_duration_since(*at) < window;
        self.stored_at.retain(|_, times| {
            times.retain(|(at, _)| fresh(at));
            !times.is_empty()
        });
        self.charged_peers.retain(|_, (at, _)| fresh(at));
    }
}

/// Counts the claims a source relayed that only a broken or hostile node could produce.
#[derive(Debug, Default)]
pub(super) struct HostileClaims {
    count: usize,
}

impl HostileClaims {
    /// Records a relayed claim that failed validation. Fails with `TooManyInvalidPeersReceived`, a ban offence, once
    /// more than `MAX_HOSTILE_RELAYED_CLAIMS` claims with an invalid identity signature have been recorded. Other
    /// failures (no usable addresses, over this node's limits) are not counted.
    pub fn record(&mut self, err: &DhtPeerValidatorError) -> Result<(), NetworkDiscoveryError> {
        if err.is_ban_offence() {
            self.count = self.count.saturating_add(1);
            if self.count > MAX_HOSTILE_RELAYED_CLAIMS {
                return Err(NetworkDiscoveryError::TooManyInvalidPeersReceived);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use std::time::Duration;

    use tari_comms::peer_validator::PeerValidatorError;

    use super::*;
    use crate::test_utils::make_node_identity;

    fn node_id() -> NodeId {
        NodeId::from_public_key(make_node_identity().public_key())
    }

    #[test]
    fn a_source_gets_its_own_budget_that_frees_up_as_the_window_slides() {
        let config = NetworkDiscoveryConfig::default();
        let mut budget = SourceBudget::default();
        let source = node_id();
        let other = node_id();
        let start = Instant::now();

        for i in 0..50u64 {
            assert!(budget.has_headroom(&source, start, &config));
            assert!(budget.try_charge(&source, &node_id(), start + Duration::from_secs(i), &config));
        }
        let later = start + Duration::from_secs(60);
        assert!(!budget.has_headroom(&source, later, &config));
        assert!(!budget.try_charge(&source, &node_id(), later, &config));
        assert!(budget.try_charge(&other, &node_id(), later, &config));

        // The first charge leaves the window, freeing exactly one slot
        let window_end = start + config.source_budget_window;
        assert!(budget.has_headroom(&source, window_end, &config));
        assert!(budget.try_charge(&source, &node_id(), window_end, &config));
        assert!(!budget.try_charge(&source, &node_id(), window_end, &config));
        assert!(budget.try_charge(&source, &node_id(), window_end + Duration::from_secs(1), &config));
    }

    #[test]
    fn a_peer_delivered_by_several_sources_at_once_is_charged_once() {
        let config = NetworkDiscoveryConfig {
            max_stored_per_source: 1,
            ..Default::default()
        };
        let mut budget = SourceBudget::default();
        let (first, second) = (node_id(), node_id());
        let peer = node_id();
        let now = Instant::now();

        assert!(budget.try_charge(&first, &peer, now, &config));
        assert!(budget.try_charge(&second, &peer, now, &config));
        // The second source was not charged
        assert!(budget.try_charge(&second, &node_id(), now, &config));
        assert!(!budget.try_charge(&first, &node_id(), now, &config));
    }

    #[test]
    fn expired_charges_are_swept() {
        let config = NetworkDiscoveryConfig::default();
        let mut budget = SourceBudget::default();
        let start = Instant::now();
        for _ in 0..10 {
            budget.try_charge(&node_id(), &node_id(), start, &config);
        }
        let later = start + config.source_budget_window;
        budget.try_charge(&node_id(), &node_id(), later, &config);
        assert_eq!(budget.stored_at.len(), 1);
        assert_eq!(budget.charged_peers.len(), 1);
    }

    #[test]
    fn only_invalid_signatures_count_as_hostile() {
        let mut hostile = HostileClaims::default();
        let unusable = DhtPeerValidatorError::ValidatorError(PeerValidatorError::PeerHasNoUsableAddresses {
            peer: NodeId::default(),
        });
        for _ in 0..10 {
            hostile.record(&unusable).unwrap();
        }
        let forged = DhtPeerValidatorError::ValidatorError(PeerValidatorError::InvalidPeerSignature {
            peer: NodeId::default(),
        });
        for _ in 0..MAX_HOSTILE_RELAYED_CLAIMS {
            hostile.record(&forged).unwrap();
        }
        assert!(matches!(
            hostile.record(&forged),
            Err(NetworkDiscoveryError::TooManyInvalidPeersReceived)
        ));
    }

    #[test]
    fn uncommitted_reservation_refunds_budget_and_charged_peer_without_affecting_other_slots() {
        let config = NetworkDiscoveryConfig {
            max_stored_per_source: 2,
            ..Default::default()
        };
        let budget = SharedSourceBudget::default();
        let source = node_id();
        let other_source = node_id();
        let kept_peer = node_id();
        let failed_peer = node_id();
        let now = Instant::now();

        let kept = SourceBudget::try_reserve(&budget, &source, &kept_peer, now, &config).unwrap();
        kept.commit();

        let failed = SourceBudget::try_reserve(&budget, &source, &failed_peer, now, &config).unwrap();
        // Second source concurrently delivering `failed_peer` is admitted without charging its own budget.
        let uncharged = SourceBudget::try_reserve(&budget, &other_source, &failed_peer, now, &config).unwrap();
        assert!(!budget.lock().unwrap().has_headroom(&source, now, &config));

        // Dropping both leases without committing refunds `source`'s second slot and clears `failed_peer`, while
        // preserving `kept_peer` and `other_source`'s untouched budget.
        drop(uncharged);
        drop(failed);

        assert!(budget.lock().unwrap().has_headroom(&source, now, &config));
        let retry = SourceBudget::try_reserve(&budget, &source, &failed_peer, now, &config).unwrap();
        retry.commit();
        assert!(!budget.lock().unwrap().has_headroom(&source, now, &config));
    }
}
