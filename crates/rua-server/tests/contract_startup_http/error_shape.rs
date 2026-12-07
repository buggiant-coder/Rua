use axum::http::StatusCode;
use axum::response::IntoResponse;
use rua_server::errors::ValidationError;
use rua_server::ApiError;

#[tokio::test]
async fn validation_error_returns_fastapi_detail_array() {
    let err = ApiError::Validation(vec![
        ValidationError {
            loc: vec!["body".into(), "name".into()],
            msg: "field required".into(),
            error_type: "value_error.missing".into(),
        },
        ValidationError {
            loc: vec!["body".into(), "age".into()],
            msg: "must be positive".into(),
            error_type: "value_error".into(),
        },
    ]);

    let resp = err.into_response();

    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let detail = parsed["detail"].as_array().expect("detail array");

    assert_eq!(detail.len(), 2);
    assert_eq!(detail[0]["loc"], serde_json::json!(["body", "name"]));
    assert_eq!(detail[0]["msg"], "field required");
    assert_eq!(detail[0]["type"], "value_error.missing");
    assert_eq!(detail[1]["loc"], serde_json::json!(["body", "age"]));
    assert_eq!(detail[1]["msg"], "must be positive");
    assert_eq!(detail[1]["type"], "value_error");
}

#[tokio::test]
async fn model_retry_deadline_returns_gateway_timeout_with_detail() {
    let error = llm_multiplex::LlmError::Deadline(llm_multiplex::DeadlineExceeded {
        identity: llm_multiplex::CallIdentity {
            provider_id: "test".into(),
            model_id: Some("model".into()),
            display_name: None,
        },
        kind: llm_multiplex::DeadlineKind::RetryBudget,
        limit: std::time::Duration::from_secs(20),
        elapsed: std::time::Duration::from_secs(20),
        attempt: None,
        request_id: None,
    });
    let response = ApiError::from(error).into_response();
    // A retry budget spans attempts, so ADR-0064 keeps it in the gateway
    // timeout class rather than the per-attempt 503 "unavailable" class.
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        parsed["detail"],
        "model call deadline exceeded: model retry_budget deadline exceeded for test/model after 20s (limit 20s)"
    );
}
