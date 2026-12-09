// Copyright 2025 The Tari Project
// SPDX-License-Identifier: BSD-3-Clause

use std::sync::Arc;

use axum::{
    Extension,
    Json,
    extract::Query,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use log::debug;
use serde::{Deserialize, Serialize};
use tari_core::{
    base_node::rpc::{BaseNodeWalletQueryService, query_service},
    chain_storage::BlockchainBackend,
};
use tonic::service::AxumBody;
use utoipa::ToSchema;

use crate::http::handler::{ErrorResponse, error_handler_with_message};

const LOG_TARGET: &str = "c::base_node::rpc::http::handler::get_mempool_fee_per_gram_stats";

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct GetMempoolFeePerGramStatsQueryParams {
    pub count: u64,
}

#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct FeePerGramStatResponse {
    pub order: u64,
    pub min_fee_per_gram: u64,
    pub avg_fee_per_gram: u64,
    pub max_fee_per_gram: u64,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct GetMempoolFeePerGramStatsResponse {
    pub stats: Vec<FeePerGramStatResponse>,
}

#[utoipa::path(
    get,
    operation_id = "get_mempool_fee_per_gram_stats",
    params(GetMempoolFeePerGramStatsQueryParams),
    path = "/get_mempool_fee_per_gram_stats",
    responses(
        (status = 200, description = "Mempool fee per gram stats returned successfully", body = GetMempoolFeePerGramStatsResponse),
        (status = BAD_REQUEST, description = "Invalid count parameter", body = ErrorResponse, example = json!({"error": "count must be less than or equal to 20"})),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to get mempool stats", body = ErrorResponse, example = json!({"error": "Internal server error"})),
    ),
)]
pub async fn handle<B: BlockchainBackend + 'static>(
    Extension(query_service): Extension<Arc<query_service::Service<B>>>,
    Query(params): Query<GetMempoolFeePerGramStatsQueryParams>,
) -> Result<Response<AxumBody>, (StatusCode, Json<ErrorResponse>)> {
    debug!(target: LOG_TARGET, "Received get_mempool_fee_per_gram_stats request: count={}", params.count);

    let count = usize::try_from(params.count).ok().filter(|&c| c <= 20).ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse::new("count must be less than or equal to 20".to_string())),
        )
    })?;

    let stats = query_service
        .get_mempool_fee_per_gram_stats(count)
        .await
        .map_err(error_handler_with_message)?;

    let response = GetMempoolFeePerGramStatsResponse {
        stats: stats
            .into_iter()
            .map(|s| FeePerGramStatResponse {
                order: s.order,
                min_fee_per_gram: s.min_fee_per_gram.as_u64(),
                avg_fee_per_gram: s.avg_fee_per_gram.as_u64(),
                max_fee_per_gram: s.max_fee_per_gram.as_u64(),
            })
            .collect(),
    };

    let body = Json(response);
    Ok(body.into_response())
}

#[cfg(test)]
mod tests {
    use tari_common::configuration::Network;
    use tari_core::{
        base_node::{StateMachineHandle, state_machine_service::states::StatusInfo},
        chain_storage::async_db::AsyncBlockchainDb,
        mempool::test_utils::mock::create_mempool_service_mock,
        test_helpers::blockchain::create_new_blockchain_with_network,
    };
    use tari_shutdown::Shutdown;
    use tokio::sync::{broadcast, watch};

    use super::*;

    #[tokio::test]
    async fn handle_rejects_count_above_20_with_bad_request() {
        let shutdown = Shutdown::new();
        let (mempool, _mempool_state) = create_mempool_service_mock();
        let db = AsyncBlockchainDb::from(create_new_blockchain_with_network(Network::LocalNet));
        let (state_tx, _state_rx) = broadcast::channel(10);
        let (_status_tx, status_rx) = watch::channel(StatusInfo::new());
        let state_machine = StateMachineHandle::new(state_tx, status_rx, shutdown.to_signal());
        let query_service = Arc::new(query_service::Service::new(db, state_machine, mempool));

        let Err((status, Json(err))) = handle(
            Extension(query_service),
            Query(GetMempoolFeePerGramStatsQueryParams { count: 21 }),
        )
        .await
        else {
            panic!("expected error for count=21");
        };
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let err_json = serde_json::to_value(&err).unwrap();
        assert_eq!(err_json["error"], "count must be less than or equal to 20");
    }
}
