//! Provider configuration is call data: every execution reads the current
//! configuration, captures the parameters it needs, and sends them on its own
//! request. Saving a provider must not require registering a runtime object.

use std::sync::Arc;
use std::time::Duration;

use agent_types::{ChatRequest, ModelDialogueItem, Role};
use cell_store::FileSystemCellStore;
use rua_provider::config_loader::{ProviderConfig, ProviderConfigLoader, ProviderModelEntry};
use rua_provider::ProviderCells;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn config(provider_id: &str, base_url: String, api_key: &str, model: &str) -> ProviderConfig {
    ProviderConfig {
        id: provider_id.into(),
        name: "Call Data".into(),
        base_url,
        api_key: api_key.into(),
        api_keys: Vec::new(),
        api_key_prefixes: Vec::new(),
        headers: serde_json::Map::new(),
        custom_headers: serde_json::Map::new(),
        chat_model: Some("OpenAIChatModel".into()),
        models: vec![ProviderModelEntry {
            id: model.into(),
            name: model.into(),
            supports_multimodal: None,
            supports_image: None,
            supports_video: None,
            probe_source: None,
            context_window: Some(8_192),
            max_output_tokens: None,
            generate_kwargs: serde_json::Map::new(),
            thinking_enabled: None,
            thinking_budget: None,
            reasoning_effort: None,
            thinking_param_style: None,
            reasoning_effort_options: Vec::new(),
            thinking_budget_range: None,
            relay_reasoning: None,
            extra: serde_json::Map::new(),
        }],
        extra_models: Vec::new(),
        timeout: Some(2),
        generate_kwargs: serde_json::Map::new(),
        support_model_discovery: false,
        support_connection_check: false,
        is_local: true,
        api_key_prefix: String::new(),
        is_custom: true,
        is_plugin: false,
        freeze_url: false,
        require_api_key: true,
        provider_group: String::new(),
        provider_group_name: String::new(),
        provider_variant: String::new(),
        base_url_options: Vec::new(),
        thinking_param_style: None,
        reasoning_effort_options: Vec::new(),
        thinking_budget_range: None,
        extra: serde_json::Map::new(),
    }
}

fn request() -> ChatRequest {
    ChatRequest::new(vec![ModelDialogueItem::text(Role::User, "hello")])
}

/// A one-endpoint upstream that records the exact headers and body of each
/// request. It keeps listening so a test can capture several calls.
struct Upstream {
    listener: TcpListener,
}

impl Upstream {
    async fn start() -> Self {
        Self {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.listener.local_addr().unwrap())
    }

    async fn serve_one(&self) -> (String, Value) {
        let (mut socket, _) = self.listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        let (headers, body) = loop {
            let read = socket.read(&mut buffer).await.unwrap();
            assert!(read > 0, "request closed before body");
            bytes.extend_from_slice(&buffer[..read]);
            if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..end]).to_string();
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + length {
                    break (
                        headers,
                        serde_json::from_slice::<Value>(&bytes[end + 4..end + 4 + length])
                            .unwrap(),
                    );
                }
            }
        };
        let response = r#"{"choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}]}"#;
        socket
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response}",
                    response.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        (headers, body)
    }
}

/// Runs one request through `model` and returns what actually reached the wire.
async fn capture(upstream: &Upstream, model: Box<dyn llm_multiplex::ChatModel>) -> (String, Value) {
    let call = async {
        model.chat(request()).await.unwrap();
    };
    tokio::time::timeout(
        Duration::from_secs(3),
        async { tokio::join!(call, upstream.serve_one()) },
    )
    .await
    .expect("request completed")
    .1
}

fn authorization(headers: &str) -> Option<String> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case("authorization")
            .then(|| value.trim().to_string())
    })
}

#[tokio::test]
async fn saved_configuration_drives_the_next_request_without_registration() {
    let dir = tempfile::tempdir().unwrap();
    let manager = rua_provider::ProviderManager::with_config_loader(
        ProviderConfigLoader::new(dir.path()),
    );
    let upstream = Upstream::start().await;

    // Writing through the store is the whole save: nothing registers a
    // provider instance afterwards.
    ProviderConfigLoader::new(dir.path())
        .save_provider(&config(
            "call-data",
            upstream.base_url(),
            "sk-saved-key",
            "saved-model",
        ))
        .await
        .unwrap();

    let model = manager
        .chat_model("call-data", "saved-model")
        .expect("configuration alone must be enough to call the provider");
    let (headers, body) = capture(&upstream, model).await;

    assert_eq!(
        authorization(&headers).as_deref(),
        Some("Bearer sk-saved-key")
    );
    assert_eq!(body["model"], json!("saved-model"));
}

#[tokio::test]
async fn ui_oauth_cli_and_sync_writes_produce_the_same_request() {
    let dir = tempfile::tempdir().unwrap();
    let manager = rua_provider::ProviderManager::with_config_loader(
        ProviderConfigLoader::new(dir.path()),
    );
    let upstream = Upstream::start().await;
    let base_url = upstream.base_url();
    let cells = ProviderCells::new(
        Arc::new(FileSystemCellStore::new()),
        dir.path().join("providers").join("providers"),
    );

    // UI / OAuth: locked read-modify-write through the cells wrapper.
    cells
        .cell("call-data")
        .update(|existing| {
            let mut config = existing.unwrap_or_else(|| {
                config("call-data", base_url.clone(), "", "shared-model")
            });
            config.api_key = "sk-shared".into();
            config
        })
        .await
        .unwrap();
    let (ui_headers, ui_body) = capture(
        &upstream,
        manager
            .chat_model("call-data", "shared-model")
            .expect("ui write is callable"),
    )
    .await;

    // CLI: save the whole provider record.
    ProviderConfigLoader::new(dir.path())
        .save_provider(&config(
            "call-data",
            base_url.clone(),
            "sk-shared",
            "shared-model",
        ))
        .await
        .unwrap();
    let (cli_headers, cli_body) = capture(
        &upstream,
        manager
            .chat_model("call-data", "shared-model")
            .expect("cli write is callable"),
    )
    .await;

    // Inbound sync: the adapter merges the payload and writes through the same
    // loader, so the resulting call data is identical.
    let mut synced = config("call-data", base_url.clone(), "sk-shared", "shared-model");
    synced.name = "Renamed By Sync".into();
    rua_provider::ProviderConfigLoader::new(dir.path())
        .save_provider(&synced)
        .await
        .unwrap();
    let (sync_headers, sync_body) = capture(
        &upstream,
        manager
            .chat_model("call-data", "shared-model")
            .expect("sync write is callable"),
    )
    .await;

    assert_eq!(ui_headers, cli_headers);
    assert_eq!(cli_headers, sync_headers);
    assert_eq!(ui_body, cli_body);
    assert_eq!(cli_body, sync_body);
}

#[tokio::test]
async fn started_execution_keeps_its_captured_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let loader = ProviderConfigLoader::new(dir.path());
    let manager = rua_provider::ProviderManager::with_config_loader(
        ProviderConfigLoader::new(dir.path()),
    );
    let upstream = Upstream::start().await;
    let base_url = upstream.base_url();

    loader
        .save_provider(&config(
            "call-data",
            base_url.clone(),
            "sk-before",
            "model-before",
        ))
        .await
        .unwrap();
    let captured_before = manager
        .chat_model("call-data", "model-before")
        .expect("initial configuration is callable");

    // A save that lands after the execution started replaces the configuration.
    loader
        .save_provider(&config(
            "call-data",
            base_url.clone(),
            "sk-after",
            "model-after",
        ))
        .await
        .unwrap();

    let (before_headers, before_body) = capture(&upstream, captured_before).await;
    assert_eq!(
        authorization(&before_headers).as_deref(),
        Some("Bearer sk-before")
    );
    assert_eq!(before_body["model"], json!("model-before"));

    let (after_headers, after_body) = capture(
        &upstream,
        manager
            .chat_model("call-data", "model-after")
            .expect("new configuration is callable"),
    )
    .await;
    assert_eq!(
        authorization(&after_headers).as_deref(),
        Some("Bearer sk-after")
    );
    assert_eq!(after_body["model"], json!("model-after"));
}

#[tokio::test]
async fn deleted_provider_is_unavailable_without_recovering_a_stale_instance() {
    let dir = tempfile::tempdir().unwrap();
    let loader = ProviderConfigLoader::new(dir.path());
    let manager = rua_provider::ProviderManager::with_config_loader(
        ProviderConfigLoader::new(dir.path()),
    );
    loader
        .save_provider(&config(
            "call-data",
            "http://127.0.0.1:1/v1".into(),
            "sk-key",
            "some-model",
        ))
        .await
        .unwrap();
    assert!(manager.get("call-data").is_some());

    loader.delete_provider_committed("call-data").await.unwrap();

    assert!(manager.get("call-data").is_none());
    let error = match manager.chat_model("call-data", "some-model") {
        Ok(_) => panic!("deleted provider must not resolve"),
        Err(error) => error,
    };
    assert!(
        error.to_string().contains("not found"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn concurrent_updates_keep_every_field_and_do_not_duplicate_models() {
    let dir = tempfile::tempdir().unwrap();
    let cells = Arc::new(ProviderCells::new(
        Arc::new(FileSystemCellStore::new()),
        dir.path().join("providers").join("providers"),
    ));
    cells
        .cell("call-data")
        .write(config(
            "call-data",
            "http://127.0.0.1:1/v1".into(),
            "sk-key",
            "m1",
        ))
        .await
        .unwrap();

    let mut handles = Vec::new();
    for index in 0..8u32 {
        let cells = Arc::clone(&cells);
        handles.push(tokio::spawn(async move {
            cells
                .cell("call-data")
                .update(move |existing| {
                    let mut config = existing.expect("provider exists");
                    config
                        .extra
                        .insert(format!("field-{index}"), json!(index));
                    if !config.models.iter().any(|model| model.id == "m1") {
                        config.models.push(config.models[0].clone());
                    }
                    config
                })
                .await
                .unwrap();
        }));
    }
    for handle in handles {
        handle.await.unwrap();
    }

    let stored = ProviderConfigLoader::new(dir.path())
        .load_provider("call-data")
        .await
        .unwrap();
    for index in 0..8 {
        assert_eq!(stored.extra[&format!("field-{index}")], json!(index));
    }
    assert_eq!(stored.models.len(), 1, "model list must not be duplicated");
    assert_eq!(stored.api_key, "sk-key");
}
