use axum::http::{Method, StatusCode};
use serde_json::json;

use rua_server::endpoints::config_channels;

use super::support::{
    build_dingtalk_webhook_app, build_full_app, read_json, request, request_with_headers,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retired_dingtalk_webhook_aliases_are_not_registered() {
    let test = build_full_app();
    let payload = json!({
        "msgId": "dt-alias-001",
        "text": { "content": "old alias must not be served" }
    });

    for path in ["/api/dingtalk/webhook", "/api/channels/dingtalk/webhook"] {
        let response = request(&test.app, Method::POST, path, Some(payload.clone()), None).await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "retired DingTalk webhook alias must not be registered: {path}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn canonical_dingtalk_webhook_keeps_event_handling() {
    let test = build_dingtalk_webhook_app();
    let response = request(
        &test.app,
        Method::POST,
        "/channel/dingtalk/webhook",
        Some(json!({
            "msgId": "dt-canonical-001",
            "senderId": "sender-1",
            "conversationId": "conv-1",
            "text": { "content": "hello from canonical webhook" }
        })),
        None,
    )
    .await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        read_json(response).await,
        json!({
            "status": "received",
            "channel": "dingtalk"
        })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn canonical_dingtalk_webhook_enforces_configured_signature() {
    const APP_SECRET: &str = "test-app-secret";
    const TIMESTAMP: &str = "1764720000";

    let test = build_dingtalk_webhook_app();
    test.state
        .agent_cells
        .section::<serde_json::Value>("default", "channels")
        .write(json!({
            "dingtalk": {
                "app_secret": APP_SECRET
            }
        }))
        .await
        .expect("write DingTalk channel config");

    let payload = json!({
        "msgId": "dt-signed-001",
        "text": { "content": "signed callback" }
    });

    let unsigned = request(
        &test.app,
        Method::POST,
        "/channel/dingtalk/webhook",
        Some(payload.clone()),
        None,
    )
    .await;
    assert_eq!(unsigned.status(), StatusCode::UNAUTHORIZED);

    let sign = config_channels::dingtalk_compute_signature(TIMESTAMP, APP_SECRET);
    let signed = request_with_headers(
        &test.app,
        Method::POST,
        "/channel/dingtalk/webhook",
        Some(payload),
        &[("timestamp", TIMESTAMP), ("sign", sign.as_str())],
    )
    .await;
    assert_eq!(signed.status(), StatusCode::OK);
    assert_eq!(
        read_json(signed).await,
        json!({
            "status": "received",
            "channel": "dingtalk"
        })
    );
}
