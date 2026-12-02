use rua_core::{ChatAddress, ChatStore, RuaRoot, WorkspaceRoot};

#[test]
fn chats_share_one_root_index_and_media_with_separate_directories() {
    let data_dir = tempfile::tempdir().unwrap();
    let first = ChatStore::resolve(data_dir.path(), ChatAddress::new("first"));
    let second = ChatStore::resolve(data_dir.path(), ChatAddress::new("second"));
    assert_eq!(first.root(), data_dir.path().join("chats"));
    assert_eq!(first.root(), second.root());
    assert_eq!(first.chat_index_path(), second.chat_index_path());
    assert_eq!(first.chat_dir(), data_dir.path().join("chats/first"));
    assert_eq!(first.workdir(), data_dir.path().join("chats/first/workdir"));
    assert_ne!(first.chat_dir(), second.chat_dir());
    assert!(!first.root().exists());
}

#[test]
fn materialization_adapter_uses_a_resolved_chat_workspace() {
    let data_dir = tempfile::tempdir().unwrap();
    let root = RuaRoot::new(data_dir.path()).chat_workspace();
    let staging = WorkspaceRoot::new(root.as_path().join(".materializing/first-attempt"));
    let store = ChatStore::at_workspace(staging.clone(), ChatAddress::new("first"));
    assert_eq!(store.root(), staging.as_path());
    assert_eq!(store.chat_dir(), staging.as_path().join("first"));
}

#[test]
fn chat_directory_is_not_nested_in_an_agent_or_project_workspace() {
    let root = tempfile::tempdir().unwrap();
    let id = "82ff180d-bdf5-47c6-a116-6cc6cf8b78d3";
    for legacy in ["agents/agent-a", "projects/project-b"] {
        let dir = root.path().join(legacy).join("sessions").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session.json"), legacy).unwrap();
    }

    let current = ChatStore::resolve(root.path(), ChatAddress::new(id));
    assert_eq!(current.chat_dir(), root.path().join("chats").join(id));
    assert!(!current.chat_dir().exists());
    for legacy in ["agents/agent-a", "projects/project-b"] {
        let header = root
            .path()
            .join(legacy)
            .join("sessions")
            .join(id)
            .join("session.json");
        assert_eq!(std::fs::read_to_string(header).unwrap(), legacy);
    }
}

#[test]
fn reserved_chat_storage_names_cannot_become_work_directories() {
    let root = tempfile::tempdir().unwrap();
    let rua = RuaRoot::new(root.path());
    for reserved in ["media", "chat-index.sqlite", "sessions", ".materializing"] {
        assert!(
            rua.managed_chat_directory(reserved).is_err(),
            "accepted {reserved}"
        );
    }
    assert_eq!(
        rua.managed_chat_directory("82ff180d-bdf5-47c6-a116-6cc6cf8b78d3")
            .unwrap(),
        root.path()
            .join("chats/82ff180d-bdf5-47c6-a116-6cc6cf8b78d3/workdir")
    );
}
