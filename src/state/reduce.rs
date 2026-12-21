use chrono::NaiveDate;

use crate::limits;
use crate::models::common::{ApiErrorKind, PageCursor};
use crate::models::content::{ModuleItemKind, ModuleView};
use crate::models::course::FeedTarget;
use crate::models::dashboard::TimelineTarget;
use crate::models::document::{
    DocLinkTarget, TextDocument, link_canonical_url, route_canonical_url,
};
use crate::state::navigation::{
    CourseScope, DashboardLane, HomeKind, NavEntry, PageAt, PageRef, Pane, Route, TabId, TabState,
};
use crate::state::{
    AppEffect, AppState, HomeBody, LoadReply, LoadRequest, Screen, Session, TransferIntent,
    TransferState, ViewData,
};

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
    NavigateCourseHomeOverride(HomeKind),
    SetCourseScope(CourseScope),
    SetDashboardLane(DashboardLane),
    ShiftPastWindow(i32),
    SwapPane,
    PrevPage,
    NextPage,
    SmallerPageRetry,
    Activate,
    CycleLink(isize),
    OpenLink(usize),
    OpenSelectedLinkInBrowser,
    OpenCurrentRouteInBrowser,
    DownloadSelected,
    CancelTransfer,
    ToggleGradeMode,
    ClearScoreOverride,
    EditorPush(char),
    EditorPop,
    EditorCommit,
    EditorCancel,
    EditorIgnore,
    MoveSelection(isize),
    PageSelection(isize),
    ScrollPane { pane: Pane, delta: isize },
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
        Action::NavigateCourseHomeOverride(kind) => {
            let Some(course) = app.active_tab().and_then(|t| t.current.route.course_id()) else {
                return AppEffect::None;
            };
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let mut entry = NavEntry::new(Route::CourseHome { course }, today);
            entry.home_override = Some(kind);
            app.tabs[idx].push_entry(entry);
            app.clear_status();
            request_current_load(app)
        }
        Action::SetCourseScope(scope) => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            if app.tabs[idx].current.route != Route::Courses {
                return AppEffect::None;
            }
            let entry = &mut app.tabs[idx].current;
            if entry.course_scope == scope {
                return AppEffect::None;
            }
            entry.course_scope = scope;
            entry.reset_positions();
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
        Action::SwapPane => {
            if !has_secondary_pane(&app.screen) {
                return AppEffect::None;
            }
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            app.tabs[idx].current.pane = app.tabs[idx].current.pane.swap();
            AppEffect::None
        }
        Action::PrevPage => step_page(app, false),
        Action::NextPage => step_page(app, true),
        Action::SmallerPageRetry => retry_smaller_page(app),
        Action::Activate => activate_selected(app, today),
        Action::CycleLink(delta) => {
            cycle_link(app, delta);
            AppEffect::None
        }
        Action::OpenLink(idx) => activate_doc_link(app, idx, TransferIntent::Open, today),
        Action::OpenSelectedLinkInBrowser => open_selected_link_in_browser(app),
        Action::OpenCurrentRouteInBrowser => {
            let Some(tab) = app.active_tab() else {
                return AppEffect::None;
            };
            let url = route_canonical_url(&tab.current.route, &app.base_origin);
            app.set_status("Opening current view in default browser…");
            AppEffect::OpenUrl(url.into_boxed_str())
        }
        Action::DownloadSelected => download_selected(app, TransferIntent::Save),
        Action::CancelTransfer => {
            if matches!(app.transfer, TransferState::Running { .. }) {
                app.set_status("Cancelling download…");
                AppEffect::CancelTransfer
            } else {
                AppEffect::None
            }
        }
        Action::ToggleGradeMode => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let Screen::Ready { view, .. } = &mut app.screen else {
                return AppEffect::None;
            };
            let ViewData::Grades(gv) = view.as_mut() else {
                return AppEffect::None;
            };
            match crate::state::grades::toggle_mode(&mut app.tabs[idx].what_if, gv) {
                Ok(mode) => {
                    let label = match mode {
                        crate::models::grades::GradeMode::GradedOnly => "Graded only",
                        crate::models::grades::GradeMode::AllEligible => "All eligible",
                    };
                    app.set_status(format!("Grade mode: {label}"));
                }
                Err(msg) => app.set_status(msg),
            }
            AppEffect::None
        }
        Action::ClearScoreOverride => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let selected = app.tabs[idx].current.scroll[0].selected;
            let Screen::Ready { view, .. } = &mut app.screen else {
                return AppEffect::None;
            };
            let ViewData::Grades(gv) = view.as_mut() else {
                return AppEffect::None;
            };
            let Some(assignment) = crate::ui::grades::selected_assignment(gv, selected) else {
                return AppEffect::None;
            };
            let course = gv.data.course;
            if crate::state::grades::clear_override(
                course,
                assignment,
                &mut app.tabs[idx].what_if,
                gv,
            ) {
                app.set_status("Cleared What-If override");
            } else {
                app.set_status("No What-If override on this assignment");
            }
            AppEffect::None
        }
        Action::EditorPush(ch) => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let (Some(editor), Screen::Ready { view, .. }) = (&mut app.editor, &mut app.screen)
            else {
                return AppEffect::None;
            };
            let ViewData::Grades(gv) = view.as_mut() else {
                return AppEffect::None;
            };
            match crate::state::grades::push_editor_char(editor, ch, &app.tabs[idx].what_if, gv) {
                Ok(_) => app.clear_status(),
                Err(msg) => app.set_status(msg),
            }
            AppEffect::None
        }
        Action::EditorPop => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let (Some(editor), Screen::Ready { view, .. }) = (&mut app.editor, &mut app.screen)
            else {
                return AppEffect::None;
            };
            let ViewData::Grades(gv) = view.as_mut() else {
                return AppEffect::None;
            };
            match crate::state::grades::pop_editor_char(editor, &app.tabs[idx].what_if, gv) {
                Ok(_) => app.clear_status(),
                Err(msg) => app.set_status(msg),
            }
            AppEffect::None
        }
        Action::EditorCommit => {
            let Some(editor) = app.editor.take() else {
                return AppEffect::None;
            };
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let Screen::Ready { view, .. } = &mut app.screen else {
                return AppEffect::None;
            };
            let ViewData::Grades(gv) = view.as_mut() else {
                return AppEffect::None;
            };
            match crate::state::grades::commit_editor(
                editor.clone(),
                &mut app.tabs[idx].what_if,
                gv,
            ) {
                Ok(Some(val)) => app.set_status(format!("Saved What-If score: {val}")),
                Ok(None) => app.set_status("Cleared What-If override"),
                Err(msg) => {
                    app.editor = Some(editor);
                    app.set_status(msg);
                }
            }
            AppEffect::None
        }
        Action::EditorCancel => {
            app.editor = None;
            if let Some(idx) = app.active_tab_index()
                && let Screen::Ready { view, .. } = &mut app.screen
                && let ViewData::Grades(gv) = view.as_mut()
            {
                crate::state::grades::cancel_editor(&app.tabs[idx].what_if, gv);
            }
            app.clear_status();
            AppEffect::None
        }
        Action::EditorIgnore => AppEffect::None,
        Action::MoveSelection(delta) => {
            let pane = app
                .active_tab()
                .map(|t| t.current.pane)
                .unwrap_or(Pane::Primary);
            move_in_pane(app, pane, delta, false);
            AppEffect::None
        }
        Action::PageSelection(delta) => {
            let pane = app
                .active_tab()
                .map(|t| t.current.pane)
                .unwrap_or(Pane::Primary);
            move_in_pane(app, pane, delta, true);
            AppEffect::None
        }
        Action::ScrollPane { pane, delta } => {
            move_in_pane(app, pane, delta, false);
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
        Ok(mut payload) => {
            let metrics = app.pane_metrics;
            if let Some(tab) = app.active_tab_mut() {
                if let Some(resolved) = payload.resolved_home {
                    tab.current.resolved_home = Some(resolved);
                }
                if payload.reset_positions {
                    tab.current.reset_positions();
                }
                if let ViewData::Grades(gv) = payload.view.as_mut() {
                    crate::state::grades::rebuild_reports(&tab.what_if, gv);
                }
                if let Some(doc) = active_document(&payload.view, tab.current.pane) {
                    if doc.links.is_empty() {
                        tab.current.link_idx = 0;
                    } else if tab.current.link_idx >= doc.links.len() {
                        tab.current.link_idx = doc.links.len() - 1;
                    }
                } else {
                    tab.current.link_idx = 0;
                }
                clamp_scroll_for_view(tab, &payload.view, metrics);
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

fn has_secondary_pane(screen: &Screen) -> bool {
    match screen {
        Screen::Ready { view, .. } => matches!(
            view.as_ref(),
            ViewData::Modules(_)
                | ViewData::Assignment(_)
                | ViewData::Files(_)
                | ViewData::CourseHome {
                    body: HomeBody::Modules(_) | HomeBody::Syllabus(_),
                    ..
                }
        ),
        _ => false,
    }
}

fn clamp_scroll_for_view(
    tab: &mut TabState,
    view: &ViewData,
    metrics: [crate::state::PaneMetrics; 2],
) {
    let (primary_len, secondary_len) = view_row_counts_with_metrics(view, metrics);
    if is_line_scroll_pane(view, Pane::Primary) {
        let vh = pane_viewport_rows(metrics[0], false);
        tab.current.scroll[0].clamp_top(primary_len, vh);
    } else {
        tab.current.scroll[0].clamp(primary_len, 24);
    }
    if is_line_scroll_pane(view, Pane::Secondary) {
        let vh = pane_viewport_rows(metrics[1], false);
        tab.current.scroll[1].clamp_top(secondary_len, vh);
    } else {
        tab.current.scroll[1].clamp(secondary_len, 24);
    }
}

pub fn active_document(view: &ViewData, pane: Pane) -> Option<&TextDocument> {
    match view {
        ViewData::Page(doc) | ViewData::Announcement(doc) if pane == Pane::Primary => Some(doc),
        ViewData::CourseHome {
            body: HomeBody::Wiki(doc),
            ..
        } if pane == Pane::Primary => Some(doc),
        ViewData::CourseHome {
            body: HomeBody::Syllabus(syl),
            ..
        } if pane == Pane::Primary => Some(&syl.document),
        ViewData::Assignment(v) if pane == Pane::Primary => Some(&v.description),
        _ => None,
    }
}

fn is_line_scroll_pane(view: &ViewData, pane: Pane) -> bool {
    match view {
        ViewData::Page(_) | ViewData::Announcement(_) => pane == Pane::Primary,
        ViewData::CourseHome {
            body: HomeBody::Wiki(_) | HomeBody::Syllabus(_),
            ..
        } => pane == Pane::Primary,
        ViewData::Assignment(_) => true,
        _ => false,
    }
}

fn pane_viewport_rows(m: crate::state::PaneMetrics, has_link_bar: bool) -> usize {
    if m.height == 0 {
        return 12;
    }
    let h = usize::from(m.height);
    if has_link_bar && h > 1 { h - 1 } else { h }
}

fn pane_doc_width(m: crate::state::PaneMetrics) -> usize {
    if m.width > 0 {
        usize::from(m.width)
    } else {
        limits::CANONICAL_DOC_WIDTH
    }
}

fn view_row_counts_with_metrics(
    view: &ViewData,
    metrics: [crate::state::PaneMetrics; 2],
) -> (usize, usize) {
    match view {
        ViewData::Page(doc) | ViewData::Announcement(doc) => {
            (doc.reflow(pane_doc_width(metrics[0])).len(), 0)
        }
        ViewData::Assignment(v) => {
            let desc_lines = v.description.reflow(pane_doc_width(metrics[0])).len();
            let detail_width = pane_doc_width(metrics[1]);
            let detail_lines =
                crate::ui::assignment::submission_and_rubric_line_count(v, detail_width);
            (desc_lines, detail_lines)
        }
        ViewData::CourseHome {
            body: HomeBody::Wiki(doc),
            ..
        } => (doc.reflow(pane_doc_width(metrics[0])).len(), 0),
        ViewData::CourseHome {
            body: HomeBody::Syllabus(syl),
            ..
        } => {
            let doc_lines = syl.document.reflow(pane_doc_width(metrics[0])).len();
            let s_len = syl.schedule.as_ref().map(|p| p.rows.len()).unwrap_or(0);
            (doc_lines, s_len)
        }
        _ => view_row_counts(view),
    }
}

pub fn view_row_counts(view: &ViewData) -> (usize, usize) {
    match view {
        ViewData::Dashboard(v) => (v.page.rows.len(), 0),
        ViewData::Courses(page) => (page.rows.len(), 0),
        ViewData::Roster(page) => (page.rows.len(), 0),
        ViewData::Grades(gv) => (crate::ui::grades::row_count(gv), 0),
        ViewData::Modules(mv) => module_view_counts(mv),
        ViewData::Files(fv) => {
            let f0 = fv.folders.as_ref().map(|p| p.rows.len()).unwrap_or(0);
            let f1 = fv.files.as_ref().map(|p| p.rows.len()).unwrap_or(0);
            (f0, f1)
        }
        ViewData::Page(doc) | ViewData::Announcement(doc) => (doc.lines.len().max(1), 0),
        ViewData::Assignment(v) => {
            let mut right = 6usize;
            if let Ok(sub) = &v.submission
                && let Some(hist) = &sub.history
            {
                right = right.saturating_add(hist.len().saturating_mul(2));
            }
            for c in &v.detail.rubric {
                right = right.saturating_add(3 + c.ratings.len().saturating_mul(2));
            }
            (v.description.lines.len().max(1), right.max(1))
        }
        ViewData::CourseHome { body, .. } => match body {
            HomeBody::Feed(page) => (page.rows.len(), 0),
            HomeBody::Wiki(doc) => (doc.lines.len().max(1), 0),
            HomeBody::Modules(mv) => module_view_counts(mv),
            HomeBody::Syllabus(syl) => {
                let s_len = syl.schedule.as_ref().map(|p| p.rows.len()).unwrap_or(0);
                (syl.document.lines.len().max(1), s_len)
            }
            HomeBody::Assignments(page) => (page.rows.len(), 0),
            HomeBody::Unavailable(_) => (0, 0),
        },
    }
}

fn module_view_counts(mv: &ModuleView) -> (usize, usize) {
    let items_len = mv
        .items
        .as_ref()
        .and_then(|res| res.as_ref().ok())
        .map(|p| p.rows.len())
        .unwrap_or(0);
    (mv.modules.rows.len(), items_len)
}

fn view_page_cursors(view: &ViewData, pane: Pane) -> (Option<PageCursor>, Option<PageCursor>) {
    match view {
        ViewData::Dashboard(v) => (v.page.prev.clone(), v.page.next.clone()),
        ViewData::Courses(page) => (page.prev.clone(), page.next.clone()),
        ViewData::Roster(page) => (page.prev.clone(), page.next.clone()),
        ViewData::Modules(mv) => module_page_cursors(mv, pane),
        ViewData::Files(fv) => {
            if pane == Pane::Primary {
                fv.folders
                    .as_ref()
                    .ok()
                    .map(|p| (p.prev.clone(), p.next.clone()))
                    .unwrap_or((None, None))
            } else {
                fv.files
                    .as_ref()
                    .ok()
                    .map(|p| (p.prev.clone(), p.next.clone()))
                    .unwrap_or((None, None))
            }
        }
        ViewData::CourseHome { body, .. } => match body {
            HomeBody::Feed(page) => (page.prev.clone(), page.next.clone()),
            HomeBody::Modules(mv) => module_page_cursors(mv, pane),
            HomeBody::Syllabus(syl) if pane == Pane::Secondary => syl
                .schedule
                .as_ref()
                .ok()
                .map(|p| (p.prev.clone(), p.next.clone()))
                .unwrap_or((None, None)),
            HomeBody::Assignments(page) => (page.prev.clone(), page.next.clone()),
            _ => (None, None),
        },
        _ => (None, None),
    }
}

fn module_page_cursors(mv: &ModuleView, pane: Pane) -> (Option<PageCursor>, Option<PageCursor>) {
    if pane == Pane::Primary {
        (mv.modules.prev.clone(), mv.modules.next.clone())
    } else {
        mv.items
            .as_ref()
            .and_then(|res| res.as_ref().ok())
            .map(|p| (p.prev.clone(), p.next.clone()))
            .unwrap_or((None, None))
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

enum ActivateOutcome {
    None,
    Blocked(&'static str),
    Navigate(Route),
    ToggleModule(crate::models::common::Id),
    OpenScoreEditor(crate::models::common::Id, crate::models::common::Id),
    Download {
        course: crate::models::common::Id,
        file: crate::models::common::Id,
        intent: TransferIntent,
    },
    OpenUrl(Box<str>),
}

fn activate_selected(app: &mut AppState, today: NaiveDate) -> AppEffect {
    let outcome = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(tab) = app.active_tab() else {
                return AppEffect::None;
            };
            let course = tab.current.route.course_id();
            let pane = tab.current.pane;
            let selected = tab.current.active_scroll().selected;
            match view.as_ref() {
                ViewData::Courses(page) => page
                    .rows
                    .get(selected)
                    .map(|row| {
                        if row.unpublished {
                            ActivateOutcome::Blocked(
                                "This course has not been published by the instructor yet.",
                            )
                        } else if row.access_restricted_by_date {
                            ActivateOutcome::Blocked(
                                "This past course is restricted by date and cannot be opened.",
                            )
                        } else {
                            ActivateOutcome::Navigate(Route::CourseHome { course: row.id })
                        }
                    })
                    .unwrap_or(ActivateOutcome::None),
                ViewData::Dashboard(v) => v
                    .page
                    .rows
                    .get(selected)
                    .map(|row| match &row.target {
                        TimelineTarget::Assignment { course, assignment } => {
                            ActivateOutcome::Navigate(Route::Assignment {
                                course: *course,
                                assignment: *assignment,
                            })
                        }
                        TimelineTarget::Announcement { course, topic } => {
                            ActivateOutcome::Navigate(Route::Announcement {
                                course: *course,
                                topic: *topic,
                            })
                        }
                        TimelineTarget::None => ActivateOutcome::None,
                    })
                    .unwrap_or(ActivateOutcome::None),
                ViewData::Modules(mv) => course
                    .map(|c| resolve_module_activate(mv, c, pane, selected))
                    .unwrap_or(ActivateOutcome::None),
                ViewData::Grades(gv) => crate::ui::grades::selected_assignment(gv, selected)
                    .map(|assignment| ActivateOutcome::OpenScoreEditor(gv.data.course, assignment))
                    .unwrap_or(ActivateOutcome::None),
                ViewData::Files(fv) => course
                    .map(|c| {
                        if pane == Pane::Primary {
                            fv.folders
                                .as_ref()
                                .ok()
                                .and_then(|p| p.rows.get(selected))
                                .map(|folder| {
                                    ActivateOutcome::Navigate(Route::Files {
                                        course: c,
                                        folder: Some(folder.id),
                                    })
                                })
                                .unwrap_or(ActivateOutcome::None)
                        } else {
                            fv.files
                                .as_ref()
                                .ok()
                                .and_then(|p| p.rows.get(selected))
                                .map(|file| ActivateOutcome::Download {
                                    course: c,
                                    file: file.id,
                                    intent: TransferIntent::Open,
                                })
                                .unwrap_or(ActivateOutcome::None)
                        }
                    })
                    .unwrap_or(ActivateOutcome::None),
                ViewData::Page(_) | ViewData::Announcement(_) => {
                    let link_idx = tab.current.link_idx;
                    active_document(view, Pane::Primary)
                        .and_then(|d| d.links.get(link_idx))
                        .map(|l| target_to_activate(&l.target, TransferIntent::Open))
                        .unwrap_or(ActivateOutcome::None)
                }
                ViewData::Assignment(_) if pane == Pane::Primary => {
                    let link_idx = tab.current.link_idx;
                    active_document(view, Pane::Primary)
                        .and_then(|d| d.links.get(link_idx))
                        .map(|l| target_to_activate(&l.target, TransferIntent::Open))
                        .unwrap_or(ActivateOutcome::None)
                }
                ViewData::CourseHome { course, body } => match body {
                    HomeBody::Wiki(_) | HomeBody::Syllabus(_) if pane == Pane::Primary => {
                        let link_idx = tab.current.link_idx;
                        active_document(view, Pane::Primary)
                            .and_then(|d| d.links.get(link_idx))
                            .map(|l| target_to_activate(&l.target, TransferIntent::Open))
                            .unwrap_or(ActivateOutcome::None)
                    }
                    HomeBody::Feed(page) => page
                        .rows
                        .get(selected)
                        .map(|row| match &row.target {
                            FeedTarget::Assignment { course, assignment } => {
                                ActivateOutcome::Navigate(Route::Assignment {
                                    course: *course,
                                    assignment: *assignment,
                                })
                            }
                            FeedTarget::Announcement { course, topic } => {
                                ActivateOutcome::Navigate(Route::Announcement {
                                    course: *course,
                                    topic: *topic,
                                })
                            }
                            FeedTarget::None => ActivateOutcome::None,
                        })
                        .unwrap_or(ActivateOutcome::None),
                    HomeBody::Modules(mv) => resolve_module_activate(mv, course.id, pane, selected),
                    HomeBody::Assignments(page) => page
                        .rows
                        .get(selected)
                        .map(|row| {
                            ActivateOutcome::Navigate(Route::Assignment {
                                course: course.id,
                                assignment: row.id,
                            })
                        })
                        .unwrap_or(ActivateOutcome::None),
                    HomeBody::Syllabus(syl) if pane == Pane::Secondary => syl
                        .schedule
                        .as_ref()
                        .ok()
                        .and_then(|p| p.rows.get(selected))
                        .map(|row| {
                            ActivateOutcome::Navigate(Route::Assignment {
                                course: course.id,
                                assignment: row.id,
                            })
                        })
                        .unwrap_or(ActivateOutcome::None),
                    _ => ActivateOutcome::None,
                },
                _ => ActivateOutcome::None,
            }
        }
        _ => ActivateOutcome::None,
    };

    match outcome {
        ActivateOutcome::None => AppEffect::None,
        ActivateOutcome::Blocked(msg) => {
            app.set_status(msg);
            AppEffect::None
        }
        ActivateOutcome::Navigate(route) => reduce(app, Action::Navigate(route), today),
        ActivateOutcome::ToggleModule(mod_id) => {
            let Some(idx) = app.active_tab_index() else {
                return AppEffect::None;
            };
            let entry = &mut app.tabs[idx].current;
            if entry.expanded_module == Some(mod_id) {
                entry.expanded_module = None;
                entry.pane = Pane::Primary;
            } else {
                entry.expanded_module = Some(mod_id);
                entry.pane = Pane::Secondary;
            }
            entry.pages[1] = PageAt::first();
            entry.scroll[1] = Default::default();
            app.clear_status();
            request_current_load(app)
        }
        ActivateOutcome::OpenScoreEditor(course, assignment) => {
            let Some(tab) = app.active_tab() else {
                return AppEffect::None;
            };
            app.editor = Some(crate::state::grades::open_editor(
                course,
                assignment,
                &tab.what_if,
            ));
            app.set_status("Editing What-If score (Enter save, Esc cancel, empty clears)");
            AppEffect::None
        }
        ActivateOutcome::Download {
            course,
            file,
            intent,
        } => {
            if matches!(app.transfer, TransferState::Running { .. }) {
                app.set_status("A download is already running (Ctrl+X to cancel)");
                return AppEffect::None;
            }
            AppEffect::StartDownload {
                course,
                file,
                intent,
            }
        }
        ActivateOutcome::OpenUrl(url) => AppEffect::OpenUrl(url),
    }
}

fn download_selected(app: &mut AppState, intent: TransferIntent) -> AppEffect {
    let target = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(tab) = app.active_tab() else {
                return AppEffect::None;
            };
            let Some(course) = tab.current.route.course_id() else {
                return AppEffect::None;
            };
            let pane = tab.current.pane;
            let selected = tab.current.active_scroll().selected;
            match view.as_ref() {
                ViewData::Files(fv) if pane == Pane::Secondary => fv
                    .files
                    .as_ref()
                    .ok()
                    .and_then(|p| p.rows.get(selected))
                    .map(|f| (course, f.id)),
                ViewData::Modules(mv)
                | ViewData::CourseHome {
                    body: HomeBody::Modules(mv),
                    ..
                } if pane == Pane::Secondary => mv
                    .items
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .and_then(|p| p.rows.get(selected))
                    .filter(|i| i.kind == ModuleItemKind::File)
                    .and_then(|i| i.content_id.map(|id| (course, id))),
                _ => active_document(view, pane)
                    .and_then(|d| d.links.get(tab.current.link_idx))
                    .and_then(|l| match l.target {
                        DocLinkTarget::CanvasFile { course, file } => Some((course, file)),
                        _ => None,
                    }),
            }
        }
        _ => None,
    };
    let Some((course, file)) = target else {
        return AppEffect::None;
    };
    if matches!(app.transfer, TransferState::Running { .. }) {
        app.set_status("A download is already running (Ctrl+X to cancel)");
        return AppEffect::None;
    }
    AppEffect::StartDownload {
        course,
        file,
        intent,
    }
}

fn resolve_module_activate(
    mv: &ModuleView,
    course: crate::models::common::Id,
    pane: Pane,
    selected: usize,
) -> ActivateOutcome {
    if pane == Pane::Primary {
        return mv
            .modules
            .rows
            .get(selected)
            .map(|m| ActivateOutcome::ToggleModule(m.id))
            .unwrap_or(ActivateOutcome::None);
    }
    let Some(Ok(page)) = mv.items.as_ref() else {
        return ActivateOutcome::None;
    };
    let Some(item) = page.rows.get(selected) else {
        return ActivateOutcome::None;
    };
    match item.kind {
        ModuleItemKind::SubHeader => ActivateOutcome::None,
        ModuleItemKind::Assignment => item
            .content_id
            .map(|assignment| ActivateOutcome::Navigate(Route::Assignment { course, assignment }))
            .unwrap_or(ActivateOutcome::None),
        ModuleItemKind::Page => item
            .page_url
            .clone()
            .map(|slug| {
                ActivateOutcome::Navigate(Route::Page {
                    course,
                    page: PageRef::Slug(slug),
                })
            })
            .unwrap_or(ActivateOutcome::None),
        ModuleItemKind::Discussion => item
            .content_id
            .map(|topic| ActivateOutcome::Navigate(Route::Announcement { course, topic }))
            .unwrap_or(ActivateOutcome::None),
        ModuleItemKind::File => item
            .content_id
            .map(|file| ActivateOutcome::Download {
                course,
                file,
                intent: TransferIntent::Open,
            })
            .unwrap_or(ActivateOutcome::None),
        _ => item
            .html_url
            .clone()
            .map(ActivateOutcome::OpenUrl)
            .unwrap_or(ActivateOutcome::None),
    }
}

fn target_to_activate(target: &DocLinkTarget, file_intent: TransferIntent) -> ActivateOutcome {
    match target {
        DocLinkTarget::CanvasFile { course, file } => ActivateOutcome::Download {
            course: *course,
            file: *file,
            intent: file_intent,
        },
        DocLinkTarget::CanvasAssignment { course, assignment } => {
            ActivateOutcome::Navigate(Route::Assignment {
                course: *course,
                assignment: *assignment,
            })
        }
        DocLinkTarget::CanvasPage { course, page } => ActivateOutcome::Navigate(Route::Page {
            course: *course,
            page: page.clone(),
        }),
        DocLinkTarget::CanvasAnnouncement { course, topic } => {
            ActivateOutcome::Navigate(Route::Announcement {
                course: *course,
                topic: *topic,
            })
        }
        DocLinkTarget::ExternalUrl(url) => ActivateOutcome::OpenUrl(url.clone()),
    }
}

fn activate_doc_link(
    app: &mut AppState,
    link_idx: usize,
    file_intent: TransferIntent,
    today: NaiveDate,
) -> AppEffect {
    let outcome = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(tab) = app.active_tab() else {
                return AppEffect::None;
            };
            let pane = tab.current.pane;
            active_document(view, pane)
                .and_then(|doc| doc.links.get(link_idx))
                .map(|l| target_to_activate(&l.target, file_intent))
                .unwrap_or(ActivateOutcome::None)
        }
        _ => ActivateOutcome::None,
    };
    if let Some(tab) = app.active_tab_mut() {
        tab.current.link_idx = link_idx;
    }
    match outcome {
        ActivateOutcome::None => AppEffect::None,
        ActivateOutcome::Blocked(msg) => {
            app.set_status(msg);
            AppEffect::None
        }
        ActivateOutcome::Navigate(route) => reduce(app, Action::Navigate(route), today),
        ActivateOutcome::Download {
            course,
            file,
            intent,
        } => {
            if matches!(app.transfer, TransferState::Running { .. }) {
                app.set_status("A download is already running (Ctrl+X to cancel)");
                return AppEffect::None;
            }
            AppEffect::StartDownload {
                course,
                file,
                intent,
            }
        }
        ActivateOutcome::OpenUrl(url) => {
            app.set_status("Opening link in default browser…");
            AppEffect::OpenUrl(url)
        }
        _ => AppEffect::None,
    }
}

fn open_selected_link_in_browser(app: &mut AppState) -> AppEffect {
    let url = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(tab) = app.active_tab() else {
                return AppEffect::None;
            };
            active_document(view, tab.current.pane)
                .and_then(|doc| doc.links.get(tab.current.link_idx))
                .and_then(|link| link_canonical_url(&link.target, &app.base_origin))
        }
        _ => None,
    };
    match url {
        Some(u) => {
            app.set_status("Opening link in default browser…");
            AppEffect::OpenUrl(u.into_boxed_str())
        }
        None => {
            app.set_status("No link selected in this pane");
            AppEffect::None
        }
    }
}

fn cycle_link(app: &mut AppState, delta: isize) {
    let info = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(tab) = app.active_tab() else {
                return;
            };
            let pane = tab.current.pane;
            let doc = active_document(view, pane);
            doc.map(|d| (pane, d.links.len(), tab.current.link_idx))
        }
        _ => None,
    };
    let Some((pane, len, cur)) = info else {
        return;
    };
    if len == 0 {
        app.set_status("No links in this document");
        return;
    }
    let next = (cur as isize + delta).rem_euclid(len as isize) as usize;
    let metrics = app.pane_metrics[pane.index()];
    let (label, kind, target_line, total_lines) = match &app.screen {
        Screen::Ready { view, .. } => {
            let Some(doc) = active_document(view, pane) else {
                return;
            };
            let width = pane_doc_width(metrics);
            let reflowed_len = doc.reflow(width).len();
            let line = doc.first_reflowed_line_for_link(width, next);
            let link = &doc.links[next];
            (
                link.label.clone(),
                link.target.kind_label(),
                line,
                reflowed_len,
            )
        }
        _ => return,
    };
    let Some(idx) = app.active_tab_index() else {
        return;
    };
    app.tabs[idx].current.link_idx = next;
    let vh = pane_viewport_rows(metrics, true);
    if let Some(line) = target_line {
        let scroll = &mut app.tabs[idx].current.scroll[pane.index()];
        if line < scroll.top {
            scroll.top = line;
        } else if line >= scroll.top.saturating_add(vh) {
            scroll.top = line.saturating_add(1).saturating_sub(vh);
        }
        scroll.clamp_top(total_lines, vh);
    }
    app.set_status(format!("Link [{}/{}]: {label} ({kind})", next + 1, len));
}

fn move_in_pane(app: &mut AppState, pane: Pane, delta: isize, is_page: bool) {
    let metrics = app.pane_metrics[pane.index()];
    let (line_mode, len, has_link_bar) = match &app.screen {
        Screen::Ready { view, .. } => {
            let (p, s) = view_row_counts_with_metrics(view, app.pane_metrics);
            let count = if pane == Pane::Primary { p } else { s };
            let line_mode = is_line_scroll_pane(view, pane);
            let has_link_bar = active_document(view, pane).is_some_and(|d| !d.links.is_empty());
            (line_mode, count, has_link_bar)
        }
        _ => return,
    };
    let Some(idx) = app.active_tab_index() else {
        return;
    };
    let scroll = &mut app.tabs[idx].current.scroll[pane.index()];
    if line_mode {
        let vh = pane_viewport_rows(metrics, has_link_bar);
        let step = if is_page {
            delta.saturating_mul(vh.saturating_sub(1).max(1) as isize)
        } else {
            delta
        };
        if step >= 0 {
            scroll.top = scroll.top.saturating_add(step as usize);
        } else {
            scroll.top = scroll.top.saturating_sub(step.unsigned_abs());
        }
        scroll.clamp_top(len, vh);
    } else {
        let step = if is_page {
            delta.saturating_mul(10)
        } else {
            delta
        };
        if step >= 0 {
            scroll.selected = scroll.selected.saturating_add(step as usize);
        } else {
            scroll.selected = scroll.selected.saturating_sub(step.unsigned_abs());
        }
        scroll.clamp(len, 24);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::common::Id;
    use crate::models::document::TextDocument;
    use crate::state::PaneMetrics;

    fn ready_doc_app(doc: TextDocument, route: Route, metrics: PaneMetrics) -> AppState {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let mut app = AppState::new(day);
        app.base_origin = "https://canvas.example.edu".into();
        app.tabs[0].current = NavEntry::new(route, day);
        app.pane_metrics = [metrics, PaneMetrics::default()];
        let ticket = app.next_ticket();
        app.screen = Screen::Ready {
            ticket,
            view: Box::new(ViewData::Page(doc)),
        };
        app
    }

    #[test]
    fn line_scroll_moves_top_immediately_and_clamps_to_pane_height() {
        let text = (1..=20)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let doc = TextDocument::from_plain_text("Long", &text).unwrap();
        let mut app = ready_doc_app(
            doc,
            Route::Page {
                course: Id(1),
                page: PageRef::Slug("long".into()),
            },
            PaneMetrics {
                x: 1,
                y: 4,
                width: 60,
                height: 6,
            },
        );
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();

        reduce(&mut app, Action::MoveSelection(1), day);
        assert_eq!(app.tabs[0].current.scroll[0].top, 1);
        reduce(&mut app, Action::MoveSelection(1), day);
        assert_eq!(app.tabs[0].current.scroll[0].top, 2);

        reduce(&mut app, Action::MoveSelection(100), day);
        assert_eq!(app.tabs[0].current.scroll[0].top, 14);
        reduce(&mut app, Action::PageSelection(-1), day);
        assert_eq!(app.tabs[0].current.scroll[0].top, 9);
    }

    #[test]
    fn cycle_link_autoscrolls_and_hybrid_actions_route_correctly() {
        let mut html = String::new();
        for i in 1..=14 {
            html.push_str(&format!("<p>Paragraph {i}</p>"));
        }
        html.push_str(
            r#"<p><a href="https://canvas.example.edu/courses/101/files/5001?verifier=tok&amp;wrap=1">Homework</a></p>"#,
        );
        html.push_str(r#"<p><a href="https://docs.google.com/spreadsheets/d/abc">Sheet</a></p>"#);
        let doc = TextDocument::from_html_with_title_and_base(
            "HW",
            &html,
            Some("https://canvas.example.edu"),
        )
        .unwrap();
        let mut app = ready_doc_app(
            doc,
            Route::Page {
                course: Id(101),
                page: PageRef::Slug("hw".into()),
            },
            PaneMetrics {
                x: 1,
                y: 4,
                width: 60,
                height: 7,
            },
        );
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();

        // Enter on CanvasFile downloads and opens natively.
        match reduce(&mut app, Action::Activate, day) {
            AppEffect::StartDownload {
                course,
                file,
                intent,
            } => {
                assert_eq!(course, Id(101));
                assert_eq!(file, Id(5001));
                assert_eq!(intent, TransferIntent::Open);
            }
            other => panic!("expected StartDownload(Open), got {other:?}"),
        }

        // `d` saves only.
        match reduce(&mut app, Action::DownloadSelected, day) {
            AppEffect::StartDownload { intent, .. } => assert_eq!(intent, TransferIntent::Save),
            other => panic!("expected StartDownload(Save), got {other:?}"),
        }

        // `o` opens clean canonical Canvas file URL without `?verifier=`.
        match reduce(&mut app, Action::OpenSelectedLinkInBrowser, day) {
            AppEffect::OpenUrl(url) => assert_eq!(
                url.as_ref(),
                "https://canvas.example.edu/courses/101/files/5001"
            ),
            other => panic!("expected OpenUrl, got {other:?}"),
        }

        // `n` cycles to Sheet and auto-scrolls it into view.
        reduce(&mut app, Action::CycleLink(1), day);
        assert_eq!(app.tabs[0].current.link_idx, 1);
        assert!(app.tabs[0].current.scroll[0].top > 0);
        match reduce(&mut app, Action::Activate, day) {
            AppEffect::OpenUrl(url) => {
                assert_eq!(url.as_ref(), "https://docs.google.com/spreadsheets/d/abc")
            }
            other => panic!("expected external OpenUrl, got {other:?}"),
        }

        // `Shift+O` opens current app route in browser.
        match reduce(&mut app, Action::OpenCurrentRouteInBrowser, day) {
            AppEffect::OpenUrl(url) => {
                assert_eq!(
                    url.as_ref(),
                    "https://canvas.example.edu/courses/101/pages/hw"
                )
            }
            other => panic!("expected route OpenUrl, got {other:?}"),
        }
    }
}
