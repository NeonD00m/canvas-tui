mod api;
mod config;
mod grade_calc;
mod limits;
mod models;
mod state;
mod terminal;
mod ui;

use chrono::Local;
use crossterm::event::Event;
use tokio::runtime::Builder;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{MissedTickBehavior, interval};

use crate::api::client::CanvasClient;
use crate::config::load_config;
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, Identity};
use crate::state::load::load_view;
use crate::state::reduce::{Action, install_load_reply, reduce};
use crate::state::{AppEffect, AppState, LoadReply, LoadRequest, Session};
use crate::terminal::{TerminalGuard, drain_events};

fn main() -> anyhow::Result<()> {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(limits::BLOCKING_MAX_THREADS)
        .thread_stack_size(limits::BLOCKING_THREAD_STACK_BYTES)
        .build()?;

    runtime.block_on(run())
}

async fn run() -> anyhow::Result<()> {
    let cfg = load_config()?;
    let base_url = config::validate_base_url(&cfg.base_url)?;
    let client = match cfg.auth {
        Some(auth) => Some(CanvasClient::new(base_url, auth)?),
        None => None,
    };

    let today = Local::now().date_naive();
    let mut app = AppState::new(today);
    let mut identity_rx: Option<oneshot::Receiver<ApiResult<Identity>>> = None;
    let mut identity_job: Option<JoinHandle<()>> = None;

    match &client {
        Some(c) => {
            let (tx, rx) = oneshot::channel();
            let c = c.clone();
            identity_job = Some(tokio::spawn(async move {
                let _ = tx.send(c.identity().await);
            }));
            identity_rx = Some(rx);
        }
        None => {
            app.session = Session::Failed(ApiError::new(
                ApiErrorKind::Authentication,
                "No Canvas credentials configured (set CANVAS_TOKEN or config.toml token)",
            ));
        }
    }

    let mut view_job: Option<(JoinHandle<()>, oneshot::Receiver<LoadReply>)> = None;

    let mut term = TerminalGuard::enter()?;
    let mut last_size = term.capped_size()?;
    let mut events = Vec::with_capacity(limits::MAX_EVENTS_PER_TICK);
    let mut dirty = true;

    let mut ticker = interval(limits::TICK_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    while !app.quit {
        if dirty {
            term.terminal_mut().draw(|frame| ui::render(frame, &app))?;
            dirty = false;
        }

        ticker.tick().await;

        if let Some(rx) = identity_rx.as_mut() {
            match rx.try_recv() {
                Ok(Ok(id)) => {
                    identity_rx = None;
                    if let Some(handle) = identity_job.take() {
                        let _ = handle.await;
                    }
                    app.session = Session::Ready(id);
                    let effect = reduce(&mut app, Action::Reload, today);
                    if let AppEffect::Load(req) = effect
                        && let Some(c) = &client
                    {
                        start_view_job(&mut view_job, c, req).await;
                    }
                    dirty = true;
                }
                Ok(Err(err)) => {
                    identity_rx = None;
                    if let Some(handle) = identity_job.take() {
                        let _ = handle.await;
                    }
                    app.session = Session::Failed(err);
                    dirty = true;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    identity_rx = None;
                    identity_job = None;
                    app.session = Session::Failed(ApiError::new(
                        ApiErrorKind::Transport,
                        "Identity task terminated unexpectedly",
                    ));
                    dirty = true;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }

        if let Some((_, rx)) = view_job.as_mut() {
            match rx.try_recv() {
                Ok(reply) => {
                    if let Some((handle, _)) = view_job.take() {
                        let _ = handle.await;
                    }
                    if install_load_reply(&mut app, reply) {
                        dirty = true;
                    }
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    view_job = None;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }

        drain_events(&mut events, limits::MAX_EVENTS_PER_TICK)?;

        for event in events.drain(..) {
            match event {
                Event::Key(key) => {
                    if let Some(action) = ui::key_to_action(key, &app) {
                        let effect = reduce(&mut app, action, today);
                        if let AppEffect::Load(req) = effect
                            && let Some(c) = &client
                        {
                            start_view_job(&mut view_job, c, req).await;
                        }
                        dirty = true;
                        if app.quit {
                            break;
                        }
                    }
                }
                Event::Resize(cols, rows) => {
                    let capped = term.resize_capped(cols, rows)?;
                    if capped != last_size {
                        last_size = capped;
                        dirty = true;
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(handle) = identity_job.take() {
        handle.abort();
        let _ = handle.await;
    }
    if let Some((handle, _)) = view_job.take() {
        handle.abort();
        let _ = handle.await;
    }

    term.restore();
    Ok(())
}

async fn start_view_job(
    slot: &mut Option<(JoinHandle<()>, oneshot::Receiver<LoadReply>)>,
    client: &CanvasClient,
    request: LoadRequest,
) {
    if let Some((handle, _)) = slot.take() {
        handle.abort();
        let _ = handle.await;
    }
    let (tx, rx) = oneshot::channel();
    let client = client.clone();
    let handle = tokio::spawn(async move {
        let reply = load_view(client, request).await;
        let _ = tx.send(reply);
    });
    *slot = Some((handle, rx));
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use ratatui::layout::Rect;

    use crate::limits;
    use crate::models::common::{ApiError, ApiErrorKind, Id, Identity, Page, PageCursor};
    use crate::state::navigation::{NavEntry, PageAt, Route, Scroll, TabId, TabState};
    use crate::state::reduce::{Action, install_load_reply, reduce};
    use crate::state::{AppEffect, AppState, LoadPayload, LoadReply, Screen, Session, ViewData};
    use crate::terminal::cap_viewport;
    use crate::ui::key_to_action;

    fn sample_day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date")
    }

    #[test]
    fn tab_creation_and_nine_tab_cap() {
        let day = sample_day();
        let mut app = AppState::new(day);
        assert_eq!(app.tabs.len(), 1);

        for _ in 0..8 {
            reduce(&mut app, Action::NewTab, day);
        }
        assert_eq!(app.tabs.len(), limits::MAX_TABS);
        assert_eq!(app.active, app.tabs[8].id);

        reduce(&mut app, Action::NewTab, day);
        assert_eq!(app.tabs.len(), limits::MAX_TABS);
        assert!(app.status.is_some());
    }

    #[test]
    fn close_tab_selects_nearest_and_quits_on_last() {
        let day = sample_day();
        let mut app = AppState::new(day);
        reduce(&mut app, Action::NewTab, day); // tab 2
        reduce(&mut app, Action::NewTab, day); // tab 3
        let id1 = app.tabs[0].id;
        let id2 = app.tabs[1].id;
        let id3 = app.tabs[2].id;

        reduce(&mut app, Action::SelectTab(2), day);
        assert_eq!(app.active, id2);
        reduce(&mut app, Action::CloseTab, day);
        assert_eq!(app.active, id3);
        assert_eq!(app.tabs.len(), 2);

        reduce(&mut app, Action::CloseTab, day);
        assert_eq!(app.active, id1);
        assert_eq!(app.tabs.len(), 1);
        assert!(!app.quit);

        reduce(&mut app, Action::CloseTab, day);
        assert!(app.quit);
    }

    #[test]
    fn tab_cycling_and_numeric_selection() {
        let day = sample_day();
        let mut app = AppState::new(day);
        reduce(&mut app, Action::NewTab, day);
        reduce(&mut app, Action::NewTab, day);
        let ids: Vec<TabId> = app.tabs.iter().map(|t| t.id).collect();

        reduce(&mut app, Action::NextTab, day);
        assert_eq!(app.active, ids[0]);

        reduce(&mut app, Action::PrevTab, day);
        assert_eq!(app.active, ids[2]);

        reduce(&mut app, Action::SelectTab(2), day);
        assert_eq!(app.active, ids[1]);

        reduce(&mut app, Action::SelectTab(9), day);
        assert_eq!(app.active, ids[1]);
        assert!(app.status.is_some());
    }

    #[test]
    fn history_cap_evicts_oldest_and_clears_forward_on_push() {
        let day = sample_day();
        let mut tab = TabState::new(
            TabId(1),
            NavEntry::new(Route::CourseHome { course: Id(0) }, day),
        );

        for i in 1..=15u64 {
            tab.push_entry(NavEntry::new(Route::CourseHome { course: Id(i) }, day));
        }
        assert_eq!(tab.back.len(), limits::MAX_HISTORY_PER_DIR);
        assert_eq!(
            tab.back.front().unwrap().route,
            Route::CourseHome { course: Id(3) }
        );
        assert_eq!(tab.current.route, Route::CourseHome { course: Id(15) });

        assert!(tab.go_back());
        assert_eq!(tab.current.route, Route::CourseHome { course: Id(14) });
        assert_eq!(tab.forward.len(), 1);

        tab.push_entry(NavEntry::courses(day));
        assert!(tab.forward.is_empty());
        assert_eq!(tab.back.len(), limits::MAX_HISTORY_PER_DIR);
    }

    #[test]
    fn back_and_forward_preserve_scroll_and_cursor() {
        let day = sample_day();
        let cursor_a = PageCursor::from_validated("/api/v1/courses?bookmark=a".into()).unwrap();
        let cursor_b = PageCursor::from_validated("/api/v1/courses?bookmark=b".into()).unwrap();

        let mut first = NavEntry::courses(day);
        first.pages[0] = PageAt {
            cursor: Some(cursor_a.clone()),
            ordinal: 2,
            page_size: 32,
        };
        first.scroll[0] = Scroll {
            selected: 7,
            top: 3,
        };

        let mut second = NavEntry::dashboard(day);
        second.pages[1] = PageAt {
            cursor: Some(cursor_b.clone()),
            ordinal: 1,
            page_size: 8,
        };
        second.scroll[1] = Scroll {
            selected: 4,
            top: 1,
        };

        let mut tab = TabState::new(TabId(1), first);
        tab.push_entry(second);

        assert!(tab.go_back());
        assert_eq!(tab.current.route, Route::Courses);
        assert_eq!(tab.current.pages[0].cursor.as_ref(), Some(&cursor_a));
        assert_eq!(tab.current.pages[0].ordinal, 2);
        assert_eq!(
            tab.current.scroll[0],
            Scroll {
                selected: 7,
                top: 3
            }
        );

        assert!(tab.go_forward());
        assert_eq!(tab.current.route, Route::Dashboard);
        assert_eq!(tab.current.pages[1].cursor.as_ref(), Some(&cursor_b));
        assert_eq!(tab.current.pages[1].page_size, 8);
        assert_eq!(
            tab.current.scroll[1],
            Scroll {
                selected: 4,
                top: 1
            }
        );
    }

    #[test]
    fn stale_load_reply_is_rejected_after_tab_switch() {
        let day = sample_day();
        let mut app = AppState::new(day);
        app.session = Session::Ready(Identity {
            id: Id(1),
            name: "Tester".into(),
        });
        let AppEffect::Load(first_req) = reduce(&mut app, Action::Reload, day) else {
            panic!("expected load request");
        };
        let AppEffect::Load(second_req) = reduce(&mut app, Action::NewTab, day) else {
            panic!("expected second load request");
        };

        let stale = LoadReply {
            ticket: first_req.ticket,
            result: Ok(LoadPayload {
                resolved_home: None,
                reset_positions: false,
                view: Box::new(ViewData::Courses(Page::empty())),
            }),
        };
        assert!(!install_load_reply(&mut app, stale));
        assert!(matches!(app.screen, Screen::Loading(t) if t == second_req.ticket));
    }

    #[test]
    fn viewport_is_capped_at_160_by_48() {
        let huge = Rect::new(0, 0, 240, 80);
        let capped = cap_viewport(huge);
        assert_eq!(capped.width, limits::MAX_VIEWPORT_COLS);
        assert_eq!(capped.height, limits::MAX_VIEWPORT_ROWS);

        let small = Rect::new(0, 0, 120, 40);
        assert_eq!(cap_viewport(small), small);
    }

    #[test]
    fn cursor_and_api_error_redact_and_bound() {
        let secret = "/api/v1/courses?access_token=super-secret";
        let cursor = PageCursor::from_validated(secret.into()).unwrap();
        let debug = format!("{cursor:?}");
        assert!(!debug.contains("super-secret"));
        assert!(debug.contains("redacted"));

        let oversized = "x".repeat(limits::MAX_CURSOR_BYTES + 1);
        assert!(PageCursor::from_validated(oversized.into()).is_err());

        let dirty = format!(
            "bad\x1b[31mmsg{}",
            "a".repeat(limits::MAX_ERROR_MESSAGE_BYTES)
        );
        let err = ApiError::new(ApiErrorKind::InvalidResponse, dirty);
        assert!(err.message.len() <= limits::MAX_ERROR_MESSAGE_BYTES);
        assert!(!err.message.contains('\x1b'));
    }

    #[test]
    fn key_bindings_ignore_release_events() {
        let app = AppState::new(sample_day());
        let release = KeyEvent {
            code: KeyCode::Char('t'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Release,
            state: crossterm::event::KeyEventState::NONE,
        };
        assert_eq!(key_to_action(release, &app), None);
    }
}
