use chrono::{DateTime, Utc};

use crate::models::common::{Id, Page};
use crate::state::navigation::DashboardLane;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimelineKind {
    Assignment,
    Announcement,
    Discussion,
    Quiz,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TimelineTarget {
    Assignment { course: Id, assignment: Id },
    Announcement { course: Id, topic: Id },
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineRow {
    pub course: Option<Id>,
    pub context_label: Box<str>,
    pub kind: TimelineKind,
    pub target: TimelineTarget,
    pub title: Box<str>,
    pub due_at: Option<DateTime<Utc>>,
    /// The displayed date is a Planner or To Do date, rather than an assignment deadline.
    #[cfg(feature = "mcp")]
    pub date_is_fallback: bool,
    pub status: Box<str>,
}

#[derive(Debug)]
pub struct DashboardView {
    pub lane: DashboardLane,
    pub is_todo_slice: bool,
    pub page: Page<TimelineRow>,
}
