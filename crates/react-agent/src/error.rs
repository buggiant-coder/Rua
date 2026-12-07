use agent_types::event::{error_code, ModelCallErrorMetadata};
use llm_multiplex::{DeadlineKind, LlmError};

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("model error: {0}")]
    Model(#[from] LlmError),

    /// A terminal error event reported by the model stream itself.
    ///
    /// Carries `code`/`metadata` verbatim so the provider's structured error
    /// context survives the model-stream -> agent-event hop. Boxed so
    /// `AgentError` stays small enough to return by value.
    #[error("{0}")]
    ModelEvent(Box<ModelEventError>),

    #[error("tool error for `{tool}`: {message}")]
    Tool { tool: String, message: String },

    #[error("fatal tool error for `{tool}`: {message}")]
    ToolFatal { tool: String, message: String },

    #[error("tool not found: {name}")]
    ToolNotFound { name: String },

    #[error("invalid tool arguments for `{tool}`: {message}")]
    InvalidToolArgs { tool: String, message: String },

    #[error("tool `{tool}` denied: {reason}")]
    ToolDenied { tool: String, reason: String },

    #[error("tool `{tool}` requires approval: {prompt}")]
    ApprovalRequired { tool: String, prompt: String },

    #[error("max iterations ({max}) exceeded")]
    MaxIterations { max: u32 },

    #[error("agent execution cancelled")]
    Cancelled,

    #[error("agent execution timed out after {timeout_secs}s")]
    Timeout { timeout_secs: u64 },

    #[error("context overflow: {message}")]
    ContextOverflow { message: String },

    #[error("config error: {0}")]
    Config(String),

    #[error("internal error: {0}")]
    Internal(String),
}

/// Structured payload of an `AgentEvent::Error` reported by a model stream.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ModelEventError {
    pub code: Option<String>,
    pub message: String,
    pub retryable: bool,
    pub metadata: serde_json::Value,
}

impl AgentError {
    pub fn is_retryable(&self) -> bool {
        match self {
            AgentError::Model(e) => e.is_retryable(),
            AgentError::ModelEvent(event) => event.retryable,
            AgentError::ContextOverflow { .. } => true,
            _ => false,
        }
    }

    /// Stable wire-facing error code, if this error has one.
    ///
    /// Deadline kinds map to fixed identifiers from `agent_types::event::error_code`;
    /// model-reported errors keep whatever code the provider assigned.
    pub fn code(&self) -> Option<&str> {
        match self {
            AgentError::Model(LlmError::Deadline(deadline)) => Some(deadline_code(deadline.kind)),
            AgentError::Model(LlmError::ProviderTimeout { .. }) => {
                Some(error_code::PROVIDER_HTTP_TIMEOUT)
            }
            AgentError::Timeout { .. } => Some(error_code::AGENT_RUN_TIMEOUT),
            AgentError::ModelEvent(event) => event.code.as_deref(),
            _ => None,
        }
    }

    /// Structured metadata for the matching `code`.
    pub fn metadata(&self) -> serde_json::Value {
        match self {
            AgentError::Model(LlmError::Deadline(deadline)) => ModelCallErrorMetadata {
                provider_id: non_empty(&deadline.identity.provider_id),
                model_id: model_id_metadata(deadline.identity.model_id.as_deref()),
                deadline_kind: Some(deadline.kind.as_str().to_string()),
                limit: Some(duration_millis(deadline.limit)),
                elapsed: Some(duration_millis(deadline.elapsed)),
                attempt: deadline.attempt,
                ..Default::default()
            }
            .into_value(),
            AgentError::Model(LlmError::ProviderTimeout { identity, .. }) => {
                ModelCallErrorMetadata {
                    provider_id: non_empty(&identity.provider_id),
                    model_id: model_id_metadata(identity.model_id.as_deref()),
                    ..Default::default()
                }
                .into_value()
            }
            AgentError::ModelEvent(event) => event.metadata.clone(),
            _ => serde_json::Value::Null,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        match self {
            AgentError::Cancelled => true,
            AgentError::Model(llm_err) => matches!(llm_err, LlmError::Cancelled),
            _ => false,
        }
    }

    pub fn is_fatal_tool_error(&self) -> bool {
        matches!(self, AgentError::ToolFatal { .. })
    }
}

fn deadline_code(kind: DeadlineKind) -> &'static str {
    match kind {
        DeadlineKind::Connect => error_code::MODEL_CONNECT_TIMEOUT,
        DeadlineKind::FirstResponse => error_code::MODEL_FIRST_RESPONSE_TIMEOUT,
        DeadlineKind::StreamIdle => error_code::MODEL_STREAM_IDLE,
        DeadlineKind::Request => error_code::MODEL_REQUEST_TIMEOUT,
        DeadlineKind::RetryBudget => error_code::MODEL_RETRY_BUDGET_EXCEEDED,
        DeadlineKind::Acquire => error_code::MODEL_ACQUIRE_TIMEOUT,
        DeadlineKind::Probe => error_code::MODEL_PROBE_TIMEOUT,
    }
}

/// Metadata keeps the pre-`CallIdentity` shape: a missing or empty model id
/// serialises as `None` rather than an empty string.
fn model_id_metadata(model_id: Option<&str>) -> Option<String> {
    model_id.and_then(non_empty)
}

fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn duration_millis(duration: std::time::Duration) -> u64 {
    duration.as_millis().min(u128::from(u64::MAX)) as u64
}
