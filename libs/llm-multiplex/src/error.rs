use std::fmt;
use std::time::Duration;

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

/// Stable identity of the model call that hit a deadline.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ModelIdentity {
    pub provider_id: String,
    pub model_id: String,
}

impl fmt::Display for ModelIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.model_id.is_empty() {
            f.write_str(&self.provider_id)
        } else {
            write!(f, "{}/{}", self.provider_id, self.model_id)
        }
    }
}

/// An explicitly owned model-call limit was reached.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeadlineExceeded {
    pub model: ModelIdentity,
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
            self.kind, self.model, self.elapsed, self.limit
        )
    }
}

#[derive(thiserror::Error, Debug)]
pub enum LlmError {
    #[error("auth failed for provider {provider}{status_suffix}: {message}", status_suffix = status.map(|value| format!(" (HTTP {value})")).unwrap_or_default())]
    Auth {
        provider: String,
        status: Option<u16>,
        message: String,
    },

    #[error("rate limited by provider {provider}")]
    RateLimit {
        provider: String,
        retry_after: Option<Duration>,
        message: String,
    },

    #[error("provider server error {status:?}: {message}")]
    Server {
        provider: String,
        status: Option<u16>,
        message: String,
    },

    #[error("model call deadline exceeded: {0}")]
    Deadline(DeadlineExceeded),

    /// The remote provider reported that it timed out (for example HTTP 408).
    /// This is an observation, never a synthesized local limit.
    #[error("provider timeout for {model}: {message}")]
    ProviderTimeout {
        model: ModelIdentity,
        message: String,
    },

    #[error("connection error: {message}")]
    Connection { provider: String, message: String },

    #[error("invalid provider response: {message}")]
    InvalidResponse { provider: String, message: String },

    #[error("model {model} not found in provider {provider}")]
    ModelNotFound { provider: String, model: String },

    #[error("request cancelled")]
    Cancelled,

    #[error("configuration error: {message}")]
    Config { message: String },

    #[error("unknown provider error: {message}")]
    Unknown { provider: String, message: String },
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

    pub fn provider(&self) -> Option<&str> {
        match self {
            LlmError::Auth { provider, .. }
            | LlmError::RateLimit { provider, .. }
            | LlmError::Server { provider, .. }
            | LlmError::Connection { provider, .. }
            | LlmError::InvalidResponse { provider, .. }
            | LlmError::ModelNotFound { provider, .. }
            | LlmError::Unknown { provider, .. } => Some(provider),
            LlmError::Deadline(deadline) => Some(&deadline.model.provider_id),
            LlmError::ProviderTimeout { model, .. } => Some(&model.provider_id),
            LlmError::Cancelled | LlmError::Config { .. } => None,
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
        provider: &str,
        status: u16,
        body: &str,
        retry_after_header: Option<&str>,
    ) -> Self {
        match status {
            401 | 403 => LlmError::Auth {
                provider: provider.to_string(),
                status: Some(status),
                message: Self::safe_error_message(body),
            },
            404 => LlmError::ModelNotFound {
                provider: provider.to_string(),
                model: String::new(),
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
                    provider: provider.to_string(),
                    retry_after,
                    message: Self::safe_error_message(body),
                }
            }
            408 => LlmError::ProviderTimeout {
                // The model id is filled in by the request-scoped caller once
                // the HTTP status is observed (feat-9). Status classification
                // must not fabricate a local deadline or elapsed time.
                model: ModelIdentity {
                    provider_id: provider.to_string(),
                    model_id: String::new(),
                },
                message: Self::safe_error_message(body),
            },
            529 => {
                let retry_after = retry_after_header.and_then(Self::parse_retry_after_header);
                LlmError::RateLimit {
                    provider: provider.to_string(),
                    retry_after,
                    message: Self::safe_error_message(body),
                }
            }
            s if (500..600).contains(&s) => LlmError::Server {
                provider: provider.to_string(),
                status: Some(status),
                message: Self::safe_error_message(body),
            },
            _ => LlmError::Unknown {
                provider: provider.to_string(),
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
