#![allow(dead_code)] // Shared state contracts wired across Commits 1-6.

pub mod grades;
pub mod load;
pub mod navigation;
pub mod reduce;

use std::path::PathBuf;

use chrono::NaiveDate;

use crate::limits;
use crate::models::assignment::AssignmentRow;
use crate::models::assignment::AssignmentView;
use crate::models::common::{ApiError, ApiResult, Id, Identity, Page, bounded_sanitized};
use crate::models::content::{ModuleView, RosterRow, SyllabusView};
use crate::models::course::{Course, CourseRow, FeedRow};
use crate::models::dashboard::DashboardView;
use crate::models::document::TextDocument;
use crate::models::files::FileView;
use crate::models::grades::{GradeView, ScoreEditor};

use navigation::{HomeKind, NavEntry, TabId, TabState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    pub tab: TabId,
    pub epoch: u64,
}

#[derive(Debug)]
pub enum Session {
    Connecting,
    Ready(Identity),
    Failed(ApiError),
}

#[derive(Debug)]
pub enum ViewData {
    Dashboard(DashboardView),
    Courses(Page<CourseRow>),
    CourseHome { course: Course, body: HomeBody },
    Modules(ModuleView),
    Page(TextDocument),
    Roster(Page<RosterRow>),
    Grades(GradeView),
    Files(FileView),
    Assignment(AssignmentView),
    Announcement(TextDocument),
}

#[derive(Debug)]
pub enum HomeBody {
    Feed(Page<FeedRow>),
    Wiki(TextDocument),
    Modules(ModuleView),
    Syllabus(SyllabusView),
    Assignments(Page<AssignmentRow>),
    Unavailable(Box<str>),
}

#[derive(Debug)]
pub enum Screen {
    Empty,
    Loading(Ticket),
    Ready { ticket: Ticket, view: Box<ViewData> },
    Failed { ticket: Ticket, error: ApiError },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferIntent {
    Save,
    Open,
}

#[derive(Debug)]
pub enum TransferState {
    Idle,
    Running { id: u64, intent: TransferIntent },
    Saved(PathBuf),
    Failed(ApiError),
}

/// Plain-value geometry of the active view's primary/secondary content panes.
/// Stores zero widgets or references; used only for accurate line-scroll clamping
/// and opt-in mouse wheel/click hit testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PaneMetrics {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl PaneMetrics {
    pub fn contains(self, col: u16, row: u16) -> bool {
        col >= self.x
            && col < self.x.saturating_add(self.width)
            && row >= self.y
            && row < self.y.saturating_add(self.height)
    }
}

#[derive(Debug)]
pub struct AppState {
    pub tabs: Vec<TabState>,
    pub active: TabId,
    pub next_tab_id: u64,
    pub next_epoch: u64,
    pub session: Session,
    pub screen: Screen,
    pub transfer: TransferState,
    pub editor: Option<ScoreEditor>,
    pub status: Option<Box<str>>,
    pub base_origin: Box<str>,
    pub pane_metrics: [PaneMetrics; 2],
    pub quit: bool,
}

impl AppState {
    pub fn new(today: NaiveDate) -> Self {
        let first_id = TabId(1);
        let first_tab = TabState::new(first_id, NavEntry::dashboard(today));
        Self {
            tabs: vec![first_tab],
            active: first_id,
            next_tab_id: 2,
            next_epoch: 1,
            session: Session::Connecting,
            screen: Screen::Empty,
            transfer: TransferState::Idle,
            editor: None,
            status: None,
            base_origin: crate::config::DEFAULT_BASE_URL.into(),
            pane_metrics: [PaneMetrics::default(); 2],
            quit: false,
        }
    }

    pub fn active_tab_index(&self) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == self.active)
    }

    pub fn active_tab(&self) -> Option<&TabState> {
        self.active_tab_index().map(|idx| &self.tabs[idx])
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut TabState> {
        let idx = self.active_tab_index()?;
        Some(&mut self.tabs[idx])
    }

    pub fn set_status(&mut self, msg: impl AsRef<str>) {
        self.status = Some(bounded_sanitized(
            msg.as_ref(),
            limits::MAX_STATUS_MESSAGE_BYTES,
        ));
    }

    pub fn clear_status(&mut self) {
        self.status = None;
    }

    pub fn next_ticket(&mut self) -> Ticket {
        let epoch = self.next_epoch;
        self.next_epoch = self.next_epoch.wrapping_add(1);
        Ticket {
            tab: self.active,
            epoch,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoadRequest {
    pub ticket: Ticket,
    pub entry: NavEntry, // Owned copy, with no view data.
    pub self_id: Id,
}

#[derive(Debug)]
pub struct LoadReply {
    pub ticket: Ticket,
    pub result: ApiResult<LoadPayload>,
}

#[derive(Debug)]
pub struct LoadPayload {
    pub resolved_home: Option<HomeKind>,
    pub reset_positions: bool,
    pub view: Box<ViewData>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRequest {
    pub course: Id,
    pub file: Id,
    pub directory: PathBuf,
}

#[derive(Debug)]
pub enum AppEffect {
    None,
    Load(LoadRequest),
    Download(DownloadRequest),
    StartDownload {
        course: Id,
        file: Id,
        intent: TransferIntent,
    },
    CancelTransfer,
    OpenPath(PathBuf),
    OpenUrl(Box<str>),
}
