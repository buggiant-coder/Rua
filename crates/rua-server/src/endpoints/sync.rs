use std::sync::Arc;

use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};

use serde::{Deserialize, Serialize};

use crate::errors::ApiError;
use crate::state::AppState;

pub fn require_sync_enabled(state: &AppState) -> Option<Response> {
    if !state.sync_enabled.load(Ordering::SeqCst) {
        Some(error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_enabled",
            "sync is disabled; enable via POST /sync/enable".into(),
        ))
    } else {
        None
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/sync/cycle", post(trigger_sync_cycle))
        .route("/sync/cycle/target", post(trigger_targeted_sync_cycle))
        .route(
            "/sync/scheduled-background",
            post(trigger_scheduled_background_sync),
        )
        .route("/sync/conflicts", get(get_conflict_history))
        .route("/sync/conflicts/recent", get(get_recent_conflicts))
        .route(
            "/sync/conflict-policy",
            get(get_conflict_policy).put(set_conflict_policy),
        )
        .route(
            "/sync/power-policy",
            get(get_power_policy).put(set_power_policy),
        )
        .route("/sync/conflicts/pending", get(get_pending_conflicts))
        .route("/sync/conflicts/resolve", post(resolve_conflict))
        .route("/sync/enable", post(enable_sync))
        .route("/sync/network/create", post(create_sync_network))
        .route("/sync/network/reset", post(reset_sync_network))
        .route("/sync/disable", post(disable_sync))
        .route("/sync/config", get(get_sync_config))
        .route("/sync/status", get(get_sync_status))
        .route("/sync/diagnostics", get(get_sync_diagnostics))
        .route("/sync/inbox/retry-failed", post(retry_failed_inbox))
        .route("/sync/repair/scan", post(repair_scan_inbox))
        .route("/sync/repair/full-export", post(repair_full_export))
}

#[derive(Serialize)]
struct SyncCycleResponse {
    events_received: usize,
    events_sent: usize,
    peer_node_id: String,
    duration_ms: u64,
    transport_duration_ms: u64,
    local_apply_duration_ms: u64,
    conflicts_detected: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair: Option<SyncRepairScanResponse>,
}

#[derive(Deserialize)]
struct TargetedSyncCycleRequest {
    target_device_id: String,
}

#[derive(Serialize)]
struct ScheduledBackgroundSyncResponse {
    action: &'static str,
    host_profile: rua_sync::power_policy::SyncRuntimeHostProfile,
    scheduled: bool,
    duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    events_received: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer_node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conflicts_detected: Option<usize>,
}

#[derive(Serialize)]
struct SyncErrorResponse {
    reason: &'static str,
    detail: String,
}

#[derive(Serialize)]
struct SyncRepairFullExportResponse {
    exported: bool,
}

#[derive(Serialize)]
struct RetryFailedInboxResponse {
    retried: usize,
}

fn error_response(status: StatusCode, reason: &'static str, detail: String) -> Response {
    (status, Json(SyncErrorResponse { reason, detail })).into_response()
}

fn sync_runtime_error_response(
    error: crate::sync_runtime_controller::SyncRuntimeError,
) -> Response {
    let status = match error.reason() {
        "not_paired" | "runtime_suspended" | "runtime_unavailable" => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    error_response(status, error.reason(), error.detail().to_string())
}

async fn trigger_sync_cycle(state: axum::extract::State<AppState>) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let start = std::time::Instant::now();
    let app_state = state.0.clone();
    let result = app_state
        .sync_runtime
        .trigger_manual_sync({
            let app_state = app_state.clone();
            move || async move { app_state.build_sync_runtime_parts().await }
        })
        .await;
    let transport_duration_ms = start.elapsed().as_millis() as u64;

    match result {
        Ok(cycle_result) => {
            let local_apply_started = std::time::Instant::now();
            let report = match app_state.repair_scan_and_drain_sync_inbox_staged().await {
                Ok(report) if report.errors.is_empty() => report,
                Ok(report) => {
                    let local_apply_duration_ms = local_apply_started.elapsed().as_millis() as u64;
                    record_sync_now_diagnostics(
                        &app_state,
                        Some(cycle_result.peer_node_id.clone()),
                        rua_sync::stage_diagnostics::SyncStageStatus::Success,
                        rua_sync::stage_diagnostics::SyncNowLocalCompletionStatus::Failure,
                        transport_duration_ms,
                        local_apply_duration_ms,
                        start.elapsed().as_millis() as u64,
                        Some(rua_sync::stage_diagnostics::SyncFailureStage::RepairScan),
                    );
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "repair_scan_failed",
                        format!(
                            "Repair Scan completed with {} error(s): {}",
                            report.errors.len(),
                            report.errors.join("; ")
                        ),
                    );
                }
                Err(crate::sync_inbound_apply::LocalSyncCompletionError::RepairScan(error)) => {
                    let local_apply_duration_ms = local_apply_started.elapsed().as_millis() as u64;
                    record_sync_now_diagnostics(
                        &app_state,
                        Some(cycle_result.peer_node_id.clone()),
                        rua_sync::stage_diagnostics::SyncStageStatus::Success,
                        rua_sync::stage_diagnostics::SyncNowLocalCompletionStatus::Failure,
                        transport_duration_ms,
                        local_apply_duration_ms,
                        start.elapsed().as_millis() as u64,
                        Some(rua_sync::stage_diagnostics::SyncFailureStage::RepairScan),
                    );
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "repair_scan_failed",
                        error.to_string(),
                    );
                }
                Err(crate::sync_inbound_apply::LocalSyncCompletionError::InboxDrain(error)) => {
                    let local_apply_duration_ms = local_apply_started.elapsed().as_millis() as u64;
                    record_sync_now_diagnostics(
                        &app_state,
                        Some(cycle_result.peer_node_id.clone()),
                        rua_sync::stage_diagnostics::SyncStageStatus::Success,
                        rua_sync::stage_diagnostics::SyncNowLocalCompletionStatus::Failure,
                        transport_duration_ms,
                        local_apply_duration_ms,
                        start.elapsed().as_millis() as u64,
                        Some(rua_sync::stage_diagnostics::SyncFailureStage::InboundInbox),
                    );
                    return error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "inbox_drain_failed",
                        error.to_string(),
                    );
                }
            };
            let local_apply_duration_ms = local_apply_started.elapsed().as_millis() as u64;
            record_sync_now_diagnostics(
                &app_state,
                Some(cycle_result.peer_node_id.clone()),
                rua_sync::stage_diagnostics::SyncStageStatus::Success,
                rua_sync::stage_diagnostics::SyncNowLocalCompletionStatus::Success,
                transport_duration_ms,
                local_apply_duration_ms,
                start.elapsed().as_millis() as u64,
                None,
            );
            let resp = SyncCycleResponse {
                events_received: cycle_result.events_received,
                events_sent: cycle_result.events_sent,
                peer_node_id: cycle_result.peer_node_id,
                duration_ms: start.elapsed().as_millis() as u64,
                transport_duration_ms,
                local_apply_duration_ms,
                conflicts_detected: cycle_result.conflicts.len(),
                repair: Some(SyncRepairScanResponse::from(report)),
            };
            (StatusCode::OK, Json(resp)).into_response()
        }
        Err(e) => {
            let selected_peer_node_id =
                crate::sync_cycle::load_transport_stats(&app_state.rua_root.join("sync"))
                    .last_cycle
                    .as_ref()
                    .map(|cycle| cycle.peer_node_id.clone());
            record_sync_now_diagnostics(
                &app_state,
                selected_peer_node_id,
                rua_sync::stage_diagnostics::SyncStageStatus::Failure,
                rua_sync::stage_diagnostics::SyncNowLocalCompletionStatus::NotStarted,
                transport_duration_ms,
                0,
                start.elapsed().as_millis() as u64,
                Some(rua_sync::stage_diagnostics::SyncFailureStage::Transport),
            );
            if e.reason() == "cycle_failed" {
                let detail = e.detail().to_string();
                let reason = if detail.contains("not_paired") {
                    "not_paired"
                } else if detail.contains("no_eligible_peer") {
                    "no_eligible_peer"
                } else if detail.contains("Timeout") || detail.contains("timeout") {
                    "timeout"
                } else {
                    "peer_unreachable"
                };
                let status = if reason == "not_paired" || reason == "no_eligible_peer" {
                    StatusCode::UNPROCESSABLE_ENTITY
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                };
                error_response(status, reason, detail)
            } else {
                sync_runtime_error_response(e)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_sync_now_diagnostics(
    state: &AppState,
    selected_peer_node_id: Option<String>,
    transport_status: rua_sync::stage_diagnostics::SyncStageStatus,
    local_completion_status: rua_sync::stage_diagnostics::SyncNowLocalCompletionStatus,
    transport_duration_ms: u64,
    local_apply_duration_ms: u64,
    duration_ms: u64,
    failure_stage: Option<rua_sync::stage_diagnostics::SyncFailureStage>,
) {
    state
        .sync_stage_recorder
        .record_sync_now(rua_sync::stage_diagnostics::SyncNowStageSample {
            completed_at_ms: rua_sync::stage_diagnostics::wall_now_ms(),
            selected_peer_node_id,
            transport_status,
            local_completion_status,
            transport_duration_ms,
            local_apply_duration_ms,
            duration_ms,
            failure_stage,
        });
}

async fn trigger_targeted_sync_cycle(
    state: axum::extract::State<AppState>,
    Json(body): Json<TargetedSyncCycleRequest>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let start = std::time::Instant::now();
    let app_state = state.0.clone();
    if let Err(error) = app_state
        .sync_runtime
        .ensure_active({
            let app_state = app_state.clone();
            move || async move { app_state.build_sync_runtime_parts().await }
        })
        .await
    {
        return sync_runtime_error_response(error);
    }

    let result = crate::sync_cycle::run_sync_cycle_to_device_id(
        &app_state.sync_node,
        &app_state.rua_root.join("sync"),
        &body.target_device_id,
    )
    .await;
    let duration_ms = start.elapsed().as_millis() as u64;

    match result {
        Ok(cycle_result) => {
            let resp = SyncCycleResponse {
                events_received: cycle_result.events_received,
                events_sent: cycle_result.events_sent,
                peer_node_id: cycle_result.peer_node_id,
                duration_ms,
                transport_duration_ms: duration_ms,
                local_apply_duration_ms: 0,
                conflicts_detected: cycle_result.conflicts.len(),
                repair: None,
            };
            (StatusCode::OK, Json(resp)).into_response()
        }
        Err(detail) => {
            let reason = if detail.contains(crate::sync_cycle::SYNC_CYCLE_QUEUE_TIMEOUT) {
                crate::sync_cycle::SYNC_CYCLE_QUEUE_TIMEOUT
            } else if detail.contains(crate::sync_cycle::SYNC_CYCLE_DEADLINE_TIMEOUT) {
                crate::sync_cycle::SYNC_CYCLE_DEADLINE_TIMEOUT
            } else if detail.contains("not_paired") {
                "not_paired"
            } else if detail.contains("target device not found")
                || detail.contains("invalid target device id")
                || detail.contains("target device is this device")
            {
                "invalid_target"
            } else if detail.contains("Timeout") || detail.contains("timeout") {
                "timeout"
            } else {
                "peer_unreachable"
            };
            let status = if reason == crate::sync_cycle::SYNC_CYCLE_QUEUE_TIMEOUT
                || reason == crate::sync_cycle::SYNC_CYCLE_DEADLINE_TIMEOUT
            {
                StatusCode::SERVICE_UNAVAILABLE
            } else if reason == "invalid_target" || reason == "not_paired" {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            error_response(status, reason, detail)
        }
    }
}

async fn trigger_scheduled_background_sync(state: axum::extract::State<AppState>) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }

    let host_profile = state.sync_runtime_host_profile();
    if host_profile != rua_sync::power_policy::SyncRuntimeHostProfile::MobileApk {
        return (
            StatusCode::ACCEPTED,
            Json(ScheduledBackgroundSyncResponse {
                action: "unsupported_host_profile",
                host_profile,
                scheduled: false,
                duration_ms: 0,
                events_received: None,
                peer_node_id: None,
                conflicts_detected: None,
            }),
        )
            .into_response();
    }

    let policy = state.effective_sync_power_policy();
    if !policy.allow_background_scheduled_sync {
        return (
            StatusCode::ACCEPTED,
            Json(ScheduledBackgroundSyncResponse {
                action: "scheduled_sync_disabled",
                host_profile,
                scheduled: false,
                duration_ms: 0,
                events_received: None,
                peer_node_id: None,
                conflicts_detected: None,
            }),
        )
            .into_response();
    }

    let start = std::time::Instant::now();
    let app_state = state.0.clone();
    let result = app_state
        .sync_runtime
        .trigger_scheduled_background_sync_with_suspend(
            {
                let app_state = app_state.clone();
                move || async move { app_state.build_sync_runtime_parts().await }
            },
            policy.allow_background_runtime || app_state.foreground_operations.has_active(),
            {
                let app_state = app_state.clone();
                move || async move {
                    app_state.suspend_device_network_runtime().await;
                }
            },
        )
        .await;
    let duration_ms = start.elapsed().as_millis() as u64;

    match result {
        Ok(cycle_result) => (
            StatusCode::OK,
            Json(ScheduledBackgroundSyncResponse {
                action: "scheduled_sync_completed",
                host_profile,
                scheduled: true,
                duration_ms,
                events_received: Some(cycle_result.events_received),
                peer_node_id: Some(cycle_result.peer_node_id),
                conflicts_detected: Some(cycle_result.conflicts.len()),
            }),
        )
            .into_response(),
        Err(e) => {
            tracing::warn!(
                reason = e.reason(),
                detail = e.detail(),
                "[sync] scheduled background sync attempt failed"
            );
            sync_runtime_error_response(e)
        }
    }
}

#[derive(Serialize)]
struct ConflictHistoryResponse {
    conflicts: Vec<rua_sync::conflict::ConflictRecord>,
    count: usize,
}

async fn get_conflict_history(state: axum::extract::State<AppState>) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }

    let conflicts: Vec<rua_sync::conflict::ConflictRecord> = Vec::new();
    let count = conflicts.len();
    (
        StatusCode::OK,
        Json(ConflictHistoryResponse { conflicts, count }),
    )
        .into_response()
}

#[derive(Serialize)]
struct RecentConflictEntry {
    id: usize,
    target_id: String,
    before_value: String,
    after_value: String,
    originating_device: String,
    hlc: String,
    observed_at: u64,
}

#[derive(Serialize)]
struct RecentConflictsResponse {
    conflicts: Vec<RecentConflictEntry>,
    count: usize,
}

async fn get_recent_conflicts(state: axum::extract::State<AppState>) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }

    let conflicts: Vec<RecentConflictEntry> = Vec::new();
    let count = conflicts.len();
    (
        StatusCode::OK,
        Json(RecentConflictsResponse { conflicts, count }),
    )
        .into_response()
}

use std::sync::atomic::Ordering;

/// Public projection of the durable pairing-finalization marker.
///
/// Orthogonal to `paired` / `membership`: it only says whether sync
/// initialization after Paired is outstanding (`finalizing`) or stopped
/// (`failed`). `none` means nothing is outstanding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PairingFinalizationPhase {
    None,
    Finalizing,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PairingFinalizationStatus {
    pub state: PairingFinalizationPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl PairingFinalizationStatus {
    pub(crate) fn none() -> Self {
        Self {
            state: PairingFinalizationPhase::None,
            last_phase: None,
            last_error: None,
        }
    }

    pub(crate) fn finalizing() -> Self {
        Self {
            state: PairingFinalizationPhase::Finalizing,
            last_phase: None,
            last_error: None,
        }
    }

    /// Project the durable marker onto the public status object.
    ///
    /// A `pending` marker already means the background task has not finished,
    /// so it projects as `finalizing`; only `failed` is surfaced as `failed`.
    pub(crate) fn from_marker(
        marker: Option<rua_sync::control_store::PairingFinalizationMarker>,
    ) -> Self {
        use rua_sync::control_store::PairingFinalizationState as MarkerState;
        match marker {
            None => Self::none(),
            Some(marker) => match marker.state {
                MarkerState::Pending | MarkerState::Finalizing => Self {
                    state: PairingFinalizationPhase::Finalizing,
                    last_phase: marker.last_phase,
                    last_error: None,
                },
                MarkerState::Failed => Self {
                    state: PairingFinalizationPhase::Failed,
                    last_phase: marker.last_phase,
                    last_error: marker.last_error,
                },
            },
        }
    }
}

/// Read the durable finalization marker for status/retry projections.
pub(crate) fn read_pairing_finalization_status(state: &AppState) -> PairingFinalizationStatus {
    let store =
        rua_sync::control_store::SyncControlStore::from_sync_dir(state.rua_root.join("sync"));
    PairingFinalizationStatus::from_marker(store.read_pairing_finalization().ok().flatten())
}

#[derive(Serialize)]
struct SyncStatusResponse {
    enabled: bool,
    paired: bool,
    membership: crate::sync_network::SyncNetworkMembership,
    /// Orthogonal to `paired`: membership is durable while sync may still be
    /// initializing (or its initialization may have failed).
    pairing_finalization: PairingFinalizationStatus,
    peer_count: usize,
    host_profile: rua_sync::power_policy::SyncRuntimeHostProfile,
    effective_power_policy: rua_sync::power_policy::EffectiveSyncPowerPolicy,
}

#[derive(Serialize)]
struct SyncConfigResponse {
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_group: Option<DeviceGroupInfo>,
}

#[derive(Serialize)]
struct SyncDiagnosticsResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    device_network: Option<rua_device_network::DeviceNetworkDiagnostics>,
    host_profile: rua_sync::power_policy::SyncRuntimeHostProfile,
    policy: Option<rua_sync::power_policy::SyncPowerPolicyConfig>,
    effective_policy: rua_sync::power_policy::EffectiveSyncPowerPolicy,
    runtime_state: crate::sync_runtime_controller::SyncRuntimeEffectiveStatus,
    background_grace: crate::sync_runtime_controller::SyncRuntimeBackgroundGraceStatus,
    warm_suspended: bool,
    scheduled: SyncScheduledDiagnostics,
    identity: SyncIdentityDiagnostics,
    inbox: rua_sync::inbound_inbox::InboxDiagnostics,
    merge: rua_sync::sidecar::SidecarDiagnostics,
    progress: SyncProgressDiagnostics,
    transport: crate::sync_cycle::SyncTransportStatsState,
    blob: rua_sync::sync_blob_store::BlobDownloadDiagnostics,
    stages: rua_sync::stage_diagnostics::SyncStageDiagnosticsSnapshot,
    peers: crate::sync_cycle::PeerHealthDiagnostics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum SyncProgressState {
    Disabled,
    NotPaired,
    IdentityMismatch,
    Syncing,
    UpToDate,
    ApplyingChanges,
    WaitingForContent,
    WaitingForDevice,
    NeedsAttention,
}

#[derive(Serialize)]
struct SyncProgressDiagnostics {
    state: SyncProgressState,
    is_caught_up: bool,
    apply_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_lane: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_lane: Option<&'static str>,
    pending_inbound: u64,
    retryable_inbound: u64,
    dormant_inbound: u64,
    failed_inbound: u64,
    pending_conflicts: usize,
    /// First dormant entry's `last_error`, so "waiting for content" is never
    /// shown without the concrete reason behind it.
    #[serde(skip_serializing_if = "Option::is_none")]
    dormant_last_error: Option<String>,
    /// Only set when the dormant error is one an operator has to act on
    /// (authentication/key rejection or an unreadable local replica store)
    /// rather than ordinary content that has not arrived yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    dormant_failure: Option<SyncDormantFailureKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_cycle_status: Option<crate::sync_cycle::SyncTransportCycleStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum SyncDormantFailureKind {
    /// The peer/namespace rejected this Device or its keys.
    Authentication,
    /// The dormant content names a replica payload this store cannot read.
    UnreadableContent,
}

impl SyncDormantFailureKind {
    fn classify(error: &str) -> Option<Self> {
        let error = error.to_ascii_lowercase();
        const AUTHENTICATION: [&str; 6] = [
            "authentication failed",
            "signature",
            "decrypt",
            "content key",
            "not authorized",
            "unknown device signer",
        ];
        const UNREADABLE: [&str; 5] = [
            "read replica log blob",
            "download replica log blob",
            "error::io",
            "local status not_found",
            "replica log content is incomplete",
        ];
        if AUTHENTICATION.iter().any(|needle| error.contains(needle)) {
            return Some(Self::Authentication);
        }
        if UNREADABLE.iter().any(|needle| error.contains(needle)) {
            return Some(Self::UnreadableContent);
        }
        None
    }
}

/// Summarize the most recently updated dormant error and flag actionable kinds.
fn dormant_failure_summary(
    inbox: &rua_sync::inbound_inbox::InboxDiagnostics,
) -> (Option<String>, Option<SyncDormantFailureKind>) {
    let Some(sample) = inbox
        .recent_errors
        .iter()
        .find(|sample| sample.state == rua_sync::inbound_inbox::InboxState::Dormant)
    else {
        return (None, None);
    };
    let kind = SyncDormantFailureKind::classify(&sample.last_error);
    (Some(summarize_error(&sample.last_error)), kind)
}

fn summarize_error(error: &str) -> String {
    const MAX_CHARS: usize = 240;
    let first_line = error.lines().next().unwrap_or(error).trim();
    if first_line.chars().count() <= MAX_CHARS {
        return first_line.to_string();
    }
    let mut summary: String = first_line.chars().take(MAX_CHARS - 1).collect();
    summary.push('…');
    summary
}

#[derive(Serialize)]
struct SyncScheduledDiagnostics {
    allow_background_scheduled_sync: bool,
    allow_background_runtime: bool,
}

#[derive(Serialize)]
struct SyncIdentityDiagnostics {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    namespace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Serialize)]
struct SyncRepairScanResponse {
    scanned: usize,
    recorded: usize,
    already_applied: usize,
    errors: Vec<String>,
    duration_ms: u64,
}

impl From<rua_sync::inbound_inbox::RepairScanReport> for SyncRepairScanResponse {
    fn from(report: rua_sync::inbound_inbox::RepairScanReport) -> Self {
        Self {
            scanned: report.scanned,
            recorded: report.recorded,
            already_applied: report.already_applied,
            errors: report.errors,
            duration_ms: report.duration_ms,
        }
    }
}

async fn get_sync_status(state: axum::extract::State<AppState>) -> Response {
    let enabled = state.sync_enabled.load(Ordering::SeqCst);
    let membership = state.sync_network_membership().await;
    let paired = matches!(
        membership.state,
        crate::sync_network::SyncNetworkMembershipState::Bound
    );
    let peer_count = {
        let dl_path = state.rua_root.join("sync").join("device_list.json");
        std::fs::read_to_string(&dl_path)
            .ok()
            .and_then(|c| serde_json::from_str::<rua_sync::device_list::DeviceList>(&c).ok())
            .map(|dl| dl.devices.len())
            .unwrap_or(0)
    };
    (
        StatusCode::OK,
        Json(SyncStatusResponse {
            enabled,
            paired,
            membership,
            pairing_finalization: read_pairing_finalization_status(&state),
            peer_count,
            host_profile: state.profile.sync_runtime_host_profile(),
            effective_power_policy: state
                .sync_power_policy
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .effective_policy
                .clone(),
        }),
    )
        .into_response()
}

async fn get_sync_config(state: axum::extract::State<AppState>) -> Response {
    let control_store =
        rua_sync::control_store::SyncControlStore::from_sync_dir(state.rua_root.join("sync"));
    let device_group = control_store
        .read_device_group()
        .ok()
        .flatten()
        .map(|metadata| {
            let active_epoch = control_store
                .read_epoch_chain()
                .ok()
                .flatten()
                .and_then(|chain| chain.active_epoch().ok())
                .unwrap_or(rua_sync::network_epoch::ROOT_EPOCH);
            DeviceGroupInfo::from_metadata(&metadata, active_epoch)
        });
    (
        StatusCode::OK,
        Json(SyncConfigResponse {
            enabled: state.sync_enabled.load(Ordering::SeqCst),
            device_group,
        }),
    )
        .into_response()
}

#[derive(Serialize)]
struct SyncPowerPolicyResponse {
    host_profile: rua_sync::power_policy::SyncRuntimeHostProfile,
    stored_policy: Option<rua_sync::power_policy::SyncPowerPolicyConfig>,
    effective_policy: rua_sync::power_policy::EffectiveSyncPowerPolicy,
}

impl From<rua_sync::power_policy::LoadedSyncPowerPolicy> for SyncPowerPolicyResponse {
    fn from(policy: rua_sync::power_policy::LoadedSyncPowerPolicy) -> Self {
        Self {
            host_profile: policy.host_profile,
            stored_policy: policy.stored_policy,
            effective_policy: policy.effective_policy,
        }
    }
}

#[derive(Deserialize)]
struct SyncPowerPolicyRequest {
    mode: String,
    periodic_interval_secs: Option<u64>,
    background_flush_grace_secs: Option<u64>,
    allow_background_runtime: Option<bool>,
    allow_background_scheduled_sync: Option<bool>,
    device_session_idle_retention_secs: Option<u64>,
}

impl TryFrom<SyncPowerPolicyRequest> for rua_sync::power_policy::SyncPowerPolicyConfig {
    type Error = rua_sync::power_policy::PowerPolicyError;

    fn try_from(request: SyncPowerPolicyRequest) -> Result<Self, Self::Error> {
        let mode = request.mode.parse()?;
        let policy = Self {
            mode,
            periodic_interval_secs: request.periodic_interval_secs,
            background_flush_grace_secs: request.background_flush_grace_secs,
            allow_background_runtime: request.allow_background_runtime,
            allow_background_scheduled_sync: request.allow_background_scheduled_sync,
            device_session_idle_retention_secs: request.device_session_idle_retention_secs,
        };
        policy.validate()?;
        Ok(policy)
    }
}

async fn get_power_policy(state: axum::extract::State<AppState>) -> Response {
    let host_profile = state.profile.sync_runtime_host_profile();
    match rua_sync::power_policy::LoadedSyncPowerPolicy::load(&state.rua_root, host_profile) {
        Ok(policy) => {
            *state
                .sync_power_policy
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy.clone();
            (StatusCode::OK, Json(SyncPowerPolicyResponse::from(policy))).into_response()
        }
        Err(e) => power_policy_load_error(e),
    }
}

async fn set_power_policy(
    state: axum::extract::State<AppState>,
    Json(request): Json<SyncPowerPolicyRequest>,
) -> Response {
    let policy = match rua_sync::power_policy::SyncPowerPolicyConfig::try_from(request) {
        Ok(policy) => policy,
        Err(e) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_power_policy",
                e.to_string(),
            );
        }
    };
    let host_profile = state.profile.sync_runtime_host_profile();
    match rua_sync::power_policy::LoadedSyncPowerPolicy::save(&state.rua_root, host_profile, policy)
    {
        Ok(policy) => {
            *state
                .sync_power_policy
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy.clone();
            state.apply_device_session_retention();
            (StatusCode::OK, Json(SyncPowerPolicyResponse::from(policy))).into_response()
        }
        Err(e) => power_policy_save_error(e),
    }
}

fn power_policy_load_error(error: rua_sync::SyncError) -> Response {
    match error {
        rua_sync::SyncError::Json(e) => error_response(
            StatusCode::BAD_REQUEST,
            "invalid_power_policy",
            format!("failed to parse sync power policy: {e}"),
        ),
        rua_sync::SyncError::Store(e) => {
            error_response(StatusCode::BAD_REQUEST, "invalid_power_policy", e)
        }
        e => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "power_policy_load_failed",
            format!("failed to load sync power policy: {e}"),
        ),
    }
}

fn power_policy_save_error(error: rua_sync::SyncError) -> Response {
    match error {
        rua_sync::SyncError::Store(e) => {
            error_response(StatusCode::BAD_REQUEST, "invalid_power_policy", e)
        }
        e => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "power_policy_save_failed",
            format!("failed to save sync power policy: {e}"),
        ),
    }
}

async fn get_sync_diagnostics(state: axum::extract::State<AppState>) -> Response {
    let sync_enabled = state.sync_enabled.load(Ordering::SeqCst);
    let membership = state.sync_network_membership().await;
    let not_paired = matches!(
        membership.state,
        crate::sync_network::SyncNetworkMembershipState::EnabledNoNetwork
            | crate::sync_network::SyncNetworkMembershipState::NetworkCreated
    );
    let identity_mismatch = matches!(
        membership.state,
        crate::sync_network::SyncNetworkMembershipState::IdentityMismatch
            | crate::sync_network::SyncNetworkMembershipState::CorruptIdentity
    );
    let identity = SyncIdentityDiagnostics {
        status: match membership.state {
            crate::sync_network::SyncNetworkMembershipState::Disabled => "disabled",
            crate::sync_network::SyncNetworkMembershipState::Bound => "bound",
            _ if identity_mismatch => "identity_mismatch",
            _ => "not_paired",
        },
        namespace_id: if not_paired {
            None
        } else {
            membership.namespace_id
        },
        detail: membership.detail,
    };
    // Device identity survives runtime suspension; peer diagnostics must not
    // disappear merely because there is no live node from which to read it.
    let self_pubkey_bytes = if sync_enabled {
        state
            .sync_device
            .read()
            .ok()
            .and_then(|guard| guard.as_ref().map(|device| device.public_key().to_bytes()))
    } else {
        None
    };
    let inbox = match state.inbound_inbox.diagnostics(20) {
        Ok(diagnostics) => diagnostics,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "diagnostics_failed",
                format!("read inbound inbox diagnostics failed: {e}"),
            );
        }
    };
    let merge_store =
        rua_sync::merge_store::MergeStore::from_shared(Arc::clone(&state.sidecar_store));
    let merge = match merge_store.diagnostics() {
        Ok(diagnostics) => diagnostics,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "diagnostics_failed",
                format!("read merge diagnostics failed: {e}"),
            );
        }
    };
    let pending_conflicts = match merge_store.list_pending_conflicts() {
        Ok(conflicts) => conflicts.len(),
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "diagnostics_failed",
                format!("read pending conflict diagnostics failed: {e}"),
            );
        }
    };
    let transport = self_pubkey_bytes
        .as_ref()
        .map(|self_public_key| {
            crate::sync_peer_directory::load_transport_stats_for_network(
                &state.rua_root.join("sync"),
                identity.namespace_id.as_deref(),
                self_public_key,
            )
        })
        .unwrap_or_default();
    let peers = self_pubkey_bytes
        .as_ref()
        .map(|self_pubkey_bytes| {
            crate::sync_peer_directory::load_peer_health_diagnostics_with_transport(
                &state.rua_root.join("sync"),
                self_pubkey_bytes,
                &transport,
            )
        })
        .unwrap_or_default();
    let policy = state
        .sync_power_policy
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let runtime_state = state.sync_runtime.effective_status().await;
    let device_network = state
        .device_network
        .lock()
        .await
        .as_ref()
        .map(rua_device_network::DeviceNetworkRuntime::diagnostics);
    let background_grace = runtime_state.background_grace.clone();
    let warm_suspended = runtime_state.warm_suspended;
    let scheduled = SyncScheduledDiagnostics {
        allow_background_scheduled_sync: policy.effective_policy.allow_background_scheduled_sync,
        allow_background_runtime: policy.effective_policy.allow_background_runtime,
    };
    let repair = state.sync_repair_diagnostics();
    let blob = state
        .sync_node
        .lock()
        .await
        .as_ref()
        .map(|node| node.blob_downloader().diagnostics())
        .unwrap_or_default();
    let stages = state.sync_stage_recorder.snapshot();
    let progress = sync_progress_diagnostics(SyncProgressInput {
        sync_enabled,
        not_paired,
        identity_mismatch,
        has_remote_peers: peers.total_peers > 0,
        active_lane: repair.active_lane.map(|lane| lane.as_str()),
        pending_lane: repair.pending_lane.map(|lane| lane.as_str()),
        inbox: &inbox,
        pending_conflicts,
        transport: &transport,
    });
    (
        StatusCode::OK,
        Json(SyncDiagnosticsResponse {
            device_network,
            host_profile: state.sync_runtime_host_profile(),
            policy: policy.stored_policy,
            effective_policy: policy.effective_policy,
            runtime_state,
            background_grace,
            warm_suspended,
            scheduled,
            identity,
            inbox,
            merge,
            progress,
            transport,
            blob,
            stages,
            peers,
        }),
    )
        .into_response()
}

struct SyncProgressInput<'a> {
    sync_enabled: bool,
    not_paired: bool,
    identity_mismatch: bool,
    has_remote_peers: bool,
    active_lane: Option<&'static str>,
    pending_lane: Option<&'static str>,
    inbox: &'a rua_sync::inbound_inbox::InboxDiagnostics,
    pending_conflicts: usize,
    transport: &'a crate::sync_cycle::SyncTransportStatsState,
}

fn sync_progress_diagnostics(input: SyncProgressInput<'_>) -> SyncProgressDiagnostics {
    let counts = &input.inbox.counts;
    let pending_inbound = counts.pending as u64;
    let retryable_inbound = counts.retryable as u64;
    let dormant_inbound = counts.dormant as u64;
    let failed_inbound = counts.failed as u64;
    let (dormant_last_error, dormant_failure) = dormant_failure_summary(input.inbox);
    let last_failure_kind = input.transport.last_cycle.as_ref().and_then(|cycle| {
        if cycle.status != crate::sync_cycle::SyncTransportCycleStatus::Failure {
            return None;
        }
        cycle.failure_kind.or_else(|| {
            cycle.error.as_deref().and_then(|error| {
                error.starts_with("peer unreachable:").then_some(
                    crate::sync_peer_directory::SyncTransportFailureKind::PeerUnavailable,
                )
            })
        })
    });
    let has_attention = failed_inbound > 0
        || input.pending_conflicts > 0
        || dormant_failure.is_some()
        || matches!(
            last_failure_kind,
            Some(crate::sync_peer_directory::SyncTransportFailureKind::Internal)
        );
    let waiting_for_device = matches!(
        last_failure_kind,
        Some(crate::sync_peer_directory::SyncTransportFailureKind::PeerUnavailable)
    );
    let has_apply_work = pending_inbound > 0 || retryable_inbound > 0;
    let has_waiting_content = dormant_inbound > 0;
    let state = if !input.sync_enabled {
        SyncProgressState::Disabled
    } else if input.not_paired {
        SyncProgressState::NotPaired
    } else if input.identity_mismatch {
        SyncProgressState::IdentityMismatch
    } else if input.transport.active_cycle.is_some() {
        SyncProgressState::Syncing
    } else if input.active_lane.is_some() {
        SyncProgressState::ApplyingChanges
    } else if has_attention {
        SyncProgressState::NeedsAttention
    } else if has_apply_work {
        SyncProgressState::ApplyingChanges
    } else if has_waiting_content {
        SyncProgressState::WaitingForContent
    } else if !input.has_remote_peers {
        SyncProgressState::NotPaired
    } else if waiting_for_device {
        SyncProgressState::WaitingForDevice
    } else {
        SyncProgressState::UpToDate
    };
    let is_caught_up = !has_apply_work
        && !has_waiting_content
        && input.transport.active_cycle.is_none()
        && failed_inbound == 0
        && input.pending_conflicts == 0
        && input.active_lane.is_none()
        && !matches!(
            state,
            SyncProgressState::Disabled
                | SyncProgressState::NotPaired
                | SyncProgressState::IdentityMismatch
        );
    SyncProgressDiagnostics {
        state,
        is_caught_up,
        apply_active: input.active_lane.is_some(),
        active_lane: input.active_lane,
        pending_lane: input.pending_lane,
        pending_inbound,
        retryable_inbound,
        dormant_inbound,
        failed_inbound,
        pending_conflicts: input.pending_conflicts,
        dormant_last_error,
        dormant_failure,
        last_cycle_status: input
            .transport
            .last_cycle
            .as_ref()
            .map(|cycle| cycle.status),
    }
}

async fn repair_scan_inbox(state: axum::extract::State<AppState>) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    tracing::info!("[sync-v4-repair] repair scan started");
    match state.repair_scan_and_drain_sync_inbox().await {
        Ok(report) => {
            tracing::info!(
                scanned = report.scanned,
                recorded = report.recorded,
                already_applied = report.already_applied,
                errors = report.errors.len(),
                "[sync-v4-repair] repair scan completed"
            );
            (StatusCode::OK, Json(SyncRepairScanResponse::from(report))).into_response()
        }
        Err(e) => {
            let detail = format!("repair scan failed: {e}");
            let status = if detail.contains("sync node is not initialized") {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            let reason = if status == StatusCode::UNPROCESSABLE_ENTITY {
                "not_paired"
            } else {
                "repair_scan_failed"
            };
            error_response(status, reason, detail)
        }
    }
}

async fn retry_failed_inbox(state: axum::extract::State<AppState>) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let retried = match state.inbound_inbox.retry_failed() {
        Ok(retried) => retried,
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "retry_failed_inbox_failed",
                format!("retry failed inbox entries: {error}"),
            );
        }
    };
    if retried > 0 {
        if let Err(error) = state.drain_sync_inbox_once().await {
            tracing::warn!(
                retried,
                error = %error,
                "manual retry reactivated failed inbox entries but immediate drain was incomplete"
            );
        }
    }
    (StatusCode::OK, Json(RetryFailedInboxResponse { retried })).into_response()
}

async fn repair_full_export(state: axum::extract::State<AppState>) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    tracing::info!("[sync-v4-repair] full export started");
    let exported = crate::services::sync_ops::full_export_v4(&state).await;
    tracing::info!(exported, "[sync-v4-repair] full export completed");
    (
        StatusCode::OK,
        Json(SyncRepairFullExportResponse { exported }),
    )
        .into_response()
}

#[derive(Serialize)]
struct EnableResponse {
    enabled: bool,
    identity_created: bool,
    membership: crate::sync_network::SyncNetworkMembership,
}

#[derive(Deserialize)]
struct CreateNetworkRequest {
    group_name: String,
    password: String,
    password_confirm: String,
}

#[derive(Serialize)]
struct DeviceGroupInfo {
    name: String,
    short_network_id: String,
    active_epoch: u64,
}

impl DeviceGroupInfo {
    fn from_metadata(
        metadata: &rua_sync::device_group_credential::DeviceGroupMetadata,
        active_epoch: u64,
    ) -> Self {
        Self {
            name: metadata.group_name.clone(),
            short_network_id: metadata.short_network_id.clone(),
            active_epoch,
        }
    }
}

#[derive(Serialize)]
struct CreateNetworkResponse {
    enabled: bool,
    created: bool,
    namespace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_group: Option<DeviceGroupInfo>,
}

fn credential_error_response(
    error: &rua_sync::device_group_credential::CredentialError,
) -> Response {
    use rua_sync::device_group_credential::CredentialError;
    let reason = match error {
        CredentialError::EmptyGroupName
        | CredentialError::GroupNameTooLong { .. }
        | CredentialError::GroupNameControlCharacters => "invalid_group_name",
        CredentialError::EmptyPassword => "empty_password",
        CredentialError::PasswordMismatch => "password_mismatch",
        CredentialError::PasswordTooWeak { .. } => "weak_password",
        CredentialError::InvalidKdf(_) | CredentialError::Derive(_) => {
            "credential_derivation_failed"
        }
    };
    error_response(StatusCode::UNPROCESSABLE_ENTITY, reason, error.to_string())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

async fn enable_sync(state: axum::extract::State<AppState>) -> Response {
    let _control = state.sync_control_lock.lock().await;
    if state.sync_enabled.load(Ordering::SeqCst) {
        return (
            StatusCode::OK,
            Json(EnableResponse {
                enabled: true,
                identity_created: false,
                membership: state.sync_network_membership().await,
            }),
        )
            .into_response();
    }

    let sync_dir = state.rua_root.join("sync");
    std::fs::create_dir_all(&sync_dir).ok();
    if let Err(error) = state
        .sidecar_store
        .reopen()
        .and_then(|()| state.inbound_inbox.reopen())
    {
        let _ = state.sidecar_store.close();
        let _ = state.inbound_inbox.close();
        return ApiError::Internal(format!("open sync state: {error}")).into_response();
    }

    let ns = match rua_sync::identity::NetworkSecret::load(&sync_dir) {
        Ok(Some(ns)) => Some(ns),
        Ok(None) => None,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "load_network_secret_failed",
                format!("failed to load network secret: {e}"),
            );
        }
    };

    let device = match rua_sync::identity::DeviceIdentity::generate_or_load(&state.rua_root) {
        Ok(d) => d,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "device_identity_failed",
                format!("failed to load device identity: {e}"),
            );
        }
    };

    let device = Arc::new(device);

    if let Some(ns) = ns {
        *state.sync_device.write().unwrap() = Some(Arc::clone(&device));
        let Some(command_handler) = state.device_command_handler() else {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "device_command_handler_unavailable",
                "local Device identity is unavailable".to_string(),
            );
        };
        let node_result = rua_sync::endpoint::SyncNode::bind_with_command_handler(
            &sync_dir,
            ns.namespace_secret(),
            &device,
            None,
            command_handler,
        )
        .await;
        match node_result {
            Ok(n) => {
                state.install_sync_node(n).await;
            }
            Err(e) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "sync_node_bind_failed",
                    format!("SyncNode bind failed: {e}"),
                );
            }
        }

        *state.sync_network_secret.write().unwrap() = Some(Arc::new(ns));

        state.sync_enabled.store(true, Ordering::SeqCst);
        if let Err(e) = state.ensure_sync_runtime_active().await {
            state.sync_enabled.store(false, Ordering::SeqCst);
            state.clear_sync_node().await;
            let _ = state.sidecar_store.close();
            let _ = state.inbound_inbox.close();
            return sync_runtime_error_response(e);
        }
    } else {
        *state.sync_device.write().unwrap() = Some(device);
        *state.sync_network_secret.write().unwrap() = None;
        *state.sync_key_cell.write().unwrap() = None;
        state.clear_sync_node().await;
        state.sync_runtime.mark_not_paired().await;
    }

    state.sync_enabled.store(true, Ordering::SeqCst);

    if let Err(e) =
        rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir).write_enabled(true)
    {
        tracing::error!(error = %e, "[sync] failed to write enabled flag");
    }

    // Enabling Sync makes every paired Device eligible for Global Presence.
    state.device_presence.reconcile().await;

    (
        StatusCode::OK,
        Json(EnableResponse {
            enabled: true,
            identity_created: false,
            membership: state.sync_network_membership().await,
        }),
    )
        .into_response()
}

async fn create_sync_network(state: axum::extract::State<AppState>, body: Bytes) -> Response {
    let _control = state.sync_control_lock.lock().await;
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }

    let request = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<CreateNetworkRequest>(&body) {
            Ok(request) => Some(request),
            Err(error) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_create_request",
                    format!("invalid device group credential: {error}"),
                );
            }
        }
    };

    let sync_dir = state.rua_root.join("sync");
    std::fs::create_dir_all(&sync_dir).ok();
    let control_store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);

    let device = match rua_sync::identity::DeviceIdentity::generate_or_load(&state.rua_root) {
        Ok(d) => d,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "device_identity_failed",
                format!("failed to load device identity: {e}"),
            );
        }
    };

    let existing_group = match control_store.read_device_group() {
        Ok(group) => group,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "load_device_group_failed",
                format!("failed to load device group: {e}"),
            );
        }
    };

    // Validate before touching persisted network state so a weak or mismatched
    // password cannot leave a half-created network behind.
    let validated = if existing_group.is_none() {
        let Some(request) = request else {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "device_group_credential_required",
                "creating a sync network requires a device group name and password".into(),
            );
        };
        let group_name = request.group_name;
        let password = request.password;
        let password_confirm = request.password_confirm;
        let validated = tokio::task::spawn_blocking(move || {
            rua_sync::device_group_credential::validate_new_credential(
                &group_name,
                &password,
                &password_confirm,
                rua_sync::device_group_credential::Argon2KdfParams::recommended(),
            )
        })
        .await;
        match validated {
            Ok(Ok(validated)) => Some(validated),
            Ok(Err(error)) => return credential_error_response(&error),
            Err(error) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "credential_derivation_failed",
                    format!("failed to derive device group credential: {error}"),
                );
            }
        }
    } else {
        None
    };

    let (ns, created) = match rua_sync::identity::NetworkSecret::load(&sync_dir) {
        Ok(Some(ns)) => (ns, false),
        Ok(None) => {
            let ns = rua_sync::identity::NetworkSecret::generate();
            if let Err(e) = ns.save(&sync_dir) {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "save_network_secret_failed",
                    format!("failed to save network secret: {e}"),
                );
            }
            (ns, true)
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "load_network_secret_failed",
                format!("failed to load network secret: {e}"),
            );
        }
    };

    let device_group = if let Some(validated) = validated {
        let mut manifest = rua_sync::network_epoch::NetworkEpochManifest::root(
            rua_sync::network_epoch::EpochMember::from_identity(&device),
            validated.recovery_public_key(),
            hex::encode(validated.salt),
            validated.kdf,
        );
        if let Err(error) = manifest.sign(
            rua_sync::network_epoch::EpochSigner::Device(device.device_id_short()),
            &device.signing_key(),
        ) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "epoch_manifest_sign_failed",
                format!("failed to sign epoch manifest: {error}"),
            );
        }
        if let Err(error) = manifest.sign(
            rua_sync::network_epoch::EpochSigner::Recovery,
            &validated.recovery_signing_key,
        ) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "epoch_manifest_sign_failed",
                format!("failed to sign epoch manifest: {error}"),
            );
        }
        let chain = rua_sync::network_epoch::EpochChain::new(manifest);
        if let Err(error) = chain.verify() {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "epoch_chain_invalid",
                format!("created epoch chain is invalid: {error}"),
            );
        }
        let metadata = validated.metadata(now_ms());
        if let Err(error) = control_store.write_epoch_chain(&chain) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "save_epoch_chain_failed",
                format!("failed to save epoch chain: {error}"),
            );
        }
        if let Err(error) = control_store.write_device_group(&metadata) {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "save_device_group_failed",
                format!("failed to save device group: {error}"),
            );
        }
        if let Err(error) = control_store
            .write_content_key_ring(&rua_sync::network_epoch::ContentKeyRing::generate_root())
        {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "save_content_key_failed",
                format!("failed to save content key ring: {error}"),
            );
        }
        Some(DeviceGroupInfo::from_metadata(
            &metadata,
            rua_sync::network_epoch::ROOT_EPOCH,
        ))
    } else {
        existing_group.map(|metadata| {
            let active_epoch = control_store
                .read_epoch_chain()
                .ok()
                .flatten()
                .and_then(|chain| chain.active_epoch().ok())
                .unwrap_or(rua_sync::network_epoch::ROOT_EPOCH);
            DeviceGroupInfo::from_metadata(&metadata, active_epoch)
        })
    };

    // A network without a ring (manually seeded fixture or pre-credential data)
    // still needs a random epoch key before it can carry ciphertext.
    if let Err(error) = control_store.ensure_content_key_ring() {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "save_content_key_failed",
            format!("failed to ensure content key ring: {error}"),
        );
    }

    let namespace_id = hex::encode(ns.namespace_id().as_bytes());
    let device = Arc::new(device);
    *state.sync_device.write().unwrap() = Some(Arc::clone(&device));
    let Some(command_handler) = state.device_command_handler() else {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "device_command_handler_unavailable",
            "local Device identity is unavailable".to_string(),
        );
    };
    match rua_sync::endpoint::SyncNode::bind_with_command_handler(
        &sync_dir,
        ns.namespace_secret(),
        &device,
        None,
        command_handler,
    )
    .await
    {
        Ok(n) => {
            state.install_sync_node(n).await;
        }
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "sync_node_bind_failed",
                format!("SyncNode bind failed: {e}"),
            );
        }
    }

    *state.sync_network_secret.write().unwrap() = Some(Arc::new(ns));

    if let Err(e) = state.ensure_sync_runtime_active().await {
        return sync_runtime_error_response(e);
    }

    (
        StatusCode::OK,
        Json(CreateNetworkResponse {
            enabled: true,
            created,
            namespace_id,
            device_group,
        }),
    )
        .into_response()
}

#[derive(Serialize)]
struct ResetNetworkResponse {
    reset: bool,
    enabled: bool,
    namespace_id: String,
    active_epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    device_group: Option<DeviceGroupInfo>,
    epoch_publication_status: String,
    full_export_exported: bool,
}

/// Reset the whole device group.
///
/// Reuses the `disable_sync` teardown (stop syncing, remove the old namespace
/// and every old key, keep domain data and the local Device row), then builds a
/// brand-new namespace, credential, epoch-1 chain, and Content Key ring for
/// this Device and re-exports the current state into it.
async fn reset_sync_network(state: axum::extract::State<AppState>, body: Bytes) -> Response {
    let _control = state.sync_control_lock.lock().await;
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }

    let request = match serde_json::from_slice::<CreateNetworkRequest>(&body) {
        Ok(request) => request,
        Err(error) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "invalid_reset_request",
                format!("invalid device group credential: {error}"),
            )
        }
    };

    let device = match state
        .sync_device
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().cloned())
    {
        Some(device) => device,
        None => match rua_sync::identity::DeviceIdentity::generate_or_load(&state.rua_root) {
            Ok(device) => Arc::new(device),
            Err(error) => {
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "device_identity_failed",
                    format!("failed to load device identity: {error}"),
                )
            }
        },
    };

    // Derive the new Recovery key before touching any persisted state, so a
    // weak or mismatched password cannot destroy the current network.
    let created_at_ms = now_ms();
    let prepared = tokio::task::spawn_blocking(move || {
        rua_sync::network_reset::prepare_device_group_reset(
            &device,
            &request.group_name,
            &request.password,
            &request.password_confirm,
            rua_sync::device_group_credential::Argon2KdfParams::recommended(),
            created_at_ms,
        )
    })
    .await;
    let prepared = match prepared {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(rua_sync::network_reset::ResetError::Credential(error))) => {
            return credential_error_response(&error)
        }
        Ok(Err(error)) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "reset_preparation_failed",
                error.to_string(),
            )
        }
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "credential_derivation_failed",
                format!("failed to derive device group credential: {error}"),
            )
        }
    };

    // Same teardown as disabling sync: publish the local removal to the old
    // group, stop the runtime, and delete the old namespace, secret, chain,
    // and Content Key ring. Domain data is never touched.
    if let Err(error) = disable_sync_impl(&state, true).await {
        return ApiError::Internal(error).into_response();
    }

    let reset_epoch = prepared
        .chain
        .active_epoch()
        .unwrap_or(rua_sync::network_epoch::ROOT_EPOCH);
    let sync_dir = state.rua_root.join("sync");
    if let Err(error) = std::fs::create_dir_all(&sync_dir) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "reset_sync_dir_failed",
            format!("failed to create sync directory: {error}"),
        );
    }
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);
    let ns = prepared.namespace_secret;
    if let Err(error) = ns.save(&sync_dir) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "save_network_secret_failed",
            format!("failed to save new network secret: {error}"),
        );
    }
    for (label, result) in [
        (
            "device group",
            store.write_device_group(&prepared.device_group),
        ),
        ("epoch chain", store.write_epoch_chain(&prepared.chain)),
        (
            "content key ring",
            store.write_content_key_ring(&prepared.ring),
        ),
    ] {
        if let Err(error) = result {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "reset_state_write_failed",
                format!("failed to write new {label}: {error}"),
            );
        }
    }

    // The reset Device is the only member, so make sure its Device List row
    // exists even when the old projection was absent.
    let local_device_id = {
        let device = state
            .sync_device
            .read()
            .ok()
            .and_then(|guard| guard.as_ref().cloned());
        device.map(|device| device.device_id_short())
    };
    if let Some(local_device_id) = local_device_id {
        let mut device_list = store.read_device_list().unwrap_or_default();
        if !device_list.contains_device(&local_device_id) {
            let device = state
                .sync_device
                .read()
                .ok()
                .and_then(|guard| guard.as_ref().cloned());
            if let Some(device) = device {
                device_list.add_device(rua_sync::device_list::DeviceEntry {
                    device_id: local_device_id,
                    public_key: *device.public_key().as_bytes(),
                    label: std::env::consts::OS.to_string(),
                    friendly_name: rua_sync::device_list::default_friendly_name(
                        std::env::consts::OS,
                        device.public_key().as_bytes(),
                    ),
                    added_at_ms: created_at_ms,
                    last_seen_ms: 0,
                    direct_addrs: Vec::new(),
                });
                if let Err(error) = store.write_device_list(&device_list) {
                    tracing::warn!(%error, "[sync] failed to seed the reset Device List row");
                }
            }
        }
    }

    if let Err(error) = state
        .sidecar_store
        .reopen()
        .and_then(|()| state.inbound_inbox.reopen())
    {
        let _ = state.sidecar_store.close();
        let _ = state.inbound_inbox.close();
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "open_sync_state_failed",
            format!("failed to open sync state: {error}"),
        );
    }

    let command_handler = match state.device_command_handler() {
        Some(handler) => handler,
        None => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "device_command_handler_unavailable",
                "local Device identity is unavailable".to_string(),
            )
        }
    };
    let device = state
        .sync_device
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().cloned());
    let Some(device) = device else {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "device_identity_failed",
            "local Device identity is unavailable".to_string(),
        );
    };
    // Bind only after the new epoch chain and Content Key ring are on disk so
    // the reborn SyncNode (and its payload-GC replica log) carries the root
    // epoch's SyncKey instead of a stale pre-reset key.
    match rua_sync::endpoint::SyncNode::bind_with_command_handler(
        &sync_dir,
        ns.namespace_secret(),
        &device,
        None,
        command_handler,
    )
    .await
    {
        Ok(node) => state.install_sync_node(node).await,
        Err(error) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "sync_node_bind_failed",
                format!("SyncNode bind failed: {error}"),
            )
        }
    }

    let namespace_id = hex::encode(ns.namespace_id().as_bytes());
    *state.sync_network_secret.write().unwrap() = Some(Arc::new(ns));
    state.sync_enabled.store(true, Ordering::SeqCst);
    if let Err(error) = store.write_enabled(true) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "persist_enabled_failed",
            format!("failed to persist enabled sync state: {error}"),
        );
    }
    if let Err(error) = state.ensure_sync_runtime_active().await {
        return sync_runtime_error_response(error);
    }
    state.device_presence.reconcile().await;

    // Publish epoch 1 first so a Device that joins during the export can
    // already verify the chain and open the export's Content Key.
    let epoch_publication_status = match prepared.chain.active() {
        Ok(manifest) => {
            let publication =
                crate::sync_publication::publish_epoch_manifest(&state, manifest).await;
            format!("{:?}", publication.status)
        }
        Err(error) => {
            tracing::warn!(%error, "[sync] reset epoch has no active manifest");
            "missing_manifest".to_string()
        }
    };
    let full_export_exported = crate::services::sync_ops::publish_reset_full_export(&state).await;

    (
        StatusCode::OK,
        Json(ResetNetworkResponse {
            reset: true,
            enabled: true,
            namespace_id,
            active_epoch: reset_epoch,
            device_group: Some(DeviceGroupInfo::from_metadata(
                &prepared.device_group,
                reset_epoch,
            )),
            epoch_publication_status,
            full_export_exported,
        }),
    )
        .into_response()
}

#[derive(Serialize)]
struct DisableResponse {
    enabled: bool,
}

async fn disable_sync(state: axum::extract::State<AppState>) -> Response {
    let _control = state.sync_control_lock.lock().await;
    match disable_sync_impl(&state, true).await {
        Ok(()) => (StatusCode::OK, Json(DisableResponse { enabled: false })).into_response(),
        Err(error) => ApiError::Internal(error).into_response(),
    }
}

/// Tear local sync down without publishing a self-removal fact.
///
/// Used when the Device already left the group by appending an epoch that
/// omits itself, and when it discovers it was removed.
pub async fn disable_sync_without_self_removal(state: &AppState) -> Result<(), String> {
    let _control = state.sync_control_lock.lock().await;
    disable_sync_impl(state, false).await
}

/// Reuse the `disable_sync` flow for a Device that discovered it was removed
/// from the group: stop syncing, clear `sync/`, keep domain data, and leave only
/// the local Device in the Device List. No self-removal fact is published,
/// because the removed Device is no longer a member.
pub async fn disable_sync_after_local_removal(state: &AppState) {
    let _control = state.sync_control_lock.lock().await;
    if let Err(error) = disable_sync_impl(state, false).await {
        tracing::warn!(%error, "[sync] disable after local Device removal failed");
    }
}

/// Tear down local sync state. The caller must hold `sync_control_lock`; this
/// function no longer acquires it so reset can run the teardown while holding
/// the same lock for the whole replacement flow.
async fn disable_sync_impl(state: &AppState, publish_self_removal: bool) -> Result<(), String> {
    let sync_dir = state.rua_root.join("sync");

    if publish_self_removal && state.sync_enabled.load(Ordering::SeqCst) {
        let device_id = state
            .sync_device
            .read()
            .unwrap()
            .as_ref()
            .map(|d| d.device_id_short());

        if let Some(device_id) = device_id {
            let device_id_hex = hex::encode(device_id);
            let _ = crate::sync_publication::publish_sync_fact(
                state,
                crate::sync_publication::SyncPublicationFact::DeviceListDeviceRemoved {
                    device_id_hex,
                },
            )
            .await;
        }
    }

    // Block new work before draining the runtime and releasing persistent stores.
    state.sync_enabled.store(false, Ordering::SeqCst);
    state.device_presence.release_all().await;
    state.sync_runtime.shutdown_unavailable().await;
    state.clear_sync_node().await;
    let _apply_guard = state.inbound_apply_lock.lock().await;
    let sidecar_closed = state.sidecar_store.close();
    let inbox_closed = state.inbound_inbox.close();
    if let Err(error) = sidecar_closed.and(inbox_closed) {
        return Err(format!("close sync state: {error}"));
    }

    if let Err(e) = rua_sync::identity::NetworkSecret::delete(&sync_dir) {
        tracing::warn!(error = %e, "[sync] failed to delete network secret");
    }

    let iroh_docs_dir = sync_dir.join("iroh-docs");
    if iroh_docs_dir.exists() {
        if let Err(e) = std::fs::remove_dir_all(&iroh_docs_dir) {
            tracing::warn!(error = %e, "[sync] failed to remove iroh-docs directory");
        }
    }

    *state.sync_network_secret.write().unwrap() = None;
    *state.sync_key_cell.write().unwrap() = None;

    {
        let mut trigger_guard = state.sync_trigger.write().await;
        *trigger_guard = None;
    }

    // Keep the local Device row and its name fact: disabling sync must not
    // delete the user's saved local name. Membership/export still stops because
    // sync is disabled; unrelated remote rows are dropped from the projection.
    let control_store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);
    for cleanup in [
        control_store.remove_device_group(),
        control_store.remove_epoch_chain(),
        control_store.remove_content_key_ring(),
        // Leaving/removing drops the sync network entirely; a finalization
        // marker would otherwise outlive the membership it describes.
        control_store.remove_pairing_finalization(),
        // The rebuildable state under `sync/` belonged to the membership that
        // just ended. Dropping the owner stamp makes a later re-join (including
        // one that reuses the same Device identity) treat it as foreign residue
        // and rebuild it instead of replaying a previous membership's inbox.
        control_store.remove_state_owner(),
    ] {
        if let Err(error) = cleanup {
            tracing::warn!(error = %error, "[sync] failed to remove epoch state while disabling");
        }
    }
    let local_device_id_hex = state.sync_device.read().ok().and_then(|guard| {
        guard
            .as_ref()
            .map(|device| hex::encode(device.device_id_short()))
    });
    let device_list_exists = control_store.device_list_path().exists();
    match (
        local_device_id_hex,
        device_list_exists
            .then(|| control_store.read_device_list())
            .transpose(),
    ) {
        (Some(local_device_id_hex), Ok(Some(mut device_list))) => {
            device_list
                .devices
                .retain(|entry| hex::encode(entry.device_id) == local_device_id_hex);
            device_list
                .name_records
                .retain(|key, _| key == &local_device_id_hex);
            if let Err(error) = control_store.write_device_list(&device_list) {
                tracing::warn!(
                    error = %error,
                    "[sync] failed to preserve the local Device name while disabling"
                );
            }
        }
        (Some(_), Ok(None)) => {
            // No projection file exists yet: nothing to preserve.
        }
        (_, Err(error)) => {
            tracing::warn!(
                error = %error,
                "[sync] failed to read the device list while disabling; keeping it unchanged"
            );
        }
        (None, _) => {
            tracing::warn!(
                "[sync] local Device identity unavailable while disabling; keeping the device list unchanged"
            );
        }
    }
    let pending_ops_dir = sync_dir.join("pending_ops");
    if pending_ops_dir.exists() {
        let _ = std::fs::remove_dir_all(&pending_ops_dir);
    }

    if let Err(e) = control_store.write_enabled(false) {
        return Err(format!("persist disabled sync state: {e}"));
    }

    Ok(())
}

#[derive(Serialize)]
struct ConflictPolicyResponse {
    policy: rua_sync::sidecar::ConflictPolicy,
}

async fn get_conflict_policy(state: axum::extract::State<AppState>) -> Response {
    let policy = match state.sidecar_store.conflict_policy() {
        Ok(p) => p,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                format!("failed to read conflict policy: {e}"),
            );
        }
    };
    (StatusCode::OK, Json(ConflictPolicyResponse { policy })).into_response()
}

#[derive(Deserialize)]
struct SetConflictPolicyRequest {
    policy: rua_sync::sidecar::ConflictPolicy,
}

async fn set_conflict_policy(
    state: axum::extract::State<AppState>,
    Json(body): Json<SetConflictPolicyRequest>,
) -> Response {
    if let Err(e) = state.sidecar_store.set_conflict_policy(body.policy) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            format!("failed to set conflict policy: {e}"),
        );
    }
    (
        StatusCode::OK,
        Json(ConflictPolicyResponse {
            policy: body.policy,
        }),
    )
        .into_response()
}

#[derive(Serialize)]
struct PendingConflictsResponse {
    conflicts: Vec<rua_sync::sidecar::ConflictEntry>,
    count: usize,
}

async fn get_pending_conflicts(state: axum::extract::State<AppState>) -> Response {
    let conflicts = match state.sidecar_store.list_pending_conflicts() {
        Ok(c) => c,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                format!("failed to list pending conflicts: {e}"),
            );
        }
    };
    let count = conflicts.len();
    (
        StatusCode::OK,
        Json(PendingConflictsResponse { conflicts, count }),
    )
        .into_response()
}

#[derive(Deserialize)]
struct ResolveConflictRequest {
    id: String,
    chosen: String,
}

#[derive(Serialize)]
struct ResolveConflictResponse {
    resolved: bool,
}

async fn resolve_conflict(
    state: axum::extract::State<AppState>,
    Json(body): Json<ResolveConflictRequest>,
) -> Response {
    if let Err(e) = state.sidecar_store.resolve_conflict(&body.id, &body.chosen) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            format!("failed to resolve conflict: {e}"),
        );
    }
    (
        StatusCode::OK,
        Json(ResolveConflictResponse { resolved: true }),
    )
        .into_response()
}
