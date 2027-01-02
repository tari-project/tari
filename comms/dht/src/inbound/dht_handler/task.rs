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

use std::{
    convert::TryInto,
    sync::{Arc, Mutex},
    time::Instant,
};

use log::*;
use tari_comms::{
    Bytes,
    BytesMut,
    OrNotFound,
    net_address::PeerAddressSource,
    peer_manager::{NodeId, NodeIdentity, PeerManager},
    pipeline::PipelineError,
    types::CommsPublicKey,
};
use tari_utilities::{ByteArray, hex::Hex};
use tower::{Service, ServiceExt};

use super::join_gate::{DiscoveryCooldown, JoinAdmission, JoinCooldown};
use crate::{
    DhtConfig,
    DhtRequester,
    actor::OffenceSeverity,
    dedup::SharedAcceptedJoins,
    discovery::DhtDiscoveryRequester,
    envelope::NodeDestination,
    inbound::{error::DhtInboundError, message::DecryptedDhtMessage, metrics},
    network_discovery::{SharedSourceBudget, SourceBudget},
    outbound::{OutboundMessageRequester, SendMessageParams},
    peer_validator::PeerValidator,
    proto::{
        DHT_MESSAGE_MAX_DECODE_ITEMS,
        dht::{DiscoveryMessage, DiscoveryResponseMessage, JoinMessage},
        envelope::DhtMessageType,
    },
    rpc::UnvalidatedPeerInfo,
};

const LOG_TARGET: &str = "comms::dht::dht_handler";

/// Drops a Join that its source had no budget for. It is not recorded as handled, so a copy from another source is
/// still processed.
fn drop_capped_join(source: &NodeId, origin: &CommsPublicKey) {
    debug!(
        target: LOG_TARGET,
        "Source peer '{}' has relayed its share of new peers. Dropping the Join from '{origin}'.",
        source.short_str()
    );
    join_received("capped");
}

/// Drops a Discovery for a new peer that its source had no budget for
fn drop_capped_discovery(source: &NodeId, origin: &CommsPublicKey) {
    debug!(
        target: LOG_TARGET,
        "Source peer '{}' has relayed its share of new peers. Dropping the Discovery from '{origin}'.",
        source.short_str()
    );
    discovery_received("capped");
}

/// Counts received Discoveries by what became of them
fn discovery_received(outcome: &'static str) {
    #[cfg(feature = "metrics")]
    {
        static METER: std::sync::LazyLock<tari_metrics::IntCounterVec> = std::sync::LazyLock::new(|| {
            tari_metrics::register_int_counter_vec(
                "dht_discovery_received_total",
                "Discovery messages received, by outcome",
                &["outcome"],
            )
            .unwrap()
        });
        METER.with_label_values(&[outcome]).inc();
    }
    #[cfg(not(feature = "metrics"))]
    let _ = outcome;
}

/// Counts received Joins by what became of them
fn join_received(outcome: &'static str) {
    #[cfg(feature = "metrics")]
    {
        static METER: std::sync::LazyLock<tari_metrics::IntCounterVec> = std::sync::LazyLock::new(|| {
            tari_metrics::register_int_counter_vec("dht_join_received_total", "Join messages received, by outcome", &[
                "outcome",
            ])
            .unwrap()
        });
        METER.with_label_values(&[outcome]).inc();
    }
    #[cfg(not(feature = "metrics"))]
    let _ = outcome;
}

pub struct ProcessDhtMessage<S> {
    next_service: S,
    peer_manager: Arc<PeerManager>,
    outbound_service: OutboundMessageRequester,
    node_identity: Arc<NodeIdentity>,
    dht: DhtRequester,
    message: Option<DecryptedDhtMessage>,
    discovery_requester: DhtDiscoveryRequester,
    config: Arc<DhtConfig>,
    join_cooldown: Arc<Mutex<JoinCooldown>>,
    discovery_cooldown: Arc<Mutex<DiscoveryCooldown>>,
    source_budget: SharedSourceBudget,
    accepted_joins: SharedAcceptedJoins,
}

impl<S> ProcessDhtMessage<S>
where S: Service<DecryptedDhtMessage, Response = (), Error = PipelineError>
{
    pub fn new(
        next_service: S,
        peer_manager: Arc<PeerManager>,
        outbound_service: OutboundMessageRequester,
        node_identity: Arc<NodeIdentity>,
        dht: DhtRequester,
        discovery_requester: DhtDiscoveryRequester,
        message: DecryptedDhtMessage,
        config: Arc<DhtConfig>,
        join_cooldown: Arc<Mutex<JoinCooldown>>,
        discovery_cooldown: Arc<Mutex<DiscoveryCooldown>>,
        source_budget: SharedSourceBudget,
        accepted_joins: SharedAcceptedJoins,
    ) -> Self {
        Self {
            next_service,
            peer_manager,
            outbound_service,
            node_identity,
            dht,
            discovery_requester,
            message: Some(message),
            config,
            join_cooldown,
            discovery_cooldown,
            source_budget,
            accepted_joins,
        }
    }

    pub async fn run(mut self) -> Result<(), PipelineError> {
        let message = self
            .message
            .take()
            .expect("ProcessDhtMessage initialized without message");

        // If this message failed to decrypt, we stop it going further at this layer
        if message.decryption_failed() {
            debug!(
                target: LOG_TARGET,
                "Message that failed to decrypt will be discarded here. DhtHeader={}", message.dht_header
            );
            return Ok(());
        }

        if message.is_duplicate() {
            debug!(
                target: LOG_TARGET,
                "Received message ({}) that has already been received {} time(s). Last sent by peer '{}', passing on \
                 to next service (Trace: {})",
                message.tag,
                message.dedup_hit_count,
                message.source_peer.node_id.short_str(),
                message.dht_header.message_tag,
            );
            self.next_service.oneshot(message).await?;
            return Ok(());
        }

        trace!(
            target: LOG_TARGET,
            "Received DHT message type `{}` (Source peer: {}, Tag: {}, Trace: {})",
            message.dht_header.message_type,
            message.source_peer.node_id,
            message.tag,
            message.dht_header.message_tag
        );
        match message.dht_header.message_type {
            DhtMessageType::Join => {
                let dedup_hash = message.dedup_hash.clone();
                let result = self.handle_join(message).await;
                // Every copy of the Join would end the same way, so the dedup layer drops the rest. Not a capped Join,
                // which a source with budget may still deliver, nor one that failed on this node's peer DB.
                let is_capped = matches!(result, Ok(true));
                let is_local_failure = matches!(
                    result,
                    Err(DhtInboundError::PeerManagerError(_) | DhtInboundError::DhtOutboundError(_))
                );
                if !is_capped &&
                    !is_local_failure &&
                    let Ok(mut accepted) = self.accepted_joins.lock()
                {
                    accepted.insert(dedup_hash);
                }
                result?;
            },
            DhtMessageType::Discovery => self.handle_discover(message).await?,
            DhtMessageType::DiscoveryResponse => self.handle_discover_response(message).await?,
            // Not a DHT message, call downstream middleware
            _ => {
                trace!(
                    target: LOG_TARGET,
                    "Passing message {} onto next service (Trace: {})",
                    message.tag,
                    message.dht_header.message_tag
                );
                self.next_service.oneshot(message).await?;
            },
        }

        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    /// Returns true if the Join was dropped because its source had no budget for it.
    async fn handle_join(&mut self, message: DecryptedDhtMessage) -> Result<bool, DhtInboundError> {
        let DecryptedDhtMessage {
            decryption_result,
            raw_body,
            dht_header,
            source_peer,
            authenticated_origin,
            is_saf_message,
            ..
        } = message;

        // Ban the source peer. They should not have propagated a DHT discover response.
        // Backstop: initial_validation already rejects unsigned DHT protocol messages
        let Some(authenticated_pk) = authenticated_origin else {
            warn!(
                target: LOG_TARGET,
                "Received JoinMessage that did not have an authenticated origin from source peer {source_peer}. Banning source"
            );

            self.dht
                .ban_peer(
                    source_peer.public_key.clone(),
                    OffenceSeverity::Low,
                    "Received JoinMessage that did not have an authenticated origin",
                )
                .await;
            return Ok(false);
        };

        // Honest nodes address a Join to their own key. Holding every Join to that also fixes its fan-out.
        if dht_header.destination != authenticated_pk {
            debug!(
                target: LOG_TARGET,
                "Received JoinMessage from '{authenticated_pk}' addressed to {} instead of its signer. Discarding it.",
                dht_header.destination
            );
            return Ok(false);
        }

        if authenticated_pk == *self.node_identity.public_key() {
            debug!(target: LOG_TARGET, "Received our own join message. Discarding it.");
            return Ok(false);
        }

        let body = decryption_result.expect("already checked that this message decrypted successfully");
        let Some(join_msg) = self
            .ban_on_offence(
                &authenticated_pk,
                body.decode_part_with_max_items::<JoinMessage>(0, DHT_MESSAGE_MAX_DECODE_ITEMS)
                    .map_err(Into::into)
                    .and_then(|o| o.ok_or(DhtInboundError::InvalidMessageBody)),
            )
            .await?
        else {
            return Ok(false);
        };

        if join_msg.public_key.as_slice() != authenticated_pk.as_bytes() {
            debug!(
                target: LOG_TARGET,
                "Received JoinMessage from peer that mismatches the authenticated origin. \
                This message was signed by another party which may be attempting to get other nodes banned. \
                Banning the message signer."
            );

            debug!(
                target: LOG_TARGET,
                "Authenticated origin: {:#.6}, Source: {:#.6}, join message: {}",
                authenticated_pk, source_peer.public_key, join_msg.public_key.to_hex()
            );
            self.dht
                .ban_peer(
                    authenticated_pk,
                    OffenceSeverity::High,
                    "Received JoinMessage from peer with a public key that does not match the source peer",
                )
                .await;

            return Ok(false);
        }

        debug!(
            target: LOG_TARGET,
            "Received join Message from '{authenticated_pk}' {join_msg}"
        );

        let Some(new_peer): Option<UnvalidatedPeerInfo> = self
            .ban_on_offence(
                &authenticated_pk,
                join_msg.try_into().map_err(DhtInboundError::InvalidDiscoveryMessage),
            )
            .await?
        else {
            return Ok(false);
        };
        let validator = PeerValidator::new(&self.config);
        metrics::mark_outcome_unknown();
        let maybe_existing = self.peer_manager.find_by_public_key(&authenticated_pk).await?;
        metrics::clear_outcome_unknown();
        let is_new_peer = maybe_existing.is_none();
        // A direct neighbour holds the origin's handshake claim, which is the very claim its Join carries; counting it
        // would stop every Join at the first hop
        let stored_newest = maybe_existing.as_ref().and_then(|peer| {
            peer.addresses
                .iter()
                .filter(|address| !matches!(address.source(), PeerAddressSource::FromPeerConnection { .. }))
                .filter_map(|address| address.source().peer_identity_claim())
                .map(|claim| claim.signature.updated_at())
                .max()
        });
        let incoming_newest = new_peer.claims.iter().map(|claim| claim.signature.updated_at()).max();
        // Identities are free, so each direct source may add only so many new peers through Joins. Updates are not
        // charged. A capped source is checked before validation, so that its Joins do not cost a signature check.
        if is_new_peer &&
            !self.source_budget.lock().is_ok_and(|budget| {
                budget.has_headroom(&source_peer.node_id, Instant::now(), &self.config.network_discovery)
            })
        {
            drop_capped_join(&source_peer.node_id, &authenticated_pk);
            return Ok(true);
        }
        let validated = validator.validate_peer(new_peer, maybe_existing);
        if validated.is_err() {
            join_received("invalid");
        }
        let Some(valid_peer) = self
            .ban_on_offence(&authenticated_pk, validated.map_err(Into::into))
            .await?
        else {
            return Ok(false);
        };

        let budget_lease = if is_new_peer {
            let Some(lease) = SourceBudget::try_reserve(
                &self.source_budget,
                &source_peer.node_id,
                &valid_peer.node_id,
                Instant::now(),
                &self.config.network_discovery,
            ) else {
                drop_capped_join(&source_peer.node_id, &authenticated_pk);
                return Ok(true);
            };
            Some(lease)
        } else {
            None
        };

        let is_banned = valid_peer.is_banned();
        let valid_peer_node_id = valid_peer.node_id.clone();
        let valid_peer_public_key = valid_peer.public_key.clone();
        // Update peer details. If the peer is banned we preserve the ban but still allow them to update their claims.
        metrics::mark_outcome_unknown();
        self.peer_manager.add_or_update_peer(valid_peer).await?;
        metrics::clear_outcome_unknown();
        if let Some(lease) = budget_lease {
            lease.commit();
        }

        // DO NOT propagate this peer if this node has banned them
        if is_banned {
            debug!(
                target: LOG_TARGET,
                "Received Join request for banned peer. This join request will not be propagated."
            );
            return Ok(false);
        }

        if is_saf_message {
            debug!(
                target: LOG_TARGET,
                "Not re-propagating join message received from store and forward"
            );
            return Ok(false);
        }

        let interval = self.config.join_cooldown_interval;
        let admission = self.join_cooldown.lock().map_or(JoinAdmission::Cooldown, |mut gate| {
            gate.admit(
                &authenticated_pk,
                incoming_newest,
                stored_newest,
                Instant::now(),
                interval,
                self.config.join_cooldown_capacity,
            )
        });
        match admission {
            JoinAdmission::Propagate => {},
            JoinAdmission::Stale => {
                debug!(
                    target: LOG_TARGET,
                    "Join from '{authenticated_pk}' carries no claim newer than one stored or propagated. Not \
                     propagating it."
                );
                join_received("stale");
                return Ok(false);
            },
            JoinAdmission::Cooldown => {
                debug!(
                    target: LOG_TARGET,
                    "A Join from '{authenticated_pk}' was propagated within the last {interval:.0?}. Not propagating it."
                );
                join_received("cooldown");
                return Ok(false);
            },
        }

        // Only propagate a join that was not directly sent to this node
        if dht_header.destination != self.node_identity.public_key() {
            debug!(
                target: LOG_TARGET,
                "Propagating Join message from peer '{}'",
                valid_peer_node_id.short_str()
            );
            // Propagate message to closer peers
            self.outbound_service
                .send_raw_no_wait(
                    SendMessageParams::new()
                        .propagate(valid_peer_public_key.into(), vec![
                            valid_peer_node_id,
                            source_peer.node_id.clone(),
                        ])
                        .with_debug_info("Propagating join message".to_string())
                        .with_dht_header(dht_header)
                        .forwarded_from(source_peer.node_id.clone())
                        .finish(),
                    BytesMut::from(Bytes::from(raw_body)),
                )
                .await?;
            join_received("propagated");
        }

        Ok(false)
    }

    async fn handle_discover_response(&mut self, message: DecryptedDhtMessage) -> Result<(), DhtInboundError> {
        trace!(
            target: LOG_TARGET,
            "Received Discover Response Message from {}",
            message
                .authenticated_origin
                .as_ref()
                .map(|pk| pk.to_hex())
                .unwrap_or_else(|| "<unknown>".to_string())
        );

        let msg = message
            .success()
            .expect("already checked that this message decrypted successfully");

        // Ban the source peer. They should not have propagated a DHT discover response.
        // Backstop: initial_validation already rejects unsigned DHT protocol messages
        let Some(authenticated_origin) = message.authenticated_origin.as_ref() else {
            warn!(
                target: LOG_TARGET,
                "Received DiscoveryResponseMessage that did not have an authenticated origin: {message}. Banning source"
            );
            self.dht
                .ban_peer(
                    message.source_peer.public_key.clone(),
                    OffenceSeverity::Low,
                    "Received DiscoveryResponseMessage that did not have an authenticated origin",
                )
                .await;

            return Ok(());
        };

        // A DiscoveryResponse is never forwarded, so only its signer may deliver it. The source delivered one signed
        // by someone else (for example a replay of another node's response): the source is to blame, not the signer.
        if *authenticated_origin != message.source_peer.public_key {
            warn!(
                target: LOG_TARGET,
                "Received DiscoveryResponseMessage signed by {:#.6} from source {:#.6}, which did not sign it. Banning \
                 the source.",
                authenticated_origin, message.source_peer.public_key
            );
            self.dht
                .ban_peer(
                    message.source_peer.public_key.clone(),
                    OffenceSeverity::Medium,
                    "Delivered a DiscoveryResponse signed by another peer",
                )
                .await;

            return Ok(());
        }

        let Some(discover_msg) = self
            .ban_on_offence(
                authenticated_origin,
                msg.decode_part_with_max_items::<DiscoveryResponseMessage>(0, DHT_MESSAGE_MAX_DECODE_ITEMS)
                    .map_err(Into::into)
                    .and_then(|o| o.ok_or(DhtInboundError::InvalidMessageBody)),
            )
            .await?
        else {
            return Ok(());
        };

        if authenticated_origin.as_bytes() != discover_msg.public_key.as_slice() {
            debug!(
                target: LOG_TARGET,
                "Received DiscoveryResponseMessage signed by {:#.6} that claims to be for {}. Banning the message \
                 signer.",
                authenticated_origin, discover_msg.public_key.to_hex()
            );
            self.dht
                .ban_peer(
                    authenticated_origin.clone(),
                    OffenceSeverity::High,
                    "Signed a DiscoveryResponseMessage with a public key that is not its own",
                )
                .await;

            return Ok(());
        }

        self.discovery_requester
            .notify_discovery_response_received(discover_msg)
            .await?;

        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    async fn handle_discover(&mut self, message: DecryptedDhtMessage) -> Result<(), DhtInboundError> {
        let msg = message
            .success()
            .expect("already checked that this message decrypted successfully");

        // Backstop: initial_validation already rejects unsigned DHT protocol messages
        let Some(authenticated_pk) = message.authenticated_origin.as_ref() else {
            warn!(
                target: LOG_TARGET,
                "Received Discover that did not have an authenticated origin from source peer {}. Banning source", message.source_peer
            );
            self.dht
                .ban_peer(
                    message.source_peer.public_key.clone(),
                    OffenceSeverity::Low,
                    "Received DiscoveryMessage that did not have an authenticated origin",
                )
                .await;

            discovery_received("invalid");
            return Ok(());
        };

        let Some(discover_msg) = self
            .ban_on_offence(
                authenticated_pk,
                msg.decode_part_with_max_items::<DiscoveryMessage>(0, DHT_MESSAGE_MAX_DECODE_ITEMS)
                    .map_err(Into::into)
                    .and_then(|o| o.ok_or(DhtInboundError::InvalidMessageBody)),
            )
            .await?
        else {
            discovery_received("invalid");
            return Ok(());
        };

        if discover_msg.public_key.as_slice() != authenticated_pk.as_bytes() {
            debug!(
                target: LOG_TARGET,
                "Received DiscoveryMessage signed by {:#.6} that claims to be from {}. Banning the message signer.",
                authenticated_pk, discover_msg.public_key.to_hex()
            );
            self.dht
                .ban_peer(
                    authenticated_pk.clone(),
                    OffenceSeverity::High,
                    "Signed a DiscoveryMessage with a public key that is not its own",
                )
                .await;
            discovery_received("invalid");
            return Ok(());
        }

        let nonce = discover_msg.nonce;

        debug!(
            target: LOG_TARGET,
            "Received discovery message from '{}', forwarded by {}", authenticated_pk, message.source_peer
        );

        let Some(new_peer): Option<UnvalidatedPeerInfo> = self
            .ban_on_offence(
                authenticated_pk,
                discover_msg
                    .try_into()
                    .map_err(DhtInboundError::InvalidDiscoveryMessage),
            )
            .await?
        else {
            discovery_received("invalid");
            return Ok(());
        };
        if new_peer.public_key != *authenticated_pk {
            debug!(
                target: LOG_TARGET,
                "Received DiscoveryMessage signed by {:#.6} for peer {:#.6}. Banning the message signer.",
                authenticated_pk, new_peer.public_key
            );
            self.dht
                .ban_peer(
                    authenticated_pk.clone(),
                    OffenceSeverity::High,
                    "Signed a DiscoveryMessage with a public key that is not its own",
                )
                .await;
            discovery_received("invalid");
            return Ok(());
        }
        let cooldown_interval = self.config.discovery_cooldown_interval;
        let Some(discovery_lease) = DiscoveryCooldown::try_begin(
            &self.discovery_cooldown,
            authenticated_pk,
            Instant::now(),
            cooldown_interval,
        ) else {
            debug!(
                target: LOG_TARGET,
                "A Discovery from '{authenticated_pk}' is already in progress or was answered within the last \
                 {cooldown_interval:.0?}. Dropping it."
            );
            discovery_received("cooldown");
            return Ok(());
        };

        let node_id = NodeId::from_public_key(&new_peer.public_key);

        let peer_validator = PeerValidator::new(&self.config);
        let maybe_existing_peer = self.peer_manager.find_by_public_key(&new_peer.public_key).await?;
        // Reject banned origins before signature verification and DB writes so an active ban also prevents repeated
        // claim checks and peer-DB updates from relayed Discoveries, without consuming a cooldown slot.
        if maybe_existing_peer.as_ref().is_some_and(|peer| peer.is_banned()) {
            debug!(
                target: LOG_TARGET,
                "Dropping Discovery from banned peer '{node_id}'."
            );
            discovery_received("banned_origin");
            return Ok(());
        }
        let is_new_peer = maybe_existing_peer.is_none();
        // Discovery shares the gossip budget of new peers per direct source; a capped source costs no signature check
        if is_new_peer &&
            !self.source_budget.lock().is_ok_and(|budget| {
                budget.has_headroom(
                    &message.source_peer.node_id,
                    Instant::now(),
                    &self.config.network_discovery,
                )
            })
        {
            drop_capped_discovery(&message.source_peer.node_id, authenticated_pk);
            return Ok(());
        }
        let validated = peer_validator.validate_peer(new_peer, maybe_existing_peer);
        if validated.is_err() {
            discovery_received("invalid");
        }
        let Some(peer) = self
            .ban_on_offence(authenticated_pk, validated.map_err(Into::into))
            .await?
        else {
            return Ok(());
        };
        let budget_lease = if is_new_peer {
            let Some(lease) = SourceBudget::try_reserve(
                &self.source_budget,
                &message.source_peer.node_id,
                &peer.node_id,
                Instant::now(),
                &self.config.network_discovery,
            ) else {
                drop_capped_discovery(&message.source_peer.node_id, authenticated_pk);
                return Ok(());
            };
            Some(lease)
        } else {
            None
        };
        self.peer_manager.add_or_update_peer(peer).await?;
        if let Some(lease) = budget_lease {
            lease.commit();
        }
        let origin_peer = self
            .peer_manager
            .find_by_node_id(&node_id)
            .await
            .or_not_found(&node_id)?;

        // Don't send a join request to the origin peer if they are banned
        if origin_peer.is_banned() {
            debug!(
                target: LOG_TARGET,
                "Received Discovery request for banned peer '{node_id}'. Not propagating further."
            );
            discovery_received("banned_origin");
            return Ok(());
        }

        discovery_lease.commit(Instant::now(), self.config.discovery_cooldown_capacity);

        // Send the origin the current nodes latest contact info
        self.send_discovery_response(origin_peer.public_key, nonce).await?;
        discovery_received("accepted");

        Ok(())
    }

    /// Send a `DiscoveryResponseMessage` in response to a `DiscoveryMessage` to the given public key
    /// using the given nonce which should come from the `DiscoveryMessage`
    async fn send_discovery_response(
        &mut self,
        dest_public_key: CommsPublicKey,
        nonce: u64,
    ) -> Result<(), DhtInboundError> {
        let response = DiscoveryResponseMessage {
            public_key: self.node_identity.public_key().to_vec(),
            addresses: self
                .node_identity
                .public_addresses()
                .iter()
                .map(|a| a.to_vec())
                .collect(),
            peer_features: self.node_identity.features().bits(),
            nonce,
            identity_signature: self.node_identity.identity_signature_read().as_ref().map(Into::into),
        };

        trace!(target: LOG_TARGET, "Sending discovery response to {dest_public_key}");
        self.outbound_service
            .send_message_no_header_no_wait(
                SendMessageParams::new()
                    .direct_public_key(dest_public_key)
                    .with_debug_info("Sending discovery response".to_string())
                    .with_destination(NodeDestination::Unknown)
                    .with_dht_message_type(DhtMessageType::DiscoveryResponse)
                    .force_origin()
                    .finish(),
                response,
            )
            .await?;

        Ok(())
    }

    /// Bans the signer of a message that honest software cannot produce: one that does not decode, or a claim whose
    /// identity signature fails. Anything else (a claim that parses differently on another version, or is over this
    /// node's limits) is dropped without a ban.
    /// Bans the signer of a message that honest software cannot produce: one that does not decode, or a claim whose
    /// identity signature fails. Anything else (a claim that parses differently on another version, or is over this
    /// node's limits) is dropped without a ban and returns `Ok(None)`.
    async fn ban_on_offence<T>(
        &mut self,
        authenticated_pk: &CommsPublicKey,
        result: Result<T, DhtInboundError>,
    ) -> Result<Option<T>, DhtInboundError> {
        let err = match result {
            Ok(r) => return Ok(Some(r)),
            Err(err) => err,
        };
        match &err {
            // The message decoded, but the claim it carries failed validation
            DhtInboundError::PeerValidatorError(err) if err.is_ban_offence() => {
                self.dht
                    .ban_peer(authenticated_pk.clone(), OffenceSeverity::Medium, err)
                    .await;
            },
            DhtInboundError::PeerValidatorError(err) => {
                debug!(target: LOG_TARGET, "Dropping peer claim from {authenticated_pk:#.6}: {err}");
                return Ok(None);
            },
            // The message decoded, but its claim could not be converted (for example an address protocol this node
            // does not know)
            DhtInboundError::InvalidDiscoveryMessage(err) => {
                debug!(target: LOG_TARGET, "Dropping peer claim from {authenticated_pk:#.6}: {err}");
                return Ok(None);
            },
            // The message did not decode
            err @ DhtInboundError::MessageError(_) | err @ DhtInboundError::InvalidMessageBody => {
                self.dht
                    .ban_peer(authenticated_pk.clone(), OffenceSeverity::High, err)
                    .await;
            },
            DhtInboundError::PeerManagerError(_) => {},
            DhtInboundError::DhtOutboundError(_) => {},
            DhtInboundError::DhtDiscoveryError(_) => {},
            DhtInboundError::OriginRequired(_) => {},
            DhtInboundError::ConnectivityError(_) => {},
        }
        Err(err)
    }
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use std::time::Duration;

    use tari_comms::{
        message::{MessageExt, MessageTag},
        multiaddr::Multiaddr,
        net_address::MultiaddressesWithStats,
        peer_manager::{NodeIdentity, PeerFeatures, PeerIdentityClaim},
        wrap_in_envelope_body,
    };
    use tokio::sync::mpsc;

    use super::*;
    use crate::{
        actor::DhtRequest,
        config::MAX_DHT_PROTOCOL_BODY_BYTES,
        envelope::{DhtMessageFlags, DhtMessageHeader},
        inbound::DhtInboundMessage,
        outbound::DhtOutboundRequest,
        test_utils::{build_peer_manager, make_identity_with_max_length_addresses, make_node_identity, service_spy},
        version::DhtProtocolVersion,
    };

    struct Received {
        result: Result<(), PipelineError>,
        bans: Vec<(CommsPublicKey, OffenceSeverity)>,
        outbound_sends: usize,
        outbound_bodies: Vec<BytesMut>,
        discovery_notifications: usize,
        peer_manager: Arc<PeerManager>,
    }

    /// A node's DHT handler, keeping its peer DB, Join/Discovery cooldowns and source budget across messages
    struct Handler {
        config: Arc<DhtConfig>,
        node_identity: Arc<NodeIdentity>,
        peer_manager: Arc<PeerManager>,
        join_cooldown: Arc<Mutex<JoinCooldown>>,
        discovery_cooldown: Arc<Mutex<DiscoveryCooldown>>,
        source_budget: SharedSourceBudget,
        accepted_joins: SharedAcceptedJoins,
    }

    impl Handler {
        fn new(config: DhtConfig) -> Self {
            Self {
                config: Arc::new(config),
                node_identity: make_node_identity(),
                peer_manager: build_peer_manager(),
                join_cooldown: Default::default(),
                discovery_cooldown: Default::default(),
                source_budget: Default::default(),
                accepted_joins: Default::default(),
            }
        }

        /// Runs `message` through the handler and returns the bans, sends and discovery notifications it caused
        async fn process(&self, message: DecryptedDhtMessage) -> Received {
            let (dht_tx, mut dht_rx) = mpsc::unbounded_channel();
            let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel();
            let (discovery_tx, mut discovery_rx) = mpsc::channel(10);
            let spy = service_spy();
            let task = ProcessDhtMessage::new(
                spy.to_service::<PipelineError>(),
                self.peer_manager.clone(),
                OutboundMessageRequester::new(outbound_tx),
                self.node_identity.clone(),
                DhtRequester::new(dht_tx),
                DhtDiscoveryRequester::new(discovery_tx, Duration::from_secs(10)),
                message,
                self.config.clone(),
                self.join_cooldown.clone(),
                self.discovery_cooldown.clone(),
                self.source_budget.clone(),
                self.accepted_joins.clone(),
            );
            let result = task.run().await;

            let mut bans = Vec::new();
            while let Ok(request) = dht_rx.try_recv() {
                if let DhtRequest::BanPeer {
                    public_key, severity, ..
                } = request
                {
                    bans.push((public_key, severity));
                }
            }
            let mut outbound_sends = 0usize;
            let mut outbound_bodies = Vec::new();
            while let Ok(DhtOutboundRequest::SendMessage(_, body, _)) = outbound_rx.try_recv() {
                outbound_sends = outbound_sends.saturating_add(1);
                outbound_bodies.push(body);
            }
            let mut discovery_notifications = 0usize;
            while discovery_rx.try_recv().is_ok() {
                discovery_notifications = discovery_notifications.saturating_add(1);
            }
            Received {
                result,
                bans,
                outbound_sends,
                outbound_bodies,
                discovery_notifications,
                peer_manager: self.peer_manager.clone(),
            }
        }
    }

    /// Runs `message` through the DHT handler of a fresh node
    async fn process(config: DhtConfig, message: DecryptedDhtMessage) -> Received {
        Handler::new(config).process(message).await
    }

    /// A decrypted message of `message_type` signed by `signer`, addressed to the signer and delivered by `source`
    fn make_message<T: prost::Message>(
        source: &NodeIdentity,
        signer: &NodeIdentity,
        message_type: DhtMessageType,
        body: T,
    ) -> DecryptedDhtMessage {
        let header = DhtMessageHeader {
            version: DhtProtocolVersion::latest(),
            destination: signer.public_key().clone().into(),
            message_signature: Vec::new(),
            ephemeral_public_key: None,
            message_type,
            flags: DhtMessageFlags::NONE,
            message_tag: MessageTag::new(),
            expires: None,
        };
        let body = wrap_in_envelope_body!(body);
        let inbound = DhtInboundMessage::new(
            MessageTag::new(),
            header,
            Arc::new(source.to_peer()),
            body.to_encoded_bytes(),
        );
        DecryptedDhtMessage::succeeded(body, Some(signer.public_key().clone()), inbound)
    }

    fn identity_with_addresses(addresses: &[&str]) -> Arc<NodeIdentity> {
        let addresses = addresses.iter().map(|a| a.parse::<Multiaddr>().unwrap()).collect();
        Arc::new(NodeIdentity::random_multiple_addresses(
            &mut rand::rng(),
            addresses,
            PeerFeatures::COMMUNICATION_NODE,
        ))
    }

    fn discovery_response_from(identity: &NodeIdentity) -> DiscoveryResponseMessage {
        DiscoveryResponseMessage {
            public_key: identity.public_key().to_vec(),
            addresses: identity.public_addresses().iter().map(|a| a.to_vec()).collect(),
            peer_features: identity.features().bits(),
            nonce: 1,
            identity_signature: identity.identity_signature_read().as_ref().map(Into::into),
        }
    }

    fn discovery_from(identity: &NodeIdentity) -> DiscoveryMessage {
        DiscoveryMessage {
            public_key: identity.public_key().to_vec(),
            addresses: identity.public_addresses().iter().map(|a| a.to_vec()).collect(),
            peer_features: identity.features().bits(),
            nonce: 1,
            identity_signature: identity.identity_signature_read().as_ref().map(Into::into),
        }
    }

    #[tokio::test]
    async fn a_discovery_response_delivered_by_another_peer_bans_the_source_not_the_signer() {
        let signer = make_node_identity();
        let source = make_node_identity();
        let message = make_message(
            &source,
            &signer,
            DhtMessageType::DiscoveryResponse,
            discovery_response_from(&signer),
        );

        let received = process(DhtConfig::default_local_test(), message).await;
        assert_eq!(received.bans.len(), 1);
        assert_eq!(received.bans[0].0, *source.public_key());
        assert!(matches!(received.bans[0].1, OffenceSeverity::Medium));
        assert_eq!(received.discovery_notifications, 0);
    }

    #[tokio::test]
    async fn a_discovery_response_claiming_another_key_bans_the_signer() {
        let signer = make_node_identity();
        let other = make_node_identity();
        let message = make_message(
            &signer,
            &signer,
            DhtMessageType::DiscoveryResponse,
            discovery_response_from(&other),
        );

        let received = process(DhtConfig::default_local_test(), message).await;
        assert_eq!(received.bans.len(), 1);
        assert_eq!(received.bans[0].0, *signer.public_key());
        assert!(matches!(received.bans[0].1, OffenceSeverity::High));
        assert_eq!(received.discovery_notifications, 0);
    }

    #[tokio::test]
    async fn a_valid_discovery_response_is_passed_to_the_discovery_service() {
        let signer = make_node_identity();
        let message = make_message(
            &signer,
            &signer,
            DhtMessageType::DiscoveryResponse,
            discovery_response_from(&signer),
        );

        let received = process(DhtConfig::default_local_test(), message).await;
        assert!(received.bans.is_empty());
        assert_eq!(received.discovery_notifications, 1);
    }

    #[tokio::test]
    async fn a_discovery_claiming_another_key_bans_the_signer_and_is_not_answered() {
        let signer = make_node_identity();
        let relay = make_node_identity();
        let other = make_node_identity();
        let message = make_message(&relay, &signer, DhtMessageType::Discovery, discovery_from(&other));

        let received = process(DhtConfig::default_local_test(), message).await;
        assert_eq!(received.bans.len(), 1);
        assert_eq!(received.bans[0].0, *signer.public_key());
        assert!(matches!(received.bans[0].1, OffenceSeverity::High));
        assert_eq!(received.outbound_sends, 0);
    }

    #[tokio::test]
    async fn a_valid_discovery_is_answered() {
        let signer = make_node_identity();
        let message = make_message(&signer, &signer, DhtMessageType::Discovery, discovery_from(&signer));

        let received = process(DhtConfig::default_local_test(), message).await;
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 1);
    }

    #[tokio::test]
    async fn a_discovery_with_a_claim_over_this_nodes_limits_is_dropped_without_a_ban() {
        let signer = identity_with_addresses(&[
            "/ip4/23.23.23.1/tcp/18189",
            "/ip4/23.23.23.2/tcp/18189",
            "/ip4/23.23.23.3/tcp/18189",
        ]);
        let mut config = DhtConfig::default_local_test();
        config.peer_validator_config.max_permitted_peer_addresses_per_claim = 2;
        let message = make_message(&signer, &signer, DhtMessageType::Discovery, discovery_from(&signer));

        let received = process(config, message).await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 0);
    }

    #[tokio::test]
    async fn a_join_with_too_many_claims_or_addresses_is_dropped_without_a_ban() {
        let relay = make_node_identity();
        let signer = identity_with_addresses(&[
            "/ip4/23.23.23.1/tcp/18189",
            "/ip4/23.23.23.2/tcp/18189",
            "/ip4/23.23.23.3/tcp/18189",
        ]);

        let mut config = DhtConfig::default_local_test();
        config.max_permitted_peer_claims = 0;
        let message = make_message(&relay, &signer, DhtMessageType::Join, JoinMessage::from(&signer));
        let received = process(config, message).await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());

        let mut config = DhtConfig::default_local_test();
        config.peer_validator_config.max_permitted_peer_addresses_per_claim = 2;
        let message = make_message(&relay, &signer, DhtMessageType::Join, JoinMessage::from(&signer));
        let received = process(config, message).await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());
    }

    #[tokio::test]
    async fn a_join_with_no_usable_addresses_is_dropped_without_a_ban() {
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/127.0.0.1/tcp/18189"]);
        let mut config = DhtConfig::default_local_test();
        config.peer_validator_config.allow_test_addresses = false;
        let message = make_message(&relay, &signer, DhtMessageType::Join, JoinMessage::from(&signer));

        let received = process(config, message).await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 0);
    }

    #[tokio::test]
    async fn a_join_whose_claim_does_not_convert_is_dropped_without_a_ban() {
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let mut join = JoinMessage::from(&signer);
        // An address protocol this node does not know
        join.addresses.push(vec![0xff, 0xff, 0xff]);
        let message = make_message(&relay, &signer, DhtMessageType::Join, join);

        let received = process(DhtConfig::default_local_test(), message).await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 0);
    }

    #[tokio::test]
    async fn a_join_with_a_bad_identity_signature_bans_the_signer() {
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let mut join = JoinMessage::from(&signer);
        // Still a parseable address, but not the one the identity signature covers
        join.addresses = vec!["/ip4/23.23.23.2/tcp/18189".parse::<Multiaddr>().unwrap().to_vec()];
        let message = make_message(&relay, &signer, DhtMessageType::Join, join);

        let received = process(DhtConfig::default_local_test(), message).await;
        assert_eq!(received.bans.len(), 1);
        assert_eq!(received.bans[0].0, *signer.public_key());
        assert!(matches!(received.bans[0].1, OffenceSeverity::Medium));
    }

    #[tokio::test]
    async fn a_join_not_addressed_to_its_signer_is_dropped_without_a_ban() {
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let other = make_node_identity();

        for destination in [NodeDestination::Unknown, other.public_key().clone().into()] {
            let mut message = make_message(&relay, &signer, DhtMessageType::Join, JoinMessage::from(&signer));
            message.dht_header.destination = destination;

            let received = process(DhtConfig::default_local_test(), message).await;
            assert!(received.result.is_ok());
            assert!(received.bans.is_empty());
            assert_eq!(received.outbound_sends, 0);
            assert!(!received.peer_manager.exists(signer.public_key()).await.unwrap());
        }
    }

    #[tokio::test]
    async fn a_join_addressed_to_its_signer_is_stored_and_propagated_as_received() {
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let mut message = make_message(&relay, &signer, DhtMessageType::Join, JoinMessage::from(&signer));
        // Unknown field 2 (varint) = 1: the signature covers these bytes, so they must be relayed unchanged
        message.raw_body.extend_from_slice(&[0x10, 0x01]);
        let raw_body = message.raw_body.clone();

        let received = process(DhtConfig::default_local_test(), message).await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());
        assert!(received.peer_manager.exists(signer.public_key()).await.unwrap());
        assert_eq!(received.outbound_bodies.len(), 1);
        assert_eq!(received.outbound_bodies[0].to_vec(), raw_body);
    }

    #[tokio::test]
    async fn a_largest_honest_join_is_propagated_as_received() {
        let relay = make_node_identity();
        let signer = make_identity_with_max_length_addresses(5);
        let mut message = make_message(&relay, &signer, DhtMessageType::Join, JoinMessage::from(&signer));
        // A trailing extra under the size limit is relayed unchanged too
        message.raw_body.extend_from_slice(&[0x10, 0x01]);
        let raw_body = message.raw_body.clone();
        assert!(raw_body.len() < MAX_DHT_PROTOCOL_BODY_BYTES);

        let received = process(DhtConfig::default_local_test(), message).await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_bodies.len(), 1);
        assert_eq!(received.outbound_bodies[0].to_vec(), raw_body);
    }

    fn join_from(relay: &NodeIdentity, signer: &Arc<NodeIdentity>) -> DecryptedDhtMessage {
        make_message(relay, signer, DhtMessageType::Join, JoinMessage::from(signer))
    }

    /// Waits until the clock has moved on by a whole second, so that a fresh identity signature is newer than the last
    async fn next_second() {
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }

    #[tokio::test]
    async fn a_join_carrying_the_stored_claim_is_merged_but_not_propagated() {
        let handler = Handler::new(DhtConfig::default_local_test());
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);

        let received = handler.process(join_from(&relay, &signer)).await;
        assert_eq!(received.outbound_sends, 1);

        let received = handler.process(join_from(&relay, &signer)).await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 0);
        assert!(received.peer_manager.exists(signer.public_key()).await.unwrap());
    }

    #[tokio::test]
    async fn a_newer_join_is_propagated_only_once_the_cooldown_has_passed() {
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);

        let handler = Handler::new(DhtConfig::default_local_test());
        assert_eq!(handler.process(join_from(&relay, &signer)).await.outbound_sends, 1);
        next_second().await;
        signer.sign();
        let received = handler.process(join_from(&relay, &signer)).await;
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 0, "propagated within the cooldown");

        let mut config = DhtConfig::default_local_test();
        config.join_cooldown_interval = Duration::ZERO;
        let handler = Handler::new(config);
        assert_eq!(handler.process(join_from(&relay, &signer)).await.outbound_sends, 1);
        next_second().await;
        signer.sign();
        assert_eq!(
            handler.process(join_from(&relay, &signer)).await.outbound_sends,
            1,
            "not propagated after the cooldown"
        );
    }

    /// Attack C: one direct source streams Joins from fresh identities. Only its Join budget of new peers is stored,
    /// each origin is propagated at most once, and nothing more is propagated once the budget is used up.
    #[tokio::test]
    async fn one_source_streaming_fresh_joins_is_capped() {
        let handler = Handler::new(DhtConfig::default_local_test());
        let relay = make_node_identity();
        let max = handler.config.network_discovery.max_stored_per_source;

        let signers = (0..200u8)
            .map(|i| identity_with_addresses(&[format!("/ip4/23.23.{i}.1/tcp/18189").as_str()]))
            .collect::<Vec<_>>();
        let mut propagated = Vec::new();
        for signer in &signers {
            propagated.push(handler.process(join_from(&relay, signer)).await.outbound_sends);
        }
        // Replaying every Join propagates nothing more
        for signer in &signers {
            assert_eq!(handler.process(join_from(&relay, signer)).await.outbound_sends, 0);
        }

        assert_eq!(handler.peer_manager.count().await, max);
        assert!(propagated.iter().take(max).all(|n| *n == 1));
        assert!(propagated.iter().skip(max).all(|n| *n == 0));

        // Another source has a budget of its own
        let other_relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.24.0.1/tcp/18189"]);
        assert_eq!(
            handler.process(join_from(&other_relay, &signer)).await.outbound_sends,
            1
        );
    }

    /// An update to a known peer is not charged to the source's budget
    #[tokio::test]
    async fn updates_to_known_peers_are_not_capped() {
        let mut config = DhtConfig::default_local_test();
        config.network_discovery.max_stored_per_source = 1;
        config.join_cooldown_interval = Duration::ZERO;
        let handler = Handler::new(config);
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);

        assert_eq!(handler.process(join_from(&relay, &signer)).await.outbound_sends, 1);
        next_second().await;
        signer.sign();
        assert_eq!(handler.process(join_from(&relay, &signer)).await.outbound_sends, 1);
    }

    /// A peer known only from its handshake carries the same claim as its Join: the Join is still propagated, and a
    /// replay of it is stale, even once the cooldown has passed
    #[tokio::test]
    async fn a_join_from_a_peer_known_only_by_handshake_is_propagated_once() {
        let mut config = DhtConfig::default_local_test();
        config.join_cooldown_interval = Duration::ZERO;
        let handler = Handler::new(config);
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let claim = PeerIdentityClaim {
            addresses: signer.public_addresses(),
            features: signer.features(),
            signature: signer.identity_signature_read().clone().unwrap(),
        };
        let mut peer = signer.to_peer();
        peer.addresses = MultiaddressesWithStats::from_addresses_with_source(
            signer.public_addresses(),
            &PeerAddressSource::FromPeerConnection {
                peer_identity_claim: claim,
            },
        );
        handler.peer_manager.add_or_update_peer(peer).await.unwrap();

        let received = handler.process(join_from(&signer, &signer)).await;
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 1);
        assert_eq!(handler.process(join_from(&signer, &signer)).await.outbound_sends, 0);
    }

    /// A capped source's Join for a new peer is dropped before validation: even a forged claim costs it nothing
    #[tokio::test]
    async fn a_capped_sources_joins_are_dropped_before_validation() {
        let mut config = DhtConfig::default_local_test();
        config.network_discovery.max_stored_per_source = 1;
        let handler = Handler::new(config);
        let relay = make_node_identity();
        let first = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        assert_eq!(handler.process(join_from(&relay, &first)).await.outbound_sends, 1);

        let signer = identity_with_addresses(&["/ip4/23.23.23.2/tcp/18189"]);
        let mut join = JoinMessage::from(&signer);
        join.addresses = vec!["/ip4/23.23.23.3/tcp/18189".parse::<Multiaddr>().unwrap().to_vec()];
        let received = handler
            .process(make_message(&relay, &signer, DhtMessageType::Join, join))
            .await;
        assert!(received.result.is_ok());
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 0);
        assert!(!received.peer_manager.exists(signer.public_key()).await.unwrap());
    }

    fn relayed_discovery(relay: &NodeIdentity, signer: &NodeIdentity) -> DecryptedDhtMessage {
        make_message(relay, signer, DhtMessageType::Discovery, discovery_from(signer))
    }

    fn fresh_identities(count: usize) -> Vec<Arc<NodeIdentity>> {
        (0..count)
            .map(|i| identity_with_addresses(&[format!("/ip4/23.23.{i}.1/tcp/18189").as_str()]))
            .collect()
    }

    /// One relay delivering Discoveries from fresh identities stores and answers only its budget of new peers
    #[tokio::test]
    async fn one_source_relaying_fresh_discoveries_is_capped() {
        let handler = Handler::new(DhtConfig::default_local_test());
        let relay = make_node_identity();
        let max = handler.config.network_discovery.max_stored_per_source;

        let mut answered = Vec::new();
        for signer in fresh_identities(max + 5) {
            let received = handler.process(relayed_discovery(&relay, &signer)).await;
            assert!(received.result.is_ok());
            assert!(received.bans.is_empty());
            answered.push(received.outbound_sends);
        }

        assert_eq!(handler.peer_manager.count().await, max);
        assert!(answered.iter().take(max).all(|n| *n == 1));
        assert!(answered.iter().skip(max).all(|n| *n == 0));
    }

    /// A Discovery from a known peer is stored and answered even once its relay is capped
    #[tokio::test]
    async fn a_discovery_from_a_known_peer_is_not_capped() {
        let mut config = DhtConfig::default_local_test();
        config.network_discovery.max_stored_per_source = 1;
        config.discovery_cooldown_interval = Duration::ZERO;
        let handler = Handler::new(config);
        let relay = make_node_identity();
        let known = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let fresh = identity_with_addresses(&["/ip4/23.23.23.2/tcp/18189"]);

        assert_eq!(
            handler.process(relayed_discovery(&relay, &known)).await.outbound_sends,
            1
        );
        assert_eq!(
            handler.process(relayed_discovery(&relay, &fresh)).await.outbound_sends,
            0
        );
        next_second().await;
        known.sign();
        let received = handler.process(relayed_discovery(&relay, &known)).await;
        assert!(received.bans.is_empty());
        assert_eq!(received.outbound_sends, 1);
    }

    /// Joins and Discoveries relayed by one source share one budget of new peers
    #[tokio::test]
    async fn joins_and_discoveries_share_the_source_budget() {
        let handler = Handler::new(DhtConfig::default_local_test());
        let relay = make_node_identity();
        let max = handler.config.network_discovery.max_stored_per_source;

        for (i, signer) in fresh_identities(max + 5).iter().enumerate() {
            let message = if i % 2 == 0 {
                join_from(&relay, signer)
            } else {
                relayed_discovery(&relay, signer)
            };
            assert!(handler.process(message).await.result.is_ok());
        }

        assert_eq!(handler.peer_manager.count().await, max);
    }

    /// A Discovery whose claim fails validation is not charged to its relay
    #[tokio::test]
    async fn an_invalid_discovery_is_not_charged() {
        let mut config = DhtConfig::default_local_test();
        config.network_discovery.max_stored_per_source = 1;
        let handler = Handler::new(config);
        let relay = make_node_identity();

        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let mut discovery = discovery_from(&signer);
        discovery.addresses = vec!["/ip4/23.23.23.2/tcp/18189".parse::<Multiaddr>().unwrap().to_vec()];
        let received = handler
            .process(make_message(&relay, &signer, DhtMessageType::Discovery, discovery))
            .await;
        assert_eq!(received.outbound_sends, 0);
        assert!(!received.peer_manager.exists(signer.public_key()).await.unwrap());

        let valid = identity_with_addresses(&["/ip4/23.23.23.3/tcp/18189"]);
        assert_eq!(
            handler.process(relayed_discovery(&relay, &valid)).await.outbound_sends,
            1
        );
    }

    /// A known peer's Discovery is answered at most once per cooldown (dropping repeats before claim validation), and
    /// is answered again when the cooldown has expired even when its identity claim is unchanged.
    #[tokio::test]
    async fn a_known_peers_discovery_is_answered_once_per_cooldown_even_with_unchanged_claim() {
        let mut config = DhtConfig::default_local_test();
        config.discovery_cooldown_interval = Duration::from_secs(60);
        let handler = Handler::new(config);
        let relay = make_node_identity();
        let known = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);

        assert_eq!(
            handler.process(relayed_discovery(&relay, &known)).await.outbound_sends,
            1
        );

        // Repeat within the 60s cooldown is dropped before validation (even a modified claim signature costs no
        // check/ban)
        let mut altered = discovery_from(&known);
        altered.addresses = vec!["/ip4/23.23.23.9/tcp/18189".parse::<Multiaddr>().unwrap().to_vec()];
        let in_cooldown = handler
            .process(make_message(&relay, &known, DhtMessageType::Discovery, altered))
            .await;
        assert!(in_cooldown.result.is_ok());
        assert!(in_cooldown.bans.is_empty());
        assert_eq!(in_cooldown.outbound_sends, 0);

        // With a zero-duration cooldown interval, the same unchanged claim (no re-signing) is answered again
        let mut zero_cooldown_config = DhtConfig::default_local_test();
        zero_cooldown_config.discovery_cooldown_interval = Duration::ZERO;
        let expired_handler = Handler::new(zero_cooldown_config);
        assert_eq!(
            expired_handler
                .process(relayed_discovery(&relay, &known))
                .await
                .outbound_sends,
            1
        );
        let after_expiry = expired_handler.process(relayed_discovery(&relay, &known)).await;
        assert!(after_expiry.result.is_ok());
        assert!(after_expiry.bans.is_empty());
        assert_eq!(after_expiry.outbound_sends, 1);
    }

    /// Concurrent Discoveries from the same origin reserve the origin before the first DB lookup, dropping duplicates
    /// before claim validation and emitting only a single DiscoveryResponse.
    #[tokio::test]
    async fn concurrent_discoveries_from_the_same_origin_answer_at_most_once() {
        let handler = Handler::new(DhtConfig::default_local_test());
        let relay = make_node_identity();
        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        handler.peer_manager.add_or_update_peer(signer.to_peer()).await.unwrap();

        let results = futures::future::join_all((0..8u64).map(|nonce| {
            let mut msg = discovery_from(&signer);
            msg.nonce = nonce.saturating_add(1);
            if nonce > 0 {
                // Duplicates arriving while request 0 is in flight must drop before validate_peer (otherwise `signer`
                // would be banned for the mismatched claim signature).
                msg.addresses = vec!["/ip4/23.23.23.9/tcp/18189".parse::<Multiaddr>().unwrap().to_vec()];
            }
            handler.process(make_message(&relay, &signer, DhtMessageType::Discovery, msg))
        }))
        .await;

        let total_sends: usize = results.iter().map(|r| r.outbound_sends).sum();
        assert_eq!(total_sends, 1);
        assert!(results.iter().all(|r| r.result.is_ok() && r.bans.is_empty()));
    }

    /// Dropped Discoveries (capped relay, over-limit claim, or banned origin) do not start a cooldown or evict honest
    /// origins from the cooldown table.
    #[tokio::test]
    async fn a_capped_or_invalid_or_banned_discovery_does_not_pollute_the_cooldown() {
        let mut config = DhtConfig::default_local_test();
        config.network_discovery.max_stored_per_source = 1;
        config.discovery_cooldown_capacity = 1;
        config.peer_validator_config.max_permitted_peer_addresses_per_claim = 1;
        let handler = Handler::new(config);
        let capped_relay = make_node_identity();
        let honest_relay = make_node_identity();
        let first = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let target = identity_with_addresses(&["/ip4/23.23.23.2/tcp/18189"]);

        // Exhaust capped_relay's budget with `first`; `first` now holds the sole cooldown slot
        assert_eq!(
            handler
                .process(relayed_discovery(&capped_relay, &first))
                .await
                .outbound_sends,
            1
        );
        // Capped copy of `target` is dropped without putting `target` into cooldown
        assert_eq!(
            handler
                .process(relayed_discovery(&capped_relay, &target))
                .await
                .outbound_sends,
            0
        );
        // Over-limit claim (2 addresses > max 1) is dropped by validation without starting cooldown or evicting `first`
        let multi_addr_peer = identity_with_addresses(&["/ip4/23.23.23.4/tcp/18189", "/ip4/23.23.23.5/tcp/18189"]);
        assert_eq!(
            handler
                .process(relayed_discovery(&honest_relay, &multi_addr_peer))
                .await
                .outbound_sends,
            0
        );

        // A banned origin is rejected before validation and does not evict `first` from the 1-slot cooldown
        let banned = identity_with_addresses(&["/ip4/23.23.23.6/tcp/18189"]);
        let mut banned_peer = banned.to_peer();
        banned_peer.ban_for(Duration::from_secs(600), "test ban".to_string());
        handler.peer_manager.add_or_update_peer(banned_peer).await.unwrap();
        let banned_res = handler.process(relayed_discovery(&honest_relay, &banned)).await;
        assert!(banned_res.result.is_ok());
        assert!(banned_res.bans.is_empty());
        assert_eq!(banned_res.outbound_sends, 0);
        // `first` is still remembered in the 1-slot cooldown
        assert_eq!(
            handler
                .process(relayed_discovery(&honest_relay, &first))
                .await
                .outbound_sends,
            0
        );

        // Uncapped relay immediately delivers `target` and gets answered
        assert_eq!(
            handler
                .process(relayed_discovery(&honest_relay, &target))
                .await
                .outbound_sends,
            1
        );
    }

    /// A peer database failure while handling a peer's own Join is not the peer's fault: it counts in the peer's
    /// forwarded series rather than its own series.
    #[tokio::test]
    async fn a_peer_database_failure_during_join_counts_as_forwarded() {
        use diesel::connection::SimpleConnection;
        use tari_common_sqlite::connection::DbConnection;
        use tari_comms::{
            Bytes,
            message::InboundMessage,
            peer_manager::database::{MIGRATIONS, PeerDatabaseSql},
            types::TransportProtocol,
        };
        use tari_test_utils::async_assert;
        use tower::{Layer, Service, service_fn};

        use crate::{
            connectivity::{FloodSeries, MetricsCollector},
            inbound::{MetricsLayer, metrics},
            test_utils::create_test_peer,
        };

        let db_connection = DbConnection::connect_temp_file_and_migrate(MIGRATIONS).unwrap();
        let peers_db = PeerDatabaseSql::new(db_connection.clone(), &create_test_peer()).unwrap();
        let peer_manager = Arc::new(PeerManager::new(peers_db, TransportProtocol::get_all()).unwrap());
        db_connection
            .get_pooled_connection()
            .unwrap()
            .batch_execute("DROP TABLE multi_addresses; DROP TABLE peers;")
            .unwrap();

        let mut handler = Handler::new(DhtConfig::default_local_test());
        handler.peer_manager = peer_manager;
        let handler = Arc::new(handler);

        let signer = identity_with_addresses(&["/ip4/23.23.23.1/tcp/18189"]);
        let join = join_from(&signer, &signer);
        let mut collector = MetricsCollector::spawn(11, Duration::from_secs(60));
        let mut service = MetricsLayer::new(collector.clone()).layer(service_fn(move |_: InboundMessage| {
            let handler = handler.clone();
            let join = join.clone();
            async move {
                metrics::set_flood_series(FloodSeries::Own);
                handler.process(join).await.result
            }
        }));

        let result = service
            .call(InboundMessage::new(signer.node_id().clone(), Bytes::new()))
            .await;
        assert!(result.is_err());

        async_assert!(
            collector
                .get_total_message_count_in_timespan(Duration::from_secs(60))
                .await
                .unwrap() ==
                1,
            max_attempts = 20,
            interval = Duration::from_millis(10),
        );
        let own = collector
            .get_messages_received_timeseries(signer.node_id().clone(), FloodSeries::Own)
            .await
            .unwrap();
        assert_eq!(own.count(), 0);
        let forwarded = collector
            .get_messages_received_timeseries(signer.node_id().clone(), FloodSeries::Forwarded)
            .await
            .unwrap();
        assert_eq!(forwarded.count(), 1);
    }
}
