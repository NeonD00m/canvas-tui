use chrono::{DateTime, Utc};

use crate::models::common::{ApiResult, Id, Page};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderRow {
    pub id: Id,
    pub name: Box<str>,
    pub parent_folder_id: Option<Id>,
    pub folders_count: Option<u32>,
    pub files_count: Option<u32>,
    pub locked_for_user: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub id: Id,
    pub display_name: Box<str>,
    pub size: Option<u64>,
    pub modified_at: Option<DateTime<Utc>>,
    pub content_type: Option<Box<str>>,
    pub locked_for_user: bool,
}

#[derive(Debug)]
pub struct FileView {
    pub folder: FolderRow,
    pub folders: ApiResult<Page<FolderRow>>,
    pub files: ApiResult<Page<FileRow>>,
}
