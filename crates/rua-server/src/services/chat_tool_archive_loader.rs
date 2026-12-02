use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use rua_core::{ChatAddress, ChatToolArchiveLoader, ChatToolArchiveSlice};

use super::device_command_bus::{
    deliver_chat_tool_archive_read_via_session, ChatToolArchiveReadCommand,
    ChatToolArchiveReadResponse,
};

const REMOTE_ARCHIVE_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) struct RuntimeChatToolArchiveLoader {
    pub rua_root: PathBuf,
    pub device: Arc<RwLock<Option<Arc<rua_sync::identity::DeviceIdentity>>>>,
    pub network: Arc<super::device_session_access::DeviceNetworkAccess>,
}

#[async_trait::async_trait]
impl ChatToolArchiveLoader for RuntimeChatToolArchiveLoader {
    async fn read_slice(
        &self,
        address: &ChatAddress,
        recall_key: &str,
        start_line: usize,
        end_line: usize,
        max_bytes: usize,
    ) -> rua_core::Result<Option<ChatToolArchiveSlice>> {
        if !valid_archive_key(recall_key) {
            return Ok(None);
        }
        let local_device =
            super::device_context::current_sync_device_id(&self.device).ok_or_else(|| {
                rua_core::RuaError::Runtime {
                    message: "Local Device identity is unavailable".into(),
                }
            })?;
        let chat_root = self.rua_root.join("chats");
        let Some(device_id) = archive_device_from_history(&chat_root, address, recall_key).await?
        else {
            return Ok(None);
        };
        if device_id == local_device {
            return Ok(None);
        }
        let manager = self
            .network
            .lock()
            .await
            .as_ref()
            .map(|runtime| runtime.session_manager().clone())
            .ok_or_else(|| rua_core::RuaError::Runtime {
                message: "the Device that executed this tool call is offline".into(),
            })?;
        let command = ChatToolArchiveReadCommand {
            command_id: format!("chat-tool-archive-{}", uuid::Uuid::new_v4()),
            source_device_id: local_device,
            target_device_id: device_id,
            chat_id: address.chat_id().to_string(),
            recall_key: recall_key.to_string(),
            start_line: start_line as u64,
            end_line: end_line as u64,
            max_bytes: max_bytes as u64,
        };
        match tokio::time::timeout(
            REMOTE_ARCHIVE_TIMEOUT,
            deliver_chat_tool_archive_read_via_session(&manager, &command, REMOTE_ARCHIVE_TIMEOUT),
        )
        .await
        {
            Ok(Ok(ChatToolArchiveReadResponse::Found {
                tool_name,
                content,
                total_lines,
                total_bytes,
            })) => Ok(Some(ChatToolArchiveSlice {
                tool_name,
                content,
                total_lines,
                total_bytes,
            })),
            Ok(Ok(ChatToolArchiveReadResponse::Missing)) => Ok(None),
            Ok(Ok(ChatToolArchiveReadResponse::Unavailable { detail })) => {
                Err(rua_core::RuaError::Runtime {
                    message: format!("tool archive source is unavailable: {detail}"),
                })
            }
            Ok(Err(error)) => Err(rua_core::RuaError::Runtime {
                message: format!("tool archive read failed: {error}"),
            }),
            Err(_) => Err(rua_core::RuaError::Runtime {
                message: "tool archive source did not respond".into(),
            }),
        }
    }
}

fn valid_archive_key(key: &str) -> bool {
    key.len() == 16
        && key
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

async fn archive_device_from_history(
    chat_root: &std::path::Path,
    address: &ChatAddress,
    recall_key: &str,
) -> rua_core::Result<Option<String>> {
    let store = rua_session::WorkspaceSessionStore::new(chat_root);
    let Some(header) = store.load_chat_header(address.chat_id().as_str()).await? else {
        return Ok(None);
    };
    let latest = header.message_log.latest_sequence;
    if latest == 0 {
        return Ok(None);
    }
    let messages = store
        .read_message_range_from_header(
            address.chat_id().as_str(),
            1,
            latest as usize,
            &header.message_log,
        )
        .await?;
    for message in messages {
        if let Some(device) = archive_device_in_value(&message.content, recall_key) {
            return Ok(Some(device));
        }
    }
    Ok(None)
}

fn archive_device_in_value(value: &serde_json::Value, recall_key: &str) -> Option<String> {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(archive) = map.get("tool_archive") {
                if archive
                    .get("recall_key")
                    .and_then(serde_json::Value::as_str)
                    == Some(recall_key)
                {
                    return archive
                        .get("device_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                }
            }
            map.values()
                .find_map(|child| archive_device_in_value(child, recall_key))
        }
        serde_json::Value::Array(items) => items
            .iter()
            .find_map(|child| archive_device_in_value(child, recall_key)),
        _ => None,
    }
}
