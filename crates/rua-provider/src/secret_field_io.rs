use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use llm_multiplex::LlmError;
use rua_config::encrypted_io::{EncryptedFieldIO, EncryptedFileIO};
use rua_config::secret_projection::{SecretFieldPolicy, SecretProjectionMatch};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::{debug, warn};

use crate::{DefaultModel, ProviderConfig};

/// Reserved key carrying the commit fact. Value and version live in the same
/// file replaced by one atomic rename, so a crash leaves one complete record —
/// never a value without its version.
pub const PROVIDER_RECORD_FIELD: &str = "_rua_record";
pub const PROVIDER_RECORD_KIND_UPSERT: &str = "upsert";
pub const PROVIDER_RECORD_KIND_DELETE: &str = "delete";

/// Reserved file in the providers directory; it is the active default model,
/// not a provider record, so directory scans must skip it.
const DEFAULT_MODEL_FILE_STEM: &str = "default_model";

/// Version committed together with the stored value. `device_id` is `None` for
/// a locally assigned version (the sync adapter stamps its device when it
/// publishes); received versions keep their device id, so re-exporting them
/// never masquerades as a new local edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProviderRevision {
    pub wall_ms: u64,
    pub counter: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<[u8; 8]>,
}

impl ProviderRevision {
    /// Version of a provider file written before commit metadata existed.
    pub const LEGACY: Self = Self {
        wall_ms: 0,
        counter: 0,
        device_id: None,
    };
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProviderRecordField {
    kind: String,
    revision: ProviderRevision,
}

/// One committed provider fact; `config` is `None` only for a tombstone.
#[derive(Debug, Clone)]
pub struct ProviderCommit {
    pub provider_id: String,
    pub config: Option<ProviderConfig>,
    pub revision: ProviderRevision,
    pub deleted: bool,
}

impl ProviderCommit {
    /// The committed live value. `write`/`update` never return a tombstone.
    pub fn live_config(&self) -> &ProviderConfig {
        self.config
            .as_ref()
            .expect("live provider commit carries its configuration")
    }
}

fn provider_locks() -> &'static DashMap<PathBuf, Arc<Mutex<()>>> {
    static LOCKS: OnceLock<DashMap<PathBuf, Arc<Mutex<()>>>> = OnceLock::new();
    LOCKS.get_or_init(DashMap::new)
}

fn lock_for(path: &Path) -> Arc<Mutex<()>> {
    Arc::clone(
        provider_locks()
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .value(),
    )
}

/// The only owner of provider configuration disk access: reading, writing,
/// deleting, per-file serialization, and secret encryption/decryption.
///
/// Both `ProviderConfigLoader` (manager/sync/CLI) and `ProviderCells`
/// (server HTTP/OAuth) delegate here, so the lock and on-disk format are
/// shared process-wide. Reads never rewrite files; normalization to the
/// current format happens on create/import/update writes.
pub(crate) struct ProviderStore {
    providers_dir: PathBuf,
    default_model_path: Option<PathBuf>,
    key: Option<[u8; 32]>,
}

impl ProviderStore {
    pub(crate) fn new(providers_dir: impl Into<PathBuf>, key: Option<[u8; 32]>) -> Self {
        Self {
            providers_dir: providers_dir.into(),
            default_model_path: None,
            key,
        }
    }

    pub(crate) fn for_secret_dir(secret_dir: impl Into<PathBuf>, key: Option<[u8; 32]>) -> Self {
        let secret_dir = secret_dir.into();
        Self {
            providers_dir: secret_dir.join("providers"),
            default_model_path: Some(secret_dir.join("providers").join("default_model.json")),
            key,
        }
    }

    pub(crate) fn path_for(&self, provider_id: &str) -> PathBuf {
        self.providers_dir.join(format!("{provider_id}.json"))
    }

    /// Synchronous read used by the execution path, which resolves a provider
    /// from the current configuration for every call.
    ///
    /// No lock is taken: writes replace the file atomically, so a reader sees
    /// either the previous or the next complete document. A tombstone reads as
    /// "not configured"; an absent file means the provider never existed.
    pub(crate) fn read_sync(&self, provider_id: &str) -> Result<Option<ProviderConfig>, LlmError> {
        Ok(self
            .read_record(provider_id)?
            .and_then(|record| record.config))
    }

    /// Synchronous listing for the execution path (see [`Self::read_sync`]).
    pub(crate) fn list_sync(&self) -> Result<Vec<ProviderConfig>, LlmError> {
        let entries = match std::fs::read_dir(&self.providers_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(LlmError::Config {
                    message: format!(
                        "failed to read providers directory {}: {err}",
                        self.providers_dir.display()
                    ),
                });
            }
        };

        let mut configs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
                continue;
            }
            let Some(provider_id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if provider_id == DEFAULT_MODEL_FILE_STEM {
                continue;
            }
            match self.read_sync(provider_id) {
                Ok(Some(config)) => configs.push(config),
                Ok(None) => {}
                Err(err) => {
                    warn!(
                        path = %path.display(),
                        error = %err,
                        "skipping invalid provider config"
                    );
                }
            }
        }

        Ok(configs)
    }

    /// Commits a live value and returns it with its lock-assigned version.
    pub(crate) async fn save(
        &self,
        provider_id: &str,
        config: &ProviderConfig,
    ) -> Result<ProviderCommit, LlmError> {
        let path = self.path_for(provider_id);
        let lock = lock_for(&path);
        let _guard = lock.lock().await;
        let revision = self.next_revision(provider_id)?;
        self.commit_locked(provider_id, &path, Some(config.clone()), revision)
    }

    pub(crate) async fn update<F>(
        &self,
        provider_id: &str,
        mutator: F,
    ) -> Result<ProviderCommit, LlmError>
    where
        F: FnOnce(Option<ProviderConfig>) -> ProviderConfig + Send,
    {
        let path = self.path_for(provider_id);
        let lock = lock_for(&path);
        let _guard = lock.lock().await;
        let config = mutator(self.read_sync(provider_id)?);
        let revision = self.next_revision(provider_id)?;
        self.commit_locked(provider_id, &path, Some(config), revision)
    }

    /// Rewrites the document as a tombstone carrying the deletion's version;
    /// the file is never removed, so the delete fact cannot be lost.
    pub(crate) async fn delete(&self, provider_id: &str) -> Result<ProviderCommit, LlmError> {
        let path = self.path_for(provider_id);
        let lock = lock_for(&path);
        let _guard = lock.lock().await;
        let revision = self.next_revision(provider_id)?;
        self.commit_locked(provider_id, &path, None, revision)
    }

    /// Applies an inbound record under the version the change carried, through
    /// the same write path as local commits; never assigns a version or echoes.
    pub(crate) async fn apply_inbound(
        &self,
        provider_id: &str,
        config: Option<&ProviderConfig>,
        revision: ProviderRevision,
    ) -> Result<(), LlmError> {
        let path = self.path_for(provider_id);
        let lock = lock_for(&path);
        let _guard = lock.lock().await;
        self.commit_locked(provider_id, &path, config.cloned(), revision)
            .map(|_| ())
    }

    /// Caller holds the provider lock: normalize/validate, then one atomic
    /// replace writes value and version together.
    fn commit_locked(
        &self,
        provider_id: &str,
        path: &Path,
        config: Option<ProviderConfig>,
        revision: ProviderRevision,
    ) -> Result<ProviderCommit, LlmError> {
        let config = match config {
            Some(mut config) => {
                config.id = provider_id.to_string();
                config.apply_model_defaults();
                validate_provider_config(&config)?;
                Some(config)
            }
            None => None,
        };
        let kind = if config.is_some() {
            PROVIDER_RECORD_KIND_UPSERT
        } else {
            PROVIDER_RECORD_KIND_DELETE
        };
        self.write_record(provider_id, path, config.as_ref(), kind, revision)?;
        debug!(provider_id, path = %path.display(), "committed provider record");
        Ok(ProviderCommit {
            provider_id: provider_id.to_string(),
            deleted: config.is_none(),
            config,
            revision,
        })
    }

    /// Version of the most recent commit on this device, if any. Used by the
    /// sync adapter to compare an inbound change against local state that has
    /// not been applied through a cursor yet.
    pub(crate) fn committed_revision(
        &self,
        provider_id: &str,
    ) -> Result<Option<ProviderRevision>, LlmError> {
        Ok(self.read_record(provider_id)?.map(|record| record.revision))
    }

    /// True when the provider was explicitly deleted on this device.
    pub(crate) fn is_tombstoned(&self, provider_id: &str) -> Result<bool, LlmError> {
        Ok(self
            .read_record(provider_id)?
            .is_some_and(|record| record.config.is_none()))
    }

    /// Every committed fact, tombstones included, with its version. A file
    /// without commit metadata predates this format and reads as a live record
    /// at [`ProviderRevision::LEGACY`]; its first local commit moves it forward.
    pub(crate) async fn snapshot_commits(&self) -> Result<Vec<ProviderCommit>, LlmError> {
        let entries = match std::fs::read_dir(&self.providers_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(LlmError::Config {
                    message: format!(
                        "failed to read providers directory {}: {err}",
                        self.providers_dir.display()
                    ),
                });
            }
        };

        let mut provider_ids: Vec<String> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if path.extension()? != "json" {
                    return None;
                }
                let provider_id = path.file_stem()?.to_str()?;
                (provider_id != DEFAULT_MODEL_FILE_STEM).then(|| provider_id.to_string())
            })
            .collect();
        provider_ids.sort();
        provider_ids.dedup();

        // A file removed between listing and reading is absent, not deleted.
        provider_ids
            .into_iter()
            .map(|provider_id| self.read_record(&provider_id))
            .filter_map(Result::transpose)
            .collect()
    }

    fn read_record(&self, provider_id: &str) -> Result<Option<ProviderCommit>, LlmError> {
        let path = self.path_for(provider_id);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(provider_config_error("read", provider_id, &path, err)),
        };

        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|err| provider_config_error("parse", provider_id, &path, err.into()))?;
        let mut value = decrypt_secret_fields(value, self.key.as_ref())
            .map_err(|err| provider_config_error("read", provider_id, &path, err))?
            .value;

        let record = value
            .as_object_mut()
            .and_then(|object| object.remove(PROVIDER_RECORD_FIELD));
        let Some(record) = record else {
            let config = serde_json::from_value::<ProviderConfig>(value)
                .map_err(|err| provider_config_error("parse", provider_id, &path, err.into()))?;
            return Ok(Some(ProviderCommit {
                provider_id: provider_id.to_string(),
                config: Some(config),
                revision: ProviderRevision::LEGACY,
                deleted: false,
            }));
        };

        let record = serde_json::from_value::<ProviderRecordField>(record)
            .map_err(|err| provider_config_error("parse", provider_id, &path, err.into()))?;
        match record.kind.as_str() {
            PROVIDER_RECORD_KIND_DELETE => Ok(Some(ProviderCommit {
                provider_id: provider_id.to_string(),
                config: None,
                revision: record.revision,
                deleted: true,
            })),
            PROVIDER_RECORD_KIND_UPSERT => {
                let config = serde_json::from_value::<ProviderConfig>(value).map_err(|err| {
                    provider_config_error("parse", provider_id, &path, err.into())
                })?;
                Ok(Some(ProviderCommit {
                    provider_id: provider_id.to_string(),
                    config: Some(config),
                    revision: record.revision,
                    deleted: false,
                }))
            }
            other => Err(LlmError::Config {
                message: format!(
                    "provider '{provider_id}' at {} has unknown commit kind '{other}'",
                    path.display()
                ),
            }),
        }
    }

    /// One atomic replace writes the value and its version together. The
    /// reserved key is removed from any incoming document before the write so
    /// it can never be duplicated or carried through `ProviderConfig::extra`.
    fn write_record(
        &self,
        provider_id: &str,
        path: &Path,
        config: Option<&ProviderConfig>,
        kind: &str,
        revision: ProviderRevision,
    ) -> Result<(), LlmError> {
        let mut value = match config {
            Some(config) => serde_json::to_value(config)
                .map_err(|err| provider_config_error("serialize", provider_id, path, err.into()))?,
            None => serde_json::Value::Object(Default::default()),
        };
        let object = value.as_object_mut().ok_or_else(|| LlmError::Config {
            message: format!("provider '{provider_id}' did not serialize to an object"),
        })?;
        object.remove(PROVIDER_RECORD_FIELD);

        let mut value = encrypt_secret_fields(&value, self.key.as_ref(), provider_id)
            .map_err(|err| provider_config_error("write", provider_id, path, err))?;
        let object = value.as_object_mut().ok_or_else(|| LlmError::Config {
            message: format!("provider '{provider_id}' did not encrypt to an object"),
        })?;
        object.insert(
            PROVIDER_RECORD_FIELD.to_string(),
            serde_json::to_value(ProviderRecordField {
                kind: kind.to_string(),
                revision,
            })
            .map_err(|err| provider_config_error("serialize", provider_id, path, err.into()))?,
        );

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| provider_config_error("write", provider_id, path, err))?;
        }
        rua_config::atomic_write_json(path, &value)
            .map_err(|err| provider_config_error("write", provider_id, path, err))?;
        chmod_600(path).map_err(|err| provider_config_error("write", provider_id, path, err))?;
        Ok(())
    }

    fn next_revision(&self, provider_id: &str) -> Result<ProviderRevision, LlmError> {
        let previous = self.read_record(provider_id)?.map(|record| record.revision);
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0)
            .max(previous.map_or(0, |prev| prev.wall_ms));
        Ok(ProviderRevision {
            wall_ms,
            counter: match previous {
                Some(prev) if prev.wall_ms == wall_ms => prev.counter.saturating_add(1),
                _ => 0,
            },
            device_id: None,
        })
    }

    pub(crate) fn load_default_model_sync(&self) -> Result<DefaultModel, LlmError> {
        let path = self.default_model_path()?;
        EncryptedFileIO::read_json(path, self.key.as_ref()).map_err(|err| LlmError::Config {
            message: format!(
                "failed to read default_model.json at {}: {err}",
                path.display()
            ),
        })
    }

    pub(crate) async fn save_default_model(&self, active: &DefaultModel) -> Result<(), LlmError> {
        let path = self.default_model_path()?;
        EncryptedFileIO::write_json(path, active, None).map_err(|err| LlmError::Config {
            message: format!(
                "failed to write default_model.json at {}: {err}",
                path.display()
            ),
        })?;
        debug!(path = %path.display(), "saved default model");
        Ok(())
    }

    pub(crate) async fn delete_default_model(&self) -> Result<(), LlmError> {
        let path = self.default_model_path()?;
        if path.exists() {
            tokio::fs::remove_file(&path)
                .await
                .map_err(|err| LlmError::Config {
                    message: format!(
                        "failed to delete default_model.json at {}: {err}",
                        path.display()
                    ),
                })?;
            debug!(path = %path.display(), "deleted default_model.json");
        }
        Ok(())
    }

    fn default_model_path(&self) -> Result<&Path, LlmError> {
        self.default_model_path
            .as_deref()
            .ok_or_else(|| LlmError::Config {
                message: "provider store was not created from a secret directory".into(),
            })
    }
}

/// Local validation before the file is replaced: URL scheme, credential
/// format, and protocol parameters are checked without touching the network.
fn validate_provider_config(config: &ProviderConfig) -> Result<(), LlmError> {
    crate::manager::create_provider_from_config(config).map(|_| ())
}

fn provider_config_error(
    action: &str,
    provider_id: &str,
    path: &Path,
    err: std::io::Error,
) -> LlmError {
    LlmError::Config {
        message: format!(
            "failed to {action} provider config '{provider_id}' at {}: {err}",
            path.display()
        ),
    }
}

fn decrypt_secret_fields(
    value: serde_json::Value,
    key: Option<&[u8; 32]>,
) -> std::io::Result<rua_config::secret_projection::SecretProjectionRead> {
    rua_config::secret_projection::decrypt_secret_fields(&value, key, &ProviderSecretFieldPolicy)
}

fn encrypt_secret_fields(
    value: &serde_json::Value,
    key: Option<&[u8; 32]>,
    provider_id: &str,
) -> std::io::Result<serde_json::Value> {
    rua_config::secret_projection::encrypt_secret_fields(
        value,
        key,
        provider_id,
        &ProviderSecretFieldPolicy,
    )
}

struct ProviderSecretFieldPolicy;

impl SecretFieldPolicy for ProviderSecretFieldPolicy {
    fn classify(
        &self,
        path: &[String],
        current_key: Option<&str>,
        value: &serde_json::Value,
    ) -> Option<SecretProjectionMatch> {
        match current_key {
            Some("api_key") if is_encryptable_string_secret(value) => {
                Some(SecretProjectionMatch::string("api_key"))
            }
            Some("api_keys") if is_encryptable_json_secret(value) => {
                Some(SecretProjectionMatch::json("api_keys"))
            }
            Some(name) if is_provider_secret_header(path, name, value) => {
                let map_field = path.get(path.len().saturating_sub(2))?;
                Some(SecretProjectionMatch::string(format!("{map_field}.{name}")))
            }
            _ => None,
        }
    }

    fn tool_hint(&self, provider_id: &str, field: &str) -> String {
        provider_secret_tool_hint(provider_id, field)
    }

    fn missing_key_error(&self, field: &str) -> std::io::Error {
        encrypted_without_key_error(field)
    }
}

fn is_encryptable_string_secret(value: &serde_json::Value) -> bool {
    EncryptedFieldIO::is_encrypted_value(value) || value.as_str().is_some_and(|s| !s.is_empty())
}

fn is_encryptable_json_secret(value: &serde_json::Value) -> bool {
    if EncryptedFieldIO::is_encrypted_value(value) {
        return true;
    }
    if value.is_null() {
        return false;
    }
    !value.as_array().is_some_and(|items| items.is_empty())
}

fn is_provider_secret_header(path: &[String], name: &str, value: &serde_json::Value) -> bool {
    let parent_key = path
        .len()
        .checked_sub(2)
        .and_then(|idx| path.get(idx))
        .map(String::as_str);
    matches!(parent_key, Some("headers" | "custom_headers"))
        && is_secret_header_name(name)
        && is_encryptable_string_secret(value)
}

fn encrypted_without_key_error(field: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("provider {field} is encrypted but no key provided"),
    )
}

fn provider_secret_tool_hint(provider_id: &str, field: &str) -> String {
    format!(
        "Use `rua providers get {provider_id}` to read this provider and provider update commands to update `{field}`. The provider id is also the filename without `.json`."
    )
}

fn is_secret_header_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "authorization"
        || lower.contains("api-key")
        || lower.contains("apikey")
        || lower.contains("api_key")
        || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
}

fn chmod_600(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}
