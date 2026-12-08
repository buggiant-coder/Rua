use std::time::Duration;

use llm_multiplex::{
    CallIdentity, DeadlineKind, HttpTransport, LlmError, TransportConfig,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A provider that completes the TCP handshake and consumes the request but
/// never writes response headers must be bounded by the First-Response
/// deadline: from sending the attempt to receiving headers, not the
/// non-stream request deadline and not the connect deadline.
#[tokio::test(start_paused = true)]
async fn stalled_response_headers_report_first_response_deadline() {
    let (base_url, server) = server_that_never_responds().await;

    let limit = Duration::from_millis(50);
    let transport = HttpTransport::new(
        TransportConfig::new(base_url, "fake-provider")
            .with_model_identity("fake-provider", "fake-model")
            .with_first_response_timeout(limit),
    )
    .expect("build transport");

    let error = match transport
        .post_stream_with_model(
            "/v1/chat",
            &serde_json::json!({"stream": true}),
            Some("fake-model"),
        )
        .await
    {
        Ok(_) => panic!("a stream whose headers never arrive must hit the first-response deadline"),
        Err(error) => error,
    };

    match error {
        LlmError::Deadline(deadline) => {
            assert_eq!(deadline.kind, DeadlineKind::FirstResponse);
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
        other => panic!("expected first-response deadline, got {other:?}"),
    }

    server.abort();
}

/// A provider that answers headers promptly must not trip the deadline: the
/// limit bounds the wait for headers, not the lifetime of the response stream.
#[tokio::test]
async fn fast_response_headers_do_not_trigger_first_response_deadline() {
    let (base_url, server) = server_with_immediate_stream().await;

    let transport = HttpTransport::new(
        TransportConfig::new(base_url, "fake-provider")
            .with_model_identity("fake-provider", "fake-model")
            .with_first_response_timeout(Duration::from_secs(5)),
    )
    .expect("build transport");

    let stream = transport
        .post_stream_with_model(
            "/v1/chat",
            &serde_json::json!({"stream": true}),
            Some("fake-model"),
        )
        .await
        .expect("prompt response headers must not hit the first-response deadline");
    let chunks = futures::StreamExt::collect::<Vec<_>>(stream).await;
    assert_eq!(chunks.len(), 1, "expected one SSE chunk");

    server.abort();
}

/// `first_response_timeout = None` (config `0`) keeps the previous behaviour:
/// no limit is imposed on the wait for response headers.
#[tokio::test]
async fn disabled_first_response_deadline_never_fires() {
    let (base_url, server) = server_that_never_responds().await;

    let transport = HttpTransport::new(
        TransportConfig::new(base_url, "fake-provider")
            .with_model_identity("fake-provider", "fake-model")
            .without_first_response_timeout(),
    )
    .expect("build transport");

    let body = serde_json::json!({"stream": true});
    let call = transport.post_stream_with_model("/v1/chat", &body, Some("fake-model"));
    let outcome = tokio::time::timeout(Duration::from_millis(300), call).await;
    assert!(
        outcome.is_err(),
        "without_first_response_timeout must leave the wait unbounded"
    );

    server.abort();
}

#[test]
fn first_response_timeout_defaults_and_setters() {
    let config = TransportConfig::new("http://127.0.0.1:1", "fake-provider");
    assert_eq!(
        config.first_response_timeout,
        Some(Duration::from_secs(120)),
        "default first-response limit is 120s"
    );

    let disabled = TransportConfig::new("http://127.0.0.1:1", "fake-provider")
        .with_first_response_timeout_secs(0);
    assert_eq!(disabled.first_response_timeout, None);

    let secs = TransportConfig::new("http://127.0.0.1:1", "fake-provider")
        .with_first_response_timeout_secs(7);
    assert_eq!(secs.first_response_timeout, Some(Duration::from_secs(7)));

    let explicit = TransportConfig::new("http://127.0.0.1:1", "fake-provider")
        .with_first_response_timeout(Duration::from_millis(250))
        .without_first_response_timeout();
    assert_eq!(explicit.first_response_timeout, None);
}

async fn server_that_never_responds() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake server");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut request = [0u8; 8192];
        let _ = socket.read(&mut request).await;
        // Hold the connection open without ever writing response headers.
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        drop(socket);
    });
    (format!("http://{addr}"), handle)
}

async fn server_with_immediate_stream() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake server");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut request = [0u8; 8192];
        let _ = socket.read(&mut request).await;
        let body = b"data: {\"ok\":true}\n\n";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            String::from_utf8_lossy(body),
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write response");
    });
    (format!("http://{addr}"), handle)
}
