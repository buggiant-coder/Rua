//! Contract: every streaming provider must emit the internal
//! `AgentEvent::ModelStarted` phase boundary after response headers arrive and
//! before the first content event.
//!
//! `Start` keeps its own meaning (response/turn stream start for Console); this
//! suite only pins the model-phase boundary.

use std::time::Duration;

use agent_types::{AgentEvent, ChatRequest};
use futures::StreamExt;
use llm_multiplex::providers::anthropic::{AnthropicConfig, AnthropicProvider};
use llm_multiplex::providers::gemini::{GeminiConfig, GeminiProvider};
use llm_multiplex::providers::ollama::{OllamaConfig, OllamaProvider};
use llm_multiplex::providers::openai_compatible::{
    OpenAiCompatibleConfig, OpenAiCompatibleProvider,
};
use llm_multiplex::providers::openai_responses::OpenAiResponsesProvider;
use llm_multiplex::traits::{ChatModel, Provider};
use llm_multiplex::ModelInfo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(5);

fn model_info(id: &str) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        name: id.into(),
        context_window: None,
        max_output_tokens: None,
        supports_multimodal: None,
        supports_image: None,
        supports_video: None,
        probe_source: None,
        generate_kwargs: serde_json::Map::new(),
    }
}

fn openai_compatible_config(base_url: &str) -> OpenAiCompatibleConfig {
    OpenAiCompatibleConfig {
        deadlines: Default::default(),
        provider_id: "openai-compatible".into(),
        provider_name: "OpenAI compatible".into(),
        base_url: base_url.to_string(),
        api_key: Some("test-key".into()),
        api_keys: vec!["test-key".into()],
        headers: serde_json::Map::new(),
        models: vec![model_info("test-model")],
        generate_kwargs: serde_json::Map::new(),
        support_model_discovery: false,
        support_connection_check: false,
        is_local: false,
    }
}

/// One streaming provider under test: a factory plus the minimal upstream body
/// that produces exactly one `TextDelta`.
struct StreamingProvider {
    name: &'static str,
    /// Upstream SSE / NDJSON body producing one content event.
    content_body: &'static str,
    build: fn(&str) -> Box<dyn ChatModel>,
}

fn streaming_providers() -> Vec<StreamingProvider> {
    vec![
        StreamingProvider {
            name: "anthropic",
            content_body: "event: content_block_delta\n\
                 data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\
                 \n",
            build: |base_url| {
                let config = AnthropicConfig {
                    deadlines: Default::default(),
                    base_url: base_url.to_string(),
                    api_key: Some("test-key".into()),
                    models: vec![model_info("test-model")],
                    ..AnthropicConfig::default()
                };
                AnthropicProvider::new(config)
                    .expect("anthropic provider")
                    .create_chat_model("test-model")
                    .expect("anthropic chat model")
            },
        },
        StreamingProvider {
            name: "dashscope",
            content_body: "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            build: |base_url| {
                llm_multiplex::dashscope::create_dashscope_provider_with_url(
                    base_url,
                    "test-key",
                    vec![model_info("test-model")],
                    serde_json::Map::new(),
                )
                .expect("dashscope provider")
                .create_chat_model("test-model")
                .expect("dashscope chat model")
            },
        },
        StreamingProvider {
            name: "gemini",
            content_body:
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hello\"}]}}]}\n\n",
            build: |base_url| {
                let config = GeminiConfig {
                    deadlines: Default::default(),
                    provider_id: "gemini".into(),
                    provider_name: "Gemini".into(),
                    base_url: base_url.to_string(),
                    api_key: Some("test-key".into()),
                    headers: serde_json::Map::new(),
                    models: vec![model_info("test-model")],
                    generate_kwargs: serde_json::Map::new(),
                };
                GeminiProvider::new(config)
                    .expect("gemini provider")
                    .create_chat_model("test-model")
                    .expect("gemini chat model")
            },
        },
        StreamingProvider {
            name: "ollama",
            content_body: "{\"message\":{\"content\":\"hello\"},\"done\":false}\n",
            build: |base_url| {
                let config = OllamaConfig {
                    deadlines: Default::default(),
                    base_url: base_url.to_string(),
                    models: vec![model_info("test-model")],
                    ..OllamaConfig::default()
                };
                OllamaProvider::new(config)
                    .expect("ollama provider")
                    .create_chat_model("test-model")
                    .expect("ollama chat model")
            },
        },
        StreamingProvider {
            name: "openai_compatible",
            content_body: "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            build: |base_url| {
                OpenAiCompatibleProvider::new(openai_compatible_config(base_url))
                    .expect("openai compatible provider")
                    .create_chat_model("test-model")
                    .expect("openai compatible chat model")
            },
        },
        StreamingProvider {
            name: "openai_responses",
            content_body: "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
            build: |base_url| {
                OpenAiResponsesProvider::new(openai_compatible_config(base_url))
                    .expect("openai responses provider")
                    .create_chat_model("test-model")
                    .expect("openai responses chat model")
            },
        },
    ]
}

/// Serves one HTTP request. When `body` is `Some`, the full SSE payload is sent
/// immediately after the headers. When it is `None`, only headers are sent and
/// the connection is held open without ever producing a byte of body.
struct UpstreamServer {
    url: String,
    task: tokio::task::JoinHandle<()>,
}

impl UpstreamServer {
    async fn start(body: Option<&'static str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind upstream server");
        let url = format!("http://{}", listener.local_addr().expect("local addr"));
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept connection");
            read_request_head(&mut socket).await;
            let head = match body {
                Some(body) => format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                ),
                None => {
                    // A body is promised but never sent: response headers are
                    // received while the model stream stays silent.
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 16\r\nconnection: close\r\n\r\n".to_string()
                }
            };
            socket.write_all(head.as_bytes()).await.expect("write head");
            socket.flush().await.expect("flush head");
            match body {
                Some(body) => {
                    socket.write_all(body.as_bytes()).await.expect("write body");
                    socket.flush().await.expect("flush body");
                }
                None => std::future::pending::<()>().await,
            }
        });
        Self { url, task }
    }
}

impl Drop for UpstreamServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read_request_head(socket: &mut tokio::net::TcpStream) {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let count = socket.read(&mut chunk).await.expect("read request");
        if count == 0 {
            return;
        }
        buffer.extend_from_slice(&chunk[..count]);
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            return;
        }
    }
}

fn request() -> ChatRequest {
    let mut request = ChatRequest::new(vec![agent_types::ModelDialogueItem::text(
        agent_types::Role::User,
        "hello",
    )]);
    request.model = Some("test-model".into());
    request.stream = true;
    request
}

fn find_content_index(events: &[AgentEvent]) -> Option<usize> {
    events.iter().position(AgentEvent::is_content)
}

/// Collects events until the first content event (or timeout) and returns them.
async fn events_until_first_content(model: Box<dyn ChatModel>) -> Vec<AgentEvent> {
    let mut stream = model.chat_stream(request());
    let mut events = Vec::new();
    tokio::time::timeout(PROVIDER_TIMEOUT, async {
        while let Some(event) = stream.next().await {
            let event = event.expect("provider stream must not error");
            let is_content = event.is_content();
            events.push(event);
            if is_content {
                break;
            }
        }
    })
    .await
    .expect("provider must reach its first content event");
    events
}

async fn events_until_model_started(model: Box<dyn ChatModel>) -> Vec<AgentEvent> {
    let mut stream = model.chat_stream(request());
    let mut events = Vec::new();
    tokio::time::timeout(PROVIDER_TIMEOUT, async {
        while let Some(event) = stream.next().await {
            let event = event.expect("provider stream must not error");
            let is_model_started = event.is_model_started();
            events.push(event);
            if is_model_started {
                break;
            }
        }
    })
    .await
    .expect("provider must emit ModelStarted without waiting for body bytes");
    events
}

#[tokio::test]
async fn model_started_precedes_the_first_content_event_for_every_streaming_provider() {
    for provider in streaming_providers() {
        let server = UpstreamServer::start(Some(provider.content_body)).await;
        let events = events_until_first_content((provider.build)(&server.url)).await;

        let start_index = events
            .iter()
            .position(AgentEvent::is_start)
            .unwrap_or_else(|| panic!("{}: missing Start event: {events:?}", provider.name));
        let model_started_indexes = events
            .iter()
            .enumerate()
            .filter(|(_, event)| event.is_model_started())
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert_eq!(
            model_started_indexes.len(),
            1,
            "{}: expected exactly one ModelStarted event: {events:?}",
            provider.name
        );
        let model_started_index = model_started_indexes[0];
        let content_index = find_content_index(&events)
            .unwrap_or_else(|| panic!("{}: missing content event: {events:?}", provider.name));

        assert!(
            start_index < model_started_index,
            "{}: Start must stay the stream opener: {events:?}",
            provider.name
        );
        assert!(
            model_started_index < content_index,
            "{}: ModelStarted must precede the first content event: {events:?}",
            provider.name
        );
    }
}

#[tokio::test]
async fn model_started_is_emitted_from_response_headers_without_body_bytes() {
    for provider in streaming_providers() {
        let server = UpstreamServer::start(None).await;
        let events = events_until_model_started((provider.build)(&server.url)).await;

        assert!(
            events.iter().any(AgentEvent::is_start),
            "{}: Start must still open the stream: {events:?}",
            provider.name
        );
        assert!(
            events
                .iter()
                .filter(|event| event.is_model_started())
                .count()
                == 1,
            "{}: expected exactly one ModelStarted event: {events:?}",
            provider.name
        );
        assert!(
            find_content_index(&events).is_none(),
            "{}: no content event may be produced before the body arrives: {events:?}",
            provider.name
        );
    }
}
