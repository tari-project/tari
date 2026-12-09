// Copyright 2026 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

//! Whether an output can be spent by this wallet alone. Only such outputs are stored as wallet funds.

use tari_common_types::types::{CompressedCommitment, CompressedPublicKey};
use tari_script::{Opcode, TariScript, htlc_script_parts};
use tari_transaction_components::{
    key_manager::{RecoveryProvenance, TransactionKeyManagerInterface, error::KeyManagerError},
    transaction_components::{EncryptedData, OutputType, covenants::Covenant},
};
use thiserror::Error;

use crate::output_manager_service::storage::OutputSource;

/// Where the wallet got an output's keys from, which decides how far it can trust the output's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendProvenance {
    /// Opened with this wallet's private view key, so this wallet (or another holder of its view key) built it.
    OwnViewKey,
    /// Opened with the Diffie-Hellman key of the sender offset key, as for a payment received from someone else.
    DiffieHellman,
    /// Supplied by the user together with its keys.
    UserImport,
}

impl From<RecoveryProvenance> for SpendProvenance {
    fn from(provenance: RecoveryProvenance) -> Self {
        match provenance {
            RecoveryProvenance::OwnViewKey => Self::OwnViewKey,
            RecoveryProvenance::DiffieHellman => Self::DiffieHellman,
        }
    }
}

/// Why an output is not spendable by this wallet alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NotExclusive {
    #[error("the output has a covenant")]
    Covenant,
    #[error("the output's script does not require a key only this wallet holds")]
    ScriptNotBoundToWallet,
    #[error("the output type {0} is not one the wallet receives funds in")]
    OutputType(OutputType),
}

/// `true` unless the output is one the wallet keeps but that is not funds it received: a burn, or a multisig deposit,
/// which needs other signers. No received-funds record is made for those.
pub fn is_received_funds(output_type: OutputType, script: &TariScript) -> bool {
    output_type != OutputType::Burn &&
        !matches!(script.as_slice(), [
            Opcode::CheckMultiSigVerify(..),
            Opcode::PushPubKey(_)
        ])
}

/// `true` if the script checks signatures from several signers anywhere.
fn has_multi_signer_opcode(script: &TariScript) -> bool {
    script.as_slice().iter().any(|op| {
        matches!(
            op,
            Opcode::CheckMultiSig(..) |
                Opcode::CheckMultiSigVerify(..) |
                Opcode::CheckMultiSigVerifyAggregatePubKey(..)
        )
    })
}

/// The script shapes a received output may have: a one-sided payment, a legacy stealth payment and a multisig
/// deposit. Each ends in a key the scanners have checked is this wallet's.
fn is_wallet_bound_script(script: &TariScript) -> bool {
    matches!(
        script.as_slice(),
        [Opcode::PushPubKey(_)] |
            [Opcode::PushPubKey(_), Opcode::Drop, Opcode::PushPubKey(_)] |
            [Opcode::CheckMultiSigVerify(..), Opcode::PushPubKey(_)]
    )
}

/// `Ok` if an output with this type, script and covenant, found with `provenance`, can be spent by this wallet alone.
pub fn exclusively_spendable(
    output_type: OutputType,
    script: &TariScript,
    covenant: &Covenant,
    provenance: SpendProvenance,
) -> Result<(), NotExclusive> {
    // No wallet flow builds covenants
    if !covenant.is_empty() {
        return Err(NotExclusive::Covenant);
    }
    let nop = matches!(script.as_slice(), [Opcode::Nop]);
    match provenance {
        // The wallet's own outputs include burns and registrations, which still have to be recognised as its own. Of
        // those, only a burn keeps a Nop script.
        SpendProvenance::OwnViewKey if nop && output_type != OutputType::Burn => {
            Err(NotExclusive::ScriptNotBoundToWallet)
        },
        SpendProvenance::OwnViewKey => Ok(()),
        _ if !matches!(output_type, OutputType::Standard | OutputType::Coinbase) => {
            Err(NotExclusive::OutputType(output_type))
        },
        SpendProvenance::DiffieHellman if !is_wallet_bound_script(script) => Err(NotExclusive::ScriptNotBoundToWallet),
        // A script that checks several signers' signatures needs other signers, so an imported one cannot be spent
        // alone
        SpendProvenance::UserImport if has_multi_signer_opcode(script) => Err(NotExclusive::ScriptNotBoundToWallet),
        _ => Ok(()),
    }
}

/// `true` for the HTLC shape this wallet sends: claimable with the pre-image, refundable after a height with
/// `own_spend_key`.
fn is_own_htlc(script: &TariScript, own_spend_key: &CompressedPublicKey) -> bool {
    htlc_script_parts(script).is_some_and(|(_, _, _, refund_key)| refund_key == own_spend_key)
}

/// As [`exclusively_spendable`] for an output that is already stored. Its provenance was not recorded, so it is
/// recovered: a user import is tagged [`OutputSource::Imported`], and an output whose encrypted data opens with the
/// private view key was built by this wallet. Anything else is treated as received. `Err` if the view key check
/// itself fails, so the caller cannot tell.
pub fn stored_output_exclusively_spendable<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    source: OutputSource,
    commitment: &CompressedCommitment,
    encrypted_data: &EncryptedData,
    output_type: OutputType,
    script: &TariScript,
    covenant: &Covenant,
) -> Result<Result<(), NotExclusive>, KeyManagerError> {
    let provenance = match source {
        OutputSource::Imported => SpendProvenance::UserImport,
        // Outputs only this wallet stores with these sources: `add_output` keeps its own burns (an L2-bound one is
        // encrypted to the claim key, not the view key) and the HTLCs it sends, which are encrypted to the recipient.
        // Scanned burns are stored as `Burn`, one-sided or multisig outputs.
        OutputSource::Standard | OutputSource::NonStandardScript
            if output_type == OutputType::Burn || is_own_htlc(script, &key_manager.get_spend_key().pub_key) =>
        {
            SpendProvenance::OwnViewKey
        },
        _ => SpendProvenance::DiffieHellman,
    };
    let result = exclusively_spendable(output_type, script, covenant, provenance);
    // Only outputs that fail as received outputs pay for the extra decryption
    if result.is_err() &&
        provenance == SpendProvenance::DiffieHellman &&
        key_manager.is_this_output_ours(commitment, encrypted_data, None)?
    {
        return Ok(exclusively_spendable(
            output_type,
            script,
            covenant,
            SpendProvenance::OwnViewKey,
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod test {
    use tari_script::script;
    use tari_transaction_components::covenant;

    use super::*;

    const ALL_TYPES: [OutputType; 8] = [
        OutputType::Standard,
        OutputType::Coinbase,
        OutputType::Burn,
        OutputType::ValidatorNodeRegistration,
        OutputType::CodeTemplateRegistration,
        OutputType::SidechainCheckpoint,
        OutputType::SidechainProof,
        OutputType::ValidatorNodeExit,
    ];

    fn expected(
        output_type: OutputType,
        nop: bool,
        has_covenant: bool,
        provenance: SpendProvenance,
    ) -> Result<(), NotExclusive> {
        if has_covenant {
            return Err(NotExclusive::Covenant);
        }
        match provenance {
            SpendProvenance::OwnViewKey if nop && output_type != OutputType::Burn => {
                Err(NotExclusive::ScriptNotBoundToWallet)
            },
            SpendProvenance::OwnViewKey => Ok(()),
            _ if !matches!(output_type, OutputType::Standard | OutputType::Coinbase) => {
                Err(NotExclusive::OutputType(output_type))
            },
            SpendProvenance::DiffieHellman if nop => Err(NotExclusive::ScriptNotBoundToWallet),
            _ => Ok(()),
        }
    }

    #[test]
    fn provenance_script_type_and_covenant_matrix() {
        let nop = script!(Nop).unwrap();
        let push_pub_key = script!(PushPubKey(Box::default())).unwrap();
        let empty = Covenant::default();
        let locking = covenant!(identity()).unwrap();
        for provenance in [
            SpendProvenance::OwnViewKey,
            SpendProvenance::DiffieHellman,
            SpendProvenance::UserImport,
        ] {
            for output_type in ALL_TYPES {
                for (script, is_nop) in [(&nop, true), (&push_pub_key, false)] {
                    for (covenant, has_covenant) in [(&empty, false), (&locking, true)] {
                        assert_eq!(
                            exclusively_spendable(output_type, script, covenant, provenance),
                            expected(output_type, is_nop, has_covenant, provenance),
                            "{provenance:?} {output_type} nop={is_nop} covenant={has_covenant}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn named_cases() {
        let nop = script!(Nop).unwrap();
        let push_pub_key = script!(PushPubKey(Box::default())).unwrap();
        let empty = Covenant::default();
        let dh = SpendProvenance::DiffieHellman;

        // A received output's script must end in a key the scanners checked is this wallet's
        assert_eq!(
            exclusively_spendable(OutputType::Standard, &nop, &empty, dh),
            Err(NotExclusive::ScriptNotBoundToWallet)
        );
        for shape in [
            TariScript::new(vec![]).unwrap(),
            script!(Nop Nop).unwrap(),
            script!(PushPubKey(Box::default()) PushPubKey(Box::default())).unwrap(),
        ] {
            assert_eq!(
                exclusively_spendable(OutputType::Standard, &shape, &empty, dh),
                Err(NotExclusive::ScriptNotBoundToWallet),
                "{shape}"
            );
        }
        for shape in [
            script!(PushPubKey(Box::default()) Drop PushPubKey(Box::default())).unwrap(),
            TariScript::new(vec![
                Opcode::CheckMultiSigVerify(1, 1, vec![Default::default()], Box::new([0u8; 32])),
                Opcode::PushPubKey(Box::default()),
            ])
            .unwrap(),
        ] {
            assert!(
                exclusively_spendable(OutputType::Standard, &shape, &empty, dh).is_ok(),
                "{shape}"
            );
        }
        assert_eq!(
            exclusively_spendable(OutputType::Burn, &push_pub_key, &empty, dh),
            Err(NotExclusive::OutputType(OutputType::Burn))
        );
        // Stealth one-sided payments and one-sided coinbases
        assert!(exclusively_spendable(OutputType::Standard, &push_pub_key, &empty, dh).is_ok());
        assert!(exclusively_spendable(OutputType::Coinbase, &push_pub_key, &empty, dh).is_ok());
        // The wallet's own burns and registrations
        assert!(exclusively_spendable(OutputType::Burn, &nop, &empty, SpendProvenance::OwnViewKey).is_ok());
        for output_type in [
            OutputType::ValidatorNodeRegistration,
            OutputType::CodeTemplateRegistration,
        ] {
            assert!(exclusively_spendable(output_type, &push_pub_key, &empty, SpendProvenance::OwnViewKey).is_ok());
        }
        // Of the wallet's own outputs, only a burn keeps a Nop script
        assert_eq!(
            exclusively_spendable(OutputType::Standard, &nop, &empty, SpendProvenance::OwnViewKey),
            Err(NotExclusive::ScriptNotBoundToWallet)
        );
        // A user import may use a Nop script: the user supplied the keys
        assert!(exclusively_spendable(OutputType::Standard, &nop, &empty, SpendProvenance::UserImport).is_ok());
        assert_eq!(
            exclusively_spendable(OutputType::Burn, &nop, &empty, SpendProvenance::UserImport),
            Err(NotExclusive::OutputType(OutputType::Burn))
        );
        assert_eq!(
            exclusively_spendable(
                OutputType::Standard,
                &push_pub_key,
                &covenant!(identity()).unwrap(),
                SpendProvenance::OwnViewKey
            ),
            Err(NotExclusive::Covenant)
        );
    }

    #[test]
    fn recovery_provenance_maps_across() {
        assert_eq!(
            SpendProvenance::from(RecoveryProvenance::OwnViewKey),
            SpendProvenance::OwnViewKey
        );
        assert_eq!(
            SpendProvenance::from(RecoveryProvenance::DiffieHellman),
            SpendProvenance::DiffieHellman
        );
    }

    #[test]
    fn burns_and_multisig_deposits_are_not_received_funds() {
        let push_pub_key = script!(PushPubKey(Box::default())).unwrap();
        let multisig = TariScript::new(vec![
            Opcode::CheckMultiSigVerify(1, 1, vec![Default::default()], Box::new([0u8; 32])),
            Opcode::PushPubKey(Box::default()),
        ])
        .unwrap();
        assert!(is_received_funds(OutputType::Standard, &push_pub_key));
        assert!(is_received_funds(OutputType::Coinbase, &push_pub_key));
        assert!(!is_received_funds(OutputType::Burn, &script!(Nop).unwrap()));
        assert!(!is_received_funds(OutputType::Standard, &multisig));
        // A user import with any script that checks several signers is refused too
        let signers = || vec![Default::default()];
        for script in [
            multisig.clone(),
            TariScript::new(vec![Opcode::CheckMultiSig(1, 1, signers(), Box::new([0u8; 32]))]).unwrap(),
            TariScript::new(vec![Opcode::CheckMultiSigVerifyAggregatePubKey(
                1,
                1,
                signers(),
                Box::new([0u8; 32]),
            )])
            .unwrap(),
            TariScript::new(vec![
                Opcode::PushPubKey(Box::default()),
                Opcode::Drop,
                Opcode::CheckMultiSigVerify(1, 1, signers(), Box::new([0u8; 32])),
                Opcode::PushPubKey(Box::default()),
            ])
            .unwrap(),
        ] {
            assert_eq!(
                exclusively_spendable(
                    OutputType::Standard,
                    &script,
                    &Covenant::default(),
                    SpendProvenance::UserImport
                ),
                Err(NotExclusive::ScriptNotBoundToWallet),
                "{script}"
            );
        }
    }
}
