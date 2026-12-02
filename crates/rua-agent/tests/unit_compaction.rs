//! Context-compaction behaviour that remains on the production paths:
//! deterministic overflow detection and History Replacement generation.

#[path = "unit_compaction/history_replacement_generation.rs"]
mod history_replacement_generation;
#[path = "unit_compaction/reactive_compaction.rs"]
mod reactive_compaction;
