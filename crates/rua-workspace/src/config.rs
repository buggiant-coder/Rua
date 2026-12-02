use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::error::WorkspaceError;
use crate::root::WorkspaceRoot;

/// Maintenance interval used when no source supplies a numeric value.
pub const DEFAULT_MAINTENANCE_INTERVAL_HOURS: f64 = 6.0;

const MAINTENANCE_INTERVAL_KEY: &str = "maintenance_interval_hours";
const ENV_OVERRIDE_KEY: &str = "RUA_CONFIG_OVERRIDE";

/// Files and environment override that feed maintenance configuration.
///
/// Sources are evaluated from lowest to highest precedence:
/// default → global → Agent → environment override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceConfigSources {
    pub default_path: PathBuf,
    pub global_path: PathBuf,
    pub agent_path: PathBuf,
    pub env_override: Option<String>,
}

impl MaintenanceConfigSources {
    pub fn for_workspace(rua_root: &Path, workspace_root: &WorkspaceRoot) -> Self {
        Self {
            default_path: rua_root.join("defaults").join("config.json"),
            global_path: rua_root.join("config.json"),
            agent_path: workspace_root.as_path().join("agent.json"),
            env_override: current_env_override(),
        }
    }
}

/// Resolve the maintenance period from the four conventional sources.
///
/// Only `maintenance_interval_hours` is interpreted; no arbitrary JSON tree is
/// merged. Precedence is default → global → Agent → environment override.
///
/// Value handling matches the former merged-tree lookup:
/// - a missing key falls through to the next lower source;
/// - a present non-numeric value hides lower sources and resolves to the
///   default period;
/// - a non-object source hides all lower sources;
/// - an invalid `RUA_CONFIG_OVERRIDE` is logged and skipped;
/// - unreadable or invalid JSON files are configuration errors.
pub fn resolve_maintenance_interval(
    sources: &MaintenanceConfigSources,
) -> Result<Duration, WorkspaceError> {
    let mut effective = None;
    for path in [
        &sources.default_path,
        &sources.global_path,
        &sources.agent_path,
    ] {
        if let Some(layer) = read_source(path)? {
            apply_source(&mut effective, &layer);
        }
    }

    if let Some(env_json) = sources.env_override.as_deref() {
        match serde_json::from_str::<Value>(env_json) {
            Ok(layer) => apply_source(&mut effective, &layer),
            Err(error) => {
                tracing::warn!("RUA_CONFIG_OVERRIDE is not valid JSON, skipping: {error}");
            }
        }
    }

    let hours = effective
        .as_ref()
        .and_then(Value::as_f64)
        .unwrap_or(DEFAULT_MAINTENANCE_INTERVAL_HOURS);
    if !hours.is_finite() || hours <= 0.0 {
        return Err(WorkspaceError::config_invalid(
            "Maintenance interval must be positive and finite",
        ));
    }
    Duration::try_from_secs_f64(hours * 3600.0)
        .map_err(|error| WorkspaceError::config_invalid(error.to_string()))
}

/// Track the effective value of the single maintenance key across layers.
///
/// This reproduces the observable shape of the former deep merge for one
/// scalar key: an object layer overrides the tracked value only when it
/// contains the key, and any non-object layer replaces the whole tree.
fn apply_source(effective: &mut Option<Value>, layer: &Value) {
    match layer {
        Value::Object(map) => {
            if let Some(value) = map.get(MAINTENANCE_INTERVAL_KEY) {
                *effective = Some(value.clone());
            }
        }
        _ => *effective = None,
    }
}

fn read_source(path: &Path) -> Result<Option<Value>, WorkspaceError> {
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path).map_err(|error| {
        WorkspaceError::config_invalid(format!("read config {}: {error}", path.display()))
    })?;
    serde_json::from_str(&content).map(Some).map_err(|error| {
        WorkspaceError::config_invalid(format!("parse config {}: {error}", path.display()))
    })
}

fn current_env_override() -> Option<String> {
    match std::env::var(ENV_OVERRIDE_KEY) {
        Ok(value) if !value.is_empty() => Some(value),
        _ => None,
    }
}
