#![allow(dead_code)] // Helpers wired into state/grades.rs in Commit 5.

use std::cmp::Ordering;

use crate::limits;
use crate::models::common::Id;
use crate::models::grades::{
    AggregatePolicy, DraftScore, DropRules, GradeMode, GradeReport, GradeRow, GradebookData,
    GroupResult, Weighting, WhatIfGradebook,
};

/// Reusable scratch buffers for group drop-rule calculations.
/// Bounded by the active gradebook size (at most 2,048 assignments across 128 groups).
#[derive(Default)]
pub(crate) struct CalcScratch {
    candidates: Vec<Candidate>,
    survivors: Vec<Candidate>,
    order: Vec<usize>,
    kept: Vec<usize>,
    selected: Vec<bool>,
}

impl CalcScratch {
    pub(crate) fn new() -> Self {
        Self::default()
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    orig_idx: usize,
    id: Id,
    score: f64,
    possible: f64,
}

/// Parse a user-entered What-If score string.
///
/// - Empty or whitespace-only input (within length cap) returns `Ok(None)` to clear an override.
/// - Accepts finite, nonnegative ASCII decimal numbers up to `limits::MAX_SCORE_VALUE` (1,000,000).
/// - Rejects non-ASCII input, inputs longer than `limits::MAX_SCORE_INPUT_ASCII_LEN` (16) bytes,
///   signs, scientific notation, NaN, infinities, negative values, and values above 1,000,000.
pub fn parse_score_input(input: &str) -> Result<Option<f64>, &'static str> {
    if !input.is_ascii() {
        return Err("score must use ASCII characters");
    }
    if input.len() > limits::MAX_SCORE_INPUT_ASCII_LEN {
        return Err("score input exceeds 16 characters");
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('-') {
        return Err("score cannot be negative");
    }
    if trimmed.starts_with('+') {
        return Err("score must be a nonnegative decimal");
    }

    let mut digits = 0usize;
    let mut dots = 0usize;
    for b in trimmed.bytes() {
        match b {
            b'0'..=b'9' => digits += 1,
            b'.' => {
                dots += 1;
                if dots > 1 {
                    return Err("invalid score");
                }
            }
            _ => return Err("invalid score"),
        }
    }
    if digits == 0 {
        return Err("invalid score");
    }

    let value = trimmed.parse::<f64>().map_err(|_| "invalid score")?;
    if !value.is_finite() {
        return Err("invalid score");
    }
    if value < 0.0 {
        return Err("score cannot be negative");
    }
    if value > limits::MAX_SCORE_VALUE {
        return Err("score exceeds 1,000,000");
    }
    Ok(Some(normalize_zero(value)))
}

/// Calculate full group and course grade totals for the given mode, overrides, and optional draft.
pub fn calculate(
    data: &GradebookData,
    mode: GradeMode,
    overrides: Option<&WhatIfGradebook>,
    draft: Option<DraftScore>,
) -> GradeReport {
    let mut scratch = CalcScratch::new();
    let mut groups = Vec::with_capacity(data.groups.len().min(limits::MAX_GRADE_GROUPS));
    for group_idx in 0..data.groups.len() {
        let mut result = GroupResult {
            id: data.groups[group_idx].id,
            earned: 0.0,
            possible: 0.0,
            percent: None,
            dropped: Vec::new(),
        };
        recalculate_group(
            data,
            group_idx,
            mode,
            overrides,
            draft,
            &mut scratch,
            &mut result,
        );
        groups.push(result);
    }
    let percent = fold_course_percent(data, &groups);
    GradeReport { percent, groups }
}

/// Recalculate a single group in place using reusable scratch buffers.
pub(crate) fn recalculate_group(
    data: &GradebookData,
    group_idx: usize,
    mode: GradeMode,
    overrides: Option<&WhatIfGradebook>,
    draft: Option<DraftScore>,
    scratch: &mut CalcScratch,
    out: &mut GroupResult,
) {
    let group = &data.groups[group_idx];
    out.id = group.id;
    out.earned = 0.0;
    out.possible = 0.0;
    out.percent = None;
    out.dropped.clear();

    scratch.candidates.clear();
    scratch.survivors.clear();
    scratch.order.clear();
    scratch.kept.clear();
    scratch.selected.clear();

    let start = group.rows.start.min(data.rows.len());
    let end = group.rows.end.min(data.rows.len());
    if start >= end {
        return;
    }

    let mut fixed_earned = 0.0_f64;
    let mut fixed_possible = 0.0_f64;

    for row in &data.rows[start..end] {
        let Some((score, possible)) = select_row_score(data.course, row, mode, overrides, draft)
        else {
            continue;
        };

        if is_protected(&group.rules, row.assignment) {
            fixed_earned += score;
            fixed_possible += possible;
        } else {
            let orig_idx = scratch.candidates.len();
            scratch.candidates.push(Candidate {
                orig_idx,
                id: row.assignment,
                score,
                possible,
            });
        }
    }

    let droppable_count = scratch.candidates.len();
    let drop_lowest = usize::from(group.rules.lowest).min(droppable_count.saturating_sub(1));
    let drop_highest =
        if drop_lowest.saturating_add(usize::from(group.rules.highest)) >= droppable_count {
            0
        } else {
            usize::from(group.rules.highest)
        };

    // Phase 1: drop lowest (maximize earned / possible).
    if drop_lowest > 0 {
        let keep_after_lowest = droppable_count - drop_lowest;
        select_phase(
            &scratch.candidates,
            fixed_earned,
            fixed_possible,
            keep_after_lowest,
            true,
            &mut scratch.order,
            &mut scratch.kept,
        );
        for &idx in &scratch.kept {
            scratch.survivors.push(scratch.candidates[idx]);
        }
    } else {
        scratch.survivors.extend_from_slice(&scratch.candidates);
    }

    // Phase 2: drop highest (minimize earned / possible) from lowest-phase survivors.
    let survivor_count = scratch.survivors.len();
    if drop_highest > 0 && survivor_count > 0 {
        let keep_after_highest = survivor_count.saturating_sub(drop_highest);
        select_phase(
            &scratch.survivors,
            fixed_earned,
            fixed_possible,
            keep_after_highest,
            false,
            &mut scratch.order,
            &mut scratch.kept,
        );
    } else {
        scratch.kept.clear();
        scratch.kept.extend(0..survivor_count);
    }

    scratch.selected.resize(droppable_count, false);
    for &surv_idx in &scratch.kept {
        let orig_idx = scratch.survivors[surv_idx].orig_idx;
        scratch.selected[orig_idx] = true;
    }

    let mut earned = fixed_earned;
    let mut possible = fixed_possible;
    for (idx, candidate) in scratch.candidates.iter().enumerate() {
        if scratch.selected[idx] {
            earned += candidate.score;
            possible += candidate.possible;
        } else {
            out.dropped.push(candidate.id);
        }
    }
    out.dropped.sort_unstable();

    out.earned = normalize_zero(earned);
    out.possible = normalize_zero(possible);
    out.percent = if out.possible > 0.0 {
        Some(100.0 * out.earned / out.possible)
    } else {
        None
    };
}

/// Fold cached per-group results into the course-level percentage.
pub(crate) fn fold_course_percent(data: &GradebookData, groups: &[GroupResult]) -> Option<f64> {
    if data.aggregate != AggregatePolicy::Enabled {
        return None;
    }

    match data.weighting {
        Weighting::Points => {
            let mut total_earned = 0.0_f64;
            let mut total_possible = 0.0_f64;
            for group in groups {
                total_earned += group.earned;
                total_possible += group.possible;
            }
            if total_possible > 0.0 {
                Some(100.0 * total_earned / total_possible)
            } else {
                None
            }
        }
        Weighting::AssignmentGroups => {
            let mut weighted_num = 0.0_f64;
            let mut total_weight = 0.0_f64;
            for (meta, result) in data.groups.iter().zip(groups.iter()) {
                if result.possible > 0.0 && meta.weight_pct.is_finite() && meta.weight_pct > 0.0 {
                    weighted_num += meta.weight_pct * result.earned / result.possible;
                    total_weight += meta.weight_pct;
                }
            }
            if total_weight == 0.0 {
                None
            } else if total_weight < 100.0 {
                Some(100.0 * weighted_num / total_weight)
            } else {
                Some(weighted_num)
            }
        }
    }
}

/// Incrementally recalculate one group inside an existing report and refold the course total.
pub(crate) fn update_group_in_report(
    data: &GradebookData,
    group_idx: usize,
    mode: GradeMode,
    overrides: Option<&WhatIfGradebook>,
    draft: Option<DraftScore>,
    scratch: &mut CalcScratch,
    report: &mut GradeReport,
) {
    if group_idx >= data.groups.len() || group_idx >= report.groups.len() {
        return;
    }
    recalculate_group(
        data,
        group_idx,
        mode,
        overrides,
        draft,
        scratch,
        &mut report.groups[group_idx],
    );
    report.percent = fold_course_percent(data, &report.groups);
}

#[inline]
fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

#[inline]
fn sanitize_nonneg_finite(value: f64) -> Option<f64> {
    if value.is_finite() && value >= 0.0 {
        Some(normalize_zero(value))
    } else {
        None
    }
}

#[inline]
fn is_protected(rules: &DropRules, id: Id) -> bool {
    rules.never_drop.contains(&id)
}

fn select_row_score(
    course: Id,
    row: &GradeRow,
    mode: GradeMode,
    overrides: Option<&WhatIfGradebook>,
    draft: Option<DraftScore>,
) -> Option<(f64, f64)> {
    if !row.eligible || row.excused {
        return None;
    }

    let possible = row.possible.and_then(sanitize_nonneg_finite).unwrap_or(0.0);

    // Precedence: valid draft > committed override > visible actual score.
    // A draft with value == None previews clearing the committed override.
    let mut cleared_by_draft = false;
    let mut chosen_hypothetical: Option<f64> = None;

    if let Some(d) = draft
        && d.assignment == row.assignment
    {
        match d.value {
            None => cleared_by_draft = true,
            Some(v) => {
                if let Some(valid) = sanitize_nonneg_finite(v) {
                    chosen_hypothetical = Some(valid);
                }
            }
        }
    }

    if chosen_hypothetical.is_none()
        && !cleared_by_draft
        && let Some(ov) = overrides.and_then(|book| book.overrides.get(&(course, row.assignment)))
        && let Some(valid) = sanitize_nonneg_finite(*ov)
    {
        chosen_hypothetical = Some(valid);
    }

    if let Some(score) = chosen_hypothetical {
        return Some((score, possible));
    }

    let actual = row.score.and_then(sanitize_nonneg_finite);
    match mode {
        GradeMode::GradedOnly => {
            if row.pending_review {
                None
            } else {
                actual.map(|score| (score, possible))
            }
        }
        GradeMode::AllEligible => Some((actual.unwrap_or(0.0), possible)),
    }
}

#[inline]
fn residual(c: &Candidate, q: f64) -> f64 {
    normalize_zero(c.score - q * c.possible)
}

/// Ordering where `Ordering::Less` means `a` is preferred over `b`.
#[inline]
fn cmp_candidate_for_q(a: &Candidate, b: &Candidate, q: f64, maximize: bool) -> Ordering {
    let ra = residual(a, q);
    let rb = residual(b, q);
    let ord = if maximize {
        rb.total_cmp(&ra)
    } else {
        ra.total_cmp(&rb)
    };
    ord.then_with(|| a.id.cmp(&b.id))
}

#[inline]
fn cmp_candidate_by_score(a: &Candidate, b: &Candidate, maximize: bool) -> Ordering {
    let ord = if maximize {
        b.score.total_cmp(&a.score)
    } else {
        a.score.total_cmp(&b.score)
    };
    ord.then_with(|| a.id.cmp(&b.id))
}

/// Select `keep` indices from `candidates` using fixed-cardinality parametric bisection.
///
/// Reuses `order` and writes the selected candidate indices into `kept`.
fn select_phase(
    candidates: &[Candidate],
    fixed_earned: f64,
    fixed_possible: f64,
    keep: usize,
    maximize: bool,
    order: &mut Vec<usize>,
    kept: &mut Vec<usize>,
) {
    kept.clear();
    let len = candidates.len();
    if keep == 0 || len == 0 {
        return;
    }
    if keep >= len {
        kept.extend(0..len);
        return;
    }

    order.clear();
    order.extend(0..len);

    let has_pos_candidate = candidates.iter().any(|c| c.possible > 0.0);
    let has_any_positive = fixed_possible > 0.0 || has_pos_candidate;

    if !has_any_positive {
        // All-zero-point phase: rank by earned points, preferring lower assignment IDs on ties.
        order.select_nth_unstable_by(keep - 1, |&ia, &ib| {
            cmp_candidate_by_score(&candidates[ia], &candidates[ib], maximize)
        });
        kept.extend_from_slice(&order[..keep]);
        return;
    }

    // Compute a safe ratio upper bound across all participating rows.
    let total_earned = fixed_earned + candidates.iter().map(|c| c.score).sum::<f64>();
    let min_denom = if fixed_possible > 0.0 {
        fixed_possible
    } else {
        candidates
            .iter()
            .filter(|c| c.possible > 0.0)
            .map(|c| c.possible)
            .fold(f64::INFINITY, f64::min)
    };
    let mut lo = 0.0_f64;
    let mut hi = if min_denom > 0.0 && min_denom.is_finite() {
        let raw = total_earned / min_denom;
        if raw.is_finite() {
            raw
        } else {
            f64::MAX * 0.25
        }
    } else {
        0.0
    };

    if hi > lo {
        for _ in 0..limits::MAX_DROP_BISECTION_ITERS {
            let mid = lo + (hi - lo) * 0.5;
            if mid == lo || mid == hi {
                break;
            }
            let total_res = select_for_q(
                candidates,
                fixed_earned,
                fixed_possible,
                keep,
                mid,
                maximize,
                has_pos_candidate,
                order,
            );
            if maximize {
                if total_res >= 0.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            } else if total_res <= 0.0 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
    }

    let final_q = if maximize { lo } else { hi };
    select_for_q(
        candidates,
        fixed_earned,
        fixed_possible,
        keep,
        final_q,
        maximize,
        has_pos_candidate,
        order,
    );
    kept.extend_from_slice(&order[..keep]);

    // Dinkelbach snap: evaluate once at the exact achieved ratio to eliminate 1-ULP
    // residual skew on exact rational ties (e.g. 10/10 vs 20/20).
    if let Some(achieved) = selection_ratio(candidates, fixed_earned, fixed_possible, kept)
        && achieved.is_finite()
        && achieved >= 0.0
        && achieved != final_q
    {
        select_for_q(
            candidates,
            fixed_earned,
            fixed_possible,
            keep,
            achieved,
            maximize,
            has_pos_candidate,
            order,
        );
        if let Some(snapped_ratio) =
            selection_ratio(candidates, fixed_earned, fixed_possible, &order[..keep])
        {
            let keep_snapped = if maximize {
                snapped_ratio >= achieved
            } else {
                snapped_ratio <= achieved
            };
            if keep_snapped {
                kept.clear();
                kept.extend_from_slice(&order[..keep]);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn select_for_q(
    candidates: &[Candidate],
    fixed_earned: f64,
    fixed_possible: f64,
    keep: usize,
    q: f64,
    maximize: bool,
    has_pos_candidate: bool,
    order: &mut [usize],
) -> f64 {
    order.select_nth_unstable_by(keep - 1, |&ia, &ib| {
        cmp_candidate_for_q(&candidates[ia], &candidates[ib], q, maximize)
    });

    let mut chosen_possible = fixed_possible;
    for &idx in &order[..keep] {
        chosen_possible += candidates[idx].possible;
    }

    // Require a positive retained denominator whenever feasible.
    if chosen_possible == 0.0 && has_pos_candidate {
        let mut worst_pos = 0usize;
        for pos in 1..keep {
            if cmp_candidate_for_q(
                &candidates[order[pos]],
                &candidates[order[worst_pos]],
                q,
                maximize,
            ) == Ordering::Greater
            {
                worst_pos = pos;
            }
        }

        let mut best_pos_candidate: Option<usize> = None;
        for pos in keep..order.len() {
            let cand = &candidates[order[pos]];
            if cand.possible > 0.0 {
                match best_pos_candidate {
                    None => best_pos_candidate = Some(pos),
                    Some(cur) => {
                        if cmp_candidate_for_q(cand, &candidates[order[cur]], q, maximize)
                            == Ordering::Less
                        {
                            best_pos_candidate = Some(pos);
                        }
                    }
                }
            }
        }

        if let Some(swap_in) = best_pos_candidate {
            order.swap(worst_pos, swap_in);
        }
    }

    let fixed_residual = normalize_zero(fixed_earned - q * fixed_possible);
    let mut total_residual = fixed_residual;
    for &idx in &order[..keep] {
        total_residual += residual(&candidates[idx], q);
    }
    total_residual
}

fn selection_ratio(
    candidates: &[Candidate],
    fixed_earned: f64,
    fixed_possible: f64,
    chosen: &[usize],
) -> Option<f64> {
    let mut earned = fixed_earned;
    let mut possible = fixed_possible;
    for &idx in chosen {
        earned += candidates[idx].score;
        possible += candidates[idx].possible;
    }
    if possible > 0.0 {
        Some(earned / possible)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::grades::GradeGroup;

    const COURSE: Id = Id(1);

    fn row(id: u64, possible: Option<f64>, score: Option<f64>) -> GradeRow {
        GradeRow {
            assignment: Id(id),
            title: format!("A{id}").into_boxed_str(),
            due_at: None,
            submitted_at: None,
            possible,
            score,
            excused: false,
            eligible: true,
            pending_review: false,
            status: Box::from(""),
        }
    }

    fn group(id: u64, weight_pct: f64, rows: std::ops::Range<usize>) -> GradeGroup {
        GradeGroup {
            id: Id(id),
            name: format!("G{id}").into_boxed_str(),
            weight_pct,
            rules: DropRules::default(),
            rows,
        }
    }

    fn book(
        weighting: Weighting,
        aggregate: AggregatePolicy,
        groups: Vec<GradeGroup>,
        rows: Vec<GradeRow>,
    ) -> GradebookData {
        GradebookData {
            course: COURSE,
            weighting,
            aggregate,
            canvas_current_pct: None,
            canvas_final_pct: None,
            groups,
            rows,
        }
    }

    fn assert_approx(actual: f64, expected: f64, tol: f64) {
        assert!(
            (actual - expected).abs() <= tol,
            "expected {expected}, got {actual} (diff {})",
            (actual - expected).abs()
        );
    }

    #[test]
    fn explicit_zero_vs_missing_in_both_modes() {
        let rows = vec![
            row(1, Some(10.0), Some(0.0)),  // explicitly graded zero
            row(2, Some(10.0), None),       // ungraded / missing
            row(3, Some(10.0), Some(10.0)), // graded full
        ];
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![group(1, 100.0, 0..3)],
            rows,
        );

        let graded = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_approx(graded.groups[0].earned, 10.0, 1e-12);
        assert_approx(graded.groups[0].possible, 20.0, 1e-12);
        assert_approx(graded.percent.unwrap(), 50.0, 1e-12);

        let all = calculate(&data, GradeMode::AllEligible, None, None);
        assert_approx(all.groups[0].earned, 10.0, 1e-12);
        assert_approx(all.groups[0].possible, 30.0, 1e-12);
        assert_approx(all.percent.unwrap(), 100.0 / 3.0, 1e-12);
    }

    #[test]
    fn pending_review_and_hypothetical_override() {
        let mut pending = row(1, Some(10.0), Some(8.0));
        pending.pending_review = true;
        let graded_row = row(2, Some(10.0), Some(10.0));
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![group(1, 100.0, 0..2)],
            vec![pending, graded_row],
        );

        // GradedOnly treats actual pending_review score as absent.
        let graded = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_approx(graded.groups[0].earned, 10.0, 1e-12);
        assert_approx(graded.groups[0].possible, 10.0, 1e-12);
        assert_approx(graded.percent.unwrap(), 100.0, 1e-12);

        // AllEligible uses visible actual score (8/10) when present.
        let all = calculate(&data, GradeMode::AllEligible, None, None);
        assert_approx(all.groups[0].earned, 18.0, 1e-12);
        assert_approx(all.groups[0].possible, 20.0, 1e-12);
        assert_approx(all.percent.unwrap(), 90.0, 1e-12);

        // Explicit hypothetical override participates even in GradedOnly.
        let mut wi = WhatIfGradebook::default();
        wi.overrides.insert((COURSE, Id(1)), 6.0);
        let with_ov = calculate(&data, GradeMode::GradedOnly, Some(&wi), None);
        assert_approx(with_ov.groups[0].earned, 16.0, 1e-12);
        assert_approx(with_ov.groups[0].possible, 20.0, 1e-12);
        assert_approx(with_ov.percent.unwrap(), 80.0, 1e-12);
    }

    #[test]
    fn draft_clears_override_and_falls_back_to_actual() {
        let rows = vec![row(1, Some(10.0), Some(7.0)), row(2, Some(10.0), Some(9.0))];
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![group(1, 100.0, 0..2)],
            rows,
        );

        let mut wi = WhatIfGradebook::default();
        wi.overrides.insert((COURSE, Id(1)), 2.0);

        // Committed override applies.
        let committed = calculate(&data, GradeMode::GradedOnly, Some(&wi), None);
        assert_approx(committed.percent.unwrap(), 55.0, 1e-12);

        // Draft with value None previews clearing the override -> actual 7/10 returns.
        let cleared = calculate(
            &data,
            GradeMode::GradedOnly,
            Some(&wi),
            Some(DraftScore {
                assignment: Id(1),
                value: None,
            }),
        );
        assert_approx(cleared.percent.unwrap(), 80.0, 1e-12);

        // Draft with valid Some(v) takes precedence over override.
        let drafted = calculate(
            &data,
            GradeMode::GradedOnly,
            Some(&wi),
            Some(DraftScore {
                assignment: Id(1),
                value: Some(10.0),
            }),
        );
        assert_approx(drafted.percent.unwrap(), 95.0, 1e-12);

        // Invalid draft (NaN, inf, negative) is safely ignored -> override stays active.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -3.0] {
            let ignored = calculate(
                &data,
                GradeMode::GradedOnly,
                Some(&wi),
                Some(DraftScore {
                    assignment: Id(1),
                    value: Some(bad),
                }),
            );
            assert_approx(ignored.percent.unwrap(), 55.0, 1e-12);
        }

        // Invalid committed override is safely ignored -> actual score is used.
        wi.overrides.insert((COURSE, Id(1)), -1.0);
        let ignored_ov = calculate(&data, GradeMode::GradedOnly, Some(&wi), None);
        assert_approx(ignored_ov.percent.unwrap(), 80.0, 1e-12);
    }

    #[test]
    fn extra_credit_and_unknown_possible() {
        let rows = vec![
            row(1, Some(100.0), Some(115.0)), // > points possible
            row(2, None, Some(5.0)),          // unknown possible counts as 0.0
            row(3, Some(0.0), Some(2.0)),     // zero-point extra credit
        ];
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![group(1, 50.0, 0..1), group(2, 50.0, 1..3)],
            rows,
        );

        let report = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_approx(report.groups[0].earned, 115.0, 1e-12);
        assert_approx(report.groups[0].possible, 100.0, 1e-12);
        assert_approx(report.groups[0].percent.unwrap(), 115.0, 1e-12);
        assert_approx(report.groups[1].earned, 7.0, 1e-12);
        assert_approx(report.groups[1].possible, 0.0, 1e-12);
        assert_eq!(report.groups[1].percent, None);
        // Points mode includes zero-point earned credit in numerator.
        assert_approx(report.percent.unwrap(), 122.0, 1e-12);
    }

    #[test]
    fn eligibility_and_excused_rows_are_excluded() {
        let mut ineligible = row(1, Some(100.0), Some(0.0));
        ineligible.eligible = false;
        let mut excused = row(2, Some(100.0), Some(0.0));
        excused.excused = true;
        let valid = row(3, Some(20.0), Some(18.0));

        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![group(1, 100.0, 0..3)],
            vec![ineligible, excused, valid],
        );

        let report = calculate(&data, GradeMode::AllEligible, None, None);
        assert_approx(report.groups[0].earned, 18.0, 1e-12);
        assert_approx(report.groups[0].possible, 20.0, 1e-12);
        assert_approx(report.percent.unwrap(), 90.0, 1e-12);
    }

    #[test]
    fn weighted_totals_for_w_0_70_100_110() {
        // W = 0 (only zero-possible groups have weight)
        let d0 = book(
            Weighting::AssignmentGroups,
            AggregatePolicy::Enabled,
            vec![group(1, 50.0, 0..1), group(2, 0.0, 1..2)],
            vec![row(1, Some(10.0), None), row(2, Some(10.0), Some(8.0))],
        );
        assert_eq!(
            calculate(&d0, GradeMode::GradedOnly, None, None).percent,
            None
        );

        // W = 70: 30% * 90% + 40% * 80% = 59, scaled by 100/70
        let d70 = book(
            Weighting::AssignmentGroups,
            AggregatePolicy::Enabled,
            vec![
                group(1, 30.0, 0..1),
                group(2, 40.0, 1..2),
                group(3, 30.0, 2..3), // ungraded, excluded from W
            ],
            vec![
                row(1, Some(30.0), Some(27.0)),
                row(2, Some(40.0), Some(32.0)),
                row(3, Some(100.0), None),
            ],
        );
        assert_approx(
            calculate(&d70, GradeMode::GradedOnly, None, None)
                .percent
                .unwrap(),
            100.0 * 59.0 / 70.0,
            1e-12,
        );

        // W = 100: 60% * 90% + 40% * 80% = 86
        let d100 = book(
            Weighting::AssignmentGroups,
            AggregatePolicy::Enabled,
            vec![group(1, 60.0, 0..1), group(2, 40.0, 1..2)],
            vec![row(1, Some(10.0), Some(9.0)), row(2, Some(10.0), Some(8.0))],
        );
        assert_approx(
            calculate(&d100, GradeMode::GradedOnly, None, None)
                .percent
                .unwrap(),
            86.0,
            1e-12,
        );

        // W = 110: 60% * 100% + 40% * 100% + 10% * 100% = 110 (not normalized down)
        let d110 = book(
            Weighting::AssignmentGroups,
            AggregatePolicy::Enabled,
            vec![
                group(1, 60.0, 0..1),
                group(2, 40.0, 1..2),
                group(3, 10.0, 2..3),
            ],
            vec![
                row(1, Some(10.0), Some(10.0)),
                row(2, Some(10.0), Some(10.0)),
                row(3, Some(10.0), Some(10.0)),
            ],
        );
        assert_approx(
            calculate(&d110, GradeMode::GradedOnly, None, None)
                .percent
                .unwrap(),
            110.0,
            1e-12,
        );
    }

    #[test]
    fn aggregate_policy_blocks_course_total_but_keeps_groups() {
        for policy in [
            AggregatePolicy::TotalsHidden,
            AggregatePolicy::WeightedGradingPeriods,
            AggregatePolicy::Incomplete,
        ] {
            let data = book(
                Weighting::Points,
                policy,
                vec![group(1, 100.0, 0..2)],
                vec![row(1, Some(10.0), Some(9.0)), row(2, Some(10.0), Some(8.0))],
            );
            let report = calculate(&data, GradeMode::GradedOnly, None, None);
            assert_eq!(report.percent, None);
            assert_eq!(report.groups.len(), 1);
            assert_approx(report.groups[0].earned, 17.0, 1e-12);
            assert_approx(report.groups[0].possible, 20.0, 1e-12);
            assert_approx(report.groups[0].percent.unwrap(), 85.0, 1e-12);
        }
    }

    #[test]
    fn drop_lowest_unequal_denominators_beats_naive_percent() {
        // Naive percent drops A1 (0% < 5%), keeping A2 + A3 = 14/110 = 12.73%.
        // Optimal drops A2 (5%), keeping A1 + A3 = 9/20 = 45.00%.
        let mut g = group(1, 100.0, 0..3);
        g.rules.lowest = 1;
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g],
            vec![
                row(1, Some(10.0), Some(0.0)),
                row(2, Some(100.0), Some(5.0)),
                row(3, Some(10.0), Some(9.0)),
            ],
        );

        let report = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_eq!(report.groups[0].dropped, vec![Id(2)]);
        assert_approx(report.groups[0].earned, 9.0, 1e-12);
        assert_approx(report.groups[0].possible, 20.0, 1e-12);
        assert_approx(report.percent.unwrap(), 45.0, 1e-12);
    }

    #[test]
    fn drop_highest_unequal_denominators_beats_naive_percent() {
        // Naive percent drops A1 (100% > 90%), keeping A2 + A3 = 90/110 = 81.82%.
        // Optimal drops A2 (90%), keeping A1 + A3 = 10/20 = 50.00%.
        let mut g = group(1, 100.0, 0..3);
        g.rules.highest = 1;
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g],
            vec![
                row(1, Some(10.0), Some(10.0)),
                row(2, Some(100.0), Some(90.0)),
                row(3, Some(10.0), Some(0.0)),
            ],
        );

        let report = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_eq!(report.groups[0].dropped, vec![Id(2)]);
        assert_approx(report.groups[0].earned, 10.0, 1e-12);
        assert_approx(report.groups[0].possible, 20.0, 1e-12);
        assert_approx(report.percent.unwrap(), 50.0, 1e-12);
    }

    #[test]
    fn drop_rules_respect_never_drop_clamping_and_highest_reset() {
        // A1 is protected even though it has the lowest score.
        let mut g = group(1, 100.0, 0..4);
        g.rules.lowest = 1;
        g.rules.never_drop = vec![Id(1)];
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g],
            vec![
                row(1, Some(10.0), Some(0.0)),
                row(2, Some(10.0), Some(4.0)),
                row(3, Some(10.0), Some(8.0)),
                row(4, Some(10.0), Some(10.0)),
            ],
        );
        let r = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_eq!(r.groups[0].dropped, vec![Id(2)]);
        assert_approx(r.percent.unwrap(), 18.0 / 30.0 * 100.0, 1e-12);

        // 3 droppable rows, drop_lowest = 10 -> clamped to 2.
        // 2 + drop_highest(1) >= 3 -> drop_highest set to 0.
        let mut g2 = group(2, 100.0, 0..3);
        g2.rules.lowest = 10;
        g2.rules.highest = 1;
        let data2 = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g2],
            vec![
                row(1, Some(10.0), Some(2.0)),
                row(2, Some(10.0), Some(5.0)),
                row(3, Some(10.0), Some(9.0)),
            ],
        );
        let r2 = calculate(&data2, GradeMode::GradedOnly, None, None);
        assert_eq!(r2.groups[0].dropped, vec![Id(1), Id(2)]);
        assert_approx(r2.percent.unwrap(), 90.0, 1e-12);
    }

    #[test]
    fn drop_rules_zero_denominator_guard_and_all_zero_phase() {
        // Positive-point row must be retained even though 0-point extra credit has higher residual.
        let mut g = group(1, 100.0, 0..3);
        g.rules.lowest = 1;
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g],
            vec![
                row(1, Some(0.0), Some(5.0)),
                row(2, Some(0.0), Some(3.0)),
                row(3, Some(10.0), Some(0.0)),
            ],
        );
        let r = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_eq!(r.groups[0].dropped, vec![Id(2)]);
        assert_approx(r.groups[0].earned, 5.0, 1e-12);
        assert_approx(r.groups[0].possible, 10.0, 1e-12);
        assert_approx(r.percent.unwrap(), 50.0, 1e-12);

        // Keep 1 of 2 zero-point + 1 positive-point: positive row MUST survive (zero-denom guard).
        let mut g2 = group(2, 100.0, 0..3);
        g2.rules.lowest = 2;
        let data2 = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g2],
            vec![
                row(1, Some(0.0), Some(5.0)),
                row(2, Some(0.0), Some(3.0)),
                row(3, Some(10.0), Some(0.0)),
            ],
        );
        let r2 = calculate(&data2, GradeMode::GradedOnly, None, None);
        assert_eq!(r2.groups[0].dropped, vec![Id(1), Id(2)]);
        assert_approx(r2.groups[0].possible, 10.0, 1e-12);
        assert_approx(r2.percent.unwrap(), 0.0, 1e-12);

        // All-zero-point phase ranks by earned points.
        let mut g3 = group(3, 100.0, 0..3);
        g3.rules.lowest = 1;
        g3.rules.highest = 1;
        let data3 = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g3],
            vec![
                row(1, Some(0.0), Some(1.0)),
                row(2, Some(0.0), Some(5.0)),
                row(3, Some(0.0), Some(10.0)),
            ],
        );
        let r3 = calculate(&data3, GradeMode::GradedOnly, None, None);
        assert_eq!(r3.groups[0].dropped, vec![Id(1), Id(3)]);
        assert_approx(r3.groups[0].earned, 5.0, 1e-12);
        assert_approx(r3.groups[0].possible, 0.0, 1e-12);
        assert_eq!(r3.groups[0].percent, None);
    }

    #[test]
    fn drop_rules_break_ties_by_lower_assignment_id() {
        // Equal ratios with equal and unequal denominators: lower ID must be retained.
        let mut g = group(1, 100.0, 0..2);
        g.rules.lowest = 1;
        let data = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g],
            vec![
                row(20, Some(20.0), Some(20.0)),
                row(10, Some(10.0), Some(10.0)),
            ],
        );
        let r = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_eq!(r.groups[0].dropped, vec![Id(20)]);

        // All-zero-point tie: lower ID retained.
        let mut g2 = group(2, 100.0, 0..2);
        g2.rules.lowest = 1;
        let data2 = book(
            Weighting::Points,
            AggregatePolicy::Enabled,
            vec![g2],
            vec![row(30, Some(0.0), Some(5.0)), row(15, Some(0.0), Some(5.0))],
        );
        let r2 = calculate(&data2, GradeMode::GradedOnly, None, None);
        assert_eq!(r2.groups[0].dropped, vec![Id(30)]);
    }

    #[test]
    fn parse_score_input_boundaries() {
        assert_eq!(parse_score_input(""), Ok(None));
        assert_eq!(parse_score_input("   "), Ok(None));
        assert_eq!(parse_score_input("0"), Ok(Some(0.0)));
        assert_eq!(parse_score_input("0.0"), Ok(Some(0.0)));
        assert_eq!(parse_score_input(".5"), Ok(Some(0.5)));
        assert_eq!(parse_score_input("42."), Ok(Some(42.0)));
        assert_eq!(parse_score_input("1000000"), Ok(Some(1_000_000.0)));
        assert_eq!(parse_score_input("1000000.00000000"), Ok(Some(1_000_000.0)));
        assert!(parse_score_input("1000000.000000000").is_err()); // 17 chars
        assert!(parse_score_input("1000000.01").is_err());
        assert!(parse_score_input("-1").is_err());
        assert!(parse_score_input("-0").is_err());
        assert!(parse_score_input("+5").is_err());
        assert!(parse_score_input("NaN").is_err());
        assert!(parse_score_input("inf").is_err());
        assert!(parse_score_input("-inf").is_err());
        assert!(parse_score_input("1e3").is_err());
        assert!(parse_score_input("1.2.3").is_err());
        assert!(parse_score_input(".").is_err());
    }

    #[test]
    fn incremental_group_recalc_matches_full_calculate() {
        let mut g1 = group(1, 40.0, 0..3);
        g1.rules.lowest = 1;
        let mut g2 = group(2, 60.0, 3..6);
        g2.rules.highest = 1;

        let rows = vec![
            row(1, Some(10.0), Some(4.0)),
            row(2, Some(20.0), Some(15.0)),
            row(3, Some(10.0), Some(9.0)),
            row(4, Some(15.0), Some(15.0)),
            row(5, Some(25.0), Some(18.0)),
            row(6, Some(10.0), Some(7.0)),
        ];
        let data = book(
            Weighting::AssignmentGroups,
            AggregatePolicy::Enabled,
            vec![g1, g2],
            rows,
        );

        let mut wi = WhatIfGradebook::default();
        wi.overrides.insert((COURSE, Id(2)), 20.0);

        let mut incremental = calculate(&data, GradeMode::GradedOnly, Some(&wi), None);
        let mut scratch = CalcScratch::new();

        let draft = Some(DraftScore {
            assignment: Id(5),
            value: Some(24.0),
        });
        update_group_in_report(
            &data,
            1,
            GradeMode::GradedOnly,
            Some(&wi),
            draft,
            &mut scratch,
            &mut incremental,
        );
        let full = calculate(&data, GradeMode::GradedOnly, Some(&wi), draft);

        assert_eq!(incremental.groups, full.groups);
        assert_approx(incremental.percent.unwrap(), full.percent.unwrap(), 1e-12);
    }

    #[test]
    fn stress_test_2048_rows_128_groups() {
        let num_groups = limits::MAX_GRADE_GROUPS;
        let rows_per_group = limits::MAX_GRADE_ASSIGNMENTS / num_groups;
        let mut groups = Vec::with_capacity(num_groups);
        let mut rows = Vec::with_capacity(limits::MAX_GRADE_ASSIGNMENTS);

        for g_idx in 0..num_groups {
            let start = g_idx * rows_per_group;
            let end = start + rows_per_group;
            let mut g = group((g_idx + 1) as u64, 100.0 / num_groups as f64, start..end);
            g.rules.lowest = 2;
            g.rules.highest = 1;
            g.rules.never_drop.push(Id((start + 1) as u64));
            groups.push(g);

            for r_idx in 0..rows_per_group {
                let id = (start + r_idx + 1) as u64;
                let possible = 10.0 + ((r_idx % 5) * 10) as f64;
                let score = possible * (0.5 + ((r_idx * 7 + g_idx * 3) % 51) as f64 / 100.0);
                rows.push(row(id, Some(possible), Some(score)));
            }
        }

        let data = book(
            Weighting::AssignmentGroups,
            AggregatePolicy::Enabled,
            groups,
            rows,
        );

        let report = calculate(&data, GradeMode::GradedOnly, None, None);
        assert_eq!(report.groups.len(), num_groups);
        let pct = report.percent.expect("course total should exist");
        assert!(pct.is_finite() && (50.0..=100.0).contains(&pct));
        for g in &report.groups {
            assert_eq!(g.dropped.len(), 3);
            assert!(g.possible > 0.0);
            assert!(g.percent.is_some());
        }
    }
}
