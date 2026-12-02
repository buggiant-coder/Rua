use agent_types::TokenUsage;
use chrono::{TimeZone, Utc};
use rua_contract::{UsageRecordMetadata, UsageRecorder};
use rua_usage::{TokenUsageFilter, UsageApplyOutcome, UsageLedger};

fn usage() -> TokenUsage {
    TokenUsage {
        prompt_tokens: 120,
        completion_tokens: 30,
        reasoning_tokens: Some(10),
        cached_tokens: Some(5),
        cache_write_tokens: Some(2),
        ..Default::default()
    }
}

#[tokio::test]
async fn persists_compact_usage_and_deduplicates_usage_id() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = UsageLedger::open(temp.path()).unwrap();
    let started = Utc.with_ymd_and_hms(2026, 8, 27, 12, 0, 0).unwrap();
    let finished = Utc.with_ymd_and_hms(2026, 8, 27, 12, 0, 1).unwrap();
    let mut metadata = UsageRecordMetadata {
        usage_id: Some("same-call".into()),
        agent_id: Some("agent-1".into()),
        ..Default::default()
    };
    metadata.extra.insert(
        "rua_model_call_context".into(),
        serde_json::Value::String("x".repeat(1_000_000)),
    );

    ledger
        .record_usage(
            "openai",
            "gpt-test",
            &usage(),
            started,
            finished,
            metadata.clone(),
        )
        .await;
    ledger
        .record_usage("openai", "gpt-test", &usage(), started, finished, metadata)
        .await;

    let reopened = UsageLedger::open(temp.path()).unwrap();
    let summary = reopened.query(&TokenUsageFilter::default()).unwrap();
    assert_eq!(summary.total_calls, 1);
    assert_eq!(
        summary.total_prompt_tokens + summary.total_completion_tokens,
        150
    );
    assert!(std::fs::metadata(reopened.database_path()).unwrap().len() < 200_000);
}

#[tokio::test]
async fn filters_and_aggregates_records() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = UsageLedger::open(temp.path()).unwrap();
    for (id, provider, model, day) in [
        ("one", "openai", "gpt", 26),
        ("two", "openai", "gpt", 27),
        ("three", "anthropic", "claude", 27),
    ] {
        let at = Utc.with_ymd_and_hms(2026, 8, day, 12, 0, 0).unwrap();
        ledger
            .record_usage(
                provider,
                model,
                &usage(),
                at,
                at,
                UsageRecordMetadata {
                    usage_id: Some(id.into()),
                    ..Default::default()
                },
            )
            .await;
    }

    let summary = ledger
        .query(&TokenUsageFilter {
            start_date: Some("2026-08-27".into()),
            end_date: Some("2026-08-27".into()),
            provider_id: Some("openai".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(summary.total_calls, 1);
    assert_eq!(summary.by_model["openai:gpt"].model, "gpt");
    assert_eq!(summary.by_date["2026-08-27"].call_count, 1);
}

#[tokio::test]
async fn exported_facts_merge_idempotently_and_reject_a_reused_key() {
    let source = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let ledger = UsageLedger::open(source.path()).unwrap();
    let at = Utc.with_ymd_and_hms(2026, 8, 27, 12, 0, 0).unwrap();
    ledger
        .record_usage(
            "openai",
            "gpt",
            &usage(),
            at,
            at,
            UsageRecordMetadata {
                usage_id: Some("device-a:call-1".into()),
                chat_id: Some("chat-1".into()),
                ..Default::default()
            },
        )
        .await;

    let facts = ledger.export_facts().unwrap();
    assert_eq!(facts.len(), 1);
    let target_ledger = UsageLedger::open(target.path()).unwrap();
    assert_eq!(
        target_ledger.apply_fact(&facts[0]).unwrap(),
        UsageApplyOutcome::Inserted
    );
    assert_eq!(
        target_ledger.apply_fact(&facts[0]).unwrap(),
        UsageApplyOutcome::Duplicate
    );
    let mut changed = facts[0].clone();
    changed.prompt_tokens += 1;
    assert_eq!(
        target_ledger.apply_fact(&changed).unwrap(),
        UsageApplyOutcome::Conflict
    );
    assert_eq!(
        target_ledger
            .query(&TokenUsageFilter::default())
            .unwrap()
            .total_calls,
        1
    );
}
