// Copyright 2020. The Tari Project
// Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
// following conditions are met:
// 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
// disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
// following disclaimer in the documentation and/or other materials provided with the distribution.
// 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
// products derived from this software without specific prior written permission.
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
// INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

mod error;
mod op_codes;
mod script;
mod script_context;
mod serde;
mod stack;

pub use error::ScriptError;
pub use op_codes::{
    HashValue,
    Message,
    Opcode,
    OpcodeVersion,
    ScalarValue,
    slice_to_boxed_hash,
    slice_to_boxed_message,
    slice_to_hash,
};
pub use script::{MAX_MULTISIG_LIMIT, MAX_SCRIPT_BYTES, MAX_SCRIPT_OPCODES, ScriptOpcodes, TariScript};
pub use script_context::ScriptContext;
pub use stack::{ExecutionStack, MAX_STACK_SIZE, StackItem};
use tari_crypto::{
    compressed_key::CompressedKey,
    hash_domain,
    ristretto::{RistrettoPublicKey, RistrettoSecretKey},
    signatures::{CompressedSchnorrSignature, SchnorrSignature},
};

hash_domain!(CheckSigHashDomain, "com.tari.script.check_sig", 1);

/// The type used for `CheckSig`, `CheckMultiSig`, and related opcodes' signatures
pub type CheckSigSchnorrSignature = SchnorrSignature<RistrettoPublicKey, RistrettoSecretKey, CheckSigHashDomain>;
pub type CompressedCheckSigSchnorrSignature =
    CompressedSchnorrSignature<RistrettoPublicKey, RistrettoSecretKey, CheckSigHashDomain>;

/// The standard payment script to be used for one-sided payment to public addresses
pub fn push_pubkey_script(destination_public_key: &CompressedKey<RistrettoPublicKey>) -> TariScript {
    script!(PushPubKey(Box::new(destination_public_key.clone()))).expect("single opcode will not fail")
}

/// The hash time locked contract script a wallet sends: `claim_key` can spend it with the SHA-256 pre-image of `hash`,
/// and `refund_key` can from `timeout_height` on.
pub fn htlc_script(
    hash: HashValue,
    claim_key: &CompressedKey<RistrettoPublicKey>,
    timeout_height: u64,
    refund_key: &CompressedKey<RistrettoPublicKey>,
) -> TariScript {
    script!(
        HashSha256 PushHash(Box::new(hash)) Equal IfThen
            PushPubKey(Box::new(claim_key.clone()))
        Else
            CheckHeightVerify(timeout_height) PushPubKey(Box::new(refund_key.clone()))
        EndIf
    )
    .expect("a fixed script will not fail")
}

/// The parts of a script built by [`htlc_script`] (hash, claim key, timeout height, refund key), or `None` for any
/// other script.
#[allow(clippy::type_complexity)]
pub fn htlc_script_parts(
    script: &TariScript,
) -> Option<(
    &HashValue,
    &CompressedKey<RistrettoPublicKey>,
    u64,
    &CompressedKey<RistrettoPublicKey>,
)> {
    match script.as_slice() {
        [
            Opcode::HashSha256,
            Opcode::PushHash(hash),
            Opcode::Equal,
            Opcode::IfThen,
            Opcode::PushPubKey(claim_key),
            Opcode::Else,
            Opcode::CheckHeightVerify(timeout_height),
            Opcode::PushPubKey(refund_key),
            Opcode::EndIf,
        ] => Some((hash, claim_key, *timeout_height, refund_key)),
        _ => None,
    }
}

#[cfg(test)]
mod test {
    use tari_crypto::keys::PublicKey;

    use super::*;

    #[test]
    fn htlc_script_parts_round_trip() {
        let key = |k: u8| {
            CompressedKey::new_from_pk(RistrettoPublicKey::from_secret_key(&RistrettoSecretKey::from(
                u64::from(k),
            )))
        };
        let script = htlc_script([7u8; 32], &key(1), 720, &key(2));
        assert_eq!(htlc_script_parts(&script), Some((&[7u8; 32], &key(1), 720, &key(2))));
        assert_eq!(htlc_script_parts(&push_pubkey_script(&key(1))), None);
    }
}
