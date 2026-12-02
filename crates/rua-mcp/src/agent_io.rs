use std::path::{Path, PathBuf};

use rua_core::{Result, RuaError};

pub fn resolve_agent_id(agent_id: Option<&str>) -> &str {
    agent_id.unwrap_or("default")
}

pub fn agent_json_path(data_dir: &Path, agent_id: Option<&str>) -> PathBuf {
    let id = resolve_agent_id(agent_id);
    data_dir.join("agents").join(id).join("agent.json")
}

pub fn read_json_file<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read_to_string(path) {
        Ok(content) => {
            let parsed = serde_json::from_str(&content).map_err(|e| RuaError::Config {
                message: format!("Failed to parse {}: {e}", path.display()),
            })?;
            Ok(Some(parsed))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(RuaError::Io {
            message: format!("Failed to read {}: {e}", path.display()),
        }),
    }
}
