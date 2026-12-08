use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::endpoints::sync::require_sync_enabled;
use crate::errors::ApiError;
use crate::state::AppState;
use crate::streaming::{sse_json_event, sse_response};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/sync/devices", get(list_devices))
        .route("/sync/devices/activity", get(device_activity))
        .route("/sync/devices/remove", post(remove_device))
        .route("/sync/devices/leave", post(leave_device))
        .route("/sync/devices/rename", post(rename_device))
        .route("/sync/devices/status", get(device_status))
}

#[derive(Serialize)]
struct DeviceDto {
    device_id: String,
    public_key: String,
    friendly_name: String,
    label: String,
    added_at_ms: u64,
    last_seen_ms: u64,
    is_self: bool,
    connectivity_state: rua_device_network::DeviceConnectivityState,
    session_path: Option<String>,
    session_rtt_ms: Option<u64>,
    /// Last Device Session failure; `null` while healthy or idle.
    last_error: Option<String>,
    /// Absolute epoch ms of the next background Presence retry, if scheduled.
    next_retry_ms: Option<u64>,
}

#[derive(Serialize)]
struct DeviceListResponse {
    devices: Vec<DeviceDto>,
}

#[derive(Deserialize)]
struct RemoveDeviceRequest {
    device_id: String,
    /// Device group password. Removing a Device rotates the Content Key, which
    /// is signed by the Recovery key derived from this password.
    #[serde(default)]
    password: String,
}

#[derive(Deserialize)]
struct RenameDeviceRequest {
    device_id: String,
    friendly_name: String,
}

#[derive(Serialize)]
struct DeviceStatusResponse {
    is_revoked: bool,
}

async fn list_devices(state: axum::extract::State<AppState>) -> Response {
    let Some(local_device) = local_device_dto(&state) else {
        return ApiError::Internal("local Device identity is unavailable".into()).into_response();
    };
    if !state.sync_enabled.load(std::sync::atomic::Ordering::SeqCst) {
        return (
            StatusCode::OK,
            Json(DeviceListResponse {
                devices: vec![local_device],
            }),
        )
            .into_response();
    }
    let sync_dir = state.rua_root.join("sync");
    let device_list_path = sync_dir.join("device_list.json");

    if !device_list_path.exists() {
        return (
            StatusCode::OK,
            Json(DeviceListResponse {
                devices: vec![local_device],
            }),
        )
            .into_response();
    }

    let content = match std::fs::read_to_string(&device_list_path) {
        Ok(c) => c,
        Err(e) => return ApiError::Internal(format!("read device list: {e}")).into_response(),
    };

    let device_list: rua_sync::device_list::DeviceList = match serde_json::from_str(&content) {
        Ok(dl) => dl,
        Err(e) => return ApiError::Internal(format!("parse device list: {e}")).into_response(),
    };

    let local_device_id = local_device.device_id.clone();
    let device_network = state.device_network.lock().await.as_ref().cloned();
    // Connectivity is the single source of the three-state projection: it
    // already merges established sessions with pending attempts, so a Device
    // Session being established projects as `connecting` instead of
    // `not_connected`. Diagnostics only contributes session path/RTT details.
    let connectivity = device_network
        .as_ref()
        .map(|runtime| {
            runtime
                .session_manager()
                .connectivity()
                .into_iter()
                .map(|projection| (projection.peer_device_id.clone(), projection.state))
                .collect::<std::collections::HashMap<_, _>>()
        })
        .unwrap_or_default();
    let sessions = device_network
        .as_ref()
        .map(|runtime| {
            runtime
                .session_manager()
                .diagnostics()
                .sessions
                .into_iter()
                .map(|session| (session.peer_device_id.clone(), session))
                .collect::<std::collections::HashMap<_, _>>()
        })
        .unwrap_or_default();
    let mut devices: Vec<DeviceDto> = device_list
        .devices
        .iter()
        .map(|d| {
            let device_id = hex::encode(d.device_id);
            let is_self = local_device_id == device_id;
            let session = sessions.get(&device_id);
            let connectivity_state = if is_self {
                rua_device_network::DeviceConnectivityState::Connected
            } else {
                connectivity
                    .get(&device_id)
                    .copied()
                    .unwrap_or(rua_device_network::DeviceConnectivityState::NotConnected)
            };
            let session_path = session
                .filter(|_| {
                    connectivity_state == rua_device_network::DeviceConnectivityState::Connected
                })
                .and_then(|session| match session.path_class.as_str() {
                    "unknown" => None,
                    path => Some(path.to_string()),
                });
            let session_rtt_ms = session_path
                .as_ref()
                .and_then(|_| session.and_then(|session| session.rtt_ms));
            DeviceDto {
                device_id: device_id.clone(),
                public_key: hex::encode(d.public_key),
                friendly_name: device_list
                    .display_name(&d.device_id)
                    .map(str::to_string)
                    .unwrap_or_else(|| d.friendly_name.clone()),
                label: d.label.clone(),
                added_at_ms: d.added_at_ms,
                last_seen_ms: d.last_seen_ms,
                is_self,
                connectivity_state,
                session_path,
                session_rtt_ms,
                last_error: session.and_then(|session| session.last_error.clone()),
                next_retry_ms: session.and_then(|session| session.next_retry_ms),
            }
        })
        .collect();
    if !devices.iter().any(|device| device.is_self) {
        devices.insert(0, local_device);
    }

    (StatusCode::OK, Json(DeviceListResponse { devices })).into_response()
}

fn local_device_dto(state: &AppState) -> Option<DeviceDto> {
    let (device_id, public_key) = {
        let guard = state.sync_device.read().ok()?;
        let device = guard.as_ref()?;
        (device.device_id_short(), device.public_key().to_bytes())
    };
    let friendly_name = saved_local_device_name(&state.rua_root, &device_id).unwrap_or_else(|| {
        rua_sync::device_list::default_friendly_name(std::env::consts::OS, &public_key)
    });
    Some(DeviceDto {
        device_id: hex::encode(device_id),
        public_key: hex::encode(public_key),
        friendly_name,
        label: std::env::consts::OS.to_string(),
        added_at_ms: 0,
        last_seen_ms: 0,
        is_self: true,
        connectivity_state: rua_device_network::DeviceConnectivityState::Connected,
        session_path: None,
        session_rtt_ms: None,
        last_error: None,
        next_retry_ms: None,
    })
}

fn saved_local_device_name(rua_root: &std::path::Path, device_id: &[u8; 8]) -> Option<String> {
    rua_sync::control_store::SyncControlStore::from_sync_dir(rua_root.join("sync"))
        .read_device_list()
        .ok()
        .and_then(|device_list| device_list.display_name(device_id).map(str::to_string))
}

async fn device_activity(State(state): State<AppState>) -> Response {
    let Some(runtime) = state.device_network.lock().await.as_ref().cloned() else {
        return ApiError::Unavailable("Device Network Runtime is unavailable".to_string())
            .into_response();
    };
    let receiver = runtime.session_manager().subscribe_connectivity_changes();
    let stream = futures::stream::unfold(receiver, |mut receiver| async move {
        receiver.changed().await.ok()?;
        let revision = *receiver.borrow_and_update();
        Some((
            sse_json_event(
                "device_connectivity",
                &serde_json::json!({ "revision": revision }),
            ),
            receiver,
        ))
    });
    sse_response(stream).into_response()
}

async fn remove_device(
    state: axum::extract::State<AppState>,
    Json(body): Json<RemoveDeviceRequest>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let _control = state.sync_control_lock.lock().await;
    let device_id_bytes = match parse_device_id(&body.device_id) {
        Ok(b) => b,
        Err(e) => return ApiError::BadRequest(e).into_response(),
    };

    if is_self_device(&state, &device_id_bytes) {
        return ApiError::BadRequest("cannot remove the local sync device".into()).into_response();
    }

    let sync_dir = state.rua_root.join("sync");
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);
    let apply_guard = state.inbound_apply_lock.lock().await;
    let mut device_list = match store.read_device_list() {
        Ok(device_list) => device_list,
        Err(error) => {
            return ApiError::Internal(format!("read device list: {error}")).into_response();
        }
    };

    if !device_list.contains_device(&device_id_bytes) {
        let resp = serde_json::json!({
            "removed": false,
            "device_id": body.device_id,
            "mode": "device_list",
        });
        return (StatusCode::OK, Json(resp)).into_response();
    }

    let Some(local_device) = state
        .sync_device
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().cloned())
    else {
        return ApiError::Conflict("local sync device is not initialized".into()).into_response();
    };
    let local_device_id = local_device.device_id_short();

    if !file_contains_device(&device_list, &local_device_id) {
        return ApiError::Conflict("device list does not contain the local sync device".into())
            .into_response();
    }

    // Removing a Device is a key rotation: verify the device group password,
    // sign a new epoch that omits the target, and seal the new Content Key for
    // every remaining member. Nothing is written when the password is wrong.
    let rotation =
        match rotate_for_device_removal(&store, &local_device, &body.password, &device_id_bytes) {
            Ok(rotation) => rotation,
            Err(error) => return error.into_response(),
        };

    device_list.remove_device(&device_id_bytes);
    let members = active_member_ids(&rotation);
    rua_sync::device_list::retain_epoch_members(&mut device_list, local_device_id, &members);
    if let Err(error) = store.write_epoch_chain(&rotation.chain) {
        return ApiError::Internal(format!("write epoch chain: {error}")).into_response();
    }
    if let Err(error) = store.write_content_key_ring(&rotation.ring) {
        return ApiError::Internal(format!("write content key ring: {error}")).into_response();
    }
    // `sync_key_cell` and the payload-GC replica log both follow the node's
    // bound key, so they are refreshed by the rebind below rather than by
    // writing the new key into the existing node's state.

    if let Err(error) = store.write_device_list(&device_list) {
        return ApiError::Internal(format!("write device list: {error}")).into_response();
    }
    drop(apply_guard);
    let device_network = state.device_network.lock().await.as_ref().cloned();
    if let Some(runtime) = device_network {
        if let Err(error) = runtime
            .session_manager()
            .disconnect_peer(&body.device_id)
            .await
        {
            tracing::warn!(
                device_id = %body.device_id,
                error = %error,
                "removed Device but failed to close its active Device Session"
            );
        }
    }
    // The removed Device is no longer eligible: drop its interest/retries and
    // prune any lease entry that still references it.
    state.device_presence.on_device_list_changed().await;

    let publication = crate::sync_publication::publish_sync_fact(
        &state,
        crate::sync_publication::SyncPublicationFact::DeviceListDeviceRemoved {
            device_id_hex: body.device_id.clone(),
        },
    )
    .await;

    // Publish the rotated epoch at its namespace-derived location so the
    // remaining Devices can enumerate and verify it on their next sync.
    let epoch_publication = match rotation.active_manifest() {
        Some(manifest) => crate::sync_publication::publish_epoch_manifest(&state, manifest).await,
        None => {
            return ApiError::Internal("rotated epoch has no active manifest".into())
                .into_response()
        }
    };

    // The rotation only rewrote the epoch chain and Content Key ring on disk.
    // Rebuild the local SyncNode so its OpaqueReplicaLog holds the new epoch's
    // SyncKey; otherwise payload GC aborts every round until a restart.
    if let Err(error) = state
        .rebind_sync_node_after_key_rotation("device_removal")
        .await
    {
        tracing::warn!(%error, "[sync] failed to rebind SyncNode after Content Key rotation");
        return ApiError::Internal(format!("rebind SyncNode after rotation: {error}"))
            .into_response();
    }

    let resp = serde_json::json!({
        "removed": true,
        "device_id": body.device_id,
        "mode": "device_list",
        "publication_status": format!("{:?}", publication.status),
        "appended": publication.appended,
        "revoked": true,
        "rotated_epoch": rotation.active_epoch(),
        "epoch_publication_status": format!("{:?}", epoch_publication.status),
    });
    (StatusCode::OK, Json(resp)).into_response()
}

#[derive(Deserialize)]
struct LeaveGroupRequest {
    /// Device group password. Leaving appends an epoch signed by the Recovery
    /// key derived from this password.
    #[serde(default)]
    password: String,
}

#[derive(Serialize)]
struct LeaveGroupResponse {
    left: bool,
    rotated_epoch: u64,
    members_remaining: usize,
    epoch_publication_status: String,
}

/// Voluntarily leave the device group.
///
/// This Device publishes the fact that it left the Device List, appends one
/// epoch that no longer lists itself, seals the new Content Key for every
/// remaining member, publishes the epoch, nudges the remaining peers, and only
/// then drops its own namespace and keys. Remaining Devices drop the row from
/// the replayed removal fact and adopt the epoch on their next sync without any
/// manual action.
async fn leave_device(
    state: axum::extract::State<AppState>,
    Json(body): Json<LeaveGroupRequest>,
) -> Response {
    use rua_sync::network_reset::LeaveError;

    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }

    let local_device = state
        .sync_device
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().cloned());
    let Some(local_device) = local_device else {
        return ApiError::Internal("local Device identity is unavailable".into()).into_response();
    };
    // Captured before the plan runs on the blocking pool: the fact below must
    // only ever name this Device.
    let local_device_id_hex = hex::encode(local_device.device_id_short());

    let sync_dir = state.rua_root.join("sync");
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);
    let device_group = match store.read_device_group() {
        Ok(Some(group)) => group,
        Ok(None) => {
            return ApiError::Conflict(
                "device group credential is missing; create a device group before leaving".into(),
            )
            .into_response()
        }
        Err(error) => {
            return ApiError::Internal(format!("read device group credential: {error}"))
                .into_response()
        }
    };
    let chain = match store.read_epoch_chain() {
        Ok(Some(chain)) => chain,
        Ok(None) => {
            return ApiError::Conflict(
                "epoch chain is missing; create a device group before leaving".into(),
            )
            .into_response()
        }
        Err(error) => {
            return ApiError::Internal(format!("read epoch chain: {error}")).into_response()
        }
    };
    if let Err(error) = chain.verify() {
        return ApiError::Internal(format!("epoch chain is invalid: {error}")).into_response();
    }
    let ring = match store.read_content_key_ring() {
        Ok(Some(ring)) => ring,
        Ok(None) => {
            return ApiError::Conflict("Content Key ring is missing".into()).into_response()
        }
        Err(error) => {
            return ApiError::Internal(format!("read Content Key ring: {error}")).into_response()
        }
    };

    let password = body.password;
    let leaving = tokio::task::spawn_blocking(move || {
        rua_sync::network_reset::plan_leave_group(
            &chain,
            &ring,
            &local_device,
            &device_group,
            &password,
        )
    })
    .await;
    let leaving = match leaving {
        Ok(Ok(leaving)) => leaving,
        Ok(Err(LeaveError::WrongPassword)) => {
            return ApiError::Forbidden("device group password is incorrect".into()).into_response()
        }
        Ok(Err(LeaveError::LastMember)) => {
            return ApiError::Conflict(
                "cannot leave a device group where this is the only Device".into(),
            )
            .into_response()
        }
        Ok(Err(error)) => {
            return ApiError::Internal(format!("prepare leave epoch: {error}")).into_response()
        }
        Err(error) => {
            return ApiError::Internal(format!("prepare leave epoch: {error}")).into_response()
        }
    };

    let rotated_epoch = leaving.active_epoch();
    let members_remaining = leaving.remaining_members().len();
    let Some(manifest) = leaving.active_manifest().cloned() else {
        return ApiError::Internal("leave epoch has no active manifest".into()).into_response();
    };

    // Publish the Device List removal before the epoch. Remaining Devices read
    // the Device List projection directly, and the fact is a CRDT tombstone
    // that replays even to a peer that only syncs after this Device is gone.
    // A Device can only remove itself here; the epoch rotation below is what
    // revokes its write access. If the fact cannot be appended, stop before any
    // teardown so the leave stays retryable.
    let removal_publication = crate::sync_publication::publish_sync_fact(
        &state,
        crate::sync_publication::SyncPublicationFact::DeviceListDeviceRemoved {
            device_id_hex: local_device_id_hex,
        },
    )
    .await;
    if removal_publication.appended == 0 {
        return ApiError::Internal(format!(
            "failed to publish the self-removal Device List fact: {}",
            removal_publication.errors.join("; ")
        ))
        .into_response();
    }

    // Publish while the old namespace is still bound; the new epoch is the last
    // thing this Device writes into it.
    let publication = crate::sync_publication::publish_epoch_manifest(&state, &manifest).await;
    if publication.appended == 0 {
        return ApiError::Internal(format!(
            "failed to publish the leave epoch: {}",
            publication.errors.join("; ")
        ))
        .into_response();
    }

    // Push to every remaining Device now: this Device stops serving the
    // namespace immediately after this handler returns.
    match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        crate::sync_cycle::run_sync_cycle_to_all_device_list_peers(&state.sync_node, &sync_dir),
    )
    .await
    {
        Ok(Ok(result)) => tracing::info!(
            attempted = result.attempted,
            succeeded = result.succeeded,
            "[sync] leave epoch pushed to remaining peers"
        ),
        Ok(Err(error)) => tracing::warn!(%error, "[sync] leave epoch push failed"),
        Err(_) => tracing::warn!("[sync] leave epoch push timed out"),
    }

    // Drop the old namespace, secret, chain, and Content Keys. Domain data and
    // the local Device row stay. The teardown clears the local SyncNode, so
    // there is nothing left to rebind: payload GC stops with the node instead
    // of running against a stale envelope key.
    if let Err(error) = crate::endpoints::sync::disable_sync_without_self_removal(&state).await {
        return ApiError::Internal(format!("tear down local sync state: {error}")).into_response();
    }

    (
        StatusCode::OK,
        Json(LeaveGroupResponse {
            left: true,
            rotated_epoch,
            members_remaining,
            epoch_publication_status: format!("{:?}", publication.status),
        }),
    )
        .into_response()
}

fn file_contains_device(
    device_list: &rua_sync::device_list::DeviceList,
    device_id: &[u8; 8],
) -> bool {
    device_list
        .devices
        .iter()
        .any(|entry| &entry.device_id == device_id)
}

fn active_member_ids(rotation: &rua_sync::network_epoch::RotatedEpochState) -> Vec<[u8; 8]> {
    rotation
        .active_manifest()
        .map(|manifest| {
            manifest
                .members
                .iter()
                .map(|member| member.device_id)
                .collect()
        })
        .unwrap_or_default()
}

/// Rotate the epoch without the target Device.
///
/// Removing a Device always requires the device group password: there is no
/// credential-free fallback, so a legacy network must create a device group
/// before it can revoke a Device.
fn rotate_for_device_removal(
    store: &rua_sync::control_store::SyncControlStore,
    local_device: &rua_sync::identity::DeviceIdentity,
    password: &str,
    target: &[u8; 8],
) -> Result<rua_sync::network_epoch::RotatedEpochState, ApiError> {
    use rua_sync::device_group_credential::derive_recovery_signing_key;

    let metadata = match store.read_device_group() {
        Ok(metadata) => metadata,
        Err(error) => {
            return Err(ApiError::Internal(format!(
                "read device group credential: {error}"
            )))
        }
    };
    let Some(metadata) = metadata else {
        return Err(ApiError::Conflict(
            "device group credential is missing; create a device group before removing a Device"
                .into(),
        ));
    };
    if password.is_empty() {
        return Err(ApiError::Forbidden(
            "device group password is required to remove a Device".into(),
        ));
    }
    let salt = match metadata.salt_bytes() {
        Ok(salt) => salt,
        Err(error) => {
            return Err(ApiError::Internal(format!(
                "device group salt is invalid: {error}"
            )))
        }
    };
    let recovery = match derive_recovery_signing_key(password, &salt, &metadata.kdf) {
        Ok(recovery) => recovery,
        Err(error) => return Err(ApiError::Internal(format!("derive Recovery key: {error}"))),
    };
    if recovery.verifying_key().as_bytes() != &metadata.recovery_public_key {
        return Err(ApiError::Forbidden(
            "device group password is incorrect".into(),
        ));
    }

    let chain = match store.read_epoch_chain() {
        Ok(Some(chain)) => chain,
        Ok(None) => {
            return Err(ApiError::Conflict(
                "epoch chain is missing; create a device group before removing a Device".into(),
            ))
        }
        Err(error) => return Err(ApiError::Internal(format!("read epoch chain: {error}"))),
    };
    if let Err(error) = chain.verify() {
        return Err(ApiError::Internal(format!(
            "epoch chain is invalid: {error}"
        )));
    }
    let ring = match store.read_content_key_ring() {
        Ok(Some(ring)) => ring,
        Ok(None) => return Err(ApiError::Conflict("Content Key ring is missing".into())),
        Err(error) => {
            return Err(ApiError::Internal(format!(
                "read Content Key ring: {error}"
            )))
        }
    };
    let active = match chain.active() {
        Ok(active) => active,
        Err(error) => {
            return Err(ApiError::Internal(format!(
                "active epoch is missing: {error}"
            )))
        }
    };
    let members: Vec<rua_sync::network_epoch::EpochMember> = active
        .members
        .iter()
        .filter(|member| &member.device_id != target)
        .cloned()
        .collect();

    rua_sync::network_epoch::rotate_content_key(&chain, &ring, local_device, &recovery, members)
        .map_err(|error| ApiError::Internal(format!("rotate Content Key epoch: {error}")))
}

async fn rename_device(
    state: axum::extract::State<AppState>,
    Json(body): Json<RenameDeviceRequest>,
) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let friendly_name = body.friendly_name.trim();
    if friendly_name.is_empty() {
        return ApiError::BadRequest("friendly_name must not be blank".into()).into_response();
    }

    let device_id_bytes = match parse_device_id(&body.device_id) {
        Ok(b) => b,
        Err(e) => return ApiError::BadRequest(e).into_response(),
    };

    let local_device = state
        .sync_device
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().cloned());
    let Some(local_device) = local_device else {
        return ApiError::Internal("local Device identity unavailable".into()).into_response();
    };
    let local_device_id = local_device.device_id_short();
    let is_self = is_self_device(&state, &device_id_bytes);

    let record = {
        let _apply_guard = state.inbound_apply_lock.lock().await;
        let store = rua_sync::control_store::SyncControlStore::from_data_dir(&state.rua_root);
        if is_self {
            store
                .commit_local_device_name(
                    &device_id_bytes,
                    &local_device.public_key().to_bytes(),
                    friendly_name,
                )
                .map(Some)
        } else {
            store.commit_device_name(&device_id_bytes, friendly_name, local_device_id)
        }
    };

    let name_record = match record {
        Ok(Some(record)) => record,
        Ok(None) => {
            return ApiError::NotFound(format!("unknown device: {}", body.device_id))
                .into_response()
        }
        Err(error) => {
            return ApiError::Internal(format!("commit device name: {error}")).into_response()
        }
    };

    let _ = crate::sync_publication::publish_sync_fact(
        &state,
        crate::sync_publication::SyncPublicationFact::DeviceListDeviceRenamed {
            device_id_hex: hex::encode(device_id_bytes),
            name_record,
        },
    )
    .await;

    let resp = serde_json::json!({
        "renamed": true,
        "device_id": body.device_id,
        "friendly_name": friendly_name,
    });
    (StatusCode::OK, Json(resp)).into_response()
}

async fn device_status(state: axum::extract::State<AppState>) -> Response {
    if let Some(r) = require_sync_enabled(&state) {
        return r;
    }
    let local_device_id = state
        .sync_device
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().map(|device| device.device_id_short()));
    // "Revoked" has exactly one meaning now: the local Device is no longer in
    // the active epoch's member table. There is no file-carried revocation
    // state; membership is the single source of truth.
    let is_revoked = match (local_device_id, state.read_verified_epoch_chain()) {
        (Some(local_device_id), Ok(chain)) => chain
            .active()
            .map(|active| {
                !active
                    .members
                    .iter()
                    .any(|member| member.device_id == local_device_id)
            })
            .unwrap_or(false),
        _ => false,
    };

    (StatusCode::OK, Json(DeviceStatusResponse { is_revoked })).into_response()
}

fn parse_device_id(hex_str: &str) -> Result<[u8; 8], String> {
    let bytes = hex::decode(hex_str).map_err(|e| format!("invalid device_id hex: {e}"))?;
    if bytes.len() != 8 {
        return Err(format!(
            "device_id must be 8 bytes (16 hex chars), got {}",
            bytes.len()
        ));
    }
    let mut arr = [0u8; 8];
    arr.copy_from_slice(&bytes);
    Ok(arr)
}

fn is_self_device(state: &AppState, device_id: &[u8; 8]) -> bool {
    state
        .sync_device
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().map(|device| device.device_id_short()))
        .as_ref()
        == Some(device_id)
}
