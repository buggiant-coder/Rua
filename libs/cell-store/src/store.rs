use std::path::Path;

use async_trait::async_trait;
use serde::{de::DeserializeOwned, Serialize};

use crate::error::CellStoreError;

#[async_trait]
pub trait CellStore: Send + Sync {
    async fn read<V>(&self, file: &Path, json_path: &str) -> Result<Option<V>, CellStoreError>
    where
        V: DeserializeOwned + Send + 'static;

    async fn write<V>(&self, file: &Path, json_path: &str, value: V) -> Result<(), CellStoreError>
    where
        V: Serialize + Send + 'static;

    /// Read-modify-write where the mutation may be rejected.
    ///
    /// The mutator runs while holding the file lock. If it returns `Err`, the
    /// file and cache are left untouched and the mutation error is returned in
    /// the inner `Result`. The outer `Result` reports storage failures.
    async fn try_update<V, F, E>(
        &self,
        file: &Path,
        json_path: &str,
        mutator: F,
    ) -> Result<Result<V, E>, CellStoreError>
    where
        V: Serialize + DeserializeOwned + Send + 'static,
        F: FnOnce(Option<V>) -> Result<V, E> + Send,
        E: Send + 'static;

    /// Like [`CellStore::try_update`], but refuses to create a missing file.
    ///
    /// Section-scoped writes that must not implicitly create the owning
    /// document use this entry point; a missing file yields
    /// [`CellStoreError::FileNotFound`] and is never written.
    async fn try_update_existing<V, F, E>(
        &self,
        file: &Path,
        json_path: &str,
        mutator: F,
    ) -> Result<Result<V, E>, CellStoreError>
    where
        V: Serialize + DeserializeOwned + Send + 'static,
        F: FnOnce(Option<V>) -> Result<V, E> + Send,
        E: Send + 'static;

    async fn update<V, F>(
        &self,
        file: &Path,
        json_path: &str,
        mutator: F,
    ) -> Result<V, CellStoreError>
    where
        V: Serialize + DeserializeOwned + Send + 'static,
        F: FnOnce(Option<V>) -> V + Send,
    {
        let outcome = self
            .try_update::<V, _, std::convert::Infallible>(file, json_path, |current| {
                Ok(mutator(current))
            })
            .await?;
        match outcome {
            Ok(value) => Ok(value),
            Err(never) => match never {},
        }
    }

    async fn delete(&self, file: &Path, json_path: &str) -> Result<(), CellStoreError>;
}
