//  Copyright 2020, The Tari Project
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

#![allow(clippy::indexing_slicing)]
use std::{
    convert::TryInto,
    sync::{
        Arc,
        RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use blake2::{Blake2s256, Digest, digest::Update};
use borsh::BorshSerialize;
use bytes::Bytes;
use hyper::{Request, Response, StatusCode, Uri, header::HeaderValue as HyperHeaderValue};
use log::error;
use minotari_app_grpc::tari_rpc::{self, GetTipInfoRequest, SubmitBlockRequest};
use minotari_app_utilities::parse_miner_input::{BaseNodeGrpcClient, ShaP2PoolGrpcClient};
use rand::random;
use serde_json as json;
use serde_json::json;
use tari_common::configuration::utils::mask_value;
use tari_common_types::tari_address::TariAddress;
use tari_core::{
    consensus::BaseNodeConsensusManager,
    proof_of_work::{
        monero_randomx_difficulty,
        monero_rx,
        monero_rx::{CoinbasePrefixMode, FixedByteArray},
        randomx_factory::RandomXFactory,
    },
};
use tari_utilities::hex::Hex;
use tokio::time::timeout;
use tracing::{debug, info, trace, warn};
use url::Url;

use crate::{
    block_template_data::BlockTemplateRepository,
    block_template_manager::{BlockTemplateManager, MoneroMiningData},
    common::{
        json_rpc,
        monero_rpc::{CoreRpcErrorCode, TARI_MERGE_MINING_TAG_SIZE},
        proxy,
        proxy::convert_json_to_hyper_json_response,
    },
    config::MergeMiningProxyConfig,
    error::MmProxyError,
    proxy::{
        monerod_method::MonerodMethod,
        service::ProxyBody,
        utils::{convert_reqwest_response_to_hyper_json_response, request_bytes_to_value},
    },
};

const LOG_TARGET: &str = "minotari_mm_proxy::proxy::inner";
/// The identifier used to identify the tari aux chain data
const TARI_CHAIN_ID: &str = "xtr";
const BUSY_QUALIFYING: &str = "BusyQualifyingMonerodUrl";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TemplateReservation {
    /// Request had no `params` object; nothing was modified.
    Unmodified,
    /// Tag space was reserved solely for the proxy (either via `extra_nonce` padding or `reserve_size = 35` when the
    /// caller requested 0 bytes), leaving no caller-owned reserved slice in the final `blocktemplate_blob`.
    ProxyOnly,
    /// The caller requested `reserve_size > 0`, so `reserved_offset` must point to the post-insertion
    /// `SubField::Nonce` slice in the final `blocktemplate_blob`.
    CallerReserved,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum MonerodServerState {
    #[default]
    Unassigned,
    Qualifying(u64),
    Assigned(String),
}

#[derive(Debug, Default)]
pub(crate) struct MonerodServerSlot {
    state: MonerodServerState,
    next_probe_id: u64,
}

#[cfg(test)]
impl MonerodServerSlot {
    pub(crate) fn assigned_server(&self) -> Option<&str> {
        match &self.state {
            MonerodServerState::Assigned(server) => Some(server.as_str()),
            MonerodServerState::Unassigned | MonerodServerState::Qualifying(_) => None,
        }
    }

    pub(crate) fn is_unassigned(&self) -> bool {
        matches!(self.state, MonerodServerState::Unassigned)
    }

    pub(crate) fn qualifying_probe_id(&self) -> Option<u64> {
        match self.state {
            MonerodServerState::Qualifying(probe_id) => Some(probe_id),
            MonerodServerState::Unassigned | MonerodServerState::Assigned(_) => None,
        }
    }
}

struct QualifyingGuard<'a> {
    service: &'a InnerService,
    probe_id: u64,
    armed: bool,
}

impl<'a> QualifyingGuard<'a> {
    fn try_acquire(service: &'a InnerService) -> Option<Self> {
        let probe_id = {
            let mut slot = service
                .current_monerod_server
                .write()
                .expect("Write lock should not fail");
            if !matches!(slot.state, MonerodServerState::Unassigned) {
                return None;
            }
            slot.next_probe_id = slot.next_probe_id.wrapping_add(1);
            let probe_id = slot.next_probe_id;
            slot.state = MonerodServerState::Qualifying(probe_id);
            probe_id
        };
        trace!(
            target: LOG_TARGET,
            "Monerod status - Current: '{}#{}', Last assigned: {}",
            BUSY_QUALIFYING,
            probe_id,
            mask_value(
                "monerod_url",
                &service
                    .last_assigned_monerod_url
                    .read()
                    .expect("Read lock should not fail")
                    .clone()
                    .unwrap_or_default()
            )
        );
        Some(Self {
            service,
            probe_id,
            armed: true,
        })
    }

    fn complete_with_server(&mut self, server: &str) {
        self.armed = false;
        self.service.complete_monerod_qualification(self.probe_id, server);
    }

    fn fail(&mut self, last_assigned_server: Option<&str>) {
        self.armed = false;
        self.service
            .finish_failed_monerod_qualification(self.probe_id, last_assigned_server);
    }
}

impl Drop for QualifyingGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut slot = self
                .service
                .current_monerod_server
                .write()
                .expect("Write lock should not fail");
            if slot.state == MonerodServerState::Qualifying(self.probe_id) {
                slot.state = MonerodServerState::Unassigned;
            }
        }
    }
}

fn classify_template_reservation(request_json: &json::Value) -> TemplateReservation {
    let Some(params) = request_json.get("params").and_then(json::Value::as_object) else {
        return TemplateReservation::Unmodified;
    };
    let has_non_empty_extra_nonce = params
        .get("extra_nonce")
        .and_then(json::Value::as_str)
        .is_some_and(|s| !s.is_empty());
    let caller_reserve = params.get("reserve_size").and_then(json::Value::as_u64).unwrap_or(0);
    if !has_non_empty_extra_nonce && caller_reserve > 0 {
        TemplateReservation::CallerReserved
    } else {
        TemplateReservation::ProxyOnly
    }
}

#[derive(Debug, Clone)]
pub struct InnerService {
    pub(crate) config: Arc<MergeMiningProxyConfig>,
    pub(crate) block_templates: BlockTemplateRepository,
    pub(crate) http_client: reqwest::Client,
    pub(crate) base_node_client: BaseNodeGrpcClient,
    pub(crate) p2pool_client: Option<ShaP2PoolGrpcClient>,
    pub(crate) initial_sync_achieved: Arc<AtomicBool>,
    pub(crate) current_monerod_server: Arc<RwLock<MonerodServerSlot>>,
    pub(crate) last_assigned_monerod_url: Arc<RwLock<Option<String>>>,
    pub(crate) randomx_factory: RandomXFactory,
    pub(crate) consensus_manager: BaseNodeConsensusManager,
    pub(crate) wallet_payment_address: TariAddress,
}

impl InnerService {
    #[allow(clippy::indexing_slicing)]
    async fn handle_get_height(
        &self,
        monerod_resp: Response<json::Value>,
    ) -> Result<Response<ProxyBody>, MmProxyError> {
        trace!(target: LOG_TARGET, "handle_get_height monerod_resp body: {}", monerod_resp.body());
        let (parts, mut json) = monerod_resp.into_parts();
        let Some(monero_height) = json["height"].as_u64() else {
            warn!(target: LOG_TARGET, r#"Monerod response was invalid: "height" is missing or not a u64"#);
            warn!(target: LOG_TARGET, "Invalid monerod response: {}", json);
            return Err(MmProxyError::InvalidMonerodResponse(
                "`height` field was missing or invalid in /get_height response".to_string(),
            ));
        };
        let monero_hash: Vec<u8> = Hex::from_hex(json["hash"].as_str().unwrap_or_default()).unwrap_or_default();
        let base_node_height;
        let base_node_hash;
        let mut p2pool_height = 0;
        let mut p2pool_hash = vec![];

        if let Some(mut p2pool_client) = self.p2pool_client.clone() {
            let p2pool_resp = p2pool_client.get_tip_info(GetTipInfoRequest {}).await?;
            let res = p2pool_resp.into_inner();

            base_node_height = res.node_height;
            base_node_hash = res.node_tip_hash.clone();
            p2pool_height = res.p2pool_rx_height;
            p2pool_hash = res.p2pool_rx_tip_hash.clone();
        } else {
            let mut base_node_client = self.base_node_client.clone();
            trace!(target: LOG_TARGET, "Successful connection to base node GRPC");

            let result = base_node_client.get_tip_info(tari_rpc::Empty {}).await.map_err(|err| {
                MmProxyError::GrpcRequestError {
                    status: Box::new(err),
                    details: "get_tip_info failed".to_string(),
                }
            })?;
            let res = result.into_inner();

            base_node_height = res.metadata.as_ref().map(|m| m.best_block_height).unwrap_or_default();
            base_node_hash = res
                .metadata
                .as_ref()
                .map(|m| m.best_block_hash.clone())
                .unwrap_or_default();
        }
        info!(
            target: LOG_TARGET,
            "Monero height = #{}, Minotari base node height = #{}, P2pool height: #{}", monero_height, base_node_height, p2pool_height
        );

        // Add them together. You could multiply them a factor, but xmrig will generally just check if the height or the
        // hash is different.
        let reported_height = p2pool_height
            .saturating_add(monero_height)
            .saturating_add(base_node_height);

        // As of xmrig 6.22.0, the block hash is stored separately and does not need to match the block template they
        // are mining, but if that changes in future, you might need to return the monero hash.

        let hash: Vec<u8> = Blake2s256::new()
            .chain(&monero_hash)
            .chain(&base_node_hash)
            .chain(&p2pool_hash)
            .finalize()
            .to_vec();

        json["height"] = json!(reported_height);
        json["hash"] = json!(&(hash).to_hex());
        proxy::into_response(parts, &json)
    }

    #[allow(clippy::too_many_lines)]
    async fn handle_submit_block(
        &self,
        request: Request<json::Value>,
        monerod_resp: Response<json::Value>,
    ) -> Result<Response<ProxyBody>, MmProxyError> {
        let request = request.body();
        let req_id = json_rpc::extract_rpc_id(request);
        let (parts, mut json_resp) = monerod_resp.into_parts();

        info!(target: LOG_TARGET, "Block submit request #{}", request);
        let Some(params) = request["params"].as_array() else {
            return proxy::json_response(
                StatusCode::OK,
                &json_rpc::error_response(
                    req_id,
                    CoreRpcErrorCode::WrongParam.into(),
                    "`params` field is empty or an invalid type for submit block request. Expected an array.",
                    None,
                ),
            );
        };
        if params.is_empty() || params.iter().any(|p| !p.is_string()) {
            return proxy::json_response(
                StatusCode::OK,
                &json_rpc::error_response(
                    req_id,
                    CoreRpcErrorCode::WrongParam.into(),
                    "`params` field must be a non-empty array of hex-encoded block strings.",
                    None,
                ),
            );
        }

        let mut accepted_by_tari = false;
        for (i, param) in params.iter().filter_map(|p| p.as_str()).enumerate() {
            trace!(target: LOG_TARGET, "handle_submit_block, param {} of {}", i, params.len());
            let monero_block = monero_rx::deserialize_monero_block_from_hex(param)?;
            trace!(target: LOG_TARGET, "Monero block: {}", monero_block);
            let hash = monero_rx::extract_aux_merkle_root_from_block(&monero_block)?.ok_or_else(|| {
                MmProxyError::MissingDataError("Could not find Minotari header in coinbase".to_string())
            })?;
            debug!(target: LOG_TARGET, "Minotari Hash found in Monero block: {}", hex::encode(hash));

            let mut block_data = match self.block_templates.get_final_template(&hash).await {
                Some(d) => d,
                None => {
                    info!(
                        target: LOG_TARGET,
                        "Could not submit block `{}`, no matching block template found, possible duplicate submission",
                        hex::encode(hash)
                    );
                    continue;
                },
            };
            // GHSA-3qmx-q9pv-f3m4: which coinbase wire format the node will accept is a function of the Tari
            // header's height, so the height has to be read before the pow data is built.
            let tari_header_height = block_data
                .template
                .tari_block
                .header
                .as_ref()
                .ok_or(MmProxyError::UnexpectedMissingData("tari_block.header".to_string()))?
                .height;
            let monero_data = monero_rx::construct_monero_data(
                monero_block,
                block_data.template.monero_seed.clone(),
                block_data.aux_chain_hashes.clone(),
                block_data.template.tari_merge_mining_hash,
                CoinbasePrefixMode::for_height(&self.consensus_manager, tari_header_height),
            )?;

            debug!(target: LOG_TARGET, "Monero PoW Data: {:?}", monero_data);

            let tari_header_mut = block_data
                .template
                .tari_block
                .header
                .as_mut()
                .ok_or(MmProxyError::UnexpectedMissingData("tari_block.header".to_string()))?;
            let pow_mut = tari_header_mut
                .pow
                .as_mut()
                .ok_or(MmProxyError::UnexpectedMissingData("tari_block.header.pow".to_string()))?;
            replace_pow_data(&mut pow_mut.pow_data, &monero_data)?;
            let tari_header = tari_header_mut
                .clone()
                .try_into()
                .map_err(MmProxyError::ConversionError)?;
            let mut base_node_client = self.base_node_client.clone();
            let p2pool_client = self.p2pool_client.clone();
            let start = Instant::now();
            let achieved_difficulty = if self.config.check_tari_difficulty_before_submit {
                trace!(target: LOG_TARGET, "Starting calculate achieved Tari difficultly");
                let diff = monero_randomx_difficulty(
                    &tari_header,
                    &self.randomx_factory,
                    self.consensus_manager.get_genesis_block().hash(),
                    &self.consensus_manager,
                )?;
                info!(
                    target: LOG_TARGET,
                    "Difficulty achieved Tari difficultly - achieved {} vs. target {}",
                    diff,
                    block_data.template.tari_difficulty
                );
                Some(diff.as_u64())
            } else {
                None
            };
            let achieved_target = achieved_difficulty.unwrap_or(block_data.template.tari_difficulty);

            let height = tari_header_mut.height;
            info!(
                target: LOG_TARGET,
                "Checking if we must submit block #{} to Minotari node with achieved target {} and expected target: {}",
                height,
                achieved_target,
                block_data.template.tari_difficulty
            );
            if achieved_target >= block_data.template.tari_difficulty {
                let is_p2pool_submit = p2pool_client.is_some();
                let network_difficulty = block_data.template.tari_miner_data.target_difficulty;
                let resp = match p2pool_client {
                    Some(mut client) => {
                        info!(target: LOG_TARGET, "Submiting to p2pool");
                        client
                            .submit_block(SubmitBlockRequest {
                                block: Some(block_data.template.tari_block),

                                wallet_payment_address: self.wallet_payment_address.to_hex(),
                            })
                            .await
                    },
                    None => base_node_client.submit_block(block_data.template.tari_block).await,
                };

                match resp {
                    Ok(resp) => {
                        accepted_by_tari = true;
                        json_resp = json_rpc::success_response(
                            req_id.clone(),
                            json!({ "status": "OK", "untrusted": !self.initial_sync_achieved.load(Ordering::SeqCst) }),
                        );
                        let resp = resp.into_inner();
                        json_resp = crate::proxy::utils::append_aux_chain_data(
                            json_resp,
                            json!({"id": TARI_CHAIN_ID, "block_hash": resp.block_hash.to_hex()}),
                        );
                        debug!(
                            target: LOG_TARGET,
                            "Submitted block #{} to Minotari node in {:.0?} (SubmitBlock)",
                            height,
                            start.elapsed()
                        );
                        // In P2Pool mode, sub-L1 shares (`achieved < network_difficulty`) do not solve the L1 block;
                        // keep the template available (bounded by repository TTL cleanup) so other miners and later
                        // shares—including a full L1 solution—are not dropped.
                        let solved_l1_block = !is_p2pool_submit ||
                            (network_difficulty > 0 &&
                                achieved_difficulty.is_some_and(|achieved| achieved >= network_difficulty));
                        if solved_l1_block {
                            self.block_templates.remove_final_block_template(&hash).await;
                        }
                    },
                    Err(err) => {
                        warn!(
                            target: LOG_TARGET,
                            "Problem submitting block #{} to Tari node, responded in  {:.0?} (SubmitBlock): {}",
                            height,
                            start.elapsed(),
                            err
                        );
                    },
                }
            }
        }

        if !self.config.submit_to_origin && !accepted_by_tari {
            // When "submit to origin" is turned off, the block is never submitted to monerod; if no block in `params`
            // was accepted by the Minotari node (missing template, insufficient Tari difficulty, or node rejection),
            // construct a JSON-RPC error instead of returning the placeholder accept response.
            json_resp = json_rpc::error_response(
                req_id,
                CoreRpcErrorCode::BlockNotAccepted.into(),
                "Block not accepted",
                None,
            );
        }

        debug!(
            target: LOG_TARGET,
            "Sending submit_block response (proxy_submit_to_origin({})): {}", self.config.submit_to_origin, json_resp
        );
        proxy::into_response(parts, &json_resp)
    }

    #[allow(clippy::too_many_lines)]
    async fn handle_get_block_template(
        &self,
        request: Request<Bytes>,
        monerod_resp: Response<json::Value>,
    ) -> Result<Response<ProxyBody>, MmProxyError> {
        let request_json = json::from_slice::<json::Value>(request.body()).unwrap_or_default();
        let reservation = classify_template_reservation(&request_json);
        let (parts, mut monerod_resp) = monerod_resp.into_parts();
        debug!(
            target: LOG_TARGET,
            "handle_get_block_template: monero block #{}", monerod_resp["result"]["height"]
        );

        // If monderod returned an error, there is nothing further for us to do
        if !monerod_resp["error"].is_null() {
            return proxy::into_response(parts, &monerod_resp);
        }

        let Some(difficulty) = monerod_resp["result"]["difficulty"].as_u64().filter(|&d| d > 0) else {
            return Err(MmProxyError::InvalidMonerodResponse(
                "Expected `get_block_template` to include a positive u64 `result.difficulty`".to_string(),
            ));
        };

        let Some(blocktemplate_blob) = monerod_resp["result"]["blocktemplate_blob"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        else {
            return Err(MmProxyError::InvalidMonerodResponse(
                "Expected `get_block_template` to include a non-empty string `result.blocktemplate_blob`".to_string(),
            ));
        };

        if monerod_resp["result"]["blockhashing_blob"]
            .as_str()
            .is_none_or(str::is_empty)
        {
            return Err(MmProxyError::InvalidMonerodResponse(
                "Expected `get_block_template` to include a non-empty string `result.blockhashing_blob`".to_string(),
            ));
        }

        let Some(seed_hash_str) = monerod_resp["result"]["seed_hash"].as_str().filter(|s| !s.is_empty()) else {
            return Err(MmProxyError::InvalidMonerodResponse(
                "Expected `get_block_template` to include a non-empty string `result.seed_hash`".to_string(),
            ));
        };

        let mut grpc_client = self.base_node_client.clone();

        // Add merge mining tag on blocktemplate request
        if !self.initial_sync_achieved.load(Ordering::SeqCst) {
            let tari_rpc::TipInfoResponse {
                initial_sync_achieved,
                metadata,
                ..
            } = grpc_client.get_tip_info(tari_rpc::Empty {}).await?.into_inner();

            if initial_sync_achieved {
                self.initial_sync_achieved.store(true, Ordering::SeqCst);
                let msg = format!(
                    "Initial base node sync achieved. Ready to mine at height #{}",
                    metadata.as_ref().map(|h| h.best_block_height).unwrap_or_default(),
                );
                debug!(target: LOG_TARGET, "{msg}");
                println!("{msg}");
                println!("Listening on {}...", self.config.listener_address);
            } else {
                let msg = format!(
                    "Initial base node sync not achieved, current height at #{} ... (waiting = {})",
                    metadata.as_ref().map(|h| h.best_block_height).unwrap_or_default(),
                    self.config.wait_for_initial_sync_at_startup,
                );
                debug!(target: LOG_TARGET, "{msg}");
                println!("{msg}");
                if self.config.wait_for_initial_sync_at_startup {
                    return Err(MmProxyError::MissingDataError(msg));
                }
            }
        }

        let new_block_manager = BlockTemplateManager::try_create(
            &mut grpc_client,
            self.p2pool_client.clone(),
            self.config.clone(),
            self.consensus_manager.clone(),
            self.wallet_payment_address.clone(),
        )?;

        let seed_hash = FixedByteArray::from_hex(seed_hash_str)
            .map_err(|err| MmProxyError::InvalidMonerodResponse(format!("seed hash hex is invalid: {err}")))?;
        let orig_blob_bytes = u64::try_from(blocktemplate_blob.len().checked_div(2).unwrap_or(0)).unwrap_or(0);
        let monero_mining_data = MoneroMiningData {
            seed_hash,
            blocktemplate_blob,
            difficulty,
        };

        let final_block_template_data = new_block_manager
            .get_next_tari_block_template(monero_mining_data)
            .await?;

        self.block_templates
            .save_final_block_template_if_key_unique(final_block_template_data.clone())
            .await;

        let new_blob_bytes = u64::try_from(
            final_block_template_data
                .blocktemplate_blob
                .len()
                .checked_div(2)
                .unwrap_or(0),
        )
        .unwrap_or(0);
        monerod_resp["result"]["blocktemplate_blob"] = final_block_template_data.blocktemplate_blob.clone().into();
        monerod_resp["result"]["blockhashing_blob"] = final_block_template_data.blockhashing_blob.clone().into();
        monerod_resp["result"]["difficulty"] = final_block_template_data.target_difficulty.as_u64().into();

        // Update `reserved_offset` according to whether the caller requested a reserved nonce slice:
        // - `ProxyOnly`: any reserved nonce bytes belonged solely to the proxy and were stripped, so offset is 0.
        // - `CallerReserved`: shift by the merge-mining tag size adjusted for any VarInt length delta in `tx_extra`.
        match reservation {
            TemplateReservation::Unmodified => {},
            TemplateReservation::ProxyOnly => {
                if !monerod_resp["result"]["reserved_offset"].is_null() {
                    monerod_resp["result"]["reserved_offset"] = json!(0);
                }
            },
            TemplateReservation::CallerReserved => {
                if let Some(orig_offset) = monerod_resp["result"]["reserved_offset"].as_u64().filter(|&o| o > 0) {
                    let tag_size = u64::try_from(TARI_MERGE_MINING_TAG_SIZE).unwrap_or(35);
                    let new_offset = orig_offset
                        .saturating_add(tag_size)
                        .saturating_add(new_blob_bytes)
                        .saturating_sub(orig_blob_bytes);
                    monerod_resp["result"]["reserved_offset"] = new_offset.into();
                }
            },
        }

        let tari_difficulty = final_block_template_data.template.tari_difficulty;
        let tari_height = final_block_template_data
            .template
            .tari_block
            .header
            .as_ref()
            .map(|h| h.height)
            .unwrap_or(0);
        let aux_chain_mr = hex::encode(final_block_template_data.aux_chain_mr.clone());
        let block_reward = final_block_template_data.template.tari_miner_data.reward;
        let total_fees = final_block_template_data.template.tari_miner_data.total_fees;
        let monerod_resp = crate::proxy::utils::add_aux_data(
            monerod_resp,
            json!({ "base_difficulty": final_block_template_data.template.monero_difficulty }),
        );
        let monerod_resp = crate::proxy::utils::append_aux_chain_data(
            monerod_resp,
            json!({
                "id": TARI_CHAIN_ID,
                "difficulty": tari_difficulty,
                "height": tari_height,
                // The aux chain merkle root, before the final block hash can be calculated
                "mining_hash": aux_chain_mr,
                "miner_reward": block_reward.saturating_add(total_fees),
            }),
        );

        debug!(target: LOG_TARGET, "Returning template result: {}", monerod_resp);
        proxy::into_response(parts, &monerod_resp)
    }

    async fn handle_get_block_header_by_hash(
        &self,
        request: Request<json::Value>,
        monero_resp: Response<json::Value>,
    ) -> Result<Response<ProxyBody>, MmProxyError> {
        let (parts, monero_resp) = monero_resp.into_parts();
        // If monero succeeded in finding a non-empty block header, we're done here
        if monero_resp["error"].is_null() &&
            monero_resp["result"]["block_header"]["hash"]
                .as_str()
                .is_some_and(|hash| !hash.is_empty())
        {
            return proxy::into_response(parts, &monero_resp);
        }

        let request = request.into_body();
        let req_id = json_rpc::extract_rpc_id(&request);
        let hash = request["params"]["hash"]
            .as_str()
            .ok_or("hash parameter is not a string")
            .and_then(|hash| hex::decode(hash).map_err(|_| "hash parameter is not a valid hex value"));
        let hash = match hash {
            Ok(hash) => hash,
            Err(err) => {
                return proxy::json_response(
                    StatusCode::OK,
                    &json_rpc::error_response(req_id, CoreRpcErrorCode::WrongParam.into(), err, None),
                );
            },
        };

        let hash_hex = hash.to_hex();
        debug!(
            target: LOG_TARGET,
            "monerod could not find the block `{}`. Querying tari base node", hash_hex
        );

        let mut client = self.base_node_client.clone();
        let resp = client
            .get_header_by_hash(tari_rpc::GetHeaderByHashRequest { hash })
            .await;
        match resp {
            Ok(resp) => {
                let json_block_header = crate::proxy::utils::try_into_json_block_header(resp.into_inner())?;

                debug!(
                    target: LOG_TARGET,
                    "[get_header_by_hash] Found minotari block header with hash `{}`", hash_hex
                );
                let json_resp = json_rpc::success_response(req_id, json!({ "block_header": json_block_header }));

                let json_resp = crate::proxy::utils::append_aux_chain_data(json_resp, json!({ "id": TARI_CHAIN_ID }));

                proxy::into_response(parts, &json_resp)
            },
            Err(err) if err.code() == tonic::Code::NotFound => {
                debug!(
                    target: LOG_TARGET,
                    "[get_header_by_hash] No minotari block header found with hash `{}`", hash_hex
                );
                proxy::into_response(parts, &monero_resp)
            },
            Err(err) => Err(MmProxyError::GrpcRequestError {
                status: Box::new(err),
                details: "failed to get header by hash".to_string(),
            }),
        }
    }

    async fn handle_get_last_block_header(
        &self,
        monero_resp: Response<json::Value>,
    ) -> Result<Response<ProxyBody>, MmProxyError> {
        let (parts, monero_resp) = monero_resp.into_parts();
        if !monero_resp["error"].is_null() {
            return proxy::into_response(parts, &monero_resp);
        }

        let mut client = self.base_node_client.clone();
        let tip_info = client.get_tip_info(tari_rpc::Empty {}).await?;
        let tip_info = tip_info.into_inner();
        let chain_metadata = tip_info.metadata.ok_or_else(|| {
            MmProxyError::UnexpectedTariBaseNodeResponse("get_tip_info returned no chain metadata".into())
        })?;

        let tip_header = client
            .get_header_by_hash(tari_rpc::GetHeaderByHashRequest {
                hash: chain_metadata.best_block_hash,
            })
            .await?;

        let tip_header = tip_header.into_inner();
        let json_block_header = crate::proxy::utils::try_into_json_block_header(tip_header)?;
        let resp = crate::proxy::utils::append_aux_chain_data(
            monero_resp,
            json!({
                "id": TARI_CHAIN_ID,
                "block_header": json_block_header,
            }),
        );
        proxy::into_response(parts, &resp)
    }

    fn clear_current_monerod_server_lock(&self, last_assigned_server: Option<&str>, server_with_error: Option<&str>) {
        let mut slot = self.current_monerod_server.write().expect("Write lock should not fail");
        match (&slot.state, server_with_error) {
            // Never allow a late failure from a prior request to clobber an active qualification probe; only the
            // owning `QualifyingGuard` may transition `Qualifying(probe_id)` out of the qualifying state.
            (MonerodServerState::Qualifying(probe_id), failed_server) => {
                trace!(
                    target: LOG_TARGET,
                    "Monerod qualification probe #{} is already in progress; ignoring error on '{}'",
                    probe_id,
                    failed_server.map_or_else(|| "<none>".to_string(), |s| mask_value("monerod_url", s))
                );
                return;
            },
            // If the error was reported on a previously assigned server, we do not clear the lock. Comparing the full
            // server URL entry keeps multi-port endpoints on the same host and shared IP prefixes isolated.
            (MonerodServerState::Assigned(server), Some(failed_server)) if server != failed_server => {
                trace!(
                    target: LOG_TARGET,
                    "A new monerod server has already been assigned. Current: '{}', server with error: '{}'",
                    mask_value("monerod_url", server),
                    mask_value("monerod_url", failed_server)
                );
                return;
            },
            _ => {
                slot.state = MonerodServerState::Unassigned;
            },
        }
        if let Some(server) = last_assigned_server {
            let mut last_lock = self
                .last_assigned_monerod_url
                .write()
                .expect("Write lock should not fail");
            *last_lock = Some(server.to_string());
        }
        let last_shown = self
            .last_assigned_monerod_url
            .read()
            .expect("Read lock should not fail")
            .clone()
            .unwrap_or_default();
        drop(slot);
        trace!(
            target: LOG_TARGET,
            "Monerod status - Current: 'None', Last assigned: {}",
            mask_value("monerod_url", &last_shown)
        );
    }

    fn complete_monerod_qualification(&self, probe_id: u64, server: &str) {
        let mut slot = self.current_monerod_server.write().expect("Write lock should not fail");
        if slot.state != MonerodServerState::Qualifying(probe_id) {
            return;
        }
        slot.state = MonerodServerState::Assigned(server.to_string());
        let mut last_lock = self
            .last_assigned_monerod_url
            .write()
            .expect("Write lock should not fail");
        *last_lock = Some(server.to_string());
        drop(last_lock);
        drop(slot);
        let shown = mask_value("monerod_url", server);
        trace!(target: LOG_TARGET, "Monerod status - Current: {}, Last assigned: {}", shown, shown);
    }

    fn finish_failed_monerod_qualification(&self, probe_id: u64, last_assigned_server: Option<&str>) {
        let mut slot = self.current_monerod_server.write().expect("Write lock should not fail");
        if slot.state != MonerodServerState::Qualifying(probe_id) {
            return;
        }
        slot.state = MonerodServerState::Unassigned;
        if let Some(server) = last_assigned_server {
            let mut last_lock = self
                .last_assigned_monerod_url
                .write()
                .expect("Write lock should not fail");
            *last_lock = Some(server.to_string());
        }
        let last_shown = self
            .last_assigned_monerod_url
            .read()
            .expect("Read lock should not fail")
            .clone()
            .unwrap_or_default();
        drop(slot);
        trace!(
            target: LOG_TARGET,
            "Monerod status - Current: 'None', Last assigned: {}",
            mask_value("monerod_url", &last_shown)
        );
    }

    #[cfg(test)]
    fn update_monerod_server_locks(&self, server: &str) {
        let mut slot = self.current_monerod_server.write().expect("Write lock should not fail");
        slot.state = MonerodServerState::Assigned(server.to_string());
        let mut last_lock = self
            .last_assigned_monerod_url
            .write()
            .expect("Write lock should not fail");
        *last_lock = Some(server.to_string());
        drop(last_lock);
        drop(slot);
        let shown = mask_value("monerod_url", server);
        trace!(target: LOG_TARGET, "Monerod status - Current: {}, Last assigned: {}", shown, shown);
    }

    #[allow(clippy::too_many_lines)]
    async fn get_monerod_url(&self, request_uri: &Uri) -> Result<Option<(String, Url)>, MmProxyError> {
        if self.config.monerod_url.is_empty() {
            return Ok(None);
        }

        // Return the previously qualified monerod URL if it exists, or atomically claim qualification ownership.
        let mut busy_qualifying = 0u64;
        let start_reading_lock_time = Instant::now();
        let mut qualifying_guard = loop {
            let state = self
                .current_monerod_server
                .read()
                .expect("Read lock should not fail")
                .state
                .clone();
            match state {
                MonerodServerState::Qualifying(_) => {
                    let time_lapsed = start_reading_lock_time.elapsed();
                    if time_lapsed > self.config.monerod_connection_timeout {
                        return Err(MmProxyError::ServersUnavailable(BUSY_QUALIFYING.to_string()));
                    }
                    trace!(
                        target: LOG_TARGET,
                        "Waiting for lock data ({} - {:.2?}), {}, {}",
                        {
                            busy_qualifying = busy_qualifying.saturating_add(1);
                            busy_qualifying
                        },
                        time_lapsed,
                        BUSY_QUALIFYING,
                        request_uri.path()
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                },
                MonerodServerState::Assigned(server) => {
                    match format!("{}{}", server, request_uri.path()).parse::<Url>() {
                        Ok(url) => return Ok(Some((server, url))),
                        Err(err) => {
                            return if format!("{server}/getheight").parse::<Url>().is_ok() {
                                Err(MmProxyError::InvalidMonerodRequest(request_uri.path().to_string()))
                            } else {
                                self.clear_current_monerod_server_lock(None, Some(server.as_str()));
                                Err(err.into())
                            };
                        },
                    }
                },
                MonerodServerState::Unassigned => {
                    if let Some(guard) = QualifyingGuard::try_acquire(self) {
                        break guard;
                    }
                },
            }
        };

        // Create an iterator to query the list, starting after the last used entry (or index 0 when unset)
        let last_used_url = self
            .last_assigned_monerod_url
            .read()
            .expect("Read lock should not fail")
            .clone();
        let pos = last_used_url
            .as_deref()
            .and_then(|last| self.config.monerod_url.iter().position(|x| x == last))
            .map(|idx| {
                idx.saturating_add(1)
                    .checked_rem(self.config.monerod_url.len())
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        let (left, right) = self.config.monerod_url.split_at_checked(pos).ok_or_else(|| {
            qualifying_guard.fail(self.config.monerod_url.first().map(String::as_str));
            MmProxyError::ConversionError("last_used_url".to_string())
        })?;
        let left = left.to_vec();
        let right = right.to_vec();
        let iter = right.iter().chain(left.iter());

        // Lock the current and last monerod server into the first available server
        for server in iter {
            let start = Instant::now();
            let url = match format!("{}{}", server, request_uri.path()).parse::<Url>() {
                Ok(val) => val,
                Err(e) => {
                    qualifying_guard.fail(Some(server));
                    return if format!("{server}/getheight").parse::<Url>().is_ok() {
                        Err(MmProxyError::InvalidMonerodRequest(request_uri.path().to_string()))
                    } else {
                        Err(e.into())
                    };
                },
            };
            let pos = self.config.monerod_url.iter().position(|x| x == server).unwrap_or(0);
            debug!(
                target: LOG_TARGET, "Trying to connect to Monerod server at: {} (entry {} of {})",
                mask_value("monerod_url", url.as_str()), pos.saturating_add(1), self.config.monerod_url.len()
            );
            match timeout(
                self.config.monerod_connection_timeout,
                self.http_client.get(url.clone()).send(),
            )
            .await
            {
                // For this availability check we deliberately do not provide the body of the request if it is a POST
                // request and turns it into an invalid GET request. This is because we are only interested in the
                // connection. A typical response of a monerod daemon upon an invalid POST request
                // `https://<host>/json_rpc` would be:
                //     "error": {
                //         "code": -32600,
                //         "message": "Invalid Request"
                //     },
                //     "id": 0,
                //     "jsonrpc": "2.0"
                // Only an actual HTTP response qualifies the server; transport/DNS/TLS errors fail over.
                Ok(Ok(data)) => {
                    qualifying_guard.complete_with_server(server);
                    info!(
                        target: LOG_TARGET,
                        "Monerod server available (response in {:.2?}, {} bytes): {}",
                        start.elapsed(),
                        data.content_length().unwrap_or_default(),
                        mask_value("monerod_url", url.as_str())
                    );
                    return Ok(Some((server.clone(), url)));
                },
                Ok(Err(err)) => {
                    warn!(
                        target: LOG_TARGET,
                        "Monerod server unavailable (connect error in {:.2?}: {}): {}",
                        start.elapsed(),
                        err.without_url(),
                        mask_value("monerod_url", url.as_str())
                    );
                },
                Err(_elapsed) => {
                    warn!(
                        target: LOG_TARGET,
                        "Monerod server unavailable (timeout in {:.2?}): {}",
                        start.elapsed(), mask_value("monerod_url", url.as_str())
                    );
                },
            }
        }

        // Clear the "busy qualifying" state only if this probe still owns it
        qualifying_guard.fail(None);
        Err(MmProxyError::ServersUnavailable(
            self.config
                .monerod_url
                .iter()
                .map(|url| mask_value("monerod_url", url))
                .collect::<Vec<_>>()
                .join(","),
        ))
    }

    // Modifies the Monero `getblocktemplate` request to reserve space for the Minotari merge mining tag.
    /// This function intercepts the JSON-RPC parameters and ensures that Monerod accounts for the
    /// extra space (35 bytes) required for the Minotari tag in the coinbase transaction. This is
    /// crucial for correct block weight and hashing blob calculation.
    ///
    /// # Logic
    /// * If a non-empty `extra_nonce` is present (common with XMRig), it appends 35 bytes of padding (70 hex zeros).
    /// * Otherwise, it removes any empty `extra_nonce` and increments the `reserve_size` parameter by 35 bytes.
    ///
    /// # Returns
    /// * `Ok(true)` if the JSON was modified (the caller must re-serialize the body).
    /// * `Ok(false)` if no modification was made (e.g. parameters were missing).
    fn modify_monero_template_request(&self, json: &mut serde_json::Value) -> Result<bool, MmProxyError> {
        let Some(params) = json.get_mut("params").and_then(|p| p.as_object_mut()) else {
            return Ok(false);
        };

        let non_empty_extra_nonce = params
            .get("extra_nonce")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if let Some(extra_nonce) = non_empty_extra_nonce {
            // XMRig sent `extra_nonce`. Append hex zeroes to force weight calculation.
            let padding = "0".repeat(TARI_MERGE_MINING_TAG_SIZE.saturating_mul(2));
            let new_extra_nonce = format!("{extra_nonce}{padding}");
            params.insert("extra_nonce".to_string(), serde_json::json!(new_extra_nonce));
            params.remove("reserve_size");
        } else {
            params.remove("extra_nonce");
            let tag_size = u64::try_from(TARI_MERGE_MINING_TAG_SIZE).unwrap_or(35);
            let current_reserve = params.get("reserve_size").and_then(|v| v.as_u64()).unwrap_or(0);
            params.insert(
                "reserve_size".to_string(),
                serde_json::json!(current_reserve.saturating_add(tag_size)),
            );
        }

        Ok(true)
    }

    /// Proxy a request received by this server to Monerod
    #[allow(clippy::too_many_lines)]
    async fn proxy_request_to_monerod(
        &self,
        request: Request<Bytes>,
        monerod_method: MonerodMethod,
    ) -> Result<(Request<Bytes>, Response<json::Value>), MmProxyError> {
        let trace_id = random::<u64>();
        trace!(target: LOG_TARGET, "proxy_request_to_monerod: '{}' (trace_id: {})", monerod_method, trace_id);

        // This is a cheap clone of the request body
        let mut body: Bytes = request.body().clone();
        let mut json = json::from_slice::<json::Value>(&body[..]).unwrap_or_default();
        let request_id = json_rpc::extract_rpc_id(&json);
        let self_select_response = monerod_method == MonerodMethod::SubmitBlock && !self.config.submit_to_origin;

        // Intercept the getblocktemplate request and ask Monerod to reserve an extra 35 bytes.
        // This forces Monerod to correctly calculate the block weight penalty
        if monerod_method == MonerodMethod::GetBlockTemplate && self.modify_monero_template_request(&mut json)? {
            let json_bytes = serde_json::to_vec(&json).map_err(|e| MmProxyError::ConversionError(e.to_string()))?;
            body = Bytes::from(json_bytes);
        }

        let start = Instant::now();
        let json_response = if self_select_response && self.config.monerod_url.is_empty() {
            let accept_response = json_rpc::default_block_accept_response(request_id);
            convert_json_to_hyper_json_response(accept_response, StatusCode::OK).await?
        } else if let Some((monerod_server, monerod_url)) = self.get_monerod_url(request.uri()).await? {
            let mut headers = request.headers().clone();

            // We changed the body, let's remove the content length, so that "reqwest" recalculates it
            headers.remove(hyper::header::CONTENT_LENGTH);

            // Some public monerod setups (e.g. those that are reverse proxied by nginx) require the Host header.
            // The mmproxy is the direct client of monerod and so is responsible for setting this header.
            if let Some(host) = monerod_url.host_str() {
                let host: HyperHeaderValue = match monerod_url.port_or_known_default() {
                    Some(port) => format!("{host}:{port}").parse()?,
                    None => host.parse()?,
                };
                headers.insert("host", host);
                debug!(
                    target: LOG_TARGET,
                    "Host header updated to match monerod_uri. Request headers: {headers:?} (trace_id: {trace_id})"
                );
            }

            let mut builder = self
                .http_client
                .request(request.method().clone(), monerod_url.clone())
                .headers(headers)
                .timeout(self.config.monerod_connection_timeout);

            if self.config.monerod_use_auth {
                // Use HTTP basic auth. This is the only reason we are using `reqwest` over the standard hyper client.
                let password = String::from_utf8_lossy(self.config.monerod_password.reveal());
                builder = builder.basic_auth(&self.config.monerod_username, Some(password));
            }

            debug!(
                target: LOG_TARGET,
                "[monerod] '{}' request: {} {} (trace_id: {})",
                monerod_method, request.method(), mask_value("monerod_url", monerod_url.as_str()), trace_id
            );

            if self_select_response {
                let accept_response = json_rpc::default_block_accept_response(request_id);
                convert_json_to_hyper_json_response(accept_response, StatusCode::OK).await?
            } else {
                // Send the request to the current monerod server
                match timeout(self.config.monerod_connection_timeout, builder.body(body).send()).await {
                    // `without_url` keeps the monerod URL (which may carry credentials or a query) out of the error
                    Ok(response) => match response.map_err(|e| MmProxyError::MonerodRequestFailed(e.without_url())) {
                        Ok(val) => match convert_reqwest_response_to_hyper_json_response(val).await {
                            Ok(resp) => resp,
                            Err(e) => {
                                warn!(
                                    target: LOG_TARGET,
                                    "[monerod] '{}' response body '{}' (trace_id: {})",
                                    monerod_method, e, trace_id
                                );
                                self.handle_monerod_error_response(Some(monerod_server.as_str()), e)?
                            },
                        },
                        Err(e) => {
                            warn!(
                                target: LOG_TARGET,
                                "[monerod] '{}' request response '{}' (trace_id: {})",
                                monerod_method, e, trace_id
                            );
                            self.handle_monerod_error_response(Some(monerod_server.as_str()), e)?
                        },
                    },
                    Err(e) => {
                        let err = MmProxyError::MonerodTimeout(e.to_string());
                        warn!(
                            target: LOG_TARGET,
                            "[monerod] '{}' request response '{}' (trace_id: {})",
                            monerod_method, err, trace_id
                        );
                        self.handle_monerod_error_response(Some(monerod_server.as_str()), err)?
                    },
                }
            }
        } else {
            let err = MmProxyError::ServersUnavailable("No monerod servers available".to_string());
            warn!(
                target: LOG_TARGET,
                "[monerod] '{}' request response '{}' (trace_id: {})",
                monerod_method, err, trace_id
            );
            self.handle_monerod_error_response(None, err)?
        };

        debug!(
            target: LOG_TARGET,
            "[monerod] '{}' response status = {},{} trace_id: {}, response time: {}ms",
            monerod_method,
            json_response.status(),
            if json_response.body()["error"].is_null() {
                "".to_string()
            } else {
                format!(" error = {},", json_response.body()["error"]["message"]
                    .as_str()
                    .unwrap_or("unknown error"))
            },
            trace_id, start.elapsed().as_millis(),
        );
        trace!(
            target: LOG_TARGET,
            "[monerod] '{}' response '{:?}' (trace_id: {})",
            monerod_method, json_response, trace_id
        );
        Ok((request, json_response))
    }

    fn handle_monerod_error_response(
        &self,
        server_with_error: Option<&str>,
        err: MmProxyError,
    ) -> Result<Response<serde_json::Value>, MmProxyError> {
        self.clear_current_monerod_server_lock(None, server_with_error);
        Err(err)
    }

    async fn get_proxy_response(
        &self,
        request: Request<Bytes>,
        monerod_resp: Response<json::Value>,
        monerod_method: MonerodMethod,
    ) -> Result<Response<ProxyBody>, MmProxyError> {
        let start = Instant::now();
        trace!(target: LOG_TARGET, "[get_proxy_response] '{}'", monerod_method);
        let proxy_response = match monerod_method {
            MonerodMethod::GetHeight => self.handle_get_height(monerod_resp).await,
            MonerodMethod::GetBlockTemplate => self.handle_get_block_template(request, monerod_resp).await,
            MonerodMethod::SubmitBlock => {
                self.handle_submit_block(request_bytes_to_value(request)?, monerod_resp)
                    .await
            },
            MonerodMethod::GetBlockHeaderByHash => {
                self.handle_get_block_header_by_hash(request_bytes_to_value(request)?, monerod_resp)
                    .await
            },
            MonerodMethod::GetLastBlockHeader => self.handle_get_last_block_header(monerod_resp).await,
            _ => {
                // Simply return the response "as is"
                proxy::into_body_from_response(monerod_resp)
            },
        };
        trace!(
            target: LOG_TARGET,
            "[get_proxy_response] '{}' response time: {}ms",
            monerod_method, start.elapsed().as_millis()
        );
        proxy_response
    }

    pub(crate) async fn handle(
        self,
        monerod_method: MonerodMethod,
        request: Request<Bytes>,
    ) -> Result<Response<ProxyBody>, MmProxyError> {
        let start = Instant::now();
        debug!(
            target: LOG_TARGET,
            "[handle request] '{}' method: {}, uri: {}, headers: {:?}, body: {}",
            monerod_method,
            request.method(),
            request.uri(),
            request.headers(),
            String::from_utf8_lossy(&request.body().clone()[..]),
        );

        match self.proxy_request_to_monerod(request, monerod_method).await {
            Ok((request, monerod_resp)) => {
                // Any failed (!= 200 OK) responses from Monero are immediately returned to the requester
                let monerod_status = monerod_resp.status();
                if !monerod_status.is_success() {
                    warn!(
                        target: LOG_TARGET,
                        "[handle request] '{}' monerod status: {}, response time: {}ms",
                        monerod_method, monerod_resp.status(), start.elapsed().as_millis()
                    );
                    return proxy::into_body_from_response(monerod_resp);
                }

                match self.get_proxy_response(request, monerod_resp, monerod_method).await {
                    Ok(response) => Ok(response),
                    Err(e) => {
                        error!(
                            target: LOG_TARGET,
                            "[handle request] '{}' get_proxy_response error: {}, response time: {}ms",
                            monerod_method, e, start.elapsed().as_millis()
                        );
                        Err(e)
                    },
                }
            },
            Err(e) => {
                error!(
                    target: LOG_TARGET,
                    "[handle request] '{}' proxy_request_to_monerod error: {}, response time: {}ms",
                    monerod_method, e, start.elapsed().as_millis()
                );
                Err(e)
            },
        }
    }
}

fn replace_pow_data<T: BorshSerialize>(pow_data: &mut Vec<u8>, monero_data: &T) -> Result<(), MmProxyError> {
    pow_data.clear();
    BorshSerialize::serialize(monero_data, pow_data).map_err(|err| MmProxyError::ConversionError(err.to_string()))
}

#[cfg(test)]
mod test {
    use tari_utilities::ByteArray;

    use super::*;

    #[test]
    fn replace_pow_data_overwrites_existing_template_bytes() {
        let monero_data = FixedByteArray::from_canonical_bytes(&[6, 7, 8]).unwrap();
        let mut expected = Vec::new();
        BorshSerialize::serialize(&monero_data, &mut expected).unwrap();

        let mut pow_data = vec![0xde, 0xad, 0xbe, 0xef];
        replace_pow_data(&mut pow_data, &monero_data).unwrap();
        assert_eq!(pow_data, expected);
    }

    #[tokio::test]
    async fn oversized_monerod_response_clears_the_current_server() {
        use minotari_node_grpc_client::GrpcClientConfig;
        use tari_common::configuration::StringList;

        use crate::{
            block_template_data::BlockTemplateRepository,
            proxy::utils::{
                MAX_MONEROD_RESPONSE_BYTES,
                test::{oversized_content_length, serve_mock_monerod},
            },
        };

        let addr = serve_mock_monerod(oversized_content_length).await;
        let mut config = MergeMiningProxyConfig::default();
        config.monerod_url = StringList::from(vec![format!("http://{addr}")]);
        let consensus_manager = BaseNodeConsensusManager::builder(config.network).build().unwrap();
        let channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:1").connect_lazy();
        let service = InnerService {
            config: Arc::new(config),
            block_templates: BlockTemplateRepository::new(),
            http_client: reqwest::Client::new(),
            base_node_client: BaseNodeGrpcClient::from_channel(channel, &GrpcClientConfig::default()).unwrap(),
            p2pool_client: None,
            initial_sync_achieved: Arc::new(AtomicBool::new(true)),
            current_monerod_server: Arc::new(RwLock::new(MonerodServerSlot::default())),
            last_assigned_monerod_url: Arc::new(RwLock::new(None)),
            randomx_factory: RandomXFactory::new(1),
            consensus_manager,
            wallet_payment_address: TariAddress::default(),
        };

        let request = Request::post("/json_rpc")
            .body(Bytes::from_static(
                br#"{"jsonrpc":"2.0","id":0,"method":"get_version"}"#,
            ))
            .unwrap();
        let err = service
            .proxy_request_to_monerod(request, MonerodMethod::GetVersion)
            .await
            .unwrap_err();

        assert!(matches!(err, MmProxyError::MonerodResponseTooLarge {
            limit: MAX_MONEROD_RESPONSE_BYTES
        }));
        assert!(service.current_monerod_server.read().unwrap().is_unassigned());
        assert_eq!(
            service.last_assigned_monerod_url.read().unwrap().as_deref(),
            Some(format!("http://{addr}").as_str())
        );
    }

    mod regression {
        use std::{convert::Infallible, net::SocketAddr, time::Duration};

        use http_body_util::{BodyExt, Full};
        use hyper::{Method, server::conn::http1, service::service_fn};
        use hyper_util::rt::TokioIo;
        use minotari_app_grpc::{
            authentication::ClientAuthenticationInterceptor,
            tari_rpc::{
                AggregateBody,
                Block as GrpcBlock,
                BlockHeader as GrpcBlockHeader,
                BlockHeaderResponse,
                GetHeaderByHashRequest,
                GetNewBlockRequest,
                GetNewBlockResponse as GrpcGetNewBlockResponse,
                GetNewBlockResult,
                GetTipInfoRequest,
                GetTipInfoResponse,
                MinerData,
                PowAlgo,
                SubmitBlockRequest,
                SubmitBlockResponse,
                pow_algo::PowAlgos,
                sha_p2_pool_client::ShaP2PoolClient,
                sha_p2_pool_server::{ShaP2Pool, ShaP2PoolServer},
            },
        };
        use minotari_app_utilities::parse_miner_input::{
            calculate_block_output_mr_from_grpc_outputs,
            make_test_coinbase_output,
        };
        use minotari_node_grpc_client::GrpcClientConfig;
        use monero::{
            Block as MoneroBlock,
            BlockHeader as MoneroBlockHeader,
            Hash as MoneroHash,
            PublicKey as MoneroPublicKey,
            Transaction,
            TransactionPrefix,
            TxIn,
            TxOut,
            VarInt,
            blockdata::transaction::{ExtraField, SubField, TxOutTarget},
            consensus::{deserialize as monero_deserialize, serialize as monero_serialize},
            util::ringct::{RctSig, RctSigBase, RctType},
        };
        use tari_common::configuration::StringList;
        use tari_common_types::{grpc_authentication::GrpcAuthentication, types::FixedHash};
        use tari_utilities::ByteArray;
        use tokio::net::TcpListener;
        use tonic::{Request as TonicRequest, Response as TonicResponse, Status as TonicStatus};

        use super::*;

        fn build_monero_block_with_nonce(nonce_bytes: Vec<u8>) -> (MoneroBlock, usize) {
            let mut pk_bytes = [0u8; 32];
            pk_bytes[0] = 1;
            let pk = MoneroPublicKey::from_slice(&pk_bytes).unwrap();
            let marker: Vec<u8> = (0..nonce_bytes.len())
                .map(|idx| u8::try_from(idx.checked_rem(251).unwrap_or(0).saturating_add(1)).unwrap_or(1))
                .collect();
            let make_block = |payload: Vec<u8>| MoneroBlock {
                header: MoneroBlockHeader {
                    major_version: VarInt(16),
                    minor_version: VarInt(16),
                    timestamp: VarInt(1_700_000_000),
                    prev_id: MoneroHash::default(),
                    nonce: 0,
                },
                miner_tx: Transaction {
                    prefix: TransactionPrefix {
                        version: VarInt(2),
                        unlock_time: VarInt(60),
                        inputs: vec![TxIn::Gen { height: VarInt(1) }],
                        outputs: vec![TxOut {
                            amount: VarInt(1_000_000),
                            target: TxOutTarget::ToKey { key: pk_bytes },
                        }],
                        extra: ExtraField(vec![SubField::TxPublicKey(pk), SubField::Nonce(payload)]).into(),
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
                },
                tx_hashes: vec![],
            };
            let offset = if marker.is_empty() {
                0
            } else {
                let marked_raw = monero_serialize(&make_block(marker.clone()));
                marked_raw
                    .windows(marker.len())
                    .rposition(|w| w == marker.as_slice())
                    .unwrap()
            };
            (make_block(nonce_bytes), offset)
        }

        async fn body_to_json(resp: Response<ProxyBody>) -> json::Value {
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            json::from_slice(&bytes).unwrap()
        }

        fn shared_test_http_client() -> reqwest::Client {
            static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
                reqwest::Client::builder()
                    .tls_built_in_root_certs(false)
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap()
            });
            CLIENT.clone()
        }

        fn make_service(
            config: MergeMiningProxyConfig,
            base_node_client: BaseNodeGrpcClient,
            p2pool_client: Option<ShaP2PoolGrpcClient>,
            last_assigned: Option<String>,
        ) -> InnerService {
            let consensus_manager = BaseNodeConsensusManager::builder(config.network).build().unwrap();
            InnerService {
                config: Arc::new(config),
                block_templates: BlockTemplateRepository::new(),
                http_client: shared_test_http_client(),
                base_node_client,
                p2pool_client,
                initial_sync_achieved: Arc::new(AtomicBool::new(true)),
                current_monerod_server: Arc::new(RwLock::new(MonerodServerSlot::default())),
                last_assigned_monerod_url: Arc::new(RwLock::new(last_assigned)),
                randomx_factory: RandomXFactory::new(1),
                consensus_manager,
                wallet_payment_address: TariAddress::default(),
            }
        }

        fn lazy_base_node_client() -> BaseNodeGrpcClient {
            let channel = tonic::transport::Endpoint::from_static("http://127.0.0.1:1").connect_lazy();
            BaseNodeGrpcClient::from_channel(channel, &GrpcClientConfig::default()).unwrap()
        }

        async fn spawn_json_monerod<F>(handler: F) -> (SocketAddr, tokio::task::JoinHandle<()>)
        where F: Fn(Method, String, Bytes) -> Response<Full<Bytes>> + Send + Sync + 'static {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let handler = Arc::new(handler);
            let handle = tokio::spawn(async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    let h = handler.clone();
                    tokio::spawn(async move {
                        let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                            let h = h.clone();
                            async move {
                                let method = req.method().clone();
                                let path = req.uri().path().to_string();
                                let bytes = req.into_body().collect().await.unwrap().to_bytes();
                                Ok::<_, Infallible>(h(method, path, bytes))
                            }
                        });
                        let _res = http1::Builder::new().serve_connection(TokioIo::new(tcp), svc).await;
                    });
                }
            });
            (addr, handle)
        }

        struct MockP2Pool {
            address: TariAddress,
            share_difficulty: u64,
            submit_count: Arc<std::sync::atomic::AtomicUsize>,
        }

        #[tonic::async_trait]
        impl ShaP2Pool for MockP2Pool {
            async fn get_new_block(
                &self,
                _request: TonicRequest<GetNewBlockRequest>,
            ) -> Result<TonicResponse<GrpcGetNewBlockResponse>, TonicStatus> {
                let output = make_test_coinbase_output(&self.address, 1_000_000);
                let block_output_mr = calculate_block_output_mr_from_grpc_outputs(std::slice::from_ref(&output))
                    .unwrap()
                    .to_vec();
                let mut core_header = tari_node_components::blocks::BlockHeader::new(0);
                core_header.block_output_mr = FixedHash::try_from(block_output_mr.as_slice()).unwrap();
                let merge_mining_hash = core_header.merge_mining_hash().to_vec();
                let block = GrpcBlock {
                    header: Some(GrpcBlockHeader::from(core_header)),
                    body: Some(AggregateBody {
                        inputs: vec![],
                        outputs: vec![output],
                        kernels: vec![],
                    }),
                };
                Ok(TonicResponse::new(GrpcGetNewBlockResponse {
                    block: Some(GetNewBlockResult {
                        block_hash: vec![0x22; 32],
                        block: Some(block),
                        merge_mining_hash,
                        tari_unique_id: vec![],
                        miner_data: Some(MinerData {
                            target_difficulty: 900_000,
                            reward: 1_000_000,
                            total_fees: 500,
                            algo: Some(PowAlgo {
                                pow_algo: PowAlgos::Randomxm.into(),
                            }),
                        }),
                        vm_key: vec![],
                    }),
                    target_difficulty: self.share_difficulty,
                }))
            }

            async fn submit_block(
                &self,
                _request: TonicRequest<SubmitBlockRequest>,
            ) -> Result<TonicResponse<SubmitBlockResponse>, TonicStatus> {
                self.submit_count.fetch_add(1, Ordering::SeqCst);
                Ok(TonicResponse::new(SubmitBlockResponse {
                    block_hash: vec![0x33; 32],
                }))
            }

            async fn get_tip_info(
                &self,
                _request: TonicRequest<GetTipInfoRequest>,
            ) -> Result<TonicResponse<GetTipInfoResponse>, TonicStatus> {
                Ok(TonicResponse::new(GetTipInfoResponse {
                    node_height: 5,
                    node_tip_hash: vec![0x44; 32],
                    p2pool_rx_height: 3,
                    p2pool_rx_tip_hash: vec![0x55; 32],
                    p2pool_sha_height: 0,
                    p2pool_sha_tip_hash: vec![],
                }))
            }
        }

        async fn spawn_counting_p2pool(
            share_difficulty: u64,
        ) -> (
            ShaP2PoolGrpcClient,
            Arc<std::sync::atomic::AtomicUsize>,
            tokio::task::JoinHandle<()>,
        ) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let submit_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mock = MockP2Pool {
                address: TariAddress::default(),
                share_difficulty,
                submit_count: submit_count.clone(),
            };
            let handle = tokio::spawn(async move {
                let _res = tonic::transport::Server::builder()
                    .add_service(ShaP2PoolServer::new(mock))
                    .serve_with_incoming(tonic::transport::server::TcpIncoming::from(listener))
                    .await;
            });
            let endpoint = tonic::transport::Endpoint::from_shared(format!("http://{addr}")).unwrap();
            let channel = loop {
                if let Ok(ch) = endpoint.connect().await {
                    break ch;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            let client = ShaP2PoolClient::with_interceptor(
                channel,
                ClientAuthenticationInterceptor::create(&GrpcAuthentication::None).unwrap(),
            );
            (client, submit_count, handle)
        }

        async fn spawn_p2pool(share_difficulty: u64) -> (ShaP2PoolGrpcClient, tokio::task::JoinHandle<()>) {
            let (client, _count, handle) = spawn_counting_p2pool(share_difficulty).await;
            (client, handle)
        }

        #[tokio::test]
        async fn dead_first_monerod_fails_over_to_live_second_and_isolates_same_host_ports() {
            let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let closed_addr = closed_listener.local_addr().unwrap();
            drop(closed_listener);

            let (live_addr, live_handle) = spawn_json_monerod(|_method, _path, _body| {
                Response::new(Full::new(Bytes::from_static(
                    br#"{"jsonrpc":"2.0","id":0,"result":{"version":65550,"status":"OK"}}"#,
                )))
            })
            .await;

            // 1. With last_assigned == None, index 0 (live_addr) must be tried first, not skipped to index 1.
            let mut cfg_none = MergeMiningProxyConfig::default();
            cfg_none.monerod_url =
                StringList::from(vec![format!("http://{live_addr}"), format!("http://{closed_addr}")]);
            let svc_none = make_service(cfg_none, lazy_base_node_client(), None, None);
            let req = Request::post("/json_rpc")
                .body(Bytes::from_static(
                    br#"{"jsonrpc":"2.0","id":0,"method":"get_version"}"#,
                ))
                .unwrap();
            let resp = svc_none.clone().handle(MonerodMethod::GetVersion, req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(
                svc_none.current_monerod_server.read().unwrap().assigned_server(),
                Some(format!("http://{live_addr}").as_str())
            );

            // 2. With [closed_addr, live_addr] and last_assigned == Some(live_addr), ECONNREFUSED on closed_addr must
            //    fail over to live_addr instead of qualifying the dead server.
            let mut cfg_failover = MergeMiningProxyConfig::default();
            let closed_url = format!("http://{closed_addr}");
            let live_url = format!("http://{live_addr}");
            cfg_failover.monerod_url = StringList::from(vec![closed_url, live_url.clone()]);
            let svc_failover = make_service(cfg_failover, lazy_base_node_client(), None, Some(live_url.clone()));
            let req2 = Request::post("/json_rpc")
                .body(Bytes::from_static(
                    br#"{"jsonrpc":"2.0","id":0,"method":"get_version"}"#,
                ))
                .unwrap();
            let resp2 = svc_failover
                .clone()
                .handle(MonerodMethod::GetVersion, req2)
                .await
                .unwrap();
            assert_eq!(resp2.status(), StatusCode::OK);
            assert_eq!(
                svc_failover.current_monerod_server.read().unwrap().assigned_server(),
                Some(live_url.as_str())
            );

            // 3. Same-host different-port stale error must NOT clear a newly qualified server on 127.0.0.1.
            let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stall_addr = stall_listener.local_addr().unwrap();
            let stall_url = format!("http://{stall_addr}");
            let stall_handle = tokio::spawn(async move {
                while let Ok((_tcp, _)) = stall_listener.accept().await {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            });
            let mut cfg_ports = MergeMiningProxyConfig::default();
            cfg_ports.monerod_connection_timeout = Duration::from_millis(80);
            cfg_ports.monerod_url = StringList::from(vec![stall_url.clone(), live_url.clone()]);
            let svc_ports = make_service(cfg_ports, lazy_base_node_client(), None, None);
            svc_ports.update_monerod_server_locks(&stall_url);

            let svc_bg = svc_ports.clone();
            let slow_req = tokio::spawn(async move {
                let r = Request::post("/json_rpc")
                    .body(Bytes::from_static(
                        br#"{"jsonrpc":"2.0","id":0,"method":"get_version"}"#,
                    ))
                    .unwrap();
                svc_bg.proxy_request_to_monerod(r, MonerodMethod::GetVersion).await
            });
            tokio::time::sleep(Duration::from_millis(20)).await;
            // Concurrent failover assigns live_url on the same 127.0.0.1 host while slow_req is timing out on
            // stall_url.
            svc_ports.update_monerod_server_locks(&live_url);
            assert!(slow_req.await.unwrap().is_err());
            assert_eq!(
                svc_ports.current_monerod_server.read().unwrap().assigned_server(),
                Some(live_url.as_str()),
                "stale timeout from another port on the same host must not wipe the newly assigned server"
            );

            live_handle.abort();
            stall_handle.abort();
        }

        #[tokio::test]
        async fn cancelled_qualification_probe_clears_busy_qualifying_lock() {
            let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stall_addr = stall_listener.local_addr().unwrap();
            let stall_handle = tokio::spawn(async move {
                let (_socket, _) = stall_listener.accept().await.unwrap();
                futures::future::pending::<()>().await;
            });

            let mut config = MergeMiningProxyConfig::default();
            config.monerod_connection_timeout = Duration::from_secs(5);
            config.monerod_url = StringList::from(vec![format!("http://{stall_addr}")]);
            let service = make_service(config, lazy_base_node_client(), None, None);

            let req = Request::post("/json_rpc")
                .body(Bytes::from_static(
                    br#"{"jsonrpc":"2.0","id":0,"method":"get_version"}"#,
                ))
                .unwrap();
            let timed_out = tokio::time::timeout(
                Duration::from_millis(40),
                service.clone().handle(MonerodMethod::GetVersion, req),
            )
            .await;
            assert!(timed_out.is_err());
            assert!(
                service.current_monerod_server.read().unwrap().is_unassigned(),
                "dropping an in-flight qualification probe must not leave BUSY_QUALIFYING locked"
            );
            stall_handle.abort();
        }

        async fn spawn_template_monerod() -> (SocketAddr, tokio::task::JoinHandle<()>) {
            let seed_for_server = hex::encode([0x11u8; 32]);
            spawn_json_monerod(move |method, _path, body| {
                if method == Method::GET {
                    return Response::new(Full::new(Bytes::from_static(b"{}")));
                }
                let req_json: json::Value = json::from_slice(&body).unwrap_or_default();
                let params = &req_json["params"];
                if params["wallet_address"].as_str() == Some("zero_diff") {
                    return Response::new(Full::new(Bytes::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_json["id"],
                            "result": {
                                "difficulty": 0,
                                "blocktemplate_blob": "00",
                                "blockhashing_blob": "00",
                                "seed_hash": seed_for_server,
                            }
                        })
                        .to_string(),
                    )));
                }
                if params["wallet_address"].as_str() == Some("empty_seed") {
                    return Response::new(Full::new(Bytes::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_json["id"],
                            "result": {
                                "difficulty": 1000,
                                "blocktemplate_blob": "00",
                                "blockhashing_blob": "00",
                                "seed_hash": "",
                            }
                        })
                        .to_string(),
                    )));
                }
                let (nonce_bytes, report_offset) = if let Some(en) = params["extra_nonce"].as_str() {
                    (hex::decode(en).unwrap(), false)
                } else {
                    let rsize = usize::try_from(params["reserve_size"].as_u64().unwrap_or(0)).unwrap();
                    (vec![0u8; rsize], rsize > 0)
                };
                let (block, nonce_offset) = build_monero_block_with_nonce(nonce_bytes);
                let tpl_hex = monero_rx::serialize_monero_block_to_hex(&block).unwrap();
                let hash_hex = monero_rx::create_blockhashing_blob_from_block(&block).unwrap();
                let reserved_offset = if report_offset { nonce_offset } else { 0 };
                Response::new(Full::new(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_json["id"],
                        "result": {
                            "difficulty": 1000,
                            "height": 10,
                            "reserved_offset": reserved_offset,
                            "blocktemplate_blob": tpl_hex,
                            "blockhashing_blob": hash_hex,
                            "seed_hash": seed_for_server,
                            "status": "OK",
                        }
                    })
                    .to_string(),
                )))
            })
            .await
        }

        fn assert_spliced_nonce_roundtrips(resp: &json::Value, len: usize, fill_byte: u8) {
            let offset = usize::try_from(resp["result"]["reserved_offset"].as_u64().unwrap()).unwrap();
            assert!(offset > 0);
            let mut blob_bytes = hex::decode(resp["result"]["blocktemplate_blob"].as_str().unwrap()).unwrap();
            blob_bytes[offset..offset.saturating_add(len)].fill(fill_byte);
            let parsed_block: MoneroBlock = monero_deserialize(&blob_bytes).expect("spliced block must deserialize");
            let parsed_extra = ExtraField::try_parse(&parsed_block.miner_tx.prefix.extra).unwrap();
            let parsed_nonce = parsed_extra
                .0
                .into_iter()
                .find_map(|sf| match sf {
                    SubField::Nonce(n) => Some(n),
                    _ => None,
                })
                .unwrap();
            assert_eq!(parsed_nonce, vec![fill_byte; len]);
        }

        #[tokio::test]
        async fn get_block_template_handles_zero_and_varint_shifted_reserved_offset() {
            let (p2pool_client, p2pool_handle) = spawn_p2pool(400).await;
            let (monerod_addr, monerod_handle) = spawn_template_monerod().await;

            let mut config = MergeMiningProxyConfig::default();
            config.p2pool_enabled = true;
            config.monerod_url = StringList::from(vec![format!("http://{monerod_addr}")]);
            let service = make_service(config, lazy_base_node_client(), Some(p2pool_client), None);

            // 1. extra_nonce without reserve_size -> reserved_offset must remain 0, not 35.
            let req1 = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "tpl-1",
                        "method": "getblocktemplate",
                        "params": { "wallet_address": "ok", "extra_nonce": "01020304" }
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp1 = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::GetBlockTemplate, req1)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(resp1["result"]["reserved_offset"].as_u64(), Some(0));

            // 2. No extra_nonce and no reserve_size -> proxy-only reservation is stripped, so reserved_offset must be
            //    0.
            let req2 = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "tpl-2",
                        "method": "getblocktemplate",
                        "params": { "wallet_address": "ok" }
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp2 = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::GetBlockTemplate, req2)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(resp2["result"]["reserved_offset"].as_u64(), Some(0));

            // 3. Empty extra_nonce alongside reserve_size > 0 preserves CallerReserved offset.
            let req2b = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "tpl-2b",
                        "method": "getblocktemplate",
                        "params": { "wallet_address": "ok", "extra_nonce": "", "reserve_size": 8 }
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp2b = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::GetBlockTemplate, req2b)
                    .await
                    .unwrap(),
            )
            .await;
            assert_spliced_nonce_roundtrips(&resp2b, 8, 0x3c);

            // 4. reserve_size == 100 crosses the 128-byte VarInt boundary when +35 = 135.
            let req3 = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "tpl-3",
                        "method": "getblocktemplate",
                        "params": { "wallet_address": "ok", "reserve_size": 100 }
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp3 = body_to_json(service.handle(MonerodMethod::GetBlockTemplate, req3).await.unwrap()).await;
            assert_spliced_nonce_roundtrips(&resp3, 100, 0x5a);

            monerod_handle.abort();
            p2pool_handle.abort();
        }

        #[tokio::test]
        async fn get_block_template_rejects_zero_difficulty_and_empty_seed_hash() {
            let (p2pool_client, p2pool_handle) = spawn_p2pool(400).await;
            let (monerod_addr, monerod_handle) = spawn_template_monerod().await;
            let mut config = MergeMiningProxyConfig::default();
            config.p2pool_enabled = true;
            config.monerod_url = StringList::from(vec![format!("http://{monerod_addr}")]);
            let service = make_service(config, lazy_base_node_client(), Some(p2pool_client), None);

            for bad_wallet in ["zero_diff", "empty_seed"] {
                let bad_req = Request::post("/json_rpc")
                    .body(Bytes::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": 1,
                            "method": "getblocktemplate",
                            "params": { "wallet_address": bad_wallet }
                        })
                        .to_string(),
                    ))
                    .unwrap();
                let err = service
                    .clone()
                    .handle(MonerodMethod::GetBlockTemplate, bad_req)
                    .await
                    .unwrap_err();
                assert!(matches!(err, MmProxyError::InvalidMonerodResponse(_)), "got {err:?}");
            }

            monerod_handle.abort();
            p2pool_handle.abort();
        }

        async fn insert_high_difficulty_template(service: &InnerService) -> String {
            let core_header = tari_node_components::blocks::BlockHeader::new(0);
            let mm_hash = core_header.merge_mining_hash();
            let (mut low_diff_block, _) = build_monero_block_with_nonce(vec![9, 9, 9, 9]);
            monero_rx::insert_aux_chain_mr_and_info_into_block(&mut low_diff_block, mm_hash.as_slice(), 1, 0).unwrap();
            let low_diff_hex = monero_rx::serialize_monero_block_to_hex(&low_diff_block).unwrap();
            let aux_hashes =
                tari_core::AuxChainHashes::try_from(vec![MoneroHash::from_slice(mm_hash.as_slice())]).unwrap();
            let tpl_data = crate::block_template_data::BlockTemplateDataBuilder::new()
                .monero_seed(FixedByteArray::from_canonical_bytes(&[0x22; 32]).unwrap())
                .tari_block(GrpcBlock {
                    header: Some(GrpcBlockHeader::from(core_header)),
                    body: Some(AggregateBody::default()),
                })
                .tari_miner_data(MinerData {
                    target_difficulty: u64::MAX,
                    reward: 1_000,
                    total_fees: 0,
                    algo: Some(PowAlgo {
                        pow_algo: PowAlgos::Randomxm.into(),
                    }),
                })
                .monero_difficulty(1_000)
                .tari_difficulty(u64::MAX)
                .tari_merge_mining_hash(mm_hash)
                .aux_hashes(aux_hashes.clone())
                .build()
                .unwrap();
            service
                .block_templates
                .save_final_block_template_if_key_unique(crate::block_template_manager::FinalBlockTemplateData {
                    template: tpl_data,
                    target_difficulty: tari_transaction_components::tari_proof_of_work::Difficulty::from_u64(1_000)
                        .unwrap(),
                    blockhashing_blob: String::new(),
                    blocktemplate_blob: low_diff_hex.clone(),
                    aux_chain_hashes: aux_hashes,
                    aux_chain_mr: crate::block_template_manager::AuxChainMr::try_from(mm_hash.to_vec()).unwrap(),
                })
                .await;
            low_diff_hex
        }

        #[tokio::test]
        async fn submit_block_self_select_rejects_unaccepted_blocks_and_preserves_string_id() {
            let mut config = MergeMiningProxyConfig::default();
            config.submit_to_origin = false;
            config.monerod_url = StringList::default();
            let service = make_service(config, lazy_base_node_client(), None, None);

            // 1. Empty params array must return WrongParam error with preserved string id.
            let empty_req = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "share-empty",
                        "method": "submitblock",
                        "params": []
                    })
                    .to_string(),
                ))
                .unwrap();
            let empty_resp = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::SubmitBlock, empty_req)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(empty_resp["id"], json!("share-empty"));
            assert_eq!(
                empty_resp["error"]["code"].as_i64(),
                Some(i64::from(CoreRpcErrorCode::WrongParam.as_i32()))
            );

            // 2. Unknown template in self-select mode must return BlockNotAccepted error, not false status OK.
            let (mut block, _) = build_monero_block_with_nonce(vec![1, 2, 3, 4]);
            monero_rx::insert_aux_chain_mr_and_info_into_block(&mut block, [0x77u8; 32], 1, 0).unwrap();
            let block_hex = monero_rx::serialize_monero_block_to_hex(&block).unwrap();
            let unknown_req = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "share-unknown",
                        "method": "submitblock",
                        "params": [block_hex]
                    })
                    .to_string(),
                ))
                .unwrap();
            let unknown_resp = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::SubmitBlock, unknown_req)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(unknown_resp["id"], json!("share-unknown"));
            assert_eq!(
                unknown_resp["error"]["code"].as_i64(),
                Some(i64::from(CoreRpcErrorCode::BlockNotAccepted.as_i32()))
            );

            // 3. Stored template whose Tari target difficulty is not met in self-select mode must also be rejected.
            let low_diff_hex = insert_high_difficulty_template(&service).await;
            let low_req = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "share-low-diff",
                        "method": "submitblock",
                        "params": [low_diff_hex]
                    })
                    .to_string(),
                ))
                .unwrap();
            let low_resp = body_to_json(service.handle(MonerodMethod::SubmitBlock, low_req).await.unwrap()).await;
            assert_eq!(low_resp["id"], json!("share-low-diff"));
            assert_eq!(
                low_resp["error"]["code"].as_i64(),
                Some(i64::from(CoreRpcErrorCode::BlockNotAccepted.as_i32()))
            );
        }

        async fn spawn_header_base_node() -> (BaseNodeGrpcClient, tokio::task::JoinHandle<()>) {
            use hyper::server::conn::http2;

            struct UnaryHeaderService;
            impl tonic::server::UnaryService<GetHeaderByHashRequest> for UnaryHeaderService {
                type Future = std::future::Ready<Result<TonicResponse<BlockHeaderResponse>, TonicStatus>>;
                type Response = BlockHeaderResponse;

                fn call(&mut self, request: TonicRequest<GetHeaderByHashRequest>) -> Self::Future {
                    let mut hdr = GrpcBlockHeader::from(tari_node_components::blocks::BlockHeader::new(0));
                    hdr.hash = request.into_inner().hash;
                    hdr.height = 777;
                    std::future::ready(Ok(TonicResponse::new(BlockHeaderResponse {
                        header: Some(hdr),
                        reward: 5_000,
                        confirmations: 3,
                        difficulty: 900,
                        num_transactions: 2,
                    })))
                }
            }

            let bn_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let bn_addr = bn_listener.local_addr().unwrap();
            let bn_handle = tokio::spawn(async move {
                while let Ok((tcp, _)) = bn_listener.accept().await {
                    tokio::spawn(async move {
                        let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                            let mut grpc = tonic::server::Grpc::new(tonic::codec::ProstCodec::default());
                            Ok::<_, Infallible>(grpc.unary(UnaryHeaderService, req).await)
                        });
                        let _res = http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                            .serve_connection(TokioIo::new(tcp), svc)
                            .await;
                    });
                }
            });
            let bn_endpoint = tonic::transport::Endpoint::from_shared(format!("http://{bn_addr}")).unwrap();
            let bn_channel = loop {
                if let Ok(ch) = bn_endpoint.connect().await {
                    break ch;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            (
                BaseNodeGrpcClient::from_channel(bn_channel, &GrpcClientConfig::default()).unwrap(),
                bn_handle,
            )
        }

        #[tokio::test]
        async fn get_height_preserves_large_u64_and_header_lookup_falls_back_on_empty_monero_result() {
            let (base_node_client, bn_handle) = spawn_header_base_node().await;
            let (p2pool_client, p2pool_handle) = spawn_p2pool(100).await;

            let large_monero_height = u64::try_from(i64::MAX).unwrap().saturating_add(10);
            let monero_tip_hex = hex::encode([0x66u8; 32]);
            let (monerod_addr, monerod_handle) = spawn_json_monerod(move |_method, path, _body| {
                if path == "/getheight" || path == "/get_height" {
                    Response::new(Full::new(Bytes::from(
                        json!({
                            "height": large_monero_height,
                            "hash": monero_tip_hex,
                            "status": "OK",
                        })
                        .to_string(),
                    )))
                } else {
                    Response::new(Full::new(Bytes::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": "hdr-req-1",
                            "result": {
                                "block_header": { "hash": "" },
                                "status": "Failed"
                            }
                        })
                        .to_string(),
                    )))
                }
            })
            .await;

            let mut config = MergeMiningProxyConfig::default();
            config.monerod_url = StringList::from(vec![format!("http://{monerod_addr}")]);
            let service = make_service(config, base_node_client, Some(p2pool_client), None);

            let get_height_req = Request::get("/getheight").body(Bytes::new()).unwrap();
            let height_resp = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::GetHeight, get_height_req)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(
                height_resp["height"].as_u64(),
                Some(large_monero_height.saturating_add(8))
            );

            let target_hash_hex = hex::encode([0x99u8; 32]);
            let hdr_req = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "hdr-req-1",
                        "method": "getblockheaderbyhash",
                        "params": { "hash": target_hash_hex }
                    })
                    .to_string(),
                ))
                .unwrap();
            let hdr_resp = body_to_json(
                service
                    .handle(MonerodMethod::GetBlockHeaderByHash, hdr_req)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(hdr_resp["id"], json!("hdr-req-1"));
            assert_eq!(hdr_resp["result"]["block_header"]["height"].as_u64(), Some(777));
            assert_eq!(hdr_resp["result"]["block_header"]["hash"], json!(target_hash_hex));
            assert_eq!(hdr_resp["result"]["_aux"]["chains"][0]["id"], json!(TARI_CHAIN_ID));

            monerod_handle.abort();
            p2pool_handle.abort();
            bn_handle.abort();
        }

        #[tokio::test]
        async fn stale_monerod_errors_and_guards_preserve_active_qualification_and_selected_server() {
            use std::sync::atomic::AtomicUsize;

            let gated_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let gated_addr = gated_listener.local_addr().unwrap();
            let gated_url = format!("http://{gated_addr}");
            let probe_accepted = Arc::new(tokio::sync::Notify::new());
            let release_probe = Arc::new(tokio::sync::Notify::new());
            let probe_accepts = Arc::new(AtomicUsize::new(0));
            let probe_accepted_srv = probe_accepted.clone();
            let release_probe_srv = release_probe.clone();
            let probe_accepts_srv = probe_accepts.clone();
            let gated_handle = tokio::spawn(async move {
                while let Ok((tcp, _)) = gated_listener.accept().await {
                    probe_accepts_srv.fetch_add(1, Ordering::SeqCst);
                    probe_accepted_srv.notify_waiters();
                    release_probe_srv.notified().await;
                    drop(tcp);
                }
            });

            let (live_addr, live_handle) = spawn_json_monerod(|_method, _path, _body| {
                Response::new(Full::new(Bytes::from_static(
                    br#"{"jsonrpc":"2.0","id":0,"result":{"version":65550,"status":"OK"}}"#,
                )))
            })
            .await;
            let live_url = format!("http://{live_addr}");
            let stale_url = "http://127.0.0.1:9".to_string();

            let mut config = MergeMiningProxyConfig::default();
            config.monerod_connection_timeout = Duration::from_secs(5);
            config.monerod_url = StringList::from(vec![gated_url.clone(), live_url.clone()]);
            let service = make_service(config, lazy_base_node_client(), None, Some(live_url.clone()));

            let svc_probe = service.clone();
            let probe_task = tokio::spawn(async move {
                let req = Request::post("/json_rpc")
                    .body(Bytes::from_static(
                        br#"{"jsonrpc":"2.0","id":1,"method":"get_version"}"#,
                    ))
                    .unwrap();
                svc_probe.handle(MonerodMethod::GetVersion, req).await
            });

            probe_accepted.notified().await;
            assert_eq!(
                service.current_monerod_server.read().unwrap().qualifying_probe_id(),
                Some(1),
                "probe #1 must hold Qualifying(1)"
            );

            // Late failures from an old request (whether on a prior server, the server being probed, or unattributed)
            // must NOT clear Qualifying(1) or overwrite last_assigned_monerod_url.
            let _err = service.handle_monerod_error_response(
                Some(stale_url.as_str()),
                MmProxyError::MonerodTimeout("stale timeout".to_string()),
            );
            let _err = service.handle_monerod_error_response(
                Some(gated_url.as_str()),
                MmProxyError::MonerodTimeout("stale same-url timeout".to_string()),
            );
            service.clear_current_monerod_server_lock(Some(stale_url.as_str()), None);
            assert_eq!(
                service.current_monerod_server.read().unwrap().qualifying_probe_id(),
                Some(1),
                "late errors must not clobber an active qualification probe"
            );
            assert_eq!(
                service.last_assigned_monerod_url.read().unwrap().as_deref(),
                Some(live_url.as_str()),
                "ignored late errors must not overwrite last_assigned_monerod_url"
            );

            // A second concurrent request must wait on Qualifying(1) rather than starting an overlapping second probe.
            let svc_waiter = service.clone();
            let waiter_task = tokio::spawn(async move {
                let req = Request::post("/json_rpc")
                    .body(Bytes::from_static(
                        br#"{"jsonrpc":"2.0","id":2,"method":"get_version"}"#,
                    ))
                    .unwrap();
                svc_waiter.handle(MonerodMethod::GetVersion, req).await
            });
            tokio::time::sleep(Duration::from_millis(70)).await;
            assert_eq!(
                probe_accepts.load(Ordering::SeqCst),
                1,
                "concurrent waiter must not launch an overlapping probe while Qualifying(1) is active"
            );

            // Release the gated connection so probe #1 fails over to live_url and both requests succeed.
            release_probe.notify_waiters();
            let resp1 = probe_task.await.unwrap().unwrap();
            let resp2 = waiter_task.await.unwrap().unwrap();
            assert_eq!(resp1.status(), StatusCode::OK);
            assert_eq!(resp2.status(), StatusCode::OK);
            assert_eq!(
                service.current_monerod_server.read().unwrap().assigned_server(),
                Some(live_url.as_str())
            );

            gated_handle.abort();
            live_handle.abort();
        }

        #[tokio::test]
        async fn qualifying_guard_probe_tokens_isolate_stale_fail_and_drop() {
            let live_url = "http://127.0.0.1:18081".to_string();
            let stale_url = "http://127.0.0.1:9".to_string();
            let service = make_service(
                MergeMiningProxyConfig::default(),
                lazy_base_node_client(),
                None,
                Some(live_url.clone()),
            );

            let mut stale_guard = QualifyingGuard::try_acquire(&service).expect("must claim probe #1");
            assert_eq!(stale_guard.probe_id, 1);
            assert!(
                QualifyingGuard::try_acquire(&service).is_none(),
                "atomic try_acquire must reject concurrent probe claims"
            );

            // Advance state to Assigned(live_url); stale_guard.fail(...) and complete_with_server(...) must be no-ops.
            service.update_monerod_server_locks(&live_url);
            stale_guard.fail(Some(stale_url.as_str()));
            assert_eq!(
                service.current_monerod_server.read().unwrap().assigned_server(),
                Some(live_url.as_str()),
                "stale probe failure must not clobber a newly selected server"
            );
            assert_eq!(
                service.last_assigned_monerod_url.read().unwrap().as_deref(),
                Some(live_url.as_str())
            );

            // Advance to probe #2, then force-reset and acquire probe #3; dropping #2 must not clear #3.
            service.clear_current_monerod_server_lock(None, Some(live_url.as_str()));
            let guard2 = QualifyingGuard::try_acquire(&service).expect("must claim probe #2");
            service.current_monerod_server.write().unwrap().state = MonerodServerState::Unassigned;
            let mut guard3 = QualifyingGuard::try_acquire(&service).expect("must claim probe #3");
            assert_eq!(guard3.probe_id, 3);
            drop(guard2);
            assert_eq!(
                service.current_monerod_server.read().unwrap().qualifying_probe_id(),
                Some(3),
                "dropping stale guard #2 must not clear active probe #3"
            );
            service.update_monerod_server_locks(&live_url);
            guard3.complete_with_server(&stale_url);
            assert_eq!(
                service.current_monerod_server.read().unwrap().assigned_server(),
                Some(live_url.as_str()),
                "stale probe completion must not overwrite an already-assigned server"
            );
        }

        async fn spawn_submit_base_node() -> (
            BaseNodeGrpcClient,
            Arc<std::sync::atomic::AtomicUsize>,
            tokio::task::JoinHandle<()>,
        ) {
            use hyper::server::conn::http2;

            #[derive(Clone)]
            struct UnarySubmitService {
                count: Arc<std::sync::atomic::AtomicUsize>,
            }
            impl tonic::server::UnaryService<GrpcBlock> for UnarySubmitService {
                type Future = std::future::Ready<Result<TonicResponse<SubmitBlockResponse>, TonicStatus>>;
                type Response = SubmitBlockResponse;

                fn call(&mut self, _request: TonicRequest<GrpcBlock>) -> Self::Future {
                    self.count.fetch_add(1, Ordering::SeqCst);
                    std::future::ready(Ok(TonicResponse::new(SubmitBlockResponse {
                        block_hash: vec![0x88; 32],
                    })))
                }
            }

            let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let svc_count = count.clone();
            let bn_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let bn_addr = bn_listener.local_addr().unwrap();
            let bn_handle = tokio::spawn(async move {
                while let Ok((tcp, _)) = bn_listener.accept().await {
                    let unary = UnarySubmitService {
                        count: svc_count.clone(),
                    };
                    tokio::spawn(async move {
                        let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                            let unary = unary.clone();
                            async move {
                                let mut grpc = tonic::server::Grpc::new(tonic::codec::ProstCodec::default());
                                Ok::<_, Infallible>(grpc.unary(unary, req).await)
                            }
                        });
                        let _res = http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                            .serve_connection(TokioIo::new(tcp), svc)
                            .await;
                    });
                }
            });
            let bn_endpoint = tonic::transport::Endpoint::from_shared(format!("http://{bn_addr}")).unwrap();
            let bn_channel = loop {
                if let Ok(ch) = bn_endpoint.connect().await {
                    break ch;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            (
                BaseNodeGrpcClient::from_channel(bn_channel, &GrpcClientConfig::default()).unwrap(),
                count,
                bn_handle,
            )
        }

        #[tokio::test]
        #[allow(clippy::too_many_lines)]
        async fn p2pool_sub_l1_shares_keep_template_until_full_l1_solution() {
            let (p2pool_client, p2pool_submits, p2pool_handle) = spawn_counting_p2pool(1).await;
            let mut config = MergeMiningProxyConfig::default();
            config.p2pool_enabled = true;
            config.submit_to_origin = false;
            config.monerod_url = StringList::default();
            let service = make_service(config, lazy_base_node_client(), Some(p2pool_client.clone()), None);

            let core_header = tari_node_components::blocks::BlockHeader::new(0);
            let mm_hash = core_header.merge_mining_hash();
            let seed = FixedByteArray::from_canonical_bytes(&[0x22; 32]).unwrap();
            let aux_hashes =
                tari_core::AuxChainHashes::try_from(vec![MoneroHash::from_slice(mm_hash.as_slice())]).unwrap();

            // Deterministically evaluate fixed candidate nonces to obtain two sub-L1 shares and one higher-difficulty
            // L1 block solution on the exact same template.
            let mut candidates: Vec<(String, u64)> = Vec::new();
            for nonce in 0u32..128 {
                let (mut cand_block, _) = build_monero_block_with_nonce(vec![7, 7, 7, 7]);
                cand_block.header.nonce = nonce;
                monero_rx::insert_aux_chain_mr_and_info_into_block(&mut cand_block, mm_hash.as_slice(), 1, 0).unwrap();
                let cand_hex = monero_rx::serialize_monero_block_to_hex(&cand_block).unwrap();
                let monero_data = monero_rx::construct_monero_data(
                    cand_block,
                    seed.clone(),
                    aux_hashes.clone(),
                    mm_hash,
                    CoinbasePrefixMode::for_height(&service.consensus_manager, 0),
                )
                .unwrap();
                let mut hdr_proto = GrpcBlockHeader::from(core_header.clone());
                replace_pow_data(&mut hdr_proto.pow.as_mut().unwrap().pow_data, &monero_data).unwrap();
                let hdr_core: tari_node_components::blocks::BlockHeader = hdr_proto.try_into().unwrap();
                let diff = monero_randomx_difficulty(
                    &hdr_core,
                    &service.randomx_factory,
                    service.consensus_manager.get_genesis_block().hash(),
                    &service.consensus_manager,
                )
                .unwrap()
                .as_u64();
                candidates.push((cand_hex, diff));

                let max_d = candidates.iter().map(|(_, d)| *d).max().unwrap_or(0);
                let low_cnt = candidates.iter().filter(|(_, d)| *d < max_d).count();
                if max_d > 1 && low_cnt >= 2 {
                    break;
                }
            }

            let l1_network_difficulty = candidates.iter().map(|(_, d)| *d).max().unwrap();
            assert!(l1_network_difficulty > 1);
            let sub_l1_shares: Vec<String> = candidates
                .iter()
                .filter(|(_, d)| *d < l1_network_difficulty)
                .take(2)
                .map(|(h, _)| h.clone())
                .collect();
            assert_eq!(sub_l1_shares.len(), 2);
            let share_difficulty = candidates
                .iter()
                .filter(|(_, d)| *d < l1_network_difficulty)
                .map(|(_, d)| *d)
                .min()
                .unwrap();
            let l1_solution_hex = candidates
                .iter()
                .find(|(_, d)| *d == l1_network_difficulty)
                .map(|(h, _)| h.clone())
                .unwrap();

            let save_template = |repo: BlockTemplateRepository| {
                let seed = seed.clone();
                let core_header = core_header.clone();
                let aux_hashes = aux_hashes.clone();
                let tpl_hex = sub_l1_shares[0].clone();
                async move {
                    let tpl_data = crate::block_template_data::BlockTemplateDataBuilder::new()
                        .monero_seed(seed)
                        .tari_block(GrpcBlock {
                            header: Some(GrpcBlockHeader::from(core_header)),
                            body: Some(AggregateBody::default()),
                        })
                        .tari_miner_data(MinerData {
                            target_difficulty: l1_network_difficulty,
                            reward: 1_000,
                            total_fees: 0,
                            algo: Some(PowAlgo {
                                pow_algo: PowAlgos::Randomxm.into(),
                            }),
                        })
                        .monero_difficulty(1_000)
                        .tari_difficulty(share_difficulty)
                        .tari_merge_mining_hash(mm_hash)
                        .aux_hashes(aux_hashes.clone())
                        .build()
                        .unwrap();
                    repo.save_final_block_template_if_key_unique(
                        crate::block_template_manager::FinalBlockTemplateData {
                            template: tpl_data,
                            target_difficulty: tari_transaction_components::tari_proof_of_work::Difficulty::from_u64(
                                share_difficulty,
                            )
                            .unwrap(),
                            blockhashing_blob: String::new(),
                            blocktemplate_blob: tpl_hex,
                            aux_chain_hashes: aux_hashes,
                            aux_chain_mr: crate::block_template_manager::AuxChainMr::try_from(mm_hash.to_vec())
                                .unwrap(),
                        },
                    )
                    .await;
                }
            };

            save_template(service.block_templates.clone()).await;

            // 1. First sub-L1 P2Pool share is accepted AND keeps the template available for other miners.
            let req_sub1 = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "p2pool-sub-1",
                        "method": "submitblock",
                        "params": [&sub_l1_shares[0]]
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp_sub1 = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::SubmitBlock, req_sub1)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(resp_sub1["result"]["status"], json!("OK"));
            assert_eq!(p2pool_submits.load(Ordering::SeqCst), 1);
            assert!(
                service.block_templates.get_final_template(&mm_hash).await.is_some(),
                "sub-L1 P2Pool share must not delete the shared block template"
            );

            // 2. Second sub-L1 share on the same template still finds the template and is submitted to P2Pool.
            let req_sub2 = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "p2pool-sub-2",
                        "method": "submitblock",
                        "params": [&sub_l1_shares[1]]
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp_sub2 = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::SubmitBlock, req_sub2)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(resp_sub2["result"]["status"], json!("OK"));
            assert_eq!(p2pool_submits.load(Ordering::SeqCst), 2);
            assert!(service.block_templates.get_final_template(&mm_hash).await.is_some());

            // 3. Full L1 block solution (`achieved >= network_difficulty`) on the same template is accepted AND evicts
            //    the template immediately.
            let req_l1 = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "p2pool-l1-win",
                        "method": "submitblock",
                        "params": [&l1_solution_hex]
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp_l1 = body_to_json(
                service
                    .clone()
                    .handle(MonerodMethod::SubmitBlock, req_l1)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(resp_l1["result"]["status"], json!("OK"));
            assert_eq!(p2pool_submits.load(Ordering::SeqCst), 3);
            assert!(
                service.block_templates.get_final_template(&mm_hash).await.is_none(),
                "full L1 block solution must evict the solved template immediately"
            );

            // 4. Solo / non-P2Pool mode still removes the template immediately on the first accepted block.
            let (bn_client, bn_submits, bn_handle) = spawn_submit_base_node().await;
            let mut solo_cfg = MergeMiningProxyConfig::default();
            solo_cfg.p2pool_enabled = false;
            solo_cfg.submit_to_origin = false;
            solo_cfg.monerod_url = StringList::default();
            let solo_service = make_service(solo_cfg, bn_client, None, None);
            save_template(solo_service.block_templates.clone()).await;

            let req_solo = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "solo-1",
                        "method": "submitblock",
                        "params": [&sub_l1_shares[0]]
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp_solo = body_to_json(
                solo_service
                    .clone()
                    .handle(MonerodMethod::SubmitBlock, req_solo)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(resp_solo["result"]["status"], json!("OK"));
            assert_eq!(bn_submits.load(Ordering::SeqCst), 1);
            assert!(
                solo_service
                    .block_templates
                    .get_final_template(&mm_hash)
                    .await
                    .is_none(),
                "non-P2Pool solo submission must remove the template immediately"
            );

            // 5. P2Pool mode with `check_tari_difficulty_before_submit = false` does not verify RandomX PoW locally and
            //    therefore keeps the shared template available for subsequent shares.
            let mut unchecked_cfg = MergeMiningProxyConfig::default();
            unchecked_cfg.p2pool_enabled = true;
            unchecked_cfg.submit_to_origin = false;
            unchecked_cfg.check_tari_difficulty_before_submit = false;
            unchecked_cfg.monerod_url = StringList::default();
            let unchecked_service = make_service(unchecked_cfg, lazy_base_node_client(), Some(p2pool_client), None);
            save_template(unchecked_service.block_templates.clone()).await;

            let req_unchecked = Request::post("/json_rpc")
                .body(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": "p2pool-unchecked-1",
                        "method": "submitblock",
                        "params": [&sub_l1_shares[0]]
                    })
                    .to_string(),
                ))
                .unwrap();
            let resp_unchecked = body_to_json(
                unchecked_service
                    .clone()
                    .handle(MonerodMethod::SubmitBlock, req_unchecked)
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(resp_unchecked["result"]["status"], json!("OK"));
            assert_eq!(p2pool_submits.load(Ordering::SeqCst), 4);
            assert!(
                unchecked_service
                    .block_templates
                    .get_final_template(&mm_hash)
                    .await
                    .is_some(),
                "unchecked P2Pool submission must preserve the shared template"
            );

            p2pool_handle.abort();
            bn_handle.abort();
        }
    }
}
