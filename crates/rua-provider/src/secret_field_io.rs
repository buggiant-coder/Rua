use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use dashmap::DashMap;
use llm_multiplex::LlmError;
use rua_config::encrypted_io::{EncryptedFieldIO, EncryptedFileIO};
use rua_config::secret_projection::{SecretFieldPolicy, SecretProjectionMatch};
use tokio::sync::Mutex;
use tracing::{debug, warn};

use crate::{DefaultModel, ProviderConfig};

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
            providers_dir: secret_dir.join("providers").join("providers"),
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
    /// either the previous or the next complete document.
    pub(crate) fn read_sync(
        &self,
        provider_id: &str,
    ) -> Result<Option<ProviderConfig>, LlmError> {
        let path = self.path_for(provider_id);
        self.read_path(&path, provider_id)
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
            match self.read_path(&path, provider_id) {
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

    pub(crate) async fn save(
        &self,
        provider_id: &str,
        config: &ProviderConfig,
    ) -> Result<ProviderConfig, LlmError> {
        let path = self.path_for(provider_id);
        let lock = lock_for(&path);
        let _guard = lock.lock().await;

        let mut config = config.clone();
        config.apply_model_defaults();
        validate_provider_config(&config)?;
        write_provider_config(&path, &config, self.key.as_ref())
            .map_err(|err| provider_config_error("write", provider_id, &path, err))?;

        debug!(provider_id, path = %path.display(), "saved provider config");
        Ok(config)
    }

    pub(crate) async fn update<F>(
        &self,
        provider_id: &str,
        mutator: F,
    ) -> Result<ProviderConfig, LlmError>
    where
        F: FnOnce(Option<ProviderConfig>) -> ProviderConfig + Send,
    {
        let path = self.path_for(provider_id);
        let lock = lock_for(&path);
        let _guard = lock.lock().await;

        let existing = self.read_path(&path, provider_id)?;
        let mut config = mutator(existing);
        config.apply_model_defaults();
        validate_provider_config(&config)?;
        write_provider_config(&path, &config, self.key.as_ref())
            .map_err(|err| provider_config_error("write", provider_id, &path, err))?;

        debug!(provider_id, path = %path.display(), "updated provider config");
        Ok(config)
    }

    pub(crate) async fn delete(&self, provider_id: &str) -> Result<(), LlmError> {
        let path = self.path_for(provider_id);
        let lock = lock_for(&path);
        let _guard = lock.lock().await;

        match tokio::fs::remove_file(&path).await {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(provider_config_error("delete", provider_id, &path, err));
            }
        }

        debug!(provider_id, path = %path.display(), "deleted provider config");
        Ok(())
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

    fn read_path(
        &self,
        path: &Path,
        provider_id: &str,
    ) -> Result<Option<ProviderConfig>, LlmError> {
        match read_provider_config(path, self.key.as_ref()) {
            Ok(config) => Ok(Some(config)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(provider_config_error("read", provider_id, path, err)),
        }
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

fn read_provider_config(path: &Path, key: Option<&[u8; 32]>) -> std::io::Result<ProviderConfig> {
    let bytes = std::fs::read(path)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
    let read = decrypt_secret_fields(value, key)?;
    serde_json::from_value(read.value).map_err(std::io::Error::other)
}

fn write_provider_config(
    path: &Path,
    config: &ProviderConfig,
    key: Option<&[u8; 32]>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let value = serde_json::to_value(config).map_err(std::io::Error::other)?;
    let value = encrypt_secret_fields(&value, key, &config.id)?;
    rua_config::atomic_write_json(path, &value)?;
    chmod_600(path)?;
    Ok(())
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
