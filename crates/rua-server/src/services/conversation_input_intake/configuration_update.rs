//! Authority-serialized Chat configuration updates. Persistence precedes runtime
//! adoption, collaboration propagation, Control View publication and Sync. The
//! guard covers preview validation as well as commit, so Turn claim cannot see
//! an intermediate configuration. Resource capture remains side-effect free.

use std::path::Path;

use rua_config::ChatRunningConfig;
use rua_core::{ChatAddress, RuaError};
use rua_session::{ChatSessionHeader, WorkspaceSessionStore};
use serde_json::Value;
use tokio::sync::OwnedMutexGuard;

use super::ConversationInputIntake;
use crate::services::conversation_authority_placement::CHAT_MODEL_META_KEY;
use crate::services::conversation_authority_target::chat_control_meta_from_header;
use crate::services::product_hooks::{ChatHookConfiguration, CHAT_HOOK_CONFIGURATION_META_KEY};

/// The result of a durable Chat configuration commit: the configuration that
/// was written plus the header that records it. Responses, Hook adoption,
/// Control metadata and propagation all read this one value, so none of them
/// re-reads the header after the commit.
pub(super) struct CommittedChatConfig {
    pub(super) config: ChatHookConfiguration,
    pub(super) header: ChatSessionHeader,
}

pub(super) struct ChatConfigurationUpdate<'a> {
    intake: &'a ConversationInputIntake,
    address: &'a ChatAddress,
    scope_root: &'a Path,
    current: Option<ChatHookConfiguration>,
    _transition: Option<OwnedMutexGuard<()>>,
}

enum Publication<'a> {
    Model(&'a Value),
    RunningConfig(&'a ChatRunningConfig),
    Complete(&'a ChatHookConfiguration),
    Handoff,
}

impl<'a> ChatConfigurationUpdate<'a> {
    pub(super) async fn begin(
        intake: &'a ConversationInputIntake,
        address: &'a ChatAddress,
        agent_id: &str,
        scope_root: &'a Path,
    ) -> Result<Self, String> {
        let transition = match intake.conversation_authority.as_ref() {
            Some(authority) => Some(authority.transition_gate(address).lock_owned().await),
            None => None,
        };
        if let Some(authority) = intake.conversation_authority.as_ref() {
            authority.ensure_handoff_admission_locked(address).await?;
        }
        let current = intake
            .load_chat_configuration_locked(address, agent_id, scope_root)
            .await?;
        Ok(Self {
            intake,
            address,
            scope_root,
            current,
            _transition: transition,
        })
    }

    pub(super) fn current(&self) -> Option<&ChatHookConfiguration> {
        self.current.as_ref()
    }

    pub(super) async fn update_model(&self, model: Value) -> Result<Value, String> {
        let current = self.current().ok_or("Chat not found")?;
        // A model selection carries its thinking settings; keep the top-level
        // model slot and the nested configuration projection in one commit.
        let (_, thinking) = rua_chat::capture_turn_model_and_thinking(Some(&model), None);
        let mut candidate = current.clone();
        candidate.model = Some(model);
        candidate.thinking = thinking;
        candidate.epoch = rua_session::store::next_chat_configuration_epoch();
        candidate.validate()?;
        let committed = self.commit(&candidate).await?;
        let model = rua_chat::model_slot_from_header(&committed.header)
            .ok_or("updated Chat has no selected model")?;
        self.publish(Publication::Model(&model), &committed)
            .await
            .map_err(|error| error.to_string())?;
        Ok(model)
    }

    pub(super) async fn update_running_config(
        &self,
        running: ChatRunningConfig,
    ) -> rua_core::Result<ChatRunningConfig> {
        let current = self.current().ok_or_else(|| RuaError::NotFound {
            resource: "chat".into(),
            id: self.address.chat_id().to_string(),
        })?;
        let mut candidate = current.clone();
        candidate.running_config = running;
        candidate.epoch = rua_session::store::next_chat_configuration_epoch();
        candidate
            .validate()
            .map_err(|message| RuaError::Validation { message })?;
        let committed = self
            .commit(&candidate)
            .await
            .map_err(|message| RuaError::Validation { message })?;
        self.publish(
            Publication::RunningConfig(&committed.config.running_config),
            &committed,
        )
        .await?;
        Ok(committed.config.running_config.clone())
    }

    pub(super) async fn replace(
        &self,
        candidate: &ChatHookConfiguration,
    ) -> Result<CommittedChatConfig, String> {
        let current = self.current().ok_or("Chat not found")?;
        // A retry after the durable commit resumes propagation/publication without
        // creating a second epoch or re-adopting the already applied candidate.
        let committed = if current.epoch != candidate.epoch {
            self.commit(candidate).await?
        } else {
            let header = WorkspaceSessionStore::new(self.scope_root)
                .load_chat_header(self.address.chat_id().as_str())
                .await
                .map_err(|error| error.to_string())?
                .ok_or("Chat not found")?;
            CommittedChatConfig {
                config: current.clone(),
                header,
            }
        };
        self.publish(Publication::Complete(&committed.config), &committed)
            .await
            .map_err(|error| error.to_string())?;
        Ok(committed)
    }

    async fn commit(
        &self,
        candidate: &ChatHookConfiguration,
    ) -> Result<CommittedChatConfig, String> {
        let current = self.current().ok_or("Chat not found")?;
        let committed = WorkspaceSessionStore::new(self.scope_root)
            .commit_config(
                self.address.chat_id().as_str(),
                &current.epoch,
                serde_json::to_value(candidate).map_err(|error| error.to_string())?,
            )
            .await
            .map_err(|error| error.to_string())?;
        let config = ChatHookConfiguration::from_persisted(committed.configuration)?;
        Ok(CommittedChatConfig {
            config,
            header: committed.header,
        })
    }

    async fn publish(
        &self,
        publication: Publication<'_>,
        committed: &CommittedChatConfig,
    ) -> rua_core::Result<()> {
        if let Some(authority) = self.intake.conversation_authority.as_ref() {
            if let Some(hooks) = self.intake.product_hooks.as_ref() {
                hooks
                    .adopt_chat_configuration(self.address, committed.config.clone())
                    .await;
            }
            if let Publication::Complete(candidate) = &publication {
                if let Some(service) = self
                    .intake
                    .collaboration
                    .as_ref()
                    .and_then(|binding| binding.get())
                    .and_then(std::sync::Weak::upgrade)
                {
                    service
                        .propagate_source_configuration(self.address.clone(), (*candidate).clone())
                        .await
                        .map_err(|message| RuaError::Runtime { message })?;
                }
            }
            let mut meta = chat_control_meta_from_header(&committed.header);
            match publication {
                Publication::Model(model) => {
                    if !meta.is_object() {
                        meta = serde_json::json!({});
                    }
                    meta.as_object_mut()
                        .expect("model control metadata is an object")
                        .insert(CHAT_MODEL_META_KEY.into(), model.clone());
                    authority
                        .publish_control_snapshot(self.address, "model_updated", &meta)
                        .await;
                }
                Publication::RunningConfig(running) => {
                    let running =
                        serde_json::to_value(running).map_err(|error| RuaError::Runtime {
                            message: format!("serialize Chat Running Config: {error}"),
                        })?;
                    authority
                        .publish_running_config_snapshot(self.address, &meta, running)
                        .await;
                }
                Publication::Complete(_) | Publication::Handoff => {
                    authority
                        .publish_control_snapshot(self.address, "configuration_updated", &meta)
                        .await;
                }
            }
        }
        self.intake.session_sync.spawn_chat_state_publication_for(
            self.scope_root,
            self.address,
            None,
        );
        Ok(())
    }
}

/// The coordinator already owns transition_gate and has durably activated the
/// saved candidate. Re-adopt it after restart, then use the existing Control View
/// and synchronization publication paths without reacquiring that gate.
pub(super) async fn publish_handoff_configuration_locked(
    intake: &ConversationInputIntake,
    address: &ChatAddress,
    scope_root: &Path,
    candidate: &ChatHookConfiguration,
) -> Result<(), String> {
    let header = WorkspaceSessionStore::new(scope_root)
        .load_chat_header(address.chat_id().as_str())
        .await
        .map_err(|error| error.to_string())?
        .ok_or("Chat not found")?;
    let persisted: ChatHookConfiguration = serde_json::from_value(
        header
            .extra
            .get(CHAT_HOOK_CONFIGURATION_META_KEY)
            .cloned()
            .ok_or("Chat configuration is unavailable")?,
    )
    .map_err(|error| error.to_string())?;
    // An Activated receipt can be replayed after a later ordinary configuration
    // update. Repair runtime projections from disk, never revive that old epoch.
    let current = if persisted.epoch == candidate.epoch {
        candidate
    } else {
        &persisted
    };
    let update = ChatConfigurationUpdate {
        intake,
        address,
        scope_root,
        current: Some(current.clone()),
        _transition: None,
    };
    let committed = CommittedChatConfig {
        config: current.clone(),
        header,
    };
    // A handoff changes only this Chat's execution location, never child Chats.
    update
        .publish(Publication::Handoff, &committed)
        .await
        .map_err(|error| error.to_string())
}
