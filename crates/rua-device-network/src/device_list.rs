use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEntry {
    pub device_id: [u8; 8],
    pub public_key: [u8; 32],
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub friendly_name: String,
    pub added_at_ms: u64,
    #[serde(default)]
    pub last_seen_ms: u64,
    #[serde(default)]
    pub direct_addrs: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceNameRecord {
    pub friendly_name: String,
    /// Sortable HLC bytes of the current name fact, independent of presence.
    pub revision: [u8; 20],
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceList {
    pub devices: Vec<DeviceEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub name_records: BTreeMap<String, DeviceNameRecord>,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl DeviceList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains_device(&self, device_id: &[u8; 8]) -> bool {
        self.devices
            .iter()
            .any(|device| &device.device_id == device_id)
    }

    /// Membership is written together with the Device's current name fact: a
    /// newly added entry materializes its initial `DeviceNameRecord`, so there
    /// is no separate legacy name to import later.
    pub fn add_device(&mut self, entry: DeviceEntry) {
        if !entry.friendly_name.is_empty() {
            self.name_records
                .entry(hex::encode(entry.device_id))
                .or_insert_with(|| DeviceNameRecord {
                    friendly_name: entry.friendly_name.clone(),
                    revision: initial_name_revision(&entry),
                    ..Default::default()
                });
        }
        if !self.contains_device(&entry.device_id) {
            self.devices.push(entry);
        }
    }

    /// Saved display name for a Device: the committed `name_records` fact wins
    /// over the presence row's `friendly_name`, and both are trimmed.
    /// Returns `None` when neither carries a non-empty name.
    pub fn display_name(&self, device_id: &[u8; 8]) -> Option<&str> {
        if let Some(record) = self.name_records.get(&hex::encode(device_id)) {
            let name = record.friendly_name.trim();
            if !name.is_empty() {
                return Some(name);
            }
        }
        self.devices
            .iter()
            .find(|device| &device.device_id == device_id)
            .map(|device| device.friendly_name.trim())
            .filter(|name| !name.is_empty())
    }

    pub fn remove_device(&mut self, device_id: &[u8; 8]) {
        self.devices.retain(|device| &device.device_id != device_id);
        // Names describe a stable Device identity and survive re-pairing.
        // Retaining a name fact does not grant membership or export a row.
    }

    pub fn rename_device(&mut self, device_id: &[u8; 8], friendly_name: &str) {
        if let Some(entry) = self
            .devices
            .iter_mut()
            .find(|device| &device.device_id == device_id)
        {
            entry.friendly_name = friendly_name.to_string();
        }
    }

    /// Preserve edits committed while a pairing exchange was in progress.
    /// Pairing decides membership; name facts cannot restore a removed row.
    pub fn merge_name_facts_from(&mut self, current: &Self) {
        for entry in &mut self.devices {
            let id = hex::encode(entry.device_id);
            if let Some(record) = current.name_records.get(&id) {
                if self
                    .name_records
                    .get(&id)
                    .is_none_or(|old| record.revision > old.revision)
                {
                    self.name_records.insert(id.clone(), record.clone());
                }
            }
            if let Some(record) = self.name_records.get(&id) {
                entry.friendly_name.clone_from(&record.friendly_name);
            }
        }
        for (key, value) in &current.extra {
            self.extra
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }
    }

    pub fn public_keys(&self) -> Vec<[u8; 32]> {
        self.devices
            .iter()
            .map(|device| device.public_key)
            .collect()
    }
}

/// HLC bytes of the name a Device is created with, authored by that Device at
/// the moment it joined the list. Independent from presence/export timestamps.
fn initial_name_revision(entry: &DeviceEntry) -> [u8; 20] {
    let mut revision = [0; 20];
    revision[..8].copy_from_slice(&entry.added_at_ms.to_be_bytes());
    revision[12..].copy_from_slice(&entry.device_id);
    revision
}

/// Automatic default name for a Device: platform friendly name, then a valid
/// hostname, then a stable `{platform}-{public key prefix}` fallback.
///
/// IP literals, `localhost`, `unknown`, and blank candidates are never adopted
/// automatically. Users may still explicitly rename a Device to any non-blank
/// string, including an IP.
pub fn default_friendly_name_from(
    platform: &str,
    public_key: &[u8; 32],
    hostname: Option<&str>,
    platform_name: Option<&str>,
) -> String {
    if let Some(name) = platform_name
        .map(str::trim)
        .filter(|name| is_usable_auto_name(name))
    {
        return name.to_string();
    }
    if let Some(name) = hostname
        .map(str::trim)
        .filter(|name| is_usable_auto_name(name))
    {
        return name.to_string();
    }
    let short_hex = hex::encode(&public_key[..4]);
    format!("{platform}-{short_hex}")
}

/// Probe the real platform for an automatic default name.
///
/// Any probe failure degrades to the public-key fallback; it never panics and
/// never blocks startup.
pub fn default_friendly_name(platform: &str, public_key: &[u8; 32]) -> String {
    let hostname = hostname::get()
        .ok()
        .and_then(|name| name.into_string().ok());
    let platform_name = platform_friendly_name();
    default_friendly_name_from(
        platform,
        public_key,
        hostname.as_deref(),
        platform_name.as_deref(),
    )
}

fn is_usable_auto_name(candidate: &str) -> bool {
    if candidate.is_empty()
        || candidate.eq_ignore_ascii_case("localhost")
        || candidate.eq_ignore_ascii_case("localhost.localdomain")
        || candidate.eq_ignore_ascii_case("unknown")
    {
        return false;
    }
    candidate.parse::<std::net::IpAddr>().is_err()
}

#[cfg(target_os = "macos")]
fn platform_friendly_name() -> Option<String> {
    let output = std::process::Command::new("scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(not(target_os = "macos"))]
fn platform_friendly_name() -> Option<String> {
    None
}
