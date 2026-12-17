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

use std::convert::{TryFrom, TryInto};

use tari_common_types::types::{CompressedPublicKey, CompressedSignature};
use tari_max_size::MaxSizeString;
use tari_transaction_components::transaction_components::{
    BuildInfo,
    CodeTemplateRegistration,
    ConfidentialOutputData,
    SideChainFeature,
    SideChainFeatureData,
    SideChainId,
    TemplateType,
    ValidatorNodeExit,
    ValidatorNodeRegistration,
    ValidatorNodeSignature,
};
use tari_utilities::ByteArray;

use crate::tari_rpc as grpc;

//---------------------------------- SideChainFeature --------------------------------------------//
impl From<&SideChainFeature> for grpc::SideChainFeature {
    fn from(value: &SideChainFeature) -> Self {
        Self {
            feature: Some((&value.data).into()),
            sidechain_id: value.sidechain_id.as_ref().map(Into::into),
        }
    }
}

impl TryFrom<grpc::SideChainFeature> for SideChainFeature {
    type Error = String;

    fn try_from(value: grpc::SideChainFeature) -> Result<Self, Self::Error> {
        Ok(Self {
            data: value.feature.ok_or("Feature not provided")?.try_into()?,
            sidechain_id: value.sidechain_id.map(TryInto::try_into).transpose()?,
        })
    }
}

impl From<&SideChainFeatureData> for grpc::side_chain_feature::Feature {
    fn from(value: &SideChainFeatureData) -> Self {
        match value {
            SideChainFeatureData::ValidatorNodeRegistration(reg) => {
                grpc::side_chain_feature::Feature::ValidatorNodeRegistration(reg.as_ref().into())
            },
            SideChainFeatureData::CodeTemplateRegistration(template_reg) => {
                grpc::side_chain_feature::Feature::TemplateRegistration(template_reg.into())
            },
            SideChainFeatureData::ConfidentialOutput(output_data) => {
                grpc::side_chain_feature::Feature::ConfidentialOutput(output_data.into())
            },
            SideChainFeatureData::ValidatorNodeExit(exit) => {
                grpc::side_chain_feature::Feature::ValidatorNodeExit(exit.into())
            },
        }
    }
}

impl TryFrom<grpc::side_chain_feature::Feature> for SideChainFeatureData {
    type Error = String;

    fn try_from(features: grpc::side_chain_feature::Feature) -> Result<Self, Self::Error> {
        match features {
            grpc::side_chain_feature::Feature::ValidatorNodeRegistration(vn_reg) => Ok(
                SideChainFeatureData::ValidatorNodeRegistration(Box::new(vn_reg.try_into()?)),
            ),
            grpc::side_chain_feature::Feature::TemplateRegistration(template_reg) => {
                Ok(SideChainFeatureData::CodeTemplateRegistration(template_reg.try_into()?))
            },
            grpc::side_chain_feature::Feature::ConfidentialOutput(output_data) => {
                Ok(SideChainFeatureData::ConfidentialOutput(output_data.try_into()?))
            },
            grpc::side_chain_feature::Feature::ValidatorNodeExit(exit) => {
                Ok(SideChainFeatureData::ValidatorNodeExit(exit.try_into()?))
            },
        }
    }
}

// -------------------------------- SideChainId -------------------------------- //

impl TryFrom<grpc::SideChainId> for SideChainId {
    type Error = String;

    fn try_from(value: grpc::SideChainId) -> Result<Self, Self::Error> {
        let public_key =
            CompressedPublicKey::from_canonical_bytes(&value.public_key).map_err(|e| format!("sidechain_id: {e}"))?;
        let knowledge_proof = value
            .knowledge_proof
            .ok_or("sidechain_id knowledge_proof not provided")?;
        let knowledge_proof =
            CompressedSignature::try_from(knowledge_proof).map_err(|e| format!("sidechain_id_knowledge_proof: {e}"))?;

        Ok(Self::new(public_key, knowledge_proof))
    }
}

impl From<&SideChainId> for grpc::SideChainId {
    fn from(value: &SideChainId) -> Self {
        Self {
            public_key: value.public_key().to_vec(),
            knowledge_proof: Some(value.knowledge_proof().into()),
        }
    }
}

// -------------------------------- ValidatorNodeRegistration -------------------------------- //
impl TryFrom<grpc::ValidatorNodeRegistration> for ValidatorNodeRegistration {
    type Error = String;

    fn try_from(value: grpc::ValidatorNodeRegistration) -> Result<Self, Self::Error> {
        let public_key = CompressedPublicKey::from_canonical_bytes(&value.public_key)
            .map_err(|e| format!("Invalid public key: {e}"))?;
        let claim_public_key = CompressedPublicKey::from_canonical_bytes(&value.claim_public_key)
            .map_err(|e| format!("Invalid claim public key: {e}"))?;

        Ok(ValidatorNodeRegistration::new(
            ValidatorNodeSignature::new(
                public_key,
                value
                    .signature
                    .map(TryInto::try_into)
                    .ok_or("signature not provided")??,
            ),
            claim_public_key,
            value.min_epoch.into(),
            value.max_epoch.into(),
        ))
    }
}
impl From<&ValidatorNodeRegistration> for crate::tari_rpc::ValidatorNodeRegistration {
    fn from(registration: &ValidatorNodeRegistration) -> Self {
        Self {
            public_key: registration.public_key().to_vec(),
            signature: Some(crate::tari_rpc::Signature {
                public_nonce: registration.signature().get_compressed_public_nonce().to_vec(),
                signature: registration.signature().get_signature().to_vec(),
            }),
            claim_public_key: registration.claim_public_key().to_vec(),
            max_epoch: registration.max_epoch().as_u64(),
            min_epoch: registration.min_epoch().as_u64(),
        }
    }
}

impl From<ValidatorNodeRegistration> for grpc::ValidatorNodeRegistration {
    fn from(value: ValidatorNodeRegistration) -> Self {
        Self::from(&value)
    }
}
// -------------------------------- ValidatorNodeExit -------------------------------- //
impl TryFrom<grpc::ValidatorNodeExit> for ValidatorNodeExit {
    type Error = String;

    fn try_from(value: grpc::ValidatorNodeExit) -> Result<Self, Self::Error> {
        let public_key = CompressedPublicKey::from_canonical_bytes(&value.public_key)
            .map_err(|e| format!("Invalid public key: {e}"))?;

        Ok(ValidatorNodeExit::new(
            ValidatorNodeSignature::new(
                public_key,
                value
                    .signature
                    .map(TryInto::try_into)
                    .ok_or("signature not provided")??,
            ),
            value.activation_epoch.into(),
            value.max_epoch.into(),
        ))
    }
}
impl From<&ValidatorNodeExit> for crate::tari_rpc::ValidatorNodeExit {
    fn from(exit: &ValidatorNodeExit) -> Self {
        Self {
            public_key: exit.public_key().to_vec(),
            signature: Some(crate::tari_rpc::Signature {
                public_nonce: exit.signature().get_compressed_public_nonce().to_vec(),
                signature: exit.signature().get_signature().to_vec(),
            }),
            max_epoch: exit.max_epoch().as_u64(),
            activation_epoch: exit.activation_epoch().as_u64(),
        }
    }
}

impl From<ValidatorNodeExit> for grpc::ValidatorNodeExit {
    fn from(value: ValidatorNodeExit) -> Self {
        Self::from(&value)
    }
}

// -------------------------------- TemplateRegistration -------------------------------- //
impl TryFrom<grpc::TemplateRegistration> for CodeTemplateRegistration {
    type Error = String;

    fn try_from(value: grpc::TemplateRegistration) -> Result<Self, Self::Error> {
        Ok(Self {
            author_public_key: CompressedPublicKey::from_canonical_bytes(&value.author_public_key)
                .map_err(|e| e.to_string())?,
            author_signature: value
                .author_signature
                .map(CompressedSignature::try_from)
                .ok_or("author_signature not provided")??,
            template_name: MaxSizeString::try_from(value.template_name).map_err(|e| e.to_string())?,
            template_version: value
                .template_version
                .try_into()
                .map_err(|_| "Invalid template version")?,
            template_type: value
                .template_type
                .map(TryFrom::try_from)
                .ok_or("Template type not provided")??,
            build_info: value
                .build_info
                .map(TryFrom::try_from)
                .ok_or("Build info not provided")??,
            binary_sha: value.binary_sha.try_into().map_err(|_| "Invalid commit sha")?,
            binary_url: MaxSizeString::try_from(value.binary_url).map_err(|e| e.to_string())?,
        })
    }
}

impl From<&CodeTemplateRegistration> for grpc::TemplateRegistration {
    fn from(value: &CodeTemplateRegistration) -> Self {
        Self {
            author_public_key: value.author_public_key.to_vec(),
            author_signature: Some(value.author_signature().into()),
            template_name: value.template_name.to_string(),
            template_version: u32::from(value.template_version),
            template_type: Some(value.template_type.into()),
            build_info: Some(value.build_info().into()),
            binary_sha: value.binary_sha.to_vec(),
            binary_url: value.binary_url.to_string(),
        }
    }
}

// -------------------------------- ConfidentialOutputData -------------------------------- //
impl TryFrom<grpc::ConfidentialOutputData> for ConfidentialOutputData {
    type Error = String;

    fn try_from(value: grpc::ConfidentialOutputData) -> Result<Self, Self::Error> {
        Ok(ConfidentialOutputData {
            claim_public_key: CompressedPublicKey::from_canonical_bytes(&value.claim_public_key)
                .map_err(|e| e.to_string())?,
        })
    }
}

impl From<&ConfidentialOutputData> for grpc::ConfidentialOutputData {
    fn from(value: &ConfidentialOutputData) -> Self {
        Self {
            claim_public_key: value.claim_public_key.to_vec(),
        }
    }
}

// -------------------------------- TemplateType -------------------------------- //
impl TryFrom<grpc::TemplateType> for TemplateType {
    type Error = String;

    fn try_from(value: grpc::TemplateType) -> Result<Self, Self::Error> {
        let template_type = value.template_type.ok_or("Template type not provided")?;
        match template_type {
            grpc::template_type::TemplateType::Wasm(wasm) => Ok(TemplateType::Wasm {
                abi_version: wasm.abi_version.try_into().map_err(|_| "abi_version overflowed")?,
            }),
            grpc::template_type::TemplateType::Flow(_flow) => Ok(TemplateType::Flow {}),
            grpc::template_type::TemplateType::Manifest(_manifest) => Ok(TemplateType::Manifest {}),
        }
    }
}

impl From<TemplateType> for grpc::TemplateType {
    fn from(value: TemplateType) -> Self {
        match value {
            TemplateType::Wasm { abi_version } => Self {
                template_type: Some(grpc::template_type::TemplateType::Wasm(grpc::WasmInfo {
                    abi_version: abi_version.into(),
                })),
            },
            TemplateType::Flow => Self {
                template_type: Some(grpc::template_type::TemplateType::Flow(grpc::FlowInfo {})),
            },
            TemplateType::Manifest => Self {
                template_type: Some(grpc::template_type::TemplateType::Manifest(grpc::ManifestInfo {})),
            },
        }
    }
}

// -------------------------------- BuildInfo -------------------------------- //

impl TryFrom<grpc::BuildInfo> for BuildInfo {
    type Error = String;

    fn try_from(value: grpc::BuildInfo) -> Result<Self, Self::Error> {
        Ok(Self {
            repo_url: value.repo_url.try_into().map_err(|_| "Invalid repo url")?,
            commit_hash: value.commit_hash.try_into().map_err(|_| "Invalid commit hash")?,
        })
    }
}

impl From<&BuildInfo> for grpc::BuildInfo {
    fn from(value: &BuildInfo) -> Self {
        Self {
            repo_url: value.repo_url.as_str().to_string(),
            commit_hash: value.commit_hash.as_bytes().to_vec(),
        }
    }
}

#[cfg(test)]
mod test {
    use tari_common_types::{epoch::VnEpoch, types::PrivateKey};
    use tari_crypto::keys::SecretKey;

    use super::*;

    #[test]
    fn a_validator_node_registration_round_trips() {
        let sk = PrivateKey::random(&mut rand::rng());
        let claim = CompressedPublicKey::from_secret_key(&sk);
        let registration = ValidatorNodeRegistration::signed(&sk, 0x10, None, claim, VnEpoch(3), VnEpoch(9));
        let encoded = grpc::ValidatorNodeRegistration::from(&registration);
        assert_eq!(encoded.min_epoch, 3);
        assert_eq!(ValidatorNodeRegistration::try_from(encoded).unwrap(), registration);
    }
}
