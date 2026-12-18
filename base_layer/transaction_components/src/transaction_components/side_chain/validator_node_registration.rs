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
use digest::consts::U32;
use primitive_types::U256;
use serde::{Deserialize, Serialize};
use tari_common_types::{
    epoch::VnEpoch,
    types::{CompressedPublicKey, CompressedSignature, FixedHash, PrivateKey},
};
use tari_hashing::TransactionHashDomain;
use tari_utilities::ByteArray;

use crate::{consensus::DomainSeparatedConsensusHasher, transaction_components::ValidatorNodeSignature};

#[derive(Default, Debug, Clone, PartialEq, Eq, Deserialize, Serialize, BorshSerialize, BorshDeserialize)]
pub struct ValidatorNodeRegistration {
    signature: ValidatorNodeSignature,
    claim_public_key: CompressedPublicKey,
    /// The maximum epoch for which this registration is valid.
    max_epoch: VnEpoch,
    /// The first epoch for which this registration is valid. The default (epoch 0) only applies to serde formats that
    /// carry field names, such as the wallet's features JSON, where an output stored before this field existed is
    /// already mined and its signature is never checked again. Bincode and borsh are strict: a node or wallet holding
    /// registration outputs stored by an older version (igor, localnet) must resync.
    #[serde(default)]
    min_epoch: VnEpoch,
}

impl ValidatorNodeRegistration {
    pub fn new(
        signature: ValidatorNodeSignature,
        claim_public_key: CompressedPublicKey,
        min_epoch: VnEpoch,
        max_epoch: VnEpoch,
    ) -> Self {
        Self {
            signature,
            claim_public_key,
            max_epoch,
            min_epoch,
        }
    }

    pub fn signed(
        secret_key: &PrivateKey,
        network: u8,
        sidechain_pk: Option<&CompressedPublicKey>,
        claim_public_key: CompressedPublicKey,
        min_epoch: VnEpoch,
        max_epoch: VnEpoch,
    ) -> Self {
        Self {
            signature: ValidatorNodeSignature::sign_for_registration(
                secret_key,
                network,
                sidechain_pk,
                &claim_public_key,
                min_epoch,
                max_epoch,
            ),
            claim_public_key,
            max_epoch,
            min_epoch,
        }
    }

    /// Returns true if the signature is valid for the given network byte and sidechain public key.
    pub fn is_valid_signature_for(&self, network: u8, sidechain_pk: Option<&CompressedPublicKey>) -> bool {
        self.signature.is_valid_registration_signature_for(
            network,
            sidechain_pk,
            &self.claim_public_key,
            self.min_epoch,
            self.max_epoch,
        )
    }

    pub fn derive_shard_key(
        &self,
        prev_shard_key: Option<[u8; 32]>,
        epoch: VnEpoch,
        interval: VnEpoch,
        block_hash: &FixedHash,
    ) -> [u8; 32] {
        match prev_shard_key {
            Some(prev) => {
                if does_require_new_shard_key(self.public_key(), epoch, interval) {
                    generate_shard_key(self.public_key(), block_hash)
                } else {
                    prev
                }
            },
            None => generate_shard_key(self.public_key(), block_hash),
        }
    }

    pub fn public_key(&self) -> &CompressedPublicKey {
        self.signature.public_key()
    }

    pub fn claim_public_key(&self) -> &CompressedPublicKey {
        &self.claim_public_key
    }

    pub fn signature(&self) -> &CompressedSignature {
        self.signature.signature()
    }

    pub fn max_epoch(&self) -> VnEpoch {
        self.max_epoch
    }

    pub fn min_epoch(&self) -> VnEpoch {
        self.min_epoch
    }

    pub fn sidechain_id_message(&self) -> &[u8] {
        self.public_key().as_bytes()
    }
}

fn does_require_new_shard_key(public_key: &CompressedPublicKey, epoch: VnEpoch, interval: VnEpoch) -> bool {
    let pk = U256::from_big_endian(public_key.as_bytes());
    let epoch = U256::from(epoch.as_u64());
    let interval = U256::from(interval.as_u64());
    // A zero interval would be a misconfigured consensus constant.
    pk.checked_add(epoch)
        .and_then(|v| v.checked_rem(interval))
        .is_some_and(|v| v == U256::zero())
}

fn generate_shard_key(public_key: &CompressedPublicKey, entropy: &[u8; 32]) -> [u8; 32] {
    DomainSeparatedConsensusHasher::<TransactionHashDomain, Blake2b<U32>>::new("validator_node_shard_key")
        .chain(public_key)
        .chain(entropy)
        .finalize()
        .into()
}

#[cfg(test)]
mod test {
    use tari_common_types::types::PrivateKey;
    use tari_crypto::keys::SecretKey;

    use super::*;
    use crate::test_helpers::new_public_key;

    const NETWORK: u8 = 0x10;

    fn create_instance() -> ValidatorNodeRegistration {
        let sk = PrivateKey::random(&mut rand::rng());
        let claim_public_key = CompressedPublicKey::from_secret_key(&sk);
        let epoch = VnEpoch(1);

        ValidatorNodeRegistration::signed(&sk, NETWORK, None, claim_public_key, VnEpoch(0), epoch)
    }

    mod is_valid_signature_for {
        use super::*;

        #[test]
        fn it_returns_true_for_valid_signature() {
            let reg = create_instance();
            assert!(reg.is_valid_signature_for(NETWORK, None));
        }

        #[test]
        fn it_returns_false_for_invalid_challenge() {
            let sk = PrivateKey::random(&mut rand::rng());
            let claim_public_key = CompressedPublicKey::from_secret_key(&sk);

            let reg = ValidatorNodeRegistration::new(
                ValidatorNodeSignature::sign_for_registration(
                    &sk,
                    NETWORK,
                    None,
                    &claim_public_key,
                    VnEpoch(0),
                    VnEpoch(2),
                ),
                claim_public_key,
                VnEpoch(0),
                VnEpoch(1),
            );
            assert!(!reg.is_valid_signature_for(NETWORK, None));
        }

        #[test]
        fn it_returns_false_for_invalid_signature() {
            let mut reg = create_instance();
            reg = ValidatorNodeRegistration::new(
                ValidatorNodeSignature::new(reg.public_key().clone(), CompressedSignature::default()),
                Default::default(),
                reg.min_epoch,
                reg.max_epoch,
            );
            assert!(!reg.is_valid_signature_for(NETWORK, None));
        }
    }

    #[test]
    fn changing_the_min_epoch_after_signing_invalidates_the_signature() {
        let sk = PrivateKey::random(&mut rand::rng());
        let claim_public_key = CompressedPublicKey::from_secret_key(&sk);
        let reg = ValidatorNodeRegistration::signed(&sk, NETWORK, None, claim_public_key, VnEpoch(3), VnEpoch(9));
        assert!(reg.is_valid_signature_for(NETWORK, None));
        let moved = ValidatorNodeRegistration {
            min_epoch: VnEpoch(2),
            ..reg
        };
        assert!(!moved.is_valid_signature_for(NETWORK, None));
    }

    #[test]
    fn the_min_epoch_is_encoded_after_the_max_epoch() {
        let sk = PrivateKey::random(&mut rand::rng());
        let claim_public_key = CompressedPublicKey::from_secret_key(&sk);
        let reg = ValidatorNodeRegistration::signed(&sk, NETWORK, None, claim_public_key, VnEpoch(3), VnEpoch(9));
        let bytes = borsh::to_vec(&reg).unwrap();
        let mut tail = 9u64.to_le_bytes().to_vec();
        tail.extend_from_slice(&3u64.to_le_bytes());
        assert!(bytes.ends_with(&tail));
        assert_eq!(ValidatorNodeRegistration::try_from_slice(&bytes).unwrap(), reg);
    }

    #[test]
    fn json_without_a_min_epoch_decodes_with_epoch_zero() {
        let sk = PrivateKey::random(&mut rand::rng());
        let claim_public_key = CompressedPublicKey::from_secret_key(&sk);
        let reg = ValidatorNodeRegistration::signed(&sk, NETWORK, None, claim_public_key, VnEpoch(0), VnEpoch(9));
        let mut json = serde_json::to_value(&reg).unwrap();
        json.as_object_mut().unwrap().remove("min_epoch").unwrap();
        assert_eq!(serde_json::from_value::<ValidatorNodeRegistration>(json).unwrap(), reg);
    }

    mod does_require_new_shard_key {
        use super::*;

        #[test]
        fn it_returns_true_a_set_number_of_times_over_a_range_of_epochs() {
            const INTERVAL: VnEpoch = VnEpoch(100);
            const NUM_EPOCHS: u64 = 1000;
            let pk = new_public_key();
            let count = (0u64..NUM_EPOCHS)
                .filter(|e| does_require_new_shard_key(&pk, VnEpoch(*e), INTERVAL))
                .count() as u64;

            assert_eq!(count, NUM_EPOCHS / INTERVAL.as_u64());
        }
    }
}
