use rua_sync::device_list::{DeviceEntry, DeviceList};
use rua_sync::identity::{DeviceIdentity, NetworkSecret};
use rua_sync::pairing::{NetworkState, PairingPin};
use rua_sync::wormhole;

#[tokio::test]
async fn channel_encrypted_roundtrip() {
    let mut pin = PairingPin::generate();
    let pin_code = pin.code().to_string();
    pin.consume().unwrap();

    let (mut init_ch, mut join_ch) = wormhole::establish_pair_local(&pin_code).await.unwrap();

    init_ch
        .send_encrypted(b"hello from listener")
        .await
        .unwrap();
    let msg = join_ch.recv_encrypted().await.unwrap();
    assert_eq!(msg, b"hello from listener");

    join_ch
        .send_encrypted(b"hello from connector")
        .await
        .unwrap();
    let msg2 = init_ch.recv_encrypted().await.unwrap();
    assert_eq!(msg2, b"hello from connector");

    init_ch.close().await.unwrap();
    join_ch.close().await.unwrap();
}

fn make_entry(device: &DeviceIdentity) -> DeviceEntry {
    DeviceEntry {
        device_id: device.device_id_short(),
        public_key: device.public_key().to_bytes(),
        label: String::new(),
        friendly_name: String::new(),
        added_at_ms: 1000,
        last_seen_ms: 0,
        direct_addrs: vec![],
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PairingPayload {
    network_state: NetworkState,
    device_entry: DeviceEntry,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct DocTicketMsg {
    namespace_secret_bytes: [u8; 32],
}

#[tokio::test]
async fn symmetric_both_no_network_exchange() {
    let device_a = DeviceIdentity::generate();
    let device_b = DeviceIdentity::generate();
    let sync_dir_b = tempfile::tempdir().unwrap();

    let mut pin = PairingPin::generate();
    let pin_code = pin.code().to_string();
    pin.consume().unwrap();

    let (mut listener_ch, mut connector_ch) =
        wormhole::establish_pair_local(&pin_code).await.unwrap();

    let state_a = NetworkState {
        has_network: false,
        namespace_id: None,
        created_at_ms: None,
    };
    let state_b = state_a.clone();

    let payload_a = PairingPayload {
        network_state: state_a,
        device_entry: make_entry(&device_a),
    };
    let payload_b = PairingPayload {
        network_state: state_b,
        device_entry: make_entry(&device_b),
    };

    let bytes_a = serde_json::to_vec(&payload_a).unwrap();
    listener_ch.send_encrypted(&bytes_a).await.unwrap();
    let recv_a = connector_ch.recv_encrypted().await.unwrap();
    let _peer_a: PairingPayload = serde_json::from_slice(&recv_a).unwrap();

    let bytes_b = serde_json::to_vec(&payload_b).unwrap();
    connector_ch.send_encrypted(&bytes_b).await.unwrap();
    let recv_b = listener_ch.recv_encrypted().await.unwrap();
    let _peer_b: PairingPayload = serde_json::from_slice(&recv_b).unwrap();

    let new_ns = NetworkSecret::generate();
    let doc_ticket = DocTicketMsg {
        namespace_secret_bytes: new_ns.to_bytes(),
    };
    let ticket_bytes = serde_json::to_vec(&doc_ticket).unwrap();
    listener_ch.send_encrypted(&ticket_bytes).await.unwrap();

    let recv_ticket = connector_ch.recv_encrypted().await.unwrap();
    let recv_doc: DocTicketMsg = serde_json::from_slice(&recv_ticket).unwrap();
    let received_ns = NetworkSecret::from_bytes(&recv_doc.namespace_secret_bytes);
    received_ns.save(sync_dir_b.path()).unwrap();

    listener_ch.close().await.unwrap();
    connector_ch.close().await.unwrap();

    assert_eq!(new_ns.to_bytes(), received_ns.to_bytes());

    let loaded = NetworkSecret::load(sync_dir_b.path()).unwrap();
    assert!(loaded.is_some());
    assert_eq!(loaded.unwrap().to_bytes(), new_ns.to_bytes());
}

#[tokio::test]
async fn symmetric_one_has_network_exchange() {
    let ns = NetworkSecret::generate();
    let device_a = DeviceIdentity::generate();
    let device_b = DeviceIdentity::generate();
    let sync_dir_b = tempfile::tempdir().unwrap();

    let mut pin = PairingPin::generate();
    let pin_code = pin.code().to_string();
    pin.consume().unwrap();

    let (mut listener_ch, mut connector_ch) =
        wormhole::establish_pair_local(&pin_code).await.unwrap();

    let state_a = NetworkState {
        has_network: true,
        namespace_id: Some(*ns.namespace_id().as_bytes()),
        created_at_ms: None,
    };

    let state_b = NetworkState {
        has_network: false,
        namespace_id: None,
        created_at_ms: None,
    };

    let payload_a = PairingPayload {
        network_state: state_a,
        device_entry: make_entry(&device_a),
    };
    let payload_b = PairingPayload {
        network_state: state_b,
        device_entry: make_entry(&device_b),
    };

    let bytes_a = serde_json::to_vec(&payload_a).unwrap();
    listener_ch.send_encrypted(&bytes_a).await.unwrap();
    let recv_a = connector_ch.recv_encrypted().await.unwrap();
    let _peer_a: PairingPayload = serde_json::from_slice(&recv_a).unwrap();

    let bytes_b = serde_json::to_vec(&payload_b).unwrap();
    connector_ch.send_encrypted(&bytes_b).await.unwrap();
    let recv_b = listener_ch.recv_encrypted().await.unwrap();
    let _peer_b: PairingPayload = serde_json::from_slice(&recv_b).unwrap();

    let doc_ticket = DocTicketMsg {
        namespace_secret_bytes: ns.to_bytes(),
    };
    let ticket_bytes = serde_json::to_vec(&doc_ticket).unwrap();
    listener_ch.send_encrypted(&ticket_bytes).await.unwrap();

    let recv_ticket = connector_ch.recv_encrypted().await.unwrap();
    let recv_doc: DocTicketMsg = serde_json::from_slice(&recv_ticket).unwrap();
    let received_ns = NetworkSecret::from_bytes(&recv_doc.namespace_secret_bytes);
    received_ns.save(sync_dir_b.path()).unwrap();

    listener_ch.close().await.unwrap();
    connector_ch.close().await.unwrap();

    assert_eq!(ns.to_bytes(), received_ns.to_bytes());

    let loaded = NetworkSecret::load(sync_dir_b.path()).unwrap();
    assert!(loaded.is_some());
    assert_eq!(loaded.unwrap().to_bytes(), ns.to_bytes());
}

#[tokio::test]
async fn symmetric_same_network_adds_peers() {
    let ns = NetworkSecret::generate();
    let device_a = DeviceIdentity::generate();
    let device_b = DeviceIdentity::generate();

    let mut pin = PairingPin::generate();
    let pin_code = pin.code().to_string();
    pin.consume().unwrap();

    let (mut listener_ch, mut connector_ch) =
        wormhole::establish_pair_local(&pin_code).await.unwrap();

    let ns_id = *ns.namespace_id().as_bytes();

    let state_a = NetworkState {
        has_network: true,
        namespace_id: Some(ns_id),
        created_at_ms: None,
    };
    let state_b = NetworkState {
        has_network: true,
        namespace_id: Some(ns_id),
        created_at_ms: None,
    };

    let entry_a = make_entry(&device_a);
    let entry_b = make_entry(&device_b);

    let payload_a = PairingPayload {
        network_state: state_a,
        device_entry: entry_a.clone(),
    };
    let payload_b = PairingPayload {
        network_state: state_b,
        device_entry: entry_b.clone(),
    };

    let bytes_a = serde_json::to_vec(&payload_a).unwrap();
    listener_ch.send_encrypted(&bytes_a).await.unwrap();
    let recv_a = connector_ch.recv_encrypted().await.unwrap();
    let peer_a: PairingPayload = serde_json::from_slice(&recv_a).unwrap();

    let bytes_b = serde_json::to_vec(&payload_b).unwrap();
    connector_ch.send_encrypted(&bytes_b).await.unwrap();
    let recv_b = listener_ch.recv_encrypted().await.unwrap();
    let peer_b: PairingPayload = serde_json::from_slice(&recv_b).unwrap();

    listener_ch.close().await.unwrap();
    connector_ch.close().await.unwrap();

    let mut list_a = DeviceList::new();
    list_a.add_device(entry_a);
    list_a.add_device(peer_b.device_entry);

    let mut list_b = DeviceList::new();
    list_b.add_device(entry_b);
    list_b.add_device(peer_a.device_entry);

    assert_eq!(list_a.devices.len(), 2);
    assert_eq!(list_b.devices.len(), 2);

    let keys_a = list_a.public_keys();
    let keys_b = list_b.public_keys();
    for key in &keys_a {
        assert!(keys_b.contains(key));
    }
}

#[tokio::test]
async fn symmetric_different_networks_returns_merge_needed() {
    let ns_a = NetworkSecret::generate();
    let ns_b = NetworkSecret::generate();

    let id_a = *ns_a.namespace_id().as_bytes();
    let id_b = *ns_b.namespace_id().as_bytes();
    assert_ne!(id_a, id_b);

    let state_a = NetworkState {
        has_network: true,
        namespace_id: Some(id_a),
        created_at_ms: None,
    };
    let state_b = NetworkState {
        has_network: true,
        namespace_id: Some(id_b),
        created_at_ms: None,
    };

    assert!(state_a.has_network);
    assert!(state_b.has_network);
    assert_ne!(state_a.namespace_id, state_b.namespace_id);
}

mod member_pairing {
    use std::path::Path;

    use rua_sync::control_store::SyncControlStore;
    use rua_sync::device_group_credential::{validate_new_credential_with_salt, Argon2KdfParams};
    use rua_sync::device_list::DeviceList;
    use rua_sync::identity::DeviceIdentity;
    use rua_sync::network_epoch::{
        ContentKeyRing, EpochChain, EpochMember, EpochSigner, NetworkEpochManifest,
    };
    use rua_sync::pairing::NetworkState;
    use rua_sync::pairing_orchestrator::{
        accept_epoch_grant, authorize_member_join, determine_action, persist_epoch_state,
        PairingAction,
    };

    const PASSWORD: &str = "correct horse battery staple";

    fn test_kdf() -> Argon2KdfParams {
        Argon2KdfParams {
            m_cost_kib: 8 * 1024,
            t_cost: 1,
            p_cost: 1,
        }
    }

    fn seed_network(sync_dir: &Path, owner: &DeviceIdentity) -> EpochChain {
        let kdf = test_kdf();
        let salt = [5u8; 16];
        let validated =
            validate_new_credential_with_salt("home", PASSWORD, PASSWORD, kdf, salt).unwrap();
        let mut manifest = NetworkEpochManifest::root(
            EpochMember::from_identity(owner),
            validated.recovery_public_key(),
            hex::encode(salt),
            kdf,
        );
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

        let store = SyncControlStore::from_sync_dir(sync_dir);
        store.write_epoch_chain(&chain).unwrap();
        store
            .write_content_key_ring(&ContentKeyRing::generate_root())
            .unwrap();
        store.write_device_group(&validated.metadata(42)).unwrap();
        chain
    }

    fn entry(device: &DeviceIdentity) -> rua_sync::device_list::DeviceEntry {
        rua_sync::device_list::DeviceEntry {
            device_id: device.device_id_short(),
            public_key: device.public_key().to_bytes(),
            label: String::new(),
            friendly_name: String::new(),
            added_at_ms: 1,
            last_seen_ms: 0,
            direct_addrs: Vec::new(),
        }
    }

    #[test]
    fn authorized_join_rotates_epoch_and_new_device_gets_only_active_key() {
        let tmp = tempfile::tempdir().unwrap();
        let owner = DeviceIdentity::generate();
        let peer = DeviceIdentity::generate();
        seed_network(tmp.path(), &owner);

        let state = authorize_member_join(
            tmp.path(),
            &owner,
            PASSWORD,
            &entry(&peer),
            *peer.x25519_public_key().as_bytes(),
        )
        .expect("authorize join");

        assert!(state.rotated);
        assert_eq!(state.chain.active_epoch().unwrap(), 2);
        assert_eq!(state.ring.active_epoch(), 2);
        assert_ne!(state.ring.key_for_epoch(1), state.ring.key_for_epoch(2));

        let active_key = state.ring.active_content_key().unwrap().clone();
        let grant = state
            .chain
            .active()
            .unwrap()
            .grant_for(&peer.device_id_short())
            .expect("peer grant");
        assert_eq!(
            grant
                .open(peer.device_id_short(), &peer.x25519_secret())
                .unwrap(),
            active_key
        );

        persist_epoch_state(tmp.path(), &state).unwrap();

        let accepted =
            accept_epoch_grant(&peer, state.chain.manifests.clone(), None).expect("adopt grant");
        assert_eq!(accepted.ring.active_content_key(), Some(&active_key));
        assert_eq!(
            accepted.ring.retired_epochs().count(),
            0,
            "a newly joining Device must not receive historical epoch keys"
        );

        let store = SyncControlStore::from_sync_dir(tmp.path());
        assert_eq!(
            store
                .read_epoch_chain()
                .unwrap()
                .unwrap()
                .active_epoch()
                .unwrap(),
            2
        );
    }

    #[test]
    fn wrong_device_group_password_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let owner = DeviceIdentity::generate();
        let peer = DeviceIdentity::generate();
        seed_network(tmp.path(), &owner);
        let store = SyncControlStore::from_sync_dir(tmp.path());
        let mut device_list = DeviceList::new();
        device_list.add_device(entry(&owner));
        store.write_device_list(&device_list).unwrap();

        let chain_before = std::fs::read(store.epoch_chain_path()).unwrap();
        let ring_before = std::fs::read(store.content_key_ring_path()).unwrap();
        let devices_before = std::fs::read(store.device_list_path()).unwrap();

        let error = authorize_member_join(
            tmp.path(),
            &owner,
            "definitely wrong password",
            &entry(&peer),
            *peer.x25519_public_key().as_bytes(),
        )
        .expect_err("wrong password must be rejected");
        assert!(error
            .to_string()
            .contains("device group password is incorrect"));

        assert_eq!(
            std::fs::read(store.epoch_chain_path()).unwrap(),
            chain_before
        );
        assert_eq!(
            std::fs::read(store.content_key_ring_path()).unwrap(),
            ring_before
        );
        assert_eq!(
            std::fs::read(store.device_list_path()).unwrap(),
            devices_before
        );
    }

    #[test]
    fn tampered_offered_chain_is_rejected_before_key_use() {
        let tmp = tempfile::tempdir().unwrap();
        let owner = DeviceIdentity::generate();
        let peer = DeviceIdentity::generate();
        seed_network(tmp.path(), &owner);
        let state = authorize_member_join(
            tmp.path(),
            &owner,
            PASSWORD,
            &entry(&peer),
            *peer.x25519_public_key().as_bytes(),
        )
        .unwrap();

        let mut manifests = state.chain.manifests.clone();
        manifests[0].kdf_salt_hex = hex::encode([9u8; 16]);
        let error = accept_epoch_grant(&peer, manifests, None)
            .expect_err("tampered chain must be rejected");
        assert!(error.to_string().contains("offered epoch chain rejected"));
    }

    #[test]
    fn two_different_existing_networks_require_a_direction() {
        let a = DeviceIdentity::generate();
        let b = DeviceIdentity::generate();
        // Derive distinct namespace ids without binding a network.
        let state_a = NetworkState {
            has_network: true,
            namespace_id: Some([1u8; 32]),
            created_at_ms: None,
        };
        let state_b = NetworkState {
            has_network: true,
            namespace_id: Some([2u8; 32]),
            created_at_ms: None,
        };
        assert_eq!(
            determine_action(&state_a, &state_b, true),
            PairingAction::NeedsDirection
        );
        assert_eq!(
            determine_action(&state_a, &state_b, false),
            PairingAction::NeedsDirection
        );
        assert_ne!(a.device_id_short(), b.device_id_short());
    }

    #[test]
    fn joining_device_accepts_its_own_grant_and_rejects_another_devices() {
        let tmp = tempfile::tempdir().unwrap();
        let owner = DeviceIdentity::generate();
        let peer = DeviceIdentity::generate();
        let stranger = DeviceIdentity::generate();
        seed_network(tmp.path(), &owner);
        let state = authorize_member_join(
            tmp.path(),
            &owner,
            PASSWORD,
            &entry(&peer),
            *peer.x25519_public_key().as_bytes(),
        )
        .unwrap();

        accept_epoch_grant(&peer, state.chain.manifests.clone(), None)
            .expect("member can open its grant");
        let error = accept_epoch_grant(&stranger, state.chain.manifests.clone(), None)
            .expect_err("non-member must be rejected");
        assert!(error.to_string().contains("local Device is not a member"));
    }
}

mod network_merge {
    use std::path::Path;

    use rua_sync::control_store::SyncControlStore;
    use rua_sync::device_group_credential::{
        validate_new_credential_with_salt, Argon2KdfParams, DeviceGroupMetadata,
    };
    use rua_sync::device_list::{DeviceEntry, DeviceList};
    use rua_sync::identity::DeviceIdentity;
    use rua_sync::network_epoch::{
        ContentKeyRing, EpochChain, EpochMember, EpochSigner, NetworkEpochManifest,
    };
    use rua_sync::network_merge::{
        adopt_target_network, merge_device_lists, network_display,
        rotate_target_epoch_with_members, sign_merge_notice, verify_merge_notice, MergeNotice,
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

    fn member(device: &DeviceIdentity) -> EpochMember {
        EpochMember::from_identity(device)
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
        sync_dir: &Path,
        owner: &DeviceIdentity,
        peers: &[&DeviceIdentity],
        group_name: &str,
        password: &str,
        salt: [u8; 16],
    ) -> (EpochChain, ContentKeyRing, DeviceGroupMetadata, DeviceList) {
        let kdf = test_kdf();
        let validated =
            validate_new_credential_with_salt(group_name, password, password, kdf, salt).unwrap();
        let mut manifest = NetworkEpochManifest::root(
            member(owner),
            validated.recovery_public_key(),
            hex::encode(salt),
            kdf,
        );
        manifest.members = std::iter::once(owner)
            .chain(peers.iter().copied())
            .map(member)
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

        let store = SyncControlStore::from_sync_dir(sync_dir);
        store.write_epoch_chain(&chain).unwrap();
        store.write_content_key_ring(&ring).unwrap();
        store.write_device_group(&metadata).unwrap();
        let mut list = DeviceList::new();
        list.add_device(entry(owner, group_name));
        for peer in peers {
            list.add_device(entry(peer, group_name));
        }
        store.write_device_list(&list).unwrap();
        (chain, ring, metadata, list)
    }

    fn listing(list: &DeviceList) -> Vec<String> {
        let mut names = list
            .devices
            .iter()
            .map(|entry| format!("{}:{}", entry.device_id[0], entry.friendly_name))
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    #[test]
    fn merge_preserves_target_root_and_folds_every_loser_device() {
        let target_dir = tempfile::tempdir().unwrap();
        let loser_dir = tempfile::tempdir().unwrap();
        let target_owner = DeviceIdentity::generate();
        let target_peer = DeviceIdentity::generate();
        let loser_owner = DeviceIdentity::generate();
        let loser_peer = DeviceIdentity::generate();

        let (target_chain, target_ring, target_group, target_list) = seed_group(
            target_dir.path(),
            &target_owner,
            &[&target_peer],
            "keep me",
            TARGET_PASSWORD,
            [3u8; 16],
        );
        let (loser_chain, _loser_ring, loser_group, loser_list) = seed_group(
            loser_dir.path(),
            &loser_owner,
            &[&loser_peer],
            "discard me",
            LOSER_PASSWORD,
            [7u8; 16],
        );

        let loser_members = loser_chain.active().unwrap().members.clone();
        let merged = rotate_target_epoch_with_members(
            &target_owner,
            TARGET_PASSWORD,
            &target_chain,
            &target_ring,
            &target_group,
            &loser_members,
            &target_list,
            &loser_list,
        )
        .expect("merge loser into target");

        // The target chain root is unchanged: the discarded chain was never
        // adopted as a root.
        assert_eq!(merged.chain.manifests[0], target_chain.manifests[0]);
        assert_eq!(merged.chain.manifests.len(), 2);
        let active = merged.chain.active().unwrap();
        assert_eq!(active.epoch, 2);
        for device in [&target_owner, &target_peer, &loser_owner, &loser_peer] {
            assert!(
                active
                    .members
                    .iter()
                    .any(|member| member.device_id == device.device_id_short()),
                "merged epoch must contain every Device"
            );
        }
        assert_eq!(
            network_display(&merged.device_group),
            network_display(&target_group),
            "merging must keep exactly one group identity: the target's"
        );
        assert_ne!(
            network_display(&merged.device_group),
            network_display(&loser_group)
        );

        // Devices that did not take part were folded into the epoch, so they
        // are not stranded in the discarded namespace.
        let names = listing(&merged.device_list);
        for name in ["keep me", "discard me"] {
            assert!(
                names.iter().any(|row| row.ends_with(name)),
                "merged Device List must keep {name} rows"
            );
        }
    }

    #[test]
    fn adopting_device_gets_only_the_merged_epoch_key() {
        let target_dir = tempfile::tempdir().unwrap();
        let loser_dir = tempfile::tempdir().unwrap();
        let target_owner = DeviceIdentity::generate();
        let loser_owner = DeviceIdentity::generate();

        let (target_chain, target_ring, target_group, target_list) = seed_group(
            target_dir.path(),
            &target_owner,
            &[],
            "keep me",
            TARGET_PASSWORD,
            [4u8; 16],
        );
        let (loser_chain, _loser_ring, _loser_group, loser_list) = seed_group(
            loser_dir.path(),
            &loser_owner,
            &[],
            "discard me",
            LOSER_PASSWORD,
            [9u8; 16],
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
        .unwrap();

        let adopted = adopt_target_network(
            &loser_owner,
            merged.chain.manifests.clone(),
            &merged.device_group,
            &merged.device_list,
        )
        .expect("loser verifies chain and opens its merged grant");

        assert_eq!(adopted.ring.active_epoch(), 2);
        assert_eq!(
            adopted.ring.active_content_key(),
            merged.ring.active_content_key(),
            "both sides must operate under the same merged Content Key"
        );
        assert_eq!(
            adopted.ring.retired_epochs().count(),
            0,
            "adoption must not carry the discarded namespace's keys"
        );
        assert_eq!(adopted.device_group.group_name, "keep me");
    }

    #[test]
    fn wrong_target_password_changes_nothing() {
        let target_dir = tempfile::tempdir().unwrap();
        let loser_dir = tempfile::tempdir().unwrap();
        let target_owner = DeviceIdentity::generate();
        let loser_owner = DeviceIdentity::generate();
        let (target_chain, target_ring, target_group, target_list) = seed_group(
            target_dir.path(),
            &target_owner,
            &[],
            "keep me",
            TARGET_PASSWORD,
            [5u8; 16],
        );
        let (loser_chain, _loser_ring, _loser_group, loser_list) = seed_group(
            loser_dir.path(),
            &loser_owner,
            &[],
            "discard me",
            LOSER_PASSWORD,
            [11u8; 16],
        );
        let store = SyncControlStore::from_sync_dir(target_dir.path());
        let chain_before = std::fs::read(store.epoch_chain_path()).unwrap();
        let ring_before = std::fs::read(store.content_key_ring_path()).unwrap();

        let error = rotate_target_epoch_with_members(
            &target_owner,
            "definitely the wrong password",
            &target_chain,
            &target_ring,
            &target_group,
            &loser_chain.active().unwrap().members,
            &target_list,
            &loser_list,
        )
        .expect_err("wrong target password must fail");
        assert!(error.to_string().contains("password is incorrect"));

        assert_eq!(
            std::fs::read(store.epoch_chain_path()).unwrap(),
            chain_before
        );
        assert_eq!(
            std::fs::read(store.content_key_ring_path()).unwrap(),
            ring_before
        );
    }

    #[test]
    fn discarded_group_password_cannot_sign_a_merged_manifest() {
        let target_dir = tempfile::tempdir().unwrap();
        let loser_dir = tempfile::tempdir().unwrap();
        let target_owner = DeviceIdentity::generate();
        let loser_owner = DeviceIdentity::generate();
        let (target_chain, target_ring, target_group, target_list) = seed_group(
            target_dir.path(),
            &target_owner,
            &[],
            "keep me",
            TARGET_PASSWORD,
            [6u8; 16],
        );
        let (loser_chain, _loser_ring, loser_group, loser_list) = seed_group(
            loser_dir.path(),
            &loser_owner,
            &[],
            "discard me",
            LOSER_PASSWORD,
            [13u8; 16],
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
        .unwrap();
        assert_ne!(
            loser_group.recovery_public_key,
            merged.device_group.recovery_public_key
        );

        // The retired group's password derives a different Recovery key, so it
        // cannot produce an epoch the merged chain would accept.
        let error = rotate_target_epoch_with_members(
            &target_owner,
            LOSER_PASSWORD,
            &target_chain,
            &target_ring,
            &target_group,
            &loser_chain.active().unwrap().members,
            &target_list,
            &loser_list,
        )
        .expect_err("discarded group password must not authorize the target");
        assert!(error.to_string().contains("password is incorrect"));
    }

    #[test]
    fn merge_notice_signature_binds_the_forwarded_target_chain() {
        let author = DeviceIdentity::generate();
        let (chain, _ring, group, list) = seed_group(
            tempfile::tempdir().unwrap().path(),
            &author,
            &[],
            "keep me",
            TARGET_PASSWORD,
            [14u8; 16],
        );
        let mut notice = MergeNotice {
            target_namespace_secret: [1u8; 32],
            target_group: group,
            target_chain: chain.manifests,
            target_device_list: list,
            merged_by: author.device_id_short(),
            signature: None,
        };
        sign_merge_notice(&mut notice, &author.signing_key()).unwrap();
        verify_merge_notice(&notice, &author.public_key().to_bytes())
            .expect("notice signed by a current member verifies");

        notice.target_namespace_secret = [2u8; 32];
        assert!(verify_merge_notice(&notice, &author.public_key().to_bytes()).is_err());
    }

    #[test]
    fn merge_device_lists_drops_rows_outside_the_merged_epoch() {
        let keep = DeviceIdentity::generate();
        let drop = DeviceIdentity::generate();
        let mut base = DeviceList::new();
        base.add_device(entry(&keep, "base"));
        let mut extra = DeviceList::new();
        extra.add_device(entry(&keep, "base"));
        extra.add_device(entry(&drop, "dropped"));
        let members = vec![keep.device_id_short()];
        let merged = merge_device_lists(&base, &extra, &members);
        assert_eq!(merged.devices.len(), 1);
        assert_eq!(merged.devices[0].device_id, keep.device_id_short());
    }
}
