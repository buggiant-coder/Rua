//! Diagnosis report types for the Memory maintenance HTTP projections.
//!
//! The live `MemoryManager` owns the canonical Structured store and the
//! derived vector index. This module intentionally contains no database
//! discovery, opening, repair or backup logic: it only describes what the
//! runtime owner found so the HTTP layer can project it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairPlan {
    pub issues: Vec<RepairIssue>,
    pub estimated_duration_ms: u64,
}

impl RepairPlan {
    pub fn new(issues: Vec<RepairIssue>) -> Self {
        Self {
            issues,
            estimated_duration_ms: 1000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairIssue {
    pub description: String,
    pub severity: IssueSeverity,
    pub fix: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSeverity {
    Low,
    Medium,
    High,
    Critical,
}
