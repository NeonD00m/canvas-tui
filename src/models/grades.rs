use std::collections::BTreeMap;
use std::ops::Range;

use chrono::{DateTime, Utc};

use crate::models::common::Id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GradeMode {
    #[default]
    GradedOnly,
    AllEligible,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weighting {
    Points,
    AssignmentGroups,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregatePolicy {
    Enabled,
    TotalsHidden,
    WeightedGradingPeriods,
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DropRules {
    pub lowest: u16,
    pub highest: u16,
    pub never_drop: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GradeGroup {
    pub id: Id,
    pub name: Box<str>,
    pub weight_pct: f64,
    pub rules: DropRules,
    pub rows: Range<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GradeRow {
    pub assignment: Id,
    pub title: Box<str>,
    pub due_at: Option<DateTime<Utc>>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub possible: Option<f64>,
    pub score: Option<f64>, // Visible actual score. Some(0.0) is graded.
    pub excused: bool,
    pub eligible: bool,
    pub pending_review: bool,
    pub status: Box<str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GradebookData {
    pub course: Id,
    pub weighting: Weighting,
    pub aggregate: AggregatePolicy,
    pub canvas_current_pct: Option<f64>,
    pub canvas_final_pct: Option<f64>,
    pub groups: Vec<GradeGroup>,
    pub rows: Vec<GradeRow>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct WhatIfGradebook {
    pub overrides: BTreeMap<(Id, Id), f64>, // (course, assignment)
    pub modes: BTreeMap<Id, GradeMode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoreEditor {
    pub course: Id,
    pub assignment: Id,
    pub input: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DraftScore {
    pub assignment: Id,
    pub value: Option<f64>, // None previews clearing the committed override.
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupResult {
    pub id: Id,
    pub earned: f64,
    pub possible: f64,
    pub percent: Option<f64>,
    pub dropped: Vec<Id>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GradeReport {
    pub percent: Option<f64>,
    pub groups: Vec<GroupResult>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GradeView {
    pub data: GradebookData,
    pub actual: GradeReport,
    pub projected: GradeReport,
}
