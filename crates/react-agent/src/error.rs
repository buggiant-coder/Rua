use agent_types::event::error_code;
use llm_multiplex::LlmError;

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
    /// Model errors delegate to [`LlmError::code`], the single source of the
    /// model-call error taxonomy; model-reported errors keep whatever code the
    /// provider assigned.
    pub fn code(&self) -> Option<&str> {
        match self {
            AgentError::Model(error) => Some(error.code()),
            AgentError::Timeout { .. } => Some(error_code::AGENT_RUN_TIMEOUT),
            AgentError::ModelEvent(event) => event.code.as_deref(),
            _ => None,
        }
    }

    /// Structured metadata for the matching `code`.
    pub fn metadata(&self) -> serde_json::Value {
        match self {
            AgentError::Model(error) => error.details_json(),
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

