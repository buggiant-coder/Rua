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

mod network_merge_contract {
    use rua_sync::device_group_credential::{
        validate_new_credential_with_salt, Argon2KdfParams, DeviceGroupMetadata,
    };
    use rua_sync::device_list::{DeviceEntry, DeviceList};
    use rua_sync::identity::DeviceIdentity;
    use rua_sync::network_epoch::{
        ContentKeyRing, EpochChain, EpochMember, EpochSigner, NetworkEpochManifest,
    };
    use rua_sync::network_merge::{
        adopt_target_network, merge_notice_key, network_display, rotate_target_epoch_with_members,
        MergeDirection, NetworkDisplay,
    };

    const TARGET_PASSWORD: &str = "target network password with enough entropy";
    const LOSER_PASSWORD: &str = "loser network password with enough entropy";

    fn test_kdf() -> Argon2KdfParams {
        Argon2KdfParams {
            m_cost_kib: 8 * 1024,
            t_cost: 1,
            p_cost: 1,
        }
    }

    fn entry(device: &DeviceIdentity, name: &str) -> DeviceEntry {
        DeviceEntry {
            device_id: device.device_id_short(),
            public_key: device.public_key().to_bytes(),
            label: String::new(),
            friendly_name: name.to_string(),
            added_at_ms: 1,
            last_seen_ms: 0,
            direct_addrs: Vec::new(),
        }
    }

    fn seed_group(
        devices: &[&DeviceIdentity],
        group_name: &str,
        password: &str,
        salt: [u8; 16],
    ) -> (EpochChain, ContentKeyRing, DeviceGroupMetadata, DeviceList) {
        let owner = devices[0];
        let kdf = test_kdf();
        let validated =
            validate_new_credential_with_salt(group_name, password, password, kdf, salt).unwrap();
        let mut manifest = NetworkEpochManifest::root(
            EpochMember::from_identity(owner),
            validated.recovery_public_key(),
            hex::encode(salt),
            kdf,
        );
        manifest.members = devices
            .iter()
            .map(|device| EpochMember::from_identity(device))
            .collect();
        manifest
            .sign(
                EpochSigner::Device(owner.device_id_short()),
                &owner.signing_key(),
            )
            .unwrap();
        manifest
            .sign(EpochSigner::Recovery, &validated.recovery_signing_key)
            .unwrap();
        let chain = EpochChain::new(manifest);
        let ring = ContentKeyRing::generate_root();
        let metadata = validated.metadata(42);
        let mut list = DeviceList::new();
        for device in devices {
            list.add_device(entry(device, group_name));
        }
        (chain, ring, metadata, list)
    }

    #[test]
    fn merge_keeps_the_target_chain_root_and_retires_the_old_password() {
        let target_owner = DeviceIdentity::generate();
        let target_peer = DeviceIdentity::generate();
        let loser_owner = DeviceIdentity::generate();
        let loser_peer = DeviceIdentity::generate();

        let (target_chain, target_ring, target_group, target_list) = seed_group(
            &[&target_owner, &target_peer],
            "keep me",
            TARGET_PASSWORD,
            [21u8; 16],
        );
        let (loser_chain, _loser_ring, loser_group, loser_list) = seed_group(
            &[&loser_owner, &loser_peer],
            "discard me",
            LOSER_PASSWORD,
            [22u8; 16],
        );

        let merged = rotate_target_epoch_with_members(
            &target_owner,
            TARGET_PASSWORD,
            &target_chain,
            &target_ring,
            &target_group,
            &loser_chain.active().unwrap().members,
            &target_list,
            &loser_list,
        )
        .expect("target keeps its network and absorbs every loser Device");

        assert_eq!(merged.chain.manifests[0], target_chain.manifests[0]);
        assert_eq!(merged.chain.active_epoch().unwrap(), 2);
        let active = merged.chain.active().unwrap();
        for device in [&target_owner, &target_peer, &loser_owner, &loser_peer] {
            assert!(active
                .members
                .iter()
                .any(|member| member.device_id == device.device_id_short()));
        }

        // Exactly one group identity survives, and it is the target's.
        let target_display = network_display(&target_group);
        assert_eq!(network_display(&merged.device_group), target_display);
        assert_ne!(
            network_display(&merged.device_group),
            network_display(&loser_group)
        );

        // The discarded password cannot sign a manifest the target accepts.
        let retired = rotate_target_epoch_with_members(
            &target_owner,
            LOSER_PASSWORD,
            &target_chain,
            &target_ring,
            &target_group,
            &loser_chain.active().unwrap().members,
            &target_list,
            &loser_list,
        );
        assert!(retired.is_err());

        // The adopting Device verifies the merged chain from epoch 1 and keeps
        // only the merged active key.
        let adopted = adopt_target_network(
            &loser_owner,
            merged.chain.manifests.clone(),
            &merged.device_group,
            &merged.device_list,
        )
        .expect("loser opens its merged grant");
        assert_eq!(adopted.ring.active_epoch(), 2);
        assert_eq!(
            adopted.ring.active_content_key(),
            merged.ring.active_content_key()
        );
        assert_eq!(adopted.ring.retired_epochs().count(), 0);
        assert_eq!(adopted.device_group.group_name, "keep me");
    }

    #[test]
    fn merge_direction_wire_names_are_stable() {
        let join = serde_json::to_string(&MergeDirection::JoinPeer).unwrap();
        let keep = serde_json::to_string(&MergeDirection::KeepMine).unwrap();
        assert_eq!(join, "\"join_peer\"");
        assert_eq!(keep, "\"keep_mine\"");
        assert_eq!(MergeDirection::JoinPeer.as_str(), "join_peer");
        assert_eq!(MergeDirection::KeepMine.as_str(), "keep_mine");
    }

    #[test]
    fn merge_notice_locations_are_namespace_scoped_and_not_record_keys() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        assert_ne!(merge_notice_key(&a), merge_notice_key(&b));
        assert!(merge_notice_key(&a).starts_with(rua_sync::network_merge::MERGE_NOTICE_KEY_PREFIX));
        assert!(rua_sync::network_merge::is_merge_notice_entry_key(
            &merge_notice_key(&a)
        ));
    }

    #[test]
    fn network_display_is_the_target_group_projection() {
        let target = DeviceIdentity::generate();
        let (_chain, _ring, group, _list) =
            seed_group(&[&target], "home", TARGET_PASSWORD, [23u8; 16]);
        let display: NetworkDisplay = network_display(&group);
        assert_eq!(display.group_name, "home");
        assert!(!display.short_network_id.is_empty());
    }
}

/// feat-22 — the self-removal fact is a replayable tombstone.
///
/// B was offline while C left, so B's projection still lists A/B/C. Applying
/// the Device List removal fact that C published must drop C from that stale
/// copy: the fact survives in the replica log and does not depend on B having
/// adopted the epoch that omits C.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_list_removal_fact_drops_the_departed_device_from_a_stale_copy() {
    use rua_sync::device_list::DeviceList;
    use rua_sync::device_list_adapter::DeviceListSyncAdapter;
    use rua_sync::hlc::HlcTimestamp;
    use rua_sync::merge_store::MergeStore;
    use rua_sync::sync_registry::DomainSyncAdapter;

    let tmp = tempfile::tempdir().expect("tempdir");
    let store = rua_sync::control_store::SyncControlStore::from_data_dir(tmp.path());
    let entry = |id: u8, friendly_name: &str| rua_sync::device_list::DeviceEntry {
        device_id: [id; 8],
        public_key: [id; 32],
        label: "test".to_string(),
        friendly_name: friendly_name.to_string(),
        added_at_ms: 1,
        last_seen_ms: 1,
        direct_addrs: Vec::new(),
    };
    store
        .write_device_list(&DeviceList {
            devices: vec![entry(1, "host"), entry(2, "offline"), entry(3, "leaver")],
            ..Default::default()
        })
        .expect("seed the stale Device List");

    let adapter = DeviceListSyncAdapter::new(tmp.path().to_path_buf(), "device-b");
    let merge_store = MergeStore::open(&tmp.path().join("merge")).expect("merge store");
    let removal = DeviceListSyncAdapter::remove_change(
        "leave-self-removal",
        hex::encode([3u8; 8]),
        hex::encode([3u8; 8]),
        HlcTimestamp {
            wall_ms: 10,
            counter: 0,
            device_id: [3; 8],
        },
    );
    adapter
        .apply_change(&removal, &merge_store)
        .await
        .expect("apply the removal fact");

    let list = store.read_device_list().expect("Device List");
    assert_eq!(
        list.devices.len(),
        2,
        "the departed Device is gone: {list:#?}"
    );
    assert!(!list.contains_device(&[3u8; 8]));
    assert!(list.contains_device(&[1u8; 8]));
    assert!(list.contains_device(&[2u8; 8]));
}
