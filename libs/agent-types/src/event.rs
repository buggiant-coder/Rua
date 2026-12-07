use serde::{Deserialize, Serialize};

use crate::finish::FinishReason;
use crate::tool::{ToolCall, ToolResult};
use crate::usage::TokenUsage;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AgentEvent {
    Start {
        run_id: String,

        #[serde(default)]
        model: Option<String>,

        #[serde(default)]
        metadata: serde_json::Value,
    },

    /// Internal phase boundary: response headers have been received and the
    /// model stream is established, but no content event has been produced
    /// yet.
    ///
    /// This is neither a rename nor a replacement for [`AgentEvent::Start`].
    /// `Start` opens the response/turn stream for Console; `ModelStarted`
    /// marks the point after which the model itself is expected to emit
    /// events. It is internal and must never be mapped to a public SSE/WebUI
    /// event.
    ModelStarted,

    TextDelta {
        delta: String,

        #[serde(default, skip_serializing_if = "is_null_value")]
        metadata: serde_json::Value,
    },

    ThinkingDelta {
        delta: String,

        #[serde(default)]
        signature: Option<String>,

        #[serde(default, skip_serializing_if = "is_null_value")]
        metadata: serde_json::Value,
    },

    ModelCallReset {
        model_call_id: String,
    },

    ToolCallDelta {
        id: String,

        #[serde(default)]
        index: usize,

        #[serde(default)]
        name: Option<String>,

        arguments_delta: String,

        #[serde(default, skip_serializing_if = "is_null_value")]
        metadata: serde_json::Value,
    },

    ToolCall {
        call: ToolCall,
    },

    ToolResult {
        result: ToolResult,
    },

    ToolResultDelta {
        id: String,

        #[serde(default)]
        name: Option<String>,

        output_delta: String,

        #[serde(default, skip_serializing_if = "is_null_value")]
        metadata: serde_json::Value,
    },

    ToolApprovalPending {
        call_id: String,

        tool_name: String,

        #[serde(default)]
        request_id: Option<String>,

        #[serde(default, skip_serializing_if = "is_null_value")]
        metadata: serde_json::Value,
    },

    ContextCompaction {
        status: String,
        #[serde(default)]
        mode: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },

    Usage {
        usage: TokenUsage,
    },

    Error {
        #[serde(default)]
        code: Option<String>,

        message: String,

        #[serde(default)]
        retryable: bool,

        #[serde(default, skip_serializing_if = "is_null_value")]
        metadata: serde_json::Value,
    },

    End {
        finish_reason: FinishReason,

        #[serde(default)]
        usage: Option<TokenUsage>,

        #[serde(default, skip_serializing_if = "is_null_value")]
        metadata: serde_json::Value,
    },

    IterationStart {
        iteration: u32,
    },

    IterationEnd {
        iteration: u32,

        has_tool_calls: bool,
    },
}

pub type ChatStreamEvent = AgentEvent;

impl AgentEvent {
    pub fn is_terminal(&self) -> bool {
        matches!(self, AgentEvent::End { .. } | AgentEvent::Error { .. })
    }

    pub fn is_start(&self) -> bool {
        matches!(self, AgentEvent::Start { .. })
    }

    /// Internal model phase boundary, distinct from [`Self::is_start`].
    pub fn is_model_started(&self) -> bool {
        matches!(self, AgentEvent::ModelStarted)
    }

    pub fn is_content(&self) -> bool {
        matches!(
            self,
            AgentEvent::TextDelta { .. }
                | AgentEvent::ThinkingDelta { .. }
                | AgentEvent::ToolCallDelta { .. }
                | AgentEvent::ToolCall { .. }
                | AgentEvent::ToolResultDelta { .. }
                | AgentEvent::ToolResult { .. }
        )
    }
}

/// Stable, wire-facing error codes for model-call and run deadline failures.
///
/// These identifiers are part of the observable event contract: Console and
/// external channels branch on them, so they must never be derived from a
/// human-readable message or re-computed from a different error taxonomy.
pub mod error_code {
    pub const MODEL_CONNECT_TIMEOUT: &str = "model_connect_timeout";
    pub const MODEL_FIRST_RESPONSE_TIMEOUT: &str = "model_first_response_timeout";
    pub const MODEL_STREAM_IDLE: &str = "model_stream_idle";
    pub const MODEL_REQUEST_TIMEOUT: &str = "model_request_timeout";
    pub const MODEL_RETRY_BUDGET_EXCEEDED: &str = "model_retry_budget_exceeded";
    pub const MODEL_ACQUIRE_TIMEOUT: &str = "model_acquire_timeout";
    pub const MODEL_PROBE_TIMEOUT: &str = "model_probe_timeout";
    pub const PROVIDER_HTTP_TIMEOUT: &str = "provider_http_timeout";
    pub const AGENT_RUN_TIMEOUT: &str = "agent_run_timeout";

    // Provider- and model-level failure families. These describe the *kind* of
    // failure, never the presence or absence of a model id: a rate limit or an
    // auth failure can happen either before a model is selected or during a
    // specific model call.
    pub const PROVIDER_AUTH: &str = "provider_auth";
    pub const PROVIDER_RATE_LIMIT: &str = "provider_rate_limit";
    pub const PROVIDER_SERVER_ERROR: &str = "provider_server_error";
    pub const PROVIDER_CONNECTION: &str = "provider_connection";
    pub const PROVIDER_INVALID_RESPONSE: &str = "provider_invalid_response";
    pub const MODEL_NOT_FOUND: &str = "model_not_found";
    pub const PROVIDER_UNKNOWN: &str = "provider_unknown";
    pub const CONFIG_ERROR: &str = "config_error";
    pub const CANCELLED: &str = "cancelled";
}

/// Structured metadata carried by `AgentEvent::Error` for model-call failures.
///
/// `limit` and `elapsed` are whole milliseconds. Unknown fields are preserved
/// so a newer producer can add metadata without breaking older consumers.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelCallErrorMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,

    /// Human-facing provider label, presentation data only. Never used to
    /// compare, route, or identify a call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_kind: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,

    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl ModelCallErrorMetadata {
    pub fn is_empty(&self) -> bool {
        self.provider_id.is_none()
            && self.model_id.is_none()
            && self.display_name.is_none()
            && self.deadline_kind.is_none()
            && self.limit.is_none()
            && self.elapsed.is_none()
            && self.attempt.is_none()
            && self.extra.is_empty()
    }

    /// Serialize to `serde_json::Value::Null` when nothing is populated so
    /// `AgentEvent::Error` keeps its previous wire shape for unrelated errors.
    pub fn into_value(self) -> serde_json::Value {
        if self.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
        }
    }
}

fn is_null_value(v: &serde_json::Value) -> bool {
    v.is_null()
}

#[derive(Debug, Clone)]
pub struct ToolCallDeltaAccumulator {
    pub id: String,

    pub name: Option<String>,

    pub arguments_buffer: String,
}

impl ToolCallDeltaAccumulator {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
            arguments_buffer: String::new(),
        }
    }

    pub fn push(&mut self, name: Option<&str>, arguments_delta: &str) {
        if let Some(n) = name {
            if self.name.is_none() {
                self.name = Some(n.to_string());
            }
        }
        self.arguments_buffer.push_str(arguments_delta);
    }

    pub fn finalize(self) -> ToolCall {
        let arguments = serde_json::from_str(&self.arguments_buffer)
            .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
        let raw = if arguments.is_null() || !self.arguments_buffer.is_empty() {
            Some(self.arguments_buffer)
        } else {
            None
        };
        ToolCall {
            id: self.id,
            name: self.name.unwrap_or_default(),
            arguments,
            raw_arguments: raw,
            provider_call_id: None,
            metadata: serde_json::Map::new(),
        }
    }
}
