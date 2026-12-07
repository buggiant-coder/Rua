use std::fmt;
use std::time::Duration;

use agent_types::event::{error_code, ModelCallErrorMetadata};

/// Which phase of a model call exhausted its deadline.
///
/// The phase names the limit that actually fired; it must never be inferred
/// from a configuration value. See ADR-0064.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadlineKind {
    Connect,
    FirstResponse,
    StreamIdle,
    Request,
    RetryBudget,
    Acquire,
    Probe,
}

impl DeadlineKind {
    /// Stable, log/event-facing identifier. This is the wire vocabulary used
    /// by the upward event mapping; keep it separate from `Debug` output.
    pub fn as_str(self) -> &'static str {
        match self {
            DeadlineKind::Connect => "connect",
            DeadlineKind::FirstResponse => "first_response",
            DeadlineKind::StreamIdle => "stream_idle",
            DeadlineKind::Request => "request",
            DeadlineKind::RetryBudget => "retry_budget",
            DeadlineKind::Acquire => "acquire",
            DeadlineKind::Probe => "probe",
        }
    }
}

impl fmt::Display for DeadlineKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Identity of a model call, or of a provider-level operation when no model is
/// involved.
///
/// `model_id: None` marks a provider-level operation — model discovery,
/// connection checks, or a failure during connection establishment — where the
/// call never reached a model and no model id may be fabricated.
///
/// `display_name` is the human-facing provider label (from
/// [`ProviderInfo::name`](crate::ProviderInfo)); it never participates in
/// comparison or routing. See ADR-0064 and `CONTEXT.md`
/// ("Model call error identity").
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CallIdentity {
    pub provider_id: String,
    pub model_id: Option<String>,
    pub display_name: Option<String>,
}

impl CallIdentity {
    pub fn new(
        provider_id: impl Into<String>,
        model_id: Option<String>,
        display_name: Option<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            model_id,
            display_name,
        }
    }
}

impl CallIdentity {
    /// Human-facing provider label. Falls back to the stable id when the
    /// producer did not know a display name.
    pub fn provider_label(&self) -> &str {
        self.display_name
            .as_deref()
            .unwrap_or(self.provider_id.as_str())
    }
}

impl fmt::Display for CallIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = self.provider_label();
        match &self.model_id {
            Some(model_id) if label.is_empty() => f.write_str(model_id),
            Some(model_id) => write!(f, "{}/{}", label, model_id),
            None => f.write_str(label),
        }
    }
}

/// An explicitly owned model-call limit was reached.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeadlineExceeded {
    pub identity: CallIdentity,
    pub kind: DeadlineKind,
    pub limit: Duration,
    pub elapsed: Duration,
    pub attempt: Option<u32>,
    pub request_id: Option<String>,
}

impl fmt::Display for DeadlineExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "model {} deadline exceeded for {} after {:?} (limit {:?})",
            self.kind, self.identity, self.elapsed, self.limit
        )
    }
}

#[derive(thiserror::Error, Debug)]
pub enum LlmError {
    #[error("auth failed for provider {identity}{status_suffix}: {message}", status_suffix = status.map(|value| format!(" (HTTP {value})")).unwrap_or_default())]
    Auth {
        identity: CallIdentity,
        status: Option<u16>,
        message: String,
    },

    #[error("rate limited by provider {identity}")]
    RateLimit {
        identity: CallIdentity,
        retry_after: Option<Duration>,
        message: String,
        /// HTTP status the provider actually returned, when one was observed
        /// (429 or 529). Locally synthesized rate limits have no status.
        status: Option<u16>,
    },

    #[error("provider server error for {identity}{status_suffix}: {message}", status_suffix = status.map(|value| format!(" (HTTP {value})")).unwrap_or_default())]
    Server {
        identity: CallIdentity,
        status: Option<u16>,
        message: String,
    },

    #[error("model call deadline exceeded: {0}")]
    Deadline(DeadlineExceeded),

    /// The remote provider reported that it timed out (for example HTTP 408).
    /// This is an observation, never a synthesized local limit.
    #[error("provider timeout for {identity}: {message}")]
    ProviderTimeout {
        identity: CallIdentity,
        message: String,
    },

    #[error("connection error for {identity}: {message}")]
    Connection {
        identity: CallIdentity,
        message: String,
    },

    #[error("invalid provider response from {identity}: {message}")]
    InvalidResponse {
        identity: CallIdentity,
        message: String,
    },

    #[error("model not found for provider {identity}")]
    ModelNotFound { identity: CallIdentity },

    #[error("request cancelled")]
    Cancelled,

    #[error("configuration error: {message}")]
    Config { message: String },

    #[error("unknown provider error from {identity}: {message}")]
    Unknown {
        identity: CallIdentity,
        message: String,
    },
}

impl LlmError {
    pub fn is_retryable(&self) -> bool {
        match self {
            LlmError::RateLimit { .. }
            | LlmError::Server { .. }
            | LlmError::Connection { .. }
            | LlmError::ProviderTimeout { .. } => true,
            // Connection-establishment, header-wait and body phases can be
            // retried. Budget/queue/probe exhaustion is a terminal decision.
            LlmError::Deadline(deadline) => !matches!(
                deadline.kind,
                DeadlineKind::RetryBudget | DeadlineKind::Acquire | DeadlineKind::Probe
            ),
            _ => false,
        }
    }

    /// Call identity carried by this error, when the error is about a specific
    /// call. Provider-level operations that never reached a model still carry
    /// an identity, with `model_id: None`.
    pub fn identity(&self) -> Option<&CallIdentity> {
        match self {
            LlmError::Deadline(deadline) => Some(&deadline.identity),
            LlmError::Auth { identity, .. }
            | LlmError::RateLimit { identity, .. }
            | LlmError::Server { identity, .. }
            | LlmError::ProviderTimeout { identity, .. }
            | LlmError::Connection { identity, .. }
            | LlmError::InvalidResponse { identity, .. }
            | LlmError::ModelNotFound { identity }
            | LlmError::Unknown { identity, .. } => Some(identity),
            LlmError::Cancelled | LlmError::Config { .. } => None,
        }
    }

    /// Stable provider id, when the error is attributed to one.
    pub fn provider_id(&self) -> Option<&str> {
        self.identity()
            .map(|identity| identity.provider_id.as_str())
    }

    /// Concrete model id, or `None` for provider-level operations.
    pub fn model_id(&self) -> Option<&str> {
        self.identity()
            .and_then(|identity| identity.model_id.as_deref())
    }

    /// Human-facing provider label, when the producer knew one.
    pub fn display_name(&self) -> Option<&str> {
        self.identity()
            .and_then(|identity| identity.display_name.as_deref())
    }

    /// Stable, wire-facing error code for this failure family.
    ///
    /// This is the single source of truth for model-call error codes; callers
    /// (including `react-agent`) must not re-derive them from the variant or
    /// from the human-readable message.
    pub fn code(&self) -> &'static str {
        match self {
            LlmError::Deadline(deadline) => deadline_code(deadline.kind),
            LlmError::ProviderTimeout { .. } => error_code::PROVIDER_HTTP_TIMEOUT,
            LlmError::Auth { .. } => error_code::PROVIDER_AUTH,
            LlmError::RateLimit { .. } => error_code::PROVIDER_RATE_LIMIT,
            LlmError::Server { .. } => error_code::PROVIDER_SERVER_ERROR,
            LlmError::Connection { .. } => error_code::PROVIDER_CONNECTION,
            LlmError::InvalidResponse { .. } => error_code::PROVIDER_INVALID_RESPONSE,
            LlmError::ModelNotFound { .. } => error_code::MODEL_NOT_FOUND,
            LlmError::Unknown { .. } => error_code::PROVIDER_UNKNOWN,
            LlmError::Config { .. } => error_code::CONFIG_ERROR,
            LlmError::Cancelled => error_code::CANCELLED,
        }
    }

    /// Structured metadata for [`LlmError::code`].
    ///
    /// Identity fields are flat (`provider_id` / `model_id` / `display_name`);
    /// variant-specific values live in `extra` (`status` for auth/server,
    /// `retry_after_ms` for rate limits). Deadline metadata keeps the ADR-0064
    /// keys and units unchanged.
    pub fn metadata(&self) -> ModelCallErrorMetadata {
        let mut metadata = ModelCallErrorMetadata::default();
        if let Some(identity) = self.identity() {
            metadata.provider_id = non_empty(&identity.provider_id);
            metadata.model_id = identity.model_id.as_deref().and_then(non_empty);
            metadata.display_name = identity.display_name.as_deref().and_then(non_empty);
        }

        match self {
            LlmError::Deadline(deadline) => {
                metadata.deadline_kind = Some(deadline.kind.as_str().to_string());
                metadata.limit = Some(duration_millis(deadline.limit));
                metadata.elapsed = Some(duration_millis(deadline.elapsed));
                metadata.attempt = deadline.attempt;
            }
            LlmError::Auth { status, .. } | LlmError::Server { status, .. } => {
                if let Some(status) = status {
                    metadata
                        .extra
                        .insert("status".into(), serde_json::Value::from(*status));
                }
            }
            LlmError::RateLimit {
                retry_after,
                status,
                ..
            } => {
                if let Some(status) = status {
                    metadata
                        .extra
                        .insert("status".into(), serde_json::Value::from(*status));
                }
                if let Some(retry_after) = retry_after {
                    metadata.extra.insert(
                        "retry_after_ms".into(),
                        serde_json::Value::from(duration_millis(*retry_after)),
                    );
                }
            }
            // Identity-only variants keep typed identity fields and nothing else.
            LlmError::ProviderTimeout { .. }
            | LlmError::Connection { .. }
            | LlmError::InvalidResponse { .. }
            | LlmError::ModelNotFound { .. }
            | LlmError::Unknown { .. } => {}
            // Identity-less variants have no metadata; the event serialises `Null`.
            LlmError::Config { .. } | LlmError::Cancelled => {}
        }

        metadata
    }

    /// Convenience wrapper: `self.metadata().into_value()`.
    ///
    /// Never assemble metadata keys by hand at the call site; this keeps the
    /// event contract single-sourced on [`LlmError::metadata`].
    pub fn details_json(&self) -> serde_json::Value {
        self.metadata().into_value()
    }

    /// The only public constructor for [`LlmError::ModelNotFound`]. A
    /// model-not-found error always carries a concrete model id; provider-level
    /// 404s must use [`LlmError::Unknown`] instead.
    pub fn model_not_found(
        provider_id: impl Into<String>,
        model_id: impl Into<String>,
        display_name: Option<String>,
    ) -> Self {
        LlmError::ModelNotFound {
            identity: CallIdentity {
                provider_id: provider_id.into(),
                model_id: Some(model_id.into()),
                display_name,
            },
        }
    }

    pub fn parse_retry_after_header(value: &str) -> Option<Duration> {
        let seconds = value.trim().parse::<f64>().ok()?;
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        Some(Duration::from_secs_f64(seconds))
    }

    pub fn from_http_status(
        identity: &CallIdentity,
        status: u16,
        body: &str,
        retry_after_header: Option<&str>,
    ) -> Self {
        match status {
            401 | 403 => LlmError::Auth {
                identity: identity.clone(),
                status: Some(status),
                message: Self::safe_error_message(body),
            },
            // A model-bound call reports a missing model; a provider-level
            // 404 has no model to name and must not fabricate one.
            404 => match identity.model_id {
                Some(_) => LlmError::ModelNotFound {
                    identity: identity.clone(),
                },
                None => LlmError::Unknown {
                    identity: identity.clone(),
                    message: format!("HTTP 404: {}", Self::safe_error_message(body)),
                },
            },
            429 => {
                let retry_after = retry_after_header
                    .and_then(Self::parse_retry_after_header)
                    .or_else(|| {
                        serde_json::from_str::<serde_json::Value>(body)
                            .ok()
                            .and_then(|v| v.get("retry_after").and_then(|r| r.as_f64()))
                            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                            .map(Duration::from_secs_f64)
                    });
                LlmError::RateLimit {
                    identity: identity.clone(),
                    retry_after,
                    message: Self::safe_error_message(body),
                    status: Some(429),
                }
            }
            408 => LlmError::ProviderTimeout {
                // Status classification is a remote observation; the caller
                // decides whether a concrete model belongs to this identity.
                identity: identity.clone(),
                message: Self::safe_error_message(body),
            },
            529 => {
                let retry_after = retry_after_header.and_then(Self::parse_retry_after_header);
                LlmError::RateLimit {
                    identity: identity.clone(),
                    retry_after,
                    message: Self::safe_error_message(body),
                    status: Some(529),
                }
            }
            s if (500..600).contains(&s) => LlmError::Server {
                identity: identity.clone(),
                status: Some(status),
                message: Self::safe_error_message(body),
            },
            _ => LlmError::Unknown {
                identity: identity.clone(),
                message: format!("HTTP {status}: {}", Self::safe_error_message(body)),
            },
        }
    }

    fn safe_error_message(body: &str) -> String {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
            if let Some(msg) = v
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
            {
                return Self::redact_secret_fragments(msg);
            }
            if let Some(msg) = v.get("message").and_then(|m| m.as_str()) {
                let redacted = Self::redact_secret_fragments(msg);
                // Some providers (for example DashScope) put the machine-readable
                // reason in a top-level `code` and keep `message` free of it.
                // Carry the code through so context-overflow classification and
                // retry decisions can still see it.
                return match v.get("code").and_then(|code| code.as_str()) {
                    Some(code) if !code.is_empty() => format!("{code}: {redacted}"),
                    _ => redacted,
                };
            }
            if let Some(msg) = v.get("detail").and_then(|m| m.as_str()) {
                return Self::redact_secret_fragments(msg);
            }
            if let Some(code) = v.get("code").and_then(|code| code.as_str()) {
                if !code.is_empty() {
                    return Self::redact_secret_fragments(code);
                }
            }
        }

        let truncated: String = body.chars().take(200).collect();
        Self::redact_secret_fragments(&truncated)
    }

    fn redact_secret_fragments(message: &str) -> String {
        let mut redact_next_token = false;
        let mut redacted = Vec::new();

        for token in message.split_whitespace() {
            if redact_next_token && is_secret_payload_token(token) {
                redacted.push(Self::replace_trimmed_token(token, "***"));
                redact_next_token = false;
                continue;
            }

            redact_next_token = token
                .trim_matches(|c: char| !c.is_ascii_alphanumeric())
                .eq_ignore_ascii_case("bearer");
            redacted.push(Self::redact_secret_token(token));
        }

        redacted.join(" ")
    }

    fn redact_secret_token(token: &str) -> String {
        let trimmed = trim_token_punctuation(token);

        if is_secret_like_token(trimmed) {
            Self::replace_trimmed_token(token, "***")
        } else {
            token.to_string()
        }
    }

    fn replace_trimmed_token(token: &str, replacement: &str) -> String {
        let trimmed = token.trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '`' | ',' | ';' | ':' | ')' | '(' | ']' | '[' | '}' | '{' | '.'
            )
        });
        token.replace(trimmed, replacement)
    }
}

/// Single mapping from a fired deadline phase to its stable error code.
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

fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn duration_millis(duration: Duration) -> u64 {
    duration.as_millis().min(u128::from(u64::MAX)) as u64
}

pub(crate) fn is_retryable_provider_error(code: Option<&str>, message: &str) -> bool {
    let code = code.unwrap_or_default().to_ascii_lowercase();
    if matches!(
        code.as_str(),
        "rate_limit_error"
            | "rate_limit_exceeded"
            | "server_error"
            | "overloaded_error"
            | "api_connection_error"
            | "timeout"
    ) {
        return true;
    }

    let message = message.to_ascii_lowercase();
    [
        "upstream connect error",
        "disconnect/reset before headers",
        "connection termination",
        "connection reset",
        "connection refused",
        "temporarily unavailable",
        "service unavailable",
        "gateway timeout",
    ]
    .iter()
    .any(|signal| message.contains(signal))
}

fn is_secret_like_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.starts_with("sk-")
        || lower.starts_with("sk_")
        || lower.starts_with("sk-ant-")
        || lower.starts_with("sk-or-")
        || lower.starts_with("sk-sp")
        || lower.starts_with("gsk_")
}

fn is_secret_payload_token(token: &str) -> bool {
    trim_token_punctuation(token)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .count()
        >= 16
}

fn trim_token_punctuation(token: &str) -> &str {
    token.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '`' | ',' | ';' | ':' | ')' | '(' | ']' | '[' | '}' | '{' | '.'
        )
    })
}
