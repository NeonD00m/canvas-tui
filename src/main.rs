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
use tokio::time::{MissedTickBehavior, interval};

use crate::state::AppState;
use crate::state::reduce::reduce;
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
    let today = Local::now().date_naive();
    let mut app = AppState::new(today);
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
        drain_events(&mut events, limits::MAX_EVENTS_PER_TICK)?;

        for event in events.drain(..) {
            match event {
                Event::Key(key) => {
                    if let Some(action) = ui::key_to_action(key) {
                        let _effect = reduce(&mut app, action, today);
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

    term.restore();
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use ratatui::layout::Rect;

    use crate::limits;
    use crate::models::common::{ApiError, ApiErrorKind, Id, PageCursor};
    use crate::state::AppState;
    use crate::state::navigation::{NavEntry, PageAt, Route, Scroll, TabId, TabState};
    use crate::state::reduce::{Action, reduce};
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

        // Select middle tab and close it -> selects right neighbor (tab 3).
        reduce(&mut app, Action::SelectTab(2), day);
        assert_eq!(app.active, id2);
        reduce(&mut app, Action::CloseTab, day);
        assert_eq!(app.active, id3);
        assert_eq!(app.tabs.len(), 2);

        // Close last tab position -> selects previous neighbor (tab 1).
        reduce(&mut app, Action::CloseTab, day);
        assert_eq!(app.active, id1);
        assert_eq!(app.tabs.len(), 1);
        assert!(!app.quit);

        // Closing the final surviving tab quits.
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

        // Active is tab 3 -> NextTab wraps to tab 1.
        reduce(&mut app, Action::NextTab, day);
        assert_eq!(app.active, ids[0]);

        // PrevTab wraps to tab 3.
        reduce(&mut app, Action::PrevTab, day);
        assert_eq!(app.active, ids[2]);

        // Direct selection 1..=9.
        reduce(&mut app, Action::SelectTab(2), day);
        assert_eq!(app.active, ids[1]);

        // Out-of-range sets status and keeps current active tab.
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
        // Oldest retained back entry should be course 3 (0, 1, 2 evicted).
        assert_eq!(
            tab.back.front().unwrap().route,
            Route::CourseHome { course: Id(3) }
        );
        assert_eq!(tab.current.route, Route::CourseHome { course: Id(15) });

        assert!(tab.go_back());
        assert_eq!(tab.current.route, Route::CourseHome { course: Id(14) });
        assert_eq!(tab.forward.len(), 1);

        // Pushing a new entry clears forward stack.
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
        let release = KeyEvent {
            code: KeyCode::Char('t'),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Release,
            state: crossterm::event::KeyEventState::NONE,
        };
        assert_eq!(key_to_action(release), None);
    }
}
