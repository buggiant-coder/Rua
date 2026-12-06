use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use rua_device_network::{DeviceSessionInterest, DeviceSessionManager};
use rua_sync::identity::DeviceIdentity;
use rua_sync::power_policy::SyncRuntimeHostProfile;
use serde::Serialize;
use tokio::sync::Mutex;

use super::device_session_access::DeviceNetworkAccess;

/// Server-owned Global Presence demand.
///
/// The service keeps one `DeviceSessionInterest` per eligible paired Device and
/// drops the matching interest when the Device leaves the desired set. Request
/// paths never create Device Sessions by themselves: only an active Global
/// Presence (or a future Presence Demand Lease) can retain demand.
pub struct DevicePresenceService {
    data_dir: PathBuf,
    profile: SyncRuntimeHostProfile,
    sync_device: Arc<RwLock<Option<Arc<DeviceIdentity>>>>,
    device_network: Arc<DeviceNetworkAccess>,
    sync_enabled: Arc<AtomicBool>,
    global_presence: AtomicBool,
    interests: Mutex<HashMap<String, DeviceSessionInterest>>,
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
        self.global_presence.store(active, Ordering::SeqCst);
    }

    /// Aligns retained Device Session demand with the current desired set.
    ///
    /// A missing runtime, an unreadable Device List, or a single failed
    /// `retain_peer` is recorded and retried on the next reconcile; it never
    /// panics and never aborts the whole pass.
    pub async fn reconcile(&self) {
        let _reconcile = self.reconcile_lock.lock().await;
        let desired = match self.desired_peers() {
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
        let missing = {
            let interests = self.interests.lock().await;
            desired
                .iter()
                .filter(|peer| !interests.contains_key(*peer))
                .cloned()
                .collect::<Vec<_>>()
        };
        if missing.is_empty() {
            self.clear_error_if_settled();
            return;
        }

        let Some(manager) = self.session_manager().await else {
            self.record_error("Device Network Runtime is unavailable".to_string());
            return;
        };
        for peer in missing {
            match manager.retain_peer(&peer).await {
                Ok(interest) => {
                    // Presence may have been switched off while the peer address
                    // was resolving. Do not resurrect demand behind the caller.
                    if !self.global_presence.load(Ordering::SeqCst)
                        || !self.sync_enabled.load(Ordering::SeqCst)
                    {
                        drop(interest);
                        continue;
                    }
                    self.interests.lock().await.insert(peer, interest);
                }
                Err(error) => {
                    self.retain_failures.fetch_add(1, Ordering::SeqCst);
                    self.record_error(format!(
                        "retain Device Session interest for {peer}: {error}"
                    ));
                }
            }
        }
        self.clear_error_if_settled();
    }

    /// Releases every retained interest; pending establishment is canceled by
    /// `DeviceSessionInterest`'s drop semantics.
    pub async fn release_all(&self) {
        let _reconcile = self.reconcile_lock.lock().await;
        self.interests.lock().await.clear();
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
        let desired_peers = self.desired_peers().unwrap_or_default();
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
            retain_failures: self.retain_failures.load(Ordering::SeqCst),
            last_error,
        }
    }

    fn desired_peers(&self) -> Result<Vec<String>, String> {
        if !self.global_presence.load(Ordering::SeqCst) || !self.sync_enabled.load(Ordering::SeqCst)
        {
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
            .desired_peers()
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

fn device_list_revoked(sync_dir: &std::path::Path) -> bool {
    let Ok(content) = std::fs::read_to_string(sync_dir.join("revocation_state.json")) else {
        return false;
    };
    serde_json::from_str::<rua_sync::revocation::RevocationDetector>(&content)
        .map(|detector| detector.is_revoked())
        .unwrap_or(false)
}
