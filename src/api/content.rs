use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::api::client::{
    CanvasClient, build_page_url, deserialize_id, deserialize_opt_datetime, deserialize_opt_id,
    encode_path_segment, sanitize_bounded,
};
use crate::limits;
use crate::models::common::{
    ApiError, ApiErrorKind, ApiResult, Id, Page, bounded_sanitized_multiline,
};
use crate::models::content::{
    Announcement, ModuleCompletion, ModuleItemKind, ModuleItemRow, ModuleRow, ModuleState,
    RosterRow, WikiPage,
};
use crate::state::navigation::{PageAt, PageRef};

impl CanvasClient {
    /// Fetch a course's front wiki page.
    pub async fn front_page(&self, course: Id) -> ApiResult<WikiPage> {
        let path = format!("/api/v1/courses/{course}/front_page");
        let dto: WikiPageDto = self.get_json_detail(&path, &path).await?;
        Ok(map_wiki_page(dto))
    }

    /// Fetch a wiki page by URL slug or numeric `page_id:<id>` reference.
    pub async fn wiki_page(&self, course: Id, page: &PageRef) -> ApiResult<WikiPage> {
        let path = match page {
            PageRef::Slug(slug) => {
                if slug.is_empty() || slug.as_ref() == "." || slug.as_ref() == ".." {
                    return Err(ApiError::new(
                        ApiErrorKind::InvalidResponse,
                        "invalid wiki page slug",
                    ));
                }
                if slug.len() > limits::MAX_SLUG_BYTES {
                    return Err(ApiError::new(
                        ApiErrorKind::Limit,
                        "wiki page slug exceeds allowed size",
                    ));
                }
                let encoded = encode_path_segment(slug);
                format!("/api/v1/courses/{course}/pages/{encoded}")
            }
            PageRef::Id(id) => format!("/api/v1/courses/{course}/pages/page_id:{id}"),
        };
        let dto: WikiPageDto = self.get_json_detail(&path, &path).await?;
        Ok(map_wiki_page(dto))
    }

    /// Fetch an announcement/discussion topic detail (uses `message` HTML).
    pub async fn announcement(&self, course: Id, topic: Id) -> ApiResult<Announcement> {
        let path = format!("/api/v1/courses/{course}/discussion_topics/{topic}");
        let dto: AnnouncementDto = self.get_json_detail(&path, &path).await?;
        let title = dto
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Announcement");
        Ok(Announcement {
            id: dto.id,
            title: sanitize_bounded(title, limits::MAX_TITLE_BYTES),
            message_html: dto
                .message
                .as_deref()
                .map(|m| bounded_sanitized_multiline(m, limits::MAX_HTML_INPUT_BYTES)),
            posted_at: dto.posted_at.or(dto.created_at),
        })
    }

    /// Fetch a page of course modules.
    ///
    /// Fetch a page of modules for a course.
    ///
    /// Canvas omits `state` on some courses (observed live on Camino Courses A & C),
    /// which maps to `None` rather than `Some(ModuleState::Unknown)`.
    pub async fn modules(&self, course: Id, at: &PageAt) -> ApiResult<Page<ModuleRow>> {
        let path = format!("/api/v1/courses/{course}/modules");
        let request_url = build_page_url(&path, &[], at)?;
        let (raw, links): (Vec<ModuleDto>, _) =
            self.get_json_collection(&request_url, &path).await?;

        let rows = raw
            .into_iter()
            .take(limits::MAX_ROWS_PER_PAGE)
            .map(|dto| {
                let name = dto
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| sanitize_bounded(s, limits::MAX_TITLE_BYTES))
                    .unwrap_or_else(|| {
                        sanitize_bounded(&format!("Module {}", dto.id), limits::MAX_TITLE_BYTES)
                    });
                ModuleRow {
                    id: dto.id,
                    name,
                    state: map_module_state(dto.state.as_deref()),
                    items_count: dto.items_count,
                }
            })
            .collect();

        Ok(Page {
            rows,
            prev: links.prev,
            next: links.next,
        })
    }

    /// Fetch a page of items inside an expanded module, including `content_details`.
    pub async fn module_items(
        &self,
        course: Id,
        module: Id,
        at: &PageAt,
    ) -> ApiResult<Page<ModuleItemRow>> {
        let path = format!("/api/v1/courses/{course}/modules/{module}/items");
        let request_url = build_page_url(&path, &[("include[]", "content_details")], at)?;
        let (raw, links): (Vec<ModuleItemDto>, _) =
            self.get_json_collection(&request_url, &path).await?;

        let rows = raw
            .into_iter()
            .take(limits::MAX_ROWS_PER_PAGE)
            .map(|dto| {
                let title = dto
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Untitled");
                let completion = match dto.completion_requirement.and_then(|cr| cr.completed) {
                    Some(true) => ModuleCompletion::Complete,
                    Some(false) => ModuleCompletion::Incomplete,
                    None => ModuleCompletion::Unspecified,
                };
                ModuleItemRow {
                    id: dto.id,
                    title: sanitize_bounded(title, limits::MAX_TITLE_BYTES),
                    kind: map_module_item_kind(dto.item_type.as_deref()),
                    indent: dto.indent.unwrap_or(0),
                    completion,
                    content_id: dto.content_id,
                    page_url: dto
                        .page_url
                        .as_deref()
                        .map(|u| sanitize_bounded(u, limits::MAX_SLUG_BYTES)),
                    html_url: dto
                        .html_url
                        .as_deref()
                        .map(|u| sanitize_bounded(u, limits::MAX_CURSOR_BYTES)),
                }
            })
            .collect();

        Ok(Page {
            rows,
            prev: links.prev,
            next: links.next,
        })
    }

    /// Fetch a page of course roster users with distinct enrollment role labels.
    /// Omitted `enrollments` is preserved as `None` (never coerced to `Some(vec![])`).
    pub async fn roster(&self, course: Id, at: &PageAt) -> ApiResult<Page<RosterRow>> {
        let path = format!("/api/v1/courses/{course}/users");
        let request_url = build_page_url(
            &path,
            &[
                ("enrollment_type[]", "student"),
                ("enrollment_type[]", "teacher"),
                ("enrollment_type[]", "ta"),
                ("include[]", "enrollments"),
            ],
            at,
        )?;
        let (raw, links): (Vec<UserDto>, _) = self.get_json_collection(&request_url, &path).await?;

        let rows = raw
            .into_iter()
            .take(limits::MAX_ROWS_PER_PAGE)
            .map(|dto| {
                let name = dto
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        dto.short_name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .map(|s| sanitize_bounded(s, limits::MAX_DISPLAY_NAME_BYTES))
                    .unwrap_or_else(|| {
                        sanitize_bounded(
                            &format!("User {}", dto.id),
                            limits::MAX_DISPLAY_NAME_BYTES,
                        )
                    });
                let roles = dto.enrollments.map(collect_distinct_roles);
                RosterRow {
                    id: dto.id,
                    name,
                    roles,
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
struct WikiPageDto {
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    #[allow(dead_code)] // Canvas identifies pages with `page_id`, not `id`.
    page_id: Option<Id>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct AnnouncementDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    posted_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    created_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct ModuleDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    items_count: Option<u32>,
}

#[derive(Deserialize)]
struct ModuleItemDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default)]
    title: Option<String>,
    #[serde(rename = "type", default)]
    item_type: Option<String>,
    #[serde(default)]
    indent: Option<u8>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    content_id: Option<Id>,
    #[serde(default)]
    page_url: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    completion_requirement: Option<CompletionRequirementDto>,
}

#[derive(Deserialize)]
struct CompletionRequirementDto {
    #[serde(default)]
    completed: Option<bool>,
}

#[derive(Deserialize)]
struct UserDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    short_name: Option<String>,
    #[serde(default)]
    enrollments: Option<Vec<UserEnrollmentDto>>,
}

#[derive(Deserialize)]
struct UserEnrollmentDto {
    #[serde(default)]
    role: Option<String>,
    #[serde(rename = "type", default)]
    enrollment_type: Option<String>,
}

fn map_wiki_page(dto: WikiPageDto) -> WikiPage {
    let title = dto
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled Page");
    WikiPage {
        title: sanitize_bounded(title, limits::MAX_TITLE_BYTES),
        url: dto
            .url
            .as_deref()
            .map(|u| sanitize_bounded(u, limits::MAX_SLUG_BYTES)),
        body_html: dto
            .body
            .as_deref()
            .map(|b| bounded_sanitized_multiline(b, limits::MAX_HTML_INPUT_BYTES)),
        updated_at: dto.updated_at,
    }
}

fn map_module_state(raw: Option<&str>) -> Option<ModuleState> {
    let raw = raw?;
    Some(match raw.trim().to_ascii_lowercase().as_str() {
        "locked" => ModuleState::Locked,
        "unlocked" => ModuleState::Unlocked,
        "started" => ModuleState::Started,
        "completed" => ModuleState::Completed,
        _ => ModuleState::Unknown,
    })
}

fn map_module_item_kind(raw: Option<&str>) -> ModuleItemKind {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("assignment") => ModuleItemKind::Assignment,
        Some("page") => ModuleItemKind::Page,
        Some("file") => ModuleItemKind::File,
        Some("subheader") => ModuleItemKind::SubHeader,
        Some("discussion" | "discussiontopic" | "discussion_topic") => ModuleItemKind::Discussion,
        Some("quiz") => ModuleItemKind::Quiz,
        Some("externalurl") => ModuleItemKind::ExternalUrl,
        Some("externaltool") => ModuleItemKind::ExternalTool,
        _ => ModuleItemKind::Other,
    }
}

fn collect_distinct_roles(enrollments: Vec<UserEnrollmentDto>) -> Vec<Box<str>> {
    let mut roles: Vec<Box<str>> = Vec::with_capacity(enrollments.len().min(4));
    for e in enrollments {
        let label = e
            .role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                e.enrollment_type
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        if let Some(raw) = label {
            let bounded = sanitize_bounded(raw, limits::MAX_DISPLAY_NAME_BYTES);
            if !roles.iter().any(|existing| existing == &bounded) {
                roles.push(bounded);
            }
        }
    }
    roles
}

#[cfg(test)]
mod tests {
    use reqwest::Url;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::api::AuthHeader;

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
    async fn wiki_page_uses_page_id_prefix_and_encoded_slug() {
        let body = serde_json::json!({
            "page_id": 77,
            "url": "week-1-notes",
            "title": "Week 1 Notes",
            "body": "<p>Hello\nworld</p>",
            "updated_at": "2026-12-01T12:00:00Z"
        })
        .to_string();

        let (base_url, handle) = serve_once("200 OK", body.clone()).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let by_id = client.wiki_page(Id(9), &PageRef::Id(Id(77))).await.unwrap();
        let req_id = handle.await.unwrap();
        assert!(req_id.starts_with("GET /api/v1/courses/9/pages/page_id:77 "));
        assert_eq!(by_id.title.as_ref(), "Week 1 Notes");
        assert_eq!(by_id.url.as_deref(), Some("week-1-notes"));
        assert_eq!(by_id.body_html.as_deref(), Some("<p>Hello\nworld</p>"));

        let (base_url2, handle2) = serve_once("200 OK", body).await;
        let client2 = CanvasClient::new(base_url2, AuthHeader::pat("tok").unwrap()).unwrap();
        let _ = client2
            .wiki_page(Id(9), &PageRef::Slug("week 1/notes".into()))
            .await
            .unwrap();
        let req_slug = handle2.await.unwrap();
        assert!(req_slug.starts_with("GET /api/v1/courses/9/pages/week%201%2Fnotes "));
    }

    #[tokio::test]
    async fn front_page_and_announcement_decode_html() {
        let (base_url, handle) = serve_once(
            "200 OK",
            serde_json::json!({
                "page_id": 1,
                "title": "Home",
                "body": "<h1>Welcome</h1>"
            })
            .to_string(),
        )
        .await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let fp = client.front_page(Id(5)).await.unwrap();
        let req = handle.await.unwrap();
        assert!(req.starts_with("GET /api/v1/courses/5/front_page "));
        assert_eq!(fp.title.as_ref(), "Home");

        let (base_url2, handle2) = serve_once(
            "200 OK",
            serde_json::json!({
                "id": 15,
                "title": "Midterm",
                "message": "<p>Room 101</p>",
                "posted_at": "2026-12-05T08:00:00Z"
            })
            .to_string(),
        )
        .await;
        let client2 = CanvasClient::new(base_url2, AuthHeader::pat("tok").unwrap()).unwrap();
        let ann = client2.announcement(Id(5), Id(15)).await.unwrap();
        let req2 = handle2.await.unwrap();
        assert!(req2.starts_with("GET /api/v1/courses/5/discussion_topics/15 "));
        assert_eq!(ann.id, Id(15));
        assert_eq!(ann.message_html.as_deref(), Some("<p>Room 101</p>"));
    }

    #[tokio::test]
    async fn modules_handles_omitted_state_and_present_state() {
        let body = serde_json::json!([
            { "id": 1, "name": "Week 1", "items_count": 3 },
            { "id": 2, "name": "Week 2", "state": "completed", "items_count": 2 },
            { "id": 3, "name": "Week 3", "state": "locked" }
        ])
        .to_string();

        let (base_url, handle) = serve_once("200 OK", body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let page = client.modules(Id(10), &PageAt::first()).await.unwrap();
        handle.await.unwrap();

        assert_eq!(page.rows.len(), 3);
        assert_eq!(page.rows[0].state, None);
        assert_eq!(page.rows[0].items_count, Some(3));
        assert_eq!(page.rows[1].state, Some(ModuleState::Completed));
        assert_eq!(page.rows[2].state, Some(ModuleState::Locked));
    }

    #[tokio::test]
    async fn module_items_preserves_three_way_completion_and_kind_fields() {
        let body = serde_json::json!([
            {
                "id": 10,
                "title": "Read syllabus",
                "type": "Page",
                "indent": 1,
                "page_url": "syllabus-page",
                "completion_requirement": { "type": "must_view", "completed": true },
                "content_details": { "locked_for_user": false }
            },
            {
                "id": 11,
                "title": "Slides.pdf",
                "type": "File",
                "indent": 2,
                "content_id": 500,
                "completion_requirement": { "type": "must_view", "completed": false },
                "content_details": { "display_name": "Slides.pdf", "locked_for_user": false }
            },
            {
                "id": 12,
                "title": "Header",
                "type": "SubHeader",
                "indent": 0
            },
            {
                "id": 13,
                "title": "HW 1",
                "type": "Assignment",
                "content_id": "888",
                "completion_requirement": { "type": "must_submit" }
            },
            {
                "id": 14,
                "title": "Mystery",
                "type": "FutureCanvasType"
            }
        ])
        .to_string();

        let (base_url, handle) = serve_once("200 OK", body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let page = client
            .module_items(Id(10), Id(20), &PageAt::first())
            .await
            .unwrap();
        let req = handle.await.unwrap();

        assert!(req.contains("include%5B%5D=content_details"));
        assert_eq!(page.rows.len(), 5);
        assert_eq!(page.rows[0].kind, ModuleItemKind::Page);
        assert_eq!(page.rows[0].page_url.as_deref(), Some("syllabus-page"));
        assert_eq!(page.rows[0].completion, ModuleCompletion::Complete);
        assert_eq!(page.rows[1].kind, ModuleItemKind::File);
        assert_eq!(page.rows[1].content_id, Some(Id(500)));
        assert_eq!(page.rows[1].completion, ModuleCompletion::Incomplete);
        assert_eq!(page.rows[2].kind, ModuleItemKind::SubHeader);
        assert_eq!(page.rows[2].completion, ModuleCompletion::Unspecified);
        assert_eq!(page.rows[3].kind, ModuleItemKind::Assignment);
        assert_eq!(page.rows[3].content_id, Some(Id(888)));
        assert_eq!(page.rows[3].completion, ModuleCompletion::Unspecified);
        assert_eq!(page.rows[4].kind, ModuleItemKind::Other);
    }

    #[tokio::test]
    async fn roster_preserves_omitted_enrollments_and_dedups_roles() {
        let body = serde_json::json!([
            { "id": 1, "name": "Alice" },
            {
                "id": 2,
                "name": "Bob",
                "enrollments": [
                    { "type": "StudentEnrollment", "role": "Peer Leader" },
                    { "type": "StudentEnrollment", "role": "Peer Leader" },
                    { "type": "TaEnrollment", "role": "" }
                ]
            },
            {
                "id": 3,
                "name": "Carol",
                "enrollments": []
            }
        ])
        .to_string();

        let (base_url, handle) = serve_once("200 OK", body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let page = client.roster(Id(10), &PageAt::first()).await.unwrap();
        let req = handle.await.unwrap();

        assert!(req.contains("include%5B%5D=enrollments"));
        assert!(req.contains("enrollment_type%5B%5D=student"));
        assert!(req.contains("enrollment_type%5B%5D=teacher"));
        assert!(req.contains("enrollment_type%5B%5D=ta"));
        assert_eq!(page.rows.len(), 3);
        assert_eq!(page.rows[0].roles, None);
        assert_eq!(
            page.rows[1].roles.as_deref(),
            Some(&["Peer Leader".into(), "TaEnrollment".into()][..])
        );
        assert_eq!(page.rows[2].roles.as_deref(), Some(&[][..]));
    }

    #[tokio::test]
    async fn roster_returns_permission_error_on_403() {
        let (base_url, handle) = serve_once("403 Forbidden", r#"{"errors":[]}"#.to_owned()).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let err = client.roster(Id(10), &PageAt::first()).await.unwrap_err();
        handle.await.unwrap();
        assert_eq!(err.kind, ApiErrorKind::Permission);
    }

    #[tokio::test]
    async fn modules_caps_rows_at_max_per_page() {
        let items = (0..80u64)
            .map(|i| serde_json::json!({ "id": i + 1, "name": format!("M{i}") }))
            .collect::<Vec<_>>();
        let body = serde_json::Value::Array(items).to_string();
        let (base_url, handle) = serve_once("200 OK", body).await;
        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let page = client.modules(Id(10), &PageAt::first()).await.unwrap();
        handle.await.unwrap();
        assert_eq!(page.rows.len(), limits::MAX_ROWS_PER_PAGE);
    }
}
