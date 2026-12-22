use chrono::{DateTime, Duration, Local, NaiveDate, Utc};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, List, ListItem, ListState, Paragraph, Row, Table, TableState, Tabs,
};

use crate::limits;
use crate::models::dashboard::{DashboardView, TimelineKind, TimelineRow};
use crate::state::navigation::{DashboardLane, NavEntry, Pane, Scroll};

const ALL_LANES: [DashboardLane; 4] = [
    DashboardLane::Upcoming,
    DashboardLane::Recent,
    DashboardLane::Past,
    DashboardLane::Todo,
];

const WIDE_THRESHOLD_COLS: u16 = 96;

/// Render the Dashboard view using only temporary widgets for visible rows.
pub fn render(frame: &mut Frame<'_>, area: Rect, view: &DashboardView, entry: &NavEntry) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let inner = if area.width >= 4 && area.height >= 5 {
        let block = Block::default().borders(Borders::ALL).title(" Dashboard ");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    } else {
        area
    };

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Lane tabs
            Constraint::Length(1), // Window / slice notice
            Constraint::Min(0),    // Visible rows or empty state
            Constraint::Length(1), // Pagination footer
        ])
        .split(inner);

    render_lane_tabs(frame, chunks[0], view.lane);
    render_lane_notice(frame, chunks[1], view, entry);

    let scroll = entry.scroll[Pane::Primary.index()];
    if view.page.rows.is_empty() {
        render_empty(frame, chunks[2], view.lane);
    } else if chunks[2].width >= WIDE_THRESHOLD_COLS {
        render_rows_table(frame, chunks[2], &view.page.rows, scroll);
    } else {
        render_rows_compact(frame, chunks[2], &view.page.rows, scroll);
    }

    let page_at = &entry.pages[Pane::Primary.index()];
    let is_todo_slice = view.is_todo_slice || view.lane == DashboardLane::Todo;
    let footer = pagination_line(
        page_at.ordinal,
        view.page.rows.len(),
        view.page.prev.is_some(),
        view.page.next.is_some(),
        is_todo_slice,
    );
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
        chunks[3],
    );
}

fn render_lane_tabs(frame: &mut Frame<'_>, area: Rect, active: DashboardLane) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let selected = ALL_LANES
        .iter()
        .position(|lane| *lane == active)
        .unwrap_or(0);
    let titles: Vec<Line<'_>> = ALL_LANES
        .iter()
        .map(|lane| Line::from(Span::raw(format!(" {} ", lane.label()))))
        .collect();
    let tabs = Tabs::new(titles)
        .select(selected)
        .divider(Span::styled("|", Style::default().fg(Color::DarkGray)))
        .style(Style::default().fg(Color::Gray))
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(tabs, area);
}

fn render_lane_notice(frame: &mut Frame<'_>, area: Rect, view: &DashboardView, entry: &NavEntry) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let is_todo_slice = view.is_todo_slice || view.lane == DashboardLane::Todo;
    let (text, style) = if is_todo_slice {
        (
            "Canvas-provided To Do slice (limited feed)".to_owned(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        match view.lane {
            DashboardLane::Upcoming => {
                let end = entry
                    .dashboard_day
                    .checked_add_signed(Duration::days(limits::DASHBOARD_UPCOMING_DAYS))
                    .unwrap_or(NaiveDate::MAX);
                (
                    format!(
                        "Upcoming: {} to {} (today to +{}d)",
                        entry.dashboard_day,
                        end,
                        limits::DASHBOARD_UPCOMING_DAYS
                    ),
                    Style::default().fg(Color::Gray),
                )
            }
            DashboardLane::Recent => {
                let start = entry
                    .dashboard_day
                    .checked_sub_signed(Duration::days(limits::DASHBOARD_RECENT_DAYS))
                    .unwrap_or(NaiveDate::MIN);
                let end = entry
                    .dashboard_day
                    .checked_sub_signed(Duration::days(1))
                    .unwrap_or(NaiveDate::MIN);
                (
                    format!(
                        "Recent: {} to {} (-{}d to yesterday)",
                        start,
                        end,
                        limits::DASHBOARD_RECENT_DAYS
                    ),
                    Style::default().fg(Color::Gray),
                )
            }
            DashboardLane::Past => {
                let (start, end) = past_window_bounds(entry.dashboard_day, entry.past_window);
                let msg = if area.width >= 76 {
                    format!("Past 30-day window: {} to {} (Shift+[/] step)", start, end)
                } else {
                    format!("Past: {} to {} (Shift+[/])", start, end)
                };
                (msg, Style::default().fg(Color::Cyan))
            }
            DashboardLane::Todo => (
                "Canvas-provided To Do slice (limited feed)".to_owned(),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
        }
    };

    frame.render_widget(Paragraph::new(text).style(style), area);
}

fn render_empty(frame: &mut Frame<'_>, area: Rect, lane: DashboardLane) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let message = match lane {
        DashboardLane::Upcoming => "No upcoming items in this range.",
        DashboardLane::Recent => "No recent items in this range.",
        DashboardLane::Past => "No items in this past window.",
        DashboardLane::Todo => "No To Do items in this Canvas slice.",
    };
    frame.render_widget(
        Paragraph::new(message).style(Style::default().fg(Color::DarkGray)),
        area,
    );
}

fn render_rows_table(frame: &mut Frame<'_>, area: Rect, rows: &[TimelineRow], scroll: Scroll) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let capacity = area.height.saturating_sub(1) as usize;
    let (top, end, selected_rel) = visible_window(rows.len(), scroll, capacity);

    let header = Row::new([
        Cell::from("Context"),
        Cell::from("Kind"),
        Cell::from("Title"),
        Cell::from("Date (Local)"),
        Cell::from("Status"),
    ])
    .style(
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    );

    let table_rows: Vec<Row<'_>> = rows[top..end]
        .iter()
        .map(|row| {
            let context = context_label(row);
            let title = if row.title.is_empty() {
                "(untitled)"
            } else {
                &row.title
            };
            let when = format_local_timestamp(row.due_at);
            let status = if row.status.is_empty() {
                "-"
            } else {
                &row.status
            };
            Row::new([
                Cell::from(context),
                Cell::from(kind_label(row.kind)),
                Cell::from(title),
                Cell::from(when),
                Cell::from(status),
            ])
        })
        .collect();

    let widths = [
        Constraint::Length(18),
        Constraint::Length(12),
        Constraint::Min(16),
        Constraint::Length(25),
        Constraint::Length(16),
    ];

    let table = Table::new(table_rows, widths)
        .header(header)
        .column_spacing(1)
        .row_highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
        );

    let mut state = TableState::default().with_selected(selected_rel);
    frame.render_stateful_widget(table, area, &mut state);
}

fn render_rows_compact(frame: &mut Frame<'_>, area: Rect, rows: &[TimelineRow], scroll: Scroll) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let two_line = area.height >= 2;
    let capacity = if two_line {
        (area.height as usize) / 2
    } else {
        1
    };
    let (top, end, selected_rel) = visible_window(rows.len(), scroll, capacity);

    let items: Vec<ListItem<'_>> = rows[top..end]
        .iter()
        .map(|row| {
            let kind = kind_tag(row.kind);
            let context = context_label(row);
            let title = if row.title.is_empty() {
                "(untitled)"
            } else {
                &row.title
            };
            let when = format_local_timestamp(row.due_at);
            if two_line {
                let mut meta = vec![Span::styled(when, Style::default().fg(Color::DarkGray))];
                if !row.status.is_empty() {
                    meta.push(Span::styled(" | ", Style::default().fg(Color::DarkGray)));
                    meta.push(Span::styled(
                        row.status.as_ref(),
                        Style::default().fg(Color::Gray),
                    ));
                }
                ListItem::new(vec![
                    Line::from(vec![
                        Span::styled(format!("{} ", kind), Style::default().fg(Color::Cyan)),
                        Span::styled(format!("{} - ", context), Style::default().fg(Color::Gray)),
                        Span::raw(title),
                    ]),
                    Line::from(meta),
                ])
            } else {
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{} ", kind), Style::default().fg(Color::Cyan)),
                    Span::styled(format!("{} - ", context), Style::default().fg(Color::Gray)),
                    Span::raw(title),
                ]))
            }
        })
        .collect();

    let list = List::new(items).highlight_style(
        Style::default()
            .fg(Color::Black)
            .bg(Color::LightCyan)
            .add_modifier(Modifier::BOLD),
    );

    let mut state = ListState::default().with_selected(selected_rel);
    frame.render_stateful_widget(list, area, &mut state);
}

fn past_window_bounds(anchor: NaiveDate, past_window: u16) -> (NaiveDate, NaiveDate) {
    let span = limits::DASHBOARD_PAST_WINDOW_DAYS;
    let end_offset = limits::DASHBOARD_RECENT_DAYS + 1 + i64::from(past_window) * span;
    let start_offset = end_offset + span - 1;
    let start = anchor
        .checked_sub_signed(Duration::days(start_offset))
        .unwrap_or(NaiveDate::MIN);
    let end = anchor
        .checked_sub_signed(Duration::days(end_offset))
        .unwrap_or(NaiveDate::MIN);
    (start, end)
}

fn context_label(row: &TimelineRow) -> String {
    if !row.context_label.is_empty() {
        row.context_label.as_ref().to_owned()
    } else if let Some(id) = row.course {
        format!("Course {}", id)
    } else {
        "General".to_owned()
    }
}

fn kind_label(kind: TimelineKind) -> &'static str {
    match kind {
        TimelineKind::Assignment => "Assignment",
        TimelineKind::Announcement => "Announcement",
        TimelineKind::Discussion => "Discussion",
        TimelineKind::Quiz => "Quiz",
        TimelineKind::Other => "Other",
    }
}

fn kind_tag(kind: TimelineKind) -> &'static str {
    match kind {
        TimelineKind::Assignment => "[Asgn]",
        TimelineKind::Announcement => "[Ann]",
        TimelineKind::Discussion => "[Disc]",
        TimelineKind::Quiz => "[Quiz]",
        TimelineKind::Other => "[Item]",
    }
}

fn format_local_timestamp(dt: Option<DateTime<Utc>>) -> String {
    match dt {
        Some(utc) => utc
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M %:z")
            .to_string(),
        None => "No date".to_owned(),
    }
}

fn pagination_line(
    ordinal: u32,
    row_count: usize,
    has_prev: bool,
    has_next: bool,
    is_todo_slice: bool,
) -> String {
    let page_num = ordinal.saturating_add(1);
    if is_todo_slice {
        return format!("Page {} ({} rows) | Canvas slice", page_num, row_count);
    }

    let mut parts = vec![format!("Page {} ({} rows)", page_num, row_count)];
    if has_prev {
        parts.push("[ prev".to_owned());
    } else if ordinal > 0 {
        parts.push("[ first-page".to_owned());
    }
    if has_next {
        parts.push("] next".to_owned());
    } else {
        parts.push("end".to_owned());
    }
    parts.join(" | ")
}

fn visible_window(len: usize, scroll: Scroll, capacity: usize) -> (usize, usize, Option<usize>) {
    if len == 0 || capacity == 0 {
        return (0, 0, None);
    }
    let selected = scroll.selected.min(len - 1);
    let max_top = len.saturating_sub(capacity);
    let mut top = scroll.top.min(max_top);
    if selected < top {
        top = selected;
    } else if selected >= top + capacity {
        top = selected + 1 - capacity;
    }
    let end = (top + capacity).min(len);
    (top, end, Some(selected - top))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::common::{Id, Page, PageCursor};
    use crate::models::dashboard::TimelineTarget;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    fn buffer_text(buf: &Buffer) -> String {
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn render_to_buffer(width: u16, height: u16, view: &DashboardView, entry: &NavEntry) -> Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render(frame, frame.area(), view, entry))
            .expect("draw dashboard");
        terminal.backend().buffer().clone()
    }

    fn sample_row(
        idx: u64,
        title: &str,
        due_at: Option<DateTime<Utc>>,
        status: &str,
    ) -> TimelineRow {
        TimelineRow {
            course: Some(Id(10)),
            context_label: "CSEN 122".into(),
            kind: TimelineKind::Assignment,
            target: TimelineTarget::Assignment {
                course: Id(10),
                assignment: Id(idx),
            },
            title: title.into(),
            due_at,
            #[cfg(feature = "mcp")]
            date_is_fallback: false,
            status: status.into(),
        }
    }

    fn cursor(path: &str) -> PageCursor {
        PageCursor::from_validated(path.into()).expect("valid test cursor")
    }

    #[test]
    fn highlights_active_lane_tab() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let mut entry = NavEntry::dashboard(day);
        entry.dashboard_lane = DashboardLane::Recent;
        let view = DashboardView {
            lane: DashboardLane::Recent,
            is_todo_slice: false,
            page: Page::empty(),
        };

        let buf = render_to_buffer(120, 40, &view, &entry);
        let text = buffer_text(&buf);
        assert!(text.contains("Upcoming"));
        assert!(text.contains("Recent"));
        assert!(text.contains("Past"));
        assert!(text.contains("To Do"));

        // Find highlighted cell on the lane tab row (y == 1 inside outer border).
        let mut highlighted = String::new();
        for x in 1..119 {
            let cell = &buf[(x, 1)];
            if cell.bg == Color::Cyan && cell.fg == Color::Black {
                highlighted.push_str(cell.symbol());
            }
        }
        assert_eq!(highlighted.trim(), "Recent");
    }

    #[test]
    fn past_lane_displays_non_overlapping_30_day_window() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let mut entry = NavEntry::dashboard(day);
        entry.dashboard_lane = DashboardLane::Past;
        entry.past_window = 0;

        let view = DashboardView {
            lane: DashboardLane::Past,
            is_todo_slice: false,
            page: Page::empty(),
        };

        let buf0 = render_to_buffer(120, 40, &view, &entry);
        let text0 = buffer_text(&buf0);
        assert!(text0.contains("2026-11-13"));
        assert!(text0.contains("2026-12-12"));
        assert!(text0.contains("Shift+[/]"));

        entry.past_window = 1;
        let buf1 = render_to_buffer(60, 24, &view, &entry);
        let text1 = buffer_text(&buf1);
        assert!(text1.contains("2026-10-14"));
        assert!(text1.contains("2026-11-12"));
        assert!(text1.contains("Shift+[/]"));
    }

    #[test]
    fn todo_lane_displays_canvas_slice_notice() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let mut entry = NavEntry::dashboard(day);
        entry.dashboard_lane = DashboardLane::Todo;
        let view = DashboardView {
            lane: DashboardLane::Todo,
            is_todo_slice: true,
            page: Page::from_rows(vec![sample_row(1, "Read Ch 5", None, "Not submitted")]),
        };

        for (w, h) in [(60, 24), (120, 40)] {
            let buf = render_to_buffer(w, h, &view, &entry);
            let text = buffer_text(&buf);
            assert!(
                text.contains("Canvas-provided To Do slice"),
                "missing slice notice at {}x{}: {}",
                w,
                h,
                text
            );
            assert!(text.contains("No date"));
            assert!(text.contains("Read Ch 5"));
        }
    }

    #[test]
    fn empty_state_and_pagination_hints() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let mut entry = NavEntry::dashboard(day);
        entry.pages[0].ordinal = 1;
        let view = DashboardView {
            lane: DashboardLane::Upcoming,
            is_todo_slice: false,
            page: Page {
                rows: Vec::new(),
                prev: None,
                next: Some(cursor("/api/v1/planner/items?page=3")),
            },
        };

        let buf = render_to_buffer(60, 24, &view, &entry);
        let text = buffer_text(&buf);
        assert!(text.contains("No upcoming items"));
        assert!(text.contains("Page 2"));
        assert!(text.contains("first-page"));
        assert!(text.contains("next"));

        let view_with_prev = DashboardView {
            lane: DashboardLane::Upcoming,
            is_todo_slice: false,
            page: Page {
                rows: Vec::new(),
                prev: Some(cursor("/api/v1/planner/items?page=1")),
                next: None,
            },
        };
        let buf_prev = render_to_buffer(120, 40, &view_with_prev, &entry);
        let text_prev = buffer_text(&buf_prev);
        assert!(text_prev.contains("prev"));
        assert!(!text_prev.contains("first-page"));
        assert!(text_prev.contains("end"));
    }

    #[test]
    fn renders_rows_with_local_offset_in_narrow_and_wide_viewports() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let mut entry = NavEntry::dashboard(day);
        let due = DateTime::parse_from_rfc3339("2026-12-21T20:30:00Z")
            .expect("valid rfc3339")
            .with_timezone(&Utc);
        let expected_ts = format_local_timestamp(Some(due));
        let rows: Vec<TimelineRow> = (1..=40)
            .map(|i| sample_row(i, &format!("Item {}", i), Some(due), "Missing"))
            .collect();
        entry.scroll[0] = Scroll {
            selected: 15,
            top: 12,
        };
        let view = DashboardView {
            lane: DashboardLane::Upcoming,
            is_todo_slice: false,
            page: Page::from_rows(rows),
        };

        let wide = buffer_text(&render_to_buffer(120, 40, &view, &entry));
        assert!(wide.contains("CSEN 122"));
        assert!(wide.contains("Assignment"));
        assert!(wide.contains("Item 16"));
        assert!(wide.contains(&expected_ts));
        assert!(wide.contains("Missing"));
        assert!(!wide.contains("Item 1\n"));

        let narrow = buffer_text(&render_to_buffer(60, 24, &view, &entry));
        assert!(narrow.contains("CSEN 122"));
        assert!(narrow.contains("[Asgn]"));
        assert!(narrow.contains("Item 16"));
        assert!(narrow.contains(&expected_ts));
        assert!(narrow.contains("Missing"));
    }

    #[test]
    fn handles_tiny_viewport_without_panicking() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let entry = NavEntry::dashboard(day);
        let view = DashboardView {
            lane: DashboardLane::Upcoming,
            is_todo_slice: false,
            page: Page::from_rows(vec![sample_row(1, "Tiny", None, "Open")]),
        };

        let _ = render_to_buffer(1, 1, &view, &entry);
        let _ = render_to_buffer(3, 3, &view, &entry);
    }
}
