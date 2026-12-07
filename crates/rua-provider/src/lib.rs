#![forbid(unsafe_code)]
// `llm_multiplex::LlmError` is returned by value across this crate's public
// provider API; its size is set by the ADR-0064 call-identity payload, and
// boxing it here would change those signatures without changing behaviour.
#![allow(clippy::result_large_err)]

mod catalog;
pub mod cells;
pub mod config_loader;
mod configured;
pub mod dashscope;
pub mod error;
pub mod idealab;
#[cfg(feature = "anthropic")]
pub mod idealab_anthropic;
#[cfg(feature = "gemini")]
pub mod idealab_vertex;
pub mod input_guard;
pub mod local_model_resume;
pub mod manager;
pub mod model_factory;
pub mod model_knowledge;
pub mod openrouter;
pub mod openrouter_extended;
pub mod redaction;
pub mod resolver;
pub mod retry;
mod secret_field_io;
pub mod usage_recording;

pub use cells::{ProviderCell, ProviderCells};
pub use config_loader::{
    protocol_thinking_param_style, DefaultModel, ProviderBaseUrlOption, ProviderConfig,
    ProviderConfigLoader, ProviderModelEntry,
};
pub use error::ErrorKind;
pub use input_guard::InputLimitChatModel;
pub use llm_multiplex::ProbeResult;
pub use local_model_resume::{resume_local_models, LocalModelStatus, ResumedLocalModel};
pub use manager::{infer_context_window, InMemoryProviderSource, ProviderManager, ProviderSource};
pub use model_factory::ModelFactory;
pub use redaction::redact_provider_secret;
pub use resolver::{resolve_default_model, ResolvedModel, Unavailable};
pub use retry::{RetryChatModel, RetryPolicy};
pub use secret_field_io::{ProviderCommit, ProviderRevision, PROVIDER_RECORD_FIELD};
pub use usage_recording::UsageRecordingChatModel;
