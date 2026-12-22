use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::models::assignment::{
    AssignmentDetail, AssignmentView, RubricAssessment, RubricCriterion, RubricVisibility,
    SubmissionAttempt, SubmissionSummary,
};
use crate::models::document::TextDocument;
use crate::state::navigation::{NavEntry, Pane, Scroll};
use crate::ui::content::{
    error_kind_label, format_local_timestamp, format_points, pane_border_style,
    render_document_titled,
};

/// Render the Assignment view with a fixed metadata header and dual scrollable panes:
/// - `Pane::Primary` (`entry.scroll[0]`): Assignment description (`TextDocument::reflow`)
/// - `Pane::Secondary` (`entry.scroll[1]`): Submission & History followed by Rubric
///
/// Only visible lines within each pane are rendered. Scoped submission errors
/// (`view.submission` = `Err(_)`) preserve both description and rubric definitions.
pub fn render(frame: &mut Frame<'_>, area: Rect, view: &AssignmentView, entry: &NavEntry) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let header_lines = build_header_lines(view);
    let max_header_height = area.height.min(header_lines.len().saturating_add(2) as u16);
    let header_height = if area.height > 6 {
        max_header_height
    } else {
        area.height
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(header_height), Constraint::Min(0)])
        .split(area);

    let header_block = Block::default().borders(Borders::ALL).title(" Assignment ");
    frame.render_widget(Paragraph::new(header_lines).block(header_block), chunks[0]);

    let body = chunks[1];
    if body.width == 0 || body.height == 0 {
        return;
    }

    let (desc_area, detail_area) = if body.width >= 90 {
        let panes = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(body);
        (panes[0], panes[1])
    } else {
        let panes = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
            .split(body);
        (panes[0], panes[1])
    };

    let active_link = (!view.description.links.is_empty()).then_some(
        entry
            .link_idx
            .min(view.description.links.len().saturating_sub(1)),
    );
    render_description_pane(
        frame,
        desc_area,
        &view.description,
        entry.scroll[Pane::Primary.index()],
        active_link,
        entry.pane == Pane::Primary,
    );
    render_submission_and_rubric_pane(
        frame,
        detail_area,
        view,
        entry.scroll[Pane::Secondary.index()],
        entry.pane == Pane::Secondary,
    );
}

/// Exact rendered line count for the `Submission & Rubric` pane at `width` columns.
pub fn submission_and_rubric_line_count(view: &AssignmentView, width: usize) -> usize {
    if width == 0 {
        return 0;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    push_submission_section(&mut lines, view, width);
    lines.push(Line::from(""));
    let assessments = match &view.submission {
        Ok(sub) => sub.rubric_assessment.as_slice(),
        Err(_) => &[],
    };
    push_rubric_section(&mut lines, &view.detail, assessments, width);
    lines.len()
}

fn build_header_lines(view: &AssignmentView) -> Vec<Line<'_>> {
    let detail = &view.detail;
    let mut lines = Vec::with_capacity(4);

    lines.push(Line::from(Span::styled(
        detail.name.as_ref(),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));

    let points_text = detail
        .points_possible
        .map(|p| format!("{} pts", format_points(p)))
        .unwrap_or_else(|| "—".to_owned());

    let summary = match &view.submission {
        Ok(sub) => Some(&sub.current),
        Err(_) => detail.submission.as_ref(),
    };

    let grade_text = match summary {
        Some(sub) => format_score_grade(sub.score, sub.grade.as_deref()),
        None => "—".to_owned(),
    };
    let workflow_text = match summary {
        Some(sub) if !sub.workflow_state.is_empty() => sub.workflow_state.as_ref(),
        _ => "—",
    };

    // Keep points and visible grade explicitly separate from submission workflow state.
    lines.push(Line::from(vec![
        Span::styled("Points: ", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(points_text, Style::default().fg(Color::Yellow)),
        Span::raw("  |  "),
        Span::styled("Grade: ", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(grade_text, Style::default().fg(Color::Green)),
        Span::raw("  |  "),
        Span::styled("Workflow: ", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(workflow_text, Style::default().fg(Color::Cyan)),
    ]));

    let due_text = detail
        .due_at
        .map(format_local_timestamp)
        .unwrap_or_else(|| "No due date".to_owned());
    let close_text = detail
        .lock_at
        .map(format_local_timestamp)
        .unwrap_or_else(|| "No close date".to_owned());

    lines.push(Line::from(vec![
        Span::styled("Due: ", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(due_text),
        Span::raw("  |  "),
        Span::styled("Closes: ", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(close_text),
    ]));

    if detail.locked_for_user {
        let mut lock_spans = vec![Span::styled(
            "Locked",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )];
        if let Some(reason) = &detail.lock_explanation
            && !reason.trim().is_empty()
        {
            lock_spans.push(Span::styled(
                format!(": {}", reason.trim()),
                Style::default().fg(Color::Yellow),
            ));
        }
        lines.push(Line::from(lock_spans));
    }

    lines
}

fn render_description_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    doc: &TextDocument,
    scroll: Scroll,
    active_link: Option<usize>,
    active: bool,
) {
    let suffix = if doc.truncated { " [truncated]" } else { "" };
    render_document_titled(
        frame,
        area,
        doc,
        scroll,
        active_link,
        "Description",
        suffix,
        pane_border_style(active),
    );
}

fn render_submission_and_rubric_pane(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &AssignmentView,
    scroll: Scroll,
    active: bool,
) {
    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();

    push_submission_section(&mut lines, view, inner_w);
    lines.push(Line::from(""));

    let assessments = match &view.submission {
        Ok(sub) => sub.rubric_assessment.as_slice(),
        Err(_) => &[],
    };
    push_rubric_section(&mut lines, &view.detail, assessments, inner_w);

    let total = lines.len();
    let max_top = total.saturating_sub(inner_h);
    let top = scroll.top.min(max_top);
    let end = (top + inner_h).min(total);
    let title = if total > inner_h && inner_h > 0 {
        format!(" Submission & Rubric [{}-{} / {total}] ", top + 1, end)
    } else {
        " Submission & Rubric ".to_owned()
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(pane_border_style(active));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    frame.render_widget(Paragraph::new(lines[top..end].to_vec()), inner);
}

fn push_submission_section(lines: &mut Vec<Line<'static>>, view: &AssignmentView, width: usize) {
    lines.push(section_heading("Submission & History"));

    match &view.submission {
        Err(err) => {
            push_wrapped_styled(
                lines,
                &format!(
                    "Submission details unavailable ({}): {}",
                    error_kind_label(err.kind),
                    err.message
                ),
                width,
                "",
                Style::default().fg(Color::Yellow),
            );
            if let Some(summary) = &view.detail.submission {
                lines.push(Line::from(Span::styled(
                    "Summary from assignment detail:",
                    Style::default().fg(Color::DarkGray),
                )));
                push_submission_summary(lines, summary, width);
            }
        }
        Ok(sub) => {
            push_submission_summary(lines, &sub.current, width);
            lines.push(Line::from(""));

            lines.push(Line::from(Span::styled(
                "Attempts History",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )));

            match &sub.history {
                None => {
                    lines.push(Line::from(Span::styled(
                        "History: omitted by API",
                        Style::default()
                            .fg(Color::DarkGray)
                            .add_modifier(Modifier::ITALIC),
                    )));
                }
                Some(attempts) if attempts.is_empty() => {
                    lines.push(Line::from(Span::styled(
                        "History: empty (no attempts returned)",
                        Style::default().fg(Color::DarkGray),
                    )));
                }
                Some(attempts) => {
                    // Render attempts strictly in the order returned by the API.
                    for attempt in attempts {
                        push_attempt(lines, attempt, width);
                    }
                }
            }
        }
    }
}

fn push_submission_summary(lines: &mut Vec<Line<'static>>, sub: &SubmissionSummary, width: usize) {
    let attempt_label = sub
        .attempt
        .map(|n| format!("Attempt #{n}"))
        .unwrap_or_else(|| "Attempt: unnumbered".to_owned());
    let grade_label = format_score_grade(sub.score, sub.grade.as_deref());

    lines.push(Line::from(vec![
        Span::styled(
            attempt_label,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  |  "),
        Span::styled(
            format!("Workflow: {}", sub.workflow_state),
            Style::default().fg(Color::Gray),
        ),
    ]));

    lines.push(Line::from(vec![
        Span::styled("Grade: ", Style::default().add_modifier(Modifier::BOLD)),
        Span::styled(grade_label, Style::default().fg(Color::Green)),
    ]));

    let submitted = sub
        .submitted_at
        .map(format_local_timestamp)
        .unwrap_or_else(|| "Not submitted".to_owned());
    let graded = sub
        .graded_at
        .map(format_local_timestamp)
        .unwrap_or_else(|| "Not graded".to_owned());

    push_wrapped_styled(
        lines,
        &format!("Submitted: {submitted}"),
        width,
        "",
        Style::default().fg(Color::Gray),
    );
    push_wrapped_styled(
        lines,
        &format!("Graded: {graded}"),
        width,
        "",
        Style::default().fg(Color::Gray),
    );

    let flags = format_flags(sub.late, sub.missing, sub.excused);
    if !flags.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("Flags: {flags}"),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        )));
    }

    if sub.grade_matches_current_submission == Some(false) {
        push_wrapped_styled(
            lines,
            "Warning: Grade reflects an older attempt",
            width,
            "",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        );
    }
}

fn push_attempt(lines: &mut Vec<Line<'static>>, attempt: &SubmissionAttempt, width: usize) {
    let attempt_label = attempt
        .attempt
        .map(|n| format!("#{n}"))
        .unwrap_or_else(|| "?".to_owned());
    let grade_label = format_score_grade(attempt.score, attempt.grade.as_deref());
    let flags = format_flags(attempt.late, attempt.missing, attempt.excused);
    let mut header = format!(
        "- Attempt {attempt_label} | {} | Grade: {grade_label}",
        attempt.workflow_state
    );
    if !flags.is_empty() {
        header.push_str(&format!(" [{flags}]"));
    }
    push_wrapped_styled(lines, &header, width, "  ", Style::default());

    let submitted = attempt
        .submitted_at
        .map(format_local_timestamp)
        .unwrap_or_else(|| "Not submitted".to_owned());
    let graded = attempt
        .graded_at
        .map(format_local_timestamp)
        .unwrap_or_else(|| "Not graded".to_owned());
    push_wrapped_styled(
        lines,
        &format!("Submitted: {submitted} | Graded: {graded}"),
        width,
        "  ",
        Style::default().fg(Color::DarkGray),
    );

    if attempt.grade_matches_current_submission == Some(false) {
        push_wrapped_styled(
            lines,
            "Warning: Grade reflects an older attempt",
            width,
            "  ",
            Style::default().fg(Color::Yellow),
        );
    }
}

fn push_rubric_section(
    lines: &mut Vec<Line<'static>>,
    detail: &AssignmentDetail,
    assessments: &[RubricAssessment],
    width: usize,
) {
    lines.push(section_heading("Rubric"));

    if detail.rubric.is_empty() {
        lines.push(Line::from(Span::styled(
            "No rubric attached.",
            Style::default().fg(Color::DarkGray),
        )));
        return;
    }

    let vis = detail.rubric_visibility;
    push_rubric_total_line(lines, &detail.rubric, assessments, vis);

    for (idx, criterion) in detail.rubric.iter().enumerate() {
        if idx > 0 {
            lines.push(Line::from(""));
        }
        let assessment = assessments.iter().find(|a| a.criterion_id == criterion.id);
        push_rubric_criterion(lines, criterion, assessment, vis, width);
    }
}

fn push_rubric_total_line(
    lines: &mut Vec<Line<'static>>,
    criteria: &[RubricCriterion],
    assessments: &[RubricAssessment],
    vis: RubricVisibility,
) {
    if vis.hide_score_total || vis.hide_points {
        if vis.hide_score_total {
            lines.push(Line::from(Span::styled(
                "Rubric total: hidden",
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            )));
        }
        return;
    }

    let possible_sum: f64 = criteria.iter().filter_map(|c| c.points).sum();
    let has_possible = criteria.iter().any(|c| c.points.is_some());
    let assessed_sum: f64 = assessments.iter().filter_map(|a| a.points).sum();
    let has_assessed = assessments.iter().any(|a| a.points.is_some());

    if has_assessed && has_possible {
        lines.push(Line::from(Span::styled(
            format!(
                "Rubric total: {} / {} pts",
                format_points(assessed_sum),
                format_points(possible_sum)
            ),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )));
    } else if has_assessed {
        lines.push(Line::from(Span::styled(
            format!("Rubric total: {} pts", format_points(assessed_sum)),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )));
    } else if has_possible {
        lines.push(Line::from(Span::styled(
            format!("Rubric possible: {} pts", format_points(possible_sum)),
            Style::default().fg(Color::Yellow),
        )));
    }
}

fn push_rubric_criterion(
    lines: &mut Vec<Line<'static>>,
    criterion: &RubricCriterion,
    assessment: Option<&RubricAssessment>,
    vis: RubricVisibility,
    width: usize,
) {
    let mut header = criterion.description.as_ref().to_owned();
    if criterion.criterion_use_range {
        header.push_str(" (range)");
    }
    if !vis.hide_points
        && let Some(pts) = criterion.points
    {
        header.push_str(&format!(" [{} pts]", format_points(pts)));
    }

    push_wrapped_styled(
        lines,
        &header,
        width,
        "",
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    );

    if let Some(long_desc) = &criterion.long_description
        && !long_desc.trim().is_empty()
    {
        push_wrapped_styled(
            lines,
            long_desc.trim(),
            width,
            "  ",
            Style::default().fg(Color::Gray),
        );
    }

    let matched_rating_id = assessment.and_then(|a| a.rating_id.as_deref());
    for rating in &criterion.ratings {
        let is_selected = matched_rating_id == Some(rating.id.as_ref());
        let prefix = if is_selected { "  [>] " } else { "    - " };
        let style = if is_selected {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };

        let mut text = rating.description.as_ref().to_owned();
        if !vis.hide_points
            && let Some(pts) = rating.points
        {
            text.push_str(&format!(" ({} pts)", format_points(pts)));
        }
        push_wrapped_with_prefix(lines, &text, width, prefix, "      ", style);

        if let Some(long_desc) = &rating.long_description
            && !long_desc.trim().is_empty()
        {
            push_wrapped_styled(
                lines,
                long_desc.trim(),
                width,
                "      ",
                Style::default().fg(Color::DarkGray),
            );
        }
    }

    if let Some(assess) = assessment {
        if !vis.hide_points {
            let pts_text = assess
                .points
                .map(|p| format!("{} pts", format_points(p)))
                .unwrap_or_else(|| "points unavailable".to_owned());
            push_wrapped_styled(
                lines,
                &format!("Assessed: {pts_text}"),
                width,
                "  ",
                Style::default().fg(Color::Cyan),
            );
        } else {
            push_wrapped_styled(
                lines,
                "Assessed",
                width,
                "  ",
                Style::default().fg(Color::Cyan),
            );
        }

        if let Some(comments) = &assess.comments
            && !comments.trim().is_empty()
        {
            push_wrapped_styled(
                lines,
                &format!("Comment: {}", comments.trim()),
                width,
                "  ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::ITALIC),
            );
        }
    }
}

fn section_heading(title: &str) -> Line<'static> {
    Line::from(Span::styled(
        format!("=== {title} ==="),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))
}

fn format_score_grade(score: Option<f64>, grade: Option<&str>) -> String {
    match (score, grade.filter(|g| !g.is_empty())) {
        (Some(s), Some(g)) => format!("{} ({g})", format_points(s)),
        (Some(s), None) => format_points(s),
        (None, Some(g)) => g.to_owned(),
        (None, None) => "—".to_owned(),
    }
}

fn format_flags(late: bool, missing: bool, excused: bool) -> String {
    let mut flags = Vec::new();
    if late {
        flags.push("LATE");
    }
    if missing {
        flags.push("MISSING");
    }
    if excused {
        flags.push("EXCUSED");
    }
    flags.join(", ")
}

fn push_wrapped_styled(
    lines: &mut Vec<Line<'static>>,
    text: &str,
    width: usize,
    indent: &str,
    style: Style,
) {
    push_wrapped_with_prefix(lines, text, width, indent, indent, style);
}

fn push_wrapped_with_prefix(
    lines: &mut Vec<Line<'static>>,
    text: &str,
    width: usize,
    first_prefix: &str,
    cont_prefix: &str,
    style: Style,
) {
    if width == 0 {
        return;
    }

    for (para_idx, paragraph) in text.split('\n').enumerate() {
        let mut prefix = if para_idx == 0 {
            first_prefix
        } else {
            cont_prefix
        };
        let mut avail = width.saturating_sub(prefix.chars().count()).max(1);
        let mut current = String::new();

        if paragraph.trim().is_empty() {
            lines.push(Line::from(Span::styled(prefix.to_owned(), style)));
            continue;
        }

        for word in paragraph.split_whitespace() {
            let word_len = word.chars().count();
            if current.is_empty() {
                if word_len <= avail {
                    current.push_str(word);
                } else {
                    let mut remaining = word;
                    while !remaining.is_empty() {
                        let take_bytes = prefix_byte_len(remaining, avail);
                        let (chunk, rest) = remaining.split_at(take_bytes);
                        lines.push(Line::from(Span::styled(format!("{prefix}{chunk}"), style)));
                        remaining = rest;
                        prefix = cont_prefix;
                        avail = width.saturating_sub(prefix.chars().count()).max(1);
                    }
                }
            } else if current.chars().count() + 1 + word_len <= avail {
                current.push(' ');
                current.push_str(word);
            } else {
                lines.push(Line::from(Span::styled(
                    format!("{prefix}{current}"),
                    style,
                )));
                current.clear();
                prefix = cont_prefix;
                avail = width.saturating_sub(prefix.chars().count()).max(1);
                if word_len <= avail {
                    current.push_str(word);
                } else {
                    let mut remaining = word;
                    while !remaining.is_empty() {
                        let take_bytes = prefix_byte_len(remaining, avail);
                        let (chunk, rest) = remaining.split_at(take_bytes);
                        lines.push(Line::from(Span::styled(format!("{prefix}{chunk}"), style)));
                        remaining = rest;
                        prefix = cont_prefix;
                        avail = width.saturating_sub(prefix.chars().count()).max(1);
                    }
                }
            }
        }

        if !current.is_empty() {
            lines.push(Line::from(Span::styled(
                format!("{prefix}{current}"),
                style,
            )));
        }
    }
}

fn prefix_byte_len(s: &str, max_chars: usize) -> usize {
    if max_chars == 0 {
        return s.chars().next().map(char::len_utf8).unwrap_or(0);
    }
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => idx,
        None => s.len(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::models::assignment::{
        AssignmentDetail, AssignmentView, RubricAssessment, RubricCriterion, RubricRating,
        RubricVisibility, SubmissionAttempt, SubmissionDetail, SubmissionSummary,
    };
    use crate::models::common::{ApiError, ApiErrorKind, Id};
    use crate::models::document::TextDocument;
    use crate::state::navigation::{NavEntry, Pane, Route, Scroll};

    use super::*;

    fn sample_entry() -> NavEntry {
        let mut entry = NavEntry::new(
            Route::Assignment {
                course: Id(101),
                assignment: Id(55),
            },
            chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap(),
        );
        entry.pane = Pane::Secondary;
        entry
    }

    fn base_detail() -> AssignmentDetail {
        AssignmentDetail {
            id: Id(55),
            assignment_group_id: Some(Id(1)),
            name: "Project Checkpoint".into(),
            description_html: None,
            #[cfg(feature = "mcp")]
            description_truncated: false,
            due_at: None,
            lock_at: None,
            unlock_at: None,
            points_possible: Some(100.0),
            locked_for_user: false,
            lock_explanation: None,
            submission: None,
            rubric: vec![RubricCriterion {
                id: "crit_1".into(),
                description: "Correctness".into(),
                long_description: Some("Program passes all test cases.".into()),
                points: Some(60.0),
                criterion_use_range: true,
                ratings: vec![
                    RubricRating {
                        id: "rate_full".into(),
                        description: "Exemplary".into(),
                        long_description: Some("All edge cases handled.".into()),
                        points: Some(60.0),
                    },
                    RubricRating {
                        id: "rate_part".into(),
                        description: "Partial".into(),
                        long_description: None,
                        points: Some(30.0),
                    },
                ],
            }],
            rubric_visibility: RubricVisibility {
                hide_points: false,
                hide_score_total: false,
            },
        }
    }

    fn render_to_text(width: u16, height: u16, view: &AssignmentView, entry: &NavEntry) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                render(frame, frame.area(), view, entry);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..height {
            for x in 0..width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn renders_separate_due_and_close_dates_and_missing_labels() {
        let mut detail = base_detail();
        detail.locked_for_user = true;
        detail.lock_explanation = Some("Past deadline".into());
        let view = AssignmentView {
            detail,
            description: TextDocument::from_plain_text("Desc", "Write a parser.").unwrap(),
            submission: Ok(SubmissionDetail {
                current: SubmissionSummary {
                    attempt: Some(1),
                    workflow_state: "unsubmitted".into(),
                    submitted_at: None,
                    graded_at: None,
                    score: None,
                    grade: None,
                    late: false,
                    missing: false,
                    excused: false,
                    grade_matches_current_submission: Some(true),
                },
                history: None,
                rubric_assessment: Vec::new(),
            }),
        };

        let text = render_to_text(120, 32, &view, &sample_entry());
        assert!(text.contains("Due: No due date"));
        assert!(text.contains("Closes: No close date"));
        assert!(text.contains("Locked: Past deadline"));
        assert!(text.contains("Points: 100 pts"));
        assert!(text.contains("Workflow: unsubmitted"));

        let due = chrono::Utc
            .with_ymd_and_hms(2026, 12, 20, 18, 0, 0)
            .unwrap();
        let close = chrono::Utc.with_ymd_and_hms(2026, 12, 22, 6, 0, 0).unwrap();
        let mut detail2 = base_detail();
        detail2.due_at = Some(due);
        detail2.lock_at = Some(close);
        let view2 = AssignmentView {
            detail: detail2,
            description: TextDocument::empty("Desc"),
            submission: Ok(SubmissionDetail {
                current: SubmissionSummary {
                    attempt: Some(1),
                    workflow_state: "submitted".into(),
                    submitted_at: Some(due),
                    graded_at: None,
                    score: None,
                    grade: None,
                    late: false,
                    missing: false,
                    excused: false,
                    grade_matches_current_submission: Some(true),
                },
                history: Some(Vec::new()),
                rubric_assessment: Vec::new(),
            }),
        };

        let text2 = render_to_text(120, 32, &view2, &sample_entry());
        assert!(text2.contains(&format!("Due: {}", format_local_timestamp(due))));
        assert!(text2.contains(&format!("Closes: {}", format_local_timestamp(close))));
    }

    #[test]
    fn distinguishes_history_none_vs_empty_and_warns_older_attempt_grade() {
        let mut view = AssignmentView {
            detail: base_detail(),
            description: TextDocument::from_plain_text("Desc", "Spec body.").unwrap(),
            submission: Ok(SubmissionDetail {
                current: SubmissionSummary {
                    attempt: Some(2),
                    workflow_state: "submitted".into(),
                    submitted_at: None,
                    graded_at: None,
                    score: Some(85.0),
                    grade: Some("B".into()),
                    late: true,
                    missing: false,
                    excused: false,
                    grade_matches_current_submission: Some(false),
                },
                history: None,
                rubric_assessment: Vec::new(),
            }),
        };

        let text_omitted = render_to_text(120, 32, &view, &sample_entry());
        assert!(text_omitted.contains("Warning: Grade reflects an older attempt"));
        assert!(text_omitted.contains("Flags: LATE"));
        assert!(text_omitted.contains("History: omitted by API"));
        assert!(!text_omitted.contains("History: empty"));

        if let Ok(sub) = &mut view.submission {
            sub.history = Some(Vec::new());
        }
        let text_empty = render_to_text(120, 32, &view, &sample_entry());
        assert!(text_empty.contains("History: empty (no attempts returned)"));
        assert!(!text_empty.contains("History: omitted by API"));

        if let Ok(sub) = &mut view.submission {
            sub.history = Some(vec![
                SubmissionAttempt {
                    attempt: Some(2),
                    workflow_state: "submitted".into(),
                    submitted_at: None,
                    graded_at: None,
                    score: None,
                    grade: None,
                    late: true,
                    missing: false,
                    excused: false,
                    grade_matches_current_submission: Some(false),
                },
                SubmissionAttempt {
                    attempt: Some(1),
                    workflow_state: "graded".into(),
                    submitted_at: None,
                    graded_at: None,
                    score: Some(85.0),
                    grade: Some("B".into()),
                    late: false,
                    missing: false,
                    excused: false,
                    grade_matches_current_submission: Some(true),
                },
            ]);
        }
        let text_attempts = render_to_text(120, 36, &view, &sample_entry());
        let pos_2 = text_attempts.find("Attempt #2 | submitted").unwrap();
        let pos_1 = text_attempts.find("Attempt #1 | graded").unwrap();
        assert!(pos_2 < pos_1, "attempts must stay in returned order");
    }

    #[test]
    fn joins_rubric_assessment_and_honors_hide_flags() {
        let mut detail = base_detail();
        let view = AssignmentView {
            detail: detail.clone(),
            description: TextDocument::from_plain_text("Desc", "Rubric test.").unwrap(),
            submission: Ok(SubmissionDetail {
                current: SubmissionSummary {
                    attempt: Some(1),
                    workflow_state: "graded".into(),
                    submitted_at: None,
                    graded_at: None,
                    score: Some(60.0),
                    grade: Some("60".into()),
                    late: false,
                    missing: false,
                    excused: false,
                    grade_matches_current_submission: Some(true),
                },
                history: Some(Vec::new()),
                rubric_assessment: vec![RubricAssessment {
                    criterion_id: "crit_1".into(),
                    rating_id: Some("rate_full".into()),
                    points: Some(60.0),
                    comments: Some("Great test coverage!".into()),
                }],
            }),
        };

        let text = render_to_text(120, 40, &view, &sample_entry());
        assert!(text.contains("Rubric total: 60 / 60 pts"));
        assert!(text.contains("Correctness (range) [60 pts]"));
        assert!(text.contains("[>] Exemplary (60 pts)"));
        assert!(text.contains("  - Partial (30 pts)"));
        assert!(text.contains("Assessed: 60 pts"));
        assert!(text.contains("Comment: Great test coverage!"));

        // Hide points and score total: keep criteria, ratings, match highlight, and comments.
        detail.rubric_visibility = RubricVisibility {
            hide_points: true,
            hide_score_total: true,
        };
        let hidden_view = AssignmentView {
            detail,
            description: view.description,
            submission: view.submission,
        };
        let hidden_text = render_to_text(120, 40, &hidden_view, &sample_entry());
        assert!(hidden_text.contains("Rubric total: hidden"));
        assert!(hidden_text.contains("Correctness (range)"));
        assert!(!hidden_text.contains("[60 pts]"));
        assert!(hidden_text.contains("[>] Exemplary"));
        assert!(!hidden_text.contains("Exemplary (60 pts)"));
        assert!(!hidden_text.contains("Partial (30 pts)"));
        assert!(!hidden_text.contains("Assessed: 60 pts"));
        assert!(hidden_text.contains("Comment: Great test coverage!"));
    }

    #[test]
    fn partial_permission_error_preserves_description_and_rubric() {
        let mut detail = base_detail();
        detail.submission = Some(SubmissionSummary {
            attempt: Some(1),
            workflow_state: "graded".into(),
            submitted_at: None,
            graded_at: None,
            score: Some(90.0),
            grade: Some("A-".into()),
            late: false,
            missing: false,
            excused: false,
            grade_matches_current_submission: Some(true),
        });
        let view = AssignmentView {
            detail,
            description: TextDocument::from_plain_text("Desc", "Full prompt stays visible.")
                .unwrap(),
            submission: Err(ApiError::new(
                ApiErrorKind::Permission,
                "cannot read submission history",
            )),
        };

        let mut entry = sample_entry();
        entry.scroll = [Scroll::default(), Scroll::default()];
        let text = render_to_text(156, 40, &view, &entry);
        assert!(text.contains("Full prompt stays visible."));
        assert!(text.contains(
            "Submission details unavailable (Permission): cannot read submission history"
        ));
        assert!(text.contains("Correctness (range) [60 pts]"));
        assert!(text.contains("Exemplary (60 pts)"));
        assert!(text.contains("Partial (30 pts)"));
    }
}
