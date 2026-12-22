# Canvas TUI architecture

> [!NOTE]
> **Status & deviations from initial blueprint (updated after rebrand to `canvas-tui`):**
> The specification below is the original technical blueprint built for Santa Clara University's Camino instance (`camino.instructure.com`). The current implementation keeps the module boundaries, HTTP/pagination/download safety rules, grade math, and memory limits intact, with these intentional changes:
>
> 1. **Generic `canvas-tui` rebrand:** Crate name, window title, and default config dir are now `canvas-tui` (`~/.config/canvas-tui/config.toml`, with a legacy read fallback to `~/.config/camino-tui/config.toml`). `base_url` is now **required** (plain `http://` is accepted only on loopback hosts for `examples/demo_server.rs` and tests).
> 2. **Explicit `User-Agent` header (`63d6022`):** `CanvasClient` sends `User-Agent: canvas-tui/<version>` because Instructure's CloudFront WAF rejects requests without a `User-Agent` header with HTTP `403`.
> 3. **Present / Future / Past course scopes (`865c5ef`):** `Courses` supports `p` Present, `f` Future (published + unpublished courses with `start_at > now`), and `x` Past (`enrollment_state=completed`, including date-restricted rows), plus a start-date notice banner on `CourseHome`.
> 4. **Interactive document links & direct line scrolling (`5b064ff`):** Replaces *"Render links as inert text"* with typed `DocLink`/`DocLinkTarget` extraction (`MAX_DOC_LINKS = 64`, `MAX_URL_BYTES = 1_024`, stripping `?verifier=` on Canvas file links). `n`/`Shift+N` cycle links with auto-scroll; `Enter` performs hybrid open (native download/open for Canvas files even when `/folders/root` returns `403`, in-app navigation for Canvas assignments/pages/announcements, default browser for external `http`/`https` URLs); `d` saves Canvas files; `o` opens the selected link in browser; `Shift+O` opens the current route in browser. Document panes scroll `scroll.top` directly using plain-value `PaneMetrics` (zero retained widgets). `mouse = true` in `config.toml` enables opt-in scroll wheel and link clicking (default `false`).
> 5. **File download reuse (`85094c3`):** On `Enter` (`TransferIntent::Open`), `CanvasClient::download_or_reuse` checks the sanitized filename and up to `MAX_REUSE_CHECK_SUFFIXES` (16) numbered siblings via `symlink_metadata`, reusing a regular non-symlink file when `len == size` and `local_mtime >= remote_modified_at`. `d` (`TransferIntent::Save`) always downloads a fresh copy via `persist_noclobber`.
> 6. **Zero-dep CLI & route-only session recovery:** `src/cli.rs` adds `-h`/`--help`, `-v`/`-V`/`--version`, `-r`/`--recover`, `--config <PATH>`, and initial-route subcommands (`dashboard`, `courses`, `course`, `modules`, `grades`, `files`, `assignment`). `src/state/session.rs` saves only open tab route metadata (no tokens, cookies, cursors, grades, or HTML) to `~/.config/canvas-tui/session.json` when `persist_session = true` (default). Starting without `--recover` does not overwrite `session.json`; it updates atomically only after tab/route mutations and on clean exit.
> 7. **Open verification item:** The §9 Windows/Linux PTY peak-memory benchmark (`≤ 15 MiB`) has not yet been formally run in a real PTY.

Canvas TUI (originally drafted as Camino TUI) is a read-only Rust client for Canvas LMS. Build one terminal application with up to nine internal tabs, one shared HTTP client, and one loaded view per process. Each tab owns its navigation history, scroll positions, module expansion, and What-If edits. Users can also run separate instances with independent state and one memory budget per process. [SCU Camino](https://www.scu.edu/is/academic-technology/camino-canvas-lms/)

I reviewed the signed-in Dashboard, Courses, two course landing pages, Modules, Wiki, People, Grades, Files, two assignments, and a submission detail in Chrome. Chrome DevTools opened a blank profile, so I inspected the examples through the desktop Chrome connection. The examples informed the view structure, including availability dates, submission details, rubric tables, and the grades-only toggle. The API contracts below use Instructure’s public documentation and source. Camino’s support for manually supplied session cookies still needs a live check. The dependency versions and features were checked against published manifests, and the build check stopped at registry DNS resolution.

## Read-only MCP server

The standard build includes `canvas-tui mcp`. The MCP host starts it as a local subprocess, and the command dispatches before terminal initialization. It uses one `CanvasClient` with the same config, authentication, and HTTP limits as the TUI. The Rust MCP SDK (`rmcp`) handles messages over standard input and output, with diagnostics on standard error. The TUI starts the interactive app when launched without the `mcp` subcommand.

The tool layer reads coursework and resolves the Canvas identity for grades and feedback. It returns bounded projections of Canvas data and keeps validated pagination cursors in the process. Grade totals require a matching student enrollment, and assignment scores and rubric feedback follow Canvas visibility settings. See the [MCP guide](mcp.md) for setup and the tool reference.

Use `--no-default-features` for a TUI-only build that omits the SDK. In a Windows smoke test from Dashboard to Courses, peak working set was 18.61 MiB with MCP compiled in and 11.78 MiB in the TUI-only build. The full §9 workload remains pending.

## 1. Cargo manifest

Use this `Cargo.toml` at the workspace root. The Rust application has its own package at the root. Use Rust `1.97.1` for the initial lockfile and release verification. Commit `Cargo.lock` with commit 1 and use `--locked` after that.

```toml
[package]
name = "camino-tui"
version = "0.1.0"
edition = "2024"
rust-version = "1.97"
publish = false

[dependencies]
anyhow = "=1.0.102"
chrono = { version = "=0.4.45", default-features = false, features = ["std", "clock", "serde"] }
crossterm = "=0.28.1"
dirs = "=6.0.0"
html2text = { version = "=0.17.4", default-features = false }
open = { version = "=5.4.5", default-features = false, features = ["shellexecute-on-windows"] }
ratatui = { version = "=0.29.0", default-features = false, features = ["crossterm"] }
reqwest = { version = "=0.12.28", default-features = false, features = ["rustls-tls"] }
serde = { version = "=1.0.228", features = ["derive"] }
serde_json = "=1.0.149"
tempfile = "=3.27.0"
tokio = { version = "=1.52.3", default-features = false, features = ["rt", "macros", "time", "sync", "fs", "io-util"] }
toml = { version = "=0.8.23", default-features = false, features = ["parse"] }

[profile.release]
opt-level = 3
lto = "thin"
codegen-units = 1
strip = "debuginfo"
```

Ratatui 0.29 uses Crossterm 0.28.1. Use Crossterm synchronous `poll` and `read` and Reqwest async `Response::chunk()`. That combination needs neither Crossterm’s event-stream feature nor Reqwest’s `stream` or `json` features. Keep panic unwinding available for terminal cleanup. The extra dependencies provide TOML parsing, exclusive temporary downloads, and the platform file association. [Ratatui manifest](https://raw.githubusercontent.com/ratatui/ratatui/v0.29.0/Cargo.toml), [Reqwest features](https://docs.rs/crate/reqwest/0.12.28/features), [Reqwest response source](https://raw.githubusercontent.com/seanmonstar/reqwest/v0.12.28/src/async_impl/response.rs), [HTML conversion manifest](https://docs.rs/crate/html2text/0.17.4/source/Cargo.toml.orig), [File launcher](https://docs.rs/crate/open/5.4.5).

## 2. Configuration and authentication

Read `$HOME/.config/camino-tui/config.toml` on every platform, using `dirs::home_dir()` for `$HOME`. If that file is absent, try `dirs::config_dir()/camino-tui/config.toml` when it resolves to a different path. `CANVAS_CONFIG` overrides both paths and must exist when set. A malformed file or unreadable explicit path is a startup error. With neither file present, accept the defaults and environment variables.

```toml
base_url = "https://camino.instructure.com"
auth_mode = "pat"
# token = "personal access token"
# download_dir = "C:/Users/your-name/Downloads"
```

| Setting | Resolution |
| --- | --- |
| Base URL | `CANVAS_BASE_URL`, file `base_url`, then the Camino default. Require an HTTPS origin with no credentials, query, fragment, or path beyond `/`. |
| `auth_mode = "pat"` | `CANVAS_TOKEN` takes precedence over `token`. A present but empty value is an error. Send `Authorization: Bearer <token>`. |
| `auth_mode = "session_cookie"` | Require an explicitly supplied `CANVAS_COOKIE` containing the value of the `Cookie` header. Use this mode only where the institution permits authenticated API access using the user’s session. It is a separately selected mode with no automatic retry after a PAT failure. |
| Download directory | Use an absolute configured `download_dir` or `dirs::download_dir()`. A missing directory or unsuitable path is a file-action error and leaves browsing available. |

Validate credential values as `HeaderValue`, mark them sensitive, and keep them out of `Debug`, error chains, subprocess arguments, and diagnostic output. The client accepts a supplied cookie and makes read-only requests on the configured origin. Browser credential import, SSO automation, cookie refresh, and switching modes on 401/403 are outside the client’s contract. Resolve identity with `GET /api/v1/users/self/profile` and retain only the numeric user ID and bounded display name. A login redirect or HTML login response is an authentication error. A regular endpoint 403 is a permission error scoped to that view. Manually generated PATs are for personal use. A distribution that signs in other users needs Canvas OAuth registration. [Canvas OAuth and manual tokens](https://developerdocs.instructure.com/services/canvas/oauth2/file.oauth#manual-token-generation), [Profile API](https://developerdocs.instructure.com/services/canvas/resources/users#method.profile.settings).

## 3. Files and ownership

```text
src/
  main.rs                    # Integration owner. Config, terminal, runtime, job handles
  config.rs                  # Platform owner. Config resolution and credential validation
  terminal.rs                # Platform owner. RAII terminal, event polling, viewport cap
  limits.rs                  # Integration owner. All numeric resource limits
  api/
    mod.rs                   # Integration owner. Module declarations and exports
    client.rs                # Transport owner. Client, auth, bounded JSON, error classification
    pagination.rs            # Transport owner. Link parser and cursor validation
    dashboard.rs             # Workspace owner. Planner and To Do requests
    courses.rs               # Workspace owner. Courses, course metadata, feed
    content.rs               # Content owner. Modules, wiki pages, announcements, roster
    assignments.rs           # Assignment owner. Assignment lists, detail, self-submission
    grades.rs                # Grades owner. Groups, grade rows, gradebook assembly
    files.rs                 # Files owner. Folder, file, and streamed download
  models/
    mod.rs                   # Integration owner. Exports
    common.rs                # Integration owner. Id, Page, cursors, dates, normalized errors
    dashboard.rs             # Workspace owner
    course.rs                # Workspace owner
    content.rs               # Content owner
    assignment.rs            # Assignment owner
    grades.rs                # Grades owner
    files.rs                 # Files owner
    document.rs              # Content owner. Bounded prepared text and styling
  state/
    mod.rs                   # Integration owner. AppState and shared contracts
    navigation.rs            # Integration owner. Tabs, routes, history, paging
    reduce.rs                # Integration owner. Actions and job orchestration
    load.rs                  # Integration owner. Route-to-loader dispatch
    grades.rs                # Grades owner. Grade editor actions and projection cache
  ui/
    mod.rs                   # Integration owner. Frame layout, routing, key dispatch
    dashboard.rs             # Workspace owner
    courses.rs               # Workspace owner
    content.rs               # Content owner. Modules, wiki, syllabus, roster, announcements
    assignment.rs            # Assignment owner
    grades.rs                # Grades owner
    files.rs                 # Files owner
  grade_calc.rs              # Grades owner. Pure grade calculation
```

The integration owner publishes shared declarations in commit 1 and owns all changes to them. Resource owners implement methods in separate `impl CanvasClient` blocks in their resource files. Keep wire DTOs private to the resource owner. Reuse the normalized assignment-list and submission types across assignments and grades, with an independent compact grade-list projection where the gradebook needs additional fields. API modules depend on models. The reducer depends on models and pure feature logic. UI modules borrow state and models. API modules never receive UI state. The integration owner wires completed feature branches into the six commits below.

## 4. State and ownership contracts

The declarations below fix the shared types. Model names in signatures are defined in the view contracts. Fields may use `pub(crate)` wherever a sibling needs access. Only value types used in keys and requests need `Clone`, `Eq`, or `Copy`. Keep credentials, bodies, cursors, and signed URLs out of derived `Debug` output.

```rust
// models/common.rs
pub struct Id(pub u64);
pub struct PageCursor(Box<str>); // Constructible only by the pagination validator.

pub struct Page<T> {
    pub rows: Vec<T>,
    pub prev: Option<PageCursor>,
    pub next: Option<PageCursor>,
}

pub enum ApiErrorKind {
    Authentication,
    Permission,
    Missing,
    Throttled,
    Transport,
    InvalidResponse,
    Limit,
    LocalIo,
}

pub struct ApiError {
    pub kind: ApiErrorKind,
    pub message: Box<str>, // Sanitized and bounded.
}

pub type ApiResult<T> = Result<T, ApiError>;

// state/navigation.rs
pub struct TabId(pub u64);

pub enum PageRef {
    Slug(Box<str>),
    Id(Id),
}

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

pub enum HomeKind { Feed, Wiki, Modules, Syllabus, Assignments }
pub enum DashboardLane { Upcoming, Recent, Past, Todo }
pub enum Pane { Primary, Secondary }

pub struct PageAt {
    pub cursor: Option<PageCursor>, // None requests the first page.
    pub ordinal: u32,               // Zero-based within this query.
    pub page_size: u8,              // 32 initially, then 8 or 1 on explicit smaller-page retry.
}

pub struct Scroll {
    pub selected: usize, // Offset within the current local list or server page.
    pub top: usize,      // First visible logical list row or prepared document line.
}

pub struct NavEntry {
    pub route: Route,
    pub resolved_home: Option<HomeKind>,
    pub dashboard_lane: DashboardLane,
    pub pane: Pane,
    pub pages: [PageAt; 2],
    pub scroll: [Scroll; 2],
    pub expanded_module: Option<Id>,
}

pub struct TabState {
    pub id: TabId,
    pub current: NavEntry,
    pub back: VecDeque<NavEntry>,
    pub forward: VecDeque<NavEntry>,
    pub what_if: WhatIfGradebook,
}

// state/mod.rs
pub struct Ticket {
    pub tab: TabId,
    pub epoch: u64,
}

pub enum Session {
    Connecting,
    Ready(Identity),
    Failed(ApiError),
}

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

pub enum HomeBody {
    Feed(Page<FeedRow>),
    Wiki(TextDocument),
    Modules(ModuleView),
    Syllabus(SyllabusView),
    Assignments(Page<AssignmentRow>),
    Unavailable(Box<str>),
}

pub enum Screen {
    Empty,
    Loading(Ticket),
    Ready { ticket: Ticket, view: Box<ViewData> },
    Failed { ticket: Ticket, error: ApiError },
}

pub enum TransferIntent { Save, Open }

pub enum TransferState {
    Idle,
    Running { id: u64, intent: TransferIntent },
    Saved(PathBuf),
    Failed(ApiError),
}

pub struct AppState {
    pub tabs: Vec<TabState>,
    pub active: TabId,
    pub next_tab_id: u64,
    pub next_epoch: u64,
    pub session: Session,
    pub screen: Screen,
    pub transfer: TransferState,
    pub editor: Option<ScoreEditor>,
    pub quit: bool,
}

pub struct LoadRequest {
    pub ticket: Ticket,
    pub entry: NavEntry, // Owned copy, with no view data.
    pub self_id: Id,
}

pub struct LoadReply {
    pub ticket: Ticket,
    pub result: ApiResult<LoadPayload>,
}

pub struct LoadPayload {
    pub resolved_home: Option<HomeKind>,
    pub reset_positions: bool,
    pub view: Box<ViewData>,
}

pub struct DownloadRequest {
    pub course: Id,
    pub file: Id,
    pub directory: PathBuf,
}
```

### Runtime

- `main` owns the terminal, `AppState`, the shared `CanvasClient`, and job handles. Use a Tokio current-thread runtime with `enable_all()`, two maximum blocking workers, and a 512 KiB configured blocking-thread stack. Drive a 25 ms `interval` with missed ticks skipped. On each tick, drain up to 16 Crossterm events using `poll(Duration::ZERO)` followed by `read()` on the same thread. Draw only when state, size, or transfer progress changed.
- Reduce input synchronously. A reducer action produces an owned load request, download request, launcher effect, or no effect. Resolve selection into owned identifiers before taking a mutable borrow. Access the active tab by resolving `TabId` to a vector index once per action. Borrow disjoint fields directly when the grade editor needs both the active tab and loaded grade data.
- Run at most one view job and one transfer job. A view job owns its request and a cheap clone of `CanvasClient`. Abort and join the old view job before starting a replacement. Drop the previous view before starting a fetch. Use one API request permit shared by both jobs, releasing it once the JSON body is consumed or dropped. After file metadata is resolved, the binary stream can proceed alongside one API request.
- Install a view reply only when its ticket equals the current `Screen::Loading` ticket and its tab is still active. Issue a new epoch for route, folder, page, module expansion, lane, or tab changes that require data. Clamp both scroll positions after load. On a changed `default_view`, clear old page anchors, module expansion, and scroll before loading the new landing body. Abort and join jobs on exit. The terminal guard restores the cursor, raw mode, and alternate screen on normal return, error, and unwinding.
- Render with `fn render(frame: &mut ratatui::Frame<'_>, app: &AppState)`. Create temporary widget selection state from `Scroll`. Never put widgets, borrowed `Line` values, `Frame`, `ListState`, `TableState`, mutex guards, or references into state across draws or into jobs. User scroll state is updated by reducer actions. No `.await` holds a borrow into `AppState`.

### Navigation

`Ctrl+T` opens a Dashboard tab. `Ctrl+W` closes the active tab, selects the nearest surviving tab, and quits on the last tab. `Tab` and `Shift+Tab` cycle tabs. `1`–`9` select their tab positions. New tabs beyond nine show a status message. Each tab keeps up to 12 back and 12 forward entries, evicting the oldest. `Alt+Left` and `Alt+Right` move full entries between stacks. Pushing a new route clears the forward stack. Switching tabs reloads the saved route and cursor with the tab’s saved scroll and edits.

Use `↑`/`↓` for rows, `PageUp`/`PageDown` for viewport movement, `Enter` to activate, `[`/`]` for server-page navigation, `Shift+P` to swap panes where a secondary pane exists, and `r` to reload the current request. `c` opens Courses and `t` opens Dashboard. On course routes, `h`, `m`, `a`, `p`, `g`, and `f` open Home, Modules, Assignments, People, Grades, and Files respectively. The Assignments shortcut selects the reusable assignments list under `CourseHome` through an explicit body override in `NavEntry.resolved_home` for that entry. Implement that override as `home_override: Option<HomeKind>` on `NavEntry`, distinct from the last observed `resolved_home`. The `h` shortcut always creates an entry with `home_override = None`. Show applicable commands in the footer. The grade editor consumes text keys, including digits and `Tab`, until Enter or Escape.

## 5. API client and pagination

The signatures are the implementation contract. `CanvasReads` uses static dispatch and lives in `api/mod.rs` as documentation for the split inherent `impl CanvasClient` blocks. Implement the listed methods as inherent methods with the same signatures. There is no trait object, async trait macro, or mock-only production abstraction.

```rust
pub struct CanvasClient {
    base: reqwest::Url,
    http: reqwest::Client,
    auth: AuthHeader,
    api_slot: std::sync::Arc<tokio::sync::Semaphore>,
}

// CanvasClient::new(base: reqwest::Url, auth: AuthHeader)
//     -> anyhow::Result<CanvasClient>
//
// The signatures below are written as a trait to make the contract explicit.
pub trait CanvasReads {
    async fn identity(&self) -> ApiResult<Identity>;
    async fn courses(&self, at: &PageAt) -> ApiResult<Page<CourseRow>>;
    async fn course(&self, id: Id, include: CourseInclude) -> ApiResult<Course>;
    async fn planner(&self, range: TimelineRange, at: &PageAt)
        -> ApiResult<Page<TimelineRow>>;
    async fn todo(&self) -> ApiResult<Vec<TimelineRow>>;
    async fn feed(&self, course: Id, at: &PageAt) -> ApiResult<Page<FeedRow>>;
    async fn front_page(&self, course: Id) -> ApiResult<WikiPage>;
    async fn wiki_page(&self, course: Id, page: &PageRef) -> ApiResult<WikiPage>;
    async fn announcement(&self, course: Id, topic: Id) -> ApiResult<Announcement>;
    async fn modules(&self, course: Id, at: &PageAt) -> ApiResult<Page<ModuleRow>>;
    async fn module_items(&self, course: Id, module: Id, at: &PageAt)
        -> ApiResult<Page<ModuleItemRow>>;
    async fn roster(&self, course: Id, at: &PageAt) -> ApiResult<Page<RosterRow>>;
    async fn assignments(&self, course: Id, at: &PageAt)
        -> ApiResult<Page<AssignmentRow>>;
    async fn assignment(&self, course: Id, assignment: Id) -> ApiResult<AssignmentDetail>;
    async fn self_submission(&self, course: Id, assignment: Id, self_id: Id)
        -> ApiResult<SubmissionDetail>;
    async fn gradebook(&self, course: Id, self_id: Id) -> ApiResult<GradebookData>;
    async fn root_folder(&self, course: Id) -> ApiResult<FolderRow>;
    async fn folders(&self, folder: Id, at: &PageAt) -> ApiResult<Page<FolderRow>>;
    async fn files(&self, folder: Id, at: &PageAt) -> ApiResult<Page<FileRow>>;
    async fn download(&self, request: DownloadRequest) -> ApiResult<PathBuf>;
}
```

`CourseInclude` is `Basic | Syllabus | Grades`. `TimelineRange` contains inclusive `start` and `end` UTC timestamps as `chrono::DateTime<chrono::Utc>`. Encode IDs and page slugs as individual URL segments, and query pairs with fixed keys or repeated `include[]`. Deserialize numeric Canvas IDs from `u64` or a decimal string. Rubric IDs and nonnumeric planner identifiers remain bounded strings. Parse timestamps into UTC for comparison and render in the terminal’s local zone with the offset. Preserve absent and nullable fields, including scores. Model unknown enum values as `Other` or `Unknown` so a new Canvas type does not discard a page. [Canvas API conventions](https://developerdocs.instructure.com/services/canvas).

- Build one Reqwest client with automatic redirects disabled, TLS validation enabled, 8 s connect timeout, 15 s idle read timeout, and one idle connection per host. Apply an overall 30 s deadline to each API attempt, including its body. Attach credentials individually after validating the request origin. Request JSON for API calls and classify the status and content type before deserialization.
- Read the body via `chunk()`, checking `Content-Length` when present and counting actual bytes before extending the buffer. Deserialize directly into typed projections with Serde. Ignore unused fields such as HTML descriptions in grade rows, unneeded avatar data, and submission bodies. Drop the body buffer before fetching another response. Use explicit byte and row limits from §9. Avoid putting response bodies, signed URLs, or query strings into returned errors.
- Treat 429 and a 403 with exhausted `X-Rate-Limit-Remaining` as throttling. Allow at most two retries per idempotent API request for throttling, transient transport failures, or 502–504. Honor `Retry-After` as seconds or HTTP date, or wait 1 s and 2 s with small jitter when absent. If a server requests more than 30 s, surface the retry time to the user. Release the API permit while waiting. Other 403s are permission errors. [Canvas throttling](https://developerdocs.instructure.com/services/canvas/basics/file.throttling).
- Read every `Link` header value. Parse link targets and parameters according to RFC 8288, including commas inside `<…>` or quoted strings and whitespace-separated relation names. Resolve relative targets against the request URL. Validate HTTPS, exact configured origin, expected endpoint path, absence of fragments or userinfo, and cursor length. Keep only `next` and `prev`. Keep the validated path and query as an opaque string. Reject a cursor that sends credentials in the query, changes endpoint, or points back to its own request. `next` absent means end of the list. [Canvas pagination](https://developerdocs.instructure.com/services/canvas/basics/file.pagination), [RFC 8288](https://www.rfc-editor.org/rfc/rfc8288.html).
- Retain one page per visible pager. On a page change, store the supplied cursor in `PageAt`, reset that pane’s scroll, and leave the sibling pane’s anchor intact. Use `rel=prev` when present. If an endpoint omits it on a later page, show the first-page action. No fabricated `page=` links. On oversize responses, offer a restart of that pager at a smaller `per_page`, down to one. Show an explicit limit message when a single row or detail response is too large. An expired or invalid saved cursor offers a first-page restart.

## 6. View contracts

Paths below are relative to `/api/v1`. Entries render independently with loading, empty, restricted, and recoverable-error states. The route remains addressable when its data is unavailable.

| View | Requests and behavior |
| --- | --- |
| **Dashboard** | Use `GET /planner/items` with explicit `start_date`/`end_date` for each lane. Default Upcoming covers today through day +30. Recent covers yesterday through day −7. Past starts at days −8 through −37 and can step backward in non-overlapping 30-day windows using `Shift+[`/`Shift+]`. Store the past window offset as `past_window: u16` in `NavEntry`, initially zero. Persist a lane’s date anchor as `dashboard_day: chrono::NaiveDate` in that entry, so cursor restoration uses the original query across midnight. Capture the local date when creating a Dashboard entry. Convert local-day boundaries to UTC and map each item back to the lane by local date. Planner supplies assignment-backed rows and announcements. Drop non-course rows, filter concluded courses per Planner defaults, and retain returned course context. `GET /users/self/todo` backs the separate To Do lane. Mark the lane as a Canvas-provided To Do slice, since Canvas limits that feed. |
| **Courses** | `GET /courses?enrollment_state=active&state[]=available&include[]=favorites`. Render name, code, and a favorite marker from `is_favorite`. Keep Canvas’s order across pages. `Enter` opens `CourseHome`. |
| **Course Home** | Fetch `/courses/{course}` and resolve `default_view` at runtime. `feed` uses `/courses/{course}/activity_stream`. `wiki` uses `/courses/{course}/front_page`. `modules` uses the module component. `syllabus` uses `/courses/{course}?include[]=syllabus_body` and the paged assignment list as its schedule pane. `assignments` uses the assignment list. Show the course header and course navigation for every landing mode. Missing front page and unknown landing mode display a message with the course links. A known explicit `home_override` selects that body for the current entry. [Courses API](https://developerdocs.instructure.com/services/canvas/resources/courses#method.courses.show) |
| **Modules** | Page `/courses/{course}/modules`. Toggle one expanded module at a time. When expanded, use the secondary pane for `/courses/{course}/modules/{module}/items?include[]=content_details`. Fetch items only for the expanded module. Render title, type, indentation `min(indent, 8) × 2` cells, and completion markers for explicitly complete, explicitly incomplete, and no reported state. Maintain `ModuleRow.state` independently of item completion. Resolve assignment rows with `content_id`, wiki rows with `page_url`, and file rows with `content_id`. A file row runs the same download or open action as Files. Subheaders are noninteractive. Unsupported launches can open the course’s canonical Canvas module item in the browser on explicit input. [Modules API](https://developerdocs.instructure.com/services/canvas/resources/modules) |
| **Plain Page** | Use `/courses/{course}/pages/{slug}` or `/courses/{course}/pages/page_id:{id}`. Decode the page title and `body`. Render headings, paragraphs, lists, code, and table text using the shared document conversion. Announcement details use `/courses/{course}/discussion_topics/{topic}` and the topic’s `message`. [Pages API](https://developerdocs.instructure.com/services/canvas/resources/pages), [Discussion Topics API](https://developerdocs.instructure.com/services/canvas/resources/discussion_topics) |
| **People** | Page `/courses/{course}/users?enrollment_type[]=student&enrollment_type[]=teacher&enrollment_type[]=ta&include[]=enrollments`. Render display name and the distinct enrollment roles reported for that user. Prefer custom `role` labels, with the enrollment `type` as fallback. An omitted enrollment list means role unavailable. Retain no roster data beyond the current page. [Course users](https://developerdocs.instructure.com/services/canvas/resources/courses#method.courses.users) |
| **Grades** | Render the current user’s assignment group, group weight, assignment name, points, status, and score in a grouped table. Distinguish Canvas totals from calculated totals and edited values. Apply the What-If contract in §7. |
| **Files** | Resolve root with `/courses/{course}/folders/root`. Render subfolders and files in two independent pagers at `/folders/{folder}/folders` and `/folders/{folder}/files`. The folder pane opens child folder routes. The file pane shows display name, size, modification time, and lock state. `d` saves, and `Enter` on a file saves and opens. Use §8 for both actions. [Files API](https://developerdocs.instructure.com/services/canvas/resources/files) |
| **Assignment** | List at `/courses/{course}/assignments?override_assignment_dates=true`, and load detail and self-submission using the contract below. `Enter` opens the assignment from Dashboard, Modules, Assignments, Syllabus, or Grades. |

### Projection and rendering details

- `DashboardView` holds the active lane and a `Page<TimelineRow>`. Adapt To Do’s bounded array into a page with no links. `TimelineRow` holds an optional course ID, display name or context label, kind, typed target, title, nullable timestamp, and completion/status summary. Planner `submissions` accepts either a boolean or object. Prefer `plannable.assignment_id` for assignment-backed discussions or quizzes when provided. Only interpret the native planner ID as an assignment ID when the item type is `assignment`. Deduplicate within each displayed page by `(course, target kind, target ID)`. Preserve server ordering between cursor pages. In the To Do lane, keep personal entries and entries whose active status is unknown, with their context label. [Planner API](https://developerdocs.instructure.com/services/canvas/resources/planner#method.planner.index), [To Do API](https://developerdocs.instructure.com/services/canvas/resources/users#method.users.todo_items), [Planner serialization](https://github.com/instructure/canvas-lms/blob/master/lib/api/v1/planner_item.rb).
- `CourseRow` contains `id`, `name`, `course_code`, and optional `is_favorite`. `Course` adds `default_view`, optional `syllabus_body`, the assignment-weighting flag, grade-period flags, totals-visibility flags, and the current user’s permitted enrollment totals. `FeedRow` is a typed summary and target. `ModuleView` contains `Page<ModuleRow>` plus `Option<Page<ModuleItemRow>>`. `SyllabusView` contains `TextDocument` and the schedule page, with independent error status if the schedule is unavailable. `FileView` contains the resolved folder plus one paged folder list and one paged file list, with failures scoped to the affected pane.
- `TextDocument` owns compact prepared lines and text styles. Use `html2text::config::rich().lines_from_read` without CSS. Convert headings, emphasis, and code annotations into a small local style enum. Retain text and styles at a canonical width of 100 columns, reflow the prepared text for narrower viewports, and render the visible slice. Render links as inert text. Strip terminal control characters from all remote strings, including decoded HTML, with newlines preserved only in document text. Use a bounded presentation error if the document converter exceeds its input or output limit. [HTML conversion API](https://docs.rs/html2text/0.17.4/html2text/config/struct.Config.html).
- `AssignmentDetail` contains assignment and group IDs, name, description HTML, `due_at`, `lock_at`, `unlock_at`, `points_possible`, `locked_for_user`, `lock_explanation`, optional `submission`, rubric criteria, and rubric visibility settings. `GET /courses/{course}/assignments/{assignment}?include[]=submission&override_assignment_dates=true` returns the own-submission summary when authorized. Label `due_at` **Due** and `lock_at` **Closes**. Render missing dates as **No due date** or **No close date**. Show points and visible grade separately from submission workflow.
- Fetch `GET /courses/{course}/assignments/{assignment}/submissions/{self_id}?include[]=submission_history&include[]=rubric_assessment` for `SubmissionDetail`. `AssignmentView` owns the converted description, assignment metadata, and `ApiResult<SubmissionDetail>` so an unavailable supplemental request preserves visible assignment data. Retain attempt number, workflow state, submitted and graded times, score and grade, late/missing/excused, and `grade_matches_current_submission`. Ignore null history entries and duplicate current attempts. Sort by attempt descending, then submission time descending. Flag an older-attempt grade when applicable. Keep absent history distinct from an empty returned list. Avoid `include[]=read_status`, which can mark the submission read.
- Render rubric criteria and their complete ratings in assignment-provided order, including short and long descriptions, optional ranges, and points where permitted. Criterion and rating IDs are strings. Join `rubric_assessment` by criterion ID, with optional `rating_id`, `points`, and `comments`. Honor `hide_points` and `hide_score_total`. Keep rubric definitions visible when assessment data is absent or withheld. Give rubric and history their own scrollable sections inside the assignment document. [Assignments API](https://developerdocs.instructure.com/services/canvas/resources/assignments#method.assignments_api.show), [Submissions API](https://developerdocs.instructure.com/services/canvas/resources/submissions#method.submissions_api.show), [Rubric assessment serialization](https://github.com/instructure/canvas-lms/blob/master/lib/api/v1/rubric_assessment.rb).

## 7. What-If gradebook

Use `GET /courses/{course}?include[]=total_scores&include[]=current_grading_period_scores`, then page `/courses/{course}/assignment_groups` and `/courses/{course}/assignments?include[]=submission&override_assignment_dates=true`. Finish each source before building totals. Keep one compact, normalized gradebook with groups in `(position, id)` order and assignments within each group in `(position, id)` order. Join on `assignment_group_id`. The flat assignments endpoint allows wire and row limits to apply page by page. Record a load error for duplicate row IDs with conflicting data, orphaned groups, or an incomplete fetch. Preserve visible rows when a limit or partial fetch prevents an aggregate, and show why the estimate is unavailable. Read reported course totals from the matching student enrollment’s `computed_current_score` and `computed_final_score`. Honor Canvas’s explicitly hidden totals and quantitative-data restrictions. Courses with weighted grading periods keep the visible group estimates and report the course-level projection as unavailable under this contract. [Assignment Groups API](https://developerdocs.instructure.com/services/canvas/resources/assignment_groups), [Assignments API](https://developerdocs.instructure.com/services/canvas/resources/assignments), [Course serialization](https://github.com/instructure/canvas-lms/blob/master/lib/api/v1/course_json.rb).

```rust
// models/grades.rs and grade_calc.rs
pub enum GradeMode { GradedOnly, AllEligible }
pub enum Weighting { Points, AssignmentGroups }

pub enum AggregatePolicy {
    Enabled,
    TotalsHidden,
    WeightedGradingPeriods,
    Incomplete,
}

pub struct DropRules {
    pub lowest: u16,
    pub highest: u16,
    pub never_drop: Vec<Id>,
}

pub struct GradeGroup {
    pub id: Id,
    pub name: Box<str>,
    pub weight_pct: f64,
    pub rules: DropRules,
    pub rows: std::ops::Range<usize>,
}

pub struct GradeRow {
    pub assignment: Id,
    pub title: Box<str>,
    pub due_at: Option<chrono::DateTime<chrono::Utc>>,
    pub submitted_at: Option<chrono::DateTime<chrono::Utc>>,
    pub possible: Option<f64>,
    pub score: Option<f64>, // Visible actual score. Some(0.0) is graded.
    pub excused: bool,
    pub eligible: bool,
    pub pending_review: bool,
    pub status: Box<str>,
}

pub struct GradebookData {
    pub course: Id,
    pub weighting: Weighting,
    pub aggregate: AggregatePolicy,
    pub canvas_current_pct: Option<f64>,
    pub canvas_final_pct: Option<f64>,
    pub groups: Vec<GradeGroup>,
    pub rows: Vec<GradeRow>,
}

pub struct WhatIfGradebook {
    pub overrides: BTreeMap<(Id, Id), f64>, // (course, assignment)
    pub modes: BTreeMap<Id, GradeMode>,
}

pub struct ScoreEditor {
    pub course: Id,
    pub assignment: Id,
    pub input: String,
}

pub struct DraftScore {
    pub assignment: Id,
    pub value: Option<f64>, // None previews clearing the committed override.
}

pub struct GroupResult {
    pub id: Id,
    pub earned: f64,
    pub possible: f64,
    pub percent: Option<f64>,
    pub dropped: Vec<Id>,
}

pub struct GradeReport {
    pub percent: Option<f64>,
    pub groups: Vec<GroupResult>,
}

pub struct GradeView {
    pub data: GradebookData,
    pub actual: GradeReport,
    pub projected: GradeReport,
}

// grade_calc.rs
// pub fn calculate(
//     data: &GradebookData,
//     mode: GradeMode,
//     overrides: Option<&WhatIfGradebook>,
//     draft: Option<DraftScore>,
// ) -> GradeReport
```

Default to **Graded only**. `v` toggles **All eligible**. In either mode, Enter edits a selected assignment and updates the projected total on every valid input change. Enter commits a valid draft, Escape restores the committed projection, and `Delete` clears the selected override outside the editor. Empty input previews clearing an override. Accept finite nonnegative decimal points, including zero and values above points possible for extra credit. Cap the input at 16 ASCII characters and the value at `1_000_000`. Keep the last valid preview while input is invalid and show an inline error. Store at most 256 committed overrides and 16 course mode entries per tab. At capacity, edits to existing entries and deletion remain available. Free a tab’s edits on close.

### Calculation

1. Build eligibility from the current user’s visible assignments. Exclude unpublished, not-graded, excused, and `omit_from_final_grade` rows from calculations. Preserve them in the table where returned. Treat unknown points possible on a gradeable row as zero for Canvas’s points arithmetic. A score the API has withheld remains absent.
2. Choose valid draft, committed override, or visible actual score in that order. For an eligible row with no chosen score, **Graded only** skips it and **All eligible** contributes zero. Treat an actual `pending_review` score as absent in **Graded only**. An explicit hypothetical score participates in either mode. Build the actual report with no overrides or draft.
3. Apply group drop rules after score selection in each mode. Keep protected `never_drop` rows fixed. Clamp `drop_lowest` to at most `droppable_count − 1`. If that count plus `drop_highest` would exhaust droppable rows, set `drop_highest` to zero. The lowest phase selects the retained set with the greatest earned/possible ratio. The highest phase selects the retained set with the smallest ratio from those survivors. Use fixed-cardinality parametric selection with bisection on ratio `q`. Rank each candidate by `score − q × possible` and add the fixed rows’ residual to the selected ranks. Prefer lower assignment IDs on ties. For groups with positive points available, require a positive retained denominator whenever feasible. When a candidate selection has zero denominator, replace its worst-ranked chosen row with the best-ranked unchosen positive-point row. For all-zero-point phases, rank by earned points. Use at most 64 iterations or stop when the interval can no longer narrow. Reuse a scratch vector and partial selection. Recalculate only the edited group on a keystroke, then fold the cached group results. Full recalculation occurs on mode change, data reload, or tab restoration.
4. In points mode, return `100 × sum(earned) / sum(possible)` when total possible is positive. Include zero-point earned credit in the numerator. In weighted mode, use groups with positive possible points. Let `N = sum(weight_pct × earned / possible)` and `W = sum(weight_pct)` for those groups. Return no percentage for `W = 0`, `100 × N / W` for `0 < W < 100`, and `N` for `W ≥ 100`. Preserve extra-credit totals above 100%. Round only when formatting. An aggregate blocked by `AggregatePolicy` is `None`. Label What-If values **Local estimate**. [Canvas weighting guide](https://community.instructure.com/en/instructure/kb/articles/660669-how-do-i-weight-the-final-course-grade-based-on-assignment-groups), [Canvas drop rules](https://community.instructure.com/en/en/kb/articles/660670-unknown), [Canvas grade calculator](https://github.com/instructure/canvas-lms/blob/master/lib/grade_calculator.rb#L725-L975).

## 8. Files and default-app opening

`FileRow` owns the numeric ID, display name, nullable size and modification time, and lock status. The selected row passes `(course, file)` to `DownloadRequest`. Resolve fresh metadata with `GET /courses/{course}/files/{file}` and use its `File.url`. Keep that URL only inside the transfer job. Use `File.filename` or `display_name` for naming and take `content-type` as a hint when validating the response. [File metadata API](https://developerdocs.instructure.com/services/canvas/resources/files).

1. Follow at most five validated HTTPS redirects. Attach Canvas credentials only on the configured origin and cease attaching them after a cross-origin hop. The file URL and storage redirect may contain signatures. Keep their URLs out of logs, terminal text, filenames, and launcher arguments. Reject login responses, non-HTTPS hops, partial HTTP responses, and unexpected HTML for a non-HTML file.
2. Use an exclusively created `NamedTempFile` in the destination directory. Stream one Reqwest chunk at a time through a Tokio file using writes of at most 64 KiB and no whole-file buffer. Flush and close the async file handle before persistence. Verify bytes written against `Content-Length` when supplied. Cancellation and failure drop the temporary file. Check actual bytes transferred and use the configured read-idle deadline plus a 15-minute transfer deadline.
3. Sanitize the metadata filename into one basename. Remove control characters and separators, normalize terminal dots and spaces for Windows, reject device names and path prefixes, and fall back to `canvas-file-<id>` as needed. Limit the filename to 120 UTF-8 bytes while preserving a valid extension where possible. Publish via `persist_noclobber` and try numbered suffixes on collisions. Download completion returns an absolute `PathBuf`. The destination can be shared by multiple Camino TUI processes.
4. For **Open**, pass the completed local path to `open::that_detached` in a blocking job. On Windows this uses the file association and opens PDFs in SumatraPDF if that is the configured default. Known executable, script, shortcut, and installer types are save-only. If launching fails, retain the saved file and display its location. During a transfer, keep navigation responsive and allow one explicit cancellation action. A tab close leaves the app-owned transfer running. [Temporary file persistence](https://docs.rs/tempfile/3.27.0/tempfile/struct.NamedTempFile.html#method.persist_noclobber), [Detached file opening](https://docs.rs/open/5.4.5/open/fn.that_detached.html).

## 9. Memory limits and benchmark

The target is **15 MiB peak resident memory for one release process** on the specified Windows and Linux workload. Measure it from the completed executable. TLS, the allocator, terminal backend, and OS affect resident memory. [Release publication](../CONTRIBUTING.md#releases) uses the automated build, test, and archive checks.

| Resource | Limit |
| --- | --- |
| Terminal buffers | Fixed Ratatui viewport capped at `160 × 48`. Recompute and resize explicitly. Build widgets for visible rows only. |
| Tabs and history | 9 tabs, 12 entries per history direction per tab, 2 cursor anchors per entry, 1,536 bytes per cursor. Use 256-byte limits for stored slugs and item titles. |
| Retained view data | One view, one page per visible pager, up to two pagers. At most 64 response rows per page even if the server ignores `per_page`. Prefer `Box<str>` or compact value types after projection. |
| JSON transport | One API body in flight. Cap collection bodies at 384 KiB and detail bodies at 512 KiB. Bound vector reserves and reject oversize data before further allocation. |
| Document conversion | Up to 64 KiB HTML and 96 KiB prepared text per view. Release raw HTML and conversion intermediates as soon as preparation finishes. Run conversion on the bounded blocking pool. Join a cancelled preparation job before accepting another HTML preparation. |
| Grades | Up to 2,048 assignments across 128 groups in one compact gradebook. Cap title and status storage and keep scratch and calculation results bounded by those counts. Mark the estimate incomplete if the scan cannot finish. |
| Downloads | One live transfer, one received binary chunk, writes up to 64 KiB, no binary caching. Sample progress at most ten times per second. |
| Cache and logging | Active-view storage and tab metadata only. No response cache, browser state, student-data persistence, or per-request in-memory log. |

Run a release build at `120 × 40` against a deterministic TLS fixture in a real terminal or PTY. Warm the TLS connection, visit every view, open nine tabs, and alternate saved navigation states. Traverse a 500-page folder listing, exercise a 2,048-row gradebook with drop rules, and stream a 256 MiB file while browsing. Repeat the navigation and file paging three times after warm-up. Capture peak working set on Windows with `PeakWorkingSet64` and peak RSS on Linux with `/usr/bin/time -v`. Pass at `≤15,728,640` bytes on Windows and `≤15,360` KiB on Linux. The test measures the TUI process, excluding its fixture server, terminal host, and external viewer. Record platform, terminal size, idle reading, peak, and fixture revision. Verify the ceiling before calling the memory target achieved. [Windows working-set counters](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-process_memory_counters).

## 10. Six atomic commits

Each commit must launch the application and compile on its own. Use `cargo fmt --all -- --check`, `cargo check --locked --all-targets`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` at each boundary. Use in-process fixtures or an injected loopback test transport. Keep real Camino credentials, course records, and browser captures out of fixtures. Introduce feature key bindings at the commit that wires their loaders and renderers.

| Commit | Commit subject | Included behavior and acceptance |
| --- | --- | --- |
| 1 | `scaffold terminal workspace and shared contracts` | Add exact manifest and lockfile, module skeleton, terminal guard, pure tab/history actions, shared types, and a usable local start screen. Verify tab switching, restoration of scroll/history, resize limits, and exit cleanup. |
| 2 | `connect Canvas auth, courses, and dashboard` | Add config, identity, transport, Link parsing, job cancellation, Courses, Planner lanes, and To Do. Verify both auth header modes with fixtures, cross-origin cursor rejection, backend failure states, and stale reply rejection after tab switches. |
| 3 | `render course landing modes, modules, pages, and people` | Add all five dynamic Home branches, shared page text conversion, paged syllabus schedule and assignment index, expandable modules, announcements, and roster roles. Verify all `default_view` variants and the unavailable front-page state. |
| 4 | `show assignment detail, attempts, and rubric` | Wire assignment rows to detail. Verify separate due and close dates, self-submission ordering, older-attempt grades, criterion-to-assessment joins, hidden rubric points, and the partial-permission case. |
| 5 | `calculate grades and tab-local what-if scores` | Add gradebook assembly and the live editor. Verify explicit zero versus missing, extra credit and weight totals of 70/100/110, drop rules with unequal denominators and protected rows, hidden totals, and reset or restore after tab navigation. |
| 6 | `page course files and stream downloads to the default app` | Add both Files pagers, download and open actions, module-file wiring, exclusive persistence, and the benchmark workload. Verify independent cursors, cancellation, collisions across two processes, credential omission on storage redirects, a local PDF launch through the Windows association, and peak memory. |
