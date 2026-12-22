use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::api::client::{
    CanvasClient, build_page_url, deserialize_id, deserialize_opt_bool_default_false,
    deserialize_opt_datetime, deserialize_opt_f64, deserialize_opt_id,
    deserialize_opt_string_bounded, sanitize_bounded,
};
use crate::limits;
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, Id, Page};
use crate::models::grades::{
    AggregatePolicy, DropRules, GradeGroup, GradeRow, GradebookData, Weighting,
};
use crate::state::navigation::PageAt;

/// Hard safety cap on pagination requests per gradebook scan.
const MAX_GROUP_PAGES: usize = 64;
const MAX_ASSIGNMENT_PAGES: usize = 256;

#[derive(Debug, Default)]
pub struct McpPostedGrade {
    pub score: Option<f64>,
    pub grade: Option<Box<str>>,
    pub posted_at: Option<DateTime<Utc>>,
    pub attempt: Option<u32>,
    pub grade_matches_current_submission: Option<bool>,
}

impl McpPostedGrade {
    pub(super) fn for_student(
        mut self,
        subject: Option<Id>,
        self_id: Id,
        quantitative_data_restricted: bool,
    ) -> ApiResult<Self> {
        if subject.is_some_and(|subject| subject != self_id) {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "Canvas returned a submission for a different user",
            ));
        }
        if self.posted_at.is_none() || quantitative_data_restricted {
            self.score = None;
            self.grade = None;
        }
        Ok(self)
    }
}

#[derive(Debug)]
pub struct McpAssignmentGrade {
    pub assignment: Id,
    pub title: Box<str>,
    pub due_at: Option<DateTime<Utc>>,
    pub possible: Option<f64>,
    pub grade: McpPostedGrade,
}

#[derive(Debug)]
pub struct McpCourseGrades {
    pub current_percent: Option<f64>,
    pub final_percent: Option<f64>,
    pub totals_hidden: bool,
    pub quantitative_data_restricted: bool,
    pub assignments: Page<McpAssignmentGrade>,
}

pub(super) struct StudentGradeVisibility {
    current_percent: Option<f64>,
    final_percent: Option<f64>,
    totals_hidden: bool,
    pub(super) quantitative_data_restricted: bool,
}

const GRADE_ASSIGNMENT_QUERY: [(&str, &str); 2] = [
    ("override_assignment_dates", "true"),
    ("include[]", "submission"),
];

impl CanvasClient {
    /// Read Canvas-reported course totals and one page of scores for the authenticated student.
    pub async fn mcp_course_grades(
        &self,
        course: Id,
        self_id: Id,
        at: &PageAt,
    ) -> ApiResult<McpCourseGrades> {
        let visibility = self.student_grade_visibility(course, self_id).await?;
        let path = format!("/api/v1/courses/{course}/assignments");
        let url = build_page_url(&path, &GRADE_ASSIGNMENT_QUERY, at)?;
        let (assignments, links): (Vec<McpGradeAssignmentDto>, _) =
            self.get_json_collection(&url, &path).await?;
        if assignments.len() > limits::MAX_ROWS_PER_PAGE {
            return Err(ApiError::new(
                ApiErrorKind::Limit,
                "assignment grades page exceeded row limit",
            ));
        }

        let rows = assignments
            .into_iter()
            .map(|assignment| assignment.into_mcp_grade(self_id, &visibility))
            .collect::<ApiResult<Vec<_>>>()?;
        Ok(McpCourseGrades {
            current_percent: visibility.current_percent,
            final_percent: visibility.final_percent,
            totals_hidden: visibility.totals_hidden,
            quantitative_data_restricted: visibility.quantitative_data_restricted,
            assignments: Page {
                rows,
                prev: links.prev,
                next: links.next,
            },
        })
    }

    pub(super) async fn student_grade_visibility(
        &self,
        course: Id,
        self_id: Id,
    ) -> ApiResult<StudentGradeVisibility> {
        let path = format!("/api/v1/courses/{course}");
        let url =
            format!("{path}?include%5B%5D=total_scores&include%5B%5D=restrict_quantitative_data");
        let course: GradeCourseDto = self.get_json_detail(&url, &path).await?;
        let enrollment = course
            .enrollments
            .iter()
            .flatten()
            .find(|enrollment| enrollment.is_own_student_enrollment(self_id))
            .ok_or_else(|| {
                ApiError::new(
                    ApiErrorKind::Permission,
                    "Canvas did not return a student enrollment for the signed-in user in this course",
                )
            })?;
        let totals_hidden = course.hide_final_grades || course.restrict_quantitative_data;
        let (current_percent, final_percent) = if totals_hidden {
            (None, None)
        } else {
            (
                enrollment.computed_current_score,
                enrollment.computed_final_score,
            )
        };
        Ok(StudentGradeVisibility {
            current_percent,
            final_percent,
            totals_hidden,
            quantitative_data_restricted: course.restrict_quantitative_data,
        })
    }

    /// Assemble a normalized, bounded gradebook for `course` and the current user `self_id`.
    ///
    /// Fetches course weighting/visibility/totals, pages `assignment_groups`, and pages
    /// `assignments?include[]=submission&override_assignment_dates=true` sequentially so only
    /// one JSON response body is ever in memory.
    pub async fn gradebook(&self, course: Id, self_id: Id) -> ApiResult<GradebookData> {
        // 1. Course metadata and reported totals.
        let course_path = format!("/api/v1/courses/{course}");
        let course_url = format!(
            "{course_path}?include%5B%5D=total_scores&include%5B%5D=current_grading_period_scores"
        );
        let course_dto: GradeCourseDto = self.get_json_detail(&course_url, &course_path).await?;

        let weighting = if course_dto.apply_assignment_group_weights {
            Weighting::AssignmentGroups
        } else {
            Weighting::Points
        };
        let totals_hidden = course_dto.hide_final_grades || course_dto.restrict_quantitative_data;
        let (canvas_current_pct, canvas_final_pct) = if totals_hidden {
            (None, None)
        } else {
            extract_student_totals(&course_dto.enrollments, self_id)
        };

        let mut incomplete = false;

        // 2. Assignment groups (capped at MAX_GRADE_GROUPS).
        let (mut groups, groups_incomplete) = self.fetch_grade_groups(course).await?;
        incomplete |= groups_incomplete;
        groups.sort_by_key(ParsedGradeGroup::sort_key);

        let group_index_by_id: HashMap<Id, usize> = groups
            .iter()
            .enumerate()
            .map(|(idx, g)| (g.id, idx))
            .collect();

        // 3. Flat assignments with submission summaries (capped at MAX_GRADE_ASSIGNMENTS).
        let (assignments, asg_incomplete) = self.fetch_grade_assignments(course).await?;
        incomplete |= asg_incomplete;

        // 4. Join assignments into groups, preserving orphaned rows and marking Incomplete.
        let mut buckets: Vec<Vec<ParsedGradeAssignment>> =
            (0..groups.len()).map(|_| Vec::new()).collect();
        let mut orphans = Vec::new();

        for item in assignments {
            match item
                .group_id
                .and_then(|gid| group_index_by_id.get(&gid).copied())
            {
                Some(idx) => buckets[idx].push(item),
                None => {
                    incomplete = true;
                    orphans.push(item);
                }
            }
        }

        let mut out_groups = Vec::with_capacity(groups.len());
        let mut out_rows =
            Vec::with_capacity(buckets.iter().map(Vec::len).sum::<usize>() + orphans.len());

        for (group, mut items) in groups.into_iter().zip(buckets) {
            items.sort_by_key(ParsedGradeAssignment::sort_key);
            let start = out_rows.len();
            for item in items {
                out_rows.push(item.row);
            }
            let end = out_rows.len();
            out_groups.push(GradeGroup {
                id: group.id,
                name: group.name,
                weight_pct: group.weight_pct,
                rules: group.rules,
                rows: start..end,
            });
        }

        if !orphans.is_empty() {
            orphans.sort_by_key(ParsedGradeAssignment::sort_key);
            for item in orphans {
                out_rows.push(item.row);
            }
        }

        let aggregate = if totals_hidden {
            AggregatePolicy::TotalsHidden
        } else if incomplete {
            AggregatePolicy::Incomplete
        } else if course_dto.has_weighted_grading_periods {
            AggregatePolicy::WeightedGradingPeriods
        } else {
            AggregatePolicy::Enabled
        };

        Ok(GradebookData {
            course,
            weighting,
            aggregate,
            canvas_current_pct,
            canvas_final_pct,
            groups: out_groups,
            rows: out_rows,
        })
    }

    async fn fetch_grade_groups(&self, course: Id) -> ApiResult<(Vec<ParsedGradeGroup>, bool)> {
        let base_path = format!("/api/v1/courses/{course}/assignment_groups");
        let mut at = PageAt::first();
        let mut seen_cursors: HashSet<String> = HashSet::new();
        let mut groups: Vec<ParsedGradeGroup> = Vec::new();
        let mut index_by_id: HashMap<Id, usize> = HashMap::new();
        let mut incomplete = false;

        for page_num in 0..MAX_GROUP_PAGES {
            let url = build_page_url(&base_path, &[], &at)?;
            let (dtos, links): (Vec<AssignmentGroupDto>, _) =
                match self.get_json_collection(&url, &base_path).await {
                    Ok(ok) => ok,
                    Err(err) => {
                        if page_num == 0 {
                            return Err(err);
                        }
                        incomplete = true;
                        break;
                    }
                };

            for dto in dtos {
                let parsed = dto.into_parsed();
                if let Some(&existing_idx) = index_by_id.get(&parsed.id) {
                    if groups[existing_idx] != parsed {
                        incomplete = true;
                    }
                    continue;
                }
                if groups.len() >= limits::MAX_GRADE_GROUPS {
                    incomplete = true;
                    return Ok((groups, incomplete));
                }
                index_by_id.insert(parsed.id, groups.len());
                groups.push(parsed);
            }

            let Some(next) = links.next else {
                return Ok((groups, incomplete));
            };
            if !seen_cursors.insert(next.as_str().to_owned()) {
                incomplete = true;
                return Ok((groups, incomplete));
            }
            if page_num + 1 >= MAX_GROUP_PAGES {
                incomplete = true;
                return Ok((groups, incomplete));
            }
            at = PageAt {
                cursor: Some(next),
                ordinal: at.ordinal.saturating_add(1),
                page_size: at.page_size,
            };
        }

        Ok((groups, incomplete))
    }

    async fn fetch_grade_assignments(
        &self,
        course: Id,
    ) -> ApiResult<(Vec<ParsedGradeAssignment>, bool)> {
        let base_path = format!("/api/v1/courses/{course}/assignments");
        let mut at = PageAt::first();
        let mut seen_cursors: HashSet<String> = HashSet::new();
        let mut items: Vec<ParsedGradeAssignment> = Vec::new();
        let mut index_by_id: HashMap<Id, usize> = HashMap::new();
        let mut incomplete = false;

        for page_num in 0..MAX_ASSIGNMENT_PAGES {
            let url = build_page_url(&base_path, &GRADE_ASSIGNMENT_QUERY, &at)?;
            let (dtos, links): (Vec<GradeAssignmentDto>, _) =
                match self.get_json_collection(&url, &base_path).await {
                    Ok(ok) => ok,
                    Err(err) => {
                        if page_num == 0 {
                            return Err(err);
                        }
                        incomplete = true;
                        break;
                    }
                };

            for dto in dtos {
                let parsed = dto.into_parsed();
                if let Some(&existing_idx) = index_by_id.get(&parsed.row.assignment) {
                    if items[existing_idx] != parsed {
                        incomplete = true;
                    }
                    continue;
                }
                if items.len() >= limits::MAX_GRADE_ASSIGNMENTS {
                    incomplete = true;
                    return Ok((items, incomplete));
                }
                index_by_id.insert(parsed.row.assignment, items.len());
                items.push(parsed);
            }

            let Some(next) = links.next else {
                return Ok((items, incomplete));
            };
            if !seen_cursors.insert(next.as_str().to_owned()) {
                incomplete = true;
                return Ok((items, incomplete));
            }
            if page_num + 1 >= MAX_ASSIGNMENT_PAGES {
                incomplete = true;
                return Ok((items, incomplete));
            }
            at = PageAt {
                cursor: Some(next),
                ordinal: at.ordinal.saturating_add(1),
                page_size: at.page_size,
            };
        }

        Ok((items, incomplete))
    }
}

#[derive(PartialEq)]
struct ParsedGradeGroup {
    id: Id,
    position: Option<i64>,
    name: Box<str>,
    weight_pct: f64,
    rules: DropRules,
}

impl ParsedGradeGroup {
    fn sort_key(&self) -> (i64, Id) {
        (self.position.unwrap_or(i64::MAX), self.id)
    }
}

#[derive(PartialEq)]
struct ParsedGradeAssignment {
    group_id: Option<Id>,
    position: Option<i64>,
    row: GradeRow,
}

impl ParsedGradeAssignment {
    fn sort_key(&self) -> (i64, Id) {
        (self.position.unwrap_or(i64::MAX), self.row.assignment)
    }
}

#[derive(Deserialize)]
struct GradeCourseDto {
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    apply_assignment_group_weights: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    hide_final_grades: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    has_weighted_grading_periods: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    restrict_quantitative_data: bool,
    #[serde(default)]
    enrollments: Option<Vec<GradeEnrollmentDto>>,
}

#[derive(Deserialize)]
struct GradeEnrollmentDto {
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    user_id: Option<Id>,
    #[serde(default, rename = "type")]
    enrollment_type: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    computed_current_score: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    computed_final_score: Option<f64>,
}

impl GradeEnrollmentDto {
    fn is_student(&self) -> bool {
        self.enrollment_type
            .as_deref()
            .is_some_and(is_student_label)
            || self.role.as_deref().is_some_and(is_student_label)
    }

    fn is_own_student_enrollment(&self, self_id: Id) -> bool {
        self.user_id == Some(self_id)
            && self
                .enrollment_type
                .as_deref()
                .or(self.role.as_deref())
                .is_some_and(is_student_label)
    }
}

fn is_student_label(value: &str) -> bool {
    let value = value.trim();
    value.eq_ignore_ascii_case("student") || value.eq_ignore_ascii_case("studentenrollment")
}

fn extract_student_totals(
    enrollments: &Option<Vec<GradeEnrollmentDto>>,
    self_id: Id,
) -> (Option<f64>, Option<f64>) {
    let Some(list) = enrollments.as_deref() else {
        return (None, None);
    };

    let matched = list
        .iter()
        .find(|e| e.is_student() && e.user_id == Some(self_id))
        .or_else(|| list.iter().find(|e| e.is_student()));

    match matched {
        Some(e) => (e.computed_current_score, e.computed_final_score),
        None => (None, None),
    }
}

#[derive(Deserialize)]
struct AssignmentGroupDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default)]
    position: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    name: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    group_weight: Option<f64>,
    #[serde(default)]
    rules: Option<DropRulesDto>,
}

impl AssignmentGroupDto {
    fn into_parsed(self) -> ParsedGradeGroup {
        let rules = self.rules.map(DropRulesDto::into_model).unwrap_or_default();
        ParsedGradeGroup {
            id: self.id,
            position: self.position,
            name: self.name.unwrap_or_else(|| Box::from("Assignments")),
            weight_pct: self.group_weight.unwrap_or(0.0),
            rules,
        }
    }
}

#[derive(Deserialize)]
struct DropRulesDto {
    #[serde(default)]
    drop_lowest: Option<u64>,
    #[serde(default)]
    drop_highest: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_id_vec")]
    never_drop: Vec<Id>,
}

impl DropRulesDto {
    fn into_model(self) -> DropRules {
        DropRules {
            lowest: self
                .drop_lowest
                .and_then(|v| u16::try_from(v).ok())
                .unwrap_or(if self.drop_lowest.is_some() {
                    u16::MAX
                } else {
                    0
                }),
            highest: self
                .drop_highest
                .and_then(|v| u16::try_from(v).ok())
                .unwrap_or(if self.drop_highest.is_some() {
                    u16::MAX
                } else {
                    0
                }),
            never_drop: self.never_drop,
        }
    }
}

fn deserialize_opt_id_vec<'de, D>(deserializer: D) -> Result<Vec<Id>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct IdWrap(Id);

    impl<'de> Deserialize<'de> for IdWrap {
        fn deserialize<D2: serde::Deserializer<'de>>(d: D2) -> Result<Self, D2::Error> {
            deserialize_id(d).map(IdWrap)
        }
    }

    let opt = Option::<Vec<Option<IdWrap>>>::deserialize(deserializer)?;
    Ok(opt
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .map(|w| w.0)
        .collect())
}

#[derive(Deserialize)]
struct GradeAssignmentDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    assignment_group_id: Option<Id>,
    #[serde(default)]
    position: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    name: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    due_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    points_possible: Option<f64>,
    #[serde(default)]
    published: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    grading_type: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    omit_from_final_grade: bool,
    #[serde(default)]
    submission: Option<GradeSubmissionDto>,
}

#[derive(Deserialize)]
struct McpGradeAssignmentDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    name: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    due_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    points_possible: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    restrict_quantitative_data: bool,
    #[serde(default)]
    submission: Option<McpGradeSubmissionDto>,
}

impl McpGradeAssignmentDto {
    fn into_mcp_grade(
        self,
        self_id: Id,
        visibility: &StudentGradeVisibility,
    ) -> ApiResult<McpAssignmentGrade> {
        let restricted = visibility.quantitative_data_restricted || self.restrict_quantitative_data;
        let grade = match self.submission {
            Some(submission) => submission.into_mcp_grade(self_id, restricted)?,
            None => McpPostedGrade::default(),
        };
        Ok(McpAssignmentGrade {
            assignment: self.id,
            title: self
                .name
                .unwrap_or_else(|| Box::from("Untitled Assignment")),
            due_at: self.due_at,
            possible: if restricted {
                None
            } else {
                self.points_possible
            },
            grade,
        })
    }
}

impl GradeAssignmentDto {
    fn into_parsed(self) -> ParsedGradeAssignment {
        let (submitted_at, score, excused, pending_review, status) = match self.submission {
            Some(sub) => {
                let raw_workflow = sub.workflow_state.as_deref().unwrap_or("unsubmitted");
                let pending = raw_workflow.eq_ignore_ascii_case("pending_review");
                let label = if sub.excused {
                    "excused"
                } else if pending {
                    "pending_review"
                } else if sub.missing && raw_workflow.eq_ignore_ascii_case("unsubmitted") {
                    "missing"
                } else if sub.late && raw_workflow.eq_ignore_ascii_case("submitted") {
                    "late"
                } else {
                    raw_workflow
                };
                (
                    sub.submitted_at,
                    sub.score,
                    sub.excused,
                    pending,
                    sanitize_bounded(label, limits::MAX_TITLE_BYTES),
                )
            }
            None => (None, None, false, false, Box::from("unsubmitted")),
        };

        let is_unpublished = self.published == Some(false);
        let is_not_graded = self
            .grading_type
            .as_deref()
            .is_some_and(|gt| gt.eq_ignore_ascii_case("not_graded"));
        let eligible = !is_unpublished && !is_not_graded && !excused && !self.omit_from_final_grade;

        ParsedGradeAssignment {
            group_id: self.assignment_group_id,
            position: self.position,
            row: GradeRow {
                assignment: self.id,
                title: self
                    .name
                    .unwrap_or_else(|| Box::from("Untitled Assignment")),
                due_at: self.due_at,
                submitted_at,
                possible: self.points_possible,
                score,
                excused,
                eligible,
                pending_review,
                status,
            },
        }
    }
}

#[derive(Deserialize)]
struct GradeSubmissionDto {
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    workflow_state: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    submitted_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    score: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    excused: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    missing: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    late: bool,
}

#[derive(Deserialize)]
struct McpGradeSubmissionDto {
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
}

impl McpGradeSubmissionDto {
    fn into_mcp_grade(self, self_id: Id, restricted: bool) -> ApiResult<McpPostedGrade> {
        McpPostedGrade {
            score: self.score,
            grade: self.grade,
            posted_at: self.posted_at,
            attempt: self.attempt,
            grade_matches_current_submission: self.grade_matches_current_submission,
        }
        .for_student(self.user_id, self_id, restricted)
    }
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
    use crate::models::common::ApiErrorKind;

    struct MockResponse {
        status: &'static str,
        headers: Vec<(&'static str, String)>,
        body: String,
    }

    impl MockResponse {
        fn json(body: impl Into<String>) -> Self {
            Self {
                status: "200 OK",
                headers: Vec::new(),
                body: body.into(),
            }
        }
    }

    struct MockServer {
        base_url: Url,
        handle: tokio::task::JoinHandle<()>,
    }

    impl MockServer {
        async fn start(responses: Vec<MockResponse>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let queue = Arc::new(Mutex::new(VecDeque::from(responses)));

            let handle = tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = vec![0u8; 8192];
                    let _ = socket.read(&mut buf).await.unwrap_or(0);

                    let Some(resp) = queue.lock().unwrap().pop_front() else {
                        break;
                    };
                    let mut head = format!(
                        "HTTP/1.1 {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
                        resp.status,
                        resp.body.len()
                    );
                    for (k, v) in resp.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(resp.body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                }
            });

            Self {
                base_url: Url::parse(&format!("http://{addr}")).unwrap(),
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
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    #[tokio::test]
    async fn gradebook_sorts_by_position_id_parses_rules_and_sets_eligibility() {
        let server = MockServer::start(vec![
            MockResponse::json(
                r#"{
                    "id": 7,
                    "apply_assignment_group_weights": true,
                    "hide_final_grades": false,
                    "has_weighted_grading_periods": false,
                    "restrict_quantitative_data": false,
                    "enrollments": [
                        {
                            "user_id": 99,
                            "type": "student",
                            "role": "StudentEnrollment",
                            "computed_current_score": 91.5,
                            "computed_final_score": 88.0
                        }
                    ]
                }"#,
            ),
            MockResponse::json(
                r#"[
                    {
                        "id": 20,
                        "position": 1,
                        "name": "Exams",
                        "group_weight": 60,
                        "rules": { "drop_lowest": 1, "drop_highest": 0, "never_drop": [301] }
                    },
                    {
                        "id": 10,
                        "position": 1,
                        "name": "Homework",
                        "group_weight": 40,
                        "rules": {}
                    }
                ]"#,
            ),
            MockResponse::json(
                r#"[
                    {
                        "id": 302,
                        "assignment_group_id": 20,
                        "position": 1,
                        "name": "Midterm",
                        "points_possible": 100,
                        "published": true,
                        "grading_type": "points",
                        "description": "<p>ignored html</p>",
                        "submission": { "workflow_state": "graded", "score": 0, "excused": false }
                    },
                    {
                        "id": 301,
                        "assignment_group_id": 20,
                        "position": 1,
                        "name": "Final",
                        "points_possible": 100,
                        "published": true,
                        "grading_type": "points",
                        "submission": { "workflow_state": "pending_review", "score": 95, "excused": null }
                    },
                    {
                        "id": 401,
                        "assignment_group_id": 10,
                        "position": 1,
                        "name": "Unpublished",
                        "points_possible": 10,
                        "published": false,
                        "grading_type": "points"
                    },
                    {
                        "id": 402,
                        "assignment_group_id": 10,
                        "position": 2,
                        "name": "Not Graded",
                        "points_possible": 0,
                        "published": true,
                        "grading_type": "not_graded"
                    },
                    {
                        "id": 403,
                        "assignment_group_id": 10,
                        "position": 3,
                        "name": "Excused",
                        "points_possible": 10,
                        "published": true,
                        "submission": { "workflow_state": "graded", "score": 10, "excused": true }
                    },
                    {
                        "id": 404,
                        "assignment_group_id": 10,
                        "position": 4,
                        "name": "Omitted",
                        "points_possible": 10,
                        "published": true,
                        "omit_from_final_grade": true,
                        "submission": { "workflow_state": "unsubmitted", "score": null, "excused": null }
                    }
                ]"#,
            ),
        ])
        .await;

        let gb = server.client().gradebook(Id(7), Id(99)).await.unwrap();
        assert_eq!(gb.weighting, Weighting::AssignmentGroups);
        assert_eq!(gb.aggregate, AggregatePolicy::Enabled);
        assert_eq!(gb.canvas_current_pct, Some(91.5));
        assert_eq!(gb.canvas_final_pct, Some(88.0));

        // Same position (1): tie-break by id -> group 10 before group 20.
        assert_eq!(gb.groups.len(), 2);
        assert_eq!(gb.groups[0].id, Id(10));
        assert_eq!(gb.groups[0].rules, DropRules::default());
        assert_eq!(gb.groups[1].id, Id(20));
        assert_eq!(gb.groups[1].rules.lowest, 1);
        assert_eq!(gb.groups[1].rules.never_drop, vec![Id(301)]);

        // All 4 rows in group 10 are ineligible.
        let g10_rows = &gb.rows[gb.groups[0].rows.clone()];
        assert!(g10_rows.iter().all(|r| !r.eligible));

        // Group 20 rows tie-break by id -> 301 before 302.
        let g20_rows = &gb.rows[gb.groups[1].rows.clone()];
        assert_eq!(g20_rows[0].assignment, Id(301));
        assert!(g20_rows[0].eligible);
        assert!(g20_rows[0].pending_review);
        assert_eq!(g20_rows[0].status.as_ref(), "pending_review");

        assert_eq!(g20_rows[1].assignment, Id(302));
        assert!(g20_rows[1].eligible);
        assert_eq!(g20_rows[1].score, Some(0.0));
    }

    #[tokio::test]
    async fn gradebook_honors_totals_hidden_and_weighted_grading_periods() {
        let server = MockServer::start(vec![
            // Case 1: hide_final_grades clears totals.
            MockResponse::json(
                r#"{
                    "hide_final_grades": true,
                    "enrollments": [
                        {
                            "user_id": 99,
                            "type": "student",
                            "computed_current_score": 99.0,
                            "computed_final_score": 95.0
                        }
                    ]
                }"#,
            ),
            MockResponse::json("[]"),
            MockResponse::json("[]"),
            // Case 2: weighted grading periods keeps totals but sets policy.
            MockResponse::json(
                r#"{
                    "has_weighted_grading_periods": true,
                    "enrollments": [
                        {
                            "user_id": 55,
                            "type": "student",
                            "computed_current_score": 82.5,
                            "computed_final_score": 80.0
                        }
                    ]
                }"#,
            ),
            MockResponse::json("[]"),
            MockResponse::json("[]"),
        ])
        .await;

        let client = server.client();
        let hidden = client.gradebook(Id(7), Id(99)).await.unwrap();
        assert_eq!(hidden.aggregate, AggregatePolicy::TotalsHidden);
        assert_eq!(hidden.canvas_current_pct, None);
        assert_eq!(hidden.canvas_final_pct, None);

        let wgp = client.gradebook(Id(7), Id(99)).await.unwrap();
        assert_eq!(wgp.aggregate, AggregatePolicy::WeightedGradingPeriods);
        assert_eq!(wgp.canvas_current_pct, Some(82.5));
        assert_eq!(wgp.canvas_final_pct, Some(80.0));
    }

    #[tokio::test]
    async fn mcp_grades_withhold_quantitative_course_and_assignment_data() {
        let rows = r#"[{
            "id": 101, "points_possible": 10, "restrict_quantitative_data": false,
            "submission": {"user_id": 99, "score": 0, "grade": "0", "posted_at": "2026-12-20T18:00:00Z"}
        }, {
            "id": 102, "points_possible": 10, "restrict_quantitative_data": true,
            "submission": {"user_id": 99, "score": 10, "grade": "10", "posted_at": "2026-12-20T18:00:00Z"}
        }]"#;
        let server = MockServer::start(vec![
            MockResponse::json(
                r#"{
                "restrict_quantitative_data": true,
                "enrollments": [{"user_id": 99, "type": "student", "computed_current_score": 50}]
            }"#,
            ),
            MockResponse::json(rows),
            MockResponse::json(
                r#"{
                "enrollments": [{"user_id": 99, "type": "student", "computed_current_score": 50}]
            }"#,
            ),
            MockResponse::json(rows),
        ])
        .await;
        let client = server.client();
        let page = PageAt::first();
        let course_restricted = client
            .mcp_course_grades(Id(7), Id(99), &page)
            .await
            .unwrap();
        assert!(course_restricted.quantitative_data_restricted);
        assert_eq!(course_restricted.current_percent, None);
        assert_eq!(course_restricted.assignments.rows[0].possible, None);
        assert_eq!(course_restricted.assignments.rows[0].grade.score, None);

        let course_visible = client
            .mcp_course_grades(Id(7), Id(99), &page)
            .await
            .unwrap();
        assert!(!course_visible.quantitative_data_restricted);
        assert_eq!(course_visible.current_percent, Some(50.0));
        assert_eq!(course_visible.assignments.rows[0].grade.score, Some(0.0));
        assert_eq!(course_visible.assignments.rows[1].possible, None);
        assert_eq!(course_visible.assignments.rows[1].grade.grade, None);
    }

    #[test]
    fn mcp_grades_reject_mismatched_identity_and_explicit_staff_enrollment() {
        let enrollment: GradeEnrollmentDto =
            serde_json::from_str(r#"{"user_id":99,"type":"teacher","role":"Student"}"#).unwrap();
        assert!(!enrollment.is_own_student_enrollment(Id(99)));

        let error = McpPostedGrade::default()
            .for_student(Some(Id(100)), Id(99), false)
            .unwrap_err();
        assert_eq!(error.kind, ApiErrorKind::InvalidResponse);
    }

    #[tokio::test]
    async fn gradebook_marks_incomplete_on_mid_scan_failure_preserving_rows() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = Url::parse(&format!("http://{addr}")).unwrap();
        let next_link = format!(
            "<{base_url}api/v1/courses/7/assignments?page=2&per_page=32&override_assignment_dates=true&include%5B%5D=submission>; rel=\"next\""
        );

        let server_task = tokio::spawn(async move {
            let responses = [
                MockResponse::json(r#"{"apply_assignment_group_weights":false}"#),
                MockResponse::json(r#"[{"id":10,"position":1,"name":"HW","rules":{}}]"#),
                MockResponse {
                    status: "200 OK",
                    headers: vec![("Link", next_link)],
                    body: r#"[{"id":101,"assignment_group_id":10,"position":1,"name":"HW1","points_possible":10,"published":true}]"#.into(),
                },
                MockResponse {
                    status: "403 Forbidden",
                    headers: Vec::new(),
                    body: r#"{"errors":[{"message":"forbidden"}]}"#.into(),
                },
            ];
            for resp in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let _ = socket.read(&mut buf).await.unwrap_or(0);
                let mut head = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp.status,
                    resp.body.len()
                );
                for (k, v) in resp.headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(resp.body.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });

        let client = CanvasClient::new(base_url, AuthHeader::pat("test-token").unwrap()).unwrap();
        let gb = client.gradebook(Id(7), Id(99)).await.unwrap();
        server_task.await.unwrap();

        assert_eq!(gb.aggregate, AggregatePolicy::Incomplete);
        assert_eq!(gb.rows.len(), 1);
        assert_eq!(gb.rows[0].assignment, Id(101));
    }

    #[tokio::test]
    async fn gradebook_propagates_403_on_course_fetch() {
        let server = MockServer::start(vec![MockResponse {
            status: "403 Forbidden",
            headers: Vec::new(),
            body: r#"{"errors":[{"message":"forbidden"}]}"#.into(),
        }])
        .await;

        let err = server.client().gradebook(Id(7), Id(99)).await.unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Permission);
    }
}
