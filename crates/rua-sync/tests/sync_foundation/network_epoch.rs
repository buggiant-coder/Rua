use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;
use rua_sync::crypto::{ContentKey, SyncKey};
use rua_sync::device_group_credential::Argon2KdfParams;
use rua_sync::identity::DeviceIdentity;
use rua_sync::network_epoch::{
    adopt_epoch_state, epoch_manifest_key, is_epoch_manifest_entry_key, rotate_content_key,
    seal_content_key_for_member, verify_chain, ContentKeyRing, EpochAdoption, EpochChain,
    EpochError, EpochMember, EpochSigner, NetworkEpochManifest,
};

fn kdf() -> Argon2KdfParams {
    Argon2KdfParams {
        m_cost_kib: 8 * 1024,
        t_cost: 1,
        p_cost: 1,
    }
}

fn recovery_key() -> SigningKey {
    SigningKey::from_bytes(&[9u8; 32])
}

fn member(identity: &DeviceIdentity) -> EpochMember {
    EpochMember::from_identity(identity)
}

fn signed_root(device: &DeviceIdentity, recovery: &SigningKey) -> NetworkEpochManifest {
    let mut manifest = NetworkEpochManifest::root(
        member(device),
        *recovery.verifying_key().as_bytes(),
        hex::encode([5u8; 16]),
        kdf(),
    );
    manifest
        .sign(
            EpochSigner::Device(device.device_id_short()),
            &device.signing_key(),
        )
        .unwrap();
    manifest.sign(EpochSigner::Recovery, recovery).unwrap();
    manifest
}

fn signed_next(
    parent: &NetworkEpochManifest,
    members: Vec<EpochMember>,
    signer: &DeviceIdentity,
    recovery: &SigningKey,
) -> NetworkEpochManifest {
    let mut manifest = parent.next(members).unwrap();
    manifest
        .sign(
            EpochSigner::Device(signer.device_id_short()),
            &signer.signing_key(),
        )
        .unwrap();
    manifest.sign(EpochSigner::Recovery, recovery).unwrap();
    manifest
}

#[test]
fn valid_chain_verifies_from_root() {
    let device = DeviceIdentity::generate();
    let recovery = recovery_key();
    let root = signed_root(&device, &recovery);
    let second = signed_next(&root, vec![member(&device)], &device, &recovery);
    let chain = vec![root, second];

    verify_chain(&chain).unwrap();
    let wrapper = EpochChain { manifests: chain };
    wrapper.verify().unwrap();
    assert_eq!(wrapper.active_epoch().unwrap(), 2);
}

#[test]
fn tampered_manifest_is_rejected() {
    let device = DeviceIdentity::generate();
    let recovery = recovery_key();
    let mut root = signed_root(&device, &recovery);
    // Change a signed field after signing.
    root.kdf_salt_hex = hex::encode([6u8; 16]);

    assert!(verify_chain(&[root]).is_err());
}

#[test]
fn missing_middle_epoch_is_rejected() {
    let device = DeviceIdentity::generate();
    let recovery = recovery_key();
    let root = signed_root(&device, &recovery);
    let second = signed_next(&root, vec![member(&device)], &device, &recovery);
    let third = signed_next(&second, vec![member(&device)], &device, &recovery);

    let err = verify_chain(&[root, third]).unwrap_err();
    assert!(matches!(
        err,
        EpochError::NonSequentialEpoch {
            expected: 2,
            found: 3
        }
    ));
}

#[test]
fn non_increasing_epoch_is_rejected() {
    let device = DeviceIdentity::generate();
    let recovery = recovery_key();
    let root = signed_root(&device, &recovery);
    let mut duplicate = root.clone();
    duplicate.epoch = 1;

    let err = verify_chain(&[root, duplicate]).unwrap_err();
    assert!(matches!(
        err,
        EpochError::NonSequentialEpoch {
            expected: 2,
            found: 1
        }
    ));
}

#[test]
fn parent_hash_mismatch_is_rejected_even_with_valid_signatures() {
    let device = DeviceIdentity::generate();
    let recovery = recovery_key();
    let root = signed_root(&device, &recovery);
    let mut second = signed_next(&root, vec![member(&device)], &device, &recovery);
    second.parent_hash = Some([0u8; 32]);
    // Re-sign after the mutation so the parent check, not the signature check,
    // is what rejects this chain.
    second.signatures.clear();
    second
        .sign(
            EpochSigner::Device(device.device_id_short()),
            &device.signing_key(),
        )
        .unwrap();
    second.sign(EpochSigner::Recovery, &recovery).unwrap();

    let err = verify_chain(&[root, second]).unwrap_err();
    assert!(matches!(err, EpochError::ParentHashMismatch { epoch: 2 }));
}

#[test]
fn recovery_signature_is_required() {
    let device = DeviceIdentity::generate();
    let recovery = recovery_key();
    let mut root = NetworkEpochManifest::root(
        member(&device),
        *recovery.verifying_key().as_bytes(),
        hex::encode([5u8; 16]),
        kdf(),
    );
    root.sign(
        EpochSigner::Device(device.device_id_short()),
        &device.signing_key(),
    )
    .unwrap();

    let err = verify_chain(&[root]).unwrap_err();
    assert!(matches!(err, EpochError::MissingRecoverySignature));
}

#[test]
fn device_signer_must_belong_to_the_parent_epoch() {
    let creator = DeviceIdentity::generate();
    let intruder = DeviceIdentity::generate();
    let recovery = recovery_key();
    let root = signed_root(&creator, &recovery);
    // Epoch 2 adds the intruder and is signed by it, but the intruder was not a
    // member at epoch 1.
    let second = signed_next(
        &root,
        vec![member(&creator), member(&intruder)],
        &intruder,
        &recovery,
    );

    let err = verify_chain(&[root, second]).unwrap_err();
    assert!(matches!(
        err,
        EpochError::DeviceSignerNotParentMember { epoch: 2 }
    ));
}

#[test]
fn wrong_recovery_key_does_not_verify_epoch_one() {
    let device = DeviceIdentity::generate();
    let recovery = recovery_key();
    let wrong_recovery = SigningKey::from_bytes(&[10u8; 32]);
    let mut root = NetworkEpochManifest::root(
        member(&device),
        *recovery.verifying_key().as_bytes(),
        hex::encode([5u8; 16]),
        kdf(),
    );
    root.sign(
        EpochSigner::Device(device.device_id_short()),
        &device.signing_key(),
    )
    .unwrap();
    // Signer key mismatch is rejected at signing time.
    assert!(root.sign(EpochSigner::Recovery, &wrong_recovery).is_err());
}

#[test]
fn content_key_ring_keeps_retired_epochs_readable() {
    let first = ContentKey::from_bytes([1u8; 32]);
    let second = ContentKey::from_bytes([2u8; 32]);
    let mut ring = ContentKeyRing::single(1, first.clone());
    assert_eq!(
        ring.active_sync_key().unwrap().as_bytes(),
        SyncKey::from_content_key(&first).as_bytes()
    );

    ring.advance(2, second.clone()).unwrap();
    assert_eq!(ring.active_epoch(), 2);
    assert_eq!(ring.key_for_epoch(1), Some(&first));
    assert_eq!(ring.active_content_key(), Some(&second));
    assert_eq!(ring.retired_epochs().collect::<Vec<_>>(), vec![1]);

    assert!(ring.advance(4, ContentKey::from_bytes([4u8; 32])).is_err());
}

#[test]
fn content_key_ring_round_trips_through_json() {
    let mut keys = BTreeMap::new();
    keys.insert(1, ContentKey::from_bytes([1u8; 32]));
    keys.insert(2, ContentKey::from_bytes([2u8; 32]));
    let ring = ContentKeyRing::from_parts(2, keys);
    let json = serde_json::to_string(&ring).unwrap();
    let decoded: ContentKeyRing = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, ring);
}

#[test]
fn sealed_content_key_grant_opens_only_for_the_target_device() {
    let sender = DeviceIdentity::generate();
    let recipient = DeviceIdentity::generate();
    let other = DeviceIdentity::generate();
    let recipient_member = member(&recipient);
    let key = ContentKey::from_bytes([11u8; 32]);

    let grant = seal_content_key_for_member(&key, 2, &recipient_member, &sender.x25519_secret())
        .expect("seal grant");

    assert_eq!(
        grant
            .open(recipient.device_id_short(), &recipient.x25519_secret())
            .expect("recipient opens grant"),
        key
    );

    // A different X25519 secret cannot derive the same shared secret.
    assert!(grant
        .open(recipient.device_id_short(), &other.x25519_secret())
        .is_err());

    // A grant addressed to another Device id is rejected before decryption.
    assert!(grant
        .open(other.device_id_short(), &recipient.x25519_secret())
        .is_err());

    let mut tampered = grant.clone();
    tampered.ciphertext[0] ^= 0xff;
    assert!(tampered
        .open(recipient.device_id_short(), &recipient.x25519_secret())
        .is_err());
}

#[test]
fn epoch_manifest_location_is_namespace_derived_and_epoch_scoped() {
    let namespace = [7u8; 32];
    let epoch_one = epoch_manifest_key(&namespace, 1);
    let epoch_two = epoch_manifest_key(&namespace, 2);

    assert_eq!(epoch_one, epoch_manifest_key(&namespace, 1));
    assert_ne!(epoch_one, epoch_two);
    assert_ne!(
        epoch_two,
        epoch_manifest_key(&[8u8; 32], 2),
        "locations must differ by namespace"
    );
    assert!(is_epoch_manifest_entry_key(&epoch_one));
    assert!(!is_epoch_manifest_entry_key(b"ordinary-replica-key"));
}

#[test]
fn adopted_chain_must_start_at_root_and_be_contiguous() {
    let device = DeviceIdentity::generate();
    let recovery = recovery_key();
    let root = signed_root(&device, &recovery);
    let second = signed_next(&root, vec![member(&device)], &device, &recovery);
    let third = signed_next(&second, vec![member(&device)], &device, &recovery);

    assert!(EpochChain::adopt_verified(vec![root.clone(), second.clone()]).is_ok());
    assert!(
        EpochChain::adopt_verified(vec![second.clone()]).is_err(),
        "a chain that does not include epoch 1 must be rejected"
    );
    assert!(
        EpochChain::adopt_verified(vec![root, third]).is_err(),
        "a skipped epoch must be rejected"
    );
}

#[test]
fn sealed_grants_are_covered_by_the_manifest_signature() {
    let device = DeviceIdentity::generate();
    let recipient = DeviceIdentity::generate();
    let recovery = recovery_key();
    let mut root = signed_root(&device, &recovery);
    let grant = seal_content_key_for_member(
        &ContentKey::from_bytes([3u8; 32]),
        1,
        &member(&recipient),
        &device.x25519_secret(),
    )
    .unwrap();
    root.grants.push(grant);

    let err = root.verify_signatures().unwrap_err();
    assert!(matches!(
        err,
        EpochError::MissingRecoverySignature | EpochError::MissingDeviceSignature
    ));
}

#[test]
fn manifest_with_sealed_grants_round_trips_through_json() {
    let device = DeviceIdentity::generate();
    let recipient = DeviceIdentity::generate();
    let recovery = recovery_key();
    let mut manifest = signed_root(&device, &recovery);
    let grant = seal_content_key_for_member(
        &ContentKey::from_bytes([4u8; 32]),
        1,
        &member(&recipient),
        &device.x25519_secret(),
    )
    .unwrap();
    manifest.grants.push(grant.clone());

    let json = serde_json::to_string(&manifest).unwrap();
    let decoded: NetworkEpochManifest = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, manifest);
    assert_eq!(decoded.grants, vec![grant]);
}

fn chain_with_two_devices(
    local: &DeviceIdentity,
    peer: &DeviceIdentity,
    recovery: &SigningKey,
) -> (EpochChain, ContentKeyRing) {
    let root = signed_root(local, recovery);
    let mut second = second_epoch_with_grants(&root, vec![member(local), member(peer)], local);
    second
        .sign(
            EpochSigner::Device(local.device_id_short()),
            &local.signing_key(),
        )
        .unwrap();
    second.sign(EpochSigner::Recovery, recovery).unwrap();
    let mut chain = EpochChain::new(root);
    chain.push(second).unwrap();

    let mut ring = ContentKeyRing::generate_root();
    ring.advance(2, ContentKey::from_bytes([21u8; 32])).unwrap();
    (chain, ring)
}

fn second_epoch_with_grants(
    parent: &NetworkEpochManifest,
    members: Vec<EpochMember>,
    sealer: &DeviceIdentity,
) -> NetworkEpochManifest {
    let mut manifest = parent.next(members).unwrap();
    let key = ContentKey::from_bytes([21u8; 32]);
    let grants = manifest
        .members
        .clone()
        .iter()
        .map(|member| {
            seal_content_key_for_member(&key, manifest.epoch, member, &sealer.x25519_secret())
                .unwrap()
        })
        .collect();
    manifest.grants = grants;
    manifest
}

#[test]
fn rotation_removes_member_keeps_retired_key_and_seals_only_remaining_members() {
    let local = DeviceIdentity::generate();
    let peer = DeviceIdentity::generate();
    let recovery = recovery_key();
    let (chain, ring) = chain_with_two_devices(&local, &peer, &recovery);
    let retired_key = ring.key_for_epoch(2).cloned().expect("epoch 2 key");

    let rotated = rotate_content_key(&chain, &ring, &local, &recovery, vec![member(&local)])
        .expect("rotate epoch");

    assert_eq!(rotated.active_epoch(), 3);
    let manifest = rotated.active_manifest().expect("active manifest");
    assert_eq!(manifest.epoch, 3);
    assert_eq!(manifest.members, vec![member(&local)]);
    assert!(manifest.grant_for(&peer.device_id_short()).is_none());
    assert!(manifest.grant_for(&local.device_id_short()).is_some());

    // The retired epoch's Content Key stays readable.
    assert_eq!(rotated.ring.key_for_epoch(2), Some(&retired_key));
    assert_eq!(
        rotated.ring.retired_epochs().collect::<Vec<_>>(),
        vec![1, 2]
    );
    let active_key = rotated
        .ring
        .active_content_key()
        .cloned()
        .expect("active key");
    assert_ne!(active_key, retired_key);

    // The remaining member can open its grant; the removed member has none.
    let grant = manifest
        .grant_for(&local.device_id_short())
        .expect("local grant");
    assert_eq!(
        grant
            .open(local.device_id_short(), &local.x25519_secret())
            .expect("open rotated grant"),
        active_key
    );
    verify_chain(&rotated.chain.manifests).expect("rotated chain verifies from root");
}

#[test]
fn rotation_refuses_to_drop_the_local_device() {
    let local = DeviceIdentity::generate();
    let peer = DeviceIdentity::generate();
    let recovery = recovery_key();
    let (chain, ring) = chain_with_two_devices(&local, &peer, &recovery);

    let err = rotate_content_key(&chain, &ring, &local, &recovery, vec![member(&peer)])
        .expect_err("local Device must stay a member");
    assert!(matches!(err, EpochError::LocalDeviceRemoved(id) if id == local.device_id_short()));
}

#[test]
fn removed_device_detects_it_is_not_a_member_when_adopting() {
    let local = DeviceIdentity::generate();
    let peer = DeviceIdentity::generate();
    let recovery = recovery_key();
    let (chain, ring) = chain_with_two_devices(&local, &peer, &recovery);
    let removed_chain = chain.clone();
    let removed_ring = ring.clone();

    let rotated = rotate_content_key(&chain, &ring, &local, &recovery, vec![member(&local)])
        .expect("rotate epoch");

    // The removed peer never sees a grant for itself.
    let adoption = adopt_epoch_state(
        &peer,
        rotated.chain.manifests.clone(),
        Some(&removed_chain),
        Some(&removed_ring),
    )
    .expect("adopt");
    assert_eq!(adoption, EpochAdoption::LocalRemoved { active_epoch: 3 });

    // A remaining member adopts the chain and never loses its retired keys.
    let local_adoption = adopt_epoch_state(
        &local,
        rotated.chain.manifests.clone(),
        Some(&chain),
        Some(&ring),
    )
    .expect("adopt");
    let EpochAdoption::Adopted {
        ring: adopted_ring, ..
    } = local_adoption
    else {
        panic!("remaining member must adopt the rotated epoch");
    };
    assert_eq!(adopted_ring.active_epoch(), 3);
    assert_eq!(adopted_ring.key_for_epoch(2), Some(&retired_key_of(&ring)));
}

fn retired_key_of(ring: &ContentKeyRing) -> ContentKey {
    ring.key_for_epoch(2).cloned().expect("epoch 2 key")
}

#[test]
fn adoption_verifies_the_chain_from_epoch_one() {
    let local = DeviceIdentity::generate();
    let peer = DeviceIdentity::generate();
    let recovery = recovery_key();
    let (chain, ring) = chain_with_two_devices(&local, &peer, &recovery);
    let rotated = rotate_content_key(&chain, &ring, &local, &recovery, vec![member(&local)])
        .expect("rotate epoch");

    // Offering only the newest manifest is not a verifiable chain.
    let err = adopt_epoch_state(
        &local,
        vec![rotated.active_manifest().expect("manifest").clone()],
        Some(&chain),
        Some(&ring),
    )
    .expect_err("a chain must start at epoch 1");
    assert!(matches!(
        err,
        EpochError::NonSequentialEpoch {
            expected: 1,
            found: 3
        }
    ));
}

#[test]
fn device_list_rows_are_pruned_to_the_epoch_members() {
    use rua_sync::device_list::{retain_epoch_members, DeviceEntry, DeviceList};

    let entry = |id: u8| DeviceEntry {
        device_id: [id; 8],
        public_key: [id; 32],
        label: String::new(),
        friendly_name: String::new(),
        added_at_ms: 1,
        last_seen_ms: 0,
        direct_addrs: Vec::new(),
    };
    let mut list = DeviceList {
        devices: vec![entry(1), entry(2), entry(3)],
        ..Default::default()
    };

    let removed = retain_epoch_members(&mut list, [1; 8], &[[1; 8], [2; 8]]);
    assert_eq!(removed, 1);
    assert_eq!(
        list.devices
            .iter()
            .map(|d| d.device_id[0])
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
}

fn credentialed_chain(
    local: &DeviceIdentity,
    peer: &DeviceIdentity,
    password: &str,
) -> (
    EpochChain,
    ContentKeyRing,
    rua_sync::device_group_credential::DeviceGroupMetadata,
) {
    use rua_sync::device_group_credential::validate_new_credential_with_salt;

    let validated =
        validate_new_credential_with_salt("Test Group", password, password, kdf(), [7u8; 16])
            .expect("valid credential");
    let mut root = NetworkEpochManifest::root(
        member(local),
        validated.recovery_public_key(),
        hex::encode(validated.salt),
        validated.kdf,
    );
    root.sign(
        EpochSigner::Device(local.device_id_short()),
        &local.signing_key(),
    )
    .unwrap();
    root.sign(EpochSigner::Recovery, &validated.recovery_signing_key)
        .unwrap();

    let mut second = second_epoch_with_grants(&root, vec![member(local), member(peer)], local);
    second
        .sign(
            EpochSigner::Device(local.device_id_short()),
            &local.signing_key(),
        )
        .unwrap();
    second
        .sign(EpochSigner::Recovery, &validated.recovery_signing_key)
        .unwrap();

    let mut chain = EpochChain::new(root);
    chain.push(second).unwrap();
    let mut ring = ContentKeyRing::generate_root();
    ring.advance(2, ContentKey::from_bytes([21u8; 32])).unwrap();
    (chain, ring, validated.metadata(1))
}

#[test]
fn leaving_device_appends_an_epoch_it_is_not_a_member_of() {
    use rua_sync::network_reset::plan_leave_group;

    let local = DeviceIdentity::generate();
    let peer = DeviceIdentity::generate();
    let password = "correct horse battery staple";
    let (chain, ring, group) = credentialed_chain(&local, &peer, password);

    let leaving = plan_leave_group(&chain, &ring, &local, &group, password).expect("leave group");

    assert_eq!(leaving.active_epoch(), 3);
    let manifest = leaving.active_manifest().expect("active manifest");
    assert_eq!(manifest.members, vec![member(&peer)]);
    assert!(
        manifest.grant_for(&local.device_id_short()).is_none(),
        "the leaving Device must receive no grant"
    );
    let grant = manifest
        .grant_for(&peer.device_id_short())
        .expect("remaining member grant");
    let remaining_key = grant
        .open(peer.device_id_short(), &peer.x25519_secret())
        .expect("remaining member opens the new Content Key");

    verify_chain(&leaving.chain.manifests).expect("leave chain verifies from root");

    // The leaving Device has no new key: its local ring is untouched.
    assert_eq!(ring.active_epoch(), 2);
    assert!(
        ring.key_for_epoch(3).is_none(),
        "leaving Device must not retain the new Content Key"
    );

    // Remaining members adopt the new epoch and receive the key.
    let adoption = adopt_epoch_state(
        &peer,
        leaving.chain.manifests.clone(),
        Some(&chain),
        Some(&ring),
    )
    .expect("remaining member adopts");
    match adoption {
        EpochAdoption::Adopted { ring, .. } => {
            assert_eq!(ring.active_content_key(), Some(&remaining_key));
        }
        other => panic!("expected Adopted, got {other:?}"),
    }
}

#[test]
fn leaving_requires_the_device_group_password() {
    use rua_sync::network_reset::{plan_leave_group, LeaveError};

    let local = DeviceIdentity::generate();
    let peer = DeviceIdentity::generate();
    let password = "correct horse battery staple";
    let (chain, ring, group) = credentialed_chain(&local, &peer, password);

    let err = plan_leave_group(&chain, &ring, &local, &group, "definitely not the password")
        .expect_err("wrong password must not rotate");
    assert!(matches!(err, LeaveError::WrongPassword));
    assert_eq!(chain.active_epoch().unwrap(), 2);
}

#[test]
fn leaving_a_single_member_group_is_refused() {
    use rua_sync::network_reset::{plan_leave_group, LeaveError};

    let local = DeviceIdentity::generate();
    let password = "correct horse battery staple";
    use rua_sync::device_group_credential::validate_new_credential_with_salt;

    let validated =
        validate_new_credential_with_salt("Test Group", password, password, kdf(), [7u8; 16])
            .expect("valid credential");
    let group = validated.metadata(1);
    let mut root = NetworkEpochManifest::root(
        member(&local),
        validated.recovery_public_key(),
        hex::encode(validated.salt),
        validated.kdf,
    );
    root.sign(
        EpochSigner::Device(local.device_id_short()),
        &local.signing_key(),
    )
    .unwrap();
    root.sign(EpochSigner::Recovery, &validated.recovery_signing_key)
        .unwrap();
    let chain = EpochChain::new(root);
    let ring = ContentKeyRing::generate_root();

    let err = plan_leave_group(&chain, &ring, &local, &group, password)
        .expect_err("cannot leave a one-member group");
    assert!(matches!(err, LeaveError::LastMember));
}

#[test]
fn reset_builds_a_new_root_the_old_password_cannot_sign() {
    use rua_sync::device_group_credential::{
        derive_recovery_signing_key, validate_new_credential_with_salt,
    };
    use rua_sync::network_epoch::ROOT_EPOCH;
    use rua_sync::network_reset::prepare_device_group_reset;

    let local = DeviceIdentity::generate();
    let old_password = "correct horse battery staple";
    let old = validate_new_credential_with_salt(
        "Old Group",
        old_password,
        old_password,
        kdf(),
        [8u8; 16],
    )
    .unwrap();

    let new_password = "a brand new group passphrase with several words";
    let reset =
        prepare_device_group_reset(&local, "New Group", new_password, new_password, kdf(), 42)
            .expect("prepare reset");

    assert_eq!(reset.active_epoch(), ROOT_EPOCH);
    assert_eq!(reset.chain.active_epoch().unwrap(), ROOT_EPOCH);
    reset
        .chain
        .verify()
        .expect("reset chain verifies from root");
    assert!(reset.ring.key_for_epoch(ROOT_EPOCH).is_some());
    assert_eq!(reset.ring.active_epoch(), ROOT_EPOCH);
    assert_eq!(reset.device_group.group_name, "New Group");
    assert_eq!(reset.device_group.created_at_ms, 42);
    assert_ne!(
        reset.device_group.recovery_public_key,
        old.recovery_public_key()
    );
    assert_ne!(reset.short_network_id(), old.short_network_id());

    // The old password derives the old Recovery key, which cannot sign the new
    // root: verification rejects any signature made with it.
    let old_recovery = derive_recovery_signing_key(old_password, &old.salt, &old.kdf).unwrap();
    let mut forged_root = reset.chain.active().unwrap().clone();
    assert!(forged_root
        .sign(EpochSigner::Recovery, &old_recovery)
        .is_err());
}

#[test]
fn reset_requires_a_confirmed_strong_password() {
    use rua_sync::network_reset::{prepare_device_group_reset, ResetError};

    let local = DeviceIdentity::generate();
    let err = prepare_device_group_reset(
        &local,
        "New Group",
        "correct horse battery staple",
        "something else entirely",
        kdf(),
        42,
    )
    .expect_err("mismatched confirmation must be refused");
    assert!(matches!(err, ResetError::Credential(_)));
}
