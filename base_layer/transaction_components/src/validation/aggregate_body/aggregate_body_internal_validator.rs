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

use std::{collections::HashSet, convert::TryInto};

use log::*;
use tari_common::configuration::Network;
use tari_common_types::types::{
    CommitmentFactory,
    CompressedCommitment,
    CompressedPublicKey,
    HashOutput,
    PrivateKey,
    RangeProofService,
    UncompressedCommitment,
    UncompressedPublicKey,
};
use tari_crypto::commitment::HomomorphicCommitmentFactory;
use tari_script::ScriptContext;
use tari_utilities::{ByteArray, hex::Hex};

use crate::{
    MicroMinotari,
    aggregated_body::AggregateBody,
    consensus::{ConsensusConstants, ConsensusManager},
    crypto_factories::CryptoFactories,
    transaction_components::{
        KernelSum,
        SideChainFeature,
        SideChainFeatureData,
        TransactionError,
        TransactionInput,
        TransactionKernel,
        TransactionOutput,
        covenants::{CovenantError, MAX_COVENANT_WORK_PER_BODY, OutputHashCache, WorkMeter, hopcroft_karp},
        transaction_output::batch_verify_range_proofs,
    },
    validation::{
        AggregatedBodyValidationError,
        helpers::{
            check_burn_claim_script,
            check_covenant_length,
            check_permitted_output_types,
            check_permitted_range_proof_types,
            check_range_proof_presence,
            check_sidechain_data_rules,
            check_tari_encrypted_data_byte_size,
            check_tari_script_byte_size,
            is_all_unique_and_sorted,
            validate_input_version,
            validate_kernel_version,
            validate_output_version,
        },
    },
};

pub const LOG_TARGET: &str = "c::val::aggregate_body_internal_consistency_validator";

#[derive(Clone)]
pub struct AggregateBodyInternalConsistencyValidator {
    bypass_range_proof_verification: bool,
    consensus_manager: ConsensusManager,
    factories: CryptoFactories,
}

impl AggregateBodyInternalConsistencyValidator {
    pub fn new(
        bypass_range_proof_verification: bool,
        consensus_manager: ConsensusManager,
        factories: CryptoFactories,
    ) -> Self {
        Self {
            bypass_range_proof_verification,
            consensus_manager,
            factories,
        }
    }

    /// Validate this transaction by checking the following:
    /// 1. The sum of inputs, outputs and fees equal the (public excess value + offset)
    /// 1. The signature signs the canonical message with the private excess
    /// 1. Range proofs of the outputs are valid
    ///
    /// This function does NOT check that inputs come from the UTXO set
    /// The reward is the total amount of MicroTari rewarded for this block (block reward + total fees), this should be
    /// 0 for a transaction
    pub fn validate(
        &self,
        body: &AggregateBody,
        tx_offset: &PrivateKey,
        script_offset: &PrivateKey,
        total_reward: Option<MicroMinotari>,
        prev_header: Option<HashOutput>,
        height: u64,
    ) -> Result<(), AggregatedBodyValidationError> {
        let total_reward = total_reward.unwrap_or(MicroMinotari::zero());

        let constants = self.consensus_manager.consensus_constants(height);

        // Structural checks first. Most checks below this point cost at least one signature
        // verification per kernel or output (covenant evaluation does no crypto and is bounded by
        // its own work limit), so the bound on how many of those there can be has to
        // be applied before any of it runs - otherwise a peer can spend a single oversized
        // `submit_transaction` to buy an unbounded amount of our CPU for a body we were always
        // going to reject. Neither of these does any crypto.
        check_weight(body, height, constants)?;
        check_sorting_and_duplicates(body)?;

        // old internal validator
        verify_kernel_signatures(body)?;

        validate_versions(body, constants)?;

        let network = self.consensus_manager.network().as_network();
        for output in body.outputs() {
            validate_individual_output(output, constants, network)?;
        }
        // Every spent output had its script size checked when it was created, so this only rejects inputs that can
        // never be valid. It runs before any input script is executed, to bound the cost of executing them.
        check_input_script_sizes(body.inputs(), constants.max_script_byte_size())?;

        // Check that inputs are allowed to be spent
        check_maturity(height, body.inputs())?;
        check_kernel_lock_height(height, body.kernels())?;
        // Covenants need no crypto and their evaluation cost is bounded, so they run before the kernel sum, range
        // proofs and scripts.
        validate_covenants(body, height)?;

        let total_offset =
            CompressedCommitment::from_commitment(self.factories.commitment.commit_value(tx_offset, total_reward.0));
        validate_kernel_sum(body, total_offset, &self.factories.commitment)?;

        if !self.bypass_range_proof_verification {
            validate_range_proofs(body, &self.factories.range_proof)?;
        }

        let script_offset_g = CompressedPublicKey::from_secret_key(script_offset);
        validate_script_and_script_offset(body, script_offset_g, &self.factories.commitment, prev_header, height)?;

        check_total_burned(body)?;

        Ok(())
    }
}

fn check_template_registration_utxo(sidechain_feature: &SideChainFeature) -> Result<(), AggregatedBodyValidationError> {
    if let Some(template_reg) = sidechain_feature.code_template_registration() {
        let message =
            template_reg.create_signature_message(template_reg.author_signature.get_compressed_public_nonce());
        let signature = template_reg
            .author_signature
            .to_schnorr_signature()
            .map_err(|_| AggregatedBodyValidationError::TemplateAuthorSignatureNotValid)?;
        let author_public_key = template_reg
            .author_public_key
            .to_public_key()
            .map_err(|_| AggregatedBodyValidationError::TemplateAuthorSignatureNotValid)?;

        if !signature.verify_raw_uniform(&author_public_key, &message) {
            return Err(AggregatedBodyValidationError::TemplateAuthorSignatureNotValid);
        }
    }
    Ok(())
}

/// Validates a single output in isolation. `network` is the network the output is being validated for; validator node
/// registration and exit signatures are bound to it.
pub fn validate_individual_output(
    output: &TransactionOutput,
    consensus_constants: &ConsensusConstants,
    network: Network,
) -> Result<(), AggregatedBodyValidationError> {
    check_permitted_output_types(consensus_constants, output)?;
    AggregateBody::check_output_coinbase_extra(
        output,
        consensus_constants.coinbase_output_features_extra_max_length(),
    )?;
    check_script_size(output, consensus_constants.max_script_byte_size())?;
    check_encrypted_data_byte_size(output, consensus_constants.max_extra_encrypted_data_byte_size())?;
    check_covenant_length(&output.covenant, consensus_constants.max_covenant_length())?;
    check_permitted_range_proof_types(consensus_constants, output)?;
    check_range_proof_presence(output)?;
    check_sidechain_data_rules(output)?;
    check_burn_claim_script(output)?;
    output.verify_metadata_signature()?;
    check_sidechain_features(consensus_constants, output, network)?;

    Ok(())
}

/// Verify the signatures in all kernels contained in this aggregate body. Clients must provide an offset that
/// will be added to the public key used in the signature verification.
fn verify_kernel_signatures(body: &AggregateBody) -> Result<(), AggregatedBodyValidationError> {
    trace!(target: LOG_TARGET, "Checking kernel signatures",);
    for kernel in body.kernels() {
        kernel.verify_signature().map_err(|e| {
            warn!(target: LOG_TARGET, "Kernel ({kernel}) signature failed {e:?}.");
            e
        })?;
    }
    Ok(())
}

/// Verify that the TariScript is not larger than the max size
fn check_script_size(output: &TransactionOutput, max_script_size: usize) -> Result<(), AggregatedBodyValidationError> {
    check_tari_script_byte_size(output.script(), max_script_size).map_err(|e| {
        warn!(
            target: LOG_TARGET,
            "output ({output}) script size exceeded max size {e:?}."
        );
        e
    })
}

/// Verify that no input's TariScript is larger than the max size
fn check_input_script_sizes(
    inputs: &[TransactionInput],
    max_script_size: usize,
) -> Result<(), AggregatedBodyValidationError> {
    for input in inputs {
        check_tari_script_byte_size(input.script()?, max_script_size).map_err(|e| {
            warn!(
                target: LOG_TARGET,
                "input ({input}) script size exceeded max size {e:?}."
            );
            e
        })?;
    }
    Ok(())
}

/// Verify that the TariScript is not larger than the max size
fn check_encrypted_data_byte_size(
    output: &TransactionOutput,
    max_encrypted_data_size: usize,
) -> Result<(), AggregatedBodyValidationError> {
    check_tari_encrypted_data_byte_size(output.encrypted_data(), max_encrypted_data_size).map_err(|e| {
        warn!(
            target: LOG_TARGET,
            "output ({output}) script size exceeded max size {e:?}."
        );
        e
    })
}

/// This function checks for duplicate inputs and outputs. There should be no duplicate inputs or outputs in a
/// aggregated body
fn check_sorting_and_duplicates(body: &AggregateBody) -> Result<(), AggregatedBodyValidationError> {
    if !is_all_unique_and_sorted(body.inputs()) {
        return Err(AggregatedBodyValidationError::UnsortedOrDuplicateInput);
    }

    if !is_all_unique_and_sorted(body.outputs()) {
        return Err(AggregatedBodyValidationError::UnsortedOrDuplicateOutput);
    }

    if !is_all_unique_and_sorted(body.kernels()) {
        return Err(AggregatedBodyValidationError::UnsortedOrDuplicateKernel);
    }

    // Kernels are ordered by signature only, so the sort check above does not catch a repeated excess.
    let mut excesses = HashSet::new();
    for kernel in body.kernels() {
        if !excesses.insert(kernel.excess.as_bytes()) {
            return Err(AggregatedBodyValidationError::DuplicateKernelExcess);
        }
    }

    Ok(())
}

/// Confirm that the (sum of the outputs) - (sum of inputs) = Kernel excess
///
/// The offset_and_reward commitment includes the offset & the total coinbase reward (block reward + fees for
/// block balances, or zero for transaction balances)
// Ristretto point/scalar arithmetic, not integer arithmetic: these operators cannot overflow.
#[allow(clippy::arithmetic_side_effects)]
fn validate_kernel_sum(
    body: &AggregateBody,
    offset_and_reward: CompressedCommitment,
    factory: &CommitmentFactory,
) -> Result<(), AggregatedBodyValidationError> {
    trace!(target: LOG_TARGET, "Checking kernel total");
    let KernelSum { sum: excess, fees } = sum_kernels(body, offset_and_reward)?;
    let sum_io = sum_commitments(body)?;
    trace!(target: LOG_TARGET, "Total outputs - inputs:{}", sum_io.to_hex());
    let fees = factory.commit_value(&PrivateKey::default(), fees.into());
    trace!(
        target: LOG_TARGET,
        "Comparing sum.  excess:{} == sum {} + fees {}",
        excess.to_hex(),
        sum_io.to_hex(),
        fees.to_hex()
    );
    if excess.to_commitment()? != &sum_io.to_commitment()? + &fees {
        return Err(AggregatedBodyValidationError::InvalidAccountingBalance);
    }

    Ok(())
}
/// Calculate the sum of the kernels, taking into account the provided offset, and their constituent fees
// Ristretto point/scalar arithmetic, not integer arithmetic: these operators cannot overflow.
#[allow(clippy::arithmetic_side_effects)]
fn sum_kernels(
    body: &AggregateBody,
    offset_with_fee: CompressedCommitment,
) -> Result<KernelSum, AggregatedBodyValidationError> {
    // Sum all kernel excesses and fees
    let mut kernel_sum = KernelSum {
        fees: MicroMinotari(0),
        sum: offset_with_fee,
    };
    for kernel in body.kernels() {
        kernel_sum.fees = kernel_sum
            .fees
            .checked_add(kernel.fee)
            .ok_or(AggregatedBodyValidationError::InvalidAccountingBalance)?;
        kernel_sum.sum =
            CompressedCommitment::from_commitment(&kernel_sum.sum.to_commitment()? + &kernel.excess.to_commitment()?);
    }
    Ok(kernel_sum)
}

/// Calculate the sum of the outputs - inputs
// Ristretto point/scalar arithmetic, not integer arithmetic: these operators cannot overflow.
#[allow(clippy::arithmetic_side_effects)]
fn sum_commitments(body: &AggregateBody) -> Result<CompressedCommitment, AggregatedBodyValidationError> {
    let mut sum_inputs = UncompressedCommitment::default();
    for inputs in body.inputs() {
        sum_inputs = &sum_inputs + &inputs.commitment()?.to_commitment()?;
    }
    let mut sum_outputs = UncompressedCommitment::default();
    for outputs in body.outputs() {
        sum_outputs = &sum_outputs + &outputs.commitment.to_commitment()?;
    }

    Ok(CompressedCommitment::from_commitment(&sum_outputs - &sum_inputs))
}

fn validate_range_proofs(
    body: &AggregateBody,
    range_proof_service: &RangeProofService,
) -> Result<(), TransactionError> {
    trace!(target: LOG_TARGET, "Checking range proofs");
    let outputs = body.outputs().iter().collect::<Vec<_>>();
    batch_verify_range_proofs(range_proof_service, &outputs)?;
    Ok(())
}

/// this will validate the script and script offset of the aggregate body.
// Ristretto point/scalar arithmetic, not integer arithmetic: these operators cannot overflow.
#[allow(clippy::arithmetic_side_effects)]
fn validate_script_and_script_offset(
    body: &AggregateBody,
    script_offset: CompressedPublicKey,
    factory: &CommitmentFactory,
    prev_header: Option<HashOutput>,
    height: u64,
) -> Result<(), AggregatedBodyValidationError> {
    trace!(target: LOG_TARGET, "Checking script and script offset");
    // lets count up the input script public keys
    let mut input_keys = UncompressedPublicKey::default();
    let prev_hash: [u8; 32] = prev_header.unwrap_or_default().as_slice().try_into().unwrap_or([0; 32]);
    for input in body.inputs() {
        let height_dependent = input.script().is_ok_and(|s| s.is_context_sensitive());
        let context = ScriptContext::new(height, &prev_hash, input.commitment()?);
        let key = input
            .run_and_verify_script(factory, Some(context))
            .and_then(|key| Ok(key.to_public_key()?))
            .map_err(|error| AggregatedBodyValidationError::InputScript {
                error,
                height_dependent,
            })?;
        input_keys = input_keys + key;
    }

    // Now lets gather the output public keys and hashes.
    let mut output_keys = UncompressedPublicKey::default();
    for output in body.outputs() {
        // We should not count the coinbase tx here
        if !output.is_coinbase() {
            output_keys = output_keys + output.sender_offset_public_key.to_public_key()?;
        }
    }
    let lhs = input_keys - output_keys;
    if lhs != script_offset.to_public_key()? {
        return Err(AggregatedBodyValidationError::TransactionError(
            TransactionError::ScriptOffset,
        ));
    }
    Ok(())
}

/// Runs the input scripts that read the block height (see `TariScript::is_context_sensitive`) for the block at `height`
/// on top of `prev_hash`, and returns the keys they return, in input order. Script signatures are not checked.
pub fn run_height_reading_scripts(
    body: &AggregateBody,
    height: u64,
    prev_hash: &HashOutput,
) -> Result<Vec<CompressedPublicKey>, TransactionError> {
    let prev_hash: [u8; 32] = prev_hash.as_slice().try_into().unwrap_or([0; 32]);
    let mut keys = Vec::new();
    for input in body.inputs() {
        if input.script()?.is_context_sensitive() {
            let context = ScriptContext::new(height, &prev_hash, input.commitment()?);
            keys.push(input.run_script(Some(context))?);
        }
    }
    Ok(keys)
}

/// Evaluates the input covenants of `body` for the block at `height`, within [`MAX_COVENANT_WORK_PER_BODY`]
pub fn validate_covenants(body: &AggregateBody, height: u64) -> Result<(), AggregatedBodyValidationError> {
    validate_covenants_with_limit(body, height, MAX_COVENANT_WORK_PER_BODY)
}

/// Evaluates the covenant of every input against the body's outputs, with at most `limit` work units in total. Each
/// output may satisfy the covenant of at most one input: the body is valid only if every input with a non-empty
/// covenant can be assigned a distinct output that its covenant admits.
pub(crate) fn validate_covenants_with_limit(
    body: &AggregateBody,
    height: u64,
    limit: u64,
) -> Result<(), AggregatedBodyValidationError> {
    let outputs = body.outputs();
    let mut meter = WorkMeter::new(limit);
    let hashes = OutputHashCache::new(outputs.len());
    let mut demands = Vec::new();
    for input in body.inputs() {
        let covenant = input.covenant()?;
        if covenant.is_empty() {
            continue;
        }
        match covenant.matching_outputs(height, input, outputs, &mut meter, Some(&hashes)) {
            Ok(matching) => demands.push(matching),
            Err(CovenantError::WorkLimitExceeded) => {
                return Err(AggregatedBodyValidationError::CovenantWorkLimitExceeded { limit });
            },
            Err(error) => {
                return Err(AggregatedBodyValidationError::Covenant {
                    error,
                    height_dependent: covenant.reads_block_height(),
                });
            },
        }
    }
    // Every input with a non-empty covenant needs an output at any height, so this does not depend on the height
    if demands.len() > outputs.len() {
        return Err(AggregatedBodyValidationError::CovenantOutputsClaimedTwice {
            inputs: demands.len(),
            matched: outputs.len(),
            height_dependent: false,
        });
    }

    // Fast path: each input claims the lowest indexed free output it admits
    let mut claimed = vec![false; outputs.len()];
    let mut greedy_matched = true;
    for demand in &demands {
        let free = demand
            .iter()
            .map(|&index| index as usize)
            .find(|&index| claimed.get(index) == Some(&false));
        match free.and_then(|index| claimed.get_mut(index)) {
            Some(is_claimed) => *is_claimed = true,
            None => {
                greedy_matched = false;
                break;
            },
        }
    }
    if greedy_matched {
        return Ok(());
    }

    let matched = hopcroft_karp(&demands, outputs.len());
    if matched < demands.len() {
        let height_dependent = body
            .inputs()
            .iter()
            .any(|input| input.covenant().is_ok_and(|covenant| covenant.reads_block_height()));
        return Err(AggregatedBodyValidationError::CovenantOutputsClaimedTwice {
            inputs: demands.len(),
            matched,
            height_dependent,
        });
    }
    Ok(())
}

fn check_weight(
    body: &AggregateBody,
    height: u64,
    consensus_constants: &ConsensusConstants,
) -> Result<(), AggregatedBodyValidationError> {
    let block_weight = body
        .calculate_weight(consensus_constants.transaction_weight_params())
        .map_err(|e| {
            AggregatedBodyValidationError::SerializationError(format!("Unable to calculate body weight: {e}"))
        })?;
    let max_weight = consensus_constants.max_block_transaction_weight();
    if block_weight <= max_weight {
        trace!(
            target: LOG_TARGET,
            "Aggregated body at height #{} : {}; weight {} is valid.",
            height,
            body.to_counts_string(),
            block_weight,
        );

        Ok(())
    } else {
        Err(AggregatedBodyValidationError::BlockTooLarge {
            actual_weight: block_weight,
            max_weight,
        })
    }
}

/// Checks that all transactions (given by their kernels) are spendable at the given height
fn check_kernel_lock_height(height: u64, kernels: &[TransactionKernel]) -> Result<(), AggregatedBodyValidationError> {
    if kernels.iter().any(|k| k.lock_height > height) {
        return Err(AggregatedBodyValidationError::MaturityError);
    }
    Ok(())
}

/// Checks that all inputs have matured at the given height
fn check_maturity(height: u64, inputs: &[TransactionInput]) -> Result<(), TransactionError> {
    for input in inputs {
        if !input.is_mature_at(height)? {
            debug!(
                target: LOG_TARGET,
                "Input found that has not yet matured to spending height: {input}"
            );
            return Err(TransactionError::InputMaturity);
        }
    }
    Ok(())
}

/// This function checks the total burned sum in the header ensuring that every burned output is counted in the total
/// sum.
#[allow(clippy::mutable_key_type)]
fn check_total_burned(body: &AggregateBody) -> Result<(), AggregatedBodyValidationError> {
    let mut burned_outputs = HashSet::new();
    for output in body.outputs() {
        if output.is_burned() {
            // we dont care about duplicate commitments are they should have already been checked
            burned_outputs.insert(output.commitment.clone());
        }
    }
    for kernel in body.kernels() {
        if !kernel.is_burned() && kernel.burn_commitment.is_some() {
            return Err(AggregatedBodyValidationError::InvalidBurnError(
                "Non-burn kernel must not have a burn commitment".to_string(),
            ));
        }
        if kernel.is_burned() && !burned_outputs.remove(kernel.get_burn_commitment()?) {
            return Err(AggregatedBodyValidationError::InvalidBurnError(
                "Burned kernel does not match burned output".to_string(),
            ));
        }
    }

    if !burned_outputs.is_empty() {
        return Err(AggregatedBodyValidationError::InvalidBurnError(
            "Burned output has no matching burned kernel".to_string(),
        ));
    }
    Ok(())
}

fn check_sidechain_features(
    constants: &ConsensusConstants,
    output: &TransactionOutput,
    network: Network,
) -> Result<(), AggregatedBodyValidationError> {
    let Some(sidechain_feature) = output.features.sidechain_feature.as_ref() else {
        return Ok(());
    };
    check_sidechain_id_proof_of_knowledge(sidechain_feature, network)?;
    check_validator_node_registration_utxo(constants, output, sidechain_feature, network)?;
    check_template_registration_utxo(sidechain_feature)?;
    check_validator_node_exit_utxo(sidechain_feature, network)?;

    Ok(())
}
fn check_sidechain_id_proof_of_knowledge(
    sidechain_feature: &SideChainFeature,
    network: Network,
) -> Result<(), AggregatedBodyValidationError> {
    if !sidechain_feature.is_sidechain_id_valid(network.as_byte()) {
        // Burns keep the legacy proof, which every version accepts, so the mempool bans for a burn's failed proof
        if matches!(sidechain_feature.data, SideChainFeatureData::ConfidentialOutput(_)) {
            return Err(AggregatedBodyValidationError::BurnInvalidSidechainIdKnowledgeProof);
        }
        return Err(AggregatedBodyValidationError::ValidatorNodeInvalidSidechainIdKnowledgeProof);
    }

    Ok(())
}

fn check_validator_node_registration_utxo(
    consensus_constants: &ConsensusConstants,
    utxo: &TransactionOutput,
    sidechain_feature: &SideChainFeature,
    network: Network,
) -> Result<(), AggregatedBodyValidationError> {
    let Some(reg) = sidechain_feature.validator_node_registration() else {
        return Ok(());
    };

    if utxo.minimum_value_promise < consensus_constants.validator_node_registration_min_deposit_amount() {
        return Err(
            AggregatedBodyValidationError::ValidatorNodeRegistrationMinDepositAmount {
                min: consensus_constants.validator_node_registration_min_deposit_amount(),
                actual: utxo.minimum_value_promise,
            },
        );
    }
    if utxo.features.maturity < consensus_constants.validator_node_registration_min_lock_height() {
        return Err(AggregatedBodyValidationError::ValidatorNodeRegistrationMinLockHeight {
            min: consensus_constants.validator_node_registration_min_lock_height(),
            actual: utxo.features.maturity,
        });
    }
    if reg.min_epoch() > reg.max_epoch() {
        return Err(AggregatedBodyValidationError::ValidatorNodeRegistrationEpochRange {
            min_epoch: reg.min_epoch(),
            max_epoch: reg.max_epoch(),
        });
    }

    if !reg.is_valid_signature_for(
        network.as_byte(),
        sidechain_feature.sidechain_id.as_ref().map(|id| id.public_key()),
    ) {
        return Err(AggregatedBodyValidationError::InvalidValidatorNodeSignature);
    }

    Ok(())
}

fn check_validator_node_exit_utxo(
    sidechain_feature: &SideChainFeature,
    network: Network,
) -> Result<(), AggregatedBodyValidationError> {
    let Some(exit) = sidechain_feature.validator_node_exit() else {
        return Ok(());
    };

    if !exit.is_valid_signature_for(
        network.as_byte(),
        sidechain_feature.sidechain_id.as_ref().map(|id| id.public_key()),
    ) {
        return Err(AggregatedBodyValidationError::InvalidValidatorNodeSignature);
    }

    Ok(())
}

fn validate_versions(
    body: &AggregateBody,
    consensus_constants: &ConsensusConstants,
) -> Result<(), AggregatedBodyValidationError> {
    // validate input version
    for input in body.inputs() {
        validate_input_version(consensus_constants, input)?;
    }

    // validate output version and output features version
    for output in body.outputs() {
        validate_output_version(consensus_constants, output)?;
    }

    // validate kernel version
    for kernel in body.kernels() {
        validate_kernel_version(consensus_constants, kernel)?;
    }

    Ok(())
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use std::iter;

    use rand::seq::SliceRandom;
    use tari_common::configuration::Network;
    use tari_common_types::types::RANGE_PROOF_AGGREGATION_FACTOR;
    use tari_crypto::keys::SecretKey;
    use tari_script::script;

    use super::*;
    use crate::{
        key_manager::KeyManager,
        test_helpers,
        transaction_components::{KernelFeatures, OutputFeatures, TransactionInputVersion, covenants::Covenant},
    };
    mod check_lock_height {
        use super::*;

        #[test]
        fn it_checks_the_kernel_timelock() {
            let mut kernel = test_helpers::create_test_kernel(0.into(), 0, KernelFeatures::empty());
            kernel.lock_height = 2;
            assert!(matches!(
                check_kernel_lock_height(1, &[kernel.clone()]),
                Err(AggregatedBodyValidationError::MaturityError)
            ));

            check_kernel_lock_height(2, &[kernel.clone()]).unwrap();
            check_kernel_lock_height(3, &[kernel]).unwrap();
        }
    }

    mod check_maturity {
        use super::*;

        #[test]
        fn it_checks_the_input_maturity() {
            let input = TransactionInput::new_with_output_data(
                TransactionInputVersion::get_current_version(),
                OutputFeatures {
                    maturity: 5,
                    ..Default::default()
                },
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                MicroMinotari::zero(),
            );

            assert!(matches!(
                check_maturity(1, std::slice::from_ref(&input)),
                Err(TransactionError::InputMaturity)
            ));

            assert!(matches!(
                check_maturity(4, std::slice::from_ref(&input)),
                Err(TransactionError::InputMaturity)
            ));

            check_maturity(5, std::slice::from_ref(&input)).unwrap();
            check_maturity(6, &[input]).unwrap();
        }
    }

    #[test]
    fn check_burned_succeeds_for_valid_outputs() {
        let mut kernel1 = test_helpers::create_test_kernel(0.into(), 0, KernelFeatures::create_burn());
        let mut kernel2 = test_helpers::create_test_kernel(0.into(), 0, KernelFeatures::create_burn());

        let key_manager = KeyManager::new_random().unwrap();
        let (output1, _, _) = test_helpers::create_utxo(
            100.into(),
            &key_manager,
            &OutputFeatures::create_burn_output(),
            &script!(Nop).unwrap(),
            &Covenant::default(),
            0.into(),
        );
        let (output2, _, _) = test_helpers::create_utxo(
            101.into(),
            &key_manager,
            &OutputFeatures::create_burn_output(),
            &script!(Nop).unwrap(),
            &Covenant::default(),
            0.into(),
        );
        let (output3, _, _) = test_helpers::create_utxo(
            102.into(),
            &key_manager,
            &OutputFeatures::create_burn_output(),
            &script!(Nop).unwrap(),
            &Covenant::default(),
            0.into(),
        );

        kernel1.burn_commitment = Some(output1.commitment.clone());
        kernel2.burn_commitment = Some(output2.commitment.clone());
        let kernel3 = kernel1.clone();

        let mut body = AggregateBody::new_unsorted(Vec::new(), vec![output1.clone(), output2.clone()], vec![
            kernel1.clone(),
            kernel2.clone(),
        ]);
        assert!(check_total_burned(&body).is_ok());
        // lets add an extra kernel
        body.add_kernels([kernel3]);
        assert!(check_total_burned(&body).is_err());
        // lets add a kernel commitment mismatch
        body.add_outputs(vec![output3.clone()]);
        assert!(check_total_burned(&body).is_err());
        // Lets try one with a commitment with no kernel
        let body2 = AggregateBody::new_unsorted(Vec::new(), vec![output1, output2, output3], vec![kernel1, kernel2]);
        assert!(check_total_burned(&body2).is_err());
    }

    #[test]
    fn check_burned_rejects_burn_commitment_on_non_burn_kernel() {
        let key_manager = KeyManager::new_random().unwrap();
        let (output, _, _) = test_helpers::create_utxo(
            100.into(),
            &key_manager,
            &OutputFeatures::default(),
            &script!(Nop).unwrap(),
            &Covenant::default(),
            0.into(),
        );
        let mut kernel = test_helpers::create_test_kernel(0.into(), 0, KernelFeatures::empty());
        kernel.burn_commitment = Some(output.commitment.clone());

        let body = AggregateBody::new_unsorted(Vec::new(), vec![output], vec![kernel]);
        assert!(matches!(
            check_total_burned(&body),
            Err(AggregatedBodyValidationError::InvalidBurnError(_))
        ));
    }

    /// `is_all_unique_and_sorted` is what makes an output commitment unique within a body: `Ord for
    /// TransactionOutput` compares nothing but the commitment, so two outputs sharing a commitment compare `Equal`
    /// and the check rejects them no matter what the rest of the output looks like. The same holds for inputs, which
    /// are ordered on the hash of the output they spend.
    mod duplicate_commitments {
        use tari_script::{ExecutionStack, StackItem};

        use super::*;
        use crate::transaction_components::SpentOutput;

        fn utxo(key_manager: &KeyManager) -> TransactionOutput {
            let (output, _, _) = test_helpers::create_utxo(
                100.into(),
                key_manager,
                &OutputFeatures::default(),
                &script!(Nop).unwrap(),
                &Covenant::default(),
                0.into(),
            );
            output
        }

        fn input_spending(output: &TransactionOutput, input_data: ExecutionStack) -> TransactionInput {
            TransactionInput::new_current_version(
                SpentOutput::create_from_output(output.clone()),
                input_data,
                Default::default(),
            )
        }

        #[test]
        fn it_accepts_distinct_output_commitments() {
            let key_manager = KeyManager::new_random().unwrap();
            let mut outputs = vec![utxo(&key_manager), utxo(&key_manager), utxo(&key_manager)];
            outputs.sort();
            let body = AggregateBody::new_sorted_unchecked(Vec::new(), outputs, Vec::new());
            check_sorting_and_duplicates(&body).unwrap();
        }

        #[test]
        fn it_rejects_two_identical_outputs() {
            let key_manager = KeyManager::new_random().unwrap();
            let output = utxo(&key_manager);
            let body = AggregateBody::new_sorted_unchecked(Vec::new(), vec![output.clone(), output], Vec::new());
            assert!(matches!(
                check_sorting_and_duplicates(&body),
                Err(AggregatedBodyValidationError::UnsortedOrDuplicateOutput)
            ));
        }

        #[test]
        fn it_rejects_two_outputs_sharing_a_commitment() {
            let key_manager = KeyManager::new_random().unwrap();
            let output = utxo(&key_manager);
            // Same commitment, different canonical hash. A duplicate check keyed on the output hash would wave this
            // pair through; only the commitment ordering catches it. The commitment is what the UTXO set is keyed on,
            // so letting both into a block would put two entries under one key.
            let mut twin = output.clone();
            twin.script = script!(Nop Nop).unwrap();
            assert_eq!(output.commitment, twin.commitment);
            assert_ne!(output.hash(), twin.hash());

            let body = AggregateBody::new_sorted_unchecked(Vec::new(), vec![output.clone(), twin.clone()], Vec::new());
            assert!(matches!(
                check_sorting_and_duplicates(&body),
                Err(AggregatedBodyValidationError::UnsortedOrDuplicateOutput)
            ));

            // The order the two are presented in must not matter.
            let body = AggregateBody::new_sorted_unchecked(Vec::new(), vec![twin, output], Vec::new());
            assert!(matches!(
                check_sorting_and_duplicates(&body),
                Err(AggregatedBodyValidationError::UnsortedOrDuplicateOutput)
            ));
        }

        #[test]
        fn it_rejects_a_duplicate_commitment_hidden_among_distinct_outputs() {
            let key_manager = KeyManager::new_random().unwrap();
            let mut outputs = vec![utxo(&key_manager), utxo(&key_manager), utxo(&key_manager)];
            outputs.sort();
            // Re-insert the middle output next to itself so the body stays sorted; only the duplicate breaks it.
            outputs.insert(1, outputs[1].clone());
            let body = AggregateBody::new_sorted_unchecked(Vec::new(), outputs, Vec::new());
            assert!(matches!(
                check_sorting_and_duplicates(&body),
                Err(AggregatedBodyValidationError::UnsortedOrDuplicateOutput)
            ));
        }

        #[test]
        fn it_rejects_two_inputs_spending_the_same_output() {
            let key_manager = KeyManager::new_random().unwrap();
            let output = utxo(&key_manager);
            let input = input_spending(&output, ExecutionStack::default());
            // A competing double spend differs only in its witness, which `canonical_hash` distinguishes but `Ord`
            // deliberately does not.
            let twin = input_spending(&output, ExecutionStack::new(vec![StackItem::Number(1)]));
            assert_eq!(input.output_hash(), twin.output_hash());
            assert_ne!(input.canonical_hash(), twin.canonical_hash());

            let body = AggregateBody::new_sorted_unchecked(vec![input, twin], Vec::new(), Vec::new());
            assert!(matches!(
                check_sorting_and_duplicates(&body),
                Err(AggregatedBodyValidationError::UnsortedOrDuplicateInput)
            ));
        }
    }

    mod covenants {
        use super::*;
        use crate::covenant;

        pub(super) fn input_with_covenant(covenant: Covenant) -> TransactionInput {
            TransactionInput::new_with_output_data(
                TransactionInputVersion::get_current_version(),
                OutputFeatures::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                covenant,
                Default::default(),
                Default::default(),
                Default::default(),
                MicroMinotari::zero(),
            )
        }

        pub(super) fn outputs(n: usize, key_manager: &KeyManager) -> Vec<TransactionOutput> {
            let mut outputs = Vec::new();
            for _ in 0..n {
                let (output, _, _) = test_helpers::create_utxo(
                    100.into(),
                    key_manager,
                    &OutputFeatures::default(),
                    &script!(Nop).unwrap(),
                    &Covenant::default(),
                    0.into(),
                );
                outputs.push(output);
            }
            outputs
        }

        #[test]
        #[allow(clippy::arithmetic_side_effects)]
        fn covenant_evaluation_respects_work_limit() {
            let key_manager = KeyManager::new_random().unwrap();
            let n = 10;
            let mut outputs = outputs(n, &key_manager);
            outputs[3].features.maturity = 42;
            let covenant = covenant!(or(
                field_eq(@field::features_maturity, @uint(42),),
                field_eq(@field::features_maturity, @uint(7))
            ))
            .unwrap();
            let body = AggregateBody::new_sorted_unchecked(
                vec![input_with_covenant(covenant.clone())],
                outputs.clone(),
                Vec::new(),
            );

            // 7 tokens, the initial set of n, 3 filters, 2n for `or` and n for each `field_eq`
            let exact_cost = 7 + n as u64 + 3 + 2 * n as u64 + 2 * n as u64;
            validate_covenants_with_limit(&body, 0, exact_cost).unwrap();
            let err = validate_covenants_with_limit(&body, 0, exact_cost - 1).unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::CovenantWorkLimitExceeded { limit } if limit == exact_cost - 1),
                "{err}"
            );

            // The public path uses MAX_COVENANT_WORK_PER_BODY
            const { assert!(MAX_COVENANT_WORK_PER_BODY == 250_000) };
            validate_covenants(&body, 0).unwrap();
            let inputs_over_limit = usize::try_from(MAX_COVENANT_WORK_PER_BODY / exact_cost + 1).unwrap();
            let body = AggregateBody::new_sorted_unchecked(
                vec![input_with_covenant(covenant); inputs_over_limit],
                outputs,
                Vec::new(),
            );
            let err = validate_covenants(&body, 0).unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::CovenantWorkLimitExceeded { limit } if limit == MAX_COVENANT_WORK_PER_BODY),
                "{err}"
            );
        }

        fn admits_one(output: &TransactionOutput) -> TransactionInput {
            input_with_covenant(covenant!(output_hash_eq(@hash(output.hash()))).unwrap())
        }

        fn admits_either(a: &TransactionOutput, b: &TransactionOutput) -> TransactionInput {
            input_with_covenant(
                covenant!(or(output_hash_eq(@hash(a.hash()),), output_hash_eq(@hash(b.hash())))).unwrap(),
            )
        }

        fn check(
            inputs: Vec<TransactionInput>,
            outputs: Vec<TransactionOutput>,
        ) -> Result<(), AggregatedBodyValidationError> {
            validate_covenants(&AggregateBody::new_sorted_unchecked(inputs, outputs, Vec::new()), 0)
        }

        #[test]
        fn covenant_outputs_are_claimed_once() {
            let key_manager = KeyManager::new_random().unwrap();
            let outputs = outputs(2, &key_manager);
            let (o1, o2) = (outputs[0].clone(), outputs[1].clone());

            let err = check(vec![admits_one(&o1), admits_one(&o1)], vec![o1.clone()]).unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::CovenantOutputsClaimedTwice {
                    inputs: 2,
                    matched: 1,
                    height_dependent: false
                }),
                "{err}"
            );
            let err = check(vec![admits_one(&o1), admits_one(&o1)], vec![o1.clone(), o2.clone()]).unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::CovenantOutputsClaimedTwice {
                    inputs: 2,
                    matched: 1,
                    height_dependent: false
                }),
                "{err}"
            );

            check(vec![admits_either(&o1, &o2), admits_one(&o1)], vec![o1.clone(), o2]).unwrap();

            // Inputs with an empty covenant claim nothing
            let empty = || input_with_covenant(Covenant::default());
            check(vec![empty(), admits_one(&o1), empty(), empty()], vec![o1]).unwrap();
        }

        #[test]
        fn covenant_failures_are_flagged_height_dependent_if_a_covenant_reads_the_height() {
            let key_manager = KeyManager::new_random().unwrap();
            let outputs = outputs(2, &key_manager);
            let o1 = outputs[0].clone();

            // Admits every output below height 10 only
            let expiring = input_with_covenant(covenant!(not(absolute_height(@uint(10)))).unwrap());
            let body = AggregateBody::new_sorted_unchecked(vec![expiring], outputs.clone(), Vec::new());
            validate_covenants(&body, 9).unwrap();
            let err = validate_covenants(&body, 10).unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::Covenant {
                    error: CovenantError::NoMatchingOutputs,
                    height_dependent: true
                }),
                "{err}"
            );

            // Both inputs only admit o1; one of them reads the height
            let height_reading = input_with_covenant(
                covenant!(and(absolute_height(@uint(0),), output_hash_eq(@hash(o1.hash())))).unwrap(),
            );
            let err = check(vec![admits_one(&o1), height_reading], outputs).unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::CovenantOutputsClaimedTwice {
                    inputs: 2,
                    matched: 1,
                    height_dependent: true
                }),
                "{err}"
            );
        }

        #[test]
        fn covenant_claiming_is_order_independent() {
            let key_manager = KeyManager::new_random().unwrap();
            let outputs = outputs(2, &key_manager);
            let (o1, o2) = (outputs[0].clone(), outputs[1].clone());
            let a = admits_either(&o1, &o2);
            let b = admits_one(&o2);
            let c = admits_one(&o1);

            for outputs in [vec![o1.clone(), o2.clone()], vec![o2.clone(), o1.clone()]] {
                for inputs in [vec![a.clone(), b.clone()], vec![b.clone(), a.clone()]] {
                    check(inputs, outputs.clone()).unwrap();
                }
            }
            // With o2 first, greedy gives o2 to `a` and leaves nothing for `b`; the matching still finds one
            let demands = vec![vec![0, 1], vec![0]];
            assert_eq!(hopcroft_karp(&demands, 2), 2);

            for outputs in [vec![o1.clone(), o2.clone()], vec![o2, o1]] {
                for inputs in [
                    vec![a.clone(), b.clone(), c.clone()],
                    vec![a.clone(), c.clone(), b.clone()],
                    vec![b.clone(), a.clone(), c.clone()],
                    vec![b.clone(), c.clone(), a.clone()],
                    vec![c.clone(), a.clone(), b.clone()],
                    vec![c.clone(), b.clone(), a.clone()],
                ] {
                    let err = check(inputs, outputs.clone()).unwrap_err();
                    assert!(
                        matches!(err, AggregatedBodyValidationError::CovenantOutputsClaimedTwice {
                            inputs: 3,
                            ..
                        }),
                        "{err}"
                    );
                }
            }
        }

        #[test]
        fn covenant_checks_run_before_range_proofs() {
            let key_manager = KeyManager::new_random().unwrap();
            let mut outputs = outputs(2, &key_manager);
            // A proof for a different commitment does not verify, but the metadata signature does not cover it
            outputs[0].proof = outputs[1].proof.clone();
            let output = outputs.remove(0);
            let input = input_with_covenant(covenant!(field_eq(@field::features_maturity, @uint(99))).unwrap());
            let body = AggregateBody::new_sorted_unchecked(vec![input], vec![output], Vec::new());
            let factories = CryptoFactories::new(RANGE_PROOF_AGGREGATION_FACTOR);
            assert!(validate_range_proofs(&body, &factories.range_proof).is_err());

            let err = AggregateBodyInternalConsistencyValidator::new(
                false,
                ConsensusManager::builder(Network::LocalNet).build(),
                factories,
            )
            .validate(&body, &Default::default(), &Default::default(), None, None, 0)
            .unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::Covenant {
                    error: CovenantError::NoMatchingOutputs,
                    height_dependent: false
                }),
                "{err}"
            );
        }
    }

    mod covenant_byte_work {
        use std::time::Instant;

        use blake2::Blake2b;
        use digest::{Digest, consts::U32};
        use tari_common_types::types::FixedHash;
        use tari_crypto::hashing::DomainSeparation;

        use super::{covenants::input_with_covenant, *};
        use crate::transaction_components::covenants::{
            BaseLayerCovenantsDomain,
            COVENANTS_FIELD_HASHER_LABEL,
            CovenantToken,
            OutputField,
            test::covenant_encoded_4096,
        };

        const COVENANT_FIELD_BYTES: usize = 4096;

        /// A body of `inputs` inputs, each with a `fields_hashed_eq` covenant over `fields` copies of the covenant
        /// field, and `outputs` outputs that each carry a 4096 byte covenant field and satisfy it
        fn hashing_body(inputs: usize, outputs: usize, fields: usize, key_manager: &KeyManager) -> AggregateBody {
            let mut output = super::covenants::outputs(1, key_manager).remove(0);
            output.covenant = covenant_encoded_4096();
            let encoded = borsh::to_vec(&output.covenant).unwrap();
            assert_eq!(encoded.len(), COVENANT_FIELD_BYTES);
            let mut hasher = Blake2b::<U32>::default();
            BaseLayerCovenantsDomain::add_domain_separation_tag(&mut hasher, COVENANTS_FIELD_HASHER_LABEL);
            for _ in 0..fields {
                hasher.update(&encoded);
            }
            let hash = FixedHash::try_from(hasher.finalize().as_slice()).unwrap();
            let covenant = Covenant::from_tokens(&[
                CovenantToken::fields_hashed_eq(),
                CovenantToken::fields(vec![OutputField::Covenant; fields]),
                CovenantToken::hash(hash),
            ])
            .unwrap();
            AggregateBody::new_sorted_unchecked(
                vec![input_with_covenant(covenant); inputs],
                vec![output; outputs],
                Vec::new(),
            )
        }

        #[test]
        #[allow(clippy::arithmetic_side_effects)]
        fn hashing_more_than_the_work_limit_in_bytes_fails() {
            let key_manager = KeyManager::new_random().unwrap();
            let outputs = 100;
            // 3 tokens, the initial set, the filter and 64 units for hashing each output's covenant field
            let per_input = 3 + outputs + 1 + 64 * outputs;
            let max_inputs = usize::try_from(MAX_COVENANT_WORK_PER_BODY).unwrap() / per_input;
            let bytes_hashed = |inputs: usize| inputs * outputs * COVENANT_FIELD_BYTES;
            let limit_in_bytes = usize::try_from(MAX_COVENANT_WORK_PER_BODY).unwrap() * 64;

            assert!(bytes_hashed(max_inputs) < limit_in_bytes);
            validate_covenants(&hashing_body(max_inputs, outputs, 1, &key_manager), 0).unwrap();

            // The per-output and per-token units reach the limit a little before 250_000 * 64 bytes are hashed
            let over_limit_inputs = (limit_in_bytes / (outputs * COVENANT_FIELD_BYTES)) + 1;
            assert!(bytes_hashed(over_limit_inputs) > limit_in_bytes);
            for inputs in [max_inputs + 1, over_limit_inputs] {
                let err = validate_covenants(&hashing_body(inputs, outputs, 1, &key_manager), 0).unwrap_err();
                assert!(
                    matches!(err, AggregatedBodyValidationError::CovenantWorkLimitExceeded { limit } if limit == MAX_COVENANT_WORK_PER_BODY),
                    "{err}"
                );
            }
        }

        /// Worst case covenant evaluation time per body, under the old (per field) and the new (per 64 bytes) charge.
        /// Run with `cargo test --release -p tari_transaction_components --lib worst_case_covenant_evaluation_time --
        /// --ignored --nocapture`.
        #[test]
        #[ignore]
        #[allow(clippy::arithmetic_side_effects)]
        fn worst_case_covenant_evaluation_time() {
            let key_manager = KeyManager::new_random().unwrap();
            // A 4096 byte covenant field makes an output weigh 53 + 4096 / 16 = 309 grams, so a block holds about 400
            let outputs = 400;
            let time = |body: &AggregateBody, limit: u64| {
                let start = Instant::now();
                let result = validate_covenants_with_limit(body, 0, limit);
                (start.elapsed(), result)
            };

            // Old charge: fields_hashed_eq cost one unit per field per output, so ten copies of the largest field
            // cost 10 units per output, plus the initial set, the tokens and the filter
            let old_per_input = 3 + outputs + 1 + 10 * outputs;
            let old_inputs = usize::try_from(MAX_COVENANT_WORK_PER_BODY).unwrap() / old_per_input;
            let old_worst = hashing_body(old_inputs, outputs, 10, &key_manager);
            let (elapsed, result) = time(&old_worst, u64::MAX);
            result.unwrap();
            println!(
                "old charge, worst case that fit the budget: {old_inputs} inputs x {outputs} outputs, {} MB hashed in \
                 {elapsed:?}",
                old_inputs * outputs * 10 * COVENANT_FIELD_BYTES / 1_000_000
            );
            let (elapsed, result) = time(&old_worst, MAX_COVENANT_WORK_PER_BODY);
            assert!(result.is_err());
            println!("new charge, the same body is rejected in {elapsed:?}");

            // New charge: one copy of the largest field costs 64 units per output, plus the initial set
            let new_per_input = 3 + outputs + 1 + 64 * outputs;
            let new_inputs = usize::try_from(MAX_COVENANT_WORK_PER_BODY).unwrap() / new_per_input;
            let new_worst = hashing_body(new_inputs, outputs, 1, &key_manager);
            let (elapsed, result) = time(&new_worst, MAX_COVENANT_WORK_PER_BODY);
            result.unwrap();
            println!(
                "new charge, worst case that fits the budget: {new_inputs} inputs x {outputs} outputs, {} MB hashed \
                 in {elapsed:?}",
                new_inputs * outputs * COVENANT_FIELD_BYTES / 1_000_000
            );
        }
    }

    mod sidechain_id {
        use tari_common_types::{
            epoch::VnEpoch,
            types::{CompressedSignature, UncompressedSignature},
        };

        use super::*;
        use crate::transaction_components::{
            BuildInfo,
            CodeTemplateRegistration,
            OutputType,
            SideChainId,
            TemplateType,
            ValidatorNodeSignature,
        };

        const NETWORK: Network = Network::LocalNet;

        fn template_registration() -> CodeTemplateRegistration {
            let (author_key, author_public_key) = CompressedPublicKey::random_keypair(&mut rand::rng());
            let (nonce, public_nonce) = CompressedPublicKey::random_keypair(&mut rand::rng());
            let mut registration = CodeTemplateRegistration {
                author_public_key,
                author_signature: CompressedSignature::default(),
                template_name: "t".try_into().unwrap(),
                template_version: 0,
                template_type: TemplateType::Wasm { abi_version: 0 },
                build_info: BuildInfo {
                    repo_url: "u".try_into().unwrap(),
                    commit_hash: Default::default(),
                },
                binary_sha: Default::default(),
                binary_url: "u".try_into().unwrap(),
            };
            let message = registration.create_signature_message(&public_nonce);
            let signature = UncompressedSignature::sign_raw_uniform(&author_key, nonce, &message).unwrap();
            registration.author_signature = CompressedSignature::new_from_schnorr(signature);
            registration
        }

        /// Features from each of the four sidechain id signing sites, with a sidechain id for `sidechain_key`
        fn features_from_every_signing_site(sidechain_key: &PrivateKey) -> Vec<OutputFeatures> {
            let network = NETWORK.as_byte();
            let sidechain_pk = CompressedPublicKey::from_secret_key(sidechain_key);
            let vn_key = PrivateKey::random(&mut rand::rng());
            let claim = CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng()));
            let registration = ValidatorNodeSignature::sign_for_registration(
                &vn_key,
                network,
                Some(&sidechain_pk),
                &claim,
                VnEpoch(0),
                VnEpoch(10),
            );
            let exit =
                ValidatorNodeSignature::sign_for_exit(&vn_key, network, Some(&sidechain_pk), VnEpoch(0), VnEpoch(10));
            let template = SideChainFeatureData::CodeTemplateRegistration(template_registration());
            vec![
                OutputFeatures::create_burn_confidential_output(claim.clone(), Some(sidechain_key)),
                OutputFeatures::for_validator_node_registration(
                    registration,
                    claim,
                    Some(sidechain_key),
                    network,
                    VnEpoch(0),
                    VnEpoch(10),
                ),
                OutputFeatures::for_validator_node_exit(exit, Some(sidechain_key), network, VnEpoch(0), VnEpoch(10)),
                OutputFeatures {
                    output_type: OutputType::CodeTemplateRegistration,
                    sidechain_feature: Some(SideChainFeature {
                        sidechain_id: Some(SideChainId::sign(sidechain_key, network, &template)),
                        data: template,
                    }),
                    ..Default::default()
                },
            ]
        }

        fn output(features: &OutputFeatures, key_manager: &KeyManager) -> TransactionOutput {
            let promise = MicroMinotari(1000);
            test_helpers::create_utxo(
                promise,
                key_manager,
                features,
                &script!(Nop).unwrap(),
                &Covenant::default(),
                promise,
            )
            .0
        }

        fn validate(
            features: &OutputFeatures,
            network: Network,
            key_manager: &KeyManager,
        ) -> Result<(), AggregatedBodyValidationError> {
            let constants = test_helpers::create_consensus_constants(0);
            let output = output(features, key_manager);
            // No network permits code template registration outputs, so only their sidechain features can be checked
            if features.output_type == OutputType::CodeTemplateRegistration {
                check_sidechain_features(&constants, &output, network)
            } else {
                validate_individual_output(&output, &constants, network)
            }
        }

        #[test]
        fn every_signing_site_produces_a_valid_sidechain_id() {
            let key_manager = KeyManager::new_random().unwrap();
            let sidechain_key = PrivateKey::random(&mut rand::rng());
            for features in features_from_every_signing_site(&sidechain_key) {
                validate(&features, NETWORK, &key_manager)
                    .unwrap_or_else(|e| panic!("{:?}: {e}", features.output_type));
                // Burns are created with the legacy proof, which is not bound to a network
                if features.output_type == OutputType::Burn {
                    validate(&features, Network::Igor, &key_manager).unwrap();
                    continue;
                }
                let err = validate(&features, Network::Igor, &key_manager).unwrap_err();
                assert!(
                    matches!(
                        err,
                        AggregatedBodyValidationError::ValidatorNodeInvalidSidechainIdKnowledgeProof
                    ),
                    "{:?}: {err}",
                    features.output_type
                );
            }
        }

        #[test]
        fn a_registration_with_its_min_epoch_after_its_max_epoch_is_rejected() {
            let key_manager = KeyManager::new_random().unwrap();
            let vn_key = PrivateKey::random(&mut rand::rng());
            let claim = CompressedPublicKey::from_secret_key(&vn_key);
            let registration = |min_epoch| {
                let signature = ValidatorNodeSignature::sign_for_registration(
                    &vn_key,
                    NETWORK.as_byte(),
                    None,
                    &claim,
                    min_epoch,
                    VnEpoch(10),
                );
                OutputFeatures::for_validator_node_registration(
                    signature,
                    claim.clone(),
                    None,
                    NETWORK.as_byte(),
                    min_epoch,
                    VnEpoch(10),
                )
            };
            validate(&registration(VnEpoch(10)), NETWORK, &key_manager).unwrap();
            let err = validate(&registration(VnEpoch(11)), NETWORK, &key_manager).unwrap_err();
            assert!(
                matches!(
                    err,
                    AggregatedBodyValidationError::ValidatorNodeRegistrationEpochRange {
                        min_epoch: VnEpoch(11),
                        max_epoch: VnEpoch(10)
                    }
                ),
                "{err}"
            );
        }

        #[test]
        fn a_bound_burn_proof_is_rejected() {
            let key_manager = KeyManager::new_random().unwrap();
            let (sidechain_key, sidechain_public_key) = CompressedPublicKey::random_keypair(&mut rand::rng());
            let claim = CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng()));
            let mut features = OutputFeatures::create_burn_confidential_output(claim, None);
            let sidechain_feature = features.sidechain_feature.as_mut().unwrap();
            let (nonce, public_nonce) = CompressedPublicKey::random_keypair(&mut rand::rng());
            let challenge =
                sidechain_feature
                    .data
                    .sidechain_id_challenge(NETWORK.as_byte(), &sidechain_public_key, &public_nonce);
            let proof = UncompressedSignature::sign_raw_uniform(&sidechain_key, nonce, &challenge).unwrap();
            sidechain_feature.sidechain_id = Some(SideChainId::new(
                sidechain_public_key,
                CompressedSignature::new_from_schnorr(proof),
            ));
            let err = validate(&features, NETWORK, &key_manager).unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::BurnInvalidSidechainIdKnowledgeProof),
                "{err}"
            );
        }

        /// Burns keep the old proof
        #[test]
        fn an_old_format_sidechain_id_proof_is_rejected_except_for_burns() {
            let key_manager = KeyManager::new_random().unwrap();
            let sidechain_key = PrivateKey::random(&mut rand::rng());
            for mut features in features_from_every_signing_site(&sidechain_key) {
                let sidechain_feature = features.sidechain_feature.as_mut().unwrap();
                // The old proof was a plain Schnorr signature over the feature message
                let message = match &sidechain_feature.data {
                    SideChainFeatureData::ValidatorNodeRegistration(reg) => reg.sidechain_id_message().to_vec(),
                    SideChainFeatureData::CodeTemplateRegistration(reg) => reg.sidechain_id_message().to_vec(),
                    SideChainFeatureData::ConfidentialOutput(output) => output.sidechain_id_message().to_vec(),
                    SideChainFeatureData::ValidatorNodeExit(exit) => exit.sidechain_id_message().to_vec(),
                };
                let proof = UncompressedSignature::sign(&sidechain_key, &message, &mut rand::rng()).unwrap();
                sidechain_feature.sidechain_id = Some(SideChainId::new(
                    CompressedPublicKey::from_secret_key(&sidechain_key),
                    CompressedSignature::new_from_schnorr(proof),
                ));
                if features.output_type == OutputType::Burn {
                    validate(&features, NETWORK, &key_manager).unwrap();
                    continue;
                }
                let err = validate(&features, NETWORK, &key_manager).unwrap_err();
                assert!(
                    matches!(
                        err,
                        AggregatedBodyValidationError::ValidatorNodeInvalidSidechainIdKnowledgeProof
                    ),
                    "{:?}: {err}",
                    features.output_type
                );
            }
        }
    }

    mod transaction_ordering {
        use super::*;

        #[test]
        fn it_rejects_unordered_bodies() {
            let mut kernels =
                iter::repeat_with(|| test_helpers::create_test_kernel(0.into(), 0, KernelFeatures::default()))
                    .take(10)
                    .collect::<Vec<_>>();

            // Sort the kernels, we'll check that the outputs fail the sorting check
            kernels.sort();

            let key_manager = KeyManager::new_random().unwrap();
            let mut outputs = Vec::new();
            for _ in 0..10 {
                let (o, _, _) = test_helpers::create_utxo(
                    100.into(),
                    &key_manager,
                    &OutputFeatures::create_burn_output(),
                    &script!(Nop).unwrap(),
                    &Covenant::default(),
                    0.into(),
                );
                outputs.push(o);
            }

            while is_all_unique_and_sorted(&outputs) {
                // Shuffle the outputs until they are not sorted
                outputs.shuffle(&mut rand::rng());
            }

            // Break the contract of new_unsorted_unchecked by calling it with unsorted outputs. The validator must not
            // rely on the sorted flag.
            let body = AggregateBody::new_sorted_unchecked(Vec::new(), outputs, kernels);
            let err = AggregateBodyInternalConsistencyValidator::new(
                true,
                ConsensusManager::builder(Network::LocalNet).build(),
                CryptoFactories::new(RANGE_PROOF_AGGREGATION_FACTOR),
            )
            .validate(&body, &Default::default(), &Default::default(), None, None, u64::MAX)
            .unwrap_err();

            assert!(matches!(err, AggregatedBodyValidationError::UnsortedOrDuplicateOutput));
        }

        fn kernel_with_excess(k: &PrivateKey) -> TransactionKernel {
            let excess = CompressedCommitment::from_compressed_key(CompressedPublicKey::from_secret_key(k));
            let sig = test_helpers::create_signature(k.clone(), 0.into(), 0, KernelFeatures::empty());
            TransactionKernel::new_current_version(KernelFeatures::empty(), 0.into(), 0, excess, sig, None)
        }

        #[test]
        fn aggregate_body_rejects_duplicate_kernel_excess() {
            let validator = AggregateBodyInternalConsistencyValidator::new(
                true,
                ConsensusManager::builder(Network::LocalNet).build(),
                CryptoFactories::new(RANGE_PROOF_AGGREGATION_FACTOR),
            );

            let k = PrivateKey::random(&mut rand::rng());
            let mut kernels = vec![kernel_with_excess(&k), kernel_with_excess(&k)];
            kernels.sort();
            assert_ne!(kernels[0].excess_sig, kernels[1].excess_sig);
            let body = AggregateBody::new_sorted_unchecked(Vec::new(), Vec::new(), kernels);
            let offset = PrivateKey::default() - &k - &k;
            let err = validator
                .validate(&body, &offset, &Default::default(), None, None, 0)
                .unwrap_err();
            assert!(matches!(err, AggregatedBodyValidationError::DuplicateKernelExcess));

            let k2 = PrivateKey::random(&mut rand::rng());
            let mut kernels = vec![kernel_with_excess(&k), kernel_with_excess(&k2)];
            kernels.sort();
            let body = AggregateBody::new_sorted_unchecked(Vec::new(), Vec::new(), kernels);
            let offset = PrivateKey::default() - &k - &k2;
            validator
                .validate(&body, &offset, &Default::default(), None, None, 0)
                .unwrap();
        }
    }

    mod range_proof_presence {
        use tari_common_types::types::RangeProof;

        use super::*;
        use crate::transaction_components::RangeProofType;

        fn utxo(key_manager: &KeyManager, range_proof_type: RangeProofType) -> TransactionOutput {
            let value = MicroMinotari(100);
            let minimum_value_promise = if range_proof_type == RangeProofType::RevealedValue {
                value
            } else {
                MicroMinotari::zero()
            };
            let (output, _, _) = test_helpers::create_utxo(
                value,
                key_manager,
                &OutputFeatures {
                    range_proof_type,
                    ..Default::default()
                },
                &script!(Nop).unwrap(),
                &Covenant::default(),
                minimum_value_promise,
            );
            output
        }

        #[test]
        fn revealed_value_output_with_proof_is_rejected() {
            let key_manager = KeyManager::new_random().unwrap();
            let consensus_manager = test_helpers::create_consensus_manager();
            let constants = consensus_manager.consensus_constants(0);
            let factories = CryptoFactories::default();
            let valid = utxo(&key_manager, RangeProofType::RevealedValue);
            validate_individual_output(&valid, constants, Network::LocalNet).unwrap();

            for proof in [RangeProof::from(vec![1; 32]), RangeProof::default()] {
                let mut output = valid.clone();
                output.proof = Some(proof);
                let err = validate_individual_output(&output, constants, Network::LocalNet).unwrap_err();
                assert!(matches!(
                    err,
                    AggregatedBodyValidationError::RangeProofPresenceMismatch {
                        range_proof_type: RangeProofType::RevealedValue,
                        proof_present: true
                    }
                ));
                assert!(output.verify_range_proof(&factories.range_proof).is_err());
                assert!(batch_verify_range_proofs(&factories.range_proof, &[&output]).is_err());
                output.verify_metadata_signature().unwrap();
            }
        }

        #[test]
        fn bulletproof_output_without_proof_is_rejected() {
            let key_manager = KeyManager::new_random().unwrap();
            let consensus_manager = test_helpers::create_consensus_manager();
            let constants = consensus_manager.consensus_constants(0);
            let mut output = utxo(&key_manager, RangeProofType::BulletProofPlus);
            validate_individual_output(&output, constants, Network::LocalNet).unwrap();

            output.proof = None;
            let err = validate_individual_output(&output, constants, Network::LocalNet).unwrap_err();
            assert!(matches!(
                err,
                AggregatedBodyValidationError::RangeProofPresenceMismatch {
                    range_proof_type: RangeProofType::BulletProofPlus,
                    proof_present: false
                }
            ));
        }

        #[test]
        fn range_proof_presence_is_checked_when_range_proof_verification_is_bypassed() {
            let key_manager = KeyManager::new_random().unwrap();
            let mut output = utxo(&key_manager, RangeProofType::RevealedValue);
            output.proof = Some(RangeProof::from(vec![1; 32]));
            let body = AggregateBody::new_sorted_unchecked(Vec::new(), vec![output], Vec::new());
            let err = AggregateBodyInternalConsistencyValidator::new(
                true,
                test_helpers::create_consensus_manager(),
                CryptoFactories::default(),
            )
            .validate(&body, &Default::default(), &Default::default(), None, None, 0)
            .unwrap_err();
            assert!(matches!(
                err,
                AggregatedBodyValidationError::RangeProofPresenceMismatch {
                    range_proof_type: RangeProofType::RevealedValue,
                    proof_present: true
                }
            ));
        }
    }

    mod coinbase_extra {
        use super::*;
        use crate::transaction_components::{CoinBaseExtra, RangeProofType};

        fn extra(len: usize) -> CoinBaseExtra {
            CoinBaseExtra::try_from(vec![1u8; len]).unwrap()
        }

        fn coinbase(key_manager: &KeyManager, extra_len: usize) -> TransactionOutput {
            test_helpers::create_coinbase_wallet_output(
                &test_helpers::TestParams::new(key_manager),
                1,
                Some(extra(extra_len)),
                RangeProofType::RevealedValue,
                key_manager,
            )
            .to_transaction_output()
            .unwrap()
        }

        #[test]
        fn non_coinbase_output_with_coinbase_extra_is_rejected() {
            let key_manager = KeyManager::new_random().unwrap();
            let consensus_manager = test_helpers::create_consensus_manager();
            let constants = consensus_manager.consensus_constants(0);
            let (output, _, _) = test_helpers::create_utxo(
                MicroMinotari(100),
                &key_manager,
                &OutputFeatures {
                    coinbase_extra: extra(1),
                    ..Default::default()
                },
                &script!(Nop).unwrap(),
                &Covenant::default(),
                MicroMinotari::zero(),
            );
            output.verify_metadata_signature().unwrap();
            let err = validate_individual_output(&output, constants, Network::LocalNet).unwrap_err();
            assert!(matches!(
                err,
                AggregatedBodyValidationError::TransactionError(
                    TransactionError::NonCoinbaseHasOutputFeaturesCoinbaseExtra
                )
            ));
        }

        #[test]
        fn coinbase_output_coinbase_extra_is_capped_at_max() {
            let key_manager = KeyManager::new_random().unwrap();
            let consensus_manager = test_helpers::create_consensus_manager();
            let constants = consensus_manager.consensus_constants(0);
            let max = constants.coinbase_output_features_extra_max_length();

            validate_individual_output(&coinbase(&key_manager, max as usize), constants, Network::LocalNet).unwrap();

            let output = coinbase(&key_manager, max as usize + 1);
            output.verify_metadata_signature().unwrap();
            let err = validate_individual_output(&output, constants, Network::LocalNet).unwrap_err();
            assert!(matches!(
                err,
                AggregatedBodyValidationError::TransactionError(
                    TransactionError::InvalidOutputFeaturesCoinbaseExtraSize { len, max: m }
                ) if len == max as usize + 1 && m == max
            ));
        }
    }

    mod input_script {
        use tari_script::{ExecutionStack, TariScript};

        use super::*;
        use crate::{
            test_helpers::{TestParams, UtxoTestParams, spend_utxos},
            transaction_components::WalletOutput,
            txn_schema,
        };

        const HEIGHT: u64 = 50;

        fn input(key_manager: &KeyManager, script: TariScript) -> TransactionInput {
            TestParams::new(key_manager)
                .create_input(
                    UtxoTestParams {
                        script,
                        ..Default::default()
                    },
                    key_manager,
                )
                .to_transaction_input(key_manager)
                .unwrap()
        }

        fn check(inputs: Vec<TransactionInput>, script_offset: CompressedPublicKey) -> AggregatedBodyValidationError {
            let body = AggregateBody::new_unsorted(inputs, Vec::new(), Vec::new());
            validate_script_and_script_offset(&body, script_offset, &CommitmentFactory::default(), None, HEIGHT)
                .unwrap_err()
        }

        fn ordinary(key_manager: &KeyManager) -> TransactionInput {
            input(key_manager, script!(Nop).unwrap())
        }

        fn height_reading(key_manager: &KeyManager) -> TransactionInput {
            input(key_manager, script!(CheckHeightVerify(1)).unwrap())
        }

        #[test]
        fn script_errors_are_input_script_failures() {
            let key_manager = KeyManager::new_random().unwrap();
            let err = check(vec![input(&key_manager, script!(Return).unwrap())], Default::default());
            assert!(matches!(err, AggregatedBodyValidationError::InputScript {
                error: TransactionError::ScriptError(_),
                height_dependent: false
            }));

            let not_yet = input(&key_manager, script!(CheckHeightVerify(HEIGHT + 1)).unwrap());
            let err = check(vec![not_yet], Default::default());
            assert!(matches!(err, AggregatedBodyValidationError::InputScript {
                error: TransactionError::ScriptError(_),
                height_dependent: true
            }));
        }

        #[test]
        fn only_the_failing_input_decides_the_flag() {
            let key_manager = KeyManager::new_random().unwrap();
            let failing = input(&key_manager, script!(Return).unwrap());
            let err = check(vec![height_reading(&key_manager), failing], Default::default());
            assert!(matches!(err, AggregatedBodyValidationError::InputScript {
                height_dependent: false,
                ..
            }));
        }

        #[test]
        fn script_signature_failures_are_input_script_failures() {
            let key_manager = KeyManager::new_random().unwrap();
            for (mut input, expected) in [(ordinary(&key_manager), false), (height_reading(&key_manager), true)] {
                input.script_signature = ordinary(&key_manager).script_signature;
                let err = check(vec![input], Default::default());
                assert!(
                    matches!(
                        err,
                        AggregatedBodyValidationError::InputScript {
                            error: TransactionError::InvalidSignatureError(_),
                            height_dependent
                        } if height_dependent == expected
                    ),
                    "{err:?}"
                );
            }
        }

        #[test]
        fn script_offset_mismatch_is_not_an_input_script_failure() {
            let key_manager = KeyManager::new_random().unwrap();
            for inputs in [vec![ordinary(&key_manager)], vec![
                ordinary(&key_manager),
                height_reading(&key_manager),
            ]] {
                let err = check(inputs, test_helpers::new_public_key());
                assert!(
                    matches!(
                        err,
                        AggregatedBodyValidationError::TransactionError(TransactionError::ScriptOffset)
                    ),
                    "{err:?}"
                );
            }
        }

        #[test]
        fn kernel_signature_failure_is_not_an_input_script_failure() {
            let key_manager = KeyManager::new_random().unwrap();
            let mut kernel = test_helpers::create_test_kernel(0.into(), 0, KernelFeatures::empty());
            kernel.fee = 1.into();
            let body = AggregateBody::new_unsorted(vec![height_reading(&key_manager)], Vec::new(), vec![kernel]);
            let err = verify_kernel_signatures(&body).unwrap_err();
            assert!(matches!(
                err,
                AggregatedBodyValidationError::TransactionError(TransactionError::InvalidSignatureError(_))
            ));
        }

        /// A script that returns a different key below height 100 is only valid at or above it
        #[test]
        fn height_branching_script_fails_only_below_its_height() {
            let key_manager = KeyManager::new_random().unwrap();
            let params = TestParams::new(&key_manager);
            let other = Box::new(test_helpers::new_public_key());
            let signed = Box::new(params.script_key_pk.clone());
            let script =
                script!(CheckHeight(100) LtZero IfThen PushPubKey(other) Else PushPubKey(signed) EndIf).unwrap();
            let utxo: WalletOutput = params.create_input(
                UtxoTestParams {
                    value: 100_000.into(),
                    script,
                    input_data: Some(ExecutionStack::default()),
                    ..Default::default()
                },
                &key_manager,
            );
            let (tx, _) = spend_utxos(txn_schema!(from: vec![utxo], to: vec![50_000.into()]), &key_manager);

            let validator = AggregateBodyInternalConsistencyValidator::new(
                true,
                ConsensusManager::builder(Network::LocalNet).build(),
                CryptoFactories::default(),
            );
            let validate = |height| validator.validate(&tx.body, &tx.offset, &tx.script_offset, None, None, height);
            let err = validate(99).unwrap_err();
            assert!(
                matches!(err, AggregatedBodyValidationError::InputScript {
                    error: TransactionError::InvalidSignatureError(_),
                    height_dependent: true
                }),
                "{err:?}"
            );
            validate(100).unwrap();
        }
    }
}
