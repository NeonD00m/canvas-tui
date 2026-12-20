use chrono::{DateTime, Utc};

use crate::models::common::Id;
use crate::state::navigation::HomeKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CourseRow {
    pub id: Id,
    pub name: Box<str>,
    pub course_code: Box<str>,
    pub is_favorite: Option<bool>,
    pub term_name: Option<Box<str>>,
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
    pub unpublished: bool,
    pub access_restricted_by_date: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnrollmentTotals {
    pub current_score: Option<f64>,
    pub final_score: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Course {
    pub id: Id,
    pub name: Box<str>,
    pub course_code: Box<str>,
    pub default_view: Option<HomeKind>,
    pub default_view_raw: Option<Box<str>>,
    pub syllabus_body: Option<Box<str>>,
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
    pub apply_assignment_group_weights: bool,
    pub has_grading_periods: bool,
    pub has_weighted_grading_periods: bool,
    pub hide_final_grades: bool,
    pub restrict_quantitative_data: bool,
    pub totals: Option<EnrollmentTotals>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedKind {
    Announcement,
    Discussion,
    Assignment,
    Submission,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedTarget {
    Assignment { course: Id, assignment: Id },
    Announcement { course: Id, topic: Id },
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedRow {
    pub id: Id,
    pub kind: FeedKind,
    pub title: Box<str>,
    pub created_at: Option<DateTime<Utc>>,
    pub target: FeedTarget,
}
