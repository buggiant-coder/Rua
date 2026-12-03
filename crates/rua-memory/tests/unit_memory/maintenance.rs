use rua_memory::{IssueSeverity, RepairIssue, RepairPlan};

#[test]
fn repair_plan_serializes_issues_with_snake_case_severity() {
    let plan = RepairPlan::new(vec![
        RepairIssue {
            description: "memory.db is not readable: disk I/O error".to_string(),
            severity: IssueSeverity::Critical,
            fix: "Restore the canonical Structured Memory store".to_string(),
        },
        RepairIssue {
            description: "derived vector index is out of date".to_string(),
            severity: IssueSeverity::High,
            fix: "Rebuild the derived Memory index".to_string(),
        },
    ]);

    assert_eq!(plan.estimated_duration_ms, 1000);

    let value = serde_json::to_value(&plan).expect("serialize repair plan");
    assert_eq!(value["issues"][0]["severity"], "critical");
    assert_eq!(value["issues"][1]["severity"], "high");

    let round_trip: RepairPlan = serde_json::from_value(value).expect("deserialize repair plan");
    assert_eq!(round_trip.issues.len(), 2);
    assert_eq!(round_trip.estimated_duration_ms, 1000);
}
