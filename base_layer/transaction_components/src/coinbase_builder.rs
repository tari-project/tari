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
//
use log::*;
use tari_common_types::{
    tari_address::TariAddress,
    types::{CompressedCommitment, PrivateKey},
};
use tari_script::{ExecutionStack, TariScript, push_pubkey_script};
use tari_utilities::ByteArrayError;
use thiserror::Error;

use crate::{
    consensus::{
        ConsensusConstants,
        emission::{Emission, EmissionSchedule},
    },
    helpers::borsh::SerializedSize,
    key_manager::{TariKeyId, TransactionKeyManagerInterface, TxoStage, error::KeyManagerError},
    tari_amount::MicroMinotari,
    transaction_components::{
        CoinBaseExtra,
        CoreTransactionBuilder,
        KernelBuilder,
        KernelFeatures,
        OutputFeatures,
        OutputType,
        RangeProofType,
        Transaction,
        TransactionError,
        TransactionKernel,
        TransactionKernelVersion,
        TransactionOutput,
        TransactionOutputVersion,
        WalletOutput,
        covenants::Covenant,
        memo_field::{MemoField, TxType},
    },
};

pub const LOG_TARGET: &str = "c::tx::coinbase_builder";

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum CoinbaseBuildError {
    #[error("The block height for this coinbase transaction wasn't provided")]
    MissingBlockHeight,
    #[error("The value for the coinbase transaction is missing")]
    MissingFees,
    #[error("The private nonce for this coinbase transaction wasn't provided")]
    MissingNonce,
    #[error("The spend key for this coinbase transaction wasn't provided")]
    MissingSpendKey,
    #[error("The script key for this coinbase transaction wasn't provided")]
    MissingScriptKey,
    #[error("The script for this coinbase transaction wasn't provided")]
    MissingScript,
    #[error("The range proof type for this coinbase transaction wasn't provided")]
    MissingRangeProofType,
    #[error("The wallet public view key for this coinbase transaction wasn't provided")]
    MissingWalletPublicViewKey,
    #[error("The encryption key for this coinbase transaction wasn't provided")]
    MissingEncryptionKey,
    #[error("The sender offset key for this coinbase transaction wasn't provided")]
    MissingSenderOffsetKey,
    #[error("The value encryption was not succeed")]
    ValueEncryptionFailed,
    #[error("An error occurred building the final transaction: `{0}`")]
    BuildError(String),
    #[error("Some inconsistent data was given to the builder. This transaction is not valid")]
    InvalidTransaction,
    #[error("Unable to produce a spender offset key from spend key hash")]
    InvalidSenderOffsetKey,
    #[error("An invalid transaction has been encountered: {0}")]
    TransactionError(#[from] TransactionError),
    #[error("Key manager error: {0}")]
    KeyManagerError(String),
    #[error("Key manager service error: `{0}`")]
    KeyManagerServiceError(String),
    #[error("Conversion error: {0}")]
    ByteArrayError(String),
    #[error("Invalid coinbase request: {0}")]
    InvalidCoinbaseRequest(String),
}

impl From<ByteArrayError> for CoinbaseBuildError {
    fn from(err: ByteArrayError) -> Self {
        CoinbaseBuildError::ByteArrayError(err.to_string())
    }
}

impl From<KeyManagerError> for CoinbaseBuildError {
    fn from(err: KeyManagerError) -> Self {
        CoinbaseBuildError::KeyManagerError(err.to_string())
    }
}

pub struct CoinbaseBuilder<TKeyManagerInterface> {
    key_manager: TKeyManagerInterface,
    block_height: Option<u64>,
    fees: Option<MicroMinotari>,
    commitment_mask_key_id: Option<TariKeyId>,
    script_key_id: Option<TariKeyId>,
    encryption_key_id: Option<TariKeyId>,
    sender_offset_key_id: Option<TariKeyId>,
    script: Option<TariScript>,
    covenant: Covenant,
    extra: Option<CoinBaseExtra>,
    range_proof_type: Option<RangeProofType>,
}

impl<TKeyManagerInterface> CoinbaseBuilder<TKeyManagerInterface>
where TKeyManagerInterface: TransactionKeyManagerInterface
{
    /// Start building a new Coinbase transaction. From here you can build the transaction piecemeal with the builder
    /// methods.
    pub fn new(key_manager: TKeyManagerInterface) -> Self {
        CoinbaseBuilder {
            key_manager,
            block_height: None,
            fees: None,
            commitment_mask_key_id: None,
            script_key_id: None,
            encryption_key_id: None,
            sender_offset_key_id: None,
            script: None,
            covenant: Covenant::default(),
            extra: None,
            range_proof_type: None,
        }
    }

    /// Assign the block height. This is used to determine the coinbase maturity and reward.
    pub fn with_block_height(mut self, height: u64) -> Self {
        self.block_height = Some(height);
        self
    }

    /// Indicates the sum total of all fees that the coinbase transaction earns, over and above the block reward
    pub fn with_fees(mut self, value: MicroMinotari) -> Self {
        self.fees = Some(value);
        self
    }

    /// Provides the commitment mask key ID for this transaction.
    pub fn with_commitment_mask_id(mut self, key: TariKeyId) -> Self {
        self.commitment_mask_key_id = Some(key);
        self
    }

    /// Provides the script key ID for this transaction. This will usually be provided by a miner's wallet
    /// instance.
    pub fn with_script_key_id(mut self, key: TariKeyId) -> Self {
        self.script_key_id = Some(key);
        self
    }

    /// Provides the encryption key ID for this transaction. This will usually be provided by a Diffie-Hellman shared
    /// secret.
    pub fn with_encryption_key_id(mut self, key: TariKeyId) -> Self {
        self.encryption_key_id = Some(key);
        self
    }

    /// Provides the sender offset key ID for this transaction. This will usually be provided by a miner's wallet
    /// instance.
    pub fn with_sender_offset_key_id(mut self, key: TariKeyId) -> Self {
        self.sender_offset_key_id = Some(key);
        self
    }

    /// Provides the script for this transaction, usually by a miner's wallet instance.
    pub fn with_script(mut self, script: TariScript) -> Self {
        self.script = Some(script);
        self
    }

    /// Set the covenant for this transaction.
    pub fn with_covenant(mut self, covenant: Covenant) -> Self {
        self.covenant = covenant;
        self
    }

    /// Provide some arbitrary additional information that will be stored in the coinbase output's `coinbase_extra`
    /// field.
    pub fn with_extra(mut self, extra: CoinBaseExtra) -> Self {
        self.extra = Some(extra);
        self
    }

    /// Provide some arbitrary additional information that will be stored in the coinbase output's `coinbase_extra`
    /// field.
    pub fn with_range_proof_type(mut self, range_proof_type: RangeProofType) -> Self {
        self.range_proof_type = Some(range_proof_type);
        self
    }

    /// Try and construct a Coinbase Transaction. The block reward is taken from the emission curve for the current
    /// block height. The other parameters (keys, nonces etc.) are provided by the caller. Other data is
    /// automatically set: Coinbase transactions have an offset of zero, no fees, the `COINBASE_OUTPUT` flags are set
    /// on the output and kernel, and the maturity schedule is set from the consensus rules.
    pub fn build(
        self,
        constants: &ConsensusConstants,
        emission_schedule: &EmissionSchedule,
        payment_id: MemoField,
    ) -> Result<(Transaction, WalletOutput), CoinbaseBuildError> {
        let height = self.block_height.ok_or(CoinbaseBuildError::MissingBlockHeight)?;
        let reward = emission_schedule.block_reward(height);
        self.build_with_reward(constants, reward, payment_id)
    }

    /// Try and construct a Coinbase Transaction while specifying the block reward. The other parameters (keys, nonces
    /// etc.) are provided by the caller. Other data is automatically set: Coinbase transactions have an offset of
    /// zero, no fees, the `COINBASE_OUTPUT` flags are set on the output and kernel, and the maturity schedule is
    /// set from the consensus rules.
    #[allow(clippy::too_many_lines)]
    #[allow(clippy::erasing_op)] // This is for 0 * uT
    pub fn build_with_reward(
        self,
        constants: &ConsensusConstants,
        block_reward: MicroMinotari,
        payment_id: MemoField,
    ) -> Result<(Transaction, WalletOutput), CoinbaseBuildError> {
        // gets tx details
        let height = self.block_height.ok_or(CoinbaseBuildError::MissingBlockHeight)?;
        let total_reward = block_reward
            .checked_add(self.fees.ok_or(CoinbaseBuildError::MissingFees)?)
            .ok_or_else(|| CoinbaseBuildError::BuildError("Coinbase reward plus fees overflows".to_string()))?;
        let commitment_mask_key_id = self.commitment_mask_key_id.ok_or(CoinbaseBuildError::MissingSpendKey)?;
        let script_key_id = self.script_key_id.ok_or(CoinbaseBuildError::MissingScriptKey)?;
        let encryption_key_id = self.encryption_key_id.ok_or(CoinbaseBuildError::MissingEncryptionKey)?;
        let sender_offset_key_id = self
            .sender_offset_key_id
            .ok_or(CoinbaseBuildError::MissingSenderOffsetKey)?;
        let covenant = self.covenant;
        let script = self.script.ok_or(CoinbaseBuildError::MissingScript)?;
        let range_proof_type = self.range_proof_type.ok_or(CoinbaseBuildError::MissingRangeProofType)?;

        if !constants.permitted_output_types().contains(&OutputType::Coinbase) {
            return Err(CoinbaseBuildError::BuildError(
                "Coinbase output type is not permitted by consensus constants".to_string(),
            ));
        }
        let permitted_rp_types = constants
            .permitted_range_proof_types()
            .iter()
            .find(|(t, _)| *t == OutputType::Coinbase)
            .map(|(_, types)| types.as_slice())
            .unwrap_or_default();
        if !permitted_rp_types.contains(&range_proof_type) {
            return Err(CoinbaseBuildError::BuildError(format!(
                "Range proof type {range_proof_type} is not permitted for coinbase outputs"
            )));
        }
        let max_extra = constants.coinbase_output_features_extra_max_length() as usize;
        if let Some(ref extra) = self.extra &&
            extra.len() > max_extra
        {
            return Err(CoinbaseBuildError::InvalidCoinbaseRequest(format!(
                "the coinbase extra is {} bytes, more than the {max_extra} bytes allowed",
                extra.len()
            )));
        }
        let script_size = script
            .get_serialized_size()
            .map_err(|e| CoinbaseBuildError::BuildError(format!("Failed to measure coinbase script size: {e}")))?;
        let max_script_size = constants.max_script_byte_size();
        if script_size > max_script_size {
            return Err(CoinbaseBuildError::BuildError(format!(
                "Coinbase script size {script_size} exceeds maximum {max_script_size}"
            )));
        }
        let max_covenant_tokens = constants.max_covenant_length() as usize;
        if covenant.num_tokens() > max_covenant_tokens {
            return Err(CoinbaseBuildError::BuildError(format!(
                "Coinbase covenant length {} exceeds maximum {max_covenant_tokens}",
                covenant.num_tokens()
            )));
        }
        let max_memo_bytes = constants.max_extra_encrypted_data_byte_size();
        if payment_id.get_size() > max_memo_bytes {
            return Err(CoinbaseBuildError::InvalidCoinbaseRequest(format!(
                "the coinbase memo is {} bytes, more than the {max_memo_bytes} bytes allowed",
                payment_id.get_size()
            )));
        }

        let kernel_features = KernelFeatures::create_coinbase();
        // generate kernel signature
        let kernel_version = TransactionKernelVersion::get_current_version();
        let kernel_message =
            TransactionKernel::build_kernel_signature_message(kernel_version, 0.into(), 0, &kernel_features, &None);
        let public_nonce = self.key_manager.get_random_key(None, None)?;

        let public_commitment_mask_key = self.key_manager.get_public_key_at_key_id(&commitment_mask_key_id)?;

        let kernel_signature = self.key_manager.get_partial_txo_kernel_signature(
            &commitment_mask_key_id,
            &public_nonce.key_id,
            &public_nonce.pub_key,
            &public_commitment_mask_key,
            kernel_version,
            &kernel_message,
            &kernel_features,
            TxoStage::Output,
        )?;

        let excess = CompressedCommitment::from_compressed_key(public_commitment_mask_key);
        // generate tx details
        let value: u64 = total_reward.into();
        let output_features = OutputFeatures::create_coinbase(
            height.saturating_add(constants.coinbase_min_maturity()),
            self.extra,
            range_proof_type,
        );
        let encrypted_data = self.key_manager.encrypt_data_for_recovery(
            &commitment_mask_key_id,
            Some(&encryption_key_id),
            total_reward.into(),
            payment_id.clone(),
        )?;
        let minimum_value_promise = match range_proof_type {
            RangeProofType::BulletProofPlus => MicroMinotari::zero(),
            RangeProofType::RevealedValue => MicroMinotari(value),
        };

        let output_version = TransactionOutputVersion::get_current_version();
        let metadata_message = TransactionOutput::metadata_signature_message_from_parts(
            output_version,
            &script,
            &output_features,
            &covenant,
            &encrypted_data,
            &minimum_value_promise,
        );

        let sender_offset_public_key = self.key_manager.get_public_key_at_key_id(&sender_offset_key_id)?;

        let metadata_sig = self.key_manager.get_metadata_signature(
            &commitment_mask_key_id,
            &value.into(),
            &sender_offset_key_id,
            output_version,
            &metadata_message,
            output_features.range_proof_type,
        )?;

        let wallet_output = WalletOutput::new(
            output_version,
            total_reward,
            commitment_mask_key_id,
            output_features,
            script,
            ExecutionStack::default(),
            script_key_id,
            sender_offset_public_key,
            metadata_sig,
            0,
            covenant,
            encrypted_data,
            minimum_value_promise,
            payment_id,
            &self.key_manager,
        )?;
        let output = wallet_output
            .to_transaction_output()
            .map_err(|e| CoinbaseBuildError::BuildError(e.to_string()))?;
        let kernel = KernelBuilder::new()
            .with_fee(MicroMinotari::zero())
            .with_features(kernel_features)
            .with_lock_height(0)
            .with_excess(&excess)
            .with_signature(kernel_signature)
            .build()
            .map_err(|e| CoinbaseBuildError::BuildError(e.to_string()))?;

        let mut builder = CoreTransactionBuilder::new();
        builder
            .add_output(output)
            // A coinbase must have 0 offset or the reward balance check will fail.
            .add_offset(PrivateKey::default())
            // Coinbase has no script offset https://rfc.tari.com/RFC-0201_TariScript.html#script-offset
            .add_script_offset(PrivateKey::default())
            .with_reward(total_reward)
            .with_kernel(kernel);
        let tx = builder
            .build()
            .map_err(|e| CoinbaseBuildError::BuildError(e.to_string()))?;
        Ok((tx, wallet_output))
    }
}

/// Clients that do not need to spend the wallet output must call this function to generate a coinbase transaction,
/// so that the only way to get access to the funds will be via the Diffie-Hellman shared secret.
pub fn generate_coinbase<KM: TransactionKeyManagerInterface>(
    fee: MicroMinotari,
    reward: MicroMinotari,
    height: u64,
    extra: &CoinBaseExtra,
    key_manager: &KM,
    wallet_payment_address: &TariAddress,
    stealth_payment: bool,
    consensus_constants: &ConsensusConstants,
    range_proof_type: RangeProofType,
    payment_id: MemoField,
) -> Result<(TransactionOutput, TransactionKernel), CoinbaseBuildError> {
    // The script key is not used in the Diffie-Hellmann protocol, so we assign default.
    let script_key_id = TariKeyId::default();
    let (_, coinbase_output, coinbase_kernel, _) = generate_coinbase_with_wallet_output(
        fee,
        reward,
        height,
        extra,
        key_manager,
        &script_key_id,
        wallet_payment_address,
        stealth_payment,
        consensus_constants,
        range_proof_type,
        payment_id,
    )?;
    Ok((coinbase_output, coinbase_kernel))
}

/// Clients that need to spend the wallet output must call this function to generate a coinbase transaction,
/// so that the only way to get access to the funds will be via the Diffie-Hellman shared secret.
/// Check what a coinbase request supplies, before anything is built: the target address (see
/// [`TariAddress::validate_coinbase_target`]) and that the coinbase extra fits the consensus limit.
pub fn validate_coinbase_request(
    wallet_payment_address: &TariAddress,
    extra: &CoinBaseExtra,
    consensus_constants: &ConsensusConstants,
) -> Result<(), CoinbaseBuildError> {
    wallet_payment_address
        .validate_coinbase_target()
        .map_err(|e| CoinbaseBuildError::InvalidCoinbaseRequest(e.to_string()))?;
    let max_extra = consensus_constants.coinbase_output_features_extra_max_length();
    if extra.len() > max_extra as usize {
        return Err(CoinbaseBuildError::InvalidCoinbaseRequest(format!(
            "the coinbase extra is {} bytes, more than the {max_extra} bytes allowed",
            extra.len()
        )));
    }
    let embedded_payment_id = wallet_payment_address.get_memo_field_payment_id_bytes();
    if !embedded_payment_id.is_empty() {
        let memo_len = embedded_payment_id.len().saturating_add(2);
        let max_memo_len = consensus_constants.max_extra_encrypted_data_byte_size();
        if memo_len > max_memo_len {
            return Err(CoinbaseBuildError::InvalidCoinbaseRequest(format!(
                "the coinbase memo is {memo_len} bytes, more than the {max_memo_len} bytes allowed"
            )));
        }
    }
    Ok(())
}

pub fn generate_coinbase_with_wallet_output<KM: TransactionKeyManagerInterface>(
    fee: MicroMinotari,
    reward: MicroMinotari,
    height: u64,
    extra: &CoinBaseExtra,
    key_manager: &KM,
    script_key_id: &TariKeyId,
    wallet_payment_address: &TariAddress,
    stealth_payment: bool,
    consensus_constants: &ConsensusConstants,
    range_proof_type: RangeProofType,
    payment_id: MemoField,
) -> Result<(Transaction, TransactionOutput, TransactionKernel, WalletOutput), CoinbaseBuildError> {
    validate_coinbase_request(wallet_payment_address, extra, consensus_constants)?;
    // Override payment id if the wallet address contains a payment id
    let payment_id = if wallet_payment_address.get_memo_field_payment_id_bytes().is_empty() {
        payment_id
    } else {
        MemoField::new_open(
            wallet_payment_address.get_memo_field_payment_id_bytes(),
            TxType::Coinbase,
        )
        .map_err(|e| CoinbaseBuildError::BuildError(format!("Invalid payment ID: {e}, size too large")))?
    };

    let sender_offset = key_manager.get_random_key(None, None)?;
    let commitment_mask_key_id = TariKeyId::DHCommitmentMask {
        private_key: sender_offset.key_id.clone().into(),
        public_key: wallet_payment_address
            .public_view_key()
            .ok_or(CoinbaseBuildError::MissingWalletPublicViewKey)?
            .clone(),
    };

    let encryption_key_id = TariKeyId::DHEncryptedData {
        private_key: sender_offset.key_id.clone().into(),
        public_key: wallet_payment_address
            .public_view_key()
            .ok_or(CoinbaseBuildError::MissingWalletPublicViewKey)?
            .clone(),
    };

    let script_spending_pubkey = if stealth_payment {
        key_manager
            .stealth_address_script_spending_key(&commitment_mask_key_id, wallet_payment_address.public_spend_key())?
    } else {
        wallet_payment_address.public_spend_key().clone()
    };
    let script = push_pubkey_script(&script_spending_pubkey);
    let (transaction, wallet_output) = CoinbaseBuilder::new(key_manager.clone())
        .with_block_height(height)
        .with_fees(fee)
        .with_commitment_mask_id(commitment_mask_key_id)
        .with_encryption_key_id(encryption_key_id)
        .with_sender_offset_key_id(sender_offset.key_id)
        .with_script_key_id(script_key_id.clone())
        .with_script(script)
        .with_extra(extra.clone())
        .with_range_proof_type(range_proof_type)
        .build_with_reward(consensus_constants, reward, payment_id)?;

    let output = transaction
        .body()
        .outputs()
        .first()
        .ok_or(CoinbaseBuildError::BuildError("No output found".to_string()))?;
    let kernel = transaction
        .body()
        .kernels()
        .first()
        .ok_or(CoinbaseBuildError::BuildError("No kernel found".to_string()))?;

    trace!(target: LOG_TARGET, "Coinbase kernel: {}", kernel.clone());
    trace!(target: LOG_TARGET, "Coinbase output: {}", output.clone());
    Ok((transaction.clone(), output.clone(), kernel.clone(), wallet_output))
}

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use tari_common::configuration::Network;
    use tari_common_types::{
        tari_address::TariAddress,
        types::{CompressedCommitment, CompressedPublicKey, CompressedSignature, MAX_RANGE_PROOF_BYTES, PrivateKey},
    };
    use tari_crypto::keys::SecretKey;
    use tari_utilities::ByteArray;

    use super::*;
    use crate::{
        CoinbaseBuilder,
        aggregated_body::AggregateBody,
        coinbase_builder::CoinbaseBuildError,
        consensus::{ConsensusManager, ConsensusManagerBuilder, emission::Emission},
        crypto_factories::CryptoFactories,
        key_manager::KeyManager,
        tari_amount::uT,
        test_helpers::{TestParams, create_consensus_constants},
        transaction_components::{KernelFeatures, OutputFeatures, OutputType, TransactionError, TransactionKernel},
        validation::aggregate_body::AggregateBodyInternalConsistencyValidator,
    };

    fn get_builder() -> (
        CoinbaseBuilder<KeyManager>,
        ConsensusManager,
        CryptoFactories,
        KeyManager,
    ) {
        let network = Network::LocalNet;
        let rules = ConsensusManagerBuilder::new(network).build();
        let key_manager = KeyManager::new_random().unwrap();
        let factories = CryptoFactories::default();
        (CoinbaseBuilder::new(key_manager.clone()), rules, factories, key_manager)
    }

    #[test]
    fn missing_height() {
        let (builder, rules, _, _) = get_builder();

        assert_eq!(
            builder
                .build(
                    rules.consensus_constants(0),
                    rules.emission_schedule(),
                    MemoField::new_empty()
                )
                .unwrap_err(),
            CoinbaseBuildError::MissingBlockHeight
        );
    }

    #[test]
    fn missing_fees() {
        let (builder, rules, _, _) = get_builder();
        let builder = builder.with_block_height(42);
        assert_eq!(
            builder
                .build(
                    rules.consensus_constants(42),
                    rules.emission_schedule(),
                    MemoField::new_empty()
                )
                .unwrap_err(),
            CoinbaseBuildError::MissingFees
        );
    }

    #[test]
    #[allow(clippy::erasing_op)]
    fn missing_spend_key() {
        let (builder, rules, _, _) = get_builder();
        let fees = 0 * uT;
        let builder = builder.with_block_height(42).with_fees(fees);
        assert_eq!(
            builder
                .build(
                    rules.consensus_constants(42),
                    rules.emission_schedule(),
                    MemoField::new_empty()
                )
                .unwrap_err(),
            CoinbaseBuildError::MissingSpendKey
        );
    }

    #[test]
    fn valid_coinbase() {
        let (builder, rules, factories, key_manager) = get_builder();
        let p = TestParams::new(&key_manager);
        let wallet_payment_address = TariAddress::default();
        let builder = builder
            .with_block_height(42)
            .with_fees(145 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id)
            .with_script_key_id(p.script_key_id)
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::RevealedValue);
        let (tx, _unblinded_output) = builder
            .build(
                rules.consensus_constants(42),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();
        let utxo = &tx.body.outputs()[0];
        let block_reward = rules.emission_schedule().block_reward(42) + 145 * uT;

        let commitment = key_manager
            .get_commitment(&p.commitment_mask_key_id, &block_reward.into())
            .unwrap();
        assert_eq!(&commitment, utxo.commitment());
        utxo.verify_range_proof(&factories.range_proof).unwrap();
        assert_eq!(utxo.features.output_type, OutputType::Coinbase);
        tx.body
            .check_coinbase_output(
                block_reward,
                rules.consensus_constants(0).coinbase_min_maturity(),
                &factories,
                42,
                1,
            )
            .unwrap();

        let body_validator = AggregateBodyInternalConsistencyValidator::new(false, rules, factories);
        body_validator
            .validate(
                tx.body(),
                &tx.offset,
                &tx.script_offset,
                Some(block_reward),
                None,
                u64::MAX,
            )
            .unwrap();
    }

    #[test]
    fn coinbase_builder_revealed_value_has_no_proof() {
        for range_proof_type in [RangeProofType::RevealedValue, RangeProofType::BulletProofPlus] {
            let (builder, rules, _, key_manager) = get_builder();
            let p = TestParams::new(&key_manager);
            let (tx, _) = builder
                .with_block_height(42)
                .with_fees(145 * uT)
                .with_commitment_mask_id(p.commitment_mask_key_id.clone())
                .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
                .with_sender_offset_key_id(p.sender_offset_key_id)
                .with_script_key_id(p.script_key_id)
                .with_script(push_pubkey_script(TariAddress::default().public_spend_key()))
                .with_range_proof_type(range_proof_type)
                .build(
                    rules.consensus_constants(42),
                    rules.emission_schedule(),
                    MemoField::new_empty(),
                )
                .unwrap();
            let proof = tx.body.outputs()[0].proof.as_ref();
            match range_proof_type {
                RangeProofType::RevealedValue => assert!(proof.is_none()),
                RangeProofType::BulletProofPlus => {
                    assert_eq!(proof.unwrap().as_bytes().len(), MAX_RANGE_PROOF_BYTES)
                },
            }
        }
    }

    #[test]
    fn invalid_coinbase_maturity() {
        let (builder, rules, factories, key_manager) = get_builder();
        let p = TestParams::new(&key_manager);
        let block_reward = rules.emission_schedule().block_reward(42) + 145 * uT;
        let wallet_payment_address = TariAddress::default();
        let builder = builder
            .with_block_height(42)
            .with_fees(145 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id)
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id)
            .with_script_key_id(p.script_key_id)
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::BulletProofPlus);
        let (mut tx, _) = builder
            .build(
                rules.consensus_constants(42),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();
        let mut outputs = tx.body.outputs().clone();
        outputs[0].features.maturity = 1;
        tx.body = AggregateBody::new_unsorted(tx.body().inputs().clone(), outputs, tx.body().kernels().clone());
        assert!(matches!(
            tx.body.check_coinbase_output(
                block_reward,
                rules.consensus_constants(0).coinbase_min_maturity(),
                &factories,
                42,
                1
            ),
            Err(TransactionError::InvalidCoinbaseMaturity)
        ));
    }

    #[test]
    #[allow(clippy::identity_op)]
    fn invalid_coinbase_value() {
        let (builder, rules, factories, key_manager) = get_builder();
        let p = TestParams::new(&key_manager);
        // We just want some small amount here.
        let missing_fee = rules.emission_schedule().block_reward(4200000) + (2 * uT);
        let wallet_payment_address = TariAddress::default();
        let builder = builder
            .with_block_height(42)
            .with_fees(1 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id.clone())
            .with_script_key_id(p.script_key_id.clone())
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::BulletProofPlus);
        let (mut tx, _) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();
        let block_reward = rules.emission_schedule().block_reward(42) + missing_fee;
        let builder = CoinbaseBuilder::new(key_manager.clone());
        let builder = builder
            .with_block_height(4_200_000)
            .with_fees(1 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id.clone())
            .with_script_key_id(p.script_key_id.clone())
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::BulletProofPlus);
        let (tx2, _) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();
        let mut coinbase2 = tx2.body.outputs()[0].clone();
        let mut coinbase_kernel2 = tx2.body.kernels()[0].clone();
        coinbase2.features = OutputFeatures::default();
        coinbase_kernel2.features = KernelFeatures::empty();
        tx.body.add_output(coinbase2);
        tx.body.add_kernel(coinbase_kernel2);

        // test catches that coinbase amount is wrong
        assert!(matches!(
            tx.body.check_coinbase_output(
                block_reward,
                rules.consensus_constants(0).coinbase_min_maturity(),
                &factories,
                42,
                1
            ),
            Err(TransactionError::InvalidCoinbase)
        ));
        // lets construct a correct one now, with the correct amount.
        let builder = CoinbaseBuilder::new(key_manager.clone());
        let builder = builder
            .with_block_height(42)
            .with_fees(missing_fee)
            .with_commitment_mask_id(p.commitment_mask_key_id)
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id)
            .with_script_key_id(p.script_key_id)
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::BulletProofPlus);
        let (tx3, _) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();
        assert!(
            tx3.body
                .check_coinbase_output(
                    block_reward,
                    rules.consensus_constants(0).coinbase_min_maturity(),
                    &factories,
                    42,
                    1
                )
                .is_ok()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    #[allow(clippy::identity_op)]
    fn invalid_coinbase_amount() {
        // We construct two txs both valid with a single coinbase. We then add a duplicate coinbase utxo to the one, and
        // a duplicate coinbase kernel to the other one.
        let (builder, rules, factories, key_manager) = get_builder();
        let p = TestParams::new(&key_manager);
        // We just want some small amount here.
        let missing_fee = rules.emission_schedule().block_reward(4200000) + (2 * uT);
        let wallet_payment_address = TariAddress::default();
        let builder = builder
            .with_block_height(42)
            .with_fees(1 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id.clone())
            .with_script_key_id(p.script_key_id.clone())
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::RevealedValue);
        let (mut tx, _) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();

        // we calculate a duplicate tx here so that we can have a coinbase with the correct fee amount
        let block_reward = rules.emission_schedule().block_reward(42) + missing_fee;
        let builder = CoinbaseBuilder::new(key_manager.clone());
        let builder = builder
            .with_block_height(4200000)
            .with_fees(1 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id)
            .with_script_key_id(p.script_key_id)
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::RevealedValue);
        let (tx2, output) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();
        let mut tx_kernel_test = tx.clone();

        // let add duplicate coinbase flagged utxo with missing amount
        let coinbase2 = tx2.body.outputs()[0].clone();
        assert!(coinbase2.is_coinbase());
        let mut coinbase_kernel2 = tx2.body.kernels()[0].clone();
        assert!(coinbase_kernel2.is_coinbase());
        coinbase_kernel2.features = KernelFeatures::empty();
        let new_nonce = key_manager.get_random_key(None, None).unwrap();
        let kernel_message = TransactionKernel::build_kernel_signature_message(
            TransactionKernelVersion::get_current_version(),
            coinbase_kernel2.fee,
            coinbase_kernel2.lock_height,
            &coinbase_kernel2.features,
            &None,
        );
        let excess = key_manager
            .get_txo_kernel_signature_excess_with_offset(output.commitment_mask_key_id(), &new_nonce.key_id)
            .unwrap();
        let sig = key_manager
            .get_partial_txo_kernel_signature(
                output.commitment_mask_key_id(),
                &new_nonce.key_id,
                &new_nonce.pub_key,
                &excess,
                TransactionKernelVersion::get_current_version(),
                &kernel_message,
                &coinbase_kernel2.features,
                TxoStage::Output,
            )
            .unwrap();
        // we verify that the created signature is correct
        let offset = key_manager
            .get_txo_private_kernel_offset(output.commitment_mask_key_id(), &new_nonce.key_id)
            .unwrap();
        let sig_challenge = TransactionKernel::finalize_kernel_signature_challenge(
            TransactionKernelVersion::get_current_version(),
            &new_nonce.pub_key,
            &excess,
            &kernel_message,
        );
        assert!(
            sig.to_schnorr_signature()
                .unwrap()
                .verify_raw_uniform(&excess.to_public_key().unwrap(), &sig_challenge)
        );

        // we fix the signature and the excess with the now included offset.
        coinbase_kernel2.excess_sig = sig;
        coinbase_kernel2.excess = CompressedCommitment::from_compressed_key(excess);

        tx.body.add_output(coinbase2);
        tx.body.add_kernel(coinbase_kernel2);
        tx.offset = tx.offset + offset;
        tx.body.sort();

        // lets add duplicate coinbase kernel
        let mut coinbase2 = tx2.body.outputs()[0].clone();
        coinbase2.features = OutputFeatures::default();
        let coinbase_kernel2 = tx2.body.kernels()[0].clone();
        tx_kernel_test.body.add_output(coinbase2);
        tx_kernel_test.body.add_kernel(coinbase_kernel2);

        tx_kernel_test.body.sort();

        // test catches that coinbase count on the kernel is wrong
        assert!(matches!(
            tx_kernel_test.body.check_coinbase_output(
                block_reward,
                rules.consensus_constants(0).coinbase_min_maturity(),
                &factories,
                42,
                2
            ),
            Err(TransactionError::MoreThanOneCoinbaseKernel)
        ));
        // testing that "block" is still valid
        let body_validator = AggregateBodyInternalConsistencyValidator::new(false, rules, factories);
        body_validator
            .validate(
                tx.body(),
                &tx.offset,
                &tx.script_offset,
                Some(block_reward),
                None,
                u64::MAX,
            )
            .unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    #[allow(clippy::identity_op)]
    fn multi_coinbase_amount() {
        // We construct two txs both valid with a single coinbase. We then add a duplicate coinbase utxo to the one, and
        // a duplicate coinbase kernel to the other one.
        let (builder, rules, factories, key_manager) = get_builder();
        let p = TestParams::new(&key_manager);
        // We just want some small amount here.
        let missing_fee = rules.emission_schedule().block_reward(4200000) + (2 * uT);
        let wallet_payment_address = TariAddress::default();
        let builder = builder
            .with_block_height(42)
            .with_fees(1 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id.clone())
            .with_script_key_id(p.script_key_id.clone())
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::RevealedValue);
        let (tx1, wo1) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();

        // we calculate a duplicate tx here so that we can have a coinbase with the correct fee amount
        let block_reward = rules.emission_schedule().block_reward(42) + missing_fee;
        let builder = CoinbaseBuilder::new(key_manager.clone());
        let builder = builder
            .with_block_height(4200000)
            .with_fees(1 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id)
            .with_script_key_id(p.script_key_id)
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::RevealedValue);
        let (tx2, wo2) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();

        let coinbase1 = tx1.body.outputs()[0].clone();
        let coinbase2 = tx2.body.outputs()[0].clone();
        let mut kernel_1 = tx1.body.kernels()[0].clone();
        let kernel_2 = tx2.body.kernels()[0].clone();
        let excess = &kernel_1.excess.to_commitment().unwrap() + &kernel_2.excess.to_commitment().unwrap();
        kernel_1.excess = CompressedCommitment::from_commitment(
            &kernel_1.excess.to_commitment().unwrap() + &kernel_2.excess.to_commitment().unwrap(),
        );
        kernel_1.excess_sig = CompressedSignature::new_from_schnorr(
            &kernel_1.excess_sig.to_schnorr_signature().unwrap() + &kernel_2.excess_sig.to_schnorr_signature().unwrap(),
        );
        let mut body1 = AggregateBody::new_unsorted(Vec::new(), vec![coinbase1, coinbase2], vec![kernel_1.clone()]);
        body1.sort();

        body1
            .check_coinbase_output(
                block_reward,
                rules.consensus_constants(0).coinbase_min_maturity(),
                &factories,
                42,
                2,
            )
            .unwrap();
        body1.verify_kernel_signatures().unwrap_err();

        // lets create a new kernel with a correct signature
        let new_nonce1 = key_manager.get_random_key(None, None).unwrap();
        let new_nonce2 = key_manager.get_random_key(None, None).unwrap();
        let nonce = &new_nonce1.pub_key.to_public_key().unwrap() + &new_nonce2.pub_key.to_public_key().unwrap();
        let kernel_message = TransactionKernel::build_kernel_signature_message(
            TransactionKernelVersion::get_current_version(),
            kernel_1.fee,
            kernel_1.lock_height,
            &kernel_1.features,
            &None,
        );

        let mut kernel_signature = key_manager
            .get_partial_txo_kernel_signature(
                wo1.commitment_mask_key_id(),
                &new_nonce1.key_id,
                &CompressedPublicKey::new_from_pk(nonce.clone()),
                &CompressedPublicKey::new_from_pk(excess.as_public_key().clone()),
                TransactionKernelVersion::get_current_version(),
                &kernel_message,
                &kernel_1.features,
                TxoStage::Output,
            )
            .unwrap()
            .to_schnorr_signature()
            .unwrap();
        kernel_signature = &kernel_signature +
            &key_manager
                .get_partial_txo_kernel_signature(
                    wo2.commitment_mask_key_id(),
                    &new_nonce2.key_id,
                    &CompressedPublicKey::new_from_pk(nonce.clone()),
                    &CompressedPublicKey::new_from_pk(excess.as_public_key().clone()),
                    TransactionKernelVersion::get_current_version(),
                    &kernel_message,
                    &kernel_1.features,
                    TxoStage::Output,
                )
                .unwrap()
                .to_schnorr_signature()
                .unwrap();
        let kernel_new = KernelBuilder::new()
            .with_fee(0.into())
            .with_features(kernel_1.features)
            .with_lock_height(kernel_1.lock_height)
            .with_excess(&CompressedCommitment::from_commitment(excess))
            .with_signature(CompressedSignature::new_from_schnorr(kernel_signature))
            .build()
            .unwrap();

        let mut body2 = AggregateBody::new_unsorted(Vec::new(), body1.outputs().clone(), vec![kernel_new]);
        body2.sort();

        body2
            .check_coinbase_output(
                block_reward,
                rules.consensus_constants(0).coinbase_min_maturity(),
                &factories,
                42,
                2,
            )
            .unwrap();
        body2.verify_kernel_signatures().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    #[allow(clippy::identity_op)]
    fn too_may_coinbases() {
        let (builder, rules, factories, key_manager) = get_builder();
        let p = TestParams::new(&key_manager);
        // We just want some small amount here.
        let missing_fee = rules.emission_schedule().block_reward(4200000) + (2 * uT);
        let wallet_payment_address = TariAddress::default();
        let builder = builder
            .with_block_height(42)
            .with_fees(1 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id.clone())
            .with_script_key_id(p.script_key_id.clone())
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::RevealedValue);
        let (tx1, wo1) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();

        // we calculate a duplicate tx here so that we can have a coinbase with the correct fee amount
        let block_reward = rules.emission_schedule().block_reward(42) + missing_fee;
        let builder = CoinbaseBuilder::new(key_manager.clone());
        let builder = builder
            .with_block_height(4200000)
            .with_fees(1 * uT)
            .with_commitment_mask_id(p.commitment_mask_key_id.clone())
            .with_encryption_key_id(key_manager.get_random_key(None, None).unwrap().key_id)
            .with_sender_offset_key_id(p.sender_offset_key_id)
            .with_script_key_id(p.script_key_id)
            .with_script(push_pubkey_script(wallet_payment_address.public_spend_key()))
            .with_range_proof_type(RangeProofType::RevealedValue);
        let (tx2, wo2) = builder
            .build(
                rules.consensus_constants(0),
                rules.emission_schedule(),
                MemoField::new_empty(),
            )
            .unwrap();

        let coinbase1 = tx1.body.outputs()[0].clone();
        let coinbase2 = tx2.body.outputs()[0].clone();

        let kernel_1 = tx1.body.kernels()[0].clone();
        let kernel_2 = tx2.body.kernels()[0].clone();
        let excess = &kernel_1.excess.to_commitment().unwrap() + &kernel_2.excess.to_commitment().unwrap();

        // lets create a new kernel with a correct signature
        let new_nonce1 = key_manager.get_random_key(None, None).unwrap();
        let new_nonce2 = key_manager.get_random_key(None, None).unwrap();
        let nonce = &new_nonce1.pub_key.to_public_key().unwrap() + &new_nonce2.pub_key.to_public_key().unwrap();
        let kernel_message = TransactionKernel::build_kernel_signature_message(
            TransactionKernelVersion::get_current_version(),
            kernel_1.fee,
            kernel_1.lock_height,
            &kernel_1.features,
            &None,
        );

        let mut kernel_signature = key_manager
            .get_partial_txo_kernel_signature(
                wo1.commitment_mask_key_id(),
                &new_nonce1.key_id,
                &CompressedPublicKey::new_from_pk(nonce.clone()),
                &CompressedPublicKey::new_from_pk(excess.as_public_key().clone()),
                TransactionKernelVersion::get_current_version(),
                &kernel_message,
                &kernel_1.features,
                TxoStage::Output,
            )
            .unwrap()
            .to_schnorr_signature()
            .unwrap();
        kernel_signature = &kernel_signature +
            &key_manager
                .get_partial_txo_kernel_signature(
                    wo2.commitment_mask_key_id(),
                    &new_nonce2.key_id,
                    &CompressedPublicKey::new_from_pk(nonce),
                    &CompressedPublicKey::new_from_pk(excess.as_public_key().clone()),
                    TransactionKernelVersion::get_current_version(),
                    &kernel_message,
                    &kernel_1.features,
                    TxoStage::Output,
                )
                .unwrap()
                .to_schnorr_signature()
                .unwrap();
        let kernel = KernelBuilder::new()
            .with_fee(0.into())
            .with_features(kernel_1.features)
            .with_lock_height(kernel_1.lock_height)
            .with_excess(&CompressedCommitment::from_commitment(excess))
            .with_signature(CompressedSignature::new_from_schnorr(kernel_signature))
            .build()
            .unwrap();

        let mut body = AggregateBody::new_unsorted(Vec::new(), vec![coinbase1, coinbase2], vec![kernel]);
        body.sort();

        body.check_coinbase_output(
            block_reward,
            rules.consensus_constants(0).coinbase_min_maturity(),
            &factories,
            42,
            1,
        )
        .unwrap_err();
    }

    #[test]
    fn test_generate_coinbase_with_payment_id_from_address() {
        let key_manager = KeyManager::new_random().unwrap();
        let wallet_private_spend_key = PrivateKey::random(&mut rand::rng());
        let wallet_private_view_key = PrivateKey::random(&mut rand::rng());

        let script_key_id = key_manager
            .create_encrypted_key(wallet_private_spend_key.clone(), None)
            .unwrap();
        let payment_id_user_data = b"This is my payment id";
        let wallet_payment_address =
            tari_common_types::tari_address::TariAddress::new_dual_address_with_default_features(
                tari_common_types::types::CompressedPublicKey::from_secret_key(&wallet_private_view_key),
                tari_common_types::types::CompressedPublicKey::from_secret_key(&wallet_private_spend_key),
                Network::LocalNet,
            )
            .unwrap()
            .with_memo_field_payment_id(payment_id_user_data.to_vec())
            .unwrap();
        assert_eq!(
            MemoField::stringify_bytes(&wallet_payment_address.get_memo_field_payment_id_bytes()),
            MemoField::stringify_bytes(payment_id_user_data)
        );

        let reward = MicroMinotari::from(1000);
        let header_height = 1;
        let range_proof_type = RangeProofType::RevealedValue;

        let (_, _, _, coinbase_wallet_output) = generate_coinbase_with_wallet_output(
            MicroMinotari::from(0),
            reward,
            header_height,
            &CoinBaseExtra::default(),
            &key_manager,
            &script_key_id,
            &wallet_payment_address,
            false,
            &create_consensus_constants(header_height),
            range_proof_type,
            MemoField::new_open(vec![], TxType::Coinbase).expect("Should create payment ID since data is empty"),
        )
        .unwrap();

        assert_eq!(
            coinbase_wallet_output.payment_id().payment_id_as_string(),
            MemoField::stringify_bytes(payment_id_user_data)
        );
    }

    #[test]
    fn validate_coinbase_request_and_builder_enforce_consensus_encrypted_data_and_output_limits() {
        let (_, rules, _, key_manager) = get_builder();
        let constants = rules.consensus_constants(1);
        assert_eq!(constants.max_extra_encrypted_data_byte_size(), 240);

        let view_sk = PrivateKey::random(&mut rand::rng());
        let spend_sk = PrivateKey::random(&mut rand::rng());
        // 250-byte embedded payment id => 252-byte Open memo, within 256 decode cap but > 240 LocalNet consensus limit
        let oversized_addr = TariAddress::new_dual_address_with_default_features(
            CompressedPublicKey::from_secret_key(&view_sk),
            CompressedPublicKey::from_secret_key(&spend_sk),
            Network::LocalNet,
        )
        .unwrap()
        .with_memo_field_payment_id(vec![0xab; 250])
        .unwrap();

        assert!(
            validate_coinbase_request(&oversized_addr, &CoinBaseExtra::default(), constants).is_err(),
            "address memo exceeding consensus max_extra_encrypted_data_byte_size must be rejected"
        );

        let p = TestParams::new(&key_manager);
        let enc_key = key_manager.get_random_key(None, None).unwrap().key_id;
        let base_builder = || {
            CoinbaseBuilder::new(key_manager.clone())
                .with_block_height(1)
                .with_fees(MicroMinotari::zero())
                .with_commitment_mask_id(p.commitment_mask_key_id.clone())
                .with_encryption_key_id(enc_key.clone())
                .with_sender_offset_key_id(p.sender_offset_key_id.clone())
                .with_script_key_id(p.script_key_id.clone())
                .with_script(push_pubkey_script(TariAddress::default().public_spend_key()))
                .with_range_proof_type(RangeProofType::RevealedValue)
        };

        // 1. Explicit MemoField exceeding consensus max_extra_encrypted_data_byte_size (252 > 240)
        let oversized_memo = MemoField::new_open(vec![0xcd; 250], TxType::Coinbase).unwrap();
        assert!(
            base_builder()
                .build(constants, rules.emission_schedule(), oversized_memo)
                .is_err()
        );

        // 2. CoinBaseExtra exceeding consensus coinbase_output_features_extra_max_length (257 > 256)
        let oversized_extra = CoinBaseExtra::try_from(vec![1u8; 257]).unwrap();
        assert!(
            base_builder()
                .with_extra(oversized_extra)
                .build(constants, rules.emission_schedule(), MemoField::new_empty())
                .is_err()
        );

        // 3. Script exceeding consensus max_script_byte_size (16 * 33 + 1 = 529 > 512)
        let oversized_script =
            tari_script::TariScript::new(vec![tari_script::Opcode::PushPubKey(Box::default()); 16]).unwrap();
        assert!(oversized_script.get_serialized_size().unwrap() > constants.max_script_byte_size());
        assert!(
            base_builder()
                .with_script(oversized_script)
                .build(constants, rules.emission_schedule(), MemoField::new_empty())
                .is_err()
        );

        // 4. Covenant exceeding consensus max_covenant_length (101 > 100)
        let oversized_covenant = Covenant::try_from_iter(std::iter::repeat_n(
            crate::transaction_components::covenants::CovenantToken::identity(),
            usize::try_from(constants.max_covenant_length())
                .unwrap()
                .saturating_add(1),
        ))
        .unwrap();
        assert!(
            base_builder()
                .with_covenant(oversized_covenant)
                .build(constants, rules.emission_schedule(), MemoField::new_empty())
                .is_err()
        );
    }
}
