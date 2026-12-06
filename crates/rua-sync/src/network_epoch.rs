//! Network epoch manifests and the Content Key ring.
//!
//! A [`NetworkEpochManifest`] is the signed record of one membership epoch.
//! Manifests are plaintext (they are enumerable by Devices still on an older
//! epoch), chained by parent hash, and signed by the creation Device and the
//! Recovery key. The epoch's [`ContentKey`] is *not* stored in the manifest;
//! it lives only in the local [`ContentKeyRing`].

use std::collections::{BTreeMap, BTreeSet};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{AeadCore, ChaCha20Poly1305, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret};

use crate::crypto::{ContentKey, SyncKey};
use crate::device_group_credential::Argon2KdfParams;
use crate::identity::DeviceIdentity;
use crate::opaque_replica_log::OpaqueReplicaLog;
use crate::SyncError;

pub const ROOT_EPOCH: u64 = 1;

/// Namespace-derived, versioned location for epoch manifests.
///
/// The actual location is `HMAC-SHA256(namespace_id, "epoch-manifest" || epoch)`
/// (big-endian epoch). The prefix exists only so the sync pipeline can tell
/// manifest entries apart from encrypted replica changes without decrypting
/// them; it is never derived from a Content Key.
pub const EPOCH_MANIFEST_KEY_PREFIX: &[u8] = b"rua-epoch-manifest:v1:";

/// Derive the namespace entry key for one epoch manifest.
pub fn epoch_manifest_key(namespace_id: &[u8; 32], epoch: u64) -> Vec<u8> {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(namespace_id).expect("HMAC accepts any key length");
    mac.update(b"epoch-manifest");
    mac.update(&epoch.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let mut key = Vec::with_capacity(EPOCH_MANIFEST_KEY_PREFIX.len() + digest.len() * 2);
    key.extend_from_slice(EPOCH_MANIFEST_KEY_PREFIX);
    key.extend_from_slice(hex::encode(digest).as_bytes());
    key
}

/// True when a replica-log entry key belongs to the epoch-manifest namespace.
pub fn is_epoch_manifest_entry_key(key: &[u8]) -> bool {
    key.starts_with(EPOCH_MANIFEST_KEY_PREFIX)
}

/// One member recorded in an epoch manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpochMember {
    pub device_id: [u8; 8],
    pub ed25519_public_key: [u8; 32],
    /// Keys sealed to this member are encrypted to this X25519 public key.
    #[serde(default)]
    pub x25519_public_key: [u8; 32],
}

impl EpochMember {
    pub fn new(
        device_id: [u8; 8],
        ed25519_public_key: [u8; 32],
        x25519_public_key: [u8; 32],
    ) -> Self {
        Self {
            device_id,
            ed25519_public_key,
            x25519_public_key,
        }
    }

    pub fn from_identity(identity: &crate::identity::DeviceIdentity) -> Self {
        Self {
            device_id: identity.device_id_short(),
            ed25519_public_key: *identity.public_key().as_bytes(),
            x25519_public_key: *identity.x25519_public_key().as_bytes(),
        }
    }

    pub fn x25519_public_key(&self) -> Result<X25519PublicKey, EpochError> {
        if self.x25519_public_key == [0u8; 32] {
            return Err(EpochError::EmptyMemberKey(self.device_id));
        }
        Ok(X25519PublicKey::from(self.x25519_public_key))
    }
}

/// One member's new-epoch Content Key, encrypted to that member's X25519 key.
///
/// The grant carries the sender's ephemeral-static X25519 public key for DH;
/// the recipient opens it with its own static secret. A grant for a different
/// Device never decrypts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedContentKeyGrant {
    pub epoch: u64,
    pub device_id: [u8; 8],
    pub sender_x25519_public_key: [u8; 32],
    pub nonce: [u8; 12],
    pub ciphertext: Vec<u8>,
}

impl SealedContentKeyGrant {
    /// Open this grant with the local Device's X25519 secret.
    ///
    /// Grant context (epoch and recipient Device id) is authenticated as AAD,
    /// so a grant cannot be replayed for another epoch or Device.
    pub fn open(
        &self,
        device_id: [u8; 8],
        recipient_secret: &StaticSecret,
    ) -> Result<ContentKey, EpochError> {
        if self.device_id != device_id {
            return Err(EpochError::GrantRecipientMismatch {
                expected: self.device_id,
                actual: device_id,
            });
        }
        let sender = X25519PublicKey::from(self.sender_x25519_public_key);
        let shared = recipient_secret.diffie_hellman(&sender);
        let key = derive_grant_key(shared.as_bytes(), self.epoch, &self.device_id);
        let cipher = ChaCha20Poly1305::new((&key).into());
        let aad = grant_aad(self.epoch, &self.device_id);
        let plaintext = cipher
            .decrypt(
                Nonce::from_slice(&self.nonce),
                Payload {
                    msg: &self.ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| EpochError::GrantOpenFailed)?;
        let bytes: [u8; 32] = plaintext
            .as_slice()
            .try_into()
            .map_err(|_| EpochError::GrantOpenFailed)?;
        Ok(ContentKey::from_bytes(bytes))
    }
}

/// Seal `content_key` for one epoch member.
pub fn seal_content_key_for_member(
    content_key: &ContentKey,
    epoch: u64,
    member: &EpochMember,
    sender_secret: &StaticSecret,
) -> Result<SealedContentKeyGrant, EpochError> {
    let recipient = member.x25519_public_key()?;
    let shared = sender_secret.diffie_hellman(&recipient);
    let key = derive_grant_key(shared.as_bytes(), epoch, &member.device_id);
    let cipher = ChaCha20Poly1305::new((&key).into());
    let nonce = ChaCha20Poly1305::generate_nonce(&mut rand::rngs::OsRng);
    let aad = grant_aad(epoch, &member.device_id);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: content_key.as_bytes(),
                aad: &aad,
            },
        )
        .map_err(|_| EpochError::GrantSealFailed)?;
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes.copy_from_slice(nonce.as_slice());
    Ok(SealedContentKeyGrant {
        epoch,
        device_id: member.device_id,
        sender_x25519_public_key: *X25519PublicKey::from(sender_secret).as_bytes(),
        nonce: nonce_bytes,
        ciphertext,
    })
}

fn derive_grant_key(shared_secret: &[u8; 32], epoch: u64, device_id: &[u8; 8]) -> [u8; 32] {
    use hkdf::Hkdf;

    let hk = Hkdf::<Sha256>::new(Some(b"rua-epoch-grant-v1"), shared_secret);
    let mut info = Vec::with_capacity(8 + 8);
    info.extend_from_slice(&epoch.to_be_bytes());
    info.extend_from_slice(device_id);
    let mut okm = [0u8; 32];
    hk.expand(&info, &mut okm)
        .expect("32-byte output is always valid for HKDF-SHA256");
    okm
}

fn grant_aad(epoch: u64, device_id: &[u8; 8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(16);
    aad.extend_from_slice(&epoch.to_be_bytes());
    aad.extend_from_slice(device_id);
    aad
}

/// Who produced a manifest signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EpochSigner {
    /// A Device that was a member at the parent epoch.
    Device([u8; 8]),
    /// The Recovery key derived from the device group password.
    Recovery,
}

/// Ed25519 signature bytes, persisted as hex.
///
/// Serde does not implement `Deserialize` for `[u8; 64]`; the newtype keeps the
/// strongly typed array while using a stable JSON representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureBytes(pub [u8; 64]);

impl Serialize for SignatureBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(self.0))
    }
}

impl<'de> Deserialize<'de> for SignatureBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        let bytes = hex::decode(value).map_err(serde::de::Error::custom)?;
        let bytes: [u8; 64] = bytes
            .try_into()
            .map_err(|_| serde::de::Error::custom("signature must be 64 bytes"))?;
        Ok(Self(bytes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpochSignature {
    pub signer: EpochSigner,
    pub public_key: [u8; 32],
    pub signature: SignatureBytes,
}

/// A signed membership epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkEpochManifest {
    pub epoch: u64,
    /// Empty for epoch 1.
    pub parent_hash: Option<[u8; 32]>,
    pub members: Vec<EpochMember>,
    /// One sealed new-epoch Content Key grant per member.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<SealedContentKeyGrant>,
    pub recovery_public_key: [u8; 32],
    pub kdf_salt_hex: String,
    pub kdf: Argon2KdfParams,
    pub signatures: Vec<EpochSignature>,
}

#[derive(Serialize)]
struct ManifestSigningPayload<'a> {
    epoch: u64,
    parent_hash: &'a Option<[u8; 32]>,
    members: &'a [EpochMember],
    grants: &'a [SealedContentKeyGrant],
    recovery_public_key: &'a [u8; 32],
    kdf_salt_hex: &'a str,
    kdf: &'a Argon2KdfParams,
}

impl NetworkEpochManifest {
    /// Build the unsigned root manifest for epoch 1.
    pub fn root(
        creator: EpochMember,
        recovery_public_key: [u8; 32],
        kdf_salt_hex: String,
        kdf: Argon2KdfParams,
    ) -> Self {
        Self {
            epoch: ROOT_EPOCH,
            parent_hash: None,
            members: vec![creator],
            grants: Vec::new(),
            recovery_public_key,
            kdf_salt_hex,
            kdf,
            signatures: Vec::new(),
        }
    }

    /// Build the next epoch, chained to `parent`.
    pub fn next(&self, members: Vec<EpochMember>) -> Result<Self, EpochError> {
        let mut members = members;
        normalize_members(&mut members)?;
        Ok(Self {
            epoch: self.epoch.checked_add(1).ok_or(EpochError::EpochOverflow)?,
            parent_hash: Some(self.hash()?),
            members,
            grants: Vec::new(),
            recovery_public_key: self.recovery_public_key,
            kdf_salt_hex: self.kdf_salt_hex.clone(),
            kdf: self.kdf,
            signatures: Vec::new(),
        })
    }

    /// Canonical bytes covered by signatures (everything except signatures).
    pub fn signing_bytes(&self) -> Result<Vec<u8>, EpochError> {
        let payload = ManifestSigningPayload {
            epoch: self.epoch,
            parent_hash: &self.parent_hash,
            members: &self.members,
            grants: &self.grants,
            recovery_public_key: &self.recovery_public_key,
            kdf_salt_hex: &self.kdf_salt_hex,
            kdf: &self.kdf,
        };
        serde_json::to_vec(&payload).map_err(EpochError::Serialization)
    }

    /// Attach the sealed grants covered by this manifest's signature.
    pub fn with_grants(mut self, grants: Vec<SealedContentKeyGrant>) -> Self {
        self.grants = grants;
        self
    }

    pub fn grant_for(&self, device_id: &[u8; 8]) -> Option<&SealedContentKeyGrant> {
        self.grants
            .iter()
            .find(|grant| &grant.device_id == device_id && grant.epoch == self.epoch)
    }

    pub fn hash(&self) -> Result<[u8; 32], EpochError> {
        Ok(*blake3::hash(&self.signing_bytes()?).as_bytes())
    }

    pub fn hash_hex(&self) -> Result<String, EpochError> {
        Ok(hex::encode(self.hash()?))
    }

    /// Sign the manifest and replace any existing signature by the same signer.
    pub fn sign(
        &mut self,
        signer: EpochSigner,
        signing_key: &SigningKey,
    ) -> Result<(), EpochError> {
        let public_key = *signing_key.verifying_key().as_bytes();
        match &signer {
            EpochSigner::Recovery => {
                if public_key != self.recovery_public_key {
                    return Err(EpochError::SignerKeyMismatch);
                }
            }
            EpochSigner::Device(device_id) => {
                let member = self
                    .members
                    .iter()
                    .find(|member| &member.device_id == device_id)
                    .ok_or(EpochError::UnknownDeviceSigner(*device_id))?;
                if member.ed25519_public_key != public_key {
                    return Err(EpochError::SignerKeyMismatch);
                }
            }
        }
        let signature = signing_key.sign(&self.signing_bytes()?).to_bytes();
        self.signatures.retain(|existing| existing.signer != signer);
        self.signatures.push(EpochSignature {
            signer,
            public_key,
            signature: SignatureBytes(signature),
        });
        Ok(())
    }

    /// Sign a manifest with a Device that was a member of `parent`.
    ///
    /// A voluntary leave produces an epoch that no longer lists the leaving
    /// Device, so [`Self::sign`] (which requires current membership) cannot be
    /// used. The parent manifest is the authority for who may author the next
    /// epoch, matching the rule [`verify_chain`] enforces.
    pub fn sign_as_parent_member(
        &mut self,
        parent: &NetworkEpochManifest,
        signer: &DeviceIdentity,
    ) -> Result<(), EpochError> {
        let device_id = signer.device_id_short();
        let member = parent
            .members
            .iter()
            .find(|member| member.device_id == device_id)
            .ok_or(EpochError::UnknownDeviceSigner(device_id))?;
        if member.ed25519_public_key != *signer.public_key().as_bytes() {
            return Err(EpochError::SignerKeyMismatch);
        }
        let signature = signer.signing_key().sign(&self.signing_bytes()?).to_bytes();
        self.signatures
            .retain(|existing| existing.signer != EpochSigner::Device(device_id));
        self.signatures.push(EpochSignature {
            signer: EpochSigner::Device(device_id),
            public_key: member.ed25519_public_key,
            signature: SignatureBytes(signature),
        });
        Ok(())
    }

    /// Verify member shape and the signature set independent of the parent.
    pub fn verify_signatures(&self) -> Result<(), EpochError> {
        self.verify_members()?;
        let signing_bytes = self.signing_bytes()?;

        let recovery_ok = self.signatures.iter().any(|signature| {
            signature.signer == EpochSigner::Recovery
                && signature.public_key == self.recovery_public_key
                && verify_signature(
                    &self.recovery_public_key,
                    &signing_bytes,
                    &signature.signature,
                )
        });
        if !recovery_ok {
            return Err(EpochError::MissingRecoverySignature);
        }

        let device_ok = self.signatures.iter().any(|signature| {
            let EpochSigner::Device(device_id) = &signature.signer else {
                return false;
            };
            self.members.iter().any(|member| {
                &member.device_id == device_id
                    && member.ed25519_public_key == signature.public_key
                    && verify_signature(&signature.public_key, &signing_bytes, &signature.signature)
            })
        });
        if !device_ok {
            return Err(EpochError::MissingDeviceSignature);
        }

        Ok(())
    }

    fn verify_members(&self) -> Result<(), EpochError> {
        if self.members.is_empty() {
            return Err(EpochError::EmptyMembers);
        }
        let mut seen = BTreeSet::new();
        for member in &self.members {
            if !seen.insert(member.device_id) {
                return Err(EpochError::DuplicateMember(member.device_id));
            }
            if member.ed25519_public_key == [0u8; 32] || member.x25519_public_key == [0u8; 32] {
                return Err(EpochError::EmptyMemberKey(member.device_id));
            }
        }
        Ok(())
    }

    fn device_signatures(&self) -> impl Iterator<Item = (&[u8; 8], &[u8; 32], &SignatureBytes)> {
        self.signatures
            .iter()
            .filter_map(|signature| match &signature.signer {
                EpochSigner::Device(device_id) => {
                    Some((device_id, &signature.public_key, &signature.signature))
                }
                EpochSigner::Recovery => None,
            })
    }
}

fn verify_signature(public_key: &[u8; 32], bytes: &[u8], signature: &SignatureBytes) -> bool {
    let Ok(verifying_key) = VerifyingKey::from_bytes(public_key) else {
        return false;
    };
    verifying_key
        .verify(bytes, &Signature::from_bytes(&signature.0))
        .is_ok()
}

fn normalize_members(members: &mut [EpochMember]) -> Result<(), EpochError> {
    if members.is_empty() {
        return Err(EpochError::EmptyMembers);
    }
    members.sort_by_key(|member| member.device_id);
    let mut seen = BTreeSet::new();
    for member in members.iter() {
        if !seen.insert(member.device_id) {
            return Err(EpochError::DuplicateMember(member.device_id));
        }
    }
    Ok(())
}

/// Verify a manifest chain from its root.
///
/// Rules:
/// - the first manifest is epoch 1 and has no parent;
/// - epochs are strictly increasing by exactly 1;
/// - each parent hash matches the previous manifest;
/// - Recovery key and KDF inputs stay constant;
/// - each manifest has a valid Recovery signature and at least one Device
///   signature from a Device that was a member at the parent epoch (epoch 1:
///   from its own member set).
pub fn verify_chain(manifests: &[NetworkEpochManifest]) -> Result<(), EpochError> {
    let Some(first) = manifests.first() else {
        return Err(EpochError::EmptyChain);
    };
    if first.epoch != ROOT_EPOCH {
        return Err(EpochError::NonSequentialEpoch {
            expected: ROOT_EPOCH,
            found: first.epoch,
        });
    }
    if first.parent_hash.is_some() {
        return Err(EpochError::RootHasParent);
    }

    let mut previous: Option<&NetworkEpochManifest> = None;
    for manifest in manifests {
        manifest.verify_members()?;
        let signing_bytes = manifest.signing_bytes()?;
        let recovery_ok = manifest.signatures.iter().any(|signature| {
            signature.signer == EpochSigner::Recovery
                && signature.public_key == manifest.recovery_public_key
                && verify_signature(
                    &manifest.recovery_public_key,
                    &signing_bytes,
                    &signature.signature,
                )
        });
        if !recovery_ok {
            return Err(EpochError::MissingRecoverySignature);
        }

        if let Some(parent) = previous {
            let expected = parent
                .epoch
                .checked_add(1)
                .ok_or(EpochError::EpochOverflow)?;
            if manifest.epoch != expected {
                return Err(EpochError::NonSequentialEpoch {
                    expected,
                    found: manifest.epoch,
                });
            }
            if manifest.parent_hash != Some(parent.hash()?) {
                return Err(EpochError::ParentHashMismatch {
                    epoch: manifest.epoch,
                });
            }
            if manifest.recovery_public_key != parent.recovery_public_key {
                return Err(EpochError::RecoveryKeyChanged {
                    epoch: manifest.epoch,
                });
            }
            if manifest.kdf_salt_hex != parent.kdf_salt_hex || manifest.kdf != parent.kdf {
                return Err(EpochError::KdfChanged {
                    epoch: manifest.epoch,
                });
            }
        }

        let allowed_members = previous
            .map(|parent| parent.members.as_slice())
            .unwrap_or(manifest.members.as_slice());
        let parent_device_signed =
            manifest
                .device_signatures()
                .any(|(device_id, public_key, signature)| {
                    allowed_members.iter().any(|member| {
                        &member.device_id == device_id
                            && &member.ed25519_public_key == public_key
                            && verify_signature(public_key, &signing_bytes, signature)
                    })
                });
        if !parent_device_signed {
            return Err(EpochError::DeviceSignerNotParentMember {
                epoch: manifest.epoch,
            });
        }

        previous = Some(manifest);
    }

    Ok(())
}

/// Persisted chain of manifests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpochChain {
    pub manifests: Vec<NetworkEpochManifest>,
}

impl EpochChain {
    pub fn new(root: NetworkEpochManifest) -> Self {
        Self {
            manifests: vec![root],
        }
    }

    pub fn active(&self) -> Result<&NetworkEpochManifest, EpochError> {
        self.manifests.last().ok_or(EpochError::EmptyChain)
    }

    pub fn active_epoch(&self) -> Result<u64, EpochError> {
        Ok(self.active()?.epoch)
    }

    pub fn verify(&self) -> Result<(), EpochError> {
        verify_chain(&self.manifests)
    }

    /// Adopt a received chain only after verifying it from epoch 1.
    pub fn adopt_verified(manifests: Vec<NetworkEpochManifest>) -> Result<Self, EpochError> {
        verify_chain(&manifests)?;
        Ok(Self { manifests })
    }

    /// Append the next manifest after validating the chain prefix.
    pub fn push(&mut self, manifest: NetworkEpochManifest) -> Result<(), EpochError> {
        let mut next = self.manifests.clone();
        next.push(manifest);
        verify_chain(&next)?;
        self.manifests = next;
        Ok(())
    }
}

/// Local Content Key ring: the active epoch plus retired epochs.
///
/// Retired keys stay readable so historical replica entries remain decryptable;
/// they are never written into a manifest or handed to a newly joining Device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentKeyRing {
    active_epoch: u64,
    keys: BTreeMap<u64, ContentKey>,
}

impl ContentKeyRing {
    pub fn single(epoch: u64, key: ContentKey) -> Self {
        let mut keys = BTreeMap::new();
        keys.insert(epoch, key);
        Self {
            active_epoch: epoch,
            keys,
        }
    }

    pub fn generate_root() -> Self {
        Self::single(ROOT_EPOCH, ContentKey::generate())
    }

    pub fn active_epoch(&self) -> u64 {
        self.active_epoch
    }

    pub fn active_content_key(&self) -> Option<&ContentKey> {
        self.keys.get(&self.active_epoch)
    }

    pub fn active_sync_key(&self) -> Option<SyncKey> {
        self.active_content_key().map(SyncKey::from_content_key)
    }

    pub fn key_for_epoch(&self, epoch: u64) -> Option<&ContentKey> {
        self.keys.get(&epoch)
    }

    pub fn retired_epochs(&self) -> impl Iterator<Item = u64> + '_ {
        self.keys
            .keys()
            .copied()
            .filter(move |epoch| *epoch != self.active_epoch)
    }

    /// Add the next epoch's key and make it active.
    pub fn advance(&mut self, epoch: u64, key: ContentKey) -> Result<(), EpochError> {
        let expected = self
            .active_epoch
            .checked_add(1)
            .ok_or(EpochError::EpochOverflow)?;
        if epoch != expected {
            return Err(EpochError::NonSequentialEpoch {
                expected,
                found: epoch,
            });
        }
        self.keys.insert(epoch, key);
        self.active_epoch = epoch;
        Ok(())
    }

    /// Test/fixture constructor that records an explicit key set.
    pub fn from_parts(active_epoch: u64, keys: BTreeMap<u64, ContentKey>) -> Self {
        Self { active_epoch, keys }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EpochError {
    #[error("manifest chain is empty")]
    EmptyChain,
    #[error("epoch 1 must not have a parent hash")]
    RootHasParent,
    #[error("epoch must be {expected}, found {found}")]
    NonSequentialEpoch { expected: u64, found: u64 },
    #[error("epoch overflow")]
    EpochOverflow,
    #[error("parent hash mismatch at epoch {epoch}")]
    ParentHashMismatch { epoch: u64 },
    #[error("manifest members must not be empty")]
    EmptyMembers,
    #[error("duplicate member device id {0:?}")]
    DuplicateMember([u8; 8]),
    #[error("member {0:?} has an empty public key")]
    EmptyMemberKey([u8; 8]),
    #[error("manifest requires a Recovery signature")]
    MissingRecoverySignature,
    #[error("manifest requires a Device signature")]
    MissingDeviceSignature,
    #[error("device signer {0:?} is not a member")]
    UnknownDeviceSigner([u8; 8]),
    #[error("signing key does not match the signer")]
    SignerKeyMismatch,
    #[error("device signer is not a member of the parent epoch {epoch}")]
    DeviceSignerNotParentMember { epoch: u64 },
    #[error("Recovery key changed at epoch {epoch}")]
    RecoveryKeyChanged { epoch: u64 },
    #[error("KDF salt/parameters changed at epoch {epoch}")]
    KdfChanged { epoch: u64 },
    #[error("manifest serialization: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("sealed grant encryption failed")]
    GrantSealFailed,
    #[error("sealed grant could not be opened by this Device")]
    GrantOpenFailed,
    #[error("sealed grant is for Device {expected:?}, not {actual:?}")]
    GrantRecipientMismatch { expected: [u8; 8], actual: [u8; 8] },
    #[error("rotation would remove the local Device {0:?}")]
    LocalDeviceRemoved([u8; 8]),
}

/// Publish one manifest to the namespace under its namespace-derived key.
///
/// Manifest bodies are plaintext and signature-protected; only the replica-log
/// entry wrapper is shared with other domains. No Content Key is involved in
/// either the location or the encoding.
pub async fn publish_epoch_manifest(
    log: &OpaqueReplicaLog,
    namespace_id: &[u8; 32],
    manifest: &NetworkEpochManifest,
) -> Result<(), SyncError> {
    let body = serde_json::to_vec(manifest)?;
    log.append_plaintext_entry(epoch_manifest_key(namespace_id, manifest.epoch), &body)
        .await
}

pub async fn read_epoch_manifest(
    log: &OpaqueReplicaLog,
    namespace_id: &[u8; 32],
    epoch: u64,
) -> Result<Option<NetworkEpochManifest>, SyncError> {
    let Some(body) = log
        .read_plaintext_entry(&epoch_manifest_key(namespace_id, epoch))
        .await?
    else {
        return Ok(None);
    };
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(SyncError::from)
}

/// Enumerate manifests 1..=active_epoch and verify the whole chain from root.
pub async fn read_epoch_chain_from_namespace(
    log: &OpaqueReplicaLog,
    namespace_id: &[u8; 32],
    active_epoch: u64,
) -> Result<EpochChain, SyncError> {
    let mut manifests = Vec::with_capacity(active_epoch as usize);
    for epoch in ROOT_EPOCH..=active_epoch {
        let manifest = read_epoch_manifest(log, namespace_id, epoch)
            .await?
            .ok_or_else(|| {
                SyncError::Pairing(format!(
                    "epoch manifest {epoch} is missing from the namespace"
                ))
            })?;
        manifests.push(manifest);
    }
    EpochChain::adopt_verified(manifests)
        .map_err(|error| SyncError::Pairing(format!("epoch chain rejected: {error}")))
}

/// Outcome of folding an epoch chain advertised on the namespace into local state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EpochAdoption {
    /// The local chain is already at least as new as the advertised one.
    Unchanged,
    /// The local Device remains a member; persist this chain and ring.
    Adopted {
        chain: EpochChain,
        ring: ContentKeyRing,
    },
    /// The verified chain no longer lists the local Device.
    LocalRemoved { active_epoch: u64 },
}

/// Rotated epoch state produced after a membership change.
///
/// The ring keeps every retired Content Key, so historical replica entries stay
/// readable; only the active key changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RotatedEpochState {
    pub chain: EpochChain,
    pub ring: ContentKeyRing,
}

impl RotatedEpochState {
    pub fn active_epoch(&self) -> u64 {
        self.ring.active_epoch()
    }

    pub fn active_manifest(&self) -> Option<&NetworkEpochManifest> {
        self.chain.manifests.last()
    }

    pub fn active_sync_key(&self) -> Option<SyncKey> {
        self.ring.active_sync_key()
    }
}

/// Rotate the Content Key and append a new epoch signed by the Recovery key.
///
/// Every member of the new epoch gets a sealed grant; the retired epoch's key
/// stays in the ring so historical entries remain decryptable. The local Device
/// must be a member both before and after the rotation.
pub fn rotate_content_key(
    chain: &EpochChain,
    ring: &ContentKeyRing,
    local_device: &DeviceIdentity,
    recovery_signing_key: &SigningKey,
    members: Vec<EpochMember>,
) -> Result<RotatedEpochState, EpochError> {
    chain.verify()?;
    let active = chain.active()?;
    if ring.active_epoch() != active.epoch {
        return Err(EpochError::NonSequentialEpoch {
            expected: active.epoch,
            found: ring.active_epoch(),
        });
    }
    let local_device_id = local_device.device_id_short();
    if !active.members.iter().any(|member| {
        member.device_id == local_device_id
            && member.ed25519_public_key == *local_device.public_key().as_bytes()
    }) {
        return Err(EpochError::UnknownDeviceSigner(local_device_id));
    }

    let mut next = active.next(members)?;
    if !next
        .members
        .iter()
        .any(|member| member.device_id == local_device_id)
    {
        return Err(EpochError::LocalDeviceRemoved(local_device_id));
    }

    let new_key = ContentKey::generate();
    let sender_secret = local_device.x25519_secret();
    let grants = next
        .members
        .iter()
        .map(|member| seal_content_key_for_member(&new_key, next.epoch, member, &sender_secret))
        .collect::<Result<Vec<_>, _>>()?;
    next = next.with_grants(grants);
    next.sign(
        EpochSigner::Device(local_device_id),
        &local_device.signing_key(),
    )?;
    next.sign(EpochSigner::Recovery, recovery_signing_key)?;

    let next_epoch = next.epoch;
    let mut chain = chain.clone();
    chain.push(next)?;
    let mut ring = ring.clone();
    ring.advance(next_epoch, new_key)?;
    Ok(RotatedEpochState { chain, ring })
}

/// A brand-new network root: epoch 1 signed by its creator and the Recovery key.
///
/// Used by "reset device group", which must not carry over any old namespace,
/// credential, chain, or Content Key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootEpochState {
    pub chain: EpochChain,
    pub ring: ContentKeyRing,
}

/// Initialize a fresh epoch-1 chain (and its ring) for the local Device.
///
/// `content_key` becomes the only key in the ring; the manifest itself carries
/// no grants because the creator already holds the key.
pub fn initialize_root_epoch(
    creator: &DeviceIdentity,
    recovery_signing_key: &SigningKey,
    kdf_salt_hex: String,
    kdf: Argon2KdfParams,
    content_key: ContentKey,
) -> Result<RootEpochState, EpochError> {
    let mut manifest = NetworkEpochManifest::root(
        EpochMember::from_identity(creator),
        *recovery_signing_key.verifying_key().as_bytes(),
        kdf_salt_hex,
        kdf,
    );
    manifest.sign(
        EpochSigner::Device(creator.device_id_short()),
        &creator.signing_key(),
    )?;
    manifest.sign(EpochSigner::Recovery, recovery_signing_key)?;
    let chain = EpochChain::new(manifest);
    chain.verify()?;
    Ok(RootEpochState {
        chain,
        ring: ContentKeyRing::single(ROOT_EPOCH, content_key),
    })
}

/// Chain produced when the local Device voluntarily leaves the group.
///
/// The ring is deliberately absent: the leaving Device generated the next
/// Content Key only long enough to seal one grant per remaining member, and
/// must not retain it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeavingEpoch {
    pub chain: EpochChain,
}

impl LeavingEpoch {
    pub fn active_epoch(&self) -> u64 {
        self.chain
            .active_epoch()
            .expect("leaving epoch chain is non-empty")
    }

    pub fn active_manifest(&self) -> Option<&NetworkEpochManifest> {
        self.chain.manifests.last()
    }

    pub fn remaining_members(&self) -> Vec<[u8; 8]> {
        self.active_manifest()
            .map(|manifest| {
                manifest
                    .members
                    .iter()
                    .map(|member| member.device_id)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Append an epoch that removes the local Device and seals the new Content Key
/// for every remaining member.
///
/// The leaving Device was a member of the parent epoch, so its signature is
/// accepted by [`verify_chain`] even though the new epoch no longer lists it.
/// The new Content Key is dropped when this function returns.
pub fn rotate_epoch_without_local_device(
    chain: &EpochChain,
    ring: &ContentKeyRing,
    local_device: &DeviceIdentity,
    recovery_signing_key: &SigningKey,
) -> Result<LeavingEpoch, EpochError> {
    chain.verify()?;
    let active = chain.active()?;
    if ring.active_epoch() != active.epoch {
        return Err(EpochError::NonSequentialEpoch {
            expected: active.epoch,
            found: ring.active_epoch(),
        });
    }
    let local_device_id = local_device.device_id_short();
    let Some(local_member) = active.members.iter().find(|member| {
        member.device_id == local_device_id
            && member.ed25519_public_key == *local_device.public_key().as_bytes()
    }) else {
        return Err(EpochError::UnknownDeviceSigner(local_device_id));
    };
    let remaining: Vec<EpochMember> = active
        .members
        .iter()
        .filter(|member| member.device_id != local_member.device_id)
        .cloned()
        .collect();
    if remaining.is_empty() {
        return Err(EpochError::EmptyMembers);
    }

    let mut next = active.next(remaining)?;
    let new_key = ContentKey::generate();
    let sender_secret = local_device.x25519_secret();
    let grants = next
        .members
        .iter()
        .map(|member| seal_content_key_for_member(&new_key, next.epoch, member, &sender_secret))
        .collect::<Result<Vec<_>, _>>()?;
    next = next.with_grants(grants);
    next.sign_as_parent_member(active, local_device)?;
    next.sign(EpochSigner::Recovery, recovery_signing_key)?;

    let mut chain = chain.clone();
    chain.push(next)?;
    Ok(LeavingEpoch { chain })
}

/// Adopt an advertised chain only after verifying it from epoch 1.
///
/// Retired Content Keys are preserved. When the verified active epoch no longer
/// lists the local Device, no key is adopted: the caller must fall back to the
/// local `disable_sync` path.
pub fn adopt_epoch_state(
    local_device: &DeviceIdentity,
    offered: Vec<NetworkEpochManifest>,
    existing_chain: Option<&EpochChain>,
    existing_ring: Option<&ContentKeyRing>,
) -> Result<EpochAdoption, EpochError> {
    let chain = EpochChain::adopt_verified(offered)?;
    let active = chain.active()?;
    let local_epoch = existing_chain
        .and_then(|chain| chain.active_epoch().ok())
        .unwrap_or(0);
    if active.epoch <= local_epoch {
        return Ok(EpochAdoption::Unchanged);
    }

    let device_id = local_device.device_id_short();
    let Some(member) = active.members.iter().find(|member| {
        member.device_id == device_id
            && member.ed25519_public_key == *local_device.public_key().as_bytes()
            && member.x25519_public_key == *local_device.x25519_public_key().as_bytes()
    }) else {
        return Ok(EpochAdoption::LocalRemoved {
            active_epoch: active.epoch,
        });
    };
    let grant = active
        .grant_for(&member.device_id)
        .ok_or(EpochError::GrantOpenFailed)?;
    let key = grant.open(member.device_id, &local_device.x25519_secret())?;

    // Keep every key the local ring already holds, then add the new epoch.
    let mut keys = BTreeMap::new();
    if let Some(existing) = existing_ring {
        for epoch in ROOT_EPOCH..=existing.active_epoch() {
            if let Some(existing_key) = existing.key_for_epoch(epoch) {
                keys.insert(epoch, existing_key.clone());
            }
        }
    }
    keys.insert(active.epoch, key);
    let ring = ContentKeyRing::from_parts(active.epoch, keys);
    Ok(EpochAdoption::Adopted { chain, ring })
}

/// Read a contiguous run of manifest bodies starting at `first_epoch`.
///
/// Manifests live at one namespace-derived key per epoch, so a Device that does
/// not know the remote active epoch can walk upward until a body is missing.
/// The caller must pass the result to [`adopt_epoch_state`] (or
/// [`EpochChain::adopt_verified`]) so the chain is verified from epoch 1.
pub async fn read_verified_epoch_chain_prefix(
    log: &OpaqueReplicaLog,
    namespace_id: &[u8; 32],
    first_epoch: u64,
    max_epoch: u64,
) -> Result<Vec<NetworkEpochManifest>, SyncError> {
    let mut manifests = Vec::new();
    let mut epoch = first_epoch;
    while epoch <= max_epoch {
        match read_epoch_manifest(log, namespace_id, epoch).await? {
            Some(manifest) => manifests.push(manifest),
            None => break,
        }
        epoch += 1;
    }
    Ok(manifests)
}
