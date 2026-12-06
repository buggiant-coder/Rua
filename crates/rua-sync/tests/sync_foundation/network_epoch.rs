use std::collections::BTreeMap;

use ed25519_dalek::SigningKey;
use rua_sync::crypto::{ContentKey, SyncKey};
use rua_sync::device_group_credential::Argon2KdfParams;
use rua_sync::identity::DeviceIdentity;
use rua_sync::network_epoch::{
    verify_chain, ContentKeyRing, EpochChain, EpochError, EpochMember, EpochSigner,
    NetworkEpochManifest,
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
