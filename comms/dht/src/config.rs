// Copyright 2019, The Tari Project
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

use std::{path::Path, time::Duration};

use log::*;
use serde::{Deserialize, Serialize};
use tari_common::configuration::serializers;
use tari_common_sqlite::connection::DbConnectionUrl;
use tari_comms::{net_address::MultiaddrRangeList, peer_validator::PeerValidatorConfig};

use crate::{actor::OffenceSeverity, network_discovery::NetworkDiscoveryConfig, version::DhtProtocolVersion};

const LOG_TARGET: &str = "comms::dht::config";

/// Lower bound for `rebootstrap_cooldown_min`, so that a misconfiguration cannot turn rebootstrapping into seed spam.
const MIN_REBOOTSTRAP_COOLDOWN: Duration = Duration::from_secs(60);
/// Upper bound for `rebootstrap_cooldown_min` and `rebootstrap_cooldown_max`.
const MAX_REBOOTSTRAP_COOLDOWN: Duration = Duration::from_secs(24 * 60 * 60);
/// Upper bound for `max_seed_peer_sync_count`.
const MAX_SEED_PEER_SYNC_COUNT: usize = 20;
/// Upper bound for `rebootstrap_connected_peers`.
const MAX_REBOOTSTRAP_CONNECTED_PEERS: usize = 20;
/// Lower bound for `on_connect_resync_ttl`.
const MIN_ON_CONNECT_RESYNC_TTL: Duration = Duration::from_secs(60);
/// Upper bound for `flood_ban_max_msg_count`. The DHT keeps this many sample times per peer that sends messages.
const MAX_FLOOD_BAN_MAX_MSG_COUNT: usize = 1_000_000;

fn deserialize_flood_ban_max_msg_count<'de, D>(deserializer: D) -> Result<usize, D::Error>
where D: serde::Deserializer<'de> {
    use serde::de::Error;

    let count = usize::deserialize(deserializer)?;
    if count == 0 || count > MAX_FLOOD_BAN_MAX_MSG_COUNT {
        return Err(D::Error::custom(format!(
            "flood_ban_max_msg_count must be in 1..={MAX_FLOOD_BAN_MAX_MSG_COUNT}, got {count}"
        )));
    }
    Ok(count)
}

/// Upper bound for `flood_ban_timespan`
const MAX_FLOOD_BAN_TIMESPAN: Duration = Duration::from_secs(24 * 60 * 60);

fn deserialize_flood_ban_timespan<'de, D>(deserializer: D) -> Result<Duration, D::Error>
where D: serde::Deserializer<'de> {
    use serde::de::Error;

    let timespan = serializers::seconds_nonzero::deserialize(deserializer)?;
    if timespan > MAX_FLOOD_BAN_TIMESPAN {
        return Err(D::Error::custom(format!(
            "flood_ban_timespan must be at most {} seconds, got {}",
            MAX_FLOOD_BAN_TIMESPAN.as_secs(),
            timespan.as_secs()
        )));
    }
    Ok(timespan)
}

/// A peer is banned for flooding once it delivers more than this many times `flood_ban_max_msg_count` messages it
/// does not provably own (signed by another peer, or not attributable) within `flood_ban_timespan`.
pub(crate) const FORWARDED_FLOOD_BAN_FACTOR: usize = 10;
/// This node forwards at most this many times `flood_ban_max_msg_count` messages of other peers to any one peer per
/// `flood_ban_timespan`, so that relaying never takes it over a neighbour's forwarded-traffic limit. That holds only if
/// the neighbour runs the same `flood_ban_max_msg_count` and `flood_ban_timespan` (the defaults): a neighbour with a
/// lower count or a longer timespan can still ban an honest relay. This node's own unsigned re-broadcasts (for example
/// the mempool and base node propagating transactions and blocks) also count in a neighbour's forwarded series and are
/// not budgeted, so they share the neighbour's `FORWARDED_FLOOD_BAN_FACTOR` limit with up to this many forwarded
/// messages.
pub(crate) const FORWARD_BUDGET_FACTOR: usize = 5;
const _: () = assert!(FORWARD_BUDGET_FACTOR < FORWARDED_FLOOD_BAN_FACTOR);
/// This node forwards at most this many times `flood_ban_max_msg_count` messages delivered by any one source peer per
/// `flood_ban_timespan`, counted once per message however many peers it goes to. A forwarded message always has a
/// destination, so it goes to that peer when connected, otherwise to at most `num_neighbouring_nodes` peers. At 1, a
/// source gets as many forwarded messages as it may send of its own, and at the first hop it takes more than
/// `FORWARD_BUDGET_FACTOR` sources to use up the budget towards any one peer.
///
/// One hop on it is cheaper: a relay R is itself one source at each of its peers, so about c / `num_neighbouring_nodes`
/// identities connected to R (c being R's node connections), rounded up, can use up R's budget at every one of its
/// peers, which then drop what R relays for the rest of the window. That is a drop, never a ban, and no worse than
/// without a budget, where R would be banned. The factor is not raised to make this harder, because a higher factor
/// would let a single identity push more through than it could without a budget.
pub(crate) const FORWARD_SOURCE_BUDGET_FACTOR: usize = 1;
/// The largest body a Join, Discovery or DiscoveryResponse may have, checked on the received (possibly encrypted)
/// bytes. An honest one carries a single identity claim of at most `max_permitted_peer_addresses_per_claim` (5)
/// addresses, each at most a 253-byte DNS name and a TCP port, so its plain text is under 2 KiB; encryption pads it to
/// one 6000-byte block. Even 5 claims of 5 such addresses (`max_permitted_peer_claims`) stay far below this.
pub(crate) const MAX_DHT_PROTOCOL_BODY_BYTES: usize = 32 * 1024;
/// Lower bound for `source_budget_window`.
const MIN_SOURCE_BUDGET_WINDOW: Duration = Duration::from_secs(60);
/// Bounds for `on_connect_sync_timeout`.
const MIN_ON_CONNECT_SYNC_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ON_CONNECT_SYNC_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Lower bound for `join_cooldown_interval`.
const MIN_JOIN_COOLDOWN_INTERVAL: Duration = Duration::from_secs(60);
/// Lower bound for `discovery_cooldown_interval`.
const MIN_DISCOVERY_COOLDOWN_INTERVAL: Duration = Duration::from_secs(10);
/// Lower bound for `attempted_peers_ttl`.
const MIN_ATTEMPTED_PEERS_TTL: Duration = Duration::from_secs(1);

const fn default_discovery_cooldown_interval() -> Duration {
    Duration::from_secs(60)
}

const fn default_discovery_cooldown_capacity() -> usize {
    10_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DhtConfig {
    /// The major protocol version to use. Default: DhtProtocolVersion::latest()
    pub protocol_version: DhtProtocolVersion,
    /// The `DbConnectionUrl` for the Dht database. Default: `dht.sqlite` under the data directory (set by the p2p
    /// config; `DhtConfig::default()` itself uses `:memory:`). `:memory:` is accepted only with a single connection
    /// and is lost on restart.
    pub database_url: DbConnectionUrl,
    /// The number of peers to connect to as part of the managed peer pool.
    /// Default: 6
    pub num_neighbouring_nodes: usize,
    /// Additional number of random peers to include in the managed peer pool.
    /// The total managed pool size is `num_neighbouring_nodes + num_random_nodes`.
    /// Default: 6
    pub num_random_nodes: usize,
    /// Connections above the configured number of pool peers will be removed
    /// (default: false)
    pub minimize_connections: bool,
    /// Send to this many peers when using the broadcast strategy
    /// Default: 8
    pub broadcast_factor: usize,
    /// Send to this many peers when using the propagate strategy
    /// Default: 20
    pub propagation_factor: usize,
    /// The target capacity of the message hash cache. The cache is trimmed every max(capacity / 10, 100) new entries.
    /// Each signed entry is kept until its message expires plus 10 min of clock slack, but at least 3 h 10 min and at
    /// most 24 h after its last hit; an unsigned entry is kept for 3 h 10 min after its last hit. A trim removes
    /// entries past that point down to this size. If the cache is still above a ceiling of 10 x capacity, the
    /// least recently hit entries are removed down to the ceiling, unsigned ones first, even if unexpired; a
    /// message evicted that way can be accepted again. The cache holds at most about 10 x capacity + max(capacity
    /// / 10, 100) entries. Default: 50,000
    pub dedup_cache_capacity: usize,
    /// The periodic trim interval for items in the message hash cache. This is a fallback; the cache is also trimmed
    /// as it grows, with the same rules (see `dedup_cache_capacity`).
    /// Default: 12 x 60 x 60s (12 hours)
    #[serde(with = "serializers::seconds_nonzero")]
    pub dedup_cache_trim_interval: Duration,
    /// The number of occurrences of a message is allowed to pass through the DHT pipeline before being
    /// deduped/discarded
    /// Default: 1
    pub dedup_allowed_message_occurrences: usize,
    /// The duration to wait for a peer discovery to complete before giving up.
    /// Default: 2 minutes
    #[serde(with = "serializers::seconds")]
    pub discovery_request_timeout: Duration,
    /// Set to true to automatically broadcast a join message when ready, otherwise false. Default: false here, but the
    /// p2p config default (`P2pConfig::default()`, used by the base node and wallet) sets it to true.
    pub auto_join: bool,
    /// The minimum time between sending a Join message to the network. Joins are only sent when the node establishes
    /// enough connections to the network as determined by comms ConnectivityManager. If a join was sent and then state
    /// change happens again after this period, another join will be sent. It also governs receive-side
    /// re-propagation: a Join from the same origin is relayed at most once per this interval. At least 1 minute.
    /// Default: 10 minutes
    #[serde(with = "serializers::seconds")]
    pub join_cooldown_interval: Duration,
    /// The most Join origins remembered for the receive-side `join_cooldown_interval`. The oldest are forgotten first.
    /// Default: 10,000
    pub join_cooldown_capacity: usize,
    /// The minimum time before answering another inbound Discovery message from the same origin. Discovery messages
    /// are dropped while an origin is in cooldown so a known peer cannot force repeated answered Discoveries (the
    /// peer-DB write and the outbound response) through relays. At least 10 seconds, and clamped below
    /// `discovery_request_timeout` so a retry after a lost response is not dropped.
    /// Default: 1 minute
    #[serde(default = "default_discovery_cooldown_interval", with = "serializers::seconds")]
    pub discovery_cooldown_interval: Duration,
    /// The most Discovery origins remembered for `discovery_cooldown_interval`. The oldest are forgotten first.
    /// Default: 10,000
    #[serde(default = "default_discovery_cooldown_capacity")]
    pub discovery_cooldown_capacity: usize,
    pub connectivity: DhtConnectivityConfig,
    /// Network discovery config
    pub network_discovery: NetworkDiscoveryConfig,
    /// Length of time to ban a peer if the peer misbehaves at the DHT-level.
    /// Default: 2 hrs
    #[serde(with = "serializers::seconds")]
    pub ban_duration: Duration,
    /// Length of time to ban a peer for a "short" duration.
    /// Default: 10 mins
    #[serde(with = "serializers::seconds")]
    pub ban_duration_short: Duration,
    /// The maximum number of messages over `flood_ban_timespan` to allow before banning the peer (for
    /// `ban_duration_short`). Every message a peer delivers counts, including invalid ones, except duplicates
    /// that another peer delivered first. Messages the peer may only be relaying (signed by another peer, or not
    /// attributable) count separately, against a limit of 10 x this. The DHT keeps the times of up to that many
    /// messages per peer. Must be in 1..=1,000,000.
    /// Default: 1000 messages
    #[serde(deserialize_with = "deserialize_flood_ban_max_msg_count")]
    pub flood_ban_max_msg_count: usize,
    /// The timespan over which to calculate the max message rate. A flood is detected as messages arrive, and the
    /// peer is banned within 10 seconds (or this timespan, if shorter).
    /// `flood_ban_max_msg_count / flood_ban_timespan (as seconds) = avg. messages per second over the timespan`
    /// Must be in 1..=86,400 seconds (1 day).
    /// Default: 60 seconds
    #[serde(
        serialize_with = "serializers::seconds_nonzero::serialize",
        deserialize_with = "deserialize_flood_ban_timespan"
    )]
    pub flood_ban_timespan: Duration,
    /// Once a peer has been marked as offline, wait at least this length of time before reconsidering them.
    /// In a situation where a node is not well-connected and many nodes are locally marked as offline, we can retry
    /// peers that were previously tried.
    /// Default: 24 hours
    #[serde(with = "serializers::seconds")]
    pub offline_peer_cooldown: Duration,
    /// The maximum number of peer claims accepted by this node. Only peer sync sends more than one claim.
    /// Default: 5
    pub max_permitted_peer_claims: usize,
    /// Configuration for peer validation
    /// See [PeerValidatorConfig]
    pub peer_validator_config: PeerValidatorConfig,
    /// Addresses that should never be dialed (default value = []). This can be a specific address or an IPv4/TCP
    /// range. Example: When used in conjunction with `allow_test_addresses = true` (but it could be any other
    /// range)   `excluded_dial_addresses = ["/ip4/127.*.0:49.*/tcp/*", "/ip4/127.*.101:255.*/tcp/*"]`
    ///                or
    ///   `excluded_dial_addresses = ["/ip4/127.0:0.1/tcp/122", "/ip4/127.0:0.1/tcp/1000:2000"]`
    pub excluded_dial_addresses: MultiaddrRangeList,
    /// Enables the DHT to forward messages to other nodes in the network - communication nodes only
    /// Default: false
    pub enable_forwarding: bool,
}

impl DhtConfig {
    /// Default testnet configuration
    pub fn default_testnet() -> Self {
        Default::default()
    }

    /// Default mainnet configuration
    pub fn default_mainnet() -> Self {
        Default::default()
    }

    /// Default local test configuration
    pub fn default_local_test() -> Self {
        Self {
            database_url: DbConnectionUrl::Memory,
            auto_join: false,
            network_discovery: NetworkDiscoveryConfig {
                // If a test requires the peer probe they should explicitly enable it
                enabled: false,
                initial_peer_sync_delay: None,
                ..Default::default()
            },
            peer_validator_config: PeerValidatorConfig {
                allow_test_addresses: true,
                ..Default::default()
            },
            excluded_dial_addresses: vec![].into(),
            enable_forwarding: true,
            ..Default::default()
        }
    }

    /// Sets relative paths to use a common base path
    pub fn set_base_path<P: AsRef<Path>>(&mut self, base_path: P) {
        self.database_url.set_base_path(base_path);
    }

    /// Brings the rebootstrap settings into a sane range, logging a warning for each one that was out of it. Applied
    /// when the DHT is initialized.
    #[allow(clippy::too_many_lines)]
    pub fn clamp_rebootstrap_settings(&mut self) {
        let defaults = DhtConnectivityConfig::default();
        let connectivity = &mut self.connectivity;
        let ratio = connectivity.pool_starved_threshold_ratio;
        if !ratio.is_finite() || ratio <= 0.0 || ratio > 1.0 {
            warn!(
                target: LOG_TARGET,
                "pool_starved_threshold_ratio {ratio} must be in (0, 1]. Using {}",
                defaults.pool_starved_threshold_ratio
            );
            connectivity.pool_starved_threshold_ratio = defaults.pool_starved_threshold_ratio;
        }
        if connectivity.pool_starved_ticks < 1 {
            warn!(target: LOG_TARGET, "pool_starved_ticks must be at least 1. Using 1");
            connectivity.pool_starved_ticks = 1;
        }
        if connectivity.rebootstrap_cooldown_min < MIN_REBOOTSTRAP_COOLDOWN {
            warn!(
                target: LOG_TARGET,
                "rebootstrap_cooldown_min must be at least {MIN_REBOOTSTRAP_COOLDOWN:.0?}. Using that"
            );
            connectivity.rebootstrap_cooldown_min = MIN_REBOOTSTRAP_COOLDOWN;
        }
        if connectivity.rebootstrap_cooldown_min > MAX_REBOOTSTRAP_COOLDOWN {
            warn!(
                target: LOG_TARGET,
                "rebootstrap_cooldown_min must be at most {MAX_REBOOTSTRAP_COOLDOWN:.0?}. Using that"
            );
            connectivity.rebootstrap_cooldown_min = MAX_REBOOTSTRAP_COOLDOWN;
        }
        if connectivity.rebootstrap_cooldown_max > MAX_REBOOTSTRAP_COOLDOWN {
            warn!(
                target: LOG_TARGET,
                "rebootstrap_cooldown_max must be at most {MAX_REBOOTSTRAP_COOLDOWN:.0?}. Using that"
            );
            connectivity.rebootstrap_cooldown_max = MAX_REBOOTSTRAP_COOLDOWN;
        }
        if connectivity.rebootstrap_cooldown_max < connectivity.rebootstrap_cooldown_min {
            warn!(
                target: LOG_TARGET,
                "rebootstrap_cooldown_max must be at least rebootstrap_cooldown_min. Using {:.0?}",
                connectivity.rebootstrap_cooldown_min
            );
            connectivity.rebootstrap_cooldown_max = connectivity.rebootstrap_cooldown_min;
        }
        let discovery = &mut self.network_discovery;
        if discovery.rebootstrap_connected_peers > MAX_REBOOTSTRAP_CONNECTED_PEERS {
            warn!(
                target: LOG_TARGET,
                "rebootstrap_connected_peers must be at most {MAX_REBOOTSTRAP_CONNECTED_PEERS}. Using that"
            );
            discovery.rebootstrap_connected_peers = MAX_REBOOTSTRAP_CONNECTED_PEERS;
        }
        if discovery.max_seed_peer_sync_count > MAX_SEED_PEER_SYNC_COUNT {
            warn!(
                target: LOG_TARGET,
                "max_seed_peer_sync_count must be at most {MAX_SEED_PEER_SYNC_COUNT}. Using that"
            );
            discovery.max_seed_peer_sync_count = MAX_SEED_PEER_SYNC_COUNT;
        }
        if discovery.on_connect_resync_ttl < MIN_ON_CONNECT_RESYNC_TTL {
            warn!(
                target: LOG_TARGET,
                "on_connect_resync_ttl must be at least {MIN_ON_CONNECT_RESYNC_TTL:.0?}. Using that"
            );
            discovery.on_connect_resync_ttl = MIN_ON_CONNECT_RESYNC_TTL;
        }
        // Zero would also stop a rebootstrap storing anything
        if discovery.max_stored_per_source < 1 {
            warn!(target: LOG_TARGET, "max_stored_per_source must be at least 1. Using 1");
            discovery.max_stored_per_source = 1;
        }
        if discovery.source_budget_window < MIN_SOURCE_BUDGET_WINDOW {
            warn!(
                target: LOG_TARGET,
                "source_budget_window must be at least {MIN_SOURCE_BUDGET_WINDOW:.0?}. Using that"
            );
            discovery.source_budget_window = MIN_SOURCE_BUDGET_WINDOW;
        }
        if discovery.on_connect_sync_timeout < MIN_ON_CONNECT_SYNC_TIMEOUT {
            warn!(
                target: LOG_TARGET,
                "on_connect_sync_timeout must be at least {MIN_ON_CONNECT_SYNC_TIMEOUT:.0?}. Using that"
            );
            discovery.on_connect_sync_timeout = MIN_ON_CONNECT_SYNC_TIMEOUT;
        }
        if discovery.on_connect_sync_timeout > MAX_ON_CONNECT_SYNC_TIMEOUT {
            warn!(
                target: LOG_TARGET,
                "on_connect_sync_timeout must be at most {MAX_ON_CONNECT_SYNC_TIMEOUT:.0?}. Using that"
            );
            discovery.on_connect_sync_timeout = MAX_ON_CONNECT_SYNC_TIMEOUT;
        }
        if discovery.attempted_peers_ttl < MIN_ATTEMPTED_PEERS_TTL {
            warn!(
                target: LOG_TARGET,
                "attempted_peers_ttl must be at least {MIN_ATTEMPTED_PEERS_TTL:.0?}. Using that"
            );
            discovery.attempted_peers_ttl = MIN_ATTEMPTED_PEERS_TTL;
        }
        // It also sets how often a Join from one origin is relayed
        if self.join_cooldown_interval < MIN_JOIN_COOLDOWN_INTERVAL {
            warn!(
                target: LOG_TARGET,
                "join_cooldown_interval must be at least {MIN_JOIN_COOLDOWN_INTERVAL:.0?}. Using that"
            );
            self.join_cooldown_interval = MIN_JOIN_COOLDOWN_INTERVAL;
        }
        if self.join_cooldown_capacity < 1 {
            warn!(target: LOG_TARGET, "join_cooldown_capacity must be at least 1. Using 1");
            self.join_cooldown_capacity = 1;
        }
        if self.discovery_cooldown_interval < MIN_DISCOVERY_COOLDOWN_INTERVAL {
            warn!(
                target: LOG_TARGET,
                "discovery_cooldown_interval must be at least {MIN_DISCOVERY_COOLDOWN_INTERVAL:.0?}. Using that"
            );
            self.discovery_cooldown_interval = MIN_DISCOVERY_COOLDOWN_INTERVAL;
        }
        if self.discovery_request_timeout > MIN_DISCOVERY_COOLDOWN_INTERVAL &&
            self.discovery_cooldown_interval >= self.discovery_request_timeout
        {
            let clamped = self.discovery_request_timeout.saturating_sub(Duration::from_secs(1));
            warn!(
                target: LOG_TARGET,
                "discovery_cooldown_interval ({:.0?}) must be less than discovery_request_timeout ({:.0?}) so retries after a lost response are not dropped. Using {clamped:.0?}",
                self.discovery_cooldown_interval,
                self.discovery_request_timeout,
            );
            self.discovery_cooldown_interval = clamped;
        }
        if self.discovery_cooldown_capacity < 1 {
            warn!(
                target: LOG_TARGET,
                "discovery_cooldown_capacity must be at least 1. Using 1"
            );
            self.discovery_cooldown_capacity = 1;
        }
    }

    /// Returns a ban duration from the given severity
    pub fn ban_duration_from_severity(&self, severity: OffenceSeverity) -> Duration {
        match severity {
            OffenceSeverity::Low | OffenceSeverity::Medium => self.ban_duration_short,
            OffenceSeverity::High => self.ban_duration,
        }
    }
}

impl Default for DhtConfig {
    fn default() -> Self {
        // NB: please remember to update field comments to reflect these defaults
        Self {
            protocol_version: DhtProtocolVersion::latest(),
            num_neighbouring_nodes: 6,
            num_random_nodes: 6,
            minimize_connections: false,
            propagation_factor: 20,
            broadcast_factor: 8,
            dedup_cache_capacity: 50_000,
            dedup_cache_trim_interval: Duration::from_secs(12 * 60 * 60), // 12 hours
            dedup_allowed_message_occurrences: 1,
            database_url: DbConnectionUrl::Memory,
            discovery_request_timeout: Duration::from_secs(2 * 60),
            connectivity: DhtConnectivityConfig::default(),
            auto_join: false,
            join_cooldown_interval: Duration::from_secs(10 * 60),
            join_cooldown_capacity: 10_000,
            discovery_cooldown_interval: default_discovery_cooldown_interval(),
            discovery_cooldown_capacity: default_discovery_cooldown_capacity(),
            network_discovery: Default::default(),
            ban_duration: Duration::from_secs(2 * 60 * 60),
            ban_duration_short: Duration::from_secs(10 * 60),
            flood_ban_max_msg_count: 1000,
            flood_ban_timespan: Duration::from_secs(60),
            max_permitted_peer_claims: 5,
            offline_peer_cooldown: Duration::from_secs(24 * 60 * 60),
            peer_validator_config: Default::default(),
            excluded_dial_addresses: vec![].into(),
            enable_forwarding: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DhtConnectivityConfig {
    /// The interval to update the peer pool, if necessary.
    /// Default: 2 minutes
    #[serde(with = "serializers::seconds_nonzero")]
    pub update_interval: Duration,
    /// The interval to change the random pool peers.
    /// Default: 2 hours
    #[serde(with = "serializers::seconds")]
    pub random_pool_refresh_interval: Duration,
    /// Length of cooldown when high connection failure rates are encountered. Default: 45s
    #[serde(with = "serializers::seconds")]
    pub high_failure_rate_cooldown: Duration,
    /// The minimum desired ratio of TCPv4 to Tor connections. TCPv4 addresses have some significant cost to create,
    /// making sybil attacks costly. This setting does not guarantee this ratio is maintained.
    /// Currently, it only emits a warning if the ratio is below this setting.
    /// Default: 0.1 (10%)
    pub minimum_desired_tcpv4_node_ratio: f32,
    /// This is the percentage of nodes that we want to churn per refresh cycle
    /// This percentage of nodes will be randomly chosen and disconnected, and then replaced by new nodes,
    pub churn_rate: usize,
    /// The pool counts as starved while the number of connected, outbound-dialled pool peers is below this fraction
    /// of the pool target (`num_neighbouring_nodes + num_random_nodes`). Inbound peers do not count.
    /// Default: 0.5
    pub pool_starved_threshold_ratio: f32,
    /// The number of consecutive `update_interval` ticks the pool must be starved before a peer rebootstrap is
    /// requested.
    /// Default: 3
    pub pool_starved_ticks: usize,
    /// The minimum time between peer rebootstraps while the pool stays starved. The first rebootstrap fires
    /// immediately; after that the cooldown starts here and doubles each time, up to `rebootstrap_cooldown_max`.
    /// Default: 10 minutes
    #[serde(with = "serializers::seconds")]
    pub rebootstrap_cooldown_min: Duration,
    /// The ceiling for the doubling rebootstrap cooldown.
    /// Default: 2 hours
    #[serde(with = "serializers::seconds")]
    pub rebootstrap_cooldown_max: Duration,
}

impl Default for DhtConnectivityConfig {
    fn default() -> Self {
        Self {
            update_interval: Duration::from_secs(2 * 60),
            random_pool_refresh_interval: Duration::from_secs(2 * 60 * 60),
            high_failure_rate_cooldown: Duration::from_secs(45),
            minimum_desired_tcpv4_node_ratio: 0.1,
            churn_rate: 10,
            pool_starved_threshold_ratio: 0.5,
            pool_starved_ticks: 3,
            rebootstrap_cooldown_min: Duration::from_secs(10 * 60),
            rebootstrap_cooldown_max: Duration::from_secs(2 * 60 * 60),
        }
    }
}

#[cfg(test)]
mod test {
    use serde::de::{IntoDeserializer, value::Error};

    use super::*;

    #[test]
    fn flood_ban_max_msg_count_is_bounded() {
        let parse =
            |count: usize| deserialize_flood_ban_max_msg_count(IntoDeserializer::<Error>::into_deserializer(count));
        assert!(parse(0).is_err());
        assert!(parse(MAX_FLOOD_BAN_MAX_MSG_COUNT + 1).is_err());
        assert_eq!(parse(1).unwrap(), 1);
        assert_eq!(parse(MAX_FLOOD_BAN_MAX_MSG_COUNT).unwrap(), MAX_FLOOD_BAN_MAX_MSG_COUNT);
    }

    #[test]
    fn flood_ban_timespan_is_bounded() {
        let parse = |secs: u64| deserialize_flood_ban_timespan(IntoDeserializer::<Error>::into_deserializer(secs));
        assert!(parse(0).is_err());
        assert!(parse(MAX_FLOOD_BAN_TIMESPAN.as_secs() + 1).is_err());
        assert_eq!(parse(1).unwrap(), Duration::from_secs(1));
        assert_eq!(parse(MAX_FLOOD_BAN_TIMESPAN.as_secs()).unwrap(), MAX_FLOOD_BAN_TIMESPAN);
    }

    #[test]
    fn rebootstrap_settings_are_clamped() {
        let mut config = DhtConfig::default();
        config.connectivity.pool_starved_threshold_ratio = f32::NAN;
        config.connectivity.pool_starved_ticks = 0;
        config.connectivity.rebootstrap_cooldown_min = Duration::from_secs(1);
        config.connectivity.rebootstrap_cooldown_max = Duration::from_secs(2);
        config.network_discovery.rebootstrap_connected_peers = 1000;
        config.network_discovery.on_connect_resync_ttl = Duration::ZERO;
        config.clamp_rebootstrap_settings();

        assert!((config.connectivity.pool_starved_threshold_ratio - 0.5).abs() < f32::EPSILON);
        assert_eq!(config.connectivity.pool_starved_ticks, 1);
        assert_eq!(config.connectivity.rebootstrap_cooldown_min, MIN_REBOOTSTRAP_COOLDOWN);
        assert_eq!(config.connectivity.rebootstrap_cooldown_max, MIN_REBOOTSTRAP_COOLDOWN);
        assert_eq!(
            config.network_discovery.rebootstrap_connected_peers,
            MAX_REBOOTSTRAP_CONNECTED_PEERS
        );
        assert_eq!(
            config.network_discovery.on_connect_resync_ttl,
            MIN_ON_CONNECT_RESYNC_TTL
        );

        let mut config = DhtConfig::default();
        config.connectivity.rebootstrap_cooldown_min = Duration::MAX;
        config.connectivity.rebootstrap_cooldown_max = Duration::MAX;
        config.network_discovery.max_seed_peer_sync_count = 1000;
        config.clamp_rebootstrap_settings();
        assert_eq!(config.connectivity.rebootstrap_cooldown_min, MAX_REBOOTSTRAP_COOLDOWN);
        assert_eq!(config.connectivity.rebootstrap_cooldown_max, MAX_REBOOTSTRAP_COOLDOWN);
        assert_eq!(
            config.network_discovery.max_seed_peer_sync_count,
            MAX_SEED_PEER_SYNC_COUNT
        );

        for ratio in [0.0, -1.0, 1.5, f32::INFINITY] {
            config.connectivity.pool_starved_threshold_ratio = ratio;
            config.clamp_rebootstrap_settings();
            assert!((config.connectivity.pool_starved_threshold_ratio - 0.5).abs() < f32::EPSILON);
        }

        let mut config = DhtConfig::default();
        config.network_discovery.max_stored_per_source = 0;
        config.network_discovery.source_budget_window = Duration::ZERO;
        config.network_discovery.on_connect_sync_timeout = Duration::ZERO;
        config.network_discovery.attempted_peers_ttl = Duration::ZERO;
        config.join_cooldown_capacity = 0;
        config.join_cooldown_interval = Duration::ZERO;
        config.discovery_cooldown_capacity = 0;
        config.discovery_cooldown_interval = Duration::ZERO;
        config.clamp_rebootstrap_settings();
        assert_eq!(config.join_cooldown_interval, MIN_JOIN_COOLDOWN_INTERVAL);
        assert_eq!(config.discovery_cooldown_interval, MIN_DISCOVERY_COOLDOWN_INTERVAL);
        assert_eq!(config.network_discovery.max_stored_per_source, 1);
        assert_eq!(config.network_discovery.source_budget_window, MIN_SOURCE_BUDGET_WINDOW);
        assert_eq!(
            config.network_discovery.on_connect_sync_timeout,
            MIN_ON_CONNECT_SYNC_TIMEOUT
        );
        assert_eq!(config.network_discovery.attempted_peers_ttl, MIN_ATTEMPTED_PEERS_TTL);
        assert_eq!(config.join_cooldown_capacity, 1);
        assert_eq!(config.discovery_cooldown_capacity, 1);
        config.discovery_cooldown_interval = config.discovery_request_timeout;
        config.clamp_rebootstrap_settings();
        assert!(config.discovery_cooldown_interval < config.discovery_request_timeout);
        config.network_discovery.on_connect_sync_timeout = Duration::MAX;
        config.clamp_rebootstrap_settings();
        assert_eq!(
            config.network_discovery.on_connect_sync_timeout,
            MAX_ON_CONNECT_SYNC_TIMEOUT
        );

        // Sane settings are left alone
        let mut config = DhtConfig::default();
        config.connectivity.pool_starved_threshold_ratio = 1.0;
        config.clamp_rebootstrap_settings();
        assert!((config.connectivity.pool_starved_threshold_ratio - 1.0).abs() < f32::EPSILON);
        assert_eq!(
            config.connectivity.rebootstrap_cooldown_min,
            Duration::from_secs(10 * 60)
        );
        let defaults = DhtConfig::default();
        assert_eq!(
            config.network_discovery.on_connect_sync_timeout,
            defaults.network_discovery.on_connect_sync_timeout
        );
        assert_eq!(config.join_cooldown_capacity, defaults.join_cooldown_capacity);
        assert_eq!(config.join_cooldown_interval, defaults.join_cooldown_interval);
        assert_eq!(config.discovery_cooldown_capacity, defaults.discovery_cooldown_capacity);
        assert_eq!(config.discovery_cooldown_interval, defaults.discovery_cooldown_interval);
    }
}
