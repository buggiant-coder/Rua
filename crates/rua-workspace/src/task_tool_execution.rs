use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use agent_types::ToolCall;
use async_trait::async_trait;
use react_agent::hooks::AgentHook;
use rua_tool::{ToolTaskExecution, ToolTaskExecutionRequest};

use crate::registry::WorkspaceRegistry;

pub struct WorkspaceToolTaskExecution {
    registry: Weak<dyn WorkspaceRegistry>,
}

struct TaskToolWaitStateHook {
    inner: Arc<dyn AgentHook>,
    runtime: Arc<rua_task::TaskRuntime>,
    owner: rua_task::TaskOwner,
    task_id: String,
    attempt_no: u32,
    cancel: tokio_util::sync::CancellationToken,
    cancelled_before_execution: Arc<std::sync::atomic::AtomicBool>,
    approvals: Arc<rua_security::ApprovalAuthority>,
}

#[async_trait]
impl AgentHook for TaskToolWaitStateHook {
    async fn before_tool_call(
        &self,
        call: &ToolCall,
        iteration: u32,
    ) -> Result<react_agent::ToolDecision, react_agent::error::AgentError> {
        self.inner.before_tool_call(call, iteration).await
    }

    async fn after_tool_call(
        &self,
        call: &ToolCall,
        result: &agent_types::ToolResult,
        duration_ms: u64,
    ) -> Result<(), react_agent::error::AgentError> {
        self.inner.after_tool_call(call, result, duration_ms).await
    }

    async fn wait_for_approval(
        &self,
        tool_use_id: &str,
        tool_name: &str,
        prompt: &str,
        call: &ToolCall,
    ) -> react_agent::hooks::ApprovalResult {
        self.wait_for_approval_request(None, tool_use_id, tool_name, prompt, call)
            .await
    }

    async fn wait_for_approval_request(
        &self,
        request_id: Option<&str>,
        tool_use_id: &str,
        tool_name: &str,
        prompt: &str,
        call: &ToolCall,
    ) -> react_agent::hooks::ApprovalResult {
        match self
            .runtime
            .set_waiting_approval(&self.owner, &self.task_id, self.attempt_no, true)
            .await
        {
            Ok(true) => {}
            result => {
                return react_agent::hooks::ApprovalResult::Deny {
                    reason: format!("Task cannot enter approval wait: {result:?}"),
                }
            }
        }
        let decision = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => {
                self.cancelled_before_execution.store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(request_id) = request_id {
                    self.approvals.supersede_request(request_id).await;
                } else {
                    for pending in self.approvals.list_pending_for_address(&self.owner.chat_address).await {
                        if pending.tool_call_id == call.id {
                            self.approvals.supersede_request(&pending.id).await;
                        }
                    }
                }
                react_agent::hooks::ApprovalResult::Deny {
                    reason: "Task cancelled while awaiting approval; the Tool was not executed".into(),
                }
            },
            decision = self.inner.wait_for_approval_request(request_id, tool_use_id, tool_name, prompt, call) => decision,
        };
        match self
            .runtime
            .set_waiting_approval(&self.owner, &self.task_id, self.attempt_no, false)
            .await
        {
            Ok(true) => decision,
            result => react_agent::hooks::ApprovalResult::Deny {
                reason: format!("Task is no longer awaiting this approval: {result:?}"),
            },
        }
    }

    async fn record_permission_hook_decision(
        &self,
        request_id: &str,
        prompt: &str,
        call: &ToolCall,
        decision: &react_agent::PermissionHookDecision,
    ) -> react_agent::hooks::ApprovalResult {
        self.inner
            .record_permission_hook_decision(request_id, prompt, call, decision)
            .await
    }
}

impl WorkspaceToolTaskExecution {
    pub fn new(registry: Weak<dyn WorkspaceRegistry>) -> Self {
        Self { registry }
    }
}

#[async_trait]
impl ToolTaskExecution for WorkspaceToolTaskExecution {
    async fn execute(
        &self,
        request: ToolTaskExecutionRequest,
    ) -> Result<agent_types::ToolResult, String> {
        let registry = self
            .registry
            .upgrade()
            .ok_or_else(|| "workspace registry is unavailable".to_string())?;
        let execution_agent_id = request.authorization_agent_id.clone();
        let chat_id = request.owner.chat_id().to_string();
        let runtime = registry
            .get_or_create(&execution_agent_id)
            .await
            .map_err(|error| error.to_string())?;
        if !runtime.can_accept_requests().await {
            return Err(
                "Agent runtime is shutting down and cannot execute new Tool Tasks".to_string(),
            );
        }
        let scope =
            rua_core::ChatStore::resolve(&runtime.rua_root(), request.owner.chat_address.clone());
        let store = rua_session::WorkspaceSessionStore::new(scope.root());
        // A Chat keeps one current configuration in its header. Background Tool
        // work reads that live configuration rather than replaying the one that
        // existed when it was submitted: what actually gates a Tool execution is
        // the Agent's current Tool policy and security configuration, not the
        // Chat configuration epoch a caller happened to observe.
        let header = store
            .load_chat_header(&chat_id)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("Task owning Chat is unavailable")?;
        let snapshot = header
            .extra
            .get("hook_configuration")
            .cloned()
            .ok_or("Task configuration is unavailable")?;
        // The Attempt's authorization Agent stays the Task's provenance — it owns
        // the approval and names the work — but it does not pin a configuration.
        // A Chat that switched Agents or edited its policy in the meantime runs
        // the waiting work under what the Chat allows now, and the Task keeps only
        // its own recorded execution Device and directory.
        let assignment: rua_chat::TurnAgentAssignment = serde_json::from_value(
            snapshot
                .get("agent_assignment")
                .cloned()
                .ok_or("Task configuration has no Agent assignment")?,
        )
        .map_err(|error| format!("invalid Task Agent assignment: {error}"))?;
        let configuration: rua_agent::runtime::ChatCapabilityConfiguration =
            serde_json::from_value(
                snapshot
                    .get("capability_configuration")
                    .cloned()
                    .ok_or("Task configuration has no Tool selection policy")?,
            )
            .map_err(|error| format!("invalid Task capability configuration: {error}"))?;
        let execution_device = request
            .device
            .device_id
            .as_deref()
            .ok_or("Task has no execution Device")?;
        if runtime
            .task_runtime()
            .local_device_id()
            .await
            .map_err(|error| error.to_string())?
            .as_deref()
            != Some(execution_device)
        {
            return Err("Task execution belongs to another Device".into());
        }
        let public_cwd = request
            .device
            .public_cwd
            .as_deref()
            .ok_or("Task has no original execution directory")?;
        let fs = rua_tool::WorkspaceFs::for_execution(
            &runtime.rua_root(),
            rua_core::runtime_layout::RuntimeLayout::from_current_process(None),
        )
        .map_err(|error| error.to_string())?;
        let working_dir = fs.resolve(public_cwd).map_err(|error| error.to_string())?;
        // Compare resolved directories rather than literal strings: the recorded
        // public cwd may reach the same directory through a symlinked root (for
        // example `/var` -> `/private/var` on macOS), so the canonical host path
        // never string-matches it. Canonicalising both sides preserves the
        // original "the recorded directory still maps to itself" intent.
        let recorded_still_matches = fs
            .public_path_from_host(&working_dir)
            .is_some_and(|public| same_directory(&public, Path::new(public_cwd)));
        if !working_dir.is_dir() || !recorded_still_matches {
            return Err("Task original execution directory is unavailable or changed".into());
        }
        let project_root = header.project_id.as_ref().map(|_| working_dir.as_path());
        let toolkit = runtime
            .task_toolkit_for_configuration(
                scope.root(),
                project_root,
                &chat_id,
                request.authorization_origin.turn_id.as_deref(),
                &configuration,
            )
            .await
            .map_err(|error| error.to_string())?;
        if !toolkit.has_tool(&request.tool_name) {
            return Err(format!(
                "tool '{}' is not available in the Task configuration",
                request.tool_name
            ));
        }
        let disabled_tools = assignment.disabled_tools;
        if disabled_tools.contains(&request.tool_name) {
            return Err(format!(
                "tool '{}' is disabled in the Task configuration",
                request.tool_name
            ));
        }
        let security_snapshot = Arc::new(
            serde_json::from_value::<rua_config::types::security::SecurityConfig>(
                snapshot
                    .get("security_config")
                    .cloned()
                    .ok_or("Task security snapshot is missing")?,
            )
            .map_err(|error| format!("invalid Task security snapshot: {error}"))?,
        );

        let security = runtime
            .security_module()
            .await
            .ok_or_else(|| "agent security module is unavailable".to_string())?;
        let approvals = Arc::clone(security.approval_authority());
        let mut security_hook = rua_agent::hooks::SecurityAgentHook::new(security, true)
            .with_session_id(&chat_id)
            .with_agent_id(&execution_agent_id)
            .with_local_device_id(execution_device)
            .with_chat_address(request.owner.chat_address.clone())
            .with_working_dir(working_dir.to_string_lossy().to_string())
            .with_security_snapshot(Arc::clone(&security_snapshot));
        // HTTP Retry has no foreground Turn. Empty is the existing Task approval
        // binding for that case; the Task/Attempt tool call still identifies it.
        security_hook = security_hook.with_turn_id(
            request
                .authorization_origin
                .turn_id
                .as_deref()
                .unwrap_or_default(),
        );
        if header.project_id.is_some()
            && security_snapshot
                .extra
                .contains_key(rua_security::project_resource_policy::PROJECT_RESOURCE_POLICY_KEY)
        {
            security_hook = security_hook.with_project_resource_roots(
                configuration.project_write_roots(),
                snapshot
                    .get("authority_device_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            );
        }
        let cancelled_before_execution = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook: Arc<dyn AgentHook> = Arc::new(TaskToolWaitStateHook {
            inner: Arc::new(security_hook),
            runtime: runtime.task_runtime(),
            owner: request.owner.clone(),
            task_id: request.task_id.clone(),
            attempt_no: request.attempt_no,
            cancel: request.cancel.clone(),
            cancelled_before_execution: cancelled_before_execution.clone(),
            approvals,
        });

        let mut arguments = request.arguments;
        if request.tool_name == "bash" {
            arguments["device_id"] = execution_device.into();
            arguments["cwd"] = public_cwd.into();
        }
        let call = ToolCall {
            id: format!(
                "task:{}:attempt:{}:tool",
                request.task_id, request.attempt_no
            ),
            name: request.tool_name,
            arguments,
            raw_arguments: None,
            provider_call_id: None,
            metadata: Default::default(),
        };
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let tool_result_scope_root = scope.root().to_path_buf();
        let mut metadata = std::collections::HashMap::from([(
            "task_id".to_string(),
            serde_json::Value::String(request.task_id),
        )]);
        if let (Some(_), Some(turn_id)) =
            (&header.project_id, &request.authorization_origin.turn_id)
        {
            if let Some(resources) = store
                .read_turn(&chat_id, turn_id)
                .await
                .map_err(|error| error.to_string())?
                .and_then(|turn| {
                    turn.metadata
                        .get(rua_session::TURN_PROJECT_RESOURCES_KEY)
                        .cloned()
                })
            {
                metadata.insert(rua_session::TURN_PROJECT_RESOURCES_KEY.into(), resources);
            }
        }
        let root = runtime.rua_root();
        let config = rua_config::load_config(&root.join("config.json"), &root)
            .map_err(|error| error.to_string())?;
        // Null is an explicit UTC default, not permission to read another instance's config.
        metadata.insert(
            "user_timezone".to_string(),
            serde_json::json!(config.user_timezone),
        );
        metadata.insert(
            rua_agent::runtime::CHAT_CAPABILITY_CONFIGURATION_METADATA_KEY.into(),
            serde_json::to_value(&configuration).map_err(|error| error.to_string())?,
        );
        metadata.insert(
            rua_core::tool::EFFECTIVE_DISABLED_TOOLS_METADATA_KEY.into(),
            serde_json::json!(disabled_tools),
        );
        let running: rua_config::AgentsRunningConfig = serde_json::from_value(
            snapshot
                .get("running_config")
                .cloned()
                .ok_or("Task configuration has no Running snapshot")?,
        )
        .map_err(|error| format!("invalid Task Running snapshot: {error}"))?;
        metadata.insert(
            "memory_search_mode".into(),
            serde_json::json!(running.memory_summary.search_mode),
        );
        metadata.insert(
            rua_agent::hooks::SECURITY_CHAT_ADDRESS_METADATA_KEY.to_string(),
            serde_json::to_value(&request.owner.chat_address).map_err(|error| error.to_string())?,
        );
        if let Some(turn_id) = request.authorization_origin.turn_id {
            metadata.insert("turn_id".to_string(), serde_json::json!(turn_id));
        }
        metadata.insert(
            rua_security::models::EFFECTIVE_SECURITY_CONFIG_METADATA_KEY.to_string(),
            serde_json::to_value(security_snapshot.as_ref()).map_err(|error| error.to_string())?,
        );
        if !request.dependencies.is_empty() {
            metadata.insert(
                "task_dependencies".to_string(),
                serde_json::to_value(&request.dependencies).unwrap_or_default(),
            );
        }
        let tool_result_store_dir = tool_result_scope_root.join(&chat_id).join("tool_call_logs");
        let tool_context = rua_core::tool::ToolContext {
            local_device_id: Some(execution_device.to_owned()),
            chat_media_loader: runtime.chat_media_loader(),
            chat_tool_archive_loader: runtime.chat_tool_archive_loader(),
            device_read_access: None,
            device_read_confirmation_wait: None,
            agent_id: execution_agent_id,
            session_id: chat_id,
            working_dir,
            tool_result_store_dir: Some(tool_result_store_dir),
            conversation_store_dir: Some(tool_result_scope_root),
            metadata,
            cancel: Some(cancel_rx),
            task_runtime: None,
            task_session: Some(Arc::new(
                rua_tool::extended::task_tools::TaskRunnerSessionHandle::new(
                    request.session.clone(),
                ),
            )),
            event_tx: None,
            ..Default::default()
        };
        let cancel = request.cancel;
        let cancel_for_watch = cancel.clone();
        let cancel_bridge = tokio::spawn(async move {
            cancel_for_watch.cancelled().await;
            let _ = cancel_tx.send(true);
        });
        let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(32);
        let event_drain = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });
        let mut result = react_agent::react_loop::execute_single_tool(
            &call,
            &toolkit,
            &hook,
            &tool_context,
            &react_agent::ToolDisclosureConfig::default(),
            0,
            &cancel,
            Duration::ZERO,
            &event_tx,
        )
        .await
        .map_err(|error| error.to_string());
        drop(event_tx);
        let _ = event_drain.await;
        cancel_bridge.abort();
        if cancelled_before_execution.load(std::sync::atomic::Ordering::SeqCst) {
            if let Ok(result) = &mut result {
                result.metadata.insert("cancelled".into(), true.into());
                result
                    .metadata
                    .insert("execution_status".into(), "not_executed".into());
            }
        }
        result
    }
}

/// Two paths naming the same directory, tolerating symlinked roots.
fn same_directory(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}
