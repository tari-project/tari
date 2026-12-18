// Copyright 2019. The Tari Project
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
use tari_common_types::{
    epoch::VnEpoch,
    types::{FixedHash, HashOutput},
};
use tari_node_components::blocks::{BlockHeaderValidationError, BlockValidationError};
use tari_transaction_components::{
    BanPeriod,
    BanReason,
    tari_proof_of_work::{DifficultyError, PowError},
    transaction_components::{OutputType, TransactionError, covenants::CovenantError},
    validation::AggregatedBodyValidationError,
};
use tari_utilities::ByteArrayError;
use thiserror::Error;

use crate::{
    chain_storage::ChainStorageError,
    proof_of_work::{cuckaroo_pow::CuckarooVerificationError, monero_rx::MergeMineError},
};

#[derive(Debug, Error)]
pub enum ValidationError {
    #[error("Serialization failed: {0}")]
    SerializationError(String),
    #[error("Block header validation failed: {0}")]
    BlockHeaderError(#[from] BlockHeaderValidationError),
    #[error("Block validation error: {0}")]
    BlockError(#[from] BlockValidationError),
    #[error("Contains kernels or inputs that are not yet spendable")]
    MaturityError,
    #[error("The block weight ({actual_weight}) is above the maximum ({max_weight})")]
    BlockTooLarge { actual_weight: u64, max_weight: u64 },
    #[error("The block body is {actual_bytes} bytes, above the maximum of {max_bytes} bytes")]
    BlockBodyTooManyBytes { actual_bytes: usize, max_bytes: usize },
    #[error("Contains {} unknown inputs", .0.len())]
    UnknownInputs(Vec<HashOutput>),
    /// Only returned for a transaction, in place of [`ValidationError::UnknownInputs`]: the `spent` inputs spend
    /// outputs that were already mined and spent, and are only valid if the outputs are created again in the mempool.
    #[error("Contains {} already spent inputs and {} unknown inputs", spent.len(), unknown.len())]
    SpentInputs {
        unknown: Vec<HashOutput>,
        spent: Vec<HashOutput>,
    },
    #[error("Contains an unknown input")]
    UnknownInput,
    #[error("The transaction is invalid: {0}")]
    TransactionError(#[from] TransactionError),
    #[error("Fatal storage error during validation: {0}")]
    FatalStorageError(String),
    /// A storage error about the stored data itself (a missing or undecodable row) rather than access to the store.
    /// Treated exactly like `FatalStorageError` everywhere except the database consistency check.
    #[error("Fatal storage error during validation: {0}")]
    StoredDataError(String),
    #[error(
        "The total expected supply plus the total accumulated (offset) excess does not equal the sum of all UTXO \
         commitments."
    )]
    InvalidAccountingBalance,
    #[error("Transaction contains already spent inputs")]
    ContainsSTxO,
    #[error("Transaction contains an output commitment that already exists")]
    ContainsDuplicateUtxoCommitment,
    #[error("Final state validation failed: The UTXO set did not balance with the expected emission at height {0}")]
    ChainBalanceValidationFailed(u64),
    #[error("The total value + fees of the block exceeds the maximum allowance on chain")]
    CoinbaseExceedsMaxLimit,
    #[error("Proof of work error: {0}")]
    ProofOfWorkError(#[from] PowError),
    #[error("Attempted to validate genesis block")]
    ValidatingGenesis,
    #[error("Duplicate or unsorted input found in block body")]
    UnsortedOrDuplicateInput,
    #[error("Duplicate or unsorted output found in block body")]
    UnsortedOrDuplicateOutput,
    #[error("Error in merge mine data:{0}")]
    MergeMineError(#[from] MergeMineError),
    #[error("Maximum transaction weight exceeded")]
    MaxTransactionWeightExceeded,
    #[error("Expected block height to be {expected}, but was {block_height}")]
    IncorrectHeight { expected: u64, block_height: u64 },
    #[error("Expected block previous hash to be {expected}, but was {block_hash}")]
    IncorrectPreviousHash { expected: String, block_hash: String },
    #[error("Bad block with hash '{hash}' and reason '{reason}' found")]
    BadBlockFound { hash: String, reason: String },
    #[error("Block at checkpoint height {height} has hash {actual}, but the checkpoint is {expected}")]
    CheckpointMismatch {
        height: u64,
        expected: FixedHash,
        actual: FixedHash,
    },
    #[error("Consensus Error: {0}")]
    ConsensusError(String),
    #[error("Duplicate kernel error: {0}")]
    DuplicateKernelError(String),
    #[error("Kernel excess already exists in the chain: {0}")]
    KernelExcessAlreadyInChain(String),
    #[error("Missing kernel error: {0}")]
    MissingKernelError(String),
    #[error("Header height mismatch error: {0}")]
    HeaderHeightMismatch(String),
    #[error("Header hash mismatch error: {0}")]
    HeaderHashMismatch(String),
    #[error("Missing output error: {0}")]
    MissingOutputError(String),
    #[error("Input spent before mined error: {0}")]
    InputSpentBeforeMined(String),
    #[error("Covenant failed to validate: {0}")]
    CovenantError(#[from] CovenantError),
    #[error("Invalid or unsupported blockchain version {version}")]
    InvalidBlockchainVersion { version: u16 },
    #[error("Contains Invalid Burn: {0}")]
    InvalidBurnError(String),
    #[error("Validator node registration signature failed verification")]
    IncorrectNumberOfTimestampsProvided { expected: u64, actual: u64 },
    #[error("Invalid difficulty: {0}")]
    DifficultyError(#[from] DifficultyError),
    #[error("Invalid Serialized Public key: {0}")]
    InvalidSerializedPublicKey(String),
    #[error("Validator node already registered: {public_key}")]
    ValidatorNodeAlreadyRegistered { public_key: String },
    #[error("Block body contains more than one validator node registration for the same validator node: {public_key}")]
    DuplicateValidatorNodeRegistration { public_key: String },
    #[error("Block body contains more than one validator node exit for the same validator node: {public_key}")]
    DuplicateValidatorNodeExit { public_key: String },
    #[error("Validator node {public_key} not registered: {details}")]
    ValidatorNodeNotRegistered { public_key: String, details: String },
    #[error(
        "Validator node exit {public_key} activation epoch {exit_activation_epoch} does not match the registered \
         activation epoch {registered_activation_epoch}"
    )]
    ValidatorNodeExitActivationEpochMismatch {
        public_key: String,
        exit_activation_epoch: VnEpoch,
        registered_activation_epoch: VnEpoch,
    },
    #[error("Validator node exits are not permitted: the maximum number of exits per epoch is zero")]
    ValidatorNodeExitNotPermitted,
    #[error("Validator registration {public_key} invalid: max epoch {max_epoch} < current epoch {current_epoch}")]
    ValidatorNodeRegistrationMaxEpoch {
        public_key: String,
        current_epoch: VnEpoch,
        max_epoch: VnEpoch,
    },
    #[error("Validator registration {public_key} invalid: min epoch {min_epoch} > current epoch {current_epoch}")]
    ValidatorNodeRegistrationMinEpoch {
        public_key: String,
        current_epoch: VnEpoch,
        min_epoch: VnEpoch,
    },
    #[error("{output_type} output rule disallows the spend: {details}")]
    OutputSpendRuleDisallow { output_type: OutputType, details: String },
    #[error("Output type '{output_type}' does not match sidechain data")]
    OutputTypeNotMatchSidechainData { output_type: OutputType, details: String },
    #[error("Validation error: {0}")]
    AggregatedBodyValidationError(#[from] AggregatedBodyValidationError),
    #[error("Cuckaroo POW error: {0}")]
    CuckarooPowError(#[from] CuckarooVerificationError),
}

// ChainStorageError has a ValidationError variant, so to prevent a cyclic dependency we use a string representation in
// for storage errors that cause validation failures.
impl From<ChainStorageError> for ValidationError {
    fn from(err: ChainStorageError) -> Self {
        if err.is_storage_access_failure() {
            Self::FatalStorageError(err.to_string())
        } else {
            Self::StoredDataError(err.to_string())
        }
    }
}

impl From<ByteArrayError> for ValidationError {
    fn from(err: ByteArrayError) -> Self {
        Self::InvalidSerializedPublicKey(err.to_string())
    }
}

impl ValidationError {
    pub fn get_ban_reason(&self) -> Option<BanReason> {
        match self {
            ValidationError::ProofOfWorkError(e) => e.get_ban_reason(),
            err @ ValidationError::SerializationError(_) |
            err @ ValidationError::BlockHeaderError(_) |
            err @ ValidationError::BlockError(_) |
            err @ ValidationError::MaturityError |
            err @ ValidationError::BlockTooLarge { .. } |
            err @ ValidationError::BlockBodyTooManyBytes { .. } |
            err @ ValidationError::UnknownInputs(_) |
            err @ ValidationError::UnknownInput |
            err @ ValidationError::TransactionError(_) |
            err @ ValidationError::InvalidAccountingBalance |
            err @ ValidationError::ContainsSTxO |
            err @ ValidationError::ContainsDuplicateUtxoCommitment |
            err @ ValidationError::ChainBalanceValidationFailed(_) |
            err @ ValidationError::ValidatingGenesis |
            err @ ValidationError::UnsortedOrDuplicateInput |
            err @ ValidationError::UnsortedOrDuplicateOutput |
            err @ ValidationError::MaxTransactionWeightExceeded |
            err @ ValidationError::IncorrectHeight { .. } |
            err @ ValidationError::IncorrectPreviousHash { .. } |
            // A sync peer whose chain contains a block we hold as bad. (Block propagation, where the peer only relays
            // a hash, maps this to `CommsInterfaceError::KnownBadBlock` instead, which is not a ban.)
            err @ ValidationError::BadBlockFound { .. } |
            err @ ValidationError::CheckpointMismatch { .. } |
            err @ ValidationError::ConsensusError(_) |
            err @ ValidationError::DuplicateKernelError(_) |
            err @ ValidationError::KernelExcessAlreadyInChain(_) |
            err @ ValidationError::CovenantError(_) |
            err @ ValidationError::InvalidBlockchainVersion { .. } |
            err @ ValidationError::InvalidBurnError(_) |
            err @ ValidationError::DifficultyError(_) |
            err @ ValidationError::CoinbaseExceedsMaxLimit |
            err @ ValidationError::InvalidSerializedPublicKey(_) |
            err @ ValidationError::ValidatorNodeAlreadyRegistered { .. } |
            err @ ValidationError::DuplicateValidatorNodeRegistration { .. } |
            err @ ValidationError::DuplicateValidatorNodeExit { .. } |
            err @ ValidationError::ValidatorNodeNotRegistered { .. } |
            err @ ValidationError::ValidatorNodeExitActivationEpochMismatch { .. } |
            err @ ValidationError::ValidatorNodeExitNotPermitted |
            err @ ValidationError::ValidatorNodeRegistrationMaxEpoch { .. } |
            err @ ValidationError::ValidatorNodeRegistrationMinEpoch { .. } |
            err @ ValidationError::OutputTypeNotMatchSidechainData { .. } |
            err @ ValidationError::AggregatedBodyValidationError(_) |
            err @ ValidationError::CuckarooPowError(_) |
            err @ ValidationError::OutputSpendRuleDisallow { .. } => Some(BanReason {
                reason: err.to_string(),
                ban_duration: BanPeriod::Long,
            }),
            ValidationError::MergeMineError(e) => e.get_ban_reason(),
            // Only returned for a transaction, which may be valid once its parents are in the mempool
            ValidationError::SpentInputs { .. } |
            ValidationError::FatalStorageError(_) |
            ValidationError::StoredDataError(_) |
            ValidationError::IncorrectNumberOfTimestampsProvided { .. } |
            ValidationError::MissingKernelError(_) |
            ValidationError::MissingOutputError(_) |
            ValidationError::InputSpentBeforeMined(_) |
            ValidationError::HeaderHashMismatch(_) |
            ValidationError::HeaderHeightMismatch(_) => None,
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::base_node::{
        comms_interface::CommsInterfaceError,
        sync::{BlockHeaderSyncError, BlockSyncError},
    };

    /// A block we hold as bad gets a sync peer whose chain contains it banned, but not a peer that only relays it
    #[test]
    fn a_bad_block_memo_hit_bans_sync_peers_but_not_relaying_peers() {
        let memo_hit = || ValidationError::BadBlockFound {
            hash: "hash".to_string(),
            reason: "reason".to_string(),
        };
        let long = Some(BanPeriod::Long);
        assert_eq!(memo_hit().get_ban_reason().map(|r| r.ban_duration), long);
        // Header sync
        assert_eq!(
            BlockHeaderSyncError::ValidationFailed(memo_hit())
                .get_ban_reason()
                .map(|r| r.ban_duration),
            long
        );
        // Block sync
        assert_eq!(
            BlockSyncError::ValidationError(memo_hit())
                .get_ban_reason()
                .map(|r| r.ban_duration),
            long
        );
        // Block propagation
        let relayed = CommsInterfaceError::KnownBadBlock {
            hash: "hash".to_string(),
            reason: "reason".to_string(),
        };
        assert!(relayed.get_ban_reason().is_none());
    }
}
