//  Copyright 2022. The Tari Project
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

use blake2::Blake2b;
use borsh::{BorshDeserialize, BorshSerialize};
use digest::consts::U64;
use serde::{Deserialize, Serialize};
use tari_common_types::types::{CompressedPublicKey, CompressedSignature, PrivateKey, UncompressedSignature};
use tari_hashing::SideChainIdHashDomain;

use crate::{
    consensus::DomainSeparatedConsensusHasher,
    transaction_components::{
        CodeTemplateRegistration,
        ValidatorNodeRegistration,
        side_chain::{confidential_output::ConfidentialOutputData, validator_node_exit::ValidatorNodeExit},
    },
};

// NOTE: tari_mining_helper_ffi makes use of borsh encoding (not serde/bincode), therefore we need to
// implement BorshDeserialize on all types

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, BorshSerialize, BorshDeserialize)]
pub struct SideChainFeature {
    pub data: SideChainFeatureData,
    pub sidechain_id: Option<SideChainId>,
}

impl SideChainFeature {
    /// Returns true if there is no sidechain id, or its knowledge proof is valid for this feature on `network` (the
    /// network byte, `Network::as_byte`)
    pub fn is_sidechain_id_valid(&self, network: u8) -> bool {
        self.sidechain_id
            .as_ref()
            .is_none_or(|sidechain_id| sidechain_id.is_valid(network, &self.data))
    }

    pub fn data(&self) -> &SideChainFeatureData {
        &self.data
    }

    pub fn sidechain_id(&self) -> Option<&SideChainId> {
        self.sidechain_id.as_ref()
    }

    pub fn sidechain_public_key(&self) -> Option<&CompressedPublicKey> {
        self.sidechain_id.as_ref().map(|id| id.public_key())
    }

    pub fn code_template_registration(&self) -> Option<&CodeTemplateRegistration> {
        match &self.data {
            SideChainFeatureData::CodeTemplateRegistration(v) => Some(v),
            _ => None,
        }
    }

    pub fn validator_node_registration(&self) -> Option<&ValidatorNodeRegistration> {
        match &self.data {
            SideChainFeatureData::ValidatorNodeRegistration(v) => Some(v),
            _ => None,
        }
    }

    pub fn validator_node_exit(&self) -> Option<&ValidatorNodeExit> {
        match &self.data {
            SideChainFeatureData::ValidatorNodeExit(v) => Some(v),
            _ => None,
        }
    }

    pub fn confidential_output_data(&self) -> Option<&ConfidentialOutputData> {
        match &self.data {
            SideChainFeatureData::ConfidentialOutput(v) => Some(v),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, BorshSerialize, BorshDeserialize)]
pub enum SideChainFeatureData {
    ValidatorNodeRegistration(Box<ValidatorNodeRegistration>),
    CodeTemplateRegistration(CodeTemplateRegistration),
    ConfidentialOutput(ConfidentialOutputData),
    ValidatorNodeExit(ValidatorNodeExit),
}

impl SideChainFeatureData {
    /// The message a sidechain id's knowledge proof signs for this feature on `network`. The label differs per feature
    /// type, so that a proof made for one type of feature does not verify for another that binds the same key.
    pub(crate) fn sidechain_id_challenge(
        &self,
        network: u8,
        public_key: &CompressedPublicKey,
        public_nonce: &CompressedPublicKey,
    ) -> [u8; 64] {
        let hasher = |label| {
            DomainSeparatedConsensusHasher::<SideChainIdHashDomain, Blake2b<U64>>::new_with_network(label, network)
                .chain(public_key)
                .chain(public_nonce)
        };
        let hasher = match self {
            Self::ValidatorNodeRegistration(reg) => {
                hasher("validator_node_registration").chain(&reg.sidechain_id_message())
            },
            Self::CodeTemplateRegistration(reg) => {
                hasher("code_template_registration").chain(&reg.sidechain_id_message())
            },
            // Not verified with yet: see `SideChainId::is_valid`
            Self::ConfidentialOutput(output) => hasher("confidential_output").chain(&output.sidechain_id_message()),
            Self::ValidatorNodeExit(exit) => hasher("validator_node_exit").chain(&exit.sidechain_id_message()),
        };
        hasher.finalize().into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, BorshSerialize, BorshDeserialize)]
pub struct SideChainId {
    public_key: CompressedPublicKey,
    knowledge_proof: CompressedSignature,
}

impl SideChainId {
    pub fn new(public_key: CompressedPublicKey, knowledge_proof: CompressedSignature) -> Self {
        Self {
            public_key,
            knowledge_proof,
        }
    }

    pub fn public_key(&self) -> &CompressedPublicKey {
        &self.public_key
    }

    pub fn knowledge_proof(&self) -> &CompressedSignature {
        &self.knowledge_proof
    }

    /// Proves knowledge of the sidechain key `private_key` for the feature `data` on `network` (the network byte,
    /// `Network::as_byte`). A burn gets the legacy proof, which is bound to neither the feature type nor the network.
    pub fn sign(private_key: &PrivateKey, network: u8, data: &SideChainFeatureData) -> Self {
        if let SideChainFeatureData::ConfidentialOutput(output) = data {
            return Self::sign_legacy_burn(private_key, output);
        }
        let (secret_nonce, public_nonce) = CompressedPublicKey::random_keypair(&mut rand::rng());
        let public_key = CompressedPublicKey::from_secret_key(private_key);
        let message = data.sidechain_id_challenge(network, &public_key, &public_nonce);
        let signature = UncompressedSignature::sign_raw_uniform(private_key, secret_nonce, &message)
            .expect("Sign cannot fail with 64-byte challenge and a RistrettoPublicKey");
        Self {
            public_key,
            knowledge_proof: CompressedSignature::new_from_schnorr(signature),
        }
    }

    /// Proves knowledge of the sidechain key `private_key` for the burn `output` with the legacy proof, a Schnorr
    /// signature over the claim public key
    pub(crate) fn sign_legacy_burn(private_key: &PrivateKey, output: &ConfidentialOutputData) -> Self {
        let public_key = CompressedPublicKey::from_secret_key(private_key);
        let signature = UncompressedSignature::sign(private_key, output.sidechain_id_message(), &mut rand::rng())
            .expect("RistrettoSchnorr::sign is completely infallible");
        Self {
            public_key,
            knowledge_proof: CompressedSignature::new_from_schnorr(signature),
        }
    }

    /// Returns true if the knowledge proof is valid for the feature `data` on `network` (the network byte,
    /// `Network::as_byte`). A burn's proof must be the legacy proof.
    pub fn is_valid(&self, network: u8, data: &SideChainFeatureData) -> bool {
        let (Ok(signature), Ok(public_key)) = (
            self.knowledge_proof.to_schnorr_signature(),
            self.public_key.to_public_key(),
        ) else {
            return false;
        };
        // shortcut: burns keep the legacy proof so nodes on the previous release do not fork; switch at a scheduled
        // fork
        if let SideChainFeatureData::ConfidentialOutput(output) = data {
            return signature.verify(&public_key, output.sidechain_id_message());
        }
        let message = data.sidechain_id_challenge(
            network,
            &self.public_key,
            self.knowledge_proof.get_compressed_public_nonce(),
        );
        signature.verify_raw_uniform(&public_key, &message)
    }
}

#[cfg(test)]
mod tests {
    use tari_common_types::epoch::VnEpoch;
    use tari_crypto::keys::SecretKey;

    use super::*;
    use crate::transaction_components::{BuildInfo, TemplateType, ValidatorNodeSignature};

    const IGOR: u8 = 0x24;
    const LOCALNET: u8 = 0x10;

    /// A registration, an exit and a burn whose feature messages are all the same key, and a template registration
    fn features_of_every_type() -> [SideChainFeatureData; 4] {
        let vn_key = PrivateKey::random(&mut rand::rng());
        let vn_public_key = CompressedPublicKey::from_secret_key(&vn_key);
        let registration =
            ValidatorNodeRegistration::signed(&vn_key, IGOR, None, vn_public_key.clone(), VnEpoch(0), VnEpoch(5));
        let exit = ValidatorNodeExit::new(
            ValidatorNodeSignature::sign_for_exit(&vn_key, IGOR, None, VnEpoch(0), VnEpoch(5)),
            VnEpoch(0),
            VnEpoch(5),
        );
        let burn = ConfidentialOutputData {
            claim_public_key: vn_public_key,
        };
        assert_eq!(registration.sidechain_id_message(), exit.sidechain_id_message());
        assert_eq!(registration.sidechain_id_message(), burn.sidechain_id_message());
        [
            SideChainFeatureData::ValidatorNodeRegistration(Box::new(registration)),
            SideChainFeatureData::ValidatorNodeExit(exit),
            SideChainFeatureData::ConfidentialOutput(burn),
            SideChainFeatureData::CodeTemplateRegistration(CodeTemplateRegistration {
                author_public_key: CompressedPublicKey::default(),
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
            }),
        ]
    }

    #[test]
    fn a_sidechain_id_proof_only_verifies_for_its_feature_type() {
        let sidechain_key = PrivateKey::random(&mut rand::rng());
        let features = features_of_every_type();
        for (i, signed_for) in features.iter().enumerate() {
            let sidechain_id = SideChainId::sign(&sidechain_key, IGOR, signed_for);
            for (j, data) in features.iter().enumerate() {
                assert_eq!(
                    sidechain_id.is_valid(IGOR, data),
                    i == j,
                    "signed for {i}, checked as {j}"
                );
            }
        }
    }

    /// Known-answer vectors for the challenge a sidechain id's knowledge proof signs, which L2 must reproduce. The
    /// challenge is `Blake2b<U64>` under `SideChainIdHashDomain` with the label `{feature label}.n{network byte}`,
    /// over the borsh encodings of the sidechain public key, the public nonce and the feature message. The
    /// registration, exit and burn messages are byte slices, so their encoding has a u32 length prefix; the template
    /// message is a `[u8; 64]` and has none.
    #[test]
    fn sidechain_id_challenge_known_answer_vectors() {
        use tari_utilities::hex::to_hex;

        let key = |n: u64| CompressedPublicKey::from_secret_key(&PrivateKey::from(n));
        let (sidechain_public_key, public_nonce, vn_public_key) = (key(1), key(2), key(3));
        let challenge = |data: &SideChainFeatureData| {
            to_hex(&data.sidechain_id_challenge(LOCALNET, &sidechain_public_key, &public_nonce))
        };
        let registration = ValidatorNodeRegistration::new(
            ValidatorNodeSignature::new(vn_public_key.clone(), CompressedSignature::default()),
            key(4),
            VnEpoch(0),
            VnEpoch(5),
        );
        let exit = ValidatorNodeExit::new(
            ValidatorNodeSignature::new(vn_public_key.clone(), CompressedSignature::default()),
            VnEpoch(0),
            VnEpoch(5),
        );
        assert_eq!(
            challenge(&SideChainFeatureData::ValidatorNodeRegistration(Box::new(registration))),
            "d1a77be7e5dd389bc4e832c8ba0b533bcbe832aabf9778a2e98148ce49bb2ebfa6f5e34261de22dc3fa87a7072cdbb3653caa14f3d5b7f9c210b53c5bb5aac00"
        );
        assert_eq!(challenge(&SideChainFeatureData::ValidatorNodeExit(exit)), "949a61fde51d0474c06acf8223e9f1024d01ee6358cf6e986ff3fa646aa67528a6a5899589cf2af2e98c24026c104f141d388c1e1607b38388aa03fe727a4c00");
        // The future bound burn format; burns are not verified with it yet
        assert_eq!(
            challenge(&SideChainFeatureData::ConfidentialOutput(ConfidentialOutputData {
                claim_public_key: vn_public_key
            })),
            "9f2d68adadd6a0c01c2ecfa3c82898d9f5699d211295b4c9d4c3dfa6b3a8613410b7a701836086f21e3bf4a2407f44bc4b444ba87da152ee957bbdc1b2eaf64a"
        );

        // The template message is hashed under the process network, so the vector is over a fixed message and the
        // template challenge is checked to be that construction over its own message
        let template_challenge = |message: &[u8; 64]| {
            let challenge: [u8; 64] =
                DomainSeparatedConsensusHasher::<SideChainIdHashDomain, Blake2b<U64>>::new_with_network(
                    "code_template_registration",
                    LOCALNET,
                )
                .chain(&sidechain_public_key)
                .chain(&public_nonce)
                .chain(message)
                .finalize()
                .into();
            to_hex(&challenge)
        };
        assert_eq!(template_challenge(&[0x11; 64]), "55990c9d4e9d32cb6d7d660e4589df9f2f1e1040e87bb449e324b9655650115d1a9b9c9523bf591d01fa47310cff4be93f87932de49cc1ebd653a0de3210452b");
        let [.., template] = features_of_every_type();
        let SideChainFeatureData::CodeTemplateRegistration(reg) = &template else {
            panic!("the last feature is a template registration");
        };
        assert_eq!(challenge(&template), template_challenge(&reg.sidechain_id_message()));
    }

    /// A burn's sidechain id must carry the legacy proof: the bound burn proof and a bound registration or exit proof
    /// for the same key are rejected
    #[test]
    fn burns_accept_only_the_legacy_proof() {
        let sidechain_key = PrivateKey::random(&mut rand::rng());
        let public_key = CompressedPublicKey::from_secret_key(&sidechain_key);
        let [registration, exit, burn, _] = features_of_every_type();
        let SideChainFeatureData::ConfidentialOutput(output) = &burn else {
            panic!("the third feature is a burn");
        };
        let legacy = SideChainId::sign_legacy_burn(&sidechain_key, output);
        assert!(legacy.is_valid(IGOR, &burn));

        let (nonce, public_nonce) = CompressedPublicKey::random_keypair(&mut rand::rng());
        let challenge = burn.sidechain_id_challenge(IGOR, &public_key, &public_nonce);
        let signature = UncompressedSignature::sign_raw_uniform(&sidechain_key, nonce, &challenge).unwrap();
        let bound = SideChainId::new(public_key, CompressedSignature::new_from_schnorr(signature));
        let feature = SideChainFeature {
            data: burn.clone(),
            sidechain_id: Some(bound),
        };
        assert!(!feature.is_sidechain_id_valid(IGOR));

        for signed_for in [registration, exit] {
            assert!(!SideChainId::sign(&sidechain_key, IGOR, &signed_for).is_valid(IGOR, &burn));
        }
    }

    #[test]
    fn a_sidechain_id_proof_only_verifies_on_its_network() {
        let sidechain_key = PrivateKey::random(&mut rand::rng());
        for data in features_of_every_type() {
            let sidechain_id = SideChainId::sign(&sidechain_key, IGOR, &data);
            assert!(sidechain_id.is_valid(IGOR, &data));
            // A burn's legacy proof is not bound to a network
            assert_eq!(
                sidechain_id.is_valid(LOCALNET, &data),
                matches!(data, SideChainFeatureData::ConfidentialOutput(_))
            );
        }
    }

    /// A variant's index is part of the output hash (Borsh) and the stored output (bincode), so the indexes of these
    /// variants must not move. Only `ValidatorNodeExit` may: an exit needs an active validator, which live networks
    /// cannot activate.
    #[test]
    fn live_network_variant_indexes_are_stable() {
        let cases = [
            (
                SideChainFeatureData::ValidatorNodeRegistration(Box::new(ValidatorNodeRegistration::new(
                    Default::default(),
                    CompressedPublicKey::default(),
                    VnEpoch(0),
                    VnEpoch(1),
                ))),
                0u8,
            ),
            (
                SideChainFeatureData::CodeTemplateRegistration(CodeTemplateRegistration {
                    author_public_key: CompressedPublicKey::default(),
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
                }),
                1,
            ),
            (
                SideChainFeatureData::ConfidentialOutput(ConfidentialOutputData {
                    claim_public_key: CompressedPublicKey::default(),
                }),
                2,
            ),
        ];

        for (data, index) in cases {
            let borsh_bytes = borsh::to_vec(&data).unwrap();
            assert_eq!(borsh_bytes.first(), Some(&index), "{data:?}");
            assert_eq!(SideChainFeatureData::try_from_slice(&borsh_bytes).unwrap(), data);

            let bincode_bytes = bincode::serialize(&data).unwrap();
            assert_eq!(
                bincode_bytes.get(..4),
                Some(u32::from(index).to_le_bytes().as_slice()),
                "{data:?}"
            );
            assert_eq!(
                bincode::deserialize::<SideChainFeatureData>(&bincode_bytes).unwrap(),
                data
            );
        }
    }
}
