//  Copyright 2021. The Tari Project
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
use std::fmt;

use tari_common_types::{
    tari_address::TariAddress,
    types::{ComAndPubSignature, CompressedPublicKey},
};
use tari_script::{ExecutionStack, TariScript};

use crate::{
    MicroMinotari,
    key_manager::{TariKeyId, TransactionKeyManagerInterface},
    transaction_components::{
        EncryptedData,
        MemoField,
        OutputFeatures,
        TransactionError,
        TransactionOutput,
        TransactionOutputVersion,
        WalletOutput,
        covenants::Covenant,
    },
};

#[derive(Clone)]
pub struct WalletOutputBuilder {
    version: TransactionOutputVersion,
    value: MicroMinotari,
    commitment_mask_key_id: TariKeyId,
    features: OutputFeatures,
    script: Option<TariScript>,
    script_lock_height: u64,
    covenant: Covenant,
    input_data: Option<ExecutionStack>,
    script_key_id: Option<TariKeyId>,
    sender_offset_public_key: Option<CompressedPublicKey>,
    metadata_signature: Option<ComAndPubSignature>,
    metadata_signed_by_receiver: bool,
    metadata_signed_by_sender: bool,
    encrypted_data: EncryptedData,
    custom_recovery_key_id: Option<TariKeyId>,
    minimum_value_promise: MicroMinotari,
    payment_id: MemoField,
}

impl fmt::Debug for WalletOutputBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WalletOutputBuilder")
            .field("version", &self.version)
            .field("value", &self.value)
            .field("commitment_mask_key_id", &self.commitment_mask_key_id)
            .field("features", &self.features)
            .field("script", &self.script)
            .field("script_lock_height", &self.script_lock_height)
            .field("covenant", &self.covenant)
            .field("input_data", &self.input_data)
            .field("script_key_id", &self.script_key_id)
            .field("sender_offset_public_key", &self.sender_offset_public_key)
            .field("metadata_signature", &self.metadata_signature)
            .field("metadata_signed_by_receiver", &self.metadata_signed_by_receiver)
            .field("metadata_signed_by_sender", &self.metadata_signed_by_sender)
            .field("encrypted_data", &self.encrypted_data)
            .field("custom_recovery_key_id", &self.custom_recovery_key_id)
            .field("minimum_value_promise", &self.minimum_value_promise)
            .field("payment_id", &self.payment_id)
            .finish()
    }
}

#[allow(dead_code)]
impl WalletOutputBuilder {
    pub fn new(value: MicroMinotari, commitment_mask_key_id: TariKeyId) -> Self {
        Self {
            version: TransactionOutputVersion::get_current_version(),
            value,
            commitment_mask_key_id,
            features: OutputFeatures::default(),
            script: None,
            script_lock_height: 0,
            covenant: Covenant::default(),
            input_data: None,
            script_key_id: None,
            sender_offset_public_key: None,
            metadata_signature: None,
            metadata_signed_by_receiver: false,
            metadata_signed_by_sender: false,
            encrypted_data: EncryptedData::default(),
            custom_recovery_key_id: None,
            minimum_value_promise: MicroMinotari::zero(),
            payment_id: MemoField::new_empty(),
        }
    }

    pub fn with_sender_offset_public_key(mut self, sender_offset_public_key: CompressedPublicKey) -> Self {
        self.sender_offset_public_key = Some(sender_offset_public_key);
        self
    }

    pub fn with_features(mut self, features: OutputFeatures) -> Self {
        self.features = features;
        self
    }

    pub fn with_script(mut self, script: TariScript) -> Self {
        self.script = Some(script);
        self
    }

    pub fn with_script_lock_height(mut self, height: u64) -> Self {
        self.script_lock_height = height;
        self
    }

    pub fn with_input_data(mut self, input_data: ExecutionStack) -> Self {
        self.input_data = Some(input_data);
        self
    }

    pub fn with_covenant(mut self, covenant: Covenant) -> Self {
        self.covenant = covenant;
        self
    }

    pub fn encrypt_data_for_recovery<KM: TransactionKeyManagerInterface>(
        mut self,
        key_manager: &KM,
        custom_recovery_key_id: Option<&TariKeyId>,
        payment_id: MemoField,
    ) -> Result<Self, TransactionError> {
        self.payment_id = payment_id.clone();
        self.encrypted_data = key_manager.encrypt_data_for_recovery(
            &self.commitment_mask_key_id,
            custom_recovery_key_id,
            self.value.as_u64(),
            payment_id,
        )?;
        Ok(self)
    }

    pub fn with_script_key(mut self, script_key_id: TariKeyId) -> Self {
        self.script_key_id = Some(script_key_id);
        self
    }

    pub fn with_version(mut self, version: TransactionOutputVersion) -> Self {
        self.version = version;
        self
    }

    pub fn with_minimum_value_promise(mut self, minimum_value_promise: MicroMinotari) -> Self {
        self.minimum_value_promise = minimum_value_promise;
        self
    }

    pub fn value(&self) -> MicroMinotari {
        self.value
    }

    pub fn features(&self) -> &OutputFeatures {
        &self.features
    }

    pub fn script(&self) -> Option<&TariScript> {
        self.script.as_ref()
    }

    pub fn covenant(&self) -> &Covenant {
        &self.covenant
    }

    pub fn encrypted_data(&self) -> &EncryptedData {
        &self.encrypted_data
    }

    /// Sign the metadata signature with no recipient address.
    ///
    /// On a ledger wallet a device held sender offset key is refused here, because the device signs only an output
    /// it can show for review: use [`Self::sign_metadata_signature_user_verified`] with the recipient's address, or
    /// the wallet's own address for an output to itself.
    pub fn sign_metadata_signature<KM: TransactionKeyManagerInterface>(
        mut self,
        key_manager: &KM,
        sender_offset_key_id: &TariKeyId,
    ) -> Result<Self, TransactionError> {
        let script = self
            .script
            .as_ref()
            .ok_or_else(|| TransactionError::BuilderError("Cannot sign metadata without a script".to_string()))?;
        let sender_offset_public_key = key_manager.get_public_key_at_key_id(sender_offset_key_id)?;
        let metadata_message = TransactionOutput::metadata_signature_message_from_parts(
            self.version,
            script,
            &self.features,
            &self.covenant,
            &self.encrypted_data,
            &self.minimum_value_promise,
        );
        let metadata_signature = key_manager.get_metadata_signature(
            &self.commitment_mask_key_id,
            &self.value.into(),
            sender_offset_key_id,
            self.version,
            &metadata_message,
            self.features.range_proof_type,
        )?;
        self.metadata_signature = Some(metadata_signature);
        self.metadata_signed_by_receiver = true;
        self.metadata_signed_by_sender = true;
        self.sender_offset_public_key = Some(sender_offset_public_key);
        Ok(self)
    }

    pub fn sign_metadata_signature_user_verified<KM: TransactionKeyManagerInterface>(
        mut self,
        key_manager: &KM,
        sender_offset_key_id: &TariKeyId,
        receiver_address: &TariAddress,
    ) -> Result<Self, TransactionError> {
        let script = self
            .script
            .as_ref()
            .ok_or_else(|| TransactionError::BuilderError("Cannot sign metadata without a script".to_string()))?;
        let sender_offset_public_key = key_manager.get_public_key_at_key_id(sender_offset_key_id)?;
        let metadata_signature = key_manager.get_metadata_signature_user_verified(
            &self.commitment_mask_key_id,
            self.value,
            sender_offset_key_id,
            self.version,
            &self.features,
            &self.covenant,
            &self.encrypted_data,
            self.minimum_value_promise,
            script,
            receiver_address,
        )?;
        self.metadata_signature = Some(metadata_signature);
        self.metadata_signed_by_receiver = true;
        self.metadata_signed_by_sender = true;
        self.sender_offset_public_key = Some(sender_offset_public_key);
        Ok(self)
    }

    /// Sign a partial multi-party metadata signature as the sender and receiver - `sender_offset_public_key_shares` and
    /// `ephemeral_pubkey_shares` from other participants are combined to enable creation of the challenge.
    ///
    /// Not supported on a ledger wallet with a `OneSidedSenderOffset` key, which never signs a raw challenge. The
    /// pre-mine leader's aggregated step 3, with a pre-mine sender offset key, is unaffected.
    // Ristretto point/scalar arithmetic, not integer arithmetic: these operators cannot overflow.
    #[allow(clippy::arithmetic_side_effects)]
    pub fn sign_partial_as_sender_and_receiver<KM: TransactionKeyManagerInterface>(
        mut self,
        key_manager: &KM,
        sender_offset_key_id: &TariKeyId,
        aggregated_sender_offset_public_key_shares: &CompressedPublicKey,
        aggregated_ephemeral_public_key_shares: &CompressedPublicKey,
    ) -> Result<Self, TransactionError> {
        let script = self
            .script
            .as_ref()
            .ok_or_else(|| TransactionError::BuilderError("Cannot sign metadata without a script".to_string()))?;
        let metadata_message = TransactionOutput::metadata_signature_message_from_parts(
            self.version,
            script,
            &self.features,
            &self.covenant,
            &self.encrypted_data,
            &self.minimum_value_promise,
        );

        let sender_offset_public_key_self = key_manager.get_public_key_at_key_id(sender_offset_key_id)?;
        let aggregate_sender_offset_public_key = aggregated_sender_offset_public_key_shares.to_public_key()? +
            &sender_offset_public_key_self.to_public_key()?;

        // Reserved, not chosen: the nonce is generated by whoever holds it and comes back as a handle that this
        // function spends once, a few lines down, and never again.
        //
        // Mind the window. The calls between here and the signature are device round trips on a ledger wallet, and
        // a transport failure, a timeout or the user rejecting a prompt returns through `?` without ever spending
        // this handle. There is no release instruction and the reserve cannot move later - the public nonce is an
        // input to those calls - so an abandoned handle is reclaimed only by the store evicting its oldest entry
        // on some later reservation. That is why the stores evict rather than refuse when full.
        let ephemeral_pubkey_self = key_manager.reserve_ephemeral_nonce()?;
        let aggregate_ephemeral_pubkey =
            aggregated_ephemeral_public_key_shares.to_public_key()? + &ephemeral_pubkey_self.pub_key.to_public_key()?;

        let receiver_partial_metadata_signature = key_manager.get_receiver_partial_metadata_signature(
            &self.commitment_mask_key_id,
            &self.value.into(),
            &CompressedPublicKey::new_from_pk(aggregate_sender_offset_public_key.clone()),
            &CompressedPublicKey::new_from_pk(aggregate_ephemeral_pubkey.clone()),
            self.version,
            &metadata_message,
            self.features.range_proof_type,
        )?;

        let commitment = key_manager.get_commitment(&self.commitment_mask_key_id, &self.value.into())?;
        let ephemeral_commitment = receiver_partial_metadata_signature.ephemeral_commitment();
        let challenge = TransactionOutput::finalize_metadata_signature_challenge(
            self.version,
            &CompressedPublicKey::new_from_pk(aggregate_sender_offset_public_key.clone()),
            ephemeral_commitment,
            &CompressedPublicKey::new_from_pk(aggregate_ephemeral_pubkey),
            &commitment,
            &metadata_message,
        );
        let sender_partial_metadata_signature_self = key_manager.sign_with_nonce_and_challenge(
            sender_offset_key_id,
            &ephemeral_pubkey_self.key_id,
            &challenge,
        )?;

        let metadata_signature = ComAndPubSignature::new_from_capk_signature(
            &receiver_partial_metadata_signature.to_capk_signature()? +
                &sender_partial_metadata_signature_self.to_schnorr_signature()?,
        );

        self.metadata_signature = Some(metadata_signature);
        self.metadata_signed_by_receiver = true;
        self.metadata_signed_by_sender = true;
        self.sender_offset_public_key = Some(CompressedPublicKey::new_from_pk(aggregate_sender_offset_public_key));
        Ok(self)
    }

    pub fn with_place_holder_metadata_signature<KM: TransactionKeyManagerInterface>(
        mut self,
        key_manager: &KM,
        sender_offset_key_id: &TariKeyId,
    ) -> Result<Self, TransactionError> {
        self.metadata_signature = Some(ComAndPubSignature::default());
        self.metadata_signed_by_receiver = true;
        self.metadata_signed_by_sender = true;

        let sender_offset_public_key = key_manager.get_public_key_at_key_id(sender_offset_key_id)?;
        self.sender_offset_public_key = Some(sender_offset_public_key);
        Ok(self)
    }

    pub fn try_build<KM: TransactionKeyManagerInterface>(
        self,
        key_manager: &KM,
    ) -> Result<WalletOutput, TransactionError> {
        if !self.metadata_signed_by_receiver {
            return Err(TransactionError::BuilderError(
                "Cannot build output because it has not been signed by the receiver".to_string(),
            ));
        }
        if !self.metadata_signed_by_sender {
            return Err(TransactionError::BuilderError(
                "Cannot build output because it has not been signed by the sender".to_string(),
            ));
        }
        let ub = WalletOutput::new(
            self.version,
            self.value,
            self.commitment_mask_key_id,
            self.features,
            self.script
                .ok_or_else(|| TransactionError::BuilderError("script must be set".to_string()))?,
            self.input_data
                .ok_or_else(|| TransactionError::BuilderError("input_data must be set".to_string()))?,
            self.script_key_id
                .ok_or_else(|| TransactionError::BuilderError("script_private_key must be set".to_string()))?,
            self.sender_offset_public_key
                .ok_or_else(|| TransactionError::BuilderError("sender_offset_public_key must be set".to_string()))?,
            self.metadata_signature
                .ok_or_else(|| TransactionError::BuilderError("metadata_signature must be set".to_string()))?,
            self.script_lock_height,
            self.covenant,
            self.encrypted_data,
            self.minimum_value_promise,
            self.payment_id,
            key_manager,
        )?;
        Ok(ub)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::key_manager::KeyManager;

    #[test]
    fn test_try_build() {
        let key_manager = KeyManager::new_random().unwrap();
        let (commitment_mask_key, script_key_id) = key_manager.get_next_commitment_mask_and_script_key().unwrap();
        let value = MicroMinotari(100);
        let kmob = WalletOutputBuilder::new(value, commitment_mask_key.key_id.clone());
        let kmob = kmob.with_script(TariScript::new(vec![]).unwrap());
        assert!(kmob.clone().try_build(&key_manager).is_err());
        let sender_offset = key_manager.get_random_key(None, None).unwrap();
        let kmob = kmob.with_sender_offset_public_key(sender_offset.pub_key);
        assert!(kmob.clone().try_build(&key_manager).is_err());
        let kmob = kmob.with_input_data(ExecutionStack::new(vec![]));
        let kmob = kmob.with_script_key(script_key_id.key_id);
        let kmob = kmob.with_features(OutputFeatures::default());
        let kmob = kmob
            .encrypt_data_for_recovery(&key_manager, None, MemoField::new_empty())
            .unwrap()
            .sign_metadata_signature(&key_manager, &sender_offset.key_id)
            .unwrap();
        match kmob.clone().try_build(&key_manager) {
            Ok(val) => {
                let output = val.to_transaction_output().unwrap();
                assert!(output.verify_metadata_signature().is_ok());
                key_manager
                    .verify_mask(output.commitment(), &commitment_mask_key.key_id, value.into())
                    .unwrap();

                let (recovered_key_id, recovered_value, _, _) = key_manager
                    .try_output_key_recovery(
                        output.commitment(),
                        output.encrypted_data(),
                        &output.sender_offset_public_key,
                    )
                    .unwrap()
                    .unwrap();
                let recovered_mask = key_manager.get_public_key_at_key_id(&recovered_key_id).unwrap();
                let original_mask = key_manager
                    .get_public_key_at_key_id(&commitment_mask_key.key_id)
                    .unwrap();
                assert_eq!(recovered_mask, original_mask);
                assert_eq!(recovered_value, value);
            },
            Err(e) => panic!("{}", e),
        }
    }

    #[test]
    fn test_partial_metadata_signatures() {
        let key_manager = KeyManager::new_random().unwrap();
        let (commitment_mask_key, script_key) = key_manager.get_next_commitment_mask_and_script_key().unwrap();
        let value = MicroMinotari(100);
        let kmob = WalletOutputBuilder::new(value, commitment_mask_key.key_id.clone());
        let kmob = kmob.with_script(TariScript::new(vec![]).unwrap());
        let sender_offset = key_manager.get_random_key(None, None).unwrap();
        let kmob = kmob.with_sender_offset_public_key(sender_offset.pub_key.clone());
        let kmob = kmob.with_input_data(ExecutionStack::new(vec![]));
        let kmob = kmob.with_script_key(script_key.key_id);
        let kmob = kmob.with_features(OutputFeatures::default());
        let kmob = kmob
            .encrypt_data_for_recovery(&key_manager, None, MemoField::new_empty())
            .unwrap()
            .sign_metadata_signature(&key_manager, &sender_offset.key_id)
            .unwrap();
        match kmob.clone().try_build(&key_manager) {
            Ok(wallet_output) => {
                let mut output = wallet_output.to_transaction_output().unwrap();
                assert!(output.verify_metadata_signature().is_ok());

                // Now we can swap out the metadata signature for one built from partial sender and receiver signatures
                let ephemeral_key = key_manager.reserve_ephemeral_nonce().unwrap();
                let metadata_message = TransactionOutput::metadata_signature_message(&wallet_output);

                let receiver_metadata_signature = key_manager
                    .get_receiver_partial_metadata_signature(
                        wallet_output.commitment_mask_key_id(),
                        &(wallet_output.value().into()),
                        wallet_output.sender_offset_public_key(),
                        &ephemeral_key.pub_key,
                        wallet_output.version(),
                        &metadata_message,
                        wallet_output.features().range_proof_type,
                    )
                    .unwrap();

                let commitment = key_manager
                    .get_commitment(wallet_output.commitment_mask_key_id(), &wallet_output.value().into())
                    .unwrap();
                let sender_metadata_signature = key_manager
                    .get_sender_partial_metadata_signature(
                        &ephemeral_key,
                        &sender_offset,
                        &commitment,
                        receiver_metadata_signature.ephemeral_commitment(),
                        wallet_output.version(),
                        &metadata_message,
                    )
                    .unwrap();

                let metadata_signature_from_partials = ComAndPubSignature::new_from_capk_signature(
                    &receiver_metadata_signature.to_capk_signature().unwrap() +
                        &sender_metadata_signature.to_capk_signature().unwrap(),
                );
                assert_ne!(output.metadata_signature, metadata_signature_from_partials);
                output.metadata_signature = metadata_signature_from_partials;
                assert!(output.verify_metadata_signature().is_ok());
            },
            Err(e) => panic!("{}", e),
        }
    }

    #[derive(Clone)]
    struct VersionRecordingKeyManager {
        inner: KeyManager,
        recorded_versions: std::sync::Arc<std::sync::Mutex<Vec<TransactionOutputVersion>>>,
    }

    impl crate::key_manager::SecretTransactionKeyManagerInterface for VersionRecordingKeyManager {
        fn get_private_key(
            &self,
            key_id: &TariKeyId,
        ) -> Result<tari_common_types::types::PrivateKey, crate::key_manager::error::KeyManagerError> {
            self.inner.get_private_key(key_id)
        }
    }

    impl TransactionKeyManagerInterface for VersionRecordingKeyManager {
        fn get_random_key(
            &self,
            encryption_key: Option<TariKeyId>,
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
            key_id: &TariKeyId,
        ) -> Result<CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner.get_public_key_at_key_id(key_id)
        }

        fn create_encrypted_key(
            &self,
            private_key: tari_common_types::types::PrivateKey,
            encryption_key: Option<TariKeyId>,
        ) -> Result<TariKeyId, crate::key_manager::error::KeyManagerError> {
            self.inner.create_encrypted_key(private_key, encryption_key)
        }

        fn get_commitment(
            &self,
            commitment_mask_key_id: &TariKeyId,
            value: &tari_common_types::types::PrivateKey,
        ) -> Result<tari_common_types::types::CompressedCommitment, crate::key_manager::error::KeyManagerError>
        {
            self.inner.get_commitment(commitment_mask_key_id, value)
        }

        fn verify_mask(
            &self,
            commitment: &tari_common_types::types::CompressedCommitment,
            commitment_mask_key_id: &TariKeyId,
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
        ) -> Result<CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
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
            commitment_mask_key_id: &TariKeyId,
            public_script_key: Option<&CompressedPublicKey>,
        ) -> Result<Option<TariKeyId>, crate::key_manager::error::KeyManagerError> {
            self.inner
                .find_script_key_id_from_commitment_mask_key_id(commitment_mask_key_id, public_script_key)
        }

        fn get_diffie_hellman_shared_secret(
            &self,
            secret_key_id: &TariKeyId,
            public_key: &CompressedPublicKey,
        ) -> Result<CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner.get_diffie_hellman_shared_secret(secret_key_id, public_key)
        }

        fn construct_range_proof(
            &self,
            commitment_mask_key_id: &TariKeyId,
            value: u64,
            min_value: u64,
        ) -> Result<tari_common_types::types::RangeProof, crate::key_manager::error::KeyManagerError> {
            self.inner
                .construct_range_proof(commitment_mask_key_id, value, min_value)
        }

        fn get_script_signature(
            &self,
            script_key_id: &TariKeyId,
            commitment_mask_key_id: &TariKeyId,
            value: &tari_common_types::types::PrivateKey,
            txi_version: crate::transaction_components::TransactionInputVersion,
            script_message: &[u8; 32],
        ) -> Result<ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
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
            commitment_mask_id: &TariKeyId,
            value: &tari_common_types::types::PrivateKey,
            txi_version: crate::transaction_components::TransactionInputVersion,
            ephemeral_pubkey: &CompressedPublicKey,
            script_public_key: &CompressedPublicKey,
            script_message: &[u8; 32],
        ) -> Result<ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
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
            commitment_mask_key_id: &TariKeyId,
            nonce_id: &TariKeyId,
            total_nonce: &CompressedPublicKey,
            total_excess: &CompressedPublicKey,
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
            commitment_mask_key_id: &TariKeyId,
            nonce: &TariKeyId,
        ) -> Result<CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner
                .get_txo_kernel_signature_excess_with_offset(commitment_mask_key_id, nonce)
        }

        fn get_txo_private_kernel_offset(
            &self,
            commitment_mask_key_id: &TariKeyId,
            nonce_id: &TariKeyId,
        ) -> Result<tari_common_types::types::PrivateKey, crate::key_manager::error::KeyManagerError> {
            self.inner
                .get_txo_private_kernel_offset(commitment_mask_key_id, nonce_id)
        }

        fn encrypt_data_for_recovery(
            &self,
            commitment_mask_key_id: &TariKeyId,
            custom_recovery_key_id: Option<&TariKeyId>,
            value: u64,
            payment_id: MemoField,
        ) -> Result<EncryptedData, crate::key_manager::error::KeyManagerError> {
            self.inner
                .encrypt_data_for_recovery(commitment_mask_key_id, custom_recovery_key_id, value, payment_id)
        }

        fn try_output_key_recovery(
            &self,
            commitment: &tari_common_types::types::CompressedCommitment,
            encrypted_data: &EncryptedData,
            sender_offset_public_key: &CompressedPublicKey,
        ) -> Result<
            Option<(
                TariKeyId,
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
            encrypted_data: &EncryptedData,
            custom_recovery_key_id: Option<tari_common_types::types::PrivateKey>,
        ) -> Result<bool, crate::key_manager::error::KeyManagerError> {
            self.inner
                .is_this_output_ours(commitment, encrypted_data, custom_recovery_key_id)
        }

        fn get_script_offset(
            &self,
            script_key_ids: &[TariKeyId],
            sender_offset_key_count: usize,
        ) -> Result<
            (
                tari_common_types::types::PrivateKey,
                Vec<crate::key_manager::TariKeyAndId>,
            ),
            crate::key_manager::error::KeyManagerError,
        > {
            self.inner.get_script_offset(script_key_ids, sender_offset_key_count)
        }

        fn get_metadata_signature(
            &self,
            commitment_mask_key_id: &TariKeyId,
            value_as_private_key: &tari_common_types::types::PrivateKey,
            sender_offset_key_id: &TariKeyId,
            txo_version: TransactionOutputVersion,
            metadata_signature_message: &[u8; 32],
            range_proof_type: crate::transaction_components::RangeProofType,
        ) -> Result<ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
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
            commitment_mask_key_id: &TariKeyId,
            value: MicroMinotari,
            sender_offset_key_id: &TariKeyId,
            txo_version: TransactionOutputVersion,
            features: &OutputFeatures,
            covenant: &Covenant,
            encrypted_data: &EncryptedData,
            minimum_value_promise: MicroMinotari,
            script: &TariScript,
            receiver_address: &TariAddress,
        ) -> Result<ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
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
            sender_offset_pub_key: Option<&CompressedPublicKey>,
        ) -> Result<tari_common_types::types::WalletMessageSchnorrSignature, crate::key_manager::error::KeyManagerError>
        {
            self.inner.sign_message_with_spend_key(message, sender_offset_pub_key)
        }

        fn sign_script_message(
            &self,
            private_key_id: &TariKeyId,
            challenge: &[u8],
        ) -> Result<tari_script::CompressedCheckSigSchnorrSignature, crate::key_manager::error::KeyManagerError>
        {
            self.inner.sign_script_message(private_key_id, challenge)
        }

        fn sign_script_message_with_spend_key_trusted(
            &self,
            message: &[u8],
            sender_offset_pub_key: Option<&CompressedPublicKey>,
        ) -> Result<tari_script::CompressedCheckSigSchnorrSignature, crate::key_manager::error::KeyManagerError>
        {
            self.inner
                .sign_script_message_with_spend_key_trusted(message, sender_offset_pub_key)
        }

        fn sign_with_nonce_and_challenge(
            &self,
            private_key_id: &TariKeyId,
            nonce_key_id: &TariKeyId,
            challenge: &[u8; 64],
        ) -> Result<tari_common_types::types::CompressedSignature, crate::key_manager::error::KeyManagerError> {
            self.inner
                .sign_with_nonce_and_challenge(private_key_id, nonce_key_id, challenge)
        }

        fn get_receiver_partial_metadata_signature(
            &self,
            commitment_mask_key_id: &TariKeyId,
            value: &tari_common_types::types::PrivateKey,
            sender_offset_public_key: &CompressedPublicKey,
            ephemeral_pubkey: &CompressedPublicKey,
            txo_version: TransactionOutputVersion,
            metadata_signature_message: &[u8; 32],
            range_proof_type: crate::transaction_components::RangeProofType,
        ) -> Result<ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
            self.recorded_versions.lock().unwrap().push(txo_version);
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
            txo_version: TransactionOutputVersion,
            metadata_signature_message: &[u8; 32],
        ) -> Result<ComAndPubSignature, crate::key_manager::error::KeyManagerError> {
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
            commitment_mask_key_id: &TariKeyId,
            amount: u64,
            claim_public_key: &CompressedPublicKey,
            sidechain_id: Option<&CompressedPublicKey>,
        ) -> Result<tari_common_types::types::CompressedSignature, crate::key_manager::error::KeyManagerError> {
            self.inner
                .generate_burn_claim_signature(commitment_mask_key_id, amount, claim_public_key, sidechain_id)
        }

        fn derive_burn_sender_offset_key(
            &self,
            commitment_mask_key_id: &TariKeyId,
        ) -> Result<crate::key_manager::TariKeyAndId, crate::key_manager::error::KeyManagerError> {
            self.inner.derive_burn_sender_offset_key(commitment_mask_key_id)
        }

        fn compute_stealth_claim_public_key(
            &self,
            sender_offset_key_id: &TariKeyId,
            account_public_key: &CompressedPublicKey,
        ) -> Result<CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner
                .compute_stealth_claim_public_key(sender_offset_key_id, account_public_key)
        }

        fn stealth_address_script_spending_key(
            &self,
            commitment_mask_key_id: &TariKeyId,
            spend_key: &CompressedPublicKey,
        ) -> Result<CompressedPublicKey, crate::key_manager::error::KeyManagerError> {
            self.inner
                .stealth_address_script_spending_key(commitment_mask_key_id, spend_key)
        }
    }

    #[test]
    fn sign_partial_as_sender_and_receiver_uses_configured_output_version() {
        use std::sync::{Arc, Mutex};

        let recorded_versions = Arc::new(Mutex::new(Vec::new()));
        let km = VersionRecordingKeyManager {
            inner: KeyManager::new_random().unwrap(),
            recorded_versions: recorded_versions.clone(),
        };
        let (mask_key, script_key) = km.get_next_commitment_mask_and_script_key().unwrap();
        let sender_offset = km.get_random_key(None, None).unwrap();

        let wallet_output = WalletOutputBuilder::new(MicroMinotari(100), mask_key.key_id)
            .with_version(TransactionOutputVersion::V1)
            .with_script(TariScript::default())
            .with_input_data(ExecutionStack::default())
            .with_script_key(script_key.key_id)
            .with_features(OutputFeatures::default())
            .encrypt_data_for_recovery(&km, None, MemoField::new_empty())
            .unwrap()
            .sign_partial_as_sender_and_receiver(
                &km,
                &sender_offset.key_id,
                &CompressedPublicKey::default(),
                &CompressedPublicKey::default(),
            )
            .unwrap()
            .try_build(&km)
            .unwrap();

        assert_eq!(wallet_output.version(), TransactionOutputVersion::V1);
        assert_eq!(recorded_versions.lock().unwrap().as_slice(), &[
            TransactionOutputVersion::V1
        ]);
        wallet_output
            .to_transaction_output()
            .unwrap()
            .verify_metadata_signature()
            .unwrap();
    }
}
