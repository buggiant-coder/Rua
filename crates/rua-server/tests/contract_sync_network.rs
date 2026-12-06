use std::sync::Arc;

use rua_server::sync_network::{BoundSyncNetwork, BoundSyncNetworkError};
use rua_sync::endpoint::SyncNode;
use rua_sync::identity::{DeviceIdentity, NetworkSecret};
use rua_sync::pairing::NetworkState;
use rua_sync::pairing_orchestrator::{determine_action, PairingAction};

async fn bind_node(
    sync_dir: &std::path::Path,
    network_secret: &NetworkSecret,
    device: &DeviceIdentity,
) -> SyncNode {
    SyncNode::bind(sync_dir, network_secret.namespace_secret(), device, None)
        .await
        .expect("bind sync node")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_sync_network_accepts_consistent_runtime_identity() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let network_secret = Arc::new(NetworkSecret::generate());
    network_secret.save(&sync_dir).expect("save network secret");
    let device = Arc::new(DeviceIdentity::generate());
    let node = bind_node(&sync_dir, &network_secret, &device).await;

    let bound = BoundSyncNetwork::from_parts(
        &sync_dir,
        &node,
        Arc::clone(&network_secret),
        Arc::clone(&device),
    )
    .expect("bound network");

    assert_eq!(bound.namespace_id(), network_secret.namespace_id());
    assert_eq!(
        bound.local_device_id_hex(),
        hex::encode(device.device_id_short())
    );
    assert_eq!(bound.local_author(), device.to_iroh_author().id());
    assert_eq!(bound.sync_key().as_bytes(), node.sync_key().as_bytes());
    let _log = bound.opaque_replica_log();

    node.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_sync_network_rejects_runtime_namespace_mismatch() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let node_network_secret = NetworkSecret::generate();
    let memory_network_secret = Arc::new(NetworkSecret::generate());
    memory_network_secret
        .save(&sync_dir)
        .expect("save memory network secret");
    let device = Arc::new(DeviceIdentity::generate());
    let node = bind_node(&sync_dir, &node_network_secret, &device).await;

    let err = BoundSyncNetwork::from_parts(
        &sync_dir,
        &node,
        Arc::clone(&memory_network_secret),
        Arc::clone(&device),
    )
    .expect_err("namespace mismatch must be rejected");

    assert!(matches!(
        err,
        BoundSyncNetworkError::IdentityMismatch { .. }
    ));

    node.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_sync_network_rejects_disk_secret_mismatch() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let runtime_network_secret = Arc::new(NetworkSecret::generate());
    let disk_network_secret = NetworkSecret::generate();
    disk_network_secret
        .save(&sync_dir)
        .expect("save different disk network secret");
    let device = Arc::new(DeviceIdentity::generate());
    let node = bind_node(&sync_dir, &runtime_network_secret, &device).await;

    let err = BoundSyncNetwork::from_parts(
        &sync_dir,
        &node,
        Arc::clone(&runtime_network_secret),
        Arc::clone(&device),
    )
    .expect_err("disk mismatch must be rejected");

    assert!(matches!(
        err,
        BoundSyncNetworkError::DiskSecretMismatch { .. }
    ));

    node.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_sync_network_rejects_runtime_device_identity_mismatch() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let network_secret = Arc::new(NetworkSecret::generate());
    network_secret.save(&sync_dir).expect("save network secret");
    let runtime_device = Arc::new(DeviceIdentity::generate());
    let state_device = Arc::new(DeviceIdentity::generate());
    let node = bind_node(&sync_dir, &network_secret, &runtime_device).await;

    let err = BoundSyncNetwork::from_parts(
        &sync_dir,
        &node,
        Arc::clone(&network_secret),
        Arc::clone(&state_device),
    )
    .expect_err("Device identity mismatch must be rejected");

    assert!(matches!(
        err,
        BoundSyncNetworkError::DeviceIdentityMismatch { .. }
    ));

    node.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_sync_network_reports_not_paired_when_runtime_identity_is_incomplete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let network_secret = Arc::new(NetworkSecret::generate());
    let device = Arc::new(DeviceIdentity::generate());

    let err = BoundSyncNetwork::from_optional_parts(
        &sync_dir,
        None,
        Some(Arc::clone(&network_secret)),
        Some(Arc::clone(&device)),
    )
    .expect_err("missing node is not paired");

    assert_eq!(err, BoundSyncNetworkError::NotPaired);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_sync_network_reports_corrupt_disk_secret() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let network_secret = Arc::new(NetworkSecret::generate());
    network_secret.save(&sync_dir).expect("save network secret");
    let device = Arc::new(DeviceIdentity::generate());
    let node = bind_node(&sync_dir, &network_secret, &device).await;
    std::fs::write(sync_dir.join("network_secret.key"), "not-hex").expect("corrupt secret");

    let err = BoundSyncNetwork::from_parts(
        &sync_dir,
        &node,
        Arc::clone(&network_secret),
        Arc::clone(&device),
    )
    .expect_err("corrupt disk secret must be rejected");

    assert!(matches!(err, BoundSyncNetworkError::CorruptDiskSecret(_)));

    node.shutdown().await;
}

#[test]
fn two_existing_networks_require_an_explicit_direction_without_writing_state() {
    let ns_a = NetworkSecret::generate();
    let ns_b = NetworkSecret::generate();
    let state_a = NetworkState {
        has_network: true,
        namespace_id: Some(*ns_a.namespace_id().as_bytes()),
        created_at_ms: None,
    };
    let state_b = NetworkState {
        has_network: true,
        namespace_id: Some(*ns_b.namespace_id().as_bytes()),
        created_at_ms: None,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let sync_dir = tmp.path().join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let before = std::fs::read_dir(&sync_dir)
        .expect("list sync dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect::<Vec<_>>();

    assert_eq!(
        determine_action(&state_a, &state_b, false),
        PairingAction::NeedsDirection
    );
    assert_eq!(
        determine_action(&state_a, &state_b, true),
        PairingAction::NeedsDirection
    );

    let after = std::fs::read_dir(&sync_dir)
        .expect("list sync dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect::<Vec<_>>();
    assert_eq!(
        before, after,
        "direction choice must not write namespace state"
    );
}
