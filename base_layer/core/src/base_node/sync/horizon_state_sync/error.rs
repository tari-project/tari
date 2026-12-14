//  Copyright 2022, The Tari Project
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

use std::{num::TryFromIntError, time::Duration};

use tari_common_types::types::FixedHashSizeError;
use tari_comms::{
    connectivity::ConnectivityError,
    peer_manager::NodeId,
    protocol::rpc::{RpcError, RpcStatus, RpcStatusCode},
};
use tari_crypto::errors::RangeProofError;
use tari_mmr::error::MerkleMountainRangeError;
use tari_transaction_components::{
    BanPeriod,
    BanReason,
    transaction_components::TransactionError,
    validation::AggregatedBodyValidationError,
};
use tari_utilities::ByteArrayError;
use thiserror::Error;
use tokio::task;

use crate::{MrHashError, chain_storage::ChainStorageError, validation::ValidationError};

#[derive(Debug, Error)]
pub enum HorizonSyncError {
    #[error("Peer sent an invalid response: {0}")]
    IncorrectResponse(String),
    #[error("Peer sent a spend of an output we do not have: {0}")]
    UnknownSpentOutput(String),
    #[error("Synced outputs do not match the output root of the sync target: {0}")]
    FinalOutputRootMismatch(String),
    #[error(
        "Target header at height {height} has output_smt_size {header_size}, but the synced output tree has \
         {leaf_count} leaves"
    )]
    FinalOutputCountMismatch {
        header_size: u64,
        leaf_count: u64,
        height: u64,
    },
    #[error("Peer kept sync waiting for most of its budget, then failed it: {0}")]
    SlowPeerFailure(String),
    #[error("Output stream ended before the tranche terminator: {0}")]
    IncompleteOutputStream(String),
    #[error("Kernel stream ended before all kernels were sent: {0}")]
    IncompleteKernelStream(String),
    #[error("Peer sent an output whose commitment is already stored unspent: {0}")]
    OutputAlreadyStored(String),
    #[error("Local output state does not match the genesis block after clean up: {0}")]
    LocalOutputStateInconsistent(String),
    #[error("Chain storage error: {0}")]
    ChainStorageError(#[from] ChainStorageError),
    #[error("Final state validation failed: {0}")]
    FinalStateValidationFailed(ValidationError),
    #[error("Join error: {0}")]
    JoinError(#[from] task::JoinError),
    #[error("A range proof verification has produced an error: {0}")]
    RangeProofError(String),
    #[error("An invalid transaction has been encountered: {0}")]
    TransactionError(#[from] TransactionError),
    #[error(
        "Merkle root did not match for {mr_tree} at height {at_height}. Expected {actual_hex} to equal {expected_hex}"
    )]
    InvalidMrRoot {
        mr_tree: String,
        at_height: u64,
        expected_hex: String,
        actual_hex: String,
    },
    #[error("Invalid MMR position {mmr_position} at height {at_height}")]
    InvalidMmrPosition { at_height: u64, mmr_position: u64 },
    #[error("RPC error: {0}")]
    RpcError(#[from] RpcError),
    #[error("The sync peer could not take an RPC session ({0}). Sync will be retried with another peer if possible.")]
    SyncPeerUnavailable(RpcError),
    #[error("RPC status: {0}")]
    RpcStatus(#[from] RpcStatus),
    #[error("Could not convert data:{0}")]
    ConversionError(String),
    #[error("MerkleMountainRangeError: {0}")]
    MerkleMountainRangeError(#[from] MerkleMountainRangeError),
    #[error("Connectivity error: {0}")]
    ConnectivityError(#[from] ConnectivityError),
    #[error("Validation error: {0}")]
    ValidationError(#[from] ValidationError),
    #[error("No sync peers")]
    NoSyncPeers,
    #[error("Sync failed for all peers: {0}")]
    FailedSyncAllPeers(String),
    #[error("Peer {peer} exceeded maximum permitted sync latency. latency: {latency:.2?}s, max: {max_latency:.2?}s")]
    MaxLatencyExceeded {
        peer: NodeId,
        latency: Duration,
        max_latency: Duration,
    },
    #[error("Peer {peer} kept sync waiting for {waited:.2?}, over its budget of {budget:.2?}")]
    PeerWaitBudgetExceeded {
        peer: NodeId,
        waited: Duration,
        budget: Duration,
    },
    #[error("All sync peers exceeded max allowed latency")]
    AllSyncPeersExceedLatency,
    #[error("FixedHash size error: {0}")]
    FixedHashSizeError(#[from] FixedHashSizeError),
    #[error("No more sync peers available: {0}")]
    NoMoreSyncPeers(String),
    #[error("Could not find peer info")]
    PeerNotFound,
    #[error("Sparse Merkle Tree error: {0}")]
    SMTError(anyhow::Error),
    #[error("ByteArrayError error: {0}")]
    ByteArrayError(String),
    #[error("FixedHash size error: {0}")]
    MrHashError(#[from] MrHashError),
    #[error("Validation error: {0}")]
    AggregatedBodyValidation(#[from] AggregatedBodyValidationError),
}

impl From<ByteArrayError> for HorizonSyncError {
    fn from(e: ByteArrayError) -> Self {
        HorizonSyncError::ByteArrayError(e.to_string())
    }
}

impl From<TryFromIntError> for HorizonSyncError {
    fn from(err: TryFromIntError) -> Self {
        HorizonSyncError::ConversionError(err.to_string())
    }
}

impl From<RangeProofError> for HorizonSyncError {
    fn from(e: RangeProofError) -> Self {
        HorizonSyncError::RangeProofError(e.to_string())
    }
}

impl HorizonSyncError {
    /// The error for a failure to connect an RPC client to a sync peer. A peer that could not take a session (see
    /// `RpcError::is_handshake_unavailable`) is skipped without a ban; any other connect error is an `RpcError`.
    pub(crate) fn from_connect_error(err: RpcError) -> Self {
        if err.is_handshake_unavailable() {
            Self::SyncPeerUnavailable(err)
        } else {
            Self::RpcError(err)
        }
    }

    /// Whether the peer answered Busy: it is rate limiting us, which is not misbehaviour
    fn is_peer_busy(&self) -> bool {
        matches!(
            self,
            HorizonSyncError::RpcError(RpcError::RequestFailed(status)) | HorizonSyncError::RpcStatus(status)
                if status.is_busy()
        )
    }

    /// Whether the peer itself refused us: it answered Busy or rejected the RPC session in the handshake
    pub fn is_peer_unavailable(&self) -> bool {
        self.is_peer_busy() || matches!(self, HorizonSyncError::SyncPeerUnavailable(err) if err.is_session_refused())
    }

    pub fn get_ban_reason(&self) -> Option<BanReason> {
        match self {
            // no ban
            HorizonSyncError::ChainStorageError(e) => e.get_ban_reason(),
            HorizonSyncError::NoSyncPeers |
            HorizonSyncError::FailedSyncAllPeers(_) |
            HorizonSyncError::AllSyncPeersExceedLatency |
            HorizonSyncError::ConnectivityError(_) |
            HorizonSyncError::NoMoreSyncPeers(_) |
            HorizonSyncError::PeerNotFound |
            HorizonSyncError::SyncPeerUnavailable(_) |
            HorizonSyncError::LocalOutputStateInconsistent(_) |
            // An honest pruned peer that pruned a spend after streaming the spent output sends a re-mined
            // commitment again
            HorizonSyncError::OutputAlreadyStored(_) |
            // An honest pruned peer cannot serve the target state if it has pruned past the target
            HorizonSyncError::FinalOutputRootMismatch(_) |
            // The leaves are fixed by the matched root, so only the header-sync peer's header can be wrong
            HorizonSyncError::FinalOutputCountMismatch { .. } |
            HorizonSyncError::JoinError(_) |
            HorizonSyncError::MrHashError(_) => None,
            _ if self.is_peer_busy() => None,

            // short ban
            err @ HorizonSyncError::MaxLatencyExceeded { .. } |
            err @ HorizonSyncError::PeerWaitBudgetExceeded { .. } |
            // A dropped connection also ends the stream without an error
            err @ HorizonSyncError::IncompleteOutputStream(_) |
            err @ HorizonSyncError::IncompleteKernelStream(_) |
            err @ HorizonSyncError::SlowPeerFailure(_) |
            err @ HorizonSyncError::RpcError { .. } |
            err @ HorizonSyncError::RpcStatus { .. } => Some(BanReason {
                reason: format!("{err}"),
                ban_duration: BanPeriod::Short,
            }),

            // long ban
            err @ HorizonSyncError::IncorrectResponse(_) |
            err @ HorizonSyncError::UnknownSpentOutput(_) |
            err @ HorizonSyncError::FinalStateValidationFailed(_) |
            err @ HorizonSyncError::RangeProofError(_) |
            err @ HorizonSyncError::InvalidMrRoot { .. } |
            err @ HorizonSyncError::SMTError(_) |
            err @ HorizonSyncError::InvalidMmrPosition { .. } |
            err @ HorizonSyncError::ConversionError(_) |
            err @ HorizonSyncError::MerkleMountainRangeError(_) |
            err @ HorizonSyncError::FixedHashSizeError(_) |
            err @ HorizonSyncError::TransactionError(_) |
            err @ HorizonSyncError::AggregatedBodyValidation(_) |
            err @ HorizonSyncError::ByteArrayError(_) => Some(BanReason {
                reason: format!("{err}"),
                ban_duration: BanPeriod::Long,
            }),

            HorizonSyncError::ValidationError(err) => ValidationError::get_ban_reason(err),
        }
    }

    /// Whether peer data caused this failure but it is not blamed, because an honest peer can cause it too
    pub fn is_unblamed_peer_failure(&self) -> bool {
        match self {
            HorizonSyncError::FinalOutputRootMismatch(_) |
            HorizonSyncError::FinalOutputCountMismatch { .. } |
            HorizonSyncError::OutputAlreadyStored(_) |
            HorizonSyncError::ChainStorageError(ChainStorageError::KeyExists { .. }) => true,
            HorizonSyncError::ChainStorageError(ChainStorageError::JellyfishMerkleTreeError(e)) => matches!(
                e.downcast_ref::<ChainStorageError>(),
                Some(ChainStorageError::KeyExists { .. })
            ),
            _ => false,
        }
    }

    /// Whether this is a fault in the local database that no peer data causes, so trying other peers cannot help
    pub fn is_local_failure(&self) -> bool {
        matches!(self, HorizonSyncError::LocalOutputStateInconsistent(_))
    }

    /// Whether a failed output sync attempt keeps the outputs committed up to its checkpoint. Those outputs are only
    /// verified once the whole set is synced, so they are kept only when the attempt timed out or lost its peer.
    pub fn keeps_synced_outputs(&self) -> bool {
        match self {
            HorizonSyncError::IncompleteOutputStream(_) |
            HorizonSyncError::IncompleteKernelStream(_) |
            HorizonSyncError::SlowPeerFailure(_) |
            HorizonSyncError::PeerWaitBudgetExceeded { .. } |
            HorizonSyncError::MaxLatencyExceeded { .. } |
            HorizonSyncError::RpcError(_) |
            HorizonSyncError::SyncPeerUnavailable(_) |
            HorizonSyncError::ConnectivityError(_) => true,
            HorizonSyncError::RpcStatus(status) => {
                status.as_status_code() == RpcStatusCode::Timeout || status.is_busy()
            },
            // Any other error, including one added later, discards the outputs and restarts from height 1
            _ => false,
        }
    }

    /// Whether an honest peer can cause this error when output sync resumed from a checkpoint, because the outputs
    /// an earlier attempt committed may not match the peer's view of the chain. A duplicate key comes from an output
    /// that state already holds, in the output tables or in the output tree.
    pub fn may_be_caused_by_resumed_state(&self) -> bool {
        match self {
            HorizonSyncError::UnknownSpentOutput(_) |
            HorizonSyncError::ChainStorageError(ChainStorageError::UnspendableInput) |
            HorizonSyncError::FinalOutputRootMismatch(_) |
            HorizonSyncError::FinalOutputCountMismatch { .. } |
            HorizonSyncError::OutputAlreadyStored(_) |
            // A resumed attempt only earns the budget of the tranches it streams
            HorizonSyncError::PeerWaitBudgetExceeded { .. } |
            HorizonSyncError::FinalStateValidationFailed(_) |
            HorizonSyncError::ChainStorageError(ChainStorageError::KeyExists { .. }) => true,
            HorizonSyncError::ChainStorageError(ChainStorageError::JellyfishMerkleTreeError(e)) => matches!(
                e.downcast_ref::<ChainStorageError>(),
                Some(ChainStorageError::KeyExists { .. })
            ),
            _ => false,
        }
    }
}

#[cfg(test)]
mod connect_error_test {
    use tari_comms::{
        PeerConnectionError,
        YamuxControlError,
        protocol::rpc::{HandshakeRejectReason, RpcError, RpcHandshakeError},
    };

    use super::*;

    /// Only faults in the local database end a sync round without trying other peers; storage errors that peer data
    /// can cause do not
    #[test]
    fn only_local_faults_end_the_round() {
        assert!(HorizonSyncError::LocalOutputStateInconsistent("reset failed".to_string()).is_local_failure());
        for err in [
            HorizonSyncError::ChainStorageError(ChainStorageError::KeyExists {
                table_name: "utxo_commitment_index",
                key: String::new(),
            }),
            HorizonSyncError::ChainStorageError(ChainStorageError::UnspendableInput),
            HorizonSyncError::FinalOutputRootMismatch(String::new()),
            HorizonSyncError::FinalOutputCountMismatch {
                header_size: 0,
                leaf_count: 0,
                height: 0,
            },
            HorizonSyncError::OutputAlreadyStored(String::new()),
        ] {
            assert!(!err.is_local_failure(), "{err}");
        }
    }

    /// Of the RPC statuses, only a timeout or a busy server keeps the outputs synced up to the checkpoint
    #[test]
    fn only_a_timed_out_or_busy_status_keeps_synced_outputs() {
        assert!(HorizonSyncError::RpcStatus(RpcStatus::timed_out("slow")).keeps_synced_outputs());
        assert!(HorizonSyncError::RpcStatus(RpcStatus::busy("later")).keeps_synced_outputs());
        for status in [
            RpcStatus::conflict("conflict"),
            RpcStatus::bad_request("bad"),
            RpcStatus::not_found("missing"),
            RpcStatus::general("general"),
        ] {
            assert!(!HorizonSyncError::RpcStatus(status).keeps_synced_outputs());
        }
    }

    /// Only the peer itself refusing is recorded as unavailable; failures that may be ours are not
    #[test]
    fn only_a_refusal_by_the_peer_is_unavailable() {
        let refused = HorizonSyncError::from_connect_error(RpcError::HandshakeError(RpcHandshakeError::Rejected(
            HandshakeRejectReason::NoServerSessionsAvailable("full"),
        )));
        assert!(refused.is_peer_unavailable());
        assert!(HorizonSyncError::RpcStatus(RpcStatus::busy("later")).is_peer_unavailable());
        for err in [
            HorizonSyncError::from_connect_error(RpcError::PeerConnectionError(
                PeerConnectionError::YamuxControlError(YamuxControlError::TooManyStreams),
            )),
            HorizonSyncError::SyncPeerUnavailable(RpcError::ClientClosed),
            // The give-up after a peer kept refusing because it still held our earlier session
            HorizonSyncError::SyncPeerUnavailable(RpcError::RequestFailed(RpcStatus::forbidden(
                "Existing sync session",
            ))),
        ] {
            assert!(!err.is_peer_unavailable(), "{err}");
            assert!(err.get_ban_reason().is_none(), "{err}");
        }
    }

    #[test]
    fn a_busy_status_is_not_banned() {
        assert!(
            HorizonSyncError::RpcStatus(RpcStatus::busy("later"))
                .get_ban_reason()
                .is_none()
        );
        assert!(
            HorizonSyncError::RpcError(RpcError::RequestFailed(RpcStatus::busy("later")))
                .get_ban_reason()
                .is_none()
        );
        assert!(
            HorizonSyncError::RpcStatus(RpcStatus::general("x"))
                .get_ban_reason()
                .is_some()
        );
    }

    /// Our own connection refusing to open the RPC substream, because too many are open on it, is not the peer's fault
    #[test]
    fn a_locally_refused_substream_is_not_banned() {
        let err = HorizonSyncError::from_connect_error(RpcError::PeerConnectionError(
            PeerConnectionError::YamuxControlError(YamuxControlError::TooManyStreams),
        ));
        assert!(err.get_ban_reason().is_none(), "{err} was banned");
    }

    /// A sync peer that cannot take a session while connecting is skipped without a ban; one that misbehaves while
    /// connecting, and any RPC error after connecting, is still banned
    #[test]
    fn only_a_busy_or_unreachable_sync_peer_escapes_the_ban() {
        let unavailable = || {
            vec![
                RpcHandshakeError::Rejected(HandshakeRejectReason::NoServerSessionsAvailable("busy")),
                RpcHandshakeError::Rejected(HandshakeRejectReason::NoClientSessionsAvailable("busy")),
                RpcHandshakeError::ServerClosedRequest,
                RpcHandshakeError::Io(std::io::ErrorKind::ConnectionReset.into()),
            ]
        };
        for err in unavailable() {
            let err = HorizonSyncError::from_connect_error(RpcError::HandshakeError(err));
            assert!(err.get_ban_reason().is_none(), "{err} was banned");
        }

        let misbehaving = vec![
            RpcError::ReplyTimeout,
            RpcError::HandshakeError(RpcHandshakeError::DecodeError(prost::DecodeError::new("bad"))),
            RpcError::HandshakeError(RpcHandshakeError::FrameTooLarge { max: 1024 }),
            RpcError::HandshakeError(RpcHandshakeError::Rejected(HandshakeRejectReason::UnsupportedVersion)),
        ];
        for err in misbehaving {
            let err = HorizonSyncError::from_connect_error(err);
            assert!(err.get_ban_reason().is_some(), "{err} was not banned");
        }

        // After connecting, the same errors are still banned
        for err in unavailable() {
            let err = HorizonSyncError::from(RpcError::HandshakeError(err));
            assert!(err.get_ban_reason().is_some(), "{err} was not banned after connecting");
        }
        assert!(
            HorizonSyncError::from(RpcError::ServerClosedRequest)
                .get_ban_reason()
                .is_some()
        );
        assert!(
            HorizonSyncError::SyncPeerUnavailable(RpcError::ClientClosed)
                .get_ban_reason()
                .is_none()
        );
    }
}
