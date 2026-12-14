//  Copyright 2020, The Tari Project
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

use std::io;

use prost::DecodeError;
use thiserror::Error;

use super::{RpcStatus, handshake::RpcHandshakeError, server::RpcServerError};
use crate::{
    PeerConnectionError,
    YamuxControlError,
    connectivity::ConnectivityError,
    decode_budget::DecodeBudgetExceeded,
    peer_manager::PeerManagerError,
    proto::rpc as rpc_proto,
    traits::OrOptional,
};

#[derive(Debug, Error)]
pub enum RpcError {
    #[error("Failed to decode message: {0}")]
    DecodeError(#[from] DecodeError),
    #[error("IO Error: {0}")]
    Io(#[from] io::Error),
    #[error("The client connection is closed")]
    ClientClosed,
    #[error("Request failed: {0}")]
    RequestFailed(#[from] RpcStatus),
    #[error("Remote peer unexpectedly closed the RPC connection")]
    ServerClosedRequest,
    #[error("Request cancelled")]
    RequestCancelled,
    #[error("Response did not match the request ID (expected {expected} actual {actual})")]
    ResponseIdDidNotMatchRequest { expected: u16, actual: u16 },
    #[error("Client internal error: {0}")]
    ClientInternalError(String),
    #[error("Handshake error: {0}")]
    HandshakeError(#[from] RpcHandshakeError),
    #[error("Server error: {0}")]
    ServerError(#[from] RpcServerError),
    #[error("Peer connection error: {0}")]
    PeerConnectionError(#[from] PeerConnectionError),
    #[error("Peer manager error: {0}")]
    PeerManagerError(#[from] PeerManagerError),
    #[error("Connectivity error: {0}")]
    ConnectivityError(#[from] ConnectivityError),
    #[error("Reply from peer timed out")]
    ReplyTimeout,
    #[error("Received an invalid ping response")]
    InvalidPingResponse,
    #[error("Unexpected ACK response. This is likely because of a previous ACK timeout")]
    UnexpectedAckResponse,
    #[error("Remote peer attempted to send more than {expected} payload chunks")]
    RemotePeerExceededMaxChunkCount { expected: usize },
    #[error("Request body was too large. Expected <= {expected} but got {got}")]
    MaxRequestSizeExceeded { got: usize, expected: usize },
    #[error("Streamed response was too large. Expected <= {expected} but got {got}")]
    MaxResponseSizeExceeded { got: usize, expected: usize },
    #[error("Message carries too many embedded items to decode: at least {items}, allowed {max}")]
    DecodeBudgetExceeded { items: usize, max: usize },
    #[error(transparent)]
    UnknownError(#[from] anyhow::Error),
}

impl From<DecodeBudgetExceeded> for RpcError {
    fn from(err: DecodeBudgetExceeded) -> Self {
        RpcError::DecodeBudgetExceeded {
            items: err.items,
            max: err.max,
        }
    }
}

impl RpcError {
    pub fn client_internal_error<T: ToString>(err: &T) -> Self {
        RpcError::ClientInternalError(err.to_string())
    }

    /// Returns true if, while connecting, the server could not take a session right now, or the connection failed
    /// underneath the handshake: an explicit "no sessions available" rejection, the server closing the substream, or an
    /// IO error. Also true when our own connection refused to open the substream because too many are open on it, which
    /// is a local limit. None of these says the server misbehaved, and a busy server is cheap for other peers to
    /// induce, so a caller choosing a peer for a long task (e.g. sync) should skip it and retry elsewhere rather than
    /// penalise it.
    /// A handshake timeout, an undecodable or oversized reply, and every error after connecting are not included.
    ///
    /// This deliberately differs from [Self::is_caused_by_server], which other callers rely on.
    pub fn is_handshake_unavailable(&self) -> bool {
        matches!(
            self,
            RpcError::HandshakeError(
                RpcHandshakeError::Rejected(
                    HandshakeRejectReason::NoServerSessionsAvailable(_) |
                        HandshakeRejectReason::NoClientSessionsAvailable(_)
                ) | RpcHandshakeError::ServerClosedRequest |
                    RpcHandshakeError::Io(_)
            ) | RpcError::PeerConnectionError(PeerConnectionError::YamuxControlError(
                YamuxControlError::TooManyStreams
            ))
        )
    }

    /// Returns true if the server itself refused the session in the handshake because it has none available. Unlike
    /// [Self::is_handshake_unavailable], this excludes failures that may be on our side (our own stream limit, IO
    /// errors, a closed substream).
    pub fn is_session_refused(&self) -> bool {
        matches!(
            self,
            RpcError::HandshakeError(RpcHandshakeError::Rejected(
                HandshakeRejectReason::NoServerSessionsAvailable(_) |
                    HandshakeRejectReason::NoClientSessionsAvailable(_)
            ))
        )
    }

    /// Returns true if the server directly caused the error, otherwise false
    pub fn is_caused_by_server(&self) -> bool {
        match self {
            RpcError::ReplyTimeout |
            RpcError::DecodeError(_) |
            RpcError::RemotePeerExceededMaxChunkCount { .. } |
            RpcError::HandshakeError(RpcHandshakeError::DecodeError(_)) |
            // On the client, an oversized handshake reply: an honest server's reply is a few bytes, never over the
            // 1 KiB limit. (Before the limit, an oversized malformed reply was a server-caused `DecodeError`.) The
            // server-side check returns the same variant, but the server only logs handshake errors, so that one
            // never reaches this function.
            RpcError::HandshakeError(RpcHandshakeError::FrameTooLarge { .. }) |
            RpcError::HandshakeError(RpcHandshakeError::ServerClosedRequest) |
            RpcError::HandshakeError(RpcHandshakeError::Rejected(_)) |
            RpcError::HandshakeError(RpcHandshakeError::TimedOut) |
            RpcError::ServerClosedRequest |
            RpcError::UnexpectedAckResponse |
            RpcError::MaxResponseSizeExceeded { .. } |
            RpcError::DecodeBudgetExceeded { .. } |
            RpcError::ResponseIdDidNotMatchRequest { .. } => true,

            // Some of these may be caused by the server, but not with 100% certainty
            RpcError::RequestFailed(_) |
            RpcError::Io(_) |
            RpcError::ClientClosed |
            RpcError::RequestCancelled |
            RpcError::ClientInternalError(_) |
            RpcError::ServerError(_) |
            RpcError::PeerConnectionError(_) |
            RpcError::PeerManagerError(_) |
            RpcError::ConnectivityError(_) |
            RpcError::InvalidPingResponse |
            RpcError::MaxRequestSizeExceeded { .. } |
            RpcError::HandshakeError(RpcHandshakeError::Io(_)) |
            RpcError::HandshakeError(RpcHandshakeError::ClientNoSupportedVersion) |
            RpcError::HandshakeError(RpcHandshakeError::ClientClosed) |
            RpcError::UnknownError(_) => false,
        }
    }
}

#[derive(Debug, Error, Clone, Copy)]
pub enum HandshakeRejectReason {
    #[error("protocol version not supported")]
    UnsupportedVersion,
    #[error("no more RPC server sessions available: {0}")]
    NoServerSessionsAvailable(&'static str),
    #[error("no more RPC client sessions available: {0}")]
    NoClientSessionsAvailable(&'static str),
    #[error("protocol not supported")]
    ProtocolNotSupported,
    #[error("unknown protocol error: {0}")]
    Unknown(&'static str),
}

impl HandshakeRejectReason {
    pub fn as_i32(&self) -> i32 {
        rpc_proto::rpc_session_reply::HandshakeRejectReason::from(*self) as i32
    }

    pub fn from_i32(v: i32) -> Option<Self> {
        rpc_proto::rpc_session_reply::HandshakeRejectReason::try_from(v)
            .map(Into::into)
            .ok()
    }
}

impl From<rpc_proto::rpc_session_reply::HandshakeRejectReason> for HandshakeRejectReason {
    fn from(reason: rpc_proto::rpc_session_reply::HandshakeRejectReason) -> Self {
        #[allow(clippy::enum_glob_use)]
        use rpc_proto::rpc_session_reply::HandshakeRejectReason::*;
        match reason {
            UnsupportedVersion => HandshakeRejectReason::UnsupportedVersion,
            NoServerSessionsAvailable => HandshakeRejectReason::NoServerSessionsAvailable("session limit reached"),
            NoClientSessionsAvailable => HandshakeRejectReason::NoClientSessionsAvailable("session limit reached"),
            ProtocolNotSupported => HandshakeRejectReason::ProtocolNotSupported,
            Unknown => HandshakeRejectReason::Unknown("reject reason is not known"),
        }
    }
}

impl From<HandshakeRejectReason> for rpc_proto::rpc_session_reply::HandshakeRejectReason {
    fn from(reason: HandshakeRejectReason) -> Self {
        #[allow(clippy::enum_glob_use)]
        use rpc_proto::rpc_session_reply::HandshakeRejectReason::*;
        match reason {
            HandshakeRejectReason::UnsupportedVersion => UnsupportedVersion,
            HandshakeRejectReason::NoServerSessionsAvailable(_) => NoServerSessionsAvailable,
            HandshakeRejectReason::NoClientSessionsAvailable(_) => NoClientSessionsAvailable,
            HandshakeRejectReason::ProtocolNotSupported => ProtocolNotSupported,
            HandshakeRejectReason::Unknown(_) => Unknown,
        }
    }
}

impl<T> OrOptional<T> for Result<T, RpcError> {
    type Error = RpcError;

    fn or_optional(self) -> Result<Option<T>, Self::Error> {
        self.map(Some).or_else(|err| {
            if let RpcError::RequestFailed(ref status) = err {
                if status.is_not_found() { Ok(None) } else { Err(err) }
            } else {
                Err(err)
            }
        })
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn only_a_handshake_rejection_for_lack_of_sessions_is_a_session_refusal() {
        for reason in [
            HandshakeRejectReason::NoServerSessionsAvailable("full"),
            HandshakeRejectReason::NoClientSessionsAvailable("full"),
        ] {
            assert!(RpcError::HandshakeError(RpcHandshakeError::Rejected(reason)).is_session_refused());
        }
        // Possibly our side, or not a refusal
        for err in [
            RpcError::PeerConnectionError(PeerConnectionError::YamuxControlError(
                YamuxControlError::TooManyStreams,
            )),
            RpcError::HandshakeError(RpcHandshakeError::Io(io::ErrorKind::BrokenPipe.into())),
            RpcError::HandshakeError(RpcHandshakeError::ServerClosedRequest),
            RpcError::HandshakeError(RpcHandshakeError::Rejected(HandshakeRejectReason::UnsupportedVersion)),
            RpcError::ClientClosed,
            RpcError::RequestFailed(RpcStatus::busy("later")),
        ] {
            assert!(!err.is_session_refused(), "{err}");
        }
    }
}
