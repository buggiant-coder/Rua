use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use futures::Stream;
use tokio::time::{Instant, Sleep};
use tracing::{debug, warn};

use agent_types::{AgentEvent, ChatRequest, ChatResponse};
use llm_multiplex::rate_limiter::LlmRateLimiter;
use llm_multiplex::{
    CallIdentity, ChatModel, DeadlineExceeded, DeadlineKind, EventStream, LlmError, ModelInfo,
};

/// How much of the model response the caller has already observed.
///
/// Provider-level retries are only safe while no output has been forwarded.
/// Once any content event reaches the caller, a retry would duplicate output;
/// recovery becomes the ReAct layer's responsibility instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamProgress {
    NoOutput,
    PartialOutput,
}

/// The explicit decision produced by the retry classifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryAction {
    Retry,
    Surface,
}

fn jitter_nanos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64
}

pub fn add_jitter(delay: Duration) -> Duration {
    let jitter_frac = (jitter_nanos() % 250) as f64 / 1000.0;
    let jitter = Duration::from_millis((delay.as_millis() as f64 * jitter_frac) as u64);
    delay + jitter
}

#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_retries: u32,

    pub initial_delay: Duration,

    pub max_delay: Duration,

    pub backoff_factor: f64,

    /// Per-Agent retry budget. It spans every provider attempt, retry backoff,
    /// and rate-limit acquire wait; `None` means unlimited.
    pub max_total_time: Option<Duration>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
            backoff_factor: 2.0,
            max_total_time: None,
        }
    }
}

impl RetryPolicy {
    pub fn delay_for_attempt(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        if let Some(ra) = retry_after {
            return add_jitter(ra.min(self.max_delay));
        }
        let delay =
            self.initial_delay.as_millis() as f64 * self.backoff_factor.powi(attempt as i32);
        let delay = Duration::from_millis(delay as u64);
        add_jitter(delay.min(self.max_delay))
    }
}

pub struct RetryChatModel {
    inner: Arc<dyn ChatModel>,
    policy: RetryPolicy,
}

impl RetryChatModel {
    pub fn new(inner: Box<dyn ChatModel>, policy: RetryPolicy) -> Self {
        Self {
            inner: Arc::from(inner),
            policy,
        }
    }

    pub fn with_defaults(inner: Box<dyn ChatModel>) -> Self {
        Self::new(inner, RetryPolicy::default())
    }

    fn retry_budget_error(&self, limit: Duration, elapsed: Duration, attempt: u32) -> LlmError {
        LlmError::Deadline(DeadlineExceeded {
            identity: CallIdentity {
                provider_id: String::new(),
                model_id: Some(self.inner.model_info().id.clone()),
                display_name: None,
            },
            kind: DeadlineKind::RetryBudget,
            limit,
            elapsed,
            attempt: Some(attempt),
            request_id: None,
        })
    }
}

/// Whether the error is transient for one provider attempt.
///
/// Typed deadlines are only retryable for the per-attempt transport phases
/// (connect, first response, stream idle). Request/retry-budget/acquire/probe
/// deadlines are owned limits and must never be retried by the provider layer.
pub fn is_stream_retryable(err: &LlmError) -> bool {
    match err {
        LlmError::RateLimit { .. }
        | LlmError::Server { .. }
        | LlmError::Connection { .. }
        | LlmError::ProviderTimeout { .. } => true,
        LlmError::Deadline(deadline) => matches!(
            deadline.kind,
            DeadlineKind::Connect | DeadlineKind::FirstResponse | DeadlineKind::StreamIdle
        ),
        LlmError::Auth { .. }
        | LlmError::InvalidResponse { .. }
        | LlmError::ModelNotFound { .. }
        | LlmError::Cancelled
        | LlmError::Config { .. }
        | LlmError::Unknown { .. } => false,
    }
}

/// Classify one failed attempt against the observed stream progress.
///
/// `PartialOutput` always surfaces the failure: the provider retry wrapper must
/// never restart a call whose output was already delivered to the caller.
pub fn retry_action(error: &LlmError, progress: StreamProgress) -> RetryAction {
    match progress {
        StreamProgress::PartialOutput => RetryAction::Surface,
        StreamProgress::NoOutput if is_stream_retryable(error) => RetryAction::Retry,
        StreamProgress::NoOutput => RetryAction::Surface,
    }
}

fn extract_retry_after(err: &LlmError) -> Option<Duration> {
    match err {
        LlmError::RateLimit { retry_after, .. } => *retry_after,
        _ => None,
    }
}

fn retry_after_exceeds_max_pause(err: &LlmError) -> bool {
    extract_retry_after(err).is_some_and(|d| d.as_secs_f64() > LlmRateLimiter::MAX_PAUSE_SECONDS)
}

fn retry_budget_remaining(budget: Option<Duration>, elapsed: Duration) -> bool {
    budget.is_none_or(|limit| elapsed < limit)
}

pub fn is_content_event(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::TextDelta { .. }
            | AgentEvent::ThinkingDelta { .. }
            | AgentEvent::ToolCallDelta { .. }
            | AgentEvent::ToolCall { .. }
            | AgentEvent::ToolResultDelta { .. }
    )
}

pub enum RetryStreamState {
    Streaming {
        stream: EventStream,
        inner: Arc<dyn ChatModel>,
        request: Box<ChatRequest>,
        policy: RetryPolicy,
        attempt: u32,
    },
    Sleeping {
        sleep: Pin<Box<dyn Future<Output = ()> + Send>>,
        last_error: Box<Result<AgentEvent, LlmError>>,
        inner: Arc<dyn ChatModel>,
        request: Box<ChatRequest>,
        policy: RetryPolicy,
        attempt: u32,
    },
    Done,
}

pub struct RetryStream {
    pub state: RetryStreamState,
    pub progress: StreamProgress,
    pub saw_start: bool,
    pub saw_model_started: bool,
    /// Set on the first poll. Creation and any delay before the consumer's
    /// first poll must not consume the per-Agent retry budget.
    pub started_at: Option<Instant>,
    pub idle_timeout: Duration,
    /// Lazily created on the first poll because `Sleep` starts counting at
    /// construction.
    pub deadline: Option<Pin<Box<Sleep>>>,
    pub budget: Option<Duration>,
}

impl Stream for RetryStream {
    type Item = Result<AgentEvent, LlmError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();

        if this.started_at.is_none() {
            this.started_at = Some(Instant::now());
            this.deadline = this.budget.map(|limit| Box::pin(tokio::time::sleep(limit)));
        }

        loop {
            if let Some(deadline) = &mut this.deadline {
                if deadline.as_mut().poll(cx).is_ready() {
                    let state = std::mem::replace(&mut this.state, RetryStreamState::Done);
                    return Poll::Ready(match state {
                        // Budget exhausted during backoff: surface the last
                        // concrete provider failure instead of a synthetic
                        // deadline.
                        RetryStreamState::Sleeping { last_error, .. } => Some(*last_error),
                        RetryStreamState::Streaming { inner, .. } => {
                            Some(Err(LlmError::Deadline(DeadlineExceeded {
                                identity: CallIdentity {
                                    provider_id: String::new(),
                                    model_id: Some(inner.model_info().id.clone()),
                                    display_name: None,
                                },
                                kind: DeadlineKind::RetryBudget,
                                limit: this.budget.unwrap_or_default(),
                                elapsed: this
                                    .started_at
                                    .map(|started_at| started_at.elapsed())
                                    .unwrap_or_default(),
                                attempt: None,
                                request_id: None,
                            })))
                        }
                        RetryStreamState::Done => None,
                    });
                }
            }
            match &mut this.state {
                RetryStreamState::Streaming { stream, .. } => match stream.as_mut().poll_next(cx) {
                    Poll::Ready(Some(Ok(event))) => {
                        if matches!(
                            &event,
                            AgentEvent::Error {
                                retryable: true,
                                ..
                            }
                        ) && this.progress == StreamProgress::NoOutput
                        {
                            let old = std::mem::replace(&mut this.state, RetryStreamState::Done);
                            if let RetryStreamState::Streaming {
                                inner,
                                request,
                                policy,
                                attempt,
                                ..
                            } = old
                            {
                                if attempt < policy.max_retries
                                    && retry_budget_remaining(
                                        policy.max_total_time,
                                        this.started_at
                                            .map(|started_at| started_at.elapsed())
                                            .unwrap_or_default(),
                                    )
                                {
                                    let delay = policy.delay_for_attempt(attempt, None);
                                    warn!(
                                        attempt,
                                        max_retries = policy.max_retries,
                                        delay_ms = delay.as_millis(),
                                        "stream reported a retryable terminal error, retrying model call"
                                    );
                                    this.state = RetryStreamState::Sleeping {
                                        sleep: Box::pin(tokio::time::sleep(delay)),
                                        last_error: Box::new(Ok(event)),
                                        inner,
                                        request,
                                        policy,
                                        attempt,
                                    };
                                    this.progress = StreamProgress::NoOutput;
                                    continue;
                                }
                            }
                        }
                        if event.is_start() {
                            if this.saw_start {
                                continue;
                            }
                            this.saw_start = true;
                        }
                        if event.is_model_started() {
                            if this.saw_model_started {
                                continue;
                            }
                            this.saw_model_started = true;
                        }
                        if event.is_content() {
                            this.progress = StreamProgress::PartialOutput;
                        }
                        if event.is_terminal() {
                            this.state = RetryStreamState::Done;
                        }
                        return Poll::Ready(Some(Ok(event)));
                    }
                    Poll::Ready(Some(Err(e))) => {
                        let old = std::mem::replace(&mut this.state, RetryStreamState::Done);
                        if let RetryStreamState::Streaming {
                            inner,
                            request,
                            policy,
                            attempt,
                            ..
                        } = old
                        {
                            if retry_action(&e, this.progress) == RetryAction::Retry
                                && !retry_after_exceeds_max_pause(&e)
                                && attempt < policy.max_retries
                                && retry_budget_remaining(
                                    policy.max_total_time,
                                    this.started_at
                                        .map(|started_at| started_at.elapsed())
                                        .unwrap_or_default(),
                                )
                            {
                                let retry_after = extract_retry_after(&e);
                                let delay = policy.delay_for_attempt(attempt, retry_after);
                                warn!(
                                    attempt,
                                    max_retries = policy.max_retries,
                                    delay_ms = delay.as_millis(),
                                    error = %e,
                                    "stream failed, retrying from scratch"
                                );
                                this.state = RetryStreamState::Sleeping {
                                    sleep: Box::pin(tokio::time::sleep(delay)),
                                    last_error: Box::new(Err(e)),
                                    inner,
                                    request,
                                    policy,
                                    attempt,
                                };
                                this.progress = StreamProgress::NoOutput;
                                continue;
                            }
                        }
                        return Poll::Ready(Some(Err(e)));
                    }
                    Poll::Ready(None) => {
                        let old = std::mem::replace(&mut this.state, RetryStreamState::Done);
                        if let RetryStreamState::Streaming {
                            inner,
                            request,
                            policy,
                            attempt,
                            ..
                        } = old
                        {
                            let error = LlmError::Connection {
                                // This wrapper only knows the model; the
                                // provider id is filled by the adapter that
                                // produced the call.
                                identity: CallIdentity {
                                    provider_id: String::new(),
                                    model_id: Some(inner.model_info().id.clone()),
                                    display_name: None,
                                },
                                message: "stream closed before terminal End/Error event"
                                    .to_string(),
                            };
                            if this.progress == StreamProgress::NoOutput
                                && attempt < policy.max_retries
                                && retry_budget_remaining(
                                    policy.max_total_time,
                                    this.started_at
                                        .map(|started_at| started_at.elapsed())
                                        .unwrap_or_default(),
                                )
                            {
                                let delay = policy.delay_for_attempt(attempt, None);
                                warn!(
                                    attempt,
                                    max_retries = policy.max_retries,
                                    delay_ms = delay.as_millis(),
                                    error = %error,
                                    "stream closed before terminal event, retrying from scratch"
                                );
                                this.state = RetryStreamState::Sleeping {
                                    sleep: Box::pin(tokio::time::sleep(delay)),
                                    last_error: Box::new(Err(error)),
                                    inner,
                                    request,
                                    policy,
                                    attempt,
                                };
                                this.progress = StreamProgress::NoOutput;
                                continue;
                            }
                            return Poll::Ready(Some(Err(error)));
                        }
                        return Poll::Ready(None);
                    }
                    Poll::Pending => return Poll::Pending,
                },
                RetryStreamState::Sleeping { sleep, .. } => match sleep.as_mut().poll(cx) {
                    Poll::Ready(()) => {
                        let old = std::mem::replace(&mut this.state, RetryStreamState::Done);
                        if let RetryStreamState::Sleeping {
                            inner,
                            request,
                            policy,
                            attempt,
                            ..
                        } = old
                        {
                            let retry_stream = inner.chat_stream_with_idle_timeout(
                                (*request).clone(),
                                this.idle_timeout,
                            );
                            this.state = RetryStreamState::Streaming {
                                stream: retry_stream,
                                inner,
                                request,
                                policy,
                                attempt: attempt + 1,
                            };
                            this.progress = StreamProgress::NoOutput;
                            continue;
                        }
                    }
                    Poll::Pending => return Poll::Pending,
                },
                RetryStreamState::Done => return Poll::Ready(None),
            }
        }
    }
}

#[async_trait]
impl ChatModel for RetryChatModel {
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, LlmError> {
        let budget = self.policy.max_total_time;
        let started_at = std::time::Instant::now();
        let mut last_error = None;

        for attempt in 0..=self.policy.max_retries {
            if attempt > 0 {
                if !retry_budget_remaining(budget, started_at.elapsed()) {
                    debug!(
                        attempt,
                        elapsed_ms = started_at.elapsed().as_millis(),
                        "retry budget exhausted during backoff"
                    );
                    break;
                }

                let retry_after = last_error.as_ref().and_then(|e: &LlmError| {
                    if let LlmError::RateLimit { retry_after, .. } = e {
                        *retry_after
                    } else {
                        None
                    }
                });

                let delay = self.policy.delay_for_attempt(attempt - 1, retry_after);
                // Bound the backoff so it cannot outlive the per-Agent budget.
                let sleep_for = budget.map_or(delay, |limit| {
                    delay.min(limit.saturating_sub(started_at.elapsed()))
                });
                debug!(
                    attempt,
                    delay_ms = sleep_for.as_millis(),
                    "retrying non-stream request"
                );
                tokio::time::sleep(sleep_for).await;
                if !retry_budget_remaining(budget, started_at.elapsed()) {
                    debug!(
                        attempt,
                        elapsed_ms = started_at.elapsed().as_millis(),
                        "retry budget exhausted during backoff"
                    );
                    break;
                }
            }

            let result = match budget {
                Some(limit) => {
                    let remaining = limit.saturating_sub(started_at.elapsed());
                    match tokio::time::timeout(remaining, self.inner.chat(request.clone())).await {
                        Ok(result) => result,
                        Err(_) => {
                            return Err(self.retry_budget_error(
                                limit,
                                started_at.elapsed(),
                                attempt,
                            ));
                        }
                    }
                }
                None => self.inner.chat(request.clone()).await,
            };

            match result {
                Ok(response) => return Ok(response),
                Err(e) => {
                    if retry_action(&e, StreamProgress::NoOutput) != RetryAction::Retry {
                        return Err(e);
                    }

                    if retry_after_exceeds_max_pause(&e) {
                        warn!(error = %e, "retry-after exceeds cap, not retrying");
                        return Err(e);
                    }
                    warn!(attempt, error = %e, "request failed, will retry");
                    last_error = Some(e);
                }
            }
        }

        Err(last_error.unwrap_or_else(|| LlmError::Unknown {
            identity: CallIdentity {
                provider_id: "retry".into(),
                model_id: None,
                display_name: None,
            },
            message: "retry exhausted without error".into(),
        }))
    }

    fn chat_stream(&self, request: ChatRequest) -> EventStream {
        self.chat_stream_with_idle_timeout(request, Duration::ZERO)
    }

    fn chat_stream_with_idle_timeout(
        &self,
        request: ChatRequest,
        idle_timeout: Duration,
    ) -> EventStream {
        let stream = self
            .inner
            .chat_stream_with_idle_timeout(request.clone(), idle_timeout);
        Box::pin(RetryStream {
            state: RetryStreamState::Streaming {
                stream,
                inner: self.inner.clone(),
                request: Box::new(request),
                policy: self.policy.clone(),
                attempt: 0,
            },
            progress: StreamProgress::NoOutput,
            saw_start: false,
            saw_model_started: false,
            started_at: None,
            idle_timeout,
            deadline: None,
            budget: self.policy.max_total_time,
        })
    }

    fn model_info(&self) -> &ModelInfo {
        self.inner.model_info()
    }
}
