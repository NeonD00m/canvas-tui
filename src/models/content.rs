use chrono::{DateTime, Utc};

use crate::models::assignment::AssignmentRow;
use crate::models::common::{ApiResult, Id, Page};
use crate::models::document::TextDocument;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleState {
    Locked,
    Unlocked,
    Started,
    Completed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRow {
    pub id: Id,
    pub name: Box<str>,
    pub state: Option<ModuleState>,
    pub items_count: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleItemKind {
    Assignment,
    Page,
    File,
    SubHeader,
    Discussion,
    Quiz,
    ExternalUrl,
    ExternalTool,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleCompletion {
    Complete,
    Incomplete,
    Unspecified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleItemRow {
    pub id: Id,
    pub title: Box<str>,
    pub kind: ModuleItemKind,
    pub indent: u8,
    pub completion: ModuleCompletion,
    pub content_id: Option<Id>,
    pub page_url: Option<Box<str>>,
    pub html_url: Option<Box<str>>,
}

#[derive(Debug)]
pub struct ModuleView {
    pub modules: Page<ModuleRow>,
    pub expanded_module: Option<Id>,
    pub items: Option<ApiResult<Page<ModuleItemRow>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiPage {
    pub title: Box<str>,
    pub url: Option<Box<str>>,
    pub body_html: Option<Box<str>>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    pub id: Id,
    pub title: Box<str>,
    pub message_html: Option<Box<str>>,
    pub posted_at: Option<DateTime<Utc>>,
}

#[derive(Debug)]
pub struct SyllabusView {
    pub document: TextDocument,
    pub schedule: ApiResult<Page<AssignmentRow>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterRow {
    pub id: Id,
    pub name: Box<str>,
    pub roles: Option<Vec<Box<str>>>,
}
