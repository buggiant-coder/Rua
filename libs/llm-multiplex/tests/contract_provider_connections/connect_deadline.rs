use std::time::Duration;

use llm_multiplex::{CallIdentity, DeadlineKind, HttpTransport, LlmError, TransportConfig};
use tokio::net::TcpListener;

/// A server that completes the TCP handshake but never speaks TLS. The client
/// must classify the stalled TLS establishment as a Connect deadline, report
/// the configured limit, and report real elapsed time rather than echoing the
/// configuration value.
#[tokio::test(start_paused = true)]
async fn stalled_tls_handshake_reports_connect_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake TCP server");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        let (_socket, _) = listener.accept().await.expect("accept connection");
        // Hold the connection open without sending a TLS ServerHello.
        tokio::time::sleep(Duration::from_secs(3_600)).await;
    });

    let limit = Duration::from_millis(50);
    let transport = HttpTransport::new(
        TransportConfig::new(format!("https://{addr}"), "fake-provider")
            .with_connect_timeout(limit)
            .with_model_identity("fake-provider", "fake-model"),
    )
    .expect("build transport");

    let error = transport
        .post("/v1/chat", &serde_json::json!({"input": "hi"}))
        .await
        .expect_err("stalled TLS handshake must time out");

    match error {
        LlmError::Deadline(deadline) => {
            assert_eq!(deadline.kind, DeadlineKind::Connect);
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
                "elapsed {:?} must reflect the real wait, not a fabricated value",
                deadline.elapsed
            );
        }
        other => panic!("expected connect deadline, got {other:?}"),
    }

    server.abort();
}

/// Two transports for the same endpoint but different connect limits must not
/// share the cached reqwest client: the second limit would silently be ignored.
#[tokio::test(start_paused = true)]
async fn connect_timeout_change_does_not_reuse_the_cached_client() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind fake TCP server");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        let mut held = Vec::new();
        for _ in 0..2 {
            let (socket, _) = listener.accept().await.expect("accept connection");
            held.push(socket);
        }
        tokio::time::sleep(Duration::from_secs(3_600)).await;
        drop(held);
    });

    let short_limit = Duration::from_millis(50);
    let long_limit = Duration::from_millis(500);

    let short_elapsed = request_connect_deadline(addr, short_limit).await;
    let long_elapsed = request_connect_deadline(addr, long_limit).await;

    assert!(
        short_elapsed >= short_limit && short_elapsed < long_limit,
        "short limit must fire before the long limit, got {short_elapsed:?}"
    );
    assert!(
        long_elapsed >= long_limit,
        "second transport reused the {short_limit:?} client instead of the {long_limit:?} one: {long_elapsed:?}"
    );

    server.abort();
}

async fn request_connect_deadline(addr: std::net::SocketAddr, limit: Duration) -> Duration {
    let transport = HttpTransport::new(
        TransportConfig::new(format!("https://{addr}"), "fake-provider")
            .with_connect_timeout(limit)
            .with_model_identity("fake-provider", "fake-model"),
    )
    .expect("build transport");

    match transport
        .post("/v1/chat", &serde_json::json!({"input": "hi"}))
        .await
    {
        Err(LlmError::Deadline(deadline)) => {
            assert_eq!(deadline.kind, DeadlineKind::Connect);
            assert_eq!(deadline.limit, limit);
            deadline.elapsed
        }
        other => panic!("expected connect deadline, got {other:?}"),
    }
}
