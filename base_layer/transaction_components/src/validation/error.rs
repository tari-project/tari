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
use tari_common_types::epoch::VnEpoch;
use tari_utilities::ByteArrayError;
use thiserror::Error;

use crate::{
    MicroMinotari,
    transaction_components::{KernelFeatures, OutputType, RangeProofType, TransactionError, covenants::CovenantError},
};

#[derive(Debug, Error)]
pub enum AggregatedBodyValidationError {
    #[error("Serialization failed: {0}")]
    SerializationError(String),
    #[error("Contains kernels or inputs that are not yet spendable")]
    MaturityError,
    #[error("The block weight ({actual_weight}) is above the maximum ({max_weight})")]
    BlockTooLarge { actual_weight: u64, max_weight: u64 },
    #[error("The transaction is invalid: {0}")]
    TransactionError(#[from] TransactionError),
    /// An input script failed to run, or its script signature or returned key is invalid. `height_dependent` is set
    /// if the failing input's script reads the block height, so that the outcome can depend on it.
    #[error("Input script validation failed: {error}")]
    InputScript {
        error: TransactionError,
        height_dependent: bool,
    },
    #[error(
        "The total expected supply plus the total accumulated (offset) excess does not equal the sum of all UTXO \
         commitments."
    )]
    InvalidAccountingBalance,
    #[error("Duplicate or unsorted input found in block body")]
    UnsortedOrDuplicateInput,
    #[error("Duplicate or unsorted output found in block body")]
    UnsortedOrDuplicateOutput,
    #[error("Duplicate or unsorted kernel found in block body")]
    UnsortedOrDuplicateKernel,
    #[error("Duplicate kernel excess found in body")]
    DuplicateKernelExcess,
    #[error(
        "Script exceeded maximum script size, expected less than {max_script_size} but was
    {actual_script_size}"
    )]
    TariScriptExceedsMaxSize {
        max_script_size: usize,
        actual_script_size: usize,
    },
    #[error(
        "Encrypted data exceeded maximum encrytped data size, expected less than {max_encrypted_data_size} but was \
         {actual_encrypted_data_size}"
    )]
    EncryptedDataExceedsMaxSize {
        max_encrypted_data_size: usize,
        actual_encrypted_data_size: usize,
    },
    #[error("Consensus Error: {0}")]
    ConsensusError(String),
    /// An input covenant failed. `height_dependent` is set if the failing input's covenant reads the block height, so
    /// that the outcome can depend on it.
    #[error("Covenant failed to validate: {error}")]
    Covenant {
        error: CovenantError,
        height_dependent: bool,
    },
    #[error("Contains Invalid Burn: {0}")]
    InvalidBurnError(String),
    #[error("Output type '{output_type}' is not permitted")]
    OutputTypeNotPermitted { output_type: OutputType },
    #[error("Kernel features {features:?} are not permitted in a transaction")]
    KernelFeaturesNotPermitted { features: KernelFeatures },
    #[error("Output type '{output_type}' does not permit this side-chain feature data")]
    SideChainFeatureNotPermitted { output_type: OutputType },
    #[error("Output type '{output_type}' requires side-chain feature data")]
    SideChainFeatureRequired { output_type: OutputType },
    #[error("A burn claimable on a side chain must carry the Nop or the empty script")]
    BurnScriptNotPermitted,
    #[error("Range proof type '{range_proof_type}' is not permitted")]
    RangeProofTypeNotPermitted { range_proof_type: RangeProofType },
    #[error("Output type '{output_type}' is not matched to any range proof type")]
    OutputTypeNotMatchedToRangeProofType { output_type: OutputType },
    #[error(
        "Range proof presence does not match range proof type '{range_proof_type}' (proof present: {proof_present})"
    )]
    RangeProofPresenceMismatch {
        range_proof_type: RangeProofType,
        proof_present: bool,
    },
    #[error("Validator registration has invalid minimum amount {actual}, must be at least {min}")]
    ValidatorNodeRegistrationMinDepositAmount { min: MicroMinotari, actual: MicroMinotari },
    #[error("Validator registration has invalid maturity {actual}, must be at least {min}")]
    ValidatorNodeRegistrationMinLockHeight { min: u64, actual: u64 },
    #[error("Validator registration min epoch {min_epoch} is after its max epoch {max_epoch}")]
    ValidatorNodeRegistrationEpochRange { min_epoch: VnEpoch, max_epoch: VnEpoch },
    #[error("Author signature not valid for template registration")]
    TemplateAuthorSignatureNotValid,
    #[error("Validator node registration signature failed verification")]
    InvalidValidatorNodeSignature,
    #[error("Sidechain ID knowledge proof not valid for validator node registration")]
    ValidatorNodeInvalidSidechainIdKnowledgeProof,
    #[error("Sidechain ID knowledge proof not valid for burn")]
    BurnInvalidSidechainIdKnowledgeProof,
    #[error("Covenant too large. Max size: {max_size}, Actual size: {actual_size}")]
    CovenantTooLarge { max_size: usize, actual_size: usize },
    #[error("Covenant evaluation exceeded the work limit of {limit}")]
    CovenantWorkLimitExceeded { limit: u64 },
    /// `height_dependent` is set if any input covenant reads the block height, so that the outputs it admits can
    /// depend on it.
    #[error("Covenants of {inputs} inputs need distinct outputs, but at most {matched} can be satisfied")]
    CovenantOutputsClaimedTwice {
        inputs: usize,
        matched: usize,
        height_dependent: bool,
    },
    #[error("Invalid Serialized Public key: {0}")]
    InvalidSerializedPublicKey(String),
}

impl From<ByteArrayError> for AggregatedBodyValidationError {
    fn from(err: ByteArrayError) -> Self {
        Self::InvalidSerializedPublicKey(err.to_string())
    }
}
