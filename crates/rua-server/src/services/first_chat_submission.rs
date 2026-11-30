use std::path::{Path, PathBuf};

use rua_chat::TurnAgentAssignment;
use rua_core::ChatAddress;
use rua_session::WorkspaceSessionStore;

use crate::services::chat_index::{self, ChatIndexEntry};
use crate::services::conversation_authority::{
    ConversationInputAcceptanceMode, ConversationInputPayload,
    FirstConversationSubmissionPersistenceContext,
};
use crate::services::conversation_authority_placement::ConversationAuthorityPlacement;

pub(crate) struct AgentChatMaterializationSnapshot {
    pub initial_model: Option<serde_json::Value>,
    pub configuration: crate::services::product_hooks::ChatHookConfiguration,
}

pub(crate) enum FirstSubmissionMaterialization {
    Standalone(AgentChatMaterializationSnapshot),
    Project(crate::services::project_chat::ProjectChatMaterializationSnapshot),
}

impl FirstSubmissionMaterialization {
    fn project_id(&self) -> Option<&str> {
        match self {
            Self::Standalone(_) => None,
            Self::Project(snapshot) => Some(snapshot.project_id.as_str()),
        }
    }
}

/// Single acceptance and recovery boundary for both standalone and Project
/// Chats. The caller supplies the already validated Project snapshot; this
/// function owns media validation, materialization, duplicate reconciliation,
/// committed media confirmation and the resulting first Turn.
pub(crate) async fn persist_first_submission(
    scope_root: &Path,
    address: &ChatAddress,
    agent_id: &str,
    input: &ConversationInputPayload,
    persistence_context: &FirstConversationSubmissionPersistenceContext,
    placement: &ConversationAuthorityPlacement,
    materialization: FirstSubmissionMaterialization,
) -> Result<(), String> {
    let project_id = materialization.project_id();
    let media_ids = validate_submission_media(scope_root, address, project_id, input).await?;
    let store = WorkspaceSessionStore::new(scope_root);
    let indexed = chat_index::get(scope_root, address.chat_id().as_str()).await?;
    let header = store
        .load_chat_header(address.chat_id().as_str())
        .await
        .map_err(|error| error.to_string())?;
    match (indexed, header) {
        (None, None) => match materialization {
            FirstSubmissionMaterialization::Standalone(snapshot) => {
                stage_standalone_first_turn(
                    scope_root,
                    address,
                    agent_id,
                    input,
                    persistence_context,
                    placement,
                    snapshot,
                    &media_ids,
                )
                .await?;
            }
            FirstSubmissionMaterialization::Project(snapshot) => {
                let assignment = snapshot
                    .configuration
                    .agent_assignment
                    .clone()
                    .ok_or_else(|| "Project Turn Agent Assignment is unavailable".to_string())?;
                crate::services::project_chat::materialize_first_project_turn(
                    scope_root,
                    address,
                    &assignment,
                    input,
                    persistence_context,
                    placement,
                    snapshot,
                )
                .await?;
            }
        },
        (Some(_), Some(header)) => {
            if header.project_id.as_deref() != project_id {
                return Err("Chat already belongs to a different Project context".into());
            }
            let winner_placement =
                crate::services::conversation_authority_placement::parse_conversation_authority_placement(
                    &serde_json::Value::Object(header.extra.clone()),
                )
                .map_err(|error| error.to_string())?;
            if winner_placement.device_id != placement.device_id
                || winner_placement.base_manifest_hash != placement.base_manifest_hash
            {
                return Err("Chat was materialized by a different target".to_string());
            }
            let winner = header
                .extra
                .get(crate::services::product_hooks::CHAT_HOOK_CONFIGURATION_META_KEY)
                .cloned()
                .ok_or_else(|| "Chat configuration snapshot is unavailable".to_string())
                .and_then(crate::services::product_hooks::ChatHookConfiguration::from_persisted)?;
            let assignment = winner
                .agent_assignment
                .clone()
                .ok_or_else(|| "Turn Agent Assignment is unavailable".to_string())?;
            let effective_input = input_with_configuration(input, &winner)?;
            append_accepted_submission(
                scope_root,
                address,
                &assignment,
                &effective_input,
                persistence_context,
                &winner_placement,
            )
            .await?;
        }
        _ => return Err("Chat storage and index are inconsistent".to_string()),
    }
    if let Err(error) =
        crate::services::chat_media::ChatMediaService::confirm_staged_media(scope_root, &media_ids)
            .await
    {
        tracing::warn!(%error, "accepted Chat media staging marker retained");
    }
    Ok(())
}

pub(crate) async fn persist_first_agent_submission(
    scope_root: &Path,
    address: &ChatAddress,
    agent_id: &str,
    input: &ConversationInputPayload,
    persistence_context: &FirstConversationSubmissionPersistenceContext,
    placement: &ConversationAuthorityPlacement,
    snapshot: AgentChatMaterializationSnapshot,
) -> Result<(), String> {
    persist_first_submission(
        scope_root,
        address,
        agent_id,
        input,
        persistence_context,
        placement,
        FirstSubmissionMaterialization::Standalone(snapshot),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn stage_standalone_first_turn(
    scope_root: &Path,
    address: &ChatAddress,
    agent_id: &str,
    input: &ConversationInputPayload,
    persistence_context: &FirstConversationSubmissionPersistenceContext,
    placement: &ConversationAuthorityPlacement,
    snapshot: AgentChatMaterializationSnapshot,
    media_ids: &[String],
) -> Result<(), String> {
    let assignment = snapshot
        .configuration
        .agent_assignment
        .clone()
        .ok_or_else(|| "Agent Turn Assignment is unavailable".to_string())?;
    let external_route = rua_session::external_chat::route_for_chat(scope_root, address)
        .await
        .map_err(|error| error.to_string())?;
    materialize_staged_chat(scope_root, address, |staging_root| async move {
        crate::services::chat_media::ChatMediaService::record_first_references(
            scope_root,
            &staging_root,
            address,
            media_ids,
        )?;
        crate::services::console_chat::materialize_targeted_chat_with_model(
            &staging_root,
            agent_id,
            address.chat_id().as_str(),
            &input.message,
            placement,
            snapshot.initial_model,
        )
        .await
        .map_err(|error| error.to_string())?;
        let staging_store = WorkspaceSessionStore::new(&staging_root);
        let configuration_value =
            serde_json::to_value(&snapshot.configuration).map_err(|error| error.to_string())?;
        let execution_directory = snapshot
            .configuration
            .capability_configuration
            .as_ref()
            .and_then(|capabilities| capabilities.extra.get(rua_session::EXECUTION_DIRECTORY_KEY))
            .cloned()
            .ok_or("First Chat configuration has no execution directory")?;
        staging_store
            .update_chat_header(address.chat_id().as_str(), |header| {
                header.extra.insert(
                    rua_session::EXECUTION_DIRECTORY_KEY.into(),
                    execution_directory,
                );
                if let Some(user_id) = input
                    .extra
                    .get("user_id")
                    .and_then(serde_json::Value::as_str)
                {
                    header.user_id = user_id.to_owned();
                }
                if let Some(channel) = input
                    .extra
                    .get("channel")
                    .and_then(serde_json::Value::as_str)
                {
                    header.channel = channel.to_owned();
                }
                if let Some(route) = external_route.as_ref() {
                    header.metadata.title = match input
                        .extra
                        .get("sender_name")
                        .and_then(serde_json::Value::as_str)
                    {
                        Some(name) => format!("{}: {name}", route.channel),
                        None => format!("{} chat", route.channel),
                    };
                    header.extra.insert(
                        rua_session::external_chat::EXTERNAL_CHANNEL_META_KEY.into(),
                        serde_json::json!(route),
                    );
                }
                let mut activity = serde_json::Value::Object(header.extra.clone());
                crate::services::chat_device_activity::apply_chat_created(
                    &mut activity,
                    &crate::services::chat_device_activity::ChatDeviceActivityUpdate {
                        device_id: Some(placement.device_id.clone()),
                        host_profile: String::new(),
                    },
                );
                crate::services::chat_device_activity::copy_chat_activity_to_header_extra(
                    &activity,
                    &mut header.extra,
                );
                header.extra.insert(
                    crate::services::product_hooks::CHAT_HOOK_CONFIGURATION_META_KEY.to_string(),
                    configuration_value,
                );
                if let Some(selection) = input
                    .extra
                    .get(crate::services::conversation_input_intake::INITIAL_ACP_KEY)
                {
                    header.extra.insert(
                        crate::services::conversation_input_intake::INITIAL_ACP_KEY.into(),
                        selection.clone(),
                    );
                }
            })
            .await
            .map_err(|error| error.to_string())?;
        append_accepted_submission(
            &staging_root,
            address,
            &assignment,
            input,
            persistence_context,
            placement,
        )
        .await?;
        let header = staging_store
            .load_chat_header(address.chat_id().as_str())
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "staged Chat header is missing".to_string())?;
        rua_chat::project_chat_header(&header, None).map_err(|error| error.to_string())
    })
    .await
}

pub(crate) async fn materialize_staged_chat<F, Fut>(
    scope_root: &Path,
    address: &ChatAddress,
    stage: F,
) -> Result<(), String>
where
    F: FnOnce(PathBuf) -> Fut,
    Fut: std::future::Future<Output = Result<ChatIndexEntry, String>>,
{
    if chat_index::get(scope_root, address.chat_id().as_str())
        .await?
        .is_some()
    {
        return Err("Chat already exists".to_string());
    }
    let final_store = WorkspaceSessionStore::new(scope_root);
    let final_chat_dir = final_store.chat_dir(address.chat_id().as_str());
    if final_chat_dir.exists() {
        return Err("Chat storage already exists".to_string());
    }

    let staging_root = scope_root.join(".materializing").join(format!(
        "{}-{}",
        address.chat_id(),
        uuid::Uuid::new_v4()
    ));
    let result = async {
        let entry = stage(staging_root.clone()).await?;
        let staged = WorkspaceSessionStore::new(&staging_root)
            .load_chat_header(address.chat_id().as_str())
            .await
            .map_err(|e| e.to_string())?;
        let directory = staged
            .as_ref()
            .and_then(|header| header.extra.get(rua_session::EXECUTION_DIRECTORY_KEY))
            .cloned()
            .map(serde_json::from_value::<rua_session::ChatExecutionDirectory>)
            .transpose()
            .map_err(|e| e.to_string())?;
        let created = match directory {
            Some(directory) => super::chat_context::create_managed_directory(&directory).await?,
            None => None,
        };
        let result = commit_staged_chat(scope_root, address, &staging_root, entry).await;
        if result.is_err() {
            if let Some(path) = created {
                // Never remove a pre-existing directory or any files in it.
                let _ = tokio::fs::remove_dir(path).await;
            }
        }
        result
    }
    .await;
    remove_dir_if_exists(&staging_root).await;
    result
}

pub(crate) async fn validate_submission_media(
    root: &Path,
    address: &ChatAddress,
    project_id: Option<&str>,
    input: &ConversationInputPayload,
) -> Result<Vec<String>, String> {
    let media_dir = root.join("media");
    let ids = submission_media_ids(input)?;
    for id in &ids {
        validate_staged_media(&media_dir, id, address, Some(project_id)).await?;
        let media_id = uuid::Uuid::parse_str(id).map_err(|error| error.to_string())?;
        if !rua_session::chat_media::ChatMediaManifest::load(&media_dir, media_id)
            .map_err(|error| error.to_string())?
            .is_some_and(|manifest| manifest.chat_ids.contains(address.chat_id().as_str()))
        {
            return Err(format!("Media {id} is not registered for this Chat"));
        }
    }
    Ok(ids)
}

pub(crate) fn submission_media_ids(
    input: &ConversationInputPayload,
) -> Result<Vec<String>, String> {
    let mut ids = super::remote_conversation_input::input_media_ids(
        input
            .input
            .as_ref()
            .or(input.messages.as_ref())
            .map(Vec::as_slice),
    )?;
    for attachment in &input.attachments {
        let referenced = attachment
            .get("url")
            .and_then(|v| v.as_str())
            .and_then(rua_core::chat_media::reference_id);
        let stored = attachment
            .get("stored_name")
            .and_then(|v| v.as_str())
            .map(uuid::Uuid::parse_str)
            .transpose()
            .map_err(|_| "Chat attachment Media id must be a UUID")?;
        if stored
            .zip(referenced)
            .is_some_and(|(id, reference)| id != reference)
        {
            return Err("Chat attachment identifiers disagree".into());
        }
        ids.extend(stored.or(referenced));
    }
    Ok(ids.into_iter().map(|id| id.to_string()).collect())
}

pub(crate) async fn validate_staged_media(
    media_dir: &Path,
    id: &str,
    address: &ChatAddress,
    requested_project: Option<Option<&str>>,
) -> Result<bool, String> {
    let marker = media_dir.join(format!(".staged-{id}.json"));
    let bytes = match tokio::fs::read(marker).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("read staging marker for media {id}: {error}")),
    };
    let staged: crate::services::chat_media::StagedChatMedia = serde_json::from_slice(&bytes)
        .map_err(|error| format!("invalid staging marker for media {id}: {error}"))?;
    if staged.address != *address {
        return Err(format!("media {id} is staged for a different Chat"));
    }
    crate::services::chat_context::check_project_membership(
        staged.project_id.as_deref(),
        requested_project,
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

pub(crate) async fn append_accepted_submission(
    scope_root: &Path,
    address: &ChatAddress,
    assignment: &TurnAgentAssignment,
    input: &ConversationInputPayload,
    persistence_context: &FirstConversationSubmissionPersistenceContext,
    placement: &ConversationAuthorityPlacement,
) -> Result<(), String> {
    let store = WorkspaceSessionStore::new(scope_root);
    let user_message =
        crate::services::conversation_input_intake::user_input_message_from_payload(input)?;
    let assignment_metadata =
        serde_json::to_value(assignment).map_err(|error| error.to_string())?;
    let delivery = crate::services::console_chat::DeviceDeliveryMetadata::from_extra(&input.extra);
    let collaboration_mode = input
        .extra
        .get(rua_core::TURN_COLLABORATION_MODE_OVERRIDE_KEY)
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|error| format!("invalid Agent Collaboration Mode: {error}"))?
        .unwrap_or_default();
    let acceptance_mode = match persistence_context.mode {
        ConversationInputAcceptanceMode::Started => "started",
        ConversationInputAcceptanceMode::Queued => "queued",
    };
    let (turn, _) = crate::services::console_chat::build_submitted_user_turn(
        &assignment.agent_id,
        &user_message,
        &placement.device_id,
        crate::services::console_chat::SubmittedUserTurnMetadata {
            turn_id: Some(&persistence_context.turn_id),
            input_id: Some(&persistence_context.input_id),
            acceptance_mode: Some(acceptance_mode),
            submission_id: Some(&persistence_context.submission_id),
            device_delivery: delivery.as_ref(),
            acp_origin_runner: None,
            memory_signal: None,
            turn_agent_assignment: Some(&assignment_metadata),
            project_resources: input.extra.get(rua_session::TURN_PROJECT_RESOURCES_KEY),
            turn_model: input.extra.get(rua_chat::TURN_MODEL_KEY),
            turn_thinking: input.extra.get(rua_chat::TURN_THINKING_KEY),
            collaboration_mode,
            authority_device_id: &placement.device_id,
            authority_epoch: placement.authority_epoch,
        },
    )
    .map_err(|error| error.to_string())?
    .ok_or_else(|| "first Conversation submission has no user content".to_string())?;
    store
        .append_conversation_turn(address.chat_id().as_str(), turn)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub(crate) fn input_with_configuration(
    input: &ConversationInputPayload,
    configuration: &crate::services::product_hooks::ChatHookConfiguration,
) -> Result<ConversationInputPayload, String> {
    let mut input = input.clone();
    if let Some(assignment) = configuration.agent_assignment.as_ref() {
        input.extra.insert(
            rua_chat::TURN_AGENT_ASSIGNMENT_META_KEY.to_string(),
            serde_json::to_value(assignment).map_err(|error| error.to_string())?,
        );
    }
    let (model, thinking) = rua_chat::capture_turn_model_and_thinking(
        configuration.model.as_ref(),
        configuration.thinking.as_ref(),
    );
    match model {
        Some(model) => {
            input
                .extra
                .insert(rua_chat::TURN_MODEL_KEY.to_string(), model);
        }
        None => {
            input.extra.remove(rua_chat::TURN_MODEL_KEY);
        }
    }
    match thinking {
        Some(thinking) => {
            input
                .extra
                .insert(rua_chat::TURN_THINKING_KEY.to_string(), thinking);
        }
        None => {
            input.extra.remove(rua_chat::TURN_THINKING_KEY);
        }
    }
    Ok(input)
}

async fn commit_staged_chat(
    scope_root: &Path,
    address: &ChatAddress,
    staging_root: &Path,
    entry: ChatIndexEntry,
) -> Result<(), String> {
    // This is the final shared Chat workspace. The staging root is private to the writer.
    let rua_root = scope_root
        .parent()
        .ok_or("Chat workspace has no Rua root")?;
    let intents = rua_session::chat_deletion::ChatDeleteIntentStore::from_rua_root(rua_root);
    if intents.load(address)?.is_some() {
        return Err(format!("Chat not found: {}", address.chat_id()));
    }
    let final_store = WorkspaceSessionStore::new(scope_root);
    let final_chat_dir = final_store.chat_dir(address.chat_id().as_str());
    let staging_chat_dir =
        WorkspaceSessionStore::new(staging_root).chat_dir(address.chat_id().as_str());
    let final_sessions_dir = final_store.sessions_dir().to_path_buf();
    tokio::fs::create_dir_all(&final_sessions_dir)
        .await
        .map_err(|error| format!("create Chat storage directory: {error}"))?;
    rename_directory_atomically(staging_chat_dir, final_chat_dir.clone()).await?;
    if let Err(error) = chat_index::insert(scope_root, entry).await {
        remove_dir_if_exists(&final_chat_dir).await;
        return Err(error);
    }
    // A paired Device can deliver the terminal fact while the local files are committing.
    if intents.load(address)?.is_some() {
        chat_index::delete(scope_root, address.chat_id().as_str()).await?;
        remove_dir_if_exists(&final_chat_dir).await;
        return Err(format!("Chat not found: {}", address.chat_id()));
    }
    Ok(())
}

async fn rename_directory_atomically(source: PathBuf, target: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        std::fs::rename(&source, &target).map_err(|error| {
            format!(
                "commit Chat directory {} -> {}: {error}",
                source.display(),
                target.display()
            )
        })?;
        if let Some(parent) = target.parent() {
            if let Err(error) = rua_core::fs::sync_directory(parent) {
                if let Err(cleanup_error) = std::fs::remove_dir_all(&target) {
                    tracing::warn!(%cleanup_error, path = %target.display(), "failed to roll back Chat directory");
                }
                return Err(format!(
                    "fsync Chat storage directory {}: {error}",
                    parent.display()
                ));
            }
        }
        Ok(())
    })
    .await
    .map_err(|error| format!("join Chat directory commit: {error}"))?
}

async fn remove_dir_if_exists(path: &Path) {
    if let Err(error) = tokio::fs::remove_dir_all(path).await {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(
                path = %path.display(),
                error = %error,
                "failed to clean Chat materialization directory"
            );
        }
    }
}
