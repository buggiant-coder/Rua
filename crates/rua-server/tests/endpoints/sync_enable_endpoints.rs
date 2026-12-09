use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::Router;
use bytes::Bytes;
use http_body_util::BodyExt;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

use rua_server::endpoints::sync::router as sync_router;
use rua_server::endpoints::sync_devices::router as devices_router;
use rua_server::AppState;
use rua_sync::device_list::{DeviceEntry, DeviceList};
use rua_sync::identity::DeviceIdentity;

#[allow(clippy::duplicate_mod)]
#[path = "../support/sync_network.rs"]
mod sync_network;

#[derive(Debug)]
struct EchoDeviceSessionHandler;

#[async_trait]
impl rua_device_network::DeviceSessionCommandHandler for EchoDeviceSessionHandler {
    async fn handle_command(&self, payload: &[u8]) -> Result<Vec<u8>, String> {
        Ok(payload.to_vec())
    }
}

fn build_app() -> (Router, TempDir, AppState) {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");
    let state = AppState::from_tempdir(tmp.path().to_path_buf(), rua_server::ServerProfile::Test);
    let app = Router::new()
        .nest("/api", sync_router())
        .nest("/api", devices_router())
        .with_state(state.clone());
    (app, tmp, state)
}

fn build_sync_enabled_app() -> (Router, TempDir, AppState) {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");
    sync_network::enable_sync(tmp.path());

    let state = AppState::from_tempdir(tmp.path().to_path_buf(), rua_server::ServerProfile::Test);
    assert!(
        state.sync_enabled.load(std::sync::atomic::Ordering::SeqCst),
        "sync should be enabled for v4 emit regression test"
    );
    let app = Router::new()
        .nest("/api", sync_router())
        .nest("/api", devices_router())
        .with_state(state.clone());
    (app, tmp, state)
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("response is JSON")
}

async fn request_create_network(app: &Router) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/network/create")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"group_name":"Test Group","password":"correct horse battery staple","password_confirm":"correct horse battery staple"}"#))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn request_empty(app: &Router, method: &str, uri: &str) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response")
}

fn local_endpoint_addr(node: &rua_sync::endpoint::SyncNode) -> iroh::EndpointAddr {
    let mut endpoint_addr = iroh::EndpointAddr::new(node.node_id());
    for socket in node.endpoint().bound_sockets() {
        let ip = match socket.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        endpoint_addr
            .addrs
            .insert(iroh::TransportAddr::Ip(SocketAddr::new(ip, socket.port())));
    }
    endpoint_addr
}

async fn attach_remote_prompt_peer(
    state: &AppState,
) -> (
    tempfile::TempDir,
    rua_sync::endpoint::SyncNode,
    String,
    rua_sync::identity::DeviceIdentity,
) {
    let remote_dir = tempfile::tempdir().expect("remote tempdir");
    let remote_device = rua_sync::identity::DeviceIdentity::generate();
    // The remote Device must be a member of the active epoch before it writes:
    // inbound apply drops entries whose signed author is not in the epoch
    // manifest (ADR-0063). Joining through `authorize_member_join` exercises the
    // same sealed-grant path production pairing uses, and rewrites the device
    // group + epoch chain + Content Key ring on the host.
    seed_credentialed_group(state, &[&remote_device], TEST_GROUP_PASSWORD);

    state
        .ensure_device_network_runtime()
        .await
        .expect("start local Device Network Runtime");
    state
        .ensure_sync_runtime_active()
        .await
        .expect("start local Sync Runtime");
    let network = state
        .sync_network_secret
        .read()
        .unwrap()
        .as_ref()
        .cloned()
        .expect("local network secret");
    let local_device = state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .cloned()
        .expect("local Device");
    let local_node = state
        .sync_node
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("local SyncNode");

    // The pairing flow in this feat still transfers only the namespace secret,
    // so the fixture shares the host's paired trust state explicitly: the
    // epoch chain, Device Group, Content Key ring, and the full Device List
    // that admits both Devices.
    let paired_device_list =
        rua_sync::control_store::SyncControlStore::from_data_dir(&state.rua_root)
            .read_device_list()
            .expect("read paired Device List");
    sync_network::share_network_state_with_peer(
        &state.rua_root,
        remote_dir.path(),
        &remote_device,
        &paired_device_list,
    );
    let remote_node = rua_sync::endpoint::SyncNode::bind(
        remote_dir.path(),
        network.namespace_secret(),
        &remote_device,
        None,
    )
    .await
    .expect("bind remote SyncNode");
    let remote_log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
        remote_node.doc().clone(),
        remote_device.to_iroh_author(),
        remote_node.sync_key().clone(),
        remote_node.blobs_store().clone(),
    );
    let remote_addr = local_endpoint_addr(&remote_node);
    local_node
        .register_peer(remote_addr.clone())
        .await
        .expect("register remote peer");
    let entry =
        |device: &rua_sync::identity::DeviceIdentity, direct_addrs: Vec<String>| -> DeviceEntry {
            DeviceEntry {
                device_id: device.device_id_short(),
                public_key: *device.public_key().as_bytes(),
                label: "test".to_string(),
                friendly_name: hex::encode(device.device_id_short()),
                added_at_ms: 1,
                last_seen_ms: 1,
                direct_addrs,
            }
        };
    rua_sync::control_store::SyncControlStore::from_data_dir(&state.rua_root)
        .write_device_list(&DeviceList {
            devices: vec![
                entry(&local_device, Vec::new()),
                entry(
                    &remote_device,
                    remote_addr.ip_addrs().map(ToString::to_string).collect(),
                ),
            ],
            ..Default::default()
        })
        .expect("write paired Device List");

    let change = rua_sync::prompt_adapter::PromptLibrarySyncAdapter::upsert_change(
        "sync-now-op",
        "sync-now.md",
        "received before Sync now returned",
        hex::encode(remote_device.device_id_short()),
        rua_sync::hlc::HlcTimestamp {
            wall_ms: 42,
            counter: 0,
            device_id: remote_device.device_id_short(),
        },
    );
    remote_log
        .append_change(&change)
        .await
        .expect("append remote Prompt");

    let remote_node_id = remote_node.node_id().to_string();
    (remote_dir, remote_node, remote_node_id, remote_device)
}

async fn collect_v4_changes(state: &AppState) -> Vec<rua_sync::opaque_replica_log::SyncChange> {
    let (sync_doc, blobs_store) = {
        let guard = state.sync_node.lock().await;
        let node = guard.as_ref().expect("sync node");
        (node.doc().clone(), node.blobs_store().clone())
    };
    let device = state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .expect("device")
        .clone();
    // Read with the active key first, then each retired epoch key: a test that
    // seeds a device group after startup leaves older entries on epoch 1.
    let mut sync_keys = vec![state.active_sync_key().expect("active sync key")];
    if let Ok(Some(ring)) =
        rua_sync::control_store::SyncControlStore::from_sync_dir(state.rua_root.join("sync"))
            .read_content_key_ring()
    {
        for epoch in ring.retired_epochs() {
            if let Some(key) = ring.key_for_epoch(epoch) {
                sync_keys.push(rua_sync::crypto::SyncKey::from_content_key(key));
            }
        }
    }
    let logs: Vec<_> = sync_keys
        .into_iter()
        .map(|sync_key| {
            rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
                sync_doc.clone(),
                device.to_iroh_author(),
                sync_key,
                blobs_store.clone(),
            )
        })
        .collect();

    let entries = sync_doc
        .get_many(iroh_docs::store::Query::all().build())
        .await
        .expect("query Replica Log");
    let entries = futures_util::TryStreamExt::try_collect::<Vec<_>>(entries)
        .await
        .expect("Replica Log entries");
    let mut changes = Vec::new();
    for entry in entries {
        for log in &logs {
            if let Ok(Some(frame)) = log.read_frame(entry.author(), entry.key()).await {
                changes.extend(frame.into_changes());
                break;
            }
        }
    }
    changes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_returns_disabled_by_default() {
    let (app, _tmp, _state) = build_app();

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/sync/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["enabled"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_cycle_returns_422_when_disabled() {
    let (app, _tmp, _state) = build_app();

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/cycle")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = json_body(resp).await;
    assert_eq!(body["reason"], "not_enabled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sync_now_returns_only_after_remote_prompt_is_applied_locally() {
    let (app, _tmp, state) = build_sync_enabled_app();
    let (_remote_dir, remote_node, remote_node_id, _remote_device) =
        attach_remote_prompt_peer(&state).await;

    let resp = request_empty(&app, "POST", "/api/sync/cycle").await;

    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["peer_node_id"], remote_node_id);
    assert!(body["repair"].is_object());
    assert_eq!(body["repair"]["errors"], serde_json::json!([]));
    assert!(body["transport_duration_ms"].is_number());
    assert!(body["local_apply_duration_ms"].is_number());
    assert_eq!(
        std::fs::read_to_string(state.rua_root.join("prompt_library/sync-now.md"))
            .expect("Prompt must exist before Sync now returns"),
        "received before Sync now returned"
    );
    let sync_now = state
        .sync_stage_recorder
        .snapshot()
        .last_sync_now
        .expect("Sync now diagnostics");
    assert_eq!(
        sync_now.selected_peer_node_id.as_deref(),
        Some(remote_node_id.as_str())
    );
    assert_eq!(
        sync_now.transport_status,
        rua_sync::stage_diagnostics::SyncStageStatus::Success
    );
    assert_eq!(
        sync_now.local_completion_status,
        rua_sync::stage_diagnostics::SyncNowLocalCompletionStatus::Success
    );

    remote_node.shutdown().await;
    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sync_now_reports_local_inbox_drain_failure() {
    let (app, _tmp, state) = build_sync_enabled_app();
    let (_remote_dir, remote_node, _remote_node_id, remote_device) =
        attach_remote_prompt_peer(&state).await;
    let log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
        remote_node.doc().clone(),
        remote_device.to_iroh_author(),
        remote_node.sync_key().clone(),
        remote_node.blobs_store().clone(),
    );
    let key = log.record_entry_key("prompts", "unreadable.md");
    let tag = remote_node
        .blobs_store()
        .add_bytes(Bytes::from_static(b"bad"))
        .await
        .expect("add malformed replica payload");
    remote_node
        .doc()
        .set_hash(
            remote_device.to_iroh_author().id(),
            Bytes::from(key),
            tag.hash,
            3,
        )
        .await
        .expect("append malformed replica entry");

    let resp = request_empty(&app, "POST", "/api/sync/cycle").await;

    let status = resp.status();
    let body = json_body(resp).await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "response={body:?}, inbox={:?}",
        state.inbound_inbox.diagnostics(1).unwrap()
    );
    assert_eq!(body["reason"], "inbox_drain_failed");
    assert!(body["detail"]
        .as_str()
        .expect("detail")
        .contains("drain incomplete"));

    remote_node.shutdown().await;
    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_now_reports_no_eligible_peer_when_device_list_has_no_remote() {
    let (app, _tmp, state) = build_sync_enabled_app();
    state
        .ensure_device_network_runtime()
        .await
        .expect("start Device Network Runtime");
    state
        .ensure_sync_runtime_active()
        .await
        .expect("start Sync Runtime");

    let resp = request_empty(&app, "POST", "/api/sync/cycle").await;

    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = json_body(resp).await;
    assert_eq!(body["reason"], "no_eligible_peer");
    assert!(body["detail"]
        .as_str()
        .expect("detail")
        .contains("no remote peers"));

    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sync_now_does_not_fallback_after_selected_peer_failure() {
    let (app, _tmp, state) = build_sync_enabled_app();
    let (_remote_dir, remote_node, _remote_node_id, _remote_device) =
        attach_remote_prompt_peer(&state).await;
    let fake_device = rua_sync::identity::DeviceIdentity::generate();
    let fake_node_id =
        iroh::PublicKey::from_bytes(fake_device.public_key().as_bytes()).expect("fake node id");

    let sync_dir = state.rua_root.join("sync");
    let mut device_list = rua_server::sync_peer_directory::load_device_list(&sync_dir);
    device_list.devices.insert(
        1,
        DeviceEntry {
            device_id: fake_device.device_id_short(),
            public_key: *fake_device.public_key().as_bytes(),
            label: "unreachable".to_string(),
            friendly_name: "unreachable-best-peer".to_string(),
            added_at_ms: 10_000,
            last_seen_ms: 10_000,
            direct_addrs: Vec::new(),
        },
    );
    rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir)
        .write_device_list(&device_list)
        .expect("write best-peer ordering");
    let mut health = rua_server::sync_cycle::PeerHealthState::default();
    health.peers.insert(
        fake_node_id.to_string(),
        rua_server::sync_cycle::PeerHealthEntry {
            consecutive_failures: 1,
            last_failure_ms: Some(1),
            last_success_ms: None,
        },
    );
    rua_server::sync_peer_directory::save_peer_health(&sync_dir, &health)
        .expect("write fake peer health");
    let fake_short = fake_node_id.fmt_short().to_string();

    let resp = request_empty(&app, "POST", "/api/sync/cycle").await;

    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = json_body(resp).await;
    assert_eq!(body["reason"], "timeout");
    assert!(body["detail"]
        .as_str()
        .expect("detail")
        .contains(&fake_short));
    let transport = rua_server::sync_cycle::load_transport_stats(&sync_dir);
    assert_eq!(
        transport
            .last_cycle
            .as_ref()
            .expect("failed selected-peer attempt")
            .peer_node_id,
        fake_node_id.to_string(),
        "Sync now must stop after the selected best peer fails"
    );

    remote_node.shutdown().await;
    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn targeted_sync_cycle_returns_422_when_disabled() {
    let (app, _tmp, _state) = build_app();

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/cycle/target")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&serde_json::json!({
                        "target_device_id": "0102030405060708"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = json_body(resp).await;
    assert_eq!(body["reason"], "not_enabled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn targeted_sync_cycle_rejects_unknown_target_device() {
    let (app, _tmp, _state) = build_sync_enabled_app();

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/cycle/target")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&serde_json::json!({
                        "target_device_id": "0102030405060708"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = json_body(resp).await;
    assert_eq!(body["reason"], "invalid_target");
    assert!(
        body["detail"]
            .as_str()
            .expect("detail")
            .contains("target device not found"),
        "detail should explain target lookup failure: {body:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_returns_local_device_when_sync_is_disabled() {
    let (app, _tmp, state) = build_app();
    let local_device_id = state
        .sync_device
        .read()
        .expect("sync device lock")
        .as_ref()
        .map(|device| hex::encode(device.device_id_short()))
        .expect("test Device identity");

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/sync/devices")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let devices = body["devices"].as_array().expect("devices array");
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["device_id"], local_device_id);
    assert_eq!(devices[0]["is_self"], true);
    assert_eq!(devices[0]["connectivity_state"], "connected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_include_local_device_when_sync_is_enabled() {
    let (app, _tmp, state) = build_sync_enabled_app();
    let local_device_id = state
        .sync_device
        .read()
        .expect("sync device lock")
        .as_ref()
        .map(|device| hex::encode(device.device_id_short()))
        .expect("test Device identity");

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/sync/devices")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert!(body["devices"].as_array().is_some_and(|devices| devices
        .iter()
        .any(|device| device["device_id"] == local_device_id && device["is_self"] == true)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_use_the_shared_connectivity_projection() {
    let (app, tmp, state) = build_sync_enabled_app();
    seed_device_list(
        tmp.path(),
        vec![
            local_device_entry(&state, "desktop"),
            sample_device(2, "idle-phone"),
        ],
    );

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/sync/devices")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let devices = body["devices"].as_array().expect("devices");
    assert!(devices.iter().any(|device| {
        device["is_self"] == true && device["connectivity_state"] == "connected"
    }));
    assert!(devices.iter().any(|device| {
        device["device_id"] == "0202020202020202"
            && device["connectivity_state"] == "not_connected"
            && device["session_path"] == serde_json::Value::Null
            && device["session_rtt_ms"] == serde_json::Value::Null
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_activity_exposes_an_event_stream() {
    let (app, _tmp, _state) = build_sync_enabled_app();

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/sync/devices/activity")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/event-stream")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enable_flag_persisted_across_restarts() {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");

    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    std::fs::write(sync_dir.join("enabled"), "true").expect("write flag");

    let state = AppState::from_tempdir(tmp.path().to_path_buf(), rua_server::ServerProfile::Test);

    assert!(
        state.sync_enabled.load(std::sync::atomic::Ordering::SeqCst),
        "sync_enabled should be true when flag file exists"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enabling_existing_network_installs_one_coherent_device_runtime() {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let network_secret = rua_sync::identity::NetworkSecret::generate();
    network_secret.save(&sync_dir).expect("save network secret");
    let expected_network_id = hex::encode(network_secret.namespace_id().as_bytes());

    let state =
        AppState::from_tempdir(tmp.path().to_path_buf(), rua_server::ServerProfile::Desktop);
    assert!(state.device_network.lock().await.is_none());
    let app = Router::new()
        .nest("/api", sync_router())
        .with_state(state.clone());

    let resp = request_empty(&app, "POST", "/api/sync/enable").await;
    assert_eq!(resp.status(), StatusCode::OK);

    let runtime = state
        .device_network
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("Device Network Runtime");
    let runtime_endpoint_id = runtime.endpoint().id();
    assert_eq!(runtime.diagnostics().state, "active");
    assert_eq!(runtime.diagnostics().network_id, expected_network_id);
    assert_eq!(
        state
            .sync_node
            .lock()
            .await
            .as_ref()
            .expect("Sync consumer")
            .endpoint()
            .id(),
        runtime_endpoint_id
    );
    assert!(state
        .sync_transfer_session_manager
        .read()
        .expect("transfer session manager lock")
        .is_some());

    let resp = request_empty(&app, "GET", "/api/sync/diagnostics").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["device_network"]["state"], "active");
    assert_eq!(
        body["device_network"]["endpoint_id"],
        runtime_endpoint_id.to_string()
    );
    assert_eq!(body["device_network"]["network_id"], expected_network_id);
    assert_eq!(
        body["device_network"]["device_sessions"]["physical_dial_attempts"],
        0
    );
    assert_eq!(
        body["device_network"]["device_sessions"]["sessions"],
        serde_json::json!([])
    );

    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creating_then_disabling_network_closes_and_clears_device_runtime() {
    let (app, _tmp, state) = build_app();
    let resp = request_empty(&app, "POST", "/api/sync/enable").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(state.device_network.lock().await.is_none());

    let resp = request_create_network(&app).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let endpoint = state
        .device_network
        .lock()
        .await
        .as_ref()
        .expect("Device Network Runtime")
        .endpoint()
        .clone();
    assert!(!endpoint.is_closed());

    let resp = request_empty(&app, "POST", "/api/sync/disable").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(endpoint.is_closed());
    assert!(state.device_network.lock().await.is_none());
    assert!(state.sync_node.lock().await.is_none());
    assert!(state
        .sync_transfer_session_manager
        .read()
        .expect("transfer session manager lock")
        .is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paired_network_restart_rebuilds_runtime_with_stable_identity_and_membership() {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    std::fs::write(sync_dir.join("enabled"), "true").expect("write flag");
    let network_secret = rua_sync::identity::NetworkSecret::generate();
    network_secret.save(&sync_dir).expect("save network secret");

    let first = AppState::from_tempdir(tmp.path().to_path_buf(), rua_server::ServerProfile::Test);
    let first_runtime = first
        .device_network
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("first runtime");
    let first_endpoint = first_runtime.endpoint().clone();
    let first_diagnostics = first_runtime.diagnostics();
    first.clear_sync_node().await;
    assert!(first_endpoint.is_closed());
    drop(first);

    let restarted =
        AppState::from_tempdir(tmp.path().to_path_buf(), rua_server::ServerProfile::Test);
    let restarted_runtime = restarted
        .device_network
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("restarted runtime");
    let restarted_diagnostics = restarted_runtime.diagnostics();
    assert_eq!(
        restarted_diagnostics.local_device_id,
        first_diagnostics.local_device_id
    );
    assert_eq!(
        restarted_diagnostics.network_id,
        first_diagnostics.network_id
    );
    assert_eq!(restarted_diagnostics.state, "active");
    assert!(!restarted_runtime.endpoint().is_closed());

    restarted.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_device_updates_local_device_list_and_publishes_tombstone() {
    let (app, tmp, state) = build_sync_enabled_app();
    let old_namespace_id = state
        .sync_network_secret
        .read()
        .unwrap()
        .as_ref()
        .expect("network secret")
        .namespace_id();
    seed_device_list(
        tmp.path(),
        vec![
            local_device_entry(&state, "desktop"),
            sample_device(2, "old-phone"),
        ],
    );
    seed_group_from_device_list(&state, TEST_GROUP_PASSWORD);

    let resp = remove_device_request(&app, "0202020202020202", TEST_GROUP_PASSWORD).await;

    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["mode"], "device_list");
    let device_list = read_device_list(tmp.path());
    assert_eq!(device_list.devices.len(), 1);
    assert!(device_list.contains_device(
        &state
            .sync_device
            .read()
            .unwrap()
            .as_ref()
            .expect("sync device")
            .device_id_short()
    ));
    assert!(!device_list.contains_device(&[2; 8]));
    let new_namespace_id = state
        .bound_sync_network()
        .await
        .expect("runtime rebound after remove")
        .namespace_id();
    assert_eq!(
        old_namespace_id, new_namespace_id,
        "device-list removal must not rotate namespace through a custom control protocol"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_device_closes_the_shared_session_and_prevents_new_streams() {
    let (app, tmp, state) = build_sync_enabled_app();
    let local_runtime = state
        .device_network
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("local Device Network Runtime");
    let local_device = local_device_entry(&state, "desktop");
    let network_secret = state
        .sync_network_secret
        .read()
        .expect("network secret lock")
        .as_ref()
        .expect("network secret")
        .to_bytes();

    let remote_dir = TempDir::new().expect("remote tempdir");
    let remote_sync_dir = remote_dir.path().join("sync");
    std::fs::create_dir_all(&remote_sync_dir).expect("remote sync dir");
    let mut local_peer = local_device.clone();
    local_peer.direct_addrs = endpoint_direct_addrs(local_runtime.endpoint());
    std::fs::write(
        remote_sync_dir.join("device_list.json"),
        serde_json::to_vec_pretty(&DeviceList {
            devices: vec![local_peer],
            ..Default::default()
        })
        .expect("serialize remote peer list"),
    )
    .expect("write remote peer list");
    let remote_secret = iroh::SecretKey::from_bytes(&[91; 32]);
    let remote_identity = rua_device_network::DeviceNetworkIdentity::new(remote_secret.clone());
    let remote_device_id = hex::encode(remote_identity.local_device_id());
    let remote_bootstrap = rua_device_network::DeviceNetworkBootstrap::bind(
        rua_device_network::DeviceNetworkPreset::Local,
        remote_identity,
        rua_device_network::BoundDeviceNetworkMembership::new(network_secret),
        rua_device_network::DevicePeerDirectory::from_sync_dir(&remote_sync_dir),
    )
    .await
    .expect("bind remote runtime");
    let remote_runtime =
        remote_bootstrap.spawn_with_command_handler(Vec::new(), Arc::new(EchoDeviceSessionHandler));
    let mut remote_addr = iroh::EndpointAddr::new(remote_runtime.endpoint().id());
    for addr in endpoint_direct_addrs(remote_runtime.endpoint()) {
        remote_addr
            .addrs
            .insert(iroh::TransportAddr::Ip(addr.parse().expect("socket addr")));
    }
    let remote_entry = DeviceEntry {
        device_id: remote_runtime.identity().local_device_id(),
        public_key: *remote_secret.public().as_bytes(),
        label: "remote-phone".to_string(),
        friendly_name: "Remote phone".to_string(),
        added_at_ms: 1,
        last_seen_ms: 1,
        direct_addrs: endpoint_direct_addrs(remote_runtime.endpoint()),
    };
    seed_device_list(tmp.path(), vec![local_device, remote_entry]);
    seed_group_from_device_list(&state, TEST_GROUP_PASSWORD);

    let response = local_runtime
        .session_manager()
        .command(
            &remote_device_id,
            remote_addr.clone(),
            b"before-remove",
            Duration::from_secs(5),
        )
        .await
        .expect("establish shared session");
    assert_eq!(response, b"before-remove");
    assert_eq!(
        local_runtime.connectivity_state(&remote_device_id).unwrap(),
        rua_device_network::DeviceConnectivityState::Connected
    );
    let devices_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/sync/devices")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let devices_body = json_body(devices_resp).await;
    let remote_device = devices_body["devices"]
        .as_array()
        .and_then(|devices| {
            devices
                .iter()
                .find(|device| device["device_id"] == remote_device_id)
        })
        .expect("remote Device projection");
    assert_eq!(remote_device["connectivity_state"], "connected");
    match remote_device["session_path"].as_str() {
        Some(path) => {
            assert!(matches!(path, "direct" | "relay" | "other"));
            assert!(remote_device["session_rtt_ms"].as_u64().is_some());
        }
        None => assert!(remote_device["session_rtt_ms"].is_null()),
    }

    let resp = remove_device_request(&app, &remote_device_id, TEST_GROUP_PASSWORD).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(local_runtime.connectivity().is_empty());

    let error = local_runtime
        .session_manager()
        .command(
            &hex::encode(remote_runtime.identity().local_device_id()),
            remote_addr,
            b"after-remove",
            Duration::from_secs(2),
        )
        .await
        .expect_err("removed Device must not open a new logical stream");
    assert!(matches!(
        error,
        rua_device_network::DeviceSessionError::PeerNotPaired(_)
    ));

    remote_runtime.shutdown().await.expect("shutdown remote");
    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_device_keeps_unreachable_devices_and_publishes_removed_device_tombstone() {
    let (app, tmp, state) = build_sync_enabled_app();
    let old_namespace_id = state
        .sync_network_secret
        .read()
        .unwrap()
        .as_ref()
        .expect("network secret")
        .namespace_id();
    let local_public_key = *state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .expect("sync device")
        .public_key()
        .as_bytes();
    seed_device_list(
        tmp.path(),
        vec![
            local_device_entry(&state, "desktop"),
            sample_device(2, "old-phone"),
            sample_device_with_public_key(4, local_public_key, "offline-tablet"),
        ],
    );
    seed_group_from_device_list(&state, TEST_GROUP_PASSWORD);

    let resp = remove_device_request(&app, "0202020202020202", TEST_GROUP_PASSWORD).await;

    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["mode"], "device_list");
    let device_list = read_device_list(tmp.path());
    assert!(device_list.contains_device(&[4; 8]));
    assert!(!device_list.contains_device(&[2; 8]));
    assert!(!tmp.path().join("sync").join("pending_rekeys.json").exists());
    let new_namespace_id = state
        .bound_sync_network()
        .await
        .expect("runtime rebound after remove")
        .namespace_id();
    assert_eq!(old_namespace_id, new_namespace_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_device_updates_local_device_list() {
    let (app, tmp, state) = build_app();
    state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    seed_device_list(tmp.path(), vec![sample_device(2, "old-phone")]);

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/devices/rename")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"device_id":"0202020202020202","friendly_name":"daily phone"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let device_list = read_device_list(tmp.path());
    assert_eq!(device_list.devices[0].friendly_name, "daily phone");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unbound_local_rename_survives_stale_owner_snapshot_and_full_export() {
    use rua_sync::device_list_adapter::DeviceListSyncAdapter;
    use rua_sync::hlc::HlcTimestamp;
    use rua_sync::merge_store::MergeStore;
    use rua_sync::sync_registry::{DomainSyncAdapter, SyncRegistry};

    let (app, tmp, state) = build_app();
    state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    seed_device_list(tmp.path(), vec![sample_device(2, "old-phone")]);
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/devices/rename")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"device_id":"0202020202020202","friendly_name":"daily phone"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let adapter = DeviceListSyncAdapter::new(tmp.path().to_path_buf(), "windows");
    let store = MergeStore::open(&tmp.path().join("merge")).unwrap();
    let stale = DeviceListSyncAdapter::snapshot_change(
        "stale-owner",
        sample_device(2, "old-phone"),
        "0202020202020202",
        HlcTimestamp {
            wall_ms: 1,
            counter: 0,
            device_id: [2; 8],
        },
    );
    adapter.apply_change(&stale, &store).await.unwrap();
    assert_eq!(
        read_device_list(tmp.path()).devices[0].friendly_name,
        "daily phone"
    );

    // Publication was unavailable; the committed name must recover from the
    // canonical list alone when a network is later bound.
    let peer = TempDir::new().unwrap();
    seed_device_list(peer.path(), vec![sample_device(2, "old-phone")]);
    let mut registry = SyncRegistry::new();
    registry
        .register(Arc::new(DeviceListSyncAdapter::new(
            peer.path().to_path_buf(),
            "peer",
        )))
        .unwrap();
    let peer_store = MergeStore::open(&peer.path().join("merge")).unwrap();
    for change in adapter.export_records().await.unwrap() {
        registry.apply_change(&change, &peer_store).await.unwrap();
    }
    assert_eq!(
        read_device_list(peer.path()).devices[0].friendly_name,
        "daily phone"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_device_emits_device_list_v4_when_sync_enabled() {
    let (app, tmp, state) = build_sync_enabled_app();
    seed_device_list(tmp.path(), vec![sample_device(2, "old-phone")]);

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/devices/rename")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"device_id":"0202020202020202","friendly_name":"daily phone"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let changes = collect_v4_changes(&state).await;
    let rename_change = changes.iter().find(|change| {
        change.domain == "device_list"
            && change.record_id == "0202020202020202"
            && change.kind == "rename"
    });
    assert!(
        rename_change.is_some_and(|change| {
            change.payload["device_id"] == "0202020202020202"
                && change.payload["friendly_name"] == "daily phone"
        }),
        "device rename must append a device_list v4 rename change; got {changes:#?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_device_publishes_device_list_tombstone() {
    let (app, tmp, state) = build_sync_enabled_app();
    seed_device_list(
        tmp.path(),
        vec![
            local_device_entry(&state, "desktop"),
            sample_device(2, "old-phone"),
        ],
    );
    seed_group_from_device_list(&state, TEST_GROUP_PASSWORD);

    let resp = remove_device_request(&app, "0202020202020202", TEST_GROUP_PASSWORD).await;

    assert_eq!(resp.status(), StatusCode::OK);
    let changes = collect_v4_changes(&state).await;
    let remove_change = changes.iter().find(|change| {
        change.domain == "device_list"
            && change.record_id == "0202020202020202"
            && change.kind == "remove"
    });
    assert!(
        remove_change.is_some_and(|change| change.payload["device_id"] == "0202020202020202"),
        "device removal must append a device_list tombstone for explicit iroh-docs fanout; got {changes:#?}"
    );
}

/// Give an already-seeded Device List a device group whose active epoch lists
/// exactly those rows (plus the local Device).
fn seed_group_from_device_list(state: &AppState, password: &str) -> ed25519_dalek::SigningKey {
    let local_device = state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .expect("local device")
        .clone();
    let network =
        sync_network::seed_sync_network_from_device_list(&state.rua_root, &local_device, password);
    if let Some(key) = network.content_key_ring.active_sync_key() {
        *state.sync_key_cell.write().unwrap() = Some(key);
    }
    network.recovery_signing_key
}

fn sample_device(id_byte: u8, friendly_name: &str) -> DeviceEntry {
    sample_device_with_public_key(id_byte, [id_byte; 32], friendly_name)
}

fn sample_device_with_public_key(
    id_byte: u8,
    public_key: [u8; 32],
    friendly_name: &str,
) -> DeviceEntry {
    DeviceEntry {
        device_id: [id_byte; 8],
        public_key,
        label: friendly_name.to_string(),
        friendly_name: friendly_name.to_string(),
        added_at_ms: 1_000,
        last_seen_ms: 1_000,
        direct_addrs: Vec::new(),
    }
}

fn local_device_entry(state: &AppState, friendly_name: &str) -> DeviceEntry {
    let device = state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .expect("sync device")
        .clone();
    DeviceEntry {
        device_id: device.device_id_short(),
        public_key: *device.public_key().as_bytes(),
        label: friendly_name.to_string(),
        friendly_name: friendly_name.to_string(),
        added_at_ms: 1_000,
        last_seen_ms: 1_000,
        direct_addrs: Vec::new(),
    }
}

fn endpoint_direct_addrs(endpoint: &iroh::Endpoint) -> Vec<String> {
    endpoint
        .bound_sockets()
        .into_iter()
        .map(|socket| match socket {
            std::net::SocketAddr::V4(socket) if socket.ip().is_unspecified() => {
                std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, socket.port()))
            }
            std::net::SocketAddr::V6(socket) if socket.ip().is_unspecified() => {
                std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, socket.port()))
            }
            socket => socket,
        })
        .map(|socket| socket.to_string())
        .collect()
}

fn seed_device_list(root: &std::path::Path, devices: Vec<DeviceEntry>) {
    let path = root.join("sync").join("device_list.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        path,
        serde_json::to_vec_pretty(&DeviceList {
            devices,
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
}

/// Write a root epoch whose member table mirrors the seeded Device List.
///
/// Presence derives eligibility only from the active epoch member table.
fn seed_epoch_members_from_device_list(state: &AppState) {
    let local_device = state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .expect("local device")
        .clone();
    sync_network::seed_sync_network_from_device_list(
        &state.rua_root,
        &local_device,
        TEST_GROUP_PASSWORD,
    );
}

fn read_device_list(root: &std::path::Path) -> DeviceList {
    serde_json::from_str(
        &std::fs::read_to_string(root.join("sync").join("device_list.json")).unwrap(),
    )
    .unwrap()
}

fn devices_router_for(state: AppState) -> Router {
    Router::new()
        .nest("/api", sync_router())
        .nest("/api", devices_router())
        .with_state(state)
}

async fn rename_request(
    app: &Router,
    device_id: &str,
    friendly_name: &str,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/devices/rename")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "device_id": device_id,
                        "friendly_name": friendly_name,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_rename_persists_before_pairing_and_survives_appstate_rebuild() {
    let (app, tmp, state) = build_app();
    state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(
        !tmp.path().join("sync").join("device_list.json").exists(),
        "precondition: sync enabled but never paired"
    );

    let resp = request_empty(&app, "GET", "/api/sync/devices").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let local_id = body["devices"][0]["device_id"]
        .as_str()
        .expect("local device id")
        .to_string();
    let local_public_key = body["devices"][0]["public_key"]
        .as_str()
        .expect("local public key")
        .to_string();

    let resp = rename_request(&app, &local_id, "  我的 Mac  ").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["renamed"], true);
    assert_eq!(body["friendly_name"], "我的 Mac");

    let resp = request_empty(&app, "GET", "/api/sync/devices").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let local = body["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["device_id"] == local_id.as_str())
        .expect("local device still listed");
    assert_eq!(local["friendly_name"], "我的 Mac");

    let stored = read_device_list(tmp.path());
    let entry = stored
        .devices
        .iter()
        .find(|device| hex::encode(device.device_id) == local_id)
        .expect("local row persisted");
    assert_eq!(entry.friendly_name, "我的 Mac");
    assert_eq!(hex::encode(entry.public_key), local_public_key);
    assert_eq!(
        stored.name_records[&local_id].friendly_name, "我的 Mac",
        "name fact persisted with the row"
    );

    drop(app);
    drop(state);
    let rebuilt = AppState::from_tempdir(tmp.path().to_path_buf(), rua_server::ServerProfile::Test);
    rebuilt
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let rebuilt_app = devices_router_for(rebuilt.clone());

    let resp = request_empty(&rebuilt_app, "GET", "/api/sync/devices").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let local = body["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["device_id"] == local_id.as_str())
        .expect("local device after rebuild");
    assert_eq!(
        local["friendly_name"], "我的 Mac",
        "saved name must survive AppState rebuild"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_rename_survives_disable_then_enable() {
    let (app, tmp, state) = build_sync_enabled_app();

    let resp = request_empty(&app, "GET", "/api/sync/devices").await;
    let body = json_body(resp).await;
    let local_id = body["devices"][0]["device_id"]
        .as_str()
        .expect("local device id")
        .to_string();

    let resp = rename_request(&app, &local_id, "Renamed Before Disable").await;
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = request_empty(&app, "POST", "/api/sync/disable").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        tmp.path().join("sync").join("device_list.json").exists(),
        "disable must keep the device list projection instead of deleting it"
    );
    let stored = read_device_list(tmp.path());
    assert!(
        stored
            .devices
            .iter()
            .any(|device| hex::encode(device.device_id) == local_id),
        "disable keeps the local row"
    );
    assert!(
        stored.name_records.contains_key(&local_id),
        "disable keeps the local name fact"
    );

    let resp = request_empty(&app, "POST", "/api/sync/enable").await;
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = request_empty(&app, "GET", "/api/sync/devices").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    let local = body["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["device_id"] == local_id.as_str())
        .expect("local device after re-enable");
    assert_eq!(local["friendly_name"], "Renamed Before Disable");

    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_unknown_remote_device_returns_404_and_creates_no_member() {
    let (app, tmp, state) = build_app();
    state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let resp = rename_request(&app, "9999999999999999", "ghost").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let body = json_body(resp).await;
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|detail| !detail.is_empty()),
        "404 uses the server-standard detail shape; got {body}"
    );
    assert_ne!(body["renamed"], true);

    let path = tmp.path().join("sync").join("device_list.json");
    if path.exists() {
        assert!(
            !read_device_list(tmp.path()).contains_device(&[0x99; 8]),
            "unknown remote rename must not create a member row"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_blank_friendly_name_returns_400() {
    let (app, _tmp, state) = build_app();
    state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let resp = request_empty(&app, "GET", "/api/sync/devices").await;
    let body = json_body(resp).await;
    let local_id = body["devices"][0]["device_id"]
        .as_str()
        .expect("local device id")
        .to_string();

    let resp = rename_request(&app, &local_id, "   ").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = json_body(resp).await;
    assert!(body["detail"].as_str().is_some(), "got {body}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_persistence_failure_returns_500_without_renamed_true() {
    let (app, tmp, state) = build_app();
    state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let resp = request_empty(&app, "GET", "/api/sync/devices").await;
    let body = json_body(resp).await;
    let local_id = body["devices"][0]["device_id"]
        .as_str()
        .expect("local device id")
        .to_string();

    std::fs::create_dir_all(tmp.path().join("sync").join("device_list.json"))
        .expect("block device_list.json with a directory");

    let resp = rename_request(&app, &local_id, "cannot persist").await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = json_body(resp).await;
    assert_ne!(body["renamed"], true, "got {body}");
    assert!(body["detail"].as_str().is_some(), "got {body}");
}

fn real_peer_entry(secret_byte: u8, friendly_name: &str) -> DeviceEntry {
    let public_key = *iroh::SecretKey::from_bytes(&[secret_byte; 32])
        .public()
        .as_bytes();
    let mut device_id = [0u8; 8];
    device_id.copy_from_slice(&public_key[..8]);
    DeviceEntry {
        device_id,
        public_key,
        label: friendly_name.to_string(),
        friendly_name: friendly_name.to_string(),
        added_at_ms: 1_000,
        last_seen_ms: 1_000,
        direct_addrs: Vec::new(),
    }
}

async fn wait_for_presence_interest(state: &AppState, peer_id: &str) {
    for _ in 0..200 {
        state.device_presence.reconcile().await;
        if state
            .device_presence
            .diagnostics()
            .interests
            .iter()
            .any(|interest| interest == peer_id)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "Device Presence never retained {peer_id}: {:?}",
        state.device_presence.diagnostics()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_device_releases_presence_demand_and_lease() {
    let (app, tmp, state) = build_sync_enabled_app();
    let peer = real_peer_entry(2, "old-phone");
    let peer_id = hex::encode(peer.device_id);
    seed_device_list(
        tmp.path(),
        vec![local_device_entry(&state, "desktop"), peer],
    );
    seed_group_from_device_list(&state, TEST_GROUP_PASSWORD);
    state.device_presence.set_global_presence(true).await;
    state
        .device_presence
        .upsert_lease(
            "picker-tab",
            rua_server::services::device_presence::LeaseReason::DevicePicker,
            vec![peer_id.clone()],
            120_000,
        )
        .await
        .expect("picker lease");
    wait_for_presence_interest(&state, &peer_id).await;

    let resp = remove_device_request(&app, &peer_id, TEST_GROUP_PASSWORD).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let diagnostics = state.device_presence.diagnostics();
    assert!(
        !diagnostics.interests.contains(&peer_id),
        "removed Device must lose its Presence interest: {diagnostics:?}"
    );
    assert!(
        !diagnostics.desired_peers.contains(&peer_id),
        "removed Device must leave the desired set: {diagnostics:?}"
    );
    assert!(
        diagnostics
            .leases
            .iter()
            .all(|lease| !lease.device_ids.contains(&peer_id)),
        "removed Device must be pruned from leases: {diagnostics:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disable_sync_releases_every_presence_lease_and_interest() {
    let (app, tmp, state) = build_sync_enabled_app();
    let peer = real_peer_entry(3, "phone");
    let peer_id = hex::encode(peer.device_id);
    seed_device_list(
        tmp.path(),
        vec![local_device_entry(&state, "desktop"), peer],
    );
    seed_epoch_members_from_device_list(&state);
    state.device_presence.set_global_presence(true).await;
    state
        .device_presence
        .upsert_lease(
            "sync-page",
            rua_server::services::device_presence::LeaseReason::SyncPage,
            vec![peer_id.clone()],
            120_000,
        )
        .await
        .expect("sync page lease");
    wait_for_presence_interest(&state, &peer_id).await;

    let resp = request_empty(&app, "POST", "/api/sync/disable").await;
    assert_eq!(resp.status(), StatusCode::OK);

    let diagnostics = state.device_presence.diagnostics();
    assert!(diagnostics.interests.is_empty(), "{diagnostics:?}");
    assert!(diagnostics.leases.is_empty(), "{diagnostics:?}");
    assert!(diagnostics.desired_peers.is_empty(), "{diagnostics:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn member_removal_releases_presence_demand_and_status_drops_legacy_field() {
    let (app, tmp, state) = build_sync_enabled_app();
    let peer = real_peer_entry(4, "lost-phone");
    let peer_id = hex::encode(peer.device_id);
    seed_device_list(
        tmp.path(),
        vec![local_device_entry(&state, "desktop"), peer],
    );
    seed_epoch_members_from_device_list(&state);
    state.device_presence.set_global_presence(true).await;
    wait_for_presence_interest(&state, &peer_id).await;

    // The peer leaves the active epoch member table; this is the only fact
    // that removes presence demand.
    seed_device_list(tmp.path(), vec![local_device_entry(&state, "desktop")]);
    seed_epoch_members_from_device_list(&state);
    state.device_presence.on_device_list_changed().await;

    let diagnostics = state.device_presence.diagnostics();
    assert!(diagnostics.interests.is_empty(), "{diagnostics:?}");
    assert!(diagnostics.desired_peers.is_empty(), "{diagnostics:?}");

    let resp = request_empty(&app, "GET", "/api/sync/devices/status").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["is_revoked"], false, "{body}");
    assert_eq!(
        body.as_object().map(|object| object.len()),
        Some(1),
        "device status must expose only is_revoked: {body}"
    );
}

// ---------------------------------------------------------------------------
// Device removal = Content Key rotation
// ---------------------------------------------------------------------------

const TEST_GROUP_PASSWORD: &str = "correct horse battery staple removal";

/// Give the local Device a real device group credential plus one epoch per peer.
///
/// Joining reuses `authorize_member_join`, so the fixture exercises the same
/// sealed-grant path production pairing uses.
fn seed_credentialed_group(
    state: &AppState,
    peers: &[&DeviceIdentity],
    password: &str,
) -> ed25519_dalek::SigningKey {
    let local_device = state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .expect("local device")
        .clone();
    let network = sync_network::seed_sync_network_with_pairing(
        &state.rua_root,
        &local_device,
        peers,
        password,
    );
    if let Some(key) = network.content_key_ring.active_sync_key() {
        *state.sync_key_cell.write().unwrap() = Some(key);
    }
    network.recovery_signing_key
}

async fn remove_device_request(
    app: &Router,
    device_id: &str,
    password: &str,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sync/devices/remove")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "device_id": device_id,
                        "password": password,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_device_without_a_device_group_is_refused() {
    let (app, tmp, state) = build_sync_enabled_app();
    seed_device_list(
        tmp.path(),
        vec![
            local_device_entry(&state, "desktop"),
            sample_device(2, "old-phone"),
        ],
    );

    let resp = remove_device_request(&app, "0202020202020202", TEST_GROUP_PASSWORD).await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "removal must not silently fall back to a credential-free delete"
    );
    assert_eq!(read_device_list(tmp.path()).devices.len(), 2);
    assert!(
        rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"))
            .read_epoch_chain()
            .expect("read chain")
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_device_requires_the_password_and_rotates_the_content_key() {
    use rua_sync::network_epoch::ROOT_EPOCH;

    let (app, tmp, state) = build_sync_enabled_app();
    let peer_a = DeviceIdentity::generate();
    let peer_b = DeviceIdentity::generate();
    let _recovery = seed_credentialed_group(&state, &[&peer_a, &peer_b], TEST_GROUP_PASSWORD);
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"));

    let before_chain = store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");
    assert_eq!(before_chain.active_epoch().expect("epoch"), 3);
    let before_ring = store
        .read_content_key_ring()
        .expect("read ring")
        .expect("ring");
    let retired_key = before_ring.key_for_epoch(2).cloned().expect("epoch 2 key");
    let target = hex::encode(peer_a.device_id_short());

    // Wrong password: no epoch, no Device List change.
    let resp = remove_device_request(&app, &target, "definitely not the password").await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        store
            .read_epoch_chain()
            .expect("read chain")
            .expect("chain")
            .active_epoch()
            .expect("epoch"),
        3
    );
    assert_eq!(read_device_list(tmp.path()).devices.len(), 3);

    // Missing password is rejected too.
    let resp = remove_device_request(&app, &target, "").await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(read_device_list(tmp.path()).devices.len(), 3);

    // Correct password appends an epoch that omits the removed Device.
    let resp = remove_device_request(&app, &target, TEST_GROUP_PASSWORD).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["removed"], true);
    assert_eq!(body["revoked"], true);
    assert_eq!(body["rotated_epoch"], 4);

    let after_chain = store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");
    after_chain
        .verify()
        .expect("rotated chain verifies from root");
    assert_eq!(after_chain.active_epoch().expect("epoch"), 4);
    let active = after_chain.active().expect("active manifest");
    let local_id = state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .expect("local device")
        .device_id_short();
    assert!(active
        .members
        .iter()
        .all(|member| member.device_id != peer_a.device_id_short()));
    assert!(active
        .members
        .iter()
        .any(|member| member.device_id == peer_b.device_id_short()));
    assert!(active.grant_for(&peer_a.device_id_short()).is_none());
    assert!(active.grant_for(&local_id).is_some());

    let after_ring = store
        .read_content_key_ring()
        .expect("read ring")
        .expect("ring");
    assert_eq!(after_ring.active_epoch(), 4);
    assert_eq!(
        after_ring.key_for_epoch(2),
        Some(&retired_key),
        "retired Content Keys must survive rotation so history stays readable"
    );
    assert_eq!(
        after_ring.retired_epochs().collect::<Vec<_>>(),
        vec![ROOT_EPOCH, 2, 3]
    );
    assert_ne!(
        after_ring.active_content_key(),
        Some(&retired_key),
        "rotation must change the active Content Key"
    );

    let device_list = read_device_list(tmp.path());
    assert_eq!(device_list.devices.len(), 2);
    assert!(!device_list.contains_device(&peer_a.device_id_short()));
    assert!(device_list.contains_device(&local_id));
}

/// Removing a Device rotates the Content Key. The running SyncNode keeps the
/// envelope key it was bound with, so its OpaqueReplicaLog cannot decrypt
/// entries written under the new epoch and every payload GC round aborts.
/// The removal path must rebuild the node against the new epoch's key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remove_device_rebinds_the_sync_node_to_the_rotated_epoch_key() {
    let (app, _tmp, state) = build_sync_enabled_app();
    let peer_a = DeviceIdentity::generate();
    let peer_b = DeviceIdentity::generate();
    let _recovery = seed_credentialed_group(&state, &[&peer_a, &peer_b], TEST_GROUP_PASSWORD);

    let before_node_key = state
        .sync_node
        .lock()
        .await
        .as_ref()
        .expect("SyncNode bound before removal")
        .sync_key()
        .clone();

    let resp = remove_device_request(
        &app,
        &hex::encode(peer_a.device_id_short()),
        TEST_GROUP_PASSWORD,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    let active_key = state
        .active_sync_key()
        .expect("rotated epoch exposes an active SyncKey");
    let node_key = state
        .sync_node
        .lock()
        .await
        .as_ref()
        .expect("SyncNode rebound after removal")
        .sync_key()
        .clone();
    assert_eq!(
        node_key.as_bytes(),
        active_key.as_bytes(),
        "payload GC aborts unless the bound node holds the active epoch's SyncKey"
    );
    assert_ne!(
        node_key.as_bytes(),
        before_node_key.as_bytes(),
        "removal must rebuild the node instead of reusing the pre-rotation key"
    );

    state.clear_sync_node().await;
}

async fn append_change_as_author(
    doc: &iroh_docs::api::Doc,
    blobs: &rua_sync::endpoint::BlobsApiStore,
    sync_key: &rua_sync::crypto::SyncKey,
    author: iroh_docs::AuthorId,
    change: &rua_sync::opaque_replica_log::SyncChange,
) {
    let key = rua_sync::crypto::hmac_key(
        sync_key,
        &format!("{}\0{}", change.domain, change.record_id),
    );
    let plaintext = serde_json::to_vec(change).expect("serialize change");
    let encrypted =
        rua_sync::crypto::symmetric_encrypt(&plaintext, sync_key).expect("encrypt change");
    let size = encrypted.len();
    let tag = blobs
        .add_bytes(Bytes::from(encrypted))
        .await
        .expect("store encrypted payload");
    doc.set_hash(author, Bytes::from(key), tag.hash, size as u64)
        .await
        .expect("append replica entry");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inbound_apply_drops_removed_members_and_reads_lagging_epoch_entries() {
    let (_app, tmp, state) = build_sync_enabled_app();
    let member = DeviceIdentity::generate();
    let outsider = DeviceIdentity::generate();
    seed_credentialed_group(&state, &[&member], TEST_GROUP_PASSWORD);
    state
        .ensure_device_network_runtime()
        .await
        .expect("start Device Network Runtime");
    state
        .ensure_sync_runtime_active()
        .await
        .expect("start Sync Runtime");

    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"));
    let ring = store
        .read_content_key_ring()
        .expect("read ring")
        .expect("ring");
    let active_sync_key = ring.active_sync_key().expect("active key");
    let retired_sync_key =
        rua_sync::crypto::SyncKey::from_content_key(ring.key_for_epoch(2).expect("epoch 2 key"));

    let (doc, docs, blobs) = {
        let guard = state.sync_node.lock().await;
        let node = guard.as_ref().expect("sync node");
        (
            node.doc().clone(),
            node.docs().clone(),
            node.blobs_store().clone(),
        )
    };
    // Direct test writes must register the remote authors, mirroring how a real
    // SyncNode imports the remote author when its entries replicate.
    docs.author_import(member.to_iroh_author())
        .await
        .expect("import member author");
    docs.author_import(outsider.to_iroh_author())
        .await
        .expect("import outsider author");

    // A member that has not adopted the newest epoch yet writes under epoch 2.
    let lagging_change = rua_sync::prompt_adapter::PromptLibrarySyncAdapter::upsert_change(
        "lagging-op",
        "lagging.md",
        "written by a lagging but legitimate member",
        hex::encode(member.device_id_short()),
        rua_sync::hlc::HlcTimestamp {
            wall_ms: 10,
            counter: 0,
            device_id: member.device_id_short(),
        },
    );
    append_change_as_author(
        &doc,
        &blobs,
        &retired_sync_key,
        member.to_iroh_author().id(),
        &lagging_change,
    )
    .await;

    // A Device outside the epoch writes under the current key.
    let outsider_change = rua_sync::prompt_adapter::PromptLibrarySyncAdapter::upsert_change(
        "outsider-op",
        "outsider.md",
        "must never apply",
        hex::encode(outsider.device_id_short()),
        rua_sync::hlc::HlcTimestamp {
            wall_ms: 11,
            counter: 0,
            device_id: outsider.device_id_short(),
        },
    );
    append_change_as_author(
        &doc,
        &blobs,
        &active_sync_key,
        outsider.to_iroh_author().id(),
        &outsider_change,
    )
    .await;

    state
        .repair_scan_and_drain_sync_inbox()
        .await
        .expect("drain accepts the lagging member and rejects the outsider");

    assert_eq!(
        std::fs::read_to_string(state.rua_root.join("prompt_library/lagging.md"))
            .expect("lagging member's old-epoch entry must apply"),
        "written by a lagging but legitimate member"
    );
    assert!(
        !state.rua_root.join("prompt_library/outsider.md").exists(),
        "entries from a removed member must be discarded before they land"
    );

    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removed_device_disables_sync_but_keeps_domain_data() {
    use rua_sync::network_epoch::publish_epoch_manifest;

    // Build the device group on the "removing" Device.
    let (app, tmp, owner) = build_sync_enabled_app();
    let removed = DeviceIdentity::generate();
    seed_credentialed_group(&owner, &[&removed], TEST_GROUP_PASSWORD);
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"));
    let old_chain = store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");

    // Give the removed Device its own AppState on the same network, seeded
    // with the pre-rotation trust state it has not yet replaced.
    let removed_tmp = TempDir::new().expect("removed tempdir");
    std::fs::create_dir_all(removed_tmp.path().join("agents/default")).expect("seed dir");
    std::fs::create_dir_all(removed_tmp.path().join("prompt_library")).expect("domain data dir");
    std::fs::write(
        removed_tmp.path().join("prompt_library/kept.md"),
        "domain data survives removal",
    )
    .expect("write domain data");
    let removed_sync_dir = removed_tmp.path().join("sync");
    sync_network::copy_network_state(tmp.path(), removed_tmp.path(), &removed);
    let removed_store = rua_sync::control_store::SyncControlStore::from_sync_dir(&removed_sync_dir);

    // Rotate on the owner and publish the new manifest.
    let resp = remove_device_request(
        &app,
        &hex::encode(removed.device_id_short()),
        TEST_GROUP_PASSWORD,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let rotated = store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");
    assert_eq!(rotated.active_epoch().expect("epoch"), 3);
    let rotated_manifest = rotated.active().expect("manifest").clone();

    let removed_state = AppState::from_tempdir(
        removed_tmp.path().to_path_buf(),
        rua_server::ServerProfile::Test,
    );
    assert!(removed_state
        .sync_enabled
        .load(std::sync::atomic::Ordering::SeqCst));
    removed_state
        .ensure_device_network_runtime()
        .await
        .expect("start removed Device runtime");
    removed_state
        .ensure_sync_runtime_active()
        .await
        .expect("start removed Device sync runtime");
    let removed_network_secret = rua_sync::identity::NetworkSecret::load(&removed_sync_dir)
        .expect("load secret")
        .expect("secret");
    let removed_namespace = *removed_network_secret.namespace_id().as_bytes();
    let (removed_doc, removed_blobs) = {
        let guard = removed_state.sync_node.lock().await;
        let node = guard.as_ref().expect("removed sync node");
        (node.doc().clone(), node.blobs_store().clone())
    };
    for manifest in old_chain
        .manifests
        .iter()
        .chain(std::iter::once(&rotated_manifest))
    {
        let log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
            removed_doc.clone(),
            removed.to_iroh_author(),
            removed_store
                .read_active_sync_key()
                .expect("removed active key")
                .expect("removed key"),
            removed_blobs.clone(),
        );
        publish_epoch_manifest(&log, &removed_namespace, manifest)
            .await
            .expect("publish manifest into removed Device doc");
    }

    // The removed Device adopts the chain, sees it is not a member, and runs
    // the disable teardown.
    removed_state
        .repair_scan_and_drain_sync_inbox()
        .await
        .expect("removed Device drain");

    // `disable_sync` flips the enabled flag before it clears persisted state,
    // so wait for the whole teardown, not just the flag.
    let mut disabled = false;
    for _ in 0..200 {
        let cleared = removed_store
            .read_epoch_chain()
            .expect("chain read")
            .is_none();
        if cleared
            && !removed_state
                .sync_enabled
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            disabled = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        disabled,
        "removed Device must stop syncing and clear epoch state"
    );
    assert!(
        removed_store
            .read_epoch_chain()
            .expect("chain read")
            .is_none(),
        "removed Device clears its epoch state"
    );
    assert!(
        removed_store
            .read_content_key_ring()
            .expect("ring read")
            .is_none(),
        "removed Device drops Content Keys"
    );
    assert_eq!(
        read_device_list(removed_tmp.path()).devices.len(),
        1,
        "only the local Device row survives"
    );
    assert_eq!(
        std::fs::read_to_string(removed_tmp.path().join("prompt_library/kept.md"))
            .expect("domain data must survive"),
        "domain data survives removal"
    );

    owner.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn inbound_epoch_adoption_rebinds_the_sync_node_to_the_rotated_epoch_key() {
    use rua_sync::network_epoch::publish_epoch_manifest;

    // Build the device group on the "owner" Device. The adopter stays in the
    // group; `removed` is dropped by the rotation, so the adopter's next sync
    // sees a newer verified epoch that still lists it.
    let (app, tmp, owner) = build_sync_enabled_app();
    let removed = DeviceIdentity::generate();
    let adopter = DeviceIdentity::generate();
    seed_credentialed_group(&owner, &[&removed, &adopter], TEST_GROUP_PASSWORD);
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"));
    let old_chain = store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");
    let old_ring = store
        .read_content_key_ring()
        .expect("read ring")
        .expect("ring");

    // Give the adopter its own AppState on the same network, seeded with the
    // pre-rotation epoch state: it is a Device that has not synced the removal
    // yet, not the Device that performed it.
    let adopter_tmp = TempDir::new().expect("adopter tempdir");
    std::fs::create_dir_all(adopter_tmp.path().join("agents/default")).expect("seed dir");
    let adopter_sync_dir = adopter_tmp.path().join("sync");
    sync_network::copy_network_state(tmp.path(), adopter_tmp.path(), &adopter);
    let adopter_store = rua_sync::control_store::SyncControlStore::from_sync_dir(&adopter_sync_dir);

    let adopter_state = AppState::from_tempdir(
        adopter_tmp.path().to_path_buf(),
        rua_server::ServerProfile::Test,
    );
    adopter_state
        .ensure_device_network_runtime()
        .await
        .expect("start adopter Device Network Runtime");
    adopter_state
        .ensure_sync_runtime_active()
        .await
        .expect("start adopter Sync Runtime");

    let before_node_key = adopter_state
        .sync_node
        .lock()
        .await
        .as_ref()
        .expect("adopter SyncNode bound before adoption")
        .sync_key()
        .clone();
    assert_eq!(
        before_node_key.as_bytes(),
        old_ring
            .active_sync_key()
            .expect("pre-rotation active key")
            .as_bytes(),
        "adopter starts on the pre-rotation epoch"
    );

    // Rotate on the owner and publish the new manifest into the adopter's doc,
    // mimicking replication of the rotated epoch into the adopter's namespace.
    let resp = remove_device_request(
        &app,
        &hex::encode(removed.device_id_short()),
        TEST_GROUP_PASSWORD,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let rotated_chain = store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");
    assert_eq!(rotated_chain.active_epoch().expect("epoch"), 4);
    let rotated_manifest = rotated_chain.active().expect("manifest").clone();
    let adopter_namespace = *rua_sync::identity::NetworkSecret::load(&adopter_sync_dir)
        .expect("load adopter secret")
        .expect("adopter secret")
        .namespace_id()
        .as_bytes();
    let (adopter_doc, adopter_blobs) = {
        let guard = adopter_state.sync_node.lock().await;
        let node = guard.as_ref().expect("adopter sync node");
        (node.doc().clone(), node.blobs_store().clone())
    };
    for manifest in old_chain
        .manifests
        .iter()
        .chain(std::iter::once(&rotated_manifest))
    {
        let log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
            adopter_doc.clone(),
            adopter.to_iroh_author(),
            before_node_key.clone(),
            adopter_blobs.clone(),
        );
        publish_epoch_manifest(&log, &adopter_namespace, manifest)
            .await
            .expect("publish manifest into adopter doc");
    }

    // Adopting the newer epoch must rebuild the adopter's SyncNode so its bound
    // key follows the active epoch; the rebuild runs in the background.
    adopter_state
        .repair_scan_and_drain_sync_inbox()
        .await
        .expect("adopter drains the rotated epoch");

    let active_key = adopter_store
        .read_active_sync_key()
        .expect("read active key")
        .expect("active key after adoption");
    let mut rebound = None;
    for _ in 0..200 {
        let node_key = adopter_state
            .sync_node
            .lock()
            .await
            .as_ref()
            .map(|node| node.sync_key().clone());
        if node_key
            .as_ref()
            .is_some_and(|key| key.as_bytes() == active_key.as_bytes())
        {
            rebound = node_key;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let node_key = rebound.expect("adopter must rebind its SyncNode after adopting the epoch");
    assert_eq!(
        node_key.as_bytes(),
        active_key.as_bytes(),
        "payload GC aborts unless the adopting node holds the active epoch's SyncKey"
    );
    assert_ne!(
        node_key.as_bytes(),
        before_node_key.as_bytes(),
        "adoption must rebuild the node instead of reusing the pre-rotation key"
    );

    adopter_state.clear_sync_node().await;
    owner.clear_sync_node().await;
}

fn set_peer_direct_addrs(root: &std::path::Path, peer: &DeviceIdentity, addr: &iroh::EndpointAddr) {
    let store = rua_sync::control_store::SyncControlStore::from_data_dir(root);
    let mut list = store.read_device_list().expect("read Device List");
    let peer_id = peer.device_id_short();
    for entry in &mut list.devices {
        if entry.device_id == peer_id {
            entry.direct_addrs = addr.ip_addrs().map(ToString::to_string).collect();
        }
    }
    store.write_device_list(&list).expect("write Device List");
}

async fn refresh_transport_admission(state: &AppState) {
    let Some(node) = state.sync_node.lock().await.as_ref().cloned() else {
        return;
    };
    let list = rua_sync::control_store::SyncControlStore::from_data_dir(&state.rua_root)
        .read_device_list()
        .expect("read paired Device List");
    node.network_runtime()
        .transport_admission()
        .replace_members(
            list.public_keys()
                .into_iter()
                .filter_map(|key| iroh::EndpointId::from_bytes(&key).ok())
                .chain(std::iter::once(node.node_id())),
        );
}

/// The detached history worker drains exactly once and then exits, so adopting
/// a rotated epoch must finish the shared `SyncNode` rebuild *before* that drain
/// runs. Without it the node keeps the pre-rotation key and entries written
/// under the new epoch are left behind with no retry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn detached_history_sync_rebinds_the_sync_node_before_draining() {
    use rua_server::services::device_command_bus::ConversationHistorySyncRequest;

    let owner_tmp = TempDir::new().expect("owner tempdir");
    let adopter_tmp = TempDir::new().expect("adopter tempdir");
    std::fs::create_dir_all(owner_tmp.path().join("agents/default")).expect("owner dir");
    std::fs::create_dir_all(adopter_tmp.path().join("agents/default")).expect("adopter dir");

    // The rotation needs a Device to drop (`removed`) while the adopter stays a
    // member. Both are real identities so the fixture can seal the adopter's
    // Content Key grant to a key it owns.
    let removed_device = DeviceIdentity::generate();
    let removed_device_id = removed_device.device_id_short();
    // Persist the adopter identity first so it can be reloaded after it is
    // moved into the fixture.
    let adopter_device =
        DeviceIdentity::generate_or_load(adopter_tmp.path()).expect("adopter identity");
    let seeded = sync_network::seed_sync_network_with_peers(
        owner_tmp.path(),
        &[adopter_device, removed_device],
        TEST_GROUP_PASSWORD,
    );
    let recovery_signing_key = seeded.recovery_signing_key;
    let owner_device = DeviceIdentity::generate_or_load(owner_tmp.path()).expect("owner identity");
    let adopter_device =
        DeviceIdentity::generate_or_load(adopter_tmp.path()).expect("reload adopter identity");
    let seeded_list =
        rua_sync::control_store::SyncControlStore::from_sync_dir(owner_tmp.path().join("sync"))
            .read_device_list()
            .expect("read seeded Device List");

    // Create the adopter *before* its sync control state exists. `AppState::load`
    // only starts the background Sync Runtime (scheduler + liveactor) when sync
    // was enabled at load, so this keeps the detached worker the only consumer
    // of the adoption. A background liveactor would adopt the same epoch
    // concurrently and race its rebind against the worker's drain.
    let adopter_state = AppState::from_tempdir(
        adopter_tmp.path().to_path_buf(),
        rua_server::ServerProfile::Test,
    );
    // The adopter copies the pre-rotation chain/ring so it has not observed the
    // removal yet, exactly like a Device that has been offline.
    sync_network::copy_network_state_with_list(
        owner_tmp.path(),
        adopter_tmp.path(),
        &adopter_device,
        &seeded_list,
    );
    adopter_state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let owner_state = AppState::from_tempdir(
        owner_tmp.path().to_path_buf(),
        rua_server::ServerProfile::Test,
    );
    owner_state
        .ensure_device_network_runtime()
        .await
        .expect("start owner Device Network Runtime");
    adopter_state
        .ensure_device_network_runtime()
        .await
        .expect("start adopter Device Network Runtime");

    let owner_node = owner_state
        .sync_node
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("owner SyncNode");
    let adopter_node = adopter_state
        .sync_node
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("adopter SyncNode");
    let owner_addr = local_endpoint_addr(&owner_node);
    let adopter_addr = local_endpoint_addr(&adopter_node);
    set_peer_direct_addrs(owner_tmp.path(), &adopter_device, &adopter_addr);
    set_peer_direct_addrs(adopter_tmp.path(), &owner_device, &owner_addr);
    refresh_transport_admission(&owner_state).await;
    refresh_transport_admission(&adopter_state).await;

    let pre_adoption_key = adopter_node.sync_key().clone();

    // Rotate the Content Key directly instead of through the removal endpoint:
    // that endpoint also kicks off an all-peer docs sync which can hold the
    // process-wide Sync Cycle gate for its whole budget when a retired Device is
    // unreachable, starving the detached worker this test drives.
    let owner_sync_dir = owner_tmp.path().join("sync");
    let owner_store = rua_sync::control_store::SyncControlStore::from_sync_dir(&owner_sync_dir);
    let seeded_chain = owner_store
        .read_epoch_chain()
        .expect("read seeded chain")
        .expect("seeded chain");
    let seeded_ring = owner_store
        .read_content_key_ring()
        .expect("read seeded ring")
        .expect("seeded ring");
    let rotated = rua_sync::network_epoch::rotate_content_key(
        &seeded_chain,
        &seeded_ring,
        &owner_device,
        &recovery_signing_key,
        vec![
            rua_sync::network_epoch::EpochMember::from_identity(&owner_device),
            rua_sync::network_epoch::EpochMember::from_identity(&adopter_device),
        ],
    )
    .expect("rotate Content Key after Device removal");
    owner_store
        .write_epoch_chain(&rotated.chain)
        .expect("write rotated epoch chain");
    owner_store
        .write_content_key_ring(&rotated.ring)
        .expect("write rotated Content Key ring");
    let mut rotated_device_list = owner_store
        .read_device_list()
        .expect("read owner Device List");
    rotated_device_list.remove_device(&removed_device_id);
    owner_store
        .write_device_list(&rotated_device_list)
        .expect("write rotated Device List");

    // Publish the verified chain prefix into the owner's doc under the
    // pre-rotation key: the adopter has to be able to read it before adopting.
    let namespace = *rua_sync::identity::NetworkSecret::load(&owner_sync_dir)
        .expect("load network secret")
        .expect("network secret")
        .namespace_id()
        .as_bytes();
    let manifest_log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
        owner_node.doc().clone(),
        owner_device.to_iroh_author(),
        owner_node.sync_key().clone(),
        owner_node.blobs_store().clone(),
    );
    for manifest in &rotated.chain.manifests {
        rua_sync::network_epoch::publish_epoch_manifest(&manifest_log, &namespace, manifest)
            .await
            .expect("publish rotated epoch manifest");
    }

    // Rebuild the owner's node so the new-epoch entry below is written under the
    // rotated key, then republish its (new port's) address to the adopter.
    {
        let _control = owner_state.sync_control_lock.lock().await;
        owner_state
            .rebind_sync_node_after_key_rotation("test_detached_history_rotation")
            .await
            .expect("rebind owner after rotation");
    }
    let rotated_owner_node = owner_state
        .sync_node
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("rotated owner SyncNode");
    set_peer_direct_addrs(
        adopter_tmp.path(),
        &owner_device,
        &local_endpoint_addr(&rotated_owner_node),
    );
    refresh_transport_admission(&adopter_state).await;

    // Epoch manifests are plaintext, key-addressed entries, and a docs sync that
    // already knows an entry does not re-fetch its content blob. Publish the
    // advertised chain into the adopter's own doc so adoption reads it locally
    // instead of depending on a blob download racing the worker. The worker
    // still performs the real adopt -> awaited rebind -> drain sequence.
    let adopter_manifest_log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
        adopter_node.doc().clone(),
        adopter_device.to_iroh_author(),
        adopter_node.sync_key().clone(),
        adopter_node.blobs_store().clone(),
    );
    for manifest in &rotated.chain.manifests {
        rua_sync::network_epoch::publish_epoch_manifest(
            &adopter_manifest_log,
            &namespace,
            manifest,
        )
        .await
        .expect("publish rotated epoch manifest on the adopter");
    }

    // A domain entry written after the rotation is encrypted under the new
    // epoch. The adopter can only apply it once it adopts and rebuilds.
    let prompt_id = "detached-history-adoption.md";
    let prompt_content = "history entry written under the rotated epoch";
    let change = rua_sync::prompt_adapter::PromptLibrarySyncAdapter::upsert_change(
        "detached-history-adoption",
        prompt_id,
        prompt_content,
        hex::encode(owner_device.device_id_short()),
        rua_sync::hlc::HlcTimestamp {
            wall_ms: 42,
            counter: 0,
            device_id: owner_device.device_id_short(),
        },
    );
    let prompt_log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
        rotated_owner_node.doc().clone(),
        owner_device.to_iroh_author(),
        rotated_owner_node.sync_key().clone(),
        rotated_owner_node.blobs_store().clone(),
    );
    prompt_log
        .append_change(&change)
        .await
        .expect("append rotated-epoch prompt");

    // Drive the real detached worker, the same path production history sync
    // uses (sync cycle + InboundApplyRuntime::from_parts + drain).
    let (result_tx, result_rx) = tokio::sync::oneshot::channel();
    adopter_state
        .remote_history_sync_tx
        .send(ConversationHistorySyncRequest {
            source_device_id: hex::encode(owner_device.device_id_short()),
            result_tx,
        })
        .expect("queue detached history sync");
    let result = tokio::time::timeout(Duration::from_secs(120), result_rx)
        .await
        .expect("detached history sync must finish")
        .expect("detached history sync result");
    assert!(result.is_ok(), "detached history sync failed: {result:?}");

    // No polling and no sleep: the worker must have awaited the rebuild before
    // returning, otherwise the shared node keeps the pre-rotation key.
    let active_key = owner_store
        .read_active_sync_key()
        .expect("read rotated active key")
        .expect("rotated active key");
    let node_key = adopter_state
        .sync_node
        .lock()
        .await
        .as_ref()
        .expect("adopter node after detached sync")
        .sync_key()
        .clone();
    assert_eq!(
        node_key.as_bytes(),
        active_key.as_bytes(),
        "detached adoption must finish the SyncNode rebuild before returning"
    );
    assert_ne!(
        node_key.as_bytes(),
        pre_adoption_key.as_bytes(),
        "the shared node must not keep the pre-rotation key"
    );

    // The single drain must have applied the new-epoch entry.
    assert_eq!(
        std::fs::read_to_string(adopter_tmp.path().join("prompt_library").join(prompt_id))
            .expect("adopter applied the rotated-epoch entry"),
        prompt_content
    );

    adopter_state.clear_sync_node().await;
    owner_state.clear_sync_node().await;
}

// ---------------------------------------------------------------------------
// feat-80 — reset the device group and voluntarily leave it
// ---------------------------------------------------------------------------

async fn post_json(app: &Router, uri: &str, body: serde_json::Value) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reset_network_rebuilds_the_group_root_and_keeps_domain_data() {
    use rua_sync::device_group_credential::derive_recovery_signing_key;
    use rua_sync::network_epoch::ROOT_EPOCH;

    let (app, tmp, state) = build_sync_enabled_app();
    let peer = DeviceIdentity::generate();
    seed_credentialed_group(&state, &[&peer], TEST_GROUP_PASSWORD);
    let sync_dir = tmp.path().join("sync");
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);
    let old_group = store
        .read_device_group()
        .expect("read group")
        .expect("group");
    let old_secret = rua_sync::identity::NetworkSecret::load(&sync_dir)
        .expect("load secret")
        .expect("secret")
        .to_bytes();
    std::fs::create_dir_all(tmp.path().join("prompt_library")).expect("prompt dir");
    std::fs::write(
        tmp.path().join("prompt_library/kept.md"),
        "domain data survives a reset",
    )
    .expect("write domain data");

    let new_password = "a brand new group passphrase with several words";
    let resp = post_json(
        &app,
        "/api/sync/network/reset",
        serde_json::json!({
            "group_name": "Reset Group",
            "password": new_password,
            "password_confirm": new_password,
        }),
    )
    .await;
    let status = resp.status();
    let body = json_body(resp).await;
    assert_eq!(status, StatusCode::OK, "reset response: {body}");
    assert_eq!(body["reset"], true);
    assert_eq!(body["active_epoch"], ROOT_EPOCH);
    assert_eq!(body["device_group"]["name"], "Reset Group");
    assert_eq!(body["device_group"]["active_epoch"], ROOT_EPOCH);
    assert_eq!(body["epoch_publication_status"], "Published");

    let new_group = store
        .read_device_group()
        .expect("read group")
        .expect("group");
    assert_ne!(
        new_group.recovery_public_key, old_group.recovery_public_key,
        "reset must replace the Recovery key"
    );
    assert_ne!(
        new_group.short_network_id, old_group.short_network_id,
        "reset must produce a new short network id"
    );

    let chain = store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");
    assert_eq!(chain.active_epoch().expect("epoch"), ROOT_EPOCH);
    chain.verify().expect("reset chain verifies from root");
    let ring = store
        .read_content_key_ring()
        .expect("read ring")
        .expect("ring");
    assert_eq!(ring.active_epoch(), ROOT_EPOCH);
    assert!(ring.key_for_epoch(ROOT_EPOCH).is_some());

    let new_secret = rua_sync::identity::NetworkSecret::load(&sync_dir)
        .expect("load secret")
        .expect("secret")
        .to_bytes();
    assert_ne!(new_secret, old_secret, "reset must create a new namespace");

    // The old password derives the old Recovery key, which cannot sign the new
    // group manifest.
    let old_recovery = derive_recovery_signing_key(
        TEST_GROUP_PASSWORD,
        &old_group.salt_bytes().expect("old salt"),
        &old_group.kdf,
    )
    .expect("derive old recovery");
    assert_ne!(
        old_recovery.verifying_key().as_bytes(),
        &new_group.recovery_public_key
    );

    assert!(
        state.sync_enabled.load(std::sync::atomic::Ordering::SeqCst),
        "reset leaves sync enabled for the new group"
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("prompt_library/kept.md"))
            .expect("domain data must survive"),
        "domain data survives a reset"
    );
    assert!(
        tmp.path().join("sync/iroh-docs").exists(),
        "the new namespace replica is bound"
    );
    let active_key = state
        .active_sync_key()
        .expect("reset exposes the new root epoch SyncKey");
    let node_key = state
        .sync_node
        .lock()
        .await
        .as_ref()
        .expect("reset binds a fresh SyncNode")
        .sync_key()
        .clone();
    assert_eq!(
        node_key.as_bytes(),
        active_key.as_bytes(),
        "reset must bind the node to the new root epoch key"
    );

    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leaving_device_publishes_an_epoch_without_itself_and_clears_local_sync() {
    let (app, tmp, state) = build_sync_enabled_app();
    let peer = DeviceIdentity::generate();
    seed_credentialed_group(&state, &[&peer], TEST_GROUP_PASSWORD);
    state
        .ensure_device_network_runtime()
        .await
        .expect("start Device Network Runtime");
    state
        .ensure_sync_runtime_active()
        .await
        .expect("start Sync Runtime");
    let sync_dir = tmp.path().join("sync");
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);
    assert_eq!(
        store
            .read_epoch_chain()
            .expect("read chain")
            .expect("chain")
            .active_epoch()
            .expect("epoch"),
        2
    );
    std::fs::create_dir_all(tmp.path().join("prompt_library")).expect("prompt dir");
    std::fs::write(
        tmp.path().join("prompt_library/kept.md"),
        "domain data survives leaving",
    )
    .expect("write domain data");

    let resp = post_json(
        &app,
        "/api/sync/devices/leave",
        serde_json::json!({ "password": TEST_GROUP_PASSWORD }),
    )
    .await;
    let status = resp.status();
    let body = json_body(resp).await;
    assert_eq!(status, StatusCode::OK, "leave response: {body}");
    assert_eq!(body["left"], true);
    assert_eq!(body["rotated_epoch"], 3);
    assert_eq!(body["members_remaining"], 1);
    assert_eq!(body["epoch_publication_status"], "Published");

    assert!(
        !state.sync_enabled.load(std::sync::atomic::Ordering::SeqCst),
        "the leaving Device stops syncing"
    );
    assert!(
        store.read_epoch_chain().expect("chain read").is_none(),
        "leaving clears the local epoch chain"
    );
    assert!(
        store.read_content_key_ring().expect("ring read").is_none(),
        "leaving drops every local Content Key"
    );
    assert!(
        rua_sync::identity::NetworkSecret::load(&sync_dir)
            .expect("load secret")
            .is_none(),
        "leaving removes the old namespace secret"
    );
    assert_eq!(
        read_device_list(tmp.path()).devices.len(),
        1,
        "only the local Device row survives"
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("prompt_library/kept.md"))
            .expect("domain data must survive"),
        "domain data survives leaving"
    );
    assert!(
        state.sync_node.lock().await.is_none(),
        "leaving drops the local SyncNode instead of leaving a stale one behind"
    );
    assert!(
        state.active_sync_key().is_none(),
        "leaving deletes the local Content Key ring"
    );
    state.clear_sync_node().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leaving_requires_the_device_group_password() {
    let (app, tmp, state) = build_sync_enabled_app();
    let peer = DeviceIdentity::generate();
    seed_credentialed_group(&state, &[&peer], TEST_GROUP_PASSWORD);
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"));

    let resp = post_json(
        &app,
        "/api/sync/devices/leave",
        serde_json::json!({ "password": "definitely not the password" }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        store
            .read_epoch_chain()
            .expect("read chain")
            .expect("chain")
            .active_epoch()
            .expect("epoch"),
        2,
        "a wrong password must not rotate the epoch"
    );
    assert!(
        state.sync_enabled.load(std::sync::atomic::Ordering::SeqCst),
        "a wrong password must not disable sync"
    );
}

fn record_peer_direct_addrs(root: &std::path::Path, peer_id: [u8; 8], addrs: Vec<String>) {
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(root.join("sync"));
    let mut list = store.read_device_list().expect("read Device List");
    let mut recorded = false;
    for entry in list.devices.iter_mut() {
        if entry.device_id == peer_id {
            entry.direct_addrs = addrs.clone();
            recorded = true;
        }
    }
    assert!(
        recorded,
        "peer row {peer_id:?} must exist in the Device List"
    );
    store.write_device_list(&list).expect("write Device List");
}

/// feat-22 — leaving must publish a Device List removal fact, not only an epoch.
///
/// A stays online, B stays offline, and C leaves. Before the fix C published
/// only the new epoch, so a peer that never adopts that epoch (and whose
/// entries from C are discarded once the epoch is adopted) kept C's row
/// forever. The removal fact is a CRDT tombstone: it lives in the replica log
/// and replays to peers that come back later, exactly like `remove_device`'s
/// fact does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leaving_device_publishes_a_removal_fact_peers_replay() {
    use rua_sync::control_store::SyncControlStore;

    let host_tmp = TempDir::new().expect("host tempdir");
    let leaver_tmp = TempDir::new().expect("leaver tempdir");
    for root in [host_tmp.path(), leaver_tmp.path()] {
        std::fs::create_dir_all(root.join("agents/default")).expect("seed dir");
    }

    let offline_identity = DeviceIdentity::generate();
    let offline_id = offline_identity.device_id_short();
    let leaver_identity = DeviceIdentity::generate();
    let leaver_id = leaver_identity.device_id_short();
    // `DeviceIdentity` is not `Clone`: persist the leaver identity where its
    // AppState will load it, then hand the in-memory copy to the seeder.
    std::fs::write(
        leaver_tmp.path().join("device_identity.json"),
        serde_json::to_vec_pretty(&leaver_identity).expect("serialize leaver identity"),
    )
    .expect("write leaver identity");
    sync_network::seed_sync_network_with_peers(
        host_tmp.path(),
        &[offline_identity, leaver_identity],
        TEST_GROUP_PASSWORD,
    );
    let leaver_identity =
        DeviceIdentity::generate_or_load(leaver_tmp.path()).expect("leaver identity");
    let host_store = SyncControlStore::from_sync_dir(host_tmp.path().join("sync"));
    let shared_list = host_store.read_device_list().expect("host Device List");
    assert_eq!(
        shared_list.devices.len(),
        3,
        "fixture starts with the A/B/C Device List"
    );
    sync_network::copy_network_state_with_list(
        host_tmp.path(),
        leaver_tmp.path(),
        &leaver_identity,
        &shared_list,
    );

    let host_state = AppState::from_tempdir(
        host_tmp.path().to_path_buf(),
        rua_server::ServerProfile::Test,
    );
    let leaver_state = AppState::from_tempdir(
        leaver_tmp.path().to_path_buf(),
        rua_server::ServerProfile::Test,
    );
    for state in [&host_state, &leaver_state] {
        state
            .ensure_device_network_runtime()
            .await
            .expect("start Device Network Runtime");
        state
            .ensure_sync_runtime_active()
            .await
            .expect("start Sync Runtime");
    }
    let host_node = host_state
        .sync_node
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("host SyncNode");
    let leaver_node = leaver_state
        .sync_node
        .lock()
        .await
        .as_ref()
        .cloned()
        .expect("leaver SyncNode");
    host_node
        .register_peer(local_endpoint_addr(&leaver_node))
        .await
        .expect("host registers the leaver");
    leaver_node
        .register_peer(local_endpoint_addr(&host_node))
        .await
        .expect("leaver registers the host");

    // Production publishes every epoch manifest into the namespace as it is
    // created; the seed writes the chain to disk only. Republish the seeded
    // epochs so the host can verify the chain the leaver is about to extend.
    let seeded_chain = host_store
        .read_epoch_chain()
        .expect("read chain")
        .expect("seeded chain");
    for manifest in &seeded_chain.manifests {
        let publication =
            rua_server::sync_publication::publish_epoch_manifest(&host_state, manifest).await;
        assert_eq!(
            publication.appended, 1,
            "seeded epoch {} must reach the namespace",
            manifest.epoch
        );
    }

    // The Device List fan-out addresses peers from `direct_addrs`, so the live
    // nodes record each other there before the leaver pushes its last facts.
    let host_device_id = host_state
        .sync_device
        .read()
        .unwrap()
        .as_ref()
        .expect("host Device")
        .device_id_short();
    record_peer_direct_addrs(
        host_tmp.path(),
        leaver_id,
        local_endpoint_addr(&leaver_node)
            .ip_addrs()
            .map(ToString::to_string)
            .collect(),
    );
    record_peer_direct_addrs(
        leaver_tmp.path(),
        host_device_id,
        local_endpoint_addr(&host_node)
            .ip_addrs()
            .map(ToString::to_string)
            .collect(),
    );

    let leaver_app = Router::new()
        .nest("/api", sync_router())
        .nest("/api", devices_router())
        .with_state(leaver_state.clone());
    let leaver_addr = local_endpoint_addr(&leaver_node);
    let leave_request = post_json(
        &leaver_app,
        "/api/sync/devices/leave",
        serde_json::json!({ "password": TEST_GROUP_PASSWORD }),
    );
    tokio::pin!(leave_request);
    // A stays online while C leaves: keep pulling so the host also picks up C's
    // last facts through its own cycle instead of depending on a single
    // best-effort push from the Device that is tearing itself down.
    let resp = loop {
        tokio::select! {
            resp = &mut leave_request => break resp,
            _ = tokio::time::sleep(Duration::from_millis(150)) => {
                let _ = rua_sync::transport::sync_now(
                    &host_node,
                    leaver_addr.clone(),
                    Duration::from_secs(5),
                )
                .await;
            }
        }
    };
    let status = resp.status();
    let body = json_body(resp).await;
    assert_eq!(status, StatusCode::OK, "leave response: {body}");
    assert_eq!(body["left"], true);

    // Adopting the leave epoch rebinds the host SyncNode in the background, so
    // a host cycle can briefly observe an unbound network while the Content
    // Key rotation settles. Retry until the host finishes its own cycle.
    let mut drain_error = None;
    for _ in 0..50 {
        match host_state.repair_scan_and_drain_sync_inbox().await {
            Ok(_) => {
                drain_error = None;
                break;
            }
            Err(error) => {
                drain_error = Some(error);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
    assert!(
        drain_error.is_none(),
        "host adopts the leave epoch and drains the removal fact: {drain_error:?}"
    );

    let host_list = host_store.read_device_list().expect("host Device List");
    assert_eq!(
        host_list.devices.len(),
        2,
        "the host Device List drops the departed Device: {host_list:#?}"
    );
    assert!(
        !host_list.contains_device(&leaver_id),
        "the departed Device must not stay in the host Device List"
    );
    assert!(host_list.contains_device(&host_device_id));
    assert!(host_list.contains_device(&offline_id));

    let changes = collect_v4_changes(&host_state).await;
    assert!(
        changes.iter().any(|change| {
            change.domain == "device_list"
                && change.kind == "remove"
                && change.record_id == hex::encode(leaver_id)
                && change.device_id == hex::encode(leaver_id)
        }),
        "leaving must publish a Device List removal fact authored by the leaving Device; got {changes:#?}"
    );

    host_state.clear_sync_node().await;
    leaver_state.clear_sync_node().await;
}

/// feat-22 — a failed self-removal publication must not tear local sync down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leave_keeps_local_sync_when_the_removal_fact_cannot_be_published() {
    let (app, tmp, state) = build_app();
    state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let peer = DeviceIdentity::generate();
    seed_credentialed_group(&state, &[&peer], TEST_GROUP_PASSWORD);
    // No SyncNode is bound in this fixture, so nothing this handler publishes
    // can reach the replica log.
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"));

    let resp = post_json(
        &app,
        "/api/sync/devices/leave",
        serde_json::json!({ "password": TEST_GROUP_PASSWORD }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);

    assert!(
        state.sync_enabled.load(std::sync::atomic::Ordering::SeqCst),
        "a leave that could not publish its removal fact must not stop syncing"
    );
    let chain = store
        .read_epoch_chain()
        .expect("read chain")
        .expect("a failed leave must keep the local epoch chain");
    chain.verify().expect("the preserved chain still verifies");
    assert_eq!(chain.active_epoch().expect("active epoch"), 2);
    assert_eq!(
        read_device_list(tmp.path()).devices.len(),
        2,
        "a failed leave must keep the local Device List untouched"
    );
}

// ---------------------------------------------------------------------------
// Re-join with a new identity must rebuild a previous membership's state
// ---------------------------------------------------------------------------

fn rejoin_device_entry(device: &DeviceIdentity) -> DeviceEntry {
    DeviceEntry {
        device_id: device.device_id_short(),
        public_key: *device.public_key().as_bytes(),
        label: "test".to_string(),
        friendly_name: hex::encode(device.device_id_short()),
        added_at_ms: 1,
        last_seen_ms: 1,
        direct_addrs: Vec::new(),
    }
}

/// Wait for the spawned post-pairing finalization to finish (marker removed
/// and the new SyncNode installed). Panics with the durable failure reason.
async fn wait_for_rejoin_finalization(
    state: &AppState,
    store: &rua_sync::control_store::SyncControlStore,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let marker = store
            .read_pairing_finalization()
            .expect("read pairing finalization marker");
        match &marker {
            Some(marker)
                if marker.state == rua_sync::control_store::PairingFinalizationState::Failed =>
            {
                panic!(
                    "join finalization failed in {:?}: {:?}",
                    marker.last_phase, marker.last_error
                );
            }
            None if state.sync_node.lock().await.is_some() => return,
            _ => {}
        }
        assert!(
            std::time::Instant::now() < deadline,
            "join finalization never finished"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// feat-24: A + B network, C joins as old identity, leaves, is removed on A and
/// re-added with a brand new identity. The re-join must rebuild C's blob store /
/// iroh-docs replica / inbox instead of layering the old membership's residue
/// onto the new identity, then converge again (Device List complete, content
/// applied, no permanent dormant).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejoin_with_new_identity_rebuilds_foreign_sync_state_and_converges() {
    use rua_server::endpoints::pairing::handle_pairing_outcome;
    use rua_sync::network_epoch::EpochAdoption;
    use rua_sync::pairing_orchestrator::{
        accept_epoch_grant, authorize_member_join, persist_epoch_state, PairingOutcome,
    };

    // --- Owner Device A seeds the real network with B and old C. ----------
    let a_root = TempDir::new().expect("owner tempdir");
    std::fs::create_dir_all(a_root.path().join("agents/default")).expect("owner dir");
    let device_a = DeviceIdentity::generate_or_load(a_root.path()).expect("owner identity");
    let device_b = DeviceIdentity::generate();
    let old_c = DeviceIdentity::generate();
    sync_network::seed_sync_network_with_pairing(
        a_root.path(),
        &device_a,
        &[&device_b],
        TEST_GROUP_PASSWORD,
    );
    let a_sync = a_root.path().join("sync");
    let a_store = rua_sync::control_store::SyncControlStore::from_sync_dir(&a_sync);

    let old_c_entry = rejoin_device_entry(&old_c);
    let old_c_join = authorize_member_join(
        &a_sync,
        &device_a,
        TEST_GROUP_PASSWORD,
        &old_c_entry,
        *old_c.x25519_public_key().as_bytes(),
    )
    .expect("old C joins the network");
    persist_epoch_state(&a_sync, &old_c_join).expect("persist old C epoch");

    let group = a_store
        .read_device_group()
        .expect("read device group")
        .expect("device group");
    let network_secret = rua_sync::identity::NetworkSecret::load(&a_sync)
        .expect("load network secret")
        .expect("network secret");
    let chain_before = a_store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");
    let device_list_before = DeviceList {
        devices: vec![
            rejoin_device_entry(&device_a),
            rejoin_device_entry(&device_b),
            old_c_entry.clone(),
        ],
        ..Default::default()
    };

    // --- C starts clean, then joins A's network as old C. ------------------
    let c_root = TempDir::new().expect("joiner tempdir");
    std::fs::create_dir_all(c_root.path().join("agents/default")).expect("joiner dir");
    std::fs::write(
        c_root.path().join("device_identity.json"),
        serde_json::to_vec_pretty(&old_c).expect("old identity json"),
    )
    .expect("write old identity");
    let c_sync = c_root.path().join("sync");
    let c_store = rua_sync::control_store::SyncControlStore::from_sync_dir(&c_sync);
    c_store.write_enabled(true).expect("enable sync");
    network_secret.save(&c_sync).expect("save network secret");
    c_store.write_device_group(&group).expect("write group");
    c_store
        .write_device_list(&device_list_before)
        .expect("write device list");
    let old_c_epoch =
        accept_epoch_grant(&old_c, chain_before.manifests.clone(), None).expect("old C grant");
    c_store
        .write_epoch_chain(&old_c_epoch.chain)
        .expect("write old C chain");
    c_store
        .write_content_key_ring(&old_c_epoch.ring)
        .expect("write old C ring");

    let state =
        AppState::from_tempdir(c_root.path().to_path_buf(), rua_server::ServerProfile::Test);
    let app = Router::new()
        .nest("/api", sync_router())
        .with_state(state.clone());

    handle_pairing_outcome(
        &state,
        PairingOutcome::Joined {
            network_secret: Box::new(rua_sync::identity::NetworkSecret::from_bytes(
                &network_secret.to_bytes(),
            )),
            device_list: device_list_before.clone(),
            device_group: Some(group.clone()),
        },
        &c_sync,
    )
    .await
    .expect("old C joins");
    wait_for_rejoin_finalization(&state, &c_store).await;

    let owner = c_store
        .read_state_owner()
        .expect("read state owner")
        .expect("join writes the state owner");
    assert_eq!(owner.device_id_short, hex::encode(old_c.device_id_short()));
    assert_eq!(
        owner.namespace_fingerprint,
        rua_sync::control_store::SyncStateOwner::namespace_fingerprint(&network_secret)
    );
    assert!(
        c_sync.join("blobs").exists(),
        "the first join binds a blob store"
    );

    // --- Old C accumulates domain data and a permanently dormant inbox. ---
    std::fs::create_dir_all(c_root.path().join("prompt_library")).expect("domain dir");
    std::fs::write(
        c_root.path().join("prompt_library/kept.md"),
        "business data survives a re-join",
    )
    .expect("write domain data");
    state.sync_runtime.shutdown_unavailable().await;
    let stale_author = iroh_docs::AuthorId::from(&[7u8; 32]);
    state
        .inbound_inbox
        .record_remote_insert(
            stale_author,
            b"rejoin-stale",
            iroh_blobs::Hash::new(b"rejoin-stale"),
        )
        .expect("record stale inbound");
    for _ in 0..3 {
        state
            .inbound_inbox
            .mark_retryable_limited(
                stale_author,
                b"rejoin-stale",
                "v4 source content unavailable: replica log content is incomplete; \
                 active blob download failed: store: download replica log blob abc: \
                 timed out after 30s; local status not_found -> not_found",
                0,
                3,
                rua_sync::inbound_inbox::RetryExhaustion::Dormant,
            )
            .expect("mark stale inbound dormant");
    }

    let diagnostics = json_body(request_empty(&app, "GET", "/api/sync/diagnostics").await).await;
    assert_eq!(
        diagnostics["progress"]["state"], "needs_attention",
        "an unreadable replica blob must not look like plain waiting-for-content: {diagnostics}"
    );
    assert_eq!(diagnostics["progress"]["dormant_inbound"], 1);
    assert_eq!(
        diagnostics["progress"]["dormant_failure"], "unreadable_content",
        "{diagnostics}"
    );
    assert!(
        diagnostics["progress"]["dormant_last_error"]
            .as_str()
            .unwrap_or_default()
            .contains("replica log blob"),
        "dormant diagnostics must carry the concrete last_error: {diagnostics}"
    );

    // --- Old C leaves; A removes it and re-adds C with a new identity. ----
    rua_server::endpoints::sync::disable_sync_without_self_removal(&state)
        .await
        .expect("old C leaves the group");
    assert!(
        c_store.read_state_owner().expect("read owner").is_none(),
        "leaving drops the owner stamp so a later join cannot trust the old state"
    );
    assert!(
        c_sync.join("blobs").exists(),
        "leaving keeps the old blob store as residue"
    );
    assert_eq!(
        std::fs::read_to_string(c_root.path().join("prompt_library/kept.md"))
            .expect("domain data must survive leaving"),
        "business data survives a re-join"
    );

    let new_c = DeviceIdentity::generate();
    std::fs::remove_file(c_root.path().join("device_identity.json")).expect("drop old identity");
    std::fs::write(
        c_root.path().join("device_identity.json"),
        serde_json::to_vec_pretty(&new_c).expect("new identity json"),
    )
    .expect("write new identity");

    let chain = a_store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");
    let ring = a_store
        .read_content_key_ring()
        .expect("read ring")
        .expect("ring");
    let leaving = rua_sync::network_reset::plan_leave_group(
        &chain,
        &ring,
        &old_c,
        &group,
        TEST_GROUP_PASSWORD,
    )
    .expect("plan old C removal");
    let EpochAdoption::Adopted {
        chain: chain_after_leave,
        ring: ring_after_leave,
    } = rua_sync::network_epoch::adopt_epoch_state(
        &device_a,
        leaving.chain.manifests.clone(),
        Some(&chain),
        Some(&ring),
    )
    .expect("A adopts the epoch without old C")
    else {
        panic!("A must stay a member after old C leaves");
    };
    a_store
        .write_epoch_chain(&chain_after_leave)
        .expect("persist leave chain");
    a_store
        .write_content_key_ring(&ring_after_leave)
        .expect("persist leave ring");

    let new_c_entry = rejoin_device_entry(&new_c);
    let new_c_join = authorize_member_join(
        &a_sync,
        &device_a,
        TEST_GROUP_PASSWORD,
        &new_c_entry,
        *new_c.x25519_public_key().as_bytes(),
    )
    .expect("new C joins the network");
    persist_epoch_state(&a_sync, &new_c_join).expect("persist new C epoch");
    let final_chain = a_store
        .read_epoch_chain()
        .expect("read chain")
        .expect("chain");

    // B is reachable for the convergence check. Bind it before the join so the
    // Device List the join adopts already carries its direct address.
    let b_dir = TempDir::new().expect("peer tempdir");
    let b_sync = b_dir.path().join("sync");
    let mut device_list_after = DeviceList {
        devices: vec![
            rejoin_device_entry(&device_a),
            rejoin_device_entry(&device_b),
            new_c_entry.clone(),
        ],
        ..Default::default()
    };
    sync_network::share_network_state_with_peer(
        a_root.path(),
        &b_sync,
        &device_b,
        &device_list_after,
    );
    let b_node = rua_sync::endpoint::SyncNode::bind(
        &b_sync,
        network_secret.namespace_secret(),
        &device_b,
        None,
    )
    .await
    .expect("bind peer B");
    let b_addr = local_endpoint_addr(&b_node);
    if let Some(entry) = device_list_after
        .devices
        .iter_mut()
        .find(|entry| entry.device_id == device_b.device_id_short())
    {
        entry.direct_addrs = b_addr.ip_addrs().map(ToString::to_string).collect();
    }

    // --- New C rejoins: the previous membership's state must be rebuilt. ---
    let fresh_epoch =
        accept_epoch_grant(&new_c, final_chain.manifests.clone(), None).expect("new C grant");
    c_store
        .write_epoch_chain(&fresh_epoch.chain)
        .expect("write new C chain");
    c_store
        .write_content_key_ring(&fresh_epoch.ring)
        .expect("write new C ring");
    c_store
        .write_device_list(&device_list_after)
        .expect("write new device list");
    network_secret.save(&c_sync).expect("save network secret");
    c_store.write_enabled(true).expect("re-enable sync");
    state
        .sync_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    // `POST /sync/enable` reopens the stores it closed while disabled. Model
    // that here so the re-join starts from the real "enabled, stores open,
    // previous membership's files still on disk" state.
    state
        .sidecar_store
        .reopen()
        .and_then(|()| state.inbound_inbox.reopen())
        .expect("reopen sync stores when re-enabling");

    handle_pairing_outcome(
        &state,
        PairingOutcome::Joined {
            network_secret: Box::new(rua_sync::identity::NetworkSecret::from_bytes(
                &network_secret.to_bytes(),
            )),
            device_list: device_list_after.clone(),
            device_group: Some(group.clone()),
        },
        &c_sync,
    )
    .await
    .expect("new C rejoins and rebuilds foreign state");
    wait_for_rejoin_finalization(&state, &c_store).await;

    let owner = c_store
        .read_state_owner()
        .expect("read state owner")
        .expect("re-join writes the new owner");
    assert_eq!(
        owner.device_id_short,
        hex::encode(new_c.device_id_short()),
        "the owner stamp follows the re-joined identity"
    );

    let inbox = state
        .inbound_inbox
        .diagnostics(20)
        .expect("inbox diagnostics");
    assert_eq!(
        inbox.counts.dormant, 0,
        "the previous membership's dormant inbound rows must be rebuilt away"
    );
    assert_eq!(inbox.counts.failed, 0);
    assert_eq!(
        state
            .sidecar_store
            .diagnostics()
            .expect("sidecar diagnostics")
            .applied_ops_total,
        0,
        "the previous membership's applied-op cursors must be rebuilt away"
    );
    assert_eq!(
        state
            .sidecar_store
            .bound_network_namespace()
            .expect("network binding"),
        Some(*network_secret.namespace_id().as_bytes()),
        "the rebuilt store is bound to the new membership's namespace"
    );
    assert_eq!(
        read_device_list(c_root.path()).devices.len(),
        3,
        "the re-joined Device List converges to every current member"
    );
    assert!(
        c_sync.join("blobs").exists() && c_sync.join("iroh-docs").exists(),
        "finalization recreates the blob store and replica for the new identity"
    );
    assert_eq!(
        std::fs::read_to_string(c_root.path().join("prompt_library/kept.md"))
            .expect("business data must survive the rebuild"),
        "business data survives a re-join"
    );

    // --- Content from B converges back into the re-joined Device. ---------
    let b_log = rua_sync::opaque_replica_log::OpaqueReplicaLog::new(
        b_node.doc().clone(),
        device_b.to_iroh_author(),
        b_node.sync_key().clone(),
        b_node.blobs_store().clone(),
    );
    let b_change = rua_sync::prompt_adapter::PromptLibrarySyncAdapter::upsert_change(
        "rejoin-op",
        "rejoin.md",
        "content syncs after rejoin",
        hex::encode(device_b.device_id_short()),
        rua_sync::hlc::HlcTimestamp {
            wall_ms: 42,
            counter: 0,
            device_id: device_b.device_id_short(),
        },
    );
    b_log
        .append_change(&b_change)
        .await
        .expect("append prompt from B");
    {
        let guard = state.sync_node.lock().await;
        guard
            .as_ref()
            .expect("re-joined sync node")
            .register_peer(b_addr)
            .await
            .expect("register peer B");
    }

    // The cycle gate is process-global and other tests in this binary run
    // their own cycles, so a queue timeout here is contention, not a failure.
    let sync_deadline = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        match rua_server::sync_cycle::run_sync_cycle_to_device_id(
            &state.sync_node,
            &c_sync,
            &hex::encode(device_b.device_id_short()),
        )
        .await
        {
            Ok(_) => break,
            Err(error)
                if error.contains("sync_cycle_queue_timeout")
                    && std::time::Instant::now() < sync_deadline =>
            {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(error) => panic!("sync with peer B failed: {error}"),
        }
    }
    state
        .repair_scan_and_drain_sync_inbox()
        .await
        .expect("apply inbound content from B");

    assert_eq!(
        std::fs::read_to_string(c_root.path().join("prompt_library/rejoin.md"))
            .expect("content from the network must sync back"),
        "content syncs after rejoin"
    );
    let diagnostics = json_body(request_empty(&app, "GET", "/api/sync/diagnostics").await).await;
    assert!(
        diagnostics["merge"]["applied_ops_total"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "the re-joined Device must apply inbound ops again: {diagnostics}"
    );
    assert_eq!(
        diagnostics["progress"]["dormant_inbound"], 0,
        "{diagnostics}"
    );

    b_node.shutdown().await;
    state.clear_sync_node().await;
}
