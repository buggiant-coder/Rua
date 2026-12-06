use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use rua_server::endpoints::sync_presence::router as presence_router;
use rua_server::{AppState, ServerProfile};
use rua_sync::device_list::{DeviceEntry, DeviceList};
use rua_sync::identity::{DeviceIdentity, NetworkSecret};

fn build_app(profile: ServerProfile) -> (Router, TempDir, AppState) {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");
    let state = AppState::from_tempdir(tmp.path().to_path_buf(), profile);
    let app = Router::new()
        .nest("/api", presence_router())
        .with_state(state.clone());
    (app, tmp, state)
}

fn build_paired_app(profile: ServerProfile) -> (Router, TempDir, AppState, String, String) {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    NetworkSecret::generate()
        .save(&sync_dir)
        .expect("network secret");
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);
    store.write_enabled(true).expect("enable sync");
    let peer = DeviceIdentity::generate();
    let peer_device_id = peer.device_id_short();
    let mut device_list = DeviceList::new();
    device_list.add_device(DeviceEntry {
        device_id: peer_device_id,
        public_key: *peer.public_key().as_bytes(),
        label: "peer".to_string(),
        friendly_name: "Peer".to_string(),
        added_at_ms: 1,
        last_seen_ms: 1,
        direct_addrs: Vec::new(),
    });
    store
        .write_device_list(&device_list)
        .expect("write device list");
    let state = AppState::from_tempdir(tmp.path().to_path_buf(), profile);
    let local_device_id = hex::encode(
        state
            .sync_device
            .read()
            .expect("device identity lock")
            .as_ref()
            .expect("local device identity")
            .device_id_short(),
    );
    let app = Router::new()
        .nest("/api", presence_router())
        .with_state(state.clone());
    (
        app,
        tmp,
        state,
        hex::encode(peer_device_id),
        local_device_id,
    )
}

async fn request(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> axum::response::Response {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&value).expect("serialize body"))
        }
        None => Body::empty(),
    };
    app.clone()
        .oneshot(builder.body(body).expect("request"))
        .await
        .expect("oneshot")
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("response JSON")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn put_lease_filters_local_and_unpaired_ids_and_reports_accepted() {
    let (app, _tmp, state, peer_id, local_id) = build_paired_app(ServerProfile::MobileApk);
    let unknown_id = "0011223344556677";

    let resp = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/picker-tab",
        Some(json!({
            "reason": "device_picker",
            "device_ids": [peer_id, local_id, unknown_id],
            "ttl_ms": 120_000,
        })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["lease_id"], "picker-tab");
    assert_eq!(body["reason"], "device_picker");
    assert_eq!(body["accepted"], json!([peer_id]));
    assert_eq!(body["device_ids"], json!([peer_id]));
    assert_eq!(body["ttl_ms"], 120_000);

    let diagnostics = state.device_presence.diagnostics();
    assert_eq!(diagnostics.leases.len(), 1);
    assert_eq!(diagnostics.leases[0].lease_id, "picker-tab");
    assert_eq!(diagnostics.leases[0].device_ids, vec![peer_id.clone()]);
    assert!(diagnostics.desired_peers.contains(&peer_id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_put_renews_the_same_lease_and_replaces_its_device_set() {
    let (app, _tmp, state, peer_id, _local_id) = build_paired_app(ServerProfile::MobileApk);

    let first = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/picker-tab",
        Some(json!({
            "reason": "device_picker",
            "device_ids": [peer_id],
            "ttl_ms": 5_000,
        })),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first = read_json(first).await;
    let first_expiry = first["expires_at_ms"].as_u64().expect("expiry");

    let second = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/picker-tab",
        Some(json!({
            "reason": "device_picker",
            "device_ids": [],
            "ttl_ms": 120_000,
        })),
    )
    .await;
    assert_eq!(second.status(), StatusCode::OK);
    let second = read_json(second).await;
    assert_eq!(second["accepted"], json!([]));
    assert!(
        second["expires_at_ms"].as_u64().expect("expiry") > first_expiry,
        "repeated PUT must renew the lease: {first} -> {second}"
    );

    let diagnostics = state.device_presence.diagnostics();
    assert_eq!(
        diagnostics.leases.len(),
        1,
        "repeated PUT must not accumulate leases"
    );
    assert!(diagnostics.leases[0].device_ids.is_empty());
    assert!(!diagnostics.desired_peers.contains(&peer_id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_releases_the_lease_and_stays_idempotent() {
    let (app, _tmp, state, peer_id, _local_id) = build_paired_app(ServerProfile::MobileApk);

    let put = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/picker-tab",
        Some(json!({
            "reason": "device_picker",
            "device_ids": [peer_id],
            "ttl_ms": 120_000,
        })),
    )
    .await;
    assert_eq!(put.status(), StatusCode::OK);
    assert_eq!(state.device_presence.diagnostics().leases.len(), 1);

    let delete = request(
        &app,
        Method::DELETE,
        "/api/sync/presence/leases/picker-tab",
        None,
    )
    .await;
    assert_eq!(delete.status(), StatusCode::OK);
    assert_eq!(read_json(delete).await["released"], true);
    let diagnostics = state.device_presence.diagnostics();
    assert!(diagnostics.leases.is_empty());
    assert!(
        diagnostics.desired_peers.is_empty(),
        "releasing the last lease must drop lease-only demand: {diagnostics:?}"
    );

    let repeat = request(
        &app,
        Method::DELETE,
        "/api/sync/presence/leases/picker-tab",
        None,
    )
    .await;
    assert_eq!(repeat.status(), StatusCode::OK);
    assert_eq!(read_json(repeat).await["released"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lease_ttl_is_clamped_to_five_seconds_and_ten_minutes() {
    let (app, _tmp, _state, peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);

    let short = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/short",
        Some(json!({
            "reason": "sync_page",
            "device_ids": [peer_id],
            "ttl_ms": 1,
        })),
    )
    .await;
    assert_eq!(short.status(), StatusCode::OK);
    assert_eq!(read_json(short).await["ttl_ms"], 5_000);

    let long = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/long",
        Some(json!({
            "reason": "execution_target",
            "device_ids": [peer_id],
            "ttl_ms": 9_999_999,
        })),
    )
    .await;
    assert_eq!(long.status(), StatusCode::OK);
    assert_eq!(read_json(long).await["ttl_ms"], 600_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_lease_requests_use_detail_error_shape() {
    let (app, _tmp, _state, peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);

    let invalid_reason = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/picker-tab",
        Some(json!({
            "reason": "not_a_reason",
            "device_ids": [peer_id],
            "ttl_ms": 120_000,
        })),
    )
    .await;
    assert_eq!(invalid_reason.status(), StatusCode::BAD_REQUEST);
    let body = read_json(invalid_reason).await;
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|detail| !detail.is_empty()),
        "error body must expose detail: {body}"
    );

    let malformed = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/picker-tab",
        Some(json!({ "device_ids": [peer_id] })),
    )
    .await;
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    assert!(read_json(malformed).await["detail"].is_string());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_disabled_rejects_leases_with_detail() {
    let (app, _tmp, _state) = build_app(ServerProfile::Desktop);

    let resp = request(
        &app,
        Method::PUT,
        "/api/sync/presence/leases/picker-tab",
        Some(json!({
            "reason": "device_picker",
            "device_ids": [],
            "ttl_ms": 120_000,
        })),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(read_json(resp).await["detail"].is_string());
}
