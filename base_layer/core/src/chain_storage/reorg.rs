//  Copyright 2022, The Tari Project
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

use std::{collections::VecDeque, sync::Arc};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tari_common_types::types::HashOutput;
use tari_node_components::blocks::ChainBlock;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reorg {
    pub new_height: u64,
    pub new_hash: HashOutput,
    pub prev_height: u64,
    pub prev_hash: HashOutput,
    pub num_blocks_added: u64,
    pub num_blocks_removed: u64,
    pub local_time: DateTime<Utc>,
}

impl Reorg {
    pub fn from_reorged_blocks(added: &VecDeque<Arc<ChainBlock>>, removed: &[Arc<ChainBlock>]) -> Self {
        // `added` is ordered lowest height to highest (new tip last), while `removed` is ordered highest height to
        // lowest (previous tip first, as in `rewind_to_height`).
        Self {
            new_height: added.back().map(|b| b.header().height).unwrap_or_default(),
            new_hash: added.back().map(|b| *b.hash()).unwrap_or_default(),
            prev_height: removed.first().map(|b| b.header().height).unwrap_or_default(),
            prev_hash: removed.first().map(|b| *b.hash()).unwrap_or_default(),
            num_blocks_added: added.len() as u64,
            num_blocks_removed: removed.len() as u64,
            local_time: Utc::now(),
        }
    }
}

#[cfg(test)]
mod test {
    use tari_common_types::types::PrivateKey;
    use tari_node_components::blocks::{Block, BlockHeader, BlockHeaderAccumulatedData};
    use tari_transaction_components::aggregated_body::AggregateBody;

    use super::*;

    fn make_chain_block(height: u64, nonce: u64) -> Arc<ChainBlock> {
        let mut header = BlockHeader::new(0);
        header.height = height;
        header.nonce = nonce;
        let block = Block::new(header, AggregateBody::empty());
        let accumulated_data = BlockHeaderAccumulatedData::genesis(block.hash(), PrivateKey::default());
        Arc::new(ChainBlock::try_construct(Arc::new(block), accumulated_data).unwrap())
    }

    #[test]
    fn from_reorged_blocks_records_new_tip_from_last_added_block() {
        let added_low = make_chain_block(10, 1);
        let added_tip = make_chain_block(11, 2);
        let removed_tip = make_chain_block(10, 3);
        let removed_low = make_chain_block(9, 4);

        let added = VecDeque::from([added_low, added_tip.clone()]);
        let removed = vec![removed_tip.clone(), removed_low];

        let reorg = Reorg::from_reorged_blocks(&added, &removed);
        assert_eq!(reorg.new_height, 11);
        assert_eq!(reorg.new_hash, *added_tip.hash());
        assert_eq!(reorg.prev_height, 10);
        assert_eq!(reorg.prev_hash, *removed_tip.hash());
        assert_eq!(reorg.num_blocks_added, 2);
        assert_eq!(reorg.num_blocks_removed, 2);
    }
}
