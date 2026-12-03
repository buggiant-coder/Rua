use std::collections::HashSet;

use crate::error::AgentError;

use super::{
    IssueSeverity, LlmMemoryManager, MemoryRecord, MemoryStatus, RepairIssue, RepairPlan,
};

pub(super) fn structured_record_to_document(
    record: &MemoryRecord,
    embedding: Option<Vec<f32>>,
) -> sqlite_vecstore::Document {
    let semantic_text = structured_record_semantic_text(record);
    sqlite_vecstore::Document {
        id: record.id.to_string(),
        content: record.content.clone(),
        metadata: serde_json::json!({
            "id": record.id,
            "source": "structured",
            "kind": record.kind,
            "scope": record.scope,
            "title": record.title,
            "status": record.status,
            "confidence": record.confidence,
            "importance": record.importance,
            "updated_at": record.updated_at,
            "written_on_device_id": record.written_on_device_id,
            "written_on_device_name_snapshot": record.written_on_device_name_snapshot,
            "written_on_host_profile": record.written_on_host_profile,
            "resource_device_id": record.resource_device_id,
            "resource_device_name_snapshot": record.resource_device_name_snapshot,
            "semantic_text": semantic_text,
        }),
        embedding,
    }
}

pub(super) fn structured_record_semantic_text(record: &MemoryRecord) -> String {
    let mut parts = vec![record.title.clone(), record.content.clone()];
    parts.extend(record.terms.iter().map(|term| term.term.clone()));
    for resource in &record.resources {
        parts.push(resource.resource_kind.clone());
        parts.push(resource.locator.clone());
        parts.push(resource.normalized_locator.clone());
        if let Some(device_id) = resource.resource_device_id.as_ref() {
            parts.push(device_id.clone());
        }
        if let Some(device_name) = resource.resource_device_name_snapshot.as_ref() {
            parts.push(device_name.clone());
        }
        if let Some(host_profile) = resource.host_profile.as_ref() {
            parts.push(host_profile.clone());
        }
    }
    let mut seen = HashSet::new();
    parts
        .into_iter()
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .filter(|part| seen.insert(part.to_lowercase()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One projection of the live Memory lifecycle.
///
/// `health_check` and `diagnose` are different HTTP projections over this
/// snapshot; neither discovers or opens databases on its own.
struct MemoryHealthSnapshot {
    canonical_ok: bool,
    index_ok: bool,
    document_count: usize,
    index_size_bytes: u64,
    issues: Vec<RepairIssue>,
}

impl MemoryHealthSnapshot {
    fn healthy(&self) -> bool {
        self.canonical_ok && self.index_ok
    }

    fn into_status(self) -> MemoryStatus {
        MemoryStatus {
            healthy: self.healthy(),
            document_count: self.document_count,
            index_size_bytes: self.index_size_bytes,
            issues: self
                .issues
                .iter()
                .map(|issue| issue.description.clone())
                .collect(),
        }
    }

    fn into_repair_plan(self) -> RepairPlan {
        RepairPlan::new(self.issues)
    }

    fn unhealthy(
        description: impl Into<String>,
        severity: IssueSeverity,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            canonical_ok: false,
            index_ok: false,
            document_count: 0,
            index_size_bytes: 0,
            issues: vec![RepairIssue {
                description: description.into(),
                severity,
                fix: fix.into(),
            }],
        }
    }
}

fn memory_issue(
    description: impl Into<String>,
    severity: IssueSeverity,
    fix: impl Into<String>,
) -> RepairIssue {
    RepairIssue {
        description: description.into(),
        severity,
        fix: fix.into(),
    }
}

impl LlmMemoryManager {
    pub(super) fn memory_health_check(&self) -> MemoryStatus {
        self.memory_health_snapshot().into_status()
    }

    pub(super) fn memory_diagnose(&self) -> RepairPlan {
        self.memory_health_snapshot().into_repair_plan()
    }

    fn memory_health_snapshot(&self) -> MemoryHealthSnapshot {
        let Some(store_mutex) = self.structured_store.as_ref() else {
            return MemoryHealthSnapshot::unhealthy(
                self.structured_memory_unavailable_message(),
                IssueSeverity::Critical,
                "Restore the canonical Structured Memory store; the vector index cannot stand in for it",
            );
        };

        let document_count = match store_mutex.lock() {
            Ok(store) => match store.count() {
                Ok(document_count) => document_count,
                Err(error) => {
                    return MemoryHealthSnapshot::unhealthy(
                        format!("structured memory store count failed: {error}"),
                        IssueSeverity::Critical,
                        "Restore the canonical Structured Memory store before repairing",
                    );
                }
            },
            Err(error) => {
                return MemoryHealthSnapshot::unhealthy(
                    format!("structured memory store lock failed: {error}"),
                    IssueSeverity::Critical,
                    "Restart the Memory owner to recover the canonical store handle",
                );
            }
        };

        let index_size_bytes = self.vec_index_size_bytes();
        let mut issues = Vec::new();
        let index_ok = match self.vec_store.as_ref() {
            None => {
                // No vector index is configured. That is a degraded search
                // mode, not canonical Memory corruption.
                issues.push(memory_issue(
                    "vector search index is not configured; text search remains available",
                    IssueSeverity::Low,
                    "Configure an embedding provider to enable the vector index",
                ));
                true
            }
            Some(vec_store_mutex) => match vec_store_mutex.lock() {
                Ok(store) => match store.health_check().and_then(|_| store.count()) {
                    Ok(indexed_documents) if indexed_documents == document_count => true,
                    Ok(indexed_documents) => {
                        issues.push(memory_issue(
                            format!(
                                "derived vector index is out of date: {indexed_documents} indexed documents for {document_count} canonical records"
                            ),
                            IssueSeverity::High,
                            "Rebuild the derived Memory index",
                        ));
                        false
                    }
                    Err(error) => {
                        issues.push(memory_issue(
                            format!("vector memory index is not readable: {error}"),
                            IssueSeverity::High,
                            "Rebuild the derived Memory index",
                        ));
                        false
                    }
                },
                Err(error) => {
                    issues.push(memory_issue(
                        format!("vector memory index lock failed: {error}"),
                        IssueSeverity::High,
                        "Restart the Memory owner to recover the vector index handle",
                    ));
                    false
                }
            },
        };

        MemoryHealthSnapshot {
            canonical_ok: true,
            index_ok,
            document_count,
            index_size_bytes,
            issues,
        }
    }

    pub(super) async fn repair_memory(&self) -> Result<Vec<String>, AgentError> {
        // Repair operates on the live canonical handle and never opens a
        // second store. A missing canonical store is an availability failure,
        // not something repair can fabricate.
        let store_mutex = self.require_structured_store()?;
        let (rebuilt_documents, records) = {
            let store = store_mutex.lock().map_err(|error| {
                AgentError::memory(format!("lock structured memory store for repair: {error}"))
            })?;
            let rebuilt_documents = store.rebuild_derived_indexes().map_err(|error| {
                AgentError::memory(format!("rebuild structured memory index: {error}"))
            })?;
            let records = store.list_records(false).map_err(|error| {
                AgentError::memory(format!("list structured memory for repair: {error}"))
            })?;
            (rebuilt_documents, records)
        };

        let mut actions = vec![format!(
            "Rebuilt structured Memory search index ({rebuilt_documents} documents)"
        )];
        if self.vec_store.is_some() {
            let indexed = self.rebuild_vec_index(&records).await?;
            actions.push(format!(
                "Rebuilt derived vector Memory index ({indexed} documents)"
            ));
        } else {
            actions.push(
                "Vector Memory index is not configured; existing text search left intact"
                    .to_string(),
            );
        }

        let snapshot = self.memory_health_snapshot();
        if !snapshot.healthy() {
            let issues = snapshot
                .issues
                .iter()
                .map(|issue| issue.description.clone())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(AgentError::memory(format!(
                "Memory repair incomplete: {issues}"
            )));
        }
        Ok(actions)
    }

    pub(super) async fn reindex_memory(&self) -> Result<usize, AgentError> {
        let store_mutex = self.require_structured_store()?;
        let records = match store_mutex.lock() {
            Ok(store) => {
                store
                    .rebuild_derived_indexes()
                    .map_err(|e| AgentError::memory(format!("rebuild structured index: {e}")))?;
                store
                    .list_records(false)
                    .map_err(|e| AgentError::memory(format!("list structured memory: {e}")))?
            }
            Err(e) => {
                return Err(AgentError::memory(format!(
                    "lock structured memory store for reindex: {e}"
                )));
            }
        };

        self.rebuild_vec_index(&records).await?;

        Ok(records.len())
    }

    async fn rebuild_vec_index(&self, records: &[MemoryRecord]) -> Result<usize, AgentError> {
        let Some(vec_store_mutex) = self.vec_store.as_ref() else {
            return Ok(0);
        };

        let embedder = self.current_embedder();
        let embeddings = if let Some(ref embedder) = embedder {
            if embedder.dimension() > 0 && !records.is_empty() {
                let semantic_texts = records
                    .iter()
                    .map(structured_record_semantic_text)
                    .collect::<Vec<_>>();
                match embedder.embed(&semantic_texts).await {
                    Ok(embeddings) if embeddings.len() == records.len() => embeddings
                        .into_iter()
                        .map(|embedding| (!embedding.is_empty()).then_some(embedding))
                        .collect::<Vec<_>>(),
                    Ok(embeddings) => {
                        tracing::warn!(
                            expected = records.len(),
                            actual = embeddings.len(),
                            "structured Memory reindex embedder returned wrong number of embeddings"
                        );
                        vec![None; records.len()]
                    }
                    Err(e) => {
                        tracing::warn!("Failed to embed structured memory during reindex: {e}");
                        vec![None; records.len()]
                    }
                }
            } else {
                vec![None; records.len()]
            }
        } else {
            vec![None; records.len()]
        };

        let docs = records
            .iter()
            .zip(embeddings)
            .map(|(record, embedding)| {
                let mut document = structured_record_to_document(record, embedding);
                if let Some(embedder) = embedder.as_ref() {
                    document.metadata["embedding_model"] =
                        serde_json::json!(embedder.model_id());
                }
                document
            })
            .collect::<Vec<_>>();

        match vec_store_mutex.lock() {
            Ok(mut store) => {
                store
                    .clear()
                    .map_err(|e| AgentError::memory(format!("clear memory vec index: {e}")))?;
                store
                    .batch_upsert(&docs)
                    .map_err(|e| AgentError::memory(format!("rebuild memory vec index: {e}")))?;
            }
            Err(e) => {
                return Err(AgentError::memory(format!(
                    "lock vec store for memory reindex: {e}"
                )));
            }
        }

        Ok(records.len())
    }
}
