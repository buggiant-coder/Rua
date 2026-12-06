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
    let peer_entry = DeviceEntry {
        device_id: peer_device_id,
        public_key: *peer.public_key().as_bytes(),
        label: "peer".to_string(),
        friendly_name: "Peer".to_string(),
        added_at_ms: 1,
        last_seen_ms: 1,
        direct_addrs: Vec::new(),
    };
    let mut device_list = DeviceList::new();
    device_list.add_device(peer_entry.clone());
    store
        .write_device_list(&device_list)
        .expect("write device list");
    let state = AppState::from_tempdir(tmp.path().to_path_buf(), profile);
    write_epoch_members(&tmp, &state, &[peer_entry]);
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

fn peer_entry_for_byte(secret_byte: u8, added_at_ms: u64, last_seen_ms: u64) -> DeviceEntry {
    let public_key = *iroh::SecretKey::from_bytes(&[secret_byte; 32])
        .public()
        .as_bytes();
    let mut device_id = [0u8; 8];
    device_id.copy_from_slice(&public_key[..8]);
    DeviceEntry {
        device_id,
        public_key,
        label: format!("device-{secret_byte}"),
        friendly_name: format!("Device {secret_byte}"),
        added_at_ms,
        last_seen_ms,
        direct_addrs: Vec::new(),
    }
}

fn epoch_member_for_entry(entry: &DeviceEntry) -> rua_sync::network_epoch::EpochMember {
    // Presence only needs a non-empty X25519 key for the member table; these
    // tests never open a sealed Content Key grant.
    let mut x25519 = [0u8; 32];
    x25519[..8].copy_from_slice(&entry.device_id);
    x25519[8..].copy_from_slice(&entry.public_key[..24]);
    if x25519 == [0u8; 32] {
        x25519 = [1u8; 32];
    }
    rua_sync::network_epoch::EpochMember::new(entry.device_id, entry.public_key, x25519)
}

/// Write the active epoch member table for `entries` plus the local Device.
fn write_epoch_members(tmp: &TempDir, state: &AppState, entries: &[DeviceEntry]) {
    use rua_sync::network_epoch::{EpochChain, EpochSigner, NetworkEpochManifest};

    let local_device = state
        .sync_device
        .read()
        .expect("device identity lock")
        .as_ref()
        .expect("local device identity")
        .clone();
    let mut members = vec![rua_sync::network_epoch::EpochMember::from_identity(
        &local_device,
    )];
    members.extend(entries.iter().map(epoch_member_for_entry));
    let local_id = local_device.device_id_short();
    let recovery = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
    let mut root = NetworkEpochManifest::root(
        members[0].clone(),
        *recovery.verifying_key().as_bytes(),
        hex::encode([7u8; 16]),
        rua_sync::device_group_credential::Argon2KdfParams::recommended(),
    );
    root.sign(EpochSigner::Device(local_id), &local_device.signing_key())
        .expect("sign root");
    root.sign(EpochSigner::Recovery, &recovery)
        .expect("sign root recovery");
    let mut chain = EpochChain::new(root);
    if members.len() > 1 {
        let mut next = chain
            .active()
            .expect("root")
            .next(members)
            .expect("next epoch");
        next.sign(EpochSigner::Device(local_id), &local_device.signing_key())
            .expect("sign epoch");
        next.sign(EpochSigner::Recovery, &recovery)
            .expect("sign epoch recovery");
        chain.push(next).expect("append epoch");
    }
    chain.verify().expect("valid root chain");
    rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"))
        .write_epoch_chain(&chain)
        .expect("write epoch chain");
}

fn write_device_list(tmp: &TempDir, state: &AppState, entries: Vec<DeviceEntry>) {
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let store = rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir);
    store
        .write_device_list(&DeviceList {
            devices: entries.clone(),
            ..Default::default()
        })
        .expect("write device list");
    write_epoch_members(tmp, state, &entries);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn global_presence_caps_desired_devices_at_32() {
    let (_app, tmp, state, _peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);
    let peers = (1u8..=33)
        .map(|byte| peer_entry_for_byte(byte, 1, 1))
        .collect();
    write_device_list(&tmp, &state, peers);

    let diagnostics = state.device_presence.diagnostics();
    assert_eq!(
        diagnostics.desired_peers.len(),
        32,
        "Global Presence must cap non-target devices at 32: {diagnostics:?}"
    );
}

fn peer_id_hex(entry: &DeviceEntry) -> String {
    hex::encode(entry.device_id)
}

fn node_id_string(entry: &DeviceEntry) -> String {
    iroh::PublicKey::from_bytes(&entry.public_key)
        .expect("valid peer public key")
        .to_string()
}

fn write_peer_health(tmp: &TempDir, entries: &[(&DeviceEntry, Option<u64>)]) {
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let mut peers = serde_json::Map::new();
    for (entry, last_success_ms) in entries {
        let mut value = serde_json::json!({});
        if let Some(last_success_ms) = last_success_ms {
            value["last_success_ms"] = json!(last_success_ms);
        }
        peers.insert(node_id_string(entry), value);
    }
    std::fs::write(
        sync_dir.join("peer_health.json"),
        serde_json::to_vec(&json!({ "peers": peers })).expect("serialize peer health"),
    )
    .expect("write peer health");
}

async fn wait_for_device_network_runtime(state: &AppState) {
    for _ in 0..400 {
        if state.device_network.lock().await.is_some() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("Device Network Runtime did not start");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn execution_target_is_retained_beyond_the_presence_cap() {
    let (_app, tmp, state, _peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);
    let peers: Vec<DeviceEntry> = (1u8..=34)
        .map(|byte| peer_entry_for_byte(byte, 1, 1))
        .collect();
    let mut hex_ids = peers.iter().map(peer_id_hex).collect::<Vec<_>>();
    hex_ids.sort();
    let target = hex_ids.last().expect("target peer").clone();
    write_device_list(&tmp, &state, peers);

    state
        .device_presence
        .upsert_lease(
            "chat-execution-target",
            rua_server::services::device_presence::LeaseReason::ExecutionTarget,
            vec![target.clone()],
            600_000,
        )
        .await
        .expect("execution target lease");

    let diagnostics = state.device_presence.diagnostics();
    assert!(
        diagnostics.desired_peers.contains(&target),
        "execution_target must bypass the cap: {diagnostics:?}"
    );
    assert_eq!(
        diagnostics.desired_peers.len(),
        33,
        "32 non-target Devices plus the execution target must be retained: {diagnostics:?}"
    );
    assert_eq!(
        diagnostics
            .desired_peers
            .iter()
            .filter(|peer| **peer != target)
            .count(),
        32,
        "non-target demand stays capped at 32: {diagnostics:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn presence_priority_orders_by_success_then_recency_then_device_id() {
    let (_app, tmp, state, _peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);
    let successful_a = peer_entry_for_byte(11, 1, 1);
    let successful_b = peer_entry_for_byte(12, 1, 20);
    let successful_c = peer_entry_for_byte(13, 1, 10);
    let never_a = peer_entry_for_byte(14, 1, 1);
    let never_b = peer_entry_for_byte(15, 1, 1);
    let never_c = peer_entry_for_byte(16, 1, 1);
    let peers = vec![
        successful_a.clone(),
        successful_b.clone(),
        successful_c.clone(),
        never_a.clone(),
        never_b.clone(),
        never_c.clone(),
    ];
    write_device_list(&tmp, &state, peers);
    write_peer_health(
        &tmp,
        &[
            (&successful_a, Some(100)),
            (&successful_b, Some(50)),
            (&successful_c, Some(50)),
            (&never_a, None),
            (&never_b, None),
            (&never_c, None),
        ],
    );

    let diagnostics = state.device_presence.diagnostics();
    let mut never_ids = [
        peer_id_hex(&never_a),
        peer_id_hex(&never_b),
        peer_id_hex(&never_c),
    ];
    never_ids.sort();
    let expected = vec![
        peer_id_hex(&successful_a),
        peer_id_hex(&successful_b),
        peer_id_hex(&successful_c),
        never_ids[0].clone(),
        never_ids[1].clone(),
        never_ids[2].clone(),
    ];
    assert_eq!(
        diagnostics.desired_peers, expected,
        "priority must be last_success desc, last_seen desc, then device id hex: {diagnostics:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_list_changes_add_new_pairs_without_restart() {
    let (_app, tmp, state, _peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);
    let first = peer_entry_for_byte(21, 1, 1);
    let second = peer_entry_for_byte(22, 1, 1);
    write_device_list(&tmp, &state, vec![first.clone()]);
    assert_eq!(state.device_presence.diagnostics().desired_peers.len(), 1);

    write_device_list(&tmp, &state, vec![first.clone(), second.clone()]);
    state.device_presence.on_device_list_changed().await;

    let desired = state.device_presence.diagnostics().desired_peers;
    assert!(
        desired.contains(&peer_id_hex(&first)) && desired.contains(&peer_id_hex(&second)),
        "newly paired Device must join active presence without restart: {desired:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_removal_prunes_leases_and_interests() {
    let (_app, tmp, state, peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);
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
    wait_for_device_network_runtime(&state).await;
    state.device_presence.reconcile().await;
    assert!(
        state
            .device_presence
            .diagnostics()
            .interests
            .contains(&peer_id),
        "paired Device must hold demand"
    );

    write_device_list(&tmp, &state, Vec::new());
    state.device_presence.on_device_list_changed().await;

    let diagnostics = state.device_presence.diagnostics();
    assert!(diagnostics.desired_peers.is_empty(), "{diagnostics:?}");
    assert!(diagnostics.interests.is_empty(), "{diagnostics:?}");
    assert!(
        diagnostics
            .leases
            .iter()
            .all(|lease| lease.device_ids.is_empty()),
        "removed Device must disappear from every lease: {diagnostics:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_table_is_the_presence_eligibility_source() {
    let (_app, tmp, state, peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);
    // The Device List projection can lag the epoch chain. Membership is the
    // single fact source, so a current member stays eligible even when the
    // local Device List has not caught up with it.
    rua_sync::control_store::SyncControlStore::from_sync_dir(tmp.path().join("sync"))
        .write_device_list(&DeviceList::default())
        .expect("empty device list projection");

    let desired = state.device_presence.diagnostics().desired_peers;
    assert_eq!(
        desired,
        vec![peer_id],
        "current member must remain desired without a Device List entry: {desired:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_removal_releases_all_demand() {
    let (_app, tmp, state, peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);
    state
        .device_presence
        .upsert_lease(
            "picker-tab",
            rua_server::services::device_presence::LeaseReason::DevicePicker,
            vec![peer_id],
            120_000,
        )
        .await
        .expect("picker lease");
    wait_for_device_network_runtime(&state).await;
    state.device_presence.reconcile().await;
    assert!(
        state.device_presence.diagnostics().interests.len() == 1,
        "paired member must hold demand"
    );

    // The peer leaves the active epoch member table; the Device List is
    // aligned in the same pass, exactly as remove_device does.
    write_device_list(&tmp, &state, Vec::new());
    state.device_presence.on_device_list_changed().await;

    let diagnostics = state.device_presence.diagnostics();
    assert!(diagnostics.desired_peers.is_empty(), "{diagnostics:?}");
    assert!(diagnostics.interests.is_empty(), "{diagnostics:?}");
    assert!(
        diagnostics
            .leases
            .iter()
            .all(|lease| lease.device_ids.is_empty()),
        "removed member must disappear from every lease: {diagnostics:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconcile_caps_retained_interests_at_32() {
    let (_app, tmp, state, _peer_id, _local_id) = build_paired_app(ServerProfile::Desktop);
    let peers: Vec<DeviceEntry> = (1u8..=33)
        .map(|byte| peer_entry_for_byte(byte, 1, 1))
        .collect();
    write_device_list(&tmp, &state, peers);
    wait_for_device_network_runtime(&state).await;

    state.device_presence.reconcile().await;

    let diagnostics = state.device_presence.diagnostics();
    assert_eq!(
        diagnostics.interests.len(),
        32,
        "reconcile must retain exactly 32 non-target interests: {diagnostics:?}"
    );
    assert_eq!(diagnostics.desired_peers.len(), 32, "{diagnostics:?}");
}
