//! `RootConfig.llm_transport` must actually reach the provider transport layer.
//!
//! These tests pin the two halves of that wiring: the seconds-to-deadline
//! mapping (including `0` meaning "explicitly disabled"), and the end-to-end
//! path `LlmTransportConfig -> ProviderManager -> provider -> HttpTransport`.

use std::time::Duration;

use agent_types::{ChatRequest, ModelDialogueItem, Role};
use futures::StreamExt;
use llm_multiplex::transport::TransportDeadlines;
use llm_multiplex::{DeadlineKind, LlmError, TransportConfig};
use rua_config::types::LlmTransportConfig;
use rua_provider::config_loader::{ProviderConfig, ProviderConfigLoader, ProviderModelEntry};
use rua_provider::manager::ProviderManager;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

fn model_entry(id: &str) -> ProviderModelEntry {
    ProviderModelEntry {
        id: id.into(),
        name: id.into(),
        supports_multimodal: None,
        supports_image: None,
        supports_video: None,
        probe_source: None,
        context_window: None,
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
    }
}

fn provider_config(base_url: String) -> ProviderConfig {
    ProviderConfig {
        id: "fake-openai".into(),
        name: "Fake OpenAI".into(),
        base_url,
        api_key: "sk-test".into(),
        api_keys: Vec::new(),
        api_key_prefixes: Vec::new(),
        headers: serde_json::Map::new(),
        custom_headers: serde_json::Map::new(),
        chat_model: Some("OpenAIChatModel".into()),
        models: vec![model_entry("fake-model")],
        extra_models: Vec::new(),
        generate_kwargs: serde_json::Map::new(),
        support_model_discovery: false,
        support_connection_check: false,
        is_local: false,
        api_key_prefix: String::new(),
        is_custom: false,
        is_plugin: false,
        freeze_url: true,
        require_api_key: false,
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

fn transport_config(connect: u64, first_response: u64, non_stream: u64) -> LlmTransportConfig {
    LlmTransportConfig {
        connect_timeout_secs: connect,
        first_response_timeout_secs: first_response,
        non_stream_timeout_secs: non_stream,
        extra: serde_json::Map::new(),
    }
}

/// A server that accepts the connection and reads the request but never sends
/// response headers, so any streaming call ends in the First-Response deadline.
async fn server_that_never_responds() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake server");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut request = [0u8; 8192];
        let _ = socket.read(&mut request).await;
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        drop(socket);
    });
    (format!("http://{addr}"), handle)
}

fn streaming_request() -> ChatRequest {
    ChatRequest::streaming(vec![ModelDialogueItem::text(Role::User, "hello")])
}

/// `connect: 1, first_response: 7, non_stream: 0` must map to
/// `Some(1s) / Some(7s) / None`, matching the `LlmTransportConfig` accessors the
/// manager converts from.
#[test]
fn config_seconds_map_to_transport_deadlines() {
    let config = transport_config(1, 7, 0);

    let deadlines = TransportDeadlines {
        connect: config.connect_timeout(),
        first_response: config.first_response_timeout(),
        non_stream: config.non_stream_timeout(),
    };

    assert_eq!(deadlines.connect, Some(Duration::from_secs(1)));
    assert_eq!(deadlines.first_response, Some(Duration::from_secs(7)));
    assert_eq!(deadlines.non_stream, None, "0 must disable the deadline");

    let from_secs = TransportDeadlines::from_secs(1, 7, 0);
    assert_eq!(from_secs.connect, deadlines.connect);
    assert_eq!(from_secs.first_response, deadlines.first_response);
    assert_eq!(from_secs.non_stream, deadlines.non_stream);

    let transport = TransportConfig::new("http://127.0.0.1:1", "fake").with_deadlines(deadlines);
    assert_eq!(transport.connect_timeout, Some(Duration::from_secs(1)));
    assert_eq!(
        transport.first_response_timeout,
        Some(Duration::from_secs(7))
    );
    assert_eq!(transport.non_stream_timeout, None);
}

/// No policy must reproduce exactly the compiled-in defaults: mapping
/// `LlmTransportConfig::default()` through the manager's conversion has to yield
/// the same three deadlines as a freshly constructed `TransportConfig`.
#[test]
fn no_policy_matches_compiled_in_defaults() {
    let defaults = TransportDeadlines::default();
    assert_eq!(defaults.connect, Some(Duration::from_secs(10)));
    assert_eq!(defaults.first_response, Some(Duration::from_secs(120)));
    assert_eq!(defaults.non_stream, Some(Duration::from_secs(120)));

    let no_policy = LlmTransportConfig::default();
    let mapped = TransportDeadlines {
        connect: no_policy.connect_timeout(),
        first_response: no_policy.first_response_timeout(),
        non_stream: no_policy.non_stream_timeout(),
    };
    assert_eq!(mapped.connect, defaults.connect);
    assert_eq!(mapped.first_response, defaults.first_response);
    assert_eq!(mapped.non_stream, defaults.non_stream);

    let pristine = TransportConfig::new("http://127.0.0.1:1", "fake");
    let applied = TransportConfig::new("http://127.0.0.1:1", "fake").with_deadlines(mapped);
    assert_eq!(applied.connect_timeout, pristine.connect_timeout);
    assert_eq!(
        applied.first_response_timeout,
        pristine.first_response_timeout
    );
    assert_eq!(applied.non_stream_timeout, pristine.non_stream_timeout);
}

/// End-to-end: a manager told about a 500ms first-response limit must fail a
/// stalled stream at 500ms, not at the 120s default.
///
/// Real time, not paused time: with a paused clock the connect timer would race
/// the actual TCP handshake and could report a `Connect` deadline instead of the
/// `FirstResponse` limit under test. The limits are small enough to keep this
/// fast while staying deterministic.
#[tokio::test]
async fn provider_manager_applies_configured_first_response_deadline() {
    let (base_url, server) = server_that_never_responds().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let loader = ProviderConfigLoader::new(tmp.path());
    loader
        .save_provider(&provider_config(base_url))
        .await
        .expect("save provider");

    let limit = Duration::from_millis(500);
    let manager = ProviderManager::with_config_loader(ProviderConfigLoader::new(tmp.path()))
        .with_llm_transport(transport_config(5, 1, 120));

    let model = manager
        .chat_model("fake-openai", "fake-model")
        .expect("chat model");
    let error = first_stream_error(model.chat_stream(streaming_request()))
        .await
        .expect("a stalled stream must hit the configured first-response deadline");

    match error {
        LlmError::Deadline(deadline) => {
            assert_eq!(deadline.kind, DeadlineKind::FirstResponse);
            assert_eq!(
                deadline.limit,
                Duration::from_secs(1),
                "configured 1s first-response limit must win over the 120s default"
            );
            assert!(
                deadline.elapsed >= limit,
                "elapsed {:?} must be at least the configured limit",
                deadline.elapsed
            );
        }
        other => panic!("expected first-response deadline, got {other:?}"),
    }

    server.abort();
}

/// Drain an event stream until it yields an error or ends. The first
/// transport-level failure is the observable signal these tests assert on.
async fn first_stream_error(stream: llm_multiplex::EventStream) -> Option<LlmError> {
    futures::pin_mut!(stream);
    while let Some(item) = stream.next().await {
        if let Err(error) = item {
            return Some(error);
        }
    }
    None
}
