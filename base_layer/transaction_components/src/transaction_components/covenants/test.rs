//  Copyright 2021, The Tari Project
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

use std::convert::TryInto;

use tari_script::{Opcode, TariScript};

use crate::{
    key_manager::TransactionKeyManagerInterface,
    test_helpers::{TestParams, UtxoTestParams},
    transaction_components::{
        BuildInfo,
        CodeTemplateRegistration,
        SideChainFeature,
        SideChainFeatureData,
        TemplateType,
        TransactionInput,
        TransactionOutput,
        covenants::{Covenant, arguments::BytesArg, context::CovenantContext},
    },
};

pub fn create_outputs<KM: TransactionKeyManagerInterface>(
    n: usize,
    utxo_params: UtxoTestParams,
    key_manager: &KM,
) -> Vec<TransactionOutput> {
    let mut outputs = Vec::new();
    for _i in 0..n {
        let params = TestParams::new(key_manager);
        let output = params.create_output(utxo_params.clone(), key_manager).unwrap();
        outputs.push(output.to_transaction_output().unwrap());
    }
    outputs
}

pub fn create_input<KM: TransactionKeyManagerInterface>(key_manager: &KM) -> TransactionInput {
    let params = TestParams::new(key_manager);
    let output = params.create_output(Default::default(), key_manager).unwrap();
    output.to_transaction_input(key_manager).unwrap()
}

pub fn create_context<'a>(covenant: &Covenant, input: &'a TransactionInput, block_height: u64) -> CovenantContext<'a> {
    let tokens = covenant.tokens().unwrap();
    CovenantContext::new(tokens.into(), input, block_height)
}

pub fn make_sample_sidechain_feature() -> SideChainFeature {
    let template_reg = CodeTemplateRegistration {
        author_public_key: Default::default(),
        author_signature: Default::default(),
        template_name: "test".to_string().try_into().unwrap(),
        template_version: 0,
        template_type: TemplateType::Wasm { abi_version: 0 },
        build_info: BuildInfo {
            repo_url: "https://github.com/tari-project/tari.git".try_into().unwrap(),
            commit_hash: Default::default(),
        },
        binary_sha: Default::default(),
        binary_url: "https://github.com/tari-project/tari.git".try_into().unwrap(),
    };
    SideChainFeature {
        data: SideChainFeatureData::CodeTemplateRegistration(template_reg),
        sidechain_id: None,
    }
}

/// A script whose encoding (a two byte length and 510 opcode bytes) is exactly 512 bytes
pub fn script_encoded_512() -> TariScript {
    let mut ops = vec![Opcode::PushHash(Box::new([0u8; 32])); 15];
    ops.extend(vec![Opcode::Nop; 15]);
    let script = TariScript::new(ops).unwrap();
    assert_eq!(borsh::object_length(&script).unwrap(), 512);
    script
}

/// A covenant whose encoding is exactly 4096 bytes
pub fn covenant_encoded_4096() -> Covenant {
    let covenant = covenant!(field_eq(@field::features, @bytes(BytesArg::try_from(vec![0u8; 4086]).unwrap()))).unwrap();
    assert_eq!(borsh::object_length(&covenant).unwrap(), 4096);
    covenant
}
