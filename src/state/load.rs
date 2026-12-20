use chrono::{DateTime, Duration, Local, NaiveDate, NaiveTime, TimeZone, Utc};

use crate::api::client::CanvasClient;
use crate::limits;
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, Page, TimelineRange};
use crate::models::dashboard::DashboardView;
use crate::state::navigation::{DashboardLane, NavEntry, Route};
use crate::state::{LoadPayload, LoadReply, LoadRequest, ViewData};

pub async fn load_view(client: CanvasClient, request: LoadRequest) -> LoadReply {
    let result = dispatch(&client, &request.entry, request.self_id).await;
    LoadReply {
        ticket: request.ticket,
        result,
    }
}

async fn dispatch(
    client: &CanvasClient,
    entry: &NavEntry,
    _self_id: crate::models::common::Id,
) -> ApiResult<LoadPayload> {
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
            let page = client.courses(&entry.pages[0]).await?;
            Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Courses(page)),
            })
        }
        _ => Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            format!("{} view wires in a later commit", entry.route.label()),
        )),
    }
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
