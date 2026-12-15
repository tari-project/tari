// Copyright 2025 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause
use serde::{Deserialize, Serialize};
use tari_common_types::types::{BlockHash, FixedHash, PrivateKey};
use tari_utilities::epoch_time::EpochTime;
use utoipa::{
    ToSchema,
    openapi::{Object, Schema, Type, schema::SchemaType},
};

use crate::tari_proof_of_work::ProofOfWork;

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct BlockHeader {
    /// Hash of the block header
    pub hash: BlockHash,
    /// Version of the block
    pub version: u16,
    /// Height of this block since the genesis block (height 0)
    pub height: u64,
    /// Hash of the block previous to this in the chain.
    pub prev_hash: BlockHash,
    /// Timestamp at which the block was built.
    #[schema(schema_with = epoch_time_schema)]
    pub timestamp: EpochTime,
    /// This is the Merkle root of the inputs in this block
    pub input_mr: FixedHash,
    /// This is the UTXO merkle root of the outputs on the blockchain
    pub output_mr: FixedHash,
    /// This is the block_output_mr
    pub block_output_mr: FixedHash,
    /// The size (number  of leaves) of the output and range proof MMRs at the time of this header
    pub output_smt_size: u64,
    /// This is the MMR root of the kernels
    pub kernel_mr: FixedHash,
    /// The number of MMR leaves in the kernel MMR
    pub kernel_mmr_size: u64,
    /// Sum of kernel offsets for all kernels in this block.
    #[schema(schema_with = private_key_schema)]
    pub total_kernel_offset: PrivateKey,
    /// Sum of script offsets for all kernels in this block.
    #[schema(schema_with = private_key_schema)]
    pub total_script_offset: PrivateKey,
    /// Merkle root of all active validator node.
    pub validator_node_mr: FixedHash,
    /// The number of validator node hashes
    pub validator_node_size: u64,
    /// Proof of work summary
    #[schema(schema_with = proof_of_work_schema)]
    pub pow: ProofOfWork,
    /// Nonce increment used to mine this block.
    pub nonce: u64,
}

pub fn epoch_time_schema() -> Schema {
    Schema::Object(Object::with_type(SchemaType::Type(Type::Integer)))
}

pub fn private_key_schema() -> Schema {
    Schema::Object(Object::with_type(SchemaType::Type(Type::Array)))
}

pub fn proof_of_work_schema() -> Schema {
    Schema::Object(
        Object::builder()
            .property("pow_algo", Schema::Object(Object::with_type(Type::String)))
            .property("pow_data", Schema::Object(Object::with_type(Type::String)))
            .build(),
    )
}
