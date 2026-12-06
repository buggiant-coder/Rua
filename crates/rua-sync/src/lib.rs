pub mod agent_adapter;
pub mod agent_prompt_file_adapter;
pub mod agent_security_adapter;
pub mod agent_template_adapter;
pub mod chat_adapter;
pub mod conflict;
pub mod control_store;
pub mod crypto;
pub mod device_group_credential;
pub mod device_list;
pub mod device_list_adapter;
pub mod encrypted_io;
pub mod endpoint;
pub mod event;
pub mod evergreen_chat_adapter;
pub mod export;
pub mod hlc;
pub mod identity;
pub mod inbound_inbox;
pub mod liveactor_apply;
pub mod media_adapter;
pub mod merge;
pub mod merge_store;
pub mod network_epoch;
pub mod network_merge;
pub mod network_reset;
pub mod opaque_replica_log;
pub mod pairing;
pub mod pairing_orchestrator;
pub mod power_policy;
pub mod project_adapter;
pub mod prompt_adapter;
pub mod provider_adapter;
pub mod revocation;
pub mod root_config_adapter;
mod seed_filter;
pub mod shared_mcp_adapter;
pub mod sidecar;
pub mod skill_adapter;
pub mod stage_diagnostics;
pub mod structured_memory_adapter;
pub mod sync_blob_store;
pub mod sync_registry;
mod sync_state;
pub mod transport;
pub mod trigger;
pub mod usage_adapter;
pub mod wormhole;

/// Shared application path for domains that replicate a whole record with
/// last-writer-wins semantics.
///
/// Adapters keep record-id validation, payload projection/localization and the
/// canonical commit. Kind validation, version comparison and cursor
/// advancement live here once, so every whole-record LWW domain advances the
/// sidecar through the same decision.
pub(crate) mod lww_record {
    use std::future::Future;
    use std::pin::Pin;

    use crate::merge_store::{live_cursor, tombstone_cursor, MergeStore};
    use crate::opaque_replica_log::SyncChange;
    use crate::sidecar::LwwDecision;
    use crate::sync_registry::{sync_cursor_record_id, ApplyOutcome};
    use crate::{SyncError, SyncResult};

    pub(crate) const KIND_UPSERT: &str = "upsert";
    pub(crate) const KIND_DELETE: &str = "delete";
    pub(crate) const KIND_SNAPSHOT: &str = "snapshot";

    type CommitFuture<'a> = Pin<Box<dyn Future<Output = SyncResult<()>> + Send + 'a>>;

    /// Applies one whole-record LWW change.
    ///
    /// `commit` runs only after the change wins the version comparison and is
    /// told whether it is a delete; it must write or remove the canonical local
    /// state. A commit failure leaves the cursor untouched so the inbound inbox
    /// retries the same change.
    pub(crate) async fn apply<'a>(
        change: &'a SyncChange,
        merge_store: &'a MergeStore,
        domain: &'a str,
        record_id: &'a str,
        commit: impl FnOnce(bool) -> CommitFuture<'a>,
    ) -> SyncResult<ApplyOutcome> {
        if change.domain != domain {
            return Err(SyncError::Store(format!(
                "{domain} adapter received wrong domain: {}",
                change.domain
            )));
        }

        let is_delete = change.kind == KIND_DELETE;
        let cursor_id = sync_cursor_record_id(domain, record_id);
        if merge_store.resolve_lww(&cursor_id, change.hlc, is_delete)? == LwwDecision::Skip {
            return Ok(ApplyOutcome::Skipped);
        }
        if !is_delete && change.kind != KIND_UPSERT && change.kind != KIND_SNAPSHOT {
            return Err(SyncError::Store(format!(
                "unsupported {domain} change kind: {}",
                change.kind
            )));
        }

        commit(is_delete).await?;

        let cursor = if is_delete {
            tombstone_cursor(change.hlc, None)
        } else {
            live_cursor(change.hlc, None)
        };
        Ok(ApplyOutcome::Applied { cursor })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("keystore: {0}")]
    Keystore(String),

    #[error("crypto: {0}")]
    Crypto(String),

    #[error("store: {0}")]
    Store(String),

    #[error("invalid sync payload: {0}")]
    InvalidPayload(String),

    #[error("Chat {chat_id} records are waiting for their authority placement")]
    PendingChatPlacement { chat_id: String },

    #[error("pairing: {0}")]
    Pairing(String),

    #[error("transport: {0}")]
    Transport(String),

    #[error("replica log content unavailable: {0}")]
    ReplicaLogContentUnavailable(String),

    #[error("missing sync adapter for domain: {domain}")]
    MissingSyncAdapter { domain: String },
}

impl SyncError {
    pub fn is_permanent(&self) -> bool {
        matches!(self, Self::InvalidPayload(_))
    }
}

pub type SyncResult<T> = Result<T, SyncError>;

mod prompt_file_apply;
