use std::path::PathBuf;

use async_trait::async_trait;
use rand::RngCore;

use crate::hlc::HlcTimestamp;
use crate::lww_record;
use crate::merge_store::MergeStore;
use crate::opaque_replica_log::SyncChange;
use crate::sync_registry::{sync_cursor_record_id, ApplyOutcome, DomainSyncAdapter};
use crate::{SyncError, SyncResult};

pub const PROVIDER_SECRET_DOMAIN: &str = "provider_secret";
pub const PROVIDER_SECRET_KIND_UPSERT: &str = lww_record::KIND_UPSERT;
pub const PROVIDER_SECRET_KIND_DELETE: &str = lww_record::KIND_DELETE;
pub const PROVIDER_SECRET_KIND_SNAPSHOT: &str = lww_record::KIND_SNAPSHOT;

const DEVICE_LOCAL_FIELDS: &[&str] = &["workspace_dir"];

pub struct ProviderSecretSyncAdapter {
    secret_dir: PathBuf,
    device_id: String,
    local_secret_key: Option<[u8; 32]>,
}

impl ProviderSecretSyncAdapter {
    pub fn new(secret_dir: PathBuf, device_id: impl Into<String>) -> Self {
        Self {
            secret_dir,
            device_id: device_id.into(),
            local_secret_key: None,
        }
    }

    pub fn with_local_secret_key(mut self, key: [u8; 32]) -> Self {
        self.local_secret_key = Some(key);
        self
    }

    pub fn upsert_change(
        op_id: impl Into<String>,
        provider_id: impl Into<String>,
        config: serde_json::Value,
        device_id: impl Into<String>,
        hlc: HlcTimestamp,
    ) -> SyncChange {
        SyncChange::new(
            op_id,
            PROVIDER_SECRET_DOMAIN,
            provider_id,
            PROVIDER_SECRET_KIND_UPSERT,
            device_id,
            hlc,
            config,
        )
    }

    pub fn delete_change(
        op_id: impl Into<String>,
        provider_id: impl Into<String>,
        device_id: impl Into<String>,
        hlc: HlcTimestamp,
    ) -> SyncChange {
        SyncChange::new(
            op_id,
            PROVIDER_SECRET_DOMAIN,
            provider_id,
            PROVIDER_SECRET_KIND_DELETE,
            device_id,
            hlc,
            serde_json::Value::Object(Default::default()),
        )
    }

    /// HLC for a committed version: locally assigned versions take this
    /// device's id, received ones keep the device that assigned the version.
    pub fn hlc_from_revision(
        revision: rua_provider::ProviderRevision,
        device_id: &str,
    ) -> HlcTimestamp {
        HlcTimestamp {
            wall_ms: revision.wall_ms,
            counter: revision.counter,
            device_id: revision.device_id.unwrap_or_else(|| device_bytes(device_id)),
        }
    }

    pub fn new_op_id() -> String {
        let mut bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        hex::encode(bytes)
    }

    fn provider_loader(&self) -> rua_provider::ProviderConfigLoader {
        match self.local_secret_key {
            Some(key) => rua_provider::ProviderConfigLoader::with_key(self.secret_dir.clone(), key),
            None => rua_provider::ProviderConfigLoader::new(self.secret_dir.clone()),
        }
    }

    fn localize_provider_config(
        provider_id: &str,
        mut config: serde_json::Value,
    ) -> SyncResult<serde_json::Value> {
        let obj = config.as_object_mut().ok_or_else(|| {
            SyncError::Store("provider config payload must be an object".to_string())
        })?;
        obj.insert(
            "id".to_string(),
            serde_json::Value::String(provider_id.to_string()),
        );
        Ok(config)
    }
}

/// Device bytes derived from the device id so exporter and publisher agree.
fn device_bytes(device_id: &str) -> [u8; 8] {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&blake3::hash(device_id.as_bytes()).as_bytes()[..8]);
    bytes
}

fn revision_from_hlc(hlc: HlcTimestamp) -> rua_provider::ProviderRevision {
    rua_provider::ProviderRevision {
        wall_ms: hlc.wall_ms,
        counter: hlc.counter,
        device_id: Some(hlc.device_id),
    }
}

/// Providers are whole-record LWW: the shared `lww_record::apply` merges live
/// upserts as field input for other domains, so this guard rejects anything
/// not newer than the cursor *or* the committed local version (local commits
/// do not advance a merge cursor) before delegating.
fn already_superseded(
    change: &SyncChange,
    merge_store: &MergeStore,
    local_revision: Option<HlcTimestamp>,
) -> SyncResult<bool> {
    let cursor_id = sync_cursor_record_id(PROVIDER_SECRET_DOMAIN, &change.record_id);
    let cursor_hlc = merge_store
        .get_record_cursor(&cursor_id)?
        .map(|cursor| cursor.hlc);
    Ok([cursor_hlc, local_revision]
        .into_iter()
        .flatten()
        .any(|known| change.hlc <= known))
}

#[async_trait]
impl DomainSyncAdapter for ProviderSecretSyncAdapter {
    fn domain(&self) -> &str {
        PROVIDER_SECRET_DOMAIN
    }

    async fn export_records(&self) -> SyncResult<Vec<SyncChange>> {
        let commits = self
            .provider_loader()
            .snapshot_provider_commits()
            .await
            .map_err(|e| SyncError::Store(format!("export provider commits: {e}")))?;

        let mut changes = Vec::with_capacity(commits.len());
        for commit in commits {
            validate_provider_id(&commit.provider_id)?;
            let (kind, payload) = match commit.config {
                None => (
                    PROVIDER_SECRET_KIND_DELETE,
                    serde_json::Value::Object(Default::default()),
                ),
                Some(config) => {
                    let value = serde_json::to_value(&config)
                        .map_err(|e| SyncError::Store(format!("serialize provider: {e}")))?;
                    (PROVIDER_SECRET_KIND_SNAPSHOT, value)
                }
            };
            let hlc = Self::hlc_from_revision(commit.revision, &self.device_id);
            changes.push(SyncChange::new(
                Self::new_op_id(),
                PROVIDER_SECRET_DOMAIN,
                commit.provider_id,
                kind,
                self.device_id.clone(),
                hlc,
                payload,
            ));
        }
        Ok(changes)
    }

    async fn apply_change(
        &self,
        change: &SyncChange,
        merge_store: &MergeStore,
    ) -> SyncResult<ApplyOutcome> {
        validate_provider_id(&change.record_id)?;
        let loader = self.provider_loader();
        let local_revision = loader
            .committed_provider_revision(&change.record_id)
            .map_err(|e| {
                SyncError::Store(format!(
                    "read provider {} commit version: {e}",
                    change.record_id
                ))
            })?
            .map(|revision| Self::hlc_from_revision(revision, &self.device_id));
        if already_superseded(change, merge_store, local_revision)? {
            return Ok(ApplyOutcome::Skipped);
        }

        let revision = revision_from_hlc(change.hlc);
        lww_record::apply(
            change,
            merge_store,
            PROVIDER_SECRET_DOMAIN,
            &change.record_id,
            |is_delete| {
                Box::pin(async move {
                    if is_delete {
                        self.provider_loader()
                            .apply_synced_provider(&change.record_id, None, revision)
                            .await
                            .map_err(|e| {
                                SyncError::Store(format!(
                                    "delete provider {}: {e}",
                                    change.record_id
                                ))
                            })?;
                        return Ok(());
                    }

                    // A local record that exists but cannot be read is a real
                    // failure: merging against an empty base would silently
                    // overwrite the corrupt config and fake convergence. A
                    // tombstone (or an absent record) contributes no local
                    // fields.
                    let loader = self.provider_loader();
                    let local_value = match loader
                        .load_provider_opt_sync(&change.record_id)
                        .map_err(|e| {
                            SyncError::Store(format!(
                                "read provider {}: {e}",
                                change.record_id
                            ))
                        })? {
                        Some(config) => serde_json::to_value(config)
                            .map_err(|e| SyncError::Store(format!("serialize provider: {e}")))?,
                        None => serde_json::Value::Object(Default::default()),
                    };
                    let mut merged = change.payload.clone();
                    preserve_device_local_fields(&mut merged, &local_value);
                    let localized = Self::localize_provider_config(&change.record_id, merged)?;
                    let config = serde_json::from_value::<rua_provider::ProviderConfig>(localized)
                        .map_err(|e| {
                            SyncError::Store(format!(
                                "deserialize provider {}: {e}",
                                change.record_id
                            ))
                        })?;

                    self.provider_loader()
                        .apply_synced_provider(&change.record_id, Some(&config), revision)
                        .await
                        .map_err(|e| {
                            SyncError::Store(format!("write provider {}: {e}", change.record_id))
                        })?;
                    Ok(())
                })
            },
        )
        .await
    }
}

fn validate_provider_id(provider_id: &str) -> SyncResult<()> {
    if provider_id.is_empty()
        || provider_id.contains("..")
        || provider_id.contains('/')
        || provider_id.contains('\\')
    {
        return Err(SyncError::Store(format!(
            "invalid provider id: {provider_id}"
        )));
    }
    Ok(())
}

fn preserve_device_local_fields(merged: &mut serde_json::Value, local: &serde_json::Value) {
    let Some(merged_obj) = merged.as_object_mut() else {
        return;
    };
    let Some(local_obj) = local.as_object() else {
        return;
    };
    for field in DEVICE_LOCAL_FIELDS {
        if let Some(value) = local_obj.get(*field) {
            merged_obj.insert((*field).to_string(), value.clone());
        }
    }
}
