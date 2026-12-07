//! Direction-scoped network merge.
//!
//! Two Devices that each already belong to a different network can merge in
//! exactly one direction chosen by the user. The target group keeps its
//! namespace, epoch-chain root, group name and password. The adopting group
//! verifies the target chain from epoch 1, opens its sealed Content Key grant,
//! extends the target epoch with its own Devices, then switches namespace and
//! re-exports its local state.
//!
//! The loser's Device List and epoch members travel with the merge so that
//! every Device of the discarded group is folded into the target epoch. Devices
//! that did not take part in the pairing follow through a merge notice written
//! into the old namespace; the notice carries the signed target chain, so a
//! follower verifies it from the root before switching.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::device_group_credential::{derive_recovery_signing_key, DeviceGroupMetadata};
use crate::device_list::DeviceList;
use crate::identity::DeviceIdentity;
use crate::network_epoch::{
    rotate_content_key, ContentKeyRing, EpochChain, EpochMember, NetworkEpochManifest,
    SignatureBytes,
};
use crate::opaque_replica_log::OpaqueReplicaLog;
use crate::SyncError;

/// Namespace-derived location of the merge notice. One notice per source
/// namespace: a namespace is merged at most once.
pub const MERGE_NOTICE_KEY_PREFIX: &[u8] = b"rua-network-merge-notice:v1:";

/// Direction selected by the user when two existing networks pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeDirection {
    /// The caller adopts the peer's network (its own group is discarded).
    JoinPeer,
    /// The peer adopts the caller's network (the caller keeps its group).
    KeepMine,
}

impl MergeDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::JoinPeer => "join_peer",
            Self::KeepMine => "keep_mine",
        }
    }
}

/// User-visible identity of one side of a merge. Group names are labels, not
/// secrets; the short network id is the non-secret metadata projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkDisplay {
    pub group_name: String,
    pub short_network_id: String,
}

pub fn network_display(metadata: &DeviceGroupMetadata) -> NetworkDisplay {
    NetworkDisplay {
        group_name: metadata.group_name.clone(),
        short_network_id: metadata.short_network_id.clone(),
    }
}

/// Forwarded into the discarded namespace so Devices that did not take part in
/// the pairing can verify the target chain and follow it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeNotice {
    pub target_namespace_secret: [u8; 32],
    pub target_group: DeviceGroupMetadata,
    pub target_chain: Vec<NetworkEpochManifest>,
    pub target_device_list: DeviceList,
    pub merged_by: [u8; 8],
    /// Ed25519 signature by `merged_by` over the notice body. Followers verify
    /// it against that Device's key in their own discarded epoch chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<SignatureBytes>,
}

/// Canonical bytes covered by the merging Device's notice signature.
pub fn merge_notice_signing_bytes(notice: &MergeNotice) -> Result<Vec<u8>, SyncError> {
    let mut unsigned = notice.clone();
    unsigned.signature = None;
    serde_json::to_vec(&unsigned).map_err(SyncError::from)
}

pub fn sign_merge_notice(
    notice: &mut MergeNotice,
    signing_key: &SigningKey,
) -> Result<(), SyncError> {
    let bytes = merge_notice_signing_bytes(notice)?;
    notice.signature = Some(SignatureBytes(signing_key.sign(&bytes).to_bytes()));
    Ok(())
}

/// Verify that the notice was authored by the Device it names.
pub fn verify_merge_notice(
    notice: &MergeNotice,
    author_public_key: &[u8; 32],
) -> Result<(), SyncError> {
    let signature = notice
        .signature
        .as_ref()
        .ok_or_else(|| SyncError::Pairing("merge notice is not signed".into()))?;
    let verifying_key = VerifyingKey::from_bytes(author_public_key)
        .map_err(|error| SyncError::Pairing(format!("merge notice author key: {error}")))?;
    let bytes = merge_notice_signing_bytes(notice)?;
    verifying_key
        .verify(&bytes, &Signature::from_bytes(&signature.0))
        .map_err(|_| SyncError::Pairing("merge notice signature is invalid".into()))
}

/// Verified state produced by adopting a target network.
#[derive(Debug, Clone)]
pub struct AdoptedNetwork {
    pub chain: EpochChain,
    pub ring: ContentKeyRing,
    pub device_group: DeviceGroupMetadata,
    pub device_list: DeviceList,
}

/// Extend the target chain with the members of the discarded group.
///
/// The caller must be a member of the target active epoch and must know the
/// target group password: only the Recovery key may sign the merged epoch. The
/// old namespace is never adopted as a root; its members are folded into the
/// target manifest chain.
#[allow(clippy::too_many_arguments)]
pub fn rotate_target_epoch_with_members(
    local_device: &DeviceIdentity,
    password: &str,
    chain: &EpochChain,
    ring: &ContentKeyRing,
    device_group: &DeviceGroupMetadata,
    extra_members: &[EpochMember],
    target_device_list: &DeviceList,
    extra_device_list: &DeviceList,
) -> Result<AdoptedNetwork, SyncError> {
    let salt = device_group
        .salt_bytes()
        .map_err(|error| SyncError::Pairing(format!("device group salt is invalid: {error}")))?;
    let recovery = derive_recovery_signing_key(password, &salt, &device_group.kdf)
        .map_err(|error| SyncError::Pairing(format!("device group credential: {error}")))?;
    if recovery.verifying_key().as_bytes() != &device_group.recovery_public_key {
        return Err(SyncError::Pairing(
            "device group password is incorrect".to_string(),
        ));
    }
    let active = chain
        .active()
        .map_err(|error| SyncError::Pairing(format!("target epoch chain is empty: {error}")))?;
    validate_group_against_manifest(active, device_group)?;

    let mut members = active.members.clone();
    for member in extra_members {
        validate_extra_member(member)?;
        match members
            .iter()
            .find(|existing| existing.device_id == member.device_id)
        {
            Some(existing)
                if existing.ed25519_public_key == member.ed25519_public_key
                    && existing.x25519_public_key == member.x25519_public_key => {}
            Some(_) => {
                return Err(SyncError::Pairing(format!(
                    "merged Device {:?} conflicts with the target epoch member record",
                    member.device_id
                )));
            }
            None => members.push(member.clone()),
        }
    }

    let rotated = rotate_content_key(chain, ring, local_device, &recovery, members)
        .map_err(|error| SyncError::Pairing(format!("merge target epoch: {error}")))?;
    let member_ids = rotated
        .chain
        .active()
        .map(|active| {
            active
                .members
                .iter()
                .map(|member| member.device_id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let device_list = merge_device_lists(target_device_list, extra_device_list, &member_ids);
    Ok(AdoptedNetwork {
        chain: rotated.chain,
        ring: rotated.ring,
        device_group: device_group.clone(),
        device_list,
    })
}

/// Verify a target chain from epoch 1 and open this Device's sealed grant.
///
/// No historical Content Key is carried across: the adopting Device keeps only
/// the target active epoch key, which is what lets the discarded namespace be
/// dropped for good.
pub fn adopt_target_network(
    local_device: &DeviceIdentity,
    manifests: Vec<NetworkEpochManifest>,
    device_group: &DeviceGroupMetadata,
    device_list: &DeviceList,
) -> Result<AdoptedNetwork, SyncError> {
    let chain = EpochChain::adopt_verified(manifests)
        .map_err(|error| SyncError::Pairing(format!("offered epoch chain rejected: {error}")))?;
    let active = chain
        .active()
        .map_err(|error| SyncError::Pairing(format!("offered epoch chain is empty: {error}")))?;
    validate_group_against_manifest(active, device_group)?;

    let device_id = local_device.device_id_short();
    let member = active
        .members
        .iter()
        .find(|member| {
            member.device_id == device_id
                && member.ed25519_public_key == *local_device.public_key().as_bytes()
                && member.x25519_public_key == *local_device.x25519_public_key().as_bytes()
        })
        .ok_or_else(|| {
            SyncError::Pairing("local Device is not a member of the merged epoch".into())
        })?;
    let grant = active.grant_for(&member.device_id).ok_or_else(|| {
        SyncError::Pairing("merged epoch has no sealed grant for this Device".into())
    })?;
    let key = grant
        .open(member.device_id, &local_device.x25519_secret())
        .map_err(|error| SyncError::Pairing(format!("open Content Key grant: {error}")))?;
    let ring = ContentKeyRing::single(active.epoch, key);
    Ok(AdoptedNetwork {
        chain,
        ring,
        device_group: device_group.clone(),
        device_list: device_list.clone(),
    })
}

/// Epoch members of `chain`'s active epoch other than `local_device_id`.
pub fn members_excluding(chain: &EpochChain, local_device_id: [u8; 8]) -> Vec<EpochMember> {
    chain
        .active()
        .map(|active| {
            active
                .members
                .iter()
                .filter(|member| member.device_id != local_device_id)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Merge the discarded Device List into the target projection, keeping only
/// rows that are members of the merged epoch.
pub fn merge_device_lists(
    base: &DeviceList,
    extra: &DeviceList,
    member_ids: &[[u8; 8]],
) -> DeviceList {
    let mut merged = base.clone();
    for entry in &extra.devices {
        if !member_ids.contains(&entry.device_id) {
            continue;
        }
        if let Some(record) = extra.name_records.get(&hex::encode(entry.device_id)) {
            merged
                .name_records
                .entry(hex::encode(entry.device_id))
                .or_insert_with(|| record.clone());
        }
        merged.add_device(entry.clone());
    }
    merged
}

/// Namespace-derived merge notice key.
pub fn merge_notice_key(namespace_id: &[u8; 32]) -> Vec<u8> {
    let digest = blake3::hash(namespace_id);
    let mut key = Vec::with_capacity(MERGE_NOTICE_KEY_PREFIX.len() + 64);
    key.extend_from_slice(MERGE_NOTICE_KEY_PREFIX);
    key.extend_from_slice(hex::encode(digest.as_bytes()).as_bytes());
    key
}

pub fn is_merge_notice_entry_key(key: &[u8]) -> bool {
    key.starts_with(MERGE_NOTICE_KEY_PREFIX)
}

pub async fn publish_merge_notice(
    log: &OpaqueReplicaLog,
    namespace_id: &[u8; 32],
    notice: &MergeNotice,
) -> Result<(), SyncError> {
    let body = serde_json::to_vec(notice)?;
    log.append_plaintext_entry(merge_notice_key(namespace_id), &body)
        .await
}

pub async fn read_merge_notice(
    log: &OpaqueReplicaLog,
    namespace_id: &[u8; 32],
) -> Result<Option<MergeNotice>, SyncError> {
    let Some(body) = log
        .read_plaintext_entry(&merge_notice_key(namespace_id))
        .await?
    else {
        return Ok(None);
    };
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(SyncError::from)
}

fn validate_group_against_manifest(
    manifest: &NetworkEpochManifest,
    device_group: &DeviceGroupMetadata,
) -> Result<(), SyncError> {
    if device_group.recovery_public_key != manifest.recovery_public_key {
        return Err(SyncError::Pairing(
            "device group recovery key does not match the target epoch".into(),
        ));
    }
    if device_group.kdf_salt_hex != manifest.kdf_salt_hex || device_group.kdf != manifest.kdf {
        return Err(SyncError::Pairing(
            "device group KDF parameters do not match the target epoch".into(),
        ));
    }
    if device_group.group_name.trim().is_empty() || device_group.short_network_id.trim().is_empty()
    {
        return Err(SyncError::Pairing(
            "target device group is missing its display identity".into(),
        ));
    }
    Ok(())
}

fn validate_extra_member(member: &EpochMember) -> Result<(), SyncError> {
    if member.device_id != member.ed25519_public_key[..8] {
        return Err(SyncError::Pairing(
            "merged Device identity is internally inconsistent".into(),
        ));
    }
    if member.x25519_public_key == [0u8; 32] || member.ed25519_public_key == [0u8; 32] {
        return Err(SyncError::Pairing(
            "merged Device is missing a public key".into(),
        ));
    }
    Ok(())
}
