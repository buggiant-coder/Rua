#![forbid(unsafe_code)]
// `LlmError` is the workspace-wide public model-call error: providers, the retry
// wrappers and the HTTP boundary all return it by value. Its size is set by the
// ADR-0064 identity payload (`CallIdentity`), and boxing it would ripple through
// those public signatures without changing behaviour, so the `result_large_err`
// size heuristic is not actionable here.
#![allow(clippy::result_large_err)]

pub mod capability_baseline;
pub mod debug_capture;
pub mod error;
pub mod event_parser;
pub mod key_selector;
pub mod probing;
pub mod providers;
pub mod rate_limiter;
pub mod request;
pub mod stream_sanitizer;
pub mod tag_parser;
pub mod traits;
pub mod transport;

pub use capability_baseline::CapabilityBaseline;
pub use error::{CallIdentity, DeadlineExceeded, DeadlineKind, LlmError};
pub use key_selector::KeySelector;
pub use probing::{MultimodalProber, ProbeConfig, ProbeResult};
pub use rate_limiter::{LlmRateLimiter, RateLimitChatModel, RateLimitConfig, RateLimiterStats};
pub use stream_sanitizer::SanitizedStream;
pub use traits::{ChatModel, ConnectionStatus, EventStream, ModelInfo, Provider, ProviderInfo};
pub use transport::{HttpTransport, TransportConfig};

#[cfg(feature = "openai-compatible")]
pub use providers::openai_compatible::{OpenAiCompatibleConfig, OpenAiCompatibleProvider};

#[cfg(feature = "openai-compatible")]
pub use providers::openai_responses::OpenAiResponsesProvider;

#[cfg(feature = "openai-compatible")]
pub use providers::dashscope;

#[cfg(feature = "anthropic")]
pub use providers::anthropic::{AnthropicConfig, AnthropicProvider};

#[cfg(feature = "gemini")]
pub use providers::gemini::{GeminiConfig, GeminiProvider};

#[cfg(feature = "ollama")]
pub use providers::ollama::{OllamaConfig, OllamaProvider};
