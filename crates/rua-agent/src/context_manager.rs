use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::AgentError;
use crate::memory_manager::{InMemoryMemoryManager, LlmMemoryManager, NoOpMemoryManager};

/// Timeout applied to a summary publication while recovering from a context
/// overflow. Shared by the projection pipeline so every recovery path uses the
/// same budget.
pub const DEFAULT_SUMMARY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSummaryRequest {
    pub session_id: String,
    pub agent_id: String,
    pub messages: Vec<agent_types::ModelDialogueItem>,
    #[serde(default)]
    pub previous_summary: Option<String>,
    #[serde(default)]
    pub max_tokens: Option<usize>,
    #[serde(default)]
    pub model: Option<rua_session::CheckpointModelIdentity>,
    #[serde(skip)]
    pub model_call_context: Option<crate::model_call_context::ModelCallContext>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSummaryResult {
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryReplacementGenerationRequest {
    pub session_id: String,
    pub agent_id: String,
    pub turn_id: String,
    pub source_block_id: String,
    pub usage_id: String,
    pub source_content: String,
    pub max_tokens: usize,
    pub model: rua_session::CheckpointModelIdentity,
    #[serde(skip)]
    pub model_call_context: Option<crate::model_call_context::ModelCallContext>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HistoryReplacementGenerationResult {
    pub digest: String,
    pub finish_reason: String,
    #[serde(default)]
    pub usage: Option<agent_types::TokenUsage>,
}

/// Summary seam used by the Summary Checkpoint and History Replacement paths.
#[async_trait]
pub trait SummaryGenerator: Send + Sync {
    async fn summarize(
        &self,
        messages: &[agent_types::ModelDialogueItem],
        previous_summary: Option<&str>,
        max_tokens: Option<usize>,
        model: Option<&rua_session::CheckpointModelIdentity>,
    ) -> Result<String, AgentError>;

    async fn summarize_with_context(
        &self,
        messages: &[agent_types::ModelDialogueItem],
        previous_summary: Option<&str>,
        max_tokens: Option<usize>,
        model: Option<&rua_session::CheckpointModelIdentity>,
        _model_call_context: Option<&crate::model_call_context::ModelCallContext>,
    ) -> Result<String, AgentError> {
        self.summarize(messages, previous_summary, max_tokens, model)
            .await
    }

    async fn generate_history_replacement(
        &self,
        _request: &HistoryReplacementGenerationRequest,
    ) -> Result<HistoryReplacementGenerationResult, AgentError> {
        Err(AgentError::new(
            crate::error::AgentErrorKind::Provider,
            "history replacement generation is unavailable",
        ))
    }
}

#[async_trait]
pub trait ContextManager: Send + Sync {
    async fn summarize_context(
        &self,
        req: ContextSummaryRequest,
    ) -> Result<ContextSummaryResult, AgentError>;

    async fn generate_history_replacement(
        &self,
        _req: HistoryReplacementGenerationRequest,
    ) -> Result<HistoryReplacementGenerationResult, AgentError> {
        Err(AgentError::new(
            crate::error::AgentErrorKind::Provider,
            "history replacement generation is unavailable",
        ))
    }
}

#[async_trait]
impl ContextManager for LlmMemoryManager {
    async fn summarize_context(
        &self,
        req: ContextSummaryRequest,
    ) -> Result<ContextSummaryResult, AgentError> {
        match self
            .summary_generator()
            .summarize_with_context(
                &req.messages,
                req.previous_summary.as_deref(),
                req.max_tokens,
                req.model.as_ref(),
                req.model_call_context.as_ref(),
            )
            .await
        {
            Ok(summary) => Ok(ContextSummaryResult { summary }),
            Err(e) => Err(e),
        }
    }

    async fn generate_history_replacement(
        &self,
        req: HistoryReplacementGenerationRequest,
    ) -> Result<HistoryReplacementGenerationResult, AgentError> {
        self.summary_generator()
            .generate_history_replacement(&req)
            .await
    }
}

#[async_trait]
impl ContextManager for NoOpMemoryManager {
    async fn summarize_context(
        &self,
        _req: ContextSummaryRequest,
    ) -> Result<ContextSummaryResult, AgentError> {
        Ok(ContextSummaryResult {
            summary: String::new(),
        })
    }
}

#[async_trait]
impl ContextManager for InMemoryMemoryManager {
    async fn summarize_context(
        &self,
        _req: ContextSummaryRequest,
    ) -> Result<ContextSummaryResult, AgentError> {
        Ok(ContextSummaryResult {
            summary: String::new(),
        })
    }
}
