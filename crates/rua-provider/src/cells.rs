use std::path::PathBuf;
use std::sync::Arc;

use cell_store::FileSystemCellStore;
use llm_multiplex::LlmError;
use tracing::debug;

use crate::secret_field_io::ProviderStore;
use crate::{ProviderCommit, ProviderConfig};

/// Domain-typed handle over provider configuration files.
///
/// Writes go straight to the [`ProviderStore`] and stop there: a saved
/// provider takes effect for the next execution because executions resolve a
/// provider from the current configuration rather than from a runtime registry.
pub struct ProviderCells {
    store: ProviderStore,
}

impl ProviderCells {
    /// The cell store handle is retained for API compatibility; provider
    /// persistence is owned by `ProviderStore`.
    pub fn new(_cell_store: Arc<FileSystemCellStore>, base_dir: PathBuf) -> Self {
        Self::with_optional_key(base_dir, None)
    }

    /// The cell store handle is retained for API compatibility; provider
    /// persistence is owned by `ProviderStore`.
    pub fn with_key(
        _cell_store: Arc<FileSystemCellStore>,
        base_dir: PathBuf,
        key: [u8; 32],
    ) -> Self {
        Self::with_optional_key(base_dir, Some(key))
    }

    fn with_optional_key(base_dir: PathBuf, encryption_key: Option<[u8; 32]>) -> Self {
        Self {
            store: ProviderStore::new(base_dir, encryption_key),
        }
    }

    pub fn cell(&self, provider_id: &str) -> ProviderCell<'_> {
        ProviderCell {
            cells: self,
            provider_id: provider_id.to_string(),
        }
    }

    pub async fn list(&self) -> Result<Vec<ProviderConfig>, LlmError> {
        self.store.list_sync()
    }
}

pub struct ProviderCell<'a> {
    cells: &'a ProviderCells,
    provider_id: String,
}

impl ProviderCell<'_> {
    pub async fn read(&self) -> Result<Option<ProviderConfig>, LlmError> {
        self.cells.store.read_sync(&self.provider_id)
    }

    /// Commits the value and returns it together with the version assigned
    /// inside the store lock, so callers publish the exact committed fact.
    pub async fn write(&self, config: ProviderConfig) -> Result<ProviderCommit, LlmError> {
        let commit = self.cells.store.save(&self.provider_id, &config).await?;
        debug!(provider_id = %self.provider_id, "wrote provider config");
        Ok(commit)
    }

    pub async fn update<F>(&self, mutator: F) -> Result<ProviderCommit, LlmError>
    where
        F: FnOnce(Option<ProviderConfig>) -> ProviderConfig + Send,
    {
        let commit = self.cells.store.update(&self.provider_id, mutator).await?;
        debug!(provider_id = %self.provider_id, "updated provider config");
        Ok(commit)
    }

    /// Records an explicit delete fact with its own commit version.
    pub async fn delete(&self) -> Result<ProviderCommit, LlmError> {
        let commit = self.cells.store.delete(&self.provider_id).await?;
        debug!(provider_id = %self.provider_id, "deleted provider config");
        Ok(commit)
    }

    /// True when the provider was explicitly deleted, as opposed to never
    /// having been configured.
    pub async fn tombstoned(&self) -> Result<bool, LlmError> {
        self.cells.store.is_tombstoned(&self.provider_id)
    }
}
