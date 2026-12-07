use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_types::{
    AgentEvent, ChatRequest, ChatResponse, ContentPart, FinishReason, ModelDialogueItem, Role,
};
use async_trait::async_trait;
use futures::StreamExt;
use llm_multiplex::{CallIdentity, ChatModel, EventStream, LlmError, ModelInfo};
use rua_provider::{RetryChatModel, RetryPolicy};

fn make_model_info(model_id: &str) -> ModelInfo {
    ModelInfo {
        id: model_id.into(),
        name: model_id.into(),
        context_window: None,
        max_output_tokens: None,
        supports_multimodal: None,
        supports_image: None,
        supports_video: None,
        probe_source: None,
        generate_kwargs: Default::default(),
    }
}

fn make_request_with_assistant_history(model_id: &str) -> ChatRequest {
    ChatRequest {
        messages: vec![
            ModelDialogueItem::text(Role::User, "hello"),
            ModelDialogueItem::text(Role::Assistant, "hi there"),
            ModelDialogueItem::text(Role::User, "how are you?"),
        ],
        model: Some(model_id.into()),
        temperature: None,
        max_tokens: None,
        stream: false,
        tools: vec![],
        tool_choice: None,
        structured_output: None,
        reasoning: None,
        metadata: Default::default(),
        provider_options: Default::default(),
        extra: Default::default(),
    }
}

fn test_identity(provider_id: &str) -> CallIdentity {
    CallIdentity {
        provider_id: provider_id.into(),
        model_id: Some("retry-behavior-model".into()),
        display_name: None,
    }
}

fn clone_error(error: &LlmError) -> LlmError {
    match error {
        LlmError::Auth {
            identity,
            status,
            message,
        } => LlmError::Auth {
            identity: identity.clone(),
            status: *status,
            message: message.clone(),
        },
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
        LlmError::Deadline(deadline) => LlmError::Deadline(deadline.clone()),
        LlmError::ProviderTimeout { identity, message } => LlmError::ProviderTimeout {
            identity: identity.clone(),
            message: message.clone(),
        },
        LlmError::Connection { identity, message } => LlmError::Connection {
            identity: identity.clone(),
            message: message.clone(),
        },
        LlmError::InvalidResponse { identity, message } => LlmError::InvalidResponse {
            identity: identity.clone(),
            message: message.clone(),
        },
        LlmError::ModelNotFound { identity } => LlmError::ModelNotFound {
            identity: identity.clone(),
        },
        LlmError::Cancelled => LlmError::Cancelled,
        LlmError::Config { message } => LlmError::Config {
            message: message.clone(),
        },
        LlmError::Unknown { identity, message } => LlmError::Unknown {
            identity: identity.clone(),
            message: message.clone(),
        },
    }
}

struct ScriptedNonStreamModel {
    call_count: Arc<AtomicU32>,
    requests: Arc<Mutex<Vec<ChatRequest>>>,
    failures: u32,
    error: LlmError,
    info: ModelInfo,
}

impl ScriptedNonStreamModel {
    fn new(error: LlmError, failures: u32, model_id: &str) -> Self {
        Self {
            call_count: Arc::new(AtomicU32::new(0)),
            requests: Arc::new(Mutex::new(Vec::new())),
            failures,
            error,
            info: make_model_info(model_id),
        }
    }
}

#[async_trait]
impl ChatModel for ScriptedNonStreamModel {
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.requests
            .lock()
            .expect("requests mutex")
            .push(request.clone());
        let n = self.call_count.fetch_add(1, Ordering::SeqCst);
        if n < self.failures {
            return Err(clone_error(&self.error));
        }
        Ok(ChatResponse {
            message: ModelDialogueItem::text(Role::Assistant, "ok"),
            usage: None,
            model: Some(self.info.id.clone()),
            finish_reason: FinishReason::Stop,
            metadata: Default::default(),
            extra: Default::default(),
        })
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        unreachable!("ScriptedNonStreamModel is a non-stream test double")
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

fn has_synthetic_thinking(request: &ChatRequest) -> bool {
    request.messages.iter().any(|message| {
        message
            .content
            .iter()
            .any(|part| matches!(part, ContentPart::Thinking { .. }))
    })
}

#[tokio::test]
async fn unknown_parameter_error_surfaces_without_rewriting_the_request() {
    let model_id = "unknown-param-passthrough";
    let model = ScriptedNonStreamModel::new(
        LlmError::Unknown {
            identity: test_identity("deepseek"),
            message:
                "HTTP 400: Each assistant message must include reasoning_content when using thinking mode"
                    .into(),
        },
        1,
        model_id,
    );
    let call_count = Arc::clone(&model.call_count);
    let requests = Arc::clone(&model.requests);
    let retry = RetryChatModel::new(
        Box::new(model),
        RetryPolicy {
            max_retries: 3,
            initial_delay: Duration::from_millis(10),
            ..RetryPolicy::default()
        },
    );

    let result = retry
        .chat(make_request_with_assistant_history(model_id))
        .await;

    let error = result.expect_err("unknown parameter errors must reach the caller");
    assert!(
        matches!(&error, LlmError::Unknown { message, .. } if message.contains("reasoning_content")),
        "the original provider error must surface unchanged, got {error}"
    );
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "a 400 parameter error must not be retried with a patched request"
    );
    let requests = requests.lock().expect("requests mutex");
    assert_eq!(requests.len(), 1);
    assert!(
        !has_synthetic_thinking(&requests[0]),
        "the retry layer must not inject synthetic reasoning_content"
    );
}

#[tokio::test]
async fn unknown_parameter_error_is_not_learned_across_calls() {
    let model_id = "unknown-param-not-learned";
    let model = ScriptedNonStreamModel::new(
        LlmError::Unknown {
            identity: test_identity("deepseek"),
            message:
                "HTTP 400: Each assistant message must include reasoning_content when using thinking mode"
                    .into(),
        },
        u32::MAX,
        model_id,
    );
    let call_count = Arc::clone(&model.call_count);
    let requests = Arc::clone(&model.requests);
    let retry = RetryChatModel::new(Box::new(model), RetryPolicy::default());

    let first = retry
        .chat(make_request_with_assistant_history(model_id))
        .await;
    let second = retry
        .chat(make_request_with_assistant_history(model_id))
        .await;

    assert!(first.is_err(), "first call must surface the provider error");
    assert!(
        second.is_err(),
        "a later call must not be served by a learned patch"
    );
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        2,
        "each call reaches the provider exactly once"
    );
    let requests = requests.lock().expect("requests mutex");
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| !has_synthetic_thinking(request)),
        "no call may be rewritten with synthetic reasoning_content"
    );
}

struct UnknownErrorStreamModel {
    info: ModelInfo,
}

#[async_trait]
impl ChatModel for UnknownErrorStreamModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        Box::pin(futures::stream::once(async {
            Err(LlmError::Unknown {
                identity: test_identity("deepseek"),
                message:
                    "HTTP 400: Each assistant message must include reasoning_content when using thinking mode"
                        .into(),
            })
        }))
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

#[tokio::test]
async fn stream_unknown_parameter_error_surfaces_unchanged() {
    let model_id = "stream-unknown-param";
    let retry = RetryChatModel::new(
        Box::new(UnknownErrorStreamModel {
            info: make_model_info(model_id),
        }),
        RetryPolicy::default(),
    );

    let events = retry
        .chat_stream(make_request_with_assistant_history(model_id))
        .collect::<Vec<_>>()
        .await;

    assert_eq!(events.len(), 1, "no second attempt may be started");
    let error = events
        .into_iter()
        .next()
        .expect("one stream item")
        .expect_err("stream error must surface");
    assert!(
        matches!(&error, LlmError::Unknown { message, .. } if message.contains("reasoning_content"))
    );
}

struct AlwaysRateLimitedModel {
    call_count: Arc<AtomicU32>,
    retry_after: Duration,
    info: ModelInfo,
}

#[async_trait]
impl ChatModel for AlwaysRateLimitedModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        Err(LlmError::RateLimit {
            status: None,
            identity: test_identity("anthropic"),
            retry_after: Some(self.retry_after),
            message: "rate limited".into(),
        })
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let retry_after = self.retry_after;
        Box::pin(futures::stream::once(async move {
            Err(LlmError::RateLimit {
                status: None,
                identity: test_identity("anthropic"),
                retry_after: Some(retry_after),
                message: "rate limited".into(),
            })
        }))
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

#[tokio::test]
async fn non_stream_does_not_retry_when_retry_after_exceeds_cap() {
    let call_count = Arc::new(AtomicU32::new(0));
    let model = AlwaysRateLimitedModel {
        call_count: call_count.clone(),

        retry_after: Duration::from_secs(51496),
        info: make_model_info("cap-nonstream"),
    };
    let policy = RetryPolicy {
        max_retries: 3,
        initial_delay: Duration::from_millis(10),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);

    let result = retry
        .chat(make_request_with_assistant_history("cap-nonstream"))
        .await;
    assert!(
        result.is_err(),
        "oversized retry_after should surface an error"
    );
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "Retry-After beyond the cap must not be retried"
    );
}

#[tokio::test]
async fn stream_does_not_retry_when_retry_after_exceeds_cap() {
    let call_count = Arc::new(AtomicU32::new(0));
    let model = AlwaysRateLimitedModel {
        call_count: call_count.clone(),
        retry_after: Duration::from_secs(51496),
        info: make_model_info("cap-stream"),
    };
    let policy = RetryPolicy {
        max_retries: 3,
        initial_delay: Duration::from_millis(10),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);

    let mut stream = retry.chat_stream(make_request_with_assistant_history("cap-stream"));
    let mut errs = 0;
    while let Some(item) = stream.next().await {
        if item.is_err() {
            errs += 1;
        }
    }
    assert_eq!(errs, 1, "stream surfaces the rate-limit error");
    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "stream Retry-After beyond the cap must not be retried"
    );
}

struct ContentThenErrorModel {
    call_count: Arc<AtomicU32>,
    fail_count: u32,
    info: ModelInfo,
}

#[async_trait]
impl ChatModel for ContentThenErrorModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        let n = self.call_count.fetch_add(1, Ordering::SeqCst);
        if n < self.fail_count {
            Box::pin(futures::stream::iter(vec![
                Ok(AgentEvent::TextDelta {
                    delta: "partial".into(),
                    metadata: serde_json::Value::Null,
                }),
                Err(LlmError::Server {
                    identity: test_identity("test"),
                    status: Some(503),
                    message: "mid-stream failure".into(),
                }),
            ]))
        } else {
            Box::pin(futures::stream::iter(vec![Ok(AgentEvent::TextDelta {
                delta: "ok".into(),
                metadata: serde_json::Value::Null,
            })]))
        }
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

#[tokio::test]
async fn stream_does_not_retry_after_content_emitted() {
    let call_count = Arc::new(AtomicU32::new(0));
    let model = ContentThenErrorModel {
        call_count: call_count.clone(),
        fail_count: 1,
        info: make_model_info("a2-content"),
    };
    let policy = RetryPolicy {
        max_retries: 3,
        initial_delay: Duration::from_millis(10),
        ..RetryPolicy::default()
    };
    let retry = RetryChatModel::new(Box::new(model), policy);

    let mut stream = retry.chat_stream(make_request_with_assistant_history("a2-content"));
    let mut oks = 0;
    let mut errs = 0;
    while let Some(item) = stream.next().await {
        match item {
            Ok(_) => oks += 1,
            Err(_) => errs += 1,
        }
    }

    assert_eq!(
        call_count.load(Ordering::SeqCst),
        1,
        "retrying after visible content would merge two attempts"
    );
    assert_eq!(errs, 1, "the mid-stream failure must be surfaced");
    assert_eq!(oks, 1, "the first attempt's content remains visible");
}

struct EofThenSuccessModel {
    call_count: Arc<AtomicU32>,
    info: ModelInfo,
}

#[async_trait]
impl ChatModel for EofThenSuccessModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        let n = self.call_count.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            Box::pin(futures::stream::empty())
        } else {
            Box::pin(futures::stream::iter(vec![Ok(AgentEvent::End {
                finish_reason: agent_types::FinishReason::Stop,
                usage: None,
                metadata: serde_json::Value::Null,
            })]))
        }
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

#[tokio::test]
async fn stream_retries_eof_before_any_content_or_terminal_event() {
    let call_count = Arc::new(AtomicU32::new(0));
    let retry = RetryChatModel::new(
        Box::new(EofThenSuccessModel {
            call_count: Arc::clone(&call_count),
            info: make_model_info("eof-retry"),
        }),
        RetryPolicy {
            max_retries: 1,
            initial_delay: Duration::from_millis(1),
            ..RetryPolicy::default()
        },
    );

    let events = retry
        .chat_stream(make_request_with_assistant_history("eof-retry"))
        .collect::<Vec<_>>()
        .await;

    assert_eq!(call_count.load(Ordering::SeqCst), 2);
    assert!(events
        .iter()
        .any(|event| matches!(event, Ok(AgentEvent::End { .. }))));
    assert!(events.iter().all(Result::is_ok));
}

struct ContentThenEofModel {
    call_count: Arc<AtomicU32>,
    info: ModelInfo,
}

#[async_trait]
impl ChatModel for ContentThenEofModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        unreachable!("stream-only test double")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(futures::stream::iter(vec![Ok(AgentEvent::TextDelta {
            delta: "partial".into(),
            metadata: serde_json::Value::Null,
        })]))
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

#[tokio::test]
async fn stream_does_not_retry_eof_after_content() {
    let call_count = Arc::new(AtomicU32::new(0));
    let retry = RetryChatModel::new(
        Box::new(ContentThenEofModel {
            call_count: Arc::clone(&call_count),
            info: make_model_info("content-eof"),
        }),
        RetryPolicy {
            max_retries: 3,
            initial_delay: Duration::from_millis(1),
            ..RetryPolicy::default()
        },
    );

    let events = retry
        .chat_stream(make_request_with_assistant_history("content-eof"))
        .collect::<Vec<_>>()
        .await;

    assert_eq!(call_count.load(Ordering::SeqCst), 1);
    assert_eq!(events.iter().filter(|event| event.is_err()).count(), 1);
}
