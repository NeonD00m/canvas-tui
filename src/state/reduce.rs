use chrono::NaiveDate;

use crate::limits;
use crate::state::navigation::{NavEntry, Route, TabId, TabState};
use crate::state::{AppEffect, AppState, LoadRequest, Screen, Session};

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
    MoveSelection(isize),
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
        Action::MoveSelection(delta) => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let scroll = app.tabs[idx].current.active_scroll_mut();
            if delta >= 0 {
                scroll.selected = scroll.selected.saturating_add(delta as usize);
            } else {
                scroll.selected = scroll.selected.saturating_sub(delta.unsigned_abs());
            }
            AppEffect::None
        }
        Action::Reload => {
            app.clear_status();
            request_current_load(app)
        }
    }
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

fn request_current_load(app: &mut AppState) -> AppEffect {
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
    app.screen = Screen::Loading(ticket);
    AppEffect::Load(LoadRequest {
        ticket,
        entry,
        self_id,
    })
}
