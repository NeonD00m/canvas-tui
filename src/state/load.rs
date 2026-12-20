use chrono::{DateTime, Duration, Local, NaiveDate, NaiveTime, TimeZone, Utc};

use crate::api::client::CanvasClient;
use crate::limits;
use crate::models::assignment::AssignmentView;
use crate::models::common::{ApiErrorKind, ApiResult, Id, Page, TimelineRange};
use crate::models::content::{ModuleView, SyllabusView};
use crate::models::dashboard::DashboardView;
use crate::models::document::TextDocument;
use crate::models::files::{FileView, FolderRow};
use crate::models::grades::{GradeMode, GradeReport, GradeView};
use crate::state::navigation::{DashboardLane, HomeKind, NavEntry, PageAt, Route};
use crate::state::{HomeBody, LoadPayload, LoadReply, LoadRequest, ViewData};

pub async fn load_view(client: CanvasClient, request: LoadRequest) -> LoadReply {
    let result = dispatch(&client, &request.entry, request.self_id).await;
    LoadReply {
        ticket: request.ticket,
        result,
    }
}

async fn dispatch(client: &CanvasClient, entry: &NavEntry, self_id: Id) -> ApiResult<LoadPayload> {
    match &entry.route {
        Route::Dashboard => {
            let view = load_dashboard(client, entry).await?;
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Dashboard(view)),
            })
        }
        Route::Courses => {
            let page = client
                .courses_scoped(entry.course_scope, &entry.pages[0], Utc::now())
                .await?;
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Courses(page)),
            })
        }
        Route::CourseHome { course } => load_course_home(client, *course, entry).await,
        Route::Modules { course } => {
            let view = load_modules(client, *course, entry).await?;
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Modules(view)),
            })
        }
        Route::Page { course, page } => {
            let wiki = client.wiki_page(*course, page).await?;
            let html = wiki.body_html.unwrap_or_default();
            let origin = client
                .base_url()
                .origin()
                .ascii_serialization()
                .into_boxed_str();
            let doc = TextDocument::from_html_blocking_with_base(html, Some(origin))
                .await?
                .with_title(wiki.title);
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Page(doc)),
            })
        }
        Route::Announcement { course, topic } => {
            let ann = client.announcement(*course, *topic).await?;
            let html = ann.message_html.unwrap_or_default();
            let origin = client
                .base_url()
                .origin()
                .ascii_serialization()
                .into_boxed_str();
            let doc = TextDocument::from_html_blocking_with_base(html, Some(origin))
                .await?
                .with_title(ann.title);
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Announcement(doc)),
            })
        }
        Route::Roster { course } => {
            let page = client.roster(*course, &entry.pages[0]).await?;
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Roster(page)),
            })
        }
        Route::Assignment { course, assignment } => {
            let view = load_assignment(client, *course, *assignment, self_id).await?;
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Assignment(view)),
            })
        }
        Route::Grades { course } => {
            let data = client.gradebook(*course, self_id).await?;
            let actual = crate::grade_calc::calculate(&data, GradeMode::GradedOnly, None, None);
            let projected = GradeReport {
                percent: actual.percent,
                groups: actual.groups.clone(),
            };
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Grades(GradeView {
                    data,
                    actual,
                    projected,
                })),
            })
        }
        Route::Files { course, folder } => {
            let view = load_files(client, *course, *folder, entry).await?;
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Files(view)),
            })
        }
    }
}

async fn load_files(
    client: &CanvasClient,
    course: Id,
    folder_override: Option<Id>,
    entry: &NavEntry,
) -> ApiResult<FileView> {
    let folder = match folder_override {
        Some(id) => FolderRow {
            id,
            name: format!("Folder {id}").into_boxed_str(),
            parent_folder_id: None,
            folders_count: None,
            files_count: None,
            locked_for_user: false,
        },
        None => client.root_folder(course).await?,
    };
    let folders = client.folders(folder.id, &entry.pages[0]).await;
    let files = client.files(folder.id, &entry.pages[1]).await;
    Ok(FileView {
        folder,
        folders,
        files,
    })
}

async fn load_course_home(
    client: &CanvasClient,
    course_id: Id,
    entry: &NavEntry,
) -> ApiResult<LoadPayload> {
    let include = if entry.home_override == Some(HomeKind::Syllabus) {
        crate::models::common::CourseInclude::Syllabus
    } else {
        crate::models::common::CourseInclude::Basic
    };
    let mut course = client.course(course_id, include).await?;
    let target_home = entry.home_override.or(course.default_view);
    let default_changed = entry.home_override.is_none()
        && entry
            .resolved_home
            .is_some_and(|prev| Some(prev) != target_home);
    let first_page = PageAt::first();
    let page0 = if default_changed {
        &first_page
    } else {
        &entry.pages[0]
    };

    let body = match target_home {
        Some(HomeKind::Feed) => match client.feed(course_id, page0).await {
            Ok(page) => HomeBody::Feed(page),
            Err(err) => HomeBody::Unavailable(err.message),
        },
        Some(HomeKind::Wiki) => match client.front_page(course_id).await {
            Ok(wiki) => {
                let html = wiki.body_html.unwrap_or_default();
                let origin = client
                    .base_url()
                    .origin()
                    .ascii_serialization()
                    .into_boxed_str();
                let doc = TextDocument::from_html_blocking_with_base(html, Some(origin))
                    .await?
                    .with_title(wiki.title);
                HomeBody::Wiki(doc)
            }
            Err(err) if err.kind == ApiErrorKind::Missing => {
                HomeBody::Unavailable("No front page is configured for this course.".into())
            }
            Err(err) => HomeBody::Unavailable(err.message),
        },
        Some(HomeKind::Modules) => match load_modules(client, course_id, entry).await {
            Ok(mv) => HomeBody::Modules(mv),
            Err(err) => HomeBody::Unavailable(err.message),
        },
        Some(HomeKind::Syllabus) => {
            if course.syllabus_body.is_none() {
                course = client
                    .course(course_id, crate::models::common::CourseInclude::Syllabus)
                    .await?;
            }
            let html = course.syllabus_body.clone().unwrap_or_default();
            let origin = client
                .base_url()
                .origin()
                .ascii_serialization()
                .into_boxed_str();
            let document = TextDocument::from_html_blocking_with_base(html, Some(origin))
                .await?
                .with_title("Syllabus");
            let schedule = client.assignments(course_id, &entry.pages[1]).await;
            HomeBody::Syllabus(SyllabusView { document, schedule })
        }
        Some(HomeKind::Assignments) => match client.assignments(course_id, page0).await {
            Ok(page) => HomeBody::Assignments(page),
            Err(err) => HomeBody::Unavailable(err.message),
        },
        None => {
            let label = course.default_view_raw.as_deref().unwrap_or("unknown");
            HomeBody::Unavailable(
                format!("Unsupported course landing mode: {label}. Use course shortcuts above.")
                    .into(),
            )
        }
    };

    Ok(LoadPayload {
        resolved_home: target_home,
        reset_positions: default_changed,
        view: Box::new(ViewData::CourseHome { course, body }),
    })
}

async fn load_assignment(
    client: &CanvasClient,
    course: Id,
    assignment: Id,
    self_id: Id,
) -> ApiResult<AssignmentView> {
    let detail = client.assignment(course, assignment).await?;
    let html = detail.description_html.clone().unwrap_or_default();
    let origin = client
        .base_url()
        .origin()
        .ascii_serialization()
        .into_boxed_str();
    let description = TextDocument::from_html_blocking_with_base(html, Some(origin))
        .await?
        .with_title(detail.name.clone());
    let submission = client.self_submission(course, assignment, self_id).await;
    Ok(AssignmentView {
        detail,
        description,
        submission,
    })
}

async fn load_modules(
    client: &CanvasClient,
    course_id: Id,
    entry: &NavEntry,
) -> ApiResult<ModuleView> {
    let modules = client.modules(course_id, &entry.pages[0]).await?;
    let items = if let Some(mod_id) = entry.expanded_module {
        Some(
            client
                .module_items(course_id, mod_id, &entry.pages[1])
                .await,
        )
    } else {
        None
    };
    Ok(ModuleView {
        modules,
        expanded_module: entry.expanded_module,
        items,
    })
}

async fn load_dashboard(client: &CanvasClient, entry: &NavEntry) -> ApiResult<DashboardView> {
    match entry.dashboard_lane {
        DashboardLane::Todo => {
            let rows = client.todo().await?;
            Ok(DashboardView {
                lane: DashboardLane::Todo,
                is_todo_slice: true,
                page: Page::from_rows(rows),
            })
        }
        lane => {
            let range = lane_range(lane, entry.dashboard_day, entry.past_window);
            let page = client.planner(range, &entry.pages[0]).await?;
            Ok(DashboardView {
                lane,
                is_todo_slice: false,
                page,
            })
        }
    }
}

pub fn lane_range(lane: DashboardLane, day: NaiveDate, past_window: u16) -> TimelineRange {
    let (start_day, end_day) = match lane {
        DashboardLane::Upcoming | DashboardLane::Todo => {
            (day, day + Duration::days(limits::DASHBOARD_UPCOMING_DAYS))
        }
        DashboardLane::Recent => (
            day - Duration::days(limits::DASHBOARD_RECENT_DAYS),
            day - Duration::days(1),
        ),
        DashboardLane::Past => {
            let offset = i64::from(past_window) * limits::DASHBOARD_PAST_WINDOW_DAYS;
            let start = day - Duration::days(37 + offset);
            let end = day - Duration::days(8 + offset);
            (start, end)
        }
    };
    TimelineRange {
        start: local_day_bound(start_day, false),
        end: local_day_bound(end_day, true),
    }
}

fn local_day_bound(day: NaiveDate, end_of_day: bool) -> DateTime<Utc> {
    let time = if end_of_day {
        NaiveTime::from_hms_opt(23, 59, 59).expect("valid time")
    } else {
        NaiveTime::MIN
    };
    let naive = day.and_time(time);
    match Local.from_local_datetime(&naive) {
        chrono::LocalResult::Single(dt) => dt.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(a, b) => {
            if end_of_day {
                b.with_timezone(&Utc)
            } else {
                a.with_timezone(&Utc)
            }
        }
        chrono::LocalResult::None => naive.and_utc(),
    }
}
