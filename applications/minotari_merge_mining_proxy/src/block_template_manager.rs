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

//! Methods for seting up a new block.
use std::{cmp, convert::TryFrom, sync::Arc};

use log::*;
use minotari_app_grpc::tari_rpc::{GetNewBlockRequest, MinerData, NewBlockTemplate, PowAlgo, pow_algo::PowAlgos};
use minotari_app_utilities::parse_miner_input::{
    BaseNodeGrpcClient,
    ShaP2PoolGrpcClient,
    verify_p2pool_block_coinbase,
};
use minotari_node_grpc_client::grpc;
use monero::blockdata::transaction::{ExtraField, RawExtraField, SubField};
use tari_common_types::{tari_address::TariAddress, types::FixedHash};
use tari_core::{
    AuxChainHashes,
    consensus::BaseNodeConsensusManager,
    proof_of_work::{monero_rx, monero_rx::FixedByteArray},
};
use tari_max_size::MaxSizeBytes;
use tari_transaction_components::{
    generate_coinbase,
    key_manager::KeyManager,
    tari_proof_of_work::Difficulty,
    transaction_components::{CoinBaseExtra, MemoField, TransactionKernel, TransactionOutput},
};
use tari_utilities::{ByteArray, hex::Hex};

use crate::{
    block_template_data::{BlockTemplateData, BlockTemplateDataBuilder},
    common::{merge_mining, monero_rpc::TARI_MERGE_MINING_TAG_SIZE},
    config::MergeMiningProxyConfig,
    error::MmProxyError,
};

const LOG_TARGET: &str = "minotari_mm_proxy::proxy::block_template_protocol";

/// Structure holding grpc connections.
pub(crate) struct BlockTemplateManager<'a> {
    config: Arc<MergeMiningProxyConfig>,
    base_node_client: &'a mut BaseNodeGrpcClient,
    p2pool_client: Option<ShaP2PoolGrpcClient>,
    key_manager: KeyManager,
    wallet_payment_address: TariAddress,
    consensus_manager: BaseNodeConsensusManager,
}

impl<'a> BlockTemplateManager<'a> {
    pub fn try_create(
        base_node_client: &'a mut BaseNodeGrpcClient,
        p2pool_client: Option<ShaP2PoolGrpcClient>,
        config: Arc<MergeMiningProxyConfig>,
        consensus_manager: BaseNodeConsensusManager,
        wallet_payment_address: TariAddress,
    ) -> Result<BlockTemplateManager<'a>, MmProxyError> {
        let key_manager = KeyManager::new_random()?;
        Ok(Self {
            config,
            base_node_client,
            p2pool_client,
            key_manager,
            wallet_payment_address,
            consensus_manager,
        })
    }
}

impl BlockTemplateManager<'_> {
    /// Create [FinalBlockTemplateData] with [MoneroMiningData].
    pub async fn get_next_tari_block_template(
        mut self,
        monero_mining_data: MoneroMiningData,
    ) -> Result<FinalBlockTemplateData, MmProxyError> {
        let (block, p2pool_target_difficulty) = match self.p2pool_client.as_mut() {
            Some(client) => {
                let pow_algo = PowAlgo {
                    pow_algo: PowAlgos::Randomxm.into(),
                };
                let coinbase_extra = if self.config.coinbase_extra.trim().is_empty() {
                    String::new()
                } else {
                    self.config.coinbase_extra.clone()
                };
                let block_result = client
                    .get_new_block(GetNewBlockRequest {
                        pow: Some(pow_algo),
                        coinbase_extra,
                        wallet_payment_address: self.wallet_payment_address.to_base58(),
                    })
                    .await?
                    .into_inner();
                if block_result.target_difficulty == 0 {
                    return Err(MmProxyError::FailedToGetBlockTemplate(
                        "p2pool returned zero target_difficulty".to_string(),
                    ));
                }
                let p2pool_difficulty = block_result.target_difficulty;
                let tari_block_result = block_result
                    .block
                    .ok_or_else(|| MmProxyError::FailedToGetBlockTemplate("block result".to_string()))?;
                let tari_block = tari_block_result
                    .block
                    .as_ref()
                    .ok_or(MmProxyError::GrpcResponseMissingField("block"))?;
                verify_p2pool_block_coinbase(tari_block, &self.wallet_payment_address, LOG_TARGET)
                    .map_err(MmProxyError::FailedToGetBlockTemplate)?;
                let header_proto = tari_block
                    .header
                    .as_ref()
                    .ok_or(MmProxyError::GrpcResponseMissingField("header"))?;
                let core_header = tari_node_components::blocks::BlockHeader::try_from(header_proto.clone())
                    .map_err(|e| MmProxyError::ConversionError(e.to_string()))?;
                let computed_merge_mining_hash = core_header.merge_mining_hash();
                let provided_hash = FixedHash::try_from(tari_block_result.merge_mining_hash.clone())
                    .map_err(|e| MmProxyError::ConversionError(e.to_string()))?;
                if provided_hash != computed_merge_mining_hash {
                    return Err(MmProxyError::FailedToGetBlockTemplate(format!(
                        "mismatched merge mining hash: p2pool provided {provided_hash}, computed from header \
                         {computed_merge_mining_hash}"
                    )));
                }
                (tari_block_result, Some(p2pool_difficulty))
            },
            None => {
                let (block_template_with_coinbase, height) = self.create_new_block_template().await?;

                match self.get_new_block(block_template_with_coinbase).await {
                    Ok(b) => {
                        debug!(
                            target: LOG_TARGET,
                            "Requested new block at height: #{} , block hash: `{}`",
                            height,
                            {
                                let block_header = b.block.as_ref().map(|b| b.header.as_ref()).unwrap_or_default();
                                block_header.map(|h| h.hash.clone()).unwrap_or_default().to_hex()
                            },
                        );
                        (b, None)
                    },
                    Err(err) => {
                        error!(target: LOG_TARGET, "grpc get_new_block ({err})");
                        return Err(err);
                    },
                }
            },
        };

        let miner_data = block
            .miner_data
            .as_ref()
            .copied()
            .ok_or(MmProxyError::GrpcResponseMissingField("miner_data"))?;
        let tari_difficulty = p2pool_target_difficulty.unwrap_or(miner_data.target_difficulty);

        add_monero_data(block, monero_mining_data, miner_data, tari_difficulty)
    }

    async fn create_new_block_template(&mut self) -> Result<(NewBlockTemplate, u64), MmProxyError> {
        let mut loop_count = 0usize;
        loop {
            let new_template = match self.get_new_block_template().await {
                Ok(val) => {
                    if !val.template.is_mempool_in_sync {
                        warn!(target: LOG_TARGET, "Mempool is not in sync.");

                        if loop_count > 3 {
                            return Err(MmProxyError::FailedToGetBlockTemplate(
                                "mempool not in sync".to_string(),
                            ));
                        } else {
                            loop_count = loop_count.saturating_add(1);
                            continue;
                        }
                    }
                    val
                },
                Err(err) => {
                    error!(target: LOG_TARGET, "grpc get_new_block_template ({err})");
                    return Err(err);
                },
            };
            let height = new_template
                .template
                .header
                .as_ref()
                .map(|h| h.height)
                .unwrap_or_default();
            debug!(target: LOG_TARGET, "Requested new block template at height: #{height} (try {loop_count})");
            let (coinbase_output, coinbase_kernel) = self.get_coinbase(&new_template)?;

            let template_with_coinbase =
                merge_mining::add_coinbase(&coinbase_output, &coinbase_kernel, new_template.template.clone())?;
            debug!(target: LOG_TARGET, "Added coinbase to new block template (try {loop_count})");

            return Ok((template_with_coinbase, height));
        }
    }

    /// Get new block from base node.
    async fn get_new_block(
        &mut self,
        template: grpc::NewBlockTemplate,
    ) -> Result<grpc::GetNewBlockResult, MmProxyError> {
        let resp = self.base_node_client.get_new_block(template).await;

        match resp {
            Ok(resp) => Ok(resp.into_inner()),
            Err(status) => {
                if status.code() == tonic::Code::FailedPrecondition {
                    return Err(MmProxyError::FailedPreconditionBlockLostRetry);
                }
                Err(status.into())
            },
        }
    }

    /// Get new [block template](NewBlockTemplateData).
    async fn get_new_block_template(&mut self) -> Result<NewBlockTemplateData, MmProxyError> {
        let grpc::NewBlockTemplateResponse {
            miner_data,
            new_block_template: template,
            initial_sync_achieved: _,
        } = self
            .base_node_client
            .get_new_block_template(grpc::NewBlockTemplateRequest {
                algo: Some(grpc::PowAlgo {
                    pow_algo: grpc::pow_algo::PowAlgos::Randomxm.into(),
                }),
                max_weight: 0,
            })
            .await
            .map_err(|status| MmProxyError::GrpcRequestError {
                status: Box::new(status),
                details: "failed to get new block template".to_string(),
            })?
            .into_inner();

        let miner_data = miner_data.ok_or(MmProxyError::GrpcResponseMissingField("miner_data"))?;
        let template = template.ok_or(MmProxyError::GrpcResponseMissingField("new_block_template"))?;
        Ok(NewBlockTemplateData { template, miner_data })
    }

    /// Get coinbase transaction for the [template](NewBlockTemplateData).
    fn get_coinbase(
        &mut self,
        template: &NewBlockTemplateData,
    ) -> Result<(TransactionOutput, TransactionKernel), MmProxyError> {
        let miner_data = &template.miner_data;
        let tari_height = template.height();
        let block_reward = miner_data.reward;
        let total_fees = miner_data.total_fees;

        let (coinbase_output, coinbase_kernel) = generate_coinbase(
            total_fees.into(),
            block_reward.into(),
            tari_height,
            &CoinBaseExtra::try_from(self.config.coinbase_extra.as_bytes().to_vec())?,
            &self.key_manager,
            &self.wallet_payment_address,
            true,
            self.consensus_manager.consensus_constants(tari_height),
            self.config.range_proof_type,
            MemoField::open_unchecked(vec![], TxType::Coinbase),
        )?;
        Ok((coinbase_output, coinbase_kernel))
    }
}
use tari_transaction_components::transaction_components::memo_field::TxType;

/// This is an interim solution to calculate the merkle root for the aux chains when multiple aux chains will be
/// merge mined with Monero. It needs to be replaced with a more general solution in the future.
pub fn calculate_aux_chain_merkle_root(hashes: AuxChainHashes) -> Result<(monero::Hash, u32), MmProxyError> {
    if hashes.len() > 1 {
        unimplemented!("Multiple aux chains for Monero is not supported yet, only Tari.");
    }
    Ok((
        *hashes.first().ok_or(MmProxyError::MissingDataError(
            "No aux chain hashes provided".to_string(),
        ))?,
        0,
    ))
}

/// Build the [FinalBlockTemplateData] from [template](NewBlockTemplateData) and with
/// [tari](grpc::GetNewBlockResult) and [monero data](MoneroMiningData).
fn add_monero_data(
    tari_block_result: grpc::GetNewBlockResult,
    monero_mining_data: MoneroMiningData,
    miner_data: MinerData,
    tari_difficulty: u64,
) -> Result<FinalBlockTemplateData, MmProxyError> {
    let merge_mining_hash = FixedHash::try_from(tari_block_result.merge_mining_hash.clone())
        .map_err(|e| MmProxyError::ConversionError(e.to_string()))?;

    let aux_chain_hashes = AuxChainHashes::try_from(vec![monero::Hash::from_slice(merge_mining_hash.as_slice())])?;
    let block_template_data = BlockTemplateDataBuilder::new()
        .tari_block(
            tari_block_result
                .block
                .ok_or(MmProxyError::GrpcResponseMissingField("block"))?,
        )
        .tari_miner_data(miner_data)
        .monero_seed(monero_mining_data.seed_hash)
        .monero_difficulty(monero_mining_data.difficulty)
        .tari_difficulty(tari_difficulty)
        .tari_merge_mining_hash(merge_mining_hash)
        .aux_hashes(aux_chain_hashes.clone())
        .build()?;

    // Deserialize the block template blob
    debug!(target: LOG_TARGET, "Deseriale Monero block template blob into Monero block",);
    let mut monero_block = monero_rx::deserialize_monero_block_from_hex(&monero_mining_data.blocktemplate_blob)?;

    debug!(target: LOG_TARGET, "Insert aux chain merkle root (merge_mining_hash) into Monero block");
    let aux_chain_mr = calculate_aux_chain_merkle_root(aux_chain_hashes.clone())?.0;
    monero_rx::insert_aux_chain_mr_and_info_into_block(&mut monero_block, aux_chain_mr.to_bytes(), 1, 0)?;
    remove_reserved_merge_mining_tag_space(&mut monero_block.miner_tx.prefix.extra)?;

    debug!(target: LOG_TARGET, "Create blockhashing blob from blocktemplate blob",);
    // Must be done after the aux_chain_mr is inserted since it will affect the hash of the miner tx
    let blockhashing_blob = monero_rx::create_blockhashing_blob_from_block(&monero_block)?;
    let blocktemplate_blob = monero_rx::serialize_monero_block_to_hex(&monero_block)?;

    let monero_difficulty = monero_mining_data.difficulty;
    let mining_difficulty = cmp::min(monero_difficulty, tari_difficulty);
    info!(
        target: LOG_TARGET,
        "Difficulties: Minotari ({}), Monero({}), Selected({})",
        tari_difficulty,
        monero_mining_data.difficulty,
        mining_difficulty
    );

    Ok(FinalBlockTemplateData {
        template: block_template_data,
        target_difficulty: Difficulty::from_u64(mining_difficulty)?,
        blockhashing_blob,
        blocktemplate_blob,
        aux_chain_hashes,
        aux_chain_mr: AuxChainMr::try_from(aux_chain_mr.to_bytes().to_vec())
            .map_err(|e| MmProxyError::ConversionError(e.to_string()))?,
    })
}

/// Remove the placeholder bytes that were added to the Monero extra nonce so the final block weight matches the
/// template weight used by monerod to calculate the reward.
fn remove_reserved_merge_mining_tag_space(extra: &mut RawExtraField) -> Result<(), MmProxyError> {
    let mut extra_field = ExtraField::try_parse(extra)
        .map_err(|_| MmProxyError::ConversionError("Invalid Monero coinbase extra field".to_string()))?;
    let nonce = extra_field
        .0
        .iter_mut()
        .find_map(|field| match field {
            SubField::Nonce(nonce) => Some(nonce),
            _ => None,
        })
        .ok_or_else(|| MmProxyError::MissingDataError("Monero coinbase extra nonce field not found".to_string()))?;

    if nonce.len() < TARI_MERGE_MINING_TAG_SIZE {
        return Err(MmProxyError::InvalidMonerodResponse(format!(
            "Monero coinbase extra nonce field is too small to contain the reserved merge mining tag space: {} < {}",
            nonce.len(),
            TARI_MERGE_MINING_TAG_SIZE,
        )));
    }

    nonce.truncate(nonce.len().saturating_sub(TARI_MERGE_MINING_TAG_SIZE));
    *extra = extra_field.into();
    Ok(())
}

/// Private convenience container struct for new template data
#[derive(Debug, Clone)]
pub(crate) struct NewBlockTemplateData {
    pub template: grpc::NewBlockTemplate,
    pub miner_data: grpc::MinerData,
}

impl NewBlockTemplateData {
    pub fn height(&self) -> u64 {
        self.template.header.as_ref().map(|h| h.height).unwrap_or(0)
    }
}

/// The AuxChainMerkleRoot is a 32 byte hash
pub(crate) type AuxChainMr = MaxSizeBytes<32>;
/// Final outputs for required for merge mining
#[derive(Debug, Clone)]
pub(crate) struct FinalBlockTemplateData {
    pub template: BlockTemplateData,
    pub target_difficulty: Difficulty,
    pub blockhashing_blob: String,
    pub blocktemplate_blob: String,
    pub aux_chain_hashes: AuxChainHashes,
    pub aux_chain_mr: AuxChainMr,
}

/// Container struct for monero mining data inputs obtained from monerod
#[derive(Clone)]
pub(crate) struct MoneroMiningData {
    pub seed_hash: FixedByteArray,
    pub blocktemplate_blob: String,
    pub difficulty: u64,
}

#[cfg(test)]
mod tests {
    use monero::{Hash, VarInt};

    use super::*;

    fn extra_with_nonce(nonce: Vec<u8>) -> RawExtraField {
        ExtraField(vec![
            SubField::MergeMining(VarInt(0), Hash::default()),
            SubField::Nonce(nonce),
        ])
        .into()
    }

    #[test]
    fn it_removes_the_proxy_reserved_merge_mining_tag_space() {
        let miner_nonce = vec![1, 2, 3, 4];
        let mut reserved_nonce = miner_nonce.clone();
        reserved_nonce.extend([0; TARI_MERGE_MINING_TAG_SIZE]);
        let mut extra = extra_with_nonce(reserved_nonce);

        remove_reserved_merge_mining_tag_space(&mut extra).unwrap();

        let extra_field = ExtraField::try_parse(&extra).unwrap();
        assert!(
            extra_field
                .0
                .iter()
                .any(|field| matches!(field, SubField::MergeMining(_, _)))
        );
        let nonce = extra_field
            .0
            .iter()
            .find_map(|field| match field {
                SubField::Nonce(nonce) => Some(nonce),
                _ => None,
            })
            .unwrap();
        assert_eq!(nonce, &miner_nonce);
    }

    #[test]
    fn it_rejects_nonce_fields_smaller_than_the_proxy_reservation() {
        let mut extra = extra_with_nonce(vec![0; TARI_MERGE_MINING_TAG_SIZE - 1]);

        assert!(remove_reserved_merge_mining_tag_space(&mut extra).is_err());
    }

    use minotari_app_grpc::{
        authentication::ClientAuthenticationInterceptor,
        tari_rpc::{
            AggregateBody,
            Block,
            BlockHeader,
            GetNewBlockRequest,
            GetNewBlockResponse as GrpcGetNewBlockResponse,
            GetNewBlockResult,
            GetTipInfoRequest,
            GetTipInfoResponse,
            MinerData,
            SubmitBlockRequest,
            SubmitBlockResponse,
            sha_p2_pool_client::ShaP2PoolClient,
            sha_p2_pool_server::{ShaP2Pool, ShaP2PoolServer},
        },
    };
    use minotari_app_utilities::parse_miner_input::{
        calculate_block_output_mr_from_grpc_outputs,
        make_test_coinbase_output,
    };
    use minotari_node_grpc_client::GrpcClientConfig;
    use tari_common_types::{
        grpc_authentication::GrpcAuthentication,
        tari_address::TariAddressFeatures,
        types::{CompressedPublicKey, PrivateKey},
    };
    use tokio::sync::Mutex;
    use tonic::{Request, Response, Status};

    struct MockShaP2Pool {
        response: Arc<Mutex<Option<GrpcGetNewBlockResponse>>>,
    }

    #[tonic::async_trait]
    impl ShaP2Pool for MockShaP2Pool {
        async fn get_new_block(
            &self,
            _request: Request<GetNewBlockRequest>,
        ) -> Result<Response<GrpcGetNewBlockResponse>, Status> {
            let resp = self
                .response
                .lock()
                .await
                .clone()
                .ok_or_else(|| Status::internal("no mock response"))?;
            Ok(Response::new(resp))
        }

        async fn submit_block(
            &self,
            _request: Request<SubmitBlockRequest>,
        ) -> Result<Response<SubmitBlockResponse>, Status> {
            Ok(Response::new(SubmitBlockResponse { block_hash: vec![] }))
        }

        async fn get_tip_info(
            &self,
            _request: Request<GetTipInfoRequest>,
        ) -> Result<Response<GetTipInfoResponse>, Status> {
            Ok(Response::new(GetTipInfoResponse::default()))
        }
    }

    fn make_test_address() -> TariAddress {
        TariAddress::default()
    }

    fn make_other_address() -> TariAddress {
        let key = CompressedPublicKey::from_secret_key(&PrivateKey::from(42u64));
        TariAddress::new_single_address(
            key,
            TariAddress::default().network(),
            TariAddressFeatures::create_one_sided_only(),
        )
        .unwrap()
    }

    fn make_p2pool_block(coinbase_address: &TariAddress, value: u64) -> GrpcGetNewBlockResponse {
        let output = make_test_coinbase_output(coinbase_address, value);
        let block_output_mr = calculate_block_output_mr_from_grpc_outputs(std::slice::from_ref(&output))
            .unwrap()
            .to_vec();
        let mut core_header = tari_node_components::blocks::BlockHeader::new(0);
        core_header.block_output_mr = FixedHash::try_from(block_output_mr.as_slice()).unwrap();
        let merge_mining_hash = core_header.merge_mining_hash().to_vec();
        let header = BlockHeader::from(core_header);
        let block = Block {
            header: Some(header),
            body: Some(AggregateBody {
                inputs: vec![],
                outputs: vec![output],
                kernels: vec![],
            }),
        };
        GrpcGetNewBlockResponse {
            block: Some(GetNewBlockResult {
                block_hash: vec![],
                block: Some(block),
                merge_mining_hash,
                tari_unique_id: vec![],
                miner_data: Some(MinerData {
                    target_difficulty: 100,
                    reward: value,
                    total_fees: 0,
                    algo: Some(PowAlgo {
                        pow_algo: PowAlgos::Sha3x.into(),
                    }),
                }),
                vm_key: vec![],
            }),
            target_difficulty: 100,
        }
    }

    async fn setup_mock_client(
        response: GrpcGetNewBlockResponse,
    ) -> (ShaP2PoolGrpcClient, tokio::task::JoinHandle<()>) {
        let mock = MockShaP2Pool {
            response: Arc::new(Mutex::new(Some(response))),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_handle = tokio::spawn(async move {
            if let Err(e) = tonic::transport::Server::builder()
                .add_service(ShaP2PoolServer::new(mock))
                .serve_with_incoming(tonic::transport::server::TcpIncoming::from(listener))
                .await
            {
                eprintln!("Mock p2pool server error: {e}");
            }
        });

        let mut client = None;
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if let Ok(endpoint) = tonic::transport::Endpoint::from_shared(format!("http://{addr}")) &&
                let Ok(channel) = endpoint.connect().await
            {
                let c = ShaP2PoolClient::with_interceptor(
                    channel,
                    ClientAuthenticationInterceptor::create(&GrpcAuthentication::None).unwrap(),
                );
                client = Some(c);
                break;
            }
        }
        (client.expect("Failed to connect to mock p2pool server"), server_handle)
    }

    #[tokio::test]
    async fn test_proxy_p2pool_rejects_wrong_coinbase_address() {
        let configured_address = make_test_address();
        let attacker_address = make_other_address();
        let p2pool_resp = make_p2pool_block(&attacker_address, 1_000_000);

        let (client, server_handle) = setup_mock_client(p2pool_resp).await;
        let config = Arc::new(MergeMiningProxyConfig::default());
        let consensus_manager = BaseNodeConsensusManager::builder(config.network).build().unwrap();

        let dummy_channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:1").connect_lazy();
        let mut dummy_base_node_client =
            BaseNodeGrpcClient::from_channel(dummy_channel, &GrpcClientConfig::default()).unwrap();

        let manager = BlockTemplateManager::try_create(
            &mut dummy_base_node_client,
            Some(client),
            config,
            consensus_manager,
            configured_address.clone(),
        )
        .unwrap();

        let monero_data = MoneroMiningData {
            seed_hash: FixedByteArray::default(),
            blocktemplate_blob: "".to_string(),
            difficulty: 1,
        };

        let result = manager.get_next_tari_block_template(monero_data).await;
        assert!(
            result.is_err(),
            "Expected proxy to reject block with wrong coinbase address"
        );
        match result.unwrap_err() {
            MmProxyError::FailedToGetBlockTemplate(err) => {
                assert!(err.contains(&configured_address.to_base58()));
                assert!(err.contains(&attacker_address.to_base58()));
            },
            other => panic!("Expected FailedToGetBlockTemplate, got {other:?}"),
        }

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_proxy_p2pool_verifies_coinbase_with_valid_address() {
        let configured_address = make_test_address();
        let p2pool_resp = make_p2pool_block(&configured_address, 1_000_000);

        let (client, server_handle) = setup_mock_client(p2pool_resp).await;
        let config = Arc::new(MergeMiningProxyConfig::default());
        let consensus_manager = BaseNodeConsensusManager::builder(config.network).build().unwrap();

        let dummy_channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:1").connect_lazy();
        let mut dummy_base_node_client =
            BaseNodeGrpcClient::from_channel(dummy_channel, &GrpcClientConfig::default()).unwrap();

        let manager = BlockTemplateManager::try_create(
            &mut dummy_base_node_client,
            Some(client),
            config,
            consensus_manager,
            configured_address.clone(),
        )
        .unwrap();

        let monero_data = MoneroMiningData {
            seed_hash: FixedByteArray::default(),
            blocktemplate_blob: "".to_string(),
            difficulty: 1,
        };

        let result = manager.get_next_tari_block_template(monero_data).await;
        // Verify that coinbase verification succeeded. Downstream failure is purely due to the dummy Monero blob.
        assert!(result.is_err());
        if let MmProxyError::FailedToGetBlockTemplate(err) = result.unwrap_err() {
            panic!("Expected coinbase verification to succeed, but failed with: {err}");
        }

        server_handle.abort();
    }

    #[tokio::test]
    async fn test_proxy_rejects_mismatched_merge_mining_hash() {
        let configured_address = make_test_address();
        let mut p2pool_resp = make_p2pool_block(&configured_address, 1_000_000);
        // Tamper with merge_mining_hash
        if let Some(res) = p2pool_resp.block.as_mut() {
            res.merge_mining_hash = vec![0xaa; 32];
        }

        let (client, server_handle) = setup_mock_client(p2pool_resp).await;
        let config = Arc::new(MergeMiningProxyConfig::default());
        let consensus_manager = BaseNodeConsensusManager::builder(config.network).build().unwrap();

        let dummy_channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:1").connect_lazy();
        let mut dummy_base_node_client =
            BaseNodeGrpcClient::from_channel(dummy_channel, &GrpcClientConfig::default()).unwrap();

        let manager = BlockTemplateManager::try_create(
            &mut dummy_base_node_client,
            Some(client),
            config,
            consensus_manager,
            configured_address.clone(),
        )
        .unwrap();

        let monero_data = MoneroMiningData {
            seed_hash: FixedByteArray::default(),
            blocktemplate_blob: "".to_string(),
            difficulty: 1,
        };

        let result = manager.get_next_tari_block_template(monero_data).await;
        assert!(result.is_err());
        match result.unwrap_err() {
            MmProxyError::FailedToGetBlockTemplate(err) => {
                assert!(
                    err.contains("mismatched merge mining hash"),
                    "Expected mismatched hash error, got: {err}"
                );
            },
            other => panic!("Expected FailedToGetBlockTemplate with mismatched merge mining hash, got {other:?}"),
        }

        server_handle.abort();
    }

    #[test]
    fn test_base_node_path_passes_through_node_provided_merge_mining_hash() {
        let configured_address = make_test_address();
        let mut resp = make_p2pool_block(&configured_address, 1_000_000);
        let mut block_result = resp.block.take().unwrap();
        block_result.merge_mining_hash = vec![0xaa; 32];
        let miner_data = block_result.miner_data.unwrap();
        let monero_data = MoneroMiningData {
            seed_hash: FixedByteArray::default(),
            blocktemplate_blob: "".to_string(),
            difficulty: 1,
        };

        let result = add_monero_data(block_result, monero_data, miner_data, miner_data.target_difficulty);
        // Base-node path must pass the node-provided hash straight through without header re-derivation.
        // The downstream error here is purely from the empty dummy Monero blocktemplate_blob.
        let err = result.unwrap_err();
        if let MmProxyError::FailedToGetBlockTemplate(msg) = err {
            panic!("Base-node path must not reject node-provided merge_mining_hash: {msg}");
        }
    }

    fn build_valid_monero_template_hex(nonce_len: usize) -> String {
        use monero::{
            Block as MoneroBlock,
            BlockHeader as MoneroBlockHeader,
            PublicKey as MoneroPublicKey,
            Transaction,
            TransactionPrefix,
            TxIn,
            TxOut,
            blockdata::transaction::TxOutTarget,
            util::ringct::{RctSig, RctSigBase, RctType},
        };

        let mut pk_bytes = [0u8; 32];
        if let Some(first) = pk_bytes.first_mut() {
            *first = 1;
        }
        let pk = MoneroPublicKey::from_slice(&pk_bytes).unwrap();
        let miner_tx = Transaction {
            prefix: TransactionPrefix {
                version: VarInt(2),
                unlock_time: VarInt(60),
                inputs: vec![TxIn::Gen { height: VarInt(1) }],
                outputs: vec![TxOut {
                    amount: VarInt(1_000_000),
                    target: TxOutTarget::ToKey { key: pk_bytes },
                }],
                extra: ExtraField(vec![SubField::TxPublicKey(pk), SubField::Nonce(vec![0u8; nonce_len])]).into(),
            },
            signatures: vec![],
            rct_signatures: RctSig {
                sig: Some(RctSigBase {
                    rct_type: RctType::Null,
                    txn_fee: Default::default(),
                    pseudo_outs: vec![],
                    ecdh_info: vec![],
                    out_pk: vec![],
                }),
                p: None,
            },
        };
        let block = MoneroBlock {
            header: MoneroBlockHeader {
                major_version: VarInt(16),
                minor_version: VarInt(16),
                timestamp: VarInt(1_700_000_000),
                prev_id: Hash::default(),
                nonce: 0,
            },
            miner_tx,
            tx_hashes: vec![],
        };
        monero_rx::serialize_monero_block_to_hex(&block).unwrap()
    }

    #[tokio::test]
    async fn test_p2pool_uses_pool_share_target_difficulty_and_rejects_zero() {
        let configured_address = make_test_address();
        let mut p2pool_resp = make_p2pool_block(&configured_address, 1_000_000);
        // Underlying L1 network difficulty is 500_000, while P2Pool share target difficulty is 250.
        p2pool_resp.target_difficulty = 250;
        if let Some(block_res) = p2pool_resp.block.as_mut() &&
            let Some(md) = block_res.miner_data.as_mut()
        {
            md.target_difficulty = 500_000;
        }

        let (client, server_handle) = setup_mock_client(p2pool_resp).await;
        let config = Arc::new(MergeMiningProxyConfig::default());
        let consensus_manager = BaseNodeConsensusManager::builder(config.network).build().unwrap();
        let dummy_channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:1").connect_lazy();
        let mut dummy_base_node_client =
            BaseNodeGrpcClient::from_channel(dummy_channel, &GrpcClientConfig::default()).unwrap();

        let manager = BlockTemplateManager::try_create(
            &mut dummy_base_node_client,
            Some(client),
            config.clone(),
            consensus_manager.clone(),
            configured_address.clone(),
        )
        .unwrap();

        let monero_data = MoneroMiningData {
            seed_hash: FixedByteArray::from_canonical_bytes(&[0x11; 32]).unwrap(),
            blocktemplate_blob: build_valid_monero_template_hex(TARI_MERGE_MINING_TAG_SIZE),
            difficulty: 100_000,
        };

        let final_data = manager.get_next_tari_block_template(monero_data.clone()).await.unwrap();
        assert_eq!(final_data.template.tari_difficulty, 250);
        assert_eq!(final_data.target_difficulty.as_u64(), 250);
        server_handle.abort();

        // Zero P2Pool share difficulty must be rejected cleanly.
        let mut zero_resp = make_p2pool_block(&configured_address, 1_000_000);
        zero_resp.target_difficulty = 0;
        let (zero_client, zero_handle) = setup_mock_client(zero_resp).await;
        let zero_manager = BlockTemplateManager::try_create(
            &mut dummy_base_node_client,
            Some(zero_client),
            config,
            consensus_manager,
            configured_address,
        )
        .unwrap();
        assert!(zero_manager.get_next_tari_block_template(monero_data).await.is_err());
        zero_handle.abort();
    }
}
