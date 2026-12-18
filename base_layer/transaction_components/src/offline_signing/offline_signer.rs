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
use std::time::Duration;

use blake2::{Blake2b, Digest};
use digest::consts::U64;
use log::{info, warn};
use semver::Version;
use tari_common::configuration::Network;
use tari_common_types::{
    tari_address::TariAddress,
    transaction::TxId,
    types::{CompressedPublicKey, FixedHash},
};
use tari_crypto::hashing::DomainSeparatedHasher;
use tari_hashing::OfflineSigningPayloadHashDomain;
use tari_script::{ExecutionStack, Opcode};
use tari_utilities::ByteArray;

use crate::{
    MicroMinotari,
    TransactionBuilder,
    TransactionBuilderError,
    consensus::ConsensusConstants,
    key_manager::{TariKeyId, TransactionKeyManagerInterface},
    offline_signing::{
        ConfirmedPayload,
        OfflinePayload,
        models::{
            OneSidedMultisigTransactionInfo,
            OneSidedTransactionInfo,
            PayloadIntegritySignature,
            PaymentRecipient,
            PrepareDepositMultisigTransactionResult,
            PrepareOneSidedTransactionForSigningResult,
            PrepareWithdrawMultisigTransactionResult,
            SignedOneSidedDepositMultisigTransactionResult,
            SignedOneSidedTransactionResult,
            SignedOneSidedWithdrawMultisigTransactionResult,
            SignedResultKind,
            SignedTransaction,
            SignedTransactionResult,
            SigningReceipt,
            borsh_canonical_multisig,
            borsh_canonical_one_sided,
            borsh_canonical_signed,
            get_latest_version,
            has_payload_auth_fields,
            has_result_signature,
        },
        one_sided_signer::{
            build_and_sign_transaction,
            sign_multisig_transaction,
            sign_multisig_withdraw_transaction,
            validate_multisig_threshold,
        },
        payload_summary::{LOG_TARGET, PayloadKind, format_unix_time},
    },
    transaction_components::{MemoField, OutputFeatures, TransactionError, WalletOutput},
};

// ---------------------------------------------------------------------------
// Payload integrity helpers
// ---------------------------------------------------------------------------

/// How long a prepared payload can be signed for when the caller does not say.
pub const DEFAULT_PAYLOAD_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// The longest a prepared payload can be signed for. The signer also refuses a payload that claims to stay valid for
/// longer than this, so an abandoned payload cannot be kept signable indefinitely.
pub const MAX_PAYLOAD_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How far the signer's clock may be behind the preparing wallet's before a payload at [`MAX_PAYLOAD_LIFETIME`] is
/// refused as lasting too long. Expiry itself is checked exactly.
pub const MAX_CLOCK_SKEW: Duration = Duration::from_secs(60 * 60);

/// Which payload signatures the offline signer accepts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PayloadKeyPolicy {
    /// A payload signed with the view key, or with a payload key of any index.
    #[default]
    AcceptViewKey,
    /// Only a version 6 payload signed with a payload key whose index is listed. The view key is shared with
    /// view-only wallets and auditors, so a view-key signature does not show who prepared the payload.
    RequirePayloadKey { accepted_indices: Vec<u64> },
}

/// The signer's clock, in unix seconds.
pub(crate) fn unix_now() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap_or(0)
}

/// Computes the 64-byte challenge used to sign or verify an offline-signing
/// payload.  The challenge is a domain-separated Blake2b-512 hash that binds
/// the nonce public key R, the signing public key P, and the canonical Borsh bytes
/// of the transaction data: `H_domain(R || P || canonical_borsh_bytes)`.
///
/// Binding R and P into the challenge prevents key-substitution attacks and
/// ensures the signature cannot be replayed under a different nonce or key.
///
/// Both keys are taken as typed `&CompressedPublicKey` so the caller cannot
/// accidentally pass an arbitrary byte slice in place of a public key.
fn payload_challenge(nonce_pub: &CompressedPublicKey, signing_pub: &CompressedPublicKey, canonical: &[u8]) -> [u8; 64] {
    let hash = DomainSeparatedHasher::<Blake2b<U64>, OfflineSigningPayloadHashDomain>::new()
        .chain_update(nonce_pub.as_bytes())
        .chain_update(signing_pub.as_bytes())
        .chain_update(canonical)
        .finalize();
    let mut challenge = [0u8; 64];
    challenge.copy_from_slice(hash.as_ref());
    challenge
}

/// Signs the canonical bytes of a `Prepare*` payload or of a signed result with `signing_key_id`: the view key or a
/// payload key.
///
/// The challenge binds the nonce public key R and the signing public key P so that neither
/// can be substituted after signing.
pub(crate) fn sign_payload<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    signing_key_id: &TariKeyId,
    canonical: &[u8],
) -> Result<PayloadIntegritySignature, TransactionBuilderError> {
    let signing_pub = key_manager.get_public_key_at_key_id(signing_key_id)?;
    let nonce_key = key_manager.get_random_key(None, None)?;
    let challenge = payload_challenge(&nonce_key.pub_key, &signing_pub, canonical);
    let signature = key_manager.sign_with_nonce_and_challenge(signing_key_id, &nonce_key.key_id, &challenge)?;
    Ok(PayloadIntegritySignature { signature })
}

/// Signs a new payload with the wallet's imported payload key, or with the view key when it has none. `canonical`
/// builds the payload's canonical bytes from its `payload_key_id` and `expires_at`, which this returns with the
/// signature.
fn authenticate_payload<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    lifetime: Option<Duration>,
    canonical: impl FnOnce(Option<&TariKeyId>, u64) -> Result<Vec<u8>, TransactionError>,
) -> Result<(Option<TariKeyId>, u64, PayloadIntegritySignature), TransactionBuilderError> {
    let payload_key_id = key_manager
        .get_payload_auth_key()
        .map(|index| TariKeyId::PayloadAuth { index });
    let lifetime = lifetime.unwrap_or(DEFAULT_PAYLOAD_LIFETIME);
    if lifetime > MAX_PAYLOAD_LIFETIME {
        return Err(TransactionBuilderError::Other(format!(
            "A payload lifetime of more than {} hours is not allowed",
            MAX_PAYLOAD_LIFETIME.as_secs() / 3600
        )));
    }
    let expires_at = unix_now().saturating_add(lifetime.as_secs());
    let canonical = canonical(payload_key_id.as_ref(), expires_at)
        .map_err(|e| TransactionBuilderError::Other(format!("Failed to compute canonical bytes: {e}")))?;
    let signing_key_id = payload_key_id.clone().unwrap_or(TariKeyId::ViewKey);
    let payload_signature = sign_payload(key_manager, &signing_key_id, &canonical)?;
    Ok((payload_key_id, expires_at, payload_signature))
}

/// Refuses a payload once `now` is past its `expires_at`, or when `expires_at` is further off than
/// [`MAX_PAYLOAD_LIFETIME`]. `expires_at` is `None` for a version 5 payload (no expiry).
pub(crate) fn check_payload_expiry(expires_at: Option<u64>, now: u64) -> Result<(), TransactionBuilderError> {
    let Some(expires_at) = expires_at else {
        return Ok(());
    };
    if now > expires_at {
        return Err(TransactionBuilderError::Other(format!(
            "Payload refused: it expired at {}. Prepare it again.",
            format_unix_time(expires_at)
        )));
    }
    let latest = MAX_PAYLOAD_LIFETIME.saturating_add(MAX_CLOCK_SKEW).as_secs();
    if expires_at > now.saturating_add(latest) {
        return Err(TransactionBuilderError::Other(format!(
            "Payload refused: it expires at {}, more than {} hours from now (the {}-hour maximum plus {} hour of \
             clock skew), which no wallet sets.",
            format_unix_time(expires_at),
            latest / 3600,
            MAX_PAYLOAD_LIFETIME.as_secs() / 3600,
            MAX_CLOCK_SKEW.as_secs() / 3600
        )));
    }
    Ok(())
}

/// Refuses a payload whose signing key `policy` does not accept, before any key is derived. Error messages name the
/// reason and never key material.
fn check_payload_key_policy(
    policy: &PayloadKeyPolicy,
    version: &Version,
    payload_key_id: Option<&TariKeyId>,
) -> Result<(), TransactionBuilderError> {
    let PayloadKeyPolicy::RequirePayloadKey { accepted_indices } = policy else {
        return Ok(());
    };
    let refuse = |reason: String| {
        Err(TransactionBuilderError::Other(format!(
            "Payload refused: {reason}. This signer requires a payload key."
        )))
    };
    if !has_payload_auth_fields(version) {
        return refuse(format!(
            "it is a version {version} payload, which can only be signed with the view key"
        ));
    }
    let Some(TariKeyId::PayloadAuth { index }) = payload_key_id else {
        return refuse("it was signed with the view key (shared key)".to_string());
    };
    if accepted_indices.is_empty() {
        return refuse("no payload key index is accepted (the accept-list is empty), so every payload is".to_string());
    }
    if !accepted_indices.contains(index) {
        return refuse(format!("payload key #{index} is not an accepted index"));
    }
    Ok(())
}

/// Checks a `Prepare*` result's expiry, signing key and [`PayloadIntegritySignature`] against the signer's own
/// clock and keys. Call it before presenting the payload's summary, so the summary only ever shows a payload the
/// signer would sign, signed with the key it names; the `sign_locked_*` functions check again. A refusal is logged.
pub fn verify_offline_payload<KM: TransactionKeyManagerInterface, P: OfflinePayload>(
    key_manager: &KM,
    policy: &PayloadKeyPolicy,
    payload: &P,
) -> Result<(), TransactionBuilderError> {
    let result = verify_payload(key_manager, policy, payload, unix_now());
    if let Err(e) = &result {
        warn!(
            target: LOG_TARGET,
            "Offline payload {} ({}) refused before review: {e}",
            payload.tx_id(),
            payload_log_context(payload, policy)
        );
    }
    result
}

/// Verifies a `Prepare*` result's expiry, signing key and [`PayloadIntegritySignature`], at time `now`, then refuses a
/// payload-specified output whose minimum value promise exceeds its amount.
///
/// The nonce public key R is recovered from the embedded signature. The signing public key P is derived by the
/// offline signer itself: its view key when `payload_key_id` is `None`, otherwise the payload key it derives from its
/// spend key at the claimed index, so no key is taken from the payload. The challenge is reconstructed as
/// `H_domain(R || P || canonical)` and the Schnorr verification is performed.
///
/// # Security
///
/// A view-key signature can be forged by anyone holding the view key, so passing this check under
/// [`PayloadKeyPolicy::AcceptViewKey`] means "the payload was not mangled by someone without view access", **not**
/// "the payload is what the wallet owner asked for". The `sign_locked_*` functions therefore only accept a
/// [`crate::offline_signing::ConfirmedPayload`], which can only be obtained by presenting a
/// [`crate::offline_signing::PayloadSummary`] of the payload and confirming it.  See the docs on
/// [`PayloadIntegritySignature`] for the full rationale.
pub(crate) fn verify_payload<KM: TransactionKeyManagerInterface, P: OfflinePayload>(
    key_manager: &KM,
    policy: &PayloadKeyPolicy,
    payload: &P,
    now: u64,
) -> Result<(), TransactionBuilderError> {
    let version = payload.get_version();
    let payload_key_id = payload.payload_key_id();
    check_payload_expiry(has_payload_auth_fields(version).then_some(payload.expires_at()), now)?;
    check_payload_key_policy(policy, version, payload_key_id)?;
    let signing_pub = match payload_key_id {
        None => key_manager.get_view_key().pub_key,
        // Derived from the spend key only: an imported key says nothing about who prepared the payload
        Some(TariKeyId::PayloadAuth { index }) => key_manager.derive_payload_auth_public_key(*index)?,
        Some(_) => {
            return Err(TransactionBuilderError::Other(
                "Payload refused: payload_key_id is not a payload key".to_string(),
            ));
        },
    };
    let canonical = payload
        .canonical_bytes()
        .map_err(|e| TransactionBuilderError::Other(format!("Failed to compute canonical bytes: {e}")))?;
    if !signature_is_valid(&signing_pub, payload.payload_signature(), &canonical)? {
        return Err(TransactionBuilderError::Other(
            "Offline payload integrity check failed: payload signature is invalid. The payload was tampered with in \
             transit, is corrupt, or was signed with a different key than it claims."
                .to_string(),
        ));
    }
    // The range proof of such an output cannot verify, so the transaction could never be valid
    if let Some(i) = payload
        .payload_outputs()
        .iter()
        .position(|o| o.minimum_value_promise() > o.value())
    {
        return Err(TransactionBuilderError::Other(format!(
            "Payload refused: output [{}] has a minimum value promise above its amount",
            i.saturating_add(1)
        )));
    }
    Ok(())
}

/// Whether `signature` is `signing_pub`'s signature over `canonical`.
fn signature_is_valid(
    signing_pub: &CompressedPublicKey,
    signature: &PayloadIntegritySignature,
    canonical: &[u8],
) -> Result<bool, TransactionBuilderError> {
    // R is the nonce public key embedded in the signature.
    let nonce_pub = signature.signature.get_compressed_public_nonce();
    let challenge = payload_challenge(nonce_pub, signing_pub, canonical);
    let pub_key = signing_pub
        .to_public_key()
        .map_err(|e| TransactionBuilderError::Other(format!("Invalid signing public key: {e}")))?;
    let sig = signature
        .signature
        .to_schnorr_signature()
        .map_err(|e| TransactionBuilderError::Other(format!("Invalid signature in payload: {e}")))?;
    Ok(sig.verify_raw_uniform(&pub_key, &challenge[..]))
}

// ---------------------------------------------------------------------------
// Signed results (signed by the offline signer, verified by the online wallet)
// ---------------------------------------------------------------------------

/// The bytes a signed result's `payload_signature` covers.
fn signed_result_canonical<P: OfflinePayload>(
    kind: SignedResultKind,
    request: &P,
    signed: &SignedTransaction,
    receipt: Option<&SigningReceipt>,
) -> Result<Vec<u8>, TransactionBuilderError> {
    request
        .canonical_bytes()
        .and_then(|request_canonical| {
            borsh_canonical_signed(
                kind,
                request.get_version(),
                &request_canonical,
                request.payload_signature(),
                signed,
                receipt,
            )
        })
        .map_err(|e| TransactionBuilderError::Other(format!("Failed to compute canonical bytes: {e}")))
}

/// Signs the result for `request` with the key that signed the request: the payload key it names, otherwise the view
/// key. A request older than version 7 gets no signature, as a wallet of that version does not read one.
fn sign_result<KM: TransactionKeyManagerInterface, P: OfflinePayload>(
    key_manager: &KM,
    kind: SignedResultKind,
    request: &P,
    signed: &SignedTransaction,
    receipt: &SigningReceipt,
) -> Result<Option<PayloadIntegritySignature>, TransactionBuilderError> {
    if !has_result_signature(request.get_version()) {
        return Ok(None);
    }
    let canonical = signed_result_canonical(kind, request, signed, Some(receipt))?;
    let signing_key_id = request.payload_key_id().cloned().unwrap_or(TariKeyId::ViewKey);
    sign_payload(key_manager, &signing_key_id, &canonical).map(Some)
}

fn result_refused(reason: &str) -> TransactionBuilderError {
    TransactionBuilderError::Other(format!("Signed transaction integrity check failed: {reason}"))
}

/// What to do about a result whose request this wallet can no longer check or use.
const PREPARE_AGAIN: &str =
    "Prepare the payload again, and cancel the pending transaction of this one to release its inputs.";

/// The parts of a signed result that are checked, whichever of the three kinds it is.
struct ResultParts<'a, P> {
    kinds: &'a [SignedResultKind],
    version: &'a Version,
    request: &'a P,
    info: &'a OneSidedTransactionInfo,
    signed: &'a SignedTransaction,
    receipt: Option<&'a SigningReceipt>,
    signature: Option<&'a PayloadIntegritySignature>,
}

/// Checks a signed result before the online wallet records or broadcasts anything from it.
///
/// - The request inside the result must carry a valid payload signature by a key this wallet holds. A view-only wallet
///   with an imported payload key only accepts that key, as it signs every payload it prepares with it. A wallet that
///   holds the spend key derives every payload key and accepts a request under any of them.
/// - The result must have the version of its request. Whether the result itself must be signed is then read from the
///   request's version, which the request's signature covers, and not from the result: a version 7 request is only
///   answered by a signed result. A version 5 or 6 request is answered by a signer that does not sign its result.
/// - The result's signature must be by the key that signed the request.
/// - The signed transaction must spend the request's inputs and no others, and name one distinct sent output per
///   recipient.
/// - The outputs the wallet is about to record must be outputs of the signed transaction, and the change output must
///   match its own contents: see [`check_recorded_outputs`].
///
/// This function sees keys, not the wallet's records, and writes nothing. The caller must still check what only its
/// database can tell: that no transaction id the result names (`signed_transaction.tx_id`, which no check here binds
/// for an unsigned result) is already in use, and that the inputs are locked for the request or can be locked again.
///
/// The request's expiry is not checked here. It limits when the signer may sign, and the signer enforces it. A result
/// that was signed in time is still accepted after `expires_at` while its inputs are locked for the request; the
/// caller only refuses an expired request when it would have to lock the inputs again.
///
/// # Security
///
/// The signature shows that nobody without the signing key changed the result in transit. It does not show who
/// produced it: a view-key signature can be made by every holder of the view key, and a payload-key signature by the
/// online wallet itself. An unsigned result (version 5 or 6) is only tied to its request by the checks on the inputs
/// and the recorded outputs. Its transaction id, its receipt, the change output's memo and the `outputs` list are not
/// covered, the change output can be left out together with its hash, and which output is recorded as sent can be
/// changed. In no version is the signed transaction itself validated here: a result whose kernel signature or offset
/// was changed passes, is recorded, and is only rejected by the base node. See `A-SIGNER-02`.
pub fn verify_signed_result<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    result: &SignedTransactionResult,
) -> Result<(), TransactionBuilderError> {
    match result {
        SignedTransactionResult::OneSided(result) => verify_result(key_manager, &ResultParts {
            // A multisig withdraw is read back as the same type
            kinds: &[SignedResultKind::OneSided, SignedResultKind::WithdrawMultisig],
            version: &result.version,
            request: &result.request,
            info: &result.request.info,
            signed: &result.signed_transaction,
            receipt: result.receipt.as_ref(),
            signature: result.payload_signature.as_ref(),
        }),
        SignedTransactionResult::DepositMultisig(result) => verify_result(key_manager, &ResultParts {
            kinds: &[SignedResultKind::DepositMultisig],
            version: &result.version,
            request: &result.request,
            info: &result.request.info.base,
            signed: &result.signed_transaction,
            receipt: result.receipt.as_ref(),
            signature: result.payload_signature.as_ref(),
        }),
    }
}

fn verify_result<KM: TransactionKeyManagerInterface, P: OfflinePayload>(
    key_manager: &KM,
    result: &ResultParts<'_, P>,
) -> Result<(), TransactionBuilderError> {
    let request = result.request;
    let request_version = request.get_version();
    if result.version != request_version {
        return Err(result_refused(&format!(
            "the result is version {}, but the request in it is version {request_version}",
            result.version
        )));
    }
    let signing_key_id = match (request.payload_key_id(), key_manager.get_payload_auth_key()) {
        (None, Some(index)) => {
            return Err(result_refused(&format!(
                "the request in it was signed with the view key, but this wallet signs with payload key #{index}. \
                 {PREPARE_AGAIN}"
            )));
        },
        (key_id, _) => key_id.cloned().unwrap_or(TariKeyId::ViewKey),
    };
    let signing_pub = key_manager.get_public_key_at_key_id(&signing_key_id).map_err(|e| {
        result_refused(&format!(
            "this wallet does not hold the key that signed the request ({e}). {PREPARE_AGAIN}"
        ))
    })?;
    let request_canonical = request
        .canonical_bytes()
        .map_err(|e| TransactionBuilderError::Other(format!("Failed to compute canonical bytes: {e}")))?;
    if !signature_is_valid(&signing_pub, request.payload_signature(), &request_canonical)? {
        return Err(result_refused(
            "the request in it is not one this wallet signed. It was changed after signing or belongs to another \
             wallet.",
        ));
    }

    if has_result_signature(request_version) {
        let Some(signature) = result.signature else {
            return Err(result_refused(&format!(
                "a version {request_version} result must be signed and this one is not"
            )));
        };
        let mut signed_by_request_key = false;
        for kind in result.kinds {
            let canonical = signed_result_canonical(*kind, request, result.signed, result.receipt)?;
            if signature_is_valid(&signing_pub, signature, &canonical)? {
                signed_by_request_key = true;
                break;
            }
        }
        if !signed_by_request_key {
            return Err(result_refused(
                "the result's signature is invalid. The file was changed after signing or is corrupt.",
            ));
        }
    }
    // Run for a signed result too: its signature can be made by every holder of the request's key
    check_spent_inputs(result.info, result.signed)?;
    check_recorded_outputs(key_manager, result.info, result.signed)
}

/// The signed transaction must spend exactly the inputs its request names, each of them once.
fn check_spent_inputs(
    info: &OneSidedTransactionInfo,
    signed: &SignedTransaction,
) -> Result<(), TransactionBuilderError> {
    let requested = info.inputs.iter().map(|input| input.output_hash()).collect::<Vec<_>>();
    let spent = signed
        .transaction
        .body
        .inputs()
        .iter()
        .map(|input| input.output_hash())
        .collect::<Vec<_>>();
    let distinct = |hashes: &[FixedHash]| {
        hashes
            .iter()
            .enumerate()
            .all(|(i, hash)| !hashes.iter().take(i).any(|earlier| earlier == hash))
    };
    let same = requested.len() == spent.len() &&
        distinct(&requested) &&
        distinct(&spent) &&
        requested.iter().all(|hash| spent.contains(hash));
    if requested.is_empty() || !same {
        return Err(result_refused(
            "the signed transaction does not spend the inputs of the request in it",
        ));
    }
    Ok(())
}

/// The outputs and hashes the wallet records from a signed result must belong to the transaction it broadcasts.
///
/// - The request names at least one recipient and the result one sent output for each, no two of them the same.
/// - No output is both sent and change, and every hash is an output of the signed transaction.
/// - A result that lists change hashes carries the change output.
/// - The change output is checked against its own contents, as `WalletOutput` reads its hash and commitment from the
///   file: the hash is recomputed from its fields (which covers its features, script, covenant and commitment) and must
///   be listed in `change_hashes`, the commitment must open to its value under its mask key id, and its script must be
///   a single `PushPubKey` of the key its script key id names.
/// - The change output's `script_lock_height` and `input_data` are stored with it but are not part of its hash. They
///   must be what the signer writes: `0` and an empty stack.
fn check_recorded_outputs<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    info: &OneSidedTransactionInfo,
    signed: &SignedTransaction,
) -> Result<(), TransactionBuilderError> {
    if info.recipients.is_empty() {
        return Err(result_refused("the request in it names no recipient"));
    }
    if signed.sent_hashes.len() != info.recipients.len() {
        return Err(result_refused(&format!(
            "it names {} sent output(s) for {} recipient(s)",
            signed.sent_hashes.len(),
            info.recipients.len()
        )));
    }
    if let Some((_, hash)) = signed
        .sent_hashes
        .iter()
        .enumerate()
        .find(|(i, hash)| signed.sent_hashes.iter().take(*i).any(|earlier| earlier == *hash))
    {
        return Err(result_refused(&format!(
            "output {hash} is listed as sent to more than one recipient"
        )));
    }
    if let Some(hash) = signed
        .sent_hashes
        .iter()
        .find(|hash| signed.change_hashes.contains(hash))
    {
        return Err(result_refused(&format!(
            "output {hash} is listed as both sent and change"
        )));
    }
    let hashes = signed
        .transaction
        .body
        .outputs()
        .iter()
        .map(|output| output.hash())
        .collect::<Vec<_>>();
    if let Some(hash) = signed
        .sent_hashes
        .iter()
        .chain(&signed.change_hashes)
        .find(|hash| !hashes.contains(hash))
    {
        return Err(result_refused(&format!(
            "output {hash} is not an output of the signed transaction"
        )));
    }
    let Some(change) = &signed.change_output else {
        if signed.change_hashes.is_empty() {
            return Ok(());
        }
        return Err(result_refused(
            "it lists change of the signed transaction but does not carry the change output",
        ));
    };
    let hash = change
        .to_transaction_output()
        .map_err(|e| result_refused(&format!("the change output is not valid ({e})")))?
        .hash();
    if hash != change.output_hash() {
        return Err(result_refused("the change output's hash does not match its contents"));
    }
    if !signed.change_hashes.contains(&hash) {
        return Err(result_refused(
            "the change output is not listed as change of the signed transaction",
        ));
    }
    if key_manager
        .verify_mask(
            change.commitment(),
            change.commitment_mask_key_id(),
            change.value().as_u64(),
        )
        .is_err()
    {
        return Err(result_refused(
            "the change output's commitment does not open to its value under its mask key",
        ));
    }
    let script_key = key_manager.get_public_key_at_key_id(change.script_key_id()).ok();
    let script_matches = match (change.script().as_slice(), &script_key) {
        ([Opcode::PushPubKey(key)], Some(script_key)) => **key == *script_key,
        _ => false,
    };
    if !script_matches {
        return Err(result_refused(
            "the change output's script does not pay to its script key",
        ));
    }
    if change.script_lock_height() != 0 || *change.input_data() != ExecutionStack::default() {
        return Err(result_refused(
            "the change output's script lock height or input data is not what the signer writes",
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Prepare functions (online view-wallet side)
// ---------------------------------------------------------------------------

pub fn prepare_one_sided_transaction_for_signing<TKeyManagerInterface: TransactionKeyManagerInterface>(
    key_manager: &TKeyManagerInterface,
    tx_id: TxId,
    tx_builder: TransactionBuilder<TKeyManagerInterface>,
    recipients: &[PaymentRecipient],
    payment_id: MemoField,
    sender_address: TariAddress,
    payload_lifetime: Option<Duration>,
) -> Result<PrepareOneSidedTransactionForSigningResult, TransactionBuilderError> {
    let fee = tx_builder.fee();
    let fee_per_gram = tx_builder.fee_per_gram().unwrap_or_default();
    let outputs = tx_builder
        .custom_outputs()
        .iter()
        .map(|output_pair| output_pair.output.clone())
        .collect::<Vec<WalletOutput>>();
    let inputs = tx_builder
        .inputs()
        .iter()
        .map(|output_pair| output_pair.output.clone())
        .collect::<Vec<WalletOutput>>();
    let info = OneSidedTransactionInfo {
        payment_id,
        recipients: recipients.to_vec(),
        inputs,
        outputs,
        fee,
        fee_per_gram,
        sender_address,
    };

    let version = get_latest_version();
    // The payload_signature field is excluded by construction (it covers only the data).
    let (payload_key_id, expires_at, payload_signature) =
        authenticate_payload(key_manager, payload_lifetime, |key_id, expires_at| {
            borsh_canonical_one_sided(&version, tx_id, &info, key_id, expires_at)
        })?;

    Ok(PrepareOneSidedTransactionForSigningResult {
        version,
        tx_id,
        info,
        payload_signature,
        payload_key_id,
        expires_at,
    })
}

pub fn prepare_deposit_multisig_transaction<TKeyManagerInterface: TransactionKeyManagerInterface>(
    key_manager: &TKeyManagerInterface,
    tx_id: TxId,
    tx_builder: TransactionBuilder<TKeyManagerInterface>,
    amount: MicroMinotari,
    payment_id: MemoField,
    output_features: OutputFeatures,
    party_number: u8,
    public_keys: Vec<CompressedPublicKey>,
    sender: TariAddress,
    recipient: TariAddress,
    payload_lifetime: Option<Duration>,
) -> Result<PrepareDepositMultisigTransactionResult, TransactionBuilderError> {
    validate_multisig_threshold(party_number, public_keys.len())?;
    // The offline signer derives the recipient output from the view key; refuse here, before the operator approves.
    if recipient.public_view_key().is_none() {
        return Err(TransactionError::BuilderError("Missing public view key".to_string()).into());
    }
    let fee = tx_builder.fee();
    let fee_per_gram = tx_builder.fee_per_gram().unwrap_or_default();
    let outputs = tx_builder
        .custom_outputs()
        .iter()
        .map(|output_pair| output_pair.output.clone())
        .collect::<Vec<WalletOutput>>();
    let inputs = tx_builder
        .inputs()
        .iter()
        .map(|output_pair| output_pair.output.clone())
        .collect::<Vec<WalletOutput>>();
    let base = OneSidedTransactionInfo {
        payment_id: payment_id.clone(),
        recipients: vec![PaymentRecipient {
            amount,
            output_features,
            address: recipient,
            payment_id,
        }],
        inputs,
        outputs,
        fee,
        fee_per_gram,
        sender_address: sender,
    };

    let info = OneSidedMultisigTransactionInfo {
        base,
        party_number,
        public_keys,
    };

    let version = get_latest_version();
    let (payload_key_id, expires_at, payload_signature) =
        authenticate_payload(key_manager, payload_lifetime, |key_id, expires_at| {
            borsh_canonical_multisig(&version, tx_id, &info, key_id, expires_at)
        })?;

    Ok(PrepareDepositMultisigTransactionResult {
        version,
        tx_id,
        info,
        payload_signature,
        payload_key_id,
        expires_at,
    })
}

pub fn prepare_withdraw_multisig_transaction<TKeyManagerInterface: TransactionKeyManagerInterface>(
    key_manager: &TKeyManagerInterface,
    tx_id: TxId,
    tx_builder: TransactionBuilder<TKeyManagerInterface>,
    amount: MicroMinotari,
    payment_id: MemoField,
    output_features: OutputFeatures,
    sender: TariAddress,
    recipient: TariAddress,
    payload_lifetime: Option<Duration>,
) -> Result<PrepareWithdrawMultisigTransactionResult, TransactionBuilderError> {
    // The offline signer derives the recipient output from the view key; refuse here, before the operator approves.
    if recipient.public_view_key().is_none() {
        return Err(TransactionError::BuilderError("Missing public view key".to_string()).into());
    }
    let fee = tx_builder.fee();
    let fee_per_gram = tx_builder.fee_per_gram().unwrap_or_default();
    let outputs = tx_builder
        .custom_outputs()
        .iter()
        .map(|output_pair| output_pair.output.clone())
        .collect::<Vec<WalletOutput>>();
    let inputs = tx_builder
        .inputs()
        .iter()
        .map(|output_pair| output_pair.output.clone())
        .collect::<Vec<WalletOutput>>();

    let info = OneSidedTransactionInfo {
        payment_id: payment_id.clone(),
        recipients: vec![PaymentRecipient {
            amount,
            output_features,
            address: recipient,
            payment_id,
        }],
        fee,
        fee_per_gram,
        inputs,
        outputs,
        sender_address: sender,
    };

    let version = get_latest_version();
    let (payload_key_id, expires_at, payload_signature) =
        authenticate_payload(key_manager, payload_lifetime, |key_id, expires_at| {
            borsh_canonical_one_sided(&version, tx_id, &info, key_id, expires_at)
        })?;

    Ok(PrepareWithdrawMultisigTransactionResult {
        version,
        tx_id,
        info,
        payload_signature,
        payload_key_id,
        expires_at,
    })
}

// ---------------------------------------------------------------------------
// Sign functions (offline signer side) — verify payload integrity first
// ---------------------------------------------------------------------------

/// What the signing log line says about a payload besides its id: the key it claims to be signed with, its expiry and
/// the policy. No key material.
fn payload_log_context<P: OfflinePayload>(request: &P, policy: &PayloadKeyPolicy) -> String {
    let signing_key = match request.payload_key_id() {
        Some(TariKeyId::PayloadAuth { index }) => format!("payload key #{index}"),
        _ => "view key".to_string(),
    };
    format!(
        "signed with {signing_key}, expires at {}, policy {policy:?}",
        request.expires_at()
    )
}

/// Records whether an offline payload was signed, after the integrity and key-id checks have run.
fn log_signing_outcome<T>(
    kind: PayloadKind,
    receipt: &SigningReceipt,
    context: &str,
    result: Result<T, TransactionBuilderError>,
) -> Result<T, TransactionBuilderError> {
    let SigningReceipt {
        tx_id,
        payload_hash,
        confirmation,
        ..
    } = receipt;
    match &result {
        Ok(_) => info!(
            target: LOG_TARGET,
            "Offline payload {tx_id} ({kind}, {context}) signed, payload hash {payload_hash}, confirmation {confirmation:?}"
        ),
        // The error can quote amounts or an address, and the caller reports it in full
        Err(_) => warn!(
            target: LOG_TARGET,
            "Offline payload {tx_id} ({kind}, {context}) not signed, payload hash {payload_hash}, confirmation {confirmation:?}"
        ),
    }
    result
}

pub fn sign_locked_transaction<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    consensus_constants: ConsensusConstants,
    network: Network,
    confirmed: ConfirmedPayload<PrepareOneSidedTransactionForSigningResult>,
    policy: &PayloadKeyPolicy,
) -> Result<SignedOneSidedTransactionResult, TransactionBuilderError> {
    let receipt = confirmed.receipt();
    let request = confirmed.into_payload();
    let context = payload_log_context(&request, policy);
    log_signing_outcome(
        PayloadKind::OneSided,
        &receipt,
        &context,
        verify_and_sign_one_sided(
            key_manager,
            consensus_constants,
            network,
            request,
            policy,
            receipt.clone(),
        ),
    )
}

fn verify_and_sign_one_sided<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    consensus_constants: ConsensusConstants,
    network: Network,
    request: PrepareOneSidedTransactionForSigningResult,
    policy: &PayloadKeyPolicy,
    receipt: SigningReceipt,
) -> Result<SignedOneSidedTransactionResult, TransactionBuilderError> {
    // Checked again here, as time passes at the prompt
    verify_payload(key_manager, policy, &request, unix_now())?;

    let signed_transaction =
        build_and_sign_transaction(key_manager, consensus_constants, network, request.info.clone())?;
    // The result goes back over the same medium as the request
    let payload_signature = sign_result(
        key_manager,
        SignedResultKind::OneSided,
        &request,
        &signed_transaction,
        &receipt,
    )?;

    Ok(SignedOneSidedTransactionResult {
        version: request.version.clone(),
        request,
        signed_transaction,
        payload_signature,
        receipt: Some(receipt),
    })
}

pub fn sign_locked_deposit_multisig_transaction<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    consensus_constants: ConsensusConstants,
    network: Network,
    confirmed: ConfirmedPayload<PrepareDepositMultisigTransactionResult>,
    policy: &PayloadKeyPolicy,
) -> Result<SignedOneSidedDepositMultisigTransactionResult, TransactionBuilderError> {
    let receipt = confirmed.receipt();
    let request = confirmed.into_payload();
    let context = payload_log_context(&request, policy);
    log_signing_outcome(
        PayloadKind::MultisigDeposit,
        &receipt,
        &context,
        verify_and_sign_deposit_multisig(
            key_manager,
            consensus_constants,
            network,
            request,
            policy,
            receipt.clone(),
        ),
    )
}

fn verify_and_sign_deposit_multisig<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    consensus_constants: ConsensusConstants,
    network: Network,
    request: PrepareDepositMultisigTransactionResult,
    policy: &PayloadKeyPolicy,
    receipt: SigningReceipt,
) -> Result<SignedOneSidedDepositMultisigTransactionResult, TransactionBuilderError> {
    // Checked again here, as time passes at the prompt
    verify_payload(key_manager, policy, &request, unix_now())?;

    let signed_transaction =
        sign_multisig_transaction(key_manager, consensus_constants, network, request.info.clone())?;
    // The result goes back over the same medium as the request
    let payload_signature = sign_result(
        key_manager,
        SignedResultKind::DepositMultisig,
        &request,
        &signed_transaction,
        &receipt,
    )?;

    Ok(SignedOneSidedDepositMultisigTransactionResult {
        version: request.version.clone(),
        request,
        signed_transaction,
        payload_signature,
        receipt: Some(receipt),
    })
}

pub fn sign_locked_withdraw_multisig_transaction<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    consensus_constants: ConsensusConstants,
    network: Network,
    confirmed: ConfirmedPayload<PrepareWithdrawMultisigTransactionResult>,
    policy: &PayloadKeyPolicy,
) -> Result<SignedOneSidedWithdrawMultisigTransactionResult, TransactionBuilderError> {
    let receipt = confirmed.receipt();
    let request = confirmed.into_payload();
    let context = payload_log_context(&request, policy);
    log_signing_outcome(
        PayloadKind::MultisigWithdrawal,
        &receipt,
        &context,
        verify_and_sign_withdraw_multisig(
            key_manager,
            consensus_constants,
            network,
            request,
            policy,
            receipt.clone(),
        ),
    )
}

fn verify_and_sign_withdraw_multisig<KM: TransactionKeyManagerInterface>(
    key_manager: &KM,
    consensus_constants: ConsensusConstants,
    network: Network,
    request: PrepareWithdrawMultisigTransactionResult,
    policy: &PayloadKeyPolicy,
    receipt: SigningReceipt,
) -> Result<SignedOneSidedWithdrawMultisigTransactionResult, TransactionBuilderError> {
    // Checked again here, as time passes at the prompt
    verify_payload(key_manager, policy, &request, unix_now())?;

    let signed_transaction =
        sign_multisig_withdraw_transaction(key_manager, consensus_constants, network, request.info.clone())?;
    // The result goes back over the same medium as the request
    let payload_signature = sign_result(
        key_manager,
        SignedResultKind::WithdrawMultisig,
        &request,
        &signed_transaction,
        &receipt,
    )?;

    Ok(SignedOneSidedWithdrawMultisigTransactionResult {
        version: request.version.clone(),
        request,
        signed_transaction,
        payload_signature,
        receipt: Some(receipt),
    })
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::key_manager::KeyManager;

    #[test]
    fn a_lifetime_over_the_maximum_is_refused() {
        let key_manager = KeyManager::new_random().unwrap();
        let too_long = MAX_PAYLOAD_LIFETIME.saturating_add(Duration::from_secs(1));
        let err = authenticate_payload(&key_manager, Some(too_long), |_, _| Ok(vec![1]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("more than 168 hours"), "{err}");
        let (_, expires_at, _) =
            authenticate_payload(&key_manager, Some(MAX_PAYLOAD_LIFETIME), |_, _| Ok(vec![1])).unwrap();
        assert!(
            expires_at >=
                unix_now()
                    .saturating_add(MAX_PAYLOAD_LIFETIME.as_secs())
                    .saturating_sub(5)
        );
    }
}
