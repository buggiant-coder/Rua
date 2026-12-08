use std::time::Duration;

use agent_types::{ChatRequest, ModelDialogueItem, Role};
use llm_multiplex::{
    CallIdentity, DeadlineKind, HttpTransport, LlmError, OpenAiCompatibleConfig,
    OpenAiCompatibleProvider, Provider, TransportConfig,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A response whose headers arrive immediately but whose body never completes
/// must still be bounded by the non-stream request deadline: the deadline
/// covers sending through reading the whole body, not just the headers.
#[tokio::test(start_paused = true)]
async fn non_stream_request_deadline_covers_response_body() {
    let (base_url, server) = server_with_delayed_body(Duration::from_secs(3_600)).await;
    let limit = Duration::from_millis(50);
    let transport = HttpTransport::new(
        TransportConfig::new(base_url, "fake-provider")
            .with_model_identity("fake-provider", "fake-model")
            .with_non_stream_timeout(limit),
    )
    .expect("build transport");

    let error = transport
        .post("/v1/chat", &serde_json::json!({"model": "fake-model"}))
        .await
        .expect_err("a stalled response body must hit the request deadline");

    match error {
        LlmError::Deadline(deadline) => {
            assert_eq!(deadline.kind, DeadlineKind::Request);
            assert_eq!(deadline.limit, limit);
            assert_eq!(
                deadline.identity,
                CallIdentity {
                    provider_id: "fake-provider".into(),
                    model_id: Some("fake-model".into()),
                    display_name: None,
                }
            );
            assert!(
                deadline.elapsed >= limit,
                "elapsed {:?} must reflect the real wait, not the configured limit",
                deadline.elapsed
            );
        }
        other => panic!("expected request deadline, got {other:?}"),
    }

    server.abort();
}

/// `non_stream_timeout_secs = 0` explicitly disables the deadline instead of
/// turning it into an immediate timeout.
#[test]
fn zero_non_stream_timeout_seconds_disables_the_deadline() {
    let config =
        TransportConfig::new("http://127.0.0.1:1", "fake-provider").with_non_stream_timeout_secs(0);

    assert_eq!(config.non_stream_timeout, None);
}

/// The streaming path owns First-Response / Stream Idle. A slow response must
/// not be cut short by the non-stream request deadline.
#[tokio::test]
async fn streaming_is_not_bounded_by_non_stream_timeout() {
    let (base_url, server) = server_with_delayed_stream(Duration::from_millis(200)).await;
    let transport = HttpTransport::new(
        TransportConfig::new(base_url, "fake-provider")
            .with_non_stream_timeout(Duration::from_millis(20)),
    )
    .expect("build transport");

    let stream = transport
        .post_stream("/v1/chat", &serde_json::json!({"stream": true}))
        .await
        .expect("stream headers must arrive despite the shorter non-stream limit");
    let chunks = futures::StreamExt::collect::<Vec<_>>(stream).await;
    assert_eq!(chunks.len(), 1, "expected one SSE chunk");

    server.abort();
}

/// A provider-reported HTTP 408 is a remote observation. It must surface as
/// `ProviderTimeout` carrying this request's model identity, never as a local
/// zero-elapsed deadline.
#[tokio::test]
async fn provider_http_408_is_provider_timeout_with_model_identity() {
    let (base_url, server) =
        server_with_status(408, r#"{"error":{"message":"upstream timed out"}}"#).await;

    let provider = OpenAiCompatibleProvider::new(OpenAiCompatibleConfig {
        deadlines: Default::default(),
        provider_id: "fake-openai".into(),
        provider_name: "Fake OpenAI".into(),
        base_url,
        api_key: Some("sk-test".into()),
        api_keys: Vec::new(),
        headers: serde_json::Map::new(),
        models: Vec::new(),
        generate_kwargs: serde_json::Map::new(),
        support_model_discovery: false,
        support_connection_check: false,
        is_local: false,
    })
    .expect("provider");

    let model = provider.create_chat_model("gpt-test").expect("chat model");
    let error = model
        .chat(ChatRequest::new(vec![ModelDialogueItem::text(
            Role::User,
            "hello",
        )]))
        .await
        .expect_err("HTTP 408 must be an error");

    match error {
        LlmError::ProviderTimeout { identity, message } => {
            assert_eq!(
                identity,
                CallIdentity {
                    provider_id: "fake-openai".into(),
                    model_id: Some("gpt-test".into()),
                    display_name: Some("Fake OpenAI".into()),
                }
            );
            assert_eq!(message, "upstream timed out");
        }
        other => panic!("expected ProviderTimeout, got {other:?}"),
    }

    server.abort();
}

async fn server_with_delayed_body(delay: Duration) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake server");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut request = [0u8; 8192];
        let _ = socket.read(&mut request).await;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n",
            )
            .await
            .expect("write headers");
        tokio::time::sleep(delay).await;
        socket.write_all(b"{}").await.expect("write body");
    });
    (format!("http://{addr}"), handle)
}

async fn server_with_delayed_stream(delay: Duration) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake server");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut request = [0u8; 8192];
        let _ = socket.read(&mut request).await;
        tokio::time::sleep(delay).await;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 17\r\n\r\ndata: {\"ok\":true}\n\n",
            )
            .await
            .expect("write response");
    });
    (format!("http://{addr}"), handle)
}

async fn server_with_status(status: u16, body: &str) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake server");
    let addr = listener.local_addr().expect("local addr");
    let body = body.to_string();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut request = [0u8; 8192];
        let _ = socket.read(&mut request).await;
        let response = format!(
            "HTTP/1.1 {status} Request Timeout\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
    });
    (format!("http://{addr}"), handle)
}
