#![allow(dead_code)] // View renderers implemented across Commits 2-6.

pub mod assignment;
pub mod content;
pub mod courses;
pub mod dashboard;
pub mod files;
pub mod grades;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Tabs, Wrap};

use crate::limits;
use crate::models::common::ApiErrorKind;
use crate::state::navigation::{CourseScope, DashboardLane, HomeKind, Pane, Route};
use crate::state::reduce::{Action, active_document};
use crate::state::{AppState, HomeBody, PaneMetrics, Screen, Session, ViewData};
use crate::terminal::cap_viewport;

/// Translate a Crossterm key event into a reducer action.
/// Ignores key release events to avoid duplicate actions on Windows.
pub fn key_to_action(key: KeyEvent, app: &AppState) -> Option<Action> {
    if key.kind == KeyEventKind::Release {
        return None;
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    if ctrl {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => Some(Action::Quit),
            KeyCode::Char('x') | KeyCode::Char('X') => Some(Action::CancelTransfer),
            KeyCode::Char('t') | KeyCode::Char('T') if app.editor.is_none() => Some(Action::NewTab),
            KeyCode::Char('w') | KeyCode::Char('W') if app.editor.is_none() => {
                Some(Action::CloseTab)
            }
            _ => None,
        };
    }

    // Grade score editor consumes text keys, including digits and Tab, until Enter or Escape (§4).
    if app.editor.is_some() {
        return match key.code {
            KeyCode::Enter => Some(Action::EditorCommit),
            KeyCode::Esc => Some(Action::EditorCancel),
            KeyCode::Backspace => Some(Action::EditorPop),
            KeyCode::Char(c) => Some(Action::EditorPush(c)),
            _ => Some(Action::EditorIgnore),
        };
    }

    if alt {
        return match key.code {
            KeyCode::Left => Some(Action::Back),
            KeyCode::Right => Some(Action::Forward),
            _ => None,
        };
    }

    let course_id = app.active_tab().and_then(|t| t.current.route.course_id());
    let on_dashboard = matches!(
        app.active_tab().map(|t| &t.current.route),
        Some(Route::Dashboard)
    );
    let on_courses = matches!(
        app.active_tab().map(|t| &t.current.route),
        Some(Route::Courses)
    );
    let on_grades = matches!(
        app.active_tab().map(|t| &t.current.route),
        Some(Route::Grades { .. })
    );

    match key.code {
        KeyCode::Tab if shift => Some(Action::PrevTab),
        KeyCode::BackTab => Some(Action::PrevTab),
        KeyCode::Tab => Some(Action::NextTab),
        KeyCode::Up => Some(Action::MoveSelection(-1)),
        KeyCode::Down => Some(Action::MoveSelection(1)),
        KeyCode::PageUp => Some(Action::PageSelection(-1)),
        KeyCode::PageDown => Some(Action::PageSelection(1)),
        KeyCode::Enter => Some(Action::Activate),
        KeyCode::Delete if on_grades => Some(Action::ClearScoreOverride),
        KeyCode::Char('v') if on_grades => Some(Action::ToggleGradeMode),
        KeyCode::Char('g') if course_id.is_some() => {
            course_id.map(|course| Action::Navigate(Route::Grades { course }))
        }
        KeyCode::Char('f') if course_id.is_some() => course_id.map(|course| {
            Action::Navigate(Route::Files {
                course,
                folder: None,
            })
        }),
        KeyCode::Char('d') if course_id.is_some() => Some(Action::DownloadSelected),
        KeyCode::Char('P') => Some(Action::SwapPane),
        KeyCode::Char('p') if shift => Some(Action::SwapPane),
        KeyCode::Char('{') => Some(Action::ShiftPastWindow(1)),
        KeyCode::Char('}') => Some(Action::ShiftPastWindow(-1)),
        KeyCode::Char('[') if shift => Some(Action::ShiftPastWindow(1)),
        KeyCode::Char(']') if shift => Some(Action::ShiftPastWindow(-1)),
        KeyCode::Char('[') => Some(Action::PrevPage),
        KeyCode::Char(']') => Some(Action::NextPage),
        KeyCode::Char('h') if course_id.is_some() => {
            course_id.map(|course| Action::Navigate(Route::CourseHome { course }))
        }
        KeyCode::Char('m') if course_id.is_some() => {
            course_id.map(|course| Action::Navigate(Route::Modules { course }))
        }
        KeyCode::Char('a') if course_id.is_some() => {
            Some(Action::NavigateCourseHomeOverride(HomeKind::Assignments))
        }
        KeyCode::Char('p') if course_id.is_some() => {
            course_id.map(|course| Action::Navigate(Route::Roster { course }))
        }
        KeyCode::Char('N') => Some(Action::CycleLink(-1)),
        KeyCode::Char('n') if shift => Some(Action::CycleLink(-1)),
        KeyCode::Char('n') => Some(Action::CycleLink(1)),
        KeyCode::Char('O') => Some(Action::OpenCurrentRouteInBrowser),
        KeyCode::Char('o') if shift => Some(Action::OpenCurrentRouteInBrowser),
        KeyCode::Char('o') if on_dashboard => Some(Action::SetDashboardLane(DashboardLane::Todo)),
        KeyCode::Char('o') => Some(Action::OpenSelectedLinkInBrowser),
        KeyCode::Char('p') if on_courses => Some(Action::SetCourseScope(CourseScope::Present)),
        KeyCode::Char('f') if on_courses => Some(Action::SetCourseScope(CourseScope::Future)),
        KeyCode::Char('x') if on_courses => Some(Action::SetCourseScope(CourseScope::Past)),
        KeyCode::Char('u') if on_dashboard => {
            Some(Action::SetDashboardLane(DashboardLane::Upcoming))
        }
        KeyCode::Char('e') if on_dashboard => Some(Action::SetDashboardLane(DashboardLane::Recent)),
        KeyCode::Char('x') if on_dashboard => Some(Action::SetDashboardLane(DashboardLane::Past)),
        KeyCode::Char('s') => Some(Action::SmallerPageRetry),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') => Some(Action::Navigate(Route::Courses)),
        KeyCode::Char('t') => Some(Action::Navigate(Route::Dashboard)),
        KeyCode::Char('r') => Some(Action::Reload),
        KeyCode::Char(d @ '1'..='9') => Some(Action::SelectTab((d as u8 - b'0') as usize)),
        _ => None,
    }
}

/// Update plain-value geometry for the active view's content panes (zero widgets retained).
pub fn update_pane_metrics(app: &mut AppState, frame_area: Rect) {
    let area = cap_viewport(frame_area);
    let body = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area)[1];

    let inner_of = |r: Rect| PaneMetrics {
        x: r.x.saturating_add(1),
        y: r.y.saturating_add(1),
        width: r.width.saturating_sub(2),
        height: r.height.saturating_sub(2),
    };

    let (p0, p1) = match &app.screen {
        Screen::Ready { view, .. } => match view.as_ref() {
            ViewData::Page(_) | ViewData::Announcement(_) => {
                (inner_of(body), PaneMetrics::default())
            }
            ViewData::CourseHome { course, body: hb } => {
                let future_start = course.start_at.filter(|s| *s > chrono::Utc::now());
                let notice_h = u16::from(future_start.is_some() && body.height >= 6);
                let hb_area = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Length(3),
                        Constraint::Length(notice_h),
                        Constraint::Length(1),
                        Constraint::Min(0),
                    ])
                    .split(body)[3];
                match hb {
                    HomeBody::Wiki(_) => (inner_of(hb_area), PaneMetrics::default()),
                    HomeBody::Syllabus(_) => {
                        let dir = if hb_area.width >= 80 {
                            Direction::Horizontal
                        } else {
                            Direction::Vertical
                        };
                        let panes = Layout::default()
                            .direction(dir)
                            .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
                            .split(hb_area);
                        (inner_of(panes[0]), inner_of(panes[1]))
                    }
                    _ => (inner_of(hb_area), PaneMetrics::default()),
                }
            }
            ViewData::Assignment(v) => {
                let header_lines = 3 + u16::from(v.detail.locked_for_user);
                let header_h = if body.height > 6 {
                    body.height.min(header_lines.saturating_add(2))
                } else {
                    body.height
                };
                let rest = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Length(header_h), Constraint::Min(0)])
                    .split(body)[1];
                let panes = if rest.width >= 90 {
                    Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
                        .split(rest)
                } else {
                    Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
                        .split(rest)
                };
                (inner_of(panes[0]), inner_of(panes[1]))
            }
            _ => (inner_of(body), PaneMetrics::default()),
        },
        _ => (PaneMetrics::default(), PaneMetrics::default()),
    };
    app.pane_metrics = [p0, p1];
}

/// Translate an opt-in Crossterm mouse event into a reducer action.
pub fn mouse_to_action(mouse: MouseEvent, app: &AppState) -> Option<Action> {
    if app.editor.is_some() {
        return None;
    }
    let col = mouse.column;
    let row = mouse.row;
    let hovered_pane = if app.pane_metrics[1].height > 0 && app.pane_metrics[1].contains(col, row) {
        Pane::Secondary
    } else if app.pane_metrics[0].contains(col, row) {
        Pane::Primary
    } else {
        app.active_tab()?.current.pane
    };

    match mouse.kind {
        MouseEventKind::ScrollUp => Some(Action::ScrollPane {
            pane: hovered_pane,
            delta: -3,
        }),
        MouseEventKind::ScrollDown => Some(Action::ScrollPane {
            pane: hovered_pane,
            delta: 3,
        }),
        MouseEventKind::Down(MouseButton::Left) => {
            let Screen::Ready { view, .. } = &app.screen else {
                return None;
            };
            let tab = app.active_tab()?;
            let metrics = app.pane_metrics[hovered_pane.index()];
            if !metrics.contains(col, row) {
                return None;
            }
            let doc = active_document(view, hovered_pane)?;
            let rel_col = usize::from(col - metrics.x);
            let rel_row = usize::from(row - metrics.y);
            let top = tab.current.scroll[hovered_pane.index()].top;
            let idx = content::hit_test_document_link(
                doc,
                usize::from(metrics.width),
                usize::from(metrics.height),
                top,
                rel_col,
                rel_row,
            )?;
            Some(Action::OpenLink(idx))
        }
        _ => None,
    }
}

/// Render the full application frame using only temporary widgets derived from `app`.
/// Viewport is capped at `160 × 48` cells.
pub fn render(frame: &mut Frame<'_>, app: &AppState) {
    let area = cap_viewport(frame.area());
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    render_tabs(frame, chunks[0], app);
    render_body(frame, chunks[1], app);
    render_status(frame, chunks[2], app);
    render_footer(frame, chunks[3], app);
}

fn render_tabs(frame: &mut Frame<'_>, area: Rect, app: &AppState) {
    let titles: Vec<Line<'_>> = app
        .tabs
        .iter()
        .enumerate()
        .map(|(idx, tab)| {
            Line::from(Span::raw(format!(
                " {}: {} ",
                idx + 1,
                tab.current.route.label()
            )))
        })
        .collect();
    let selected = app.active_tab_index().unwrap_or(0);
    let tabs = Tabs::new(titles)
        .block(Block::default().borders(Borders::ALL).title(format!(
            " Camino TUI ({}/{}) ",
            app.tabs.len(),
            limits::MAX_TABS
        )))
        .select(selected)
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(tabs, area);
}

fn render_body(frame: &mut Frame<'_>, area: Rect, app: &AppState) {
    let Some(tab) = app.active_tab() else {
        let empty = Paragraph::new("No active tab.")
            .block(Block::default().borders(Borders::ALL).title(" View "));
        frame.render_widget(empty, area);
        return;
    };

    match &app.session {
        Session::Connecting => {
            let p = Paragraph::new("Connecting to Canvas and verifying identity…").block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ", tab.current.route.label())),
            );
            frame.render_widget(p, area);
            return;
        }
        Session::Failed(err) => {
            let p = Paragraph::new(vec![
                Line::from(Span::styled(
                    format!("Authentication / startup error ({:?})", err.kind),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(err.message.as_ref().to_owned()),
            ])
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Session Error "),
            );
            frame.render_widget(p, area);
            return;
        }
        Session::Ready(_) => {}
    }

    match &app.screen {
        Screen::Empty => {
            let p = Paragraph::new("Press r to load this view.").block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ", tab.current.route.label())),
            );
            frame.render_widget(p, area);
        }
        Screen::Loading(_) => {
            let p = Paragraph::new(format!("Loading {}…", tab.current.route.label())).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ", tab.current.route.label())),
            );
            frame.render_widget(p, area);
        }
        Screen::Failed { error, .. } => {
            let mut lines = vec![
                Line::from(Span::styled(
                    format!("Error ({:?})", error.kind),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(error.message.as_ref().to_owned()),
                Line::from(""),
                Line::from("Press r to retry."),
            ];
            if error.kind == ApiErrorKind::Limit {
                lines.push(Line::from(
                    "Press s to restart this pager with a smaller page size.",
                ));
            }
            let p = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ", tab.current.route.label())),
            );
            frame.render_widget(p, area);
        }
        Screen::Ready { view, .. } => match view.as_ref() {
            ViewData::Dashboard(v) => dashboard::render(frame, area, v, &tab.current),
            ViewData::Courses(page) => courses::render(frame, area, page, &tab.current),
            ViewData::CourseHome { course, body } => {
                content::render_course_home(frame, area, course, body, &tab.current)
            }
            ViewData::Modules(mv) => content::render_modules(frame, area, mv, &tab.current),
            ViewData::Page(doc) | ViewData::Announcement(doc) => {
                let active_link = (!doc.links.is_empty())
                    .then_some(tab.current.link_idx.min(doc.links.len().saturating_sub(1)));
                content::render_document_with_links(
                    frame,
                    area,
                    doc,
                    tab.current.scroll[0],
                    active_link,
                );
            }
            ViewData::Roster(page) => content::render_roster(frame, area, page, &tab.current),
            ViewData::Assignment(v) => assignment::render(frame, area, v, &tab.current),
            ViewData::Grades(gv) => grades::render(
                frame,
                area,
                gv,
                &tab.current,
                &tab.what_if,
                app.editor.as_ref(),
            ),
            ViewData::Files(fv) => files::render(frame, area, fv, &tab.current, &app.transfer),
        },
    }
}

fn render_status(frame: &mut Frame<'_>, area: Rect, app: &AppState) {
    let text = if let Some(msg) = &app.status {
        msg.as_ref().to_owned()
    } else {
        match &app.session {
            Session::Connecting => "Authenticating…".to_owned(),
            Session::Ready(id) => format!("Signed in as {}", id.name),
            Session::Failed(err) => format!("Session error: {}", err.message),
        }
    };
    let status = Paragraph::new(text).style(Style::default().fg(Color::Yellow));
    frame.render_widget(status, area);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &AppState) {
    let tab = app.active_tab();
    let on_dashboard = matches!(tab.map(|t| &t.current.route), Some(Route::Dashboard));
    let on_courses = matches!(tab.map(|t| &t.current.route), Some(Route::Courses));
    let on_course = tab.and_then(|t| t.current.route.course_id()).is_some();
    let shortcuts = if app.editor.is_some() {
        "Score Editor: type 0-9/. | Backspace | Enter Commit | Esc Cancel"
    } else if on_dashboard {
        "u/e/x/o Lanes | Shift+[/] Past | [/] Page | c Courses | r Reload | Ctrl+T/W Tab | Alt+←/→ Hist | q Quit"
    } else if on_courses {
        "p/f/x Present/Future/Past | [/] Page | Enter Open | t Dash | r Reload | Ctrl+T/W Tab | Alt+←/→ Hist | q Quit"
    } else if matches!(tab.map(|t| &t.current.route), Some(Route::Grades { .. })) {
        "Enter Edit | Del Clear | v Mode | h/m/a/p/g/f Nav | t Dash | c Courses | Alt+←/→ Hist | q Quit"
    } else if matches!(tab.map(|t| &t.current.route), Some(Route::Files { .. })) {
        "Enter Open | d Save | Shift+P Pane | [/] Page | Ctrl+X Cancel | h/m/a/p/g/f Nav | q Quit"
    } else if on_course {
        "h/m/a/p/g/f Nav | ↑/↓ Scroll | n/N Link | o/O Browser | Shift+P Pane | Enter Open | q Quit"
    } else {
        "[/] Page | Enter Open | O Browser | t Dash | c Courses | r Reload | Ctrl+T/W Tab | q Quit"
    };
    let footer = Paragraph::new(shortcuts).style(Style::default().fg(Color::DarkGray));
    frame.render_widget(footer, area);
}
