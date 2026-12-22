use chrono::{DateTime, Utc};

use crate::models::common::{ApiResult, Id};
use crate::models::document::TextDocument;

#[derive(Debug, Clone, PartialEq)]
pub struct AssignmentRow {
    pub id: Id,
    pub assignment_group_id: Option<Id>,
    pub position: Option<i64>,
    pub name: Box<str>,
    pub due_at: Option<DateTime<Utc>>,
    pub lock_at: Option<DateTime<Utc>>,
    pub unlock_at: Option<DateTime<Utc>>,
    pub points_possible: Option<f64>,
    pub published: Option<bool>,
    pub omit_from_final_grade: bool,
    pub submission_types: Vec<Box<str>>,
    pub submission: Option<SubmissionSummary>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubmissionSummary {
    pub attempt: Option<u32>,
    pub workflow_state: Box<str>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub graded_at: Option<DateTime<Utc>>,
    pub score: Option<f64>,
    pub grade: Option<Box<str>>,
    pub late: bool,
    pub missing: bool,
    pub excused: bool,
    pub grade_matches_current_submission: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RubricRating {
    pub id: Box<str>,
    pub description: Box<str>,
    pub long_description: Option<Box<str>>,
    pub points: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RubricCriterion {
    pub id: Box<str>,
    pub description: Box<str>,
    pub long_description: Option<Box<str>>,
    pub points: Option<f64>,
    pub criterion_use_range: bool,
    pub ratings: Vec<RubricRating>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RubricVisibility {
    pub hide_points: bool,
    pub hide_score_total: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RubricAssessment {
    pub criterion_id: Box<str>,
    pub rating_id: Option<Box<str>>,
    pub points: Option<f64>,
    pub comments: Option<Box<str>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssignmentDetail {
    pub id: Id,
    pub assignment_group_id: Option<Id>,
    pub name: Box<str>,
    pub description_html: Option<Box<str>>,
    #[cfg(feature = "mcp")]
    pub description_truncated: bool,
    pub due_at: Option<DateTime<Utc>>,
    pub lock_at: Option<DateTime<Utc>>,
    pub unlock_at: Option<DateTime<Utc>>,
    pub points_possible: Option<f64>,
    pub locked_for_user: bool,
    pub lock_explanation: Option<Box<str>>,
    pub submission: Option<SubmissionSummary>,
    pub rubric: Vec<RubricCriterion>,
    pub rubric_visibility: RubricVisibility,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubmissionAttempt {
    pub attempt: Option<u32>,
    pub workflow_state: Box<str>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub graded_at: Option<DateTime<Utc>>,
    pub score: Option<f64>,
    pub grade: Option<Box<str>>,
    pub late: bool,
    pub missing: bool,
    pub excused: bool,
    pub grade_matches_current_submission: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubmissionDetail {
    pub current: SubmissionSummary,
    /// `None` when the API omitted `submission_history`; `Some(vec![])` when explicitly empty.
    pub history: Option<Vec<SubmissionAttempt>>,
    pub rubric_assessment: Vec<RubricAssessment>,
}

#[derive(Debug)]
pub struct AssignmentView {
    pub detail: AssignmentDetail,
    pub description: TextDocument,
    pub submission: ApiResult<SubmissionDetail>,
}
