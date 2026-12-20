#![allow(dead_code, unused_imports)] // Shared model contracts implemented across Commits 1-6.

pub mod assignment;
pub mod common;
pub mod content;
pub mod course;
pub mod dashboard;
pub mod document;
pub mod files;
pub mod grades;

pub use assignment::{
    AssignmentDetail, AssignmentRow, AssignmentView, RubricAssessment, RubricCriterion,
    RubricRating, RubricVisibility, SubmissionAttempt, SubmissionDetail, SubmissionSummary,
};
pub use common::{
    ApiError, ApiErrorKind, ApiResult, CourseInclude, Id, Identity, Page, PageCursor,
    TimelineRange, bounded_sanitized,
};
pub use content::{
    Announcement, ModuleCompletion, ModuleItemKind, ModuleItemRow, ModuleRow, ModuleState,
    ModuleView, RosterRow, SyllabusView, WikiPage,
};
pub use course::{Course, CourseRow, EnrollmentTotals, FeedKind, FeedRow, FeedTarget};
pub use dashboard::{DashboardView, TimelineKind, TimelineRow, TimelineTarget};
pub use document::{TextDocument, TextLine, TextSpan, TextStyle};
pub use files::{FileRow, FileView, FolderRow};
pub use grades::{
    AggregatePolicy, DraftScore, DropRules, GradeGroup, GradeMode, GradeReport, GradeRow,
    GradeView, GradebookData, GroupResult, ScoreEditor, Weighting, WhatIfGradebook,
};
