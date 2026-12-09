use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};

use crate::endpoints::sync::{
    require_sync_enabled, PairingFinalizationPhase, PairingFinalizationStatus,
};
use crate::errors::ApiError;
use crate::middleware::AgentExtractorContext;
use crate::state::AppState;
use rua_sync::control_store::{
    PairingFinalizationMarker, PairingFinalizationState, SyncControlStore,
};
use rua_sync::network_merge::NetworkDisplay;
use rua_sync::pairing::PairingPin;
use rua_sync::pairing_orchestrator::{self, PairingOutcome};

/// Stable phase names shared by the durable `pairing_finalization.json`
/// marker and the `[pairing] pairing finalization phase` log line.
///
/// The marker's `last_phase` and the log both take these exact strings, so an
/// operator reconstructs one trace by grepping a single vocabulary ("one set of
/// names, not two"). The phases that fence inbound apply are
/// `clear_sync_node`, `rebind_runtime`, `publish_export`, and
/// `capture_full_export`, in that order.
pub(crate) mod pairing_finalization_phase {
    pub(crate) const VERIFY_EPOCH_CHAIN: &str = "verify_epoch_chain";
    pub(crate) const LOAD_CREDENTIALS: &str = "load_credentials";
    pub(crate) const CLEAR_SYNC_NODE: &str = "clear_sync_node";
    pub(crate) const REBIND_RUNTIME: &str = "rebind_runtime";
    pub(crate) const PUBLISH_EXPORT: &str = "publish_export";
    pub(crate) const CAPTURE_FULL_EXPORT: &str = "capture_full_export";
    pub(crate) const RESTART_RUNTIME: &str = "restart_runtime";
    pub(crate) const SCHEDULE_FIRST_SYNC: &str = "schedule_first_sync";
}

use pairing_finalization_phase as finalization_phase;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/sync/pairing/initiate", post(initiate_pairing))
        .route("/sync/pairing/status", get(pairing_status))
        .route("/sync/pairing/cancel", post(cancel_pairing))
        .route("/sync/pairing/join", post(join_pairing))
        .route(
            "/sync/pairing/finalization/retry",
            post(retry_pairing_finalization),
        )
        .route("/sync/pairing/merge", post(merge_pairing_direction))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingStatusKind {
    Active,
    Expired,
    Consumed,
    Paired,
    Failed,
    None,
}

#[derive(Debug, Clone)]
pub enum PairingResult {
    Paired,
    Failed(String),
}

/// Both group identities shown while the peer chooses a merge direction.
#[derive(Debug, Clone, Serialize)]
pub struct MergePrompt {
    pub local: Option<NetworkDisplay>,
    pub peer: Option<NetworkDisplay>,
}

#[derive(Default)]
pub struct PairingState {
    pub pin: Option<PairingPin>,
    pub initiator_running: bool,
    pub result: Option<PairingResult>,
    pub merge_prompt: Option<MergePrompt>,
}

struct PairingTransaction<'a> {
    state: &'a AppState,
    sync_dir: &'a std::path::Path,
}

impl<'a> PairingTransaction<'a> {
    fn new(state: &'a AppState, sync_dir: &'a std::path::Path) -> Self {
        Self { state, sync_dir }
    }

    async fn commit(&self, outcome: PairingOutcome) -> Result<(), String> {
        handle_pairing_outcome(self.state, outcome, self.sync_dir).await
    }
}

impl PairingState {
    pub fn status(&self) -> PairingStatusKind {
        match &self.pin {
            None => PairingStatusKind::None,
            Some(pin) => match &self.result {
                Some(PairingResult::Paired) => PairingStatusKind::Paired,
                Some(PairingResult::Failed(_)) => PairingStatusKind::Failed,
                None => {
                    if pin.is_consumed() {
                        PairingStatusKind::Consumed
                    } else if pin.is_expired() {
                        PairingStatusKind::Expired
                    } else {
                        PairingStatusKind::Active
                    }
                }
            },
        }
    }
}

#[derive(Serialize)]
struct InitiateResponse {
    pin: String,
    expires_in_secs: u64,
}

#[derive(Serialize)]
struct StatusResponse {
    status: PairingStatusKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    merge: Option<MergePrompt>,
}

#[derive(Deserialize)]
struct JoinRequest {
    pin: String,
}

#[derive(Deserialize)]
struct MergeDirectionRequest {
    pin: String,
    /// `join_peer` (adopt the peer's group) or `keep_mine` (the peer adopts us).
    direction: String,
    /// Device group password of the network being kept.
    password: String,
}

#[derive(Debug, Default, Deserialize)]
struct InitiateRequest {
    /// Required when the listener already belongs to a network: it authorizes
    /// the new epoch that admits the joining Device.
    #[serde(default)]
    password: Option<String>,
}

#[derive(Serialize)]
struct JoinResponse {
    device_public_key: String,
    /// Membership is durable; sync initialization may still be running.
    pairing_finalization: PairingFinalizationStatus,
}

#[derive(Serialize)]
struct PairingFinalizationRetryResponse {
    state: PairingFinalizationPhase,
}

#[derive(Serialize)]
struct CancelResponse {
    cancelled: bool,
}

async fn initiate_pairing(
    state: axum::extract::State<AppState>,
    Extension(_ctx): Extension<AgentExtractorContext>,
    body: Option<Json<InitiateRequest>>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let password = body
        .and_then(|Json(body)| body.password)
        .filter(|password| !password.is_empty());
    let pairing_state = state.pairing_state();

    let mut guard = pairing_state.lock().await;
    if guard.initiator_running {
        return ApiError::Conflict("pairing already in progress".into()).into_response();
    }

    let pin = PairingPin::generate();
    let code = pin.code().to_string();
    let expires = pin.remaining_secs();
    guard.pin = Some(pin);
    guard.initiator_running = true;
    guard.result = None;
    guard.merge_prompt = None;
    drop(guard);

    let ns_opt = state.sync_network_secret.read().unwrap().clone();

    let device_opt = state.sync_device.read().unwrap().clone();
    let sync_dir = state.rua_root.join("sync");

    let device = match &device_opt {
        Some(d) => d.clone(),
        None => match rua_sync::identity::DeviceIdentity::generate_or_load(&state.rua_root) {
            Ok(d) => Arc::new(d),
            Err(e) => {
                let mut g = pairing_state.lock().await;
                g.pin = None;
                g.initiator_running = false;
                return ApiError::Internal(format!("device identity: {e}")).into_response();
            }
        },
    };

    let device_list = {
        let dl_path = sync_dir.join("device_list.json");
        std::fs::read_to_string(&dl_path)
            .ok()
            .and_then(|json| serde_json::from_str::<rua_sync::device_list::DeviceList>(&json).ok())
            .unwrap_or_default()
    };

    let ps = Arc::clone(&pairing_state);
    let state_clone = state.0.clone();
    tokio::spawn(async move {
        let pin_code = {
            let guard = ps.lock().await;
            match &guard.pin {
                Some(p) => p.code().to_string(),
                None => return,
            }
        };

        let result = tokio::time::timeout(
            Duration::from_secs(5 * 60),
            pairing_orchestrator::run_pairing_listener(
                &pin_code,
                ns_opt.as_deref(),
                &device,
                &device_list,
                &sync_dir,
                None,
                password.as_deref(),
            ),
        )
        .await;

        match result {
            Ok(Ok(PairingOutcome::NeedsDirection {
                local_display,
                peer_display,
                ..
            })) => {
                // Both Devices already have different networks. Keep the PIN
                // valid and wait for the connector to choose a merge direction.
                tracing::info!("[pairing] waiting for the connector's merge direction");
                {
                    let mut guard = ps.lock().await;
                    guard.merge_prompt = Some(MergePrompt {
                        local: local_display.clone(),
                        peer: peer_display.clone(),
                    });
                }
                let my_state = pairing_orchestrator::network_state_for(ns_opt.as_deref());
                let my_entry = pairing_orchestrator::current_device_entry(&device_list, &device);
                let merge = tokio::time::timeout(
                    Duration::from_secs(5 * 60),
                    pairing_orchestrator::run_merge_listener(
                        &pin_code,
                        &my_state,
                        &my_entry,
                        &device,
                        &device_list,
                        &sync_dir,
                    ),
                )
                .await;
                match merge {
                    Ok(Ok(handshake)) => {
                        tracing::info!("[pairing] merge handshake completed on listener");
                        {
                            let mut guard = ps.lock().await;
                            if let Some(pin) = guard.pin.as_mut() {
                                let _ = pin.consume();
                            }
                        }
                        let applied = state_clone.apply_network_merge(handshake).await;
                        let mut guard = ps.lock().await;
                        guard.result = Some(match applied {
                            Ok(()) => PairingResult::Paired,
                            Err(error) => PairingResult::Failed(error),
                        });
                        guard.merge_prompt = None;
                        guard.initiator_running = false;
                    }
                    Ok(Err(error)) => {
                        let mut guard = ps.lock().await;
                        guard.result = Some(PairingResult::Failed(error.to_string()));
                        guard.merge_prompt = None;
                        guard.initiator_running = false;
                        tracing::warn!("[pairing] merge listener failed: {error}");
                    }
                    Err(_) => {
                        let mut guard = ps.lock().await;
                        guard.result = Some(PairingResult::Failed(
                            "merge direction was not chosen in time".into(),
                        ));
                        guard.merge_prompt = None;
                        guard.initiator_running = false;
                    }
                }
            }
            Ok(Ok(outcome)) => {
                tracing::info!("[pairing] listener completed successfully");
                {
                    let mut guard = ps.lock().await;
                    if let Some(pin) = guard.pin.as_mut() {
                        let _ = pin.consume();
                    }
                }
                let commit_result = PairingTransaction::new(&state_clone, &sync_dir)
                    .commit(outcome)
                    .await;
                let mut guard = ps.lock().await;
                match commit_result {
                    Ok(()) => {
                        guard.result = Some(PairingResult::Paired);
                    }
                    Err(error) => {
                        guard.result = Some(PairingResult::Failed(error));
                    }
                }
                guard.initiator_running = false;
            }
            Ok(Err(e)) => {
                let mut guard = ps.lock().await;
                guard.result = Some(PairingResult::Failed(e.to_string()));
                guard.initiator_running = false;
                tracing::warn!("[pairing] listener failed: {e}");
            }
            Err(_) => {
                let mut guard = ps.lock().await;
                guard.result = Some(PairingResult::Failed("pairing timed out".into()));
                guard.initiator_running = false;
                tracing::warn!("[pairing] listener timed out after 5 minutes");
            }
        }
    });

    (
        StatusCode::OK,
        Json(InitiateResponse {
            pin: code,
            expires_in_secs: expires,
        }),
    )
        .into_response()
}

async fn pairing_status(
    state: axum::extract::State<AppState>,
    Extension(_ctx): Extension<AgentExtractorContext>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let pairing_state = state.pairing_state();
    let guard = pairing_state.lock().await;

    let status = guard.status();
    let (pin, remaining) = match &guard.pin {
        Some(p) if status == PairingStatusKind::Active => {
            (Some(p.code().to_string()), Some(p.remaining_secs()))
        }
        _ => (None, None),
    };
    let error = match &guard.result {
        Some(PairingResult::Failed(msg)) => Some(msg.clone()),
        _ => None,
    };

    (
        StatusCode::OK,
        Json(StatusResponse {
            status,
            pin,
            remaining_secs: remaining,
            error,
            merge: guard.merge_prompt.clone(),
        }),
    )
        .into_response()
}

async fn cancel_pairing(
    state: axum::extract::State<AppState>,
    Extension(_ctx): Extension<AgentExtractorContext>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let pairing_state = state.pairing_state();
    let mut guard = pairing_state.lock().await;

    let cancelled = guard.pin.is_some();
    guard.pin = None;
    guard.initiator_running = false;
    guard.result = None;
    guard.merge_prompt = None;

    (StatusCode::OK, Json(CancelResponse { cancelled })).into_response()
}

async fn join_pairing(
    state: axum::extract::State<AppState>,
    Extension(_ctx): Extension<AgentExtractorContext>,
    Json(body): Json<JoinRequest>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    if body.pin.len() != 8 || !body.pin.chars().all(|c| c.is_ascii_digit()) {
        return ApiError::BadRequest("pin must be exactly 8 digits".into()).into_response();
    }

    let sync_dir = state.rua_root.join("sync");
    let ns_opt = state.sync_network_secret.read().unwrap().clone();

    let device = match state.sync_device.read().unwrap().clone() {
        Some(d) => d,
        None => match rua_sync::identity::DeviceIdentity::generate_or_load(&state.rua_root) {
            Ok(d) => Arc::new(d),
            Err(e) => {
                return ApiError::Internal(format!("device identity: {e}")).into_response();
            }
        },
    };

    let device_list = {
        let dl_path = sync_dir.join("device_list.json");
        std::fs::read_to_string(&dl_path)
            .ok()
            .and_then(|json| serde_json::from_str::<rua_sync::device_list::DeviceList>(&json).ok())
            .unwrap_or_default()
    };

    match pairing_orchestrator::run_pairing_connector(
        &body.pin,
        ns_opt.as_deref(),
        &device,
        &device_list,
        &sync_dir,
        None,
    )
    .await
    {
        Ok(PairingOutcome::NeedsDirection {
            local_display,
            peer_display,
            ..
        }) => {
            let body = serde_json::json!({
                "detail": "both devices already belong to different networks; choose which network to keep",
                "reason": "needs-direction",
                "local": local_display,
                "peer": peer_display,
            });
            (StatusCode::CONFLICT, Json(body)).into_response()
        }
        Ok(outcome) => {
            let pubkey_hex = hex::encode(device.public_key().as_bytes());

            if let Err(error) = PairingTransaction::new(&state, &sync_dir)
                .commit(outcome)
                .await
            {
                let reason = if error.contains("choose which network") {
                    "needs-direction"
                } else {
                    "network"
                };
                let body = serde_json::json!({
                    "detail": error,
                    "reason": reason,
                });
                return (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response();
            }

            (
                StatusCode::OK,
                Json(JoinResponse {
                    device_public_key: pubkey_hex,
                    pairing_finalization: PairingFinalizationStatus::finalizing(),
                }),
            )
                .into_response()
        }
        Err(e) => {
            let msg = e.to_string();
            tracing::warn!("[pairing] connector failed: {msg}");
            let reason = if msg.contains("authentication failed") || msg.contains("SPAKE2") {
                "wrong-pin"
            } else if msg.contains("device group password is incorrect") {
                "wrong-password"
            } else if msg.contains("choose which network") || msg.contains("different networks") {
                "needs-direction"
            } else if msg.contains("expired") {
                "expired"
            } else {
                "network"
            };
            let body = serde_json::json!({
                "detail": msg,
                "reason": reason,
            });
            (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
        }
    }
}

async fn merge_pairing_direction(
    state: axum::extract::State<AppState>,
    Extension(_ctx): Extension<AgentExtractorContext>,
    Json(body): Json<MergeDirectionRequest>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    if body.pin.len() != 8 || !body.pin.chars().all(|c| c.is_ascii_digit()) {
        return ApiError::BadRequest("pin must be exactly 8 digits".into()).into_response();
    }
    if body.password.is_empty() {
        return ApiError::BadRequest("device group password is required to merge networks".into())
            .into_response();
    }
    let direction = match body.direction.as_str() {
        "join_peer" => rua_sync::network_merge::MergeDirection::JoinPeer,
        "keep_mine" => rua_sync::network_merge::MergeDirection::KeepMine,
        _ => {
            return ApiError::BadRequest("direction must be join_peer or keep_mine".into())
                .into_response();
        }
    };
    let Some(network_secret) = state.sync_network_secret.read().unwrap().clone() else {
        return ApiError::Conflict("this device has no network; enable sync before merging".into())
            .into_response();
    };

    let sync_dir = state.rua_root.join("sync");
    let device = match state.sync_device.read().unwrap().clone() {
        Some(device) => device,
        None => match rua_sync::identity::DeviceIdentity::generate_or_load(&state.rua_root) {
            Ok(device) => Arc::new(device),
            Err(error) => {
                return ApiError::Internal(format!("device identity: {error}")).into_response();
            }
        },
    };
    let device_list = {
        let dl_path = sync_dir.join("device_list.json");
        std::fs::read_to_string(&dl_path)
            .ok()
            .and_then(|json| serde_json::from_str::<rua_sync::device_list::DeviceList>(&json).ok())
            .unwrap_or_default()
    };
    let my_state = pairing_orchestrator::network_state_for(Some(network_secret.as_ref()));
    let my_entry = pairing_orchestrator::current_device_entry(&device_list, &device);

    match pairing_orchestrator::run_merge_connector(
        &body.pin,
        direction,
        &body.password,
        &my_state,
        &my_entry,
        &device,
        &device_list,
        &sync_dir,
    )
    .await
    {
        Ok(handshake) => match state.apply_network_merge(handshake).await {
            Ok(()) => (
                StatusCode::OK,
                Json(JoinResponse {
                    device_public_key: hex::encode(device.public_key().as_bytes()),
                    // The merge handshake still finishes finalization inline.
                    pairing_finalization: PairingFinalizationStatus::none(),
                }),
            )
                .into_response(),
            Err(error) => {
                let body = serde_json::json!({ "detail": error, "reason": "network" });
                (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
            }
        },
        Err(error) => {
            let message = error.to_string();
            tracing::warn!("[pairing] network merge failed: {message}");
            let reason = if message.contains("device group password is incorrect") {
                "wrong-password"
            } else if message.contains("expired") {
                "expired"
            } else if message.contains("authentication failed") || message.contains("SPAKE2") {
                "wrong-pin"
            } else {
                "network"
            };
            let body = serde_json::json!({ "detail": message, "reason": reason });
            (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response()
        }
    }
}

/// Re-run pairing finalization after a failure (or after a crash left a
/// pending marker). There is no automatic retry: the user drives recovery.
///
/// - no marker -> 200 `{state:"none"}` (nothing to do)
/// - already finalizing -> 409 Conflict
/// - `failed` / `pending` marker -> start the background task, 202
async fn retry_pairing_finalization(
    state: axum::extract::State<AppState>,
    Extension(_ctx): Extension<AgentExtractorContext>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }

    let sync_dir = state.rua_root.join("sync");
    let store = SyncControlStore::from_sync_dir(&sync_dir);
    let marker = match store.read_pairing_finalization() {
        Ok(marker) => marker,
        Err(error) => {
            return ApiError::Internal(format!("read pairing_finalization.json: {error}"))
                .into_response();
        }
    };
    let Some(marker) = marker else {
        return (
            StatusCode::OK,
            Json(PairingFinalizationRetryResponse {
                state: PairingFinalizationPhase::None,
            }),
        )
            .into_response();
    };

    // `finalizing` is in flight when the durable marker says so or a task is
    // still running. Anything else (pending/failed) may be retried.
    if marker.state == PairingFinalizationState::Finalizing
        || state
            .pairing_finalization_running
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
    {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "detail": "pairing finalization is already running",
                "state": "finalizing",
            })),
        )
            .into_response();
    }

    let state_for_task = state.0.clone();
    tokio::spawn(async move {
        let state: &AppState = &state_for_task;
        if let Err(error) =
            reinit_sync_after_pairing(state, None, "pairing_finalization_retry").await
        {
            tracing::warn!(%error, "[pairing] retried finalization failed");
        }
    });

    (
        StatusCode::ACCEPTED,
        Json(PairingFinalizationRetryResponse {
            state: PairingFinalizationPhase::Finalizing,
        }),
    )
        .into_response()
}

/// Detect rebuildable sync state left by a previous membership and rebuild it
/// before the new membership facts and finalization marker are persisted.
///
/// A join hands this Device a Device identity and a Network Secret. The blob
/// store, iroh-docs replica and inbox database under `sync/` are valid only for
/// the identity/namespace that produced them; replaying one membership's
/// residue onto another is what leaves inbound content permanently dormant.
/// A missing owner record is treated as "unknown owner": if any previously
/// bound runtime state exists it is rebuilt too, while a clean Device that only
/// enabled the Sync flag (empty database, no bound namespace) is left alone.
async fn rebuild_foreign_sync_state_for_join(
    state: &AppState,
    outcome: &PairingOutcome,
    sync_dir: &std::path::Path,
) -> Result<(), String> {
    let device = rua_sync::identity::DeviceIdentity::generate_or_load(&state.rua_root)
        .map_err(|error| format!("load local Device identity before join: {error}"))?;
    let device_id_short = hex::encode(device.device_id_short());

    let namespace_fingerprint = match outcome {
        PairingOutcome::Joined { network_secret, .. } => {
            rua_sync::control_store::SyncStateOwner::namespace_fingerprint(network_secret)
        }
        PairingOutcome::Shared { .. } | PairingOutcome::PeerAdded { .. } => {
            let secret = rua_sync::identity::NetworkSecret::load(sync_dir)
                .map_err(|error| format!("load Network Secret before join: {error}"))?
                .ok_or_else(|| {
                    "Network Secret is missing before the joined membership can be recorded"
                        .to_string()
                })?;
            rua_sync::control_store::SyncStateOwner::namespace_fingerprint(&secret)
        }
        PairingOutcome::NeedsDirection { .. } => {
            return Err("pairing direction was not chosen".to_string());
        }
    };

    let store = SyncControlStore::from_sync_dir(sync_dir);
    let previous = store
        .read_state_owner()
        .map_err(|error| format!("read sync state owner: {error}"))?;
    let has_previous_runtime_state = store.has_persisted_sync_runtime_state()
        || state
            .sidecar_store
            .bound_network_namespace()
            .ok()
            .flatten()
            .is_some();
    let foreign = match &previous {
        Some(owner) => !owner.matches(&device_id_short, &namespace_fingerprint),
        None => has_previous_runtime_state,
    };

    if foreign {
        tracing::warn!(
            device_id = %device_id_short,
            namespace = %namespace_fingerprint,
            had_owner = previous.is_some(),
            has_previous_runtime_state,
            "[pairing] rebuilding sync state left by a previous membership"
        );
        state.rebuild_sync_state_for_new_membership().await?;
    }

    if foreign || previous.is_none() {
        let owner =
            rua_sync::control_store::SyncStateOwner::new(device_id_short, namespace_fingerprint);
        store
            .write_state_owner(&owner)
            .map_err(|error| format!("persist sync state owner: {error}"))?;
    }
    Ok(())
}

pub async fn handle_pairing_outcome(
    state: &AppState,
    mut outcome: PairingOutcome,
    sync_dir: &std::path::Path,
) -> Result<(), String> {
    if matches!(outcome, PairingOutcome::NeedsDirection { .. }) {
        return Err(
            "both devices already belong to different networks; choose which network to keep"
                .to_string(),
        );
    }

    // The ownership stamp and any rebuild happen before the membership facts
    // and the finalization marker so an interrupted join cannot leave a new
    // membership pointing at a previous membership's sync state.
    rebuild_foreign_sync_state_for_join(state, &outcome, sync_dir).await?;

    {
        let _apply_guard = state.inbound_apply_lock.lock().await;
        let store = rua_sync::control_store::SyncControlStore::from_sync_dir(sync_dir);
        let current = store.read_device_list().map_err(|error| {
            tracing::warn!(%error, "[pairing] failed to read current device_list.json");
            format!("read current device_list.json: {error}")
        })?;
        let device_list = match &mut outcome {
            PairingOutcome::Joined { device_list, .. }
            | PairingOutcome::Shared { device_list, .. }
            | PairingOutcome::PeerAdded { device_list, .. } => device_list,
            PairingOutcome::NeedsDirection { .. } => {
                return Err("pairing direction was not chosen".to_string());
            }
        };

        // The handshake used a captured list; names may have changed while it ran.
        device_list.merge_name_facts_from(&current);
        if let Err(e) = store.write_device_list(device_list) {
            tracing::warn!("[pairing] failed to persist device_list.json: {e}");
            return Err(format!("persist device_list.json: {e}"));
        }

        // A Device that just joined (or re-paired into) a network adopts the
        // Device Group metadata from the peer that owns it. Without this file
        // the Device is a member but the UI still offers to create a group, and
        // leave/remove fail with "device group credential is missing".
        let adopted_device_group = match &outcome {
            PairingOutcome::Joined { device_group, .. }
            | PairingOutcome::PeerAdded { device_group, .. } => device_group.as_ref(),
            PairingOutcome::Shared { .. } | PairingOutcome::NeedsDirection { .. } => None,
        };
        if let Some(adopted) = adopted_device_group {
            let local = store.read_device_group().map_err(|error| {
                tracing::warn!(%error, "[pairing] failed to read device_group.json");
                format!("read device_group.json: {error}")
            })?;
            let persist = rua_sync::pairing_orchestrator::should_persist_adopted_device_group(
                local.as_ref(),
                adopted,
            )
            .map_err(|error| {
                tracing::error!(%error, "[pairing] device group metadata conflict");
                error.to_string()
            })?;
            if persist {
                store.write_device_group(adopted).map_err(|error| {
                    tracing::warn!(%error, "[pairing] failed to persist device_group.json");
                    format!("persist device_group.json: {error}")
                })?;
            } else {
                tracing::info!(
                    "[pairing] keeping existing device_group.json; adopted metadata already matches"
                );
            }
        }
    }

    // Pairing changes eligibility. A new Device joins an active Global
    // Presence immediately; session demand appears only when Global Presence
    // is active for this host profile.
    state.device_presence.on_device_list_changed().await;

    match &outcome {
        PairingOutcome::Joined { .. }
        | PairingOutcome::Shared { .. }
        | PairingOutcome::PeerAdded { .. } => {}
        PairingOutcome::NeedsDirection { .. } => {
            return Err(
                "both devices already belong to different networks; choose which network to keep"
                    .to_string(),
            );
        }
    }

    // Paired means the membership facts above are durable; it does not mean the
    // sync runtime is ready. The marker is the durable record of the
    // outstanding finalization, written before the response returns so an
    // interrupted process can never silently start sync later.
    let store = SyncControlStore::from_sync_dir(sync_dir);
    let marker = PairingFinalizationMarker::pending();
    if let Err(error) = store.write_pairing_finalization(&marker) {
        // Membership is already a committed fact shared with the peer. A marker
        // write failure is surfaced in the logs but must not turn Paired into a
        // failed pairing, which would claim a rollback that never happened.
        tracing::warn!(%error, "[pairing] failed to write pairing finalization marker");
    }

    // Finalization keeps the existing steps and lock ordering but no longer
    // gates the Paired response. Both the joining and the adding Device take
    // this path, so both finish pairing at membership durability.
    state
        .pairing_finalization_running
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let owned_state = state.clone();
    tokio::spawn(async move {
        // The task borrows its own `AppState` clone as `state`; the existing
        // finalization steps only need `&AppState`.
        let state: &AppState = &owned_state;
        if let Err(error) = reinit_sync_after_pairing(state, None, "reinit_after_pairing").await {
            tracing::warn!(
                %error,
                "[pairing] background finalization failed; manual retry required"
            );
        }
    });
    Ok(())
}

/// Run the post-pairing sync initialization.
///
/// Callers run this from a spawned task (a network merge still calls it
/// inline). While a finalization marker exists it is rewritten per phase and
/// removed only when the Device is Ready; a failure leaves the marker `failed`
/// for a manual retry and never rolls membership back.
pub(crate) async fn reinit_sync_after_pairing(
    state: &AppState,
    frozen_export: Option<crate::services::sync_ops::FullExportSnapshot>,
    reason: &'static str,
) -> Result<(), String> {
    let store = SyncControlStore::from_sync_dir(state.rua_root.join("sync"));
    let mut marker = match store.read_pairing_finalization() {
        Ok(marker) => marker,
        Err(error) => {
            tracing::warn!(%error, "[pairing] failed to read pairing finalization marker");
            None
        }
    };

    let result =
        pairing_finalization_steps(state, &store, &mut marker, frozen_export, reason).await;
    match &result {
        Ok(()) => {
            if marker.is_some() {
                if let Err(error) = store.remove_pairing_finalization() {
                    tracing::warn!(
                        %error,
                        "[pairing] failed to remove pairing finalization marker"
                    );
                }
            }
            tracing::info!(reason, "[pairing] sync ready after finalization");
        }
        Err(error) => record_pairing_finalization_failure(&store, &mut marker, error),
    }
    state
        .pairing_finalization_running
        .store(false, std::sync::atomic::Ordering::SeqCst);
    result
}

fn record_pairing_finalization_phase(
    store: &SyncControlStore,
    marker: &mut Option<PairingFinalizationMarker>,
    phase: &str,
) {
    // Emit the same string the marker persists so a single grep follows one
    // finalization across logs and `pairing_finalization.json`. `phase` always
    // comes from `pairing_finalization_phase`, never a second literal.
    tracing::info!(phase = %phase, "[pairing] pairing finalization phase");
    let Some(current) = marker.as_ref() else {
        return;
    };
    let next = current.entering(phase);
    if let Err(error) = store.write_pairing_finalization(&next) {
        tracing::warn!(
            %error,
            phase,
            "[pairing] failed to update pairing finalization marker"
        );
    }
    *marker = Some(next);
}

fn record_pairing_finalization_failure(
    store: &SyncControlStore,
    marker: &mut Option<PairingFinalizationMarker>,
    error: &str,
) {
    let Some(current) = marker.as_ref() else {
        return;
    };
    let next = current.failed(current.last_phase.as_deref(), error);
    if let Err(write_error) = store.write_pairing_finalization(&next) {
        tracing::warn!(
            error = %write_error,
            "[pairing] failed to persist the finalization failure"
        );
    }
    *marker = Some(next);
}

async fn pairing_finalization_steps(
    state: &AppState,
    store: &SyncControlStore,
    marker: &mut Option<PairingFinalizationMarker>,
    frozen_export: Option<crate::services::sync_ops::FullExportSnapshot>,
    reason: &'static str,
) -> Result<(), String> {
    let sync_dir = state.rua_root.join("sync");

    record_pairing_finalization_phase(store, marker, finalization_phase::VERIFY_EPOCH_CHAIN);
    let epoch_chain = state.read_verified_epoch_chain()?;
    state.ensure_epoch_ring_matches_chain(&epoch_chain)?;

    record_pairing_finalization_phase(store, marker, finalization_phase::LOAD_CREDENTIALS);

    let new_ns = match rua_sync::identity::NetworkSecret::load(&sync_dir) {
        Ok(Some(ns)) => Arc::new(ns),
        Ok(None) => {
            tracing::error!("[pairing] network_secret.key not found after pairing");
            return Err("network_secret.key not found after pairing".to_string());
        }
        Err(e) => {
            tracing::error!(error = %e, "[pairing] failed to load network secret");
            return Err(format!("load network secret after pairing: {e}"));
        }
    };

    let new_device = match rua_sync::identity::DeviceIdentity::generate_or_load(&state.rua_root) {
        Ok(d) => Arc::new(d),
        Err(e) => {
            tracing::error!(error = %e, "[pairing] failed to load device identity");
            return Err(format!("load device identity after pairing: {e}"));
        }
    };

    record_pairing_finalization_phase(store, marker, finalization_phase::CLEAR_SYNC_NODE);
    state.clear_sync_node().await;
    let freeze_guard = state.inbound_apply_lock.lock().await;
    // The admission fence stays held until the Bootstrap Full Export is
    // captured; only then may inbound applies and the new runtime start.
    record_pairing_finalization_phase(store, marker, finalization_phase::REBIND_RUNTIME);

    *state.sync_device.write().unwrap() = Some(Arc::clone(&new_device));
    let command_handler = state
        .device_command_handler()
        .ok_or_else(|| "local Device identity is unavailable".to_string())?;
    match rua_sync::endpoint::SyncNode::bind_with_command_handler(
        &sync_dir,
        new_ns.namespace_secret(),
        &new_device,
        None,
        command_handler,
    )
    .await
    {
        Ok(n) => {
            {
                let dl_path = sync_dir.join("device_list.json");
                if let Some(device_list) = std::fs::read_to_string(&dl_path).ok().and_then(|json| {
                    serde_json::from_str::<rua_sync::device_list::DeviceList>(&json).ok()
                }) {
                    let my_pubkey = *new_device.public_key().as_bytes();
                    for entry in &device_list.devices {
                        if entry.public_key == my_pubkey {
                            continue;
                        }
                        if let Ok(peer_pk) = iroh::PublicKey::from_bytes(&entry.public_key) {
                            let peer_addr = match n
                                .network_runtime()
                                .resolve_peer_addr(peer_pk)
                                .await
                            {
                                Ok(Some(peer_addr)) => peer_addr,
                                Ok(None) => iroh::EndpointAddr::new(peer_pk),
                                Err(error) => {
                                    tracing::warn!(
                                        peer = %peer_pk.fmt_short(),
                                        error = %error,
                                        "[pairing] peer address resolver failed; using Address Lookup"
                                    );
                                    iroh::EndpointAddr::new(peer_pk)
                                }
                            };
                            if let Err(e) = n.register_peer(peer_addr).await {
                                tracing::warn!(error = %e, "[pairing] failed to register peer");
                            } else {
                                tracing::info!(peer = %peer_pk.fmt_short(), "[pairing] registered peer");
                            }
                        }
                    }
                }
            }

            state.install_sync_node(n).await;
        }
        Err(e) => {
            tracing::warn!(error = %e, "[pairing] SyncNode rebind failed");
            return Err(format!("sync node rebind after pairing: {e}"));
        }
    }

    *state.sync_network_secret.write().unwrap() = Some(new_ns);
    *state.sync_device.write().unwrap() = Some(new_device);

    // Epoch manifests live at a namespace-derived plaintext key so Devices
    // still on an older epoch can enumerate and verify the chain.
    record_pairing_finalization_phase(store, marker, finalization_phase::PUBLISH_EXPORT);
    state.publish_epoch_manifests(&epoch_chain).await;

    record_pairing_finalization_phase(store, marker, finalization_phase::CAPTURE_FULL_EXPORT);
    let frozen_export = match frozen_export {
        Some(snapshot) => snapshot,
        None => crate::services::sync_ops::capture_full_export_v4_bootstrap(state)
            .await
            .ok_or_else(|| "capture pre-pair Full Export state".to_string())?,
    };
    drop(freeze_guard);

    record_pairing_finalization_phase(store, marker, finalization_phase::RESTART_RUNTIME);
    state.sync_runtime.shutdown_unavailable().await;
    if let Err(e) = state.ensure_sync_runtime_active().await {
        tracing::warn!(
            reason = e.reason(),
            detail = e.detail(),
            "[pairing] sync runtime restart failed after pairing"
        );
        return Err(format!(
            "sync runtime restart after pairing: {}",
            e.detail()
        ));
    }

    tracing::info!("[pairing] sync subsystem reinitialized after pairing");

    record_pairing_finalization_phase(store, marker, finalization_phase::SCHEDULE_FIRST_SYNC);
    schedule_post_pairing_full_export(state, reason, frozen_export);

    Ok(())
}

async fn run_bootstrap_export(
    state: &AppState,
    snapshot: crate::services::sync_ops::FullExportSnapshot,
) -> bool {
    use crate::services::sync_ops;

    sync_ops::publish_full_export_snapshot(state, snapshot).await
}

fn schedule_post_pairing_full_export(
    state: &AppState,
    reason: &'static str,
    snapshot: crate::services::sync_ops::FullExportSnapshot,
) {
    let state = state.clone();
    tokio::spawn(async move {
        tracing::info!(
            reason,
            "[pairing] scheduling background v4 bootstrap export"
        );
        let exported = run_bootstrap_export(&state, snapshot).await;
        tracing::info!(
            reason,
            exported,
            "[pairing] background v4 bootstrap export completed"
        );
        if exported {
            match crate::sync_cycle::run_first_sync_cycle_to_all_device_list_peers(
                &state.sync_node,
                &state.rua_root.join("sync"),
            )
            .await
            {
                Ok(result) => tracing::info!(
                    reason,
                    attempted = result.attempted,
                    succeeded = result.succeeded,
                    failed = result.failed,
                    events_sent = result.events_sent,
                    events_received = result.events_received,
                    already_syncing_retries = result.already_syncing_retries,
                    "[pairing] First Sync Cycle completed"
                ),
                Err(error) => tracing::warn!(
                    reason,
                    error = %error,
                    "[pairing] First Sync Cycle failed"
                ),
            }
        }
    });
}
