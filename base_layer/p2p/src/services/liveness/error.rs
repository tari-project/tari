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

use tari_comms::{
    PeerConnectionError,
    connectivity::ConnectivityError,
    message::MessageError,
    peer_manager::PeerManagerError,
};
use tari_comms_dht::{DhtActorError, outbound::DhtOutboundError};
use tari_service_framework::reply_channel::TransportChannelError;
use thiserror::Error;
use tokio::task::JoinError;

#[derive(Debug, Error)]
pub enum PingPongDecodeError {
    #[error("oversized PingPongMessage ({len} > {max} bytes)")]
    Oversize { len: usize, max: usize },
    #[error("{0}")]
    Decode(#[from] prost::DecodeError),
}

#[derive(Debug, Error)]
pub enum LivenessError {
    #[error("DHT outbound error: `{0}`")]
    DhtOutboundError(#[from] DhtOutboundError),
    #[error("Connectivity error: `{0}`")]
    ConnectivityError(#[from] ConnectivityError),
    #[error("Peer connection error: `{0}`")]
    PeerConnectionError(#[from] PeerConnectionError),
    #[error("DHT actor error: `{0}`")]
    DhtActorError(#[from] DhtActorError),
    #[error("Failed to send a pong message")]
    SendPongFailed,
    #[error("Failed to send a ping message")]
    SendPingFailed,
    #[error("Occurs when a message cannot deserialize into a PingPong message: `{0}`")]
    MessageError(#[from] MessageError),
    #[error("The Handle repsonse was not what was expected for this request")]
    UnexpectedApiResponse,
    #[error("An error has occurred reading from the event subscriber stream")]
    EventStreamError,
    #[error("Transport channel error: `{0}`")]
    TransportChannelError(#[from] TransportChannelError),
    #[error("Ping pong type was invalid or unrecognised")]
    InvalidPingPongType,
    #[error("NodeId does not exist")]
    NodeIdDoesNotExist,
    #[error("PingPongDecodeError: {0}")]
    PingPongDecodeError(#[from] PingPongDecodeError),
    #[error("Peer manager error: `{0}`")]
    PeerNotFoundError(#[from] PeerManagerError),
    #[error("Tokio task join error: `{0}`")]
    JoinError(#[from] JoinError),
    #[error("Invalid bytes")]
    InvalidBytes,
}
