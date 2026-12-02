use std::path::{Path, PathBuf};
use std::sync::Arc;

use cell_store::FileSystemCellStore;
use mcp_manager::types::McpServerId;
use rua_core::{Result, RuaError};

use crate::agent_io::read_json_file;
use crate::agent_mcp_cells::AgentMcpCells;
use crate::client_store::{McpClientStore, SharedConflictMode};
use crate::secret_field_io;
use crate::shared_cells::SharedMcpCells;
use crate::store_dto::{
    self, SharedMcpAgentResult, SharedMcpBroadcastRequest, SharedMcpBroadcastResponse,
    SharedMcpClientConfig, SharedMcpClientCreate, SharedMcpClientUpdate, SharedMcpSyncRequest,
};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct SharedMcpFile {
    #[serde(default)]
    pub clients: serde_json::Map<String, serde_json::Value>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone)]
pub struct SharedMcpStore {
    data_dir: PathBuf,
    device_key: Option<[u8; 32]>,
    /// Used only when callers do not pass the server's shared cell handles.
    fallback_cells: Arc<FileSystemCellStore>,
    agent_mcp_cells: Option<Arc<AgentMcpCells>>,
    shared_mcp_cells: Option<Arc<SharedMcpCells>>,
}

impl SharedMcpStore {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            device_key: None,
            fallback_cells: Arc::new(FileSystemCellStore::new()),
            agent_mcp_cells: None,
            shared_mcp_cells: None,
        }
    }

    pub fn with_device_key(mut self, device_key: [u8; 32]) -> Self {
        self.device_key = Some(device_key);
        self
    }

    /// Reuse the server's Agent MCP section repository so bulk writes share
    /// the same in-process file locks and cache as the CRUD endpoints.
    pub fn with_agent_mcp_cells(mut self, cells: Arc<AgentMcpCells>) -> Self {
        self.agent_mcp_cells = Some(cells);
        self
    }

    /// Reuse the server's shared catalog repository.
    pub fn with_shared_mcp_cells(mut self, cells: Arc<SharedMcpCells>) -> Self {
        self.shared_mcp_cells = Some(cells);
        self
    }

    fn agent_cells(&self) -> Arc<AgentMcpCells> {
        match &self.agent_mcp_cells {
            Some(cells) => Arc::clone(cells),
            None => Arc::new(AgentMcpCells::new(
                Arc::clone(&self.fallback_cells),
                self.data_dir.join("agents"),
            )),
        }
    }

    fn shared_cells(&self) -> Arc<SharedMcpCells> {
        match &self.shared_mcp_cells {
            Some(cells) => Arc::clone(cells),
            None => {
                let cells =
                    SharedMcpCells::new(Arc::clone(&self.fallback_cells), self.shared_mcp_path());
                Arc::new(match self.device_key {
                    Some(key) => cells.with_device_key(key),
                    None => cells,
                })
            }
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn shared_mcp_path(&self) -> PathBuf {
        self.data_dir.join("shared_mcp.json")
    }

    fn device_key(&self) -> Option<&[u8; 32]> {
        self.device_key.as_ref()
    }

    fn decrypt_mcp_value(&self, value: &serde_json::Value) -> Result<serde_json::Value> {
        secret_field_io::decrypt_client_value(value, self.device_key()).map_err(secret_io_error)
    }

    fn load_shared_mcp(&self) -> Result<SharedMcpFile> {
        let Some(raw) = read_json_file::<serde_json::Value>(&self.shared_mcp_path())? else {
            return Ok(SharedMcpFile::default());
        };
        let decrypted = self.decrypt_mcp_value(&raw)?;
        serde_json::from_value(decrypted).map_err(|e| RuaError::Config {
            message: format!("Failed to parse decrypted shared_mcp.json: {e}"),
        })
    }

    pub fn list_agent_ids(&self) -> Result<Vec<String>> {
        let ws_dir = self.data_dir.join("agents");
        if !ws_dir.exists() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        let entries = std::fs::read_dir(&ws_dir).map_err(|e| RuaError::Io {
            message: format!("Failed to read workspaces dir: {e}"),
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| RuaError::Io {
                message: format!("Failed to read dir entry: {e}"),
            })?;
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    if entry.path().join("agent.json").exists() {
                        ids.push(name.to_string());
                    }
                }
            }
        }
        Ok(ids)
    }

    pub fn value_to_dto(key: &str, value: &serde_json::Value) -> Result<SharedMcpClientConfig> {
        let server: store_dto::McpServerConfig =
            serde_json::from_value(value.clone()).map_err(|e| RuaError::Config {
                message: format!("Failed to parse MCP client '{key}': {e}"),
            })?;
        Ok(SharedMcpClientConfig {
            key: key.to_string(),
            server,
        })
    }

    pub fn create_to_value(create: &SharedMcpClientCreate) -> Result<serde_json::Value> {
        let mut map = serde_json::Map::new();
        map.insert(
            "name".into(),
            serde_json::Value::String(create.name.clone()),
        );
        map.insert("enabled".into(), serde_json::Value::Bool(create.enabled));
        map.insert(
            "transport".into(),
            serde_json::Value::String(if create.transport.is_empty() {
                "stdio".to_string()
            } else {
                create.transport.clone()
            }),
        );
        map.insert(
            "command".into(),
            serde_json::Value::String(create.command.clone().unwrap_or_default()),
        );
        map.insert(
            "args".into(),
            serde_json::to_value(&create.args).unwrap_or(serde_json::Value::Array(vec![])),
        );
        map.insert(
            "env".into(),
            create
                .env
                .clone()
                .unwrap_or(serde_json::Value::Object(serde_json::Map::new())),
        );
        map.insert(
            "url".into(),
            serde_json::Value::String(create.url.clone().unwrap_or_default()),
        );
        map.insert(
            "headers".into(),
            create
                .headers
                .clone()
                .unwrap_or(serde_json::Value::Object(serde_json::Map::new())),
        );
        map.insert(
            "description".into(),
            serde_json::Value::String(String::new()),
        );
        map.insert("cwd".into(), serde_json::Value::String(String::new()));
        if let Some(oauth) = &create.oauth {
            map.insert(
                "oauth".into(),
                serde_json::to_value(oauth).unwrap_or(serde_json::Value::Null),
            );
        }
        if !create.disabled_tools.is_empty() {
            map.insert(
                "disabled_tools".into(),
                serde_json::to_value(&create.disabled_tools)
                    .unwrap_or(serde_json::Value::Array(vec![])),
            );
        }
        for (k, v) in &create.extra {
            map.insert(k.clone(), v.clone());
        }
        Ok(serde_json::Value::Object(map))
    }

    pub fn apply_update(existing: &mut serde_json::Value, update: &SharedMcpClientUpdate) {
        if let serde_json::Value::Object(ref mut map) = existing {
            if let Some(ref name) = update.name {
                map.insert("name".into(), serde_json::Value::String(name.clone()));
            }
            if let Some(enabled) = update.enabled {
                map.insert("enabled".into(), serde_json::Value::Bool(enabled));
            }
            if let Some(ref transport) = update.transport {
                map.insert(
                    "transport".into(),
                    serde_json::Value::String(transport.clone()),
                );
            }
            if let Some(ref command) = update.command {
                map.insert("command".into(), serde_json::Value::String(command.clone()));
            }
            if let Some(ref args) = update.args {
                if let Ok(args_val) = serde_json::to_value(args) {
                    map.insert("args".into(), args_val);
                }
            }
            if let Some(ref env) = update.env {
                map.insert("env".into(), env.clone());
            }
            if let Some(ref url) = update.url {
                map.insert("url".into(), serde_json::Value::String(url.clone()));
            }
            if let Some(ref headers) = update.headers {
                map.insert("headers".into(), headers.clone());
            }
            if let Some(ref oauth) = update.oauth {
                map.insert(
                    "oauth".into(),
                    serde_json::to_value(oauth).unwrap_or(serde_json::Value::Null),
                );
            }
            if let Some(ref disabled_tools) = update.disabled_tools {
                if let Ok(value) = serde_json::to_value(disabled_tools) {
                    map.insert("disabled_tools".into(), value);
                }
            }
            for (k, v) in &update.extra {
                map.insert(k.clone(), v.clone());
            }
        }
    }

    /// Copies shared catalog entries into each target Agent's MCP section.
    ///
    /// Each target is one fallible cell transaction against `$.mcp`; other
    /// Agent profile fields are never read, merged, or rewritten. A target
    /// that does not exist is reported as an error instead of being created.
    pub async fn broadcast(
        &self,
        req: SharedMcpBroadcastRequest,
    ) -> Result<SharedMcpBroadcastResponse> {
        let shared_file = self.load_shared_mcp()?;

        let client_keys: Vec<String> = if req.client_keys.is_empty() {
            shared_file.clients.keys().cloned().collect()
        } else {
            req.client_keys.clone()
        };

        let agent_ids = if req.agent_ids.is_empty() {
            self.list_agent_ids()?
        } else {
            req.agent_ids.clone()
        };

        let conflict_mode = SharedConflictMode::from_request(
            req.extra
                .get("conflict_mode")
                .and_then(|value| value.as_str()),
        );
        let client_store =
            McpClientStore::with_agent_mcp_cells(self.data_dir.clone(), self.agent_cells());
        let client_store = match self.device_key {
            Some(key) => client_store.with_device_key(key),
            None => client_store,
        };

        let mut results = Vec::new();
        for agent_id in &agent_ids {
            match client_store
                .apply_shared_clients(agent_id, &shared_file.clients, &client_keys, conflict_mode)
                .await
            {
                Ok(outcome) => {
                    let error = if outcome.conflicted {
                        Some("conflict".into())
                    } else if outcome.skipped {
                        Some("skipped".into())
                    } else {
                        None
                    };
                    results.push(SharedMcpAgentResult {
                        agent_id: agent_id.clone(),
                        success: !outcome.conflicted,
                        error,
                        committed_value: Some(outcome.committed),
                        extra: serde_json::Map::from_iter([(
                            "changed".into(),
                            serde_json::Value::Bool(outcome.changed),
                        )]),
                    });
                }
                Err(RuaError::NotFound { .. }) => {
                    results.push(SharedMcpAgentResult {
                        agent_id: agent_id.clone(),
                        success: false,
                        error: Some(format!("agent '{agent_id}' not found")),
                        committed_value: None,
                        extra: serde_json::Map::new(),
                    });
                }
                Err(e) => {
                    results.push(SharedMcpAgentResult {
                        agent_id: agent_id.clone(),
                        success: false,
                        error: Some(format!("failed to save: {e}")),
                        committed_value: None,
                        extra: serde_json::Map::new(),
                    });
                }
            }
        }

        Ok(SharedMcpBroadcastResponse {
            results,
            extra: serde_json::Map::new(),
        })
    }

    /// Copies MCP clients from one Agent into the shared catalog.
    ///
    /// Each client key is committed through the shared cell repository, so
    /// conflict checks and writes happen under the same file lock. Unknown
    /// client JSON fields are preserved verbatim.
    pub async fn sync_from_agent(
        &self,
        req: SharedMcpSyncRequest,
    ) -> Result<SharedMcpBroadcastResponse> {
        let agent_cells = self.agent_cells();
        if !agent_cells
            .exists(&req.agent_id)
            .await
            .map_err(|e| agent_cells_error(&req.agent_id, e))?
        {
            return Err(RuaError::NotFound {
                resource: "agent".into(),
                id: req.agent_id.clone(),
            });
        }

        let raw_agent_mcp = agent_cells
            .cell(&req.agent_id)
            .read_value()
            .await
            .map_err(|e| agent_cells_error(&req.agent_id, e))?;
        let agent_mcp_clients = match raw_agent_mcp {
            Some(raw) => {
                let decrypted = self.decrypt_mcp_value(&raw)?;
                decrypted["clients"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
            }
            None => serde_json::Map::new(),
        };

        let client_keys: Vec<String> = if req.client_keys.is_empty() {
            agent_mcp_clients.keys().cloned().collect()
        } else {
            req.client_keys.clone()
        };

        let shared_cells = self.shared_cells();
        let conflict_mode = SharedConflictMode::from_request(
            req.extra
                .get("conflict_mode")
                .and_then(|value| value.as_str()),
        );

        let mut results = Vec::new();
        for key in &client_keys {
            let Some(value) = agent_mcp_clients.get(key) else {
                results.push(SharedMcpAgentResult {
                    agent_id: req.agent_id.clone(),
                    success: false,
                    error: Some(format!("MCP client '{key}' not found in source agent")),
                    committed_value: None,
                    extra: serde_json::Map::from_iter([
                        ("client_key".into(), serde_json::Value::String(key.clone())),
                        ("status".into(), serde_json::Value::String("error".into())),
                    ]),
                });
                continue;
            };

            let mut status = "unchanged";
            let committed = shared_cells
                .cell(&McpServerId::new(key))
                .try_update_value(|current| match (&current, conflict_mode) {
                    (Some(existing), _) if existing == value => {
                        status = "unchanged";
                        Ok(existing.clone())
                    }
                    (Some(existing), SharedConflictMode::Skip) => {
                        status = "skipped";
                        Ok(existing.clone())
                    }
                    (Some(existing), SharedConflictMode::Ask) => {
                        status = "conflict";
                        Ok(existing.clone())
                    }
                    (Some(_), SharedConflictMode::Overwrite) => {
                        status = "overwritten";
                        Ok(value.clone())
                    }
                    (None, _) => {
                        status = "created";
                        Ok(value.clone())
                    }
                })
                .await;

            match committed {
                Ok(committed) => {
                    let error = match status {
                        "conflict" => Some("conflict".into()),
                        "skipped" => Some("skipped".into()),
                        _ => None,
                    };
                    results.push(SharedMcpAgentResult {
                        agent_id: req.agent_id.clone(),
                        success: status != "conflict",
                        error,
                        committed_value: Some(committed),
                        extra: serde_json::Map::from_iter([
                            ("client_key".into(), serde_json::Value::String(key.clone())),
                            ("status".into(), serde_json::Value::String(status.into())),
                        ]),
                    });
                }
                Err(e) => {
                    results.push(SharedMcpAgentResult {
                        agent_id: req.agent_id.clone(),
                        success: false,
                        error: Some(format!("failed to save: {e}")),
                        committed_value: None,
                        extra: serde_json::Map::from_iter([
                            ("client_key".into(), serde_json::Value::String(key.clone())),
                            ("status".into(), serde_json::Value::String("error".into())),
                        ]),
                    });
                }
            }
        }

        Ok(SharedMcpBroadcastResponse {
            results,
            extra: serde_json::Map::new(),
        })
    }
}

fn agent_cells_error(agent_id: &str, err: mcp_manager::error::McpError) -> RuaError {
    RuaError::Mcp {
        server: agent_id.to_string(),
        message: err.to_string(),
    }
}

fn secret_io_error(err: std::io::Error) -> RuaError {
    RuaError::Config {
        message: format!("MCP secret field IO failed: {err}"),
    }
}
