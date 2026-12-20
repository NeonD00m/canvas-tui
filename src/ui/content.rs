use std::collections::HashSet;

use chrono::{DateTime, Local, Utc};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::limits;
use crate::models::assignment::AssignmentRow;
use crate::models::common::{ApiError, ApiErrorKind, Page};
use crate::models::content::{
    ModuleCompletion, ModuleItemKind, ModuleItemRow, ModuleRow, ModuleState, ModuleView, RosterRow,
    SyllabusView,
};
use crate::models::course::{Course, FeedKind, FeedRow};
use crate::models::document::{TextDocument, TextLine, TextStyle};
use crate::state::HomeBody;
use crate::state::navigation::{HomeKind, NavEntry, PageAt, Pane, Scroll};

/// Render a prepared `TextDocument` reflowed to the viewport width.
///
/// Only visible lines within `area` are constructed as Ratatui `Line` values.
pub fn render_document(frame: &mut Frame<'_>, area: Rect, doc: &TextDocument, scroll: Scroll) {
    render_document_with_links(frame, area, doc, scroll, None);
}

/// Render a prepared `TextDocument` with optional highlighted active link index
/// and a compact bottom link bar when `doc.links` is non-empty.
pub fn render_document_with_links(
    frame: &mut Frame<'_>,
    area: Rect,
    doc: &TextDocument,
    scroll: Scroll,
    active_link: Option<usize>,
) {
    let base_title = if doc.title.is_empty() {
        "Document"
    } else {
        doc.title.as_ref()
    };
    let trunc = if doc.truncated { " [truncated]" } else { "" };
    render_document_titled(
        frame,
        area,
        doc,
        scroll,
        active_link,
        base_title,
        trunc,
        Style::default(),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_document_titled(
    frame: &mut Frame<'_>,
    area: Rect,
    doc: &TextDocument,
    scroll: Scroll,
    active_link: Option<usize>,
    base_title: &str,
    suffix: &str,
    border_style: Style,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let has_link_bar = !doc.links.is_empty() && inner_h >= 2;
    let text_h = if has_link_bar {
        inner_h.saturating_sub(1)
    } else {
        inner_h
    };

    let reflowed = doc.reflow(inner_w);
    let total = reflowed.len();
    let max_top = total.saturating_sub(text_h);
    let top = scroll.top.min(max_top);
    let end = (top + text_h).min(total);

    let title = if total > text_h && text_h > 0 {
        format!(" {base_title}{suffix} [{}-{} / {total}] ", top + 1, end)
    } else {
        format!(" {base_title}{suffix} ")
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(border_style);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let (text_area, link_area) = if has_link_bar {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(inner);
        (split[0], Some(split[1]))
    } else {
        (inner, None)
    };

    if reflowed.is_empty() {
        let empty = Paragraph::new("No content.").style(Style::default().fg(Color::DarkGray));
        frame.render_widget(empty, text_area);
    } else {
        let visible: Vec<Line<'_>> = reflowed[top..end]
            .iter()
            .map(|line| text_line_to_ratatui_with_link(line, active_link))
            .collect();
        frame.render_widget(Paragraph::new(visible), text_area);
    }

    if let Some(bar_area) = link_area
        && let Some(idx) = active_link.or(Some(0))
        && let Some(link) = doc.links.get(idx)
    {
        let hint = if link.target.is_canvas_file() {
            "Enter Open | d Save | o Browser | n/N Link"
        } else {
            "Enter/o Open | n/N Link"
        };
        let text = format!(
            "Link [{}/{}]: {} ({}) — {hint}",
            idx + 1,
            doc.links.len(),
            link.label,
            link.target.kind_label()
        );
        frame.render_widget(
            Paragraph::new(text).style(Style::default().fg(Color::Black).bg(Color::Cyan)),
            bar_area,
        );
    }
}

/// Compute which link index sits at `(rel_col, rel_row)` inside a rendered document pane.
pub(crate) fn hit_test_document_link(
    doc: &TextDocument,
    width: usize,
    height: usize,
    top: usize,
    rel_col: usize,
    rel_row: usize,
) -> Option<usize> {
    if doc.links.is_empty() || width == 0 || height == 0 {
        return None;
    }
    let has_link_bar = height >= 2;
    let text_h = if has_link_bar { height - 1 } else { height };
    if rel_row >= text_h {
        return None;
    }
    let reflowed = doc.reflow(width);
    let max_top = reflowed.len().saturating_sub(text_h);
    let clamped_top = top.min(max_top);
    let line = reflowed.get(clamped_top.saturating_add(rel_row))?;
    let mut col = 0usize;
    for span in &line.spans {
        let w = span.text.chars().count();
        if rel_col >= col && rel_col < col + w {
            return span.link_index.map(usize::from);
        }
        col += w;
    }
    None
}

/// Render a course landing page with persistent course header, navigation
/// shortcut bar, and the active `HomeBody` variant.
pub fn render_course_home(
    frame: &mut Frame<'_>,
    area: Rect,
    course: &Course,
    body: &HomeBody,
    entry: &NavEntry,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let future_start = course.start_at.filter(|s| *s > chrono::Utc::now());
    let notice_height = u16::from(future_start.is_some() && area.height >= 6);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(notice_height),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(area);

    render_course_header(frame, chunks[0], course, body, entry);
    if let Some(start) = future_start
        && notice_height > 0
    {
        let local = start.with_timezone(&chrono::Local);
        let msg = format!(
            "Note: This course hasn't started yet. You will not be able to participate until {}.",
            local.format("%b %-d, %Y at %-I:%M %p %Z")
        );
        frame.render_widget(
            Paragraph::new(msg).style(Style::default().fg(Color::Yellow)),
            chunks[1],
        );
    }
    render_course_nav_bar(frame, chunks[2], body, entry);

    let body_area = chunks[3];
    if body_area.height == 0 {
        return;
    }

    match body {
        HomeBody::Feed(page) => render_feed(frame, body_area, page, entry),
        HomeBody::Wiki(doc) => render_document_with_links(
            frame,
            body_area,
            doc,
            entry.scroll[0],
            (!doc.links.is_empty())
                .then_some(entry.link_idx.min(doc.links.len().saturating_sub(1))),
        ),
        HomeBody::Modules(view) => render_modules(frame, body_area, view, entry),
        HomeBody::Syllabus(view) => render_syllabus(frame, body_area, view, entry),
        HomeBody::Assignments(page) => render_assignments_list(frame, body_area, page, entry),
        HomeBody::Unavailable(msg) => render_unavailable(frame, body_area, msg),
    }
}

fn render_course_header(
    frame: &mut Frame<'_>,
    area: Rect,
    course: &Course,
    body: &HomeBody,
    entry: &NavEntry,
) {
    let mode_label = match body {
        HomeBody::Feed(_) => "Feed",
        HomeBody::Wiki(_) => "Wiki",
        HomeBody::Modules(_) => "Modules",
        HomeBody::Syllabus(_) => "Syllabus",
        HomeBody::Assignments(_) => "Assignments",
        HomeBody::Unavailable(_) => "Unavailable",
    };
    let mode_suffix = if entry.home_override.is_some() {
        format!("{mode_label} (override)")
    } else {
        mode_label.to_owned()
    };

    let heading = if course.course_code.is_empty() {
        course.name.as_ref().to_owned()
    } else {
        format!("{} - {}", course.course_code, course.name)
    };
    let line = Line::from(vec![
        Span::styled(
            heading,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!("[Home: {mode_suffix}]"),
            Style::default().fg(Color::DarkGray),
        ),
    ]);

    let header =
        Paragraph::new(line).block(Block::default().borders(Borders::ALL).title(" Course "));
    frame.render_widget(header, area);
}

fn render_course_nav_bar(frame: &mut Frame<'_>, area: Rect, body: &HomeBody, entry: &NavEntry) {
    let active_assignments = matches!(body, HomeBody::Assignments(_))
        && entry.home_override == Some(HomeKind::Assignments);
    let active_modules =
        matches!(body, HomeBody::Modules(_)) && entry.home_override == Some(HomeKind::Modules);
    let active_home = !active_assignments && !active_modules;

    let item = |key: &'static str, label: &'static str, active: bool| -> Vec<Span<'static>> {
        let key_style = if active {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        };
        let label_style = if active {
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        vec![
            Span::styled(key, key_style),
            Span::styled(label, label_style),
            Span::raw("  "),
        ]
    };

    let mut spans = Vec::new();
    spans.push(Span::raw(" "));
    spans.extend(item("h", " Home", active_home));
    spans.extend(item("m", " Modules", active_modules));
    spans.extend(item("a", " Assignments", active_assignments));
    spans.extend(item("p", " People", false));
    spans.extend(item("g", " Grades", false));
    spans.extend(item("f", " Files", false));

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_feed(frame: &mut Frame<'_>, area: Rect, page: &Page<FeedRow>, entry: &NavEntry) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Activity Feed ")
        .border_style(Style::default().fg(Color::Cyan));
    let footer = pagination_footer(page, &entry.pages[0]);

    render_paged_list(
        frame,
        area,
        block,
        &page.rows,
        entry.scroll[0],
        &footer,
        "No activity items.",
        |row, selected| {
            let kind_tag = match row.kind {
                FeedKind::Announcement => "[Annc]",
                FeedKind::Discussion => "[Disc]",
                FeedKind::Assignment => "[Asgn]",
                FeedKind::Submission => "[Subm]",
                FeedKind::Other => "[Item]",
            };
            let ts = row
                .created_at
                .map(format_local_timestamp)
                .unwrap_or_default();
            let base = selected_style(selected);
            let mut spans = vec![
                Span::styled(format!("{kind_tag} "), Style::default().fg(Color::Cyan)),
                Span::styled(row.title.as_ref(), base),
            ];
            if !ts.is_empty() {
                spans.push(Span::styled(
                    format!("  ({ts})"),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            Line::from(spans)
        },
    );
}

fn render_syllabus(frame: &mut Frame<'_>, area: Rect, view: &SyllabusView, entry: &NavEntry) {
    let direction = if area.width >= 80 {
        Direction::Horizontal
    } else {
        Direction::Vertical
    };
    let panes = Layout::default()
        .direction(direction)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(area);

    let base_title = if view.document.title.is_empty() {
        "Syllabus".to_owned()
    } else {
        format!("Syllabus: {}", view.document.title)
    };
    let suffix = if view.document.truncated {
        " [truncated]"
    } else {
        ""
    };
    let active_link = (!view.document.links.is_empty()).then_some(
        entry
            .link_idx
            .min(view.document.links.len().saturating_sub(1)),
    );
    render_document_titled(
        frame,
        panes[0],
        &view.document,
        entry.scroll[Pane::Primary.index()],
        active_link,
        &base_title,
        suffix,
        pane_border_style(entry.pane == Pane::Primary),
    );

    let sched_block = Block::default()
        .borders(Borders::ALL)
        .title(" Schedule ")
        .border_style(pane_border_style(entry.pane == Pane::Secondary));
    match &view.schedule {
        Ok(page) => {
            let footer = pagination_footer(page, &entry.pages[Pane::Secondary.index()]);
            render_paged_list(
                frame,
                panes[1],
                sched_block,
                &page.rows,
                entry.scroll[Pane::Secondary.index()],
                &footer,
                "No scheduled assignments.",
                |row, selected| format_assignment_row_line(row, selected, false),
            );
        }
        Err(err) => {
            render_scoped_error(frame, panes[1], sched_block, "Schedule unavailable", err);
        }
    }
}

fn render_assignments_list(
    frame: &mut Frame<'_>,
    area: Rect,
    page: &Page<AssignmentRow>,
    entry: &NavEntry,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Assignments ")
        .border_style(Style::default().fg(Color::Cyan));
    let footer = pagination_footer(page, &entry.pages[0]);

    render_paged_list(
        frame,
        area,
        block,
        &page.rows,
        entry.scroll[0],
        &footer,
        "No assignments.",
        |row, selected| format_assignment_row_line(row, selected, true),
    );
}

fn format_assignment_row_line<'a>(
    row: &'a AssignmentRow,
    selected: bool,
    include_close: bool,
) -> Line<'a> {
    let due = row
        .due_at
        .map(format_local_timestamp)
        .unwrap_or_else(|| "No due date".to_owned());
    let pts = row
        .points_possible
        .map(|p| format!("{} pts", format_points(p)))
        .unwrap_or_else(|| "No pts".to_owned());

    let mut spans = vec![
        Span::styled(row.name.as_ref(), selected_style(selected)),
        Span::raw("  "),
        Span::styled(format!("[{pts}]"), Style::default().fg(Color::Yellow)),
        Span::raw("  "),
        Span::styled(format!("Due: {due}"), Style::default().fg(Color::Gray)),
    ];

    if include_close {
        let closes = row
            .lock_at
            .map(format_local_timestamp)
            .unwrap_or_else(|| "No close date".to_owned());
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            format!("Closes: {closes}"),
            Style::default().fg(Color::DarkGray),
        ));
    }

    if let Some(sub) = &row.submission {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            format!("({})", sub.workflow_state),
            Style::default().fg(Color::Cyan),
        ));
    }

    Line::from(spans)
}

fn render_unavailable(frame: &mut Frame<'_>, area: Rect, message: &str) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" Home Unavailable ")
        .border_style(Style::default().fg(Color::Yellow));
    let lines = vec![
        Line::from(Span::styled(message, Style::default().fg(Color::Yellow))),
        Line::from(""),
        Line::from(Span::styled(
            "Use the course shortcuts above (m, a, p, g, f) to browse this course.",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

/// Render the Modules view with an independent modules list (`Pane::Primary`)
/// and optional expanded module items (`Pane::Secondary`).
///
/// Module state (`ModuleRow.state`) is shown independently of item completion.
/// Scoped errors in `view.items` do not hide the modules list.
pub fn render_modules(frame: &mut Frame<'_>, area: Rect, view: &ModuleView, entry: &NavEntry) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let show_items = view.expanded_module.is_some() || view.items.is_some();
    let (modules_area, items_area) = if show_items {
        let direction = if area.width >= 76 {
            Direction::Horizontal
        } else {
            Direction::Vertical
        };
        let panes = Layout::default()
            .direction(direction)
            .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(area);
        (panes[0], Some(panes[1]))
    } else {
        (area, None)
    };

    let modules_block = Block::default()
        .borders(Borders::ALL)
        .title(" Modules ")
        .border_style(pane_border_style(
            entry.pane == Pane::Primary || !show_items,
        ));
    let modules_footer = pagination_footer(&view.modules, &entry.pages[Pane::Primary.index()]);
    render_paged_list(
        frame,
        modules_area,
        modules_block,
        &view.modules.rows,
        entry.scroll[Pane::Primary.index()],
        &modules_footer,
        "No modules.",
        |row, selected| format_module_row_line(row, view.expanded_module == Some(row.id), selected),
    );

    if let Some(pane_area) = items_area {
        let items_block = Block::default()
            .borders(Borders::ALL)
            .title(" Module Items ")
            .border_style(pane_border_style(entry.pane == Pane::Secondary));
        match &view.items {
            Some(Ok(page)) => {
                let footer = pagination_footer(page, &entry.pages[Pane::Secondary.index()]);
                render_paged_list(
                    frame,
                    pane_area,
                    items_block,
                    &page.rows,
                    entry.scroll[Pane::Secondary.index()],
                    &footer,
                    "No items in this module.",
                    format_module_item_line,
                );
            }
            Some(Err(err)) => {
                render_scoped_error(frame, pane_area, items_block, "Items unavailable", err);
            }
            None => {
                let empty = Paragraph::new("No module expanded. Press Enter on a module.")
                    .style(Style::default().fg(Color::DarkGray))
                    .block(items_block);
                frame.render_widget(empty, pane_area);
            }
        }
    }
}

fn format_module_row_line<'a>(row: &'a ModuleRow, expanded: bool, selected: bool) -> Line<'a> {
    let marker = if expanded { "v " } else { "> " };
    let mut spans = vec![
        Span::styled(marker, Style::default().fg(Color::Cyan)),
        Span::styled(row.name.as_ref(), selected_style(selected)),
    ];
    if let Some(state) = row.state {
        let (state_label, state_color) = match state {
            ModuleState::Locked => ("[Locked]", Color::Red),
            ModuleState::Unlocked => ("[Unlocked]", Color::Cyan),
            ModuleState::Started => ("[Started]", Color::Yellow),
            ModuleState::Completed => ("[Completed]", Color::Green),
            ModuleState::Unknown => ("[Unknown]", Color::DarkGray),
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(state_label, Style::default().fg(state_color)));
    }
    if let Some(count) = row.items_count {
        spans.push(Span::styled(
            format!(" ({count})"),
            Style::default().fg(Color::DarkGray),
        ));
    }
    Line::from(spans)
}

fn format_module_item_line<'a>(item: &'a ModuleItemRow, selected: bool) -> Line<'a> {
    let indent_level = usize::from(item.indent).min(limits::MAX_MODULE_INDENT_LEVEL);
    let indent = " ".repeat(indent_level * limits::MODULE_INDENT_CELLS);

    let (completion_marker, completion_color) = match item.completion {
        ModuleCompletion::Complete => ("[x]", Color::Green),
        ModuleCompletion::Incomplete => ("[ ]", Color::Yellow),
        ModuleCompletion::Unspecified => ("[-]", Color::DarkGray),
    };

    let is_subheader = item.kind == ModuleItemKind::SubHeader;
    let type_label = match item.kind {
        ModuleItemKind::Assignment => "Assignment",
        ModuleItemKind::Page => "Page",
        ModuleItemKind::File => "File",
        ModuleItemKind::SubHeader => "SubHeader",
        ModuleItemKind::Discussion => "Discussion",
        ModuleItemKind::Quiz => "Quiz",
        ModuleItemKind::ExternalUrl => "ExternalUrl",
        ModuleItemKind::ExternalTool => "ExternalTool",
        ModuleItemKind::Other => "Other",
    };

    let title_style = if is_subheader {
        Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::BOLD)
    } else {
        selected_style(selected)
    };

    let mut spans = vec![
        Span::raw(indent),
        Span::styled(
            format!("{completion_marker} "),
            Style::default().fg(completion_color),
        ),
        Span::styled(format!("[{type_label}] "), Style::default().fg(Color::Cyan)),
        Span::styled(item.title.as_ref(), title_style),
    ];
    if is_subheader {
        spans.push(Span::styled(
            " (noninteractive)",
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        ));
    }
    Line::from(spans)
}

/// Render the People (course roster) view with display names and distinct
/// enrollment roles. An omitted role list (`None`) renders as `role unavailable`.
pub fn render_roster(frame: &mut Frame<'_>, area: Rect, page: &Page<RosterRow>, entry: &NavEntry) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" People ")
        .border_style(Style::default().fg(Color::Cyan));
    let footer = pagination_footer(page, &entry.pages[0]);

    render_paged_list(
        frame,
        area,
        block,
        &page.rows,
        entry.scroll[0],
        &footer,
        "No people on this page.",
        |row, selected| {
            let role_span = match &row.roles {
                None => Span::styled(
                    "role unavailable",
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                ),
                Some(roles) => {
                    let distinct = distinct_roles(roles);
                    if distinct.is_empty() {
                        Span::styled(
                            "role unavailable",
                            Style::default()
                                .fg(Color::DarkGray)
                                .add_modifier(Modifier::ITALIC),
                        )
                    } else {
                        Span::styled(distinct.join(", "), Style::default().fg(Color::Cyan))
                    }
                }
            };
            Line::from(vec![
                Span::styled(row.name.as_ref(), selected_style(selected)),
                Span::raw("  —  "),
                role_span,
            ])
        },
    );
}

fn distinct_roles(roles: &[Box<str>]) -> Vec<&str> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for role in roles {
        let trimmed = role.trim();
        if !trimmed.is_empty() && seen.insert(trimmed) {
            out.push(trimmed);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn render_paged_list<'a, T, F>(
    frame: &mut Frame<'_>,
    area: Rect,
    block: Block<'a>,
    rows: &'a [T],
    scroll: Scroll,
    footer: &str,
    empty_message: &'a str,
    mut format_row: F,
) where
    F: FnMut(&'a T, bool) -> Line<'a>,
{
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(1)])
        .split(inner);

    let list_area = chunks[0];
    let footer_area = chunks[1];

    if list_area.height > 0 {
        if rows.is_empty() {
            let empty = Paragraph::new(empty_message).style(Style::default().fg(Color::DarkGray));
            frame.render_widget(empty, list_area);
        } else {
            let height = list_area.height as usize;
            let selected = scroll.selected.min(rows.len() - 1);
            let max_top = rows.len().saturating_sub(height);
            let mut top = scroll.top.min(max_top);
            if selected < top {
                top = selected;
            } else if selected >= top + height {
                top = selected + 1 - height;
            }
            let end = (top + height).min(rows.len());

            let visible: Vec<Line<'a>> = rows[top..end]
                .iter()
                .enumerate()
                .map(|(offset, row)| format_row(row, top + offset == selected))
                .collect();
            frame.render_widget(Paragraph::new(visible), list_area);
        }
    }

    if footer_area.height > 0 {
        let footer_widget = Paragraph::new(footer).style(Style::default().fg(Color::DarkGray));
        frame.render_widget(footer_widget, footer_area);
    }
}

fn render_scoped_error(
    frame: &mut Frame<'_>,
    area: Rect,
    block: Block<'_>,
    heading: &str,
    err: &ApiError,
) {
    let lines = vec![
        Line::from(Span::styled(
            format!("{heading} ({})", error_kind_label(err.kind)),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            err.message.as_ref(),
            Style::default().fg(Color::Red),
        )),
    ];
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

pub(crate) fn pagination_footer<T>(page: &Page<T>, page_at: &PageAt) -> String {
    let page_num = page_at.ordinal.saturating_add(1);
    let mut actions = Vec::new();
    if page.prev.is_some() {
        actions.push("[ prev");
    } else if page_at.ordinal > 0 {
        actions.push("[ first-page");
    }
    if page.next.is_some() {
        actions.push("] next");
    }
    if actions.is_empty() {
        format!("Page {page_num}")
    } else {
        format!("Page {page_num} | {}", actions.join(" | "))
    }
}

pub(crate) fn text_style(style: TextStyle) -> Style {
    match style {
        TextStyle::Plain => Style::default(),
        TextStyle::Heading => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        TextStyle::Strong => Style::default().add_modifier(Modifier::BOLD),
        TextStyle::Emphasis => Style::default().add_modifier(Modifier::ITALIC),
        TextStyle::Code => Style::default().fg(Color::Yellow),
        TextStyle::LinkText => Style::default()
            .fg(Color::Blue)
            .add_modifier(Modifier::UNDERLINED),
    }
}

pub(crate) fn text_line_to_ratatui_with_link(
    line: &TextLine,
    active_link: Option<usize>,
) -> Line<'_> {
    if line.spans.is_empty() {
        return Line::from("");
    }
    let active_u16 = active_link.and_then(|i| u16::try_from(i).ok());
    let spans: Vec<Span<'_>> = line
        .spans
        .iter()
        .map(|s| {
            let mut style = text_style(s.style);
            if let Some(idx) = s.link_index {
                if Some(idx) == active_u16 {
                    style = Style::default()
                        .fg(Color::Black)
                        .bg(Color::LightCyan)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                } else {
                    style = style.fg(Color::Blue).add_modifier(Modifier::UNDERLINED);
                }
            }
            Span::styled(s.text.as_ref(), style)
        })
        .collect();
    Line::from(spans)
}

pub(crate) fn format_local_timestamp(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M %:z")
        .to_string()
}

pub(crate) fn format_points(points: f64) -> String {
    if !points.is_finite() {
        return "—".to_owned();
    }
    if (points - points.round()).abs() < 1e-9 {
        format!("{:.0}", points.round())
    } else {
        let formatted = format!("{points:.2}");
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

pub(crate) fn error_kind_label(kind: ApiErrorKind) -> &'static str {
    match kind {
        ApiErrorKind::Authentication => "Authentication",
        ApiErrorKind::Permission => "Permission",
        ApiErrorKind::Missing => "Missing",
        ApiErrorKind::Throttled => "Throttled",
        ApiErrorKind::Transport => "Transport",
        ApiErrorKind::InvalidResponse => "Invalid response",
        ApiErrorKind::Limit => "Limit",
        ApiErrorKind::LocalIo => "Local I/O",
    }
}

pub(crate) fn pane_border_style(active: bool) -> Style {
    if active {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn selected_style(selected: bool) -> Style {
    if selected {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::models::common::{ApiError, ApiErrorKind, Id, Page, PageCursor};
    use crate::models::content::{
        ModuleCompletion, ModuleItemKind, ModuleItemRow, ModuleRow, ModuleState, ModuleView,
        RosterRow, SyllabusView,
    };
    use crate::models::course::{Course, FeedKind, FeedRow, FeedTarget};
    use crate::models::document::{TextDocument, TextLine, TextSpan, TextStyle};
    use crate::state::HomeBody;
    use crate::state::navigation::{HomeKind, NavEntry, Pane, Route, Scroll};

    use super::*;

    fn sample_course() -> Course {
        Course {
            id: Id(101),
            name: "Data Structures".into(),
            course_code: "CSEN 101".into(),
            default_view: Some(HomeKind::Wiki),
            default_view_raw: Some("wiki".into()),
            syllabus_body: None,
            start_at: None,
            end_at: None,
            apply_assignment_group_weights: false,
            has_grading_periods: false,
            has_weighted_grading_periods: false,
            hide_final_grades: false,
            restrict_quantitative_data: false,
            totals: None,
        }
    }

    fn sample_entry(route: Route) -> NavEntry {
        NavEntry::new(
            route,
            chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(),
        )
    }

    fn render_to_text(
        width: u16,
        height: u16,
        draw: impl FnOnce(&mut Frame<'_>, Rect),
    ) -> (String, ratatui::buffer::Buffer) {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                draw(frame, area);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut text = String::new();
        for y in 0..height {
            for x in 0..width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        (text, buffer)
    }

    #[test]
    fn course_home_renders_header_and_nav_for_all_variants() {
        let course = sample_course();
        let ts = Utc.with_ymd_and_hms(2026, 12, 20, 18, 0, 0).unwrap();

        let variants = vec![
            (
                HomeBody::Feed(Page::from_rows(vec![FeedRow {
                    id: Id(1),
                    kind: FeedKind::Announcement,
                    title: "Welcome Announcement".into(),
                    created_at: Some(ts),
                    target: FeedTarget::Announcement {
                        course: Id(101),
                        topic: Id(5),
                    },
                }])),
                "Welcome Announcement",
            ),
            (
                HomeBody::Wiki(
                    TextDocument::from_html_with_title(
                        "Front Page",
                        "<h1>Course Overview</h1><p>Hello world.</p>",
                    )
                    .unwrap(),
                ),
                "Course Overview",
            ),
            (
                HomeBody::Modules(ModuleView {
                    modules: Page::from_rows(vec![ModuleRow {
                        id: Id(10),
                        name: "Week 1".into(),
                        state: Some(ModuleState::Unlocked),
                        items_count: Some(2),
                    }]),
                    expanded_module: None,
                    items: None,
                }),
                "Week 1",
            ),
            (
                HomeBody::Syllabus(SyllabusView {
                    document: TextDocument::from_plain_text("Syllabus", "Read chapter 1.").unwrap(),
                    schedule: Ok(Page::from_rows(vec![AssignmentRow {
                        id: Id(20),
                        assignment_group_id: None,
                        position: Some(1),
                        name: "Homework 1".into(),
                        due_at: Some(ts),
                        lock_at: None,
                        unlock_at: None,
                        points_possible: Some(50.0),
                        published: Some(true),
                        omit_from_final_grade: false,
                        submission_types: Vec::new(),
                        submission: None,
                    }])),
                }),
                "Homework 1",
            ),
            (
                HomeBody::Assignments(Page::from_rows(vec![AssignmentRow {
                    id: Id(21),
                    assignment_group_id: None,
                    position: Some(2),
                    name: "Lab 2".into(),
                    due_at: None,
                    lock_at: None,
                    unlock_at: None,
                    points_possible: Some(25.0),
                    published: Some(true),
                    omit_from_final_grade: false,
                    submission_types: Vec::new(),
                    submission: None,
                }])),
                "Lab 2",
            ),
            (
                HomeBody::Unavailable("No front page set.".into()),
                "No front page set.",
            ),
        ];

        for (body, expected) in variants {
            let entry = sample_entry(Route::CourseHome { course: Id(101) });
            let (text, _) = render_to_text(100, 24, |f, a| {
                render_course_home(f, a, &course, &body, &entry);
            });
            assert!(text.contains("CSEN 101"), "missing course code");
            assert!(text.contains("Data Structures"), "missing course name");
            for shortcut in [
                "h Home",
                "m Modules",
                "a Assignments",
                "p People",
                "g Grades",
                "f Files",
            ] {
                assert!(text.contains(shortcut), "missing shortcut {shortcut}");
            }
            assert!(text.contains(expected), "missing body text {expected}");
        }
    }

    #[test]
    fn modules_render_indent_cap_completion_markers_and_independent_state() {
        let view = ModuleView {
            modules: Page::from_rows(vec![ModuleRow {
                id: Id(1),
                name: "Locked Mod".into(),
                state: Some(ModuleState::Locked),
                items_count: Some(4),
            }]),
            expanded_module: Some(Id(1)),
            items: Some(Ok(Page::from_rows(vec![
                ModuleItemRow {
                    id: Id(11),
                    title: "Header".into(),
                    kind: ModuleItemKind::SubHeader,
                    indent: 0,
                    completion: ModuleCompletion::Unspecified,
                    content_id: None,
                    page_url: None,
                    html_url: None,
                },
                ModuleItemRow {
                    id: Id(12),
                    title: "Done Item".into(),
                    kind: ModuleItemKind::Page,
                    indent: 1,
                    completion: ModuleCompletion::Complete,
                    content_id: None,
                    page_url: Some("done".into()),
                    html_url: None,
                },
                ModuleItemRow {
                    id: Id(13),
                    title: "Todo Item".into(),
                    kind: ModuleItemKind::Assignment,
                    indent: 12, // Should clamp to 8 * 2 = 16 spaces.
                    completion: ModuleCompletion::Incomplete,
                    content_id: Some(Id(99)),
                    page_url: None,
                    html_url: None,
                },
            ]))),
        };

        let mut entry = sample_entry(Route::Modules { course: Id(101) });
        entry.pane = Pane::Secondary;
        entry.expanded_module = Some(Id(1));

        let (text, _) = render_to_text(120, 20, |f, a| {
            render_modules(f, a, &view, &entry);
        });

        assert!(text.contains("[Locked]"));
        assert!(text.contains("[-] [SubHeader] Header (noninteractive)"));
        assert!(text.contains("  [x] [Page] Done Item"));

        // Verify indent clamped to 8 * 2 = 16 spaces before [ ] [Assignment] Todo Item.
        let todo_line = text
            .lines()
            .find(|l| l.contains("Todo Item"))
            .expect("todo line present");
        let idx = todo_line.find("[ ] [Assignment] Todo Item").unwrap();
        let leading = &todo_line[..idx];
        assert!(
            leading.ends_with(&" ".repeat(16)) && !leading.ends_with(&" ".repeat(17)),
            "expected exactly 16 indent spaces before Todo Item, got {leading:?}"
        );
    }

    #[test]
    fn modules_scoped_items_error_preserves_modules_list() {
        let view = ModuleView {
            modules: Page::from_rows(vec![ModuleRow {
                id: Id(1),
                name: "Visible Module".into(),
                state: Some(ModuleState::Completed),
                items_count: Some(1),
            }]),
            expanded_module: Some(Id(1)),
            items: Some(Err(ApiError::new(
                ApiErrorKind::Permission,
                "forbidden by course policy",
            ))),
        };
        let entry = sample_entry(Route::Modules { course: Id(101) });
        let (text, _) = render_to_text(100, 16, |f, a| {
            render_modules(f, a, &view, &entry);
        });

        assert!(text.contains("Visible Module"));
        assert!(text.contains("[Completed]"));
        assert!(text.contains("Items unavailable (Permission)"));
        assert!(text.contains("forbidden by course policy"));
    }

    #[test]
    fn syllabus_partial_schedule_error_preserves_document() {
        let course = sample_course();
        let body = HomeBody::Syllabus(SyllabusView {
            document: TextDocument::from_plain_text("Syllabus", "Important grading policy.")
                .unwrap(),
            schedule: Err(ApiError::new(
                ApiErrorKind::Permission,
                "no schedule access",
            )),
        });
        let entry = sample_entry(Route::CourseHome { course: Id(101) });
        let (text, _) = render_to_text(100, 20, |f, a| {
            render_course_home(f, a, &course, &body, &entry);
        });

        assert!(text.contains("Important grading policy."));
        assert!(text.contains("Schedule unavailable (Permission)"));
        assert!(text.contains("no schedule access"));
    }

    #[test]
    fn roster_renders_distinct_roles_and_omitted_role_marker() {
        let mut page = Page::from_rows(vec![
            RosterRow {
                id: Id(1),
                name: "Alice Custom".into(),
                roles: Some(vec!["Lead TA".into(), "Lead TA".into(), "Student".into()]),
            },
            RosterRow {
                id: Id(2),
                name: "Bob Fallback".into(),
                roles: Some(vec!["TeacherEnrollment".into()]),
            },
            RosterRow {
                id: Id(3),
                name: "Carol Omitted".into(),
                roles: None,
            },
        ]);
        page.next =
            Some(PageCursor::from_validated("/api/v1/courses/101/users?page=2".into()).unwrap());

        let mut entry = sample_entry(Route::Roster { course: Id(101) });
        entry.pages[0].ordinal = 1; // No prev cursor on page > 0 -> [ first-page.

        let (text, _) = render_to_text(100, 14, |f, a| {
            render_roster(f, a, &page, &entry);
        });

        assert!(text.contains("Alice Custom"));
        assert!(text.contains("Lead TA, Student"));
        assert!(!text.contains("Lead TA, Lead TA"));
        assert!(text.contains("Bob Fallback"));
        assert!(text.contains("TeacherEnrollment"));
        assert!(text.contains("Carol Omitted"));
        assert!(text.contains("role unavailable"));
        assert!(text.contains("[ first-page | ] next"));
    }

    #[test]
    fn document_renders_styled_reflow_on_narrow_viewport() {
        let doc = TextDocument {
            title: "Styled".into(),
            links: Vec::new(),
            lines: vec![TextLine {
                spans: vec![
                    TextSpan {
                        style: TextStyle::Heading,
                        text: "Heading".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::Plain,
                        text: " ".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::Strong,
                        text: "BoldWord".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::Plain,
                        text: " ".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::Emphasis,
                        text: "Italic".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::Plain,
                        text: " ".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::Code,
                        text: "fn()".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::Plain,
                        text: " ".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::LinkText,
                        text: "InertLink".into(),
                        link_index: None,
                    },
                    TextSpan {
                        style: TextStyle::Plain,
                        text: " extra wrapping words to exceed sixty columns comfortably".into(),
                        link_index: None,
                    },
                ],
            }],
            truncated: false,
        };

        let (text, buffer) = render_to_text(60, 24, |f, a| {
            render_document(f, a, &doc, Scroll::default());
        });

        assert!(text.contains("Heading"));
        assert!(text.contains("BoldWord"));
        assert!(text.contains("Italic"));
        assert!(text.contains("fn()"));
        assert!(text.contains("InertLink"));
        assert!(text.contains("comfortably"));

        // Verify Heading and LinkText cell modifiers applied.
        assert!(buffer[(1, 1)].modifier.contains(Modifier::BOLD));
        let mut saw_underline = false;
        let mut saw_italic = false;
        for y in 1..23 {
            for x in 1..59 {
                let cell = &buffer[(x, y)];
                if cell.modifier.contains(Modifier::UNDERLINED) {
                    saw_underline = true;
                }
                if cell.modifier.contains(Modifier::ITALIC) {
                    saw_italic = true;
                }
            }
        }
        assert!(saw_underline, "expected underlined LinkText style");
        assert!(saw_italic, "expected italic Emphasis style");
    }
}
