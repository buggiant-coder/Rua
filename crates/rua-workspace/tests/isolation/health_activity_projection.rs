use std::sync::Arc;

use async_trait::async_trait;
use rua_core::ChatAddress;
use rua_workspace::{
    AgentWork, AgentWorkAuthority, PlatformProfile, RuaRoot, WorkKind, WorkUnit, WorkspaceError,
    WorkspaceRuntime,
};
use tempfile::TempDir;

use super::test_helpers;

struct ActiveChatAuthority;

#[async_trait]
impl AgentWorkAuthority for ActiveChatAuthority {
    async fn resume(&self, _agent_id: &str) -> Result<(), WorkspaceError> {
        Ok(())
    }

    async fn begin_shutdown(&self, _agent_id: &str) -> Result<(), WorkspaceError> {
        Ok(())
    }

    async fn outstanding_work(&self, _agent_id: &str) -> Result<AgentWork, WorkspaceError> {
        // Two units in one Chat are one active session, not two.
        Ok(AgentWork {
            units: vec![
                WorkUnit {
                    attempt_no: None,
                    kind: WorkKind::Turn,
                    chat: ChatAddress::new("chat-a".to_string()),
                    id: "turn-1".to_string(),
                },
                WorkUnit {
                    attempt_no: Some(1),
                    kind: WorkKind::Task,
                    chat: ChatAddress::new("chat-a".to_string()),
                    id: "task-1".to_string(),
                },
            ],
            ..Default::default()
        })
    }

    async fn cancel_work(&self, _agent_id: &str) -> Result<AgentWork, WorkspaceError> {
        Ok(AgentWork::default())
    }

    async fn terminated_units(&self, units: &[WorkUnit]) -> Result<Vec<WorkUnit>, WorkspaceError> {
        Ok(units.to_vec())
    }
}

#[tokio::test]
async fn health_and_summary_project_active_sessions_from_work_authority() {
    let tmp = TempDir::new().expect("temp dir");
    let root = RuaRoot::new(tmp.path());
    let workspace = test_helpers::agent_workspace(&root, "agent-health");
    let ctx = test_helpers::test_context(tmp.path().to_path_buf());
    let runtime = WorkspaceRuntime::new(
        "agent-health",
        "Agent Health",
        workspace,
        PlatformProfile::Desktop,
        ctx,
    );
    runtime.set_work_authority(Arc::new(ActiveChatAuthority));

    assert_eq!(runtime.health().await.active_sessions, 1);
    assert_eq!(runtime.summary(false).await.active_sessions, 1);
}
