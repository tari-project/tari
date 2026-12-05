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

use std::collections::HashSet;

use log::*;
use tari_common_types::{
    epoch::VnEpoch,
    types::{CompressedCommitment, HashOutput},
};
use tari_node_components::blocks::BlockHeader;
use tari_transaction_components::{
    aggregated_body::AggregateBody,
    consensus::ConsensusConstants,
    transaction_components::{
        OutputType,
        SideChainId,
        SpentOutput,
        TransactionError,
        TransactionInput,
        ValidatorNodeRegistration,
    },
    validation::helpers::{check_tari_encrypted_data_byte_size, check_tari_script_byte_size},
};
use tari_utilities::hex::Hex;

use crate::{
    chain_storage::BlockchainBackend,
    consensus::BaseNodeConsensusManager,
    validation::{
        ValidationError,
        helpers::{
            check_input_is_utxo,
            check_not_duplicate_txo,
            check_validator_node_exit,
            check_validator_node_registration,
        },
    },
};

pub const LOG_TARGET: &str = "c::val::aggregate_body_chain_linked_validator";

/// This validator assumes that the body was already validated for internal consistency and it will skip that step.
#[derive(Clone)]
pub struct AggregateBodyChainLinkedValidator {
    consensus_manager: BaseNodeConsensusManager,
}

impl AggregateBodyChainLinkedValidator {
    pub fn new(consensus_manager: BaseNodeConsensusManager) -> Self {
        Self { consensus_manager }
    }

    /// Validate a body (block or transaction) against the current chain state.
    ///
    /// The body's inputs are expected to already be hydrated, i.e. each input carries the full data of the output it
    /// spends rather than just a reference to it. Block sync hydrates compact inputs in
    /// [`BlockBodyFullValidator::validate_body`](crate::validation::block_body::BlockBodyFullValidator) before calling
    /// this, and propagated blocks are hydrated on receipt, so no cloning of the body is required here. Passing a body
    /// with compact (un-hydrated) inputs is a programming error and will be rejected during input validation.
    pub fn validate<B: BlockchainBackend>(
        &self,
        body: &AggregateBody,
        header: &BlockHeader,
        db: &B,
    ) -> Result<(), ValidationError> {
        let constants = self.consensus_manager.consensus_constants(header.height);

        self.validate_consensus(body, db)?;
        self.validate_body(body, db, constants, header)?;

        Ok(())
    }

    /// Validate a transaction body against the current chain state, for the mempool.
    ///
    /// Unlike [`Self::validate`], an input that spends an output which is not in the database does not stop
    /// validation. All the other checks still run, and only once they have all passed is
    /// [`ValidationError::UnknownInputs`] returned, listing the hashes of the outputs that could not be found. A caller
    /// can then look for those outputs elsewhere (i.e. in the mempool), knowing that nothing else about the body is
    /// invalid with respect to the chain.
    ///
    /// `header` is the chain tip. The transaction can be mined at the earliest in the next block, so the consensus
    /// constants, input maturity and the validator node epoch rules - registration/exit `max_epoch`, exit activation,
    /// and the registration spend lock - are evaluated at `header.height + 1`: otherwise e.g. a registration or exit
    /// whose `max_epoch` is the tip's epoch, or a spend of a registration that activates in the next epoch, would be
    /// accepted here while the tip is the last block of its epoch, and then fail every block template it is selected
    /// into.
    pub fn validate_transaction_body<B: BlockchainBackend>(
        &self,
        body: &AggregateBody,
        header: &BlockHeader,
        db: &B,
    ) -> Result<(), ValidationError> {
        let next_height = header.height.saturating_add(1);
        let constants = self.consensus_manager.consensus_constants(next_height);
        let vn_epoch = constants.block_height_to_epoch(next_height);

        self.validate_consensus(body, db)?;
        self.check_body(body, db, constants, next_height, vn_epoch, true)
    }

    fn validate_consensus<B: BlockchainBackend>(&self, body: &AggregateBody, db: &B) -> Result<(), ValidationError> {
        validate_excess_sig_not_in_db(body, db)?;
        validate_excess_not_in_db(body, db)?;
        validate_burn_commitment_not_in_db(body, db)?;
        Ok(())
    }

    /// Validate the body against the chain state. See [`Self::validate`] for the input-hydration contract.
    pub fn validate_body<B: BlockchainBackend>(
        &self,
        body: &AggregateBody,
        db: &B,
        constants: &ConsensusConstants,
        header: &BlockHeader,
    ) -> Result<(), ValidationError> {
        let vn_epoch = constants.block_height_to_epoch(header.height);
        self.check_body(body, db, constants, header.height, vn_epoch, false)
    }

    /// If `defer_unknown_inputs` is set, inputs that are not found in the database are only reported (as
    /// [`ValidationError::UnknownInputs`]) after all the other checks have passed. `spend_height` is the height the
    /// body would be mined at, used for the input maturity and timelock checks, and `vn_epoch` is the epoch the
    /// validator node registration/exit rules are evaluated in.
    fn check_body<B: BlockchainBackend>(
        &self,
        body: &AggregateBody,
        db: &B,
        constants: &ConsensusConstants,
        spend_height: u64,
        vn_epoch: VnEpoch,
        defer_unknown_inputs: bool,
    ) -> Result<(), ValidationError> {
        validate_input_maturity(body, spend_height)?;
        // Before the per-input database lookups, so that a repeated input costs one lookup
        verify_no_duplicated_inputs_outputs(body)?;
        let (unknown_inputs, spent_inputs) = find_unknown_inputs(db, vn_epoch, body, defer_unknown_inputs)?;
        if !defer_unknown_inputs && !unknown_inputs.is_empty() {
            return Err(ValidationError::UnknownInputs(unknown_inputs));
        }
        check_outputs(db, constants, body, vn_epoch)?;
        verify_no_duplicate_validator_node_registrations(body)?;
        check_total_burned(body)?;
        verify_timelocks(body, spend_height)?;

        if !spent_inputs.is_empty() {
            return Err(ValidationError::SpentInputs {
                unknown: unknown_inputs,
                spent: spent_inputs,
            });
        }
        if !unknown_inputs.is_empty() {
            return Err(ValidationError::UnknownInputs(unknown_inputs));
        }
        Ok(())
    }
}

/// Hydrate any compact inputs in `body` in place by resolving the referenced output.
///
/// A compact ("slim") input only references the output it spends by hash. This resolves that reference against the
/// database first, and failing that against the body's own outputs (for an output that is created and spent within
/// the same block), and populates the input with the full output data. The inputs are mutated in place, so the body
/// itself, its outputs and its kernels are never cloned; only an output created and spent in the same block is
/// cloned, since the block must keep its own copy of it.
///
/// Returns [`ValidationError::UnknownInput`] if a referenced output cannot be found, meaning the block/transaction is
/// invalid.
pub fn hydrate_compact_inputs<B: BlockchainBackend>(body: &mut AggregateBody, db: &B) -> Result<(), ValidationError> {
    let (inputs, outputs) = body.inputs_mut_with_outputs();
    for input in inputs.iter_mut() {
        if !input.is_compact() {
            continue;
        }
        let input_output_hash = input.output_hash();
        let output = match db.fetch_outputs(&input_output_hash) {
            Ok(val) => match val.into_iter().next() {
                Some(output_mined_info) => output_mined_info.output,
                None => {
                    // Input is found in this block
                    if let Some(found) = outputs.iter().find(|o| o.hash() == input_output_hash) {
                        found.clone()
                    } else {
                        // Only the output hash is available here: this input is compact, so every other
                        // accessor (including `commitment()`) would fail with `CompactInputMissingData`.
                        debug!(
                            target: LOG_TARGET,
                            "Input not found in database or block, hash: {}",
                            input_output_hash,
                        );
                        return Err(ValidationError::UnknownInput);
                    }
                },
            },
            Err(e) => return Err(ValidationError::from(e)),
        };

        input.add_output_data(output);
    }

    Ok(())
}

pub fn validate_input_maturity(body: &AggregateBody, height: u64) -> Result<(), ValidationError> {
    for input in body.inputs() {
        if !input.is_mature_at(height)? {
            return Err(TransactionError::InputMaturity.into());
        }
    }

    Ok(())
}

// `CompressedSignature` caches decompressed Ristretto points internally without affecting `Hash`/`Eq`.
#[allow(clippy::mutable_key_type)]
fn validate_excess_sig_not_in_db<B: BlockchainBackend>(body: &AggregateBody, db: &B) -> Result<(), ValidationError> {
    let mut seen_sigs = HashSet::with_capacity(body.kernels().len());
    for kernel in body.kernels() {
        if !seen_sigs.insert(&kernel.excess_sig) {
            continue;
        }
        if let Some((db_kernel, header_hash)) = db.fetch_kernel_by_excess_sig(&kernel.excess_sig)? {
            let msg = format!(
                "Aggregate body contains kernel excess: {} which matches already existing excess signature in chain \
                 database block hash: {}. Existing kernel excess: {}, excess sig nonce: {}, excess signature: {}",
                kernel.excess.to_hex(),
                header_hash.to_hex(),
                db_kernel.excess.to_hex(),
                db_kernel.excess_sig.get_compressed_public_nonce().to_hex(),
                db_kernel.excess_sig.get_signature().to_hex(),
            );
            return Err(ValidationError::DuplicateKernelError(msg));
        };
    }
    Ok(())
}

// `CompressedCommitment` caches its decompressed form internally without affecting `Hash`/`Eq`.
#[allow(clippy::mutable_key_type)]
fn validate_excess_not_in_db<B: BlockchainBackend>(body: &AggregateBody, db: &B) -> Result<(), ValidationError> {
    let mut seen_excesses = HashSet::with_capacity(body.kernels().len());
    for kernel in body.kernels() {
        if !seen_excesses.insert(&kernel.excess) {
            continue;
        }
        if let Some((_, header_hash)) = db.fetch_kernel_by_excess(&kernel.excess)? {
            return Err(ValidationError::KernelExcessAlreadyInChain(format!(
                "excess {} in block {}",
                kernel.excess.to_hex(),
                header_hash.to_hex()
            )));
        }
    }
    Ok(())
}

/// Ensures that no burn kernel reuses a burn commitment that already exists in the chain, and that a single block does
/// not contain two burns sharing a commitment.
///
/// Burn commitments are not part of the UTXO set (burned outputs are deliberately excluded from the UTXO commitment
/// uniqueness check), so without this rule the same burn commitment could be committed to the chain more than once and
/// then claimed multiple times on a sidechain. Burn commitments are carried on kernels, which are retained permanently
/// even by pruned nodes, so this check behaves identically on archival and pruned nodes.
// The `mutable_key_type` lint fires because `CompressedCommitment` caches its decompressed form. That interior
// mutability does not affect the `Hash`/`Eq` used here, so the set behaves correctly.
#[allow(clippy::mutable_key_type)]
fn validate_burn_commitment_not_in_db<B: BlockchainBackend>(
    body: &AggregateBody,
    db: &B,
) -> Result<(), ValidationError> {
    let mut seen_in_block = HashSet::new();
    for kernel in body.kernels() {
        if !kernel.is_burned() {
            continue;
        }
        let burn_commitment = kernel.get_burn_commitment()?;

        // Reject two burns in the same block that share a commitment; the database check below only sees committed
        // blocks, not the block currently being validated.
        if !seen_in_block.insert(burn_commitment.clone()) {
            return Err(ValidationError::InvalidBurnError(format!(
                "Block contains more than one burn kernel with burn commitment: {}",
                burn_commitment.to_hex()
            )));
        }

        // Reject a burn whose commitment already exists in a previously committed block.
        if let Some((_, header_hash)) = db.fetch_kernel_by_burn_commitment(burn_commitment)? {
            return Err(ValidationError::InvalidBurnError(format!(
                "Aggregate body contains burn commitment: {} which already exists in chain database block hash: {}",
                burn_commitment.to_hex(),
                header_hash.to_hex(),
            )));
        }
    }
    Ok(())
}

/// Checks that every input is spendable, returning the output hashes of the inputs that spend outputs which are
/// neither in the database nor created by this body. Any other failure is returned as an error. `vn_epoch` is the
/// epoch the validator node registration spend lock is evaluated in.
///
/// If `defer_spent` is set, inputs that spend an already spent output not created by this body are also returned
/// (second) instead of failing with [`ValidationError::ContainsSTxO`], since the mempool may create the output again.
fn find_unknown_inputs<B: BlockchainBackend>(
    db: &B,
    vn_epoch: VnEpoch,
    body: &AggregateBody,
    defer_spent: bool,
) -> Result<(Vec<HashOutput>, Vec<HashOutput>), ValidationError> {
    let mut not_found_inputs = Vec::new();
    let mut spent_inputs = Vec::new();
    let mut output_hashes = None;

    for input in body.inputs() {
        check_output_feature_rules_for_input(db, vn_epoch, input)?;
        // If spending a unique_id, a new output must contain the unique id
        let result = check_input_is_utxo(db, input);
        match result {
            Ok(_) => continue,
            Err(ValidationError::UnknownInput) | Err(ValidationError::ContainsSTxO) => {
                // Lazily allocate and hash outputs as needed
                if output_hashes.is_none() {
                    output_hashes = Some(body.outputs().iter().map(|output| output.hash()).collect::<Vec<_>>());
                }

                let output_hashes = output_hashes.as_ref().unwrap();
                let input_output_hash = input.output_hash();
                // An input spending an output created in this body is valid even if an identical output was mined and
                // spent before, so that the verdict does not depend on how much spent-output history a node keeps.
                if output_hashes.iter().any(|val| val == &input_output_hash) {
                    continue;
                }
                if matches!(result, Err(ValidationError::ContainsSTxO)) {
                    if !defer_spent {
                        return Err(ValidationError::ContainsSTxO);
                    }
                    spent_inputs.push(input_output_hash);
                    continue;
                }
                debug!(
                    target: LOG_TARGET,
                    "Input not found in database, commitment: {}, hash: {}",
                    input.commitment()?.to_hex(), input_output_hash.to_hex()
                );
                not_found_inputs.push(input_output_hash);
            },
            Err(err) => {
                return Err(err);
            },
        }
    }

    Ok((not_found_inputs, spent_inputs))
}

/// This function checks:
/// 1. that the output type is permitted
/// 2. the byte size of TariScript does not exceed the maximum
/// 3. that the outputs do not already exist in the UTxO set.
/// 4. the validator node registration and exit rules, in `epoch`.
pub fn check_outputs<B: BlockchainBackend>(
    db: &B,
    constants: &ConsensusConstants,
    body: &AggregateBody,
    epoch: VnEpoch,
) -> Result<(), ValidationError> {
    let max_script_size = constants.max_script_byte_size();
    let max_encrypted_data_size = constants.max_extra_encrypted_data_byte_size();
    for output in body.outputs() {
        check_tari_script_byte_size(&output.script, max_script_size)?;
        check_tari_encrypted_data_byte_size(&output.encrypted_data, max_encrypted_data_size)?;
        check_not_duplicate_txo(db, output)?;
        check_validator_node_registration(db, output, epoch)?;
        check_validator_node_exit(db, constants, output, epoch)?;
    }
    Ok(())
}

/// This function checks the body contains no duplicated inputs or outputs.
///
/// Inputs and outputs are deduplicated by their (canonical) output hash in a single linear pass. This does not rely on
/// the body being sorted: the `sorted` flag is `#[borsh(skip)]` and so is always false for a body deserialized from the
/// wire or database, which is exactly the block-sync and propagation case. Two inputs spending the same output are a
/// duplicate regardless of their signatures; the stricter `TransactionInput` equality (which also compares the
/// signature and script input data) is enforced by the sorted-and-unique consensus check.
pub fn verify_no_duplicated_inputs_outputs(body: &AggregateBody) -> Result<(), ValidationError> {
    let mut seen_inputs = HashSet::with_capacity(body.inputs().len());
    if !body
        .inputs()
        .iter()
        .all(|input| seen_inputs.insert(input.output_hash()))
    {
        warn!(
            target: LOG_TARGET,
            "AggregateBody validation failed due to double input"
        );
        return Err(ValidationError::UnsortedOrDuplicateInput);
    }
    let mut seen_outputs = HashSet::with_capacity(body.outputs().len());
    if !body.outputs().iter().all(|output| seen_outputs.insert(output.hash())) {
        warn!(
            target: LOG_TARGET,
            "AggregateBody validation failed due to double output"
        );
        return Err(ValidationError::UnsortedOrDuplicateOutput);
    }
    Ok(())
}

/// Ensures the body does not contain more than one validator node registration, or more than one validator node exit,
/// for the same validator node (scoped by sidechain id).
///
/// `check_validator_node_registration` only rejects a registration that duplicates one already in the validator node
/// set as of the *parent* block. It cannot see other registrations in the same body. Without this check, a single block
/// carrying two registrations for the same validator node would pass validation and then fail when the second
/// registration is applied to the validator node set (the set is keyed by sidechain id + public key and inserted with
/// `NO_OVERWRITE`), aborting the block at commit time rather than rejecting it cleanly during validation.
///
/// Exits have the same problem: `check_validator_node_exit` checks each exit against the parent state only, and the
/// first exit applied moves the validator out of the registered set, so a second exit for the same validator in the
/// same body would fail at commit time (`ValidatorNodeStore::exit` returns `ValueNotFound`).
// The `mutable_key_type` lint fires because `CompressedPublicKey` caches its decompressed form in a `OnceLock`. That
// interior mutability does not affect the `Hash`/`Eq` used here, so the set behaves correctly.
#[allow(clippy::mutable_key_type)]
pub fn verify_no_duplicate_validator_node_registrations(body: &AggregateBody) -> Result<(), ValidationError> {
    let mut seen_registrations = HashSet::new();
    let mut seen_exits = HashSet::new();
    for output in body.outputs() {
        let Some(sidechain_features) = output.features.sidechain_feature.as_ref() else {
            continue;
        };
        if let Some(vn_reg) = sidechain_features.validator_node_registration() &&
            !seen_registrations.insert((sidechain_features.sidechain_public_key(), vn_reg.public_key()))
        {
            warn!(
                target: LOG_TARGET,
                "AggregateBody validation failed due to duplicate validator node registration for {}",
                vn_reg.public_key()
            );
            return Err(ValidationError::DuplicateValidatorNodeRegistration {
                public_key: vn_reg.public_key().to_string(),
            });
        }
        if let Some(exit) = sidechain_features.validator_node_exit() &&
            !seen_exits.insert((sidechain_features.sidechain_public_key(), exit.public_key()))
        {
            warn!(
                target: LOG_TARGET,
                "AggregateBody validation failed due to duplicate validator node exit for {}",
                exit.public_key()
            );
            return Err(ValidationError::DuplicateValidatorNodeExit {
                public_key: exit.public_key().to_string(),
            });
        }
    }
    Ok(())
}

/// This function checks the total burned sum in the header ensuring that every burned output is counted in the total
/// sum.
#[allow(clippy::mutable_key_type)]
pub fn check_total_burned(body: &AggregateBody) -> Result<(), ValidationError> {
    let mut burned_outputs = HashSet::new();
    for output in body.outputs() {
        if output.is_burned() {
            // we dont care about duplicate commitments are they should have already been checked
            burned_outputs.insert(output.commitment.clone());
        }
    }
    for kernel in body.kernels() {
        if !kernel.is_burned() && kernel.burn_commitment.is_some() {
            return Err(ValidationError::InvalidBurnError(
                "Non-burn kernel must not have a burn commitment".to_string(),
            ));
        }
        if kernel.is_burned() && !burned_outputs.remove(kernel.get_burn_commitment()?) {
            return Err(ValidationError::InvalidBurnError(
                "Burned kernel does not match burned output".to_string(),
            ));
        }
    }

    if !burned_outputs.is_empty() {
        return Err(ValidationError::InvalidBurnError(
            "Burned output has no matching burned kernel".to_string(),
        ));
    }
    Ok(())
}

/// Checks that all the timelocks in the body pass, i.e. kernel lock heights and input maturities. `current_height` is
/// the height the body would be mined at: the block's own height, or for the mempool the height after the tip.
pub fn verify_timelocks(body: &AggregateBody, current_height: u64) -> Result<(), ValidationError> {
    if body.min_spendable_height()? > current_height {
        warn!(
            target: LOG_TARGET,
            "AggregateBody has a min spend height higher than the height it would be mined at"
        );
        return Err(ValidationError::MaturityError);
    }
    Ok(())
}

/// Checks height- and chain-independent spend rules for a hydrated input.
pub(crate) fn check_input_spend_rules(input: &TransactionInput) -> Result<(), ValidationError> {
    match &input.spent_output {
        SpentOutput::OutputHash(_) => Err(TransactionError::CompactInputMissingData("features".to_string()).into()),
        SpentOutput::OutputData { features, .. } => match features.output_type {
            OutputType::Standard | OutputType::Coinbase | OutputType::ValidatorNodeExit => Ok(()),
            OutputType::ValidatorNodeRegistration => {
                if features.validator_node_registration().is_none() {
                    return Err(ValidationError::OutputTypeNotMatchSidechainData {
                        output_type: features.output_type,
                        details: "Expected OutputType::ValidatorNodeRegistration to have validator node registration \
                                  sidechain data"
                            .to_string(),
                    });
                }
                Ok(())
            },
            OutputType::Burn => Err(ValidationError::OutputSpendRuleDisallow {
                output_type: features.output_type,
                details: "Burn outputs cannot be spent".to_string(),
            }),
            OutputType::CodeTemplateRegistration => Err(ValidationError::OutputSpendRuleDisallow {
                output_type: features.output_type,
                details: "CodeTemplateRegistration cannot be spent".to_string(),
            }),
            OutputType::SidechainCheckpoint => Err(ValidationError::OutputSpendRuleDisallow {
                output_type: features.output_type,
                details: "SidechainCheckpoint cannot be spent".to_string(),
            }),
            OutputType::SidechainProof => Err(ValidationError::OutputSpendRuleDisallow {
                output_type: features.output_type,
                details: "SidechainProof cannot be spent".to_string(),
            }),
        },
    }
}

/// If applicable, check any spend rules for output features including sidechain features. `vn_epoch` is the epoch the
/// spend is evaluated in: the block's epoch, or for the mempool the epoch of the next block (see
/// `validate_transaction_body`).
fn check_output_feature_rules_for_input<B: BlockchainBackend>(
    db: &B,
    vn_epoch: VnEpoch,
    input: &TransactionInput,
) -> Result<(), ValidationError> {
    check_input_spend_rules(input)?;
    if let SpentOutput::OutputData {
        features, commitment, ..
    } = &input.spent_output &&
        features.output_type == OutputType::ValidatorNodeRegistration
    {
        // Locks the registration funds from registration until the validator node's exit has taken
        // effect (see `check_validator_node_registration_spend`).
        let reg =
            features
                .validator_node_registration()
                .ok_or_else(|| ValidationError::OutputTypeNotMatchSidechainData {
                    output_type: features.output_type,
                    details: "Expected OutputType::ValidatorNodeRegistration to have validator node registration \
                              sidechain data"
                        .to_string(),
                })?;
        check_validator_node_registration_spend(db, reg, features.sidechain_id(), commitment, vn_epoch)?;
    }
    Ok(())
}

/// A validator node registration output (`commitment`) cannot be spent while the validator node it registered is
/// active or has an exit pending; it is spendable while the registration is still pending activation (which cancels
/// the registration) and again once the validator node's exit epoch is reached. Specifically, the spend is rejected if:
/// - the registration output is not (yet) in the chain's unspent set: it is created in the same body or is still in the
///   mempool, so it is about to create an entry;
/// - a registered validator node entry created by this output exists and is active in `epoch` (`activation_epoch <=
///   epoch`);
/// - an exit of the entry created by this output is queued for an epoch after `epoch` (not yet taken effect).
///
/// Both entry checks match on the commitment, so only this registration instance locks the output: a later
/// registration of the same validator node (possibly by a third party replaying the registration) does not.
///
/// Spending a pending registration cancels it: committing the spend removes the entry (recording it so a rewind can
/// restore it). Spending a registration whose exit has taken effect does not touch the validator node set.
fn check_validator_node_registration_spend<B: BlockchainBackend>(
    db: &B,
    reg: &ValidatorNodeRegistration,
    sidechain_id: Option<&SideChainId>,
    commitment: &CompressedCommitment,
    epoch: VnEpoch,
) -> Result<(), ValidationError> {
    let sidechain_pk = sidechain_id.map(|id| id.public_key());
    let reject = |reason: &str| {
        Err(ValidationError::OutputSpendRuleDisallow {
            output_type: OutputType::ValidatorNodeRegistration,
            details: format!(
                "Validator node registration {} cannot be spent: {reason}",
                reg.public_key()
            ),
        })
    };
    if db.fetch_unspent_output_hash_by_commitment(commitment)?.is_none() {
        return reject("the registration output is not mined yet");
    }
    if db
        .fetch_validator_node_entry(sidechain_pk, reg.public_key())?
        .is_some_and(|entry| entry.commitment == *commitment && entry.activation_epoch <= epoch)
    {
        return reject("the validator node is active");
    }
    if db.validator_node_has_pending_exit(sidechain_pk, reg.public_key(), commitment, epoch)? {
        return reject("the validator node's exit has not taken effect yet");
    }
    Ok(())
}

#[cfg(test)]
mod test {
    use std::sync::Arc;

    use tari_common::configuration::Network;
    use tari_common_types::types::{CompressedCommitment, CompressedPublicKey, FixedHash, PrivateKey};
    use tari_crypto::keys::SecretKey;
    use tari_transaction_components::{
        BanPeriod,
        test_helpers::create_signature,
        transaction_components::{
            KernelFeatures,
            OutputFeatures,
            TransactionKernel,
            TransactionOutput,
            ValidatorNodeSignature,
        },
    };

    use super::*;
    use crate::{
        block_spec,
        test_helpers::{
            BlockSpec,
            blockchain::{TempDatabase, TestBlockchain},
        },
    };

    const NETWORK: u8 = 0x10;

    fn registration_output(vn_secret_key: &PrivateKey) -> TransactionOutput {
        let claim_public_key = CompressedPublicKey::from_secret_key(vn_secret_key);
        let max_epoch = VnEpoch(10);
        let signature =
            ValidatorNodeSignature::sign_for_registration(vn_secret_key, NETWORK, None, &claim_public_key, max_epoch);
        TransactionOutput {
            features: OutputFeatures::for_validator_node_registration(signature, claim_public_key, None, max_epoch),
            ..Default::default()
        }
    }

    #[test]
    fn it_allows_distinct_validator_node_registrations() {
        let outputs = vec![
            registration_output(&PrivateKey::random(&mut rand::rng())),
            registration_output(&PrivateKey::random(&mut rand::rng())),
            // A non-registration output should be ignored.
            TransactionOutput::default(),
        ];
        let body = AggregateBody::new_unsorted(vec![], outputs, vec![]);
        assert!(verify_no_duplicate_validator_node_registrations(&body).is_ok());
    }

    #[test]
    fn it_rejects_two_registrations_for_the_same_validator_node() {
        // Two distinct outputs (different commitments) registering the same validator node public key. Each passes the
        // chain-state check individually but they collide when applied to the validator node set.
        let vn_secret_key = PrivateKey::random(&mut rand::rng());
        let outputs = vec![registration_output(&vn_secret_key), registration_output(&vn_secret_key)];
        let body = AggregateBody::new_unsorted(vec![], outputs, vec![]);
        let err = verify_no_duplicate_validator_node_registrations(&body).unwrap_err();
        assert!(matches!(
            err,
            ValidationError::DuplicateValidatorNodeRegistration { .. }
        ));
    }

    fn exit_output(vn_secret_key: &PrivateKey, max_epoch: VnEpoch) -> TransactionOutput {
        let signature = ValidatorNodeSignature::sign_for_exit(vn_secret_key, NETWORK, None, VnEpoch(0), max_epoch);
        TransactionOutput {
            features: OutputFeatures::for_validator_node_exit(signature, None, VnEpoch(0), max_epoch),
            ..Default::default()
        }
    }

    #[test]
    fn it_allows_distinct_validator_node_exits() {
        let outputs = vec![
            exit_output(&PrivateKey::random(&mut rand::rng()), VnEpoch(10)),
            exit_output(&PrivateKey::random(&mut rand::rng()), VnEpoch(10)),
        ];
        let body = AggregateBody::new_unsorted(vec![], outputs, vec![]);
        assert!(verify_no_duplicate_validator_node_registrations(&body).is_ok());
    }

    #[test]
    fn it_rejects_two_exits_for_the_same_validator_node() {
        // Two distinct exit outputs for the same validator node. Each passes the chain-state check individually (the
        // validator is in the registered set as of the parent block), but the second fails when applied at commit
        // time because the first has already moved the validator into the exit queue.
        let vn_secret_key = PrivateKey::random(&mut rand::rng());
        let outputs = vec![
            exit_output(&vn_secret_key, VnEpoch(10)),
            exit_output(&vn_secret_key, VnEpoch(11)),
        ];
        let body = AggregateBody::new_unsorted(vec![], outputs, vec![]);
        let err = verify_no_duplicate_validator_node_registrations(&body).unwrap_err();
        assert!(matches!(err, ValidationError::DuplicateValidatorNodeExit { .. }));
    }

    #[test]
    fn it_allows_a_registration_and_an_exit_for_the_same_validator_node() {
        // Registrations and exits are deduplicated separately; whether the pair is valid is decided against the chain
        // state by `check_validator_node_registration` / `check_validator_node_exit`.
        let vn_secret_key = PrivateKey::random(&mut rand::rng());
        let outputs = vec![
            registration_output(&vn_secret_key),
            exit_output(&vn_secret_key, VnEpoch(10)),
        ];
        let body = AggregateBody::new_unsorted(vec![], outputs, vec![]);
        assert!(verify_no_duplicate_validator_node_registrations(&body).is_ok());
    }

    fn random_commitment() -> CompressedCommitment {
        let public_key = CompressedPublicKey::from_secret_key(&PrivateKey::random(&mut rand::rng()));
        CompressedCommitment::from_public_key(public_key.to_public_key().unwrap())
    }

    fn burn_kernel(burn_commitment: CompressedCommitment) -> TransactionKernel {
        TransactionKernel {
            features: KernelFeatures::BURN_KERNEL,
            burn_commitment: Some(burn_commitment),
            ..Default::default()
        }
    }

    #[test]
    fn it_allows_a_single_burn_commitment_not_in_the_db() {
        let db = TempDatabase::new();
        let body = AggregateBody::new_unsorted(vec![], vec![], vec![burn_kernel(random_commitment())]);
        assert!(validate_burn_commitment_not_in_db(&body, &db).is_ok());
    }

    #[test]
    fn it_allows_distinct_burn_commitments_in_one_block() {
        let db = TempDatabase::new();
        let body = AggregateBody::new_unsorted(vec![], vec![], vec![
            burn_kernel(random_commitment()),
            burn_kernel(random_commitment()),
        ]);
        assert!(validate_burn_commitment_not_in_db(&body, &db).is_ok());
    }

    #[test]
    fn it_rejects_two_burns_with_the_same_commitment_in_one_block() {
        let db = TempDatabase::new();
        let commitment = random_commitment();
        let body = AggregateBody::new_unsorted(vec![], vec![], vec![
            burn_kernel(commitment.clone()),
            burn_kernel(commitment),
        ]);
        let err = validate_burn_commitment_not_in_db(&body, &db).unwrap_err();
        assert!(matches!(err, ValidationError::InvalidBurnError(_)));
    }

    #[test]
    fn check_total_burned_rejects_burn_commitment_on_non_burn_kernel() {
        let kernel = TransactionKernel {
            features: KernelFeatures::empty(),
            burn_commitment: Some(random_commitment()),
            ..Default::default()
        };
        let body = AggregateBody::new_unsorted(vec![], vec![], vec![kernel]);
        let err = check_total_burned(&body).unwrap_err();
        assert!(matches!(err, ValidationError::InvalidBurnError(_)));
    }

    #[tokio::test]
    async fn chain_linked_validation_rejects_kernel_excess_already_in_chain() {
        let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
        let mut blockchain = TestBlockchain::create(rules.clone());
        let (block, _) = blockchain.add_next_tip(block_spec!("A")).unwrap();
        let mined_kernel = block.block().body.kernels().first().unwrap().clone();
        let tip_header = block.header().clone();
        let next_header = blockchain.create_next_tip(BlockSpec::new()).0.header().clone();
        let validator = AggregateBodyChainLinkedValidator::new(rules);
        let db = blockchain.db().db_read_access().unwrap();

        let other_sig = create_signature(
            PrivateKey::random(&mut rand::rng()),
            0.into(),
            0,
            KernelFeatures::empty(),
        );
        let same_excess = TransactionKernel {
            excess_sig: other_sig,
            ..mined_kernel.clone()
        };
        let body = AggregateBody::new_unsorted(vec![], vec![], vec![same_excess]);
        let err = validator
            .validate_transaction_body(&body, &tip_header, &*db)
            .unwrap_err();
        assert!(matches!(err, ValidationError::KernelExcessAlreadyInChain(_)));
        assert_eq!(err.get_ban_reason().unwrap().ban_duration, BanPeriod::Long);
        let err = validator.validate(&body, &next_header, &*db).unwrap_err();
        assert!(matches!(err, ValidationError::KernelExcessAlreadyInChain(_)));

        let body = AggregateBody::new_unsorted(vec![], vec![], vec![mined_kernel]);
        let err = validator
            .validate_transaction_body(&body, &tip_header, &*db)
            .unwrap_err();
        assert!(matches!(err, ValidationError::DuplicateKernelError(_)));
    }

    fn kernel_locked_at(lock_height: u64) -> TransactionKernel {
        TransactionKernel {
            lock_height,
            excess_sig: create_signature(
                PrivateKey::random(&mut rand::rng()),
                0.into(),
                lock_height,
                KernelFeatures::empty(),
            ),
            ..Default::default()
        }
    }

    fn input_maturing_at(maturity: u64) -> TransactionInput {
        let output = TransactionOutput {
            features: OutputFeatures {
                maturity,
                ..Default::default()
            },
            ..Default::default()
        };
        TransactionInput::new_current_version(
            SpentOutput::create_from_output(output),
            Default::default(),
            Default::default(),
        )
    }

    #[test]
    fn block_timelocks_are_checked_at_the_block_height() {
        let height = 10;
        let at = |lock| AggregateBody::new_unsorted(vec![], vec![], vec![kernel_locked_at(lock)]);
        verify_timelocks(&at(height), height).unwrap();
        let err = verify_timelocks(&at(height + 1), height).unwrap_err();
        assert!(matches!(err, ValidationError::MaturityError));

        let at = |maturity| AggregateBody::new_unsorted(vec![input_maturing_at(maturity)], vec![], vec![]);
        verify_timelocks(&at(height), height).unwrap();
        let err = verify_timelocks(&at(height + 1), height).unwrap_err();
        assert!(matches!(err, ValidationError::MaturityError));
    }

    #[tokio::test]
    async fn mempool_timelocks_are_checked_at_the_next_height() {
        let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
        let mut blockchain = TestBlockchain::create(rules.clone());
        let (block, _) = blockchain.add_next_tip(block_spec!("A")).unwrap();
        let tip_header = block.header().clone();
        let tip = tip_header.height;
        let validator = AggregateBodyChainLinkedValidator::new(rules);
        let db = blockchain.db().db_read_access().unwrap();

        let body = AggregateBody::new_unsorted(vec![], vec![], vec![kernel_locked_at(tip + 1)]);
        validator.validate_transaction_body(&body, &tip_header, &*db).unwrap();
        // A kernel-only body passes every check before `verify_timelocks`, so this rejection comes from it
        let body = AggregateBody::new_unsorted(vec![], vec![], vec![kernel_locked_at(tip + 2)]);
        let err = validator
            .validate_transaction_body(&body, &tip_header, &*db)
            .unwrap_err();
        assert!(matches!(err, ValidationError::MaturityError));
    }

    #[tokio::test]
    async fn block_body_timelocks_are_checked_at_the_header_height() {
        let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
        let mut blockchain = TestBlockchain::create(rules.clone());
        let (block, _) = blockchain.add_next_tip(block_spec!("A")).unwrap();
        let header = block.header().clone();
        let height = header.height;
        let constants = rules.consensus_constants(height).clone();
        let validator = AggregateBodyChainLinkedValidator::new(rules);
        let db = blockchain.db().db_read_access().unwrap();

        let body = AggregateBody::new_unsorted(vec![], vec![], vec![kernel_locked_at(height)]);
        validator.validate_body(&body, &*db, &constants, &header).unwrap();
        let body = AggregateBody::new_unsorted(vec![], vec![], vec![kernel_locked_at(height + 1)]);
        let err = validator.validate_body(&body, &*db, &constants, &header).unwrap_err();
        assert!(matches!(err, ValidationError::MaturityError));
    }

    mod duplicated_inputs_outputs {
        use tari_script::{ExecutionStack, StackItem, script};

        use super::*;

        fn output_with(commitment: CompressedCommitment, script: tari_script::TariScript) -> TransactionOutput {
            TransactionOutput {
                commitment,
                script,
                ..Default::default()
            }
        }

        fn input_spending(output: &TransactionOutput, input_data: ExecutionStack) -> TransactionInput {
            TransactionInput::new_current_version(
                SpentOutput::create_from_output(output.clone()),
                input_data,
                Default::default(),
            )
        }

        #[test]
        fn it_allows_distinct_inputs_and_outputs() {
            let outputs = vec![
                output_with(random_commitment(), script!(Nop).unwrap()),
                output_with(random_commitment(), script!(Nop).unwrap()),
            ];
            let inputs = outputs
                .iter()
                .map(|o| input_spending(o, ExecutionStack::default()))
                .collect();
            let body = AggregateBody::new_unsorted(inputs, outputs, vec![]);
            verify_no_duplicated_inputs_outputs(&body).unwrap();
        }

        #[test]
        fn it_rejects_two_identical_outputs() {
            let output = output_with(random_commitment(), script!(Nop).unwrap());
            let body = AggregateBody::new_unsorted(vec![], vec![output.clone(), output], vec![]);
            let err = verify_no_duplicated_inputs_outputs(&body).unwrap_err();
            assert!(matches!(err, ValidationError::UnsortedOrDuplicateOutput));
        }

        #[test]
        fn it_rejects_duplicates_in_an_unsorted_body() {
            // The `sorted` flag is `#[borsh(skip)]`, so a body off the wire always arrives with `sorted == false`.
            // The check must not depend on it, and must not depend on the duplicates being adjacent either.
            let commitment = random_commitment();
            let duplicated = output_with(commitment, script!(Nop).unwrap());
            let mut outputs = vec![
                duplicated.clone(),
                output_with(random_commitment(), script!(Nop).unwrap()),
                output_with(random_commitment(), script!(Nop).unwrap()),
                duplicated,
            ];
            outputs.reverse();
            let body = AggregateBody::new_unsorted(vec![], outputs, vec![]);
            assert!(!body.is_sorted());
            let err = verify_no_duplicated_inputs_outputs(&body).unwrap_err();
            assert!(matches!(err, ValidationError::UnsortedOrDuplicateOutput));
        }

        #[test]
        fn it_rejects_two_inputs_spending_the_same_output_with_different_witnesses() {
            // Exactly the shape a competing double spend takes: same output hash, different script input data. The
            // inputs are deduplicated on the output they spend, so the differing witness must not hide the duplicate.
            let output = output_with(random_commitment(), script!(Nop).unwrap());
            let input = input_spending(&output, ExecutionStack::default());
            let twin = input_spending(&output, ExecutionStack::new(vec![StackItem::Number(1)]));
            assert_ne!(input.canonical_hash(), twin.canonical_hash());

            let body = AggregateBody::new_unsorted(vec![input, twin], vec![], vec![]);
            let err = verify_no_duplicated_inputs_outputs(&body).unwrap_err();
            assert!(matches!(err, ValidationError::UnsortedOrDuplicateInput));
        }

        #[test]
        fn it_does_not_catch_two_outputs_that_share_only_a_commitment() {
            // This check deduplicates outputs by hash, so two outputs with the same commitment but different scripts
            // hash differently and pass here. Commitment uniqueness within a body is enforced by
            // `check_sorting_and_duplicates` in the internal consistency validator, which orders outputs on the
            // commitment alone. This test pins the division of responsibility: if it ever starts failing, the
            // hash-based check has been tightened and this is the weaker of the two guarantees, not a regression.
            let commitment = random_commitment();
            let output = output_with(commitment.clone(), script!(Nop).unwrap());
            let twin = output_with(commitment, script!(Nop Nop).unwrap());
            assert_ne!(output.hash(), twin.hash());

            let body = AggregateBody::new_unsorted(vec![], vec![output, twin], vec![]);
            verify_no_duplicated_inputs_outputs(&body).unwrap();
        }
    }

    #[test]
    fn compact_input_in_find_unknown_inputs_returns_error_without_panicking() {
        let db = TempDatabase::new();
        let compact_input = TransactionInput::new_current_version(
            SpentOutput::OutputHash(FixedHash::from([5u8; 32])),
            Default::default(),
            Default::default(),
        );
        let body = AggregateBody::new_unsorted(vec![compact_input], vec![], vec![]);
        let err = find_unknown_inputs(&db, VnEpoch(0), &body, false).unwrap_err();
        assert!(matches!(
            err,
            ValidationError::TransactionError(TransactionError::CompactInputMissingData(_))
        ));
    }

    #[test]
    fn duplicate_kernels_in_body_query_backend_at_most_once_per_distinct_key() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use crate::validation::test::HookedBackend;

        let sig_queries = Arc::new(AtomicUsize::new(0));
        let excess_queries = Arc::new(AtomicUsize::new(0));
        let sig_counter = sig_queries.clone();
        let excess_counter = excess_queries.clone();
        let mut backend = HookedBackend::new(TempDatabase::new());
        backend.on_fetch_kernel_by_excess_sig = Some(Arc::new(move |inner, sig| {
            sig_counter.fetch_add(1, Ordering::SeqCst);
            inner.fetch_kernel_by_excess_sig(sig)
        }));
        backend.on_fetch_kernel_by_excess = Some(Arc::new(move |inner, excess| {
            excess_counter.fetch_add(1, Ordering::SeqCst);
            inner.fetch_kernel_by_excess(excess)
        }));

        let shared_excess = random_commitment();
        let k1 = TransactionKernel {
            excess: shared_excess.clone(),
            excess_sig: create_signature(
                PrivateKey::random(&mut rand::rng()),
                0.into(),
                0,
                KernelFeatures::empty(),
            ),
            ..Default::default()
        };
        let k2 = TransactionKernel {
            excess: shared_excess,
            excess_sig: create_signature(
                PrivateKey::random(&mut rand::rng()),
                0.into(),
                0,
                KernelFeatures::empty(),
            ),
            ..Default::default()
        };
        let body = AggregateBody::new_unsorted(vec![], vec![], vec![k1.clone(), k1.clone(), k1, k2.clone(), k2]);

        validate_excess_sig_not_in_db(&body, &backend).unwrap();
        validate_excess_not_in_db(&body, &backend).unwrap();

        assert_eq!(sig_queries.load(Ordering::SeqCst), 2);
        assert_eq!(excess_queries.load(Ordering::SeqCst), 1);
    }
}
