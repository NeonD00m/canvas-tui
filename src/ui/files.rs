use std::borrow::Cow;

use chrono::{DateTime, Local, Utc};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, List, ListItem, ListState, Paragraph, Row, Table, TableState,
};

use crate::limits;
use crate::models::common::{ApiError, ApiResult, Page};
use crate::models::files::{FileRow, FileView, FolderRow};
use crate::state::navigation::{NavEntry, PageAt, Pane};
use crate::state::{TransferIntent, TransferState};

/// Render the dual-pane course files view (Folders and Files pagers + transfer status).
///
/// Only visible rows within each pane are built into temporary Ratatui widgets;
/// no widgets, lines, or selection states are retained across draws.
pub fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &FileView,
    entry: &NavEntry,
    transfer: &TransferState,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(area);

    render_header(frame, chunks[0], &view.folder, entry.pane);
    render_panes(frame, chunks[1], view, entry);
    render_transfer_status(frame, chunks[2], transfer);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, folder: &FolderRow, active_pane: Pane) {
    let lock = if folder.locked_for_user {
        " [LOCKED]"
    } else {
        ""
    };
    let pane_name = match active_pane {
        Pane::Primary => "Folders",
        Pane::Secondary => "Files",
    };
    let line = Line::from(vec![
        Span::styled(
            format!(" Folder: {}{lock}", single_line(&folder.name)),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            " (#{}) | Active: {pane_name} | Shift+P swap | [ / ] page | d save | Enter open",
            folder.id
        )),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_panes(frame: &mut Frame<'_>, area: Rect, view: &FileView, entry: &NavEntry) {
    let panes = if area.width >= 80 {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
            .split(area)
    } else {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(area)
    };

    let folders_active = entry.pane == Pane::Primary;
    let files_active = entry.pane == Pane::Secondary;

    render_folders_pane(
        frame,
        panes[0],
        &view.folders,
        &entry.pages[Pane::Primary.index()],
        entry.scroll[Pane::Primary.index()],
        folders_active,
    );
    render_files_pane(
        frame,
        panes[1],
        &view.files,
        &entry.pages[Pane::Secondary.index()],
        entry.scroll[Pane::Secondary.index()],
        files_active,
    );
}

fn pane_block<'a>(title: &'a str, footer: String, active: bool) -> Block<'a> {
    let (border_style, title_style, prefix) = if active {
        (
            Style::default().fg(Color::Cyan),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
            "* ",
        )
    } else {
        (
            Style::default().fg(Color::DarkGray),
            Style::default().fg(Color::Gray),
            "  ",
        )
    };

    Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(Span::styled(format!(" {prefix}{title} "), title_style))
        .title_bottom(Line::from(Span::styled(
            format!(" {footer} "),
            Style::default().fg(Color::DarkGray),
        )))
}

fn render_folders_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    folders: &ApiResult<Page<FolderRow>>,
    page_at: &PageAt,
    mut scroll: crate::state::navigation::Scroll,
    active: bool,
) {
    match folders {
        Err(err) => {
            let block = pane_block("Folders", pagination_error_label(page_at), active);
            render_pane_error(frame, area, block, "Folders unavailable", err);
        }
        Ok(page) => {
            let footer = pagination_label(
                page_at,
                page.prev.is_some(),
                page.next.is_some(),
                page.rows.len(),
            );
            let block = pane_block("Folders", footer, active);
            if page.rows.is_empty() {
                frame.render_widget(Paragraph::new("No subfolders.").block(block), area);
                return;
            }

            let visible_rows = area.height.saturating_sub(2) as usize;
            scroll.clamp(page.rows.len(), visible_rows);
            let end = page.rows.len().min(scroll.top.saturating_add(visible_rows));

            let items: Vec<ListItem<'_>> = page.rows[scroll.top..end]
                .iter()
                .map(|folder| {
                    let mut text = format_folder_row(folder, area.width);
                    if text.is_empty() {
                        text.push_str("(unnamed folder)");
                    }
                    let style = if folder.locked_for_user {
                        Style::default().fg(Color::DarkGray)
                    } else {
                        Style::default()
                    };
                    ListItem::new(text).style(style)
                })
                .collect();

            let highlight = if active {
                Style::default()
                    .bg(Color::Cyan)
                    .fg(Color::Black)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().bg(Color::DarkGray).fg(Color::White)
            };

            let list = List::new(items).block(block).highlight_style(highlight);

            let mut state = ListState::default();
            if visible_rows > 0 && scroll.selected >= scroll.top && scroll.selected < end {
                state.select(Some(scroll.selected - scroll.top));
            }
            frame.render_stateful_widget(list, area, &mut state);
        }
    }
}

fn render_files_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    files: &ApiResult<Page<FileRow>>,
    page_at: &PageAt,
    mut scroll: crate::state::navigation::Scroll,
    active: bool,
) {
    match files {
        Err(err) => {
            let block = pane_block("Files", pagination_error_label(page_at), active);
            render_pane_error(frame, area, block, "Files unavailable", err);
        }
        Ok(page) => {
            let footer = pagination_label(
                page_at,
                page.prev.is_some(),
                page.next.is_some(),
                page.rows.len(),
            );
            let block = pane_block("Files", footer, active);
            if page.rows.is_empty() {
                frame.render_widget(
                    Paragraph::new("No files in this folder.").block(block),
                    area,
                );
                return;
            }

            let inner_height = area.height.saturating_sub(2);
            let visible_rows = inner_height.saturating_sub(1) as usize;
            scroll.clamp(page.rows.len(), visible_rows);
            let end = page.rows.len().min(scroll.top.saturating_add(visible_rows));

            let narrow = area.width < 72;
            let header = Row::new(vec![
                Cell::from("Name"),
                Cell::from("Size"),
                Cell::from(if narrow {
                    "Modified"
                } else {
                    "Modified (local)"
                }),
                Cell::from("State"),
            ])
            .style(
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            );

            let rows: Vec<Row<'_>> = page.rows[scroll.top..end]
                .iter()
                .map(|file| {
                    let lock = if file.locked_for_user { "[LOCKED]" } else { "" };
                    let style = if file.locked_for_user {
                        Style::default().fg(Color::DarkGray)
                    } else {
                        Style::default()
                    };
                    Row::new(vec![
                        Cell::from(single_line(&file.display_name).into_owned()),
                        Cell::from(fmt_size(file.size)),
                        Cell::from(fmt_timestamp(file.modified_at, narrow)),
                        Cell::from(lock),
                    ])
                    .style(style)
                })
                .collect();

            let widths = if narrow {
                [
                    Constraint::Min(14),
                    Constraint::Length(9),
                    Constraint::Length(16),
                    Constraint::Length(8),
                ]
            } else {
                [
                    Constraint::Fill(1),
                    Constraint::Length(10),
                    Constraint::Length(22),
                    Constraint::Length(8),
                ]
            };

            let highlight = if active {
                Style::default()
                    .bg(Color::Cyan)
                    .fg(Color::Black)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().bg(Color::DarkGray).fg(Color::White)
            };

            let table = Table::new(rows, widths)
                .header(header)
                .block(block)
                .row_highlight_style(highlight);

            let mut state = TableState::default();
            if visible_rows > 0 && scroll.selected >= scroll.top && scroll.selected < end {
                state.select(Some(scroll.selected - scroll.top));
            }
            frame.render_stateful_widget(table, area, &mut state);
        }
    }
}

fn render_pane_error(
    frame: &mut Frame<'_>,
    area: Rect,
    block: Block<'_>,
    heading: &str,
    err: &ApiError,
) {
    let lines = vec![
        Line::from(Span::styled(
            format!("{heading} ({:?})", err.kind),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )),
        Line::from(single_line(&err.message).into_owned()),
    ];
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_transfer_status(frame: &mut Frame<'_>, area: Rect, transfer: &TransferState) {
    let (text, style) = match transfer {
        TransferState::Idle => (
            "Transfer: Idle".to_owned(),
            Style::default().fg(Color::DarkGray),
        ),
        TransferState::Running { id, intent } => {
            let verb = match intent {
                TransferIntent::Save => "Saving",
                TransferIntent::Open => "Opening",
            };
            (
                format!("Transfer #{id}: {verb}... (cancel available)"),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )
        }
        TransferState::Saved(path) => (
            format!("Transfer: Saved {}", single_line(&path.to_string_lossy())),
            Style::default().fg(Color::Green),
        ),
        TransferState::Failed(err) => (
            format!(
                "Transfer failed ({:?}): {}",
                err.kind,
                single_line(&err.message)
            ),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ),
    };
    frame.render_widget(Paragraph::new(text).style(style), area);
}

fn format_folder_row(folder: &FolderRow, pane_width: u16) -> String {
    let mut parts = Vec::with_capacity(3);
    parts.push(single_line(&folder.name).into_owned());

    let counts = match (folder.folders_count, folder.files_count) {
        (Some(d), Some(f)) => {
            if pane_width >= 44 {
                Some(format!("({d} dirs, {f} files)"))
            } else {
                Some(format!("({d}d/{f}f)"))
            }
        }
        (Some(d), None) => Some(format!("({d} dirs)")),
        (None, Some(f)) => Some(format!("({f} files)")),
        (None, None) => None,
    };
    if let Some(c) = counts {
        parts.push(c);
    }
    if folder.locked_for_user {
        parts.push("[LOCKED]".to_owned());
    }
    parts.join(" ")
}

fn pagination_label(page_at: &PageAt, has_prev: bool, has_next: bool, rows: usize) -> String {
    let page_num = page_at.ordinal.saturating_add(1);
    let prev_part = if has_prev {
        "[ prev"
    } else if page_at.ordinal > 0 {
        "first-page"
    } else {
        "start"
    };
    let next_part = if has_next { "] next" } else { "end" };
    if page_at.page_size != limits::DEFAULT_PAGE_SIZE {
        format!(
            "Page {page_num} ({rows} rows, per_page={}) | {prev_part} | {next_part}",
            page_at.page_size
        )
    } else {
        format!("Page {page_num} ({rows} rows) | {prev_part} | {next_part}")
    }
}

fn pagination_error_label(page_at: &PageAt) -> String {
    format!("Page {} | error", page_at.ordinal.saturating_add(1))
}

fn fmt_size(bytes: Option<u64>) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    match bytes {
        None => "—".to_owned(),
        Some(b) if b < 1024 => format!("{b} B"),
        Some(b) if b < 1024 * 1024 => format!("{:.1} KiB", b as f64 / KIB),
        Some(b) => format!("{:.1} MiB", b as f64 / MIB),
    }
}

fn fmt_timestamp(dt: Option<DateTime<Utc>>, narrow: bool) -> String {
    match dt {
        Some(utc) => {
            let local = utc.with_timezone(&Local);
            if narrow {
                local.format("%Y-%m-%d %z").to_string()
            } else {
                local.format("%Y-%m-%d %H:%M %z").to_string()
            }
        }
        None => "—".to_owned(),
    }
}

fn single_line(input: &str) -> Cow<'_, str> {
    if !input.chars().any(char::is_control) {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch == '\n' || ch == '\r' || ch == '\t' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::common::{ApiErrorKind, Id, PageCursor};
    use crate::state::navigation::Route;
    use chrono::{NaiveDate, TimeZone};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn make_entry(pane: Pane) -> NavEntry {
        let mut entry = NavEntry::new(
            Route::Files {
                course: Id(10),
                folder: Some(Id(1)),
            },
            NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
        );
        entry.pane = pane;
        entry
    }

    fn sample_view() -> FileView {
        let mod_time = Utc.with_ymd_and_hms(2026, 12, 10, 14, 25, 0).unwrap();
        let cursor = PageCursor::from_validated("/api/v1/folders/1/files?page=2".into()).unwrap();
        FileView {
            folder: FolderRow {
                id: Id(1),
                name: "course files".into(),
                parent_folder_id: None,
                folders_count: Some(2),
                files_count: Some(3),
                locked_for_user: false,
            },
            folders: Ok(Page {
                rows: vec![
                    FolderRow {
                        id: Id(2),
                        name: "Lectures".into(),
                        parent_folder_id: Some(Id(1)),
                        folders_count: Some(1),
                        files_count: Some(5),
                        locked_for_user: false,
                    },
                    FolderRow {
                        id: Id(3),
                        name: "Solutions".into(),
                        parent_folder_id: Some(Id(1)),
                        folders_count: None,
                        files_count: Some(4),
                        locked_for_user: true,
                    },
                ],
                prev: None,
                next: Some(cursor.clone()),
            }),
            files: Ok(Page {
                rows: vec![
                    FileRow {
                        id: Id(10),
                        display_name: "tiny.txt".into(),
                        size: Some(512),
                        modified_at: Some(mod_time),
                        content_type: Some("text/plain".into()),
                        locked_for_user: false,
                    },
                    FileRow {
                        id: Id(11),
                        display_name: "notes.pdf".into(),
                        size: Some(2048),
                        modified_at: Some(mod_time),
                        content_type: Some("application/pdf".into()),
                        locked_for_user: false,
                    },
                    FileRow {
                        id: Id(12),
                        display_name: "slides.pptx".into(),
                        size: Some(5 * 1024 * 1024),
                        modified_at: None,
                        content_type: None,
                        locked_for_user: true,
                    },
                ],
                prev: None,
                next: None,
            }),
        }
    }

    #[test]
    fn renders_dual_panes_sizes_pagination_and_active_highlight() {
        let view = sample_view();
        let mut entry = make_entry(Pane::Secondary);
        entry.pages[Pane::Secondary.index()].ordinal = 2; // page 3 with no prev -> first-page hint

        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render(frame, frame.area(), &view, &entry, &TransferState::Idle))
            .unwrap();
        let text = buffer_text(&terminal);

        assert!(text.contains("* Files"));
        assert!(text.contains("  Folders"));
        assert!(text.contains("Lectures"));
        assert!(text.contains("(1 dirs, 5 files)"));
        assert!(text.contains("Solutions"));
        assert!(text.contains("[LOCKED]"));
        assert!(text.contains("512 B"));
        assert!(text.contains("2.0 KiB"));
        assert!(text.contains("5.0 MiB"));
        assert!(text.contains("Page 1 (2 rows) | start | ] next"));
        assert!(text.contains("Page 3 (3 rows) | first-page | end"));
        assert!(text.contains("Transfer: Idle"));
    }

    #[test]
    fn highlights_primary_pane_when_active() {
        let view = sample_view();
        let entry = make_entry(Pane::Primary);
        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render(frame, frame.area(), &view, &entry, &TransferState::Idle))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("* Folders"));
        assert!(text.contains("  Files"));
    }

    #[test]
    fn handles_partial_error_without_hiding_healthy_pane() {
        let mut view = sample_view();
        view.folders = Err(ApiError::new(
            ApiErrorKind::Permission,
            "folder access denied",
        ));
        let entry = make_entry(Pane::Secondary);

        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render(frame, frame.area(), &view, &entry, &TransferState::Idle))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Folders unavailable (Permission)"));
        assert!(text.contains("folder access denied"));
        assert!(text.contains("notes.pdf"));
        assert!(text.contains("slides.pptx"));
    }

    #[test]
    fn renders_all_transfer_states() {
        let view = sample_view();
        let entry = make_entry(Pane::Secondary);
        let states = [
            (
                TransferState::Running {
                    id: 7,
                    intent: TransferIntent::Open,
                },
                "Transfer #7: Opening... (cancel available)",
            ),
            (
                TransferState::Running {
                    id: 8,
                    intent: TransferIntent::Save,
                },
                "Transfer #8: Saving... (cancel available)",
            ),
            (
                TransferState::Saved(PathBuf::from("C:/Downloads/notes.pdf")),
                "Transfer: Saved C:/Downloads/notes.pdf",
            ),
            (
                TransferState::Failed(ApiError::new(ApiErrorKind::LocalIo, "disk full")),
                "Transfer failed (LocalIo): disk full",
            ),
        ];

        for (transfer, expected) in states {
            let backend = TestBackend::new(120, 24);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| render(frame, frame.area(), &view, &entry, &transfer))
                .unwrap();
            let text = buffer_text(&terminal);
            assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
        }
    }

    #[test]
    fn renders_cleanly_at_narrow_and_capped_sizes() {
        let view = sample_view();
        let entry = make_entry(Pane::Primary);
        for (w, h) in [(60, 24), (160, 48)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| render(frame, frame.area(), &view, &entry, &TransferState::Idle))
                .unwrap();
            let text = buffer_text(&terminal);
            assert!(text.contains("Lectures"));
            assert!(text.contains("notes.pdf"));
        }
    }
}
