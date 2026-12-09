use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::crypto::{ContentKey, SyncKey};
use crate::device_group_credential::DeviceGroupMetadata;
use crate::device_list::{default_friendly_name, DeviceEntry, DeviceList, DeviceNameRecord};
use crate::hlc::HlcTimestamp;
use crate::network_epoch::{ContentKeyRing, EpochChain};
use crate::{SyncError, SyncResult};

static DEVICE_LIST_WRITE_LOCK: Mutex<()> = Mutex::new(());
static EPOCH_STATE_WRITE_LOCK: Mutex<()> = Mutex::new(());

const DEVICE_GROUP_METADATA_FILENAME: &str = "device_group.json";
const NETWORK_EPOCH_CHAIN_FILENAME: &str = "network_epochs.json";
const CONTENT_KEY_RING_FILENAME: &str = "content_keys.json";
const PAIRING_FINALIZATION_FILENAME: &str = "pairing_finalization.json";
const STATE_OWNER_FILENAME: &str = "state_owner.json";

/// Lifecycle of the durable pairing-finalization marker.
///
/// `Pending` is written before the join response returns Paired; `Finalizing`
/// while the background task owns the steps; `Failed` when an attempt stopped
/// and only a manual retry may re-run it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingFinalizationState {
    Pending,
    Finalizing,
    Failed,
}

/// Durable record that sync initialization after pairing has not finished.
///
/// This is a diagnostic and recovery record, never a second membership state:
/// it is orthogonal to the Device List / Device Group membership facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingFinalizationMarker {
    pub state: PairingFinalizationState,
    pub last_phase: Option<String>,
    pub last_error: Option<String>,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
}

impl PairingFinalizationMarker {
    /// Marker written before the Paired response returns.
    pub fn pending() -> Self {
        let now = wall_now_ms();
        Self {
            state: PairingFinalizationState::Pending,
            last_phase: None,
            last_error: None,
            started_at_ms: now,
            updated_at_ms: now,
        }
    }

    /// Same attempt, now entering `phase`.
    pub fn entering(&self, phase: &str) -> Self {
        Self {
            state: PairingFinalizationState::Finalizing,
            last_phase: Some(phase.to_owned()),
            last_error: None,
            started_at_ms: self.started_at_ms,
            updated_at_ms: wall_now_ms(),
        }
    }

    /// Same attempt, stopped with `error` in `phase`.
    pub fn failed(&self, phase: Option<&str>, error: impl Into<String>) -> Self {
        Self {
            state: PairingFinalizationState::Failed,
            last_phase: phase
                .map(str::to_owned)
                .or_else(|| self.last_phase.clone()),
            last_error: Some(error.into()),
            started_at_ms: self.started_at_ms,
            updated_at_ms: wall_now_ms(),
        }
    }
}

/// Ownership stamp for the rebuildable half of the local sync state.
///
/// `sync/blobs`, `sync/iroh-docs`, `sync/sync-state.sqlite`, `sync/snapshots`
/// and the cursors/repair bookkeeping all describe exactly one membership
/// identity. When a Device joins again with a different Device identity (or a
/// different Network Secret generation) those artifacts are residue from the
/// previous membership: replaying them onto the new identity leaves the replica
/// log unreadable and the inbound inbox permanently dormant.
///
/// This record is a diagnostic/ownership stamp, never a membership fact. It is
/// written once the join has a new identity and removed when the local sync
/// state is torn down, so a missing record plus persisted state also means
/// "unknown owner" and must be rebuilt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStateOwner {
    /// Local Device id (hex) the rebuildable state was created for.
    pub device_id_short: String,
    /// Fingerprint of the Network Secret generation (its namespace id, hex).
    /// This changes when the namespace secret changes, not on every epoch
    /// rotation of the same network.
    pub namespace_fingerprint: String,
    pub created_at_ms: u64,
}

impl SyncStateOwner {
    pub fn new(
        device_id_short: impl Into<String>,
        namespace_fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            device_id_short: device_id_short.into(),
            namespace_fingerprint: namespace_fingerprint.into(),
            created_at_ms: wall_now_ms(),
        }
    }

    /// Fingerprint a Network Secret generation for [`SyncStateOwner`].
    pub fn namespace_fingerprint(secret: &crate::identity::NetworkSecret) -> String {
        hex::encode(secret.namespace_id().as_bytes())
    }

    pub fn matches(&self, device_id_short: &str, namespace_fingerprint: &str) -> bool {
        self.device_id_short == device_id_short
            && self.namespace_fingerprint == namespace_fingerprint
    }
}

#[derive(Debug, Clone)]
pub struct SyncControlStore {
    sync_dir: PathBuf,
}

impl SyncControlStore {
    pub fn from_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self {
            sync_dir: data_dir.as_ref().join("sync"),
        }
    }

    pub fn from_sync_dir(sync_dir: impl AsRef<Path>) -> Self {
        Self {
            sync_dir: sync_dir.as_ref().to_path_buf(),
        }
    }

    pub fn enabled_path(&self) -> PathBuf {
        self.sync_dir.join("enabled")
    }

    pub fn read_enabled(&self) -> bool {
        std::fs::read_to_string(self.enabled_path())
            .map(|content| content.trim() == "true")
            .unwrap_or(false)
    }

    pub fn write_enabled(&self, enabled: bool) -> SyncResult<()> {
        atomic_write(
            self.enabled_path(),
            if enabled { b"true" } else { b"false" },
        )?;
        Ok(())
    }

    pub fn device_list_path(&self) -> PathBuf {
        self.sync_dir.join("device_list.json")
    }

    pub fn read_device_list(&self) -> SyncResult<DeviceList> {
        read_device_list_file(&self.device_list_path())
    }

    pub fn write_device_list(&self, device_list: &DeviceList) -> SyncResult<()> {
        write_device_list_file(self.device_list_path(), device_list)
    }

    /// Commit the projection and its revision together, even without a bound network.
    ///
    /// Returns `Ok(None)` when the target is not a known member: renaming an
    /// unknown remote Device must never create a member row.
    pub fn commit_device_name(
        &self,
        device_id: &[u8; 8],
        friendly_name: &str,
        author: [u8; 8],
    ) -> SyncResult<Option<DeviceNameRecord>> {
        update_device_list_file(&self.device_list_path(), |list| {
            if !list.contains_device(device_id) {
                return Ok((None, false));
            }
            let record = commit_name_fact(list, device_id, friendly_name, author)?;
            Ok((Some(record), true))
        })
    }

    /// Commit the local Device's own name, materializing its projection row
    /// when sync is enabled but the Device has not been paired yet.
    ///
    /// Only call this for the real local Device identity; the caller decides
    /// that, and unknown remote identities keep using `commit_device_name`,
    /// which never creates membership.
    pub fn commit_local_device_name(
        &self,
        device_id: &[u8; 8],
        public_key: &[u8; 32],
        friendly_name: &str,
    ) -> SyncResult<DeviceNameRecord> {
        update_device_list_file(&self.device_list_path(), |list| {
            if !list.contains_device(device_id) {
                list.add_device(DeviceEntry {
                    device_id: *device_id,
                    public_key: *public_key,
                    label: std::env::consts::OS.to_string(),
                    friendly_name: default_friendly_name(std::env::consts::OS, public_key),
                    added_at_ms: wall_now_ms(),
                    last_seen_ms: 0,
                    direct_addrs: Vec::new(),
                });
            }
            Ok((
                commit_name_fact(list, device_id, friendly_name, *device_id)?,
                true,
            ))
        })
    }

    pub fn remove_device_list(&self) -> SyncResult<()> {
        remove_file_if_exists(&self.device_list_path())
    }

    // ---- Device group credential and epoch state -------------------------

    pub fn device_group_path(&self) -> PathBuf {
        self.sync_dir.join(DEVICE_GROUP_METADATA_FILENAME)
    }

    pub fn read_device_group(&self) -> SyncResult<Option<DeviceGroupMetadata>> {
        read_json_file_optional(&self.device_group_path())
    }

    pub fn write_device_group(&self, metadata: &DeviceGroupMetadata) -> SyncResult<()> {
        write_json_file(self.device_group_path(), metadata)
    }

    pub fn remove_device_group(&self) -> SyncResult<()> {
        remove_file_if_exists(&self.device_group_path())
    }

    pub fn epoch_chain_path(&self) -> PathBuf {
        self.sync_dir.join(NETWORK_EPOCH_CHAIN_FILENAME)
    }

    pub fn read_epoch_chain(&self) -> SyncResult<Option<EpochChain>> {
        read_json_file_optional(&self.epoch_chain_path())
    }

    pub fn write_epoch_chain(&self, chain: &EpochChain) -> SyncResult<()> {
        write_json_file(self.epoch_chain_path(), chain)
    }

    pub fn remove_epoch_chain(&self) -> SyncResult<()> {
        remove_file_if_exists(&self.epoch_chain_path())
    }

    pub fn content_key_ring_path(&self) -> PathBuf {
        self.sync_dir.join(CONTENT_KEY_RING_FILENAME)
    }

    pub fn read_content_key_ring(&self) -> SyncResult<Option<ContentKeyRing>> {
        read_json_file_optional(&self.content_key_ring_path())
    }

    /// Persist the Content Key ring with owner-only permissions.
    pub fn write_content_key_ring(&self, ring: &ContentKeyRing) -> SyncResult<()> {
        let _guard = EPOCH_STATE_WRITE_LOCK
            .lock()
            .map_err(|_| SyncError::Store("epoch state write lock poisoned".into()))?;
        let bytes = serde_json::to_vec_pretty(ring)?;
        atomic_write_private(self.content_key_ring_path(), &bytes)?;
        Ok(())
    }

    pub fn remove_content_key_ring(&self) -> SyncResult<()> {
        remove_file_if_exists(&self.content_key_ring_path())
    }

    /// Load the ring, creating a random epoch-1 ring when none exists yet.
    ///
    /// The random key is the normal creation path for a bare network bind; it
    /// is never derived from the namespace secret.
    pub fn ensure_content_key_ring(&self) -> SyncResult<ContentKeyRing> {
        let _guard = EPOCH_STATE_WRITE_LOCK
            .lock()
            .map_err(|_| SyncError::Store("epoch state write lock poisoned".into()))?;
        if let Some(ring) =
            read_json_file_optional::<ContentKeyRing>(&self.content_key_ring_path())?
        {
            return Ok(ring);
        }
        let ring = ContentKeyRing::generate_root();
        let bytes = serde_json::to_vec_pretty(&ring)?;
        atomic_write_private(self.content_key_ring_path(), &bytes)?;
        Ok(ring)
    }

    pub fn read_active_content_key(&self) -> SyncResult<Option<ContentKey>> {
        Ok(self
            .read_content_key_ring()?
            .and_then(|ring| ring.active_content_key().cloned()))
    }

    pub fn read_active_sync_key(&self) -> SyncResult<Option<SyncKey>> {
        Ok(self
            .read_content_key_ring()?
            .and_then(|ring| ring.active_sync_key()))
    }

    // ---- Sync state ownership -------------------------------------------

    pub fn state_owner_path(&self) -> PathBuf {
        self.sync_dir.join(STATE_OWNER_FILENAME)
    }

    pub fn read_state_owner(&self) -> SyncResult<Option<SyncStateOwner>> {
        read_json_file_optional(&self.state_owner_path())
    }

    pub fn write_state_owner(&self, owner: &SyncStateOwner) -> SyncResult<()> {
        write_json_file(self.state_owner_path(), owner)
    }

    pub fn remove_state_owner(&self) -> SyncResult<()> {
        remove_file_if_exists(&self.state_owner_path())
    }

    /// True when state that a bound sync runtime created already exists.
    ///
    /// A clean Device that only enabled the Sync flag has an (empty)
    /// `sync-state.sqlite` and a `snapshots/` directory, so neither counts:
    /// only a previously bound runtime writes `blobs/` or `iroh-docs/`.
    pub fn has_persisted_sync_runtime_state(&self) -> bool {
        self.sync_dir.join("blobs").exists() || self.sync_dir.join("iroh-docs").exists()
    }

    // ---- Pairing finalization -------------------------------------------

    pub fn pairing_finalization_path(&self) -> PathBuf {
        self.sync_dir.join(PAIRING_FINALIZATION_FILENAME)
    }

    pub fn read_pairing_finalization(&self) -> SyncResult<Option<PairingFinalizationMarker>> {
        read_json_file_optional(&self.pairing_finalization_path())
    }

    pub fn write_pairing_finalization(&self, marker: &PairingFinalizationMarker) -> SyncResult<()> {
        write_json_file(self.pairing_finalization_path(), marker)
    }

    pub fn remove_pairing_finalization(&self) -> SyncResult<()> {
        remove_file_if_exists(&self.pairing_finalization_path())
    }

    /// Ensure the ring exists and return the active epoch's SyncKey.
    pub fn ensure_active_sync_key(&self) -> SyncResult<SyncKey> {
        self.ensure_content_key_ring()?
            .active_sync_key()
            .ok_or_else(|| SyncError::Store("content key ring has no active epoch".into()))
    }
}

fn commit_name_fact(
    list: &mut DeviceList,
    device_id: &[u8; 8],
    friendly_name: &str,
    author: [u8; 8],
) -> SyncResult<DeviceNameRecord> {
    let id = hex::encode(device_id);
    let mut record = list.name_records.get(&id).cloned().unwrap_or_default();
    let previous = HlcTimestamp::from_sortable_bytes(&record.revision);
    let wall_ms = wall_now_ms();
    let (wall_ms, counter) = if wall_ms > previous.wall_ms {
        (wall_ms, 0)
    } else if let Some(counter) = previous.counter.checked_add(1) {
        (previous.wall_ms, counter)
    } else {
        (
            previous
                .wall_ms
                .checked_add(1)
                .ok_or_else(|| SyncError::Store("device name revision exhausted".into()))?,
            0,
        )
    };
    record.friendly_name = friendly_name.to_owned();
    record.revision = HlcTimestamp {
        wall_ms,
        counter,
        device_id: author,
    }
    .to_sortable_bytes();
    list.rename_device(device_id, friendly_name);
    list.name_records.insert(id, record.clone());
    Ok(record)
}

fn wall_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn read_device_list_file(path: &Path) -> SyncResult<DeviceList> {
    update_device_list_file(path, |list| Ok((list.clone(), false)))
}

fn read_device_list_file_raw(path: &Path) -> SyncResult<DeviceList> {
    if !path.exists() {
        return Ok(DeviceList::default());
    }
    let content = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&content)?)
}

pub fn write_device_list_file(path: impl AsRef<Path>, device_list: &DeviceList) -> SyncResult<()> {
    let _guard = DEVICE_LIST_WRITE_LOCK
        .lock()
        .map_err(|_| SyncError::Store("device list write lock poisoned".into()))?;
    write_json_file(path, device_list)
}

pub(crate) fn update_device_list_file<T>(
    path: &Path,
    update: impl FnOnce(&mut DeviceList) -> SyncResult<(T, bool)>,
) -> SyncResult<T> {
    let _guard = DEVICE_LIST_WRITE_LOCK
        .lock()
        .map_err(|_| SyncError::Store("device list write lock poisoned".into()))?;
    let mut list = read_device_list_file_raw(path)?;
    let (result, changed) = update(&mut list)?;
    if changed {
        write_json_file(path, &list)?;
    }
    Ok(result)
}

pub fn write_json_file(path: impl AsRef<Path>, value: &impl Serialize) -> SyncResult<()> {
    let bytes = serde_json::to_vec_pretty(value)?;
    atomic_write(path, &bytes)?;
    Ok(())
}

fn read_json_file_optional<T: DeserializeOwned>(path: &Path) -> SyncResult<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    let content = std::fs::read_to_string(path)?;
    Ok(Some(serde_json::from_str(&content)?))
}

fn atomic_write_private(path: impl AsRef<Path>, bytes: &[u8]) -> std::io::Result<()> {
    let path = path.as_ref();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let tmp_path = tmp_path_for(path);
    {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp_path, path)?;
    sync_parent_dir(parent)?;
    Ok(())
}

pub fn atomic_write(path: impl AsRef<Path>, bytes: &[u8]) -> std::io::Result<()> {
    let path = path.as_ref();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let tmp_path = tmp_path_for(path);
    {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp_path, path)?;
    sync_parent_dir(parent)?;
    Ok(())
}

#[cfg(unix)]
fn sync_parent_dir(parent: &Path) -> std::io::Result<()> {
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    std::fs::File::open(parent)?.sync_all()
}

#[cfg(not(unix))]
fn sync_parent_dir(_parent: &Path) -> std::io::Result<()> {
    Ok(())
}

pub fn remove_file_if_exists(path: &Path) -> SyncResult<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn tmp_path_for(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("sync-control");
    path.with_file_name(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ))
}
