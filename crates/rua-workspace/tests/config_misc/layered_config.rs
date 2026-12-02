use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rua_workspace::{resolve_maintenance_interval, MaintenanceConfigSources, RuaRoot};
use serde_json::{json, Value};
use tempfile::TempDir;

const ENV_KEY: &str = "RUA_CONFIG_OVERRIDE";

fn env_guard() -> std::sync::MutexGuard<'static, ()> {
    use std::sync::{Mutex, OnceLock};
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn workspace_root(tmp: &TempDir) -> RuaRoot {
    RuaRoot::new(tmp.path())
}

fn sources(root: &RuaRoot, agent_id: &str) -> MaintenanceConfigSources {
    let workspace = root.agent_workspace(agent_id).expect("valid Agent ID");
    MaintenanceConfigSources::for_workspace(&root.rua_root, &workspace)
}

fn agent_json(root: &RuaRoot, agent_id: &str) -> PathBuf {
    root.agent_workspace(agent_id)
        .expect("valid Agent ID")
        .as_path()
        .join("agent.json")
}

fn resolve(root: &RuaRoot, agent_id: &str) -> Duration {
    resolve_maintenance_interval(&sources(root, agent_id)).expect("interval should resolve")
}

fn hours(value: f64) -> Duration {
    Duration::from_secs_f64(value * 3600.0)
}

#[test]
fn four_layer_priority_order() {
    let _guard = env_guard();
    std::env::remove_var(ENV_KEY);
    let tmp = TempDir::new().unwrap();
    let root = workspace_root(&tmp);
    let agent_id = "agent-a";

    // Default source only kicks in when nothing overrides it.
    assert_eq!(resolve(&root, agent_id), hours(6.0));

    write_json(
        &root.rua_root.join("defaults/config.json"),
        &json!({ "maintenance_interval_hours": 1 }),
    );
    assert_eq!(resolve(&root, agent_id), hours(1.0));

    write_json(
        &root.rua_root.join("config.json"),
        &json!({ "maintenance_interval_hours": 2 }),
    );
    assert_eq!(resolve(&root, agent_id), hours(2.0));

    write_json(
        &agent_json(&root, agent_id),
        &json!({ "maintenance_interval_hours": 3 }),
    );
    assert_eq!(resolve(&root, agent_id), hours(3.0));

    std::env::set_var(ENV_KEY, r#"{"maintenance_interval_hours":4}"#);
    assert_eq!(resolve(&root, agent_id), hours(4.0));

    std::env::remove_var(ENV_KEY);
}

#[test]
fn null_and_non_numeric_values_fall_back_to_default() {
    let _guard = env_guard();
    std::env::remove_var(ENV_KEY);
    let tmp = TempDir::new().unwrap();
    let root = workspace_root(&tmp);
    let agent_id = "agent-b";

    write_json(
        &root.rua_root.join("config.json"),
        &json!({ "maintenance_interval_hours": 2 }),
    );

    // A higher-priority non-numeric value masks the lower layer and resolves
    // to the built-in default, matching the former merged-tree lookup.
    for value in [json!(null), json!("2"), json!(true)] {
        write_json(
            &agent_json(&root, agent_id),
            &json!({ "maintenance_interval_hours": value }),
        );
        assert_eq!(resolve(&root, agent_id), hours(6.0));
    }
}

#[test]
fn non_object_source_hides_lower_sources() {
    let _guard = env_guard();
    std::env::remove_var(ENV_KEY);
    let tmp = TempDir::new().unwrap();
    let root = workspace_root(&tmp);
    let agent_id = "agent-c";

    write_json(
        &root.rua_root.join("config.json"),
        &json!({ "maintenance_interval_hours": 2 }),
    );
    write_json(&agent_json(&root, agent_id), &json!("not-an-object"));
    assert_eq!(resolve(&root, agent_id), hours(6.0));

    write_json(
        &agent_json(&root, agent_id),
        &json!({ "maintenance_interval_hours": 3 }),
    );
    std::env::set_var(ENV_KEY, "[1,2]");
    assert_eq!(resolve(&root, agent_id), hours(6.0));

    std::env::remove_var(ENV_KEY);
}

#[test]
fn invalid_env_override_is_ignored() {
    let _guard = env_guard();
    std::env::remove_var(ENV_KEY);
    let tmp = TempDir::new().unwrap();
    let root = workspace_root(&tmp);
    let agent_id = "agent-d";

    write_json(
        &agent_json(&root, agent_id),
        &json!({ "maintenance_interval_hours": 3 }),
    );
    std::env::set_var(ENV_KEY, "{not valid json");
    assert_eq!(resolve(&root, agent_id), hours(3.0));
    std::env::remove_var(ENV_KEY);
}

#[test]
fn invalid_source_json_is_an_error() {
    let _guard = env_guard();
    std::env::remove_var(ENV_KEY);
    let tmp = TempDir::new().unwrap();
    let root = workspace_root(&tmp);
    let agent_id = "agent-e";

    let global = root.rua_root.join("config.json");
    write_json(&global, &json!({ "maintenance_interval_hours": 2 }));
    fs::write(&global, "{not valid json").unwrap();
    assert!(resolve_maintenance_interval(&sources(&root, agent_id)).is_err());

    write_json(&global, &json!({}));
    let agent_config = agent_json(&root, agent_id);
    fs::create_dir_all(agent_config.parent().unwrap()).unwrap();
    fs::write(agent_config, "{not valid json").unwrap();
    assert!(resolve_maintenance_interval(&sources(&root, agent_id)).is_err());
}

#[test]
fn non_positive_values_are_rejected() {
    let _guard = env_guard();
    std::env::remove_var(ENV_KEY);
    let tmp = TempDir::new().unwrap();
    let root = workspace_root(&tmp);
    let agent_id = "agent-f";

    for value in [0, -1] {
        write_json(
            &agent_json(&root, agent_id),
            &json!({ "maintenance_interval_hours": value }),
        );
        assert!(resolve_maintenance_interval(&sources(&root, agent_id)).is_err());
    }
}

#[test]
fn fractional_hours_are_supported() {
    let _guard = env_guard();
    std::env::remove_var(ENV_KEY);
    let tmp = TempDir::new().unwrap();
    let root = workspace_root(&tmp);
    let agent_id = "agent-g";

    write_json(
        &agent_json(&root, agent_id),
        &json!({ "maintenance_interval_hours": 0.5 }),
    );
    assert_eq!(resolve(&root, agent_id), Duration::from_secs(1800));
}
