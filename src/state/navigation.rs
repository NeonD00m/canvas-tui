use std::collections::VecDeque;

use chrono::NaiveDate;

use crate::limits;
use crate::models::common::{Id, PageCursor};
use crate::models::grades::WhatIfGradebook;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageRef {
    Slug(Box<str>),
    Id(Id),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Dashboard,
    Courses,
    CourseHome { course: Id },
    Modules { course: Id },
    Page { course: Id, page: PageRef },
    Roster { course: Id },
    Grades { course: Id },
    Files { course: Id, folder: Option<Id> },
    Assignment { course: Id, assignment: Id },
    Announcement { course: Id, topic: Id },
}

impl Route {
    pub fn label(&self) -> &'static str {
        match self {
            Route::Dashboard => "Dashboard",
            Route::Courses => "Courses",
            Route::CourseHome { .. } => "Course Home",
            Route::Modules { .. } => "Modules",
            Route::Page { .. } => "Page",
            Route::Roster { .. } => "People",
            Route::Grades { .. } => "Grades",
            Route::Files { .. } => "Files",
            Route::Assignment { .. } => "Assignment",
            Route::Announcement { .. } => "Announcement",
        }
    }

    pub fn course_id(&self) -> Option<Id> {
        match self {
            Route::Dashboard | Route::Courses => None,
            Route::CourseHome { course }
            | Route::Modules { course }
            | Route::Page { course, .. }
            | Route::Roster { course }
            | Route::Grades { course }
            | Route::Files { course, .. }
            | Route::Assignment { course, .. }
            | Route::Announcement { course, .. } => Some(*course),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeKind {
    Feed,
    Wiki,
    Modules,
    Syllabus,
    Assignments,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CourseScope {
    #[default]
    Present,
    Future,
    Past,
}

impl CourseScope {
    pub fn label(self) -> &'static str {
        match self {
            CourseScope::Present => "Present",
            CourseScope::Future => "Future",
            CourseScope::Past => "Past",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardLane {
    Upcoming,
    Recent,
    Past,
    Todo,
}

impl DashboardLane {
    pub fn label(self) -> &'static str {
        match self {
            DashboardLane::Upcoming => "Upcoming",
            DashboardLane::Recent => "Recent",
            DashboardLane::Past => "Past",
            DashboardLane::Todo => "To Do",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Primary = 0,
    Secondary = 1,
}

impl Pane {
    pub fn index(self) -> usize {
        match self {
            Pane::Primary => 0,
            Pane::Secondary => 1,
        }
    }

    pub fn swap(self) -> Self {
        match self {
            Pane::Primary => Pane::Secondary,
            Pane::Secondary => Pane::Primary,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageAt {
    pub cursor: Option<PageCursor>, // None requests the first page.
    pub ordinal: u32,               // Zero-based within this query.
    pub page_size: u8,              // 32 initially, then 8 or 1 on explicit smaller-page retry.
}

impl PageAt {
    pub fn first() -> Self {
        Self {
            cursor: None,
            ordinal: 0,
            page_size: limits::DEFAULT_PAGE_SIZE,
        }
    }
}

impl Default for PageAt {
    fn default() -> Self {
        Self::first()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Scroll {
    pub selected: usize, // Offset within the current local list or server page.
    pub top: usize,      // First visible logical list row or prepared document line.
}

impl Scroll {
    pub fn clamp(&mut self, len: usize, viewport_rows: usize) {
        if len == 0 {
            self.selected = 0;
            self.top = 0;
            return;
        }
        let max_index = len - 1;
        if self.selected > max_index {
            self.selected = max_index;
        }
        if viewport_rows == 0 {
            self.top = self.selected;
            return;
        }
        let max_top = len.saturating_sub(viewport_rows);
        if self.top > max_top {
            self.top = max_top;
        }
        if self.selected < self.top {
            self.selected = self.top;
        } else if self.selected >= self.top + viewport_rows {
            self.top = self.selected + 1 - viewport_rows;
        }
    }

    pub fn clamp_top(&mut self, total_lines: usize, viewport_rows: usize) {
        let max_top = if viewport_rows == 0 {
            total_lines.saturating_sub(1)
        } else {
            total_lines.saturating_sub(viewport_rows)
        };
        if self.top > max_top {
            self.top = max_top;
        }
        self.selected = self.top;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavEntry {
    pub route: Route,
    pub resolved_home: Option<HomeKind>,
    pub home_override: Option<HomeKind>,
    pub course_scope: CourseScope,
    pub dashboard_lane: DashboardLane,
    pub dashboard_day: NaiveDate,
    pub past_window: u16,
    pub pane: Pane,
    pub pages: [PageAt; 2],
    pub scroll: [Scroll; 2],
    pub link_idx: usize,
    pub expanded_module: Option<Id>,
}

impl NavEntry {
    pub fn new(route: Route, dashboard_day: NaiveDate) -> Self {
        Self {
            route,
            resolved_home: None,
            home_override: None,
            course_scope: CourseScope::Present,
            dashboard_lane: DashboardLane::Upcoming,
            dashboard_day,
            past_window: 0,
            pane: Pane::Primary,
            pages: [PageAt::first(), PageAt::first()],
            scroll: [Scroll::default(), Scroll::default()],
            link_idx: 0,
            expanded_module: None,
        }
    }

    pub fn dashboard(dashboard_day: NaiveDate) -> Self {
        Self::new(Route::Dashboard, dashboard_day)
    }

    pub fn courses(dashboard_day: NaiveDate) -> Self {
        Self::new(Route::Courses, dashboard_day)
    }

    pub fn reset_positions(&mut self) {
        self.pages = [PageAt::first(), PageAt::first()];
        self.scroll = [Scroll::default(), Scroll::default()];
        self.link_idx = 0;
        self.expanded_module = None;
    }

    pub fn active_scroll(&self) -> Scroll {
        self.scroll[self.pane.index()]
    }

    pub fn active_scroll_mut(&mut self) -> &mut Scroll {
        &mut self.scroll[self.pane.index()]
    }

    pub fn active_page(&self) -> &PageAt {
        &self.pages[self.pane.index()]
    }

    pub fn active_page_mut(&mut self) -> &mut PageAt {
        &mut self.pages[self.pane.index()]
    }
}

#[derive(Debug)]
pub struct TabState {
    pub id: TabId,
    pub current: NavEntry,
    pub back: VecDeque<NavEntry>,
    pub forward: VecDeque<NavEntry>,
    pub what_if: WhatIfGradebook,
}

impl TabState {
    pub fn new(id: TabId, current: NavEntry) -> Self {
        Self {
            id,
            current,
            back: VecDeque::new(),
            forward: VecDeque::new(),
            what_if: WhatIfGradebook::default(),
        }
    }

    /// Push a new navigation entry, evicting the oldest back entry past the cap
    /// and clearing the forward stack.
    pub fn push_entry(&mut self, entry: NavEntry) {
        let prev = std::mem::replace(&mut self.current, entry);
        push_bounded(&mut self.back, prev, limits::MAX_HISTORY_PER_DIR);
        self.forward.clear();
    }

    /// Move backward in history, preserving full entries (scroll, cursors, pane).
    /// Returns `true` if the entry changed.
    pub fn go_back(&mut self) -> bool {
        let Some(prev) = self.back.pop_back() else {
            return false;
        };
        let curr = std::mem::replace(&mut self.current, prev);
        push_bounded(&mut self.forward, curr, limits::MAX_HISTORY_PER_DIR);
        true
    }

    /// Move forward in history, preserving full entries (scroll, cursors, pane).
    /// Returns `true` if the entry changed.
    pub fn go_forward(&mut self) -> bool {
        let Some(next) = self.forward.pop_back() else {
            return false;
        };
        let curr = std::mem::replace(&mut self.current, next);
        push_bounded(&mut self.back, curr, limits::MAX_HISTORY_PER_DIR);
        true
    }
}

fn push_bounded<T>(stack: &mut VecDeque<T>, value: T, cap: usize) {
    if stack.len() >= cap {
        stack.pop_front();
    }
    stack.push_back(value);
}
