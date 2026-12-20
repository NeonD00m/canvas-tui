use std::borrow::Cow;

use chrono::{DateTime, Local, Utc};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};

use crate::models::common::Id;
use crate::models::grades::{
    AggregatePolicy, GradeGroup, GradeMode, GradeReport, GradeRow, GradeView, GroupResult,
    ScoreEditor, Weighting, WhatIfGradebook,
};
use crate::state::navigation::NavEntry;

/// Total number of logical rows in the grouped grades table:
/// one header row per group plus each group's assignment rows (clamped to `data.rows`).
pub fn row_count(view: &GradeView) -> usize {
    let total_assignments = view.data.rows.len();
    view.data
        .groups
        .iter()
        .map(|g| 1 + clamped_range_len(g, total_assignments))
        .sum()
}

/// Map a logical table row index (matching `row_count`) to an assignment `Id`.
/// Returns `None` for group header rows or out-of-bounds indices.
pub fn selected_assignment(view: &GradeView, selected: usize) -> Option<Id> {
    let total_assignments = view.data.rows.len();
    let mut cursor = 0usize;
    for group in &view.data.groups {
        if selected == cursor {
            return None;
        }
        cursor += 1;
        let start = group.rows.start.min(total_assignments);
        let end = group.rows.end.min(total_assignments).max(start);
        let len = end - start;
        if selected < cursor + len {
            let row_idx = start + (selected - cursor);
            return view.data.rows.get(row_idx).map(|r| r.assignment);
        }
        cursor += len;
    }
    None
}

fn clamped_range_len(group: &GradeGroup, total_assignments: usize) -> usize {
    let start = group.rows.start.min(total_assignments);
    let end = group.rows.end.min(total_assignments).max(start);
    end - start
}

/// Render the grouped grades view and inline What-If score editor.
///
/// Only visible rows within `area` are converted into Ratatui widgets; no widgets,
/// lines, or selection states are retained across draws.
pub fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &GradeView,
    entry: &NavEntry,
    what_if: &WhatIfGradebook,
    editor: Option<&ScoreEditor>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let has_policy_note = view.data.aggregate != AggregatePolicy::Enabled;
    let header_height = if area.width < 100 { 5 } else { 4 };
    let policy_height = if has_policy_note {
        if area.width < 88 { 2 } else { 1 }
    } else {
        0
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_height),
            Constraint::Length(policy_height),
            Constraint::Min(0),
        ])
        .split(area);

    render_summary_header(frame, chunks[0], view, what_if, editor);
    if has_policy_note && chunks[1].height > 0 {
        render_policy_banner(frame, chunks[1], view.data.aggregate);
    }
    if chunks[2].height > 0 {
        render_table(frame, chunks[2], view, entry, what_if, editor);
    }
}

fn render_summary_header(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &GradeView,
    what_if: &WhatIfGradebook,
    editor: Option<&ScoreEditor>,
) {
    let data = &view.data;
    let course_id = data.course;
    let mode = what_if
        .modes
        .get(&course_id)
        .copied()
        .unwrap_or(GradeMode::GradedOnly);
    let override_count = what_if
        .overrides
        .keys()
        .filter(|(c, _)| *c == course_id)
        .count();

    let (canvas_cur, canvas_fin) = if data.aggregate == AggregatePolicy::TotalsHidden {
        ("Hidden".to_owned(), "Hidden".to_owned())
    } else {
        (
            fmt_pct(data.canvas_current_pct, "N/A"),
            fmt_pct(data.canvas_final_pct, "N/A"),
        )
    };
    let local_actual = fmt_pct(view.actual.percent, "N/A");
    let local_what_if = fmt_pct(view.projected.percent, "N/A");

    let active_editor = editor.filter(|e| e.course == course_id);
    let changed = view.projected.percent != view.actual.percent || override_count > 0;
    let what_if_style = if changed {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Green)
    };

    let mut lines = Vec::with_capacity(3);
    if area.width < 100 {
        lines.push(Line::from(vec![
            Span::styled("Canvas reported: ", Style::default().fg(Color::Cyan)),
            Span::raw(format!("cur {canvas_cur} / fin {canvas_fin}")),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Local estimate: ", Style::default().fg(Color::Green)),
            Span::raw(format!("Actual {local_actual} | ")),
            Span::styled(format!("What-If {local_what_if}"), what_if_style),
        ]));
    } else {
        lines.push(Line::from(vec![
            Span::styled(
                "Canvas reported: ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!("current {canvas_cur} | final {canvas_fin}")),
            Span::raw("   "),
            Span::styled(
                "Local estimate (Actual): ",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(local_actual),
            Span::raw("   "),
            Span::styled("Local estimate (What-If): ", what_if_style),
            Span::styled(local_what_if, what_if_style),
        ]));
    }

    let mode_label = match mode {
        GradeMode::GradedOnly => "Graded only",
        GradeMode::AllEligible => "All eligible",
    };
    let weighting_label = match data.weighting {
        Weighting::Points => "Points",
        Weighting::AssignmentGroups => "Weighted groups",
    };

    let mut meta_spans = vec![
        Span::styled(
            format!(" [{mode_label}] "),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            " v toggle | {weighting_label} | overrides: {override_count}"
        )),
    ];
    if let Some(ed) = active_editor {
        meta_spans.push(Span::raw(" | "));
        meta_spans.push(Span::styled(
            format!(
                "Editing #{}: {}_ (Enter save | Esc cancel)",
                ed.assignment,
                single_line(&ed.input)
            ),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        meta_spans.push(Span::raw(" | Enter edit | Del clear override"));
    }
    lines.push(Line::from(meta_spans));

    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" Grades — Course {} ", course_id));
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn render_policy_banner(frame: &mut Frame<'_>, area: Rect, policy: AggregatePolicy) {
    let text = match policy {
        AggregatePolicy::Enabled => return,
        AggregatePolicy::TotalsHidden => {
            "Policy: TotalsHidden — Canvas hides course totals; course-level local estimate is disabled."
        }
        AggregatePolicy::WeightedGradingPeriods => {
            "Policy: WeightedGradingPeriods — group estimates remain visible; course-level projection is unavailable."
        }
        AggregatePolicy::Incomplete => {
            "Policy: Incomplete — gradebook scan was partial or hit a limit; course-level estimate is unavailable."
        }
    };
    let banner = Paragraph::new(text).style(
        Style::default()
            .fg(Color::Black)
            .bg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    );
    frame.render_widget(banner, area);
}

fn render_table(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &GradeView,
    entry: &NavEntry,
    what_if: &WhatIfGradebook,
    editor: Option<&ScoreEditor>,
) {
    let total_rows = row_count(view);
    if view.data.groups.is_empty() {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Groups & Assignments (0 rows) ");
        frame.render_widget(
            Paragraph::new("No assignment groups available for this course.").block(block),
            area,
        );
        return;
    }

    let inner_height = area.height.saturating_sub(2);
    let visible_rows = inner_height.saturating_sub(1) as usize;
    let mut scroll = entry.scroll[0];
    scroll.clamp(total_rows, visible_rows);

    let title = if total_rows == 0 {
        " Groups & Assignments (0 rows) ".to_owned()
    } else {
        format!(
            " Groups & Assignments (row {}/{}) ",
            scroll.selected.saturating_add(1),
            total_rows
        )
    };
    let block = Block::default().borders(Borders::ALL).title(title);

    let narrow = area.width < 100;
    let header_style = Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let header = Row::new(vec![
        Cell::from("Group / Assignment"),
        Cell::from(if narrow {
            "Due / Wt"
        } else {
            "Due (local) / Weight"
        }),
        Cell::from("Pts"),
        Cell::from("Score"),
        Cell::from("Status / Flags"),
    ])
    .style(header_style);

    let rows = build_visible_rows(view, what_if, editor, scroll.top, visible_rows, narrow);

    let widths = if narrow {
        [
            Constraint::Min(18),
            Constraint::Length(16),
            Constraint::Length(9),
            Constraint::Length(11),
            Constraint::Min(12),
        ]
    } else {
        [
            Constraint::Fill(5),
            Constraint::Length(22),
            Constraint::Length(11),
            Constraint::Length(12),
            Constraint::Fill(4),
        ]
    };

    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );

    let mut table_state = TableState::default();
    if total_rows > 0
        && visible_rows > 0
        && scroll.selected >= scroll.top
        && scroll.selected < scroll.top + visible_rows
    {
        table_state.select(Some(scroll.selected - scroll.top));
    }

    frame.render_stateful_widget(table, area, &mut table_state);
}

fn build_visible_rows<'a>(
    view: &'a GradeView,
    what_if: &'a WhatIfGradebook,
    editor: Option<&'a ScoreEditor>,
    top: usize,
    visible_rows: usize,
    narrow: bool,
) -> Vec<Row<'a>> {
    if visible_rows == 0 {
        return Vec::new();
    }
    let window_end = top.saturating_add(visible_rows);
    let total_assignments = view.data.rows.len();
    let course_id = view.data.course;
    let weighted = view.data.weighting == Weighting::AssignmentGroups;
    let active_editor = editor.filter(|e| e.course == course_id);

    let mut out = Vec::with_capacity(visible_rows.min(64));
    let mut cursor = 0usize;

    for (group_idx, group) in view.data.groups.iter().enumerate() {
        if cursor >= window_end {
            break;
        }
        let start = group.rows.start.min(total_assignments);
        let end = group.rows.end.min(total_assignments).max(start);
        let group_span = 1 + (end - start);

        if cursor + group_span <= top {
            cursor += group_span;
            continue;
        }

        let proj_group = find_group_result(&view.projected, group_idx, group.id);
        let dropped_ids = proj_group.map(|g| g.dropped.as_slice()).unwrap_or(&[]);

        if cursor >= top && cursor < window_end {
            out.push(render_group_row(group, proj_group, weighted));
        }
        cursor += 1;

        let local_start = top.saturating_sub(cursor);
        let local_end = (end - start).min(window_end.saturating_sub(cursor));
        for offset in local_start..local_end {
            let row = &view.data.rows[start + offset];
            let is_dropped = dropped_ids.contains(&row.assignment);
            let override_val = what_if.overrides.get(&(course_id, row.assignment)).copied();
            let editing_input = active_editor
                .filter(|e| e.assignment == row.assignment)
                .map(|e| e.input.as_str());
            out.push(render_assignment_row(
                row,
                is_dropped,
                override_val,
                editing_input,
                narrow,
            ));
        }
        cursor += end - start;
    }

    out
}

fn find_group_result(report: &GradeReport, idx_hint: usize, id: Id) -> Option<&GroupResult> {
    if let Some(res) = report.groups.get(idx_hint)
        && res.id == id
    {
        return Some(res);
    }
    report.groups.iter().find(|res| res.id == id)
}

fn render_group_row<'a>(
    group: &GradeGroup,
    result: Option<&GroupResult>,
    weighted: bool,
) -> Row<'a> {
    let name = format!("▸ {}", single_line(&group.name));
    let weight = if weighted {
        fmt_weight(group.weight_pct)
    } else {
        "—".to_owned()
    };
    let (pts, score, flags) = match result {
        Some(res) => {
            let pts = format!("{}/{}", fmt_num(res.earned), fmt_num(res.possible));
            let score = fmt_pct(res.percent, "N/A");
            let flags = if res.dropped.is_empty() {
                String::new()
            } else {
                format!("dropped: {}", res.dropped.len())
            };
            (pts, score, flags)
        }
        None => ("—".to_owned(), "N/A".to_owned(), String::new()),
    };

    Row::new(vec![
        Cell::from(name),
        Cell::from(weight),
        Cell::from(pts),
        Cell::from(score),
        Cell::from(flags),
    ])
    .style(
        Style::default()
            .fg(Color::Cyan)
            .bg(Color::Black)
            .add_modifier(Modifier::BOLD),
    )
}

fn render_assignment_row<'a>(
    row: &GradeRow,
    is_dropped: bool,
    override_val: Option<f64>,
    editing_input: Option<&str>,
    narrow: bool,
) -> Row<'a> {
    let name = format!("  {}", single_line(&row.title));
    let due = fmt_due(row.due_at, narrow);
    let pts = row.possible.map(fmt_num).unwrap_or_else(|| "—".to_owned());

    let (score_cell, has_override) = if let Some(input) = editing_input {
        let cell = Cell::from(format!("> {}_", single_line(input))).style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        );
        (cell, false)
    } else if let Some(ov) = override_val {
        let cell = Cell::from(format!("{} *", fmt_num(ov))).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        );
        (cell, true)
    } else if let Some(score) = row.score {
        (Cell::from(fmt_num(score)), false)
    } else {
        (Cell::from("—"), false)
    };

    let mut flags = Vec::new();
    if editing_input.is_some() {
        flags.push("[DRAFT]".to_owned());
    } else if has_override {
        match row.score {
            Some(actual) => flags.push(format!("[OVERRIDE act:{}]", fmt_num(actual))),
            None => flags.push("[OVERRIDE]".to_owned()),
        }
    }
    if is_dropped {
        flags.push("[DROPPED]".to_owned());
    }
    if row.excused {
        flags.push("[EXCUSED]".to_owned());
    } else if !row.eligible {
        flags.push("[EXCLUDED]".to_owned());
    }
    if row.pending_review {
        flags.push("[PENDING]".to_owned());
    }
    let status = single_line(&row.status);
    if !status.is_empty() {
        flags.push(status.into_owned());
    }

    let row_style = if is_dropped || row.excused || !row.eligible {
        Style::default().fg(Color::DarkGray)
    } else {
        Style::default()
    };

    Row::new(vec![
        Cell::from(name),
        Cell::from(due),
        Cell::from(pts),
        score_cell,
        Cell::from(flags.join(" ")),
    ])
    .style(row_style)
}

fn fmt_due(due_at: Option<DateTime<Utc>>, narrow: bool) -> String {
    match due_at {
        Some(dt) => {
            let local = dt.with_timezone(&Local);
            if narrow {
                local.format("%Y-%m-%d %z").to_string()
            } else {
                local.format("%Y-%m-%d %H:%M %z").to_string()
            }
        }
        None => "No due date".to_owned(),
    }
}

fn fmt_pct(value: Option<f64>, fallback: &str) -> String {
    match value {
        Some(v) if v.is_finite() => format!("{v:.2}%"),
        _ => fallback.to_owned(),
    }
}

fn fmt_weight(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    format!("{}%", fmt_num(value))
}

fn fmt_num(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    let normalized = if value == 0.0 { 0.0 } else { value };
    let mut s = format!("{normalized:.2}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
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
    use crate::limits;
    use crate::models::grades::{DropRules, GradebookData};
    use crate::state::navigation::Route;
    use chrono::{NaiveDate, TimeZone};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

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

    fn make_entry(course: Id, selected: usize, top: usize) -> NavEntry {
        let mut entry = NavEntry::new(
            Route::Grades { course },
            NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
        );
        entry.scroll[0].selected = selected;
        entry.scroll[0].top = top;
        entry
    }

    fn sample_view(policy: AggregatePolicy) -> GradeView {
        let course = Id(101);
        let due = Utc.with_ymd_and_hms(2026, 12, 15, 18, 30, 0).unwrap();
        let rows = vec![
            GradeRow {
                assignment: Id(1),
                title: "HW 1".into(),
                due_at: Some(due),
                submitted_at: Some(due),
                possible: Some(10.0),
                score: Some(8.0),
                excused: false,
                eligible: true,
                pending_review: false,
                status: "graded".into(),
            },
            GradeRow {
                assignment: Id(2),
                title: "HW 2".into(),
                due_at: None,
                submitted_at: None,
                possible: Some(10.0),
                score: Some(2.0),
                excused: false,
                eligible: true,
                pending_review: false,
                status: "graded".into(),
            },
            GradeRow {
                assignment: Id(3),
                title: "HW 3".into(),
                due_at: None,
                submitted_at: None,
                possible: Some(10.0),
                score: Some(0.0),
                excused: true,
                eligible: false,
                pending_review: false,
                status: "".into(),
            },
            GradeRow {
                assignment: Id(4),
                title: "Midterm".into(),
                due_at: None,
                submitted_at: None,
                possible: Some(100.0),
                score: None,
                excused: false,
                eligible: true,
                pending_review: true,
                status: "submitted".into(),
            },
            GradeRow {
                assignment: Id(5),
                title: "Extra Survey".into(),
                due_at: None,
                submitted_at: None,
                possible: Some(5.0),
                score: None,
                excused: false,
                eligible: false,
                pending_review: false,
                status: "ungraded".into(),
            },
        ];
        let groups = vec![
            GradeGroup {
                id: Id(10),
                name: "Homework".into(),
                weight_pct: 40.0,
                rules: DropRules {
                    lowest: 1,
                    highest: 0,
                    never_drop: Vec::new(),
                },
                rows: 0..3,
            },
            GradeGroup {
                id: Id(20),
                name: "Exams".into(),
                weight_pct: 60.0,
                rules: DropRules::default(),
                rows: 3..5,
            },
        ];
        let agg_pct = if policy == AggregatePolicy::Enabled {
            Some(88.5)
        } else {
            None
        };
        GradeView {
            data: GradebookData {
                course,
                weighting: Weighting::AssignmentGroups,
                aggregate: policy,
                canvas_current_pct: if policy == AggregatePolicy::TotalsHidden {
                    None
                } else {
                    Some(80.0)
                },
                canvas_final_pct: if policy == AggregatePolicy::TotalsHidden {
                    None
                } else {
                    Some(72.25)
                },
                groups,
                rows,
            },
            actual: GradeReport {
                percent: agg_pct,
                groups: vec![
                    GroupResult {
                        id: Id(10),
                        earned: 8.0,
                        possible: 10.0,
                        percent: Some(80.0),
                        dropped: vec![Id(2)],
                    },
                    GroupResult {
                        id: Id(20),
                        earned: 0.0,
                        possible: 0.0,
                        percent: None,
                        dropped: Vec::new(),
                    },
                ],
            },
            projected: GradeReport {
                percent: if policy == AggregatePolicy::Enabled {
                    Some(91.75)
                } else {
                    None
                },
                groups: vec![
                    GroupResult {
                        id: Id(10),
                        earned: 9.5,
                        possible: 10.0,
                        percent: Some(95.0),
                        dropped: vec![Id(2)],
                    },
                    GroupResult {
                        id: Id(20),
                        earned: 0.0,
                        possible: 0.0,
                        percent: None,
                        dropped: Vec::new(),
                    },
                ],
            },
        }
    }

    #[test]
    fn row_count_and_selection_mapping() {
        let view = sample_view(AggregatePolicy::Enabled);
        assert_eq!(row_count(&view), 7); // 2 group headers + 5 assignments
        assert_eq!(selected_assignment(&view, 0), None);
        assert_eq!(selected_assignment(&view, 1), Some(Id(1)));
        assert_eq!(selected_assignment(&view, 2), Some(Id(2)));
        assert_eq!(selected_assignment(&view, 3), Some(Id(3)));
        assert_eq!(selected_assignment(&view, 4), None);
        assert_eq!(selected_assignment(&view, 5), Some(Id(4)));
        assert_eq!(selected_assignment(&view, 6), Some(Id(5)));
        assert_eq!(selected_assignment(&view, 7), None);
    }

    #[test]
    fn renders_2048_rows_only_visible_slice() {
        let course = Id(9);
        let mut rows = Vec::with_capacity(limits::MAX_GRADE_ASSIGNMENTS);
        for i in 0..limits::MAX_GRADE_ASSIGNMENTS {
            rows.push(GradeRow {
                assignment: Id(i as u64 + 1),
                title: format!("Assignment-{i:04}").into_boxed_str(),
                due_at: None,
                submitted_at: None,
                possible: Some(10.0),
                score: Some(9.0),
                excused: false,
                eligible: true,
                pending_review: false,
                status: "graded".into(),
            });
        }
        let mut groups = Vec::new();
        let mut grp_results = Vec::new();
        let per_group = limits::MAX_GRADE_ASSIGNMENTS / 32;
        for g in 0..32 {
            let start = g * per_group;
            let end = start + per_group;
            groups.push(GradeGroup {
                id: Id(10_000 + g as u64),
                name: format!("Group-{g:02}").into_boxed_str(),
                weight_pct: 100.0 / 32.0,
                rules: DropRules::default(),
                rows: start..end,
            });
            grp_results.push(GroupResult {
                id: Id(10_000 + g as u64),
                earned: (per_group as f64) * 9.0,
                possible: (per_group as f64) * 10.0,
                percent: Some(90.0),
                dropped: Vec::new(),
            });
        }
        let view = GradeView {
            data: GradebookData {
                course,
                weighting: Weighting::AssignmentGroups,
                aggregate: AggregatePolicy::Enabled,
                canvas_current_pct: Some(90.0),
                canvas_final_pct: Some(90.0),
                groups,
                rows,
            },
            actual: GradeReport {
                percent: Some(90.0),
                groups: grp_results.clone(),
            },
            projected: GradeReport {
                percent: Some(90.0),
                groups: grp_results,
            },
        };
        assert_eq!(row_count(&view), 2048 + 32);

        let entry = make_entry(course, 1000, 995);
        let what_if = WhatIfGradebook::default();
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render(frame, frame.area(), &view, &entry, &what_if, None))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("row 1001/2080"),
            "missing row indicator: {text}"
        );
        assert!(!text.contains("Assignment-0000"), "off-screen row rendered");
        assert!(!text.contains("Assignment-2047"), "off-screen row rendered");
    }

    #[test]
    fn distinguishes_canvas_vs_local_and_shows_markers_and_editor() {
        let view = sample_view(AggregatePolicy::Enabled);
        let mut what_if = WhatIfGradebook::default();
        what_if.overrides.insert((Id(101), Id(1)), 9.5);
        what_if.modes.insert(Id(101), GradeMode::AllEligible);
        let editor = ScoreEditor {
            course: Id(101),
            assignment: Id(4),
            input: "92.5".to_owned(),
        };
        let entry = make_entry(Id(101), 5, 0);

        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render(frame, frame.area(), &view, &entry, &what_if, Some(&editor)))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Canvas reported:"));
        assert!(text.contains("80.00%"));
        assert!(text.contains("72.25%"));
        assert!(text.contains("Local estimate (Actual): 88.50%"));
        assert!(text.contains("Local estimate (What-If): 91.75%"));
        assert!(text.contains("[All eligible]"));
        assert!(text.contains("40%"));
        assert!(text.contains("dropped: 1"));
        assert!(text.contains("[DROPPED]"));
        assert!(text.contains("[EXCUSED]"));
        assert!(text.contains("[EXCLUDED]"));
        assert!(text.contains("[PENDING]"));
        assert!(text.contains("9.5 *"));
        assert!(text.contains("[OVERRIDE act:8]"));
        assert!(text.contains("> 92.5_"));
        assert!(text.contains("[DRAFT]"));
        assert!(text.contains("No due date"));
    }

    #[test]
    fn renders_policy_banners_for_non_enabled_policies() {
        let cases = [
            (AggregatePolicy::TotalsHidden, "TotalsHidden"),
            (
                AggregatePolicy::WeightedGradingPeriods,
                "WeightedGradingPeriods",
            ),
            (AggregatePolicy::Incomplete, "Incomplete"),
        ];
        for (policy, expected) in cases {
            let view = sample_view(policy);
            let entry = make_entry(Id(101), 0, 0);
            let what_if = WhatIfGradebook::default();
            let backend = TestBackend::new(120, 30);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| render(frame, frame.area(), &view, &entry, &what_if, None))
                .unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains(expected),
                "missing policy banner {expected} in:\n{text}"
            );
            if policy == AggregatePolicy::TotalsHidden {
                assert!(text.contains("Hidden"), "expected Hidden label:\n{text}");
            }
        }
    }

    #[test]
    fn renders_empty_groups_state() {
        let view = GradeView {
            data: GradebookData {
                course: Id(7),
                weighting: Weighting::Points,
                aggregate: AggregatePolicy::Enabled,
                canvas_current_pct: None,
                canvas_final_pct: None,
                groups: Vec::new(),
                rows: Vec::new(),
            },
            actual: GradeReport {
                percent: None,
                groups: Vec::new(),
            },
            projected: GradeReport {
                percent: None,
                groups: Vec::new(),
            },
        };
        let entry = make_entry(Id(7), 0, 0);
        let what_if = WhatIfGradebook::default();
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render(frame, frame.area(), &view, &entry, &what_if, None))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("No assignment groups available"));
    }
}
