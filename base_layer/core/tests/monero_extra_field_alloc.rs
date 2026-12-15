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

//! Checks that parsing a Monero coinbase extra field never reserves memory out of proportion to its size. It lives in
//! its own test binary because it installs a counting global allocator.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use borsh::BorshSerialize;
use monero::{
    Hash,
    TxIn,
    VarInt,
    blockdata::transaction::{ExtraField, RawExtraField},
    consensus::Encodable,
};
use tari_common::configuration::Network;
use tari_core::{
    consensus::BaseNodeConsensusManager,
    proof_of_work::monero_rx::{
        CoinbasePrefix,
        FixedByteArray,
        MoneroBlock,
        MoneroPowData,
        create_merkle_proof,
        extract_aux_merkle_root_from_block,
        insert_aux_chain_mr_and_info_into_block,
        verify_header,
    },
};
use tari_node_components::blocks::BlockHeader;
use tari_transaction_components::tari_proof_of_work::{PowAlgorithm, PowData};
use tari_utilities::ByteArray;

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

/// Six `AdditionalPublickKey` sub-fields each claiming 1 048 576 keys (the last one truncated), 200 bytes in all.
fn large_vec_length_extra() -> RawExtraField {
    let mut chunk = vec![0x04u8, 0x80, 0x80, 0x40];
    chunk.extend([0x02u8; 32]);
    let mut extra = Vec::new();
    for _ in 0..5 {
        extra.extend(&chunk);
    }
    extra.extend(chunk.iter().take(20));
    assert_eq!(extra.len(), 200);
    RawExtraField(extra)
}

fn coinbase_block() -> MoneroBlock {
    let mut block = MoneroBlock::default();
    block.miner_tx.prefix.inputs = vec![TxIn::Gen { height: VarInt(0) }];
    block.miner_tx.prefix.extra = large_vec_length_extra();
    block
}

#[test]
fn monero_try_parse_allocation_is_visible() {
    let extra = large_vec_length_extra();
    let largest = largest_allocation_during(|| {
        drop(ExtraField::try_parse(&extra));
    });
    assert!(largest >= VEC_ALLOC_LIMIT, "largest allocation was {largest}");
}

#[test]
fn extract_aux_merkle_root_allocation_is_bounded() {
    let block = coinbase_block();
    let largest = largest_allocation_during(|| {
        drop(extract_aux_merkle_root_from_block(&block));
    });
    assert!(largest <= SMALL_ALLOCATION, "largest allocation was {largest}");
}

#[test]
fn insert_aux_chain_mr_allocation_is_bounded() {
    let mut block = coinbase_block();
    let largest = largest_allocation_during(|| {
        drop(insert_aux_chain_mr_and_info_into_block(&mut block, [0u8; 32], 1, 0));
    });
    assert!(largest <= SMALL_ALLOCATION, "largest allocation was {largest}");
}

#[test]
fn verify_header_allocation_is_bounded() {
    let rules = BaseNodeConsensusManager::builder(Network::LocalNet).build().unwrap();
    let block = coinbase_block();
    let mut coinbase_prefix = Vec::new();
    let prefix = &block.miner_tx.prefix;
    prefix.version.consensus_encode(&mut coinbase_prefix).unwrap();
    prefix.unlock_time.consensus_encode(&mut coinbase_prefix).unwrap();
    prefix.inputs.consensus_encode(&mut coinbase_prefix).unwrap();
    prefix.outputs.consensus_encode(&mut coinbase_prefix).unwrap();
    let monero_data = MoneroPowData {
        header: block.header,
        randomx_key: FixedByteArray::from_canonical_bytes(&[1u8; 32]).unwrap(),
        transaction_count: 1,
        merkle_root: Hash::null(),
        coinbase_merkle_proof: create_merkle_proof(&[Hash::null()], &Hash::null()).unwrap(),
        coinbase_prefix: CoinbasePrefix::Prefix(coinbase_prefix.try_into().unwrap()),
        coinbase_tx_extra: block.miner_tx.prefix.extra,
        aux_chain_merkle_proof: Default::default(),
    };
    let mut pow_data = Vec::new();
    monero_data.serialize(&mut pow_data).unwrap();
    let mut header = BlockHeader::new(0);
    header.pow.pow_algo = PowAlgorithm::RandomXM;
    header.pow.pow_data = PowData::try_from(pow_data).unwrap();
    let genesis_hash = header.hash();

    let mut result = None;
    let largest = largest_allocation_during(|| {
        result = Some(verify_header(&header, &genesis_hash, &rules));
    });
    // Rejected only after the extra field has been parsed.
    let err = result.unwrap().unwrap_err().to_string();
    assert!(
        err.contains("Expected merge mining tag was not found"),
        "unexpected error: {err}"
    );
    assert!(largest <= SMALL_ALLOCATION, "largest allocation was {largest}");
}
