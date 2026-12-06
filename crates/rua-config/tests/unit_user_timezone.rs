use std::ffi::OsString;
use std::path::Path;

use rua_config::user_timezone::{self, UserTimezoneError};
use rua_config::{save_config, RootConfig};
use serial_test::serial;

struct TzGuard {
    previous: Option<OsString>,
}

impl TzGuard {
    fn set(value: &str) -> Self {
        let previous = std::env::var_os("TZ");
        std::env::set_var("TZ", value);
        Self { previous }
    }
}

impl Drop for TzGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var("TZ", value),
            None => std::env::remove_var("TZ"),
        }
    }
}

fn config_path(root: &Path) -> std::path::PathBuf {
    root.join("config.json")
}

fn read_disk(root: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(config_path(root)).expect("config.json"))
        .expect("valid config json")
}

fn save_timezone(root: &Path, timezone: Option<&str>) {
    save_config(
        &RootConfig {
            user_timezone: timezone.map(str::to_string),
            ..Default::default()
        },
        &config_path(root),
    )
    .expect("save root config");
}

#[test]
#[serial]
fn effective_initializes_missing_timezone_and_persists_detected_value() {
    let dir = tempfile::tempdir().unwrap();
    let _tz = TzGuard::set("Asia/Shanghai");

    assert_eq!(
        user_timezone::effective(dir.path()).expect("effective timezone"),
        "Asia/Shanghai"
    );
    assert_eq!(
        read_disk(dir.path())["user_timezone"],
        serde_json::json!("Asia/Shanghai")
    );
}

#[test]
#[serial]
fn effective_writes_utc_when_detected_timezone_is_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let _tz = TzGuard::set("Invalid/Zone");

    assert_eq!(
        user_timezone::effective(dir.path()).expect("effective timezone"),
        "UTC"
    );
    assert_eq!(
        read_disk(dir.path())["user_timezone"],
        serde_json::json!("UTC")
    );
}

#[test]
#[serial]
fn effective_keeps_existing_value_when_system_timezone_changes() {
    let dir = tempfile::tempdir().unwrap();
    save_timezone(dir.path(), Some("Asia/Shanghai"));
    let _tz = TzGuard::set("America/New_York");

    assert_eq!(
        user_timezone::effective(dir.path()).expect("effective timezone"),
        "Asia/Shanghai"
    );
    assert_eq!(
        read_disk(dir.path())["user_timezone"],
        serde_json::json!("Asia/Shanghai")
    );
}

#[test]
#[serial]
fn effective_reports_invalid_persisted_value_without_rewriting_it() {
    let dir = tempfile::tempdir().unwrap();
    save_timezone(dir.path(), Some("Not/AZone"));
    let _tz = TzGuard::set("Asia/Shanghai");

    let error = user_timezone::effective(dir.path()).expect_err("invalid timezone");
    assert!(matches!(error, UserTimezoneError::Invalid { .. }));
    assert_eq!(
        read_disk(dir.path())["user_timezone"],
        serde_json::json!("Not/AZone")
    );
}

#[test]
fn validate_trims_and_rejects_blank_or_unknown_names() {
    assert_eq!(
        user_timezone::validate("  Asia/Shanghai  ").expect("valid timezone"),
        "Asia/Shanghai"
    );
    assert!(user_timezone::validate("   ").is_err());
    assert!(user_timezone::validate("Not/AZone").is_err());
}

#[test]
fn set_persists_trimmed_value_and_preserves_unrelated_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = config_path(dir.path());
    rua_config::atomic_write_json(
        &path,
        &serde_json::json!({"user_timezone": null, "future_global": {"enabled": true}}),
    )
    .unwrap();

    let saved = user_timezone::set(dir.path(), " America/New_York ").expect("set timezone");
    assert_eq!(saved, "America/New_York");

    let disk = read_disk(dir.path());
    assert_eq!(disk["user_timezone"], serde_json::json!("America/New_York"));
    assert_eq!(disk["future_global"], serde_json::json!({"enabled": true}));
}

#[test]
fn set_rejects_invalid_value_without_mutating_disk() {
    let dir = tempfile::tempdir().unwrap();
    save_timezone(dir.path(), Some("Asia/Shanghai"));

    assert!(user_timezone::set(dir.path(), "Not/AZone").is_err());
    assert_eq!(
        read_disk(dir.path())["user_timezone"],
        serde_json::json!("Asia/Shanghai")
    );
}

#[test]
fn atomic_read_modify_write_preserves_timezone_when_agents_change() {
    let dir = tempfile::tempdir().unwrap();
    save_timezone(dir.path(), Some("Asia/Shanghai"));
    let path = config_path(dir.path());

    rua_config::update_config_at_path(&path, |root| {
        root.insert(
            "agents".to_string(),
            serde_json::json!({"active_agent": "research"}),
        );
        Ok(())
    })
    .expect("update agents");

    let disk = read_disk(dir.path());
    assert_eq!(
        disk["agents"]["active_agent"],
        serde_json::json!("research")
    );
    assert_eq!(disk["user_timezone"], serde_json::json!("Asia/Shanghai"));
}

#[test]
fn concurrent_timezone_and_agent_updates_keep_both_fields() {
    use std::sync::{Arc, Barrier};

    let dir = tempfile::tempdir().unwrap();
    save_timezone(dir.path(), Some("Asia/Shanghai"));
    let path = config_path(dir.path());
    let barrier = Arc::new(Barrier::new(2));

    std::thread::scope(|scope| {
        let start = Arc::clone(&barrier);
        let root = dir.path().to_path_buf();
        scope.spawn(move || {
            start.wait();
            user_timezone::set(&root, "America/New_York").expect("set timezone");
        });

        let start = Arc::clone(&barrier);
        let path = path.clone();
        scope.spawn(move || {
            start.wait();
            rua_config::update_config_at_path(&path, |root| {
                root.insert(
                    "agents".to_string(),
                    serde_json::json!({"active_agent": "research"}),
                );
                Ok(())
            })
            .expect("update agents");
        });
    });

    let disk = read_disk(dir.path());
    assert_eq!(disk["user_timezone"], serde_json::json!("America/New_York"));
    assert_eq!(
        disk["agents"]["active_agent"],
        serde_json::json!("research")
    );
}

const LEGACY_ROOT_KEYS: [&str; 7] = [
    "channels",
    "mcp",
    "tools",
    "acp",
    "last_dispatch",
    "show_tool_details",
    "claude_code",
];

fn legacy_root_config() -> serde_json::Value {
    serde_json::json!({
        "channels": {"console": {"enabled": true}},
        "mcp": {"clients": {"desktop": {"command": "rua-mcp"}}},
        "tools": {"builtin_tools": {"bash": {"enabled": false}}},
        "acp": {"agents": {"codex": {"enabled": true}}},
        "last_dispatch": {"user_id": "old-user"},
        "show_tool_details": true,
        "claude_code": {"enabled": true},
        "future_global": {"enabled": true},
    })
}

fn assert_legacy_root_preserved(disk: &serde_json::Value, original: &serde_json::Value) {
    for key in LEGACY_ROOT_KEYS {
        assert_eq!(
            disk.get(key),
            original.get(key),
            "root section '{key}' must be preserved"
        );
    }
    assert_eq!(
        disk.get("future_global"),
        original.get("future_global"),
        "unknown root section must be preserved"
    );
}

#[test]
#[serial]
fn effective_first_initialization_preserves_legacy_root_sections() {
    let dir = tempfile::tempdir().unwrap();
    let original = legacy_root_config();
    rua_config::atomic_write_json(&config_path(dir.path()), &original).unwrap();
    let _tz = TzGuard::set("Asia/Shanghai");

    assert_eq!(
        user_timezone::effective(dir.path()).expect("effective timezone"),
        "Asia/Shanghai"
    );

    let disk = read_disk(dir.path());
    assert_legacy_root_preserved(&disk, &original);
    assert_eq!(disk["user_timezone"], serde_json::json!("Asia/Shanghai"));
}

#[test]
fn set_preserves_legacy_root_sections() {
    let dir = tempfile::tempdir().unwrap();
    let original = legacy_root_config();
    rua_config::atomic_write_json(&config_path(dir.path()), &original).unwrap();

    user_timezone::set(dir.path(), "Asia/Shanghai").expect("set timezone");

    let disk = read_disk(dir.path());
    assert_legacy_root_preserved(&disk, &original);
    assert_eq!(disk["user_timezone"], serde_json::json!("Asia/Shanghai"));
}

#[test]
fn deleting_user_timezone_removes_key_and_preserves_legacy_root_sections() {
    let dir = tempfile::tempdir().unwrap();
    let mut original = legacy_root_config();
    original["user_timezone"] = serde_json::json!("Asia/Shanghai");
    let path = config_path(dir.path());
    rua_config::atomic_write_json(&path, &original).unwrap();

    rua_config::update_config_at_path(&path, |root| {
        root.remove("user_timezone");
        Ok(())
    })
    .expect("delete user timezone");

    let disk = read_disk(dir.path());
    assert!(disk.get("user_timezone").is_none());
    assert_legacy_root_preserved(&disk, &original);
}
