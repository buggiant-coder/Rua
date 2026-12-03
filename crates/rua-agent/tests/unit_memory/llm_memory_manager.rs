use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rua_agent::context_manager::{
    ContextManager, ContextSummaryRequest, HistoryReplacementGenerationRequest,
    HistoryReplacementGenerationResult, SummaryContextManager,
};
use rua_agent::error::AgentError;
use rua_agent::memory_manager::{
    LlmMemoryManager, MemoryKind, MemoryManager, MemoryRecordStatus, MemoryScope,
    MemorySearchRequest, MemoryWriteRequest,
};

#[derive(Default)]
struct StubSummaryGenerator {
    models: Mutex<Vec<Option<rua_session::CheckpointModelIdentity>>>,
    history_replacement_models: Mutex<Vec<Option<rua_session::CheckpointModelIdentity>>>,
}

#[async_trait]
impl rua_agent::compaction::SummaryGenerator for StubSummaryGenerator {
    async fn summarize(
        &self,
        messages: &[agent_types::ModelDialogueItem],
        _previous_summary: Option<&str>,
        max_tokens: Option<usize>,
        model: Option<&rua_session::CheckpointModelIdentity>,
    ) -> Result<String, AgentError> {
        self.models.lock().unwrap().push(model.cloned());
        Ok(format!(
            "summary(max={max_tokens:?}): {}",
            messages
                .iter()
                .map(agent_types::ModelDialogueItem::text_content)
                .collect::<Vec<_>>()
                .join(" | ")
        ))
    }

    async fn generate_history_replacement(
        &self,
        request: &HistoryReplacementGenerationRequest,
    ) -> Result<HistoryReplacementGenerationResult, AgentError> {
        self.history_replacement_models
            .lock()
            .unwrap()
            .push(Some(request.model.clone()));
        Ok(HistoryReplacementGenerationResult {
            digest: format!("replacement(max={})", request.max_tokens),
            finish_reason: "stop".to_string(),
            usage: None,
        })
    }
}

fn summary_gen() -> Arc<dyn rua_agent::compaction::SummaryGenerator> {
    Arc::new(StubSummaryGenerator::default())
}

fn vecstore_manager() -> LlmMemoryManager {
    let structured_store =
        rua_memory::StructuredMemoryStore::open_in_memory().expect("structured store");
    let store =
        sqlite_vecstore::VecStore::open_in_memory(sqlite_vecstore::VecStoreConfig::default())
            .expect("in-memory vecstore");
    let embedder: Arc<dyn rua_memory::Embedder> = Arc::new(rua_memory::MockEmbedder::new(32));
    LlmMemoryManager::new()
        .with_structured_memory_store(structured_store)
        .with_vec_store(store, embedder)
}

async fn write_test_memory(manager: &LlmMemoryManager, agent_id: &str, content: &str) -> String {
    manager
        .memory_write(MemoryWriteRequest {
            title: "Test memory".into(),
            agent_id: agent_id.to_string(),
            kind: MemoryKind::ProjectFact,
            scope: MemoryScope::Project,
            content: content.to_string(),
            confidence: Some(0.9),
            importance: Some(0.8),
            ttl_days: None,
            labels: vec![],
            search_terms: vec![],
            evidence: None,
            metadata: serde_json::Value::Null,
        })
        .await
        .expect("memory write")
        .record
        .expect("record")
        .id
        .to_string()
}

#[tokio::test]
async fn summarize_context_delegates_without_an_output_token_limit() {
    let generator = Arc::new(StubSummaryGenerator::default());
    let manager = SummaryContextManager::new(generator.clone());
    let model = rua_session::CheckpointModelIdentity {
        provider: "provider-a".into(),
        model: "model-a".into(),
    };

    let result = manager
        .summarize_context(ContextSummaryRequest {
            session_id: "s1".into(),
            agent_id: "a1".into(),
            messages: vec![agent_types::ModelDialogueItem::text(
                agent_types::Role::User,
                "database migration plan",
            )],
            previous_summary: None,
            max_tokens: None,
            model: Some(model.clone()),
            model_call_context: None,
        })
        .await
        .expect("summary");

    assert_eq!(result.summary, "summary(max=None): database migration plan");
    assert_eq!(generator.models.lock().unwrap().as_slice(), &[Some(model)]);
}

#[tokio::test]
async fn summarize_context_forwards_an_output_token_limit() {
    let generator = Arc::new(StubSummaryGenerator::default());
    let manager = SummaryContextManager::new(generator);

    let result = manager
        .summarize_context(ContextSummaryRequest {
            session_id: "s1".into(),
            agent_id: "a1".into(),
            messages: vec![agent_types::ModelDialogueItem::text(
                agent_types::Role::User,
                "bounded summary",
            )],
            previous_summary: None,
            max_tokens: Some(4_096),
            model: None,
            model_call_context: None,
        })
        .await
        .expect("summary");

    assert_eq!(result.summary, "summary(max=Some(4096)): bounded summary");
}

#[tokio::test]
async fn history_replacement_delegates_with_active_chat_model_and_4k_budget() {
    let generator = Arc::new(StubSummaryGenerator::default());
    let manager = SummaryContextManager::new(generator.clone());
    let model = rua_session::CheckpointModelIdentity {
        provider: "provider-a".into(),
        model: "model-a".into(),
    };

    let result = manager
        .generate_history_replacement(HistoryReplacementGenerationRequest {
            session_id: "s1".into(),
            agent_id: "a1".into(),
            turn_id: "turn-1".into(),
            source_block_id: "hr-block-1".into(),
            usage_id: "usage-1".into(),
            source_content: "tool trace".into(),
            max_tokens: 4096,
            model: model.clone(),
            model_call_context: None,
        })
        .await
        .expect("history replacement");

    assert_eq!(result.digest, "replacement(max=4096)");
    assert_eq!(
        generator
            .history_replacement_models
            .lock()
            .unwrap()
            .as_slice(),
        &[Some(model)]
    );
}

#[tokio::test]
async fn summarize_context_does_not_derive_an_output_budget_from_context_settings() {
    let manager = SummaryContextManager::new(summary_gen());

    let result = manager
        .summarize_context(ContextSummaryRequest {
            session_id: "s1".into(),
            agent_id: "a1".into(),
            messages: vec![agent_types::ModelDialogueItem::text(
                agent_types::Role::User,
                "database migration plan",
            )],
            previous_summary: None,
            max_tokens: None,
            model: None,
            model_call_context: None,
        })
        .await
        .expect("summary");

    assert_eq!(result.summary, "summary(max=None): database migration plan");
}

#[tokio::test]
async fn summary_generation_ignores_disabled_context_compaction_switch() {
    let manager = SummaryContextManager::new(summary_gen());

    let summarized = manager
        .summarize_context(ContextSummaryRequest {
            session_id: "s1".into(),
            agent_id: "a1".into(),
            messages: vec![agent_types::ModelDialogueItem::text(
                agent_types::Role::User,
                "database migration plan",
            )],
            previous_summary: None,
            max_tokens: None,
            model: None,
            model_call_context: None,
        })
        .await
        .expect("summary");
    assert!(
        !summarized.summary.is_empty(),
        "summary generation must not inherit a stale workspace compaction switch"
    );
}

#[tokio::test]
async fn context_summary_is_independent_of_memory_store_availability() {
    let generator = Arc::new(StubSummaryGenerator::default());
    let context_manager = SummaryContextManager::new(generator);

    // No structured store is attached: durable Memory writes are rejected, but
    // context projection must still summarize through its own owner.
    let memory = LlmMemoryManager::new();
    let write = memory
        .memory_write(MemoryWriteRequest {
            title: "Rejected memory".into(),
            agent_id: "a1".into(),
            kind: MemoryKind::ProjectFact,
            scope: MemoryScope::Project,
            content: "no canonical store".into(),
            confidence: None,
            importance: None,
            ttl_days: None,
            labels: vec![],
            search_terms: vec![],
            evidence: None,
            metadata: serde_json::Value::Null,
        })
        .await
        .expect("memory write outcome");
    assert!(write.rejected, "memory without canonical store must reject writes");

    let result = context_manager
        .summarize_context(ContextSummaryRequest {
            session_id: "s1".into(),
            agent_id: "a1".into(),
            messages: vec![agent_types::ModelDialogueItem::text(
                agent_types::Role::User,
                "context survives memory failure",
            )],
            previous_summary: None,
            max_tokens: None,
            model: None,
            model_call_context: None,
        })
        .await
        .expect("summary without memory store");

    assert_eq!(
        result.summary,
        "summary(max=None): context survives memory failure"
    );
}

#[tokio::test]
async fn structured_memory_search_honors_top_k_and_health_reports_document_count() {
    let manager = vecstore_manager();

    for i in 0..4 {
        write_test_memory(
            &manager,
            "a1",
            &format!("PostgreSQL migration checkpoint {i}"),
        )
        .await;
    }

    let health = manager.health_check().await.expect("health");
    assert!(health.healthy);
    assert_eq!(health.document_count, 4);
    assert!(health.issues.is_empty());

    let hits = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "PostgreSQL migration".into(),
            agent_id: "a1".into(),
            top_k: 2,
        })
        .await
        .expect("search");

    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|hit| hit
        .metadata
        .get("id")
        .and_then(|v| v.as_str())
        .is_some_and(|id| id.starts_with("mem_"))));
    assert!(hits
        .iter()
        .all(|hit| hit.content.contains("PostgreSQL migration checkpoint")));
}

#[tokio::test]
async fn delete_memory_removes_vecstore_document_and_search_result_by_id() {
    let manager = vecstore_manager();

    let memory_id = write_test_memory(&manager, "a1", "Delete contract marker alpha").await;

    let before = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "Delete contract marker alpha".into(),
            agent_id: "a1".into(),
            top_k: 1,
        })
        .await
        .expect("search before delete");
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].content, "Delete contract marker alpha");

    assert!(manager
        .delete_memory(&memory_id)
        .await
        .expect("delete existing memory"));
    assert!(!manager
        .delete_memory(&memory_id)
        .await
        .expect("delete missing memory"));

    let health = manager.health_check().await.expect("health after delete");
    assert_eq!(health.document_count, 0);

    let after = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "Delete contract marker alpha".into(),
            agent_id: "a1".into(),
            top_k: 10,
        })
        .await
        .expect("search after delete");
    assert!(after.is_empty(), "deleted memory should not be searchable");
}

#[tokio::test]
async fn manager_without_structured_store_reports_memory_unavailable() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let manager = LlmMemoryManager::new();

    let error = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "no canonical store".into(),
            agent_id: "a1".into(),
            top_k: 10,
        })
        .await
        .expect_err("search without canonical store must not look like an empty Memory");
    assert!(
        error.to_string().contains("Memory unavailable"),
        "search must report canonical Memory unavailable: {error}"
    );

    let health = manager.health_check().await.expect("health");
    assert!(!health.healthy, "missing canonical store must not be healthy");
    assert_eq!(health.document_count, 0);
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.contains("Memory unavailable")),
        "health must explain why Memory is unavailable: {health:?}"
    );

    assert!(
        manager.memory_list("a1").await.is_err(),
        "listing without canonical store must fail explicitly"
    );
    assert!(
        manager.reindex(tmp.path()).await.is_err(),
        "reindex without canonical store must fail instead of clearing derived state"
    );
    assert!(
        manager.delete_memory("mem_missing").await.is_err(),
        "delete without canonical store must fail instead of touching derived state"
    );
}

#[tokio::test]
async fn reindex_ignores_removed_memory_markdown_and_removes_stale_docs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let workspace = tmp.path();
    let daily_dir = workspace.join("MEMORY");
    tokio::fs::create_dir_all(&daily_dir)
        .await
        .expect("create MEMORY dir");
    tokio::fs::write(
        workspace.join("MEMORY.md"),
        "# Memory\n\n## User Preferences\n\npineappletoken prefers compact answers.\n\n## Empty\n\n<!-- intentionally empty -->\n\n## Project Facts\n\nrustmemoryreindex tracks source markdown.\n",
    )
    .await
    .expect("write MEMORY.md");
    tokio::fs::write(
        daily_dir.join("2026-06-16.md"),
        "# Daily\n\n## Decisions\n\ndailyguavatoken moved reindex to derived vecstore data.\n",
    )
    .await
    .expect("write daily memory");

    let manager = LlmMemoryManager::new().with_structured_memory_store(
        rua_memory::StructuredMemoryStore::open_in_memory().expect("structured store"),
    );

    assert_eq!(
        manager.reindex(workspace).await.expect("reindex workspace"),
        0
    );

    let health = manager.health_check().await.expect("health after reindex");
    assert_eq!(health.document_count, 0);

    let memory_hits = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "pineappletoken".into(),
            agent_id: "a1".into(),
            top_k: 5,
        })
        .await
        .expect("search removed MEMORY.md item");
    assert!(
        memory_hits.is_empty(),
        "Removed Memory Markdown must not be reindexed into long-term Memory"
    );

    let daily_hits = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "dailyguavatoken".into(),
            agent_id: "a1".into(),
            top_k: 5,
        })
        .await
        .expect("search daily item");
    assert!(
        daily_hits.is_empty(),
        "Removed daily Memory Markdown must not be reindexed into long-term Memory"
    );
}

#[tokio::test]
async fn stale_vec_document_without_canonical_record_is_not_returned_by_search() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let vec_path = tmp.path().join("memory_vec.db");
    {
        let seed = sqlite_vecstore::VecStore::open(
            &vec_path,
            sqlite_vecstore::VecStoreConfig::default(),
        )
        .expect("seed vec store");
        seed.upsert(&sqlite_vecstore::Document {
            id: "mem_ghost".into(),
            content: "ghostvector orphan content".into(),
            metadata: serde_json::json!({"id": "mem_ghost"}),
            embedding: None,
        })
        .expect("seed stale vector document");
    }

    let embedder: Arc<dyn rua_memory::Embedder> = Arc::new(rua_memory::NullEmbedder);
    let manager = LlmMemoryManager::new()
        .with_structured_memory_store(
            rua_memory::StructuredMemoryStore::open_in_memory().expect("structured store"),
        )
        .with_vec_store(
            sqlite_vecstore::VecStore::open(
                &vec_path,
                sqlite_vecstore::VecStoreConfig::default(),
            )
            .expect("vec store"),
            embedder,
        );

    let hits = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "ghostvector".into(),
            agent_id: "a1".into(),
            top_k: 10,
        })
        .await
        .expect("search");

    assert!(
        hits.is_empty(),
        "derived vector documents without a canonical record must not be returned: {hits:#?}"
    );
}

#[tokio::test]
async fn search_reflects_canonical_deletion_even_when_vec_document_is_stale() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let structured_path = tmp.path().join("memory.db");
    let vec_path = tmp.path().join("memory_vec.db");

    let embedder: Arc<dyn rua_memory::Embedder> = Arc::new(rua_memory::NullEmbedder);
    let manager = LlmMemoryManager::new()
        .with_structured_memory_store(
            rua_memory::StructuredMemoryStore::open(&structured_path).expect("structured store"),
        )
        .with_vec_store(
            sqlite_vecstore::VecStore::open(
                &vec_path,
                sqlite_vecstore::VecStoreConfig::default(),
            )
            .expect("vec store"),
            embedder,
        );
    let memory_id = write_test_memory(&manager, "a1", "Canonical deletion marker zulu").await;

    // Delete through a second canonical connection, leaving the derived vector
    // document in place so search must re-check canonical state.
    let canonical =
        rua_memory::StructuredMemoryStore::open(&structured_path).expect("canonical store");
    canonical
        .set_status(
            &rua_memory::MemoryId::new(memory_id),
            MemoryRecordStatus::Deleted,
        )
        .expect("mark canonical record deleted");
    drop(canonical);

    let hits = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "Canonical deletion marker zulu".into(),
            agent_id: "a1".into(),
            top_k: 10,
        })
        .await
        .expect("search");

    assert!(
        hits.is_empty(),
        "deleted canonical records must not surface through a stale vector document: {hits:#?}"
    );
}

#[tokio::test]
async fn delete_without_canonical_store_keeps_derived_vec_document() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let vec_path = tmp.path().join("memory_vec.db");
    {
        let seed = sqlite_vecstore::VecStore::open(
            &vec_path,
            sqlite_vecstore::VecStoreConfig::default(),
        )
        .expect("seed vec store");
        seed.upsert(&sqlite_vecstore::Document {
            id: "mem_vec_only".into(),
            content: "vec only content".into(),
            metadata: serde_json::json!({"id": "mem_vec_only"}),
            embedding: None,
        })
        .expect("seed vector document");
    }

    let embedder: Arc<dyn rua_memory::Embedder> = Arc::new(rua_memory::NullEmbedder);
    let manager = LlmMemoryManager::new().with_vec_store(
        sqlite_vecstore::VecStore::open(&vec_path, sqlite_vecstore::VecStoreConfig::default())
            .expect("vec store"),
        embedder,
    );

    let error = manager
        .delete_memory("mem_vec_only")
        .await
        .expect_err("delete must fail when canonical Memory is unavailable");
    assert!(
        error.to_string().contains("Memory unavailable"),
        "delete must report canonical Memory unavailable: {error}"
    );

    let reopened =
        sqlite_vecstore::VecStore::open(&vec_path, sqlite_vecstore::VecStoreConfig::default())
            .expect("reopen vec store");
    assert_eq!(
        reopened.count().expect("vec document count"),
        1,
        "canonical-unavailable delete must not delete the derived vector document"
    );
}

#[tokio::test]
async fn health_reports_stale_derived_index_and_repair_restores_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let vec_path = tmp.path().join("memory_vec.db");
    {
        let seed = sqlite_vecstore::VecStore::open(
            &vec_path,
            sqlite_vecstore::VecStoreConfig::default(),
        )
        .expect("seed vec store");
        seed.upsert(&sqlite_vecstore::Document {
            id: "mem_stale".into(),
            content: "stale derived content".into(),
            metadata: serde_json::json!({"id": "mem_stale"}),
            embedding: None,
        })
        .expect("seed stale vector document");
    }

    let embedder: Arc<dyn rua_memory::Embedder> = Arc::new(rua_memory::NullEmbedder);
    let manager = LlmMemoryManager::new()
        .with_structured_memory_store(
            rua_memory::StructuredMemoryStore::open_in_memory().expect("structured store"),
        )
        .with_vec_store(
            sqlite_vecstore::VecStore::open(
                &vec_path,
                sqlite_vecstore::VecStoreConfig::default(),
            )
            .expect("vec store"),
            embedder,
        )
        .with_vec_index_path(&vec_path);

    let health = manager.health_check().await.expect("health");
    assert!(
        !health.healthy,
        "a derived index with documents but no canonical records must not report healthy: {health:?}"
    );
    assert_eq!(health.document_count, 0);
    assert!(
        health.index_size_bytes > 0,
        "health must report the real derived index size instead of a fixed zero: {health:?}"
    );
    assert!(
        health.issues.iter().any(|issue| issue.contains("out of date")),
        "health must report the stale derived index: {health:?}"
    );

    let plan = manager.diagnose().await.expect("diagnose");
    assert!(!plan.issues.is_empty());
    assert!(plan.issues.iter().any(|issue| {
        issue.description.contains("out of date")
            && matches!(issue.severity, rua_memory::IssueSeverity::High)
    }));

    let actions = manager.repair().await.expect("repair");
    assert!(
        actions.iter().any(|action| action.contains("vector")),
        "repair must report rebuilding the derived vector index: {actions:?}"
    );

    let health = manager.health_check().await.expect("health after repair");
    assert!(health.healthy, "repair must restore a healthy Memory: {health:?}");
    assert_eq!(health.document_count, 0);
    assert!(health.issues.is_empty(), "repair must clear stale index issues: {health:?}");
}

#[tokio::test]
async fn repair_preserves_canonical_memory_records_while_rebuilding_derived_index() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let structured_path = tmp.path().join("memory.db");
    let vec_path = tmp.path().join("memory_vec.db");

    let embedder: Arc<dyn rua_memory::Embedder> = Arc::new(rua_memory::NullEmbedder);
    let manager = LlmMemoryManager::new()
        .with_structured_memory_store(
            rua_memory::StructuredMemoryStore::open(&structured_path).expect("structured store"),
        )
        .with_vec_store(
            sqlite_vecstore::VecStore::open(
                &vec_path,
                sqlite_vecstore::VecStoreConfig::default(),
            )
            .expect("vec store"),
            embedder,
        )
        .with_vec_index_path(&vec_path);

    let content = "Canonical repair marker omega survives reindex.";
    let memory_id = write_test_memory(&manager, "a1", content).await;

    // Damage the derived index from a second connection while the live
    // manager keeps its handles open.
    {
        let other = sqlite_vecstore::VecStore::open(
            &vec_path,
            sqlite_vecstore::VecStoreConfig::default(),
        )
        .expect("second vec connection");
        other.clear().expect("clear derived vector index");
    }

    let health = manager.health_check().await.expect("health before repair");
    assert!(!health.healthy, "cleared derived index must be reported unhealthy");

    let actions = manager.repair().await.expect("repair");
    assert!(!actions.is_empty());

    let health = manager.health_check().await.expect("health after repair");
    assert!(health.healthy, "repair must restore the derived index: {health:?}");

    let records = manager.memory_list("a1").await.expect("list canonical records");
    assert_eq!(records.len(), 1, "repair must not modify canonical records");
    assert_eq!(records[0].id.to_string(), memory_id);
    assert_eq!(records[0].content, content);

    let hits = manager
        .memory_search(MemorySearchRequest {
            search_mode: rua_config::MemorySearchMode::default(),
            query: "Canonical repair marker omega".into(),
            agent_id: "a1".into(),
            top_k: 5,
        })
        .await
        .expect("search after repair");
    assert!(!hits.is_empty(), "repaired Memory must be searchable again");
}
