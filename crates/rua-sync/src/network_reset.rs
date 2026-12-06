//! Device-group reset and voluntary leave.
//!
//! A reset abandons the whole synchronization network: a brand-new namespace,
//! credential, epoch-1 chain, and Content Key ring are built for the local
//! Device while domain data stays exactly where it is. A voluntary leave
//! appends one epoch that no longer lists the leaving Device and seals the new
//! Content Key for every remaining member, so the other Devices follow without
//! being online during the operation.

use crate::crypto::ContentKey;
use crate::device_group_credential::{
    derive_recovery_signing_key, validate_new_credential, Argon2KdfParams, CredentialError,
    DeviceGroupMetadata,
};
use crate::identity::{DeviceIdentity, NetworkSecret};
use crate::network_epoch::{
    initialize_root_epoch, rotate_epoch_without_local_device, ContentKeyRing, EpochChain,
    EpochError, LeavingEpoch, ROOT_EPOCH,
};

/// Everything needed to persist a freshly reset device group.
pub struct ResetGroup {
    pub namespace_secret: NetworkSecret,
    pub chain: EpochChain,
    pub ring: ContentKeyRing,
    pub device_group: DeviceGroupMetadata,
}

impl std::fmt::Debug for ResetGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResetGroup")
            .field("namespace_id", &self.namespace_id_hex())
            .field("device_group", &self.device_group)
            .finish_non_exhaustive()
    }
}

impl ResetGroup {
    pub fn namespace_id_hex(&self) -> String {
        hex::encode(self.namespace_secret.namespace_id().as_bytes())
    }

    pub fn active_epoch(&self) -> u64 {
        ROOT_EPOCH
    }

    pub fn short_network_id(&self) -> &str {
        &self.device_group.short_network_id
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ResetError {
    #[error("device group credential: {0}")]
    Credential(#[from] CredentialError),
    #[error("epoch chain: {0}")]
    Epoch(#[from] EpochError),
}

/// Build a brand-new device group rooted at the local Device.
///
/// Nothing from the previous network is read: the caller tears the old
/// namespace down, then persists this state. The returned epoch-1 manifest is
/// signed by the local Device and by the Recovery key derived from the new
/// password, so the old password can never sign the new group.
pub fn prepare_device_group_reset(
    local_device: &DeviceIdentity,
    group_name: &str,
    password: &str,
    password_confirm: &str,
    kdf: Argon2KdfParams,
    created_at_ms: u64,
) -> Result<ResetGroup, ResetError> {
    let validated = validate_new_credential(group_name, password, password_confirm, kdf)?;
    let root = initialize_root_epoch(
        local_device,
        &validated.recovery_signing_key,
        hex::encode(validated.salt),
        validated.kdf,
        ContentKey::generate(),
    )?;
    Ok(ResetGroup {
        namespace_secret: NetworkSecret::generate(),
        chain: root.chain,
        ring: root.ring,
        device_group: validated.metadata(created_at_ms),
    })
}

#[derive(Debug, thiserror::Error)]
pub enum LeaveError {
    #[error("device group credential: {0}")]
    Credential(#[from] CredentialError),
    #[error("device group password is incorrect")]
    WrongPassword,
    #[error("device group has no other member to keep")]
    LastMember,
    #[error("epoch chain: {0}")]
    Epoch(#[from] EpochError),
}

/// Build the epoch that removes the local Device from the group.
///
/// The password must match the persisted Recovery key, otherwise nothing is
/// produced. The result carries only the extended chain, never the new Content
/// Key: the leaving Device cannot read data written under the new epoch.
pub fn plan_leave_group(
    chain: &EpochChain,
    ring: &ContentKeyRing,
    local_device: &DeviceIdentity,
    device_group: &DeviceGroupMetadata,
    password: &str,
) -> Result<LeavingEpoch, LeaveError> {
    if password.is_empty() {
        return Err(LeaveError::WrongPassword);
    }
    let salt = device_group.salt_bytes()?;
    let recovery = derive_recovery_signing_key(password, &salt, &device_group.kdf)?;
    if recovery.verifying_key().as_bytes() != &device_group.recovery_public_key {
        return Err(LeaveError::WrongPassword);
    }
    if chain.active()?.members.len() <= 1 {
        return Err(LeaveError::LastMember);
    }
    Ok(rotate_epoch_without_local_device(
        chain,
        ring,
        local_device,
        &recovery,
    )?)
}
