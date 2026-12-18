// Copyright 2025. The Tari Project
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
pub mod models;
pub mod offline_signer;
pub mod one_sided_signer;
pub mod payload_summary;

pub use models::PaymentRecipient;
pub use offline_signer::{
    DEFAULT_PAYLOAD_LIFETIME,
    MAX_PAYLOAD_LIFETIME,
    PayloadKeyPolicy,
    prepare_deposit_multisig_transaction,
    prepare_one_sided_transaction_for_signing,
    prepare_withdraw_multisig_transaction,
    sign_locked_deposit_multisig_transaction,
    sign_locked_transaction,
    sign_locked_withdraw_multisig_transaction,
    verify_offline_payload,
    verify_signed_result,
};
pub use payload_summary::{
    Confirmation,
    ConfirmationMode,
    ConfirmedPayload,
    OfflinePayload,
    OutputSummary,
    PayloadDetails,
    PayloadKind,
    PayloadNotConfirmed,
    PayloadSummary,
    RecipientSummary,
    present_payload_summary,
};

#[cfg(test)]
mod test {
    #![allow(clippy::indexing_slicing)]
    use rand::Rng;
    use tari_common::configuration::Network;
    use tari_common_types::{
        tari_address::{TariAddress, TariAddressFeatures},
        transaction::TxId,
        types::CompressedPublicKey,
    };
    use tari_script::{
        CompressedCheckSigSchnorrSignature,
        ExecutionStack,
        Opcode,
        StackItem,
        TariScript,
        push_pubkey_script,
    };

    use crate::{
        MicroMinotari,
        TransactionBuilder,
        TransactionBuilderError,
        crypto_factories::CryptoFactories,
        fee::{Fee, addressed_output_memo, recipient_output_features_and_scripts_size},
        key_manager::{
            KeyManager,
            SerializedKeyString,
            TariKeyId,
            TransactionKeyManagerInterface,
            error::KeyManagerError,
            wallet_types::{ViewWallet, WalletType},
        },
        multisig::script::derive_multisig_ephemeral_pubkeys,
        offline_signing::{
            ConfirmationMode,
            ConfirmedPayload,
            OfflinePayload,
            PayloadKeyPolicy,
            PayloadSummary,
            PaymentRecipient,
            models::{
                ConfirmationKind,
                PrepareDepositMultisigTransactionResult,
                PrepareOneSidedTransactionForSigningResult,
                SignedOneSidedTransactionResult,
                SignedTransaction,
                SigningReceipt,
                TransactionResult,
            },
            offline_signer::sign_locked_transaction,
            one_sided_signer::{
                multisig_pending_output,
                sign_multisig_transaction,
                validate_multisig_threshold,
                withdraw_pending_output,
            },
            prepare_deposit_multisig_transaction,
            prepare_one_sided_transaction_for_signing,
            prepare_withdraw_multisig_transaction,
            present_payload_summary,
            sign_locked_deposit_multisig_transaction,
            sign_locked_withdraw_multisig_transaction,
        },
        test_helpers::{create_consensus_manager, create_test_input},
        transaction_components::{
            EncryptedData,
            MemoField,
            OutputFeatures,
            WalletOutputBuilder,
            covenants::Covenant,
            memo_field::TxType,
            one_sided::public_key_to_output_encryption_key,
        },
        validation::transaction::TransactionInternalConsistencyValidator,
    };

    fn confirmed<P: OfflinePayload>(summary: PayloadSummary<P>) -> ConfirmedPayload<P> {
        let c = present_payload_summary(
            &summary,
            ConfirmationMode::NonInteractive,
            &mut Vec::new(),
            &mut std::io::empty(),
        )
        .unwrap();
        summary.confirm(c).unwrap()
    }

    /// The receipt must name the request it was embedded with, by a hash recomputed here from its canonical bytes.
    fn assert_receipt<P: OfflinePayload>(
        receipt: Option<&SigningReceipt>,
        request: &P,
        confirmation: ConfirmationKind,
    ) {
        use blake2::{Blake2b, Digest};
        use digest::consts::U32;
        use tari_crypto::hashing::DomainSeparatedHasher;
        use tari_hashing::OfflineSigningPayloadHashDomain;

        let receipt = receipt.expect("a signed result carries a receipt");
        let hash =
            DomainSeparatedHasher::<Blake2b<U32>, OfflineSigningPayloadHashDomain>::new_with_label("payload_hash")
                .chain_update(request.canonical_bytes().unwrap())
                .finalize();
        assert_eq!(receipt.payload_hash.as_slice(), AsRef::<[u8]>::as_ref(&hash));
        assert_eq!(receipt.tx_id, request.tx_id());
        assert_eq!(receipt.confirmation, confirmation);
        assert!(receipt.signed_at > 0);
    }

    fn create_view_key_manager(view_wallet: ViewWallet) -> Result<KeyManager, KeyManagerError> {
        let wallet = WalletType::ViewWallet(view_wallet);
        KeyManager::new(wallet)
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn offline_sign_is_valid() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(10000), 0, &alice_key_manager, vec![], None);
        let input2 = create_test_input(MicroMinotari(2000), 0, &alice_key_manager, vec![], None);
        let input3 = create_test_input(MicroMinotari(15000), 0, &alice_key_manager, vec![], None);
        // this replicates the behaviour od the oms that selects the inputs and starts the build tx process.
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap()
            .with_input(input2)
            .unwrap()
            .with_input(input3)
            .unwrap();

        // now we start the offline process
        let payment_id = MemoField::new_empty();
        let output_features = OutputFeatures::default();
        let amount = MicroMinotari(5000);

        let spend_key = bob_key_manager.get_spend_key().pub_key;
        let view_key = bob_key_manager.get_view_key().pub_key;
        let bob_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let spend_key = alice_view_key_manager.get_spend_key().pub_key;
        let view_key = alice_view_key_manager.get_view_key().pub_key;
        let alice_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let spend_key = alice_key_manager.get_spend_key().pub_key;
        let view_key = alice_key_manager.get_view_key().pub_key;
        let alice_address_s = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        assert_eq!(alice_address, alice_address_s);
        let recipients = [PaymentRecipient {
            amount,
            output_features: output_features.clone(),
            address: bob_address.clone(),
            payment_id: payment_id.clone(),
        }];

        let init = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            payment_id,
            alice_address,
            None,
        )
        .unwrap();

        assert_eq!(init.info.fee, MicroMinotari(0));
        assert_eq!(init.info.fee_per_gram, MicroMinotari(20));
        assert_eq!(init.info.inputs.len(), 3);
        assert_eq!(init.info.outputs.len(), 0);

        let signed = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(init)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        assert_receipt(signed.receipt.as_ref(), &signed.request, ConfirmationKind::NoPrompt);
        // A result written before receipts existed still loads
        let mut json: serde_json::Value = serde_json::from_str(&signed.to_json().unwrap()).unwrap();
        json.as_object_mut().unwrap().remove("receipt").unwrap();
        let old = SignedOneSidedTransactionResult::from_json(&json.to_string()).unwrap();
        assert_eq!(old.receipt, None);
        assert_eq!(old.signed_transaction, signed.signed_transaction);
        assert!(signed.signed_transaction.change_output.is_some());
        assert_eq!(
            signed.signed_transaction.transaction.body.kernels()[0].fee,
            MicroMinotari(3120)
        );
        assert_eq!(signed.signed_transaction.transaction.body.inputs().len(), 3);
        assert_eq!(signed.signed_transaction.transaction.body.outputs().len(), 2);
        assert_eq!(signed.signed_transaction.sent_hashes.len(), 1);
        assert_eq!(signed.signed_transaction.outputs.len(), 1);
        let tx = signed.signed_transaction.transaction.clone();

        let factories = CryptoFactories::default();
        let validator = TransactionInternalConsistencyValidator::new(false, rules, factories);
        assert!(validator.validate(&tx, None, None, u64::MAX).is_ok());
    }

    /// Prepare a one-sided payment of `amount` to `recipient` from a single input worth `input_value`, carrying
    /// `payment_id`, and sign it with the spend key.
    fn prepare_and_sign_one_sided(
        spend_key_manager: &KeyManager,
        view_key_manager: &KeyManager,
        recipient: &TariAddress,
        input_value: MicroMinotari,
        amount: MicroMinotari,
        payment_id: MemoField,
    ) -> Result<SignedOneSidedTransactionResult, TransactionBuilderError> {
        let init = prepare_one_sided(
            spend_key_manager,
            view_key_manager,
            recipient,
            input_value,
            amount,
            payment_id,
        );
        sign_one_sided(spend_key_manager, init, &PayloadKeyPolicy::default())
    }

    fn sign_one_sided(
        spend_key_manager: &KeyManager,
        init: PrepareOneSidedTransactionForSigningResult,
        policy: &PayloadKeyPolicy,
    ) -> Result<SignedOneSidedTransactionResult, TransactionBuilderError> {
        sign_locked_transaction(
            spend_key_manager,
            create_consensus_manager().consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(init)),
            policy,
        )
    }

    /// Prepare a one-sided payment of `amount` to `recipient` from a single input worth `input_value`, carrying
    /// `payment_id`.
    fn prepare_one_sided(
        spend_key_manager: &KeyManager,
        view_key_manager: &KeyManager,
        recipient: &TariAddress,
        input_value: MicroMinotari,
        amount: MicroMinotari,
        payment_id: MemoField,
    ) -> PrepareOneSidedTransactionForSigningResult {
        let rules = create_consensus_manager();
        let input = create_test_input(input_value, 0, spend_key_manager, vec![], None);
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap();
        let own_address = TariAddress::new_dual_address(
            view_key_manager.get_view_key().pub_key,
            view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let recipients = [PaymentRecipient {
            amount,
            output_features: OutputFeatures::default(),
            address: recipient.clone(),
            payment_id: payment_id.clone(),
        }];
        prepare_one_sided_transaction_for_signing(
            view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            payment_id,
            own_address,
            None,
        )
        .unwrap()
    }

    /// The signer must refuse any payload that would leave no change output, because the recipient outputs it
    /// returns would then give the view-key holder every term of the script offset but the spend key. A payload one
    /// microminotari over the boundary must sign, with that microminotari as change.
    #[test]
    fn offline_sign_requires_a_change_output() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_view_key_manager = create_view_key_manager(ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        ))
        .unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let amount = MicroMinotari(5000);

        // Measure the fee the payment carries without change, and what a change output would add to it, from a
        // builder in the state the signer's builder is in when it makes the change decision.
        let mut probe = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        probe
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(create_test_input(
                MicroMinotari(100_000),
                0,
                &alice_key_manager,
                vec![],
                None,
            ))
            .unwrap();
        probe
            .add_stealth_recipient(
                bob_address.clone(),
                amount,
                OutputFeatures::default(),
                MemoField::new_empty(),
            )
            .unwrap();
        probe.with_memo(MemoField::new_empty());
        let fee = probe.get_fee_estimate_without_change().unwrap();
        let change_fee = probe.get_change_output_fee(&[]).unwrap();
        assert!(change_fee > MicroMinotari::zero());

        // Inputs equal to amount plus fee: nothing is left for change.
        let err = prepare_and_sign_one_sided(
            &alice_key_manager,
            &alice_view_key_manager,
            &bob_address,
            amount + fee,
            amount,
            MemoField::new_empty(),
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                TransactionBuilderError::OfflineTransactionRequiresChange { remainder, change_fee: c }
                    if remainder == MicroMinotari::zero() && c == change_fee
            ),
            "expected the signer to refuse a payment without change, got {err:?}"
        );

        // A remainder that only covers the change output's own fee would leave a zero change, so it goes to the fee
        // and the payment is still refused.
        let err = prepare_and_sign_one_sided(
            &alice_key_manager,
            &alice_view_key_manager,
            &bob_address,
            amount + fee + change_fee,
            amount,
            MemoField::new_empty(),
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                TransactionBuilderError::OfflineTransactionRequiresChange { remainder, change_fee: c }
                    if remainder == change_fee && c == change_fee
            ),
            "expected the signer to refuse a payment without change, got {err:?}"
        );

        // One microminotari more and the payment signs with that as its change.
        let signed = prepare_and_sign_one_sided(
            &alice_key_manager,
            &alice_view_key_manager,
            &bob_address,
            amount + fee + change_fee + MicroMinotari(1),
            amount,
            MemoField::new_empty(),
        )
        .unwrap();
        let signed_tx = &signed.signed_transaction;
        assert_eq!(
            signed_tx.change_output.as_ref().map(|o| o.value()),
            Some(MicroMinotari(1))
        );
        assert_eq!(signed_tx.transaction.body.kernels()[0].fee, fee + change_fee);
        assert_eq!(signed_tx.transaction.body.outputs().len(), 2);
        let validator = TransactionInternalConsistencyValidator::new(false, rules, CryptoFactories::default());
        validator
            .validate(&signed_tx.transaction, None, None, u64::MAX)
            .unwrap();
    }

    /// The builder accepts a change-only transaction, so the signer itself must refuse a payload that sends nothing
    /// rather than sign it as a sweep of its inputs into change.
    #[test]
    fn offline_sign_refuses_a_payload_without_recipients_or_outputs() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_view_key_manager = create_view_key_manager(ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        ))
        .unwrap();
        let input = create_test_input(MicroMinotari(100_000), 0, &alice_key_manager, vec![], None);
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap();
        let own_address = one_sided_address(&alice_view_key_manager);
        let init = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &[],
            MemoField::new_empty(),
            own_address,
            None,
        )
        .unwrap();
        let err = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(init)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap_err();
        assert!(
            matches!(err, TransactionBuilderError::NoRecipients),
            "expected NoRecipients, got {err:?}"
        );
    }

    /// A payment id that fits the recipient's memo but leaves no room for the change memo, which also carries an
    /// address, the amounts and the sent output hash, means no change output can be built. The signer must refuse
    /// it while deciding fee and change, rather than sign the recipient output and fail on the change.
    #[test]
    fn offline_sign_refuses_a_payment_id_the_change_memo_cannot_carry() {
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_view_key_manager = create_view_key_manager(ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        ))
        .unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let payment_id = MemoField::new_open_from_string(&"x".repeat(200), TxType::PaymentToOther).unwrap();

        let err = prepare_and_sign_one_sided(
            &alice_key_manager,
            &alice_view_key_manager,
            &bob_address,
            MicroMinotari(100_000),
            MicroMinotari(5000),
            payment_id.clone(),
        )
        .unwrap_err();
        assert!(
            matches!(err, TransactionBuilderError::InvalidMemo(_)),
            "expected the signer to refuse the change memo, got {err:?}"
        );

        // The refusal comes from the fee and change decision itself, which the reservation makes before it mints any
        // sender offset key, and which the online wallet asks before it locks any input.
        let rules = create_consensus_manager();
        let builder_for = |input_value: MicroMinotari, amount: MicroMinotari| {
            let mut builder = TransactionBuilder::new(
                rules.consensus_constants(0).clone(),
                alice_key_manager.clone(),
                Network::LocalNet,
            )
            .unwrap();
            builder
                .with_fee_per_gram(MicroMinotari(20))
                .with_input(create_test_input(input_value, 0, &alice_key_manager, vec![], None))
                .unwrap();
            builder
                .add_stealth_recipient(
                    bob_address.clone(),
                    amount,
                    OutputFeatures::default(),
                    payment_id.clone(),
                )
                .unwrap();
            builder.with_memo(payment_id.clone());
            builder
        };
        let err = builder_for(MicroMinotari(100_000), MicroMinotari(5000))
            .check_offline_payload(&[])
            .unwrap_err();
        assert!(matches!(err, TransactionBuilderError::InvalidMemo(_)), "got {err:?}");

        // A payment that leaves nothing for change never needs the change memo, so it is not refused for it.
        let fee = builder_for(MicroMinotari(100_000), MicroMinotari(5000))
            .get_fee_estimate_without_change()
            .unwrap();
        let err = builder_for(MicroMinotari(5000) + fee, MicroMinotari(5000))
            .check_offline_payload(&[])
            .unwrap_err();
        assert!(
            matches!(err, TransactionBuilderError::OfflineTransactionRequiresChange { .. }),
            "got {err:?}"
        );
    }

    /// The signer refuses a payload whose fee exceeds the amount it sends, even though it leaves change.
    #[test]
    fn offline_sign_refuses_a_fee_greater_than_the_amount() {
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_view_key_manager = create_view_key_manager(ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        ))
        .unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let err = prepare_and_sign_one_sided(
            &alice_key_manager,
            &alice_view_key_manager,
            &bob_address,
            MicroMinotari(100_000),
            MicroMinotari(1),
            MemoField::new_empty(),
        )
        .unwrap_err();
        assert!(
            matches!(err, TransactionBuilderError::FeeGreaterThanAmount { .. }),
            "expected the signer to refuse the fee, got {err:?}"
        );
    }

    /// A payload carrying a directly-specified output must sign into a *valid* transaction.
    ///
    /// The output arrives with a metadata signature made against a sender offset key the signer does not hold, so the
    /// signer replaces both the key and the signature. Without that, the output travels into the body still signed
    /// against the discarded key and the whole transaction is unbroadcastable. The output here is built the way a
    /// wallet builds one — a genuine signature, not a placeholder — because a placeholder takes a different branch in
    /// the builder and would hide the defect.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn offline_sign_with_a_custom_output_is_valid() {
        use crate::test_helpers::{TestParams, UtxoTestParams};

        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(50000), 0, &alice_key_manager, vec![], None);
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap();

        // A fully formed output carrying a covenant, signed against a sender offset key that the offline signer will
        // replace
        let custom_value = MicroMinotari(6000);
        let covenant = crate::covenant!(identity()).unwrap();
        let custom_memo = MemoField::new_open(b"custom output".to_vec(), TxType::PaymentToOther).unwrap();
        let mut custom_output = TestParams::new(&alice_key_manager)
            .create_output(
                UtxoTestParams {
                    value: custom_value,
                    script: push_pubkey_script(&bob_key_manager.get_spend_key().pub_key),
                    covenant: covenant.clone(),
                    // A floor equal to the amount is shown and warned about, not refused
                    minimum_value_promise: custom_value,
                    payment_id: custom_memo.clone(),
                    ..Default::default()
                },
                &alice_view_key_manager,
            )
            .unwrap();
        assert_ne!(
            custom_output.metadata_signature(),
            &Default::default(),
            "the output must carry a real signature, or the builder takes its placeholder branch"
        );
        let custom_sender_offset = alice_view_key_manager.get_random_key(None, None).unwrap();
        // Encrypted data that disagrees with the shown amount and memo, which the signer must not publish
        let stale_encrypted_data = alice_view_key_manager
            .encrypt_data_for_recovery(
                custom_output.commitment_mask_key_id(),
                None,
                1,
                MemoField::new_open(b"not shown".to_vec(), TxType::PaymentToOther).unwrap(),
            )
            .unwrap();
        custom_output
            .change_encrypted_data(
                stale_encrypted_data.clone(),
                &custom_sender_offset.key_id,
                custom_memo.clone(),
                &alice_view_key_manager,
            )
            .unwrap();
        tx_builder
            .with_output(custom_output, custom_sender_offset.key_id, None)
            .unwrap();

        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let alice_address = TariAddress::new_dual_address(
            alice_view_key_manager.get_view_key().pub_key,
            alice_view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let amount = MicroMinotari(5000);
        let recipients = [PaymentRecipient {
            amount,
            output_features: OutputFeatures::default(),
            address: bob_address,
            payment_id: MemoField::new_empty(),
        }];

        let init = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            alice_address,
            None,
        )
        .unwrap();
        assert_eq!(init.info.outputs.len(), 1);
        assert_eq!(init.info.outputs[0].encrypted_data(), &stale_encrypted_data);

        // The summary the operator approves must account for the custom output and show its covenant
        let summary = PayloadSummary::from_one_sided(init.clone());
        assert_eq!(summary.total_output_amount, custom_value);
        assert_eq!(summary.total_spend(), amount.saturating_add(custom_value));
        let mut out = Vec::new();
        let confirmation =
            present_payload_summary(&summary, ConfirmationMode::Interactive, &mut out, &mut "y\n".as_bytes()).unwrap();
        let written = String::from_utf8(out).unwrap();
        assert!(written.contains("      Covenant: "), "{written}");
        assert_eq!(written.matches("carries a covenant").count(), 1, "{written}");
        assert!(written.contains("      floor   : 6000 µT"), "{written}");
        assert!(written.contains("reveals the exact amount on chain"), "{written}");
        let recap = &written[written.find("---- Recap ----").unwrap()..];
        assert!(
            recap.contains("(WARNING: unusual output features, see above)"),
            "{written}"
        );

        let signed = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            summary.confirm(confirmation).unwrap(),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        assert_receipt(signed.receipt.as_ref(), &signed.request, ConfirmationKind::Prompt);
        assert_eq!(
            signed
                .signed_transaction
                .transaction
                .body
                .outputs()
                .iter()
                .filter(|o| o.covenant == covenant)
                .count(),
            1,
            "the signed custom output must keep its covenant"
        );
        assert_eq!(
            signed
                .signed_transaction
                .transaction
                .body
                .outputs()
                .iter()
                .filter(|o| o.minimum_value_promise == custom_value)
                .count(),
            1,
            "the signed custom output must keep its floor"
        );

        // The summary shows the payload output's memo, so the published output must carry that memo and the shown
        // amount, not whatever the payload's own encrypted data said
        let published = signed
            .signed_transaction
            .transaction
            .body
            .outputs()
            .iter()
            .find(|o| o.covenant == covenant)
            .unwrap();
        assert_ne!(published.encrypted_data(), &stale_encrypted_data);
        let (_, value, memo, _) = alice_key_manager
            .try_output_key_recovery(
                published.commitment(),
                published.encrypted_data(),
                &published.sender_offset_public_key,
            )
            .unwrap()
            .expect("the custom output must be recoverable");
        assert_eq!(value, custom_value);
        let mut expected_memo = custom_memo.clone();
        expected_memo.set_fee(signed.signed_transaction.transaction.body.kernels()[0].fee);
        assert_eq!(memo, expected_memo);

        let tx = signed.signed_transaction.transaction.clone();
        // recipient + custom output + change
        assert_eq!(tx.body.outputs().len(), 3);
        for output in tx.body.outputs() {
            output.verify_metadata_signature().unwrap();
        }
        let fee = tx.body.kernels()[0].fee;
        assert_eq!(
            signed.signed_transaction.change_output.clone().unwrap().value(),
            MicroMinotari(50000)
                .saturating_sub(amount)
                .saturating_sub(custom_value)
                .saturating_sub(fee)
        );

        let factories = CryptoFactories::default();
        let validator = TransactionInternalConsistencyValidator::new(false, rules, factories);
        validator.validate(&tx, None, None, u64::MAX).unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn batch_offline_sign_is_valid() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let charlie_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(10000), 0, &alice_key_manager, vec![], None);
        let input2 = create_test_input(MicroMinotari(2000), 0, &alice_key_manager, vec![], None);
        let input3 = create_test_input(MicroMinotari(15000), 0, &alice_key_manager, vec![], None);
        // this replicates the behaviour od the oms that selects the inputs and starts the build tx process.
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap()
            .with_input(input2)
            .unwrap()
            .with_input(input3)
            .unwrap();

        // now we start the offline process
        let payment_id = MemoField::new_empty();
        let output_features = OutputFeatures::default();
        let amount = MicroMinotari(5000);

        let spend_key = bob_key_manager.get_spend_key().pub_key;
        let view_key = bob_key_manager.get_view_key().pub_key;
        let bob_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let spend_key = charlie_key_manager.get_spend_key().pub_key;
        let view_key = charlie_key_manager.get_view_key().pub_key;
        let charlie_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let spend_key = alice_view_key_manager.get_spend_key().pub_key;
        let view_key = alice_view_key_manager.get_view_key().pub_key;
        let alice_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let spend_key = alice_key_manager.get_spend_key().pub_key;
        let view_key = alice_key_manager.get_view_key().pub_key;
        let alice_address_s = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        assert_eq!(alice_address, alice_address_s);
        let recipients = [
            PaymentRecipient {
                amount,
                output_features: output_features.clone(),
                address: bob_address.clone(),
                payment_id: payment_id.clone(),
            },
            PaymentRecipient {
                amount,
                output_features: output_features.clone(),
                address: charlie_address.clone(),
                payment_id: payment_id.clone(),
            },
        ];

        let init = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            payment_id,
            alice_address,
            None,
        )
        .unwrap();

        assert_eq!(init.info.fee, MicroMinotari(0));
        assert_eq!(init.info.fee_per_gram, MicroMinotari(20));
        assert_eq!(init.info.inputs.len(), 3);
        assert_eq!(init.info.outputs.len(), 0);

        let signed = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(init)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        assert!(signed.signed_transaction.change_output.is_some());
        assert_eq!(
            signed.signed_transaction.transaction.body.kernels()[0].fee,
            MicroMinotari(4280)
        );
        assert_eq!(signed.signed_transaction.transaction.body.inputs().len(), 3);
        assert_eq!(signed.signed_transaction.transaction.body.outputs().len(), 3);
        assert_eq!(signed.signed_transaction.sent_hashes.len(), 2);
        assert_eq!(signed.signed_transaction.outputs.len(), 2);
        let tx = signed.signed_transaction.transaction.clone();

        let factories = CryptoFactories::default();
        let validator = TransactionInternalConsistencyValidator::new(false, rules, factories);
        assert!(validator.validate(&tx, None, None, u64::MAX).is_ok());
    }

    #[test]
    fn large_batch_offline_sign_is_valid() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();
        let mut recipients = Vec::new();
        let amount = 100;
        let payment_id = MemoField::new_empty();
        let output_features = OutputFeatures::default();
        for _i in 0..amount {
            let key_manager = KeyManager::new_random().unwrap();
            let spend_key = key_manager.get_spend_key().pub_key;
            let view_key = key_manager.get_view_key().pub_key;
            let address = TariAddress::new_dual_address(
                view_key,
                spend_key,
                Network::LocalNet,
                TariAddressFeatures::create_one_sided_only(),
                None,
            )
            .unwrap();
            let amount = 5000.into();
            let recipient = PaymentRecipient {
                amount,
                output_features: output_features.clone(),
                address,
                payment_id: payment_id.clone(),
            };
            recipients.push(recipient);
        }

        let input = create_test_input(MicroMinotari(1000000000), 0, &alice_key_manager, vec![], None);
        // this replicates the behaviour od the oms that selects the inputs and starts the build tx process.
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap();

        let spend_key = alice_view_key_manager.get_spend_key().pub_key;
        let view_key = alice_view_key_manager.get_view_key().pub_key;
        let alice_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let init = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            payment_id,
            alice_address,
            None,
        )
        .unwrap();

        assert_eq!(init.info.fee, MicroMinotari(0));
        assert_eq!(init.info.fee_per_gram, MicroMinotari(20));
        assert_eq!(init.info.inputs.len(), 1);
        assert_eq!(init.info.outputs.len(), 0);

        let signed = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(init)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        assert!(signed.signed_transaction.change_output.is_some());
        assert_eq!(
            signed.signed_transaction.transaction.body.kernels()[0].fee,
            MicroMinotari(115660)
        );
        assert_eq!(signed.signed_transaction.transaction.body.inputs().len(), 1);
        assert_eq!(signed.signed_transaction.transaction.body.outputs().len(), 101);
        assert_eq!(signed.signed_transaction.sent_hashes.len(), 100);
        assert_eq!(signed.signed_transaction.outputs.len(), 100);
        let tx = signed.signed_transaction.transaction.clone();

        let factories = CryptoFactories::default();
        let validator = TransactionInternalConsistencyValidator::new(false, rules, factories);
        assert!(validator.validate(&tx, None, None, u64::MAX).is_ok());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn offline_deposit_multisign_is_valid() {
        let rules = create_consensus_manager();
        let charlie_key_manager = KeyManager::new_random().unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();

        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();

        let bob_spend_key = bob_key_manager.get_spend_key().pub_key;
        let bob_view_key = bob_key_manager.get_view_key().pub_key;
        let bob_address = TariAddress::new_dual_address(
            bob_view_key,
            bob_spend_key.clone(),
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let spend_key = alice_view_key_manager.get_spend_key().pub_key;
        let view_key = alice_view_key_manager.get_view_key().pub_key;
        let alice_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let party_number = 2;

        let multisignature_participiants = vec![
            charlie_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_spend_key().pub_key,
            bob_spend_key.clone(),
        ];

        let input = create_test_input(MicroMinotari(10000), 0, &alice_key_manager, vec![], None);
        let input2 = create_test_input(MicroMinotari(2000), 0, &alice_key_manager, vec![], None);
        let input3 = create_test_input(MicroMinotari(15000), 0, &alice_key_manager, vec![], None);
        // this replicates the behaviour od the oms that selects the inputs and starts the build tx process.
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap()
            .with_input(input2)
            .unwrap()
            .with_input(input3)
            .unwrap();

        // now we start the offline process
        let payment_id = MemoField::new_empty();
        let output_features = OutputFeatures::default();
        let amount = MicroMinotari(5000);

        let spend_key = alice_key_manager.get_spend_key().pub_key;
        let view_key = alice_key_manager.get_view_key().pub_key;
        let alice_address_s = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        assert_eq!(alice_address, alice_address_s);
        let init = prepare_deposit_multisig_transaction(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder.clone(),
            amount,
            payment_id.clone(),
            output_features.clone(),
            party_number,
            multisignature_participiants.clone(),
            alice_address.clone(),
            bob_address.clone(),
            None,
        )
        .unwrap();

        assert_eq!(init.info.inputs.len(), 3);
        assert_eq!(init.info.outputs.len(), 0);

        let signed = sign_locked_deposit_multisig_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_multisig(init).unwrap()),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        assert_receipt(signed.receipt.as_ref(), &signed.request, ConfirmationKind::NoPrompt);

        assert!(signed.signed_transaction.change_output.is_some());
        assert_eq!(
            signed.signed_transaction.transaction.body.kernels()[0].fee,
            MicroMinotari(3280)
        );
        assert_eq!(signed.signed_transaction.transaction.body.inputs().len(), 3);
        assert_eq!(signed.signed_transaction.transaction.body.outputs().len(), 2);
        assert_eq!(signed.signed_transaction.sent_hashes.len(), 1);
        assert_eq!(signed.signed_transaction.outputs.len(), 1);
        let tx = signed.signed_transaction.transaction.clone();
        let factories = CryptoFactories::default();
        let validator = TransactionInternalConsistencyValidator::new(false, rules.clone(), factories);
        assert!(validator.validate(&tx, None, None, u64::MAX).is_ok());

        // The fee the signer charged is exactly the online estimate for the same declaration, change memo included.
        let mut probe = tx_builder.clone();
        probe.with_memo(payment_id.clone());
        let pending = multisig_pending_output(
            rules.consensus_constants(0),
            &bob_address,
            amount,
            &output_features,
            &payment_id,
            party_number,
            multisignature_participiants.len(),
        )
        .unwrap();
        let change_fee = probe.get_change_output_fee(std::slice::from_ref(&pending)).unwrap();
        let fee_without_change = probe.get_fee_estimate_with(&[pending]).unwrap();
        assert_eq!(
            signed.signed_transaction.transaction.body.kernels()[0].fee,
            fee_without_change + change_fee
        );

        // The same deposit, sized to spend every input exactly, leaves no change and must be refused.
        let init = prepare_deposit_multisig_transaction(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            MicroMinotari(27000) - fee_without_change,
            payment_id,
            output_features,
            party_number,
            multisignature_participiants,
            alice_address,
            bob_address,
            None,
        )
        .unwrap();
        let err = sign_locked_deposit_multisig_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_multisig(init).unwrap()),
            &PayloadKeyPolicy::default(),
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                TransactionBuilderError::OfflineTransactionRequiresChange { remainder, change_fee: c }
                    if remainder == MicroMinotari::zero() && c == change_fee
            ),
            "expected the signer to refuse a deposit without change, got {err:?}"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn offline_withdraw_multisign_is_valid() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();

        let charlie_key_manager = KeyManager::new_random().unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let alice_spend_key = alice_key_manager.get_spend_key();

        let bob_spend_key = bob_key_manager.get_spend_key().pub_key;
        let bob_view_key = bob_key_manager.get_view_key().pub_key;
        let bob_address = TariAddress::new_dual_address(
            bob_view_key,
            bob_spend_key.clone(),
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let spend_key = alice_key_manager.get_spend_key().pub_key;
        let view_key = alice_key_manager.get_view_key().pub_key;
        let alice_address_s = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let spend_key = alice_view_key_manager.get_spend_key().pub_key;
        let view_key = alice_view_key_manager.get_view_key().pub_key;
        let alice_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let party_number = 2;

        let multisignature_participiants = vec![
            charlie_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_spend_key().pub_key,
            bob_spend_key.clone(),
        ];

        let sender_offset_key = alice_view_key_manager.get_random_key(None, None).unwrap();

        let mut message = Box::new([0u8; 32]);
        rand::rng().fill_bytes(message.as_mut());

        let mut signatures: Vec<CompressedCheckSigSchnorrSignature> = Vec::new();

        let ephemeral_pubkeys = derive_multisig_ephemeral_pubkeys(
            &alice_view_key_manager,
            &multisignature_participiants,
            &sender_offset_key.key_id,
        )
        .unwrap();

        signatures.push(
            charlie_key_manager
                .sign_script_message_with_spend_key_trusted(&message[..], Some(&sender_offset_key.pub_key))
                .unwrap(),
        );
        signatures.push(
            bob_key_manager
                .sign_script_message_with_spend_key_trusted(&message[..], Some(&sender_offset_key.pub_key))
                .unwrap(),
        );

        let mut script_opcodes = vec![Opcode::CheckMultiSigVerify(
            party_number,
            u8::try_from(ephemeral_pubkeys.len()).unwrap(),
            ephemeral_pubkeys.clone(),
            message,
        )];

        let commitment_mask_private_key = TariKeyId::DHCommitmentMask {
            private_key: sender_offset_key.key_id.clone().into(),
            public_key: alice_spend_key.pub_key.clone(),
        };

        let script_pubkey = alice_key_manager
            .stealth_address_script_spending_key(&commitment_mask_private_key, &alice_spend_key.pub_key)
            .unwrap();

        script_opcodes.push(Opcode::PushPubKey(Box::new(script_pubkey.clone())));

        let full_script = TariScript::new(script_opcodes).unwrap();
        let amount = MicroMinotari(5000);
        let payment_id = MemoField::new_empty();
        let (commitment_mask_key, _script_key) = alice_view_key_manager
            .get_next_commitment_mask_and_script_key()
            .unwrap();

        let mut input_stack = ExecutionStack::default();

        for sig in signatures.clone() {
            input_stack.push(StackItem::Signature(sig)).unwrap();
        }

        let output_features = OutputFeatures::default();

        let script_key = TariKeyId::Derived {
            key: SerializedKeyString::from(commitment_mask_private_key.to_string()),
        };

        let input = WalletOutputBuilder::new(amount, commitment_mask_key.key_id.clone())
            .with_script(full_script.clone())
            .with_features(output_features.clone())
            .with_input_data(input_stack)
            .with_script_key(script_key.clone())
            .encrypt_data_for_recovery(&alice_view_key_manager, None, payment_id.clone())
            .unwrap()
            .with_sender_offset_public_key(sender_offset_key.pub_key.clone())
            .sign_metadata_signature_user_verified(
                &alice_view_key_manager,
                &sender_offset_key.key_id,
                &Default::default(),
            )
            .unwrap()
            .try_build(&alice_view_key_manager)
            .unwrap();

        let consensus_constants = rules.consensus_constants(0);

        let mut tx_builder = TransactionBuilder::new(
            consensus_constants.clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();

        let fee_per_gram = MicroMinotari(2);

        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(fee_per_gram)
            .with_input(input)
            .unwrap();

        // now we start the offline process

        let fee_calculator = Fee::new(*consensus_constants.transaction_weight_params());
        let script = push_pubkey_script(&Default::default());

        // Mirror what `PrepareWithdrawMultisigTransaction` does: the input goes to one recipient output, and that
        // output carries an `AddressAndData` memo which the builder charges for. The memo records the fee being
        // calculated here, so measure a zero-fee copy first.
        let measured_memo = addressed_output_memo(
            MemoField::default(),
            bob_address.clone(),
            MicroMinotari::zero(),
            TxType::PaymentToOther,
        )
        .unwrap();
        let features_and_scripts_byte_size = recipient_output_features_and_scripts_size(
            consensus_constants.transaction_weight_params(),
            &output_features,
            &script,
            &Covenant::default(),
            &measured_memo,
        )
        .unwrap();

        let fee: MicroMinotari = fee_calculator.calculate(fee_per_gram, 1, 1, 1, features_and_scripts_byte_size);
        let output_payment_id =
            addressed_output_memo(MemoField::default(), bob_address.clone(), fee, TxType::PaymentToOther).unwrap();
        assert!(
            output_payment_id.get_size() > payment_id.get_size(),
            "the output memo must be non-empty, otherwise this test cannot tell whether the estimate counts it"
        );

        assert_eq!(alice_address, alice_address_s);

        // Handing the whole input to the recipient leaves no change, and the signer must refuse it.
        let init = prepare_withdraw_multisig_transaction(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder.clone(),
            amount.checked_sub(fee).unwrap(),
            output_payment_id.clone(),
            output_features.clone(),
            alice_address.clone(),
            bob_address.clone(),
            None,
        )
        .unwrap();
        let err = sign_locked_withdraw_multisig_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_withdraw_multisig(init)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap_err();
        // Measured the way the signer measures it: with the memo and the recipient declared.
        let mut probe = tx_builder.clone();
        probe.with_memo(output_payment_id.clone());
        let recipient = PaymentRecipient {
            amount: MicroMinotari::zero(),
            output_features: output_features.clone(),
            address: bob_address.clone(),
            payment_id: output_payment_id.clone(),
        };
        let change_fee = probe
            .get_change_output_fee(&[
                withdraw_pending_output(consensus_constants, &recipient, &output_payment_id).unwrap(),
            ])
            .unwrap();
        assert!(
            matches!(
                err,
                TransactionBuilderError::OfflineTransactionRequiresChange { remainder, change_fee: c }
                    if remainder == MicroMinotari::zero() && c == change_fee
            ),
            "expected the signer to refuse a withdrawal without change, got {err:?}"
        );

        // Leaving just enough for one microminotari of change after the change output's own fee signs.
        let total_amount = amount - fee - change_fee - MicroMinotari(1);
        let init = prepare_withdraw_multisig_transaction(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            total_amount,
            output_payment_id,
            output_features,
            alice_address,
            bob_address,
            None,
        )
        .unwrap();
        assert_eq!(init.info.inputs.len(), 1);
        assert_eq!(init.info.outputs.len(), 0);
        let signed = sign_locked_withdraw_multisig_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_withdraw_multisig(init)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        assert_receipt(signed.receipt.as_ref(), &signed.request, ConfirmationKind::NoPrompt);
        assert_eq!(
            signed.signed_transaction.transaction.body.kernels()[0].fee,
            fee + change_fee
        );
        assert_eq!(
            signed.signed_transaction.change_output.as_ref().map(|o| o.value()),
            Some(MicroMinotari(1))
        );
        assert_eq!(signed.signed_transaction.transaction.body.inputs().len(), 1);
        assert_eq!(signed.signed_transaction.transaction.body.outputs().len(), 2);
        assert_eq!(signed.signed_transaction.sent_hashes.len(), 1);
        assert_eq!(signed.signed_transaction.outputs.len(), 1);
        let tx = signed.signed_transaction.transaction.clone();
        let factories = CryptoFactories::default();
        let validator = TransactionInternalConsistencyValidator::new(false, rules, factories);
        assert!(validator.validate(&tx, None, None, u64::MAX).is_ok());
    }

    fn one_sided_address(key_manager: &KeyManager) -> TariAddress {
        TariAddress::new_dual_address(
            key_manager.get_view_key().pub_key,
            key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap()
    }

    /// The recipient must find the sent output the way its scanner does: recover it with its own keys, and derive the
    /// script's final `PushPubKey` from the recovered mask. Returns the recovered memo.
    fn assert_recipient_recovers(
        recipient_key_manager: &KeyManager,
        signed: &SignedTransaction,
        amount: MicroMinotari,
    ) -> MemoField {
        let sent = signed
            .transaction
            .body
            .outputs()
            .iter()
            .find(|o| o.hash() == signed.sent_hashes[0])
            .unwrap();
        let (mask_key_id, value, memo, _) = recipient_key_manager
            .try_output_key_recovery(sent.commitment(), sent.encrypted_data(), &sent.sender_offset_public_key)
            .unwrap()
            .expect("the recipient must recover the sent output");
        assert_eq!(value, amount);
        let script_pubkey = recipient_key_manager
            .stealth_address_script_spending_key(&mask_key_id, &recipient_key_manager.get_spend_key().pub_key)
            .unwrap();
        let Some(Opcode::PushPubKey(scanned_pk)) = sent.script.as_slice().last() else {
            panic!("the sent output script must end with a PushPubKey");
        };
        assert_eq!(script_pubkey, **scanned_pk);
        memo
    }

    /// Prepare and sign a multisig deposit of `amount` from a single 100 000 µT input to `recipient`.
    fn sign_deposit(
        alice_key_manager: &KeyManager,
        recipient: &TariAddress,
        amount: MicroMinotari,
        payment_id: MemoField,
        tx_builder: TransactionBuilder<KeyManager>,
        participants: Vec<CompressedPublicKey>,
    ) -> SignedTransaction {
        let rules = create_consensus_manager();
        let init = prepare_deposit_multisig_transaction(
            alice_key_manager,
            TxId::new_random(),
            tx_builder,
            amount,
            payment_id,
            OutputFeatures::default(),
            2,
            participants,
            one_sided_address(alice_key_manager),
            recipient.clone(),
            None,
        )
        .unwrap();
        sign_locked_deposit_multisig_transaction(
            alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_multisig(init).unwrap()),
            &PayloadKeyPolicy::default(),
        )
        .unwrap()
        .signed_transaction
    }

    fn funded_builder(key_manager: &KeyManager) -> TransactionBuilder<KeyManager> {
        let rules = create_consensus_manager();
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(create_test_input(MicroMinotari(100_000), 0, key_manager, vec![], None))
            .unwrap();
        tx_builder
    }

    #[test]
    fn offline_deposit_multisig_output_is_recovered_by_recipient() {
        let alice_key_manager = KeyManager::new_random().unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let bob_address = one_sided_address(&bob_key_manager);
        let participants = vec![
            alice_key_manager.get_spend_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
        ];
        let amount = MicroMinotari(5000);

        let signed = sign_deposit(
            &alice_key_manager,
            &bob_address,
            amount,
            MemoField::new_empty(),
            funded_builder(&alice_key_manager),
            participants,
        );
        assert!(signed.change_output.is_some());
        assert_recipient_recovers(&bob_key_manager, &signed, amount);
    }

    /// The deposit memo carries the fee estimated before change is added, so the signer rewrites it with the final
    /// fee; the rewritten encrypted data must still be readable by the recipient.
    #[test]
    fn offline_deposit_multisig_with_pre_change_fee_memo_is_recovered_by_recipient() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let bob_address = one_sided_address(&bob_key_manager);
        let participants = vec![
            alice_key_manager.get_spend_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
        ];
        let amount = MicroMinotari(5000);
        let tx_builder = funded_builder(&alice_key_manager);

        let memo_with_fee = |fee| {
            MemoField::new_address_and_data(bob_address.clone(), fee, true, TxType::PaymentToOther, vec![1u8; 16])
                .unwrap()
        };
        let mut probe = tx_builder.clone();
        let temp_memo = memo_with_fee(MicroMinotari::zero());
        probe.with_memo(temp_memo.clone());
        let pending = multisig_pending_output(
            rules.consensus_constants(0),
            &bob_address,
            amount,
            &OutputFeatures::default(),
            &temp_memo,
            2,
            participants.len(),
        )
        .unwrap();
        let fee_without_change = probe.get_fee_estimate_with(&[pending]).unwrap();

        let signed = sign_deposit(
            &alice_key_manager,
            &bob_address,
            amount,
            memo_with_fee(fee_without_change),
            tx_builder,
            participants,
        );
        assert!(signed.change_output.is_some());
        let final_fee = signed.transaction.body.kernels()[0].fee;
        assert_ne!(final_fee, fee_without_change);

        let memo = assert_recipient_recovers(&bob_key_manager, &signed, amount);
        assert_eq!(memo.get_fee(), Some(final_fee));
    }

    /// As above for a withdrawal: the memo's pre-change fee is rewritten and the recipient must still recover it.
    #[test]
    fn offline_withdraw_multisig_with_pre_change_fee_memo_is_recovered_by_recipient() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let bob_address = one_sided_address(&bob_key_manager);
        let amount = MicroMinotari(50_000);
        let tx_builder = funded_builder(&alice_key_manager);

        let memo_with_fee = |fee| {
            addressed_output_memo(MemoField::default(), bob_address.clone(), fee, TxType::PaymentToOther).unwrap()
        };
        let mut probe = tx_builder.clone();
        let temp_memo = memo_with_fee(MicroMinotari::zero());
        probe.with_memo(temp_memo.clone());
        let recipient = PaymentRecipient {
            amount,
            output_features: OutputFeatures::default(),
            address: bob_address.clone(),
            payment_id: temp_memo.clone(),
        };
        let pending = withdraw_pending_output(rules.consensus_constants(0), &recipient, &temp_memo).unwrap();
        let fee_without_change = probe.get_fee_estimate_with(&[pending]).unwrap();

        let init = prepare_withdraw_multisig_transaction(
            &alice_key_manager,
            TxId::new_random(),
            tx_builder,
            amount,
            memo_with_fee(fee_without_change),
            OutputFeatures::default(),
            one_sided_address(&alice_key_manager),
            bob_address,
            None,
        )
        .unwrap();
        let signed = sign_locked_withdraw_multisig_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_withdraw_multisig(init)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap()
        .signed_transaction;
        assert!(signed.change_output.is_some());
        let final_fee = signed.transaction.body.kernels()[0].fee;
        assert_ne!(final_fee, fee_without_change);

        let memo = assert_recipient_recovers(&bob_key_manager, &signed, amount);
        assert_eq!(memo.get_fee(), Some(final_fee));
    }

    #[test]
    fn offline_multisig_prepare_refuses_a_recipient_without_a_view_key() {
        let alice_key_manager = KeyManager::new_random().unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let bob_single_address = TariAddress::new_single_address(
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
        )
        .unwrap();

        let err = prepare_deposit_multisig_transaction(
            &alice_key_manager,
            TxId::new_random(),
            funded_builder(&alice_key_manager),
            MicroMinotari(5000),
            MemoField::new_empty(),
            OutputFeatures::default(),
            2,
            vec![
                alice_key_manager.get_spend_key().pub_key,
                bob_key_manager.get_spend_key().pub_key,
            ],
            one_sided_address(&alice_key_manager),
            bob_single_address.clone(),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("Missing public view key"), "got {err:?}");

        let err = prepare_withdraw_multisig_transaction(
            &alice_key_manager,
            TxId::new_random(),
            funded_builder(&alice_key_manager),
            MicroMinotari(5000),
            MemoField::new_empty(),
            OutputFeatures::default(),
            one_sided_address(&alice_key_manager),
            bob_single_address,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("Missing public view key"), "got {err:?}");
    }

    #[test]
    fn offline_sign_can_be_claimed() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(100000), 0, &alice_key_manager, vec![], None);
        // this replicates the behaviour od the oms that selects the inputs and starts the build tx process.
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap();

        // now we start the offline process
        let spend_key = bob_key_manager.get_spend_key().pub_key;
        let view_key = bob_key_manager.get_view_key().pub_key;
        let bob_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let spend_key = alice_view_key_manager.get_spend_key().pub_key;
        let view_key = alice_view_key_manager.get_view_key().pub_key;
        let alice_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let payment_id_bob = MemoField::new_open_from_string("bob message", TxType::PaymentToOther).unwrap();
        let recipients = [PaymentRecipient {
            amount: MicroMinotari(5000),
            output_features: OutputFeatures::default(),
            address: bob_address.clone(),
            payment_id: payment_id_bob.clone(),
        }];
        let init = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            alice_address,
            None,
        )
        .unwrap();

        let signed = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(init)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        let tx = signed.signed_transaction.transaction.clone();

        let factories = CryptoFactories::default();
        let validator = TransactionInternalConsistencyValidator::new(false, rules, factories);
        assert!(validator.validate(&tx, None, None, u64::MAX).is_ok());

        let outputs = signed.signed_transaction.transaction.body.outputs();
        let mut sent_index = 99;
        for (i, output) in outputs.iter().enumerate() {
            if output.hash() == signed.signed_transaction.sent_hashes[0] {
                sent_index = i;
            }
        }
        let change_index = if sent_index == 0 { 1 } else { 0 };

        let change_output = &signed.signed_transaction.transaction.body.outputs()[change_index].clone();

        // let see if alice's view wallet can claim the change:
        assert!(
            alice_view_key_manager
                .is_this_output_ours(&change_output.commitment, &change_output.encrypted_data, None,)
                .unwrap()
        );
        // lets test the hot wallet
        assert!(
            alice_key_manager
                .is_this_output_ours(&change_output.commitment, &change_output.encrypted_data, None,)
                .unwrap()
        );

        // lets see if bob's wallet can claim the sent:
        let sent_output = &signed.signed_transaction.transaction.body.outputs()[sent_index].clone();
        let view_key = bob_key_manager.get_view_key();
        let shared_secret = bob_key_manager
            .get_diffie_hellman_shared_secret(&view_key.key_id, &sent_output.sender_offset_public_key)
            .unwrap();

        let recovery_key = public_key_to_output_encryption_key(&shared_secret).unwrap();
        let res =
            EncryptedData::decrypt_data(&recovery_key, &sent_output.commitment, &sent_output.encrypted_data).unwrap();
        assert_eq!(res.0, MicroMinotari(5000));
        assert_eq!(res.2, payment_id_bob);
    }

    #[test]
    fn view_only_cannot_sign_offline() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();

        let bob_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(10000), 0, &alice_key_manager, vec![], None);
        let input2 = create_test_input(MicroMinotari(2000), 0, &alice_key_manager, vec![], None);
        let input3 = create_test_input(MicroMinotari(15000), 0, &alice_key_manager, vec![], None);
        // this replicates the behaviour od the oms that selects the inputs and starts the build tx process.
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_lock_height(0)
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap()
            .with_input(input2)
            .unwrap()
            .with_input(input3)
            .unwrap();

        // now we start the offline process
        let payment_id = MemoField::new_empty();
        let output_features = OutputFeatures::default();
        let amount = MicroMinotari(5000);

        let spend_key = bob_key_manager.get_spend_key().pub_key;
        let view_key = bob_key_manager.get_view_key().pub_key;
        let bob_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let spend_key = alice_view_key_manager.get_spend_key().pub_key;
        let view_key = alice_view_key_manager.get_view_key().pub_key;
        let alice_address = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let spend_key = alice_key_manager.get_spend_key().pub_key;
        let view_key = alice_key_manager.get_view_key().pub_key;
        let alice_address_s = TariAddress::new_dual_address(
            view_key,
            spend_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        assert_eq!(alice_address, alice_address_s);
        let recipients = [PaymentRecipient {
            amount,
            output_features: output_features.clone(),
            address: bob_address.clone(),
            payment_id: payment_id.clone(),
        }];

        let init = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            payment_id,
            alice_address,
            None,
        )
        .unwrap();

        assert_eq!(init.info.inputs.len(), 3);
        assert_eq!(init.info.outputs.len(), 0);

        assert!(
            sign_locked_transaction(
                &alice_view_key_manager,
                rules.consensus_constants(0).clone(),
                Network::LocalNet,
                confirmed(PayloadSummary::from_one_sided(init)),
                &PayloadKeyPolicy::default()
            )
            .is_err()
        );
    }

    // -----------------------------------------------------------------------
    // Payload integrity tests (issue #7796)
    // -----------------------------------------------------------------------

    /// Verify that `sign_locked_transaction` rejects a payload whose recipient
    /// address was swapped after `prepare_one_sided_transaction_for_signing`
    /// produced the integrity signature.  This is the exact attack vector
    /// from the disclosure report: MITM swaps `recipients[0].address` from
    /// Bob to Mallory, then hands the tampered JSON to the offline signer.
    #[test]
    fn sign_locked_transaction_rejects_tampered_recipient() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();

        let bob_key_manager = KeyManager::new_random().unwrap();
        let mallory_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(10000), 0, &alice_key_manager, vec![], None);
        let input2 = create_test_input(MicroMinotari(10000), 0, &alice_key_manager, vec![], None);
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap()
            .with_input(input2)
            .unwrap();

        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let mallory_address = TariAddress::new_dual_address(
            mallory_key_manager.get_view_key().pub_key,
            mallory_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let alice_address = TariAddress::new_dual_address(
            alice_view_key_manager.get_view_key().pub_key,
            alice_view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let recipients = [PaymentRecipient {
            amount: MicroMinotari(5000),
            output_features: OutputFeatures::default(),
            address: bob_address,
            payment_id: MemoField::new_empty(),
        }];

        // Prepare the transaction — the payload is signed by alice's view key.
        let mut prepared = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            alice_address,
            None,
        )
        .unwrap();

        // Simulate MITM: swap recipient from Bob to Mallory.
        prepared.info.recipients[0].address = mallory_address;

        // The offline signer must detect the tamper and refuse to sign.
        let result = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        );
        assert!(
            result.is_err(),
            "sign_locked_transaction should reject a payload with a tampered recipient"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("tampered") || err_msg.contains("integrity") || err_msg.contains("invalid"),
            "Expected an integrity-check error message, got: {err_msg}"
        );
    }

    #[test]
    fn payload_parse_error_is_rendered_escaped() {
        use crate::offline_signing::models::{PrepareOneSidedTransactionForSigningResult, TransactionResult};

        // An unknown enum variant: serde quotes the decoded string in its error
        let json =
            r#"{"info":{"recipients":[{"output_features":{"output_type":"x\u001b[2J\u202e"}}]},"version":"5.0.0"}"#;
        let err = PrepareOneSidedTransactionForSigningResult::from_json(json)
            .unwrap_err()
            .to_string();
        assert!(err.contains("\\u{1b}[2J"), "{err}");
        assert!(err.contains("\\u{202e}"), "{err}");
        assert!(!err.chars().any(|c| c < ' ' || c == '\u{202e}'), "{err:?}");
    }

    #[test]
    fn sign_locked_requires_confirmed_payload() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(20000), 0, &alice_key_manager, vec![], None);
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap();
        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let alice_address = TariAddress::new_dual_address(
            alice_view_key_manager.get_view_key().pub_key,
            alice_view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let recipients = [PaymentRecipient {
            amount: MicroMinotari(5000),
            output_features: OutputFeatures::default(),
            address: bob_address.clone(),
            payment_id: MemoField::new_empty(),
        }];
        let prepared = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            alice_address,
            None,
        )
        .unwrap();

        let summary = PayloadSummary::from_one_sided(prepared);
        let mut out = Vec::new();
        let confirmation = present_payload_summary(
            &summary,
            ConfirmationMode::NonInteractive,
            &mut out,
            &mut std::io::empty(),
        )
        .unwrap();
        let written = String::from_utf8(out).unwrap();
        assert!(written.contains(&bob_address.to_base58()), "{written}");
        let confirmed = summary.confirm(confirmation).unwrap();

        sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed,
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
    }

    /// Verify that a payload signed by a *different* wallet's view key is
    /// rejected even if the payload content is otherwise intact.  This
    /// prevents a payload produced by wallet A from being signed by wallet B's
    /// offline signer.
    #[test]
    fn sign_locked_transaction_rejects_wrong_view_key() {
        let rules = create_consensus_manager();
        // Alice prepares the transaction.
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_keys = ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        );
        let alice_view_key_manager = create_view_key_manager(alice_keys).unwrap();

        // Bob is an unrelated wallet that happens to receive the JSON.
        let bob_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(10000), 0, &alice_key_manager, vec![], None);
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(input)
            .unwrap();

        let recipient_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let alice_address = TariAddress::new_dual_address(
            alice_view_key_manager.get_view_key().pub_key,
            alice_view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();

        let recipients = [PaymentRecipient {
            amount: MicroMinotari(1000),
            output_features: OutputFeatures::default(),
            address: recipient_address,
            payment_id: MemoField::new_empty(),
        }];

        // Alice prepares the payload (signed with alice's view key).
        let prepared = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            alice_address,
            None,
        )
        .unwrap();

        // Bob's offline signer receives this JSON.  Bob's view key does not
        // match alice's view key in the payload — this must be rejected.
        let result = sign_locked_transaction(
            &bob_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        );
        assert!(
            result.is_err(),
            "sign_locked_transaction must reject a payload whose view key does not match the signer's wallet"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("view public key") || err_msg.contains("integrity") || err_msg.contains("tampered"),
            "Expected a view-key mismatch error, got: {err_msg}"
        );
    }

    // -----------------------------------------------------------------------
    // Payload key id checks: the payload signature is made with the view key, so the online host can forge any
    // payload. A forged output key id must not make the signer touch the spend key.
    // -----------------------------------------------------------------------

    /// A prepared payload re-signed by the view key holder (the online host) with `forged` added to its outputs.
    fn forged_payload(
        alice_key_manager: &KeyManager,
        forged: impl FnOnce(&KeyManager) -> crate::transaction_components::WalletOutput,
    ) -> crate::offline_signing::models::PrepareOneSidedTransactionForSigningResult {
        let rules = create_consensus_manager();
        let alice_view_key_manager = create_view_key_manager(ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        ))
        .unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();

        let input = create_test_input(MicroMinotari(20000), 0, alice_key_manager, vec![], None);
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(5))
            .with_input(input)
            .unwrap();

        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let alice_address = TariAddress::new_dual_address(
            alice_view_key_manager.get_view_key().pub_key,
            alice_view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let recipients = [PaymentRecipient {
            amount: MicroMinotari(1000),
            output_features: OutputFeatures::default(),
            address: bob_address,
            payment_id: MemoField::new_empty(),
        }];
        let mut prepared = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            alice_address,
            None,
        )
        .unwrap();

        // The host adds its output and re-signs: it holds the view key, so the payload signature still verifies.
        prepared.info.outputs.push(forged(&alice_view_key_manager));
        let canonical = crate::offline_signing::models::borsh_canonical_one_sided(
            &prepared.version,
            prepared.tx_id,
            &prepared.info,
            prepared.payload_key_id.as_ref(),
            prepared.expires_at,
        )
        .unwrap();
        prepared.payload_signature = crate::offline_signing::offline_signer::sign_payload(
            &alice_view_key_manager,
            &TariKeyId::ViewKey,
            &canonical,
        )
        .unwrap();
        prepared
    }

    /// A payload output with the given key ids, carrying a cached commitment so that no key manager call is needed
    /// to build it.
    fn output_with_key_ids(
        key_manager: &KeyManager,
        commitment_mask_key_id: TariKeyId,
        script_key_id: TariKeyId,
    ) -> crate::transaction_components::WalletOutput {
        let features = OutputFeatures {
            range_proof_type: crate::transaction_components::RangeProofType::RevealedValue,
            ..Default::default()
        };
        crate::transaction_components::WalletOutput::new_from_parts(
            Default::default(),
            MicroMinotari(1000),
            commitment_mask_key_id,
            features,
            push_pubkey_script(&key_manager.get_spend_key().pub_key),
            ExecutionStack::default(),
            script_key_id,
            Default::default(),
            Default::default(),
            0,
            Covenant::default(),
            EncryptedData::default(),
            MicroMinotari(1000),
            None,
            MemoField::new_empty(),
            Default::default(),
            Default::default(),
        )
    }

    fn assert_key_id_refused(
        result: Result<crate::offline_signing::models::SignedOneSidedTransactionResult, crate::TransactionBuilderError>,
        expected_field: &str,
    ) {
        match result {
            Err(crate::TransactionBuilderError::OfflinePayloadKeyIdNotAllowed { field, .. }) => {
                assert_eq!(field, expected_field)
            },
            Err(e) => panic!("expected the payload key id to be refused, got: {e}"),
            Ok(_) => panic!("expected the payload key id to be refused, but the payload was signed"),
        }
    }

    /// The GHSA attack: a forged payload output whose commitment mask is the spend key. Before the fix the signer
    /// encrypted the spend key into the output's recovery data, which the host decrypts with the view key.
    #[test]
    fn sign_locked_transaction_refuses_a_spend_key_mask() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let prepared = forged_payload(&alice_key_manager, |km| {
            let script_key = TariKeyId::Derived {
                key: (&km.get_random_key(None, None).unwrap().key_id).into(),
            };
            output_with_key_ids(km, TariKeyId::SpendKey, script_key)
        });

        let result = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        );
        assert_key_id_refused(result, "outputs[0].commitment_mask_key_id");
    }

    /// Every root-bearing key id is refused as a payload mask, and as a payload script key.
    #[test]
    fn sign_locked_transaction_refuses_root_bearing_payload_key_ids() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let good_mask = alice_key_manager.get_random_key(None, None).unwrap().key_id;
        let bad_ids = [
            TariKeyId::SpendKey,
            TariKeyId::ViewKey,
            TariKeyId::CodeTemplateAuthor,
            TariKeyId::Zero,
            TariKeyId::Derived {
                key: (&good_mask).into(),
            },
        ];
        for bad in bad_ids {
            let mask_bad = bad.clone();
            let prepared = forged_payload(&alice_key_manager, |km| {
                output_with_key_ids(km, mask_bad, TariKeyId::Derived {
                    key: (&good_mask).into(),
                })
            });
            let result = sign_locked_transaction(
                &alice_key_manager,
                rules.consensus_constants(0).clone(),
                Network::LocalNet,
                confirmed(PayloadSummary::from_one_sided(prepared)),
                &PayloadKeyPolicy::default(),
            );
            assert_key_id_refused(result, "outputs[0].commitment_mask_key_id");

            // `Derived` over a mask is exactly what a script key is, and the spend key is allowed as the script key of
            // a `PushPubKey(<our spend key>)` script (the script `output_with_key_ids` uses); both are covered below
            if matches!(bad, TariKeyId::Derived { .. } | TariKeyId::SpendKey) {
                continue;
            }
            let script_bad = bad.clone();
            let prepared = forged_payload(&alice_key_manager, |km| {
                output_with_key_ids(km, good_mask.clone(), script_bad)
            });
            let result = sign_locked_transaction(
                &alice_key_manager,
                rules.consensus_constants(0).clone(),
                Network::LocalNet,
                confirmed(PayloadSummary::from_one_sided(prepared)),
                &PayloadKeyPolicy::default(),
            );
            assert_key_id_refused(result, "outputs[0].script_key_id");
        }
    }

    /// Key ids nested too deep are refused, whether the nesting is hidden under an otherwise valid mask branch or
    /// stacked as `Derived` script keys.
    #[test]
    fn sign_locked_transaction_refuses_deeply_nested_payload_key_ids() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let good_mask = alice_key_manager.get_random_key(None, None).unwrap().key_id;

        // An `Encrypted` mask whose encryption key is a three-deep `Derived` chain
        let deep_mask: TariKeyId = "encrypted.0102.derived.derived.derived.spend_key".parse().unwrap();
        let script_key = TariKeyId::Derived {
            key: (&good_mask).into(),
        };
        let prepared = forged_payload(&alice_key_manager, |km| output_with_key_ids(km, deep_mask, script_key));
        let result = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        );
        assert_key_id_refused(result, "outputs[0].commitment_mask_key_id");

        // A three-deep `Derived` script key
        let deep_script_key: TariKeyId = format!("derived.derived.derived.{good_mask}").parse().unwrap();
        let prepared = forged_payload(&alice_key_manager, |km| {
            output_with_key_ids(km, good_mask.clone(), deep_script_key)
        });
        let result = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        );
        assert_key_id_refused(result, "outputs[0].script_key_id");
    }

    /// A key id longer than 1 KiB is refused even when its branch and nesting are fine.
    #[test]
    fn sign_locked_transaction_refuses_an_oversized_payload_key_id() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let good_mask = alice_key_manager.get_random_key(None, None).unwrap().key_id;
        let huge_mask = TariKeyId::Encrypted {
            encrypted: vec![1u8; 600],
            key: (&TariKeyId::ViewKey).into(),
        };
        let script_key = TariKeyId::Derived {
            key: (&good_mask).into(),
        };
        let prepared = forged_payload(&alice_key_manager, |km| output_with_key_ids(km, huge_mask, script_key));
        let result = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        );
        match result {
            Err(crate::TransactionBuilderError::OfflinePayloadKeyIdNotAllowed { field, key_id }) => {
                assert_eq!(field, "outputs[0].commitment_mask_key_id");
                // The refused id is echoed redacted, not as the 1200+ characters of ciphertext the payload carried
                assert_eq!(key_id, "encrypted.[600 bytes].view_key");
            },
            Err(e) => panic!("expected the payload key id to be refused, got: {e}"),
            Ok(_) => panic!("expected the payload key id to be refused, but the payload was signed"),
        }
    }

    /// Forged inputs are checked too.
    #[test]
    fn sign_locked_transaction_refuses_a_spend_key_input_mask() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let mut prepared = forged_payload(&alice_key_manager, |km| {
            let mask = km.get_random_key(None, None).unwrap().key_id;
            let script_key = TariKeyId::Derived { key: (&mask).into() };
            output_with_key_ids(km, mask, script_key)
        });
        let script_key = prepared.info.inputs[0].script_key_id().clone();
        prepared.info.inputs[0] = output_with_key_ids(&alice_key_manager, TariKeyId::SpendKey, script_key);
        let canonical = crate::offline_signing::models::borsh_canonical_one_sided(
            &prepared.version,
            prepared.tx_id,
            &prepared.info,
            prepared.payload_key_id.as_ref(),
            prepared.expires_at,
        )
        .unwrap();
        prepared.payload_signature =
            crate::offline_signing::offline_signer::sign_payload(&alice_key_manager, &TariKeyId::ViewKey, &canonical)
                .unwrap();

        let result = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        );
        assert_key_id_refused(result, "inputs[0].commitment_mask_key_id");
    }

    /// A non-stealth output, as the wallet holds it: a `PushPubKey(<spend key>)`-style script with the spend key as
    /// its script key.
    fn non_stealth_input(
        key_manager: &KeyManager,
        amount: MicroMinotari,
        script: TariScript,
    ) -> crate::transaction_components::WalletOutput {
        input_with_script_key(key_manager, amount, script, TariKeyId::SpendKey)
    }

    /// A signed wallet output with the given script and script key, under a fresh mask.
    fn input_with_script_key(
        key_manager: &KeyManager,
        amount: MicroMinotari,
        script: TariScript,
        script_key: TariKeyId,
    ) -> crate::transaction_components::WalletOutput {
        let mask = key_manager.get_random_key(None, None).unwrap();
        let sender_offset = key_manager.get_random_key(None, None).unwrap();
        WalletOutputBuilder::new(amount, mask.key_id)
            .with_script(script)
            .encrypt_data_for_recovery(key_manager, None, MemoField::new_empty())
            .unwrap()
            .with_input_data(ExecutionStack::default())
            .with_sender_offset_public_key(sender_offset.pub_key)
            .with_script_key(script_key)
            .sign_metadata_signature(key_manager, &sender_offset.key_id)
            .unwrap()
            .try_build(key_manager)
            .unwrap()
    }

    /// Non-stealth outputs (for example non-stealth coinbases) carry the spend key as their script key. They are
    /// ordinary wallet funds, so an offline payload spending one must still sign.
    #[test]
    fn sign_locked_transaction_signs_a_non_stealth_spend_key_script_input() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_view_key_manager = create_view_key_manager(ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        ))
        .unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();

        let input = non_stealth_input(
            &alice_key_manager,
            MicroMinotari(20000),
            push_pubkey_script(&alice_key_manager.get_spend_key().pub_key),
        );
        assert_eq!(*input.script_key_id(), TariKeyId::SpendKey);
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(5))
            .with_input(input)
            .unwrap();

        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let alice_address = TariAddress::new_dual_address(
            alice_view_key_manager.get_view_key().pub_key,
            alice_view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let recipients = [PaymentRecipient {
            amount: MicroMinotari(5000),
            output_features: OutputFeatures::default(),
            address: bob_address,
            payment_id: MemoField::new_empty(),
        }];
        let prepared = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            alice_address,
            None,
        )
        .unwrap();

        let signed = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        let validator = TransactionInternalConsistencyValidator::new(false, rules, CryptoFactories::default());
        validator
            .validate(&signed.signed_transaction.transaction, None, None, u64::MAX)
            .unwrap();
    }

    /// The spend key is only allowed as a script key when the script is exactly `PushPubKey(<our spend key>)`.
    #[test]
    fn sign_locked_transaction_refuses_a_spend_key_script_key_on_any_other_script() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let other_key = KeyManager::new_random().unwrap().get_spend_key().pub_key;
        let scripts = [
            TariScript::new(vec![Opcode::Nop]).unwrap(),
            push_pubkey_script(&other_key),
            TariScript::new(vec![
                Opcode::PushPubKey(Box::new(alice_key_manager.get_spend_key().pub_key)),
                Opcode::Nop,
            ])
            .unwrap(),
        ];
        for script in scripts {
            let mut prepared = forged_payload(&alice_key_manager, |km| {
                let mask = km.get_random_key(None, None).unwrap().key_id;
                let script_key = TariKeyId::Derived { key: (&mask).into() };
                output_with_key_ids(km, mask, script_key)
            });
            prepared.info.inputs[0] = non_stealth_input(&alice_key_manager, MicroMinotari(20000), script);
            let canonical = crate::offline_signing::models::borsh_canonical_one_sided(
                &prepared.version,
                prepared.tx_id,
                &prepared.info,
                prepared.payload_key_id.as_ref(),
                prepared.expires_at,
            )
            .unwrap();
            prepared.payload_signature = crate::offline_signing::offline_signer::sign_payload(
                &alice_key_manager,
                &TariKeyId::ViewKey,
                &canonical,
            )
            .unwrap();

            let result = sign_locked_transaction(
                &alice_key_manager,
                rules.consensus_constants(0).clone(),
                Network::LocalNet,
                confirmed(PayloadSummary::from_one_sided(prepared)),
                &PayloadKeyPolicy::default(),
            );
            assert_key_id_refused(result, "inputs[0].script_key_id");
        }
    }

    /// An imported output's script key id is `Encrypted` under the spend key, and the host sees it in any payload that
    /// spends that output. Replayed as a forged output's mask, or under `Derived` as a script key, it must be refused;
    /// so must a `DH*` mask over the spend key. As a plain script key it is allowed, see
    /// `sign_locked_transaction_signs_an_imported_input`.
    #[test]
    fn sign_locked_transaction_refuses_key_ids_over_the_spend_key() {
        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let good_mask = alice_key_manager.get_random_key(None, None).unwrap().key_id;
        let good_script_key = TariKeyId::Derived {
            key: (&good_mask).into(),
        };
        let imported_script_key = alice_key_manager
            .create_encrypted_key(
                tari_common_types::types::PrivateKey::from(7u64),
                Some(alice_key_manager.get_spend_key().key_id),
            )
            .unwrap();
        let dh_over_spend_key = TariKeyId::DHCommitmentMask {
            public_key: alice_key_manager.get_spend_key().pub_key,
            private_key: (&TariKeyId::SpendKey).into(),
        };

        let cases = [
            (
                imported_script_key.clone(),
                good_script_key.clone(),
                "outputs[0].commitment_mask_key_id",
            ),
            (
                good_mask.clone(),
                TariKeyId::Derived {
                    key: (&imported_script_key).into(),
                },
                "outputs[0].script_key_id",
            ),
            (dh_over_spend_key, good_script_key, "outputs[0].commitment_mask_key_id"),
        ];
        for (mask, script_key, field) in cases {
            let prepared = forged_payload(&alice_key_manager, |km| output_with_key_ids(km, mask, script_key));
            let result = sign_locked_transaction(
                &alice_key_manager,
                rules.consensus_constants(0).clone(),
                Network::LocalNet,
                confirmed(PayloadSummary::from_one_sided(prepared)),
                &PayloadKeyPolicy::default(),
            );
            assert_key_id_refused(result, field);
        }
    }

    /// An imported output, built the way `UnblindedOutput::to_wallet_output` builds it: mask `Encrypted` under the
    /// view key, script key `Encrypted` under the spend key, script `PushPubKey(s·G)`. Spending it offline must still
    /// sign.
    #[test]
    fn sign_locked_transaction_signs_an_imported_input() {
        use tari_common_types::types::{CompressedPublicKey, PrivateKey};
        use tari_crypto::keys::SecretKey;

        let rules = create_consensus_manager();
        let alice_key_manager = KeyManager::new_random().unwrap();
        let alice_view_key_manager = create_view_key_manager(ViewWallet::new(
            alice_key_manager.get_spend_key().pub_key,
            alice_key_manager.get_private_view_key(),
            None,
        ))
        .unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();

        let mask = alice_key_manager
            .create_encrypted_key(PrivateKey::random(&mut rand::rng()), None)
            .unwrap();
        let script_private_key = PrivateKey::random(&mut rand::rng());
        let script_public_key = CompressedPublicKey::from_secret_key(&script_private_key);
        let script_key = alice_key_manager
            .create_encrypted_key(script_private_key, Some(alice_key_manager.get_spend_key().key_id))
            .unwrap();
        let sender_offset = alice_key_manager.get_random_key(None, None).unwrap();
        let input = WalletOutputBuilder::new(MicroMinotari(20000), mask)
            .with_script(push_pubkey_script(&script_public_key))
            .encrypt_data_for_recovery(&alice_key_manager, None, MemoField::new_empty())
            .unwrap()
            .with_input_data(ExecutionStack::default())
            .with_sender_offset_public_key(sender_offset.pub_key)
            .with_script_key(script_key.clone())
            .sign_metadata_signature(&alice_key_manager, &sender_offset.key_id)
            .unwrap()
            .try_build(&alice_key_manager)
            .unwrap();

        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            alice_view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(5))
            .with_input(input)
            .unwrap();

        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let alice_address = TariAddress::new_dual_address(
            alice_view_key_manager.get_view_key().pub_key,
            alice_view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let recipients = [PaymentRecipient {
            amount: MicroMinotari(5000),
            output_features: OutputFeatures::default(),
            address: bob_address,
            payment_id: MemoField::new_empty(),
        }];
        let prepared = prepare_one_sided_transaction_for_signing(
            &alice_view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            alice_address,
            None,
        )
        .unwrap();
        assert_eq!(*prepared.info.inputs[0].script_key_id(), script_key);

        let signed = sign_locked_transaction(
            &alice_key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        let validator = TransactionInternalConsistencyValidator::new(false, rules, CryptoFactories::default());
        validator
            .validate(&signed.signed_transaction.transaction, None, None, u64::MAX)
            .unwrap();
    }

    /// A payload spending `input`, prepared by a view wallet over `key_manager`'s keys and signed by `key_manager`.
    fn sign_single_input_payload(
        key_manager: &KeyManager,
        input: crate::transaction_components::WalletOutput,
    ) -> Result<crate::offline_signing::models::SignedOneSidedTransactionResult, crate::TransactionBuilderError> {
        let rules = create_consensus_manager();
        let view_key_manager = create_view_key_manager(ViewWallet::new(
            key_manager.get_spend_key().pub_key,
            key_manager.get_private_view_key(),
            None,
        ))
        .unwrap();
        let bob_key_manager = KeyManager::new_random().unwrap();
        let mut tx_builder = TransactionBuilder::new(
            rules.consensus_constants(0).clone(),
            view_key_manager.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(5))
            .with_input(input)
            .unwrap();
        let bob_address = TariAddress::new_dual_address(
            bob_key_manager.get_view_key().pub_key,
            bob_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let sender_address = TariAddress::new_dual_address(
            view_key_manager.get_view_key().pub_key,
            view_key_manager.get_spend_key().pub_key,
            Network::LocalNet,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .unwrap();
        let recipients = [PaymentRecipient {
            amount: MicroMinotari(5000),
            output_features: OutputFeatures::default(),
            address: bob_address,
            payment_id: MemoField::new_empty(),
        }];
        let prepared = prepare_one_sided_transaction_for_signing(
            &view_key_manager,
            TxId::new_random(),
            tx_builder,
            &recipients,
            MemoField::new_empty(),
            sender_address,
            None,
        )
        .unwrap();
        sign_locked_transaction(
            key_manager,
            rules.consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_one_sided(prepared)),
            &PayloadKeyPolicy::default(),
        )
    }

    /// The legacy key conversion turns `derived.managed.comms.0` into `derived.spend_key`, so a migrated wallet can
    /// hold unspent outputs with that script key. Spending one offline must still sign.
    #[test]
    fn sign_locked_transaction_signs_a_legacy_derived_spend_key_input() {
        let alice_key_manager = KeyManager::new_random().unwrap();
        let script_key = TariKeyId::Derived {
            key: (&TariKeyId::SpendKey).into(),
        };
        let script_public_key = alice_key_manager.get_public_key_at_key_id(&script_key).unwrap();
        let input = input_with_script_key(
            &alice_key_manager,
            MicroMinotari(20000),
            push_pubkey_script(&script_public_key),
            script_key,
        );

        let signed = sign_single_input_payload(&alice_key_manager, input).unwrap();
        let validator =
            TransactionInternalConsistencyValidator::new(false, create_consensus_manager(), CryptoFactories::default());
        validator
            .validate(&signed.signed_transaction.transaction, None, None, u64::MAX)
            .unwrap();
    }

    /// `Derived` over the spend key is the only non-mask inner id a script key may have; `Derived` over the view key
    /// is refused.
    #[test]
    fn sign_locked_transaction_refuses_a_derived_view_key_script_key() {
        let alice_key_manager = KeyManager::new_random().unwrap();
        let script_key = TariKeyId::Derived {
            key: (&TariKeyId::ViewKey).into(),
        };
        let script_public_key = alice_key_manager.get_public_key_at_key_id(&script_key).unwrap();
        let input = input_with_script_key(
            &alice_key_manager,
            MicroMinotari(20000),
            push_pubkey_script(&script_public_key),
            script_key,
        );

        assert_key_id_refused(
            sign_single_input_payload(&alice_key_manager, input),
            "inputs[0].script_key_id",
        );
    }

    // -----------------------------------------------------------------------
    // Payload authentication key, signer policy and expiry
    // -----------------------------------------------------------------------

    use crate::{
        key_manager::{SecretTransactionKeyManagerInterface, wallet_types::SpendWallet},
        offline_signing::{
            models::borsh_canonical_one_sided,
            offline_signer::{sign_payload, unix_now, verify_payload},
        },
    };

    fn payload_key(index: u64) -> TariKeyId {
        TariKeyId::PayloadAuth { index }
    }

    fn require(indices: &[u64]) -> PayloadKeyPolicy {
        PayloadKeyPolicy::RequirePayloadKey {
            accepted_indices: indices.to_vec(),
        }
    }

    /// Alice's spend wallet, and a view-only wallet over it with payload key `index` imported, if any.
    fn wallets(index: Option<u64>) -> (KeyManager, KeyManager) {
        let spend = KeyManager::new_random().unwrap();
        let view = create_view_key_manager(ViewWallet::new(
            spend.get_spend_key().pub_key,
            spend.get_private_view_key(),
            None,
        ))
        .unwrap();
        if let Some(index) = index {
            view.set_payload_auth_key(Some((index, spend.get_private_key(&payload_key(index)).unwrap())));
        }
        (spend, view)
    }

    fn prepare(spend: &KeyManager, view: &KeyManager) -> PrepareOneSidedTransactionForSigningResult {
        let bob = KeyManager::new_random().unwrap();
        prepare_one_sided(
            spend,
            view,
            &one_sided_address(&bob),
            MicroMinotari(20_000),
            MicroMinotari(5_000),
            MemoField::new_empty(),
        )
    }

    /// Re-signs `payload` as the online wallet `view` would, after its fields were changed.
    fn resign(view: &KeyManager, payload: &mut PrepareOneSidedTransactionForSigningResult) {
        let canonical = borsh_canonical_one_sided(
            &payload.version,
            payload.tx_id,
            &payload.info,
            payload.payload_key_id.as_ref(),
            payload.expires_at,
        )
        .unwrap();
        let signing_key = view.get_payload_auth_key().map_or(TariKeyId::ViewKey, payload_key);
        payload.payload_signature = sign_payload(view, &signing_key, &canonical).unwrap();
    }

    fn refusal(result: Result<SignedOneSidedTransactionResult, TransactionBuilderError>) -> String {
        match result {
            Ok(_) => panic!("the payload was signed"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn payload_auth_key_is_derived_from_the_spend_key() {
        let km = KeyManager::new_random().unwrap();
        let key_1 = km.get_private_key(&payload_key(1)).unwrap();
        assert_eq!(km.get_private_key(&payload_key(1)).unwrap(), key_1);
        assert_ne!(km.get_private_key(&payload_key(2)).unwrap(), key_1);
        assert_ne!(km.get_private_key(&TariKeyId::ViewKey).unwrap(), key_1);
        assert_ne!(km.get_private_key(&TariKeyId::SpendKey).unwrap(), key_1);
        assert_eq!(
            km.get_public_key_at_key_id(&payload_key(1)).unwrap(),
            CompressedPublicKey::from_secret_key(&key_1)
        );

        // Only the spend key goes in: another wallet with the same spend key and a different view key derives it too
        let other = KeyManager::new(WalletType::SpendWallet(SpendWallet::new(
            km.get_private_key(&TariKeyId::SpendKey).unwrap(),
            KeyManager::new_random().unwrap().get_private_view_key(),
            None,
        )))
        .unwrap();
        assert_eq!(other.get_private_key(&payload_key(1)).unwrap(), key_1);
    }

    #[test]
    fn a_view_only_wallet_uses_only_the_payload_key_it_imported() {
        let (spend, view) = wallets(None);
        assert!(view.get_private_key(&payload_key(1)).is_err());
        assert!(view.get_public_key_at_key_id(&payload_key(1)).is_err());
        assert_eq!(view.get_payload_auth_key(), None);

        let key = spend.get_private_key(&payload_key(1)).unwrap();
        view.set_payload_auth_key(Some((1, key.clone())));
        assert_eq!(view.get_payload_auth_key(), Some(1));
        assert_eq!(view.get_private_key(&payload_key(1)).unwrap(), key);
        assert_eq!(
            view.get_public_key_at_key_id(&payload_key(1)).unwrap(),
            spend.get_public_key_at_key_id(&payload_key(1)).unwrap()
        );
        // A clone shares the import
        assert_eq!(view.clone().get_private_key(&payload_key(1)).unwrap(), key);
        assert!(view.get_private_key(&payload_key(2)).is_err());

        // What it prepares, the spend wallet signs under the strict policy
        let payload = prepare(&spend, &view);
        assert_eq!(payload.payload_key_id, Some(payload_key(1)));
        sign_one_sided(&spend, payload, &require(&[1])).unwrap();

        view.set_payload_auth_key(None);
        assert!(view.get_private_key(&payload_key(1)).is_err());
    }

    /// A wallet that can derive its payload key never trusts an import, so a foreign key imported at an accepted index
    /// does not make it sign payloads that key signed.
    #[test]
    fn a_spend_wallet_ignores_an_imported_payload_key() {
        let (spend, view) = wallets(None);
        let own = spend.get_private_key(&payload_key(1)).unwrap();
        let foreign = KeyManager::new_random()
            .unwrap()
            .get_private_key(&payload_key(1))
            .unwrap();
        spend.set_payload_auth_key(Some((1, foreign.clone())));
        assert_eq!(spend.get_private_key(&payload_key(1)).unwrap(), own);

        view.set_payload_auth_key(Some((1, foreign)));
        let forged = prepare(&spend, &view);
        let err = refusal(sign_one_sided(&spend, forged, &require(&[1])));
        assert!(err.contains("integrity check failed"), "{err}");

        view.set_payload_auth_key(Some((1, own)));
        sign_one_sided(&spend, prepare(&spend, &view), &require(&[1])).unwrap();
    }

    #[test]
    fn a_spend_wallet_without_an_import_derives_its_payload_key() {
        let (spend, _) = wallets(None);
        assert_eq!(spend.get_payload_auth_key(), None);
        assert!(spend.get_private_key(&payload_key(1)).is_ok());
    }

    #[test]
    fn a_version_5_view_key_payload_is_only_signed_when_the_view_key_is_accepted() {
        let (spend, view) = wallets(None);
        let mut payload = prepare(&spend, &view);
        payload.version = semver::Version::new(5, 0, 0);
        payload.expires_at = 0;
        resign(&view, &mut payload);

        // An online wallet that only knows version 5 must be able to read the result
        let signed = sign_one_sided(&spend, payload.clone(), &PayloadKeyPolicy::AcceptViewKey).unwrap();
        assert_eq!(signed.version, semver::Version::new(5, 0, 0));
        let err = refusal(sign_one_sided(&spend, payload, &require(&[1])));
        assert!(err.contains("version 5.0.0 payload"), "{err}");
    }

    #[test]
    fn a_payload_key_payload_is_signed_only_when_its_index_is_accepted() {
        let (spend, view) = wallets(Some(1));
        let payload = prepare(&spend, &view);
        assert_eq!(payload.payload_key_id, Some(payload_key(1)));

        sign_one_sided(&spend, payload.clone(), &PayloadKeyPolicy::AcceptViewKey).unwrap();
        sign_one_sided(&spend, payload.clone(), &require(&[1])).unwrap();
        let err = refusal(sign_one_sided(&spend, payload.clone(), &require(&[2])));
        assert!(err.contains("payload key #1 is not an accepted index"), "{err}");
        let err = refusal(sign_one_sided(&spend, payload, &require(&[])));
        assert!(err.contains("accept-list is empty"), "{err}");
    }

    #[test]
    fn a_version_6_view_key_payload_is_refused_when_a_payload_key_is_required() {
        let (spend, view) = wallets(None);
        let payload = prepare(&spend, &view);
        assert_eq!(payload.payload_key_id, None);

        sign_one_sided(&spend, payload.clone(), &PayloadKeyPolicy::AcceptViewKey).unwrap();
        let err = refusal(sign_one_sided(&spend, payload, &require(&[1])));
        assert!(err.contains("signed with the view key (shared key)"), "{err}");
    }

    #[test]
    fn altering_the_key_id_or_the_expiry_after_signing_fails_verification() {
        let (spend, view) = wallets(Some(1));
        let payload = prepare(&spend, &view);

        let mut other_key = payload.clone();
        other_key.payload_key_id = Some(payload_key(2));
        let err = refusal(sign_one_sided(&spend, other_key, &PayloadKeyPolicy::AcceptViewKey));
        assert!(err.contains("integrity check failed"), "{err}");

        let mut later = payload;
        later.expires_at = later.expires_at.saturating_add(1);
        let err = refusal(sign_one_sided(&spend, later, &PayloadKeyPolicy::AcceptViewKey));
        assert!(err.contains("integrity check failed"), "{err}");
    }

    #[test]
    fn a_view_key_signature_claiming_a_payload_key_fails_verification() {
        let (spend, view) = wallets(None);
        let mut payload = prepare(&spend, &view);
        payload.payload_key_id = Some(payload_key(1));
        // Signed by the view key holder over bytes that claim payload key #1
        resign(&view, &mut payload);

        for policy in [PayloadKeyPolicy::AcceptViewKey, require(&[1])] {
            let err = refusal(sign_one_sided(&spend, payload.clone(), &policy));
            assert!(err.contains("integrity check failed"), "{err}");
        }
    }

    #[test]
    fn an_expired_payload_is_refused_under_both_policies() {
        let (spend, view) = wallets(Some(1));
        let payload = prepare(&spend, &view);
        let expires_at = payload.expires_at;
        for policy in [PayloadKeyPolicy::AcceptViewKey, require(&[1])] {
            verify_payload(&spend, &policy, &payload, expires_at.saturating_sub(1)).unwrap();
            let err = verify_payload(&spend, &policy, &payload, expires_at.saturating_add(1))
                .unwrap_err()
                .to_string();
            assert!(err.contains("expired"), "{err}");
        }

        // The operator is never shown an expired payload
        let mut expired = payload;
        expired.expires_at = unix_now().saturating_sub(10);
        resign(&view, &mut expired);
        let err = present_payload_summary(
            &PayloadSummary::from_one_sided(expired),
            ConfirmationMode::NonInteractive,
            &mut Vec::new(),
            &mut std::io::empty(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("expired"), "{err}");
    }

    #[test]
    fn a_payload_valid_for_longer_than_the_maximum_is_refused() {
        let (spend, view) = wallets(Some(1));
        let payload = prepare(&spend, &view);
        let max = crate::offline_signing::MAX_PAYLOAD_LIFETIME.as_secs();
        let skew = crate::offline_signing::offline_signer::MAX_CLOCK_SKEW.as_secs();
        for policy in [PayloadKeyPolicy::AcceptViewKey, require(&[1])] {
            // A payload at the maximum lifetime, with the signer's clock half an hour behind the wallet's
            let now = payload.expires_at.saturating_sub(max).saturating_sub(30 * 60);
            verify_payload(&spend, &policy, &payload, now).unwrap();
            let now = payload.expires_at.saturating_sub(max).saturating_sub(skew);
            verify_payload(&spend, &policy, &payload, now).unwrap();
            let err = verify_payload(&spend, &policy, &payload, now.saturating_sub(1))
                .unwrap_err()
                .to_string();
            assert!(err.contains("more than 169 hours from now"), "{err}");
        }
    }

    /// Only a key derived from the spend key can vouch for a payload key claim, so a wallet that cannot derive one
    /// (here view-only, as on a Ledger wallet) refuses every claim, even with the matching key imported, and still
    /// verifies view key payloads.
    #[test]
    fn a_wallet_that_cannot_derive_refuses_payload_key_claims() {
        let (spend, view) = wallets(Some(1));
        let payload = prepare(&spend, &view);
        let err = verify_payload(&view, &PayloadKeyPolicy::AcceptViewKey, &payload, unix_now())
            .unwrap_err()
            .to_string();
        assert!(err.contains("cannot verify payload keys"), "{err}");

        view.set_payload_auth_key(None);
        let view_key_payload = prepare(&spend, &view);
        verify_payload(&view, &PayloadKeyPolicy::AcceptViewKey, &view_key_payload, unix_now()).unwrap();
    }

    #[test]
    fn prepare_sets_the_expiry_from_the_lifetime() {
        let (spend, view) = wallets(None);
        let before = unix_now();
        let payload = prepare(&spend, &view);
        let default_lifetime = crate::offline_signing::DEFAULT_PAYLOAD_LIFETIME.as_secs();
        assert!(payload.expires_at >= before.saturating_add(default_lifetime));
        assert!(payload.expires_at <= unix_now().saturating_add(default_lifetime));
    }

    #[test]
    fn a_version_5_payload_carrying_version_6_fields_is_refused() {
        let (spend, view) = wallets(Some(1));
        let mut payload = prepare(&spend, &view);
        payload.version = semver::Version::new(5, 0, 0);
        // Its payload hash cannot be computed, so it is refused before it can be confirmed
        let err = present_payload_summary(
            &PayloadSummary::from_one_sided(payload),
            ConfirmationMode::NonInteractive,
            &mut Vec::new(),
            &mut std::io::empty(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("cannot carry a payload key id"), "{err}");
    }

    #[test]
    fn payload_key_id_must_be_a_payload_auth_key_on_load() {
        use crate::offline_signing::models::TransactionResult;

        let (spend, view) = wallets(Some(1));
        let json = prepare(&spend, &view).to_json().unwrap();
        assert!(PrepareOneSidedTransactionForSigningResult::from_json(&json).is_ok());
        let json = json.replace(
            r#""payload_key_id":{"PayloadAuth":{"index":1}}"#,
            r#""payload_key_id":"SpendKey""#,
        );
        assert!(json.contains(r#""payload_key_id":"SpendKey""#));
        let err = PrepareOneSidedTransactionForSigningResult::from_json(&json)
            .unwrap_err()
            .to_string();
        assert!(err.contains("payload_auth"), "{err}");
    }

    /// Mutable access to the authenticated fields of every payload type.
    trait AuthFields {
        fn auth_fields(&mut self) -> (&mut Option<TariKeyId>, &mut u64);
        fn version_and_signature(&mut self) -> (&mut semver::Version, &mut PayloadIntegritySignature);
    }

    macro_rules! impl_auth_fields {
        ($($payload:ty),*) => {$(
            impl AuthFields for $payload {
                fn auth_fields(&mut self) -> (&mut Option<TariKeyId>, &mut u64) {
                    (&mut self.payload_key_id, &mut self.expires_at)
                }

                fn version_and_signature(&mut self) -> (&mut semver::Version, &mut PayloadIntegritySignature) {
                    (&mut self.version, &mut self.payload_signature)
                }
            }
        )*};
    }
    impl_auth_fields!(
        PrepareOneSidedTransactionForSigningResult,
        PrepareDepositMultisigTransactionResult,
        PrepareWithdrawMultisigTransactionResult
    );

    /// `payload` was prepared with payload key #1; `sign` signs it under a policy.
    fn assert_payload_key_rules<P: OfflinePayload + AuthFields>(
        spend: &KeyManager,
        payload: P,
        sign: impl Fn(P, &PayloadKeyPolicy) -> Result<(), TransactionBuilderError>,
    ) {
        assert_eq!(payload.payload_key_id(), Some(&payload_key(1)));
        sign(payload.clone(), &require(&[1])).unwrap();
        let err = sign(payload.clone(), &require(&[2])).unwrap_err().to_string();
        assert!(err.contains("payload key #1 is not an accepted index"), "{err}");

        let mut other_key = payload.clone();
        *other_key.auth_fields().0 = Some(payload_key(2));
        let err = sign(other_key, &PayloadKeyPolicy::AcceptViewKey)
            .unwrap_err()
            .to_string();
        assert!(err.contains("integrity check failed"), "{err}");
        let mut later = payload.clone();
        *later.auth_fields().1 = payload.expires_at().saturating_add(1);
        let err = sign(later, &PayloadKeyPolicy::AcceptViewKey).unwrap_err().to_string();
        assert!(err.contains("integrity check failed"), "{err}");

        let expires_at = payload.expires_at();
        verify_payload(spend, &require(&[1]), &payload, expires_at).unwrap();
        let err = verify_payload(spend, &require(&[1]), &payload, expires_at.saturating_add(1))
            .unwrap_err()
            .to_string();
        assert!(err.contains("expired"), "{err}");
    }

    /// A builder for the view wallet `view` over one 100 000 µT input of `spend`'s.
    fn view_builder(spend: &KeyManager, view: &KeyManager) -> TransactionBuilder<KeyManager> {
        let mut tx_builder = TransactionBuilder::new(
            create_consensus_manager().consensus_constants(0).clone(),
            view.clone(),
            Network::LocalNet,
        )
        .unwrap();
        tx_builder
            .with_fee_per_gram(MicroMinotari(20))
            .with_input(create_test_input(MicroMinotari(100_000), 0, spend, vec![], None))
            .unwrap();
        tx_builder
    }

    /// A multisig deposit prepared by the view wallet `view`.
    fn deposit_payload(spend: &KeyManager, view: &KeyManager) -> PrepareDepositMultisigTransactionResult {
        let bob = KeyManager::new_random().unwrap();
        prepare_deposit_multisig_transaction(
            view,
            TxId::new_random(),
            view_builder(spend, view),
            MicroMinotari(5000),
            MemoField::new_empty(),
            OutputFeatures::default(),
            2,
            vec![spend.get_spend_key().pub_key, bob.get_spend_key().pub_key],
            one_sided_address(view),
            one_sided_address(&bob),
            None,
        )
        .unwrap()
    }

    #[test]
    fn deposit_multisig_refuses_an_unmeetable_threshold() {
        let (spend, view) = wallets(Some(1));
        let bob = KeyManager::new_random().unwrap();
        let prepare = |m: u8, n: usize| {
            prepare_deposit_multisig_transaction(
                &view,
                TxId::new_random(),
                view_builder(&spend, &view),
                MicroMinotari(5000),
                MemoField::new_empty(),
                OutputFeatures::default(),
                m,
                vec![bob.get_spend_key().pub_key; n],
                one_sided_address(&view),
                one_sided_address(&bob),
                None,
            )
        };
        let bad: [(u8, usize); 6] = [(0, 2), (3, 2), (1, 0), (2, 14), (32, 32), (2, 33)];
        for (m, n) in bad {
            let err = prepare(m, n).unwrap_err().to_string();
            assert!(err.contains("invalid multisig threshold"), "{m} of {n}: {err}");
        }
        prepare(1, 1).unwrap();
        // The largest script every network accepts.
        prepare(13, 13).unwrap();
        for (m, n) in bad {
            assert!(validate_multisig_threshold(m, n).is_err(), "{m} of {n}");
        }
        validate_multisig_threshold(2, 13).unwrap();
        let valid = prepare(2, 2).unwrap();

        // A payload carrying a bad threshold is neither summarised for approval nor signed.
        for (m, n) in bad {
            let mut info = valid.info.clone();
            info.party_number = m;
            info.public_keys = vec![bob.get_spend_key().pub_key; n];
            let payload = PrepareDepositMultisigTransactionResult {
                info: info.clone(),
                ..valid.clone()
            };
            let err = PayloadSummary::from_multisig(payload).unwrap_err().to_string();
            assert!(err.contains("invalid multisig threshold"), "{m} of {n}: {err}");
            let err = sign_multisig_transaction(
                &spend,
                create_consensus_manager().consensus_constants(0).clone(),
                Network::LocalNet,
                info,
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains("invalid multisig threshold"), "{m} of {n}: {err}");
        }
    }

    fn sign_deposit_payload(
        spend: &KeyManager,
        payload: PrepareDepositMultisigTransactionResult,
        policy: &PayloadKeyPolicy,
    ) -> Result<SignedOneSidedDepositMultisigTransactionResult, TransactionBuilderError> {
        sign_locked_deposit_multisig_transaction(
            spend,
            create_consensus_manager().consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_multisig(payload)?),
            policy,
        )
    }

    /// A multisig withdraw prepared by the view wallet `view`.
    fn withdraw_payload(spend: &KeyManager, view: &KeyManager) -> PrepareWithdrawMultisigTransactionResult {
        let bob_address = one_sided_address(&KeyManager::new_random().unwrap());
        prepare_withdraw_multisig_transaction(
            view,
            TxId::new_random(),
            view_builder(spend, view),
            MicroMinotari(50_000),
            addressed_output_memo(
                MemoField::default(),
                bob_address.clone(),
                MicroMinotari::zero(),
                TxType::PaymentToOther,
            )
            .unwrap(),
            OutputFeatures::default(),
            one_sided_address(view),
            bob_address,
            None,
        )
        .unwrap()
    }

    fn sign_withdraw_payload(
        spend: &KeyManager,
        payload: PrepareWithdrawMultisigTransactionResult,
        policy: &PayloadKeyPolicy,
    ) -> Result<SignedOneSidedWithdrawMultisigTransactionResult, TransactionBuilderError> {
        sign_locked_withdraw_multisig_transaction(
            spend,
            create_consensus_manager().consensus_constants(0).clone(),
            Network::LocalNet,
            confirmed(PayloadSummary::from_withdraw_multisig(payload)),
            policy,
        )
    }

    #[test]
    fn deposit_multisig_payload_key_rules() {
        let (spend, view) = wallets(Some(1));
        assert_payload_key_rules(&spend, deposit_payload(&spend, &view), |payload, policy| {
            sign_deposit_payload(&spend, payload, policy).map(|_| ())
        });
    }

    #[test]
    fn withdraw_multisig_payload_key_rules() {
        let (spend, view) = wallets(Some(1));
        assert_payload_key_rules(&spend, withdraw_payload(&spend, &view), |payload, policy| {
            sign_withdraw_payload(&spend, payload, policy).map(|_| ())
        });
    }

    #[test]
    fn one_sided_payload_key_rules() {
        let (spend, view) = wallets(Some(1));
        assert_payload_key_rules(&spend, prepare(&spend, &view), |payload, policy| {
            sign_one_sided(&spend, payload, policy).map(|_| ())
        });
    }

    /// `payload` with an output whose floor exceeds its amount is refused before review, but a tampered payload still
    /// reports the integrity failure first.
    fn assert_floor_above_amount_refused<P: OfflinePayload + AuthFields>(
        spend: &KeyManager,
        view: &KeyManager,
        mut payload: P,
        outputs: fn(&mut P) -> &mut Vec<crate::transaction_components::WalletOutput>,
    ) {
        let mut output = create_test_input(MicroMinotari(1000), 0, spend, vec![], None);
        output.set_minimum_value_promise(MicroMinotari(1001));
        outputs(&mut payload).push(output);
        let err = verify_payload(spend, &require(&[1]), &payload, unix_now())
            .unwrap_err()
            .to_string();
        assert!(err.contains("integrity check failed"), "{err}");

        let canonical = payload.canonical_bytes().unwrap();
        *payload.version_and_signature().1 = sign_payload(view, &payload_key(1), &canonical).unwrap();
        let err = verify_payload(spend, &require(&[1]), &payload, unix_now())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("output [1] has a minimum value promise above its amount"),
            "{err}"
        );
    }

    #[test]
    fn a_floor_above_the_amount_is_refused_for_every_payload_kind() {
        let (spend, view) = wallets(Some(1));
        assert_floor_above_amount_refused(&spend, &view, prepare(&spend, &view), |p| &mut p.info.outputs);
        assert_floor_above_amount_refused(&spend, &view, deposit_payload(&spend, &view), |p| {
            &mut p.info.base.outputs
        });
        assert_floor_above_amount_refused(&spend, &view, withdraw_payload(&spend, &view), |p| &mut p.info.outputs);
    }

    /// Logs reach places the summary screen does not, so the confirmation and signing records carry only the
    /// transaction id and payload hash: no address, amount or memo text. Covers the offline-signing log target only;
    /// the transaction builder logs under its own target while signing.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn signing_logs_name_the_payload_without_its_contents() {
        use std::{
            cell::Cell,
            sync::{Mutex, OnceLock},
        };

        use crate::offline_signing::payload_summary::LOG_TARGET;

        thread_local! {
            static CAPTURE: Cell<bool> = const { Cell::new(false) };
        }
        struct Capture(Mutex<Vec<String>>);
        impl log::Log for Capture {
            fn enabled(&self, metadata: &log::Metadata) -> bool {
                metadata.target() == LOG_TARGET
            }

            fn log(&self, record: &log::Record) {
                if self.enabled(record.metadata()) && CAPTURE.with(Cell::get) {
                    self.0.lock().unwrap().push(record.args().to_string());
                }
            }

            fn flush(&self) {}
        }
        static LOGGER: OnceLock<Capture> = OnceLock::new();
        let logger = LOGGER.get_or_init(|| Capture(Mutex::new(Vec::new())));
        let _unused = log::set_logger(logger);
        log::set_max_level(log::LevelFilter::Info);

        let (spend, view) = wallets(None);
        let bob = one_sided_address(&KeyManager::new_random().unwrap());
        let memo_text = "memo text that must stay off the log";
        let payload = prepare_one_sided(
            &spend,
            &view,
            &bob,
            MicroMinotari(20_000),
            MicroMinotari(5_000),
            MemoField::new_open(memo_text.as_bytes().to_vec(), TxType::PaymentToOther).unwrap(),
        );
        let sender = payload.info.sender_address.clone();
        let tx_id = payload.tx_id;
        let refused = PayloadSummary::from_one_sided(payload.clone());

        CAPTURE.with(|c| c.set(true));
        let summary = PayloadSummary::from_one_sided(payload);
        let payload_hash = summary.payload_hash().unwrap();
        let confirmation = present_payload_summary(
            &summary,
            ConfirmationMode::Interactive,
            &mut Vec::new(),
            &mut "y\n".as_bytes(),
        )
        .unwrap();
        sign_locked_transaction(
            &spend,
            create_consensus_manager().consensus_constants(0).clone(),
            Network::LocalNet,
            summary.confirm(confirmation).unwrap(),
            &PayloadKeyPolicy::default(),
        )
        .unwrap();
        // Signed by a wallet whose view key did not sign the payload, so it is refused after confirmation
        let confirmation = present_payload_summary(
            &refused,
            ConfirmationMode::NonInteractive,
            &mut Vec::new(),
            &mut std::io::empty(),
        )
        .unwrap();
        sign_locked_transaction(
            &KeyManager::new_random().unwrap(),
            create_consensus_manager().consensus_constants(0).clone(),
            Network::LocalNet,
            refused.confirm(confirmation).unwrap(),
            &PayloadKeyPolicy::default(),
        )
        .unwrap_err();
        CAPTURE.with(|c| c.set(false));

        let records = std::mem::take(&mut *logger.0.lock().unwrap());
        assert_eq!(records.len(), 4, "{records:#?}");
        for record in &records {
            assert!(record.contains(&tx_id.to_string()), "{record}");
            assert!(record.contains(&payload_hash.to_string()), "{record}");
            for address in [&bob, &sender] {
                assert!(!record.contains(&address.to_base58()), "{record}");
                assert!(!record.contains(&address.to_emoji_string()), "{record}");
            }
            assert!(!record.contains("µT"), "{record}");
            assert!(!record.contains("memo text"), "{record}");
        }
        assert!(records[0].contains("approved"), "{records:#?}");
        for record in &records {
            assert!(record.contains("(one-sided payment"), "{record}");
        }
        assert!(
            records[1].contains(") signed,") && records[1].ends_with(", confirmation Prompt"),
            "{records:#?}"
        );
        assert!(records[2].contains("signed without a prompt"), "{records:#?}");
        assert!(
            records[3].contains(") not signed,") && records[3].ends_with(", confirmation NoPrompt"),
            "{records:#?}"
        );

        // Refused after approval with an error that quotes amounts: the record must not repeat it
        let payload = prepare_one_sided(
            &spend,
            &view,
            &bob,
            MicroMinotari(100_000),
            MicroMinotari(1),
            MemoField::new_empty(),
        );
        let tx_id = payload.tx_id;
        CAPTURE.with(|c| c.set(true));
        let summary = PayloadSummary::from_one_sided(payload);
        let payload_hash = summary.payload_hash().unwrap();
        let confirmation = present_payload_summary(
            &summary,
            ConfirmationMode::NonInteractive,
            &mut Vec::new(),
            &mut std::io::empty(),
        )
        .unwrap();
        let err = sign_locked_transaction(
            &spend,
            create_consensus_manager().consensus_constants(0).clone(),
            Network::LocalNet,
            summary.confirm(confirmation).unwrap(),
            &PayloadKeyPolicy::default(),
        )
        .unwrap_err();
        CAPTURE.with(|c| c.set(false));
        let TransactionBuilderError::FeeGreaterThanAmount { fee, sent } = err else {
            panic!("expected the fee to be refused, got {err:?}");
        };

        let records = std::mem::take(&mut *logger.0.lock().unwrap());
        assert_eq!(records.len(), 2, "{records:#?}");
        let record = &records[1];
        assert!(record.contains(") not signed,"), "{record}");
        assert!(record.contains(&tx_id.to_string()), "{record}");
        assert!(record.contains(&payload_hash.to_string()), "{record}");
        assert!(!record.contains("µT"), "{record}");
        assert!(!record.contains("greater than"), "{record}");
        // Digits only appear inside the tx id, the hash and the expiry, never as the error's amounts
        let words: Vec<&str> = record.split(|c: char| !c.is_ascii_alphanumeric()).collect();
        for amount in [fee, sent] {
            assert!(!words.contains(&amount.as_u64().to_string().as_str()), "{record}");
        }
    }

    // -----------------------------------------------------------------------
    // Signed results on their way back to the online wallet
    // -----------------------------------------------------------------------

    use crate::offline_signing::{
        models::{
            PayloadIntegritySignature,
            PrepareWithdrawMultisigTransactionResult,
            SignedOneSidedDepositMultisigTransactionResult,
            SignedOneSidedWithdrawMultisigTransactionResult,
            SignedResultKind,
            SignedTransactionResult,
            borsh_canonical_signed,
            get_latest_version,
        },
        verify_signed_result,
    };

    /// A view-only wallet over `spend` with no payload key: what any holder of the view key can build.
    fn view_key_holder(spend: &KeyManager) -> KeyManager {
        create_view_key_manager(ViewWallet::new(
            spend.get_spend_key().pub_key,
            spend.get_private_view_key(),
            None,
        ))
        .unwrap()
    }

    fn to_value(result: &impl TransactionResult) -> serde_json::Value {
        serde_json::from_str(&result.to_json().unwrap()).unwrap()
    }

    /// The signed result as the online wallet reads it back from the file.
    fn read_back(result: &impl TransactionResult) -> SignedTransactionResult {
        SignedTransactionResult::from_json(&result.to_json().unwrap()).unwrap()
    }

    /// The error `wallet` refuses the file `value` with.
    fn result_refusal(wallet: &KeyManager, value: &serde_json::Value) -> String {
        let result = SignedTransactionResult::from_json(&value.to_string()).unwrap();
        let err = match verify_signed_result(wallet, &result) {
            Ok(()) => panic!("the result was accepted"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("integrity check failed"), "{err}");
        err
    }

    /// Every change in `tampers` (a JSON pointer and the new value) makes `wallet` refuse the file.
    fn assert_tampers_refused(
        wallet: &KeyManager,
        original: &serde_json::Value,
        tampers: &[(&str, serde_json::Value)],
    ) {
        for (path, new_value) in tampers {
            let mut value = original.clone();
            *value.pointer_mut(path).unwrap_or_else(|| panic!("no {path}")) = new_value.clone();
            assert_ne!(&value, original, "{path}");
            result_refusal(wallet, &value);
        }
    }

    /// Sets `payload` back to version `major` and signs it again, as a wallet of that version wrote it.
    fn as_version<P: OfflinePayload + AuthFields>(view: &KeyManager, payload: &mut P, major: u64) {
        *payload.version_and_signature().0 = semver::Version::new(major, 0, 0);
        if major < 6 {
            let (key_id, expires_at) = payload.auth_fields();
            *key_id = None;
            *expires_at = 0;
        }
        let canonical = payload.canonical_bytes().unwrap();
        let signing_key = payload.payload_key_id().cloned().unwrap_or(TariKeyId::ViewKey);
        *payload.version_and_signature().1 = sign_payload(view, &signing_key, &canonical).unwrap();
    }

    fn sign_default(
        spend: &KeyManager,
        payload: PrepareOneSidedTransactionForSigningResult,
    ) -> SignedOneSidedTransactionResult {
        sign_one_sided(spend, payload, &PayloadKeyPolicy::default()).unwrap()
    }

    #[test]
    fn a_signed_result_verifies_under_the_key_that_signed_its_request() {
        for index in [None, Some(1)] {
            let (spend, view) = wallets(index);
            let signed = sign_default(&spend, prepare(&spend, &view));
            assert_eq!(signed.version, semver::Version::new(7, 0, 0));
            assert_eq!(signed.version, get_latest_version());
            assert!(signed.payload_signature.is_some());

            verify_signed_result(&view, &read_back(&signed)).unwrap();
            // A wallet with the spend key derives every payload key
            verify_signed_result(&spend, &read_back(&signed)).unwrap();
        }
    }

    #[test]
    fn a_changed_signed_result_is_refused() {
        for index in [None, Some(1)] {
            let (spend, view) = wallets(index);
            let original = to_value(&sign_default(&spend, prepare(&spend, &view)));
            let other_address = one_sided_address(&KeyManager::new_random().unwrap()).to_base58();
            let expires_at = original["request"]["expires_at"].as_u64().unwrap();
            let change_hash = original["signed_transaction"]["change_hashes"][0].clone();

            assert_tampers_refused(&view, &original, &[
                ("/request/info/recipients/0/address", other_address.into()),
                ("/request/info/recipients/0/amount", 4_000.into()),
                ("/request/tx_id", 1.into()),
                ("/request/expires_at", expires_at.saturating_add(1).into()),
                ("/signed_transaction/tx_id", 1.into()),
                ("/signed_transaction/change_output/value", 1_000_000_000.into()),
                ("/signed_transaction/outputs/0/value", 1_000_000_000.into()),
                ("/signed_transaction/change_output", serde_json::Value::Null),
                ("/signed_transaction/sent_hashes/0", change_hash),
                ("/signed_transaction/change_hashes", serde_json::json!([])),
                ("/signed_transaction/transaction/body/kernels/0/fee", 1.into()),
                ("/receipt/confirmation", "Prompt".into()),
                ("/receipt/signed_at", 1.into()),
                ("/receipt", serde_json::Value::Null),
            ]);
        }
    }

    #[test]
    fn a_signed_result_is_refused_with_another_signature() {
        let (spend, view) = wallets(None);
        let signed = sign_default(&spend, prepare(&spend, &view));
        let value = to_value(&signed);

        // The request's own signature in place of the result's
        let mut borrowed = value.clone();
        borrowed["payload_signature"] = borrowed["request"]["payload_signature"].clone();
        result_refusal(&view, &borrowed);

        // The result's bytes signed as another kind of result
        let request_canonical = signed.request.canonical_bytes().unwrap();
        let sign_as = |kind| {
            let canonical = borsh_canonical_signed(
                kind,
                &signed.version,
                &request_canonical,
                &signed.request.payload_signature,
                &signed.signed_transaction,
                signed.receipt.as_ref(),
            )
            .unwrap();
            let mut signed = signed.clone();
            signed.payload_signature = Some(sign_payload(&view, &TariKeyId::ViewKey, &canonical).unwrap());
            to_value(&signed)
        };
        result_refusal(&view, &sign_as(SignedResultKind::DepositMultisig));
        // A withdraw has the fields of a one-sided payment and is read back as one
        verify_signed_result(
            &view,
            &SignedTransactionResult::from_json(&sign_as(SignedResultKind::WithdrawMultisig).to_string()).unwrap(),
        )
        .unwrap();

        // Another wallet's result
        let (_, other_view) = wallets(None);
        let err = result_refusal(&other_view, &value);
        assert!(err.contains("not one this wallet signed"), "{err}");
    }

    /// The result is signed with the key that signed the request, and a wallet with a payload key accepts no other.
    #[test]
    fn a_wallet_with_a_payload_key_refuses_results_under_any_other_key() {
        let (spend, view) = wallets(Some(1));
        let signed = sign_default(&spend, prepare(&spend, &view));
        let value = to_value(&signed);

        // The same wallet without the key, or with another one, cannot check it
        let err = result_refusal(&view_key_holder(&spend), &value);
        assert!(err.contains("does not hold the key"), "{err}");
        let other_index = view_key_holder(&spend);
        other_index.set_payload_auth_key(Some((2, spend.get_private_key(&payload_key(2)).unwrap())));
        let err = result_refusal(&other_index, &value);
        assert!(err.contains("does not hold the key"), "{err}");

        // A view-key holder changes the result and signs it again with the view key
        let attacker = view_key_holder(&spend);
        let mut forged = signed.clone();
        forged.signed_transaction.tx_id = TxId::from(1u64);
        let canonical = borsh_canonical_signed(
            SignedResultKind::OneSided,
            &forged.version,
            &forged.request.canonical_bytes().unwrap(),
            &forged.request.payload_signature,
            &forged.signed_transaction,
            forged.receipt.as_ref(),
        )
        .unwrap();
        forged.payload_signature = Some(sign_payload(&attacker, &TariKeyId::ViewKey, &canonical).unwrap());
        let err = result_refusal(&view, &to_value(&forged));
        assert!(err.contains("the result's signature is invalid"), "{err}");

        // A whole request and result made with the view key alone
        let forged = sign_default(&spend, prepare(&spend, &attacker));
        assert_eq!(forged.request.payload_key_id, None);
        let err = result_refusal(&view, &to_value(&forged));
        assert!(err.contains("signed with the view key"), "{err}");
        // Known limit: a wallet that signs with the view key cannot tell this apart from its own
        verify_signed_result(&attacker, &read_back(&forged)).unwrap();
    }

    /// Whether a result must be signed is read from its signed request, so the file cannot opt out.
    #[test]
    fn a_signed_result_cannot_be_downgraded() {
        let (spend, view) = wallets(Some(1));
        let mut value = to_value(&sign_default(&spend, prepare(&spend, &view)));

        value.as_object_mut().unwrap().remove("payload_signature");
        let err = result_refusal(&view, &value);
        assert!(err.contains("must be signed"), "{err}");

        value["version"] = "6.0.0".into();
        let err = result_refusal(&view, &value);
        assert!(err.contains("the result is version 6.0.0"), "{err}");

        value["request"]["version"] = "6.0.0".into();
        let err = result_refusal(&view, &value);
        assert!(err.contains("not one this wallet signed"), "{err}");

        // Without the payload key the request can only be signed again with the view key
        let mut request = PrepareOneSidedTransactionForSigningResult::from_json(&value["request"].to_string()).unwrap();
        request.payload_key_id = None;
        resign(&view_key_holder(&spend), &mut request);
        value["request"] = serde_json::from_str(&request.to_json().unwrap()).unwrap();
        let err = result_refusal(&view, &value);
        assert!(err.contains("signed with the view key"), "{err}");
    }

    /// A signer answers a version 5 or 6 request in that version and without a signature, so the wallet that wrote
    /// the request can read the result. This wallet still accepts such a result for a request it signed.
    #[test]
    fn results_for_version_5_and_6_requests_are_unsigned_and_still_accepted() {
        for (major, index) in [(5, None), (6, None), (6, Some(1))] {
            let (spend, view) = wallets(index);
            let mut payload = prepare(&spend, &view);
            as_version(&view, &mut payload, major);
            let signed = sign_default(&spend, payload);
            assert_eq!(signed.version, semver::Version::new(major, 0, 0));
            assert_eq!(signed.payload_signature, None);
            let value = to_value(&signed);
            let mut fields = value.as_object().unwrap().keys().collect::<Vec<_>>();
            fields.sort();
            assert_eq!(fields, ["receipt", "request", "signed_transaction", "version"]);
            verify_signed_result(&view, &read_back(&signed)).unwrap();

            // The request is still checked against this wallet's key, and the recorded outputs against the transaction
            let other_address = one_sided_address(&KeyManager::new_random().unwrap()).to_base58();
            let other = to_value(&sign_default(&spend, prepare(&spend, &view)));
            assert_tampers_refused(&view, &value, &[
                ("/request/info/recipients/0/address", other_address.into()),
                ("/request/info/recipients/0/amount", 4_000.into()),
                ("/request/tx_id", 1.into()),
                ("/version", "7.0.0".into()),
                (
                    "/signed_transaction/sent_hashes/0",
                    other["signed_transaction"]["sent_hashes"][0].clone(),
                ),
                (
                    "/signed_transaction/change_hashes/0",
                    other["signed_transaction"]["change_hashes"][0].clone(),
                ),
                (
                    "/signed_transaction/change_output",
                    other["signed_transaction"]["change_output"].clone(),
                ),
            ]);
        }
    }

    /// `WalletOutput` reads its hash and commitment from the file, so an unsigned result's change output is checked
    /// against its own contents before the wallet stores it.
    #[test]
    fn an_unsigned_result_with_a_changed_change_output_is_refused() {
        let (spend, view) = wallets(Some(1));
        let mut payload = prepare(&spend, &view);
        as_version(&view, &mut payload, 6);
        let signed = sign_default(&spend, payload);
        assert_eq!(signed.payload_signature, None);
        let value = to_value(&signed);
        verify_signed_result(&view, &read_back(&signed)).unwrap();

        let change = &value["signed_transaction"]["change_output"];
        let old_value = change["value"].as_u64().unwrap();
        let mut value_only = value.clone();
        value_only["signed_transaction"]["change_output"]["value"] = old_value.saturating_add(1_000_000).into();
        let err = result_refusal(&view, &value_only);
        assert!(err.contains("does not open to its value"), "{err}");

        let sent = &value["signed_transaction"]["outputs"][0];
        let mut other_features = change["features"].clone();
        other_features["maturity"] = 5.into();
        for (field, new_value, reason) in [
            (
                "commitment_mask_key_id",
                sent["commitment_mask_key_id"].clone(),
                "does not open to its value",
            ),
            (
                "script_key_id",
                sent["script_key_id"].clone(),
                "does not pay to its script key",
            ),
            ("script", sent["script"].clone(), "hash does not match its contents"),
            ("features", other_features, "hash does not match its contents"),
            (
                "commitment",
                sent["commitment"].clone(),
                "hash does not match its contents",
            ),
        ] {
            let mut changed = value.clone();
            assert_ne!(change[field], new_value, "{field}");
            changed["signed_transaction"]["change_output"][field] = new_value;
            let err = result_refusal(&view, &changed);
            assert!(err.contains(reason), "{field}: {err}");
        }

        // Stored with the change output but not part of its hash. A lock height in the far future would leave the
        // stored output unselectable for spending.
        for (field, new_value) in [
            ("script_lock_height", serde_json::json!(u64::MAX)),
            ("script_lock_height", serde_json::json!(1)),
            (
                "input_data",
                serde_json::to_value(ExecutionStack::new(vec![StackItem::Number(1)])).unwrap(),
            ),
        ] {
            let mut changed = value.clone();
            assert_ne!(change[field], new_value, "{field}");
            changed["signed_transaction"]["change_output"][field] = new_value;
            let err = result_refusal(&view, &changed);
            assert!(err.contains("script lock height or input data"), "{field}: {err}");
        }

        // The sent output in place of the change output, whole
        let mut swapped = value.clone();
        swapped["signed_transaction"]["change_output"] = sent.clone();
        let err = result_refusal(&view, &swapped);
        assert!(err.contains("not listed as change"), "{err}");
    }

    /// These would otherwise only fail once the wallet's output manager has recorded the result.
    #[test]
    fn a_result_whose_outputs_do_not_fit_its_request_is_refused() {
        let (spend, view) = wallets(None);
        let mut payload = prepare(&spend, &view);
        as_version(&view, &mut payload, 6);
        let value = to_value(&sign_default(&spend, payload));
        let change_hash = value["signed_transaction"]["change_hashes"][0].clone();

        let mut none_sent = value.clone();
        none_sent["signed_transaction"]["sent_hashes"] = serde_json::json!([]);
        let err = result_refusal(&view, &none_sent);
        assert!(err.contains("0 sent output(s) for 1 recipient(s)"), "{err}");

        let mut overlap = value.clone();
        overlap["signed_transaction"]["sent_hashes"] = serde_json::json!([change_hash]);
        let err = result_refusal(&view, &overlap);
        assert!(err.contains("both sent and change"), "{err}");

        let mut change_not_listed = value.clone();
        change_not_listed["signed_transaction"]["change_hashes"] = serde_json::json!([]);
        let err = result_refusal(&view, &change_not_listed);
        assert!(err.contains("not listed as change"), "{err}");

        let mut change_not_carried = value.clone();
        change_not_carried["signed_transaction"]["change_output"] = serde_json::Value::Null;
        let err = result_refusal(&view, &change_not_carried);
        assert!(err.contains("does not carry the change output"), "{err}");

        // One sent output for two recipients. A request with another recipient can only be made by signing it again.
        let mut request = PrepareOneSidedTransactionForSigningResult::from_json(&value["request"].to_string()).unwrap();
        let recipient = request.info.recipients.first().cloned().unwrap();
        request.info.recipients.push(recipient);
        as_version(&view, &mut request, 6);
        let mut repeated = value.clone();
        repeated["request"] = serde_json::from_str(&request.to_json().unwrap()).unwrap();
        let sent_hash = value["signed_transaction"]["sent_hashes"][0].clone();
        repeated["signed_transaction"]["sent_hashes"] = serde_json::json!([sent_hash, sent_hash]);
        let err = result_refusal(&view, &repeated);
        assert!(err.contains("sent to more than one recipient"), "{err}");

        // A request without recipients can only be made by signing it again
        let mut request = PrepareOneSidedTransactionForSigningResult::from_json(&value["request"].to_string()).unwrap();
        request.info.recipients.clear();
        as_version(&view, &mut request, 6);
        let mut no_recipients = value.clone();
        no_recipients["request"] = serde_json::from_str(&request.to_json().unwrap()).unwrap();
        let err = result_refusal(&view, &no_recipients);
        assert!(err.contains("names no recipient"), "{err}");

        // The signed transaction of another request
        let mut other = prepare(&spend, &view);
        as_version(&view, &mut other, 6);
        let mut other_transaction = to_value(&sign_default(&spend, other));
        other_transaction["request"] = value["request"].clone();
        let err = result_refusal(&view, &other_transaction);
        assert!(err.contains("does not spend the inputs"), "{err}");
    }

    /// Expiry limits when the signer may sign. A result that was signed in time still verifies after its request has
    /// expired: whether it can still be used is decided by the wallet from the locks on its inputs.
    #[test]
    fn a_result_still_verifies_after_its_request_has_expired() {
        let (spend, view) = wallets(Some(1));
        let mut payload = prepare(&spend, &view);
        as_version(&view, &mut payload, 6);
        let mut signed = sign_default(&spend, payload);
        signed.request.expires_at = unix_now().saturating_sub(10);
        as_version(&view, &mut signed.request, 6);
        verify_signed_result(&view, &read_back(&signed)).unwrap();
    }

    /// A request that names an input twice is not answered by a transaction that spends it twice.
    #[test]
    fn a_result_that_repeats_an_input_is_refused() {
        let (spend, view) = wallets(Some(1));
        let mut payload = prepare(&spend, &view);
        as_version(&view, &mut payload, 6);
        let mut signed = sign_default(&spend, payload);
        let input = signed.request.info.inputs[0].clone();
        signed.request.info.inputs.push(input);
        as_version(&view, &mut signed.request, 6);
        let mut value = to_value(&signed);
        let inputs = value
            .pointer_mut("/signed_transaction/transaction/body/inputs")
            .and_then(|inputs| inputs.as_array_mut())
            .unwrap();
        let input = inputs.first().cloned().unwrap();
        inputs.push(input);
        let err = result_refusal(&view, &value);
        assert!(err.contains("does not spend the inputs"), "{err}");
    }

    #[test]
    fn multisig_results_are_signed_and_verified() {
        for index in [None, Some(1)] {
            let (spend, view) = wallets(index);

            let deposit =
                sign_deposit_payload(&spend, deposit_payload(&spend, &view), &PayloadKeyPolicy::default()).unwrap();
            assert!(deposit.payload_signature.is_some());
            let read = read_back(&deposit);
            assert!(matches!(read, SignedTransactionResult::DepositMultisig(_)));
            verify_signed_result(&view, &read).unwrap();
            let (tx_id, info, signed_transaction) = read.into_parts();
            assert_eq!(tx_id, deposit.request.tx_id);
            assert_eq!(info, deposit.request.info.base);
            assert_eq!(signed_transaction, deposit.signed_transaction);
            let value = to_value(&deposit);
            assert_tampers_refused(&view, &value, &[
                ("/request/info/recipients/0/amount", 4_000.into()),
                ("/request/info/party_number", 1.into()),
                ("/request/info/public_keys", serde_json::json!([])),
                ("/signed_transaction/change_output/value", 1_000_000_000.into()),
                ("/payload_signature", value["request"]["payload_signature"].clone()),
            ]);
            // Without `public_keys` it is read as a one-sided result, whose request bytes differ
            let mut as_one_sided = value.clone();
            as_one_sided["request"]["info"]
                .as_object_mut()
                .unwrap()
                .remove("public_keys");
            let err = result_refusal(&view, &as_one_sided);
            assert!(err.contains("not one this wallet signed"), "{err}");

            let withdraw =
                sign_withdraw_payload(&spend, withdraw_payload(&spend, &view), &PayloadKeyPolicy::default()).unwrap();
            assert!(withdraw.payload_signature.is_some());
            let read = read_back(&withdraw);
            assert!(matches!(read, SignedTransactionResult::OneSided(_)));
            verify_signed_result(&view, &read).unwrap();
            let value = to_value(&withdraw);
            assert_tampers_refused(&view, &value, &[
                ("/request/info/recipients/0/amount", 4_000.into()),
                ("/signed_transaction/change_output/value", 1_000_000_000.into()),
                ("/payload_signature", value["request"]["payload_signature"].clone()),
            ]);

            // Requests written by a version 6 wallet
            let mut payload = deposit_payload(&spend, &view);
            as_version(&view, &mut payload, 6);
            let deposit = sign_deposit_payload(&spend, payload, &PayloadKeyPolicy::default()).unwrap();
            assert_eq!(deposit.payload_signature, None);
            verify_signed_result(&view, &read_back(&deposit)).unwrap();
            assert_tampers_refused(&view, &to_value(&deposit), &[(
                "/request/info/recipients/0/amount",
                4_000.into(),
            )]);
            let mut payload = withdraw_payload(&spend, &view);
            as_version(&view, &mut payload, 6);
            let withdraw = sign_withdraw_payload(&spend, payload, &PayloadKeyPolicy::default()).unwrap();
            assert_eq!(withdraw.payload_signature, None);
            verify_signed_result(&view, &read_back(&withdraw)).unwrap();
        }
    }
}
