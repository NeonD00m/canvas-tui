use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, LOCATION};
use serde::Deserialize;
use tempfile::{NamedTempFile, TempPath};
use tokio::io::AsyncWriteExt;

use crate::api::client::{
    CanvasClient, build_page_url, deserialize_id, deserialize_opt_bool_default_false,
    deserialize_opt_datetime, deserialize_opt_id, deserialize_opt_string_bounded,
};
use crate::limits;
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, Id, Page};
use crate::models::files::{FileRow, FolderRow};
use crate::state::DownloadRequest;
use crate::state::navigation::PageAt;

/// Maximum collision suffix attempts when publishing a download without clobbering.
const MAX_NOCLOBBER_ATTEMPTS: u32 = 10_000;

/// Known executable, script, shortcut, and installer extensions blocked from auto-open (§8).
const BLOCKED_OPEN_EXTENSIONS: &[&str] = &[
    "exe", "msi", "msix", "bat", "cmd", "com", "scr", "ps1", "vbs", "vbe", "js", "jse", "wsf",
    "wsh", "hta", "lnk", "url", "reg", "sh", "app", "dmg", "pkg", "jar", "dll", "sys", "inf",
    "pif", "cpl",
];

#[derive(Deserialize)]
struct FolderDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    name: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_id")]
    parent_folder_id: Option<Id>,
    #[serde(default)]
    folders_count: Option<u32>,
    #[serde(default)]
    files_count: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    locked_for_user: bool,
}

impl From<FolderDto> for FolderRow {
    fn from(dto: FolderDto) -> Self {
        let name = dto
            .name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("Folder {}", dto.id).into_boxed_str());
        Self {
            id: dto.id,
            name,
            parent_folder_id: dto.parent_folder_id,
            folders_count: dto.folders_count,
            files_count: dto.files_count,
            locked_for_user: dto.locked_for_user,
        }
    }
}

/// Wire projection for file list entries. Deliberately omits `url` so signed download
/// URLs are never retained in `FileRow`.
#[derive(Deserialize)]
struct FileDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    display_name: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
    filename: Option<Box<str>>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    modified_at: Option<DateTime<Utc>>,
    #[serde(
        rename = "content-type",
        default,
        deserialize_with = "deserialize_opt_string_bounded"
    )]
    content_type: Option<Box<str>>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
    locked_for_user: bool,
}

impl From<FileDto> for FileRow {
    fn from(dto: FileDto) -> Self {
        let display_name = dto
            .display_name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| dto.filename.filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| format!("File {}", dto.id).into_boxed_str());
        Self {
            id: dto.id,
            display_name,
            size: dto.size,
            modified_at: dto.modified_at,
            content_type: dto.content_type,
            locked_for_user: dto.locked_for_user,
        }
    }
}

/// Outcome of a file download request, distinguishing newly streamed files from
/// already-downloaded local files that matched metadata and freshness checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadOutcome {
    Downloaded(PathBuf),
    Reused(PathBuf),
}

/// Private download metadata DTO. Deliberately does NOT implement `Debug` so the
/// signed `url` cannot leak into logs or error formatting.
#[derive(Deserialize)]
struct FileDownloadMetaDto {
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(rename = "content-type", default)]
    content_type: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_datetime")]
    modified_at: Option<DateTime<Utc>>,
    #[serde(default)]
    url: Option<String>,
}

impl CanvasClient {
    /// Resolve a course's root folder via `GET /api/v1/courses/{course}/folders/root`.
    pub async fn root_folder(&self, course: Id) -> ApiResult<FolderRow> {
        let path = format!("/api/v1/courses/{course}/folders/root");
        let dto: FolderDto = self.get_json_detail(&path, &path).await?;
        Ok(dto.into())
    }

    /// List one page of subfolders via `GET /api/v1/folders/{folder}/folders`.
    pub async fn folders(&self, folder: Id, at: &PageAt) -> ApiResult<Page<FolderRow>> {
        let base_path = format!("/api/v1/folders/{folder}/folders");
        let path_and_query = build_page_url(&base_path, &[], at)?;
        let (mut dtos, links): (Vec<FolderDto>, _) = self
            .get_json_collection(&path_and_query, &base_path)
            .await?;
        dtos.truncate(limits::MAX_ROWS_PER_PAGE);
        let rows = dtos.into_iter().map(Into::into).collect();
        Ok(Page {
            rows,
            prev: links.prev,
            next: links.next,
        })
    }

    /// List one page of files via `GET /api/v1/folders/{folder}/files`.
    pub async fn files(&self, folder: Id, at: &PageAt) -> ApiResult<Page<FileRow>> {
        let base_path = format!("/api/v1/folders/{folder}/files");
        let path_and_query = build_page_url(&base_path, &[], at)?;
        let (mut dtos, links): (Vec<FileDto>, _) = self
            .get_json_collection(&path_and_query, &base_path)
            .await?;
        dtos.truncate(limits::MAX_ROWS_PER_PAGE);
        let rows = dtos.into_iter().map(Into::into).collect();
        Ok(Page {
            rows,
            prev: links.prev,
            next: links.next,
        })
    }

    /// Resolve fresh file metadata, release the shared API permit, then stream the binary
    /// payload to an exclusive temporary file and publish it without clobbering.
    #[allow(dead_code)]
    pub async fn download(&self, request: DownloadRequest) -> ApiResult<PathBuf> {
        match self.download_or_reuse(request, false).await? {
            DownloadOutcome::Downloaded(path) | DownloadOutcome::Reused(path) => Ok(path),
        }
    }

    /// Resolve fresh file metadata; when `reuse_existing` is true and a regular file in
    /// `request.directory` matches the sanitized filename (or up to
    /// `limits::MAX_REUSE_CHECK_SUFFIXES` numbered siblings), exact `size`, and
    /// `local_mtime >= remote_modified_at`, return `DownloadOutcome::Reused` without
    /// downloading the file body.
    pub async fn download_or_reuse(
        &self,
        request: DownloadRequest,
        reuse_existing: bool,
    ) -> ApiResult<DownloadOutcome> {
        if !request.directory.is_dir() {
            return Err(ApiError::new(
                ApiErrorKind::LocalIo,
                "download directory does not exist or is not a directory",
            ));
        }

        // Acquire and release `api_slot` strictly inside `get_json_detail` so browsing
        // can continue concurrently while the file body streams.
        let meta_path = format!("/api/v1/courses/{}/files/{}", request.course, request.file);
        let meta: FileDownloadMetaDto = self.get_json_detail(&meta_path, &meta_path).await?;

        let FileDownloadMetaDto {
            filename,
            display_name,
            content_type: meta_content_type,
            size,
            modified_at,
            url,
        } = meta;

        let raw_name = filename
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| display_name.as_deref().filter(|s| !s.trim().is_empty()))
            .unwrap_or("");
        let sanitized_name = sanitize_filename(raw_name, request.file);

        if reuse_existing
            && let Some(existing) =
                find_matching_existing_file(&request.directory, &sanitized_name, size, modified_at)
        {
            drop((filename, display_name, url));
            return Ok(DownloadOutcome::Reused(existing));
        }

        let raw_url = url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError::new(
                    ApiErrorKind::InvalidResponse,
                    "file metadata did not include a download URL",
                )
            })?;

        let download_url = parse_and_validate_download_url(raw_url, self.base_url())?;
        // Drop metadata strings (including the signed URL) before starting the transfer loop.
        drop((filename, display_name, url));

        let transfer_fut = self.stream_download(
            download_url,
            &sanitized_name,
            meta_content_type.as_deref(),
            &request.directory,
        );

        match tokio::time::timeout(limits::TRANSFER_DEADLINE, transfer_fut).await {
            Ok(Ok(path)) => Ok(DownloadOutcome::Downloaded(path)),
            Ok(Err(err)) => Err(err),
            Err(_elapsed) => Err(ApiError::new(
                ApiErrorKind::Transport,
                "file download exceeded transfer deadline",
            )),
        }
    }

    async fn stream_download(
        &self,
        initial_url: Url,
        sanitized_name: &str,
        meta_content_type: Option<&str>,
        directory: &Path,
    ) -> ApiResult<PathBuf> {
        let mut current_url = initial_url;
        let mut still_same_origin = self.is_same_origin(&current_url);

        let mut resp = {
            let mut final_resp = None;
            for hop in 0..=limits::MAX_DOWNLOAD_REDIRECTS {
                if is_login_path(current_url.path()) {
                    return Err(ApiError::new(
                        ApiErrorKind::Authentication,
                        "download redirected to login page",
                    ));
                }

                let mut req = self.http().get(current_url.clone());
                if still_same_origin {
                    req = self.attach_auth_if_same_origin(&current_url, req);
                }

                let resp = req.send().await.map_err(|err| {
                    let msg = if err.is_timeout() {
                        "file download request timed out"
                    } else if err.is_connect() {
                        "failed to connect for file download"
                    } else {
                        "file download transport error"
                    };
                    ApiError::new(ApiErrorKind::Transport, msg)
                })?;

                let status = resp.status();
                if status.is_redirection() {
                    if hop == limits::MAX_DOWNLOAD_REDIRECTS {
                        return Err(ApiError::new(
                            ApiErrorKind::InvalidResponse,
                            "file download exceeded maximum redirect limit",
                        ));
                    }

                    let location = resp
                        .headers()
                        .get(LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            ApiError::new(
                                ApiErrorKind::InvalidResponse,
                                "download redirect missing Location header",
                            )
                        })?;

                    let next_url = current_url.join(location).map_err(|_| {
                        ApiError::new(
                            ApiErrorKind::InvalidResponse,
                            "download redirect contained an invalid URL",
                        )
                    })?;

                    validate_download_url(&next_url, self.base_url())?;
                    if is_login_path(next_url.path()) {
                        return Err(ApiError::new(
                            ApiErrorKind::Authentication,
                            "download redirected to login page",
                        ));
                    }

                    // Once redirected off the configured origin, never attach Canvas credentials
                    // again on subsequent hops (even if redirected back to the Canvas origin).
                    still_same_origin = still_same_origin && self.is_same_origin(&next_url);
                    current_url = next_url;
                    continue;
                }

                final_resp = Some(resp);
                break;
            }

            final_resp.ok_or_else(|| {
                ApiError::new(
                    ApiErrorKind::InvalidResponse,
                    "file download exceeded maximum redirect limit",
                )
            })?
        };

        let status = resp.status();
        match status.as_u16() {
            206 => {
                return Err(ApiError::new(
                    ApiErrorKind::InvalidResponse,
                    "partial HTTP response (206) is not supported for downloads",
                ));
            }
            401 => {
                return Err(ApiError::new(
                    ApiErrorKind::Authentication,
                    "authentication required for file download (HTTP 401)",
                ));
            }
            403 => {
                return Err(ApiError::new(
                    ApiErrorKind::Permission,
                    "access denied for file download (HTTP 403)",
                ));
            }
            404 => {
                return Err(ApiError::new(
                    ApiErrorKind::Missing,
                    "file not found (HTTP 404)",
                ));
            }
            429 => {
                return Err(ApiError::new(
                    ApiErrorKind::Throttled,
                    "rate limited during file download (HTTP 429)",
                ));
            }
            code if !status.is_success() => {
                return Err(ApiError::new(
                    ApiErrorKind::InvalidResponse,
                    format!("file download failed (HTTP {code})"),
                ));
            }
            _ => {}
        }

        let resp_media_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(extract_media_type);
        let meta_is_html = meta_content_type
            .and_then(extract_media_type)
            .is_some_and(is_html_media_type);
        if resp_media_type.is_some_and(is_html_media_type) && !meta_is_html {
            return Err(ApiError::new(
                ApiErrorKind::Authentication,
                "unexpected HTML response instead of file content",
            ));
        }

        let expected_len = resp.content_length();

        // Create an exclusively owned temporary file inside the target directory so
        // `persist_noclobber` works atomically on the same filesystem.
        let temp = NamedTempFile::new_in(directory).map_err(|_| {
            ApiError::new(
                ApiErrorKind::LocalIo,
                "failed to create temporary download file",
            )
        })?;
        let (std_file, temp_path) = temp.into_parts();
        let mut async_file = tokio::fs::File::from_std(std_file);

        let mut bytes_written: u64 = 0;
        loop {
            let chunk_res = tokio::time::timeout(limits::IDLE_READ_TIMEOUT, resp.chunk()).await;
            let chunk = match chunk_res {
                Ok(Ok(Some(bytes))) => bytes,
                Ok(Ok(None)) => break,
                Ok(Err(err)) => {
                    let msg = if err.is_timeout() {
                        "file download stalled (read timeout)"
                    } else {
                        "file download interrupted during transfer"
                    };
                    return Err(ApiError::new(ApiErrorKind::Transport, msg));
                }
                Err(_elapsed) => {
                    return Err(ApiError::new(
                        ApiErrorKind::Transport,
                        "file download stalled (read timeout)",
                    ));
                }
            };

            let mut offset = 0usize;
            while offset < chunk.len() {
                let end = (offset + limits::DOWNLOAD_WRITE_CHUNK_BYTES).min(chunk.len());
                async_file
                    .write_all(&chunk[offset..end])
                    .await
                    .map_err(|_| {
                        ApiError::new(
                            ApiErrorKind::LocalIo,
                            "failed writing downloaded file to disk",
                        )
                    })?;
                offset = end;
            }

            bytes_written = bytes_written
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| {
                    ApiError::new(ApiErrorKind::Limit, "downloaded file size overflowed")
                })?;
        }

        async_file.flush().await.map_err(|_| {
            ApiError::new(
                ApiErrorKind::LocalIo,
                "failed flushing downloaded file to disk",
            )
        })?;
        async_file.shutdown().await.map_err(|_| {
            ApiError::new(
                ApiErrorKind::LocalIo,
                "failed closing downloaded file handle",
            )
        })?;
        // Ensure the OS file handle is closed before persisting/renaming (required on Windows).
        drop(async_file);

        if let Some(expected) = expected_len
            && bytes_written != expected
        {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                format!(
                    "download size mismatch (expected {expected} bytes, received {bytes_written})"
                ),
            ));
        }

        persist_noclobber_with_suffix(temp_path, directory, sanitized_name)
    }
}

/// Sanitize a Canvas metadata filename into a single Windows- and POSIX-safe basename:
/// - keeps only the final path segment
/// - strips control characters and Windows-forbidden characters (`/ \ : * ? " < > |`)
/// - strips trailing dots and spaces
/// - rejects empty names, `.`/`..`, and Windows reserved device names (`CON`, `PRN`, `AUX`,
///   `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`, case-insensitive with or without extension)
/// - falls back to `canvas-file-{file_id}` when rejected or empty
/// - caps length at `limits::MAX_FILENAME_BYTES` (120 UTF-8 bytes), preserving extension
pub(crate) fn sanitize_filename(raw: &str, file_id: Id) -> String {
    let fallback = || format!("canvas-file-{file_id}");

    // Drop control characters first so trailing separators aren't disguised.
    let without_controls: String = raw.chars().filter(|c| !c.is_control()).collect();

    // Extract single basename across both POSIX and Windows separators.
    let trimmed_seps = without_controls.trim_end_matches(['/', '\\']);
    let basename = trimmed_seps.rsplit(['/', '\\']).next().unwrap_or("");

    let mut cleaned = String::with_capacity(basename.len());
    for ch in basename.chars() {
        if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            continue;
        }
        cleaned.push(ch);
    }

    let trimmed = normalize_filename_edges(&cleaned);
    if is_invalid_or_reserved_filename(trimmed) {
        return fallback();
    }

    let capped = cap_filename_bytes(trimmed, limits::MAX_FILENAME_BYTES);
    let final_name = normalize_filename_edges(&capped);
    if is_invalid_or_reserved_filename(final_name) {
        return fallback();
    }

    final_name.to_owned()
}

fn normalize_filename_edges(s: &str) -> &str {
    s.trim_start_matches(' ').trim_end_matches(['.', ' '])
}

fn is_invalid_or_reserved_filename(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return true;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    is_windows_device_name(stem)
}

fn is_windows_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn cap_filename_bytes(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_owned();
    }

    if let Some(dot) = name.rfind('.')
        && dot > 0
    {
        let ext = &name[dot..];
        let ext_valid = ext.len() > 1
            && ext.len() < max_bytes
            && ext.len() <= 32
            && !ext.chars().any(char::is_whitespace);
        if ext_valid {
            let max_stem = max_bytes - ext.len();
            let stem_cut = truncate_utf8_bytes(&name[..dot], max_stem);
            let stem = stem_cut.trim_end_matches(['.', ' ']);
            if !stem.is_empty() && !is_windows_device_name(stem) {
                let mut out = String::with_capacity(stem.len() + ext.len());
                out.push_str(stem);
                out.push_str(ext);
                return out;
            }
        }
    }

    truncate_utf8_bytes(name, max_bytes).to_owned()
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn format_collision_name(filename: &str, attempt: u32) -> String {
    if attempt == 0 {
        return filename.to_owned();
    }
    let suffix = format!(" ({attempt})");
    let max_bytes = limits::MAX_FILENAME_BYTES;
    if let Some(dot) = filename.rfind('.')
        && dot > 0
    {
        let stem = &filename[..dot];
        let ext = &filename[dot..];
        if ext.len() + suffix.len() < max_bytes {
            let max_stem = max_bytes - ext.len() - suffix.len();
            let stem_cut = truncate_utf8_bytes(stem, max_stem).trim_end_matches(['.', ' ']);
            if !stem_cut.is_empty() {
                return format!("{stem_cut}{suffix}{ext}");
            }
        }
    }
    let max_base = max_bytes.saturating_sub(suffix.len());
    let base_cut = truncate_utf8_bytes(filename, max_base).trim_end_matches(['.', ' ']);
    format!("{base_cut}{suffix}")
}

/// Search `dir` for `filename` and up to `limits::MAX_REUSE_CHECK_SUFFIXES` numbered
/// siblings (`stem (1).ext`..`stem (16).ext`) that are regular non-symlink files
/// matching `expected_size` and at least as fresh as `remote_modified_at`.
fn find_matching_existing_file(
    dir: &Path,
    filename: &str,
    expected_size: Option<u64>,
    remote_modified_at: Option<DateTime<Utc>>,
) -> Option<PathBuf> {
    let expected = expected_size?;
    for attempt in 0..=limits::MAX_REUSE_CHECK_SUFFIXES {
        let candidate_name = format_collision_name(filename, attempt);
        let candidate = dir.join(candidate_name);
        let Ok(meta) = std::fs::symlink_metadata(&candidate) else {
            continue;
        };
        if !meta.file_type().is_file() || meta.len() != expected {
            continue;
        }
        if let Some(remote_dt) = remote_modified_at {
            let Ok(local_sys) = meta.modified() else {
                continue;
            };
            let local_dt: DateTime<Utc> = local_sys.into();
            if local_dt < remote_dt {
                continue;
            }
        }
        let abs = std::path::absolute(&candidate).unwrap_or(candidate);
        return Some(abs);
    }
    None
}

/// Atomically persist `temp_path` into `dir` using `persist_noclobber`, retrying with
/// numbered suffixes (`stem (1).ext`, `stem (2).ext`, ...) on `AlreadyExists` collisions.
pub(crate) fn persist_noclobber_with_suffix(
    mut temp_path: TempPath,
    dir: &Path,
    filename: &str,
) -> ApiResult<PathBuf> {
    for attempt in 0..=MAX_NOCLOBBER_ATTEMPTS {
        let candidate_name = format_collision_name(filename, attempt);
        let candidate = dir.join(candidate_name);
        match temp_path.persist_noclobber(&candidate) {
            Ok(()) => {
                let abs = std::path::absolute(&candidate).unwrap_or(candidate);
                return Ok(abs);
            }
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
                temp_path = err.path;
            }
            Err(_) => {
                return Err(ApiError::new(
                    ApiErrorKind::LocalIo,
                    "failed to save downloaded file to destination directory",
                ));
            }
        }
    }

    Err(ApiError::new(
        ApiErrorKind::LocalIo,
        "too many filename collisions in download directory",
    ))
}

/// Return `true` only when `path` does not carry a blocked executable, script, shortcut,
/// or installer extension (§8).
pub(crate) fn is_safe_to_open(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return true;
    };
    let lower = ext.to_ascii_lowercase();
    !BLOCKED_OPEN_EXTENSIONS.contains(&lower.as_str())
}

/// Launch a completed local download in the OS default handler on the blocking pool.
/// Rejects blocked executable/script/shortcut/installer types and URL strings.
pub(crate) async fn open_saved_file(path: PathBuf) -> ApiResult<()> {
    let path_str = path.to_string_lossy();
    let lower = path_str.to_ascii_lowercase();
    if path.as_os_str().is_empty()
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
    {
        return Err(ApiError::new(
            ApiErrorKind::Permission,
            "refusing to open non-local path",
        ));
    }
    if !is_safe_to_open(&path) {
        return Err(ApiError::new(
            ApiErrorKind::Permission,
            "this file type is save-only and will not be opened automatically",
        ));
    }

    tokio::task::spawn_blocking(move || open::that_detached(&path))
        .await
        .map_err(|_| ApiError::new(ApiErrorKind::LocalIo, "file launcher task failed"))?
        .map_err(|_| {
            ApiError::new(
                ApiErrorKind::LocalIo,
                "failed to open saved file with the default application",
            )
        })
}

fn parse_and_validate_download_url(raw: &str, base: &Url) -> ApiResult<Url> {
    let parsed = Url::parse(raw).map_err(|_| {
        ApiError::new(
            ApiErrorKind::InvalidResponse,
            "file metadata contained an invalid download URL",
        )
    })?;
    validate_download_url(&parsed, base)?;
    Ok(parsed)
}

fn validate_download_url(url: &Url, base: &Url) -> ApiResult<()> {
    if !url.has_host() {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "download URL must include a host",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "download URL must not contain credentials",
        ));
    }

    let allow_loopback_http =
        base.scheme() == "http" && is_loopback_host(base) && is_loopback_host(url);
    let scheme_ok = url.scheme() == "https" || (url.scheme() == "http" && allow_loopback_http);
    if !scheme_ok {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "download URL must use HTTPS",
        ));
    }

    Ok(())
}

fn is_loopback_host(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    )
}

fn is_login_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("/login")
        || lower.contains("/sso")
        || lower.contains("/saml")
        || lower.contains("/oauth")
        || lower.contains("/cas")
        || lower.contains("/adfs")
        || lower.contains("/shibboleth")
}

fn extract_media_type(header_value: &str) -> Option<&str> {
    let mt = header_value.split(';').next()?.trim();
    if mt.is_empty() { None } else { Some(mt) }
}

fn is_html_media_type(media_type: &str) -> bool {
    media_type.eq_ignore_ascii_case("text/html")
        || media_type.eq_ignore_ascii_case("application/xhtml+xml")
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use reqwest::Url;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::api::client::AuthHeader;
    use crate::limits;
    use crate::state::navigation::PageAt;

    #[derive(Clone)]
    struct RecordedRequest {
        path_and_query: String,
        auth_header: Option<String>,
    }

    struct StubResponse {
        status: &'static str,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    }

    impl StubResponse {
        fn json(status: &'static str, body: impl Into<String>) -> Self {
            Self {
                status,
                headers: vec![("Content-Type", "application/json; charset=utf-8".to_owned())],
                body: body.into().into_bytes(),
            }
        }
    }

    async fn spawn_server<F>(handler: F) -> (String, Arc<Mutex<Vec<RecordedRequest>>>)
    where
        F: Fn(&RecordedRequest) -> StubResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let recorded = Arc::clone(&recorded_bg);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::with_capacity(2048);
                    let mut tmp = [0u8; 1024];
                    loop {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16 * 1024 {
                            break;
                        }
                    }

                    let req_text = String::from_utf8_lossy(&buf);
                    let mut lines = req_text.lines();
                    let first = lines.next().unwrap_or("");
                    let path_and_query = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let mut auth_header = None;
                    for line in lines {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("authorization")
                        {
                            auth_header = Some(v.trim().to_owned());
                        }
                    }

                    let rec = RecordedRequest {
                        path_and_query,
                        auth_header,
                    };
                    let resp = handler(&rec);
                    recorded.lock().unwrap().push(rec);

                    let mut head = format!("HTTP/1.1 {}\r\nConnection: close\r\n", resp.status);
                    let has_cl = resp
                        .headers
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));
                    for (k, v) in &resp.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    if !has_cl {
                        head.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
                    }
                    head.push_str("\r\n");

                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&resp.body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), recorded)
    }

    fn test_client(base: &str) -> CanvasClient {
        CanvasClient::new(
            Url::parse(base).unwrap(),
            AuthHeader::pat("secret-pat").unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn files_deserializes_hyphenated_content_type_and_drops_url() {
        let (base, _) = spawn_server(|req| {
            if req.path_and_query.starts_with("/api/v1/folders/7/files") {
                StubResponse::json(
                    "200 OK",
                    r#"[
                        {
                            "id": "42",
                            "display_name": "Lecture 1.pdf",
                            "filename": "lecture_1.pdf",
                            "size": 12345,
                            "modified_at": "2026-01-15T18:30:00Z",
                            "content-type": "application/pdf",
                            "url": "https://storage.example.com/signed?signature=secret",
                            "locked_for_user": false
                        }
                    ]"#,
                )
            } else {
                StubResponse::json("404 Not Found", r#"{"errors":[]}"#)
            }
        })
        .await;

        let client = test_client(&base);
        let page = client.files(Id(7), &PageAt::first()).await.unwrap();
        assert_eq!(page.rows.len(), 1);
        let file = &page.rows[0];
        assert_eq!(file.id, Id(42));
        assert_eq!(file.display_name.as_ref(), "Lecture 1.pdf");
        assert_eq!(file.size, Some(12345));
        assert_eq!(file.content_type.as_deref(), Some("application/pdf"));
        assert!(!file.locked_for_user);
        // Ensure signed URL does not appear anywhere in Debug formatting of FileRow.
        let dbg = format!("{file:?}");
        assert!(!dbg.contains("signed"));
        assert!(!dbg.contains("secret"));
    }

    #[tokio::test]
    async fn root_folder_403_returns_permission_error() {
        let (base, _) = spawn_server(|_| {
            StubResponse::json("403 Forbidden", r#"{"status":"unauthorized","errors":[]}"#)
        })
        .await;

        let client = test_client(&base);
        let err = client.root_folder(Id(99)).await.unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Permission);
    }

    #[tokio::test]
    async fn folders_lists_subfolders() {
        let (base, _) = spawn_server(|req| {
            if req.path_and_query.starts_with("/api/v1/folders/10/folders") {
                StubResponse::json(
                    "200 OK",
                    r#"[
                        {
                            "id": 11,
                            "name": "Weeks",
                            "parent_folder_id": 10,
                            "folders_count": 2,
                            "files_count": 5,
                            "locked_for_user": true
                        }
                    ]"#,
                )
            } else {
                StubResponse::json("404 Not Found", "{}")
            }
        })
        .await;

        let client = test_client(&base);
        let page = client.folders(Id(10), &PageAt::first()).await.unwrap();
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].id, Id(11));
        assert_eq!(page.rows[0].name.as_ref(), "Weeks");
        assert_eq!(page.rows[0].parent_folder_id, Some(Id(10)));
        assert!(page.rows[0].locked_for_user);
    }

    #[test]
    fn sanitize_filename_handles_windows_reserved_traversal_controls_and_length() {
        assert_eq!(sanitize_filename("CON.txt", Id(7)), "canvas-file-7");
        assert_eq!(sanitize_filename("nul", Id(8)), "canvas-file-8");
        assert_eq!(sanitize_filename("com1.tar.gz", Id(9)), "canvas-file-9");
        assert_eq!(sanitize_filename("lpt9", Id(10)), "canvas-file-10");
        assert_eq!(sanitize_filename("CON .pdf", Id(11)), "canvas-file-11");

        assert_eq!(sanitize_filename("report.pdf...  ", Id(1)), "report.pdf");
        assert_eq!(sanitize_filename("../../evil", Id(2)), "evil");
        assert_eq!(sanitize_filename("..\\..\\secret.txt", Id(3)), "secret.txt");
        assert_eq!(sanitize_filename("a\x00b\x1fc.pdf", Id(4)), "abc.pdf");
        assert_eq!(
            sanitize_filename("a:b*c?d\"e<f>g|h.txt", Id(5)),
            "abcdefgh.txt"
        );
        assert_eq!(sanitize_filename("", Id(12)), "canvas-file-12");
        assert_eq!(sanitize_filename("..", Id(13)), "canvas-file-13");
        assert_eq!(sanitize_filename("   ...", Id(14)), "canvas-file-14");

        // >120 UTF-8 bytes preserving `.pdf`
        let long_name = format!("{}.pdf", "é".repeat(80)); // 164 bytes
        let sanitized = sanitize_filename(&long_name, Id(15));
        assert!(sanitized.len() <= limits::MAX_FILENAME_BYTES);
        assert!(sanitized.ends_with(".pdf"));
        assert!(!sanitized.ends_with(['.', ' ']));
    }

    #[tokio::test]
    async fn download_strips_auth_on_cross_origin_redirect_and_keeps_it_stripped() {
        // Use 127.0.0.1 (origin_a) vs localhost (origin_b) as distinct loopback origins.
        let origin_a_holder = Arc::new(Mutex::new(String::new()));
        let origin_b_holder = Arc::new(Mutex::new(String::new()));

        let a_for_b = Arc::clone(&origin_a_holder);
        let (origin_b_raw, origin_b_reqs) = spawn_server(move |req| {
            let a_base = a_for_b.lock().unwrap().clone();
            if req.path_and_query == "/cdn-hop" {
                StubResponse {
                    status: "302 Found",
                    headers: vec![("Location", format!("{a_base}/back-on-canvas"))],
                    body: Vec::new(),
                }
            } else {
                StubResponse::json("404 Not Found", "{}")
            }
        })
        .await;
        let origin_b = origin_b_raw.replace("127.0.0.1", "localhost");
        *origin_b_holder.lock().unwrap() = origin_b.clone();

        let a_for_a = Arc::clone(&origin_a_holder);
        let b_for_a = Arc::clone(&origin_b_holder);
        let (origin_a, origin_a_reqs) = spawn_server(move |req| {
            let a_base = a_for_a.lock().unwrap().clone();
            let b_base = b_for_a.lock().unwrap().clone();
            match req.path_and_query.as_str() {
                "/api/v1/courses/1/files/2" => StubResponse::json(
                    "200 OK",
                    format!(
                        r#"{{
                            "id": 2,
                            "filename": "syllabus.pdf",
                            "content-type": "application/pdf",
                            "url": "{a_base}/download-start?sig=topsecret"
                        }}"#
                    ),
                ),
                "/download-start?sig=topsecret" => StubResponse {
                    status: "302 Found",
                    headers: vec![("Location", format!("{b_base}/cdn-hop"))],
                    body: Vec::new(),
                },
                "/back-on-canvas" => StubResponse {
                    status: "200 OK",
                    headers: vec![("Content-Type", "application/pdf".to_owned())],
                    body: b"%PDF-1.7 hello".to_vec(),
                },
                _ => StubResponse::json("404 Not Found", "{}"),
            }
        })
        .await;
        *origin_a_holder.lock().unwrap() = origin_a.clone();

        let dir = tempdir().unwrap();
        let client = test_client(&origin_a);
        let saved = client
            .download(DownloadRequest {
                course: Id(1),
                file: Id(2),
                directory: dir.path().to_path_buf(),
            })
            .await
            .unwrap();

        assert!(saved.is_absolute());
        assert_eq!(std::fs::read(&saved).unwrap(), b"%PDF-1.7 hello");

        let a_log = origin_a_reqs.lock().unwrap();
        let meta_req = a_log
            .iter()
            .find(|r| r.path_and_query == "/api/v1/courses/1/files/2")
            .unwrap();
        assert_eq!(meta_req.auth_header.as_deref(), Some("Bearer secret-pat"));

        let first_hop = a_log
            .iter()
            .find(|r| r.path_and_query == "/download-start?sig=topsecret")
            .unwrap();
        assert_eq!(first_hop.auth_header.as_deref(), Some("Bearer secret-pat"));

        // Hop on origin_b (cross-origin) MUST NOT carry Authorization.
        let b_log = origin_b_reqs.lock().unwrap();
        assert_eq!(b_log.len(), 1);
        assert_eq!(b_log[0].auth_header, None);

        // Final hop back on origin_a (exact configured origin, after cross-origin hop)
        // MUST STILL NOT carry Authorization!
        let final_req = a_log
            .iter()
            .find(|r| r.path_and_query == "/back-on-canvas")
            .unwrap();
        assert_eq!(final_req.auth_header, None);
    }

    #[tokio::test]
    async fn download_rejects_more_than_five_redirects() {
        let base_holder = Arc::new(Mutex::new(String::new()));
        let base_for_handler = Arc::clone(&base_holder);
        let (base, _) = spawn_server(move |req| {
            let b = base_for_handler.lock().unwrap().clone();
            if req.path_and_query == "/api/v1/courses/1/files/3" {
                StubResponse::json(
                    "200 OK",
                    format!(
                        r#"{{"id":3,"filename":"loop.bin","content-type":"application/octet-stream","url":"{b}/hop/0"}}"#
                    ),
                )
            } else if let Some(n) = req.path_and_query.strip_prefix("/hop/") {
                let next = n.parse::<usize>().unwrap() + 1;
                StubResponse {
                    status: "302 Found",
                    headers: vec![("Location", format!("{b}/hop/{next}"))],
                    body: Vec::new(),
                }
            } else {
                StubResponse::json("404 Not Found", "{}")
            }
        })
        .await;
        *base_holder.lock().unwrap() = base.clone();

        let dir = tempdir().unwrap();
        let client = test_client(&base);
        let err = client
            .download(DownloadRequest {
                course: Id(1),
                file: Id(3),
                directory: dir.path().to_path_buf(),
            })
            .await
            .unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::InvalidResponse);
        assert!(err.message.contains("redirect"));
    }

    #[tokio::test]
    async fn download_rejects_unexpected_html_response() {
        let base_holder = Arc::new(Mutex::new(String::new()));
        let base_for_handler = Arc::clone(&base_holder);
        let (base, _) = spawn_server(move |req| {
            let b = base_for_handler.lock().unwrap().clone();
            match req.path_and_query.as_str() {
                "/api/v1/courses/1/files/4" => StubResponse::json(
                    "200 OK",
                    format!(
                        r#"{{"id":4,"filename":"doc.pdf","content-type":"application/pdf","url":"{b}/dl"}}"#
                    ),
                ),
                "/dl" => StubResponse {
                    status: "200 OK",
                    headers: vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                    body: b"<html><body>Please sign in</body></html>".to_vec(),
                },
                _ => StubResponse::json("404 Not Found", "{}"),
            }
        })
        .await;
        *base_holder.lock().unwrap() = base.clone();

        let dir = tempdir().unwrap();
        let client = test_client(&base);
        let err = client
            .download(DownloadRequest {
                course: Id(1),
                file: Id(4),
                directory: dir.path().to_path_buf(),
            })
            .await
            .unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Authentication);
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn download_rejects_content_length_mismatch_and_cleans_temp_file() {
        let base_holder = Arc::new(Mutex::new(String::new()));
        let base_for_handler = Arc::clone(&base_holder);
        let (base, _) = spawn_server(move |req| {
            let b = base_for_handler.lock().unwrap().clone();
            match req.path_and_query.as_str() {
                "/api/v1/courses/1/files/5" => StubResponse::json(
                    "200 OK",
                    format!(
                        r#"{{"id":5,"filename":"short.bin","content-type":"application/octet-stream","url":"{b}/dl"}}"#
                    ),
                ),
                "/dl" => StubResponse {
                    status: "200 OK",
                    headers: vec![
                        ("Content-Type", "application/octet-stream".to_owned()),
                        ("Content-Length", "100".to_owned()),
                    ],
                    body: b"only10byte".to_vec(),
                },
                _ => StubResponse::json("404 Not Found", "{}"),
            }
        })
        .await;
        *base_holder.lock().unwrap() = base.clone();

        let dir = tempdir().unwrap();
        let client = test_client(&base);
        let err = client
            .download(DownloadRequest {
                course: Id(1),
                file: Id(5),
                directory: dir.path().to_path_buf(),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(
                err.kind,
                ApiErrorKind::InvalidResponse | ApiErrorKind::Transport
            ),
            "unexpected error kind: {:?}",
            err.kind
        );
        assert!(
            err.message.contains("mismatch") || err.message.contains("interrupted"),
            "unexpected error message: {}",
            err.message
        );
        // Temporary file must be deleted automatically on failure.
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn persist_noclobber_creates_numbered_suffix_without_clobbering() {
        let dir = tempdir().unwrap();
        let existing = dir.path().join("name.pdf");
        std::fs::write(&existing, b"original").unwrap();

        let mut tmp = NamedTempFile::new_in(dir.path()).unwrap();
        tmp.write_all(b"second").unwrap();
        let (_f, temp_path) = tmp.into_parts();
        drop(_f);

        let saved = persist_noclobber_with_suffix(temp_path, dir.path(), "name.pdf").unwrap();
        assert_eq!(saved.file_name().unwrap(), "name (1).pdf");
        assert!(saved.is_absolute());
        assert_eq!(std::fs::read(&existing).unwrap(), b"original");
        assert_eq!(std::fs::read(&saved).unwrap(), b"second");
    }

    #[test]
    fn is_safe_to_open_blocks_executables_and_allows_documents() {
        assert!(!is_safe_to_open(Path::new("installer.exe")));
        assert!(!is_safe_to_open(Path::new("SCRIPT.PS1")));
        assert!(!is_safe_to_open(Path::new("shortcut.lnk")));
        assert!(!is_safe_to_open(Path::new("run.bat")));
        assert!(!is_safe_to_open(Path::new("setup.msi")));
        assert!(!is_safe_to_open(Path::new("drop.js")));

        assert!(is_safe_to_open(Path::new("notes.pdf")));
        assert!(is_safe_to_open(Path::new("readme.txt")));
        assert!(is_safe_to_open(Path::new("slides.pptx")));
        assert!(is_safe_to_open(Path::new("LICENSE")));
    }

    #[test]
    fn find_matching_existing_file_checks_size_freshness_and_numbered_siblings() {
        let dir = tempdir().unwrap();
        let past = DateTime::parse_from_rfc3339("2020-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let future = Utc::now() + chrono::Duration::hours(24);

        let base = dir.path().join("homework.pdf");
        std::fs::write(&base, b"12345").unwrap();

        // Exact size + older remote modified_at -> reuses base file.
        assert_eq!(
            find_matching_existing_file(dir.path(), "homework.pdf", Some(5), Some(past)),
            Some(std::path::absolute(&base).unwrap())
        );
        // Missing size -> never reuses.
        assert_eq!(
            find_matching_existing_file(dir.path(), "homework.pdf", None, Some(past)),
            None
        );
        // Newer remote modified_at -> does not reuse stale local file.
        assert_eq!(
            find_matching_existing_file(dir.path(), "homework.pdf", Some(5), Some(future)),
            None
        );
        // Stale base (size 5) + matching numbered sibling (size 7) -> reuses sibling.
        let sibling = dir.path().join("homework (1).pdf");
        std::fs::write(&sibling, b"1234567").unwrap();
        assert_eq!(
            find_matching_existing_file(dir.path(), "homework.pdf", Some(7), Some(past)),
            Some(std::path::absolute(&sibling).unwrap())
        );
    }

    #[tokio::test]
    async fn download_or_reuse_skips_binary_fetch_when_matching_and_redownloads_on_save() {
        let dir = tempdir().unwrap();
        let existing = dir.path().join("syllabus.pdf");
        std::fs::write(&existing, b"hello!").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = Url::parse(&format!("http://127.0.0.1:{}", addr.port())).unwrap();
        let dl_url = format!("{base_url}files/syllabus.pdf");
        let meta_body = serde_json::json!({
            "filename": "syllabus.pdf",
            "content-type": "application/pdf",
            "size": 6,
            "modified_at": "2020-01-01T00:00:00Z",
            "url": dl_url,
        })
        .to_string();

        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                while let Ok(n) = stream.read(&mut tmp).await {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let req_line = head.lines().next().unwrap_or("").to_owned();
                seen.push(req_line.clone());
                if req_line.starts_with("GET /api/v1/courses/1/files/99 ") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        meta_body.len(),
                        meta_body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                } else {
                    let body = b"hello!";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/pdf\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.write_all(body).await;
                }
            }
            seen
        });

        let client = CanvasClient::new(base_url, AuthHeader::pat("tok").unwrap()).unwrap();
        let req = DownloadRequest {
            course: Id(1),
            file: Id(99),
            directory: dir.path().to_path_buf(),
        };

        // reuse_existing = true: hits metadata ONLY and returns Reused(existing).
        let reused = client.download_or_reuse(req.clone(), true).await.unwrap();
        assert_eq!(
            reused,
            DownloadOutcome::Reused(std::path::absolute(&existing).unwrap())
        );

        // reuse_existing = false: downloads a fresh numbered copy without clobbering.
        let downloaded = client.download_or_reuse(req, false).await.unwrap();
        match downloaded {
            DownloadOutcome::Downloaded(p) => {
                assert_eq!(p.file_name().unwrap(), "syllabus (1).pdf");
            }
            other => panic!("expected Downloaded, got {other:?}"),
        }

        let seen = server.await.unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[0].starts_with("GET /api/v1/courses/1/files/99 "));
        assert!(seen[1].starts_with("GET /api/v1/courses/1/files/99 "));
        assert!(seen[2].starts_with("GET /files/syllabus.pdf "));
    }
}
