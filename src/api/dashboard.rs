use std::collections::HashSet;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;

use crate::api::client::{
    CanvasClient, build_page_url, deserialize_opt_bool_default_false, deserialize_opt_datetime,
    deserialize_opt_id, sanitize_bounded,
};
use crate::limits;
use crate::models::common::{ApiResult, Id, Page, TimelineRange};
use crate::models::dashboard::{TimelineKind, TimelineRow, TimelineTarget};
use crate::state::navigation::PageAt;

const PLANNER_PATH: &str = "/api/v1/planner/items";
const TODO_PATH: &str = "/api/v1/users/self/todo";

impl CanvasClient {
    /// Fetch a page of planner items inside `range`, dropping non-course rows and
    /// deduplicating within the page by `(course, target kind, target id)`.
    pub async fn planner(&self, range: TimelineRange, at: &PageAt) -> ApiResult<Page<TimelineRow>> {
        let start = range.start.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        let end = range.end.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        let request_url = build_page_url(
            PLANNER_PATH,
            &[("start_date", &start), ("end_date", &end)],
            at,
        )?;
        let (raw, links): (Vec<PlannerItemDto>, _) =
            self.get_json_collection(&request_url, PLANNER_PATH).await?;

        let mut seen = HashSet::with_capacity(raw.len().min(limits::MAX_ROWS_PER_PAGE));
        let mut rows = Vec::with_capacity(raw.len().min(limits::MAX_ROWS_PER_PAGE));

        for item in raw {
            if rows.len() >= limits::MAX_ROWS_PER_PAGE {
                break;
            }
            if !is_course_context(item.context_type.as_deref(), item.course_id) {
                continue;
            }
            let Some(course) = item.course_id else {
                continue;
            };

            let kind = map_plannable_kind(item.plannable_type.as_deref());
            let plannable = item.plannable.unwrap_or_default();
            let target = resolve_planner_target(course, kind, item.plannable_id, &plannable);

            let dedup_key = match &target {
                TimelineTarget::Assignment { assignment, .. } => {
                    Some((course, DedupTarget::Assignment(*assignment)))
                }
                TimelineTarget::Announcement { topic, .. } => {
                    Some((course, DedupTarget::Announcement(*topic)))
                }
                TimelineTarget::None => item
                    .plannable_id
                    .or(plannable.id)
                    .map(|pid| (course, DedupTarget::Other(kind, pid))),
            };
            if let Some(key) = dedup_key
                && !seen.insert(key)
            {
                continue;
            }

            let raw_title = plannable
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled");
            let raw_context = item.context_name.as_deref().map(str::trim).unwrap_or("");
            let due_at = plannable
                .due_at
                .or(plannable.todo_date)
                .or(item.plannable_date);
            let status = summarize_planner_submissions(item.submissions.as_ref(), kind);

            rows.push(TimelineRow {
                course: Some(course),
                context_label: sanitize_bounded(raw_context, limits::MAX_TITLE_BYTES),
                kind,
                target,
                title: sanitize_bounded(raw_title, limits::MAX_TITLE_BYTES),
                due_at,
                #[cfg(feature = "mcp")]
                date_is_fallback: plannable.due_at.is_none() && due_at.is_some(),
                status: sanitize_bounded(status, limits::MAX_TITLE_BYTES),
            });
        }

        Ok(Page {
            rows,
            prev: links.prev,
            next: links.next,
        })
    }

    /// Fetch Canvas's bounded To Do slice, preserving personal entries and unknown
    /// active statuses alongside their context label.
    pub async fn todo(&self) -> ApiResult<Vec<TimelineRow>> {
        let page_at = PageAt {
            cursor: None,
            ordinal: 0,
            page_size: limits::MAX_ROWS_PER_PAGE as u8,
        };
        let request_url = build_page_url(TODO_PATH, &[], &page_at)?;
        let (raw, _links): (Vec<TodoItemDto>, _) =
            self.get_json_collection(&request_url, TODO_PATH).await?;

        let mut rows = Vec::with_capacity(raw.len().min(limits::MAX_ROWS_PER_PAGE));
        for item in raw.into_iter().take(limits::MAX_ROWS_PER_PAGE) {
            let (kind, target, title, due_at) = if let Some(assignment) = item.assignment {
                let target = match (item.course_id, assignment.id) {
                    (Some(course), Some(assignment_id)) => TimelineTarget::Assignment {
                        course,
                        assignment: assignment_id,
                    },
                    _ => TimelineTarget::None,
                };
                let title = assignment
                    .name
                    .as_deref()
                    .or(assignment.title.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Untitled");
                (
                    TimelineKind::Assignment,
                    target,
                    sanitize_bounded(title, limits::MAX_TITLE_BYTES),
                    assignment.due_at,
                )
            } else if let Some(quiz) = item.quiz {
                let target = match (item.course_id, quiz.assignment_id) {
                    (Some(course), Some(assignment_id)) => TimelineTarget::Assignment {
                        course,
                        assignment: assignment_id,
                    },
                    _ => TimelineTarget::None,
                };
                let title = quiz
                    .title
                    .as_deref()
                    .or(quiz.name.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Untitled");
                (
                    TimelineKind::Quiz,
                    target,
                    sanitize_bounded(title, limits::MAX_TITLE_BYTES),
                    quiz.due_at,
                )
            } else {
                (
                    TimelineKind::Other,
                    TimelineTarget::None,
                    sanitize_bounded("To Do item", limits::MAX_TITLE_BYTES),
                    None,
                )
            };

            let context_label =
                format_todo_context(&item.context_name, &item.context_type, item.course_id);
            let status = format_todo_status(item.item_type.as_deref());

            rows.push(TimelineRow {
                course: item.course_id,
                context_label,
                kind,
                target,
                title,
                due_at,
                #[cfg(feature = "mcp")]
                date_is_fallback: false,
                status,
            });
        }

        Ok(rows)
    }
}

#[derive(Hash, PartialEq, Eq)]
enum DedupTarget {
    Assignment(Id),
    Announcement(Id),
    Other(TimelineKind, Id),
}

#[derive(Deserialize)]
struct PlannerItemDto {
    #[serde(default)]
    context_type: Option<String>,
    #[serde(default)]
    context_name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    course_id: Option<Id>,
    #[serde(default)]
    plannable_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    plannable_id: Option<Id>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    plannable_date: Option<DateTime<Utc>>,
    #[serde(default)]
    plannable: Option<PlannableDto>,
    #[serde(default)]
    submissions: Option<PlannerSubmissionsDto>,
}

#[derive(Default, Deserialize)]
struct PlannableDto {
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    id: Option<Id>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    assignment_id: Option<Id>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    due_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    todo_date: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PlannerSubmissionsDto {
    Flag(bool),
    Detail(PlannerSubmissionObjDto),
}

#[derive(Deserialize)]
struct PlannerSubmissionObjDto {
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    submitted: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    excused: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    graded: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    late: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    missing: bool,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    needs_grading: bool,
}

#[derive(Deserialize)]
struct TodoItemDto {
    #[serde(default)]
    context_type: Option<String>,
    #[serde(default)]
    context_name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    course_id: Option<Id>,
    #[serde(rename = "type", default)]
    item_type: Option<String>,
    #[serde(default)]
    assignment: Option<TodoEntityDto>,
    #[serde(default)]
    quiz: Option<TodoEntityDto>,
}

#[derive(Deserialize)]
struct TodoEntityDto {
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    id: Option<Id>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    assignment_id: Option<Id>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    due_at: Option<DateTime<Utc>>,
}

fn is_course_context(context_type: Option<&str>, course_id: Option<Id>) -> bool {
    if course_id.is_none() {
        return false;
    }
    match context_type.map(str::trim) {
        Some(ct) if !ct.is_empty() => ct.eq_ignore_ascii_case("course"),
        _ => true,
    }
}

fn map_plannable_kind(raw: Option<&str>) -> TimelineKind {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("assignment") => TimelineKind::Assignment,
        Some("announcement") => TimelineKind::Announcement,
        Some("discussion_topic" | "discussion") => TimelineKind::Discussion,
        Some("quiz") => TimelineKind::Quiz,
        _ => TimelineKind::Other,
    }
}

fn resolve_planner_target(
    course: Id,
    kind: TimelineKind,
    plannable_id: Option<Id>,
    plannable: &PlannableDto,
) -> TimelineTarget {
    match kind {
        TimelineKind::Assignment => {
            match plannable.assignment_id.or(plannable_id).or(plannable.id) {
                Some(assignment) => TimelineTarget::Assignment { course, assignment },
                None => TimelineTarget::None,
            }
        }
        TimelineKind::Discussion | TimelineKind::Quiz | TimelineKind::Other => {
            match plannable.assignment_id {
                Some(assignment) => TimelineTarget::Assignment { course, assignment },
                None => TimelineTarget::None,
            }
        }
        TimelineKind::Announcement => match plannable_id.or(plannable.id) {
            Some(topic) => TimelineTarget::Announcement { course, topic },
            None => TimelineTarget::None,
        },
    }
}

fn summarize_planner_submissions(
    submissions: Option<&PlannerSubmissionsDto>,
    kind: TimelineKind,
) -> &'static str {
    match submissions {
        Some(PlannerSubmissionsDto::Detail(s)) => {
            if s.excused {
                "Excused"
            } else if s.graded {
                "Graded"
            } else if s.needs_grading {
                "Pending"
            } else if s.submitted {
                if s.late {
                    "Submitted (late)"
                } else {
                    "Submitted"
                }
            } else if s.missing {
                "Missing"
            } else if s.late {
                "Late"
            } else if matches!(kind, TimelineKind::Assignment | TimelineKind::Quiz) {
                "Not submitted"
            } else {
                ""
            }
        }
        Some(PlannerSubmissionsDto::Flag(true)) => "Submitted",
        Some(PlannerSubmissionsDto::Flag(false)) | None => "",
    }
}

fn format_todo_context(
    context_name: &Option<String>,
    context_type: &Option<String>,
    course_id: Option<Id>,
) -> Box<str> {
    if let Some(name) = context_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return sanitize_bounded(name, limits::MAX_TITLE_BYTES);
    }
    if let Some(id) = course_id {
        return sanitize_bounded(&format!("Course {id}"), limits::MAX_TITLE_BYTES);
    }
    if let Some(ct) = context_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return sanitize_bounded(ct, limits::MAX_TITLE_BYTES);
    }
    sanitize_bounded("Personal", limits::MAX_TITLE_BYTES)
}

fn format_todo_status(raw: Option<&str>) -> Box<str> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("submitting") => sanitize_bounded("To submit", limits::MAX_TITLE_BYTES),
        Some("grading") => sanitize_bounded("To grade", limits::MAX_TITLE_BYTES),
        Some(other) if !other.is_empty() => sanitize_bounded(other, limits::MAX_TITLE_BYTES),
        _ => sanitize_bounded("", limits::MAX_TITLE_BYTES),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use reqwest::Url;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::api::AuthHeader;
    use crate::models::common::ApiErrorKind;

    async fn serve_once(
        status: &str,
        headers: &[(&str, String)],
        body: String,
    ) -> (Url, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = Url::parse(&format!("http://127.0.0.1:{}", addr.port())).unwrap();
        let status = status.to_owned();
        let headers = headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect::<Vec<_>>();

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
            let mut out = format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json; charset=utf-8\r\n"
            );
            for (k, v) in headers {
                out.push_str(&format!("{k}: {v}\r\n"));
            }
            out.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
            let _ = stream.write_all(out.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
            head
        });
        (base_url, handle)
    }

    fn test_range() -> TimelineRange {
        TimelineRange {
            start: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(2026, 1, 31, 23, 59, 59).unwrap(),
        }
    }

    #[tokio::test]
    async fn planner_handles_polymorphic_submissions_targets_filtering_and_dedup() {
        let body = serde_json::json!([
            {
                "context_type": "Course",
                "context_name": "CS 101",
                "course_id": 10,
                "plannable_type": "assignment",
                "plannable_id": 500,
                "plannable": { "id": 500, "title": "HW 1", "due_at": "2026-01-10T23:59:00Z" },
                "submissions": { "submitted": true, "late": true }
            },
            {
                "context_type": "Course",
                "context_name": "CS 101",
                "course_id": 10,
                "plannable_type": "discussion_topic",
                "plannable_id": 999,
                "plannable": { "id": 999, "assignment_id": 500, "title": "Duplicate via discussion" },
                "submissions": false
            },
            {
                "context_type": "Course",
                "context_name": "CS 101",
                "course_id": 10,
                "plannable_type": "quiz",
                "plannable_id": 777,
                "plannable": { "id": 777, "assignment_id": 600, "title": "Quiz 1" },
                "submissions": { "graded": true }
            },
            {
                "context_type": "Course",
                "context_name": "CS 101",
                "course_id": 10,
                "plannable_type": "discussion_topic",
                "plannable_id": 888,
                "plannable": { "id": 888, "title": "Unbacked Discussion" },
                "submissions": false
            },
            {
                "context_type": "User",
                "context_name": "Personal",
                "course_id": null,
                "plannable_type": "planner_note",
                "plannable_id": 123,
                "plannable": { "id": 123, "title": "Drop me" },
                "submissions": false
            },
            {
                "context_type": "Course",
                "context_name": "CS 101",
                "course_id": 10,
                "plannable_type": "announcement",
                "plannable_id": 321,
                "plannable": { "id": 321, "title": "Welcome" },
                "submissions": true
            }
        ])
        .to_string();

        let (base_url, handle) = serve_once("200 OK", &[], body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let page = client
            .planner(test_range(), &PageAt::first())
            .await
            .unwrap();
        let req = handle.await.unwrap();
        assert!(req.contains("GET /api/v1/planner/items?"));
        assert!(req.contains("start_date=2026-01-01T00%3A00%3A00Z"));
        assert_eq!(page.rows.len(), 4);

        // Assignment row
        assert_eq!(page.rows[0].kind, TimelineKind::Assignment);
        assert_eq!(
            page.rows[0].target,
            TimelineTarget::Assignment {
                course: Id(10),
                assignment: Id(500)
            }
        );
        assert_eq!(page.rows[0].status.as_ref(), "Submitted (late)");

        // Quiz prefers plannable.assignment_id
        assert_eq!(page.rows[1].kind, TimelineKind::Quiz);
        assert_eq!(
            page.rows[1].target,
            TimelineTarget::Assignment {
                course: Id(10),
                assignment: Id(600)
            }
        );
        assert_eq!(page.rows[1].status.as_ref(), "Graded");

        // Unbacked discussion does NOT treat plannable_id as assignment_id
        assert_eq!(page.rows[2].kind, TimelineKind::Discussion);
        assert_eq!(page.rows[2].target, TimelineTarget::None);

        // Announcement
        assert_eq!(page.rows[3].kind, TimelineKind::Announcement);
        assert_eq!(
            page.rows[3].target,
            TimelineTarget::Announcement {
                course: Id(10),
                topic: Id(321)
            }
        );
        assert_eq!(page.rows[3].status.as_ref(), "Submitted");
    }

    #[tokio::test]
    async fn planner_caps_rows_and_preserves_link_cursors() {
        let mut items = Vec::new();
        for i in 0..80u64 {
            items.push(serde_json::json!({
                "context_type": "Course",
                "context_name": "CS 101",
                "course_id": 10,
                "plannable_type": "assignment",
                "plannable_id": i + 1,
                "plannable": { "id": i + 1, "title": format!("Item {i}") },
                "submissions": false
            }));
        }
        let body = serde_json::Value::Array(items).to_string();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = Url::parse(&format!("http://127.0.0.1:{}", addr.port())).unwrap();
        let link = format!("<{base_url}api/v1/planner/items?page=2&per_page=32>; rel=\"next\"");
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nLink: {link}\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
        });

        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let page = client
            .planner(test_range(), &PageAt::first())
            .await
            .unwrap();
        handle.await.unwrap();
        assert_eq!(page.rows.len(), limits::MAX_ROWS_PER_PAGE);
        assert!(page.prev.is_none());
        assert!(page.next.is_some());
    }

    #[tokio::test]
    async fn todo_keeps_personal_and_unknown_status_with_cap() {
        let mut items = vec![
            serde_json::json!({
                "context_type": "User",
                "course_id": null,
                "type": "custom_review",
                "assignment": { "id": 42, "name": "Personal Task" }
            }),
            serde_json::json!({
                "context_type": "Course",
                "context_name": "Math 20",
                "course_id": 7,
                "type": "submitting",
                "assignment": { "id": 99, "name": "Homework 3", "due_at": "2026-02-01T12:00:00Z" }
            }),
        ];
        for i in 0..70u64 {
            items.push(serde_json::json!({
                "context_type": "Course",
                "course_id": 7,
                "type": "grading",
                "assignment": { "id": 1000 + i, "name": format!("Extra {i}") }
            }));
        }
        let body = serde_json::Value::Array(items).to_string();
        let (base_url, handle) = serve_once("200 OK", &[], body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let rows = client.todo().await.unwrap();
        handle.await.unwrap();

        assert_eq!(rows.len(), limits::MAX_ROWS_PER_PAGE);
        assert_eq!(rows[0].course, None);
        assert_eq!(rows[0].context_label.as_ref(), "User");
        assert_eq!(rows[0].target, TimelineTarget::None);
        assert_eq!(rows[0].status.as_ref(), "custom_review");
        assert_eq!(rows[1].context_label.as_ref(), "Math 20");
        assert_eq!(
            rows[1].target,
            TimelineTarget::Assignment {
                course: Id(7),
                assignment: Id(99)
            }
        );
        assert_eq!(rows[1].status.as_ref(), "To submit");
    }

    #[tokio::test]
    async fn planner_returns_permission_error_on_403() {
        let (base_url, handle) = serve_once(
            "403 Forbidden",
            &[],
            r#"{"errors":[{"message":"unauthorized"}]}"#.to_owned(),
        )
        .await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let err = client
            .planner(test_range(), &PageAt::first())
            .await
            .unwrap_err();
        handle.await.unwrap();
        assert_eq!(err.kind, ApiErrorKind::Permission);
    }
}
