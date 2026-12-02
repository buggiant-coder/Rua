use std::path::{Path, PathBuf};
use std::sync::Arc;

use cell_store::FileSystemCellStore;
use rua_agent::cells::AgentCells;
use rua_config::AgentProfileConfig;
use serde_json::json;
use tempfile::TempDir;

fn make_cells(data_dir: &Path) -> AgentCells {
    let store = Arc::new(FileSystemCellStore::new());
    AgentCells::new(store, data_dir.join("agents"))
}

fn agent_json_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("agents").join(id).join("agent.json")
}

fn config(id: &str, name: &str) -> AgentProfileConfig {
    serde_json::from_value(json!({"id": id, "name": name})).expect("valid agent config")
}

#[tokio::test]
async fn write_persists_agent_json_immediately() {
    let tmp = TempDir::new().unwrap();
    let cells = make_cells(tmp.path());

    cells
        .full("alpha")
        .write(config("alpha", "Alpha"))
        .await
        .expect("write");

    let raw =
        std::fs::read_to_string(agent_json_path(tmp.path(), "alpha")).expect("agent.json present");
    let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(json["id"], "alpha");
    assert_eq!(json["name"], "Alpha");

    let stored = cells
        .full("alpha")
        .read()
        .await
        .expect("read")
        .expect("stored profile");
    assert_eq!(stored.id, "alpha");
    assert_eq!(stored.name, "Alpha");
}

#[tokio::test]
async fn delete_removes_agent_from_list_and_reads() {
    let tmp = TempDir::new().unwrap();
    let cells = make_cells(tmp.path());

    for (id, name) in [("kept", "Kept"), ("vanishing", "Vanishing")] {
        cells
            .full(id)
            .write(config(id, name))
            .await
            .expect("write");
    }
    assert_eq!(
        cells.list().await.expect("list"),
        vec!["kept".to_string(), "vanishing".to_string()]
    );

    cells.full("vanishing").delete().await.expect("delete");

    assert!(!agent_json_path(tmp.path(), "vanishing").exists());
    assert!(cells
        .full("vanishing")
        .read()
        .await
        .expect("read")
        .is_none());
    assert_eq!(cells.list().await.expect("list"), vec!["kept".to_string()]);
    assert_eq!(
        cells
            .full("kept")
            .read()
            .await
            .expect("read")
            .expect("kept profile")
            .id,
        "kept"
    );
}
