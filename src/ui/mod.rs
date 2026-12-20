#![allow(dead_code)] // View renderers implemented across Commits 2-6.

pub mod assignment;
pub mod content;
pub mod courses;
pub mod dashboard;
pub mod files;
pub mod grades;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Tabs};

use crate::limits;
use crate::state::navigation::Route;
use crate::state::reduce::Action;
use crate::state::{AppState, Session};
use crate::terminal::cap_viewport;

/// Translate a Crossterm key event into a Commit 1 reducer action.
/// Ignores key release events to avoid duplicate actions on Windows.
pub fn key_to_action(key: KeyEvent) -> Option<Action> {
    if key.kind == KeyEventKind::Release {
        return None;
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    if ctrl {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => Some(Action::Quit),
            KeyCode::Char('t') | KeyCode::Char('T') => Some(Action::NewTab),
            KeyCode::Char('w') | KeyCode::Char('W') => Some(Action::CloseTab),
            _ => None,
        };
    }

    if alt {
        return match key.code {
            KeyCode::Left => Some(Action::Back),
            KeyCode::Right => Some(Action::Forward),
            _ => None,
        };
    }

    match key.code {
        KeyCode::Tab if shift => Some(Action::PrevTab),
        KeyCode::BackTab => Some(Action::PrevTab),
        KeyCode::Tab => Some(Action::NextTab),
        KeyCode::Up => Some(Action::MoveSelection(-1)),
        KeyCode::Down => Some(Action::MoveSelection(1)),
        KeyCode::Char('q') => Some(Action::Quit),
        KeyCode::Char('c') => Some(Action::Navigate(Route::Courses)),
        KeyCode::Char('t') => Some(Action::Navigate(Route::Dashboard)),
        KeyCode::Char('r') => Some(Action::Reload),
        KeyCode::Char(d @ '1'..='9') => Some(Action::SelectTab((d as u8 - b'0') as usize)),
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
    render_footer(frame, chunks[3]);
}

fn render_tabs(frame: &mut Frame<'_>, area: ratatui::layout::Rect, app: &AppState) {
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

fn render_body(frame: &mut Frame<'_>, area: ratatui::layout::Rect, app: &AppState) {
    let Some(tab) = app.active_tab() else {
        let empty = Paragraph::new("No active tab.")
            .block(Block::default().borders(Borders::ALL).title(" View "));
        frame.render_widget(empty, area);
        return;
    };

    let scroll = tab.current.active_scroll();
    let lines = vec![
        Line::from(vec![
            Span::styled("Route: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(tab.current.route.label()),
        ]),
        Line::from(vec![
            Span::styled("Tab ID: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(tab.id.0.to_string()),
        ]),
        Line::from(vec![
            Span::styled(
                "Date anchor: ",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(tab.current.dashboard_day.to_string()),
        ]),
        Line::from(vec![
            Span::styled("Lane: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(tab.current.dashboard_lane.label()),
        ]),
        Line::from(vec![
            Span::styled("History: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(format!(
                "back {}/{} | forward {}/{}",
                tab.back.len(),
                limits::MAX_HISTORY_PER_DIR,
                tab.forward.len(),
                limits::MAX_HISTORY_PER_DIR
            )),
        ]),
        Line::from(vec![
            Span::styled("Scroll: ", Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(format!("selected {} | top {}", scroll.selected, scroll.top)),
        ]),
        Line::from(""),
        Line::from("Local start screen ready."),
        Line::from("Canvas auth, courses, and dashboard loaders wire in Commit 2."),
    ];

    let body = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" {} ", tab.current.route.label())),
    );
    frame.render_widget(body, area);
}

fn render_status(frame: &mut Frame<'_>, area: ratatui::layout::Rect, app: &AppState) {
    let text = if let Some(msg) = &app.status {
        msg.as_ref().to_owned()
    } else {
        match &app.session {
            Session::Connecting => "Offline start screen (no Canvas request yet)".to_owned(),
            Session::Ready(id) => format!("Signed in as {}", id.name),
            Session::Failed(err) => format!("Session error: {}", err.message),
        }
    };
    let status = Paragraph::new(text).style(Style::default().fg(Color::Yellow));
    frame.render_widget(status, area);
}

fn render_footer(frame: &mut Frame<'_>, area: ratatui::layout::Rect) {
    let shortcuts = "Ctrl+T New | Ctrl+W Close | Tab/Shift+Tab Cycle | 1-9 Tab | Alt+Left/Right History | c Courses | t Dashboard | Up/Down Scroll | q Quit";
    let footer = Paragraph::new(shortcuts).style(Style::default().fg(Color::DarkGray));
    frame.render_widget(footer, area);
}
