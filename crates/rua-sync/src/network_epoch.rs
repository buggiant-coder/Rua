//! Network epoch manifests and the Content Key ring.
//!
//! A [`NetworkEpochManifest`] is the signed record of one membership epoch.
//! Manifests are plaintext (they are enumerable by Devices still on an older
//! epoch), chained by parent hash, and signed by the creation Device and the
//! Recovery key. The epoch's [`ContentKey`] is *not* stored in the manifest;
//! it lives only in the local [`ContentKeyRing`].

use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::crypto::{ContentKey, SyncKey};
use crate::device_group_credential::Argon2KdfParams;

pub const ROOT_EPOCH: u64 = 1;

/// One member recorded in an epoch manifest.
///
/// X25519 keys and sealed grants arrive in a later feat; this foundation only
/// carries the Ed25519 identity used for signing and membership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpochMember {
    pub device_id: [u8; 8],
    pub ed25519_public_key: [u8; 32],
}

impl EpochMember {
    pub fn new(device_id: [u8; 8], ed25519_public_key: [u8; 32]) -> Self {
        Self {
            device_id,
            ed25519_public_key,
        }
    }

    pub fn from_identity(identity: &crate::identity::DeviceIdentity) -> Self {
        Self {
            device_id: identity.device_id_short(),
            ed25519_public_key: *identity.public_key().as_bytes(),
        }
    }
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
            recovery_public_key: &self.recovery_public_key,
            kdf_salt_hex: &self.kdf_salt_hex,
            kdf: &self.kdf,
        };
        serde_json::to_vec(&payload).map_err(EpochError::Serialization)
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
            if member.ed25519_public_key == [0u8; 32] {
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
        manifest.verify_signatures()?;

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
        let signing_bytes = manifest.signing_bytes()?;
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
}
