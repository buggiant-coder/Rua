//! Shared fixture for seeding a real multi-Device sync network on disk.
//!
//! A real network needs more than a `NetworkSecret`: every Device must share
//! the same Device Group credential, the same verified Epoch chain, and a
//! Content Key ring whose active epoch matches that chain. Seeding only one of
//! those is what made older fixtures pass accidentally and then fail once the
//! trust model changed.
#![allow(dead_code)]

use std::path::Path;

use ed25519_dalek::SigningKey;
use rua_sync::control_store::SyncControlStore;
use rua_sync::crypto::ContentKey;
use rua_sync::device_group_credential::{
    validate_new_credential_with_salt, Argon2KdfParams, DeviceGroupMetadata,
};
use rua_sync::device_list::{DeviceEntry, DeviceList};
use rua_sync::identity::{DeviceIdentity, NetworkSecret};
use rua_sync::network_epoch::{
    seal_content_key_for_member, ContentKeyRing, EpochChain, EpochMember, EpochSigner,
    NetworkEpochManifest, ROOT_EPOCH,
};
use rua_sync::SyncError;

/// Fixed password for fixtures that do not care about the credential value.
pub const TEST_PASSWORD: &str = "correct horse battery staple sync network";

pub const TEST_GROUP_NAME: &str = "Test Group";

const ACTIVE_CONTENT_KEY: [u8; 32] = [0x82; 32];

/// The trust artifacts shared by every Device in a seeded network.
pub struct SeededNetwork {
    pub network_secret: NetworkSecret,
    pub device_group: DeviceGroupMetadata,
    pub epoch_chain: EpochChain,
    pub content_key_ring: ContentKeyRing,
    pub device_list: DeviceList,
    /// Device ids in the order they were added (local Device first).
    pub device_ids: Vec<[u8; 8]>,
    pub password: String,
    pub recovery_signing_key: SigningKey,
}

impl SeededNetwork {
    /// Persist this network's artifacts into another Device root.
    pub fn write_to(&self, root: &Path) -> Result<(), SyncError> {
        let sync_dir = root.join("sync");
        std::fs::create_dir_all(&sync_dir)?;
        let store = SyncControlStore::from_sync_dir(&sync_dir);
        store.write_enabled(true)?;
        self.network_secret.save(&sync_dir)?;
        store.write_device_group(&self.device_group)?;
        store.write_epoch_chain(&self.epoch_chain)?;
        store.write_content_key_ring(&self.content_key_ring)?;
        store.write_device_list(&self.device_list)?;
        Ok(())
    }
}

/// Enable sync on a bare root without claiming it is a networked Device.
///
/// Tests that assert "no Device Group yet" still need a Network Secret and the
/// enabled flag; use [`seed_sync_network`] when the root must be part of a real
/// network.
pub fn enable_sync(root: &Path) -> NetworkSecret {
    let sync_dir = root.join("sync");
    std::fs::create_dir_all(&sync_dir).expect("sync dir");
    let store = SyncControlStore::from_sync_dir(&sync_dir);
    store.write_enabled(true).expect("enable sync");
    match NetworkSecret::load(&sync_dir).expect("load network secret") {
        Some(secret) => secret,
        None => {
            let secret = NetworkSecret::generate();
            secret.save(&sync_dir).expect("save network secret");
            secret
        }
    }
}

/// Seed one real N-Device network across `roots`.
///
/// A fresh Device identity is generated (or loaded) per root. Every root gets
/// the same Network Secret, Device Group, Epoch chain, Content Key ring, and
/// Device List, so two states built from these roots can actually talk.
pub fn seed_sync_network(roots: &[&Path], password: &str) -> SeededNetwork {
    assert!(!roots.is_empty(), "a sync network needs at least one root");
    let network_secret = NetworkSecret::generate();
    let devices = roots
        .iter()
        .map(|root| DeviceIdentity::generate_or_load(root).expect("local Device identity"))
        .collect::<Vec<_>>();
    let local = &devices[0];

    let mut members = Vec::with_capacity(devices.len());
    let mut device_list = DeviceList::new();
    let mut device_ids = Vec::with_capacity(devices.len());
    for (index, device) in devices.iter().enumerate() {
        members.push(EpochMember::from_identity(device));
        device_list.add_device(device_entry(device, &format!("device-{index}")));
        device_ids.push(device.device_id_short());
    }

    let seeded = build_network(
        network_secret,
        local,
        members,
        device_list,
        device_ids,
        password,
    );
    for root in roots {
        seeded.write_to(root).expect("seed sync network root");
    }
    seeded
}

/// Seed one real network into `root` plus explicit peer identities.
///
/// This is the shape used by contract fixtures: the local identity belongs to
/// the root being seeded, while peers are identities owned by the test.
pub fn seed_sync_network_with_peers(
    root: &Path,
    peers: &[DeviceIdentity],
    password: &str,
) -> SeededNetwork {
    let network_secret = enable_sync(root);
    let local = DeviceIdentity::generate_or_load(root).expect("local Device identity");

    let mut members = vec![EpochMember::from_identity(&local)];
    let mut device_list = DeviceList::new();
    let mut device_ids = vec![local.device_id_short()];
    device_list.add_device(device_entry(&local, "local"));
    for (index, peer) in peers.iter().enumerate() {
        members.push(EpochMember::from_identity(peer));
        device_list.add_device(device_entry(peer, &format!("peer-{index}")));
        device_ids.push(peer.device_id_short());
    }

    let seeded = build_network(
        network_secret,
        &local,
        members,
        device_list,
        device_ids,
        password,
    );
    seeded.write_to(root).expect("seed sync network root");
    seeded
}

/// Seed one real network whose peer rows already exist in the Device List.
///
/// Device List rows may be synthetic test entries with no matching
/// `DeviceIdentity`; the epoch member X25519 key is derived from the row, as
/// the previous per-file fixtures did.
pub fn seed_sync_network_from_device_list(
    root: &Path,
    local_device: &DeviceIdentity,
    password: &str,
) -> SeededNetwork {
    let network_secret = enable_sync(root);
    let store = SyncControlStore::from_sync_dir(root.join("sync"));
    let mut device_list = store.read_device_list().expect("read seeded Device List");
    let local_id = local_device.device_id_short();

    let mut members = vec![EpochMember::from_identity(local_device)];
    let mut device_ids = vec![local_id];
    for entry in &device_list.devices {
        if entry.device_id == local_id {
            continue;
        }
        members.push(epoch_member_for_entry(entry));
        device_ids.push(entry.device_id);
    }
    if !device_list.contains_device(&local_id) {
        device_list.add_device(device_entry(local_device, "local"));
    }

    let seeded = build_network(
        network_secret,
        local_device,
        members,
        device_list,
        device_ids,
        password,
    );
    seeded.write_to(root).expect("seed sync network root");
    seeded
}

/// Seed a credentialed group by running the production pairing join path once
/// per peer, preserving one epoch per peer.
///
/// Most fixtures only need the single epoch-2 rotation from
/// [`seed_sync_network`]. This variant exists for tests that assert the exact
/// epoch count produced by incremental pairing.
pub fn seed_sync_network_with_pairing(
    root: &Path,
    local_device: &DeviceIdentity,
    peers: &[&DeviceIdentity],
    password: &str,
) -> SeededNetwork {
    let network_secret = enable_sync(root);
    let sync_dir = root.join("sync");

    let mut device_list = DeviceList::new();
    let mut device_ids = vec![local_device.device_id_short()];
    device_list.add_device(device_entry(local_device, "local"));
    for (index, peer) in peers.iter().enumerate() {
        device_list.add_device(device_entry(peer, &format!("peer-{index}")));
        device_ids.push(peer.device_id_short());
    }

    let mut seeded = build_network(
        network_secret,
        local_device,
        vec![EpochMember::from_identity(local_device)],
        device_list,
        device_ids,
        password,
    );
    seeded.write_to(root).expect("seed sync network root");

    for peer in peers {
        let epoch_state = rua_sync::pairing_orchestrator::authorize_member_join(
            &sync_dir,
            local_device,
            password,
            &device_entry(peer, "peer"),
            *peer.x25519_public_key().as_bytes(),
        )
        .expect("peer joins through a sealed grant");
        rua_sync::pairing_orchestrator::persist_epoch_state(&sync_dir, &epoch_state)
            .expect("persist joined epoch");
    }

    let store = SyncControlStore::from_sync_dir(&sync_dir);
    seeded.epoch_chain = store
        .read_epoch_chain()
        .expect("read epoch chain")
        .expect("epoch chain");
    seeded.content_key_ring = store
        .read_content_key_ring()
        .expect("read Content Key ring")
        .expect("Content Key ring");
    seeded
}

/// Copy the trust artifacts needed by a peer that is bound with an explicit
/// namespace secret and Device identity, without creating a resident root.
pub fn share_network_state_with_peer(
    from_root: &Path,
    to_sync_dir: &Path,
    local_device: &DeviceIdentity,
    device_list: &DeviceList,
) {
    let from_sync_dir = from_root.join("sync");
    std::fs::create_dir_all(to_sync_dir).expect("share sync dir");
    let from_store = SyncControlStore::from_sync_dir(&from_sync_dir);
    let to_store = SyncControlStore::from_sync_dir(to_sync_dir);
    to_store
        .write_content_key_ring(
            &from_store
                .ensure_content_key_ring()
                .expect("source Content Key ring"),
        )
        .expect("share Content Key ring");
    to_store
        .write_epoch_chain(
            &from_store
                .read_epoch_chain()
                .expect("read source epoch chain")
                .expect("source epoch chain"),
        )
        .expect("share epoch chain");
    if let Some(group) = from_store.read_device_group().expect("read source group") {
        to_store
            .write_device_group(&group)
            .expect("share Device Group");
    }
    to_store
        .write_device_list(device_list)
        .expect("share Device List");
    std::fs::write(
        to_sync_dir.join("device_identity.json"),
        serde_json::to_vec_pretty(local_device).expect("serialize local identity"),
    )
    .expect("write local identity");
}

/// Copy the trust artifacts of an existing network into another Device root.
///
/// The copy keeps the source chain and ring verbatim, so tests can model a
/// peer that has not yet observed a later rotation. The local Device List holds
/// only the copying Device, matching a freshly joined peer's projection.
pub fn copy_network_state(from_root: &Path, to_root: &Path, local_device: &DeviceIdentity) {
    let mut device_list = DeviceList::new();
    device_list.add_device(device_entry(local_device, "local"));
    copy_network_state_with_list(from_root, to_root, local_device, &device_list);
}

/// Same as [`copy_network_state`], but lets the caller choose the copied
/// Device List (for a peer that must keep addressing the rest of the network).
pub fn copy_network_state_with_list(
    from_root: &Path,
    to_root: &Path,
    local_device: &DeviceIdentity,
    device_list: &DeviceList,
) {
    let from_sync_dir = from_root.join("sync");
    let to_sync_dir = to_root.join("sync");
    std::fs::create_dir_all(&to_sync_dir).expect("copy sync dir");

    let network_secret = NetworkSecret::load(&from_sync_dir)
        .expect("load source network secret")
        .expect("source network secret");
    let from_store = SyncControlStore::from_sync_dir(&from_sync_dir);
    let device_group = from_store
        .read_device_group()
        .expect("read source Device Group")
        .expect("source Device Group");
    let epoch_chain = from_store
        .read_epoch_chain()
        .expect("read source epoch chain")
        .expect("source epoch chain");
    let content_key_ring = from_store
        .read_content_key_ring()
        .expect("read source Content Key ring")
        .expect("source Content Key ring");

    let store = SyncControlStore::from_sync_dir(&to_sync_dir);
    store.write_enabled(true).expect("enable copied sync");
    network_secret
        .save(&to_sync_dir)
        .expect("save copied network secret");
    store
        .write_device_group(&device_group)
        .expect("write copied Device Group");
    store
        .write_epoch_chain(&epoch_chain)
        .expect("write copied epoch chain");
    store
        .write_content_key_ring(&content_key_ring)
        .expect("write copied Content Key ring");
    store
        .write_device_list(device_list)
        .expect("write copied Device List");
    std::fs::write(
        to_root.join("device_identity.json"),
        serde_json::to_vec_pretty(local_device).expect("serialize local identity"),
    )
    .expect("write local identity");
}

fn build_network(
    network_secret: NetworkSecret,
    local_device: &DeviceIdentity,
    members: Vec<EpochMember>,
    device_list: DeviceList,
    device_ids: Vec<[u8; 8]>,
    password: &str,
) -> SeededNetwork {
    assert!(!members.is_empty(), "a network epoch needs members");
    let local_id = local_device.device_id_short();
    let kdf = cheap_kdf();
    let salt = salt_for(&network_secret);
    let validated =
        validate_new_credential_with_salt(TEST_GROUP_NAME, password, password, kdf, salt)
            .expect("valid test credential");

    let mut root = NetworkEpochManifest::root(
        EpochMember::from_identity(local_device),
        validated.recovery_public_key(),
        hex::encode(salt),
        kdf,
    );
    root.sign(EpochSigner::Device(local_id), &local_device.signing_key())
        .expect("sign root epoch");
    root.sign(EpochSigner::Recovery, &validated.recovery_signing_key)
        .expect("sign root recovery");
    let mut chain = EpochChain::new(root);
    let mut ring = ContentKeyRing::single(ROOT_EPOCH, ContentKey::from_bytes(ACTIVE_CONTENT_KEY));

    if members.len() > 1 {
        let mut next = chain
            .active()
            .expect("root epoch")
            .next(members)
            .expect("epoch 2 with every Device");
        let key = ContentKey::from_bytes(ACTIVE_CONTENT_KEY);
        let grants = next
            .members
            .iter()
            .map(|member| {
                seal_content_key_for_member(&key, next.epoch, member, &local_device.x25519_secret())
                    .expect("seal Content Key grant")
            })
            .collect();
        next = next.with_grants(grants);
        next.sign(EpochSigner::Device(local_id), &local_device.signing_key())
            .expect("sign epoch 2");
        next.sign(EpochSigner::Recovery, &validated.recovery_signing_key)
            .expect("sign epoch 2 recovery");
        let epoch = next.epoch;
        chain.push(next).expect("append epoch 2");
        ring.advance(epoch, key).expect("advance Content Key ring");
    }

    chain.verify().expect("seeded epoch chain verifies");

    SeededNetwork {
        network_secret,
        device_group: validated.metadata(1),
        epoch_chain: chain,
        content_key_ring: ring,
        device_list,
        device_ids,
        password: password.to_string(),
        recovery_signing_key: validated.recovery_signing_key,
    }
}

fn device_entry(device: &DeviceIdentity, friendly_name: &str) -> DeviceEntry {
    DeviceEntry {
        device_id: device.device_id_short(),
        public_key: *device.public_key().as_bytes(),
        label: "test".to_string(),
        friendly_name: friendly_name.to_string(),
        added_at_ms: 1_000,
        last_seen_ms: 1_000,
        direct_addrs: Vec::new(),
    }
}

/// The epoch only needs a non-empty X25519 key for synthetic Device List rows;
/// tests that use these rows never open their sealed grant.
fn epoch_member_for_entry(entry: &DeviceEntry) -> EpochMember {
    let mut x25519 = [0u8; 32];
    x25519[..8].copy_from_slice(&entry.device_id);
    x25519[8..].copy_from_slice(&entry.public_key[..24]);
    if x25519 == [0u8; 32] {
        x25519 = [1u8; 32];
    }
    EpochMember::new(entry.device_id, entry.public_key, x25519)
}

fn salt_for(network_secret: &NetworkSecret) -> [u8; 16] {
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&network_secret.to_bytes()[..16]);
    salt
}

fn cheap_kdf() -> Argon2KdfParams {
    Argon2KdfParams {
        m_cost_kib: 8,
        t_cost: 1,
        p_cost: 1,
    }
}
