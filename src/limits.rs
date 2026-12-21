#![allow(dead_code)] // Shared resource limits enforced across Commits 1-6.

use std::time::Duration;

// Runtime and event loop limits (§4 Runtime)
pub const BLOCKING_MAX_THREADS: usize = 2;
pub const BLOCKING_THREAD_STACK_BYTES: usize = 512 * 1024;
pub const TICK_INTERVAL: Duration = Duration::from_millis(25);
pub const MAX_EVENTS_PER_TICK: usize = 16;

// Terminal viewport limits (§9 Terminal buffers)
pub const MAX_VIEWPORT_COLS: u16 = 160;
pub const MAX_VIEWPORT_ROWS: u16 = 48;

// Tabs and navigation history limits (§4 Navigation, §9 Tabs and history)
pub const MAX_TABS: usize = 9;
pub const MAX_HISTORY_PER_DIR: usize = 12;
pub const MAX_CURSORS_PER_ENTRY: usize = 2;
pub const MAX_CURSOR_BYTES: usize = 1_536;
pub const MAX_SLUG_BYTES: usize = 256;
pub const MAX_TITLE_BYTES: usize = 256;
pub const MAX_ERROR_MESSAGE_BYTES: usize = 256;
pub const MAX_STATUS_MESSAGE_BYTES: usize = 256;
pub const MAX_DISPLAY_NAME_BYTES: usize = 256;

// Paging and retained view limits (§4, §9 Retained view data)
pub const DEFAULT_PAGE_SIZE: u8 = 32;
pub const FALLBACK_PAGE_SIZE_MEDIUM: u8 = 8;
pub const FALLBACK_PAGE_SIZE_SMALL: u8 = 1;
pub const MAX_ROWS_PER_PAGE: usize = 64;
pub const MAX_VISIBLE_PAGERS: usize = 2;

// JSON transport limits (§5, §9 JSON transport)
pub const MAX_COLLECTION_JSON_BYTES: usize = 384 * 1024;
pub const MAX_DETAIL_JSON_BYTES: usize = 512 * 1024;
pub const MAX_RETRIES: usize = 2;
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
pub const RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
pub const IDLE_READ_TIMEOUT: Duration = Duration::from_secs(15);
pub const API_DEADLINE: Duration = Duration::from_secs(30);
pub const MAX_IDLE_CONNECTIONS_PER_HOST: usize = 1;

// Document conversion limits (§6, §9 Document conversion)
pub const CANONICAL_DOC_WIDTH: usize = 100;
pub const MAX_HTML_INPUT_BYTES: usize = 64 * 1024;
pub const MAX_PREPARED_TEXT_BYTES: usize = 96 * 1024;
pub const MAX_DOC_LINKS: usize = 64;
pub const MAX_URL_BYTES: usize = 1_024;

// Module display limits (§6 Modules)
pub const MAX_MODULE_INDENT_LEVEL: usize = 8;
pub const MODULE_INDENT_CELLS: usize = 2;

// Dashboard planner window limits (§6 Dashboard)
pub const DASHBOARD_UPCOMING_DAYS: i64 = 30;
pub const DASHBOARD_RECENT_DAYS: i64 = 7;
pub const DASHBOARD_PAST_WINDOW_DAYS: i64 = 30;

// Grades and What-If limits (§7, §9 Grades)
pub const MAX_GRADE_ASSIGNMENTS: usize = 2_048;
pub const MAX_GRADE_GROUPS: usize = 128;
pub const MAX_GRADE_OVERRIDES_PER_TAB: usize = 256;
pub const MAX_GRADE_MODES_PER_TAB: usize = 16;
pub const MAX_SCORE_INPUT_ASCII_LEN: usize = 16;
pub const MAX_SCORE_VALUE: f64 = 1_000_000.0;
pub const MAX_DROP_BISECTION_ITERS: usize = 64;

// Download and file limits (§8, §9 Downloads)
pub const MAX_DOWNLOAD_REDIRECTS: usize = 5;
pub const DOWNLOAD_WRITE_CHUNK_BYTES: usize = 64 * 1024;
pub const TRANSFER_DEADLINE: Duration = Duration::from_secs(15 * 60);
pub const MAX_PROGRESS_SAMPLE_HZ: u32 = 10;
pub const PROGRESS_SAMPLE_INTERVAL: Duration = Duration::from_millis(100);
pub const MAX_FILENAME_BYTES: usize = 120;
pub const MAX_REUSE_CHECK_SUFFIXES: u32 = 16;
