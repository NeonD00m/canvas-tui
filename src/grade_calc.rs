#![allow(dead_code)] // Pure grade calculation implemented in Commit 5.

use crate::models::grades::{DraftScore, GradeMode, GradeReport, GradebookData, WhatIfGradebook};

pub fn calculate(
    _data: &GradebookData,
    _mode: GradeMode,
    _overrides: Option<&WhatIfGradebook>,
    _draft: Option<DraftScore>,
) -> GradeReport {
    GradeReport {
        percent: None,
        groups: Vec::new(),
    }
}
