mod api;
mod cli;
mod config;
mod grade_calc;
mod limits;
#[cfg(feature = "mcp")]
mod mcp;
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
use crate::api::files::{DownloadOutcome, is_safe_to_open, open_saved_file};
use crate::cli::{CliCommand, LaunchOptions, help_text, parse_args, version_string};
use crate::config::{default_session_path, load_config_with_override};
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, Identity};
use crate::state::load::load_view;
use crate::state::navigation::NavEntry;
use crate::state::reduce::{Action, install_load_reply, reduce};
use crate::state::session::{restore_session, save_session};
use crate::state::{
    AppEffect, AppState, DownloadRequest, LoadReply, LoadRequest, Session, TransferIntent,
    TransferState,
};
use crate::terminal::{TerminalGuard, drain_events};

struct TransferJob {
    intent: TransferIntent,
    handle: JoinHandle<()>,
    rx: oneshot::Receiver<ApiResult<DownloadOutcome>>,
}

fn main() -> anyhow::Result<()> {
    let command = match parse_args(std::env::args_os().skip(1))? {
        CliCommand::Version => {
            println!("{}", version_string());
            return Ok(());
        }
        CliCommand::Help => {
            print!("{}", help_text());
            return Ok(());
        }
        command => command,
    };

    let runtime = Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(limits::BLOCKING_MAX_THREADS)
        .thread_stack_size(limits::BLOCKING_THREAD_STACK_BYTES)
        .build()?;

    runtime.block_on(async {
        match command {
            #[cfg(feature = "mcp")]
            CliCommand::Mcp { config } => mcp::run(config.as_deref()).await,
            #[cfg(not(feature = "mcp"))]
            CliCommand::Mcp { .. } => anyhow::bail!(
                "MCP support is disabled in this build. Rebuild canvas-tui with --features mcp."
            ),
            CliCommand::Run(launch) => run(launch).await,
            CliCommand::Version | CliCommand::Help => unreachable!(),
        }
    })
}

async fn run(launch: LaunchOptions) -> anyhow::Result<()> {
    let cfg = load_config_with_override(launch.config.as_deref())?;
    let base_url = config::validate_base_url(&cfg.base_url)?;
    let client = match cfg.auth {
        Some(auth) => Some(CanvasClient::new(base_url, auth)?),
        None => None,
    };

    let today = Local::now().date_naive();
    let mut app = AppState::new(today);
    app.base_origin = cfg.base_url.clone().into_boxed_str();
    let session_path = if cfg.persist_session {
        default_session_path()
    } else {
        None
    };

    // Never overwrite session.json on startup when launched without --recover.
    let mut session_dirty = false;
    if launch.recover {
        match session_path.as_deref() {
            Some(path) => match restore_session(&mut app, path, today) {
                Ok(true) => {
                    app.set_status(format!("Recovered {} tab(s)", app.tabs.len()));
                }
                Ok(false) => {
                    app.set_status("No saved session found; started Dashboard");
                }
                Err(_) => {
                    app.set_status("Saved session was invalid; started Dashboard");
                }
            },
            None => {
                app.set_status("Session recovery disabled or session path unavailable");
            }
        }
    } else if let Some(route) = launch.initial_route {
        let mut entry = NavEntry::new(route, today);
        if let Some(scope) = launch.initial_course_scope {
            entry.course_scope = scope;
        }
        app.tabs[0].current = entry;
    }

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
    let mut transfer_job: Option<TransferJob> = None;
    let mut next_transfer_id: u64 = 1;

    let mut term = TerminalGuard::enter_with_mouse(cfg.mouse)?;
    let mut last_size = term.capped_size()?;
    let mut events = Vec::with_capacity(limits::MAX_EVENTS_PER_TICK);
    let mut dirty = true;

    let mut ticker = interval(limits::TICK_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

    while !app.quit {
        if dirty {
            ui::update_pane_metrics(&mut app, last_size);
            term.terminal_mut().draw(|frame| ui::render(frame, &app))?;
            dirty = false;
        }

        ticker.tick().await;

        if let Some(rx) = identity_rx.as_mut() {
            match rx.try_recv() {
                Ok(Ok(id)) => {
                    identity_rx = None;
                    if session_dirty && let Some(path) = session_path.as_deref() {
                        let _ = save_session(&app, path);
                    }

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
                    if session_dirty && let Some(path) = session_path.as_deref() {
                        let _ = save_session(&app, path);
                    }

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

        if let Some(job) = transfer_job.as_mut() {
            match job.rx.try_recv() {
                Ok(Ok(outcome)) => {
                    let finished = transfer_job.take().expect("transfer job");
                    let _ = finished.handle.await;
                    let (saved_path, reused) = match outcome {
                        DownloadOutcome::Downloaded(p) => (p, false),
                        DownloadOutcome::Reused(p) => (p, true),
                    };
                    if finished.intent == TransferIntent::Open {
                        if is_safe_to_open(&saved_path) {
                            match open_saved_file(saved_path.clone()).await {
                                Ok(()) => {
                                    let verb = if reused { "Opened existing" } else { "Opened" };
                                    app.set_status(format!("{verb} {}", saved_path.display()));
                                }
                                Err(err) => {
                                    let label = if reused { "Existing" } else { "Saved" };
                                    app.set_status(format!(
                                        "{label} {} (open failed: {})",
                                        saved_path.display(),
                                        err.message
                                    ));
                                }
                            }
                        } else {
                            let label = if reused { "Existing" } else { "Saved" };
                            app.set_status(format!(
                                "{label} {} (save-only file type)",
                                saved_path.display()
                            ));
                        }
                    } else {
                        app.set_status(format!("Saved {}", saved_path.display()));
                    }
                    app.transfer = TransferState::Saved(saved_path);
                    dirty = true;
                }
                Ok(Err(err)) => {
                    let finished = transfer_job.take().expect("transfer job");
                    let _ = finished.handle.await;
                    app.set_status(format!("Download failed: {}", err.message));
                    app.transfer = TransferState::Failed(err);
                    dirty = true;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    transfer_job = None;
                    app.transfer = TransferState::Failed(ApiError::new(
                        ApiErrorKind::Transport,
                        "Download task terminated unexpectedly",
                    ));
                    dirty = true;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }

        drain_events(&mut events, limits::MAX_EVENTS_PER_TICK)?;

        for event in events.drain(..) {
            let maybe_action = match event {
                Event::Key(key) => ui::key_to_action(key, &app),
                Event::Mouse(mouse) if cfg.mouse => ui::mouse_to_action(mouse, &app),
                Event::Resize(cols, rows) => {
                    let capped = term.resize_capped(cols, rows)?;
                    if capped != last_size {
                        last_size = capped;
                        ui::update_pane_metrics(&mut app, last_size);
                        dirty = true;
                    }
                    None
                }
                _ => None,
            };

            if let Some(action) = maybe_action {
                let mutates_session = matches!(
                    action,
                    Action::NewTab
                        | Action::CloseTab
                        | Action::NextTab
                        | Action::PrevTab
                        | Action::SelectTab(_)
                        | Action::Back
                        | Action::Forward
                        | Action::Navigate(_)
                        | Action::NavigateCourseHomeOverride(_)
                        | Action::SetCourseScope(_)
                        | Action::SetDashboardLane(_)
                        | Action::Activate
                );
                let prev_tabs_snapshot = if mutates_session && session_path.is_some() {
                    Some((
                        app.active,
                        app.tabs
                            .iter()
                            .map(|t| {
                                (
                                    t.current.route.clone(),
                                    t.current.course_scope,
                                    t.current.dashboard_lane,
                                    t.current.home_override,
                                    t.current.expanded_module,
                                )
                            })
                            .collect::<Vec<_>>(),
                    ))
                } else {
                    None
                };
                let effect = reduce(&mut app, action, today);
                if let Some((prev_active, prev_tabs)) = prev_tabs_snapshot {
                    let changed = app.active != prev_active
                        || app.tabs.len() != prev_tabs.len()
                        || app.tabs.iter().zip(prev_tabs.iter()).any(|(t, p)| {
                            t.current.route != p.0
                                || t.current.course_scope != p.1
                                || t.current.dashboard_lane != p.2
                                || t.current.home_override != p.3
                                || t.current.expanded_module != p.4
                        });
                    if changed && !app.quit {
                        session_dirty = true;
                        if let Some(path) = session_path.as_deref() {
                            let _ = save_session(&app, path);
                        }
                    }
                }
                match effect {
                    AppEffect::Load(req) => {
                        if let Some(c) = &client {
                            start_view_job(&mut view_job, c, req).await;
                        }
                    }
                    AppEffect::StartDownload {
                        course,
                        file,
                        intent,
                    } => {
                        if let Some(c) = &client {
                            match &cfg.download_dir {
                                Some(dir) => {
                                    let req = DownloadRequest {
                                        course,
                                        file,
                                        directory: dir.clone(),
                                    };
                                    let id = next_transfer_id;
                                    next_transfer_id = next_transfer_id.wrapping_add(1);
                                    start_transfer_job(&mut transfer_job, c, req, intent).await;
                                    app.transfer = TransferState::Running { id, intent };
                                    app.set_status("Downloading file… (Ctrl+X to cancel)");
                                }
                                None => {
                                    let msg = cfg
                                        .download_dir_error
                                        .as_deref()
                                        .unwrap_or("No valid download directory configured");
                                    let err = ApiError::new(ApiErrorKind::LocalIo, msg);
                                    app.set_status(format!(
                                        "Download unavailable: {}",
                                        err.message
                                    ));
                                    app.transfer = TransferState::Failed(err);
                                }
                            }
                        }
                    }
                    AppEffect::Download(req) => {
                        if let Some(c) = &client {
                            let id = next_transfer_id;
                            next_transfer_id = next_transfer_id.wrapping_add(1);
                            start_transfer_job(&mut transfer_job, c, req, TransferIntent::Save)
                                .await;
                            app.transfer = TransferState::Running {
                                id,
                                intent: TransferIntent::Save,
                            };
                        }
                    }
                    AppEffect::CancelTransfer => {
                        if let Some(job) = transfer_job.take() {
                            job.handle.abort();
                            let _ = job.handle.await;
                            app.transfer = TransferState::Idle;
                            app.set_status("Download cancelled");
                        }
                    }
                    AppEffect::OpenPath(path) => {
                        if is_safe_to_open(&path) {
                            let _ = open_saved_file(path).await;
                        }
                    }
                    AppEffect::OpenUrl(url) => {
                        if url.starts_with("https://") || url.starts_with("http://") {
                            let url_s = url.into_string();
                            let _ = tokio::task::spawn_blocking(move || {
                                let _ = open::that_detached(url_s);
                            })
                            .await;
                        }
                    }
                    AppEffect::None => {}
                }
                dirty = true;
                if app.quit {
                    break;
                }
            }
        }
    }

    if session_dirty && let Some(path) = session_path.as_deref() {
        let _ = save_session(&app, path);
    }

    if let Some(handle) = identity_job.take() {
        handle.abort();
        let _ = handle.await;
    }
    if let Some((handle, _)) = view_job.take() {
        handle.abort();
        let _ = handle.await;
    }
    if let Some(job) = transfer_job.take() {
        job.handle.abort();
        let _ = job.handle.await;
    }

    term.restore();
    Ok(())
}

async fn start_transfer_job(
    slot: &mut Option<TransferJob>,
    client: &CanvasClient,
    request: DownloadRequest,
    intent: TransferIntent,
) {
    if let Some(job) = slot.take() {
        job.handle.abort();
        let _ = job.handle.await;
    }
    let (tx, rx) = oneshot::channel();
    let client = client.clone();
    let reuse_existing = intent == TransferIntent::Open;
    let handle = tokio::spawn(async move {
        let res = client.download_or_reuse(request, reuse_existing).await;
        let _ = tx.send(res);
    });
    *slot = Some(TransferJob { intent, handle, rx });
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
