use axum::http::StatusCode;
use axum::response::IntoResponse;
use llm_multiplex::{CallIdentity, DeadlineExceeded, DeadlineKind, LlmError};
use rua_core::event::RuntimeEvent;
use rua_core::RuaError;
use rua_server::endpoints::dto::ChatEvent;
use rua_server::errors::ApiError;
use serde_json::json;
use std::time::Duration;

fn deadline(kind: DeadlineKind) -> LlmError {
    LlmError::Deadline(DeadlineExceeded {
        identity: CallIdentity {
            provider_id: "provider-x".into(),
            model_id: Some("model-y".into()),
            display_name: None,
        },
        kind,
        limit: Duration::from_secs(10),
        elapsed: Duration::from_millis(10_250),
        attempt: Some(1),
        request_id: Some("req-1".into()),
    })
}

fn status_of(error: ApiError) -> StatusCode {
    error.into_response().status()
}

#[test]
fn transport_deadlines_map_to_503() {
    for kind in [
        DeadlineKind::Connect,
        DeadlineKind::FirstResponse,
        DeadlineKind::StreamIdle,
        DeadlineKind::Request,
    ] {
        assert_eq!(
            status_of(ApiError::from(deadline(kind))),
            StatusCode::SERVICE_UNAVAILABLE,
            "unexpected status for {kind:?}"
        );
    }
}

#[test]
fn retry_budget_deadline_maps_to_504() {
    assert_eq!(
        status_of(ApiError::from(deadline(DeadlineKind::RetryBudget))),
        StatusCode::GATEWAY_TIMEOUT
    );
}

#[test]
fn acquire_deadline_maps_to_429() {
    assert_eq!(
        status_of(ApiError::from(deadline(DeadlineKind::Acquire))),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[test]
fn provider_http_timeout_maps_to_504() {
    assert_eq!(
        status_of(ApiError::from(LlmError::ProviderTimeout {
            identity: CallIdentity {
                provider_id: "provider-x".into(),
                model_id: Some("model-y".into()),
                display_name: None,
            },
            message: "provider reported HTTP 408".into(),
        })),
        StatusCode::GATEWAY_TIMEOUT
    );
}

#[test]
fn agent_run_deadline_maps_to_504() {
    assert_eq!(
        status_of(ApiError::from(react_agent::AgentError::Timeout {
            timeout_secs: 30,
        })),
        StatusCode::GATEWAY_TIMEOUT
    );
}

#[test]
fn runtime_error_code_and_metadata_survive_chat_event_mapping() {
    let metadata = json!({
        "provider_id": "provider-x",
        "model_id": "model-y",
        "deadline_kind": "connect",
        "limit": 10_000,
        "elapsed": 10_250,
        "attempt": 1,
    });
    let events = rua_server::services::console_chat::map_runtime_event_to_chat_events(
        RuntimeEvent::Error {
            error: RuaError::Runtime {
                message: "model call deadline exceeded".into(),
            },
            code: Some("model_connect_timeout".into()),
            metadata: metadata.clone(),
        },
        "chat-1",
        "agent-1",
    );

    let error = events
        .into_iter()
        .find_map(|event| match event {
            ChatEvent::Error { code, metadata, .. } => Some((code, metadata)),
            _ => None,
        })
        .expect("runtime error must map to a chat error event");

    assert_eq!(error.0.as_deref(), Some("model_connect_timeout"));
    assert_eq!(error.1, metadata);
}

#[test]
fn chat_error_without_code_keeps_the_previous_wire_shape() {
    let value = serde_json::to_value(ChatEvent::error("plain failure")).unwrap();
    assert_eq!(value["type"], "error");
    assert_eq!(value["detail"], "plain failure");
    assert!(value.get("code").is_none());
    assert!(value.get("metadata").is_none());
}

#[test]
fn agent_event_code_and_metadata_survive_runner_and_chat_mapping() {
    let metadata = json!({
        "provider_id": "provider-x",
        "model_id": "model-y",
        "deadline_kind": "connect",
        "limit": 10_000,
        "elapsed": 10_250,
        "attempt": 1,
    });
    let session_id = rua_core::id::SessionId::new("session-1".to_string());
    let runtime_events = react_agent::agent_event_to_runtime_events(
        agent_types::AgentEvent::Error {
            code: Some("model_connect_timeout".into()),
            message: "model error: model call deadline exceeded".into(),
            retryable: true,
            metadata: metadata.clone(),
        },
        &session_id,
    );

    let chat_events = runtime_events
        .into_iter()
        .flat_map(|event| {
            rua_server::services::console_chat::map_runtime_event_to_chat_events(
                event, "chat-1", "agent-1",
            )
        })
        .collect::<Vec<_>>();

    let (code, chat_metadata) = chat_events
        .into_iter()
        .find_map(|event| match event {
            ChatEvent::Error { code, metadata, .. } => Some((code, metadata)),
            _ => None,
        })
        .expect("agent error must reach the chat event stream");

    assert_eq!(code.as_deref(), Some("model_connect_timeout"));
    assert_eq!(chat_metadata, metadata);
}

#[test]
fn provider_rate_limit_code_and_flat_metadata_survive_chat_mapping() {
    let metadata = json!({
        "provider_id": "dashscope",
        "model_id": "qwen-max",
        "display_name": "DashScope",
        "retry_after_ms": 5_000,
    });
    let session_id = rua_core::id::SessionId::new("session-1".to_string());
    let runtime_events = react_agent::agent_event_to_runtime_events(
        agent_types::AgentEvent::Error {
            code: Some("provider_rate_limit".into()),
            message: "model error: rate limited by provider DashScope/qwen-max".into(),
            retryable: true,
            metadata: metadata.clone(),
        },
        &session_id,
    );

    let chat_events = runtime_events
        .into_iter()
        .flat_map(|event| {
            rua_server::services::console_chat::map_runtime_event_to_chat_events(
                event, "chat-1", "agent-1",
            )
        })
        .collect::<Vec<_>>();

    let (code, chat_metadata) = chat_events
        .into_iter()
        .find_map(|event| match event {
            ChatEvent::Error { code, metadata, .. } => Some((code, metadata)),
            _ => None,
        })
        .expect("rate limit error must reach the chat event stream");

    assert_eq!(code.as_deref(), Some("provider_rate_limit"));
    assert_eq!(chat_metadata, metadata);
    assert_eq!(chat_metadata["display_name"], "DashScope");
}
