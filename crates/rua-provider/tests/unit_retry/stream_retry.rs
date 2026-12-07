use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use agent_types::{AgentEvent, ChatRequest, ChatResponse, FinishReason};
use async_trait::async_trait;
use futures::StreamExt;
use llm_multiplex::{CallIdentity, ChatModel, EventStream, LlmError, ModelInfo};
use rua_provider::{RetryChatModel, RetryPolicy};

fn test_identity() -> CallIdentity {
    CallIdentity {
        provider_id: "test".into(),
        model_id: Some("unit-retry-stream".into()),
        display_name: None,
    }
}

struct MockStreamModel {
    call_count: Arc<AtomicU32>,
    fail_count: u32,
    error: LlmError,
    info: ModelInfo,
}

struct EventErrorModel {
    call_count: Arc<AtomicU32>,
    retryable: bool,
    content_before_error: bool,
    info: ModelInfo,
}

impl EventErrorModel {
    fn new(retryable: bool, content_before_error: bool) -> Self {
        Self {
            call_count: Arc::new(AtomicU32::new(0)),
            retryable,
            content_before_error,
            info: ModelInfo {
                id: "event-error-test".into(),
                name: "event-error-test".into(),
                context_window: None,
                max_output_tokens: None,
                supports_multimodal: None,
                supports_image: None,
                supports_video: None,
                probe_source: None,
                generate_kwargs: Default::default(),
            },
        }
    }
}

#[async_trait]
impl ChatModel for EventErrorModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("EventErrorModel is a stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        let call = self.call_count.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            let mut events = Vec::new();
            if self.content_before_error {
                events.push(Ok(AgentEvent::TextDelta {
                    delta: "partial".into(),
                    metadata: serde_json::Value::Null,
                }));
            }
            events.push(Ok(AgentEvent::Error {
                code: Some("server_error".into()),
                message: "upstream unavailable".into(),
                retryable: self.retryable,
                metadata: serde_json::Value::Null,
            }));
            Box::pin(futures::stream::iter(events))
        } else {
            Box::pin(futures::stream::iter(vec![Ok(AgentEvent::End {
                finish_reason: FinishReason::Stop,
                usage: None,
                metadata: serde_json::Value::Null,
            })]))
        }
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

impl MockStreamModel {
    fn new(error: LlmError) -> Self {
        Self::with_fail_count(error, 1)
    }

    fn with_fail_count(error: LlmError, fail_count: u32) -> Self {
        Self {
            call_count: Arc::new(AtomicU32::new(0)),
            fail_count,
            error,
            info: ModelInfo {
                id: "test".into(),
                name: "test".into(),
                context_window: None,
                max_output_tokens: None,
                supports_multimodal: None,
                supports_image: None,
                supports_video: None,
                probe_source: None,
                generate_kwargs: Default::default(),
            },
        }
    }
}

#[async_trait]
impl ChatModel for MockStreamModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("MockStreamModel is a stream-only test double; chat() must never be invoked")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        let n = self.call_count.fetch_add(1, Ordering::SeqCst);
        if n < self.fail_count {
            let err = match &self.error {
                LlmError::RateLimit {
                    identity,
                    retry_after,
                    message,
                    status,
                } => LlmError::RateLimit {
                    identity: identity.clone(),
                    retry_after: *retry_after,
                    message: message.clone(),
                    status: *status,
                },
                LlmError::Server {
                    identity,
                    status,
                    message,
                } => LlmError::Server {
                    identity: identity.clone(),
                    status: *status,
                    message: message.clone(),
                },
                _ => LlmError::Unknown {
                    identity: test_identity(),
                    message: "unexpected".into(),
                },
            };
            Box::pin(futures::stream::once(async move { Err(err) }))
        } else {
            Box::pin(futures::stream::iter(vec![Ok(AgentEvent::End {
                finish_reason: FinishReason::Stop,
                usage: None,
                metadata: serde_json::Value::Null,
            })]))
        }
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

fn make_request() -> ChatRequest {
    ChatRequest {
        messages: vec![],
        model: Some("test".into()),
        temperature: None,
        max_tokens: None,
        stream: true,
        tools: vec![],
        tool_choice: None,
        structured_output: None,
        reasoning: None,
        metadata: Default::default(),
        provider_options: Default::default(),
        extra: Default::default(),
    }
}

#[tokio::test]
async fn stream_retry_429_with_retry_after() {
    let model = MockStreamModel::new(LlmError::RateLimit {
        status: None,
        identity: test_identity(),
        retry_after: Some(Duration::from_millis(100)),
        message: "rate limited".into(),
    });
    let policy = RetryPolicy {
        max_delay: Duration::from_secs(30),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);
    let start = std::time::Instant::now();
    let mut stream = retry.chat_stream(make_request());

    let mut events = vec![];
    while let Some(item) = stream.next().await {
        events.push(item);
    }

    assert!(start.elapsed() >= Duration::from_millis(100));
    assert_eq!(events.len(), 1);
    assert!(events[0].is_ok());
}

#[tokio::test]
async fn stream_retry_429_without_retry_after() {
    let model = MockStreamModel::new(LlmError::RateLimit {
        status: None,
        identity: test_identity(),
        retry_after: None,
        message: "rate limited".into(),
    });
    let policy = RetryPolicy {
        initial_delay: Duration::from_millis(50),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);
    let start = std::time::Instant::now();
    let mut stream = retry.chat_stream(make_request());

    let mut events = vec![];
    while let Some(item) = stream.next().await {
        events.push(item);
    }

    assert!(start.elapsed() >= Duration::from_millis(50));
    assert_eq!(events.len(), 1);
    assert!(events[0].is_ok());
}

#[tokio::test]
async fn stream_retry_503_with_backoff() {
    let model = MockStreamModel::new(LlmError::Server {
        identity: test_identity(),
        status: Some(503),
        message: "unavailable".into(),
    });
    let policy = RetryPolicy {
        initial_delay: Duration::from_millis(50),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);
    let start = std::time::Instant::now();
    let mut stream = retry.chat_stream(make_request());

    let mut events = vec![];
    while let Some(item) = stream.next().await {
        events.push(item);
    }

    assert!(start.elapsed() >= Duration::from_millis(50));
    assert_eq!(events.len(), 1);
    assert!(events[0].is_ok());
}

#[tokio::test]
async fn stream_retry_multi_attempt_success() {
    let model = MockStreamModel::with_fail_count(
        LlmError::Server {
            identity: test_identity(),
            status: Some(503),
            message: "unavailable".into(),
        },
        3,
    );
    let call_count = model.call_count.clone();
    let policy = RetryPolicy {
        max_retries: 3,
        initial_delay: Duration::from_millis(10),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);
    let mut stream = retry.chat_stream(make_request());

    let mut events = vec![];
    while let Some(item) = stream.next().await {
        events.push(item);
    }

    assert_eq!(call_count.load(Ordering::SeqCst), 4);
    assert_eq!(events.len(), 1);
    assert!(events[0].is_ok());
}

#[tokio::test]
async fn stream_retry_exhausted() {
    let model = MockStreamModel::with_fail_count(
        LlmError::Server {
            identity: test_identity(),
            status: Some(503),
            message: "unavailable".into(),
        },
        100,
    );
    let call_count = model.call_count.clone();
    let policy = RetryPolicy {
        max_retries: 3,
        initial_delay: Duration::from_millis(10),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);
    let mut stream = retry.chat_stream(make_request());

    let mut events = vec![];
    while let Some(item) = stream.next().await {
        events.push(item);
    }

    assert_eq!(call_count.load(Ordering::SeqCst), 4);
    assert_eq!(events.len(), 1);
    assert!(events[0].is_err());
}

#[tokio::test]
async fn stream_retry_multi_with_retry_after() {
    let model = MockStreamModel::with_fail_count(
        LlmError::RateLimit {
            status: None,
            identity: test_identity(),
            retry_after: Some(Duration::from_millis(50)),
            message: "rate limited".into(),
        },
        2,
    );
    let call_count = model.call_count.clone();
    let policy = RetryPolicy {
        max_retries: 3,
        initial_delay: Duration::from_millis(10),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);
    let start = std::time::Instant::now();
    let mut stream = retry.chat_stream(make_request());

    let mut events = vec![];
    while let Some(item) = stream.next().await {
        events.push(item);
    }

    assert!(start.elapsed() >= Duration::from_millis(100));
    assert_eq!(call_count.load(Ordering::SeqCst), 3);
    assert_eq!(events.len(), 1);
    assert!(events[0].is_ok());
}

#[tokio::test]
async fn stream_retry_529_overload_triggers_retry() {
    let error = LlmError::from_http_status(
        &CallIdentity {
            provider_id: "anthropic".into(),
            model_id: Some("unit-retry-stream".into()),
            display_name: None,
        },
        529,
        r#"{"error":{"message":"overloaded"}}"#,
        Some("1"),
    );
    assert!(matches!(error, LlmError::RateLimit { .. }));

    let model = MockStreamModel::with_fail_count(
        LlmError::RateLimit {
            status: None,
            identity: CallIdentity {
                provider_id: "anthropic".into(),
                model_id: Some("unit-retry-stream".into()),
                display_name: None,
            },
            retry_after: Some(Duration::from_millis(50)),
            message: "overloaded".into(),
        },
        2,
    );
    let call_count = model.call_count.clone();
    let policy = RetryPolicy {
        max_retries: 3,
        initial_delay: Duration::from_millis(10),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);
    let mut stream = retry.chat_stream(make_request());

    let mut events = vec![];
    while let Some(item) = stream.next().await {
        events.push(item);
    }

    assert!(
        call_count.load(Ordering::SeqCst) > 1,
        "retry must trigger for 529"
    );
    assert_eq!(call_count.load(Ordering::SeqCst), 3);
    assert_eq!(events.len(), 1);
    assert!(events[0].is_ok());
}

#[tokio::test]
async fn retryable_terminal_error_event_retries_before_content() {
    let model = EventErrorModel::new(true, false);
    let call_count = model.call_count.clone();
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            initial_delay: Duration::from_millis(1),
            ..RetryPolicy::default()
        },
    );

    let events = retry.chat_stream(make_request()).collect::<Vec<_>>().await;

    assert_eq!(call_count.load(Ordering::SeqCst), 2);
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], Ok(AgentEvent::End { .. })));
}

#[tokio::test]
async fn non_retryable_terminal_error_event_is_not_retried() {
    let model = EventErrorModel::new(false, false);
    let call_count = model.call_count.clone();
    let retry = RetryChatModel::new(Box::new(model), RetryPolicy::default());

    let events = retry.chat_stream(make_request()).collect::<Vec<_>>().await;

    assert_eq!(call_count.load(Ordering::SeqCst), 1);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0],
        Ok(AgentEvent::Error {
            retryable: false,
            ..
        })
    ));
}

#[tokio::test]
async fn retryable_terminal_error_event_is_returned_when_retry_budget_is_exhausted() {
    let model = EventErrorModel::new(true, false);
    let call_count = model.call_count.clone();
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            max_retries: 0,
            ..RetryPolicy::default()
        },
    );

    let events = retry.chat_stream(make_request()).collect::<Vec<_>>().await;

    assert_eq!(call_count.load(Ordering::SeqCst), 1);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0],
        Ok(AgentEvent::Error {
            retryable: true,
            ..
        })
    ));
}

#[tokio::test]
async fn retryable_terminal_error_event_is_not_retried_after_content() {
    let model = EventErrorModel::new(true, true);
    let call_count = model.call_count.clone();
    let retry = RetryChatModel::new(Box::new(model), RetryPolicy::default());

    let events = retry.chat_stream(make_request()).collect::<Vec<_>>().await;

    assert_eq!(call_count.load(Ordering::SeqCst), 1);
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], Ok(AgentEvent::TextDelta { .. })));
    assert!(matches!(
        events[1],
        Ok(AgentEvent::Error {
            retryable: true,
            ..
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn retry_deadline_bounds_backoff_and_preserves_last_http_error() {
    let model = MockStreamModel::new(LlmError::Server {
        identity: test_identity(),
        status: Some(502),
        message: "upstream unavailable".into(),
    });
    let calls = model.call_count.clone();
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            max_retries: 3,
            initial_delay: Duration::from_secs(10),
            max_total_time: Some(Duration::from_secs(1)),
            ..Default::default()
        },
    );
    let started = tokio::time::Instant::now();
    let events = retry
        .chat_stream_with_idle_timeout(make_request(), Duration::from_millis(100))
        .collect::<Vec<_>>()
        .await;
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(events.len(), 1);
    assert!(
        matches!(&events[0], Err(LlmError::Server { status: Some(502), message, .. })
        if message == "upstream unavailable")
    );
}

#[tokio::test(start_paused = true)]
async fn retry_deadline_preserves_terminal_error_during_backoff() {
    let model = EventErrorModel::new(true, false);
    let calls = model.call_count.clone();
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            max_retries: 3,
            initial_delay: Duration::from_secs(10),
            max_total_time: Some(Duration::from_secs(1)),
            ..Default::default()
        },
    );
    let started = tokio::time::Instant::now();
    let events = retry
        .chat_stream_with_idle_timeout(make_request(), Duration::from_millis(100))
        .collect::<Vec<_>>()
        .await;
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(events.len(), 1);
    assert!(
        matches!(&events[0], Ok(AgentEvent::Error { code, message, .. })
        if code.as_deref() == Some("server_error") && message == "upstream unavailable")
    );
}

/// Emits the response-stream `Start` and the model-phase `ModelStarted` on
/// every provider attempt, then fails retryably before any content.
struct PhaseBoundaryRetryModel {
    call_count: Arc<AtomicU32>,
    info: ModelInfo,
}

impl PhaseBoundaryRetryModel {
    fn new() -> Self {
        Self {
            call_count: Arc::new(AtomicU32::new(0)),
            info: ModelInfo {
                id: "phase-boundary-test".into(),
                name: "phase-boundary-test".into(),
                context_window: None,
                max_output_tokens: None,
                supports_multimodal: None,
                supports_image: None,
                supports_video: None,
                probe_source: None,
                generate_kwargs: Default::default(),
            },
        }
    }
}

#[async_trait]
impl ChatModel for PhaseBoundaryRetryModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("PhaseBoundaryRetryModel is a stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        let call = self.call_count.fetch_add(1, Ordering::SeqCst);
        let mut events = vec![
            Ok(AgentEvent::Start {
                run_id: format!("attempt-{call}"),
                model: Some("phase-boundary-test".into()),
                metadata: serde_json::Value::Null,
            }),
            Ok(AgentEvent::ModelStarted),
        ];
        if call == 0 {
            events.push(Ok(AgentEvent::Error {
                code: Some("server_error".into()),
                message: "upstream unavailable".into(),
                retryable: true,
                metadata: serde_json::Value::Null,
            }));
        } else {
            events.push(Ok(AgentEvent::TextDelta {
                delta: "recovered".into(),
                metadata: serde_json::Value::Null,
            }));
            events.push(Ok(AgentEvent::End {
                finish_reason: FinishReason::Stop,
                usage: None,
                metadata: serde_json::Value::Null,
            }));
        }
        Box::pin(futures::stream::iter(events))
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

/// `Start` and `ModelStarted` describe one model call, not one provider
/// attempt: a retried stream must not replay either boundary.
#[tokio::test]
async fn retry_stream_emits_start_and_model_started_once_per_model_call() {
    let model = PhaseBoundaryRetryModel::new();
    let calls = model.call_count.clone();
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            initial_delay: Duration::from_millis(1),
            ..RetryPolicy::default()
        },
    );

    let events = retry.chat_stream(make_request()).collect::<Vec<_>>().await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the first attempt must retry"
    );
    assert!(
        events.iter().all(Result::is_ok),
        "the retried attempt must recover: {events:?}"
    );

    let starts = events
        .iter()
        .filter(|event| matches!(event, Ok(AgentEvent::Start { .. })))
        .count();
    let model_started = events
        .iter()
        .filter(|event| matches!(event, Ok(event) if event.is_model_started()))
        .count();
    assert_eq!(starts, 1, "Start must be emitted once: {events:?}");
    assert_eq!(
        model_started, 1,
        "ModelStarted must be emitted once: {events:?}"
    );

    let start = events
        .iter()
        .position(|event| matches!(event, Ok(AgentEvent::Start { .. })))
        .expect("Start event");
    let model_started = events
        .iter()
        .position(|event| matches!(event, Ok(event) if event.is_model_started()))
        .expect("ModelStarted event");
    let content = events
        .iter()
        .position(|event| matches!(event, Ok(event) if event.is_content()))
        .expect("content event after retry");
    assert!(
        start < model_started && model_started < content,
        "expected Start -> ModelStarted -> content, got {events:?}"
    );
}
