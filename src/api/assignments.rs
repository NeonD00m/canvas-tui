use std::fmt;

use chrono::{DateTime, Utc};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::api::client::{
    CanvasClient, build_page_url, deserialize_opt_bool_default_false, deserialize_opt_datetime,
    deserialize_opt_f64, deserialize_opt_id, deserialize_opt_string_bounded, sanitize_bounded,
};
use crate::limits;
use crate::models::assignment::{
    AssignmentDetail, AssignmentRow, RubricAssessment, RubricCriterion, RubricRating,
    RubricVisibility, SubmissionAttempt, SubmissionDetail, SubmissionSummary,
};
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, Id, Page};
use crate::state::navigation::PageAt;

/// Maximum retained bytes for rubric long descriptions and assessment comments.
const MAX_RUBRIC_TEXT_BYTES: usize = 4 * 1024;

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
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    description: Option<Box<str>>,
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
            description: self.description.unwrap_or_else(|| Box::from("")),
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
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    description: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_rubric_text")]
    long_description: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    points: Option<f64>,
}

impl RubricRatingDto {
    fn into_model(self) -> RubricRating {
        RubricRating {
            id: self.id.unwrap_or_else(|| Box::from("")),
            description: self.description.unwrap_or_else(|| Box::from("")),
            long_description: self.long_description,
            points: self.points,
        }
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
    rubric_assessment: Vec<RubricAssessment>,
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
            rubric_assessment: self.rubric_assessment,
        }
    }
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
    #[serde(default, deserialize_with = "deserialize_opt_rubric_text")]
    comments: Option<Box<str>>,
}

/// Deserialize Canvas's `rubric_assessment` field: a JSON object keyed by string `criterion_id`,
/// or `null`/absent yielding an empty vector.
fn deserialize_rubric_assessment_map<'de, D>(
    deserializer: D,
) -> Result<Vec<RubricAssessment>, D::Error>
where
    D: Deserializer<'de>,
{
    struct AssessmentMapVisitor;

    impl<'de> Visitor<'de> for AssessmentMapVisitor {
        type Value = Vec<RubricAssessment>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON object mapping criterion IDs to rubric assessments, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_map(self)
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some((key, value)) =
                map.next_entry::<String, Option<RubricAssessmentValueDto>>()?
            {
                let Some(value) = value else {
                    continue;
                };
                out.push(RubricAssessment {
                    criterion_id: sanitize_bounded(&key, limits::MAX_SLUG_BYTES),
                    rating_id: value.rating_id,
                    points: value.points,
                    comments: value.comments,
                });
            }
            Ok(out)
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
