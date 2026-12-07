use std::time::Duration;

use llm_multiplex::{CallIdentity, DeadlineExceeded, DeadlineKind, LlmError};

fn provider_identity(provider_id: &str) -> CallIdentity {
    CallIdentity {
        provider_id: provider_id.into(),
        model_id: None,
        display_name: None,
    }
}

fn model_identity(provider_id: &str, model_id: &str) -> CallIdentity {
    CallIdentity {
        provider_id: provider_id.into(),
        model_id: Some(model_id.into()),
        display_name: None,
    }
}

#[test]
fn auth_errors_preserve_provider_status_and_are_not_retryable() {
    for status in [401, 403] {
        let identity = provider_identity("dashscope");
        let err = LlmError::from_http_status(
            &identity,
            status,
            r#"{"error":{"message":"invalid api key"}}"#,
            None,
        );

        match &err {
            LlmError::Auth {
                identity: actual_identity,
                status: actual_status,
                message,
            } => {
                assert_eq!(actual_identity, &identity);
                assert_eq!(*actual_status, Some(status));
                assert_eq!(message, "invalid api key");
            }
            _ => panic!("expected Auth for {status}, got {err:?}"),
        }
        assert!(!err.is_retryable());
        assert_eq!(
            err.to_string(),
            format!("auth failed for provider dashscope (HTTP {status}): invalid api key")
        );
    }
}

#[test]
fn auth_on_a_model_call_carries_the_model_id() {
    let identity = model_identity("dashscope", "qwen-max");
    let err = LlmError::from_http_status(
        &identity,
        401,
        r#"{"error":{"message":"invalid api key"}}"#,
        None,
    );

    match &err {
        LlmError::Auth {
            identity: actual_identity,
            ..
        } => assert_eq!(
            actual_identity,
            &CallIdentity {
                provider_id: "dashscope".into(),
                model_id: Some("qwen-max".into()),
                display_name: None,
            }
        ),
        other => panic!("expected Auth, got {other:?}"),
    }
    assert_eq!(err.model_id(), Some("qwen-max"));
    assert_eq!(err.provider_id(), Some("dashscope"));
    assert_eq!(
        err.to_string(),
        "auth failed for provider dashscope/qwen-max (HTTP 401): invalid api key"
    );
}

#[test]
fn rate_limit_uses_retry_after_header_before_body() {
    let err = LlmError::from_http_status(
        &provider_identity("openai-compatible"),
        429,
        r#"{"retry_after":60,"error":{"message":"too many requests"}}"#,
        Some("5"),
    );

    match &err {
        LlmError::RateLimit {
            identity,
            retry_after,
            message,
            ..
        } => {
            assert_eq!(identity, &provider_identity("openai-compatible"));
            assert_eq!(*retry_after, Some(Duration::from_secs(5)));
            assert_eq!(message, "too many requests");
        }
        _ => panic!("expected RateLimit, got {err:?}"),
    }
    assert!(err.is_retryable());
}

#[test]
fn rate_limit_accepts_decimal_retry_after_header() {
    let err = LlmError::from_http_status(
        &provider_identity("openai-compatible"),
        429,
        r#"{"error":{"message":"too many requests"}}"#,
        Some("5.0"),
    );

    match &err {
        LlmError::RateLimit { retry_after, .. } => {
            assert_eq!(*retry_after, Some(Duration::from_secs(5)));
        }
        _ => panic!("expected RateLimit, got {err:?}"),
    }
}

#[test]
fn retry_after_header_rejects_invalid_and_http_date_values() {
    assert_eq!(LlmError::parse_retry_after_header("not-a-number"), None);
    assert_eq!(
        LlmError::parse_retry_after_header("Fri, 31 Dec 2025 23:59:59 GMT"),
        None
    );
}

#[test]
fn rate_limit_falls_back_to_body_retry_after_when_header_is_absent() {
    let err = LlmError::from_http_status(
        &provider_identity("openai-compatible"),
        429,
        r#"{"retry_after":60}"#,
        None,
    );

    match &err {
        LlmError::RateLimit { retry_after, .. } => {
            assert_eq!(*retry_after, Some(Duration::from_secs(60)));
        }
        _ => panic!("expected RateLimit, got {err:?}"),
    }
}

#[test]
fn rate_limit_without_retry_after_keeps_retry_after_absent() {
    let err = LlmError::from_http_status(
        &provider_identity("openai-compatible"),
        429,
        r#"{"error":{"message":"too many"}}"#,
        None,
    );

    match &err {
        LlmError::RateLimit { retry_after, .. } => {
            assert_eq!(*retry_after, None);
        }
        _ => panic!("expected RateLimit, got {err:?}"),
    }
}

#[test]
fn rate_limit_body_retry_after_rejects_negative_and_non_finite_values() {
    for body in [
        r#"{"retry_after":-1,"error":{"message":"too many"}}"#,
        r#"{"retry_after":1e309,"error":{"message":"too many"}}"#,
    ] {
        let err =
            LlmError::from_http_status(&provider_identity("openai-compatible"), 429, body, None);

        match &err {
            LlmError::RateLimit { retry_after, .. } => {
                assert_eq!(
                    *retry_after, None,
                    "body retry_after should be ignored: {body}"
                );
            }
            _ => panic!("expected RateLimit, got {err:?}"),
        }
    }
}

#[test]
fn anthropic_overload_status_is_retryable_rate_limit() {
    let err = LlmError::from_http_status(
        &provider_identity("anthropic"),
        529,
        r#"{"error":{"message":"overloaded"}}"#,
        Some("30"),
    );

    match &err {
        LlmError::RateLimit {
            identity,
            retry_after,
            message,
            ..
        } => {
            assert_eq!(identity, &provider_identity("anthropic"));
            assert_eq!(*retry_after, Some(Duration::from_secs(30)));
            assert_eq!(message, "overloaded");
        }
        _ => panic!("expected RateLimit for 529, got {err:?}"),
    }
    assert!(err.is_retryable());
    assert_eq!(err.details_json()["status"], 529);
}

#[test]
fn rate_limit_metadata_distinguishes_429_from_529() {
    let identity = provider_identity("anthropic");
    let rate_limited = LlmError::from_http_status(&identity, 429, "", None);
    let overloaded = LlmError::from_http_status(&identity, 529, "", None);

    let rate_limited_metadata = rate_limited.details_json();
    let overloaded_metadata = overloaded.details_json();

    assert_eq!(rate_limited_metadata["status"], 429);
    assert_eq!(overloaded_metadata["status"], 529);
    assert_ne!(rate_limited_metadata, overloaded_metadata);
}

#[test]
fn anthropic_overload_without_retry_after_keeps_retry_after_absent() {
    let err = LlmError::from_http_status(
        &provider_identity("anthropic"),
        529,
        r#"{"error":{"message":"overloaded"}}"#,
        None,
    );

    match &err {
        LlmError::RateLimit { retry_after, .. } => {
            assert_eq!(*retry_after, None);
        }
        _ => panic!("expected RateLimit for 529, got {err:?}"),
    }
    assert!(err.is_retryable());
}

#[test]
fn server_errors_are_retryable_and_keep_status() {
    for status in [500, 502, 503, 504] {
        let identity = model_identity("gemini", "gemini-2.5-pro");
        let err = LlmError::from_http_status(
            &identity,
            status,
            r#"{"error":{"message":"provider unavailable"}}"#,
            None,
        );

        match &err {
            LlmError::Server {
                identity: actual_identity,
                status: actual_status,
                message,
            } => {
                assert_eq!(actual_identity, &identity);
                assert_eq!(*actual_status, Some(status));
                assert_eq!(message, "provider unavailable");
            }
            _ => panic!("expected Server for {status}, got {err:?}"),
        }
        assert!(err.is_retryable());
    }
}

#[test]
fn not_found_on_a_model_call_is_model_not_found() {
    let identity = model_identity("dashscope", "qwen-max");
    let not_found = LlmError::from_http_status(
        &identity,
        404,
        r#"{"error":{"message":"model not found"}}"#,
        None,
    );

    match &not_found {
        LlmError::ModelNotFound {
            identity: actual_identity,
        } => {
            assert_eq!(actual_identity, &identity);
            assert_eq!(actual_identity.model_id.as_deref(), Some("qwen-max"));
        }
        other => panic!("expected ModelNotFound, got {other:?}"),
    }
    assert_eq!(not_found.model_id(), Some("qwen-max"));
    assert!(!not_found.is_retryable());
}

#[test]
fn not_found_without_a_model_is_unknown_and_fabricates_nothing() {
    let not_found = LlmError::from_http_status(
        &provider_identity("dashscope"),
        404,
        r#"{"error":{"message":"model not found"}}"#,
        None,
    );

    match &not_found {
        LlmError::Unknown { identity, message } => {
            assert_eq!(identity.model_id, None);
            assert_eq!(identity.provider_id, "dashscope");
            assert_eq!(message, "HTTP 404: model not found");
        }
        other => panic!("expected provider-level Unknown, got {other:?}"),
    }
    assert_eq!(not_found.model_id(), None);
    assert!(!not_found.is_retryable());
}

#[test]
fn non_retryable_http_statuses_use_stable_error_kinds() {
    let bad_request = LlmError::from_http_status(
        &provider_identity("dashscope"),
        400,
        r#"{"error":{"message":"bad request"}}"#,
        None,
    );
    match &bad_request {
        LlmError::Unknown { identity, message } => {
            assert_eq!(identity, &provider_identity("dashscope"));
            assert_eq!(message, "HTTP 400: bad request");
        }
        other => panic!("expected Unknown, got {other:?}"),
    }
    assert!(!bad_request.is_retryable());
}

#[test]
fn provider_http_408_is_retryable_provider_timeout() {
    let err = LlmError::from_http_status(&provider_identity("openai-compatible"), 408, "", None);

    match &err {
        // HTTP 408 is classified from status alone: no model is known at
        // classification time, so the identity must not fabricate one.
        LlmError::ProviderTimeout { identity, .. } => assert_eq!(
            identity,
            &CallIdentity {
                provider_id: "openai-compatible".into(),
                model_id: None,
                display_name: None,
            }
        ),
        other => panic!("expected ProviderTimeout, got {other:?}"),
    }
    assert!(err.is_retryable());
}

#[test]
fn model_not_found_constructor_always_carries_a_model() {
    let err = LlmError::model_not_found("deepseek", "deepseek-chat", Some("DeepSeek".into()));

    match &err {
        LlmError::ModelNotFound { identity } => {
            assert_eq!(
                identity,
                &CallIdentity {
                    provider_id: "deepseek".into(),
                    model_id: Some("deepseek-chat".into()),
                    display_name: Some("DeepSeek".into()),
                }
            );
        }
        other => panic!("expected ModelNotFound, got {other:?}"),
    }
    assert_eq!(
        err.to_string(),
        "model not found for provider DeepSeek/deepseek-chat"
    );
}

#[test]
fn call_identity_display_covers_model_and_provider_level() {
    let model_level = CallIdentity {
        provider_id: "deepseek".into(),
        model_id: Some("deepseek-chat".into()),
        display_name: Some("DeepSeek".into()),
    };
    assert_eq!(model_level.to_string(), "DeepSeek/deepseek-chat");

    let provider_level = CallIdentity {
        provider_id: "deepseek".into(),
        model_id: None,
        display_name: Some("DeepSeek".into()),
    };
    assert_eq!(provider_level.to_string(), "DeepSeek");

    // Without a display name the stable id is the label.
    let no_display = CallIdentity::new("deepseek", None, None);
    assert_eq!(no_display.to_string(), "deepseek");
}

#[test]
fn identity_helpers_expose_provider_and_model_fields() {
    let deadline = LlmError::Deadline(DeadlineExceeded {
        identity: CallIdentity::new(
            "deepseek",
            Some("deepseek-chat".to_string()),
            Some("DeepSeek".to_string()),
        ),
        kind: DeadlineKind::Request,
        limit: Duration::from_secs(1),
        elapsed: Duration::from_millis(10),
        attempt: Some(1),
        request_id: Some("req-1".into()),
    });

    assert_eq!(deadline.provider_id(), Some("deepseek"));
    assert_eq!(deadline.model_id(), Some("deepseek-chat"));
    assert_eq!(deadline.display_name(), Some("DeepSeek"));
    assert_eq!(
        deadline
            .identity()
            .map(|identity| identity.model_id.as_deref()),
        Some(Some("deepseek-chat"))
    );

    let provider_timeout = LlmError::ProviderTimeout {
        identity: CallIdentity::new("openai-compatible", None, None),
        message: "upstream timed out".into(),
    };
    assert_eq!(provider_timeout.provider_id(), Some("openai-compatible"));
    assert_eq!(provider_timeout.model_id(), None);
    assert_eq!(provider_timeout.display_name(), None);
    assert_eq!(
        provider_timeout.to_string(),
        "provider timeout for openai-compatible: upstream timed out"
    );

    for identity_less in [
        LlmError::Config {
            message: "bad config".into(),
        },
        LlmError::Cancelled,
    ] {
        assert!(identity_less.identity().is_none());
        assert!(identity_less.provider_id().is_none());
        assert!(identity_less.model_id().is_none());
        assert!(identity_less.display_name().is_none());
    }
}

#[test]
fn provider_error_messages_redact_secrets_from_json_and_raw_body() {
    let cases = [
        r#"{"error":{"message":"invalid key sk-live-abcdefghijklmnopqrstuvwxyz123456"}}"#,
        r#"{"message":"Authorization: Bearer abcdefghijklmnopqrstuvwxyz123456"}"#,
        "upstream rejected api_key: sk-ant-abcdefghijklmnopqrstuvwxyz123456",
    ];

    for body in cases {
        let err =
            LlmError::from_http_status(&provider_identity("openai-compatible"), 500, body, None);
        let debug = format!("{err:?}");
        let display = err.to_string();

        assert!(!debug.contains("sk-live-abcdefghijklmnopqrstuvwxyz123456"));
        assert!(!debug.contains("sk-ant-abcdefghijklmnopqrstuvwxyz123456"));
        assert!(!debug.contains("abcdefghijklmnopqrstuvwxyz123456"));
        assert!(!display.contains("sk-live-abcdefghijklmnopqrstuvwxyz123456"));
        assert!(!display.contains("sk-ant-abcdefghijklmnopqrstuvwxyz123456"));
        assert!(!display.contains("abcdefghijklmnopqrstuvwxyz123456"));
    }
}

#[test]
fn provider_auth_errors_redact_short_prefixed_keys() {
    let err = LlmError::from_http_status(
        &provider_identity("openai-compatible"),
        401,
        r#"{"error":{"message":"bad key sk-test-secret"}}"#,
        None,
    );
    assert_eq!(
        err.to_string(),
        "auth failed for provider openai-compatible (HTTP 401): bad key ***"
    );
    assert!(!format!("{err:?}").contains("sk-test-secret"));
}

#[test]
fn every_variant_has_a_stable_family_code() {
    let model = model_identity("dashscope", "qwen-max");
    let provider = provider_identity("dashscope");

    let cases = [
        (
            LlmError::from_http_status(&model, 401, "", None),
            "provider_auth",
        ),
        (
            LlmError::from_http_status(&model, 429, "", None),
            "provider_rate_limit",
        ),
        (
            LlmError::from_http_status(&model, 500, "", None),
            "provider_server_error",
        ),
        (
            LlmError::Connection {
                identity: model.clone(),
                message: "reset".into(),
            },
            "provider_connection",
        ),
        (
            LlmError::InvalidResponse {
                identity: model.clone(),
                message: "bad json".into(),
            },
            "provider_invalid_response",
        ),
        (LlmError::model_not_found("dashscope", "qwen-max", None), "model_not_found"),
        (
            LlmError::ProviderTimeout {
                identity: provider.clone(),
                message: "408".into(),
            },
            "provider_http_timeout",
        ),
        (
            LlmError::Unknown {
                identity: provider.clone(),
                message: "400".into(),
            },
            "provider_unknown",
        ),
        (
            LlmError::Config {
                message: "bad".into(),
            },
            "config_error",
        ),
        (LlmError::Cancelled, "cancelled"),
    ];

    for (error, expected) in cases {
        assert_eq!(error.code(), expected, "unexpected code for {error:?}");
    }

    for kind in [
        DeadlineKind::Connect,
        DeadlineKind::FirstResponse,
        DeadlineKind::StreamIdle,
        DeadlineKind::Request,
        DeadlineKind::RetryBudget,
        DeadlineKind::Acquire,
        DeadlineKind::Probe,
    ] {
        let deadline = LlmError::Deadline(DeadlineExceeded {
            identity: model.clone(),
            kind,
            limit: Duration::from_secs(1),
            elapsed: Duration::from_millis(1),
            attempt: None,
            request_id: None,
        });
        let expected = match kind {
            DeadlineKind::Connect => "model_connect_timeout",
            DeadlineKind::FirstResponse => "model_first_response_timeout",
            DeadlineKind::StreamIdle => "model_stream_idle",
            DeadlineKind::Request => "model_request_timeout",
            DeadlineKind::RetryBudget => "model_retry_budget_exceeded",
            DeadlineKind::Acquire => "model_acquire_timeout",
            DeadlineKind::Probe => "model_probe_timeout",
        };
        assert_eq!(deadline.code(), expected);
    }
}

#[test]
fn rate_limit_metadata_is_flat_and_carries_retry_after() {
    let with_model = LlmError::from_http_status(
        &CallIdentity::new(
            "dashscope",
            Some("qwen-max".into()),
            Some("DashScope".into()),
        ),
        429,
        r#"{"error":{"message":"too many requests"}}"#,
        Some("5"),
    );

    let details = with_model.details_json();
    assert_eq!(details["provider_id"], "dashscope");
    assert_eq!(details["model_id"], "qwen-max");
    assert_eq!(details["display_name"], "DashScope");
    assert_eq!(details["status"], 429);
    assert_eq!(details["retry_after_ms"], 5_000);
    assert!(details.get("identity").is_none());

    let provider_level = LlmError::from_http_status(
        &CallIdentity::new("dashscope", None, Some("DashScope".into())),
        429,
        "",
        None,
    );
    let details = provider_level.details_json();
    assert_eq!(details["provider_id"], "dashscope");
    assert_eq!(details["display_name"], "DashScope");
    assert!(
        details.get("model_id").is_none(),
        "provider-level rate limits must not fabricate a model id: {details:?}"
    );
    assert!(details.get("retry_after_ms").is_none());
}

#[test]
fn auth_and_server_metadata_carry_status() {
    let auth = LlmError::from_http_status(
        &model_identity("dashscope", "qwen-max"),
        403,
        r#"{"error":{"message":"forbidden"}}"#,
        None,
    );
    assert_eq!(auth.code(), "provider_auth");
    assert_eq!(auth.details_json()["status"], 403);

    let server = LlmError::from_http_status(
        &model_identity("dashscope", "qwen-max"),
        502,
        r#"{"error":{"message":"bad gateway"}}"#,
        None,
    );
    assert_eq!(server.code(), "provider_server_error");
    assert_eq!(server.details_json()["status"], 502);
}

#[test]
fn config_and_cancelled_have_no_metadata() {
    for error in [
        LlmError::Config {
            message: "bad config".into(),
        },
        LlmError::Cancelled,
    ] {
        assert_eq!(error.details_json(), serde_json::Value::Null);
    }
}

#[test]
fn deadline_metadata_keeps_its_adr_0064_shape() {
    let error = LlmError::Deadline(DeadlineExceeded {
        identity: CallIdentity::new(
            "deepseek",
            Some("deepseek-chat".into()),
            Some("DeepSeek".into()),
        ),
        kind: DeadlineKind::Connect,
        limit: Duration::from_secs(10),
        elapsed: Duration::from_millis(10_250),
        attempt: Some(2),
        request_id: Some("req-1".into()),
    });

    let details = error.details_json();
    assert_eq!(details["provider_id"], "deepseek");
    assert_eq!(details["model_id"], "deepseek-chat");
    assert_eq!(details["display_name"], "DeepSeek");
    assert_eq!(details["deadline_kind"], "connect");
    assert_eq!(details["limit"], 10_000);
    assert_eq!(details["elapsed"], 10_250);
    assert_eq!(details["attempt"], 2);
}
