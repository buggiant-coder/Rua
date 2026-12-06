use std::fs;
use std::path::Path;

use crate::migration::atomic::atomic_write;
use crate::types::RootConfig;

pub fn load_config(config_path: &Path, _rua_root: &Path) -> std::io::Result<RootConfig> {
    let bytes = fs::read(config_path).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("read configuration {}: {error}", config_path.display()),
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("parse configuration {}: {error}", config_path.display()),
        )
    })
}

pub fn save_config(config: &RootConfig, config_path: &Path) -> std::io::Result<()> {
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(config)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    atomic_write(config_path, json.as_bytes())
}

/// Reads the root configuration as a raw JSON object. Missing and empty files
/// are an empty object; non-object roots are rejected. No default keys are
/// materialized, so callers only write the fields they own.
pub(crate) fn load_config_object(
    config_path: &Path,
) -> std::io::Result<serde_json::Map<String, serde_json::Value>> {
    match fs::read(config_path) {
        Ok(bytes) if bytes.is_empty() => Ok(serde_json::Map::new()),
        Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("parse configuration {}: {error}", config_path.display()),
            )
        })? {
            serde_json::Value::Object(root) => Ok(root),
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "configuration {} root must be a JSON object",
                    config_path.display()
                ),
            )),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::Map::new()),
        Err(error) => Err(std::io::Error::new(
            error.kind(),
            format!("read configuration {}: {error}", config_path.display()),
        )),
    }
}

/// Applies a raw read-modify-write to the root configuration while holding the
/// same commit barrier as atomic writes to that path. Working on the JSON object
/// preserves root sections that the typed `RootConfig` does not round-trip.
pub fn update_config_at_path<T>(
    config_path: &Path,
    update: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> std::io::Result<T>,
) -> std::io::Result<T> {
    crate::atomic_write::with_commit_barrier(&[config_path.to_path_buf()], || {
        let mut root = load_config_object(config_path)?;
        let result = update(&mut root)?;
        let json = serde_json::to_vec_pretty(&serde_json::Value::Object(root))
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        crate::atomic_write::atomic_write_locked(config_path, &json)?;
        Ok(result)
    })
}

pub fn load_agent_config(
    agent_id: &str,
    rua_root: &Path,
) -> std::io::Result<crate::types::AgentProfileConfig> {
    let config_path = rua_root.join("config.json");
    let config = load_config(&config_path, rua_root)?;
    let value = config.agents.profiles.get(agent_id).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Agent '{agent_id}' is not registered"),
        )
    })?;
    let reference: crate::types::AgentProfileRef =
        serde_json::from_value(value.clone()).map_err(std::io::Error::other)?;
    let workspace = crate::dirs::shellexpand_path(&reference.workspace_dir);
    let path = workspace.join("agent.json");
    let bytes = fs::read(&path).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("read Agent configuration {}: {error}", path.display()),
        )
    })?;
    let profile: crate::types::AgentProfileConfig =
        serde_json::from_slice(&bytes).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("parse Agent configuration {}: {error}", path.display()),
            )
        })?;
    if profile.id != agent_id || crate::dirs::shellexpand_path(&profile.workspace_dir) != workspace
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Agent '{agent_id}' identity or workspace differs from its registration"),
        ));
    }
    Ok(profile)
}

pub fn save_agent_config(
    config: &crate::types::AgentProfileConfig,
    workspace_dir: &Path,
) -> std::io::Result<()> {
    let agent_json = workspace_dir.join("agent.json");
    let json = serde_json::to_string_pretty(config)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    atomic_write(&agent_json, json.as_bytes())
}
