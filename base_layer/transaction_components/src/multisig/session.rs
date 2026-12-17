// Copyright 2025 The Tari Project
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
use rand::Rng;
use tari_common_types::{
    tari_address::TariAddress,
    transaction::TxId,
    types::{CompressedPublicKey, FixedHash},
};
use tari_script::{CompressedCheckSigSchnorrSignature, ExecutionStack, StackItem, push_pubkey_script};
use tari_utilities::ByteArray;
use uuid::Uuid;

use crate::{
    MicroMinotari,
    TransactionBuilder,
    TransactionBuilderError,
    consensus::ConsensusConstants,
    fee::{Fee, addressed_output_memo, recipient_output_features_and_scripts_size},
    key_manager::TransactionKeyManagerInterface,
    multisig::script::validate_multisig_spend_signature_count,
    offline_signing::one_sided_signer::validate_multisig_threshold,
    transaction_builder::{FinalizedTransaction, RecipientSpec},
    transaction_components::{
        OutputFeatures,
        Transaction,
        TransactionError,
        WalletOutput,
        covenants::Covenant,
        memo_field::{MemoField, TxType},
    },
};

pub struct MultisigSession<TKeyManagerInterface> {
    key_manager: TKeyManagerInterface,
}

impl<TKeyManagerInterface> MultisigSession<TKeyManagerInterface>
where TKeyManagerInterface: TransactionKeyManagerInterface
{
    pub fn new(key_manager: TKeyManagerInterface) -> Self {
        MultisigSession { key_manager }
    }

    #[allow(clippy::too_many_lines)]
    pub async fn create_deposit_multisig_transaction(
        &mut self,
        amount: MicroMinotari,
        party_number: u8,
        public_keys: Vec<CompressedPublicKey>,
        recipient: TariAddress,
        mut tx_builder: TransactionBuilder<TKeyManagerInterface>,
        uuid: Uuid,
    ) -> Result<
        (
            Transaction,
            MemoField,
            Vec<FixedHash>,
            Vec<FixedHash>,
            Option<Vec<WalletOutput>>,
            TxId,
        ),
        TransactionBuilderError,
    > {
        validate_multisig_threshold(party_number, public_keys.len())?;
        if recipient.public_view_key().is_none() {
            return Err(TransactionBuilderError::InvalidAddressNoViewKey);
        }

        let mut message = Box::new([0u8; 32]);
        rand::rng().fill_bytes(message.as_mut());

        let user_data = uuid.as_bytes().to_vec();
        let fee_estimate = tx_builder.get_fee_estimate_without_change()?;
        let mut payment_id =
            MemoField::new_address_and_data(recipient.clone(), fee_estimate, true, TxType::PaymentToOther, user_data)
                .map_err(|e| TransactionError::BuilderError(format!("Failed to create MemoField: {}", e)))?;

        // The recipient output is declared, not built: its sender offset key is only reserved once the builder knows
        // how many outputs the transaction has, because one `get_script_offset` call for the whole transaction is
        // what keeps both sides of that sum blinded. The multisig script is part of the spec because its ephemeral
        // keys are derived from that very sender offset key.
        tx_builder.with_recipient_spec(
            RecipientSpec::stealth(recipient.clone(), amount, OutputFeatures::default(), payment_id.clone())
                .with_multisig_script(party_number, public_keys.clone(), message),
        )?;
        tx_builder.reserve_sender_offset_keys(&[])?;

        let finalized_builder = tx_builder.build()?;
        // The builder writes the settled fee into the on-chain memo; the copy returned to the wallet must match it.
        payment_id.set_fee(finalized_builder.transaction.body.get_total_fee()?);
        let output =
            finalized_builder.spec_outputs.first().cloned().ok_or_else(|| {
                TransactionBuilderError::Other("The multisig recipient output was not built".to_string())
            })?;

        let (change_hashes, change) = match finalized_builder.change {
            Some(change_output) => {
                let hash = change_output.output_hash();
                (vec![hash], Some(vec![change_output]))
            },
            None => (vec![], None),
        };

        let sent_hashes = vec![output.output_hash()];

        Ok((
            finalized_builder.transaction,
            payment_id,
            sent_hashes,
            change_hashes,
            change,
            finalized_builder.tx_id,
        ))
    }

    #[allow(clippy::too_many_lines)]
    pub fn spend_multisig_utxo(
        &self,
        signatures: Vec<CompressedCheckSigSchnorrSignature>,
        recipient: TariAddress,
        output: WalletOutput,
        consensus_constants: &ConsensusConstants,
    ) -> Result<(FinalizedTransaction, MemoField, MicroMinotari), TransactionBuilderError> {
        // `CheckMultiSigVerify` consumes exactly `m` signatures; any extra would fail the spend with
        // NonUnitLengthStack.
        validate_multisig_spend_signature_count(output.script(), signatures.len())?;
        if recipient.public_view_key().is_none() {
            return Err(TransactionBuilderError::InvalidAddressNoViewKey);
        }

        let mut input_stack = ExecutionStack::default();
        for sig in signatures {
            input_stack
                .push(StackItem::Signature(sig))
                .map_err(|e| TransactionError::BuilderError(format!("Failed to push signature: {}", e)))?;
        }

        let mut input_wallet_output = output.clone();
        input_wallet_output.set_input_data(input_stack);

        let key_manager = self.key_manager.clone();
        let amount = output.value();

        let mut tx_builder =
            TransactionBuilder::new(consensus_constants.clone(), key_manager.clone(), recipient.network())?;
        let fee_calculator = Fee::new(*consensus_constants.transaction_weight_params());
        let fee_per_gram = MicroMinotari::from(1);
        let script = push_pubkey_script(&Default::default());

        // The whole input goes to a single recipient output with no change output, and that output carries the memo
        // built below in its encrypted data, which the builder charges for. The real memo cannot be built yet
        // because it records the fee being calculated here, so measure a copy built with a zero fee - see
        // `addressed_output_memo`. Leaving the memo out is not a rounding nit: the build cannot balance at all.
        let measured_memo = addressed_output_memo(
            MemoField::default(),
            recipient.clone(),
            MicroMinotari::zero(),
            TxType::PaymentToOther,
        )?;
        let features_and_scripts_byte_size = recipient_output_features_and_scripts_size(
            consensus_constants.transaction_weight_params(),
            &OutputFeatures::default(),
            &script,
            &Covenant::default(),
            &measured_memo,
        )?;

        let fee: MicroMinotari = fee_calculator.calculate(fee_per_gram, 1, 1, 1, features_and_scripts_byte_size);
        // Record the actual fee, not the fee-per-gram: this memo is handed to the recipient and shown to the user as
        // what the transaction cost, and `TransactionBuilder::build` rewrites any memo whose recorded fee does not
        // match the fee it settled on.
        let payment_id = addressed_output_memo(MemoField::default(), recipient.clone(), fee, TxType::PaymentToOther)?;

        if fee >= amount {
            return Err(TransactionError::BuilderError(format!(
                "insufficient funds: fee: {}, amount: {}",
                fee, amount
            ))
            .into());
        }

        let total_amount = amount
            .checked_sub(fee)
            .ok_or(TransactionError::BuilderError("Amount too small to cover fee".into()))?;
        if fee > total_amount {
            return Err(TransactionBuilderError::FeeGreaterThanAmount {
                fee,
                sent: total_amount,
            });
        }

        tx_builder.with_input(input_wallet_output)?;
        tx_builder.with_fee_per_gram(fee_per_gram);
        tx_builder.with_lock_height(0);

        tx_builder.add_stealth_recipient(recipient, total_amount, OutputFeatures::default(), payment_id.clone())?;
        tx_builder.reserve_sender_offset_keys(&[])?;

        let tx = match tx_builder.build() {
            Ok(tx) => tx,
            Err(e) => {
                return Err(TransactionError::BuilderError(format!("Failed to build transaction: {:?}", e)).into());
            },
        };

        Ok((tx, payment_id, total_amount))
    }
}

#[cfg(test)]
mod test {
    use std::{
        pin::pin,
        task::{Context, Poll, Waker},
    };

    use tari_common::configuration::Network;
    use tari_common_types::tari_address::{TariAddress, TariAddressFeatures};
    use tari_script::{CompressedCheckSigSchnorrSignature, ExecutionStack, Opcode, TariScript};
    use uuid::Uuid;

    use crate::{
        MicroMinotari,
        TransactionBuilder,
        key_manager::{KeyManager, TransactionKeyManagerInterface},
        multisig::session::MultisigSession,
        test_helpers::create_consensus_manager,
        transaction_components::{OutputFeatures, WalletOutputBuilder, memo_field::MemoField},
    };

    /// `spend_multisig_utxo` hands the whole input to a single recipient with no change output, and that output
    /// carries an `AddressAndData` memo (padded to a 130 byte minimum) in its encrypted data, which the transaction
    /// builder charges for. An estimate that leaves the memo out cannot be balanced at all, so the call fails
    /// outright; this drives the real call and checks the fee it settled on.
    #[test]
    fn spend_multisig_utxo_fee_estimate_counts_the_output_memo() {
        let rules = create_consensus_manager();
        let consensus_constants = rules.consensus_constants(0);
        let key_manager = KeyManager::new_random().unwrap();
        let recipient_key_manager = KeyManager::new_random().unwrap();
        let recipient = TariAddress::new_dual_address(
            recipient_key_manager.get_view_key().pub_key,
            recipient_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        // A 1-of-1 multisig output, the script shape `get_multi_sig_script_components` looks for.
        let amount = MicroMinotari(100_000);
        let (commitment_mask, script_key) = key_manager.get_next_commitment_mask_and_script_key().unwrap();
        let party_key = key_manager.get_random_key(None, None).unwrap();
        let sender_offset = key_manager.get_random_key(None, None).unwrap();
        let script = TariScript::new(vec![
            Opcode::CheckMultiSigVerify(1, 1, vec![party_key.pub_key], Box::new([0u8; 32])),
            Opcode::PushPubKey(Box::new(script_key.pub_key.clone())),
        ])
        .unwrap();
        let input = WalletOutputBuilder::new(amount, commitment_mask.key_id)
            .with_script(script)
            .with_features(OutputFeatures::default())
            .with_input_data(ExecutionStack::default())
            .encrypt_data_for_recovery(&key_manager, None, MemoField::default())
            .unwrap()
            .with_script_key(script_key.key_id)
            .with_sender_offset_public_key(sender_offset.pub_key.clone())
            .sign_metadata_signature(&key_manager, &sender_offset.key_id)
            .unwrap()
            .try_build(&key_manager)
            .unwrap();

        let session = MultisigSession::new(key_manager);
        let (finalized, memo, total_amount) = session
            .spend_multisig_utxo(
                vec![CompressedCheckSigSchnorrSignature::default()],
                recipient,
                input,
                consensus_constants,
            )
            .unwrap();

        // The whole input is spent, so what the recipient does not get is exactly the fee the builder charged.
        assert_eq!(
            amount - total_amount,
            finalized.fee,
            "the up-front fee estimate must be exactly what the transaction builder charges"
        );
        // The memo really is the padded `AddressAndData` shape that has to be paid for.
        assert!(
            memo.get_size() >= 130,
            "expected a padded AddressAndData memo, got {} bytes",
            memo.get_size()
        );
        // And it records the fee actually charged, not the fee-per-gram, so the recipient is told what the
        // transaction really cost.
        assert_eq!(memo.get_fee(), Some(finalized.fee));
        assert_eq!(
            finalized.transaction.body.outputs().len(),
            1,
            "there must be no change output"
        );
    }

    #[test]
    fn create_deposit_refuses_an_unmeetable_threshold() {
        let key_manager = KeyManager::new_random().unwrap();
        let recipient = TariAddress::new_dual_address(
            key_manager.get_view_key().pub_key,
            key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        for (m, n) in [(0u8, 2usize), (3, 2), (1, 0), (2, 14), (2, 33)] {
            let tx_builder = TransactionBuilder::new(
                create_consensus_manager().consensus_constants(0).clone(),
                key_manager.clone(),
                Network::LocalNet,
            )
            .unwrap();
            let mut session = MultisigSession::new(key_manager.clone());
            let future = session.create_deposit_multisig_transaction(
                MicroMinotari(1000),
                m,
                vec![key_manager.get_spend_key().pub_key; n],
                recipient.clone(),
                tx_builder,
                Uuid::nil(),
            );
            // The threshold is checked before anything is awaited, so one poll settles it.
            let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
                panic!("{m} of {n}: the deposit did not fail on the threshold");
            };
            let err = result.unwrap_err().to_string();
            assert!(err.contains("invalid multisig threshold"), "{m} of {n}: {err}");
        }
    }

    #[test]
    fn spend_multisig_utxo_requires_exact_signature_count() {
        let rules = create_consensus_manager();
        let consensus_constants = rules.consensus_constants(0);
        let key_manager = KeyManager::new_random().unwrap();
        let recipient_key_manager = KeyManager::new_random().unwrap();
        let recipient = TariAddress::new_dual_address(
            recipient_key_manager.get_view_key().pub_key,
            recipient_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let session = MultisigSession::new(key_manager.clone());

        // Excess signatures (> threshold) must be rejected before building a transaction that would fail with
        // NonUnitLengthStack
        let amount = MicroMinotari(100_000);
        let (commitment_mask, script_key) = key_manager.get_next_commitment_mask_and_script_key().unwrap();
        let party_key = key_manager.get_random_key(None, None).unwrap();
        let sender_offset = key_manager.get_random_key(None, None).unwrap();
        let script = TariScript::new(vec![
            Opcode::CheckMultiSigVerify(1, 1, vec![party_key.pub_key], Box::new([0u8; 32])),
            Opcode::PushPubKey(Box::new(script_key.pub_key)),
        ])
        .unwrap();
        let input = WalletOutputBuilder::new(amount, commitment_mask.key_id)
            .with_script(script)
            .with_features(OutputFeatures::default())
            .with_input_data(ExecutionStack::default())
            .encrypt_data_for_recovery(&key_manager, None, MemoField::default())
            .unwrap()
            .with_script_key(script_key.key_id)
            .with_sender_offset_public_key(sender_offset.pub_key)
            .sign_metadata_signature(&key_manager, &sender_offset.key_id)
            .unwrap()
            .try_build(&key_manager)
            .unwrap();

        let excess_sigs = vec![
            CompressedCheckSigSchnorrSignature::default(),
            CompressedCheckSigSchnorrSignature::default(),
        ];
        let spend_err = session
            .spend_multisig_utxo(excess_sigs, recipient, input, consensus_constants)
            .unwrap_err();
        assert!(
            spend_err.to_string().contains("expected exactly 1, got 2"),
            "expected excess signatures to be rejected, got {spend_err:?}"
        );
    }

    #[derive(Clone)]
    struct CountingKeyManager {
        inner: KeyManager,
        script_offset_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl crate::key_manager::SecretTransactionKeyManagerInterface for CountingKeyManager {
        fn get_private_key(
            &self,
            key_id: &crate::key_manager::TariKeyId,
        ) -> Result<tari_common_types::types::PrivateKey, crate::key_manager::error::KeyManagerError> {
            self.inner.get_private_key(key_id)
        }
    }

    impl TransactionKeyManagerInterface for CountingKeyManager {
        fn get_random_key(
            &self,
            encryption_key: Option<crate::key_manager::TariKeyId>,
            ledger_key: Option<minotari_ledger_wallet_common::common_types::LedgerKeyBranch>,
        ) -> Result<crate::key_manager::TariKeyAndId, crate::key_manager::error::KeyManagerError> {
            self.inner.get_random_key(encryption_key, ledger_key)
        }

        fn reserve_ephemeral_nonce(
            &self,
        ) -> Result<crate::key_manager::TariKeyAndId, crate::key_manager::error::KeyManagerError> {
            self.inner.reserve_ephemeral_nonce()
        }

        fn get_public_key_at_key_id(
            &self,
            key_id: &crate::key_manager::TariKeyId,
        ) -> Result<tari_common_types::types::CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner.get_public_key_at_key_id(key_id)
        }

        fn create_encrypted_key(
            &self,
            private_key: tari_common_types::types::PrivateKey,
            encryption_key: Option<crate::key_manager::TariKeyId>,
        ) -> Result<crate::key_manager::TariKeyId, crate::key_manager::error::KeyManagerError> {
            self.inner.create_encrypted_key(private_key, encryption_key)
        }

        fn get_commitment(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            value: &tari_common_types::types::PrivateKey,
        ) -> Result<tari_common_types::types::CompressedCommitment, crate::key_manager::error::KeyManagerError>
        {
            self.inner.get_commitment(commitment_mask_key_id, value)
        }

        fn verify_mask(
            &self,
            commitment: &tari_common_types::types::CompressedCommitment,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            value: u64,
        ) -> Result<(), crate::key_manager::error::KeyManagerError> {
            self.inner.verify_mask(commitment, commitment_mask_key_id, value)
        }

        fn get_view_key(&self) -> crate::key_manager::TariKeyAndId {
            self.inner.get_view_key()
        }

        fn get_payload_auth_key(&self) -> Option<u64> {
            self.inner.get_payload_auth_key()
        }

        fn derive_payload_auth_public_key(
            &self,
            index: u64,
        ) -> Result<tari_common_types::types::CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner.derive_payload_auth_public_key(index)
        }

        fn is_ledger(&self) -> bool {
            self.inner.is_ledger()
        }

        fn get_private_view_key(&self) -> tari_common_types::types::PrivateKey {
            self.inner.get_private_view_key()
        }

        fn get_spend_key(&self) -> crate::key_manager::TariKeyAndId {
            self.inner.get_spend_key()
        }

        fn get_next_commitment_mask_and_script_key(
            &self,
        ) -> Result<
            (crate::key_manager::TariKeyAndId, crate::key_manager::TariKeyAndId),
            crate::key_manager::error::KeyManagerError,
        > {
            self.inner.get_next_commitment_mask_and_script_key()
        }

        fn find_script_key_id_from_commitment_mask_key_id(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            public_script_key: Option<&tari_common_types::types::CompressedPublicKey>,
        ) -> Result<Option<crate::key_manager::TariKeyId>, crate::key_manager::error::KeyManagerError> {
            self.inner
                .find_script_key_id_from_commitment_mask_key_id(commitment_mask_key_id, public_script_key)
        }

        fn get_diffie_hellman_shared_secret(
            &self,
            secret_key_id: &crate::key_manager::TariKeyId,
            public_key: &tari_common_types::types::CompressedPublicKey,
        ) -> Result<tari_common_types::types::CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner.get_diffie_hellman_shared_secret(secret_key_id, public_key)
        }

        fn construct_range_proof(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            value: u64,
            min_value: u64,
        ) -> Result<tari_common_types::types::RangeProof, crate::key_manager::error::KeyManagerError> {
            self.inner
                .construct_range_proof(commitment_mask_key_id, value, min_value)
        }

        fn get_script_signature(
            &self,
            script_key_id: &crate::key_manager::TariKeyId,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            value: &tari_common_types::types::PrivateKey,
            txi_version: crate::transaction_components::TransactionInputVersion,
            script_message: &[u8; 32],
        ) -> Result<tari_common_types::types::ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
            self.inner.get_script_signature(
                script_key_id,
                commitment_mask_key_id,
                value,
                txi_version,
                script_message,
            )
        }

        fn get_partial_script_signature(
            &self,
            commitment_mask_id: &crate::key_manager::TariKeyId,
            value: &tari_common_types::types::PrivateKey,
            txi_version: crate::transaction_components::TransactionInputVersion,
            ephemeral_pubkey: &tari_common_types::types::CompressedPublicKey,
            script_public_key: &tari_common_types::types::CompressedPublicKey,
            script_message: &[u8; 32],
        ) -> Result<tari_common_types::types::ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
            self.inner.get_partial_script_signature(
                commitment_mask_id,
                value,
                txi_version,
                ephemeral_pubkey,
                script_public_key,
                script_message,
            )
        }

        fn get_partial_txo_kernel_signature(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            nonce_id: &crate::key_manager::TariKeyId,
            total_nonce: &tari_common_types::types::CompressedPublicKey,
            total_excess: &tari_common_types::types::CompressedPublicKey,
            kernel_version: crate::transaction_components::TransactionKernelVersion,
            kernel_message: &[u8; 32],
            kernel_features: &crate::transaction_components::KernelFeatures,
            txo_type: crate::key_manager::TxoStage,
        ) -> Result<tari_common_types::types::CompressedSignature, crate::key_manager::error::KeyManagerError> {
            self.inner.get_partial_txo_kernel_signature(
                commitment_mask_key_id,
                nonce_id,
                total_nonce,
                total_excess,
                kernel_version,
                kernel_message,
                kernel_features,
                txo_type,
            )
        }

        fn get_txo_kernel_signature_excess_with_offset(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            nonce: &crate::key_manager::TariKeyId,
        ) -> Result<tari_common_types::types::CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner
                .get_txo_kernel_signature_excess_with_offset(commitment_mask_key_id, nonce)
        }

        fn get_txo_private_kernel_offset(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            nonce_id: &crate::key_manager::TariKeyId,
        ) -> Result<tari_common_types::types::PrivateKey, crate::key_manager::error::KeyManagerError> {
            self.inner
                .get_txo_private_kernel_offset(commitment_mask_key_id, nonce_id)
        }

        fn encrypt_data_for_recovery(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            custom_recovery_key_id: Option<&crate::key_manager::TariKeyId>,
            value: u64,
            payment_id: MemoField,
        ) -> Result<crate::transaction_components::EncryptedData, crate::key_manager::error::KeyManagerError> {
            self.inner
                .encrypt_data_for_recovery(commitment_mask_key_id, custom_recovery_key_id, value, payment_id)
        }

        fn try_output_key_recovery(
            &self,
            commitment: &tari_common_types::types::CompressedCommitment,
            encrypted_data: &crate::transaction_components::EncryptedData,
            sender_offset_public_key: &tari_common_types::types::CompressedPublicKey,
        ) -> Result<
            Option<(
                crate::key_manager::TariKeyId,
                MicroMinotari,
                MemoField,
                crate::key_manager::RecoveryProvenance,
            )>,
            crate::key_manager::error::KeyManagerError,
        > {
            self.inner
                .try_output_key_recovery(commitment, encrypted_data, sender_offset_public_key)
        }

        fn is_this_output_ours(
            &self,
            commitment: &tari_common_types::types::CompressedCommitment,
            encrypted_data: &crate::transaction_components::EncryptedData,
            custom_recovery_key_id: Option<tari_common_types::types::PrivateKey>,
        ) -> Result<bool, crate::key_manager::error::KeyManagerError> {
            self.inner
                .is_this_output_ours(commitment, encrypted_data, custom_recovery_key_id)
        }

        fn get_script_offset(
            &self,
            script_key_ids: &[crate::key_manager::TariKeyId],
            sender_offset_key_count: usize,
        ) -> Result<
            (
                tari_common_types::types::PrivateKey,
                Vec<crate::key_manager::TariKeyAndId>,
            ),
            crate::key_manager::error::KeyManagerError,
        > {
            self.script_offset_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.get_script_offset(script_key_ids, sender_offset_key_count)
        }

        fn get_metadata_signature(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            value_as_private_key: &tari_common_types::types::PrivateKey,
            sender_offset_key_id: &crate::key_manager::TariKeyId,
            txo_version: crate::transaction_components::TransactionOutputVersion,
            metadata_signature_message: &[u8; 32],
            range_proof_type: crate::transaction_components::RangeProofType,
        ) -> Result<tari_common_types::types::ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
            self.inner.get_metadata_signature(
                commitment_mask_key_id,
                value_as_private_key,
                sender_offset_key_id,
                txo_version,
                metadata_signature_message,
                range_proof_type,
            )
        }

        fn get_metadata_signature_user_verified(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            value: MicroMinotari,
            sender_offset_key_id: &crate::key_manager::TariKeyId,
            txo_version: crate::transaction_components::TransactionOutputVersion,
            features: &OutputFeatures,
            covenant: &crate::transaction_components::covenants::Covenant,
            encrypted_data: &crate::transaction_components::EncryptedData,
            minimum_value_promise: MicroMinotari,
            script: &TariScript,
            receiver_address: &TariAddress,
        ) -> Result<tari_common_types::types::ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
            self.inner.get_metadata_signature_user_verified(
                commitment_mask_key_id,
                value,
                sender_offset_key_id,
                txo_version,
                features,
                covenant,
                encrypted_data,
                minimum_value_promise,
                script,
                receiver_address,
            )
        }

        fn sign_message_with_spend_key(
            &self,
            message: &[u8],
            sender_offset_pub_key: Option<&tari_common_types::types::CompressedPublicKey>,
        ) -> Result<tari_common_types::types::WalletMessageSchnorrSignature, crate::key_manager::error::KeyManagerError>
        {
            self.inner.sign_message_with_spend_key(message, sender_offset_pub_key)
        }

        fn sign_script_message(
            &self,
            private_key_id: &crate::key_manager::TariKeyId,
            challenge: &[u8],
        ) -> Result<CompressedCheckSigSchnorrSignature, crate::key_manager::error::KeyManagerError> {
            self.inner.sign_script_message(private_key_id, challenge)
        }

        fn sign_script_message_with_spend_key_trusted(
            &self,
            message: &[u8],
            sender_offset_pub_key: Option<&tari_common_types::types::CompressedPublicKey>,
        ) -> Result<CompressedCheckSigSchnorrSignature, crate::key_manager::error::KeyManagerError> {
            self.inner
                .sign_script_message_with_spend_key_trusted(message, sender_offset_pub_key)
        }

        fn sign_with_nonce_and_challenge(
            &self,
            private_key_id: &crate::key_manager::TariKeyId,
            nonce_key_id: &crate::key_manager::TariKeyId,
            challenge: &[u8; 64],
        ) -> Result<tari_common_types::types::CompressedSignature, crate::key_manager::error::KeyManagerError> {
            self.inner
                .sign_with_nonce_and_challenge(private_key_id, nonce_key_id, challenge)
        }

        fn get_receiver_partial_metadata_signature(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            value: &tari_common_types::types::PrivateKey,
            sender_offset_public_key: &tari_common_types::types::CompressedPublicKey,
            ephemeral_pubkey: &tari_common_types::types::CompressedPublicKey,
            txo_version: crate::transaction_components::TransactionOutputVersion,
            metadata_signature_message: &[u8; 32],
            range_proof_type: crate::transaction_components::RangeProofType,
        ) -> Result<tari_common_types::types::ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
            self.inner.get_receiver_partial_metadata_signature(
                commitment_mask_key_id,
                value,
                sender_offset_public_key,
                ephemeral_pubkey,
                txo_version,
                metadata_signature_message,
                range_proof_type,
            )
        }

        fn get_sender_partial_metadata_signature(
            &self,
            ephemeral_private_nonce_id: &crate::key_manager::TariKeyAndId,
            sender_offset_key_id: &crate::key_manager::TariKeyAndId,
            commitment: &tari_common_types::types::CompressedCommitment,
            ephemeral_commitment: &tari_common_types::types::CompressedCommitment,
            txo_version: crate::transaction_components::TransactionOutputVersion,
            metadata_signature_message: &[u8; 32],
        ) -> Result<tari_common_types::types::ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
            self.inner.get_sender_partial_metadata_signature(
                ephemeral_private_nonce_id,
                sender_offset_key_id,
                commitment,
                ephemeral_commitment,
                txo_version,
                metadata_signature_message,
            )
        }

        fn generate_burn_claim_signature(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            amount: u64,
            claim_public_key: &tari_common_types::types::CompressedPublicKey,
            sidechain_id: Option<&tari_common_types::types::CompressedPublicKey>,
        ) -> Result<tari_common_types::types::CompressedSignature, crate::key_manager::error::KeyManagerError> {
            self.inner
                .generate_burn_claim_signature(commitment_mask_key_id, amount, claim_public_key, sidechain_id)
        }

        fn derive_burn_sender_offset_key(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
        ) -> Result<crate::key_manager::TariKeyAndId, crate::key_manager::error::KeyManagerError> {
            self.inner.derive_burn_sender_offset_key(commitment_mask_key_id)
        }

        fn compute_stealth_claim_public_key(
            &self,
            sender_offset_key_id: &crate::key_manager::TariKeyId,
            account_public_key: &tari_common_types::types::CompressedPublicKey,
        ) -> Result<tari_common_types::types::CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner
                .compute_stealth_claim_public_key(sender_offset_key_id, account_public_key)
        }

        fn stealth_address_script_spending_key(
            &self,
            commitment_mask_key_id: &crate::key_manager::TariKeyId,
            spend_key: &tari_common_types::types::CompressedPublicKey,
        ) -> Result<tari_common_types::types::CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner
                .stealth_address_script_spending_key(commitment_mask_key_id, spend_key)
        }
    }

    fn make_multisig_input<KM: TransactionKeyManagerInterface>(
        key_manager: &KM,
        amount: MicroMinotari,
    ) -> crate::transaction_components::WalletOutput {
        let (commitment_mask, script_key) = key_manager.get_next_commitment_mask_and_script_key().unwrap();
        let party_key = key_manager.get_random_key(None, None).unwrap();
        let sender_offset = key_manager.get_random_key(None, None).unwrap();
        let script = TariScript::new(vec![
            Opcode::CheckMultiSigVerify(1, 1, vec![party_key.pub_key], Box::new([0u8; 32])),
            Opcode::PushPubKey(Box::new(script_key.pub_key)),
        ])
        .unwrap();
        WalletOutputBuilder::new(amount, commitment_mask.key_id)
            .with_script(script)
            .with_features(OutputFeatures::default())
            .with_input_data(ExecutionStack::default())
            .encrypt_data_for_recovery(key_manager, None, MemoField::default())
            .unwrap()
            .with_script_key(script_key.key_id)
            .with_sender_offset_public_key(sender_offset.pub_key)
            .sign_metadata_signature(key_manager, &sender_offset.key_id)
            .unwrap()
            .try_build(key_manager)
            .unwrap()
    }

    #[test]
    fn multisig_session_refuses_single_address_and_fee_dominated_spend_before_reserving_keys() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let rules = create_consensus_manager();
        let consensus_constants = rules.consensus_constants(0);
        let calls = Arc::new(AtomicUsize::new(0));
        let key_manager = CountingKeyManager {
            inner: KeyManager::new_random().unwrap(),
            script_offset_calls: calls.clone(),
        };
        let recipient_km = KeyManager::new_random().unwrap();
        let single_recipient = TariAddress::new_single_address(
            recipient_km.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
        )
        .unwrap();
        let dual_recipient = TariAddress::new_dual_address(
            recipient_km.get_view_key().pub_key,
            recipient_km.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        // 1. Single address recipient on spend_multisig_utxo must fail before reserving keys
        let session = MultisigSession::new(key_manager.clone());
        let err = session
            .spend_multisig_utxo(
                vec![CompressedCheckSigSchnorrSignature::default()],
                single_recipient.clone(),
                make_multisig_input(&key_manager, MicroMinotari(100_000)),
                consensus_constants,
            )
            .unwrap_err();
        assert!(matches!(err, crate::TransactionBuilderError::InvalidAddressNoViewKey));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // 2. Spend where amount == fee (0 recipient amount) or fee > recipient amount must fail before reserving keys
        let (_, _, settled_amount) = session
            .spend_multisig_utxo(
                vec![CompressedCheckSigSchnorrSignature::default()],
                dual_recipient.clone(),
                make_multisig_input(&key_manager, MicroMinotari(100_000)),
                consensus_constants,
            )
            .unwrap();
        let exact_fee = MicroMinotari(100_000).saturating_sub(settled_amount);
        calls.store(0, Ordering::SeqCst);
        for too_small in [exact_fee, exact_fee.saturating_add(MicroMinotari(1))] {
            assert!(
                session
                    .spend_multisig_utxo(
                        vec![CompressedCheckSigSchnorrSignature::default()],
                        dual_recipient.clone(),
                        make_multisig_input(&key_manager, too_small),
                        consensus_constants,
                    )
                    .is_err()
            );
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }

        // 3. Single address recipient on create_deposit_multisig_transaction must fail before reserving keys
        let mut tx_builder =
            TransactionBuilder::new(consensus_constants.clone(), key_manager.clone(), Network::LocalNet).unwrap();
        tx_builder
            .with_input(make_multisig_input(&key_manager, MicroMinotari(100_000)))
            .unwrap();
        tx_builder.with_fee_per_gram(MicroMinotari(1));
        let mut deposit_session = MultisigSession::new(key_manager.clone());
        let future = deposit_session.create_deposit_multisig_transaction(
            MicroMinotari(1_000),
            1,
            vec![recipient_km.get_spend_key().pub_key],
            single_recipient,
            tx_builder,
            Uuid::nil(),
        );
        let Poll::Ready(res) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
            panic!("deposit to single address did not settle immediately");
        };
        assert!(matches!(
            res.unwrap_err(),
            crate::TransactionBuilderError::InvalidAddressNoViewKey
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
