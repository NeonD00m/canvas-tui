#![allow(dead_code, unused_imports, async_fn_in_trait)] // Shared API contracts implemented in Commits 2-6.

pub mod assignments;
pub mod client;
pub mod content;
pub mod courses;
pub mod dashboard;
pub mod files;
pub mod grades;
pub mod pagination;

use std::path::PathBuf;

use crate::models::assignment::{AssignmentDetail, AssignmentRow, SubmissionDetail};
use crate::models::common::{ApiResult, CourseInclude, Id, Identity, Page, TimelineRange};
use crate::models::content::{Announcement, ModuleItemRow, ModuleRow, RosterRow, WikiPage};
use crate::models::course::{Course, CourseRow, FeedRow};
use crate::models::dashboard::TimelineRow;
use crate::models::files::{FileRow, FolderRow};
use crate::models::grades::GradebookData;
use crate::state::DownloadRequest;
use crate::state::navigation::{PageAt, PageRef};

pub use client::{AuthHeader, CanvasClient};

/// Documentation contract for the split inherent `impl CanvasClient` blocks
/// across `src/api/*.rs`. Implement these methods directly on `CanvasClient`
/// with static dispatch (no trait objects, no async-trait macro).
pub trait CanvasReads {
    async fn identity(&self) -> ApiResult<Identity>;
    async fn courses(&self, at: &PageAt) -> ApiResult<Page<CourseRow>>;
    async fn course(&self, id: Id, include: CourseInclude) -> ApiResult<Course>;
    async fn planner(&self, range: TimelineRange, at: &PageAt) -> ApiResult<Page<TimelineRow>>;
    async fn todo(&self) -> ApiResult<Vec<TimelineRow>>;
    async fn feed(&self, course: Id, at: &PageAt) -> ApiResult<Page<FeedRow>>;
    async fn front_page(&self, course: Id) -> ApiResult<WikiPage>;
    async fn wiki_page(&self, course: Id, page: &PageRef) -> ApiResult<WikiPage>;
    async fn announcement(&self, course: Id, topic: Id) -> ApiResult<Announcement>;
    async fn modules(&self, course: Id, at: &PageAt) -> ApiResult<Page<ModuleRow>>;
    async fn module_items(
        &self,
        course: Id,
        module: Id,
        at: &PageAt,
    ) -> ApiResult<Page<ModuleItemRow>>;
    async fn roster(&self, course: Id, at: &PageAt) -> ApiResult<Page<RosterRow>>;
    async fn assignments(&self, course: Id, at: &PageAt) -> ApiResult<Page<AssignmentRow>>;
    async fn assignment(&self, course: Id, assignment: Id) -> ApiResult<AssignmentDetail>;
    async fn self_submission(
        &self,
        course: Id,
        assignment: Id,
        self_id: Id,
    ) -> ApiResult<SubmissionDetail>;
    async fn gradebook(&self, course: Id, self_id: Id) -> ApiResult<GradebookData>;
    async fn root_folder(&self, course: Id) -> ApiResult<FolderRow>;
    async fn folders(&self, folder: Id, at: &PageAt) -> ApiResult<Page<FolderRow>>;
    async fn files(&self, folder: Id, at: &PageAt) -> ApiResult<Page<FileRow>>;
    async fn download(&self, request: DownloadRequest) -> ApiResult<PathBuf>;
}
