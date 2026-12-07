use std::time::Duration;

use agent_types::{ChatRequest, ChatResponse};
use async_trait::async_trait;
use llm_multiplex::error::{CallIdentity, DeadlineExceeded, DeadlineKind, LlmError};
use llm_multiplex::probing::{MultimodalProber, ProbeConfig, PROBE_TIMEOUT_ERROR_CODE};
use llm_multiplex::traits::{ChatModel, EventStream, ModelInfo};

/// A model whose chat call never returns before the probe deadline fires.
struct HangingModel {
    info: ModelInfo,
}

impl HangingModel {
    fn new() -> Self {
        Self {
            info: ModelInfo {
                id: "hanging-probe-model".into(),
                name: "hanging-probe-model".into(),
                context_window: None,
                max_output_tokens: None,
                supports_multimodal: None,
                supports_image: None,
                supports_video: None,
                probe_source: None,
                generate_kwargs: Default::default(),
            },
        }
    }
}

#[async_trait]
impl ChatModel for HangingModel {
    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, LlmError> {
        tokio::time::sleep(Duration::from_secs(30)).await;
        unreachable!("the probe deadline must fire before the model reply")
    }

    fn chat_stream(&self, _request: ChatRequest) -> EventStream {
        unimplemented!("probe only exercises the non-stream chat call")
    }

    fn model_info(&self) -> &ModelInfo {
        &self.info
    }
}

#[tokio::test]
async fn probe_timeout_reports_probe_deadline_with_stable_code() {
    let prober = MultimodalProber::new(ProbeConfig {
        timeout: Duration::from_millis(20),
        max_tokens: 16,
    });
    let model = HangingModel::new();

    let result = prober.probe(&model).await;

    assert!(!result.supports_image);
    assert!(!result.stage1_passed);
    assert_eq!(
        result.error_code.as_deref(),
        Some(PROBE_TIMEOUT_ERROR_CODE),
        "probe timeout must surface the stable model_probe_timeout code"
    );
    let error = result.error.as_deref().expect("probe error is recorded");
    assert!(
        error.contains("probe"),
        "deadline error should name the Probe phase, got: {error}"
    );
}

#[test]
fn probe_deadline_is_terminal_for_chat_retry() {
    let deadline = |kind| {
        LlmError::Deadline(DeadlineExceeded {
            identity: CallIdentity {
                provider_id: "probe".into(),
                model_id: Some("hanging-probe-model".into()),
                display_name: None,
            },
            kind,
            limit: Duration::from_secs(15),
            elapsed: Duration::from_secs(15),
            attempt: None,
            request_id: None,
        })
    };

    assert_eq!(DeadlineKind::Probe.as_str(), "probe");
    assert!(
        !deadline(DeadlineKind::Probe).is_retryable(),
        "a probe deadline must not enter chat retry"
    );
    assert!(
        deadline(DeadlineKind::FirstResponse).is_retryable(),
        "chat first-response deadline stays retryable"
    );
}
