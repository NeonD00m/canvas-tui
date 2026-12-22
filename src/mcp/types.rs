use chrono::{DateTime, Utc};
use rmcp::model::CallToolResult;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::parse_id;
use crate::api::assignments::{McpRubricFeedback, McpSubmissionComment};
use crate::api::grades::{McpAssignmentGrade, McpPostedGrade};
use crate::models::common::Id;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PageInput {
    /// Continuation token from the same tool, if any.
    pub cursor: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct CoursePage {
    /// Canvas course ID as a decimal string.
    pub course_id: String,
    /// Continuation token from this tool and course, if any.
    pub cursor: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PlannerInput {
    /// Inclusive RFC 3339 start timestamp with time zone.
    pub start: String,
    /// Exclusive RFC 3339 end timestamp with time zone, at most 31 days after start.
    pub end: String,
    /// Continuation token from this tool and date range, if any.
    pub cursor: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct AssignmentKey {
    /// Canvas course ID as a decimal string.
    pub course_id: String,
    /// Canvas assignment ID as a decimal string.
    pub assignment_id: String,
}

impl AssignmentKey {
    pub fn ids(&self) -> Result<(Id, Id), CallToolResult> {
        Ok((
            parse_id(&self.course_id, "course_id")?,
            parse_id(&self.assignment_id, "assignment_id")?,
        ))
    }
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Paged<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct CourseItem {
    pub course_id: String,
    pub title: Box<str>,
    pub course_code: Box<str>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct AssignmentItem {
    pub assignment_id: String,
    pub title: Box<str>,
    pub due_at: Option<DateTime<Utc>>,
    pub unlock_at: Option<DateTime<Utc>>,
    pub lock_at: Option<DateTime<Utc>>,
    pub submission_status: Option<Box<str>>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Upcoming {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub items: Vec<PlannerItem>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct PlannerItem {
    pub course_id: String,
    pub course_title: Box<str>,
    pub assignment_id: String,
    pub title: Box<str>,
    pub due_at: Option<DateTime<Utc>>,
    pub planner_at: Option<DateTime<Utc>>,
    pub status: Box<str>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Assignment {
    pub course_id: String,
    pub assignment_id: String,
    pub title: Box<str>,
    pub due_at: Option<DateTime<Utc>>,
    pub unlock_at: Option<DateTime<Utc>>,
    pub lock_at: Option<DateTime<Utc>>,
    pub locked_for_user: bool,
    pub description: Option<String>,
    pub description_truncated: bool,
    pub assignment_url: String,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Grades {
    pub course_id: String,
    pub current_percent: Option<f64>,
    pub final_percent: Option<f64>,
    pub totals_hidden: bool,
    pub quantitative_data_restricted: bool,
    pub items: Vec<GradeItem>,
    pub next_cursor: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct GradeItem {
    pub assignment_id: String,
    pub title: Box<str>,
    pub due_at: Option<DateTime<Utc>>,
    pub points_possible: Option<f64>,
    pub grade: PostedGrade,
}

impl From<McpAssignmentGrade> for GradeItem {
    fn from(assignment: McpAssignmentGrade) -> Self {
        Self {
            assignment_id: assignment.assignment.to_string(),
            title: assignment.title,
            due_at: assignment.due_at,
            points_possible: assignment.possible,
            grade: assignment.grade.into(),
        }
    }
}

#[derive(Serialize, JsonSchema)]
pub(super) struct PostedGrade {
    pub score: Option<f64>,
    pub grade: Option<Box<str>>,
    pub posted_at: Option<DateTime<Utc>>,
    pub attempt: Option<u32>,
    pub grade_matches_current_submission: Option<bool>,
}

impl From<McpPostedGrade> for PostedGrade {
    fn from(grade: McpPostedGrade) -> Self {
        Self {
            score: grade.score,
            grade: grade.grade,
            posted_at: grade.posted_at,
            attempt: grade.attempt,
            grade_matches_current_submission: grade.grade_matches_current_submission,
        }
    }
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Feedback {
    pub course_id: String,
    pub assignment_id: String,
    pub assignment_url: String,
    pub title: Box<str>,
    pub quantitative_data_restricted: bool,
    pub grade: PostedGrade,
    pub comments: Option<Vec<Comment>>,
    pub comments_truncated: bool,
    pub rubric: Option<Vec<RubricFeedback>>,
    pub rubric_truncated: bool,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct Comment {
    pub text: Box<str>,
    pub created_at: Option<DateTime<Utc>>,
    pub attempt: Option<u32>,
}

impl From<McpSubmissionComment> for Comment {
    fn from(comment: McpSubmissionComment) -> Self {
        Self {
            text: comment.text,
            created_at: comment.created_at,
            attempt: comment.attempt,
        }
    }
}

#[derive(Serialize, JsonSchema)]
pub(super) struct RubricFeedback {
    pub criterion_id: Box<str>,
    pub criterion: Option<Box<str>>,
    pub rating: Option<Box<str>>,
    pub points: Option<f64>,
    pub comment: Option<Box<str>>,
}

impl From<McpRubricFeedback> for RubricFeedback {
    fn from(feedback: McpRubricFeedback) -> Self {
        Self {
            criterion_id: feedback.criterion_id,
            criterion: feedback.criterion,
            rating: feedback.rating,
            points: feedback.points,
            comment: feedback.comment,
        }
    }
}
