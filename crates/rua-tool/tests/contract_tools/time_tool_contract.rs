use std::ffi::OsString;
use std::path::Path;
use std::sync::OnceLock;

use rua_config::{save_config, RootConfig};
use rua_contract::Tool;
use rua_core::tool::ToolContext;
use rua_tool::extended::time::{GetCurrentTimeTool, SetUserTimezoneTool};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::Mutex;

fn config_env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct ConfigFileEnvGuard {
    previous: Option<OsString>,
}

impl ConfigFileEnvGuard {
    fn set(path: &std::path::Path) -> Self {
        let previous = std::env::var_os("RUA_CONFIG_FILE");
        std::env::set_var("RUA_CONFIG_FILE", path);
        Self { previous }
    }
}

impl Drop for ConfigFileEnvGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var("RUA_CONFIG_FILE", value),
            None => std::env::remove_var("RUA_CONFIG_FILE"),
        }
    }
}

fn save_timezone(root: &Path, timezone: Option<&str>) {
    save_config(
        &RootConfig {
            user_timezone: timezone.map(str::to_string),
            ..Default::default()
        },
        &root.join("config.json"),
    )
    .expect("save root config");
}

fn read_timezone(root: &Path) -> Option<String> {
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("config.json")).expect("config.json"))
            .expect("valid config json");
    value
        .get("user_timezone")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

fn context_for(root: &Path) -> ToolContext {
    ToolContext {
        rua_root: Some(root.to_path_buf()),
        working_dir: root.join("agents").join("agent"),
        ..Default::default()
    }
}

#[tokio::test]
async fn time_now_uses_timezone_from_root_config_when_argument_is_omitted() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    let config_path = root.path().join("config.json");
    let _guard = ConfigFileEnvGuard::set(&config_path);

    save_timezone(root.path(), Some("Asia/Shanghai"));

    let result = GetCurrentTimeTool::new()
        .call(json!({}), ToolContext::default())
        .await
        .expect("time_now result");
    let text = result.text_content();

    assert!(
        text.contains(" Asia/Shanghai ("),
        "time_now should use config.json.user_timezone, got: {text}"
    );
}

#[tokio::test]
async fn time_now_uses_context_timezone() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    let mut ctx = context_for(root.path());
    ctx.user_timezone = Some("Asia/Shanghai".to_string());

    let result = GetCurrentTimeTool::new()
        .call(json!({}), ctx)
        .await
        .expect("time_now result");

    assert!(
        result.text_content().contains(" Asia/Shanghai ("),
        "got: {}",
        result.text_content()
    );
}

#[tokio::test]
async fn time_now_reads_rua_root_when_context_timezone_is_none() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    save_timezone(root.path(), Some("Asia/Shanghai"));

    let result = GetCurrentTimeTool::new()
        .call(json!({}), context_for(root.path()))
        .await
        .expect("time_now result");

    assert!(
        result.text_content().contains(" Asia/Shanghai ("),
        "got: {}",
        result.text_content()
    );
}

#[tokio::test]
async fn time_now_explicit_timezone_is_ephemeral() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    save_timezone(root.path(), Some("Asia/Shanghai"));

    let result = GetCurrentTimeTool::new()
        .call(
            json!({"timezone": "America/New_York"}),
            context_for(root.path()),
        )
        .await
        .expect("time_now result");

    assert!(
        result.text_content().contains(" America/New_York ("),
        "got: {}",
        result.text_content()
    );
    assert_eq!(read_timezone(root.path()).as_deref(), Some("Asia/Shanghai"));
}

#[tokio::test]
async fn time_now_rejects_invalid_explicit_timezone() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    save_timezone(root.path(), Some("Asia/Shanghai"));

    let result = GetCurrentTimeTool::new()
        .call(json!({"timezone": "Not/AZone"}), context_for(root.path()))
        .await
        .expect("time_now result");

    assert!(result.is_error, "invalid timezone must be a tool error");
    assert!(
        result.text_content().contains("invalid IANA timezone"),
        "got: {}",
        result.text_content()
    );
}

#[tokio::test]
async fn time_now_reports_invalid_persisted_timezone() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    save_timezone(root.path(), Some("Not/AZone"));

    let result = GetCurrentTimeTool::new()
        .call(json!({}), context_for(root.path()))
        .await
        .expect("time_now result");

    assert!(result.is_error, "invalid config must be a tool error");
    assert!(
        result.text_content().contains("invalid IANA timezone"),
        "got: {}",
        result.text_content()
    );
}

#[tokio::test]
async fn set_timezone_persists_to_context_rua_root() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    save_timezone(root.path(), Some("Asia/Shanghai"));

    let result = SetUserTimezoneTool::new()
        .call(
            json!({"timezone_name": " America/New_York "}),
            context_for(root.path()),
        )
        .await
        .expect("set_timezone result");

    assert!(!result.is_error, "got: {}", result.text_content());
    assert!(
        result.text_content().contains("America/New_York"),
        "got: {}",
        result.text_content()
    );
    assert_eq!(
        read_timezone(root.path()).as_deref(),
        Some("America/New_York")
    );
}

#[tokio::test]
async fn set_timezone_rejects_invalid_value_without_mutation() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    save_timezone(root.path(), Some("Asia/Shanghai"));

    let result = SetUserTimezoneTool::new()
        .call(
            json!({"timezone_name": "Not/AZone"}),
            context_for(root.path()),
        )
        .await
        .expect("set_timezone result");

    assert!(result.is_error, "invalid timezone must be a tool error");
    assert_eq!(read_timezone(root.path()).as_deref(), Some("Asia/Shanghai"));
}

#[tokio::test]
async fn set_timezone_reports_persist_failure() {
    let _lock = config_env_lock().lock().await;
    let root = TempDir::new().expect("tempdir");
    let file_instead_of_root = root.path().join("not-a-directory");
    std::fs::write(&file_instead_of_root, b"file").expect("write file");

    let result = SetUserTimezoneTool::new()
        .call(
            json!({"timezone_name": "Asia/Shanghai"}),
            context_for(&file_instead_of_root),
        )
        .await
        .expect("set_timezone result");

    assert!(result.is_error, "persist failure must be a tool error");
    assert!(
        result.text_content().contains("failed to persist timezone"),
        "got: {}",
        result.text_content()
    );
}
