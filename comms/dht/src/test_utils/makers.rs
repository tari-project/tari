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
// Overflow in test code panics, which is the desired failure mode for a test.
#![allow(clippy::arithmetic_side_effects)]
use std::{convert::TryInto, sync::Arc};

use tari_common_sqlite::connection::DbConnection;
use tari_comms::{
    Bytes,
    message::{InboundMessage, MessageExt, MessageTag},
    net_address::MultiaddressesWithStats,
    peer_manager::{
        NodeId,
        NodeIdentity,
        Peer,
        PeerFeatures,
        PeerFlags,
        PeerManager,
        database::{MIGRATIONS, PeerDatabaseSql},
    },
    transports::MemoryTransport,
    types::{CommsDHKE, CommsPublicKey, CommsSecretKey, TransportProtocol},
};
use tari_utilities::ByteArray;

use crate::{
    crypt,
    crypt::prepare_message,
    envelope::{DhtMessageFlags, DhtMessageHeader, NodeDestination},
    inbound::DhtInboundMessage,
    message_signature::MessageSignature,
    outbound::{DhtOutboundError, message::DhtOutboundMessage},
    proto::envelope::{DhtEnvelope, DhtMessageType},
    test_utils::create_test_peer,
    version::DhtProtocolVersion,
};

pub fn make_identity(features: PeerFeatures) -> Arc<NodeIdentity> {
    let public_addr = format!("/memory/{}", MemoryTransport::acquire_next_memsocket_port())
        .parse()
        .unwrap();
    Arc::new(NodeIdentity::random(&mut rand::rng(), public_addr, features))
}

pub fn make_node_identity() -> Arc<NodeIdentity> {
    make_identity(PeerFeatures::COMMUNICATION_NODE)
}

/// A node identity claiming `count` addresses of the largest shape peer validation accepts: a 253-byte DNS name and a
/// TCP port
pub fn make_identity_with_max_length_addresses(count: usize) -> Arc<NodeIdentity> {
    let addresses = (0..count)
        .map(|i| {
            let name = format!("{:a>63}.{}.{}.{}", i, "b".repeat(63), "c".repeat(63), "d".repeat(61));
            format!("/dns4/{name}/tcp/18189").parse().unwrap()
        })
        .collect();
    Arc::new(NodeIdentity::random_multiple_addresses(
        &mut rand::rng(),
        addresses,
        PeerFeatures::COMMUNICATION_NODE,
    ))
}

pub fn create_good_standing_peer(node_identity: &NodeIdentity) -> Peer {
    let mut peer = node_identity.to_peer();
    let addresses: Vec<_> = peer.addresses.address_iter().cloned().collect();
    for addr in &addresses {
        peer.addresses.mark_last_seen_now(addr);
    }
    peer.features |= PeerFeatures::DHT_STORE_FORWARD;
    peer
}

pub fn make_client_identity() -> Arc<NodeIdentity> {
    make_identity(PeerFeatures::COMMUNICATION_CLIENT)
}

pub fn make_peer() -> Peer {
    make_identity(PeerFeatures::COMMUNICATION_NODE).to_peer()
}

pub fn make_comms_inbound_message(node_identity: &NodeIdentity, message: Bytes) -> InboundMessage {
    InboundMessage::new(node_identity.node_id().clone(), message)
}

pub fn make_dht_header(
    node_identity: &NodeIdentity,
    e_public_key: &CommsPublicKey,
    e_secret_key: &CommsSecretKey,
    message: &[u8],
    flags: DhtMessageFlags,
    include_origin: bool,
    trace: MessageTag,
    include_destination: bool,
) -> Result<DhtMessageHeader, DhtOutboundError> {
    // For testing purposes, the destination is the same node as the sender (or empty)
    let destination = if include_destination {
        NodeDestination::PublicKey(Box::new(node_identity.public_key().clone()))
    } else {
        NodeDestination::Unknown
    };
    let mut message_signature = Vec::new();

    if include_origin {
        let binding_message_representation = crypt::create_message_domain_separated_hash_parts(
            DhtProtocolVersion::latest(),
            &destination,
            DhtMessageType::None,
            flags,
            None,
            Some(e_public_key),
            message,
        );
        if flags.is_encrypted() {
            // We need to offset the sender key by an ECDH-derived mask
            let shared_ephemeral_secret =
                CommsDHKE::new(e_secret_key, &node_identity.public_key().to_public_key().unwrap());
            let mask = crypt::generate_key_mask(&shared_ephemeral_secret).unwrap();
            message_signature =
                make_valid_message_signature(&(mask * node_identity.secret_key()), &binding_message_representation);
        } else {
            message_signature =
                make_valid_message_signature(node_identity.secret_key(), &binding_message_representation);
        }
    }
    Ok(DhtMessageHeader {
        version: DhtProtocolVersion::latest(),
        destination,
        ephemeral_public_key: if flags.is_encrypted() {
            Some(e_public_key.clone())
        } else {
            None
        },
        message_signature,
        message_type: DhtMessageType::None,
        flags,
        message_tag: trace,
        expires: None,
    })
}

pub fn make_valid_message_signature(secret_key: &CommsSecretKey, message: &[u8]) -> Vec<u8> {
    MessageSignature::new_signed(secret_key.clone(), message)
        .to_proto()
        .to_encoded_bytes()
}

pub fn make_dht_inbound_message<T: prost::Message>(
    node_identity: &NodeIdentity,
    body: &T,
    flags: DhtMessageFlags,
    include_origin: bool,
    include_destination: bool,
) -> Result<DhtInboundMessage, DhtOutboundError> {
    let msg_tag = MessageTag::new();
    let envelope = make_dht_envelope(node_identity, body, flags, include_origin, msg_tag, include_destination)?;
    Ok(DhtInboundMessage::new(
        msg_tag,
        envelope.header.unwrap().try_into().unwrap(),
        Arc::new(Peer::new(
            node_identity.public_key().clone(),
            node_identity.node_id().clone(),
            MultiaddressesWithStats::empty(),
            PeerFlags::empty(),
            PeerFeatures::COMMUNICATION_NODE,
            Default::default(),
            Default::default(),
        )),
        envelope.body,
    ))
}

pub fn make_dht_inbound_message_raw(
    node_identity: &NodeIdentity,
    body: Vec<u8>,
    flags: DhtMessageFlags,
    include_origin: bool,
    include_destination: bool,
) -> Result<DhtInboundMessage, DhtOutboundError> {
    let msg_tag = MessageTag::new();
    let (e_secret_key, e_public_key) = make_keypair();
    let header = make_dht_header(
        node_identity,
        &e_public_key,
        &e_secret_key,
        &body,
        flags,
        include_origin,
        msg_tag,
        include_destination,
    )?
    .into();
    let envelope = DhtEnvelope::new(header, body);
    Ok(DhtInboundMessage::new(
        msg_tag,
        envelope.header.unwrap().try_into().unwrap(),
        Arc::new(Peer::new(
            node_identity.public_key().clone(),
            node_identity.node_id().clone(),
            MultiaddressesWithStats::empty(),
            PeerFlags::empty(),
            PeerFeatures::COMMUNICATION_NODE,
            Default::default(),
            Default::default(),
        )),
        envelope.body,
    ))
}

pub fn make_keypair() -> (CommsSecretKey, CommsPublicKey) {
    CommsPublicKey::random_keypair(&mut rand::rng())
}

pub fn make_dht_envelope<T: prost::Message>(
    node_identity: &NodeIdentity,
    message: &T,
    flags: DhtMessageFlags,
    include_origin: bool,
    trace: MessageTag,
    include_destination: bool,
) -> Result<DhtEnvelope, DhtOutboundError> {
    let (e_secret_key, e_public_key) = make_keypair();
    let message = if flags.is_encrypted() {
        let shared_secret = CommsDHKE::new(&e_secret_key, &node_identity.public_key().to_public_key().unwrap());
        let key_message = crypt::generate_key_message(&shared_secret);
        let mask = crypt::generate_key_mask(&shared_secret).unwrap();
        let masked_public_key = mask * node_identity.public_key().to_public_key().unwrap();
        let mut message = prepare_message(true, message).unwrap();
        crypt::encrypt_message(&key_message, &mut message, masked_public_key.as_bytes()).unwrap();
        message.freeze()
    } else {
        prepare_message(false, message).unwrap().freeze()
    };
    let header = make_dht_header(
        node_identity,
        &e_public_key,
        &e_secret_key,
        &message,
        flags,
        include_origin,
        trace,
        include_destination,
    )?
    .into();
    Ok(DhtEnvelope::new(header, message.into()))
}

pub fn build_peer_manager() -> Arc<PeerManager> {
    let db_connection = DbConnection::connect_temp_file_and_migrate(MIGRATIONS).unwrap();
    let peers_db = PeerDatabaseSql::new(db_connection, &create_test_peer()).unwrap();
    Arc::new(PeerManager::new(peers_db, TransportProtocol::get_all()).unwrap())
}

pub fn build_peer_manager_with_node_identity(node_identity: &NodeIdentity) -> Arc<PeerManager> {
    let db_connection = DbConnection::connect_temp_file_and_migrate(MIGRATIONS).unwrap();
    let peers_db = PeerDatabaseSql::new(db_connection, &node_identity.to_peer()).unwrap();
    Arc::new(PeerManager::new(peers_db, TransportProtocol::get_all()).unwrap())
}

pub fn create_outbound_message(body: &[u8]) -> DhtOutboundMessage {
    let msg_tag = MessageTag::new();
    DhtOutboundMessage {
        protocol_version: DhtProtocolVersion::latest(),
        tag: msg_tag,
        destination_node_id: NodeId::default(),
        destination: Default::default(),
        dht_message_type: Default::default(),
        dht_flags: Default::default(),
        custom_header: None,
        body: body.to_vec().into(),
        ephemeral_public_key: None,
        reply: None.into(),
        message_signature: None,
        is_broadcast: false,
        expires: None,
    }
}
