use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::limits;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Id(pub u64);

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Opaque pagination cursor containing a validated path and query string.
/// Constructible only by the pagination validator (`api::pagination`).
#[derive(Clone, PartialEq, Eq)]
pub struct PageCursor(Box<str>);

impl PageCursor {
    pub(crate) fn from_validated(raw: Box<str>) -> Result<Self, ApiError> {
        if raw.is_empty() || raw.len() > limits::MAX_CURSOR_BYTES {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "pagination cursor exceeds allowed size",
            ));
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PageCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PageCursor").field(&"<redacted>").finish()
    }
}

#[derive(Debug)]
pub struct Page<T> {
    pub rows: Vec<T>,
    pub prev: Option<PageCursor>,
    pub next: Option<PageCursor>,
}

impl<T> Page<T> {
    pub fn empty() -> Self {
        Self {
            rows: Vec::new(),
            prev: None,
            next: None,
        }
    }

    pub fn from_rows(rows: Vec<T>) -> Self {
        Self {
            rows,
            prev: None,
            next: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Clone, PartialEq, Eq)]
pub struct ApiError {
    pub kind: ApiErrorKind,
    pub message: Box<str>, // Sanitized and bounded.
}

impl ApiError {
    pub fn new(kind: ApiErrorKind, message: impl AsRef<str>) -> Self {
        Self {
            kind,
            message: bounded_sanitized(message.as_ref(), limits::MAX_ERROR_MESSAGE_BYTES),
        }
    }
}

impl fmt::Debug for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiError")
            .field("kind", &self.kind)
            .field("message", &self.message)
            .finish()
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ApiError {}

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub id: Id,
    pub name: Box<str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CourseInclude {
    Basic,
    Syllabus,
    Grades,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimelineRange {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// Strip terminal control characters and truncate cleanly to `max_bytes` on a UTF-8 char boundary.
pub fn bounded_sanitized(input: &str, max_bytes: usize) -> Box<str> {
    bounded_sanitized_with_truncation(input, max_bytes).0
}

/// Sanitize text and report whether the byte limit cut off any sanitized characters.
pub fn bounded_sanitized_with_truncation(input: &str, max_bytes: usize) -> (Box<str>, bool) {
    bounded_sanitized_impl(input, max_bytes, false)
}

/// Variant for multi-line document text that preserves `\n`.
pub fn bounded_sanitized_multiline(input: &str, max_bytes: usize) -> Box<str> {
    bounded_sanitized_impl(input, max_bytes, true).0
}

fn bounded_sanitized_impl(input: &str, max_bytes: usize, keep_newlines: bool) -> (Box<str>, bool) {
    let mut out = String::with_capacity(input.len().min(max_bytes));
    let mut used = 0usize;
    for ch in input.chars() {
        let emit = if ch == '\n' && keep_newlines {
            '\n'
        } else if ch.is_control() {
            if ch == '\t' || ch == '\r' || ch == '\n' {
                ' '
            } else {
                continue;
            }
        } else {
            ch
        };
        let len = emit.len_utf8();
        if used + len > max_bytes {
            return (out.into_boxed_str(), true);
        }
        out.push(emit);
        used += len;
    }
    (out.into_boxed_str(), false)
}
