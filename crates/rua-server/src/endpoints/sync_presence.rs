use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::put;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::endpoints::sync::require_sync_enabled;
use crate::errors::ApiError;
use crate::services::device_presence::{clamp_lease_ttl, LeaseReason, PresenceLeaseView};
use crate::state::AppState;

const DEFAULT_LEASE_TTL_MS: u64 = 120_000;

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/sync/presence/leases/{lease_id}",
        put(put_lease).delete(delete_lease),
    )
}

#[derive(Deserialize)]
struct PutLeaseRequest {
    reason: LeaseReason,
    #[serde(default)]
    device_ids: Vec<String>,
    #[serde(default = "default_ttl_ms")]
    ttl_ms: u64,
}

fn default_ttl_ms() -> u64 {
    DEFAULT_LEASE_TTL_MS
}

#[derive(Serialize)]
struct PresenceLeaseResponse {
    #[serde(flatten)]
    lease: PresenceLeaseView,
    accepted: Vec<String>,
    ttl_ms: u64,
}

async fn put_lease(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
    body: Result<Json<PutLeaseRequest>, JsonRejection>,
) -> Response {
    if let Some(response) = require_sync_enabled(&state) {
        return response;
    }
    let Json(body) = match body {
        Ok(body) => body,
        Err(rejection) => {
            return ApiError::BadRequest(format!(
                "invalid presence lease request: {}",
                rejection.body_text()
            ))
            .into_response();
        }
    };
    let ttl_ms = clamp_lease_ttl(body.ttl_ms);
    let lease = match state
        .device_presence
        .upsert_lease(&lease_id, body.reason, body.device_ids, body.ttl_ms)
        .await
    {
        Ok(lease) => lease,
        Err(error) => return ApiError::BadRequest(error.to_string()).into_response(),
    };
    let accepted = lease.device_ids.clone();
    // Keep interests aligned with the new demand before the client reads the
    // Device list, so an accepted remote Device projects as connecting.
    state.device_presence.reconcile().await;
    (
        StatusCode::OK,
        Json(PresenceLeaseResponse {
            lease,
            accepted,
            ttl_ms,
        }),
    )
        .into_response()
}

async fn delete_lease(State(state): State<AppState>, Path(lease_id): Path<String>) -> Response {
    if let Some(response) = require_sync_enabled(&state) {
        return response;
    }
    let released = state.device_presence.release_lease(&lease_id).await;
    state.device_presence.reconcile().await;
    (
        StatusCode::OK,
        Json(serde_json::json!({ "released": released, "lease_id": lease_id })),
    )
        .into_response()
}
