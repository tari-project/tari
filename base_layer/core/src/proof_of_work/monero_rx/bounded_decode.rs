//  Copyright 2026. The Tari Project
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

//! Decoding helpers for Monero encodings that arrive from outside.
//!
//! monero's `impl Decodable for Vec<T>` calls `Vec::with_capacity(count)` with the encoded length before reading any
//! element, bounded only by its 32 MiB `MAX_VEC_MEM_ALLOC_SIZE`. These helpers check a count against the bytes that are
//! actually left before anything is decoded or reserved on it.

use std::io::Cursor;

use monero::{VarInt, blockdata::transaction::TxIn, consensus::Decodable};

use super::error::MergeMineError;

/// Builds the caller's error from a description, so each caller keeps its own error variant and wording.
pub(super) type ErrorFn = fn(String) -> MergeMineError;

/// Decodes one component of a Monero encoding, naming it if it will not decode.
pub(super) fn decode_prefix_component<T: Decodable>(
    cursor: &mut Cursor<&[u8]>,
    what: &str,
    err: ErrorFn,
) -> Result<T, MergeMineError> {
    T::consensus_decode(cursor).map_err(|e| err(format!("{what}: {e}")))
}

/// Refuses a count of elements that, at `min_element_size` bytes each, cannot fit in the bytes left.
pub(super) fn check_count_fits(
    cursor: &Cursor<&[u8]>,
    count: u64,
    min_element_size: u64,
    what: &str,
    err: ErrorFn,
) -> Result<(), MergeMineError> {
    let remaining = u64::try_from(cursor.get_ref().len())
        .unwrap_or(u64::MAX)
        .saturating_sub(cursor.position());
    if count.saturating_mul(min_element_size) > remaining {
        return Err(err(format!(
            "{what}: a count of {count} cannot fit in the {remaining} bytes that are left"
        )));
    }
    Ok(())
}

/// Reads a `VarInt` count of fixed size elements and moves the cursor past them without decoding them.
pub(super) fn skip_counted(
    cursor: &mut Cursor<&[u8]>,
    element_size: u64,
    what: &str,
    err: ErrorFn,
) -> Result<(), MergeMineError> {
    let count = decode_prefix_component::<VarInt>(cursor, what, err)?.0;
    check_count_fits(cursor, count, element_size, what, err)?;
    cursor.set_position(cursor.position().saturating_add(count.saturating_mul(element_size)));
    Ok(())
}

/// Decodes a `VarInt`-counted vector the way monero's `impl Decodable for Vec<T>` does, but without believing the
/// count before any of it has been read.
///
/// Monero's own impl calls `Vec::with_capacity(count)` up front, bounded only by its 32 MiB
/// `MAX_VEC_MEM_ALLOC_SIZE`. That is a sane bound for a whole block but not for a peer supplied coinbase prefix of
/// at most `MAX_MONERO_COINBASE_PREFIX_SIZE` bytes, where a 10-byte VarInt would otherwise become a 32 MiB
/// allocation on every header validated. Every element costs at least one byte, so a count larger than the bytes
/// remaining cannot be honest and is refused before anything is allocated on it.
///
/// Be precise about what that covers: **this bounds the count of this vector only.** It says nothing about what
/// `T::consensus_decode` goes on to allocate per element, and monero's `Decodable` impls are free to call the
/// blanket `Vec<T>` impl - with its 32 MiB bound - on nested fields. The prefix has exactly two counted vectors
/// and they are handled differently for that reason:
///
///   * inputs - `TxIn::ToKey` holds `key_offsets: Vec<VarInt>`, which is nested and unbounded here: `8 * 4_194_304 ==
///     33_554_432` is exactly `MAX_VEC_MEM_ALLOC_SIZE`, so a count of `4_194_304` passes monero's `>` test and reserves
///     the full 32 MiB off a ~9-byte prefix. That vector is therefore *not* decoded with this function - see
///     [`decode_coinbase_inputs`], which never reaches the `ToKey` branch at all.
///   * outputs - `TxOut` is `amount: VarInt` plus `TxOutTarget`, and `TxOutTarget` is a one-byte tag plus a `[u8; 32]`
///     key and, for `ToTaggedKey`, a `u8` view tag. Every field is fixed width and nothing nests a `Vec`, so the count
///     bound here is the whole bound. An element costs at least 34 bytes, so the vector that is actually built is
///     smaller still.
pub(super) fn decode_counted_vec<T: Decodable>(
    cursor: &mut Cursor<&[u8]>,
    what: &str,
    err: ErrorFn,
) -> Result<Vec<T>, MergeMineError> {
    let count = decode_prefix_component::<VarInt>(cursor, what, err)?.0;
    check_count_fits(cursor, count, 1, what, err)?;
    let mut items = Vec::new();
    for _ in 0..count {
        items.push(decode_prefix_component::<T>(cursor, what, err)?);
    }
    Ok(items)
}

/// The tag monero gives a coinbase (`Gen`) input. See `impl Decodable for TxIn` in `monero-0.21.0`.
const MONERO_COINBASE_INPUT_TAG: u8 = 0xff;

/// Decodes the input vector of a Monero *coinbase* transaction, which is always exactly one `TxIn::Gen`.
///
/// This deliberately does not go through `TxIn::consensus_decode`. That function dispatches on a leading tag byte
/// and, for `0x02` (`ToKey`), decodes `key_offsets: Vec<VarInt>` with monero's blanket `impl Decodable for
/// Vec<T>`, which reserves `Vec::with_capacity(count)` up front bounded only by `MAX_VEC_MEM_ALLOC_SIZE`. For
/// `VarInt` that bound is `32 MiB / 8 == 4_194_304` elements and the check is `>`, so a count of exactly
/// `4_194_304` passes and reserves the full 32 MiB. The whole payload needed for that is nine bytes -
/// `02 00 01 02 00 80 80 80 02`. The allocation happens *inside* `consensus_decode`, before any value comes back
/// that could be inspected, so rejecting `ToKey` after the fact is too late: the tag has to be refused before the
/// decoder is handed the rest.
///
/// Requiring one `Gen` input is not just a bound, it is the correct rule. A Monero coinbase has exactly one input
/// and it is always `Gen` - that is what makes it a coinbase - and `construct_monero_data` encodes
/// `block.miner_tx.prefix.inputs` straight from a Monero block, so honest data always satisfies this.
pub(super) fn decode_coinbase_inputs(cursor: &mut Cursor<&[u8]>, err: ErrorFn) -> Result<Vec<TxIn>, MergeMineError> {
    let count = decode_prefix_component::<VarInt>(cursor, "inputs", err)?.0;
    if count != 1 {
        return Err(err(format!(
            "a Monero coinbase has exactly one input, but {count} were encoded"
        )));
    }
    let tag = decode_prefix_component::<u8>(cursor, "input tag", err)?;
    if tag != MONERO_COINBASE_INPUT_TAG {
        return Err(err(format!(
            "a Monero coinbase's only input must be a `Gen` input (tag {MONERO_COINBASE_INPUT_TAG:#04x}), but the tag \
             was {tag:#04x}"
        )));
    }
    let height = decode_prefix_component::<VarInt>(cursor, "input height", err)?;
    Ok(vec![TxIn::Gen { height }])
}
