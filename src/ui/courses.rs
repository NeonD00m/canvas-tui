use chrono::{Local, Utc};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};

use crate::models::common::Page;
use crate::models::course::CourseRow;
use crate::state::navigation::{CourseScope, NavEntry, Pane, Scroll};

/// Render the Courses list view using only temporary widgets for visible rows.
pub fn render(frame: &mut Frame<'_>, area: Rect, page: &Page<CourseRow>, entry: &NavEntry) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let inner = if area.width >= 4 && area.height >= 4 {
        let block = Block::default().borders(Borders::ALL).title(" Courses ");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    } else {
        area
    };

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let show_notice = entry.course_scope != CourseScope::Present && inner.height >= 4;
    let notice_height = u16::from(show_notice);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),             // Present / Future / Past tabs
            Constraint::Length(notice_height), // Scope notice for Future / Past
            Constraint::Min(0),                // Visible rows or empty state
            Constraint::Length(1),             // Pagination footer
        ])
        .split(inner);

    render_scope_tabs(frame, chunks[0], entry.course_scope);

    if show_notice {
        let notice = match entry.course_scope {
            CourseScope::Present => "",
            CourseScope::Future => {
                "Future enrollments: published courses open read-only until start date; unpublished courses cannot be opened."
            }
            CourseScope::Past => {
                "Past enrollments: ended courses (date-restricted courses cannot be opened)."
            }
        };
        frame.render_widget(
            Paragraph::new(notice).style(Style::default().fg(Color::Yellow)),
            chunks[1],
        );
    }

    let scroll = entry.scroll[Pane::Primary.index()];
    if page.rows.is_empty() {
        let empty_msg = match entry.course_scope {
            CourseScope::Present => "No active courses found.",
            CourseScope::Future => "No future enrollments found.",
            CourseScope::Past => "No past enrollments found.",
        };
        frame.render_widget(
            Paragraph::new(empty_msg).style(Style::default().fg(Color::DarkGray)),
            chunks[2],
        );
    } else {
        render_table(frame, chunks[2], &page.rows, entry.course_scope, scroll);
    }

    let page_at = &entry.pages[Pane::Primary.index()];
    let footer = if entry.course_scope == CourseScope::Present {
        pagination_line(
            page_at.ordinal,
            page.rows.len(),
            page.prev.is_some(),
            page.next.is_some(),
        )
    } else {
        let selected_hint = page
            .rows
            .get(scroll.selected)
            .and_then(selected_course_hint);
        let base = format!(
            "{} ({} courses)",
            entry.course_scope.label(),
            page.rows.len()
        );
        match selected_hint {
            Some(hint) => format!("{base} | {hint}"),
            None => base,
        }
    };
    frame.render_widget(
        Paragraph::new(footer).style(Style::default().fg(Color::DarkGray)),
        chunks[3],
    );
}

fn render_scope_tabs(frame: &mut Frame<'_>, area: Rect, active: CourseScope) {
    let items = [
        (CourseScope::Present, "[p] Present"),
        (CourseScope::Future, "[f] Future"),
        (CourseScope::Past, "[x] Past"),
    ];
    let mut spans = Vec::with_capacity(items.len() * 2);
    for (i, (scope, label)) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        let style = if *scope == active {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        spans.push(Span::styled(format!(" {label} "), style));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn selected_course_hint(course: &CourseRow) -> Option<String> {
    if course.unpublished {
        return Some("Not yet published by instructor".to_owned());
    }
    if course.access_restricted_by_date {
        return Some("Access restricted by date".to_owned());
    }
    if let Some(start) = course.start_at
        && start > Utc::now()
    {
        let local = start.with_timezone(&Local);
        return Some(format!(
            "Hasn't started yet — opens {}",
            local.format("%b %-d, %Y at %-I:%M %p %Z")
        ));
    }
    None
}

fn status_badge(
    course: &CourseRow,
    scope: CourseScope,
    now: chrono::DateTime<Utc>,
) -> (&'static str, Style) {
    if course.unpublished {
        ("[UNPUB]", Style::default().fg(Color::DarkGray))
    } else if course.access_restricted_by_date {
        ("[RESTRICTED]", Style::default().fg(Color::DarkGray))
    } else if course.start_at.is_some_and(|s| s > now) {
        (
            "[UPCOMING]",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
    } else if scope == CourseScope::Past || course.end_at.is_some_and(|e| e < now) {
        ("[ENDED]", Style::default().fg(Color::DarkGray))
    } else {
        ("", Style::default())
    }
}

fn render_table(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[CourseRow],
    scope: CourseScope,
    scroll: Scroll,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let now = Utc::now();
    let show_header = area.height >= 2;
    let show_term = area.width >= 96 && scope != CourseScope::Present;
    let show_status = area.width >= 52 && scope != CourseScope::Present;
    let capacity = if show_header {
        area.height.saturating_sub(1) as usize
    } else {
        1
    };
    let (top, end, selected_rel) = visible_window(rows.len(), scroll, capacity);

    let table_rows: Vec<Row<'_>> = rows[top..end]
        .iter()
        .map(|course| {
            let fav = if course.is_favorite == Some(true) {
                "*"
            } else {
                " "
            };
            let code = if course.course_code.is_empty() {
                "-"
            } else {
                &course.course_code
            };
            let name = if course.name.is_empty() {
                "(unnamed course)"
            } else {
                &course.name
            };
            let fav_style = if course.is_favorite == Some(true) {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let name_style = if course.unpublished || course.access_restricted_by_date {
                Style::default().fg(Color::DarkGray)
            } else {
                Style::default()
            };
            let mut cells = vec![
                Cell::from(fav).style(fav_style),
                Cell::from(code).style(name_style),
                Cell::from(name).style(name_style),
            ];
            if show_term {
                cells.push(
                    Cell::from(course.term_name.as_deref().unwrap_or("-"))
                        .style(Style::default().fg(Color::Gray)),
                );
            }
            if show_status {
                let (badge, style) = status_badge(course, scope, now);
                cells.push(Cell::from(badge).style(style));
            }
            Row::new(cells)
        })
        .collect();

    let code_width = if area.width >= 96 {
        20
    } else if area.width >= 48 {
        14
    } else {
        8
    };
    let mut widths = vec![
        Constraint::Length(1),
        Constraint::Length(code_width),
        Constraint::Min(8),
    ];
    if show_term {
        widths.push(Constraint::Length(20));
    }
    if show_status {
        widths.push(Constraint::Length(12));
    }

    let mut table = Table::new(table_rows, widths)
        .column_spacing(2)
        .row_highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::LightCyan)
                .add_modifier(Modifier::BOLD),
        );

    if show_header {
        let mut header_cells = vec![
            Cell::from("*"),
            Cell::from("Code"),
            Cell::from("Course Name"),
        ];
        if show_term {
            header_cells.push(Cell::from("Term"));
        }
        if show_status {
            header_cells.push(Cell::from("Status"));
        }
        let header = Row::new(header_cells).style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
        table = table.header(header);
    }

    let mut state = TableState::default().with_selected(selected_rel);
    frame.render_stateful_widget(table, area, &mut state);
}

fn pagination_line(ordinal: u32, row_count: usize, has_prev: bool, has_next: bool) -> String {
    let page_num = ordinal.saturating_add(1);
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
    use crate::models::common::{Id, PageCursor};
    use chrono::NaiveDate;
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

    fn render_to_buffer(
        width: u16,
        height: u16,
        page: &Page<CourseRow>,
        entry: &NavEntry,
    ) -> Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render(frame, frame.area(), page, entry))
            .expect("draw courses");
        terminal.backend().buffer().clone()
    }

    fn sample_course(id: u64, code: &str, name: &str, is_favorite: Option<bool>) -> CourseRow {
        CourseRow {
            id: Id(id),
            name: name.into(),
            course_code: code.into(),
            is_favorite,
            term_name: None,
            start_at: None,
            end_at: None,
            unpublished: false,
            access_restricted_by_date: false,
        }
    }

    fn cursor(path: &str) -> PageCursor {
        PageCursor::from_validated(path.into()).expect("valid test cursor")
    }

    #[test]
    fn renders_favorite_marker_code_and_name_in_narrow_and_wide_viewports() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let entry = NavEntry::courses(day);
        let page = Page::from_rows(vec![
            sample_course(1, "CSEN 122", "Data Structures", Some(true)),
            sample_course(2, "MATH 53", "Linear Algebra", Some(false)),
            sample_course(3, "HIST 10", "World History", None),
        ]);

        for (w, h) in [(60, 24), (120, 40)] {
            let text = buffer_text(&render_to_buffer(w, h, &page, &entry));
            assert!(text.contains("*"), "missing favorite marker at {}x{}", w, h);
            assert!(text.contains("CSEN 122"));
            assert!(text.contains("Data Structures"));
            assert!(text.contains("MATH 53"));
            assert!(text.contains("Linear Algebra"));
            assert!(text.contains("HIST 10"));
            assert!(text.contains("World History"));

            // Verify only the favorite row gets '*' in the marker column (below tabs + header).
            let buf = render_to_buffer(w, h, &page, &entry);
            assert_eq!(buf[(1, 3)].symbol(), "*");
            assert_eq!(buf[(1, 4)].symbol(), " ");
            assert_eq!(buf[(1, 5)].symbol(), " ");
        }
    }

    #[test]
    fn renders_future_scope_with_upcoming_and_unpublished_badges() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let mut entry = NavEntry::courses(day);
        entry.course_scope = CourseScope::Future;
        let future_start = chrono::Utc::now() + chrono::Duration::days(15);
        let page = Page::from_rows(vec![
            CourseRow {
                id: Id(125607),
                name: "Differential Equations".into(),
                course_code: "AMTH 106".into(),
                is_favorite: Some(false),
                term_name: Some("Winter 2027 Quarter".into()),
                start_at: Some(future_start),
                end_at: None,
                unpublished: false,
                access_restricted_by_date: false,
            },
            CourseRow {
                id: Id(125543),
                name: "Electric Circuits II".into(),
                course_code: "ECEN 100".into(),
                is_favorite: Some(false),
                term_name: Some("Winter 2027 Quarter".into()),
                start_at: Some(future_start),
                end_at: None,
                unpublished: true,
                access_restricted_by_date: false,
            },
        ]);

        let text = buffer_text(&render_to_buffer(120, 24, &page, &entry));
        assert!(text.contains("[UPCOMING]"));
        assert!(text.contains("[UNPUB]"));
        assert!(text.contains("Winter 2027 Quarter"));
        assert!(text.contains("Hasn't started yet"));
    }

    #[test]
    fn empty_state_renders_cleanly() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let entry = NavEntry::courses(day);
        let page = Page::empty();

        let text = buffer_text(&render_to_buffer(60, 24, &page, &entry));
        assert!(text.contains("No active courses found."));
        assert!(text.contains("Page 1 (0 rows) | end"));
    }

    #[test]
    fn pagination_hints_show_prev_first_page_and_next() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let mut entry = NavEntry::courses(day);
        entry.pages[0].ordinal = 1;

        let no_prev = Page {
            rows: vec![sample_course(1, "CSEN 177", "Operating Systems", None)],
            prev: None,
            next: Some(cursor("/api/v1/courses?page=3")),
        };
        let text_no_prev = buffer_text(&render_to_buffer(60, 24, &no_prev, &entry));
        assert!(text_no_prev.contains("Page 2"));
        assert!(text_no_prev.contains("[ first-page"));
        assert!(text_no_prev.contains("] next"));

        let with_prev = Page {
            rows: vec![sample_course(1, "CSEN 177", "Operating Systems", None)],
            prev: Some(cursor("/api/v1/courses?page=1")),
            next: None,
        };
        let text_with_prev = buffer_text(&render_to_buffer(120, 40, &with_prev, &entry));
        assert!(text_with_prev.contains("Page 2"));
        assert!(text_with_prev.contains("[ prev"));
        assert!(!text_with_prev.contains("first-page"));
        assert!(text_with_prev.contains("end"));
    }

    #[test]
    fn renders_only_visible_window_when_scrolled() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let mut entry = NavEntry::courses(day);
        entry.scroll[0] = Scroll {
            selected: 30,
            top: 25,
        };
        let rows: Vec<CourseRow> = (1..=40)
            .map(|i| sample_course(i, &format!("C-{:02}", i), &format!("Course {}", i), None))
            .collect();
        let page = Page::from_rows(rows);

        let text = buffer_text(&render_to_buffer(60, 12, &page, &entry));
        assert!(text.contains("C-31"));
        assert!(text.contains("Course 31"));
        assert!(!text.contains("C-01"));
    }

    #[test]
    fn handles_tiny_viewport_without_panicking() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 20).expect("valid date");
        let entry = NavEntry::courses(day);
        let page = Page::from_rows(vec![sample_course(1, "CS", "Tiny", Some(true))]);

        let _ = render_to_buffer(1, 1, &page, &entry);
        let _ = render_to_buffer(3, 3, &page, &entry);
    }
}
