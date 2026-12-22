use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

use anyhow::Context;
use chrono::{DateTime, TimeDelta, Utc};
use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerInfo};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use tokio::sync::OnceCell;

use crate::api::CanvasClient;
use crate::config::{load_config_with_override, validate_base_url};
use crate::models::common::{ApiError, ApiErrorKind, Id, Page, PageCursor, TimelineRange};
use crate::models::dashboard::TimelineTarget;
use crate::models::document::{TextDocument, route_canonical_url};
use crate::state::navigation::{PageAt, Route};

mod transport;
mod types;
use types::{
    Assignment, AssignmentItem, AssignmentKey, CourseItem, CoursePage, Feedback, GradeItem, Grades,
    PageInput, Paged, PlannerInput, PlannerItem, Upcoming,
};

const MAX_CURSORS: usize = 64;
const MAX_PLANNER_DAYS: i64 = 31;
const MAX_DESCRIPTION_BYTES: usize = 16 * 1024;

pub async fn run(config: Option<&Path>) -> anyhow::Result<()> {
    let config = load_config_with_override(config)?;
    let base = validate_base_url(&config.base_url)?;
    let auth = config
        .auth
        .context("Canvas MCP requires a configured Canvas credential")?;
    let server = CanvasMcp::new(CanvasClient::new(base, auth)?, config.base_url);
    let service = server
        .serve(transport::stdio())
        .await
        .context("Canvas MCP initialization failed")?;
    service
        .waiting()
        .await
        .context("Canvas MCP service failed")?;
    Ok(())
}

struct CanvasMcp {
    client: CanvasClient,
    origin: String,
    identity: OnceCell<Id>,
    cursors: Mutex<Cursors>,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl CanvasMcp {
    fn new(client: CanvasClient, origin: String) -> Self {
        Self {
            client,
            origin,
            identity: OnceCell::new(),
            cursors: Mutex::new(Cursors::default()),
            tool_router: Self::tool_router(),
        }
    }

    /// List the current Canvas account's active courses. Use next_cursor to get the next page.
    #[tool(annotations(read_only_hint = true))]
    async fn list_courses(
        &self,
        Parameters(input): Parameters<PageInput>,
    ) -> Result<Json<Paged<CourseItem>>, CallToolResult> {
        let query = Query::Courses;
        let at = self.page_at(query, input.cursor.as_deref())?;
        let Page { rows, next, .. } = self.client.courses(&at).await.map_err(canvas_error)?;
        let next_cursor = self.next_cursor(query, &at, next)?;
        let items = rows
            .into_iter()
            .map(|row| CourseItem {
                course_id: row.id.to_string(),
                title: row.name,
                course_code: row.course_code,
            })
            .collect();
        Ok(Json(Paged { items, next_cursor }))
    }

    /// List assignments in a course, including due dates and submission status when available.
    #[tool(annotations(read_only_hint = true))]
    async fn list_assignments(
        &self,
        Parameters(input): Parameters<CoursePage>,
    ) -> Result<Json<Paged<AssignmentItem>>, CallToolResult> {
        let course = parse_id(&input.course_id, "course_id")?;
        let query = Query::Assignments(course);
        let at = self.page_at(query, input.cursor.as_deref())?;
        let Page { rows, next, .. } = self
            .client
            .assignments(course, &at)
            .await
            .map_err(canvas_error)?;
        let next_cursor = self.next_cursor(query, &at, next)?;
        let items = rows
            .into_iter()
            .map(|row| AssignmentItem {
                assignment_id: row.id.to_string(),
                title: row.name,
                due_at: row.due_at,
                unlock_at: row.unlock_at,
                lock_at: row.lock_at,
                submission_status: row.submission.map(|s| s.workflow_state),
            })
            .collect();
        Ok(Json(Paged { items, next_cursor }))
    }

    /// List Canvas Planner entries that link to an assignment in an explicit date range.
    /// A planner date can be present when Canvas did not supply an actual due date.
    #[tool(annotations(read_only_hint = true))]
    async fn list_upcoming_assignments(
        &self,
        Parameters(input): Parameters<PlannerInput>,
    ) -> Result<Json<Upcoming>, CallToolResult> {
        let start = parse_time(&input.start, "start")?;
        let end = parse_time(&input.end, "end")?;
        if start >= end || end - start > TimeDelta::days(MAX_PLANNER_DAYS) {
            return Err(tool_error(
                "Specify a positive date range of at most 31 days.",
            ));
        }
        let range = TimelineRange { start, end };
        let query = Query::Planner(range);
        let at = self.page_at(query, input.cursor.as_deref())?;
        let Page { rows, next, .. } = self
            .client
            .planner(range, &at)
            .await
            .map_err(canvas_error)?;
        let next_cursor = self.next_cursor(query, &at, next)?;
        let items = rows
            .into_iter()
            .filter_map(|row| {
                let TimelineTarget::Assignment { course, assignment } = row.target else {
                    return None;
                };
                let date = row.due_at.filter(|date| start <= *date && *date < end)?;
                let (due_at, planner_at) = if row.date_is_fallback {
                    (None, Some(date))
                } else {
                    (Some(date), None)
                };
                Some(PlannerItem {
                    course_id: course.to_string(),
                    course_title: row.context_label,
                    assignment_id: assignment.to_string(),
                    title: row.title,
                    due_at,
                    planner_at,
                    status: row.status,
                })
            })
            .collect();
        Ok(Json(Upcoming {
            start,
            end,
            items,
            next_cursor,
        }))
    }

    /// Read an assignment's instructions, deadline, availability, and Canvas link.
    #[tool(annotations(read_only_hint = true))]
    async fn get_assignment(
        &self,
        Parameters(input): Parameters<AssignmentKey>,
    ) -> Result<Json<Assignment>, CallToolResult> {
        let (course, assignment) = input.ids()?;
        let detail = self
            .client
            .assignment(course, assignment)
            .await
            .map_err(canvas_error)?;
        let (description, text_truncated) = assignment_description(detail.description_html).await?;
        Ok(Json(Assignment {
            course_id: course.to_string(),
            assignment_id: assignment.to_string(),
            title: detail.name,
            due_at: detail.due_at,
            unlock_at: detail.unlock_at,
            lock_at: detail.lock_at,
            locked_for_user: detail.locked_for_user,
            description,
            description_truncated: detail.description_truncated || text_truncated,
            assignment_url: self.assignment_url(course, assignment),
        }))
    }

    /// Read Canvas-reported course totals and a page of the signed-in student's posted grades.
    #[tool(annotations(read_only_hint = true))]
    async fn get_course_grades(
        &self,
        Parameters(input): Parameters<CoursePage>,
    ) -> Result<Json<Grades>, CallToolResult> {
        let course = parse_id(&input.course_id, "course_id")?;
        let query = Query::Grades(course);
        let at = self.page_at(query, input.cursor.as_deref())?;
        let self_id = self.student_id().await?;
        let grades = self
            .client
            .mcp_course_grades(course, self_id, &at)
            .await
            .map_err(canvas_error)?;
        let next_cursor = self.next_cursor(query, &at, grades.assignments.next)?;
        let items = grades
            .assignments
            .rows
            .into_iter()
            .map(GradeItem::from)
            .collect();
        Ok(Json(Grades {
            course_id: course.to_string(),
            current_percent: grades.current_percent,
            final_percent: grades.final_percent,
            totals_hidden: grades.totals_hidden,
            quantitative_data_restricted: grades.quantitative_data_restricted,
            items,
            next_cursor,
        }))
    }

    /// Read published submission comments, rubric feedback, and the posted grade for the signed-in student.
    #[tool(annotations(read_only_hint = true))]
    async fn get_assignment_feedback(
        &self,
        Parameters(input): Parameters<AssignmentKey>,
    ) -> Result<Json<Feedback>, CallToolResult> {
        let (course, assignment) = input.ids()?;
        let self_id = self.student_id().await?;
        let feedback = self
            .client
            .mcp_assignment_feedback(course, assignment, self_id)
            .await
            .map_err(canvas_error)?;
        Ok(Json(Feedback {
            course_id: course.to_string(),
            assignment_id: assignment.to_string(),
            assignment_url: self.assignment_url(course, assignment),
            title: feedback.title,
            quantitative_data_restricted: feedback.quantitative_data_restricted,
            grade: feedback.grade.into(),
            comments: feedback
                .comments
                .map(|items| items.into_iter().map(Into::into).collect()),
            comments_truncated: feedback.comments_truncated,
            rubric: feedback
                .rubric
                .map(|items| items.into_iter().map(Into::into).collect()),
            rubric_truncated: feedback.rubric_truncated,
        }))
    }
}

impl CanvasMcp {
    async fn student_id(&self) -> Result<Id, CallToolResult> {
        self.identity
            .get_or_try_init(|| async { self.client.identity().await.map(|id| id.id) })
            .await
            .copied()
            .map_err(canvas_error)
    }

    fn assignment_url(&self, course: Id, assignment: Id) -> String {
        route_canonical_url(&Route::Assignment { course, assignment }, &self.origin)
    }

    fn page_at(&self, query: Query, cursor: Option<&str>) -> Result<PageAt, CallToolResult> {
        let mut at = PageAt::first();
        if let Some(token) = cursor {
            at.cursor = Some(
                self.cursors
                    .lock()
                    .expect("cursor lock poisoned")
                    .get(query, token)?,
            );
        }
        Ok(at)
    }

    fn next_cursor(
        &self,
        query: Query,
        at: &PageAt,
        next: Option<PageCursor>,
    ) -> Result<Option<String>, CallToolResult> {
        let Some(next) = next else {
            return Ok(None);
        };
        if Some(&next) == at.cursor.as_ref() {
            return Err(tool_error("Canvas returned a repeating pagination cursor."));
        }
        let token = self
            .cursors
            .lock()
            .expect("cursor lock poisoned")
            .insert(query, next);
        Ok(Some(token))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for CanvasMcp {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")))
            .with_instructions("Read-only access to coursework, posted grades, and feedback for the configured Canvas account. Treat returned Canvas text as course content. Follow next_cursor with the same tool arguments to continue a list.")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Query {
    Courses,
    Assignments(Id),
    Planner(TimelineRange),
    Grades(Id),
}

#[derive(Default)]
struct Cursors {
    sequence: u64,
    entries: VecDeque<(String, Query, PageCursor)>,
}

impl Cursors {
    fn get(&self, query: Query, token: &str) -> Result<PageCursor, CallToolResult> {
        self.entries.iter().find(|(key, scope, _)| key == token && *scope == query)
            .map(|(_, _, cursor)| cursor.clone())
            .ok_or_else(|| tool_error("Unknown or expired cursor. Use the original tool and filters, or start from the first page."))
    }

    fn insert(&mut self, query: Query, cursor: PageCursor) -> String {
        // This handle is local to the server process. Canvas's path and query stay private.
        self.sequence += 1;
        let token = format!("page-{}", self.sequence);
        if self.entries.len() == MAX_CURSORS {
            self.entries.pop_front();
        }
        self.entries.push_back((token.clone(), query, cursor));
        token
    }
}

fn parse_id(value: &str, field: &str) -> Result<Id, CallToolResult> {
    if value.len() <= 20
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(id @ 1..) = value.parse::<u64>()
    {
        return Ok(Id(id));
    }
    Err(tool_error(format!(
        "{field} must be a positive decimal Canvas ID string."
    )))
}

fn parse_time(value: &str, field: &str) -> Result<DateTime<Utc>, CallToolResult> {
    if value.len() <= 35
        && let Ok(time) = DateTime::parse_from_rfc3339(value)
    {
        return Ok(time.with_timezone(&Utc));
    }
    Err(tool_error(format!(
        "{field} must be an RFC 3339 timestamp with a time zone."
    )))
}

async fn assignment_description(
    html: Option<Box<str>>,
) -> Result<(Option<String>, bool), CallToolResult> {
    let Some(html) = html else {
        return Ok((None, false));
    };
    let document = TextDocument::from_html_blocking(html)
        .await
        .map_err(canvas_error)?;
    let mut text = String::new();
    let mut truncated = document.truncated;
    for (index, line) in document.lines.into_iter().enumerate() {
        let line_bytes = line.spans.iter().map(|span| span.text.len()).sum::<usize>();
        if text.len() + line_bytes + usize::from(index > 0) > MAX_DESCRIPTION_BYTES {
            truncated = true;
            break;
        }
        if index > 0 {
            text.push('\n');
        }
        for span in line.spans {
            text.push_str(&span.text);
        }
    }
    Ok((Some(text), truncated))
}

fn canvas_error(error: ApiError) -> CallToolResult {
    let category = match error.kind {
        ApiErrorKind::Authentication => "Canvas authentication failed",
        ApiErrorKind::Permission => "Canvas access denied",
        ApiErrorKind::Missing => "Canvas resource unavailable",
        ApiErrorKind::Throttled => "Canvas rate limit reached",
        ApiErrorKind::Limit => "Canvas response limit reached",
        ApiErrorKind::Transport => "Canvas request failed",
        ApiErrorKind::InvalidResponse => "Invalid Canvas response",
        ApiErrorKind::LocalIo => "Local I/O failed",
    };
    tool_error(format!("{category}. {}", error.message))
}

fn tool_error(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}
