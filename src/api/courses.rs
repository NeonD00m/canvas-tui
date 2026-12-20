use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::api::client::{
    CanvasClient, build_page_url, deserialize_id, deserialize_opt_bool_default_false,
    deserialize_opt_datetime, deserialize_opt_f64, deserialize_opt_id, sanitize_bounded,
};
use crate::limits;
use crate::models::common::{ApiResult, CourseInclude, Id, Page, bounded_sanitized_multiline};
use crate::models::course::{Course, CourseRow, EnrollmentTotals, FeedKind, FeedRow, FeedTarget};
use crate::state::navigation::{CourseScope, HomeKind, PageAt};

const COURSES_PATH: &str = "/api/v1/courses";
const MAX_SCOPED_COURSE_PAGES: usize = 8;

impl CanvasClient {
    /// Fetch active available courses with favorite flags, preserving Canvas order.
    pub async fn courses(&self, at: &PageAt) -> ApiResult<Page<CourseRow>> {
        self.courses_scoped(CourseScope::Present, at, Utc::now())
            .await
    }

    /// Fetch courses for a specific enrollment scope (`Present`, `Future`, or `Past`).
    pub async fn courses_scoped(
        &self,
        scope: CourseScope,
        at: &PageAt,
        now: DateTime<Utc>,
    ) -> ApiResult<Page<CourseRow>> {
        match scope {
            CourseScope::Present => {
                let request_url = build_page_url(
                    COURSES_PATH,
                    &[
                        ("enrollment_state", "active"),
                        ("state[]", "available"),
                        ("include[]", "favorites"),
                        ("include[]", "term"),
                    ],
                    at,
                )?;
                let (raw, links): (Vec<CourseRowDto>, _) =
                    self.get_json_collection(&request_url, COURSES_PATH).await?;

                let rows = raw
                    .into_iter()
                    .take(limits::MAX_ROWS_PER_PAGE)
                    .map(map_course_row)
                    .collect();

                Ok(Page {
                    rows,
                    prev: links.prev,
                    next: links.next,
                })
            }
            CourseScope::Future => {
                let all = self
                    .fetch_course_pages(&[
                        ("state[]", "available"),
                        ("state[]", "unpublished"),
                        ("include[]", "favorites"),
                        ("include[]", "term"),
                    ])
                    .await?;
                let mut rows: Vec<CourseRow> = all
                    .into_iter()
                    .filter(|row| row.start_at.is_some_and(|s| s > now))
                    .collect();
                // Show published (openable) future courses first, then by start date, then name.
                rows.sort_by(|a, b| {
                    a.unpublished
                        .cmp(&b.unpublished)
                        .then_with(|| a.start_at.cmp(&b.start_at))
                        .then_with(|| a.name.cmp(&b.name))
                        .then_with(|| a.id.cmp(&b.id))
                });
                rows.truncate(limits::MAX_ROWS_PER_PAGE);
                Ok(Page::from_rows(rows))
            }
            CourseScope::Past => {
                let all = self
                    .fetch_course_pages(&[
                        ("enrollment_state", "completed"),
                        ("include[]", "favorites"),
                        ("include[]", "term"),
                    ])
                    .await?;
                let mut rows: Vec<CourseRow> = all
                    .into_iter()
                    .filter(|row| {
                        let is_future = row.start_at.is_some_and(|s| s > now);
                        !is_future
                            && (row.access_restricted_by_date
                                || row.end_at.is_some_and(|e| e < now))
                    })
                    .collect();
                // Most recent past courses first, date-restricted unnamed ones last.
                rows.sort_by(|a, b| {
                    a.access_restricted_by_date
                        .cmp(&b.access_restricted_by_date)
                        .then_with(|| b.end_at.cmp(&a.end_at))
                        .then_with(|| a.name.cmp(&b.name))
                        .then_with(|| a.id.cmp(&b.id))
                });
                rows.truncate(limits::MAX_ROWS_PER_PAGE);
                Ok(Page::from_rows(rows))
            }
        }
    }

    async fn fetch_course_pages(&self, fixed_query: &[(&str, &str)]) -> ApiResult<Vec<CourseRow>> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut page_at = PageAt {
            cursor: None,
            ordinal: 0,
            page_size: limits::MAX_ROWS_PER_PAGE as u8,
        };

        for _ in 0..MAX_SCOPED_COURSE_PAGES {
            let request_url = build_page_url(COURSES_PATH, fixed_query, &page_at)?;
            let (raw, links): (Vec<CourseRowDto>, _) =
                self.get_json_collection(&request_url, COURSES_PATH).await?;
            for dto in raw {
                if seen.insert(dto.id) {
                    out.push(map_course_row(dto));
                }
            }
            match links.next {
                Some(next) => {
                    page_at.cursor = Some(next);
                    page_at.ordinal = page_at.ordinal.saturating_add(1);
                }
                None => break,
            }
        }
        Ok(out)
    }

    /// Fetch course metadata, optionally including `syllabus_body` or grade totals.
    pub async fn course(&self, id: Id, include: CourseInclude) -> ApiResult<Course> {
        let path = format!("/api/v1/courses/{id}");
        let request_url = match include {
            CourseInclude::Basic => path.clone(),
            CourseInclude::Syllabus => format!("{path}?include%5B%5D=syllabus_body"),
            CourseInclude::Grades => {
                format!(
                    "{path}?include%5B%5D=total_scores&include%5B%5D=current_grading_period_scores"
                )
            }
        };
        let dto: CourseDto = self.get_json_detail(&request_url, &path).await?;

        let code = dto.course_code.as_deref().map(str::trim).unwrap_or("");
        let name = dto
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| (!code.is_empty()).then_some(code))
            .map(|s| sanitize_bounded(s, limits::MAX_TITLE_BYTES))
            .unwrap_or_else(|| {
                sanitize_bounded(&format!("Course {}", dto.id), limits::MAX_TITLE_BYTES)
            });

        let (default_view, default_view_raw) = map_default_view(dto.default_view.as_deref());
        let syllabus_body = dto
            .syllabus_body
            .as_deref()
            .map(|b| bounded_sanitized_multiline(b, limits::MAX_HTML_INPUT_BYTES));

        let totals = if dto.hide_final_grades || dto.restrict_quantitative_data {
            None
        } else {
            dto.enrollments.as_deref().and_then(find_student_totals)
        };

        Ok(Course {
            id: dto.id,
            name,
            course_code: sanitize_bounded(code, limits::MAX_TITLE_BYTES),
            default_view,
            default_view_raw,
            syllabus_body,
            start_at: dto.start_at,
            end_at: dto.end_at,
            apply_assignment_group_weights: dto.apply_assignment_group_weights,
            has_grading_periods: dto.has_grading_periods,
            has_weighted_grading_periods: dto.has_weighted_grading_periods,
            hide_final_grades: dto.hide_final_grades,
            restrict_quantitative_data: dto.restrict_quantitative_data,
            totals,
        })
    }

    /// Fetch a page of the course activity stream feed.
    pub async fn feed(&self, course: Id, at: &PageAt) -> ApiResult<Page<FeedRow>> {
        let path = format!("/api/v1/courses/{course}/activity_stream");
        let request_url = build_page_url(&path, &[], at)?;
        let (raw, links): (Vec<ActivityStreamItemDto>, _) =
            self.get_json_collection(&request_url, &path).await?;

        let rows = raw
            .into_iter()
            .take(limits::MAX_ROWS_PER_PAGE)
            .map(|dto| {
                let eff_course = dto.course_id.unwrap_or(course);
                let (kind, target) = map_feed_item(eff_course, &dto);
                let title = dto
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Activity item");
                FeedRow {
                    id: dto.id,
                    kind,
                    title: sanitize_bounded(title, limits::MAX_TITLE_BYTES),
                    created_at: dto.created_at.or(dto.updated_at),
                    target,
                }
            })
            .collect();

        Ok(Page {
            rows,
            prev: links.prev,
            next: links.next,
        })
    }
}

#[derive(Deserialize)]
struct CourseTermDto {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct CourseRowDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    course_code: Option<String>,
    #[serde(default)]
    is_favorite: Option<bool>,
    #[serde(default)]
    workflow_state: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    access_restricted_by_date: bool,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    start_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    end_at: Option<DateTime<Utc>>,
    #[serde(default)]
    term: Option<CourseTermDto>,
}

fn map_course_row(dto: CourseRowDto) -> CourseRow {
    let code = dto.course_code.as_deref().map(str::trim).unwrap_or("");
    let fallback_name = if dto.access_restricted_by_date {
        format!("Restricted past course (ID {})", dto.id)
    } else {
        format!("Course {}", dto.id)
    };
    let name = dto
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| (!code.is_empty()).then_some(code))
        .map(|s| sanitize_bounded(s, limits::MAX_TITLE_BYTES))
        .unwrap_or_else(|| sanitize_bounded(&fallback_name, limits::MAX_TITLE_BYTES));
    let term_name = dto
        .term
        .and_then(|t| t.name)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_bounded(&s, limits::MAX_TITLE_BYTES));
    let unpublished = dto
        .workflow_state
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("unpublished"));
    CourseRow {
        id: dto.id,
        name,
        course_code: sanitize_bounded(code, limits::MAX_TITLE_BYTES),
        is_favorite: dto.is_favorite,
        term_name,
        start_at: dto.start_at,
        end_at: dto.end_at,
        unpublished,
        access_restricted_by_date: dto.access_restricted_by_date,
    }
}

#[derive(Deserialize)]
struct CourseDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    course_code: Option<String>,
    #[serde(default)]
    default_view: Option<String>,
    #[serde(default)]
    syllabus_body: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    start_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    end_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    apply_assignment_group_weights: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    has_grading_periods: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    has_weighted_grading_periods: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    hide_final_grades: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    restrict_quantitative_data: bool,
    #[serde(default)]
    enrollments: Option<Vec<CourseEnrollmentDto>>,
}

#[derive(Deserialize)]
struct CourseEnrollmentDto {
    #[serde(rename = "type", default)]
    enrollment_type: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    computed_current_score: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_opt_f64")]
    computed_final_score: Option<f64>,
}

#[derive(Deserialize)]
struct ActivityStreamItemDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(rename = "type", default)]
    item_type: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    created_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    updated_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    course_id: Option<Id>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    assignment_id: Option<Id>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    announcement_id: Option<Id>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    discussion_topic_id: Option<Id>,
}

fn map_default_view(raw: Option<&str>) -> (Option<HomeKind>, Option<Box<str>>) {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, None);
    };
    let kind = match trimmed.to_ascii_lowercase().as_str() {
        "feed" => Some(HomeKind::Feed),
        "wiki" => Some(HomeKind::Wiki),
        "modules" => Some(HomeKind::Modules),
        "syllabus" => Some(HomeKind::Syllabus),
        "assignments" => Some(HomeKind::Assignments),
        _ => None,
    };
    let bounded = sanitize_bounded(trimmed, limits::MAX_TITLE_BYTES);
    (kind, Some(bounded))
}

fn find_student_totals(enrollments: &[CourseEnrollmentDto]) -> Option<EnrollmentTotals> {
    let student = enrollments.iter().find(|e| {
        let type_match = e.enrollment_type.as_deref().is_some_and(|t| {
            t.eq_ignore_ascii_case("student") || t.eq_ignore_ascii_case("StudentEnrollment")
        });
        let role_match = e
            .role
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("StudentEnrollment"));
        type_match || role_match
    })?;
    Some(EnrollmentTotals {
        current_score: student.computed_current_score,
        final_score: student.computed_final_score,
    })
}

fn map_feed_item(course: Id, dto: &ActivityStreamItemDto) -> (FeedKind, FeedTarget) {
    match dto
        .item_type
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("announcement") => {
            let target = dto
                .announcement_id
                .or(dto.discussion_topic_id)
                .map(|topic| FeedTarget::Announcement { course, topic })
                .unwrap_or(FeedTarget::None);
            (FeedKind::Announcement, target)
        }
        Some("discussiontopic" | "discussion_topic") => {
            let target = dto
                .assignment_id
                .map(|assignment| FeedTarget::Assignment { course, assignment })
                .unwrap_or(FeedTarget::None);
            (FeedKind::Discussion, target)
        }
        Some("assignment") => {
            let target = dto
                .assignment_id
                .map(|assignment| FeedTarget::Assignment { course, assignment })
                .unwrap_or(FeedTarget::None);
            (FeedKind::Assignment, target)
        }
        Some("submission") => {
            let target = dto
                .assignment_id
                .map(|assignment| FeedTarget::Assignment { course, assignment })
                .unwrap_or(FeedTarget::None);
            (FeedKind::Submission, target)
        }
        _ => (FeedKind::Other, FeedTarget::None),
    }
}

#[cfg(test)]
mod tests {
    use reqwest::Url;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::api::AuthHeader;
    use crate::models::common::ApiErrorKind;

    async fn serve_once(status: &str, body: String) -> (Url, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = Url::parse(&format!("http://127.0.0.1:{}", addr.port())).unwrap();
        let status = status.to_owned();

        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            while let Ok(n) = stream.read(&mut tmp).await {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&buf).into_owned();
            let resp = format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
            head
        });
        (base_url, handle)
    }

    #[tokio::test]
    async fn courses_preserves_order_favorites_and_caps_rows() {
        let mut items = vec![
            serde_json::json!({ "id": 3, "name": "Z Course", "course_code": "Z101", "is_favorite": true }),
            serde_json::json!({ "id": "1", "name": "A Course", "course_code": "A101", "is_favorite": false }),
        ];
        for i in 10..90u64 {
            items.push(serde_json::json!({ "id": i, "name": format!("C{i}"), "course_code": format!("C{i}") }));
        }
        let body = serde_json::Value::Array(items).to_string();
        let (base_url, handle) = serve_once("200 OK", body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let page = client.courses(&PageAt::first()).await.unwrap();
        let req = handle.await.unwrap();

        assert!(req.contains("enrollment_state=active"));
        assert!(req.contains("state%5B%5D=available"));
        assert!(req.contains("include%5B%5D=favorites"));
        assert_eq!(page.rows.len(), limits::MAX_ROWS_PER_PAGE);
        assert_eq!(page.rows[0].id, Id(3));
        assert_eq!(page.rows[0].is_favorite, Some(true));
        assert_eq!(page.rows[1].id, Id(1));
        assert_eq!(page.rows[1].is_favorite, Some(false));
    }

    #[tokio::test]
    async fn course_maps_default_view_and_student_totals() {
        let body = serde_json::json!({
            "id": 42,
            "name": "Systems",
            "course_code": "CS177",
            "default_view": "modules",
            "apply_assignment_group_weights": true,
            "has_grading_periods": true,
            "has_weighted_grading_periods": false,
            "hide_final_grades": false,
            "restrict_quantitative_data": false,
            "enrollments": [
                {
                    "type": "student",
                    "role": "StudentEnrollment",
                    "computed_current_score": 92.5,
                    "computed_final_score": 88
                }
            ]
        })
        .to_string();

        let (base_url, handle) = serve_once("200 OK", body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let course = client.course(Id(42), CourseInclude::Grades).await.unwrap();
        let req = handle.await.unwrap();

        assert!(req.contains("include%5B%5D=total_scores"));
        assert!(req.contains("include%5B%5D=current_grading_period_scores"));
        assert_eq!(course.default_view, Some(HomeKind::Modules));
        assert!(course.apply_assignment_group_weights);
        assert!(course.has_grading_periods);
        assert!(!course.has_weighted_grading_periods);
        assert_eq!(
            course.totals,
            Some(EnrollmentTotals {
                current_score: Some(92.5),
                final_score: Some(88.0),
            })
        );
    }

    #[tokio::test]
    async fn course_hides_totals_when_restricted_and_preserves_unknown_view() {
        let body = serde_json::json!({
            "id": 43,
            "name": "Studio",
            "course_code": "ART1",
            "default_view": "custom_landing",
            "hide_final_grades": true,
            "enrollments": [
                {
                    "type": "student",
                    "role": "StudentEnrollment",
                    "computed_current_score": 95.0,
                    "computed_final_score": 90.0
                }
            ]
        })
        .to_string();

        let (base_url, handle) = serve_once("200 OK", body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let course = client
            .course(Id(43), CourseInclude::Syllabus)
            .await
            .unwrap();
        let req = handle.await.unwrap();

        assert!(req.contains("include%5B%5D=syllabus_body"));
        assert_eq!(course.default_view, None);
        assert_eq!(course.default_view_raw.as_deref(), Some("custom_landing"));
        assert_eq!(course.totals, None);
    }

    #[tokio::test]
    async fn feed_handles_camino_submission_announcement_and_unknown() {
        let body = serde_json::json!([
            {
                "id": 1001,
                "type": "Submission",
                "title": "Lab 2 graded",
                "course_id": 55,
                "assignment_id": 200,
                "created_at": "2026-12-01T10:00:00Z"
            },
            {
                "id": 1002,
                "type": "Announcement",
                "title": "Exam info",
                "announcement_id": 300,
                "created_at": "2026-12-02T10:00:00Z"
            },
            {
                "id": 1003,
                "type": "Message",
                "title": "Office hours"
            }
        ])
        .to_string();

        let (base_url, handle) = serve_once("200 OK", body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let page = client.feed(Id(55), &PageAt::first()).await.unwrap();
        handle.await.unwrap();

        assert_eq!(page.rows.len(), 3);
        assert_eq!(page.rows[0].kind, FeedKind::Submission);
        assert_eq!(
            page.rows[0].target,
            FeedTarget::Assignment {
                course: Id(55),
                assignment: Id(200)
            }
        );
        assert_eq!(page.rows[1].kind, FeedKind::Announcement);
        assert_eq!(
            page.rows[1].target,
            FeedTarget::Announcement {
                course: Id(55),
                topic: Id(300)
            }
        );
        assert_eq!(page.rows[2].kind, FeedKind::Other);
        assert_eq!(page.rows[2].target, FeedTarget::None);
    }

    #[tokio::test]
    async fn feed_returns_permission_error_on_403() {
        let (base_url, handle) = serve_once("403 Forbidden", r#"{"errors":[]}"#.to_owned()).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let err = client.feed(Id(55), &PageAt::first()).await.unwrap_err();
        handle.await.unwrap();
        assert_eq!(err.kind, ApiErrorKind::Permission);
    }
}
