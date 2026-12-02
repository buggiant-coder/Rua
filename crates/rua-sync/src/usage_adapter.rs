use std::path::PathBuf;

use async_trait::async_trait;
use rand::RngCore;

use crate::hlc::HlcTimestamp;
use crate::merge_store::{live_cursor, MergeStore};
use crate::opaque_replica_log::SyncChange;
use crate::sync_registry::{sync_cursor_record_id, ApplyOutcome, DomainSyncAdapter};
use crate::{SyncError, SyncResult};

pub const USAGE_DOMAIN: &str = "usage";
pub const USAGE_KIND_FACT: &str = "fact";

/// Publishes only the minimum model-call facts. Prompt text, responses,
/// credentials and raw tool output never enter this payload.
pub struct UsageSyncAdapter {
    data_dir: PathBuf,
    device_id: String,
}

impl UsageSyncAdapter {
    pub fn new(data_dir: PathBuf, device_id: impl Into<String>) -> Self {
        Self {
            data_dir,
            device_id: device_id.into(),
        }
    }

    fn fact_hlc(&self, finished_at_ms: i64) -> HlcTimestamp {
        let mut device = [0u8; 8];
        device.copy_from_slice(&blake3::hash(self.device_id.as_bytes()).as_bytes()[..8]);
        HlcTimestamp {
            wall_ms: u64::try_from(finished_at_ms.max(0)).unwrap_or_default(),
            counter: 0,
            device_id: device,
        }
    }

    fn new_op_id() -> String {
        let mut bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        hex::encode(bytes)
    }
}

#[async_trait]
impl DomainSyncAdapter for UsageSyncAdapter {
    fn domain(&self) -> &str {
        USAGE_DOMAIN
    }

    async fn export_records(&self) -> SyncResult<Vec<SyncChange>> {
        let ledger = rua_usage::UsageLedger::new(&self.data_dir);
        let facts = ledger
            .export_facts()
            .map_err(|error| SyncError::Store(error.to_string()))?;
        let mut changes = Vec::with_capacity(facts.len());
        for fact in facts {
            let hlc = self.fact_hlc(fact.finished_at_ms);
            let payload = serde_json::to_value(&fact)?;
            changes.push(SyncChange::new(
                Self::new_op_id(),
                USAGE_DOMAIN,
                fact.usage_id.clone(),
                USAGE_KIND_FACT,
                self.device_id.clone(),
                hlc,
                payload,
            ));
        }
        Ok(changes)
    }

    async fn apply_change(
        &self,
        change: &SyncChange,
        merge_store: &MergeStore,
    ) -> SyncResult<ApplyOutcome> {
        if change.domain != USAGE_DOMAIN {
            return Err(SyncError::Store(format!(
                "usage adapter received wrong domain: {}",
                change.domain
            )));
        }
        if change.kind != USAGE_KIND_FACT {
            return Err(SyncError::InvalidPayload(format!(
                "unsupported usage change kind: {}",
                change.kind
            )));
        }
        let fact: rua_usage::UsageFact = serde_json::from_value(change.payload.clone())?;
        if fact.usage_id != change.record_id || fact.usage_id.trim().is_empty() {
            return Err(SyncError::InvalidPayload(
                "usage fact identity does not match its record".into(),
            ));
        }
        let cursor_id = sync_cursor_record_id(USAGE_DOMAIN, &change.record_id);
        if merge_store.get_record_cursor(&cursor_id)?.is_some() {
            return Ok(ApplyOutcome::Skipped);
        }
        let ledger = rua_usage::UsageLedger::open(&self.data_dir)
            .map_err(|error| SyncError::Store(error.to_string()))?;
        match ledger
            .apply_fact(&fact)
            .map_err(|error| SyncError::Store(error.to_string()))?
        {
            rua_usage::UsageApplyOutcome::Inserted | rua_usage::UsageApplyOutcome::Duplicate => {
                Ok(ApplyOutcome::Applied {
                    cursor: live_cursor(change.hlc, None),
                })
            }
            rua_usage::UsageApplyOutcome::Conflict => {
                tracing::warn!(
                    usage_id = %fact.usage_id,
                    source_device = %change.device_id,
                    "usage fact reused a stable call id with different facts; keeping the first record"
                );
                Ok(ApplyOutcome::ConflictRecorded)
            }
        }
    }
}
