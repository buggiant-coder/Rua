use std::path::PathBuf;
use std::sync::Arc;

use cell_store::FileSystemCellStore;
use llm_multiplex::LlmError;
use tracing::debug;

use crate::manager::{create_provider_from_config, ProviderManager};
use crate::secret_field_io::ProviderStore;
use crate::ProviderConfig;

pub struct ProviderCells {
    store: ProviderStore,
    provider_manager: Arc<ProviderManager>,
}

impl ProviderCells {
    /// The cell store handle is retained for API compatibility; provider
    /// persistence is owned by `ProviderStore`.
    pub fn new(
        _cell_store: Arc<FileSystemCellStore>,
        provider_manager: Arc<ProviderManager>,
        base_dir: PathBuf,
    ) -> Self {
        Self::with_optional_key(provider_manager, base_dir, None)
    }

    /// The cell store handle is retained for API compatibility; provider
    /// persistence is owned by `ProviderStore`.
    pub fn with_key(
        _cell_store: Arc<FileSystemCellStore>,
        provider_manager: Arc<ProviderManager>,
        base_dir: PathBuf,
        key: [u8; 32],
    ) -> Self {
        Self::with_optional_key(provider_manager, base_dir, Some(key))
    }

    fn with_optional_key(
        provider_manager: Arc<ProviderManager>,
        base_dir: PathBuf,
        encryption_key: Option<[u8; 32]>,
    ) -> Self {
        Self {
            store: ProviderStore::new(base_dir, encryption_key),
            provider_manager,
        }
    }

    pub fn cell(&self, provider_id: &str) -> ProviderCell<'_> {
        ProviderCell {
            cells: self,
            provider_id: provider_id.to_string(),
        }
    }

    pub async fn list(&self) -> Result<Vec<ProviderConfig>, LlmError> {
        self.store.list().await
    }
}

pub struct ProviderCell<'a> {
    cells: &'a ProviderCells,
    provider_id: String,
}

impl ProviderCell<'_> {
    pub async fn read(&self) -> Result<Option<ProviderConfig>, LlmError> {
        self.cells.store.read(&self.provider_id).await
    }

    pub async fn write(&self, config: ProviderConfig) -> Result<(), LlmError> {
        let config = self.cells.store.save(&self.provider_id, &config).await?;
        self.register(&config)?;
        debug!(
            provider_id = %self.provider_id,
            "wrote provider config and registered runtime instance"
        );
        Ok(())
    }

    pub async fn update<F>(&self, mutator: F) -> Result<ProviderConfig, LlmError>
    where
        F: FnOnce(Option<ProviderConfig>) -> ProviderConfig + Send,
    {
        let config = self.cells.store.update(&self.provider_id, mutator).await?;
        self.register(&config)?;
        debug!(
            provider_id = %self.provider_id,
            "updated provider config and re-registered runtime instance"
        );
        Ok(config)
    }

    pub async fn delete(&self) -> Result<(), LlmError> {
        self.cells.store.delete(&self.provider_id).await?;
        self.cells.provider_manager.remove(&self.provider_id);
        debug!(
            provider_id = %self.provider_id,
            "deleted provider config and unregistered runtime instance"
        );
        Ok(())
    }

    fn register(&self, config: &ProviderConfig) -> Result<(), LlmError> {
        let provider = create_provider_from_config(config)?;
        self.cells.provider_manager.register(provider);
        Ok(())
    }
}
