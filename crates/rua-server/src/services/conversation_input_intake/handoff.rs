//! Cooperative transfer of the one Chat writer. The local journal, rather than
//! a network acknowledgement, decides whether the old writer may still admit work.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use rua_core::{ChatAddress, ChatStore, ExecutionDirectorySelection};
use rua_session::chat_handoff::{
    in_progress_turn_is_stale, ChatHandoffPhase, ChatHandoffRecord, DETACHED_TURN_STALE_AFTER,
};
use rua_session::{TurnLifecycleStatus, TurnWriter, WorkspaceSessionStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::handoff_history::{self, HandoffHistorySnapshot};
use super::handoff_settings::{self, HandoffSettingsSnapshot};
use super::ConversationInputIntake;
use crate::services::chat_metadata_store::{load_chat_record, ChatMetadataRecord};
use crate::services::conversation_authority_placement::{
    parse_conversation_authority_placement, ConversationAuthorityEpoch,
    ConversationAuthorityPlacement,
};
use crate::services::conversation_history_readiness::{
    ensure_conversation_history_ready_via_device_session, ConversationHistoryGapRequest,
    ConversationHistorySyncRequest,
};
use crate::services::conversation_manifest::{load_conversation_manifest, ConversationManifest};
use crate::services::device_command_bus::DeviceCommandDeliveryError;
use crate::services::device_context::current_sync_device_id;
use crate::services::device_session_access::current_session_manager;
use crate::services::product_hooks::ChatHookConfiguration;

const HANDOFF_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatHandoffCommand {
    pub source_device_id: String,
    pub target_device_id: String,
    pub address: ChatAddress,
    pub action: ChatHandoffAction,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatHandoffAction {
    Request {
        expected: ConversationAuthorityPlacement,
        selection: ExecutionDirectorySelection,
    },
    Prepare {
        record: Box<ChatHandoffRecord>,
        configuration: Box<Value>,
    },
    Activate {
        handoff_id: String,
    },
    Status {
        handoff_id: String,
    },
    Abort {
        handoff_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatHandoffResponse {
    pub record: ChatHandoffRecord,
    pub candidate: Option<Value>,
    pub chat: Option<ChatMetadataRecord>,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Requirements {
    agent_id: String,
    selection: ExecutionDirectorySelection,
    manifest: ConversationManifest,
    history: Option<HandoffHistorySnapshot>,
    queue_paused: bool,
    settings: HandoffSettingsSnapshot,
    /// Whether the Authority could publish this snapshot. With Sync off nothing was
    /// published, so the target keeps its own applied Chat rules.
    #[serde(default)]
    settings_published: bool,
    // Only immutable routing identity is required. A live Task may change its
    // status throughout handoff, including while its Device is unreachable.
    task_refs: BTreeMap<String, Value>,
    #[serde(default, flatten)]
    extra: BTreeMap<String, Value>,
}

fn decode<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, String> {
    serde_json::from_value(value.clone()).map_err(|error| error.to_string())
}

fn task_ref_identities(
    store: &WorkspaceSessionStore,
    chat_id: &str,
) -> Result<BTreeMap<String, Value>, String> {
    rua_session::task_refs::ChatTaskRef::list(&store.chat_dir(chat_id), chat_id)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|reference| {
            Ok((
                reference.task_id,
                serde_json::json!({
                    "owner": reference.owner,
                    "execution": reference.execution,
                    "origin": reference.origin,
                }),
            ))
        })
        .collect()
}

impl ConversationInputIntake {
    /// The single online Authority-adoption entry used by every controller.
    ///
    /// The caller only states which Device it believes is current and which
    /// Device the user selected. The selected target confirms the adoption and
    /// returns the new placement; the caller never edits its own projection to
    /// appoint the target. A local target runs exactly the function that the
    /// Device Command handler runs for a remote target.
    pub(crate) async fn handoff_chat_authority(
        &self,
        address: &ChatAddress,
        expected: ConversationAuthorityPlacement,
        selection: ExecutionDirectorySelection,
    ) -> Result<ChatMetadataRecord, String> {
        selection.validate().map_err(|error| error.to_string())?;
        let local =
            current_sync_device_id(&self.sync_device).ok_or("Device identity unavailable")?;
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        if expected.device_id == selection.device_id {
            return load_chat_record(scope.root(), address.chat_id().as_str())
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "Chat is not materialized".to_string());
        }
        let header = self.chat_header(address).await?;
        // A controller that is itself the current Authority owns the newest
        // local state. Its own non-steady Turn, ACP binding, or non-terminal
        // history boundary must reject the switch before any target is
        // contacted, so an unreachable target cannot mask a local conflict as
        // an unavailable Device.
        if expected.device_id == local {
            self.ensure_local_authority_steady(address, scope.root())
                .await?;
        }
        // The current Authority owns the newest complete history. Ask it when this
        // controller is not that Device; never infer the requirement from a
        // possibly stale local replica. An unreachable Authority has no answer
        // to wait for: the selected local target converges from the validated
        // replica it already holds, with an explicit liveness boundary.
        let remote_authority =
            crate::services::conversation_authority_router::placement_names_remote_authority(
                &expected,
                Some(&local),
            );
        let mut offline = false;
        let required_manifest = if !remote_authority {
            load_conversation_manifest(scope.root(), address)
                .await
                .map_err(|error| error.to_string())?
                .ok_or("Chat history unavailable")?
        } else {
            match self
                .try_current_authority_manifest(address, &header.agent_id, &expected.device_id)
                .await
            {
                Ok(manifest) => manifest,
                Err(error) if error.is_device_offline() => {
                    if selection.device_id != local {
                        return Err(
                            "The current Authority is unreachable; offline takeover must start on the selected target Device"
                                .to_string(),
                        );
                    }
                    offline = true;
                    load_conversation_manifest(scope.root(), address)
                        .await
                        .map_err(|error| error.to_string())?
                        .ok_or(
                            "Chat history is unavailable on the selected target Device; offline takeover needs a validated replica",
                        )?
                }
                Err(error) => {
                    return Err(adoption_delivery_message(
                        "Current Authority history",
                        error,
                    ))
                }
            }
        };
        // Only the current Authority can publish its Chat rules for the target to
        // apply before its first Turn.
        let (settings, settings_published) = if expected.device_id == local {
            let approvals = self
                .approval_authority
                .as_ref()
                .ok_or("Approval Authority unavailable")?;
            let published = self
                .session_sync
                .publish_handoff_settings(scope.root(), address, &header.agent_id, approvals)
                .await
                .map_err(|error| error.to_string())?;
            let snapshot =
                handoff_settings::capture(self.session_sync.rua_root(), address, &header.agent_id)
                    .map_err(|error| error.to_string())?;
            (
                serde_json::to_value(snapshot).unwrap_or(Value::Null),
                published,
            )
        } else {
            (Value::Null, false)
        };
        let command =
            crate::services::device_command_bus::ConversationAuthorityAdoptDeviceCommand {
                command_id: format!("authority-adopt-{}", uuid::Uuid::new_v4()),
                agent_id: header.agent_id,
                address: address.clone(),
                source_device_id: local.clone(),
                authority_source_device_id: expected.device_id.clone(),
                target_device_id: selection.device_id.clone(),
                expected_authority_epoch: expected.authority_epoch,
                required_manifest,
                selection,
                settings,
                settings_published,
                offline,
            };
        if command.target_device_id == local {
            // Same target-owned function the Device Command handler runs remotely.
            return self.adopt_authority_at_target(command).await;
        }
        let response = self
            .deliver_authority_adoption(&command, HANDOFF_TIMEOUT)
            .await?;
        if let Some(chat) = response.chat {
            return Ok(chat);
        }
        load_chat_record(scope.root(), address.chat_id().as_str())
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Target confirmed adoption but returned no Chat metadata".to_string())
    }

    /// Rejects a switch requested on the current Authority while that Authority
    /// is in a non-steady state. This mirrors the Control View the selected
    /// target would request after remote delivery, evaluated before delivery so
    /// the local conflict always wins over target availability.
    async fn ensure_local_authority_steady(
        &self,
        address: &ChatAddress,
        scope_root: &Path,
    ) -> Result<(), String> {
        let meta = crate::services::conversation_authority_target::load_chat_control_meta(
            scope_root,
            address.chat_id().as_str(),
        )
        .await?
        .unwrap_or_else(|| serde_json::json!({}));
        let mut control = self
            .conversation_authority
            .control_view(address, &meta)
            .await;
        control.chat_agent_state = self.chat_agent_state(address).await.ok();
        ensure_adoption_steady(&control)?;
        let manifest = load_conversation_manifest(scope_root, address)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("Chat history unavailable")?;
        if manifest
            .latest_turn_status
            .as_deref()
            .is_some_and(|status| {
                !rua_session::TurnLifecycleStatus::parse(status).is_syncable_conversation_state()
            })
        {
            return Err("latest conversation turn is not terminal".into());
        }
        Ok(())
    }

    /// Ask the remote Authority for the history requirement. The typed delivery
    /// error is preserved so callers can distinguish "unreachable, converge from
    /// the local replica" from an actual rejection.
    async fn try_current_authority_manifest(
        &self,
        address: &ChatAddress,
        agent_id: &str,
        authority_device_id: &str,
    ) -> Result<ConversationManifest, DeviceCommandDeliveryError> {
        let local = current_sync_device_id(&self.sync_device).ok_or_else(|| {
            DeviceCommandDeliveryError::Connect("Device identity unavailable".into())
        })?;
        let manager = current_session_manager(self.remote_input_delivery.device_network())
            .await
            .map_err(|error| {
                DeviceCommandDeliveryError::Connect(format!("Chat history is unavailable: {error}"))
            })?;
        let response =
            crate::services::device_command_bus::deliver_conversation_manifest_command_via_session(
                &manager,
                &crate::services::device_command_bus::ConversationManifestDeviceCommand {
                    command_id: format!("authority-manifest-{}", uuid::Uuid::new_v4()),
                    agent_id: agent_id.to_string(),
                    address: address.clone(),
                    source_device_id: local,
                    target_device_id: authority_device_id.to_string(),
                    required_manifest: None,
                },
                Duration::from_secs(15),
            )
            .await?;
        response
            .manifest
            .ok_or_else(|| DeviceCommandDeliveryError::Rejected {
                reason: "history_unavailable".into(),
                detail: "Current Authority has no durable Chat history".into(),
            })
    }

    async fn deliver_authority_adoption(
        &self,
        command: &crate::services::device_command_bus::ConversationAuthorityAdoptDeviceCommand,
        timeout: Duration,
    ) -> Result<crate::services::device_command_bus::ConversationAuthorityAdoptDeviceResponse, String>
    {
        let manager = current_session_manager(self.remote_input_delivery.device_network())
            .await
            .map_err(|error| format!("Authority adoption is unavailable: {error}"))?;
        crate::services::device_command_bus::deliver_conversation_authority_adopt_via_session(
            &manager, command, timeout,
        )
        .await
        .map_err(|error| adoption_delivery_message("Authority adoption", error))
    }

    pub(crate) async fn handle_chat_handoff(
        &self,
        command: ChatHandoffCommand,
    ) -> Result<ChatHandoffResponse, String> {
        let local =
            current_sync_device_id(&self.sync_device).ok_or("Device identity unavailable")?;
        if command.target_device_id != local || command.source_device_id == local {
            return Err("Invalid handoff Device route".into());
        }
        let address = &command.address;
        match command.action {
            ChatHandoffAction::Request {
                expected,
                selection,
            } => {
                if expected.device_id != local {
                    return Err("Only the current Authority can release this Chat".into());
                }
                Box::pin(self.handoff_from_current(address, expected, selection)).await
            }
            ChatHandoffAction::Prepare {
                record,
                configuration,
            } => {
                self.prepare_handoff_target(
                    address,
                    &command.source_device_id,
                    *record,
                    *configuration,
                )
                .await
            }
            ChatHandoffAction::Activate { handoff_id } => {
                self.activate_handoff_target(address, &command.source_device_id, &handoff_id)
                    .await
            }
            ChatHandoffAction::Status { handoff_id } => {
                let store = self.handoff_store(address);
                let record = store
                    .load_chat_handoff(address.chat_id().as_str())
                    .await
                    .map_err(|e| e.to_string())?
                    .ok_or("Handoff is unavailable")?;
                self.validate_handoff_participant(
                    address,
                    &command.source_device_id,
                    &record,
                    &handoff_id,
                )?;
                if record.phase == ChatHandoffPhase::Released {
                    self.activate_handoff_target(address, &command.source_device_id, &handoff_id)
                        .await
                } else {
                    self.handoff_response(address, record).await
                }
            }
            ChatHandoffAction::Abort { handoff_id } => {
                let store = self.handoff_store(address);
                let record = store
                    .load_chat_handoff(address.chat_id().as_str())
                    .await
                    .map_err(|e| e.to_string())?
                    .ok_or("Handoff is unavailable")?;
                self.validate_handoff_participant(
                    address,
                    &command.source_device_id,
                    &record,
                    &handoff_id,
                )?;
                let authority = &self.conversation_authority;
                let _gate = authority.transition_gate(address).lock_owned().await;
                let record = store
                    .abort_chat_handoff(address.chat_id().as_str(), &handoff_id)
                    .await
                    .map_err(|e| e.to_string())?;
                self.handoff_response(address, record).await
            }
        }
    }

    /// Activation rewrites the Session header outside the ordinary settings path,
    /// so the Chat Index projection must be repaired for readers of Chat metadata.
    async fn repair_chat_projection(&self, address: &ChatAddress) -> Result<(), String> {
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        rua_chat::ChatService::from_workspace(rua_core::WorkspaceRoot::new(scope.root()))
            .repair_projection(address)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn handoff_store(&self, address: &ChatAddress) -> WorkspaceSessionStore {
        WorkspaceSessionStore::new(
            ChatStore::resolve(self.session_sync.rua_root(), address.clone()).root(),
        )
    }

    async fn handoff_rpc(
        &self,
        address: &ChatAddress,
        target: &str,
        action: ChatHandoffAction,
    ) -> Result<ChatHandoffResponse, String> {
        let source =
            current_sync_device_id(&self.sync_device).ok_or("Device identity unavailable")?;
        let manager = crate::services::device_session_access::current_session_manager(
            self.remote_input_delivery.device_network(),
        )
        .await
        .map_err(|error| format!("Chat handoff unavailable: {error}"))?;
        let timeout = match &action {
            ChatHandoffAction::Abort { .. } => Duration::from_secs(5),
            ChatHandoffAction::Status { .. } => Duration::from_secs(15),
            _ => HANDOFF_TIMEOUT,
        };
        crate::services::device_command_bus::deliver_chat_handoff_via_session(
            &manager,
            &ChatHandoffCommand {
                address: address.clone(),
                source_device_id: source,
                target_device_id: target.into(),
                action,
                extra: BTreeMap::new(),
            },
            timeout,
        )
        .await
        .map_err(|error| match error {
            crate::services::device_command_bus::DeviceCommandDeliveryError::Rejected {
                detail,
                ..
            } => detail,
            other => format!("Chat handoff unavailable: {other}"),
        })
    }

    async fn sync_handoff_state(&self, peer: &str) -> Result<(), String> {
        let tx = self
            .history_sync_tx
            .as_ref()
            .ok_or("Chat sync runtime unavailable")?;
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        tx.send(ConversationHistorySyncRequest {
            source_device_id: peer.into(),
            result_tx,
        })
        .map_err(|_| "Chat sync runtime stopped")?;
        let result = tokio::time::timeout(Duration::from_secs(30), result_rx)
            .await
            .map_err(|_| "Chat settings synchronization timed out".to_string())
            .and_then(|result| {
                result.map_err(|_| "Chat settings synchronization was interrupted".to_string())
            })
            .and_then(|result| result);
        if let Err(error) = result {
            // General synchronization may still contain unrelated work from an
            // offline Device. Ready/Release below require the applied history,
            // configuration, permissions and Task identities for this Chat;
            // they never infer readiness from a successful transport cycle.
            tracing::debug!(peer, %error, "Handoff will verify its required applied Chat state");
        }
        Ok(())
    }

    async fn check_handoff_idle(&self, address: &ChatAddress) -> Result<(), String> {
        let authority = &self.conversation_authority;
        let approvals = self
            .approval_authority
            .as_ref()
            .ok_or("Approval Authority unavailable")?;
        let header = self.chat_header(address).await?;
        let mut state = crate::services::project_chat::chat_agent_state_from_header(
            address, &header, true, authority, approvals,
        )
        .await?;
        // Collaboration fixes executor/driver identity, not the execution
        // location. Its dedicated blocker applies to Agent switching only.
        state.blockers.retain(|blocker| {
            *blocker
                != crate::services::project_chat::ChatAgentSwitchBlocker::FixedCollaborationExecutor
        });
        if !state.blockers.is_empty() {
            use crate::services::project_chat::ChatAgentSwitchBlocker;
            if state.blockers.contains(&ChatAgentSwitchBlocker::ActiveTurn) {
                return Err(
                    "cannot change authority placement while the chat has an active turn".into(),
                );
            }
            if state
                .blockers
                .contains(&ChatAgentSwitchBlocker::ActiveAcpBinding)
            {
                return Err(
                    "Current chat is in ACP mode. Exit ACP before changing the authority device."
                        .into(),
                );
            }
            return Err(format!(
                "Chat handoff blocked by {}",
                serde_json::json!(state.blockers)
            ));
        }
        Ok(())
    }

    async fn handoff_from_current(
        &self,
        address: &ChatAddress,
        expected: ConversationAuthorityPlacement,
        selection: ExecutionDirectorySelection,
    ) -> Result<ChatHandoffResponse, String> {
        let _project = self.project_work_admission(address).await?;
        let authority = &self.conversation_authority;
        let approvals = self
            .approval_authority
            .as_ref()
            .ok_or("Approval Authority unavailable")?;
        let store = self.handoff_store(address);
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        let chat_id = address.chat_id().as_str();
        let mut record = {
            let _gate = authority.transition_gate(address).lock_owned().await;
            let _registrations = approvals.hold_chat_registrations(address).await;
            let previous = store
                .load_chat_handoff(chat_id)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(record) =
                previous.filter(|record| record.phase != ChatHandoffPhase::Aborted)
            {
                let requirements: Requirements = decode(&record.requirements)?;
                let old: ConversationAuthorityPlacement = decode(&record.old_placement)?;
                if old == expected && requirements.selection == selection {
                    record
                } else if matches!(
                    record.phase,
                    ChatHandoffPhase::Prepared | ChatHandoffPhase::Released
                ) {
                    return Err(
                        "Another Chat handoff is pending; reconcile that operation first".into(),
                    );
                } else {
                    self.new_handoff_record(address, &expected, &selection)
                        .await?
                }
            } else {
                self.new_handoff_record(address, &expected, &selection)
                    .await?
            }
        };
        if record.phase == ChatHandoffPhase::Activated {
            return self.handoff_response(address, record).await;
        }
        if record.phase == ChatHandoffPhase::Prepared {
            let prepared = self.ready_handoff_target(address, &mut record).await;
            let candidate = match prepared {
                Ok(candidate) => candidate,
                Err(error) => {
                    self.abort_handoff_preparation(address, &record).await;
                    return Err(error);
                }
            };
            let released: Result<ChatHandoffRecord, String> = async {
                let _gate = authority.transition_gate(address).lock_owned().await;
                let _registrations = approvals.hold_chat_registrations(address).await;
                self.check_handoff_idle(address).await?;
                let current = self.chat_header(address).await?;
                if parse_conversation_authority_placement(&Value::Object(current.extra.clone()))
                    .map_err(|e| e.to_string())?
                    != expected
                {
                    return Err("Chat authority changed before handoff release".into());
                }
                let requirements: Requirements = decode(&record.requirements)?;
                let manifest = load_conversation_manifest(scope.root(), address)
                    .await
                    .map_err(|e| e.to_string())?
                    .ok_or("Chat history unavailable")?;
                if !manifest.compare(&requirements.manifest).matches
                    || task_ref_identities(&store, chat_id)? != requirements.task_refs
                    || authority.is_queue_drain_paused(address).await != requirements.queue_paused
                    || Some(handoff_history::capture(scope.root(), chat_id).await?)
                        != requirements.history
                {
                    return Err(
                        "Chat history or Task references changed before handoff release".into(),
                    );
                }
                store
                    .prepare_chat_handoff(&record, Some(&candidate))
                    .await
                    .map_err(|e| e.to_string())?;
                handoff_settings::with_unchanged(
                    self.session_sync.rua_root(),
                    address,
                    &requirements.agent_id,
                    &requirements.settings,
                    || {
                        store
                            .release_chat_handoff(chat_id, &record.handoff_id)
                            .map_err(std::io::Error::other)
                    },
                )
                .map_err(|e| e.to_string())
            }
            .await;
            match released {
                Ok(released) => record = released,
                Err(error) => {
                    self.abort_handoff_preparation(address, &record).await;
                    return Err(error);
                }
            }
        }
        self.finish_released_handoff(address, record).await
    }

    pub(super) async fn recover_released_handoff_before_routing(
        &self,
        address: &ChatAddress,
    ) -> Result<(), String> {
        let Some(record) = self
            .handoff_store(address)
            .load_chat_handoff(address.chat_id().as_str())
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        if record.phase != ChatHandoffPhase::Released {
            return Ok(());
        }
        let old: ConversationAuthorityPlacement = decode(&record.old_placement)?;
        let new: ConversationAuthorityPlacement = decode(&record.new_placement)?;
        let local =
            current_sync_device_id(&self.sync_device).ok_or("Device identity unavailable")?;
        if local == old.device_id {
            self.finish_released_handoff(address, record).await?;
        } else if local == new.device_id {
            self.activate_handoff_target(address, &old.device_id, &record.handoff_id)
                .await?;
        } else {
            return Err("Chat handoff journal belongs to another Device".into());
        }
        Ok(())
    }

    async fn finish_released_handoff(
        &self,
        address: &ChatAddress,
        record: ChatHandoffRecord,
    ) -> Result<ChatHandoffResponse, String> {
        let next: ConversationAuthorityPlacement = decode(&record.new_placement)?;
        let authority = &self.conversation_authority;
        let store = self.handoff_store(address);
        let chat_id = address.chat_id().as_str();
        let response = match self
            .handoff_rpc(
                address,
                &next.device_id,
                ChatHandoffAction::Activate {
                    handoff_id: record.handoff_id.clone(),
                },
            )
            .await
        {
            Ok(response) => response,
            Err(error) => {
                let status = self
                    .handoff_rpc(
                        address,
                        &next.device_id,
                        ChatHandoffAction::Status {
                            handoff_id: record.handoff_id.clone(),
                        },
                    )
                    .await;
                match status {
                    Ok(response) if response.record.phase == ChatHandoffPhase::Activated => {
                        response
                    }
                    _ => {
                        return Err(format!(
                            "Handoff {} is released and awaiting target confirmation: {error}",
                            record.handoff_id
                        ))
                    }
                }
            }
        };
        if response.record.handoff_id != record.handoff_id
            || response.record.new_placement != record.new_placement
            || response.record.phase != ChatHandoffPhase::Activated
        {
            return Err("Target confirmed a different Chat handoff".into());
        }
        let _gate = authority.transition_gate(address).lock_owned().await;
        let installed = store
            .activate_chat_handoff(chat_id, &record.handoff_id)
            .await
            .map_err(|e| e.to_string())?;
        self.repair_chat_projection(address).await?;
        self.publish_handoff_installed(address, &installed).await?;
        Ok(response)
    }

    async fn abort_handoff_preparation(&self, address: &ChatAddress, record: &ChatHandoffRecord) {
        let authority = &self.conversation_authority;
        let _gate = authority.transition_gate(address).lock_owned().await;
        if self
            .handoff_store(address)
            .abort_chat_handoff(address.chat_id().as_str(), &record.handoff_id)
            .await
            .is_err()
        {
            return; // A durable Released intent can never reopen the old writer.
        }
        drop(_gate);
        if let Ok(next) = decode::<ConversationAuthorityPlacement>(&record.new_placement) {
            let _ = self
                .handoff_rpc(
                    address,
                    &next.device_id,
                    ChatHandoffAction::Abort {
                        handoff_id: record.handoff_id.clone(),
                    },
                )
                .await;
        }
    }

    async fn new_handoff_record(
        &self,
        address: &ChatAddress,
        expected: &ConversationAuthorityPlacement,
        selection: &ExecutionDirectorySelection,
    ) -> Result<ChatHandoffRecord, String> {
        self.check_handoff_idle(address).await?;
        let header = self.chat_header(address).await?;
        let current = parse_conversation_authority_placement(&Value::Object(header.extra.clone()))
            .map_err(|e| e.to_string())?;
        if current != *expected || expected.device_id == selection.device_id {
            return Err("Chat authority placement changed or target is already current".into());
        }
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        let configuration = self
            .load_chat_configuration_locked(address, &header.agent_id, scope.root())
            .await?
            .ok_or("Chat configuration unavailable")?;
        let manifest = load_conversation_manifest(scope.root(), address)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Chat history unavailable")?;
        if manifest
            .latest_turn_status
            .as_deref()
            .is_some_and(|status| {
                !rua_session::TurnLifecycleStatus::parse(status).is_syncable_conversation_state()
            })
        {
            return Err("latest conversation turn is not terminal".into());
        }
        let next = ConversationAuthorityPlacement {
            device_id: selection.device_id.clone(),
            authority_epoch: ConversationAuthorityEpoch::next_for_device(
                &selection.device_id,
                Some(expected.authority_epoch),
            ),
            base_manifest_hash: manifest.hash().map_err(|e| e.to_string())?,
        };
        let store = self.handoff_store(address);
        let requirements = Requirements {
            agent_id: header.agent_id.clone(),
            selection: selection.clone(),
            manifest,
            history: None,
            queue_paused: false,
            settings: handoff_settings::capture(
                self.session_sync.rua_root(),
                address,
                &header.agent_id,
            )
            .map_err(|e| e.to_string())?,
            task_refs: task_ref_identities(&store, address.chat_id().as_str())?,
            settings_published: false,
            extra: BTreeMap::new(),
        };
        let record = ChatHandoffRecord {
            handoff_id: format!("handoff-{}", uuid::Uuid::new_v4()),
            chat_id: address.chat_id().to_string(),
            old_placement: serde_json::json!(expected),
            new_placement: serde_json::json!(next),
            configuration: Some(
                serde_json::to_value(&configuration).map_err(|error| error.to_string())?,
            ),
            candidate_configuration: None,
            requirements: serde_json::json!(requirements),
            phase: ChatHandoffPhase::Prepared,
            extra: Default::default(),
        };
        store
            .prepare_chat_handoff(&record, None)
            .await
            .map_err(|e| e.to_string())
    }

    async fn ready_handoff_target(
        &self,
        address: &ChatAddress,
        record: &mut ChatHandoffRecord,
    ) -> Result<Value, String> {
        let store = self.handoff_store(address);
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        let mut requirements: Requirements = decode(&record.requirements)?;
        let approvals = self
            .approval_authority
            .as_ref()
            .ok_or("Approval Authority unavailable")?;
        // Prepared already fences history writers, including delayed checkpoint
        // publication. Capture after that fence, before exporting the records.
        requirements.history =
            Some(handoff_history::capture(scope.root(), address.chat_id().as_str()).await?);
        self.session_sync
            .emit_evergreen_chat_snapshot(scope.root(), address)
            .await;
        requirements.settings_published = self
            .session_sync
            .publish_handoff_settings(scope.root(), address, &requirements.agent_id, approvals)
            .await?;
        // Bidirectional synchronization preserves legitimate newer shared settings
        // on C. Read the resulting persisted projections, not Agent defaults.
        self.sync_handoff_state(&requirements.selection.device_id)
            .await?;
        requirements.settings = handoff_settings::capture(
            self.session_sync.rua_root(),
            address,
            &requirements.agent_id,
        )
        .map_err(|e| e.to_string())?;
        {
            let authority = &self.conversation_authority;
            let _gate = authority.transition_gate(address).lock_owned().await;
            requirements.queue_paused = authority.is_queue_drain_paused(address).await;
            *record = store
                .refresh_chat_handoff_requirements(
                    address.chat_id().as_str(),
                    &record.handoff_id,
                    &serde_json::json!(requirements),
                )
                .await
                .map_err(|e| e.to_string())?;
        }
        let configuration = store
            .load_chat_header(address.chat_id().as_str())
            .await
            .map_err(|e| e.to_string())?
            .and_then(|header| header.extra.get("hook_configuration").cloned())
            .ok_or("Chat configuration unavailable")?;
        let response = match self
            .handoff_rpc(
                address,
                &requirements.selection.device_id,
                ChatHandoffAction::Prepare {
                    record: Box::new(record.clone()),
                    configuration: Box::new(configuration.clone()),
                },
            )
            .await
        {
            Ok(response) => response,
            Err(error) => match self
                .handoff_rpc(
                    address,
                    &requirements.selection.device_id,
                    ChatHandoffAction::Status {
                        handoff_id: record.handoff_id.clone(),
                    },
                )
                .await
            {
                Ok(response)
                    if response.record.phase == ChatHandoffPhase::Prepared
                        && response.candidate.is_some() =>
                {
                    response
                }
                _ => return Err(error),
            },
        };
        // The target resolves the candidate this intent left open once it knows
        // its own directory, so compare the frozen facts without it.
        let mut prepared = response.record.clone();
        prepared.candidate_configuration = record.candidate_configuration.clone();
        if prepared != *record {
            return Err("Target prepared different Chat handoff facts".into());
        }
        let candidate = response
            .candidate
            .ok_or("Target did not prepare the Chat configuration")?;
        let mut expected: ChatHookConfiguration = decode(&configuration)?;
        let actual: ChatHookConfiguration = decode(&candidate)?;
        let directory = actual
            .capability_configuration
            .as_ref()
            .and_then(|cap| cap.extra.get(rua_session::EXECUTION_DIRECTORY_KEY))
            .ok_or("Target execution directory missing")?;
        let directory: rua_session::ChatExecutionDirectory = decode(directory)?;
        if directory.device_id != requirements.selection.device_id
            || directory.managed != requirements.selection.path.is_none()
        {
            return Err("Target prepared a different execution location".into());
        }
        expected
            .capability_configuration
            .as_mut()
            .ok_or("Chat capabilities unavailable")?
            .extra
            .insert(
                rua_session::EXECUTION_DIRECTORY_KEY.into(),
                serde_json::json!(directory),
            );
        if serde_json::json!(expected) != candidate {
            return Err("Handoff must preserve the existing Chat configuration".into());
        }
        Ok(candidate)
    }

    fn validate_handoff_participant(
        &self,
        address: &ChatAddress,
        source: &str,
        record: &ChatHandoffRecord,
        id: &str,
    ) -> Result<(), String> {
        let old: ConversationAuthorityPlacement = decode(&record.old_placement)?;
        let new: ConversationAuthorityPlacement = decode(&record.new_placement)?;
        let local =
            current_sync_device_id(&self.sync_device).ok_or("Device identity unavailable")?;
        if record.chat_id != address.chat_id().as_str()
            || record.handoff_id != id
            || source != old.device_id
            || local != new.device_id
            || new.authority_epoch <= old.authority_epoch
        {
            return Err("Handoff does not match its current participants and epoch".into());
        }
        Ok(())
    }

    async fn prepare_handoff_target(
        &self,
        address: &ChatAddress,
        source: &str,
        record: ChatHandoffRecord,
        configuration: Value,
    ) -> Result<ChatHandoffResponse, String> {
        self.validate_handoff_participant(address, source, &record, &record.handoff_id)?;
        if record.phase != ChatHandoffPhase::Prepared {
            return Err("Handoff preparation requires Prepared state".into());
        }
        let requirements: Requirements = decode(&record.requirements)?;
        let old: ConversationAuthorityPlacement = decode(&record.old_placement)?;
        let new: ConversationAuthorityPlacement = decode(&record.new_placement)?;
        if requirements.manifest.address != *address
            || requirements.manifest.hash().map_err(|e| e.to_string())? != new.base_manifest_hash
            || requirements.selection.device_id != new.device_id
        {
            return Err("Invalid handoff history or execution location".into());
        }
        let manager = crate::services::device_session_access::current_session_manager(
            self.remote_input_delivery.device_network(),
        )
        .await?;
        ensure_conversation_history_ready_via_device_session(ConversationHistoryGapRequest {
            data_dir: self.session_sync.rua_root(),
            agent_id: &requirements.agent_id,
            chat_id: address.chat_id().as_str(),
            source_device_id: source,
            target_device_id: &new.device_id,
            expected_authority_epoch: old.authority_epoch,
            requirement: &requirements.manifest,
            session_manager: Some(&manager),
        })
        .await?;
        self.sync_handoff_state(source).await?;
        let _project = self.project_work_admission(address).await?;
        // Bringing the selected Agent up is slow and publishes Agent state; it must
        // happen before this Chat's writer gate is taken, never while holding it.
        self.registry
            .get_or_create(&requirements.agent_id)
            .await
            .map_err(|error| error.to_string())?;
        let authority = &self.conversation_authority;
        let _gate = authority.transition_gate(address).lock_owned().await;
        self.check_handoff_idle(address).await?;
        let header = self.chat_header(address).await?;
        if parse_conversation_authority_placement(&Value::Object(header.extra))
            .map_err(|e| e.to_string())?
            != old
        {
            return Err("Target has a different Chat authority".into());
        }
        let store = self.handoff_store(address);
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        let persisted = self
            .load_chat_configuration_locked(address, &requirements.agent_id, scope.root())
            .await?
            .ok_or("Target Chat configuration unavailable")?;
        if serde_json::json!(persisted) != configuration {
            return Err("Target Chat authorization snapshot is not synchronized".into());
        }
        // The target may take over only once the Chat permission rules the Authority
        // published are actually applied here, so the first Turn reuses the same
        // grants. Device-local Agent/root security is re-evaluated on this Device.
        if !handoff_settings::chat_rules_ready(
            self.session_sync.rua_root(),
            address,
            &requirements.settings,
            requirements.settings_published,
        )
        .map_err(|e| e.to_string())?
        {
            return Err("Target Chat permissions have not been applied".into());
        }
        if task_ref_identities(&store, address.chat_id().as_str())? != requirements.task_refs {
            return Err("Target Task references are not synchronized".into());
        }
        let history = requirements
            .history
            .as_ref()
            .ok_or("Handoff history proof missing")?;
        if !handoff_history::capture(scope.root(), address.chat_id().as_str())
            .await?
            .contains(history)
        {
            return Err("Target Chat history has not been applied".into());
        }
        self.validate_authority_adoption_model(&requirements.agent_id, address.chat_id().as_str())
            .await?;
        let directory = crate::services::chat_context::select_execution_directory(
            self.session_sync.rua_root(),
            address,
            &new.device_id,
            requirements.selection.path.as_deref(),
        )
        .await?;
        crate::services::chat_context::create_managed_directory(&directory).await?;
        crate::services::execution_directory::validate(
            &directory.path,
            self.session_sync.rua_root(),
        )
        .await?;
        let mut candidate: ChatHookConfiguration = decode(&configuration)?;
        candidate
            .capability_configuration
            .as_mut()
            .ok_or("Chat capabilities unavailable")?
            .extra
            .insert(
                rua_session::EXECUTION_DIRECTORY_KEY.into(),
                serde_json::json!(directory),
            );
        candidate.validate()?;
        if let Some(previous) = store
            .load_chat_handoff(address.chat_id().as_str())
            .await
            .map_err(|e| e.to_string())?
        {
            if previous.handoff_id == record.handoff_id
                && previous.phase == ChatHandoffPhase::Prepared
                && previous.old_placement == record.old_placement
                && previous.new_placement == record.new_placement
                && previous.requirements != record.requirements
            {
                store
                    .refresh_chat_handoff_requirements(
                        address.chat_id().as_str(),
                        &record.handoff_id,
                        &record.requirements,
                    )
                    .await
                    .map_err(|error| error.to_string())?;
            }
            if previous.handoff_id != record.handoff_id
                && previous.phase == ChatHandoffPhase::Prepared
                && previous.old_placement == record.old_placement
            {
                store
                    .abort_chat_handoff(address.chat_id().as_str(), &previous.handoff_id)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        let record = store
            .prepare_chat_handoff(&record, Some(&serde_json::json!(candidate)))
            .await
            .map_err(|e| e.to_string())?;
        self.handoff_response(address, record).await
    }

    async fn activate_handoff_target(
        &self,
        address: &ChatAddress,
        source: &str,
        id: &str,
    ) -> Result<ChatHandoffResponse, String> {
        let store = self.handoff_store(address);
        let authority = &self.conversation_authority;
        let _gate = authority.transition_gate(address).lock_owned().await;
        let record = store
            .load_chat_handoff(address.chat_id().as_str())
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Handoff unavailable")?;
        self.validate_handoff_participant(address, source, &record, id)?;
        if record.phase == ChatHandoffPhase::Prepared {
            // This authenticated message is sent only after A has durably
            // released. Persist the same commit intent before changing either file.
            store
                .release_chat_handoff(address.chat_id().as_str(), id)
                .map_err(|e| e.to_string())?;
        }
        if matches!(
            record.phase,
            ChatHandoffPhase::Prepared | ChatHandoffPhase::Released
        ) {
            let requirements: Requirements = decode(&record.requirements)?;
            let history = requirements
                .history
                .ok_or("Handoff history proof missing")?;
            store
                .save_collaboration_wake_state(address.chat_id().as_str(), &history.wake_state)
                .await
                .map_err(|error| error.to_string())?;
            authority
                .restore_handoff_queue_pause_locked(address, requirements.queue_paused)
                .await;
        }
        let record = store
            .activate_chat_handoff(address.chat_id().as_str(), id)
            .await
            .map_err(|e| e.to_string())?;
        self.repair_chat_projection(address).await?;
        self.publish_handoff_installed(address, &record).await?;
        self.handoff_response(address, record).await
    }

    async fn publish_handoff_installed(
        &self,
        address: &ChatAddress,
        record: &ChatHandoffRecord,
    ) -> Result<(), String> {
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        let value = record
            .candidate_configuration
            .clone()
            .ok_or("Handoff configuration missing")?;
        let candidate: ChatHookConfiguration = decode(&value)?;
        super::configuration_update::publish_handoff_configuration_locked(
            self,
            address,
            scope.root(),
            &candidate,
        )
        .await
    }

    async fn handoff_response(
        &self,
        address: &ChatAddress,
        record: ChatHandoffRecord,
    ) -> Result<ChatHandoffResponse, String> {
        let candidate = record.candidate_configuration.clone();
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        let chat = if record.phase == ChatHandoffPhase::Activated {
            load_chat_record(scope.root(), address.chat_id().as_str())
                .await
                .map_err(|e| e.to_string())?
        } else {
            None
        };
        Ok(ChatHandoffResponse {
            record,
            candidate,
            chat,
            extra: BTreeMap::new(),
        })
    }

    /// Commit Authority adoption on the selected target Device.
    ///
    /// The old Authority is reachable on this online path: the target verifies
    /// its steady state through the ordinary Conversation Control route, syncs
    /// the required history from it, persists the new placement with an epoch it
    /// mints itself, and only then lets the caller acknowledge success.
    pub(crate) async fn adopt_authority_at_target(
        &self,
        command: crate::services::device_command_bus::ConversationAuthorityAdoptDeviceCommand,
    ) -> Result<ChatMetadataRecord, String> {
        let local =
            current_sync_device_id(&self.sync_device).ok_or("Device identity unavailable")?;
        if command.target_device_id != local {
            return Err("Authority adoption arrived at the wrong Device".into());
        }
        if command.authority_source_device_id == local {
            return Err("The current Authority cannot adopt its own Chat".into());
        }
        command
            .selection
            .validate()
            .map_err(|error| error.to_string())?;
        if command.selection.device_id != local {
            return Err("Adoption execution directory targets a different Device".into());
        }
        let address = &command.address;
        let chat_id = address.chat_id().as_str();
        let scope = ChatStore::resolve(self.session_sync.rua_root(), address.clone());
        // The target may not hold a replica yet; the reachable Authority's Control
        // View below is the routing authority. A local replica, when present, must
        // not already name a different authority.
        let local_placement =
            crate::services::conversation_authority_target::load_optional_chat_authority_placement(
                scope.root(),
                chat_id,
            )
            .await
            .map_err(|error| error.to_string())?;
        if let Some(current) = local_placement.as_ref() {
            if current.device_id == local
                && current.authority_epoch >= command.expected_authority_epoch
            {
                // A retry after a lost receipt converges on the committed adoption.
                return load_chat_record(scope.root(), chat_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "Chat is not materialized".to_string());
            }
            if current.device_id != command.authority_source_device_id
                || current.authority_epoch != command.expected_authority_epoch
            {
                return Err("Chat authority placement changed before adoption".into());
            }
        }
        if command.required_manifest.address != *address {
            return Err("Adoption history requirement targets a different Chat".into());
        }
        let mut queue_was_paused = false;
        if command.offline {
            // The old Authority will never answer. The only admissible base is
            // the validated replica this target already holds, and a Turn is
            // only detached once its writer has been silent past the liveness
            // window. That decision is made before the epoch moves, so a live
            // remote Turn is never interrupted prematurely.
            crate::services::conversation_history_readiness::verify_conversation_history_requirement(
                self.session_sync.rua_root(),
                address,
                &command.required_manifest,
            )
            .await?;
            handoff_history::capture(scope.root(), chat_id).await?;
            let store = WorkspaceSessionStore::new(scope.root());
            let now = chrono::Utc::now();
            for turn in store
                .read_turn_range(chat_id, 1, usize::MAX)
                .await
                .map_err(|error| error.to_string())?
            {
                if TurnLifecycleStatus::parse(&turn.lifecycle.status)
                    == TurnLifecycleStatus::InProgress
                    && !in_progress_turn_is_stale(&turn, now)
                {
                    return Err(format!(
                        "The current Authority is unreachable and its last Turn is still inside the {}s liveness window; retry after it converges",
                        DETACHED_TURN_STALE_AFTER.as_secs()
                    ));
                }
            }
        } else {
            let manager = current_session_manager(self.remote_input_delivery.device_network())
                .await
                .map_err(|error| format!("Authority adoption is unavailable: {error}"))?;
            // The reachable Authority confirms steady state through the same
            // Conversation Control route every other controller uses.
            let control =
                crate::services::device_command_bus::deliver_conversation_control_via_session(
                    &manager,
                    &crate::services::device_command_bus::ConversationControlDeviceCommand {
                        command_id: format!("authority-adopt-steady-{}", uuid::Uuid::new_v4()),
                        agent_id: command.agent_id.clone(),
                        address: address.clone(),
                        source_device_id: local.clone(),
                        target_device_id: command.authority_source_device_id.clone(),
                        authority_epoch: command.expected_authority_epoch,
                        action: crate::services::device_command_bus::ConversationControlDeviceAction::View,
                    },
                    Duration::from_secs(15),
                )
                .await
                .map_err(|error| {
                    adoption_delivery_message("Current Authority confirmation", error)
                })?;
            let crate::services::device_command_bus::ConversationControlDeviceResponse::View {
                control,
                ..
            } = control
            else {
                return Err("Current Authority returned an unexpected Control response".into());
            };
            ensure_adoption_steady(&control)?;
            queue_was_paused = control.queue.paused;
            crate::services::conversation_history_readiness::ensure_conversation_history_ready_via_device_session(
                crate::services::conversation_history_readiness::ConversationHistoryGapRequest {
                    data_dir: self.session_sync.rua_root(),
                    agent_id: &command.agent_id,
                    chat_id,
                    source_device_id: &command.authority_source_device_id,
                    target_device_id: &local,
                    expected_authority_epoch: command.expected_authority_epoch,
                    requirement: &command.required_manifest,
                    session_manager: Some(&manager),
                },
            )
            .await?;
            // Pull the current Authority's applied settings so the first Turn on the
            // target reuses the same Chat rules, not a stale replica.
            self.sync_handoff_state(&command.authority_source_device_id)
                .await?;
            if command.settings_published {
                let expected: super::handoff_settings::HandoffSettingsSnapshot =
                    serde_json::from_value(command.settings.clone())
                        .map_err(|error| format!("Adoption settings are invalid: {error}"))?;
                if !super::handoff_settings::chat_rules_ready(
                    self.session_sync.rua_root(),
                    address,
                    &expected,
                    true,
                )
                .map_err(|error| error.to_string())?
                {
                    return Err("Target Chat permissions have not been applied".into());
                }
            }
        }
        self.validate_authority_adoption_model(&command.agent_id, chat_id)
            .await?;
        let directory = crate::services::chat_context::select_execution_directory(
            self.session_sync.rua_root(),
            address,
            &local,
            command.selection.path.as_deref(),
        )
        .await?;
        let created = crate::services::chat_context::create_managed_directory(&directory).await?;
        let next = ConversationAuthorityPlacement {
            device_id: local.clone(),
            authority_epoch: ConversationAuthorityEpoch::next_for_device(
                &local,
                Some(command.expected_authority_epoch),
            ),
            base_manifest_hash: command
                .required_manifest
                .hash()
                .map_err(|e| e.to_string())?,
        };
        let previous_epoch = command.expected_authority_epoch;
        let previous_device_id = command.authority_source_device_id.clone();
        let record = match self
            .adopt_conversation_authority(&command.agent_id, chat_id, next.clone())
            .await
        {
            Ok(record) => record,
            Err(error) => {
                if let Some(path) = created {
                    let _ = tokio::fs::remove_dir(path).await;
                }
                return Err(error);
            }
        };
        {
            let gate = self.conversation_authority.transition_gate(address);
            let _transition = gate.lock().await;
            self.conversation_authority
                .restore_handoff_queue_pause_locked(address, queue_was_paused)
                .await;
        }
        // The adopted target owns the durable journal now. A stale active
        // intent or a detached in-progress Turn can never fence or stall it.
        self.converge_superseded_handoff(chat_id).await;
        self.interrupt_detached_turns(
            &command.agent_id,
            chat_id,
            "authority_adoption",
            "conversation interrupted because the previous Authority could not continue it",
        )
        .await;
        if let Err(error) = self
            .set_execution_directory(address, &local, command.selection.path.as_deref())
            .await
        {
            tracing::warn!(chat_id, %error, "authority adopted but its execution directory was not recorded");
        }
        let record = load_chat_record(scope.root(), chat_id)
            .await
            .map_err(|error| error.to_string())?
            .unwrap_or(record);
        self.spawn_authority_supersession(
            &command.agent_id,
            chat_id,
            &previous_device_id,
            previous_epoch,
            &next,
        )
        .await;
        Ok(record)
    }

    /// Apply a bounded supersession notice on the Device that just lost authority.
    pub(crate) async fn supersede_authority_at_source(
        &self,
        command: &crate::services::device_command_bus::ConversationAuthoritySupersedeDeviceCommand,
    ) -> Result<
        (
            ChatMetadataRecord,
            ConversationAuthorityPlacement,
            Vec<String>,
        ),
        String,
    > {
        let local =
            current_sync_device_id(&self.sync_device).ok_or("Device identity unavailable")?;
        if command.target_device_id != local {
            return Err("Authority supersession arrived at the wrong Device".into());
        }
        let scope = ChatStore::resolve(self.session_sync.rua_root(), command.address.clone());
        let current =
            crate::services::conversation_authority_target::load_optional_chat_authority_placement(
                scope.root(),
                command.chat_id(),
            )
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Chat authority placement is unavailable".to_string())?;
        if current.authority_epoch > command.replacement.authority_epoch {
            // A later adoption already won; the stale notice must not move it back.
            return Ok((
                load_chat_record(scope.root(), command.chat_id())
                    .await
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "Chat is not materialized".to_string())?,
                current,
                Vec::new(),
            ));
        }
        if current.authority_epoch == command.replacement.authority_epoch {
            if current != command.replacement {
                return Err(
                    "Authority supersession conflicts with the observed placement".to_string(),
                );
            }
            return Ok((
                load_chat_record(scope.root(), command.chat_id())
                    .await
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "Chat is not materialized".to_string())?,
                current,
                Vec::new(),
            ));
        }
        if current.device_id != local || current.authority_epoch != command.previous_authority_epoch
        {
            return Err("Authority supersession targets a stale or different placement".into());
        }
        let (record, superseded_input_ids) = self
            .conversation_authority
            .apply_authority_supersession(
                scope.root(),
                &command.address,
                command.replacement.clone(),
            )
            .await
            .map_err(|error| error.to_string())?;
        // The journal intent and any Turn whose writer left this Device can
        // never continue here. Converge them before the placement publication
        // so the old Device does not keep showing an endless Turn.
        self.converge_superseded_handoff(command.chat_id()).await;
        self.interrupt_detached_turns(
            &command.agent_id,
            command.chat_id(),
            "authority_superseded",
            "conversation interrupted because Chat Authority moved to another Device",
        )
        .await;
        self.session_sync.spawn_chat_state_publication_for(
            scope.root(),
            &command.address,
            Some(record.to_json_value()),
        );
        Ok((record, command.replacement.clone(), superseded_input_ids))
    }

    /// Adoption or supersession owns the Chat now. The cooperative handoff
    /// journal is local and non-synced, so waiting for the old peer to abort it
    /// would leave this Device permanently fenced; converge it here instead.
    async fn converge_superseded_handoff(&self, chat_id: &str) {
        let scope = ChatStore::resolve(self.session_sync.rua_root(), ChatAddress::new(chat_id));
        let store = WorkspaceSessionStore::new(scope.root());
        match store.converge_chat_handoff(chat_id, "superseded_by_authority_move") {
            Ok(Some(record)) if record.phase == ChatHandoffPhase::Aborted => {
                tracing::debug!(%chat_id, handoff_id = %record.handoff_id,
                    "converged an active Chat handoff superseded by an Authority move");
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%chat_id, %error,
                    "an active Chat handoff could not be converged after the Authority move");
            }
        }
    }

    /// A Turn whose writer has been silent past the liveness window can never
    /// resume. Mark it interrupted with a visible reason; never replay it.
    async fn interrupt_detached_turns(
        &self,
        agent_id: &str,
        chat_id: &str,
        reason: &str,
        summary: &str,
    ) -> usize {
        let scope = ChatStore::resolve(self.session_sync.rua_root(), ChatAddress::new(chat_id));
        let store = WorkspaceSessionStore::new(scope.root());
        let now = chrono::Utc::now();
        let turns = match store.read_turn_range(chat_id, 1, usize::MAX).await {
            Ok(turns) => turns,
            Err(error) => {
                tracing::warn!(%chat_id, %error, "could not read Turns to converge interruptions");
                return 0;
            }
        };
        let mut interrupted = 0;
        for turn in turns {
            if !in_progress_turn_is_stale(&turn, now) {
                continue;
            }
            match TurnWriter::new(&store, chat_id, &turn.turn_id)
                .interrupt(agent_id, reason, summary)
                .await
            {
                Ok(Some(_)) => interrupted += 1,
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%chat_id, turn_id = %turn.turn_id, %error,
                        "detached Turn could not be marked interrupted");
                }
            }
        }
        interrupted
    }

    /// ADR 0022 D5: one bounded best-effort notice after the target committed.
    async fn spawn_authority_supersession(
        &self,
        agent_id: &str,
        chat_id: &str,
        previous_authority_device_id: &str,
        previous_authority_epoch: ConversationAuthorityEpoch,
        replacement: &ConversationAuthorityPlacement,
    ) {
        if previous_authority_device_id == replacement.device_id {
            return;
        }
        let manager = match current_session_manager(self.remote_input_delivery.device_network())
            .await
        {
            Ok(manager) => manager,
            Err(error) => {
                tracing::warn!(
                    %chat_id,
                    %error,
                    "authority supersession skipped because the shared Device Session runtime is unavailable"
                );
                return;
            }
        };
        let command =
            crate::services::device_command_bus::ConversationAuthoritySupersedeDeviceCommand {
                command_id: format!("authority-supersede-{}", uuid::Uuid::new_v4()),
                agent_id: agent_id.to_string(),
                address: ChatAddress::new(chat_id),
                source_device_id: replacement.device_id.clone(),
                target_device_id: previous_authority_device_id.to_string(),
                previous_authority_epoch,
                replacement: replacement.clone(),
            };
        tokio::spawn(async move {
            if let Err(error) =
                crate::services::device_command_bus::deliver_conversation_authority_supersede_via_session(
                    &manager,
                    &command,
                    Duration::from_secs(5),
                )
                .await
            {
                tracing::warn!(
                    agent_id = %command.agent_id,
                    chat_id = %command.chat_id(),
                    previous_authority_device_id = %command.target_device_id,
                    error = %error,
                    "best-effort authority supersession failed; ordinary Sync remains the fallback"
                );
            }
        });
    }
}

fn ensure_adoption_steady(
    control: &crate::services::conversation_authority::ConversationControlView,
) -> Result<(), String> {
    use crate::services::project_chat::ChatAgentSwitchBlocker;

    let mut blockers = control
        .chat_agent_state
        .as_ref()
        .map(|state| state.blockers.clone())
        .unwrap_or_default();
    // Collaboration fixes executor identity, not the execution location.
    blockers.retain(|blocker| *blocker != ChatAgentSwitchBlocker::FixedCollaborationExecutor);
    if blockers.contains(&ChatAgentSwitchBlocker::ActiveTurn) || control.active_turn.is_some() {
        return Err(
            "cannot change authority placement while the chat has an active turn".to_string(),
        );
    }
    if blockers.contains(&ChatAgentSwitchBlocker::QueuedInput) || !control.queue.entries.is_empty()
    {
        return Err(
            "cannot change authority placement while the chat has queued input".to_string(),
        );
    }
    if blockers.contains(&ChatAgentSwitchBlocker::UnresolvedApproval) {
        return Err(
            "cannot change authority placement while the chat has an unresolved approval"
                .to_string(),
        );
    }
    if blockers.contains(&ChatAgentSwitchBlocker::ActiveAcpBinding) || control.acp.active {
        return Err(
            "Current chat is in ACP mode. Exit ACP before changing the authority device."
                .to_string(),
        );
    }
    if blockers.contains(&ChatAgentSwitchBlocker::UnansweredPrompt) {
        return Err(
            "cannot change authority placement while the chat has an unanswered prompt".to_string(),
        );
    }
    if blockers.contains(&ChatAgentSwitchBlocker::ArchivedChat)
        || blockers.contains(&ChatAgentSwitchBlocker::ArchivedProject)
    {
        return Err("Archived Chat cannot change its authority device".to_string());
    }
    Ok(())
}

fn adoption_delivery_message(
    operation: &str,
    error: crate::services::device_command_bus::DeviceCommandDeliveryError,
) -> String {
    match error {
        crate::services::device_command_bus::DeviceCommandDeliveryError::Rejected {
            detail,
            ..
        } => detail,
        other => format!("{operation} is unavailable: {other}"),
    }
}
