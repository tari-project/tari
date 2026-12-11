// Copyright 2020, The Tari Project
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

use std::{cmp, collections::HashSet, convert::TryInto, time::Duration};

use futures::StreamExt;
use log::*;
use rand::prelude::SliceRandom;
use tari_comms::{
    Minimized,
    PeerConnection,
    RefKind,
    peer_manager::{NodeId, Peer},
};
use tari_utilities::hex::Hex;
use tokio::task::JoinSet;

use crate::{
    DhtConfig,
    network_discovery::{
        discovering::is_connected,
        error::NetworkDiscoveryError,
        state_machine::{DhtNetworkDiscoveryRoundInfo, DiscoveryPhase, NetworkDiscoveryContext, StateEvent},
    },
    peer_validator::PeerValidator,
    proto::rpc::{GetPeersRequest, PeerInfo},
    rpc::{DhtClient, UnvalidatedPeerInfo},
};

// Use a reasonable value based on the existing configuration
const DHT_RPC_MAX_PEERS_PER_REQUEST: u32 = 500;

const LOG_TARGET: &str = "comms::dht::network_discovery::seed_strap";

#[derive(Debug)]
pub(super) struct SeedStrap {
    context: NetworkDiscoveryContext,
}

impl SeedStrap {
    pub fn new(context: NetworkDiscoveryContext) -> Self {
        Self { context }
    }

    pub async fn next_event(&mut self) -> StateEvent {
        debug!(target: LOG_TARGET, "Attempting to discover peers via seed nodes (SeedStrap).");

        let mut round_info = DhtNetworkDiscoveryRoundInfo {
            num_new_peers: 0,
            num_duplicate_peers: 0,
            num_succeeded: 0,
            sync_peers: Vec::new(),
            phase: DiscoveryPhase::SeedStrap,
        };

        match self.discover_peers_via_seeds(&mut round_info).await {
            Ok((num_added, seeds_communicated_with)) => {
                round_info.num_new_peers = num_added;

                if seeds_communicated_with == 0 {
                    warn!(
                        target: LOG_TARGET,
                        "SeedStrap: Failed to communicate with any seed nodes."
                    );
                } else if round_info.num_succeeded == 0 && num_added == 0 {
                    warn!(
                        target: LOG_TARGET,
                        "SeedStrap: Communicated with {} seed nodes but did not retrieve any peers.",
                        seeds_communicated_with
                    );
                } else if num_added == 0 {
                    warn!(
                        target: LOG_TARGET,
                        "SeedStrap: No (new) peers were discovered via seed nodes ({} successful seed node contacts).",
                         round_info.num_succeeded
                    );
                } else {
                    info!(
                        target: LOG_TARGET,
                        "SeedStrap: Added {} (new) peers via seed nodes ({} successful seed node contacts).",
                        num_added,
                        round_info.num_succeeded
                    );
                }

                debug!(
                    target: LOG_TARGET,
                    "SeedStrap: Round info at completion - new_peers: {}, duplicate_peers: {}, succeeded: {}, sync_peers_contacted: {}",
                    round_info.num_new_peers,
                    round_info.num_duplicate_peers,
                    round_info.num_succeeded,
                    round_info.sync_peers.len()
                );

                StateEvent::DiscoveryComplete(round_info)
            },
            Err(err) => {
                warn!(
                    target: LOG_TARGET,
                    "SeedStrap: Error during peer discovery via seed nodes: {err}. SeedStrap round considered failed."
                );

                debug!(
                    target: LOG_TARGET,
                    "SeedStrap: Round info at failure - new_peers: {}, duplicate_peers: {}, succeeded: {}, sync_peers_contacted: {}",
                    round_info.num_new_peers,
                    round_info.num_duplicate_peers,
                    round_info.num_succeeded,
                    round_info.sync_peers.len()
                );
                // Return DiscoveryComplete even on error, but with stats reflecting failure
                StateEvent::DiscoveryComplete(round_info)
            },
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn discover_peers_via_seeds(
        &mut self,
        round_info: &mut DhtNetworkDiscoveryRoundInfo,
    ) -> Result<(usize, usize), NetworkDiscoveryError> {
        let seed_peers_available = self.context.connectivity.get_seeds().await?;
        debug!(
            target: LOG_TARGET,
            "SeedStrap: Available seed peers from connectivity.get_seeds(): {}. Max to try (config): {}",
            seed_peers_available.len(),
            self.context.config.network_discovery.max_seed_peer_sync_count
        );

        if seed_peers_available.is_empty() {
            warn!(
                target: LOG_TARGET,
                "SeedStrap: No seed peers configured. Unable to perform initial peer discovery via seeds."
            );
            return Ok((0, 0));
        }

        let seed_node_ids_set: HashSet<NodeId> = seed_peers_available.iter().map(|p| p.node_id.clone()).collect();
        let mut total_peers_added_this_round = 0usize;
        let mut total_duplicates_this_round = 0usize;
        let mut attempted_seed_contacts = 0usize;
        let mut successful_seed_contacts = 0usize;

        let num_seeds_to_try = cmp::min(
            seed_peers_available.len(),
            self.context.config.network_discovery.max_seed_peer_sync_count,
        );

        let mut seed_peers = seed_peers_available.clone();
        seed_peers.shuffle(&mut rand::rng());
        let mut seed_peers_iter = seed_peers.iter();

        let max_peers_to_sync_per_round = self.config().network_discovery.max_peers_to_sync_per_round;
        let max_permitted_peer_claims = self.config().max_permitted_peer_claims;
        let max_permitted_peer_addresses_per_claim = self
            .config()
            .peer_validator_config
            .max_permitted_peer_addresses_per_claim;

        // Select the permitted concurrent number of seed peers to try
        let candidates: Vec<Peer> = seed_peers_iter.by_ref().take(num_seeds_to_try).cloned().collect();
        let num_seeds_this_round = candidates.len();
        round_info.sync_peers = candidates.iter().map(|p| p.node_id.clone()).collect();
        debug!(
            target: LOG_TARGET,
            "SeedStrap: Preparing to sync from up to {} seed peers. Selected peer IDs for this round: {:?}",
            num_seeds_this_round,
            round_info.sync_peers,
        );

        // Get peers from seeds concurrently. A `JoinSet` aborts its tasks when dropped, so a SeedStrap that is
        // abandoned part way (e.g. a rebootstrap takes over) does not leave seed syncs running in the background.
        let mut task_stream = JoinSet::new();
        for (idx, seed_peer_candidate) in candidates.into_iter().enumerate() {
            attempted_seed_contacts = attempted_seed_contacts.saturating_add(1);
            let seed_node_ids_set_clone = seed_node_ids_set.clone();
            let context_clone = self.context.clone();
            let dial_peer_timeout = self.config().network_discovery.bootstrap_dial_peer_timeout;
            let rpc_connect_timeout = self.config().network_discovery.bootstrap_rpc_connect_timeout;
            let rpc_get_peers_stream_timeout = self.config().network_discovery.bootstrap_rpc_get_peers_stream_timeout;
            let rpc_streaming_timeout = self.config().network_discovery.bootstrap_rpc_streaming_timeout;
            task_stream.spawn(async move {
                get_peers(
                    context_clone,
                    seed_peer_candidate,
                    num_seeds_this_round,
                    idx,
                    &seed_node_ids_set_clone,
                    max_peers_to_sync_per_round,
                    max_permitted_peer_claims,
                    max_permitted_peer_addresses_per_claim,
                    dial_peer_timeout,
                    rpc_connect_timeout,
                    rpc_get_peers_stream_timeout,
                    rpc_streaming_timeout,
                )
                .await
            });
        }

        let mut seeds_communicated_with = 0usize;
        while let Some(result) = task_stream.join_next().await {
            let (peers_from_seed, new_peers_this_seed, duplicates_this_seed, spawn_another_task) = match result {
                Ok((peers, n_new, n_dup, communicated)) => {
                    if communicated {
                        seeds_communicated_with = seeds_communicated_with.saturating_add(1);
                    }
                    (peers, n_new, n_dup, false)
                },
                Err(e) => {
                    debug!(target: LOG_TARGET, "SeedStrap: get_peers task unsuccessful, starting a new one: {e}");
                    (Vec::new(), 0, 0, true)
                },
            };

            if spawn_another_task || peers_from_seed.is_empty() {
                // Add a new task to the stream if the previous one failed
                if let Some(seed_peer_candidate) = seed_peers_iter.next().cloned() {
                    attempted_seed_contacts = attempted_seed_contacts.saturating_add(1);
                    round_info.sync_peers.push(seed_peer_candidate.node_id.clone());
                    let seed_node_ids_set_clone = seed_node_ids_set.clone();
                    let context_clone = self.context.clone();
                    let dial_timeout = self.config().network_discovery.bootstrap_dial_peer_timeout;
                    let rpc_connect_timeout = self.config().network_discovery.bootstrap_rpc_connect_timeout;
                    let rpc_get_peers_stream_timeout =
                        self.config().network_discovery.bootstrap_rpc_get_peers_stream_timeout;
                    let rpc_streaming_timeout = self.config().network_discovery.bootstrap_rpc_streaming_timeout;
                    task_stream.spawn(async move {
                        get_peers(
                            context_clone,
                            seed_peer_candidate,
                            num_seeds_this_round,
                            1,
                            &seed_node_ids_set_clone,
                            max_peers_to_sync_per_round,
                            max_permitted_peer_claims,
                            max_permitted_peer_addresses_per_claim,
                            dial_timeout,
                            rpc_connect_timeout,
                            rpc_get_peers_stream_timeout,
                            rpc_streaming_timeout,
                        )
                        .await
                    });
                }
                continue;
            } else {
                // This seed successfully provided peers
                round_info.num_succeeded = round_info.num_succeeded.saturating_add(1);
                successful_seed_contacts = successful_seed_contacts.saturating_add(1);
            }

            total_peers_added_this_round = total_peers_added_this_round.saturating_add(new_peers_this_seed);
            total_duplicates_this_round = total_duplicates_this_round.saturating_add(duplicates_this_seed);

            // Exit condition
            if self.early_exit_conditions_met(total_peers_added_this_round, successful_seed_contacts) {
                break;
            }
        }

        round_info.num_duplicate_peers = total_duplicates_this_round;

        info!(
            target: LOG_TARGET,
            "SeedStrap: discover_peers_via_seeds finished. Attempted to contact: {}/{}. Successfully synced from: {}. \
            Total new peers added in this round: {}. Total duplicates processed in this round: {}.",
            attempted_seed_contacts,
            num_seeds_to_try,
            round_info.num_succeeded,
            total_peers_added_this_round,
            total_duplicates_this_round
        );

        // Since count() returns usize directly, not a Result
        let total_peer_db_size = self.context.peer_manager.count().await;

        // For all(), we need to check if it returns a Result
        let non_seed_peers_from_db_count = match self.context.peer_manager.all(None).await {
            Ok(all_peers) => all_peers
                .iter()
                .filter(|p| !seed_node_ids_set.contains(&p.node_id))
                .count(),
            Err(e) => {
                warn!(
                    target: LOG_TARGET,
                    "SeedStrap: Error getting all peers after seed bootstrap: {e}"
                );
                0 // Default to 0 if we can't get the peers
            },
        };

        info!(
            target: LOG_TARGET,
            "SeedStrap: Peer DB counts after seed bootstrap completion: Total peers in DB = {total_peer_db_size}, Non-seed peers in DB = {non_seed_peers_from_db_count}"

        );

        Ok((total_peers_added_this_round, seeds_communicated_with))
    }

    fn early_exit_conditions_met(&self, total_peers_added_this_round: usize, successful_seed_contacts: usize) -> bool {
        // EARLY EXIT CONDITION: if min_desired_peers AND max_peers_to_sync_per_round are met
        // after at least one successful contact.
        if successful_seed_contacts > 0 && // Ensure we've actually talked to at least one seed successfully
            total_peers_added_this_round >= self.context.config.network_discovery.min_desired_peers &&
            total_peers_added_this_round >= self.context.config.network_discovery.max_peers_to_sync_per_round.try_into().unwrap_or(usize::MAX)
        {
            info!(
                target: LOG_TARGET,
                "SeedStrap: Early exit: Found sufficient peers. Total new peers ({}) >= min_desired_peers ({}) \
                AND >= max_peers_to_sync_per_round ({}). Exiting seed node loop after {} successful sync(s). \
                Signaling round as complete.",
                total_peers_added_this_round,
                self.context.config.network_discovery.min_desired_peers,
                self.context.config.network_discovery.max_peers_to_sync_per_round,
                successful_seed_contacts
            );
            return true;
        }

        // Additional early exit conditions:
        // 1. The soft limit for total peers needed must be enabled (> 0).
        // 2. The total number of peers added in this round must meet or exceed this soft limit.
        // 3. The number of successfully contacted seed peers must meet or exceed the configured minimum.
        let soft_peer_limit_enabled = self
            .context
            .config
            .network_discovery
            .seed_peer_min_initial_sync_peers_needed >
            0;
        let enough_total_peers_added = total_peers_added_this_round >=
            self.context
                .config
                .network_discovery
                .seed_peer_min_initial_sync_peers_needed;
        let enough_successful_seed_contacts = successful_seed_contacts >=
            self.context
                .config
                .network_discovery
                .min_successful_seed_contacts_for_early_exit;

        if soft_peer_limit_enabled && enough_total_peers_added && enough_successful_seed_contacts {
            info!(
                target: LOG_TARGET,
                "SeedStrap: Original early exit conditions met. Total peers added ({}) >= needed ({}). Successful \
                seed contacts ({}) >= min ({}). Exiting seed node loop.",
                total_peers_added_this_round,
                self.context.config.network_discovery.seed_peer_min_initial_sync_peers_needed,
                successful_seed_contacts,
                self.context.config.network_discovery.min_successful_seed_contacts_for_early_exit
            );
            return true;
        }

        false
    }

    #[inline]
    fn config(&self) -> &DhtConfig {
        &self.context.config
    }
}

#[allow(clippy::too_many_lines)]
async fn get_peers(
    context: NetworkDiscoveryContext,
    seed_peer_candidate: Peer,
    num_seeds_this_round: usize,
    idx: usize,
    seed_node_ids_set: &HashSet<NodeId>,
    max_peers_to_sync_per_round: u32,
    max_permitted_peer_claims: usize,
    max_permitted_peer_addresses_per_claim: usize,
    dial_peer_timeout: Duration,
    rpc_connect_timeout: Duration,
    rpc_get_peers_stream_timeout: Duration,
    rpc_streaming_timeout: Duration,
) -> (Vec<PeerInfo>, usize, usize, bool) {
    let seed_peer_node_id_str = seed_peer_candidate.node_id.to_string();

    let mut communicated_with_seed = false;
    if context.node_identity.node_id() == &seed_peer_candidate.node_id {
        info!(
            target: LOG_TARGET,
            "SeedStrap: Attempt {}/{}: Skipping self as seed peer candidate (node_id: {}).",
            idx.saturating_add(1),
            num_seeds_this_round,
            seed_peer_node_id_str
        );
        return (vec![], 0, 0, communicated_with_seed);
    }

    debug!(
        target: LOG_TARGET,
        "SeedStrap: Attempt {}/{}: Attempting to connect to seed peer '{}' to get their peer list",
        idx.saturating_add(1),
        num_seeds_this_round,
        seed_peer_node_id_str
    );

    const NUM_RETRIES: usize = 3;
    let mut peers_from_seed = vec![];
    for attempt in 1..=NUM_RETRIES {
        let was_connected = is_connected(&mut context.connectivity.clone(), &seed_peer_candidate.node_id).await;
        let dial_result = tokio::time::timeout(
            dial_peer_timeout,
            context
                .connectivity
                .dial_peer(seed_peer_candidate.node_id.clone(), RefKind::Weak),
        )
        .await;
        let mut conn = match dial_result {
            Ok(Ok(conn)) => conn,
            Ok(Err(e)) => {
                warn!(
                    target: LOG_TARGET,
                    "SeedStrap: Attempt {}/{}: Failed to dial seed peer '{}': {}.",
                    idx.saturating_add(1),
                    num_seeds_this_round,
                    seed_peer_node_id_str,
                    e
                );
                return (vec![], 0, 0, communicated_with_seed);
            },
            Err(_) => {
                warn!(
                    target: LOG_TARGET,
                    "SeedStrap: Peer dial_peer to seed '{seed_peer_node_id_str}' timed out after {dial_peer_timeout:?}"
                );
                return (vec![], 0, 0, communicated_with_seed);
            },
        };

        debug!(
            target: LOG_TARGET,
            "SeedStrap: Connected to seed peer '{seed_peer_node_id_str}'. Requesting peer list. Try {attempt} of {NUM_RETRIES}."
        );

        match fetch_peers_from_connection(
            &mut conn,
            max_peers_to_sync_per_round,
            max_permitted_peer_claims,
            max_permitted_peer_addresses_per_claim,
            rpc_connect_timeout,
            rpc_get_peers_stream_timeout,
            rpc_streaming_timeout,
        )
        .await
        {
            Ok(peers) => {
                if !communicated_with_seed {
                    communicated_with_seed = true;
                }
                if peers.is_empty() && !conn.is_connected() && attempt < NUM_RETRIES {
                    debug!(
                        target: LOG_TARGET,
                        "SeedStrap: Connection to seed peer '{seed_peer_node_id_str}' lost on try {attempt}. Will retry."
                    );
                    continue;
                }
                disconnect_seed_if_ours(&context, &mut conn, was_connected, "SeedStrap disconnect seed on Ok").await;
                peers_from_seed = peers;
                break;
            },
            Err(e) => {
                warn!(
                    target: LOG_TARGET,
                    "SeedStrap: Attempt {}/{}: Failed to fetch peers from seed peer '{}': {}. Disconnecting and continuing.",
                    idx.saturating_add(1),
                    num_seeds_this_round,
                    seed_peer_node_id_str,
                    e
                );
                disconnect_seed_if_ours(&context, &mut conn, was_connected, "SeedStrap disconnect seed on Error").await;
                return (vec![], 0, 0, communicated_with_seed);
            },
        };
    }

    if peers_from_seed.is_empty() {
        info!(
            target: LOG_TARGET,
            "SeedStrap: Attempt {}/{}: Seed peer '{}' returned an empty peer list. Disconnecting.",
            idx.saturating_add(1),
            num_seeds_this_round,
            seed_peer_node_id_str
        );
        return (vec![], 0, 0, communicated_with_seed);
    }

    debug!(
        target: LOG_TARGET,
        "SeedStrap: Successfully fetched {} peer entries from seed peer '{}'. Disconnecting before processing.",
        peers_from_seed.len(),
        seed_peer_node_id_str
    );

    let mut new_peers_this_seed = 0usize;
    let mut duplicates_this_seed = 0usize;

    let peers_count = peers_from_seed.len();
    debug!(
        target: LOG_TARGET,
        "SeedStrap: Attempt {}/{}: Beginning to process {} peers from seed peer '{}'",
        idx.saturating_add(1),
        num_seeds_this_round,
        peers_count,
        seed_peer_node_id_str
    );

    #[allow(clippy::mutable_key_type)]
    let mut seen_public_keys = HashSet::new();
    for (peer_idx_loop, peer_info_proto) in peers_from_seed.iter().enumerate() {
        let new_peer_candidate: UnvalidatedPeerInfo = match peer_info_proto.clone().try_into() {
            Ok(p) => p,
            Err(e) => {
                debug!(
                    target: LOG_TARGET,
                    "SeedStrap: (From Seed '{}', Peer Candidate {}/{}): Invalid peer data received, skipping: {}",
                    seed_peer_node_id_str,
                    peer_idx_loop.saturating_add(1),
                    peers_count,
                    e
                );
                continue; // Skip this invalid entry
            },
        };
        if !seen_public_keys.insert(new_peer_candidate.public_key.clone()) {
            debug!(
                target: LOG_TARGET,
                "SeedStrap: (From Seed '{}', Peer Candidate {}/{}): Duplicate peer candidate {} in single seed response, skipping.",
                seed_peer_node_id_str,
                peer_idx_loop.saturating_add(1),
                peers_count,
                new_peer_candidate.public_key
            );
            continue;
        }

        let candidate_node_id = NodeId::from_public_key(&new_peer_candidate.public_key);
        trace!(
            target: LOG_TARGET,
            "SeedStrap: (From Seed '{}', Peer Candidate {}/{}): Processing candidate NodeId = {}",
            seed_peer_node_id_str,
            peer_idx_loop.saturating_add(1),
            peers_count,
            candidate_node_id
        );

        if new_peer_candidate.public_key == *context.node_identity.public_key() {
            trace!(target: LOG_TARGET, "SeedStrap: (From Seed '{}', Peer Candidate {}/{}): Skipping self.", seed_peer_node_id_str, peer_idx_loop.saturating_add(1), peers_count);
            continue;
        }

        if seed_node_ids_set.contains(&candidate_node_id) {
            trace!(
                target: LOG_TARGET,
                "SeedStrap: (From Seed '{}', Peer Candidate {}/{}): Skipping known seed peer {}.",
                seed_peer_node_id_str,
                peer_idx_loop.saturating_add(1),
                peers_count,
                candidate_node_id
            );
            continue;
        }

        let maybe_existing_peer = match context
            .peer_manager
            .find_by_public_key(&new_peer_candidate.public_key)
            .await
        {
            Ok(peer) => peer,
            Err(e) => {
                warn!(
                    target: LOG_TARGET,
                    "SeedStrap: (Seed '{}', Peer Candidate {}/{}): Error searching for existing peer candidate {} by public key: {}. Skipping.",
                    seed_peer_node_id_str,
                                peer_idx_loop.saturating_add(1),
                                peers_count,
                                candidate_node_id,
                                e
                );
                continue;
            },
        };

        let is_new_peer = maybe_existing_peer.is_none();

        let validator = PeerValidator::new(&context.config);
        match validator.validate_peer(new_peer_candidate, maybe_existing_peer) {
            Ok(valid_peer) => {
                debug!(
                    target: LOG_TARGET,
                    "SeedStrap: (From Seed '{}', Peer Candidate {}/{}): Peer {} from seed '{}' is valid. New: {}. Adding to peer manager.",
                    seed_peer_node_id_str,
                    peer_idx_loop.saturating_add(1),
                    peers_count,
                    valid_peer.node_id,
                    seed_peer_node_id_str,
                    is_new_peer
                );

                match context.peer_manager.add_or_update_peer(valid_peer).await {
                    Ok(_) => {
                        if is_new_peer {
                            new_peers_this_seed = new_peers_this_seed.saturating_add(1);
                        } else {
                            duplicates_this_seed = duplicates_this_seed.saturating_add(1);
                        }
                    },
                    Err(e) => {
                        warn!(
                            target: LOG_TARGET,
                            "SeedStrap: (From Seed '{}', Peer Candidate {}/{}): Failed to add validated peer {}: {}",
                            seed_peer_node_id_str,
                            peer_idx_loop.saturating_add(1),
                            peers_count,
                            candidate_node_id,
                            e
                        );
                    },
                }
            },
            Err(e) => {
                debug!(
                    target: LOG_TARGET,
                    "SeedStrap: (From Seed '{}', Peer Candidate {}/{}): Invalid peer data for {} received from seed peer '{}': {}",
                    seed_peer_node_id_str,
                    peer_idx_loop.saturating_add(1),
                    peers_count,
                    candidate_node_id,
                    seed_peer_node_id_str,
                    e
                );
            },
        }
    }

    info!(
        target: LOG_TARGET,
        "SeedStrap: Attempt {}/{}: Finished processing peers from seed '{}'. New peers from this seed: {}. \
        Duplicates from this seed: {}.",
        idx.saturating_add(1),
        num_seeds_this_round,
        seed_peer_node_id_str,
        new_peers_this_seed,
        duplicates_this_seed
    );

    (
        peers_from_seed,
        new_peers_this_seed,
        duplicates_this_seed,
        communicated_with_seed,
    )
}

/// Disconnects a temporary seed connection created by `SeedStrap`, leaving pre-existing connections, DHT pool members,
/// and strongly held connections intact.
async fn disconnect_seed_if_ours(
    context: &NetworkDiscoveryContext,
    conn: &mut PeerConnection,
    was_connected: bool,
    reason: &str,
) {
    let is_pool_peer = context
        .pool_peers
        .read()
        .map(|pool| pool.contains(conn.peer_node_id()))
        .unwrap_or(true);
    if !was_connected && !is_pool_peer && !conn.is_strongly_held() {
        if let Err(err) = conn.disconnect(Minimized::Yes, reason).await {
            warn!(
                target: LOG_TARGET,
                "SeedStrap: Failed to disconnect from seed peer '{}': {err}",
                conn.peer_node_id()
            );
        } else {
            debug!(
                target: LOG_TARGET,
                "SeedStrap: Successfully disconnected temporary seed connection '{}'",
                conn.peer_node_id()
            );
        }
    }
}

pub(super) async fn fetch_peers_from_connection(
    conn: &mut PeerConnection,
    max_peers_to_sync_per_round: u32,
    max_permitted_peer_claims: usize,
    max_permitted_peer_addresses_per_claim: usize,
    rpc_connect_timeout: Duration,
    rpc_get_peers_stream_timeout: Duration,
    rpc_streaming_timeout: Duration,
) -> Result<Vec<crate::proto::rpc::PeerInfo>, NetworkDiscoveryError> {
    debug!(
        target: LOG_TARGET,
        "SeedStrap: Beginning RPC client connection to seed peer '{}'",
        conn.peer_node_id()
    );

    let rpc_result = tokio::time::timeout(rpc_connect_timeout, conn.connect_rpc::<DhtClient>()).await;
    let mut client = match rpc_result {
        Ok(Ok(client)) => {
            debug!(
                target: LOG_TARGET,
                "SeedStrap: Successfully connected RPC client to seed peer '{}'",
                conn.peer_node_id()
            );
            client
        },
        Ok(Err(e)) => {
            error!(
                target: LOG_TARGET,
                "SeedStrap: Failed to connect RPC client to seed peer {}: {}",
                conn.peer_node_id(),
                e
            );
            return Err(e.into());
        },
        Err(_) => {
            error!(
                target: LOG_TARGET,
                "SeedStrap: RPC connect_rpc to seed '{}' timed out after {:?}",
                conn.peer_node_id(),
                rpc_connect_timeout,
            );
            return Err(NetworkDiscoveryError::Timeout {
                operation: "connect_rpc".to_string(),
                peer: conn.peer_node_id().to_hex(),
                duration: format!("{rpc_connect_timeout:.2?}"),
            });
        },
    };

    let base = cmp::min(max_peers_to_sync_per_round, DHT_RPC_MAX_PEERS_PER_REQUEST);
    // Ask for at most half the configured value but never zero
    let num_peers_to_request = (base / 2).max(1);

    let req = GetPeersRequest {
        n: num_peers_to_request,
        include_clients: false,
        max_claims: max_permitted_peer_claims.try_into().unwrap_or(u32::MAX),
        max_addresses_per_claim: max_permitted_peer_addresses_per_claim.try_into().unwrap_or(u32::MAX),
    };

    debug!(
        target: LOG_TARGET,
        "SeedStrap: Calling get_peers RPC to request {} peers from seed '{}'",
        num_peers_to_request,
        conn.peer_node_id()
    );

    let stream_result = tokio::time::timeout(rpc_get_peers_stream_timeout, client.get_peers(req)).await;
    let mut peer_stream = match stream_result {
        Ok(Ok(stream)) => {
            debug!(
                target: LOG_TARGET,
                "SeedStrap: Successfully initiated get_peers stream from seed peer '{}'",
                conn.peer_node_id()
            );
            stream
        },
        Ok(Err(e)) => {
            error!(
                target: LOG_TARGET,
                "SeedStrap: Failed to initiate get_peers stream from seed peer '{}': {}. This seed peer will be skipped.",
                conn.peer_node_id(),
                e
            );
            return Err(e.into());
        },
        Err(_) => {
            error!(
                target: LOG_TARGET,
                "SeedStrap: RPC get_peers from seed '{}' timed out after {:?}",
                conn.peer_node_id(), rpc_get_peers_stream_timeout
            );
            return Err(NetworkDiscoveryError::Timeout {
                operation: "get_peers".to_string(),
                peer: conn.peer_node_id().to_hex(),
                duration: format!("{rpc_get_peers_stream_timeout:.2?}"),
            });
        },
    };

    let seed_node_id_str = conn.peer_node_id().to_string(); // Used for logging
    // Bound what we accept by what we asked for - the seed does not have to honour `n` itself.
    let max_peers = usize::try_from(num_peers_to_request).unwrap_or(usize::MAX);
    let peers_from_seed =
        collect_peer_stream(&seed_node_id_str, &mut peer_stream, max_peers, rpc_streaming_timeout).await?;

    debug!(
        target: LOG_TARGET,
        "SeedStrap: fetch_peers_from_connection for seed '{}' is returning {} peer entries.",
        conn.peer_node_id(),
        peers_from_seed.len()
    );
    Ok(peers_from_seed)
}

/// Collect at most `max_peers` peer entries from a `get_peers` stream.
///
/// A seed is under no obligation to respect the `n` we asked for, so the stream is bounded here
/// rather than trusting it to end. Without a cap, a seed that keeps emitting items - including
/// empty ones, which cost it nothing to produce - grows the returned `Vec` without limit and keeps
/// this task alive indefinitely, since the only other exit is the per-item timeout.
async fn collect_peer_stream<S>(
    seed_node_id_str: &str,
    peer_stream: &mut S,
    max_peers: usize,
    rpc_streaming_timeout: Duration,
) -> Result<Vec<crate::proto::rpc::PeerInfo>, NetworkDiscoveryError>
where
    S: StreamExt<Item = Result<crate::proto::rpc::GetPeersResponse, tari_comms::protocol::rpc::RpcError>> + Unpin,
{
    let max_peers = max_peers.max(1);
    // Allow some slack for empty responses interleaved with real ones before abandoning the round.
    let max_items = max_peers.saturating_mul(2);
    let mut peers_from_seed = Vec::with_capacity(max_peers);
    let mut stream_items_processed_total = 0usize; // Total items received from stream
    let mut stream_items_with_peers = 0usize; // Items that actually contained peer data

    debug!(
        target: LOG_TARGET,
        "SeedStrap: Beginning to collect peer stream items from seed '{seed_node_id_str}'"
    );

    loop {
        debug!(
            target: LOG_TARGET,
            "SeedStrap: Attempting to get next peer from stream for seed '{seed_node_id_str}'. Processed {stream_items_processed_total} items so far ({stream_items_with_peers} with peers)."

        );

        // Add timeout to prevent hanging indefinitely on a stalled stream
        match tokio::time::timeout(rpc_streaming_timeout, peer_stream.next()).await {
            // Timeout occurred while waiting for the next item
            Err(_) => {
                warn!(
                    target: LOG_TARGET,
                    "SeedStrap: Timeout after {rpc_streaming_timeout:.2?} waiting for next peer from stream for seed '{seed_node_id_str}'. Breaking from \
                    peer stream collection."

                );
                // Treat as if the stream ended, but it was due to a timeout
                // This allows the outer loop to try another seed peer
                break;
            },
            // Got an item from the stream (or stream ended)
            Ok(item_result) => {
                match item_result {
                    Some(Ok(crate::proto::rpc::GetPeersResponse { peer })) => {
                        stream_items_processed_total = stream_items_processed_total.saturating_add(1);
                        if let Some(peer_info_proto) = peer {
                            debug!(
                                target: LOG_TARGET,
                                "SeedStrap: Stream item #{} (peer item #{}) from seed '{}' contains a peer",
                                stream_items_processed_total,
                                stream_items_with_peers.saturating_add(1), // +1 because this one is a peer
                                seed_node_id_str
                            );
                            peers_from_seed.push(peer_info_proto);
                            stream_items_with_peers = stream_items_with_peers.saturating_add(1);
                        } else {
                            debug!(
                                target: LOG_TARGET,
                                "SeedStrap: Stream item #{stream_items_processed_total} from seed '{seed_node_id_str}' contains an empty (None) \
                                GetPeersResponse.peer field."
                            );
                        }

                        if peers_from_seed.len() >= max_peers {
                            debug!(
                                target: LOG_TARGET,
                                "SeedStrap: Collected the {max_peers} peer(s) requested from seed '{seed_node_id_str}'. Closing the stream."
                            );
                            break;
                        }
                        if stream_items_processed_total >= max_items {
                            warn!(
                                target: LOG_TARGET,
                                "SeedStrap: Seed '{seed_node_id_str}' sent {stream_items_processed_total} stream item(s) but only \
                                {stream_items_with_peers} contained a peer. Closing the stream."
                            );
                            break;
                        }
                    },
                    Some(Err(e)) => {
                        stream_items_processed_total = stream_items_processed_total.saturating_add(1);
                        warn!(
                            target: LOG_TARGET,
                            "SeedStrap: Error in stream item #{stream_items_processed_total} from seed '{seed_node_id_str}': {e}. Breaking from peer stream collection.",
                        );
                        debug!(
                            target: LOG_TARGET,
                            "SeedStrap: Exiting collect_peer_stream for seed '{}' early due to RPC stream error. Peers \
                            collected so far: {}. Total items processed from stream: {}.",
                            seed_node_id_str,
                            peers_from_seed.len(),
                            stream_items_processed_total
                        );
                        return Err(NetworkDiscoveryError::from_stream_error(e));
                    },
                    None => {
                        debug!(
                            target: LOG_TARGET,
                            "SeedStrap: Peer stream ended for seed '{seed_node_id_str}'. Processed {stream_items_processed_total} items in total, {stream_items_with_peers} of which \
                            contained peers."
                        );
                        break; // Stream ended gracefully
                    },
                }
            },
        }
    }

    info!(
        target: LOG_TARGET,
        "SeedStrap: Received {} total peer entries from seed peer '{}' (in {} stream items, {} containing actual peers).",
        peers_from_seed.len(),
        seed_node_id_str,
        stream_items_processed_total,
        stream_items_with_peers,
    );

    Ok(peers_from_seed)
}

#[cfg(test)]
mod test {
    use futures::stream;
    use tari_comms::protocol::rpc::{RpcError, RpcStatus};

    use super::*;
    use crate::proto::rpc::{GetPeersResponse, PeerInfo};

    const TIMEOUT: Duration = Duration::from_secs(30);

    fn peer_response(n: usize) -> Vec<Result<GetPeersResponse, RpcError>> {
        (0..n)
            .map(|i| {
                Ok(GetPeersResponse {
                    peer: Some(PeerInfo {
                        public_key: vec![u8::try_from(i % 256).unwrap_or_default(); 32],
                        claims: vec![],
                    }),
                })
            })
            .collect()
    }

    #[tokio::test]
    async fn it_returns_everything_when_the_seed_sends_fewer_than_requested() {
        let mut peer_stream = stream::iter(peer_response(3));
        let peers = collect_peer_stream("seed", &mut peer_stream, 10, TIMEOUT)
            .await
            .unwrap();
        assert_eq!(peers.len(), 3);
    }

    #[tokio::test]
    async fn it_truncates_a_seed_that_sends_more_than_requested() {
        let mut peer_stream = stream::iter(peer_response(50));
        let peers = collect_peer_stream("seed", &mut peer_stream, 5, TIMEOUT).await.unwrap();
        assert_eq!(peers.len(), 5);
    }

    /// The stream here never ends and every item is immediately ready, so the per-item timeout can
    /// never fire. Without the item budget this call does not return at all.
    #[tokio::test]
    async fn it_gives_up_on_an_endless_stream_of_empty_responses() {
        let mut peer_stream = stream::repeat_with(|| Ok(GetPeersResponse { peer: None }));
        let peers = tokio::time::timeout(
            Duration::from_secs(5),
            collect_peer_stream("seed", &mut peer_stream, 10, TIMEOUT),
        )
        .await
        .expect("collect_peer_stream did not terminate on an endless empty stream")
        .unwrap();
        assert!(peers.is_empty());
    }

    /// Same, but the peer drip-feeds real entries as well, so the peer cap is what stops it.
    #[tokio::test]
    async fn it_gives_up_on_an_endless_stream_of_peers() {
        let mut peer_stream = stream::repeat_with(|| {
            Ok(GetPeersResponse {
                peer: Some(PeerInfo {
                    public_key: vec![1u8; 32],
                    claims: vec![],
                }),
            })
        });
        let peers = tokio::time::timeout(
            Duration::from_secs(5),
            collect_peer_stream("seed", &mut peer_stream, 7, TIMEOUT),
        )
        .await
        .expect("collect_peer_stream did not terminate on an endless peer stream")
        .unwrap();
        assert_eq!(peers.len(), 7);
    }

    #[tokio::test]
    async fn it_propagates_a_stream_error() {
        let mut responses = peer_response(1);
        responses.push(Err(RpcError::RequestFailed(RpcStatus::general("the seed fell over"))));
        let mut peer_stream = stream::iter(responses);

        let err = collect_peer_stream("seed", &mut peer_stream, 10, TIMEOUT)
            .await
            .unwrap_err();
        assert!(matches!(err, NetworkDiscoveryError::RpcStatus(_)), "got {err:?}");
    }

    /// `max_peers` is derived from config, so guard the degenerate value rather than looping forever
    /// or collecting nothing.
    #[tokio::test]
    async fn a_zero_request_still_makes_progress_and_terminates() {
        let mut peer_stream = stream::repeat_with(|| {
            Ok(GetPeersResponse {
                peer: Some(PeerInfo {
                    public_key: vec![1u8; 32],
                    claims: vec![],
                }),
            })
        });
        let peers = tokio::time::timeout(
            Duration::from_secs(5),
            collect_peer_stream("seed", &mut peer_stream, 0, TIMEOUT),
        )
        .await
        .expect("collect_peer_stream did not terminate for max_peers = 0")
        .unwrap();
        assert_eq!(peers.len(), 1);
    }

    mod seed_lifecycle {
        use std::{collections::HashSet, sync::Arc};

        use tari_comms::{
            PeerConnection,
            connection_manager::{ConnectionDirection, PeerConnectionRequest},
            peer_manager::{PeerFeatures, PeerFlags},
            protocol::{
                ProtocolId,
                rpc::{Request, RpcStatus, Streaming, mock::MockRpcServer},
            },
            test_utils::{
                mocks::{
                    ConnectivityManagerMockState,
                    create_connectivity_mock,
                    create_dummy_peer_connection_with_direction,
                },
                node_identity::build_many_node_identities,
            },
        };
        use tokio::sync::{RwLock, broadcast, mpsc};

        use super::*;
        use crate::{
            BootstrapMethod,
            DhtConfig,
            rpc::{DhtRpcService, DhtService, UnvalidatedPeerInfo},
            test_utils::{build_peer_manager, make_node_identity},
        };

        struct FixedPeersRpc {
            peers: Vec<PeerInfo>,
        }

        #[tari_comms::async_trait]
        impl DhtRpcService for FixedPeersRpc {
            async fn get_peers(&self, _: Request<GetPeersRequest>) -> Result<Streaming<GetPeersResponse>, RpcStatus> {
                let (tx, rx) = mpsc::channel(self.peers.len().max(1));
                for peer in &self.peers {
                    tx.send(Ok(GetPeersResponse {
                        peer: Some(peer.clone()),
                    }))
                    .await
                    .unwrap();
                }
                Ok(Streaming::new(rx))
            }
        }

        fn make_context(mut config: DhtConfig) -> (NetworkDiscoveryContext, ConnectivityManagerMockState) {
            config.network_discovery.bootstrap_rpc_connect_timeout = Duration::from_millis(100);
            config.network_discovery.bootstrap_rpc_get_peers_stream_timeout = Duration::from_millis(200);
            config.network_discovery.bootstrap_rpc_streaming_timeout = Duration::from_millis(200);
            let (connectivity, mock) = create_connectivity_mock();
            let mock_state = mock.spawn();
            let (event_tx, _) = broadcast::channel(10);
            let context = NetworkDiscoveryContext {
                config: Arc::new(config),
                peer_manager: build_peer_manager(),
                connectivity,
                node_identity: make_node_identity(),
                num_rounds: Default::default(),
                all_attempted_peers: Default::default(),
                event_tx,
                last_round: Default::default(),
                bootstrap_method: Arc::new(RwLock::new(BootstrapMethod::None)),
                bootstrap_started_at: Arc::new(RwLock::new(None)),
                seed_peer_provider: None,
                inbound_learned: Default::default(),
                pool_peers: Default::default(),
                source_budget: Default::default(),
            };
            (context, mock_state)
        }

        /// SeedStrap must leave up seed connections that already existed before the dial, belong to the DHT pool, or
        /// are strongly held by another subsystem, while still hanging up temporary connections it created itself.
        #[tokio::test]
        async fn seed_strap_preserves_existing_pool_and_strong_connections() {
            for mode in ["pre_existing", "pool_peer", "strongly_held", "temporary"] {
                let seed_identity = make_node_identity();
                let mut seed = seed_identity.to_peer();
                seed.add_flags(PeerFlags::SEED);
                let seed_id = seed.node_id.clone();

                let (context, mock) = make_context(DhtConfig::default_local_test());
                if mode == "pool_peer" {
                    context.pool_peers.write().unwrap().insert(seed_id.clone());
                }

                let (conn, mut conn_rx) =
                    create_dummy_peer_connection_with_direction(seed_id.clone(), ConnectionDirection::Outbound);
                let _strong_guard: Option<PeerConnection> = (mode == "strongly_held").then(|| conn.clone_strong());

                if mode == "pre_existing" {
                    mock.add_active_connection(conn.clone()).await;
                } else {
                    // Simulate a freshly dialled connection (`GetConnection` before `DialPeer` misses, then `DialPeer`
                    // resolves with `conn`)
                    mock.set_pending_connection(&seed_id).await;
                    let mock_clone = mock.clone();
                    let conn_for_dial = conn.clone();
                    tokio::spawn(async move {
                        while mock_clone.count_calls_containing("DialPeer").await == 0 {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        mock_clone.add_active_connection(conn_for_dial).await;
                    });
                }

                let recorder = tokio::spawn(async move {
                    let mut disconnected = false;
                    while let Some(req) = conn_rx.recv().await {
                        if let PeerConnectionRequest::Disconnect(_, reply_tx, _, _) = req {
                            disconnected = true;
                            let _ignore = reply_tx.send(Ok(()));
                        }
                    }
                    disconnected
                });

                let seed_set = HashSet::from([seed_id.clone()]);
                let _res = get_peers(
                    context,
                    seed,
                    1,
                    0,
                    &seed_set,
                    10,
                    5,
                    5,
                    Duration::from_secs(2),
                    Duration::from_millis(100),
                    Duration::from_millis(200),
                    Duration::from_millis(200),
                )
                .await;

                mock.remove_active_connection(&seed_id).await;
                drop(conn);
                drop(_strong_guard);
                let disconnected = tokio::time::timeout(Duration::from_secs(5), recorder)
                    .await
                    .unwrap()
                    .unwrap();

                if mode == "temporary" {
                    assert!(disconnected, "temporary seed connection must be disconnected");
                } else {
                    assert!(
                        !disconnected,
                        "seed connection in mode '{mode}' must not be disconnected by SeedStrap"
                    );
                }
            }
        }

        /// Duplicate public keys within a single seed's `get_peers` response are validated and counted once rather
        /// than inflating `duplicates_this_seed`.
        #[tokio::test]
        async fn seed_strap_deduplicates_per_seed_peers() {
            let seed_identity = make_node_identity();
            let mut seed = seed_identity.to_peer();
            seed.add_flags(PeerFlags::SEED);
            let seed_id = seed.node_id.clone();

            let candidate = build_many_node_identities(1, PeerFeatures::COMMUNICATION_NODE)
                .remove(0)
                .to_peer();
            let peer_info: PeerInfo = UnvalidatedPeerInfo::from_peer_limited_claims(candidate.clone(), 5, 5).into();
            let mut server = MockRpcServer::new(
                DhtService::new(FixedPeersRpc {
                    peers: vec![peer_info; 3],
                }),
                seed_identity,
            );
            server.serve();
            let conn = server
                .create_connection(seed.clone(), ProtocolId::from_static(b"t/dht/1"))
                .await;

            let (context, mock) = make_context(DhtConfig::default_local_test());
            mock.add_active_connection(conn).await;
            let seed_set = HashSet::from([seed_id]);

            let (_raw, new_peers, duplicate_peers, communicated) = get_peers(
                context.clone(),
                seed,
                1,
                0,
                &seed_set,
                10,
                5,
                5,
                Duration::from_secs(2),
                Duration::from_millis(200),
                Duration::from_millis(200),
                Duration::from_millis(200),
            )
            .await;

            assert!(communicated);
            assert_eq!(new_peers, 1);
            assert_eq!(
                duplicate_peers, 0,
                "duplicate public keys in a single seed response must not inflate duplicates_this_seed"
            );
            assert!(context.peer_manager.exists(&candidate.public_key).await.unwrap());
        }

        /// When initial seed candidates fail during `SeedStrap`, fallback seeds spawned from the remaining seed list
        /// must also be recorded in `round_info.sync_peers`.
        #[tokio::test]
        async fn seed_strap_records_fallback_seeds_in_sync_peers() {
            use tari_common_sqlite::connection::DbConnection;
            use tari_comms::{
                CommsBuilder,
                peer_manager::database::{MIGRATIONS, PeerDatabaseSql},
                protocol::rpc::RpcServer,
                transports::MemoryTransport,
            };
            use tari_shutdown::Shutdown;

            let spawn_mem_comms = |identity: Arc<tari_comms::peer_manager::NodeIdentity>,
                                   peers: Option<Vec<PeerInfo>>,
                                   shutdown: tari_shutdown::ShutdownSignal| async move {
                let db = DbConnection::connect_temp_file_and_migrate(MIGRATIONS).unwrap();
                let peers_db = PeerDatabaseSql::new(db, &identity.to_peer()).unwrap();
                let unspawned = CommsBuilder::new()
                    .allow_test_addresses()
                    .with_shutdown_signal(shutdown)
                    .with_node_identity(identity.clone())
                    .with_listener_address(identity.first_public_address().unwrap())
                    .with_peer_storage(peers_db)
                    .build()
                    .unwrap();
                match peers {
                    Some(peers) => {
                        let rpc = RpcServer::new().add_service(DhtService::new(FixedPeersRpc { peers }));
                        unspawned
                            .add_rpc_server(rpc)
                            .spawn_with_transport(MemoryTransport)
                            .await
                            .unwrap()
                    },
                    None => unspawned.spawn_with_transport(MemoryTransport).await.unwrap(),
                }
            };

            let candidate = build_many_node_identities(1, PeerFeatures::COMMUNICATION_NODE)
                .remove(0)
                .to_peer();
            let peer_info: PeerInfo = UnvalidatedPeerInfo::from_peer_limited_claims(candidate.clone(), 5, 5).into();
            let live_seed_shutdown = Shutdown::new();
            let live_seed_comms = spawn_mem_comms(
                make_node_identity(),
                Some(vec![peer_info]),
                live_seed_shutdown.to_signal(),
            )
            .await;
            let mut live_seed_peer = live_seed_comms.node_identity().to_peer();
            live_seed_peer.add_flags(PeerFlags::SEED);
            let live_seed_id = live_seed_peer.node_id.clone();

            let node_shutdown = Shutdown::new();
            let node_identity = make_node_identity();
            let node_comms = spawn_mem_comms(node_identity.clone(), None, node_shutdown.to_signal()).await;
            let pm = node_comms.peer_manager();
            pm.add_or_update_peer(live_seed_peer).await.unwrap();
            for _ in 0..15 {
                let mut dead = tari_comms::peer_manager::NodeIdentity::random(
                    &mut rand::rng(),
                    "/memory/65501".parse().unwrap(),
                    PeerFeatures::COMMUNICATION_NODE,
                )
                .to_peer();
                dead.add_flags(PeerFlags::SEED);
                pm.add_or_update_peer(dead).await.unwrap();
            }

            let mut config = DhtConfig::default_local_test();
            config.network_discovery.max_seed_peer_sync_count = 1;
            let (event_tx, _) = broadcast::channel(10);
            let context = NetworkDiscoveryContext {
                config: Arc::new(config),
                peer_manager: pm.clone(),
                connectivity: node_comms.connectivity(),
                node_identity,
                num_rounds: Default::default(),
                all_attempted_peers: Default::default(),
                event_tx,
                last_round: Default::default(),
                bootstrap_method: Arc::new(RwLock::new(BootstrapMethod::None)),
                bootstrap_started_at: Arc::new(RwLock::new(None)),
                seed_peer_provider: None,
                inbound_learned: Default::default(),
                pool_peers: Default::default(),
                source_budget: Default::default(),
            };

            let mut checked_fallback = false;
            for _ in 0..10 {
                let StateEvent::DiscoveryComplete(info) = SeedStrap::new(context.clone()).next_event().await else {
                    panic!("expected DiscoveryComplete");
                };
                assert_eq!(info.num_succeeded, 1);
                if info.sync_peers.first() != Some(&live_seed_id) {
                    assert!(
                        info.sync_peers.contains(&live_seed_id),
                        "sync_peers: {:?}",
                        info.sync_peers
                    );
                    checked_fallback = true;
                    break;
                }
            }
            assert!(checked_fallback);
            node_shutdown.trigger();
            live_seed_shutdown.trigger();
        }
    }
}
