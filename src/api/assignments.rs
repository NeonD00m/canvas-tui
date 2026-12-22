use std::fmt;

use chrono::{DateTime, Utc};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::api::client::{
    CanvasClient, build_page_url, deserialize_opt_bool_default_false, deserialize_opt_datetime,
    deserialize_opt_f64, deserialize_opt_id, deserialize_opt_string_bounded, sanitize_bounded,
};
use crate::api::grades::McpPostedGrade;
use crate::limits;
use crate::models::assignment::{
    AssignmentDetail, AssignmentRow, RubricAssessment, RubricCriterion, RubricRating,
    RubricVisibility, SubmissionAttempt, SubmissionDetail, SubmissionSummary,
};
use crate::models::common::{
    ApiError, ApiErrorKind, ApiResult, Id, Page, bounded_sanitized_multiline,
    bounded_sanitized_with_truncation,
};
use crate::state::navigation::PageAt;

/// Maximum retained bytes for rubric long descriptions and assessment comments.
const MAX_RUBRIC_TEXT_BYTES: usize = 4 * 1024;
const MAX_MCP_FEEDBACK_ITEMS: usize = 32;
const MAX_MCP_COMMENT_BYTES: usize = 2 * 1024;

#[derive(Debug)]
pub struct McpAssignmentFeedback {
    pub title: Box<str>,
    pub quantitative_data_restricted: bool,
    pub grade: McpPostedGrade,
    pub comments: Option<Vec<McpSubmissionComment>>,
    pub comments_truncated: bool,
    pub rubric: Option<Vec<McpRubricFeedback>>,
    pub rubric_truncated: bool,
}

#[derive(Debug)]
pub struct McpSubmissionComment {
    pub text: Box<str>,
    pub created_at: Option<DateTime<Utc>>,
    pub attempt: Option<u32>,
}

#[derive(Debug)]
pub struct McpRubricFeedback {
    pub criterion_id: Box<str>,
    pub criterion: Option<Box<str>>,
    pub rating: Option<Box<str>>,
    pub points: Option<f64>,
    pub comment: Option<Box<str>>,
}

impl CanvasClient {
    /// Fetch one page of assignments for `course` with override dates and own submission summary.
    pub async fn assignments(&self, course: Id, at: &PageAt) -> ApiResult<Page<AssignmentRow>> {
        let path = format!("/api/v1/courses/{course}/assignments");
        let fixed_query = [
            ("override_assignment_dates", "true"),
            ("include[]", "submission"),
        ];
        let path_and_query = build_page_url(&path, &fixed_query, at)?;
        let (dtos, links): (Vec<AssignmentRowDto>, _) =
            self.get_json_collection(&path_and_query, &path).await?;

        if dtos.len() > limits::MAX_ROWS_PER_PAGE {
            return Err(ApiError::new(
                ApiErrorKind::Limit,
                "assignment page exceeded row limit; retry with smaller page size",
            ));
        }

        let rows = dtos.into_iter().map(AssignmentRowDto::into_model).collect();
        Ok(Page {
            rows,
            prev: links.prev,
            next: links.next,
        })
    }

    /// Fetch assignment detail including dates, description HTML, lock info, rubric, and own submission.
    pub async fn assignment(&self, course: Id, assignment: Id) -> ApiResult<AssignmentDetail> {
        let path = format!("/api/v1/courses/{course}/assignments/{assignment}");
        let path_and_query =
            format!("{path}?include%5B%5D=submission&override_assignment_dates=true");
        let dto: AssignmentDetailDto = self.get_json_detail(&path_and_query, &path).await?;
        Ok(dto.into_model())
    }

    /// Read grades and published written feedback for the authenticated student's own submission.
    pub async fn mcp_assignment_feedback(
        &self,
        course: Id,
        assignment: Id,
        self_id: Id,
    ) -> ApiResult<McpAssignmentFeedback> {
        let course_visibility = self.student_grade_visibility(course, self_id).await?;
        let path = format!("/api/v1/courses/{course}/assignments/{assignment}");
        let detail: McpFeedbackAssignmentDto = self.get_json_detail(&path, &path).await?;
        if detail.id != assignment {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "Canvas returned a different assignment",
            ));
        }
        let restricted =
            course_visibility.quantitative_data_restricted || detail.restrict_quantitative_data;
        let path = format!("{path}/submissions/{self_id}");
        // Canvas returns published, visible comment text through submission_comments. Reading
        // feedback does not request read-state updates, draft comments, or attachment data.
        let url =
            format!("{path}?include%5B%5D=rubric_assessment&include%5B%5D=submission_comments");
        let feedback: McpSubmissionFeedbackDto = match self.get_json_detail(&url, &path).await {
            Ok(feedback) => feedback,
            Err(error) if error.kind == ApiErrorKind::Missing => {
                McpSubmissionFeedbackDto::default()
            }
            Err(error) => return Err(error),
        };
        feedback.into_feedback(detail, self_id, restricted)
    }

    /// Fetch the current user's submission detail with attempt history and rubric assessment.
    /// Intentionally avoids `include[]=read_status` so reads never mutate Canvas state.
    pub async fn self_submission(
        &self,
        course: Id,
        assignment: Id,
        self_id: Id,
    ) -> ApiResult<SubmissionDetail> {
        let path =
            format!("/api/v1/courses/{course}/assignments/{assignment}/submissions/{self_id}");
        let path_and_query =
            format!("{path}?include%5B%5D=submission_history&include%5B%5D=rubric_assessment");
        let dto: SubmissionDetailDto = self.get_json_detail(&path_and_query, &path).await?;
        Ok(dto.into_model())
    }
}

#[derive(Deserialize)]
struct AssignmentRowDto {
    #[serde(deserialize_with = "crate::api::client::deserialize_id")]
    id: Id,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    assignment_group_id: Option<Id>,
    #[serde(default)]
    position: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    name: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    due_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    lock_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    unlock_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    points_possible: Option<f64>,
    #[serde(default)]
    published: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    omit_from_final_grade: bool,
    #[serde(default)]
    submission_types: Option<Vec<String>>,
    #[serde(default)]
    submission: Option<SubmissionSummaryDto>,
}

impl AssignmentRowDto {
    fn into_model(self) -> AssignmentRow {
        let submission_types = self
            .submission_types
            .unwrap_or_default()
            .into_iter()
            .map(|t| sanitize_bounded(&t, limits::MAX_TITLE_BYTES))
            .collect();

        AssignmentRow {
            id: self.id,
            assignment_group_id: self.assignment_group_id,
            position: self.position,
            name: self
                .name
                .unwrap_or_else(|| Box::from("Untitled Assignment")),
            due_at: self.due_at,
            lock_at: self.lock_at,
            unlock_at: self.unlock_at,
            points_possible: self.points_possible,
            published: self.published,
            omit_from_final_grade: self.omit_from_final_grade,
            submission_types,
            submission: self.submission.map(SubmissionSummaryDto::into_model),
        }
    }
}

#[derive(Deserialize)]
struct AssignmentDetailDto {
    #[serde(deserialize_with = "crate::api::client::deserialize_id")]
    id: Id,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    assignment_group_id: Option<Id>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    name: Option<Box<str>>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    due_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    lock_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    unlock_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    points_possible: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    locked_for_user: bool,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    lock_explanation: Option<Box<str>>,
    #[serde(default)]
    submission: Option<SubmissionSummaryDto>,
    #[serde(default)]
    rubric: Option<Vec<RubricCriterionDto>>,
    #[serde(default)]
    rubric_settings: Option<RubricSettingsDto>,
}

impl AssignmentDetailDto {
    fn into_model(self) -> AssignmentDetail {
        #[cfg(feature = "mcp")]
        let description_truncated = self
            .description
            .as_ref()
            .is_some_and(|html| html.len() > limits::MAX_HTML_INPUT_BYTES);
        let description_html = self
            .description
            .map(|html| truncate_utf8_bytes(html, limits::MAX_HTML_INPUT_BYTES));

        let rubric = self
            .rubric
            .unwrap_or_default()
            .into_iter()
            .map(RubricCriterionDto::into_model)
            .collect();

        let rubric_visibility = self
            .rubric_settings
            .map(|s| RubricVisibility {
                hide_points: s.hide_points,
                hide_score_total: s.hide_score_total,
            })
            .unwrap_or(RubricVisibility {
                hide_points: false,
                hide_score_total: false,
            });

        AssignmentDetail {
            id: self.id,
            assignment_group_id: self.assignment_group_id,
            name: self
                .name
                .unwrap_or_else(|| Box::from("Untitled Assignment")),
            description_html,
            #[cfg(feature = "mcp")]
            description_truncated,
            due_at: self.due_at,
            lock_at: self.lock_at,
            unlock_at: self.unlock_at,
            points_possible: self.points_possible,
            locked_for_user: self.locked_for_user,
            lock_explanation: self.lock_explanation,
            submission: self.submission.map(SubmissionSummaryDto::into_model),
            rubric,
            rubric_visibility,
        }
    }
}

#[derive(Deserialize)]
struct RubricSettingsDto {
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    hide_points: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    hide_score_total: bool,
}

#[derive(Deserialize)]
struct RubricCriterionDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_id")]
    id: Option<Box<str>>,
    #[serde(default)]
    description: Option<RubricDescription>,
    #[serde(default, deserialize_with = "deserialize_opt_rubric_text")]
    long_description: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    points: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    criterion_use_range: bool,
    #[serde(default)]
    ratings: Option<Vec<RubricRatingDto>>,
}

impl RubricCriterionDto {
    fn into_model(self) -> RubricCriterion {
        RubricCriterion {
            id: self.id.unwrap_or_else(|| Box::from("")),
            description: self
                .description
                .map(|description| description.text)
                .unwrap_or_else(|| Box::from("")),
            long_description: self.long_description,
            points: self.points,
            criterion_use_range: self.criterion_use_range,
            ratings: self
                .ratings
                .unwrap_or_default()
                .into_iter()
                .map(RubricRatingDto::into_model)
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct RubricRatingDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_id")]
    id: Option<Box<str>>,
    #[serde(default)]
    description: Option<RubricDescription>,
    #[serde(default, deserialize_with = "deserialize_opt_rubric_text")]
    long_description: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    points: Option<f64>,
}

impl RubricRatingDto {
    fn into_model(self) -> RubricRating {
        RubricRating {
            id: self.id.unwrap_or_else(|| Box::from("")),
            description: self
                .description
                .map(|description| description.text)
                .unwrap_or_else(|| Box::from("")),
            long_description: self.long_description,
            points: self.points,
        }
    }
}

struct RubricDescription {
    text: Box<str>,
    truncated: bool,
}

impl<'de> Deserialize<'de> for RubricDescription {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let (text, truncated) = bounded_sanitized_with_truncation(&raw, limits::MAX_TITLE_BYTES);
        Ok(Self { text, truncated })
    }
}

#[derive(Deserialize)]
struct SubmissionSummaryDto {
    #[serde(default)]
    attempt: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    workflow_state: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    submitted_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    graded_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    score: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    grade: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    late: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    missing: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    excused: bool,
    #[serde(default)]
    grade_matches_current_submission: Option<bool>,
}

impl SubmissionSummaryDto {
    fn into_model(self) -> SubmissionSummary {
        SubmissionSummary {
            attempt: self.attempt,
            workflow_state: self
                .workflow_state
                .unwrap_or_else(|| Box::from("unsubmitted")),
            submitted_at: self.submitted_at,
            graded_at: self.graded_at,
            score: self.score,
            grade: self.grade,
            late: self.late,
            missing: self.missing,
            excused: self.excused,
            grade_matches_current_submission: self.grade_matches_current_submission,
        }
    }

    fn into_attempt(self) -> SubmissionAttempt {
        SubmissionAttempt {
            attempt: self.attempt,
            workflow_state: self
                .workflow_state
                .unwrap_or_else(|| Box::from("unsubmitted")),
            submitted_at: self.submitted_at,
            graded_at: self.graded_at,
            score: self.score,
            grade: self.grade,
            late: self.late,
            missing: self.missing,
            excused: self.excused,
            grade_matches_current_submission: self.grade_matches_current_submission,
        }
    }
}

#[derive(Deserialize)]
struct SubmissionDetailDto {
    #[serde(default)]
    attempt: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    workflow_state: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    submitted_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    graded_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    score: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    grade: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    late: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    missing: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    excused: bool,
    #[serde(default)]
    grade_matches_current_submission: Option<bool>,
    #[serde(default)]
    submission_history: Option<Vec<Option<SubmissionSummaryDto>>>,
    #[serde(default, deserialize_with = "deserialize_rubric_assessment_map")]
    rubric_assessment: Option<ParsedRubricAssessment>,
}

impl SubmissionDetailDto {
    fn into_model(self) -> SubmissionDetail {
        let current = SubmissionSummary {
            attempt: self.attempt,
            workflow_state: self
                .workflow_state
                .unwrap_or_else(|| Box::from("unsubmitted")),
            submitted_at: self.submitted_at,
            graded_at: self.graded_at,
            score: self.score,
            grade: self.grade,
            late: self.late,
            missing: self.missing,
            excused: self.excused,
            grade_matches_current_submission: self.grade_matches_current_submission,
        };

        // Keep absent/null history (`None`) distinct from explicitly empty `Some(vec![])`.
        let history = self.submission_history.map(|entries| {
            let mut items: Vec<SubmissionAttempt> = entries
                .into_iter()
                .flatten()
                .map(SubmissionSummaryDto::into_attempt)
                .filter(|item| !is_same_as_current(item, &current))
                .collect();

            items.sort_by(|a, b| {
                b.attempt
                    .cmp(&a.attempt)
                    .then_with(|| b.submitted_at.cmp(&a.submitted_at))
                    .then_with(|| b.graded_at.cmp(&a.graded_at))
            });

            items.dedup_by(|a, b| {
                (a.attempt.is_some() && a.attempt == b.attempt)
                    || (a.attempt == b.attempt && a.submitted_at == b.submitted_at)
            });

            items
        });

        SubmissionDetail {
            current,
            history,
            rubric_assessment: self
                .rubric_assessment
                .map(|rubric| rubric.entries)
                .unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
struct McpFeedbackAssignmentDto {
    #[serde(deserialize_with = "crate::api::client::deserialize_id")]
    id: Id,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    name: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    restrict_quantitative_data: bool,
    #[serde(default)]
    rubric: Option<Vec<RubricCriterionDto>>,
    #[serde(default)]
    rubric_settings: Option<RubricSettingsDto>,
}

#[derive(Default, Deserialize)]
struct McpSubmissionFeedbackDto {
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    user_id: Option<Id>,
    #[serde(default)]
    attempt: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    score: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    grade: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    posted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    grade_matches_current_submission: Option<bool>,
    #[serde(default)]
    submission_comments: Option<Vec<SubmissionCommentDto>>,
    #[serde(default, deserialize_with = "deserialize_rubric_assessment_map")]
    rubric_assessment: Option<ParsedRubricAssessment>,
}

impl McpSubmissionFeedbackDto {
    fn into_feedback(
        self,
        detail: McpFeedbackAssignmentDto,
        self_id: Id,
        restricted: bool,
    ) -> ApiResult<McpAssignmentFeedback> {
        let grade = McpPostedGrade {
            score: self.score,
            grade: self.grade,
            posted_at: self.posted_at,
            attempt: self.attempt,
            grade_matches_current_submission: self.grade_matches_current_submission,
        }
        .for_student(self.user_id, self_id, restricted)?;

        let mut comments_truncated = false;
        let comments = self.submission_comments.map(|comments| {
            let mut visible = Vec::with_capacity(comments.len().min(MAX_MCP_FEEDBACK_ITEMS));
            for comment in comments.into_iter().filter(|comment| !comment.draft) {
                let Some(text) = comment.comment.as_deref().map(str::trim) else {
                    continue;
                };
                let bounded = bounded_sanitized_multiline(text, MAX_MCP_COMMENT_BYTES);
                if bounded.trim().is_empty() {
                    continue;
                }
                if visible.len() == MAX_MCP_FEEDBACK_ITEMS {
                    comments_truncated = true;
                    break;
                }
                comments_truncated |= text.len() > MAX_MCP_COMMENT_BYTES;
                visible.push(McpSubmissionComment {
                    text: bounded,
                    created_at: comment.created_at,
                    attempt: comment.attempt,
                });
            }
            visible
        });

        // Canvas decides which rubric feedback the student can read. A missing posting time
        // still prevents MCP from reporting grade points.
        let hide_points = grade.posted_at.is_none()
            || restricted
            || detail
                .rubric_settings
                .is_some_and(|settings| settings.hide_points);
        let mut rubric_truncated = false;
        let rubric = self.rubric_assessment.map(|rubric| {
            rubric_truncated =
                rubric.comments_truncated || rubric.entries.len() > MAX_MCP_FEEDBACK_ITEMS;
            rubric
                .entries
                .into_iter()
                .take(MAX_MCP_FEEDBACK_ITEMS)
                .map(|entry| {
                    let criterion = detail.rubric.iter().flatten().find(|criterion| {
                        criterion.id.as_deref() == Some(entry.criterion_id.as_ref())
                    });
                    let rating = criterion.and_then(|criterion| {
                        let id = entry.rating_id.as_deref()?;
                        criterion
                            .ratings
                            .iter()
                            .flatten()
                            .find(|rating| rating.id.as_deref() == Some(id))
                    });
                    let criterion = criterion.and_then(|criterion| criterion.description.as_ref());
                    let rating = rating.and_then(|rating| rating.description.as_ref());
                    rubric_truncated |= criterion.is_some_and(|description| description.truncated)
                        || rating.is_some_and(|description| description.truncated);
                    McpRubricFeedback {
                        criterion_id: entry.criterion_id,
                        criterion: criterion.map(|description| description.text.clone()),
                        rating: rating.map(|description| description.text.clone()),
                        points: if hide_points { None } else { entry.points },
                        comment: entry.comments,
                    }
                })
                .collect()
        });

        Ok(McpAssignmentFeedback {
            title: detail
                .name
                .unwrap_or_else(|| Box::from("Untitled Assignment")),
            quantitative_data_restricted: restricted,
            grade,
            comments,
            comments_truncated,
            rubric,
            rubric_truncated,
        })
    }
}

#[derive(Deserialize)]
struct SubmissionCommentDto {
    #[serde(default)]
    comment: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    draft: bool,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    created_at: Option<DateTime<Utc>>,
    #[serde(default)]
    attempt: Option<u32>,
}

fn is_same_as_current(item: &SubmissionAttempt, current: &SubmissionSummary) -> bool {
    if item.attempt.is_some() && item.attempt == current.attempt {
        return true;
    }
    item.attempt == current.attempt && item.submitted_at == current.submitted_at
}

#[derive(Deserialize)]
struct RubricAssessmentValueDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_id")]
    rating_id: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    points: Option<f64>,
    #[serde(default)]
    comments: Option<Box<str>>,
}

struct ParsedRubricAssessment {
    entries: Vec<RubricAssessment>,
    comments_truncated: bool,
}

/// Deserialize Canvas's `rubric_assessment` field: a JSON object keyed by string `criterion_id`,
/// or `null`/absent yielding no assessment.
fn deserialize_rubric_assessment_map<'de, D>(
    deserializer: D,
) -> Result<Option<ParsedRubricAssessment>, D::Error>
where
    D: Deserializer<'de>,
{
    struct AssessmentMapVisitor;

    impl<'de> Visitor<'de> for AssessmentMapVisitor {
        type Value = Option<ParsedRubricAssessment>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON object mapping criterion IDs to rubric assessments, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_map(self)
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            let mut comments_truncated = false;
            while let Some((key, value)) =
                map.next_entry::<String, Option<RubricAssessmentValueDto>>()?
            {
                let Some(value) = value else {
                    continue;
                };
                let comments = value.comments.map(|text| {
                    let (text, truncated) =
                        bounded_sanitized_with_truncation(&text, MAX_RUBRIC_TEXT_BYTES);
                    comments_truncated |= truncated;
                    text
                });
                entries.push(RubricAssessment {
                    criterion_id: sanitize_bounded(&key, limits::MAX_SLUG_BYTES),
                    rating_id: value.rating_id,
                    points: value.points,
                    comments,
                });
            }
            Ok(Some(ParsedRubricAssessment {
                entries,
                comments_truncated,
            }))
        }
    }

    deserializer.deserialize_option(AssessmentMapVisitor)
}

/// Deserialize a rubric criterion or rating ID as a bounded string (accepting strings or integers).
fn deserialize_opt_string_id<'de, D>(deserializer: D) -> Result<Option<Box<str>>, D::Error>
where
    D: Deserializer<'de>,
{
    struct StringIdVisitor;

    impl<'de> Visitor<'de> for StringIdVisitor {
        type Value = Option<Box<str>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a string ID, integer ID, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
            Ok(Some(sanitize_bounded(s, limits::MAX_SLUG_BYTES)))
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v.to_string().into_boxed_str()))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(v.to_string().into_boxed_str()))
        }
    }

    deserializer.deserialize_option(StringIdVisitor)
}

fn deserialize_opt_rubric_text<'de, D>(deserializer: D) -> Result<Option<Box<str>>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw.map(|s| sanitize_bounded(&s, MAX_RUBRIC_TEXT_BYTES)))
}

fn truncate_utf8_bytes(mut input: String, max_bytes: usize) -> Box<str> {
    if input.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !input.is_char_boundary(end) {
            end -= 1;
        }
        input.truncate(end);
    }
    input.into_boxed_str()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use reqwest::Url;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::api::client::AuthHeader;

    struct MockResponse {
        status: &'static str,
        body: &'static str,
    }

    struct MockServer {
        base_url: Url,
        requests: Arc<Mutex<Vec<String>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    impl MockServer {
        async fn start(responses: Vec<MockResponse>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let req_clone = Arc::clone(&requests);

            let handle = tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = vec![0u8; 8192];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let req_line = raw.lines().next().unwrap_or("").to_owned();
                    req_clone.lock().unwrap().push(req_line);

                    let Some(resp) = queue.lock().unwrap().pop_front() else {
                        break;
                    };
                    let head = format!(
                        "HTTP/1.1 {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp.status,
                        resp.body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(resp.body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            });

            Self {
                base_url: Url::parse(&format!("http://{addr}")).unwrap(),
                requests,
                handle,
            }
        }

        fn client(&self) -> CanvasClient {
            CanvasClient::new(
                self.base_url.clone(),
                AuthHeader::pat("test-token").unwrap(),
            )
            .unwrap()
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    #[tokio::test]
    async fn assignments_list_handles_excused_null_and_preserves_fields() {
        let server = MockServer::start(vec![MockResponse {
            status: "200 OK",
            body: r#"[
                {
                    "id": 101,
                    "assignment_group_id": "10",
                    "position": 2,
                    "name": "Lab 1\u001b[31m",
                    "due_at": "2026-05-01T23:59:00Z",
                    "lock_at": "2026-05-03T23:59:00Z",
                    "unlock_at": null,
                    "points_possible": 50,
                    "published": true,
                    "omit_from_final_grade": false,
                    "submission_types": ["online_upload"],
                    "submission": {
                        "attempt": null,
                        "workflow_state": "unsubmitted",
                        "submitted_at": null,
                        "graded_at": null,
                        "score": null,
                        "grade": null,
                        "late": false,
                        "missing": true,
                        "excused": null,
                        "grade_matches_current_submission": true
                    }
                }
            ]"#,
        }])
        .await;

        let page = server
            .client()
            .assignments(Id(7), &PageAt::first())
            .await
            .unwrap();

        assert_eq!(page.rows.len(), 1);
        let row = &page.rows[0];
        assert_eq!(row.id, Id(101));
        assert_eq!(row.assignment_group_id, Some(Id(10)));
        assert_eq!(row.position, Some(2));
        assert_eq!(row.name.as_ref(), "Lab 1[31m");
        assert_eq!(row.points_possible, Some(50.0));
        assert_eq!(row.published, Some(true));
        assert!(row.due_at.is_some());
        assert!(row.lock_at.is_some());
        assert!(row.unlock_at.is_none());

        let sub = row.submission.as_ref().unwrap();
        assert!(!sub.excused);
        assert!(sub.missing);
        assert_eq!(sub.attempt, None);
        assert_eq!(sub.score, None);
        assert_eq!(sub.grade_matches_current_submission, Some(true));

        let req = &server.requests()[0];
        assert!(req.contains("override_assignment_dates=true"));
        assert!(req.contains("include%5B%5D=submission"));
    }

    #[tokio::test]
    async fn assignment_detail_parses_string_rubric_ids_and_visibility_flags() {
        let server = MockServer::start(vec![MockResponse {
            status: "200 OK",
            body: r#"{
                "id": 202,
                "assignment_group_id": 11,
                "name": "Essay",
                "description": "<p>Write carefully.</p>",
                "due_at": "2026-05-10T18:00:00Z",
                "lock_at": null,
                "unlock_at": null,
                "points_possible": 100,
                "locked_for_user": false,
                "rubric_settings": {
                    "id": 55,
                    "title": "Essay Rubric",
                    "points_possible": 100,
                    "hide_points": true,
                    "hide_score_total": true
                },
                "rubric": [
                    {
                        "id": "_1234",
                        "description": "Thesis",
                        "long_description": "Clear argument",
                        "points": 25.0,
                        "criterion_use_range": true,
                        "ratings": [
                            {
                                "id": "rat_1",
                                "description": "Full Marks",
                                "long_description": null,
                                "points": 25.0
                            }
                        ]
                    }
                ]
            }"#,
        }])
        .await;

        let detail = server.client().assignment(Id(7), Id(202)).await.unwrap();
        assert_eq!(detail.id, Id(202));
        assert_eq!(detail.lock_explanation, None);
        assert_eq!(
            detail.description_html.as_deref(),
            Some("<p>Write carefully.</p>")
        );
        assert!(detail.rubric_visibility.hide_points);
        assert!(detail.rubric_visibility.hide_score_total);
        assert_eq!(detail.rubric.len(), 1);
        assert_eq!(detail.rubric[0].id.as_ref(), "_1234");
        assert!(detail.rubric[0].criterion_use_range);
        assert_eq!(detail.rubric[0].ratings[0].id.as_ref(), "rat_1");
    }

    #[tokio::test]
    async fn self_submission_parses_rubric_assessment_map_and_sorts_dedups_history() {
        let server = MockServer::start(vec![MockResponse {
            status: "200 OK",
            body: r#"{
                "attempt": 3,
                "workflow_state": "submitted",
                "submitted_at": "2026-05-05T12:00:00Z",
                "graded_at": "2026-05-04T12:00:00Z",
                "score": 80,
                "grade": "B-",
                "excused": false,
                "grade_matches_current_submission": false,
                "rubric_assessment": {
                    "_1234": {
                        "rating_id": "rat_1",
                        "points": 20.5,
                        "comments": "Good thesis"
                    },
                    "_null_entry": null
                },
                "submission_history": [
                    null,
                    {
                        "attempt": 1,
                        "workflow_state": "graded",
                        "submitted_at": "2026-05-01T10:00:00Z",
                        "score": 0,
                        "grade": "0",
                        "excused": null
                    },
                    {
                        "attempt": 3,
                        "workflow_state": "submitted",
                        "submitted_at": "2026-05-05T12:00:00Z",
                        "score": null,
                        "excused": false
                    },
                    {
                        "attempt": 2,
                        "workflow_state": "graded",
                        "submitted_at": "2026-05-03T10:00:00Z",
                        "score": 80,
                        "grade": "B-",
                        "excused": false
                    }
                ]
            }"#,
        }])
        .await;

        let sub = server
            .client()
            .self_submission(Id(7), Id(202), Id(99))
            .await
            .unwrap();

        let req = &server.requests()[0];
        assert!(!req.contains("read_status"));
        assert!(req.contains("include%5B%5D=submission_history"));
        assert!(req.contains("include%5B%5D=rubric_assessment"));

        assert_eq!(sub.current.attempt, Some(3));
        assert_eq!(sub.current.grade_matches_current_submission, Some(false));
        assert_eq!(sub.rubric_assessment.len(), 1);
        assert_eq!(sub.rubric_assessment[0].criterion_id.as_ref(), "_1234");
        assert_eq!(sub.rubric_assessment[0].rating_id.as_deref(), Some("rat_1"));
        assert_eq!(sub.rubric_assessment[0].points, Some(20.5));
        assert_eq!(
            sub.rubric_assessment[0].comments.as_deref(),
            Some("Good thesis")
        );

        let history = sub.history.expect("history should be present");
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].attempt, Some(2));
        assert_eq!(history[1].attempt, Some(1));
        assert_eq!(history[1].score, Some(0.0));
        assert!(!history[1].excused);
    }

    #[tokio::test]
    async fn self_submission_distinguishes_absent_vs_empty_history_and_absent_assessment() {
        let server = MockServer::start(vec![
            MockResponse {
                status: "200 OK",
                body: r#"{
                    "attempt": null,
                    "workflow_state": "unsubmitted",
                    "excused": null
                }"#,
            },
            MockResponse {
                status: "200 OK",
                body: r#"{
                    "attempt": null,
                    "workflow_state": "unsubmitted",
                    "excused": null,
                    "rubric_assessment": null,
                    "submission_history": []
                }"#,
            },
        ])
        .await;

        let client = server.client();
        let omitted = client.self_submission(Id(7), Id(1), Id(99)).await.unwrap();
        assert_eq!(omitted.history, None);
        assert!(omitted.rubric_assessment.is_empty());

        let empty = client.self_submission(Id(7), Id(2), Id(99)).await.unwrap();
        assert_eq!(empty.history, Some(vec![]));
        assert!(empty.rubric_assessment.is_empty());
    }

    #[test]
    fn feedback_keeps_canvas_rubric_comments_when_grade_is_unposted() {
        let detail = serde_json::from_value(serde_json::json!({
            "id": 17,
            "rubric": [{"id": "analysis", "description": "Analysis"}],
        }))
        .unwrap();
        let feedback: McpSubmissionFeedbackDto = serde_json::from_value(serde_json::json!({
            "user_id": 99,
            "score": 9,
            "grade": "9",
            "posted_at": null,
            "rubric_assessment": {"analysis": {"points": 9, "comments": "Explain the result."}},
        }))
        .unwrap();

        let output = feedback.into_feedback(detail, Id(99), false).unwrap();
        assert_eq!(output.grade.score, None);
        assert_eq!(output.grade.grade, None);
        assert!(!output.rubric_truncated);
        let rubric = output.rubric.unwrap();
        assert_eq!(rubric[0].points, None);
        assert_eq!(rubric[0].comment.as_deref(), Some("Explain the result."));
    }

    #[test]
    fn feedback_flags_truncation_in_returned_criterion_and_rating_descriptions() {
        let prefix = "a".repeat(limits::MAX_TITLE_BYTES - 1);
        let too_long = format!("{prefix}é");
        let fits_after_sanitizing = format!("{prefix}a\0");
        let cases = [
            (too_long.as_str(), "Rating", prefix.as_str(), "Rating", true),
            (
                "Criterion",
                too_long.as_str(),
                "Criterion",
                prefix.as_str(),
                true,
            ),
            (
                fits_after_sanitizing.as_str(),
                "Rating",
                &fits_after_sanitizing[..limits::MAX_TITLE_BYTES],
                "Rating",
                false,
            ),
        ];
        for (criterion, rating, expected_criterion, expected_rating, truncated) in cases {
            let detail = serde_json::from_value(serde_json::json!({
                "id": 17,
                "rubric": [{"id": "analysis", "description": criterion, "ratings": [
                    {"id": "chosen", "description": rating},
                    {"id": "unused", "description": too_long},
                ]}],
            }))
            .unwrap();
            let feedback: McpSubmissionFeedbackDto = serde_json::from_value(serde_json::json!({
                "user_id": 99,
                "posted_at": "2026-12-20T18:00:00Z",
                "rubric_assessment": {"analysis": {"rating_id": "chosen", "points": 0}},
            }))
            .unwrap();

            let output = feedback.into_feedback(detail, Id(99), false).unwrap();
            assert_eq!(output.rubric_truncated, truncated);
            let rubric = output.rubric.unwrap();
            assert_eq!(rubric[0].criterion.as_deref(), Some(expected_criterion));
            assert_eq!(rubric[0].rating.as_deref(), Some(expected_rating));
            assert_eq!(rubric[0].points, Some(0.0));
        }
    }

    #[test]
    fn feedback_bounds_comments_and_preserves_text_when_points_are_restricted() {
        let detail: McpFeedbackAssignmentDto = serde_json::from_value(serde_json::json!({
            "id": 17,
            "name": "Essay",
            "rubric": [{"id": "analysis", "description": "Analysis"}],
        }))
        .unwrap();
        let long_comment = "é".repeat(MAX_RUBRIC_TEXT_BYTES);
        let mut comments =
            vec![serde_json::json!({"comment": long_comment}); MAX_MCP_FEEDBACK_ITEMS + 1];
        comments.insert(
            0,
            serde_json::json!({"comment": "Draft note", "draft": true}),
        );
        let feedback: McpSubmissionFeedbackDto = serde_json::from_value(serde_json::json!({
            "user_id": 99,
            "attempt": 2,
            "score": 0,
            "grade": "0",
            "posted_at": "2026-12-20T18:00:00Z",
            "submission_comments": comments,
            "rubric_assessment": {"analysis": {"points": 0, "comments": long_comment}},
        }))
        .unwrap();
        let output = feedback.into_feedback(detail, Id(99), true).unwrap();

        assert_eq!(output.grade.score, None);
        assert_eq!(output.grade.grade, None);
        assert!(output.comments_truncated);
        let comments = output.comments.unwrap();
        assert_eq!(comments.len(), MAX_MCP_FEEDBACK_ITEMS);
        assert_eq!(comments[0].text.len(), MAX_MCP_COMMENT_BYTES);
        assert!(output.rubric_truncated);
        let rubric = output.rubric.unwrap();
        assert_eq!(rubric[0].points, None);
        assert_eq!(
            rubric[0].comment.as_ref().unwrap().len(),
            MAX_RUBRIC_TEXT_BYTES
        );
    }

    #[tokio::test]
    async fn assignment_403_maps_to_permission_error() {
        let server = MockServer::start(vec![MockResponse {
            status: "403 Forbidden",
            body: r#"{"errors":[{"message":"unauthorized"}]}"#,
        }])
        .await;

        let err = server
            .client()
            .assignment(Id(7), Id(403))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Permission);
    }
}
