use chrono::NaiveDate;

use crate::limits;
use crate::models::common::{ApiErrorKind, PageCursor};
use crate::models::dashboard::TimelineTarget;
use crate::state::navigation::{DashboardLane, NavEntry, PageAt, Pane, Route, TabId, TabState};
use crate::state::{AppEffect, AppState, LoadReply, LoadRequest, Screen, Session, ViewData};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    SelectTab(usize), // 1-based position (1..=9)
    Back,
    Forward,
    Navigate(Route),
    SetDashboardLane(DashboardLane),
    ShiftPastWindow(i32),
    PrevPage,
    NextPage,
    SmallerPageRetry,
    Activate,
    MoveSelection(isize),
    PageSelection(isize),
    Reload,
    Quit,
}

pub fn reduce(app: &mut AppState, action: Action, today: NaiveDate) -> AppEffect {
    match action {
        Action::Quit => {
            app.quit = true;
            AppEffect::None
        }
        Action::NewTab => open_dashboard_tab(app, today),
        Action::CloseTab => close_active_tab(app),
        Action::NextTab => cycle_tab(app, 1),
        Action::PrevTab => cycle_tab(app, -1),
        Action::SelectTab(pos) => select_tab_position(app, pos),
        Action::Back => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            if app.tabs[idx].go_back() {
                app.clear_status();
                request_current_load(app)
            } else {
                app.set_status("No earlier history entry in this tab");
                AppEffect::None
            }
        }
        Action::Forward => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            if app.tabs[idx].go_forward() {
                app.clear_status();
                request_current_load(app)
            } else {
                app.set_status("No forward history entry in this tab");
                AppEffect::None
            }
        }
        Action::Navigate(route) => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let entry = NavEntry::new(route, today);
            app.tabs[idx].push_entry(entry);
            app.clear_status();
            request_current_load(app)
        }
        Action::SetDashboardLane(lane) => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            if app.tabs[idx].current.route != Route::Dashboard {
                return AppEffect::None;
            }
            let entry = &mut app.tabs[idx].current;
            if entry.dashboard_lane == lane {
                return AppEffect::None;
            }
            entry.dashboard_lane = lane;
            entry.past_window = 0;
            entry.dashboard_day = today;
            entry.reset_positions();
            app.clear_status();
            request_current_load(app)
        }
        Action::ShiftPastWindow(delta) => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let entry = &mut app.tabs[idx].current;
            if entry.route != Route::Dashboard || entry.dashboard_lane != DashboardLane::Past {
                return AppEffect::None;
            }
            let next = if delta >= 0 {
                entry.past_window.saturating_add(delta as u16)
            } else {
                entry
                    .past_window
                    .saturating_sub(delta.unsigned_abs() as u16)
            };
            if next == entry.past_window {
                return AppEffect::None;
            }
            entry.past_window = next;
            entry.reset_positions();
            app.clear_status();
            request_current_load(app)
        }
        Action::PrevPage => step_page(app, false),
        Action::NextPage => step_page(app, true),
        Action::SmallerPageRetry => retry_smaller_page(app),
        Action::Activate => activate_selected(app, today),
        Action::MoveSelection(delta) => {
            move_selection(app, delta);
            AppEffect::None
        }
        Action::PageSelection(delta) => {
            move_selection(app, delta * 10);
            AppEffect::None
        }
        Action::Reload => {
            app.clear_status();
            request_current_load(app)
        }
    }
}

/// Install a view load reply only if its ticket matches the active `Screen::Loading`
/// ticket and its tab is still active. Returns `true` when the state changed.
pub fn install_load_reply(app: &mut AppState, reply: LoadReply) -> bool {
    let matches = matches!(app.screen, Screen::Loading(ticket) if ticket == reply.ticket)
        && reply.ticket.tab == app.active;
    if !matches {
        return false;
    }

    match reply.result {
        Ok(payload) => {
            if let Some(tab) = app.active_tab_mut() {
                if let Some(resolved) = payload.resolved_home {
                    tab.current.resolved_home = Some(resolved);
                }
                if payload.reset_positions {
                    tab.current.reset_positions();
                }
                clamp_scroll_for_view(tab, &payload.view);
            }
            app.screen = Screen::Ready {
                ticket: reply.ticket,
                view: payload.view,
            };
        }
        Err(error) => {
            app.screen = Screen::Failed {
                ticket: reply.ticket,
                error,
            };
        }
    }
    true
}

fn clamp_scroll_for_view(tab: &mut TabState, view: &ViewData) {
    let (primary_len, secondary_len) = view_row_counts(view);
    tab.current.scroll[0].clamp(primary_len, 24);
    tab.current.scroll[1].clamp(secondary_len, 24);
}

pub fn view_row_counts(view: &ViewData) -> (usize, usize) {
    match view {
        ViewData::Dashboard(v) => (v.page.rows.len(), 0),
        ViewData::Courses(page) => (page.rows.len(), 0),
        _ => (0, 0),
    }
}

fn view_page_cursors(view: &ViewData, pane: Pane) -> (Option<PageCursor>, Option<PageCursor>) {
    let _ = pane;
    match view {
        ViewData::Dashboard(v) => (v.page.prev.clone(), v.page.next.clone()),
        ViewData::Courses(page) => (page.prev.clone(), page.next.clone()),
        _ => (None, None),
    }
}

fn step_page(app: &mut AppState, forward: bool) -> AppEffect {
    let (pane, prev, next) = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(tab) = app.active_tab() else {
                return AppEffect::None;
            };
            let pane = tab.current.pane;
            let (prev, next) = view_page_cursors(view, pane);
            (pane, prev, next)
        }
        _ => return AppEffect::None,
    };

    let Some(idx) = app.active_tab_index() else {
        return AppEffect::None;
    };
    let page = &mut app.tabs[idx].current.pages[pane.index()];
    if forward {
        let Some(cursor) = next else {
            app.set_status("No next page");
            return AppEffect::None;
        };
        page.cursor = Some(cursor);
        page.ordinal = page.ordinal.saturating_add(1);
    } else if let Some(cursor) = prev {
        page.cursor = Some(cursor);
        page.ordinal = page.ordinal.saturating_sub(1);
    } else if page.ordinal > 0 {
        page.cursor = None;
        page.ordinal = 0;
    } else {
        app.set_status("Already on the first page");
        return AppEffect::None;
    }
    app.tabs[idx].current.scroll[pane.index()] = Default::default();
    app.clear_status();
    request_current_load(app)
}

fn retry_smaller_page(app: &mut AppState) -> AppEffect {
    let is_limit = matches!(
        &app.screen,
        Screen::Failed { error, .. } if error.kind == ApiErrorKind::Limit
    );
    if !is_limit {
        return AppEffect::None;
    }
    let Some(idx) = app.active_tab_index() else {
        return AppEffect::None;
    };
    let pane = app.tabs[idx].current.pane.index();
    let page = &mut app.tabs[idx].current.pages[pane];
    let next_size = if page.page_size > limits::FALLBACK_PAGE_SIZE_MEDIUM {
        limits::FALLBACK_PAGE_SIZE_MEDIUM
    } else if page.page_size > limits::FALLBACK_PAGE_SIZE_SMALL {
        limits::FALLBACK_PAGE_SIZE_SMALL
    } else {
        app.set_status("Page size is already 1");
        return AppEffect::None;
    };
    *page = PageAt {
        cursor: None,
        ordinal: 0,
        page_size: next_size,
    };
    app.tabs[idx].current.scroll[pane] = Default::default();
    app.set_status(format!("Retrying with page size {next_size}"));
    request_current_load(app)
}

fn activate_selected(app: &mut AppState, today: NaiveDate) -> AppEffect {
    let route = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(tab) = app.active_tab() else {
                return AppEffect::None;
            };
            let selected = tab.current.active_scroll().selected;
            match view.as_ref() {
                ViewData::Courses(page) => page
                    .rows
                    .get(selected)
                    .map(|row| Route::CourseHome { course: row.id }),
                ViewData::Dashboard(v) => {
                    v.page.rows.get(selected).and_then(|row| match &row.target {
                        TimelineTarget::Assignment { course, assignment } => {
                            Some(Route::Assignment {
                                course: *course,
                                assignment: *assignment,
                            })
                        }
                        TimelineTarget::Announcement { course, topic } => {
                            Some(Route::Announcement {
                                course: *course,
                                topic: *topic,
                            })
                        }
                        TimelineTarget::None => None,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    };

    let Some(target) = route else {
        return AppEffect::None;
    };
    reduce(app, Action::Navigate(target), today)
}

fn move_selection(app: &mut AppState, delta: isize) {
    let len = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(tab) = app.active_tab() else {
                return;
            };
            let (p, s) = view_row_counts(view);
            if tab.current.pane == Pane::Primary {
                p
            } else {
                s
            }
        }
        _ => return,
    };
    let Some(idx) = app.active_tab_index() else {
        return;
    };
    let scroll = app.tabs[idx].current.active_scroll_mut();
    if delta >= 0 {
        scroll.selected = scroll.selected.saturating_add(delta as usize);
    } else {
        scroll.selected = scroll.selected.saturating_sub(delta.unsigned_abs());
    }
    scroll.clamp(len, 24);
}

fn open_dashboard_tab(app: &mut AppState, today: NaiveDate) -> AppEffect {
    if app.tabs.len() >= limits::MAX_TABS {
        app.set_status(format!("Tab limit reached ({} max)", limits::MAX_TABS));
        return AppEffect::None;
    }
    let id = TabId(app.next_tab_id);
    app.next_tab_id = app.next_tab_id.wrapping_add(1);
    app.tabs.push(TabState::new(id, NavEntry::dashboard(today)));
    app.active = id;
    app.editor = None;
    app.clear_status();
    request_current_load(app)
}

fn close_active_tab(app: &mut AppState) -> AppEffect {
    let Some(idx) = app.active_tab_index() else {
        app.quit = true;
        return AppEffect::None;
    };
    if app.tabs.len() == 1 {
        app.quit = true;
        return AppEffect::None;
    }
    app.tabs.remove(idx);
    let next_idx = idx.min(app.tabs.len() - 1);
    app.active = app.tabs[next_idx].id;
    app.editor = None;
    app.clear_status();
    request_current_load(app)
}

fn cycle_tab(app: &mut AppState, step: isize) -> AppEffect {
    if app.tabs.len() <= 1 {
        return AppEffect::None;
    }
    let Some(idx) = app.active_tab_index() else {
        return AppEffect::None;
    };
    let len = app.tabs.len() as isize;
    let next = (idx as isize + step).rem_euclid(len) as usize;
    app.active = app.tabs[next].id;
    app.editor = None;
    app.clear_status();
    request_current_load(app)
}

fn select_tab_position(app: &mut AppState, pos: usize) -> AppEffect {
    if pos == 0 || pos > app.tabs.len() {
        app.set_status(format!("No tab at position {pos}"));
        return AppEffect::None;
    }
    let target = app.tabs[pos - 1].id;
    if target == app.active {
        return AppEffect::None;
    }
    app.active = target;
    app.editor = None;
    app.clear_status();
    request_current_load(app)
}

pub(crate) fn request_current_load(app: &mut AppState) -> AppEffect {
    let self_id = match &app.session {
        Session::Ready(identity) => identity.id,
        Session::Connecting | Session::Failed(_) => {
            app.screen = Screen::Empty;
            return AppEffect::None;
        }
    };
    let Some(entry) = app.active_tab().map(|tab| tab.current.clone()) else {
        app.screen = Screen::Empty;
        return AppEffect::None;
    };
    let ticket = app.next_ticket();
    // Drop the previous view before starting a fetch (§4 Runtime).
    app.screen = Screen::Loading(ticket);
    AppEffect::Load(LoadRequest {
        ticket,
        entry,
        self_id,
    })
}
