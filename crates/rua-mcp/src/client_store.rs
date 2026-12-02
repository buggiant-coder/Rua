use std::path::{Path, PathBuf};
use std::sync::Arc;

use rua_core::{Result, RuaError};
use tracing::warn;

use crate::agent_mcp_cells::AgentMcpCells;
use crate::secret_field_io;
use crate::secret_mask;
use crate::shared_store::SharedMcpStore;
use crate::store_dto::{McpClientConfig, McpClientCreate, McpClientUpdate, McpOAuthConfig};

/// Agent-scoped MCP client persistence.
///
/// Every mutation is a single `CellStore::try_update` transaction on the
/// Agent's `$.mcp` section: decode/decrypt the current section, apply the
/// typed mutation, encrypt, and commit while holding the file lock. The
/// returned DTO always comes from the committed value.
#[derive(Clone)]
pub struct McpClientStore {
    data_dir: PathBuf,
    agent_mcp_cells: Arc<AgentMcpCells>,
    device_key: Option<[u8; 32]>,
}

struct LoadedMcpClients {
    clients: serde_json::Map<String, serde_json::Value>,
}

impl McpClientStore {
    pub fn with_agent_mcp_cells(data_dir: PathBuf, agent_mcp_cells: Arc<AgentMcpCells>) -> Self {
        Self {
            data_dir,
            agent_mcp_cells,
            device_key: None,
        }
    }

    pub fn with_device_key(mut self, device_key: [u8; 32]) -> Self {
        self.device_key = Some(device_key);
        self
    }

    pub fn with_agent_mcp_cells_and_key(
        data_dir: PathBuf,
        agent_mcp_cells: Arc<AgentMcpCells>,
        device_key: [u8; 32],
    ) -> Self {
        Self::with_agent_mcp_cells(data_dir, agent_mcp_cells).with_device_key(device_key)
    }

    pub fn decrypt_mcp_value(
        value: &serde_json::Value,
        device_key: Option<&[u8; 32]>,
    ) -> Result<serde_json::Value> {
        secret_field_io::decrypt_client_value(value, device_key).map_err(secret_io_error)
    }

    pub fn encrypt_mcp_value(
        value: &serde_json::Value,
        device_key: Option<&[u8; 32]>,
        scope_hint: impl AsRef<str>,
    ) -> Result<serde_json::Value> {
        secret_field_io::encrypt_client_value(value, device_key, scope_hint)
            .map_err(secret_io_error)
    }

    fn device_key(&self) -> Option<&[u8; 32]> {
        self.device_key.as_ref()
    }

    fn decrypt_for_load(&self, value: &serde_json::Value) -> Result<serde_json::Value> {
        Self::decrypt_mcp_value(value, self.device_key())
    }

    pub fn mcp_config_from_decrypted_value(
        value: serde_json::Value,
    ) -> Result<mcp_manager::types::McpConfig> {
        serde_json::from_value(value).map_err(|e| RuaError::Config {
            message: format!("failed to deserialize decrypted MCP config: {e}"),
        })
    }

    pub fn decrypt_mcp_config(
        value: &serde_json::Value,
        device_key: Option<&[u8; 32]>,
    ) -> Result<mcp_manager::types::McpConfig> {
        Self::mcp_config_from_decrypted_value(Self::decrypt_mcp_value(value, device_key)?)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn require_agent_id(agent_id: Option<&str>) -> Result<&str> {
        agent_id.ok_or_else(|| RuaError::Config {
            message: "MCP client store requires an explicit agent id".into(),
        })
    }

    async fn load(&self, agent_id: Option<&str>) -> Result<LoadedMcpClients> {
        let agent_id = Self::require_agent_id(agent_id)?;
        let raw = self
            .agent_mcp_cells
            .cell(agent_id)
            .read_value()
            .await
            .map_err(|e| RuaError::Mcp {
                server: agent_id.to_string(),
                message: e.to_string(),
            })?
            .unwrap_or_else(|| serde_json::json!({"clients": {}}));
        let mcp_value = self.decrypt_for_load(&raw)?;
        Ok(LoadedMcpClients {
            clients: clients_from_mcp_value(&mcp_value),
        })
    }

    /// Applies `mutate` inside the Agent MCP cell transaction and returns the
    /// decrypted, committed MCP section.
    async fn commit_clients<F>(
        &self,
        agent_id: Option<&str>,
        mutate: F,
    ) -> Result<serde_json::Value>
    where
        F: FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> Result<()> + Send,
    {
        let agent_id = Self::require_agent_id(agent_id)?.to_string();
        let scope_agent_id = agent_id.clone();
        let device_key = self.device_key;
        let committed = self
            .agent_mcp_cells
            .cell(&agent_id)
            .try_update_value(move |current| {
                let original = match current.as_ref() {
                    Some(raw) => Self::decrypt_mcp_value(raw, device_key.as_ref())?,
                    None => serde_json::json!({"clients": {}}),
                };
                let mut next = original.clone();
                let mut clients = clients_from_mcp_value(&next);
                mutate(&mut clients)?;
                set_clients_in_mcp_value(&mut next, clients);
                if next == original {
                    return Ok(current.unwrap_or(serde_json::Value::Null));
                }
                Self::encrypt_mcp_value(
                    &next,
                    device_key.as_ref(),
                    format!("agent:{scope_agent_id}:mcp"),
                )
            })
            .await
            .map_err(|e| RuaError::Mcp {
                server: agent_id.clone(),
                message: e.to_string(),
            })??;
        match committed {
            serde_json::Value::Null => Ok(serde_json::json!({"clients": {}})),
            raw => self.decrypt_for_load(&raw),
        }
    }

    fn committed_client(
        committed: &serde_json::Value,
        client_key: &str,
    ) -> Result<McpClientConfig> {
        let clients = clients_from_mcp_value(committed);
        let value = clients.get(client_key).ok_or_else(|| RuaError::Runtime {
            message: format!("committed MCP config is missing client '{client_key}'"),
        })?;
        Self::value_to_dto_masked(client_key, value)
    }

    fn value_to_dto_masked(key: &str, value: &serde_json::Value) -> Result<McpClientConfig> {
        let mut dto_result = SharedMcpStore::value_to_dto(key, value)?;
        secret_mask::mask_client_secrets(&mut dto_result);
        Ok(dto_result)
    }

    pub async fn list_clients(&self, agent_id: Option<&str>) -> Result<Vec<McpClientConfig>> {
        let loaded = self.load(agent_id).await?;
        let mut result = Vec::new();
        for (key, value) in &loaded.clients {
            match Self::value_to_dto_masked(key, value) {
                Ok(dto) => result.push(dto),
                Err(e) => warn!("Failed to parse MCP client '{key}': {e}"),
            }
        }
        Ok(result)
    }

    pub async fn get_client(
        &self,
        agent_id: Option<&str>,
        client_key: &str,
    ) -> Result<Option<McpClientConfig>> {
        let loaded = self.load(agent_id).await?;
        match loaded.clients.get(client_key) {
            Some(value) => Ok(Some(Self::value_to_dto_masked(client_key, value)?)),
            None => Ok(None),
        }
    }

    pub async fn get_client_for_execution(
        &self,
        agent_id: Option<&str>,
        client_key: &str,
    ) -> Result<Option<McpClientConfig>> {
        let loaded = self.load(agent_id).await?;
        match loaded.clients.get(client_key) {
            Some(value) => Ok(Some(SharedMcpStore::value_to_dto(client_key, value)?)),
            None => Ok(None),
        }
    }

    pub async fn create_client(
        &self,
        agent_id: Option<&str>,
        config_create: McpClientCreate,
    ) -> Result<McpClientConfig> {
        let key = config_create.key.clone();
        let value = SharedMcpStore::create_to_value(&config_create)?;
        let committed = self
            .commit_clients(agent_id, move |clients| {
                if clients.contains_key(&key) {
                    return Err(RuaError::Validation {
                        message: format!("MCP client '{key}' already exists"),
                    });
                }
                clients.insert(key.clone(), value);
                Ok(())
            })
            .await?;
        Self::committed_client(&committed, &config_create.key)
    }

    pub async fn update_client(
        &self,
        agent_id: Option<&str>,
        client_key: &str,
        mut update: McpClientUpdate,
    ) -> Result<McpClientConfig> {
        let key = client_key.to_string();
        let committed = self
            .commit_clients(agent_id, move |clients| {
                let entry = clients.get_mut(&key).ok_or_else(|| RuaError::NotFound {
                    resource: "mcp_client".into(),
                    id: key.clone(),
                })?;
                secret_mask::restore_masked_values(&mut update, entry);
                SharedMcpStore::apply_update(entry, &update);
                Ok(())
            })
            .await?;
        Self::committed_client(&committed, client_key)
    }

    pub async fn toggle_client(
        &self,
        agent_id: Option<&str>,
        client_key: &str,
        enabled: bool,
    ) -> Result<McpClientConfig> {
        let key = client_key.to_string();
        let committed = self
            .commit_clients(agent_id, move |clients| {
                let entry = clients.get_mut(&key).ok_or_else(|| RuaError::NotFound {
                    resource: "mcp_client".into(),
                    id: key.clone(),
                })?;
                if let serde_json::Value::Object(ref mut map) = entry {
                    map.insert("enabled".into(), serde_json::Value::Bool(enabled));
                }
                Ok(())
            })
            .await?;
        Self::committed_client(&committed, client_key)
    }

    pub async fn set_oauth(
        &self,
        agent_id: Option<&str>,
        client_key: &str,
        oauth: Option<McpOAuthConfig>,
    ) -> Result<McpClientConfig> {
        let key = client_key.to_string();
        let committed = self
            .commit_clients(agent_id, move |clients| {
                let entry = clients.get_mut(&key).ok_or_else(|| RuaError::NotFound {
                    resource: "mcp_client".into(),
                    id: key.clone(),
                })?;
                if let serde_json::Value::Object(ref mut map) = entry {
                    match oauth {
                        Some(value) => {
                            map.insert(
                                "oauth".into(),
                                serde_json::to_value(value).map_err(|e| RuaError::Config {
                                    message: format!("Failed to serialize MCP oauth config: {e}"),
                                })?,
                            );
                        }
                        None => {
                            map.remove("oauth");
                        }
                    }
                }
                Ok(())
            })
            .await?;
        Self::committed_client(&committed, client_key)
    }

    pub async fn delete_client(&self, agent_id: Option<&str>, client_key: &str) -> Result<()> {
        let key = client_key.to_string();
        self.commit_clients(agent_id, move |clients| {
            if clients.remove(&key).is_none() {
                return Err(RuaError::NotFound {
                    resource: "mcp_client".into(),
                    id: key,
                });
            }
            Ok(())
        })
        .await?;
        Ok(())
    }
}

fn secret_io_error(err: std::io::Error) -> RuaError {
    RuaError::Config {
        message: format!("failed to process encrypted MCP secret fields: {err}"),
    }
}

fn clients_from_mcp_value(
    mcp_value: &serde_json::Value,
) -> serde_json::Map<String, serde_json::Value> {
    mcp_value["clients"]
        .as_object()
        .cloned()
        .unwrap_or_default()
}

fn set_clients_in_mcp_value(
    mcp_value: &mut serde_json::Value,
    clients: serde_json::Map<String, serde_json::Value>,
) {
    match mcp_value.as_object_mut() {
        Some(obj) => {
            obj.insert("clients".to_string(), serde_json::Value::Object(clients));
        }
        None => {
            *mcp_value = serde_json::json!({"clients": clients});
        }
    }
}
