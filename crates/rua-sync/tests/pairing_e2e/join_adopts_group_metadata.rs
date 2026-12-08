//! A Device that joins an existing network must adopt the owner's Device Group
//! metadata, and must reject metadata that does not match the epoch it is
//! adopting. The adopting Device starts without `device_group.json` — that is
//! the production bug this module locks down.

use std::path::Path;

use rua_sync::control_store::SyncControlStore;
use rua_sync::device_group_credential::{
    validate_new_credential_with_salt, Argon2KdfParams, DeviceGroupMetadata,
};
use rua_sync::device_list::{DeviceEntry, DeviceList};
use rua_sync::identity::{DeviceIdentity, NetworkSecret};
use rua_sync::network_epoch::{
    ContentKeyRing, EpochChain, EpochMember, EpochSigner, NetworkEpochManifest,
};
use rua_sync::pairing_orchestrator::{
    adopt_offered_epoch, authorize_member_join, persist_epoch_state,
    should_persist_adopted_device_group, validate_device_group_against_local_chain,
    validate_device_group_metadata,
};

const PASSWORD: &str = "correct horse battery staple";

fn test_kdf() -> Argon2KdfParams {
    Argon2KdfParams {
        m_cost_kib: 8 * 1024,
        t_cost: 1,
        p_cost: 1,
    }
}

fn sample_metadata() -> DeviceGroupMetadata {
    let kdf = test_kdf();
    let salt = [5u8; 16];
    validate_new_credential_with_salt("home", PASSWORD, PASSWORD, kdf, salt)
        .unwrap()
        .metadata(42)
}

fn entry(device: &DeviceIdentity) -> DeviceEntry {
    DeviceEntry {
        device_id: device.device_id_short(),
        public_key: device.public_key().to_bytes(),
        label: String::new(),
        friendly_name: String::new(),
        added_at_ms: 1,
        last_seen_ms: 0,
        direct_addrs: Vec::new(),
    }
}

/// Seed `sync_dir` as the owner of a fresh network: root epoch, key ring,
/// Device Group metadata and the owner's Device List entry.
fn seed_owner_group(
    sync_dir: &Path,
    owner: &DeviceIdentity,
    ns: &NetworkSecret,
) -> DeviceGroupMetadata {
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
    let metadata = validated.metadata(42);
    store.write_device_group(&metadata).unwrap();

    let mut list = DeviceList::new();
    list.add_device(entry(owner));
    store.write_device_list(&list).unwrap();
    ns.save(sync_dir).unwrap();

    metadata
}

#[test]
fn join_adopts_group_metadata() {
    let owner_dir = tempfile::tempdir().unwrap();
    let joiner_dir = tempfile::tempdir().unwrap();
    let ns = NetworkSecret::generate();
    let owner = DeviceIdentity::generate();
    let joiner = DeviceIdentity::generate();

    let metadata = seed_owner_group(owner_dir.path(), &owner, &ns);

    let joiner_store = SyncControlStore::from_sync_dir(joiner_dir.path());
    assert!(
        joiner_store.read_device_group().unwrap().is_none(),
        "the joining Device must start without device_group.json"
    );

    let granted = authorize_member_join(
        owner_dir.path(),
        &owner,
        PASSWORD,
        &entry(&joiner),
        *joiner.x25519_public_key().as_bytes(),
    )
    .unwrap();

    let adopted = adopt_offered_epoch(
        joiner_dir.path(),
        &joiner,
        &ns.to_bytes(),
        granted.chain.manifests.clone(),
        None,
        Some(&metadata),
    )
    .expect("joining Device adopts the owner's group metadata");

    assert_eq!(adopted, metadata);
    assert_eq!(
        joiner_store
            .read_epoch_chain()
            .unwrap()
            .unwrap()
            .active_epoch()
            .unwrap(),
        2
    );
    assert_eq!(
        joiner_store
            .read_content_key_ring()
            .unwrap()
            .unwrap()
            .active_epoch(),
        2
    );
    let loaded = NetworkSecret::load(joiner_dir.path()).unwrap().unwrap();
    assert_eq!(loaded.to_bytes(), ns.to_bytes());
}

#[test]
fn tampered_recovery_key_leaves_no_partial_epoch_state() {
    let owner_dir = tempfile::tempdir().unwrap();
    let joiner_dir = tempfile::tempdir().unwrap();
    let ns = NetworkSecret::generate();
    let owner = DeviceIdentity::generate();
    let joiner = DeviceIdentity::generate();

    let metadata = seed_owner_group(owner_dir.path(), &owner, &ns);
    let granted = authorize_member_join(
        owner_dir.path(),
        &owner,
        PASSWORD,
        &entry(&joiner),
        *joiner.x25519_public_key().as_bytes(),
    )
    .unwrap();

    let mut tampered = metadata.clone();
    tampered.recovery_public_key = [9u8; 32];

    let error = adopt_offered_epoch(
        joiner_dir.path(),
        &joiner,
        &ns.to_bytes(),
        granted.chain.manifests.clone(),
        None,
        Some(&tampered),
    )
    .expect_err("a recovery key that differs from the epoch must be rejected");
    assert!(error.to_string().contains("recovery key"));

    let joiner_store = SyncControlStore::from_sync_dir(joiner_dir.path());
    assert!(
        joiner_store.read_epoch_chain().unwrap().is_none(),
        "metadata rejection must not leave a persisted epoch chain"
    );
    assert!(
        joiner_store.read_content_key_ring().unwrap().is_none(),
        "metadata rejection must not leave a persisted key ring"
    );
    assert!(
        NetworkSecret::load(joiner_dir.path()).unwrap().is_none(),
        "metadata rejection must not persist the network secret"
    );
}

#[test]
fn tampered_kdf_leaves_no_partial_epoch_state() {
    let owner_dir = tempfile::tempdir().unwrap();
    let joiner_dir = tempfile::tempdir().unwrap();
    let ns = NetworkSecret::generate();
    let owner = DeviceIdentity::generate();
    let joiner = DeviceIdentity::generate();

    let metadata = seed_owner_group(owner_dir.path(), &owner, &ns);
    let granted = authorize_member_join(
        owner_dir.path(),
        &owner,
        PASSWORD,
        &entry(&joiner),
        *joiner.x25519_public_key().as_bytes(),
    )
    .unwrap();

    let mut tampered = metadata.clone();
    tampered.kdf.t_cost += 1;

    let error = adopt_offered_epoch(
        joiner_dir.path(),
        &joiner,
        &ns.to_bytes(),
        granted.chain.manifests.clone(),
        None,
        Some(&tampered),
    )
    .expect_err("KDF parameters that differ from the epoch must be rejected");
    assert!(error.to_string().contains("KDF"));

    let joiner_store = SyncControlStore::from_sync_dir(joiner_dir.path());
    assert!(joiner_store.read_epoch_chain().unwrap().is_none());
    assert!(NetworkSecret::load(joiner_dir.path()).unwrap().is_none());
}

#[test]
fn already_member_adoption_validates_against_local_chain() {
    let owner_dir = tempfile::tempdir().unwrap();
    let joiner_dir = tempfile::tempdir().unwrap();
    let ns = NetworkSecret::generate();
    let owner = DeviceIdentity::generate();
    let joiner = DeviceIdentity::generate();

    let metadata = seed_owner_group(owner_dir.path(), &owner, &ns);
    let granted = authorize_member_join(
        owner_dir.path(),
        &owner,
        PASSWORD,
        &entry(&joiner),
        *joiner.x25519_public_key().as_bytes(),
    )
    .unwrap();
    // The Device is already an active member: local chain + ring, but no
    // device_group.json — the state a broken Device is in before re-pairing.
    persist_epoch_state(joiner_dir.path(), &granted).unwrap();

    let joiner_store = SyncControlStore::from_sync_dir(joiner_dir.path());
    assert!(joiner_store.read_device_group().unwrap().is_none());

    let adopted =
        validate_device_group_against_local_chain(joiner_dir.path(), Some(&metadata)).unwrap();
    assert_eq!(adopted, metadata);

    let mut tampered = metadata.clone();
    tampered.short_network_id = "000000".to_string();
    let error = validate_device_group_against_local_chain(joiner_dir.path(), Some(&tampered))
        .expect_err("a short network id that does not match the recovery key must be rejected");
    assert!(error.to_string().contains("short network id"));

    let mut unnamed = metadata.clone();
    unnamed.group_name = "   ".to_string();
    validate_device_group_against_local_chain(joiner_dir.path(), Some(&unnamed))
        .expect_err("a blank group name must be rejected");
}

#[test]
fn existing_matching_metadata_is_kept_and_conflicts_are_rejected() {
    let metadata = sample_metadata();

    assert!(
        should_persist_adopted_device_group(None, &metadata).unwrap(),
        "a Device without device_group.json must write the adopted metadata"
    );
    assert!(
        !should_persist_adopted_device_group(Some(&metadata), &metadata).unwrap(),
        "matching local metadata is kept as-is"
    );

    let mut conflicting = metadata.clone();
    conflicting.recovery_public_key = [7u8; 32];
    let error = should_persist_adopted_device_group(Some(&conflicting), &metadata)
        .expect_err("contradicting local metadata must be rejected");
    assert!(error.to_string().contains("contradicts"));
}

#[test]
fn blank_group_name_is_rejected_against_the_manifest() {
    let metadata = sample_metadata();
    let kdf = test_kdf();
    let owner = DeviceIdentity::generate();
    let mut manifest = NetworkEpochManifest::root(
        EpochMember::from_identity(&owner),
        metadata.recovery_public_key,
        metadata.kdf_salt_hex.clone(),
        kdf,
    );
    manifest
        .sign(
            EpochSigner::Device(owner.device_id_short()),
            &owner.signing_key(),
        )
        .unwrap();

    validate_device_group_metadata(&metadata, &manifest).expect("matching metadata is accepted");

    let mut unnamed = metadata.clone();
    unnamed.group_name = String::new();
    let error = validate_device_group_metadata(&unnamed, &manifest)
        .expect_err("a blank group name must be rejected");
    assert!(error.to_string().contains("group name"));
}
