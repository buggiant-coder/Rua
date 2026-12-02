use std::path::{Path, PathBuf};

use rua_core::{ChatAddress, ChatStore};
pub use rua_session::chat_deletion::{ChatDeleteIntent, ChatDeleteIntentStore};
use rua_session::WorkspaceSessionStore;

#[derive(Debug, Clone)]
pub struct ChatDeletionCoordinator {
    intents: ChatDeleteIntentStore,
}

#[derive(Debug)]
pub struct LocalChatDeletionPlan {
    address: ChatAddress,
    scope_root: PathBuf,
    references: crate::services::chat_storage::ChatReferences,
}

impl LocalChatDeletionPlan {
    pub fn address(&self) -> &ChatAddress {
        &self.address
    }

    pub async fn prepare(rua_root: impl AsRef<Path>, address: ChatAddress) -> Result<Self, String> {
        let scope_root = ChatStore::resolve(rua_root.as_ref(), address.clone())
            .root()
            .to_path_buf();
        let store = WorkspaceSessionStore::new(&scope_root);
        let record =
            crate::services::chat_index::get(&scope_root, address.chat_id().as_str()).await?;
        let references = match record.as_ref() {
            Some(record) => {
                crate::services::chat_storage::collect_chat_references(&store, record).await?
            }
            None => Default::default(),
        };
        Ok(Self {
            address,
            scope_root,
            references,
        })
    }

    pub async fn apply(self) -> Result<(), String> {
        crate::services::chat_storage::remove_tool_archives(
            &self.scope_root,
            self.address.chat_id().as_str(),
            &self.references,
        )?;
        let store = WorkspaceSessionStore::new(&self.scope_root);
        store
            .delete_chat_storage_by_chat_id_with_workdir(self.address.chat_id().as_str(), true)
            .await
            .map_err(|error| error.to_string())?;
        crate::services::chat_index::delete(&self.scope_root, self.address.chat_id().as_str())
            .await?;
        Ok(())
    }
}

/// Reclaims Chat work directories left behind by an earlier deletion once no
/// non-terminal Task still records a managed cwd inside them.
pub fn reclaim_orphan_chat_workdirs(rua_root: &Path) -> Result<usize, String> {
    let chats = rua_root.join("chats");
    if !chats.is_dir() {
        return Ok(0);
    }
    let active = active_managed_cwds(rua_root)?;
    let mut reclaimed = 0;
    for entry in std::fs::read_dir(&chats).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let chat_dir = entry.path();
        if chat_dir.join("session.json").is_file() {
            continue;
        }
        let workdir = chat_dir.join("workdir");
        if !workdir.is_dir() {
            continue;
        }
        let workdir_text = workdir.to_string_lossy().to_string();
        if active
            .iter()
            .any(|cwd| *cwd == workdir_text || cwd.starts_with(&format!("{workdir_text}/")))
        {
            continue;
        }
        if std::fs::remove_dir_all(&workdir).is_err() {
            continue;
        }
        let _ = std::fs::remove_dir(&chat_dir);
        reclaimed += 1;
    }
    Ok(reclaimed)
}

fn active_managed_cwds(rua_root: &Path) -> Result<Vec<String>, String> {
    let database = rua_root.join("task-runtime.sqlite");
    if !database.is_file() {
        return Ok(Vec::new());
    }
    let connection = rusqlite::Connection::open_with_flags(
        &database,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|error| format!("open Task runtime database: {error}"))?;
    let mut statement = connection
        .prepare(
            "SELECT device_json FROM task_attempts
             WHERE state NOT IN ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .map_err(|error| format!("prepare active Task cwd query: {error}"))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| format!("query active Task cwd: {error}"))?;
    let mut cwds = Vec::new();
    for row in rows {
        let device_json = row.map_err(|error| format!("read active Task cwd: {error}"))?;
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&device_json) else {
            continue;
        };
        if value
            .get("cwd_managed")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            if let Some(cwd) = value.get("public_cwd").and_then(serde_json::Value::as_str) {
                cwds.push(cwd.to_string());
            }
        }
    }
    Ok(cwds)
}

impl ChatDeletionCoordinator {
    pub fn from_rua_root(rua_root: impl AsRef<Path>) -> Self {
        Self {
            intents: ChatDeleteIntentStore::from_rua_root(rua_root),
        }
    }

    pub fn commit_intent(&self, address: &ChatAddress) -> Result<ChatDeleteIntent, String> {
        self.intents.persist(address)
    }
}
