#![allow(dead_code)] // Wired into state/reduce.rs and ui/grades.rs in Commit 5.

use crate::grade_calc::{self, CalcScratch};
use crate::limits;
use crate::models::common::Id;
use crate::models::grades::{
    DraftScore, GradeMode, GradeView, GradebookData, ScoreEditor, WhatIfGradebook,
};

/// Return the effective grade mode for `course` within the active tab.
/// Defaults to `GradeMode::GradedOnly` when no entry is stored.
pub fn course_mode(what_if: &WhatIfGradebook, course: Id) -> GradeMode {
    what_if
        .modes
        .get(&course)
        .copied()
        .unwrap_or(GradeMode::GradedOnly)
}

/// Set the grade mode for `course`, enforcing `limits::MAX_GRADE_MODES_PER_TAB` for new courses.
/// Updating an existing course entry remains allowed at capacity.
pub fn set_course_mode(
    what_if: &mut WhatIfGradebook,
    course: Id,
    mode: GradeMode,
) -> Result<GradeMode, &'static str> {
    if !what_if.modes.contains_key(&course)
        && what_if.modes.len() >= limits::MAX_GRADE_MODES_PER_TAB
    {
        return Err("course grade mode limit reached (16 max)");
    }
    what_if.modes.insert(course, mode);
    Ok(mode)
}

/// Store a validated What-If override, enforcing `limits::MAX_GRADE_OVERRIDES_PER_TAB` for new keys.
/// Updating an existing `(course, assignment)` entry remains allowed at capacity.
pub fn set_override(
    what_if: &mut WhatIfGradebook,
    course: Id,
    assignment: Id,
    value: f64,
) -> Result<(), &'static str> {
    if !value.is_finite() || value < 0.0 {
        return Err("score must be finite and nonnegative");
    }
    if value > limits::MAX_SCORE_VALUE {
        return Err("score exceeds 1,000,000");
    }
    let key = (course, assignment);
    if !what_if.overrides.contains_key(&key)
        && what_if.overrides.len() >= limits::MAX_GRADE_OVERRIDES_PER_TAB
    {
        return Err("what-if override limit reached (256 max)");
    }
    let normalized = if value == 0.0 { 0.0 } else { value };
    what_if.overrides.insert(key, normalized);
    Ok(())
}

/// Toggle `GradedOnly` <-> `AllEligible` for the loaded course and perform a full recalculation
/// of both `view.actual` and `view.projected`.
pub fn toggle_mode(
    what_if: &mut WhatIfGradebook,
    view: &mut GradeView,
) -> Result<GradeMode, &'static str> {
    let next = match course_mode(what_if, view.data.course) {
        GradeMode::GradedOnly => GradeMode::AllEligible,
        GradeMode::AllEligible => GradeMode::GradedOnly,
    };
    set_course_mode(what_if, view.data.course, next)?;
    rebuild_reports(what_if, view);
    Ok(next)
}

/// Open a score editor pre-filled with the committed override (if any) as a compact ASCII decimal
/// within `limits::MAX_SCORE_INPUT_ASCII_LEN` bytes.
pub fn open_editor(course: Id, assignment: Id, what_if: &WhatIfGradebook) -> ScoreEditor {
    let input = what_if
        .overrides
        .get(&(course, assignment))
        .copied()
        .map(format_override_input)
        .unwrap_or_default();
    ScoreEditor {
        course,
        assignment,
        input,
    }
}

/// Replace the editor input string and incrementally update the preview in `view.projected`.
///
/// Rejects non-ASCII, control characters, and inputs longer than 16 bytes without mutating
/// `editor.input` or `view.projected`. For bounded ASCII strings that fail numeric validation,
/// `editor.input` is updated, the last valid preview in `view.projected` is preserved, and an
/// inline error message is returned.
pub fn update_editor_input(
    editor: &mut ScoreEditor,
    new_input: String,
    what_if: &WhatIfGradebook,
    view: &mut GradeView,
) -> Result<Option<f64>, &'static str> {
    if editor.course != view.data.course {
        return Err("editor does not match active course");
    }
    if !new_input.is_ascii() {
        return Err("score must use ASCII characters");
    }
    if new_input.len() > limits::MAX_SCORE_INPUT_ASCII_LEN {
        return Err("score input exceeds 16 characters");
    }
    if new_input.bytes().any(|b| b.is_ascii_control()) {
        return Err("invalid score character");
    }
    editor.input = new_input;
    apply_editor_preview(editor, what_if, view)
}

/// Append one character to the editor input, respecting the 16-ASCII-character cap, and update
/// the live preview on valid input.
pub fn push_editor_char(
    editor: &mut ScoreEditor,
    ch: char,
    what_if: &WhatIfGradebook,
    view: &mut GradeView,
) -> Result<Option<f64>, &'static str> {
    if editor.course != view.data.course {
        return Err("editor does not match active course");
    }
    if !ch.is_ascii() {
        return Err("score must use ASCII characters");
    }
    if ch.is_ascii_control() {
        return Err("invalid score character");
    }
    if editor.input.len() >= limits::MAX_SCORE_INPUT_ASCII_LEN {
        return Err("score input exceeds 16 characters");
    }
    editor.input.push(ch);
    apply_editor_preview(editor, what_if, view)
}

/// Remove the last character from the editor input and update the live preview on valid input.
pub fn pop_editor_char(
    editor: &mut ScoreEditor,
    what_if: &WhatIfGradebook,
    view: &mut GradeView,
) -> Result<Option<f64>, &'static str> {
    if editor.course != view.data.course {
        return Err("editor does not match active course");
    }
    editor.input.pop();
    apply_editor_preview(editor, what_if, view)
}

/// Commit a valid editor draft into `what_if` (or remove the override when empty) and
/// incrementally update `view.projected`.
pub fn commit_editor(
    editor: ScoreEditor,
    what_if: &mut WhatIfGradebook,
    view: &mut GradeView,
) -> Result<Option<f64>, &'static str> {
    let parsed = grade_calc::parse_score_input(&editor.input)?;
    match parsed {
        Some(value) => set_override(what_if, editor.course, editor.assignment, value)?,
        None => {
            what_if
                .overrides
                .remove(&(editor.course, editor.assignment));
        }
    }
    if editor.course == view.data.course {
        refresh_assignment_group(editor.assignment, what_if, None, view);
    }
    Ok(parsed)
}

/// Discard any active draft and restore `view.projected` from committed `what_if` state.
pub fn cancel_editor(what_if: &WhatIfGradebook, view: &mut GradeView) {
    let mode = course_mode(what_if, view.data.course);
    view.projected = grade_calc::calculate(&view.data, mode, Some(what_if), None);
}

/// Remove a committed override if present and incrementally update `view.projected`.
/// Returns `true` when an override existed and was removed.
pub fn clear_override(
    course: Id,
    assignment: Id,
    what_if: &mut WhatIfGradebook,
    view: &mut GradeView,
) -> bool {
    let removed = what_if.overrides.remove(&(course, assignment)).is_some();
    if removed && course == view.data.course {
        refresh_assignment_group(assignment, what_if, None, view);
    }
    removed
}

/// Perform a full recalculation of `view.actual` (no overrides/draft) and `view.projected`
/// (with committed `what_if` overrides and no draft). Used on initial load, reload, mode toggle,
/// and tab restoration.
pub fn rebuild_reports(what_if: &WhatIfGradebook, view: &mut GradeView) {
    let mode = course_mode(what_if, view.data.course);
    view.actual = grade_calc::calculate(&view.data, mode, None, None);
    view.projected = grade_calc::calculate(&view.data, mode, Some(what_if), None);
}

fn apply_editor_preview(
    editor: &ScoreEditor,
    what_if: &WhatIfGradebook,
    view: &mut GradeView,
) -> Result<Option<f64>, &'static str> {
    let parsed = grade_calc::parse_score_input(&editor.input)?;
    let draft = DraftScore {
        assignment: editor.assignment,
        value: parsed,
    };
    refresh_assignment_group(editor.assignment, what_if, Some(draft), view);
    Ok(parsed)
}

fn refresh_assignment_group(
    assignment: Id,
    what_if: &WhatIfGradebook,
    draft: Option<DraftScore>,
    view: &mut GradeView,
) {
    let mode = course_mode(what_if, view.data.course);
    if view.projected.groups.len() == view.data.groups.len()
        && let Some(group_idx) = find_group_index(&view.data, assignment)
    {
        let mut scratch = CalcScratch::new();
        grade_calc::update_group_in_report(
            &view.data,
            group_idx,
            mode,
            Some(what_if),
            draft,
            &mut scratch,
            &mut view.projected,
        );
    } else {
        view.projected = grade_calc::calculate(&view.data, mode, Some(what_if), draft);
    }
}

fn find_group_index(data: &GradebookData, assignment: Id) -> Option<usize> {
    data.groups.iter().position(|group| {
        let start = group.rows.start.min(data.rows.len());
        let end = group.rows.end.min(data.rows.len());
        start < end
            && data.rows[start..end]
                .iter()
                .any(|row| row.assignment == assignment)
    })
}

fn format_override_input(value: f64) -> String {
    if !(0.0..=limits::MAX_SCORE_VALUE).contains(&value) {
        return String::new();
    }
    let normalized = if value == 0.0 { 0.0 } else { value };
    let mut formatted = format!("{normalized}");
    if formatted.len() > limits::MAX_SCORE_INPUT_ASCII_LEN {
        formatted.truncate(limits::MAX_SCORE_INPUT_ASCII_LEN);
    }
    if formatted.contains('.') {
        while formatted.ends_with('0') {
            formatted.pop();
        }
        if formatted.ends_with('.') {
            formatted.pop();
        }
    }
    if formatted.is_empty() {
        "0".to_owned()
    } else {
        formatted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::grades::{AggregatePolicy, DropRules, GradeGroup, GradeRow, Weighting};

    const COURSE: Id = Id(100);

    fn make_row(id: u64, possible: Option<f64>, score: Option<f64>, eligible: bool) -> GradeRow {
        GradeRow {
            assignment: Id(id),
            title: format!("Item {id}").into_boxed_str(),
            due_at: None,
            submitted_at: None,
            possible,
            score,
            excused: false,
            eligible,
            pending_review: false,
            status: "graded".into(),
        }
    }

    fn make_group(id: u64, weight_pct: f64, rows: std::ops::Range<usize>) -> GradeGroup {
        GradeGroup {
            id: Id(id),
            name: format!("Group {id}").into_boxed_str(),
            weight_pct,
            rules: DropRules::default(),
            rows,
        }
    }

    fn sample_view() -> GradeView {
        let mut g1 = make_group(1, 40.0, 0..3);
        g1.rules.lowest = 1;
        let g2 = make_group(2, 60.0, 3..5);
        let data = GradebookData {
            course: COURSE,
            weighting: Weighting::AssignmentGroups,
            aggregate: AggregatePolicy::Enabled,
            canvas_current_pct: None,
            canvas_final_pct: None,
            groups: vec![g1, g2],
            rows: vec![
                make_row(1, Some(10.0), Some(4.0), true),
                make_row(2, Some(20.0), Some(18.0), true),
                make_row(3, Some(10.0), None, true),
                make_row(4, Some(50.0), Some(40.0), true),
                make_row(5, Some(50.0), None, true),
            ],
        };
        let actual = grade_calc::calculate(&data, GradeMode::GradedOnly, None, None);
        let projected = actual.clone();
        GradeView {
            data,
            actual,
            projected,
        }
    }

    fn assert_approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-12,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn default_mode_and_toggle_recalculates_full_reports() {
        let mut view = sample_view();
        let mut wi = WhatIfGradebook::default();
        wi.overrides.insert((COURSE, Id(3)), 10.0);

        assert_eq!(course_mode(&wi, COURSE), GradeMode::GradedOnly);

        rebuild_reports(&wi, &mut view);
        assert_eq!(
            view.actual,
            grade_calc::calculate(&view.data, GradeMode::GradedOnly, None, None)
        );
        assert_eq!(
            view.projected,
            grade_calc::calculate(&view.data, GradeMode::GradedOnly, Some(&wi), None)
        );

        let toggled = toggle_mode(&mut wi, &mut view).expect("toggle to AllEligible");
        assert_eq!(toggled, GradeMode::AllEligible);
        assert_eq!(course_mode(&wi, COURSE), GradeMode::AllEligible);
        assert_eq!(
            view.actual,
            grade_calc::calculate(&view.data, GradeMode::AllEligible, None, None)
        );
        assert_eq!(
            view.projected,
            grade_calc::calculate(&view.data, GradeMode::AllEligible, Some(&wi), None)
        );

        let back = toggle_mode(&mut wi, &mut view).expect("toggle back to GradedOnly");
        assert_eq!(back, GradeMode::GradedOnly);
        assert_eq!(
            view.actual,
            grade_calc::calculate(&view.data, GradeMode::GradedOnly, None, None)
        );
        assert_eq!(
            view.projected,
            grade_calc::calculate(&view.data, GradeMode::GradedOnly, Some(&wi), None)
        );
    }

    #[test]
    fn live_preview_and_invalid_input_preserves_last_valid_preview() {
        let mut view = sample_view();
        let wi = WhatIfGradebook::default();
        let mut editor = open_editor(COURSE, Id(5), &wi);
        assert!(editor.input.is_empty());

        let v1 =
            update_editor_input(&mut editor, "45".to_owned(), &wi, &mut view).expect("valid input");
        assert_eq!(v1, Some(45.0));
        let expected_valid = grade_calc::calculate(
            &view.data,
            GradeMode::GradedOnly,
            Some(&wi),
            Some(DraftScore {
                assignment: Id(5),
                value: Some(45.0),
            }),
        );
        assert_eq!(view.projected, expected_valid);

        let err = update_editor_input(&mut editor, "45x".to_owned(), &wi, &mut view)
            .expect_err("invalid input should fail");
        assert!(!err.is_empty());
        assert_eq!(editor.input, "45x");
        assert_eq!(view.projected, expected_valid);

        let err_neg = update_editor_input(&mut editor, "-10".to_owned(), &wi, &mut view)
            .expect_err("negative should fail");
        assert!(!err_neg.is_empty());
        assert_eq!(view.projected, expected_valid);

        let err_cap = update_editor_input(&mut editor, "1000000.1".to_owned(), &wi, &mut view)
            .expect_err("over max value should fail");
        assert!(!err_cap.is_empty());
        assert_eq!(view.projected, expected_valid);

        // Clearing via empty string previews removing override / ungraded.
        let cleared = update_editor_input(&mut editor, String::new(), &wi, &mut view)
            .expect("empty input is valid");
        assert_eq!(cleared, None);
        assert_eq!(
            view.projected,
            grade_calc::calculate(
                &view.data,
                GradeMode::GradedOnly,
                Some(&wi),
                Some(DraftScore {
                    assignment: Id(5),
                    value: None,
                }),
            )
        );
    }

    #[test]
    fn push_pop_char_and_input_limits() {
        let mut view = sample_view();
        let wi = WhatIfGradebook::default();
        let mut editor = open_editor(COURSE, Id(5), &wi);

        assert_eq!(
            push_editor_char(&mut editor, '5', &wi, &mut view),
            Ok(Some(5.0))
        );
        assert_eq!(
            push_editor_char(&mut editor, '0', &wi, &mut view),
            Ok(Some(50.0))
        );
        let snap = view.projected.clone();

        // Non-ASCII rejected before mutating editor or preview.
        assert!(push_editor_char(&mut editor, 'é', &wi, &mut view).is_err());
        assert_eq!(editor.input, "50");
        assert_eq!(view.projected, snap);

        // Control char rejected before mutating editor or preview.
        assert!(push_editor_char(&mut editor, '\x1b', &wi, &mut view).is_err());
        assert_eq!(editor.input, "50");
        assert_eq!(view.projected, snap);

        // Fill up to exactly 16 ASCII chars ("50.0000000000000").
        assert_eq!(
            push_editor_char(&mut editor, '.', &wi, &mut view),
            Ok(Some(50.0))
        );
        while editor.input.len() < limits::MAX_SCORE_INPUT_ASCII_LEN {
            assert_eq!(
                push_editor_char(&mut editor, '0', &wi, &mut view),
                Ok(Some(50.0))
            );
        }
        assert_eq!(editor.input.len(), limits::MAX_SCORE_INPUT_ASCII_LEN);

        // 17th char rejected cleanly.
        assert!(push_editor_char(&mut editor, '1', &wi, &mut view).is_err());
        assert_eq!(editor.input.len(), limits::MAX_SCORE_INPUT_ASCII_LEN);

        // update_editor_input rejects >16 ASCII chars and non-ASCII before mutating.
        assert!(
            update_editor_input(&mut editor, "12345678901234567".to_owned(), &wi, &mut view)
                .is_err()
        );
        assert_eq!(editor.input.len(), limits::MAX_SCORE_INPUT_ASCII_LEN);
        assert!(update_editor_input(&mut editor, "50π".to_owned(), &wi, &mut view).is_err());
        assert_eq!(editor.input.len(), limits::MAX_SCORE_INPUT_ASCII_LEN);

        // Pop updates preview incrementally.
        assert_eq!(pop_editor_char(&mut editor, &wi, &mut view), Ok(Some(50.0)));
        assert_eq!(editor.input.len(), limits::MAX_SCORE_INPUT_ASCII_LEN - 1);
    }

    #[test]
    fn commit_cancel_clear_and_prefill() {
        let mut view = sample_view();
        let mut wi = WhatIfGradebook::default();

        // Commit a new override.
        let mut editor = open_editor(COURSE, Id(5), &wi);
        update_editor_input(&mut editor, "48.5".to_owned(), &wi, &mut view).unwrap();
        assert_eq!(commit_editor(editor, &mut wi, &mut view), Ok(Some(48.5)));
        assert_eq!(wi.overrides.get(&(COURSE, Id(5))), Some(&48.5));
        assert_eq!(
            view.projected,
            grade_calc::calculate(&view.data, GradeMode::GradedOnly, Some(&wi), None)
        );

        // Re-opening pre-fills the committed override cleanly.
        let mut reopened = open_editor(COURSE, Id(5), &wi);
        assert_eq!(reopened.input, "48.5");

        // Escape cancel restores committed projection.
        update_editor_input(&mut reopened, "10".to_owned(), &wi, &mut view).unwrap();
        assert_ne!(
            view.projected,
            grade_calc::calculate(&view.data, GradeMode::GradedOnly, Some(&wi), None)
        );
        cancel_editor(&wi, &mut view);
        assert_eq!(
            view.projected,
            grade_calc::calculate(&view.data, GradeMode::GradedOnly, Some(&wi), None)
        );
        assert_eq!(wi.overrides.get(&(COURSE, Id(5))), Some(&48.5));

        // Update existing override via commit.
        let mut edit2 = open_editor(COURSE, Id(5), &wi);
        update_editor_input(&mut edit2, "50".to_owned(), &wi, &mut view).unwrap();
        assert_eq!(commit_editor(edit2, &mut wi, &mut view), Ok(Some(50.0)));
        assert_eq!(wi.overrides.get(&(COURSE, Id(5))), Some(&50.0));

        // Empty commit clears existing override.
        let mut edit_clear = open_editor(COURSE, Id(5), &wi);
        update_editor_input(&mut edit_clear, "   ".to_owned(), &wi, &mut view).unwrap();
        assert_eq!(commit_editor(edit_clear, &mut wi, &mut view), Ok(None));
        assert!(!wi.overrides.contains_key(&(COURSE, Id(5))));
        assert_eq!(view.projected, view.actual);

        // Delete outside editor clears override and returns true only when present.
        assert!(!clear_override(COURSE, Id(5), &mut wi, &mut view));
        let mut edit3 = open_editor(COURSE, Id(3), &wi);
        update_editor_input(&mut edit3, "9.5".to_owned(), &wi, &mut view).unwrap();
        commit_editor(edit3, &mut wi, &mut view).unwrap();
        assert!(clear_override(COURSE, Id(3), &mut wi, &mut view));
        assert!(!wi.overrides.contains_key(&(COURSE, Id(3))));
        assert_eq!(view.projected, view.actual);
    }

    #[test]
    fn override_cap_blocks_new_key_allows_edit_and_delete() {
        let mut view = sample_view();
        let mut wi = WhatIfGradebook::default();
        for idx in 1..=limits::MAX_GRADE_OVERRIDES_PER_TAB {
            set_override(&mut wi, COURSE, Id(idx as u64), 10.0).expect("insert within cap");
        }
        assert_eq!(wi.overrides.len(), limits::MAX_GRADE_OVERRIDES_PER_TAB);

        // New distinct key is rejected.
        let mut new_editor = open_editor(COURSE, Id(999), &wi);
        update_editor_input(&mut new_editor, "25".to_owned(), &wi, &mut view).unwrap();
        assert!(commit_editor(new_editor, &mut wi, &mut view).is_err());
        assert_eq!(wi.overrides.len(), limits::MAX_GRADE_OVERRIDES_PER_TAB);
        assert!(!wi.overrides.contains_key(&(COURSE, Id(999))));

        // Editing an existing key remains allowed at capacity.
        let mut existing = open_editor(COURSE, Id(5), &wi);
        update_editor_input(&mut existing, "42".to_owned(), &wi, &mut view).unwrap();
        assert_eq!(commit_editor(existing, &mut wi, &mut view), Ok(Some(42.0)));
        assert_eq!(wi.overrides.get(&(COURSE, Id(5))), Some(&42.0));
        assert_eq!(wi.overrides.len(), limits::MAX_GRADE_OVERRIDES_PER_TAB);

        // Deleting an existing key remains allowed and frees a slot.
        assert!(clear_override(COURSE, Id(5), &mut wi, &mut view));
        assert_eq!(wi.overrides.len(), limits::MAX_GRADE_OVERRIDES_PER_TAB - 1);

        let mut now_fits = open_editor(COURSE, Id(999), &wi);
        update_editor_input(&mut now_fits, "25".to_owned(), &wi, &mut view).unwrap();
        assert_eq!(commit_editor(now_fits, &mut wi, &mut view), Ok(Some(25.0)));
        assert_eq!(wi.overrides.len(), limits::MAX_GRADE_OVERRIDES_PER_TAB);
    }

    #[test]
    fn mode_cap_blocks_new_course_allows_toggling_existing() {
        let mut view = sample_view();
        let mut wi = WhatIfGradebook::default();
        for idx in 1..=limits::MAX_GRADE_MODES_PER_TAB {
            set_course_mode(&mut wi, Id(idx as u64), GradeMode::AllEligible)
                .expect("mode insert within cap");
        }
        assert_eq!(wi.modes.len(), limits::MAX_GRADE_MODES_PER_TAB);

        // Course 100 is not in modes yet, so toggling it must fail.
        assert!(toggle_mode(&mut wi, &mut view).is_err());
        assert_eq!(course_mode(&wi, COURSE), GradeMode::GradedOnly);
        assert_eq!(wi.modes.len(), limits::MAX_GRADE_MODES_PER_TAB);

        // Toggling an existing course remains allowed at capacity.
        view.data.course = Id(1);
        assert_eq!(toggle_mode(&mut wi, &mut view), Ok(GradeMode::GradedOnly));
        assert_eq!(course_mode(&wi, Id(1)), GradeMode::GradedOnly);
        assert_eq!(toggle_mode(&mut wi, &mut view), Ok(GradeMode::AllEligible));
        assert_eq!(course_mode(&wi, Id(1)), GradeMode::AllEligible);
        assert_eq!(wi.modes.len(), limits::MAX_GRADE_MODES_PER_TAB);
    }

    #[test]
    fn incremental_updates_match_full_calculate_and_rebuild_restores() {
        let mut view = sample_view();
        let mut wi = WhatIfGradebook::default();
        wi.overrides.insert((COURSE, Id(3)), 10.0);
        rebuild_reports(&wi, &mut view);

        // Incrementally edit group 0 (assignment 1) to beat the drop rule.
        let mut editor = open_editor(COURSE, Id(1), &wi);
        update_editor_input(&mut editor, "10".to_owned(), &wi, &mut view).unwrap();
        let full = grade_calc::calculate(
            &view.data,
            GradeMode::GradedOnly,
            Some(&wi),
            Some(DraftScore {
                assignment: Id(1),
                value: Some(10.0),
            }),
        );
        assert_eq!(view.projected.groups, full.groups);
        assert_approx(view.projected.percent.unwrap(), full.percent.unwrap());

        // Commit, simulate reload with fresh unprojected view, then rebuild_reports.
        commit_editor(editor, &mut wi, &mut view).unwrap();
        let mut reloaded = sample_view();
        rebuild_reports(&wi, &mut reloaded);
        assert_eq!(reloaded.actual, view.actual);
        assert_eq!(reloaded.projected.groups, view.projected.groups);
        assert_approx(
            reloaded.projected.percent.unwrap(),
            view.projected.percent.unwrap(),
        );
    }

    #[test]
    fn prefill_formats_edge_values_within_ascii_cap() {
        let mut wi = WhatIfGradebook::default();
        wi.overrides.insert((COURSE, Id(1)), 0.0);
        wi.overrides.insert((COURSE, Id(2)), 100.0);
        wi.overrides.insert((COURSE, Id(3)), 1_000_000.0);
        wi.overrides.insert((COURSE, Id(4)), 1.0 / 3.0);
        wi.overrides.insert((COURSE, Id(5)), 0.0000000000000001);

        assert_eq!(open_editor(COURSE, Id(1), &wi).input, "0");
        assert_eq!(open_editor(COURSE, Id(2), &wi).input, "100");
        assert_eq!(open_editor(COURSE, Id(3), &wi).input, "1000000");

        let third = open_editor(COURSE, Id(4), &wi).input;
        assert!(third.is_ascii() && third.len() <= limits::MAX_SCORE_INPUT_ASCII_LEN);
        assert!(grade_calc::parse_score_input(&third).is_ok());

        let tiny = open_editor(COURSE, Id(5), &wi).input;
        assert!(tiny.is_ascii() && tiny.len() <= limits::MAX_SCORE_INPUT_ASCII_LEN);
        assert_eq!(grade_calc::parse_score_input(&tiny), Ok(Some(0.0)));
    }
}
