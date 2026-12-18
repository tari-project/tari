// Copyright 2019 The Tari Project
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
    collections::{HashMap, HashSet},
    convert::TryFrom,
    time::{Duration, Instant},
};

use log::*;
use tari_comms::peer_manager::NodeId;

use super::LOG_TARGET;
use crate::proto::liveness::MetadataKey;

const LATENCY_SAMPLE_WINDOW_SIZE: usize = 25;

/// Represents metadata in a ping/pong message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    inner: HashMap<i32, Vec<u8>>,
}

impl Metadata {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn insert(&mut self, key: MetadataKey, value: Vec<u8>) {
        self.inner.insert(key as i32, value);
    }

    pub fn get(&self, key: MetadataKey) -> Option<&Vec<u8>> {
        self.inner.get(&(key as i32))
    }

    pub fn has(&self, key: MetadataKey) -> bool {
        self.inner.contains_key(&(key as i32))
    }
}

/// Keeps only the known metadata keys, so a peer cannot have arbitrary entries forwarded to liveness subscribers.
impl From<HashMap<i32, Vec<u8>>> for Metadata {
    fn from(mut inner: HashMap<i32, Vec<u8>>) -> Self {
        inner.retain(|key, _| {
            let known = matches!(
                MetadataKey::try_from(*key),
                Ok(MetadataKey::ChainMetadata | MetadataKey::ContactsLiveness)
            );
            if !known {
                trace!(target: LOG_TARGET, "Dropping unknown liveness metadata key {key}");
            }
            known
        });
        Self { inner }
    }
}

impl From<Metadata> for HashMap<i32, Vec<u8>> {
    fn from(metadata: Metadata) -> Self {
        metadata.inner
    }
}

/// State for the LivenessService.
#[derive(Default, Debug)]
pub struct LivenessState {
    inflight_pings: HashMap<u64, (NodeId, Instant)>,
    peer_latency: HashMap<NodeId, AverageLatency>,
    failed_pings: HashMap<NodeId, usize>,

    pings_received: usize,
    pongs_received: usize,
    pings_sent: usize,
    pongs_sent: usize,

    local_metadata: Metadata,
}

impl LivenessState {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn inc_pings_sent(&mut self) {
        self.pings_sent = self.pings_sent.saturating_add(1);
    }

    pub fn inc_pongs_sent(&mut self) {
        self.pongs_sent = self.pongs_sent.saturating_add(1);
    }

    pub fn inc_pings_received(&mut self) {
        self.pings_received = self.pings_received.saturating_add(1);
    }

    pub fn inc_pongs_received(&mut self) {
        self.pongs_received = self.pongs_received.saturating_add(1);
    }

    pub fn pings_received(&self) -> usize {
        self.pings_received
    }

    pub fn pongs_received(&self) -> usize {
        self.pongs_received
    }

    #[cfg(test)]
    pub fn pings_sent(&self) -> usize {
        self.pings_sent
    }

    #[cfg(test)]
    pub fn pongs_sent(&self) -> usize {
        self.pongs_sent
    }

    /// Returns a reference to local metadata
    pub fn metadata(&self) -> &Metadata {
        &self.local_metadata
    }

    /// Set a metadata entry for the local node. Duplicate entries are replaced.
    pub fn set_metadata_entry(&mut self, key: MetadataKey, value: Vec<u8>) {
        self.local_metadata.insert(key, value);
    }

    /// Adds a ping to the inflight ping list, while noting the current time that a ping was sent.
    pub fn add_inflight_ping(&mut self, nonce: u64, node_id: NodeId, max_inflight_ttl: Duration) {
        self.inflight_pings.insert(nonce, (node_id, Instant::now()));
        self.clear_stale_inflight_pings(max_inflight_ttl);
    }

    /// Clears inflight ping requests which have not responded and adds them to failed_ping counter
    fn clear_stale_inflight_pings(&mut self, max_inflight_ttl: Duration) {
        let (inflight, expired) = self
            .inflight_pings
            .drain()
            .partition(|(_, (_, time))| time.elapsed() <= max_inflight_ttl);

        self.inflight_pings = inflight;

        for (_, (node_id, _)) in expired {
            self.failed_pings
                .entry(node_id)
                .and_modify(|v| {
                    *v = v.saturating_add(1);
                })
                .or_insert(1);
        }
    }

    /// Returns true if the nonce is inflight, otherwise false
    pub fn is_inflight(&self, nonce: u64) -> bool {
        self.inflight_pings.contains_key(&nonce)
    }

    /// Records a pong. Specifically, the pong counter is incremented and
    /// a latency sample is added and calculated. The given `peer` must match the recorded peer
    pub fn record_pong(&mut self, nonce: u64, sent_by: &NodeId) -> Option<Duration> {
        if let Some((node_id, _)) = self.inflight_pings.get(&nonce) &&
            node_id != sent_by
        {
            warn!(
                target: LOG_TARGET,
                "Peer {sent_by} sent an nonce for another peer {node_id}. This could indicate malicious behaviour or a bug. \
                 Ignoring."
            );
            return None;
        }

        self.inc_pongs_received();
        self.failed_pings.remove_entry(sent_by);

        let (node_id, sent_time) = self.inflight_pings.remove(&nonce)?;
        let latency = sent_time.elapsed();
        self.add_latency_sample(node_id, latency);
        Some(latency)
    }

    fn add_latency_sample(&mut self, node_id: NodeId, duration: Duration) -> &mut AverageLatency {
        let latency = self
            .peer_latency
            .entry(node_id)
            .or_insert_with(|| AverageLatency::new(LATENCY_SAMPLE_WINDOW_SIZE));

        latency.add_sample(duration);
        latency
    }

    pub fn get_avg_latency(&self, node_id: &NodeId) -> Option<Duration> {
        self.peer_latency.get(node_id).map(|latency| latency.calc_average())
    }

    pub fn get_network_avg_latency(&self) -> Option<Duration> {
        let num_peers = self.peer_latency.len();
        self.peer_latency
            .values()
            .map(|latency| latency.calc_average())
            .fold(Option::<Duration>::None, |acc, latency| {
                let current = acc.unwrap_or_default();
                Some(current.saturating_add(latency))
            })
            // num_peers in map will always be > 0
            .and_then(|latency| {
                u64::try_from(latency.as_millis())
                    .ok()?
                    .checked_div(num_peers as u64)
                    .map(Duration::from_millis)
            })
    }

    pub fn failed_pings_iter(&self) -> impl Iterator<Item = (&NodeId, &usize)> {
        self.failed_pings.iter()
    }

    /// Forgets the latency, failed ping count and in-flight pings of a peer that is no longer connected. In-flight
    /// pings go too, otherwise their expiry would recreate the failed ping count; a late pong is then ignored.
    pub fn remove_peer(&mut self, node_id: &NodeId) {
        self.inflight_pings.retain(|_, (id, _)| id != node_id);
        self.peer_latency.remove(node_id);
        self.failed_pings.remove(node_id);
    }

    /// Keeps per-peer state only for `connected` peers, for when disconnect events were missed.
    pub fn retain_peers(&mut self, connected: &HashSet<&NodeId>) {
        self.inflight_pings
            .retain(|_, (node_id, _)| connected.contains(node_id));
        self.peer_latency.retain(|node_id, _| connected.contains(node_id));
        self.failed_pings.retain(|node_id, _| connected.contains(node_id));
    }

    pub fn clear_failed_pings(&mut self, node_ids: &[NodeId]) {
        for node_id in node_ids {
            self.failed_pings.remove(node_id);
        }
    }
}

/// A very simple implementation for calculating average latency. Samples are added in milliseconds and the mean average
/// is calculated for those samples. If more than [LATENCY_SAMPLE_WINDOW_SIZE](self::LATENCY_SAMPLE_WINDOW_SIZE) samples
/// are added the oldest sample is discarded.
#[derive(Clone, Debug)]
pub struct AverageLatency {
    samples: Vec<u32>,
    max_samples: usize,
}

impl Default for AverageLatency {
    fn default() -> Self {
        Self::new(LATENCY_SAMPLE_WINDOW_SIZE)
    }
}

impl AverageLatency {
    /// Create a new AverageLatency
    pub fn new(num_samples: usize) -> Self {
        Self {
            samples: Vec::with_capacity(num_samples),
            max_samples: num_samples,
        }
    }

    /// Add a sample `Duration`. The number of milliseconds is capped at `u32::MAX`.
    pub fn add_sample(&mut self, sample: Duration) {
        if self.max_samples == 0 {
            return;
        }
        if self.samples.len() >= self.max_samples {
            self.samples.remove(0);
        }
        self.samples.push(u32::try_from(sample.as_millis()).unwrap_or(u32::MAX));
    }

    /// Calculate the average of the recorded samples
    pub fn calc_average(&self) -> Duration {
        self.samples
            .iter()
            .map(|x| u64::from(*x))
            .fold(0, u64::saturating_add)
            .checked_div(self.samples.len() as u64)
            .map(Duration::from_millis)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod test {
    use tari_comms::types::CommsPublicKey;

    use super::*;
    use crate::services::liveness::MAX_INFLIGHT_TTL;

    #[test]
    fn new() {
        let state = LivenessState::new();
        assert_eq!(state.pings_received(), 0);
        assert_eq!(state.pongs_received(), 0);
        assert_eq!(state.pings_sent(), 0);
        assert_eq!(state.pongs_sent(), 0);
    }

    #[test]
    fn getters() {
        let mut state = LivenessState::new();
        state.pings_received = 5;
        assert_eq!(state.pings_received(), 5);
        assert_eq!(state.pongs_received(), 0);
        assert_eq!(state.pings_sent(), 0);
        assert_eq!(state.pongs_sent(), 0);
    }

    #[test]
    fn inc_pings_sent() {
        let mut state = LivenessState::new();
        assert_eq!(state.pings_sent(), 0);
        state.inc_pings_sent();
        assert_eq!(state.pings_sent(), 1);
    }

    #[test]
    fn inc_pongs_sent() {
        let mut state = LivenessState::new();
        assert_eq!(state.pongs_sent(), 0);
        state.inc_pongs_sent();
        assert_eq!(state.pongs_sent(), 1);
    }

    #[test]
    fn inc_pings_received() {
        let mut state = LivenessState::new();
        assert_eq!(state.pings_received(), 0);
        state.inc_pings_received();
        assert_eq!(state.pings_received(), 1);
    }

    #[test]
    fn inc_pongs_received() {
        let mut state = LivenessState::new();
        assert_eq!(state.pongs_received(), 0);
        state.inc_pongs_received();
        assert_eq!(state.pongs_received(), 1);
    }

    #[test]
    fn record_pong() {
        let mut state = LivenessState::new();

        let node_id = NodeId::default();
        state.add_inflight_ping(123, node_id.clone(), MAX_INFLIGHT_TTL);

        let latency = state.record_pong(123, &node_id).unwrap();
        assert!(latency < Duration::from_millis(50));
    }

    #[test]
    fn record_pong_mismatched_peer_does_not_mutate_state() {
        let mut state = LivenessState::new();
        let (_, pk1) = CommsPublicKey::random_keypair(&mut rand::rng());
        let (_, pk2) = CommsPublicKey::random_keypair(&mut rand::rng());
        let peer1 = NodeId::from_key(&pk1);
        let peer2 = NodeId::from_key(&pk2);

        state.add_inflight_ping(1, peer2.clone(), MAX_INFLIGHT_TTL);
        let (_, time) = state.inflight_pings.get_mut(&1).unwrap();
        *time = Instant::now() - (MAX_INFLIGHT_TTL + Duration::from_secs(1));
        state.clear_stale_inflight_pings(MAX_INFLIGHT_TTL);
        assert_eq!(state.failed_pings.get(&peer2), Some(&1));

        state.add_inflight_ping(42, peer1.clone(), MAX_INFLIGHT_TTL);
        assert!(state.record_pong(42, &peer2).is_none());
        assert_eq!(state.pongs_received(), 0);
        assert_eq!(state.failed_pings.get(&peer2), Some(&1));
        assert!(state.is_inflight(42));
    }

    #[test]
    fn remove_peer_drops_inflight_pings_so_expiry_does_not_recreate_failed_pings() {
        let mut state = LivenessState::new();
        let removed = NodeId::default();
        let (_, pk) = CommsPublicKey::random_keypair(&mut rand::rng());
        let other = NodeId::from_key(&pk);

        state.add_inflight_ping(1, removed.clone(), MAX_INFLIGHT_TTL);
        state.remove_peer(&removed);
        assert!(!state.is_inflight(1));
        // A zero TTL expires every in-flight ping on the next add
        state.add_inflight_ping(2, other.clone(), Duration::ZERO);
        std::thread::sleep(Duration::from_millis(1));
        state.add_inflight_ping(3, other.clone(), Duration::ZERO);

        // Expiry ran (it counted `other`), but did not bring back the removed peer
        assert!(state.failed_pings.contains_key(&other));
        assert!(state.failed_pings_iter().all(|(node_id, _)| *node_id != removed));
    }

    #[test]
    fn retain_peers_keeps_only_connected_peers() {
        let mut state = LivenessState::new();
        let connected = NodeId::default();
        let (_, pk) = CommsPublicKey::random_keypair(&mut rand::rng());
        let gone = NodeId::from_key(&pk);
        for (nonce, node_id) in [(1, &connected), (2, &gone)] {
            state.add_inflight_ping(nonce, node_id.clone(), MAX_INFLIGHT_TTL);
            state.record_pong(nonce, node_id).unwrap();
            state.add_inflight_ping(nonce + 10, node_id.clone(), MAX_INFLIGHT_TTL);
            state.failed_pings.insert(node_id.clone(), 1);
        }

        state.retain_peers(&HashSet::from([&connected]));

        assert!(state.get_avg_latency(&connected).is_some());
        assert!(state.is_inflight(11));
        assert!(state.failed_pings.contains_key(&connected));
        assert!(state.get_avg_latency(&gone).is_none());
        assert!(!state.is_inflight(12));
        assert!(!state.failed_pings.contains_key(&gone));
    }

    #[test]
    fn average_latency_caps_large_samples_and_preserves_window_on_clone() {
        let mut latency = AverageLatency::new(2);
        latency.add_sample(Duration::from_millis(10));
        let mut cloned = latency.clone();
        cloned.add_sample(Duration::from_millis(30));
        assert_eq!(cloned.calc_average(), Duration::from_millis(20));

        cloned.add_sample(Duration::from_millis(50));
        assert_eq!(cloned.calc_average(), Duration::from_millis(40));

        let mut capped = AverageLatency::default();
        capped.add_sample(Duration::from_millis(u64::from(u32::MAX) + 5_000));
        assert_eq!(capped.calc_average(), Duration::from_millis(u64::from(u32::MAX)));

        let mut zero_cap = AverageLatency::new(0);
        zero_cap.add_sample(Duration::from_millis(100));
        assert_eq!(zero_cap.calc_average(), Duration::default());
    }

    #[test]
    fn set_metadata_entry() {
        let mut state = LivenessState::new();
        state.set_metadata_entry(MetadataKey::ChainMetadata, b"dummy-data".to_vec());
        assert_eq!(state.metadata().get(MetadataKey::ChainMetadata).unwrap(), b"dummy-data");
    }

    #[test]
    fn clear_stale_inflight_pings() {
        let mut state = LivenessState::new();

        let peer1 = NodeId::default();
        state.add_inflight_ping(1, peer1.clone(), MAX_INFLIGHT_TTL);
        let peer2 = NodeId::from_public_key(&Default::default());
        state.add_inflight_ping(2, peer2.clone(), MAX_INFLIGHT_TTL);
        state.add_inflight_ping(3, peer2.clone(), MAX_INFLIGHT_TTL);

        assert!(!state.failed_pings.contains_key(&peer1));
        assert!(!state.failed_pings.contains_key(&peer2));

        // MAX_INFLIGHT_TTL passes
        for n in [1, 2, 3] {
            let (_, time) = state.inflight_pings.get_mut(&n).unwrap();
            *time = Instant::now() - (MAX_INFLIGHT_TTL + Duration::from_secs(1));
        }

        state.clear_stale_inflight_pings(MAX_INFLIGHT_TTL);
        let n = state.failed_pings.get(&peer1).unwrap();
        assert_eq!(*n, 1);
        let n = state.failed_pings.get(&peer2).unwrap();
        assert_eq!(*n, 2);

        assert!(state.record_pong(2, &peer2).is_none());
        let n = state.failed_pings.get(&peer1).unwrap();
        assert_eq!(*n, 1);
        assert!(!state.failed_pings.contains_key(&peer2));
    }
}
