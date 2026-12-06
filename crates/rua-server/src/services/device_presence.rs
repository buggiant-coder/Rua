use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use rua_device_network::{
    DeviceConnectivityState, DeviceSessionInterest, DeviceSessionManager, PresenceRetryPolicy,
};
use rua_sync::identity::DeviceIdentity;
use rua_sync::power_policy::{LoadedSyncPowerPolicy, SyncPowerPolicyMode, SyncRuntimeHostProfile};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::device_session_access::DeviceNetworkAccess;

/// Upper/lower bounds for a UI Demand Lease TTL.
pub const LEASE_TTL_MIN_MS: u64 = 5_000;
pub const LEASE_TTL_MAX_MS: u64 = 600_000;

/// Default bound for Global Presence and non-`execution_target` UI demand.
pub const MAX_PRESENCE_DEVICES: usize = 32;

/// Maximum number of Device Sessions dialed concurrently by one reconcile pass.
pub const PRESENCE_DIAL_CONCURRENCY: usize = 4;

/// Upper bound of the random stagger applied between background dial batches.
const PRESENCE_DIAL_JITTER_MAX_MS: u64 = 50;

/// Why a UI surface is holding a Presence Demand Lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseReason {
    DevicePicker,
    SyncPage,
    ExecutionTarget,
}

/// One idempotent, expiring UI Demand Lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceLease {
    pub reason: LeaseReason,
    pub device_ids: Vec<String>,
    pub expires_at_ms: u64,
}

/// Serializable projection of a lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PresenceLeaseView {
    pub lease_id: String,
    pub reason: LeaseReason,
    pub device_ids: Vec<String>,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresenceLeaseError {
    InvalidLeaseId(String),
}

impl std::fmt::Display for PresenceLeaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidLeaseId(detail) => write!(f, "invalid lease_id: {detail}"),
        }
    }
}

impl std::error::Error for PresenceLeaseError {}

pub fn clamp_lease_ttl(ttl_ms: u64) -> u64 {
    ttl_ms.clamp(LEASE_TTL_MIN_MS, LEASE_TTL_MAX_MS)
}

/// Server-owned Global Presence and UI Demand Lease demand.
///
/// The service keeps one `DeviceSessionInterest` per eligible paired Device and
/// drops the matching interest when the Device leaves the desired set. Request
/// paths never create Device Sessions by themselves: only Global Presence or an
/// active Presence Demand Lease can retain demand.
pub struct DevicePresenceService {
    data_dir: PathBuf,
    profile: SyncRuntimeHostProfile,
    sync_device: Arc<RwLock<Option<Arc<DeviceIdentity>>>>,
    device_network: Arc<DeviceNetworkAccess>,
    sync_enabled: Arc<AtomicBool>,
    global_presence: AtomicBool,
    interests: Mutex<HashMap<String, DeviceSessionInterest>>,
    leases: Mutex<HashMap<String, PresenceLease>>,
    reconcile_lock: Mutex<()>,
    retain_failures: AtomicU64,
    last_error: std::sync::Mutex<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DevicePresenceDiagnostics {
    pub global_presence: bool,
    pub host_profile: SyncRuntimeHostProfile,
    pub desired_peers: Vec<String>,
    pub interests: Vec<String>,
    pub leases: Vec<PresenceLeaseView>,
    pub retain_failures: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl DevicePresenceService {
    pub fn new(
        data_dir: PathBuf,
        profile: SyncRuntimeHostProfile,
        sync_device: Arc<RwLock<Option<Arc<DeviceIdentity>>>>,
        device_network: Arc<DeviceNetworkAccess>,
        sync_enabled: Arc<AtomicBool>,
    ) -> Self {
        // Desktop and headless hosts keep Global Presence on for as long as the
        // resident runtime is ready; mobile activates it from the APK lifecycle
        // and tests activate it explicitly. The eligibility check below still
        // ignores every peer until the runtime is actually installed.
        let initially_active = matches!(
            profile,
            SyncRuntimeHostProfile::Desktop | SyncRuntimeHostProfile::Headless
        );
        Self {
            data_dir,
            profile,
            sync_device,
            device_network,
            sync_enabled,
            global_presence: AtomicBool::new(initially_active),
            interests: Mutex::new(HashMap::new()),
            leases: Mutex::new(HashMap::new()),
            reconcile_lock: Mutex::new(()),
            retain_failures: AtomicU64::new(0),
            last_error: std::sync::Mutex::new(None),
        }
    }

    pub fn host_profile(&self) -> SyncRuntimeHostProfile {
        self.profile
    }

    pub fn global_presence(&self) -> bool {
        self.global_presence.load(Ordering::SeqCst)
    }

    pub async fn set_global_presence(&self, active: bool) {
        let was_active = self.global_presence.swap(active, Ordering::SeqCst);
        if active && !was_active {
            // Foreground resume / Power Saver exit restarts failed Devices
            // without waiting for the next periodic reconcile.
            self.retry_interested_peers(None).await;
        }
    }

    /// Restart failed Presence attempts after a host network change.
    pub async fn on_network_change(&self) {
        self.retry_interested_peers(None).await;
    }

    /// Creates or refreshes one idempotent UI Demand Lease.
    ///
    /// Device ids that are not an eligible paired peer (local, unknown, or
    /// revoked) are dropped. Repeated calls with the same `lease_id` replace
    /// the device set and renew the TTL instead of accumulating demand.
    pub async fn upsert_lease(
        &self,
        lease_id: &str,
        reason: LeaseReason,
        device_ids: Vec<String>,
        ttl_ms: u64,
    ) -> Result<PresenceLeaseView, PresenceLeaseError> {
        let lease_id = lease_id.trim();
        if lease_id.is_empty() || lease_id.len() > 200 {
            return Err(PresenceLeaseError::InvalidLeaseId(
                "lease_id must be 1..=200 characters".to_string(),
            ));
        }
        let eligible = self.eligible_peers().unwrap_or_default();
        let mut accepted = device_ids
            .into_iter()
            .map(|device_id| device_id.trim().to_string())
            .filter(|device_id| eligible.contains(device_id))
            .collect::<Vec<_>>();
        accepted.sort();
        accepted.dedup();

        let ttl_ms = clamp_lease_ttl(ttl_ms);
        let expires_at_ms = now_ms().saturating_add(ttl_ms);
        let view = PresenceLeaseView {
            lease_id: lease_id.to_string(),
            reason,
            device_ids: accepted.clone(),
            expires_at_ms,
        };
        let lease = PresenceLease {
            reason,
            device_ids: accepted.clone(),
            expires_at_ms,
        };
        let previous = self.leases.lock().await.insert(lease_id.to_string(), lease);
        let demand_changed = previous
            .as_ref()
            .map(|previous| previous.device_ids != accepted)
            .unwrap_or(true);
        if demand_changed && !accepted.is_empty() {
            // A new or widened UI lease restarts Devices that Power Saver
            // stopped after an initial failure.
            self.retry_interested_peers(Some(&accepted)).await;
        }
        Ok(view)
    }

    /// Releases one lease. Returns whether the lease existed, so DELETE stays
    /// idempotent for multiple UI tabs or retries.
    pub async fn release_lease(&self, lease_id: &str) -> bool {
        self.leases.lock().await.remove(lease_id.trim()).is_some()
    }

    /// Reconciles presence after pairing or a Device List apply changed which
    /// peers are eligible. A newly paired Device joins an active Global
    /// Presence without restarting the resident runtime.
    pub async fn on_device_list_changed(&self) {
        self.reconcile().await;
    }

    /// Drops demand for revoked Devices. A full network revocation releases
    /// every lease and interest; otherwise the next reconcile prunes peers that
    /// are no longer eligible.
    pub async fn on_revocation_changed(&self) {
        let sync_dir = self.data_dir.join("sync");
        if device_list_revoked(&sync_dir) {
            self.release_all().await;
        } else {
            self.reconcile().await;
        }
    }

    /// Aligns retained Device Session demand with the current desired set.
    ///
    /// Global Presence and non-target UI leases are capped at
    /// [`MAX_PRESENCE_DEVICES`]. Background dialing runs in batches of at most
    /// [`PRESENCE_DIAL_CONCURRENCY`] with random jitter; an interactive UI
    /// lease bypasses that stagger so the picker starts immediately. A missing
    /// runtime, an unreadable Device List, or a single failed `retain_peer` is
    /// recorded and retried on the next reconcile; it never panics and never
    /// aborts the whole pass.
    pub async fn reconcile(&self) {
        let _reconcile = self.reconcile_lock.lock().await;
        let eligible = match self.eligible_peers() {
            Ok(eligible) => eligible,
            Err(error) => {
                self.record_error(error);
                return;
            }
        };
        {
            // Expired leases and Devices that left the eligible set (unpair,
            // revocation, Device List removal) must not keep demand alive.
            let mut leases = self.leases.lock().await;
            let now = now_ms();
            leases.retain(|_, lease| lease.expires_at_ms > now);
            for lease in leases.values_mut() {
                lease.device_ids.retain(|peer| eligible.contains(peer));
            }
        }
        let desired = match self.desired_presence_devices() {
            Ok(desired) => desired,
            Err(error) => {
                self.record_error(error);
                return;
            }
        };

        {
            let mut interests = self.interests.lock().await;
            interests.retain(|peer, _| desired.contains(peer));
        }
        if desired.is_empty() {
            self.clear_error_if_settled();
            return;
        }

        let Some(manager) = self.session_manager().await else {
            self.record_error("Device Network Runtime is unavailable".to_string());
            return;
        };
        // UI leases are scheduled ahead of background Global Presence so a
        // device-picker request never waits behind the dial queue.
        let interactive = self.interactive_peers();
        let mut scheduling = Vec::with_capacity(desired.len());
        scheduling.extend(
            desired
                .iter()
                .filter(|peer| interactive.contains(*peer))
                .cloned(),
        );
        scheduling.extend(
            desired
                .iter()
                .filter(|peer| !interactive.contains(*peer))
                .cloned(),
        );
        for batch in scheduling.chunks(PRESENCE_DIAL_CONCURRENCY) {
            let background_batch = batch.iter().all(|peer| !interactive.contains(peer));
            if background_batch {
                // Stagger background dialing so opening the app does not
                // produce a synchronized dial storm.
                let jitter_ms = rand::random::<u64>() % PRESENCE_DIAL_JITTER_MAX_MS;
                tokio::time::sleep(std::time::Duration::from_millis(jitter_ms)).await;
            }
            let retains = batch.iter().map(|peer| {
                let manager = manager.clone();
                let peer = peer.clone();
                let policy = self.retry_policy_for(&peer);
                async move {
                    (
                        peer.clone(),
                        manager.retain_peer_with_policy(&peer, policy).await,
                    )
                }
            });
            for (peer, result) in futures::future::join_all(retains).await {
                match result {
                    Ok(interest) => {
                        // Demand may have been released (lease DELETE, Global
                        // Presence off, sync disabled) while the peer address
                        // was resolving. Do not resurrect it behind the caller.
                        let still_desired = self
                            .desired_presence_devices()
                            .map(|desired| desired.contains(&peer))
                            .unwrap_or(false);
                        if !still_desired {
                            drop(interest);
                            continue;
                        }
                        let mut interests = self.interests.lock().await;
                        if let std::collections::hash_map::Entry::Vacant(entry) =
                            interests.entry(peer)
                        {
                            entry.insert(interest);
                        } else {
                            // Existing demand: the acquire above hot-swapped the
                            // retry policy and address; release the extra count.
                            drop(interest);
                        }
                    }
                    Err(error) => {
                        self.retain_failures.fetch_add(1, Ordering::SeqCst);
                        self.record_error(format!(
                            "retain Device Session interest for {peer}: {error}"
                        ));
                    }
                }
            }
        }
        self.clear_error_if_settled();
    }

    /// Effective Power Saver means background demand must not keep dialing a
    /// Device that is unreachable.
    fn effective_power_saver(&self) -> bool {
        LoadedSyncPowerPolicy::load(&self.data_dir, self.profile)
            .map(|loaded| loaded.effective_policy.mode == SyncPowerPolicyMode::PowerSaver)
            .unwrap_or(false)
    }

    fn has_active_lease_for(&self, peer: &str) -> bool {
        let now = now_ms();
        self.leases
            .try_lock()
            .map(|leases| {
                leases.values().any(|lease| {
                    lease.expires_at_ms > now && lease.device_ids.iter().any(|id| id == peer)
                })
            })
            .unwrap_or(false)
    }

    fn retry_policy_for(&self, peer: &str) -> PresenceRetryPolicy {
        if self.effective_power_saver() && !self.has_active_lease_for(peer) {
            PresenceRetryPolicy::StopAfterInitialFailure
        } else {
            PresenceRetryPolicy::KeepRetrying
        }
    }

    /// Explicitly retry retained, still-desired Devices that are not connected.
    /// `only` limits the pass to peers touched by a new UI lease.
    async fn retry_interested_peers(&self, only: Option<&[String]>) {
        let Some(manager) = self.session_manager().await else {
            return;
        };
        let desired = self.desired_presence_devices().unwrap_or_default();
        let peers = {
            let interests = self.interests.lock().await;
            interests
                .keys()
                .filter(|peer| desired.iter().any(|desired| desired == *peer))
                .filter(|peer| only.is_none_or(|only| only.contains(peer)))
                .cloned()
                .collect::<Vec<_>>()
        };
        for peer in peers {
            if matches!(
                manager.connectivity_state(&peer),
                Ok(DeviceConnectivityState::Connected)
            ) {
                continue;
            }
            if let Err(error) = manager.retry_peer(&peer).await {
                tracing::debug!(peer = %peer, error = %error, "Device Presence retry skipped");
            }
        }
    }

    /// Releases every retained interest and UI lease; pending establishment is
    /// canceled by `DeviceSessionInterest`'s drop semantics.
    pub async fn release_all(&self) {
        let _reconcile = self.reconcile_lock.lock().await;
        self.interests.lock().await.clear();
        self.leases.lock().await.clear();
    }

    pub fn diagnostics(&self) -> DevicePresenceDiagnostics {
        let interests = self
            .interests
            .try_lock()
            .map(|interests| {
                let mut peers = interests.keys().cloned().collect::<Vec<_>>();
                peers.sort();
                peers
            })
            .unwrap_or_default();
        let leases = self
            .leases
            .try_lock()
            .map(|leases| {
                let now = now_ms();
                let mut views = leases
                    .iter()
                    .filter(|(_, lease)| lease.expires_at_ms > now)
                    .map(|(lease_id, lease)| PresenceLeaseView {
                        lease_id: lease_id.clone(),
                        reason: lease.reason,
                        device_ids: lease.device_ids.clone(),
                        expires_at_ms: lease.expires_at_ms,
                    })
                    .collect::<Vec<_>>();
                views.sort_by(|left, right| left.lease_id.cmp(&right.lease_id));
                views
            })
            .unwrap_or_default();
        let desired_peers = self.desired_presence_devices().unwrap_or_default();
        let last_error = self
            .last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        DevicePresenceDiagnostics {
            global_presence: self.global_presence(),
            host_profile: self.profile,
            desired_peers,
            interests,
            leases,
            retain_failures: self.retain_failures.load(Ordering::SeqCst),
            last_error,
        }
    }

    /// Paired peers eligible for demand, independent of whether Global Presence
    /// is currently on. Leases intersect with this set, so local/unpaired or
    /// revoked ids can never retain a Device Session.
    fn eligible_peers(&self) -> Result<Vec<String>, String> {
        if !self.sync_enabled.load(Ordering::SeqCst) {
            return Ok(Vec::new());
        }
        let sync_dir = self.data_dir.join("sync");
        let local_device_id = self
            .sync_device
            .read()
            .map_err(|_| "local Device identity lock is poisoned".to_string())?
            .as_ref()
            .map(|device| device.device_id_short());
        let Some(local_device_id) = local_device_id else {
            // Without a local identity we cannot distinguish self from peers.
            return Ok(Vec::new());
        };
        let device_list = match rua_sync::control_store::SyncControlStore::from_sync_dir(&sync_dir)
            .read_device_list()
        {
            Ok(device_list) => device_list,
            Err(_) => return Ok(Vec::new()),
        };
        if device_list_revoked(&sync_dir) {
            return Ok(Vec::new());
        }
        let mut peers = device_list
            .devices
            .iter()
            .filter(|entry| entry.device_id != local_device_id)
            .map(|entry| hex::encode(entry.device_id))
            .collect::<Vec<_>>();
        peers.sort();
        peers.dedup();
        Ok(peers)
    }

    /// Global Presence ∪ live UI Demand Leases, intersected with eligibility and
    /// bounded by [`MAX_PRESENCE_DEVICES`] for every demand source except an
    /// `execution_target` lease, whose Devices are always retained.
    fn desired_presence_devices(&self) -> Result<Vec<String>, String> {
        let eligible = self.eligible_peers()?;
        if eligible.is_empty() {
            return Ok(Vec::new());
        }
        let mut target_peers = Vec::new();
        let mut background_peers = Vec::new();
        if self.global_presence.load(Ordering::SeqCst) {
            background_peers.extend(eligible.iter().cloned());
        }
        let now = now_ms();
        if let Ok(leases) = self.leases.try_lock() {
            for lease in leases.values().filter(|lease| lease.expires_at_ms > now) {
                let is_target = lease.reason == LeaseReason::ExecutionTarget;
                for device_id in &lease.device_ids {
                    if !eligible.contains(device_id) {
                        continue;
                    }
                    if is_target {
                        if !target_peers.contains(device_id) {
                            target_peers.push(device_id.clone());
                        }
                    } else if !target_peers.contains(device_id)
                        && !background_peers.contains(device_id)
                    {
                        background_peers.push(device_id.clone());
                    }
                }
            }
        }
        background_peers.retain(|peer| !target_peers.contains(peer));
        let mut desired = self.order_by_presence_priority(&target_peers);
        desired.extend(
            self.order_by_presence_priority(&background_peers)
                .into_iter()
                .take(MAX_PRESENCE_DEVICES),
        );
        Ok(desired)
    }

    /// Stable Presence priority: most recent successful Sync first, then most
    /// recently added/seen, then Device ID hex. An `execution_target` is
    /// ordered separately by its caller and never capped.
    fn order_by_presence_priority(&self, peers: &[String]) -> Vec<String> {
        if peers.is_empty() {
            return Vec::new();
        }
        let mut rank: HashMap<String, (u64, u64)> = HashMap::new();
        let self_public_key = self.sync_device.read().ok().and_then(|identity| {
            identity
                .as_ref()
                .map(|device| *device.public_key().as_bytes())
        });
        if let Some(self_public_key) = self_public_key {
            let diagnostics = crate::sync_peer_directory::load_peer_health_diagnostics(
                &self.data_dir.join("sync"),
                &self_public_key,
            );
            for entry in diagnostics.peers {
                rank.insert(
                    entry.device_id_hex,
                    (
                        entry.last_success_ms.unwrap_or(0),
                        entry.last_seen_or_added_ms,
                    ),
                );
            }
        }
        let mut ordered = peers.to_vec();
        ordered.sort_by(|left, right| {
            let (left_success, left_seen) = rank.get(left).copied().unwrap_or((0, 0));
            let (right_success, right_seen) = rank.get(right).copied().unwrap_or((0, 0));
            right_success
                .cmp(&left_success)
                .then_with(|| right_seen.cmp(&left_seen))
                .then_with(|| left.cmp(right))
        });
        ordered
    }

    /// Device ids held by any live UI Demand Lease, including the execution
    /// target. These bypass the staggered background dial queue.
    fn interactive_peers(&self) -> std::collections::HashSet<String> {
        let now = now_ms();
        self.leases
            .try_lock()
            .map(|leases| {
                leases
                    .values()
                    .filter(|lease| lease.expires_at_ms > now)
                    .flat_map(|lease| lease.device_ids.iter().cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn session_manager(&self) -> Option<DeviceSessionManager> {
        self.device_network
            .lock()
            .await
            .as_ref()
            .map(|runtime| runtime.session_manager().clone())
    }

    fn record_error(&self, error: String) {
        tracing::warn!(error = %error, "Device Presence reconcile failed");
        *self
            .last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
    }

    fn clear_error_if_settled(&self) {
        let settled = self
            .desired_presence_devices()
            .map(|desired| {
                let interests = self.interests.try_lock();
                match interests {
                    Ok(interests) => desired.iter().all(|peer| interests.contains_key(peer)),
                    Err(_) => false,
                }
            })
            .unwrap_or(false);
        if settled {
            *self
                .last_error
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

fn device_list_revoked(sync_dir: &std::path::Path) -> bool {
    let Ok(content) = std::fs::read_to_string(sync_dir.join("revocation_state.json")) else {
        return false;
    };
    serde_json::from_str::<rua_sync::revocation::RevocationDetector>(&content)
        .map(|detector| detector.is_revoked())
        .unwrap_or(false)
}
