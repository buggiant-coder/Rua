//! Pairing finalization phase boundary: Paired returns at membership
//! durability, and sync initialization continues behind the durable
//! `sync/pairing_finalization.json` marker.
//!
//! The join path itself needs a live pairing handshake, so the early-return
//! contract is asserted against the endpoint source; the marker lifecycle,
//! `/sync/status` projection, and the retry endpoint are exercised over HTTP
//! with a real seeded sync network root.
//!
//! Scenario coverage (grep these labels):
//! - early-return: `join_response_returns_paired_before_finalization`
//! - success: `retry_runs_finalization_to_ready_and_removes_the_marker`
//! - failure: `failed_finalization_keeps_the_marker_without_rolling_back_membership`
//! - retry tri-state: `retry_without_marker_is_a_noop` (200),
//!   `retry_conflicts_while_finalization_is_running` (409),
//!   `retry_runs_finalization_to_ready_and_removes_the_marker` (202)
//! - restart interruption: `restart_with_a_pending_marker_reports_failed_and_stops_the_runtime`
//! - local availability: `local_config_read_remains_available_while_finalizing`

#![allow(clippy::duplicate_mod)]

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use rua_server::endpoints::config::agent_scoped_config_router;
use rua_server::endpoints::pairing::router as pairing_router;
use rua_server::endpoints::sync::router as sync_router;
use rua_server::middleware::agent_context_middleware;
use rua_server::{AppState, ServerProfile};
use rua_sync::control_store::{
    PairingFinalizationMarker, PairingFinalizationState, SyncControlStore,
};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

#[path = "support/sync_network.rs"]
mod sync_network;

const SEED_PASSWORD: &str = sync_network::TEST_PASSWORD;

fn build_app(root: &std::path::Path) -> (Router, AppState) {
    let state = AppState::from_tempdir(root.to_path_buf(), ServerProfile::Test);
    // Pairing endpoints extract `AgentExtractorContext`, so the test router
    // needs the same agent-context middleware the real API applies.
    let app = Router::new()
        .nest("/api", sync_router())
        .nest("/api", pairing_router())
        .nest("/api", agent_scoped_config_router())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            agent_context_middleware,
        ))
        .with_state(state.clone());
    (app, state)
}

/// A sync-enabled root that already belongs to a real, seeded network.
fn build_seeded_app() -> (Router, TempDir, AppState) {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");
    // Seed every trust artifact before `AppState` loads: a sync-enabled root
    // auto-starts the resident runtime in a detached task, so a later epoch
    // chain write would race with it.
    sync_network::seed_sync_network(&[tmp.path()], SEED_PASSWORD);
    let (app, state) = build_app(tmp.path());
    (app, tmp, state)
}

fn control_store(state: &AppState) -> SyncControlStore {
    SyncControlStore::from_sync_dir(state.rua_root.join("sync"))
}

async fn request(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> axum::response::Response {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("X-Agent-Id", "default");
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

async fn sync_status(app: &Router) -> Value {
    let resp = request(app, Method::GET, "/api/sync/status", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    read_json(resp).await
}

async fn wait_for_finalization_state(app: &Router, expected: &str, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let status = sync_status(app).await;
        let state = status["pairing_finalization"]["state"]
            .as_str()
            .unwrap_or("missing");
        if state == expected {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "pairing_finalization.state never became {expected}: {status}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn join_response_returns_paired_before_finalization() {
    let src = include_str!("../src/endpoints/pairing.rs");

    let join_pairing = src
        .split("async fn join_pairing")
        .nth(1)
        .and_then(|tail| tail.split("async fn merge_pairing_direction").next())
        .expect("join_pairing function should exist");
    assert!(
        !join_pairing.contains("reinit_sync_after_pairing"),
        "the join request must return at Paired instead of awaiting sync finalization"
    );
    assert!(
        join_pairing.contains("PairingFinalizationStatus::finalizing()"),
        "the join response must report the outstanding finalization phase"
    );

    let handle = src
        .split("async fn handle_pairing_outcome")
        .nth(1)
        .and_then(|tail| tail.split("async fn reinit_sync_after_pairing").next())
        .expect("handle_pairing_outcome function should exist");
    assert!(
        handle.contains("PairingFinalizationMarker::pending()")
            && handle.contains("write_pairing_finalization"),
        "durable membership must be followed by the pending finalization marker before returning"
    );
    assert!(
        handle.contains("tokio::spawn") && handle.contains("reinit_sync_after_pairing(state, None"),
        "the existing finalization steps must run in a spawned background task"
    );
}

#[test]
fn finalization_steps_keep_capture_before_runtime_and_own_the_marker() {
    let src = include_str!("../src/endpoints/pairing.rs");
    let steps = src
        .split("async fn pairing_finalization_steps")
        .nth(1)
        .and_then(|tail| tail.split("async fn run_bootstrap_export").next())
        .expect("pairing_finalization_steps should exist");

    let clear = steps
        .find("clear_sync_node")
        .expect("finalization must clear the stale SyncNode");
    let lock = steps
        .find("inbound_apply_lock.lock()")
        .expect("finalization must hold the admission fence");
    let capture = steps
        .find("capture_full_export_v4_bootstrap(state)")
        .expect("finalization must capture the pre-pair Full Export");
    let release = steps
        .find("drop(freeze_guard)")
        .expect("finalization must release the admission fence");
    let runtime = steps
        .find("ensure_sync_runtime_active()")
        .expect("finalization must restart the sync runtime");
    assert!(
        clear < lock && lock < capture && capture < release && release < runtime,
        "the admission fence must be held until the Full Export is captured and released before the runtime starts"
    );
    assert!(
        steps.contains("record_pairing_finalization_phase")
            && steps.contains("finalization_phase::CAPTURE_FULL_EXPORT"),
        "each finalization step must update the marker phase for diagnostics"
    );

    let outer = src
        .split("pub(crate) async fn reinit_sync_after_pairing")
        .nth(1)
        .and_then(|tail| tail.split("fn record_pairing_finalization_phase").next())
        .expect("reinit_sync_after_pairing should exist");
    assert!(
        outer.contains("remove_pairing_finalization")
            && outer.contains("record_pairing_finalization_failure"),
        "success must delete the marker and failure must persist it as failed"
    );
    assert!(
        outer.contains("pairing_finalization_running")
            && outer.contains("store(false")
            && !outer.contains("tokio::spawn"),
        "the finalization attempt must never retry itself"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_projects_the_marker_orthogonally_to_membership() {
    let (app, _tmp, state) = build_seeded_app();
    let store = control_store(&state);

    let status = sync_status(&app).await;
    assert_eq!(status["pairing_finalization"]["state"], "none");
    assert_eq!(status["paired"], true);
    assert!(status["membership"]["state"].is_string());

    store
        .write_pairing_finalization(&PairingFinalizationMarker::pending())
        .expect("write pending marker");
    let status = sync_status(&app).await;
    assert_eq!(
        status["pairing_finalization"]["state"], "finalizing",
        "a pending marker already means finalization is outstanding"
    );
    assert_eq!(status["paired"], true, "membership stays Paired");
    assert_eq!(status["membership"]["state"], "bound");

    store
        .write_pairing_finalization(
            &PairingFinalizationMarker::pending().failed(Some("rebind_runtime"), "boom"),
        )
        .expect("write failed marker");
    let status = sync_status(&app).await;
    assert_eq!(status["pairing_finalization"]["state"], "failed");
    assert_eq!(
        status["pairing_finalization"]["last_phase"],
        "rebind_runtime"
    );
    assert_eq!(status["pairing_finalization"]["last_error"], "boom");
    assert_eq!(status["paired"], true, "a failure never unpairs the Device");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_with_a_pending_marker_reports_failed_and_stops_the_runtime() {
    let tmp = TempDir::new().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("agents/default")).expect("seed dir");
    let seeded = sync_network::seed_sync_network(&[tmp.path()], SEED_PASSWORD);
    let store = SyncControlStore::from_sync_dir(tmp.path().join("sync"));
    let started = PairingFinalizationMarker::pending().entering("capture_full_export");
    store
        .write_pairing_finalization(&started)
        .expect("write interrupted marker");

    // Loading a sync-enabled root with a marker present must not start the
    // sync runtime; it records the interruption as a failure instead.
    let (app, state) = build_app(tmp.path());
    // Give the (skipped) startup resume task time to run had it been spawned.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_ne!(
        state.sync_runtime.effective_status().await.state,
        "active",
        "an interrupted finalization must not start the sync runtime at startup"
    );

    let status = sync_status(&app).await;
    assert_eq!(status["pairing_finalization"]["state"], "failed");
    assert_eq!(
        status["pairing_finalization"]["last_phase"],
        "capture_full_export"
    );
    let error = status["pairing_finalization"]["last_error"]
        .as_str()
        .expect("interrupted finalization must carry a reason");
    assert!(
        error.contains("interrupted"),
        "restart failure should name the interruption: {error}"
    );

    let marker = store
        .read_pairing_finalization()
        .expect("read marker")
        .expect("marker survives the restart");
    assert_eq!(marker.state, PairingFinalizationState::Failed);
    assert!(
        !seeded.device_ids.is_empty(),
        "seeded network fixture should describe at least one Device"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_without_marker_is_a_noop() {
    let (app, _tmp, _state) = build_seeded_app();

    let resp = request(
        &app,
        Method::POST,
        "/api/sync/pairing/finalization/retry",
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["state"], "none");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_conflicts_while_finalization_is_running() {
    let (app, _tmp, state) = build_seeded_app();
    let store = control_store(&state);
    let marker = PairingFinalizationMarker::pending().entering("rebind_runtime");
    store
        .write_pairing_finalization(&marker)
        .expect("write finalizing marker");
    state
        .pairing_finalization_running
        .store(true, Ordering::SeqCst);

    let resp = request(
        &app,
        Method::POST,
        "/api/sync/pairing/finalization/retry",
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let body = read_json(resp).await;
    assert_eq!(body["state"], "finalizing");
    state
        .pairing_finalization_running
        .store(false, Ordering::SeqCst);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_runs_finalization_to_ready_and_removes_the_marker() {
    let (app, _tmp, state) = build_seeded_app();
    let store = control_store(&state);
    store
        .write_pairing_finalization(
            &PairingFinalizationMarker::pending()
                .failed(Some("capture_full_export"), "previous failure"),
        )
        .expect("write failed marker");

    let resp = request(
        &app,
        Method::POST,
        "/api/sync/pairing/finalization/retry",
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let body = read_json(resp).await;
    assert_eq!(body["state"], "finalizing");

    let status = wait_for_finalization_state(&app, "none", Duration::from_secs(60)).await;
    assert_eq!(
        status["pairing_finalization"]["state"], "none",
        "Ready deletes the marker so the status projection returns to none"
    );
    assert!(
        store
            .read_pairing_finalization()
            .expect("read marker")
            .is_none(),
        "the marker file must be removed only after finalization succeeded"
    );
    assert!(!state.pairing_finalization_running.load(Ordering::SeqCst));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_finalization_keeps_the_marker_without_rolling_back_membership() {
    let (app, _tmp, state) = build_seeded_app();
    let store = control_store(&state);
    // A corrupt epoch chain makes the finalization steps fail while the
    // membership facts stay intact, i.e. the recoverable-failure case.
    std::fs::write(
        state.rua_root.join("sync").join("network_epochs.json"),
        b"{ not an epoch chain",
    )
    .expect("corrupt epoch chain");
    store
        .write_pairing_finalization(&PairingFinalizationMarker::pending())
        .expect("write pending marker");

    let resp = request(
        &app,
        Method::POST,
        "/api/sync/pairing/finalization/retry",
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);

    let status = wait_for_finalization_state(&app, "failed", Duration::from_secs(30)).await;
    assert!(
        status["pairing_finalization"]["last_error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "a failure must keep a user-visible reason: {status}"
    );
    assert_eq!(status["paired"], true, "membership is never rolled back");

    let marker = store
        .read_pairing_finalization()
        .expect("read marker")
        .expect("failed marker must survive");
    assert_eq!(marker.state, PairingFinalizationState::Failed);
    assert!(marker.last_error.is_some());

    // A failed marker is retryable again: no automatic retry loop, no lockout.
    let resp = request(
        &app,
        Method::POST,
        "/api/sync/pairing/finalization/retry",
        None,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
}

#[test]
fn finalization_phase_vocabulary_is_single_sourced() {
    let src = include_str!("../src/endpoints/pairing.rs");
    // The durable marker (`last_phase`) and the phase log both consume this one
    // vocabulary; there must not be a second naming scheme to reconcile.
    assert!(
        src.contains("mod pairing_finalization_phase"),
        "finalization phases must be declared as one shared constant module"
    );
    for phase in [
        "\"clear_sync_node\"",
        "\"rebind_runtime\"",
        "\"publish_export\"",
        "\"capture_full_export\"",
    ] {
        assert!(
            src.contains(phase),
            "the shared phase vocabulary must define {phase}"
        );
    }
    assert!(
        !src.contains("\"publish_epoch_manifests\""),
        "the stale publish_epoch_manifests phase name must be replaced by publish_export"
    );
    assert!(
        src.contains("tracing::info!(phase = %phase") && src.contains("current.entering(phase)"),
        "the phase log line and the durable marker must both use the caller's string"
    );
}

/// Scenario: local availability. Finalization is local work, so a plain local
/// config read must keep answering while it is outstanding instead of being
/// fenced behind `sync_finalizing`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_config_read_remains_available_while_finalizing() {
    let (app, _tmp, state) = build_seeded_app();
    let store = control_store(&state);
    store
        .write_pairing_finalization(
            &PairingFinalizationMarker::pending().entering("capture_full_export"),
        )
        .expect("write in-progress marker");
    state
        .pairing_finalization_running
        .store(true, Ordering::SeqCst);

    // The sync surface still reports the outstanding finalization...
    let status = sync_status(&app).await;
    assert_eq!(status["pairing_finalization"]["state"], "finalizing");
    assert_eq!(
        status["paired"], true,
        "membership is independent of finalization"
    );

    // ...while a local read-only config endpoint is not intercepted.
    let resp = request(
        &app,
        Method::GET,
        "/api/agents/default/config/heartbeat",
        None,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "local config reads must stay available while sync is finalizing"
    );
    let body = read_json(resp).await;
    assert!(
        body.is_object(),
        "the heartbeat config read should return a JSON object: {body}"
    );

    state
        .pairing_finalization_running
        .store(false, Ordering::SeqCst);
}
