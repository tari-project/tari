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

//! Checks that decoding a Monero block blob never reserves memory out of proportion to its size. It lives in its own
//! test binary because it installs a counting global allocator.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use monero::{TxOut, VarInt};
use tari_core::proof_of_work::monero_rx::{MoneroBlock, deserialize, deserialize_monero_block_from_hex, serialize};

/// Records the largest single allocation made on the current thread, so other tests running in parallel do not
/// interfere.
struct LargestAllocation;

thread_local! {
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

fn record(size: usize) {
    let _ = LARGEST.try_with(|largest| largest.set(largest.get().max(size)));
}

unsafe impl GlobalAlloc for LargestAllocation {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: LargestAllocation = LargestAllocation;

fn largest_allocation_during<F: FnOnce()>(f: F) -> usize {
    LARGEST.with(|largest| largest.set(0));
    f();
    LARGEST.with(Cell::get)
}

const SMALL_ALLOCATION: usize = 64 * 1024;
const VEC_ALLOC_LIMIT: usize = 32 * 1024 * 1024;
/// Monero's limit rounded down to whole elements of any of the element types used here.
const NEAR_VEC_ALLOC_LIMIT: usize = 31 * 1024 * 1024;

/// A default header followed by a version 2 miner tx made of `body`, truncated wherever `body` ends.
fn blob(body: &[u8]) -> Vec<u8> {
    let mut bytes = serialize(&MoneroBlock::default().header);
    bytes.extend([0x02, 0x00]);
    bytes.extend(body);
    bytes
}

/// Each blob claims a list of about 32 MiB in a few bytes.
fn large_count_blobs() -> Vec<(&'static str, Vec<u8>)> {
    let max_outputs = u64::try_from(VEC_ALLOC_LIMIT.checked_div(size_of::<TxOut>()).unwrap()).unwrap();
    vec![
        // Gen input, no outputs, empty extra, null rct, then a tx_hashes count of 1 << 20.
        (
            "tx_hashes",
            blob(&[0x01, 0xff, 0x00, 0x00, 0x00, 0x00, 0x80, 0x80, 0x40]),
        ),
        // Gen input, then as many outputs as monero's 32 MiB limit allows.
        (
            "outputs",
            blob(&[&[0x01, 0xff, 0x00][..], &serialize(&VarInt(max_outputs))].concat()),
        ),
        // Gen input, no outputs, then an extra length of 1 << 25.
        ("extra", blob(&[0x01, 0xff, 0x00, 0x00, 0x80, 0x80, 0x80, 0x10])),
        // A `ToKey` input with a key_offsets count of 4_194_304.
        ("key_offsets", blob(&[0x01, 0x02, 0x00, 0x80, 0x80, 0x80, 0x02])),
    ]
}

#[test]
fn monero_block_decode_allocation_is_visible() {
    for (what, bytes) in large_count_blobs() {
        let largest = largest_allocation_during(|| {
            drop(deserialize::<MoneroBlock>(&bytes));
        });
        assert!(
            largest >= NEAR_VEC_ALLOC_LIMIT,
            "{what}: largest allocation was {largest}"
        );
    }
}

#[test]
fn deserialize_monero_block_from_hex_allocation_is_bounded() {
    for (what, bytes) in large_count_blobs() {
        let hex = hex::encode(&bytes);
        let mut result = None;
        let largest = largest_allocation_during(|| {
            result = Some(deserialize_monero_block_from_hex(&hex));
        });
        assert!(result.unwrap().is_err(), "{what}");
        assert!(largest <= SMALL_ALLOCATION, "{what}: largest allocation was {largest}");
    }
}
