use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};

use agent_types::{AgentEvent, ChatRequest, ChatResponse};

use crate::error::{CallIdentity, DeadlineExceeded, DeadlineKind, LlmError};

pub type EventStream = Pin<Box<dyn Stream<Item = Result<AgentEvent, LlmError>> + Send>>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,

    #[serde(default)]
    pub name: String,

    pub context_window: Option<u64>,

    pub max_output_tokens: Option<u64>,

    #[serde(default)]
    pub supports_multimodal: Option<bool>,

    #[serde(default)]
    pub supports_image: Option<bool>,

    #[serde(default)]
    pub supports_video: Option<bool>,

    pub probe_source: Option<String>,

    #[serde(default)]
    pub generate_kwargs: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub id: String,

    pub name: String,

    pub provider_type: Option<String>,

    #[serde(default)]
    pub is_local: bool,

    #[serde(default)]
    pub support_model_discovery: bool,

    #[serde(default)]
    pub support_connection_check: bool,
}

#[derive(Debug, Clone)]
pub enum ConnectionStatus {
    Connected,

    Failed(String),
}

impl ConnectionStatus {
    pub fn is_connected(&self) -> bool {
        matches!(self, ConnectionStatus::Connected)
    }
}

#[async_trait]
pub trait ChatModel: Send + Sync {
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, LlmError>;

    fn chat_stream(&self, request: ChatRequest) -> EventStream;

    /// Bound the gap between model events once the model has started.
    ///
    /// The timer arms only after [`AgentEvent::ModelStarted`]: before that
    /// point the wait belongs to the transport's first-response deadline, so a
    /// stream-idle bound here must not race it. Every event restarts the
    /// window. Wrappers that retry, fall back, or delay invocation must forward
    /// this method to each inner attempt instead of timing their combined
    /// stream. Zero disables this deadline only.
    fn chat_stream_with_idle_timeout(
        &self,
        request: ChatRequest,
        idle_timeout: Duration,
    ) -> EventStream {
        let mut stream = self.chat_stream(request);
        if idle_timeout.is_zero() {
            return stream;
        }
        let model = self.model_info().id.clone();
        Box::pin(async_stream::stream! {
            let mut model_started = false;
            loop {
                let item = if model_started {
                    let wait_started = tokio::time::Instant::now();
                    match tokio::time::timeout(idle_timeout, stream.next()).await {
                        Ok(item) => item,
                        Err(_) => {
                            drop(stream);
                            yield Err(LlmError::Deadline(DeadlineExceeded {
                                identity: CallIdentity {
                                    // The trait has model-local info only; the
                                    // provider-scoped owner fills the provider
                                    // in when the stream-idle deadline is
                                    // enforced there. The model is known here.
                                    provider_id: String::new(),
                                    model_id: Some(model),
                                    display_name: None,
                                },
                                kind: DeadlineKind::StreamIdle,
                                limit: idle_timeout,
                                elapsed: wait_started.elapsed(),
                                attempt: None,
                                request_id: None,
                            }));
                            break;
                        }
                    }
                } else {
                    stream.next().await
                };
                let Some(item) = item else {
                    break;
                };
                if item.as_ref().is_ok_and(AgentEvent::is_model_started) {
                    model_started = true;
                }
                let terminal = item.as_ref().map_or(true, AgentEvent::is_terminal);
                yield item;
                if terminal {
                    break;
                }
            }
        })
    }

    fn model_info(&self) -> &ModelInfo;
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn info(&self) -> &ProviderInfo;

    fn supports_model(&self, model: &str) -> bool;

    fn create_chat_model(&self, model: &str) -> Result<Box<dyn ChatModel>, LlmError>;

    async fn fetch_models(&self) -> Result<Vec<ModelInfo>, LlmError>;

    async fn check_connection(&self) -> Result<ConnectionStatus, LlmError>;
}
