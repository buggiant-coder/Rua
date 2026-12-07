use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use agent_types::{AgentEvent, ChatRequest, ChatResponse, FinishReason};
use async_trait::async_trait;
use futures::StreamExt;
use llm_multiplex::{
    CallIdentity, ChatModel, DeadlineExceeded, DeadlineKind, EventStream, LlmError,
};
use rua_provider::retry::{retry_action, RetryAction, StreamProgress};
use rua_provider::{RetryChatModel, RetryPolicy};

fn identity() -> CallIdentity {
    CallIdentity {
        provider_id: "test-provider".into(),
        model_id: Some("test-model".into()),
        display_name: None,
    }
}

fn deadline(kind: DeadlineKind) -> LlmError {
    LlmError::Deadline(DeadlineExceeded {
        identity: identity(),
        kind,
        limit: Duration::from_secs(1),
        elapsed: Duration::from_millis(5),
        attempt: None,
        request_id: None,
    })
}

fn model_info() -> llm_multiplex::ModelInfo {
    llm_multiplex::ModelInfo {
        id: "retry-budget-test".into(),
        name: "retry-budget-test".into(),
        context_window: None,
        max_output_tokens: None,
        supports_multimodal: None,
        supports_image: None,
        supports_video: None,
        probe_source: None,
        generate_kwargs: Default::default(),
    }
}

fn make_request() -> ChatRequest {
    ChatRequest {
        messages: vec![],
        model: Some("retry-budget-test".into()),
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

#[test]
fn classifies_transient_provider_phases_as_retryable_without_output() {
    let retryable = [
        LlmError::RateLimit {
            provider: "test".into(),
            retry_after: None,
            message: "slow down".into(),
        },
        LlmError::Server {
            provider: "test".into(),
            status: Some(503),
            message: "unavailable".into(),
        },
        LlmError::Connection {
            provider: "test".into(),
            message: "reset".into(),
        },
        LlmError::ProviderTimeout {
            identity: identity(),
            message: "HTTP 408".into(),
        },
        deadline(DeadlineKind::Connect),
        deadline(DeadlineKind::FirstResponse),
        deadline(DeadlineKind::StreamIdle),
    ];

    for error in &retryable {
        assert_eq!(
            retry_action(error, StreamProgress::NoOutput),
            RetryAction::Retry,
            "expected retryable before any output: {error:?}"
        );
    }
}

#[test]
fn classifies_owned_limits_and_permanent_failures_as_surface() {
    let surface = [
        LlmError::Auth {
            provider: "test".into(),
            status: Some(401),
            message: "bad key".into(),
        },
        LlmError::Config {
            message: "bad config".into(),
        },
        LlmError::ModelNotFound {
            provider: "test".into(),
            model: "missing".into(),
        },
        LlmError::Cancelled,
        LlmError::InvalidResponse {
            provider: "test".into(),
            message: "bad body".into(),
        },
        LlmError::Unknown {
            provider: "test".into(),
            message: "HTTP 400".into(),
        },
        deadline(DeadlineKind::RetryBudget),
        deadline(DeadlineKind::Acquire),
        deadline(DeadlineKind::Request),
        deadline(DeadlineKind::Probe),
    ];

    for error in &surface {
        assert_eq!(
            retry_action(error, StreamProgress::NoOutput),
            RetryAction::Surface,
            "expected immediate surfacing: {error:?}"
        );
    }
}

#[test]
fn partial_output_always_surfaces_even_for_transient_errors() {
    let error = LlmError::RateLimit {
        provider: "test".into(),
        retry_after: None,
        message: "slow down".into(),
    };

    assert_eq!(
        retry_action(&error, StreamProgress::PartialOutput),
        RetryAction::Surface
    );
}

struct FailOnceThenSucceed {
    calls: Arc<AtomicU32>,
}

impl FailOnceThenSucceed {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicU32::new(0)),
        }
    }
}

#[async_trait]
impl ChatModel for FailOnceThenSucceed {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Box::pin(futures::stream::once(async {
                Err(LlmError::Server {
                    provider: "test".into(),
                    status: Some(503),
                    message: "unavailable".into(),
                })
            }))
        } else {
            Box::pin(futures::stream::iter(vec![Ok(AgentEvent::End {
                finish_reason: FinishReason::Stop,
                usage: None,
                metadata: serde_json::Value::Null,
            })]))
        }
    }

    fn model_info(&self) -> &llm_multiplex::ModelInfo {
        static INFO: std::sync::OnceLock<llm_multiplex::ModelInfo> = std::sync::OnceLock::new();
        INFO.get_or_init(model_info)
    }
}

#[tokio::test]
async fn retries_a_transient_error_while_no_output_was_seen() {
    let model = FailOnceThenSucceed::new();
    let calls = Arc::clone(&model.calls);
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            max_retries: 2,
            initial_delay: Duration::from_millis(1),
            ..RetryPolicy::default()
        },
    );

    let events = retry.chat_stream(make_request()).collect::<Vec<_>>().await;

    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], Ok(AgentEvent::End { .. })));
}

struct PartialThenError {
    calls: Arc<AtomicU32>,
}

impl PartialThenError {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicU32::new(0)),
        }
    }
}

#[async_trait]
impl ChatModel for PartialThenError {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(futures::stream::iter(vec![
            Ok(AgentEvent::TextDelta {
                delta: "partial".into(),
                metadata: serde_json::Value::Null,
            }),
            Err(LlmError::Server {
                provider: "test".into(),
                status: Some(503),
                message: "unavailable".into(),
            }),
        ]))
    }

    fn model_info(&self) -> &llm_multiplex::ModelInfo {
        static INFO: std::sync::OnceLock<llm_multiplex::ModelInfo> = std::sync::OnceLock::new();
        INFO.get_or_init(model_info)
    }
}

#[tokio::test]
async fn never_retries_after_partial_output_was_forwarded() {
    let model = PartialThenError::new();
    let calls = Arc::clone(&model.calls);
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            max_retries: 3,
            initial_delay: Duration::from_millis(1),
            ..RetryPolicy::default()
        },
    );

    let events = retry.chat_stream(make_request()).collect::<Vec<_>>().await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "partial output must hand off recovery to ReAct instead of retrying"
    );
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], Ok(AgentEvent::TextDelta { .. })));
    assert!(matches!(events[1], Err(LlmError::Server { .. })));
}

#[tokio::test(start_paused = true)]
async fn retry_budget_starts_on_first_poll_not_at_stream_creation() {
    let model = FailOnceThenSucceed::new();
    let calls = Arc::clone(&model.calls);
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            max_retries: 1,
            initial_delay: Duration::from_secs(2),
            max_total_time: Some(Duration::from_secs(10)),
            ..RetryPolicy::default()
        },
    );

    let mut stream = retry.chat_stream(make_request());
    // Idle time before the consumer starts reading must not consume the budget.
    tokio::time::advance(Duration::from_secs(9)).await;

    let events = stream.by_ref().collect::<Vec<_>>().await;

    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the retry must still run inside the lazily started budget"
    );
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], Ok(AgentEvent::End { .. })));
}

struct PendingStream;

#[async_trait]
impl ChatModel for PendingStream {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        Box::pin(futures::stream::pending())
    }

    fn model_info(&self) -> &llm_multiplex::ModelInfo {
        static INFO: std::sync::OnceLock<llm_multiplex::ModelInfo> = std::sync::OnceLock::new();
        INFO.get_or_init(model_info)
    }
}

#[tokio::test(start_paused = true)]
async fn budget_exhausted_during_request_reports_retry_budget_deadline() {
    let retry = RetryChatModel::new(
        Box::new(PendingStream),
        RetryPolicy {
            max_retries: 3,
            max_total_time: Some(Duration::from_secs(5)),
            ..RetryPolicy::default()
        },
    );

    let events = retry.chat_stream(make_request()).collect::<Vec<_>>().await;

    assert_eq!(events.len(), 1);
    match &events[0] {
        Err(LlmError::Deadline(deadline)) => {
            assert_eq!(deadline.kind, DeadlineKind::RetryBudget);
            assert_eq!(deadline.limit, Duration::from_secs(5));
        }
        other => panic!("expected RetryBudget deadline, got {other:?}"),
    }
}
