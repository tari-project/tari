// Copyright 2022. The Tari Project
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

use tari_common_types::chain_metadata::ChainMetadata;
use tari_node_components::blocks::BlockHeader;
use tari_transaction_components::transaction_components::Transaction;

use crate::{
    chain_storage::{BlockchainBackend, BlockchainDatabase},
    consensus::BaseNodeConsensusManager,
    validation::{TransactionValidator, ValidationError, aggregate_body::AggregateBodyChainLinkedValidator},
};

pub struct TransactionChainLinkedValidator<B> {
    db: BlockchainDatabase<B>,
    aggregate_body_validator: AggregateBodyChainLinkedValidator,
}

impl<B: BlockchainBackend> TransactionChainLinkedValidator<B> {
    pub fn new(db: BlockchainDatabase<B>, consensus_manager: BaseNodeConsensusManager) -> Self {
        Self {
            aggregate_body_validator: AggregateBodyChainLinkedValidator::new(consensus_manager),
            db,
        }
    }

    pub(super) fn validate_chain_linked_with_tip(
        &self,
        tx: &Transaction,
    ) -> Result<(Result<(), ValidationError>, ChainMetadata), ValidationError> {
        let db = self.db.db_read_access()?;
        let tip = db.fetch_chain_metadata()?;
        let tip_header = db.fetch_chain_header_by_height(tip.best_block_height())?;
        let result = self.validate_against_tip(tx, tip_header.header(), &*db);
        Ok((result, tip))
    }

    fn validate_against_tip(&self, tx: &Transaction, tip_header: &BlockHeader, db: &B) -> Result<(), ValidationError> {
        // The transaction can be mined at the earliest in the block after the tip.
        let consensus_constants = self.db.rules().consensus_constants(tip_header.height.saturating_add(1));
        // validate maximum tx weight
        if tx
            .calculate_weight(consensus_constants.transaction_weight_params())
            .map_err(|e| {
                ValidationError::SerializationError(format!("Unable to calculate the transaction weight: {e}"))
            })? >
            consensus_constants.max_block_transaction_weight()
        {
            return Err(ValidationError::MaxTransactionWeightExceeded);
        }

        self.aggregate_body_validator
            .validate_transaction_body(&tx.body, tip_header, db)?;

        Ok(())
    }
}

/// This validator only performs the chain-linked checks: `validate_full` is the same as `validate_chain_linked`, and
/// `validate_internal_consistency` does nothing. Use [TransactionFullValidator](super::TransactionFullValidator) to
/// also check scripts, signatures, range proofs and balance.
impl<B: BlockchainBackend> TransactionValidator for TransactionChainLinkedValidator<B> {
    fn validate_full(&self, tx: &Transaction) -> Result<(), ValidationError> {
        self.validate_chain_linked(tx)
    }

    fn validate_internal_consistency(
        &self,
        _tx: &Transaction,
        _tip: Option<&ChainMetadata>,
    ) -> Result<(), ValidationError> {
        Ok(())
    }

    fn validate_chain_linked(&self, tx: &Transaction) -> Result<(), ValidationError> {
        let (result, _) = self.validate_chain_linked_with_tip(tx)?;
        result
    }

    fn chain_metadata(&self) -> Result<Option<ChainMetadata>, ValidationError> {
        Ok(Some(self.db.db_read_access()?.fetch_chain_metadata()?))
    }
}
