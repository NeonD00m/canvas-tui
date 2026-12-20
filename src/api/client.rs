use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use reqwest::Url;
use reqwest::header::{
    ACCEPT, AUTHORIZATION, CONTENT_TYPE, COOKIE, HeaderMap, HeaderValue, LOCATION, RETRY_AFTER,
};
use serde::de::{self, DeserializeOwned, Visitor};
use serde::{Deserialize, Deserializer};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::api::pagination::{self, PageLinks};
use crate::limits;
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, Id, Identity, bounded_sanitized};
use crate::state::navigation::PageAt;

/// Canvas rate-limit remaining quota header name.
const X_RATE_LIMIT_REMAINING: &str = "x-rate-limit-remaining";

/// Initial capacity reserved for JSON bodies when `Content-Length` is absent.
const INITIAL_UNKNOWN_BODY_CAP: usize = 8 * 1024;

/// Maximum per-retry jitter added to default exponential backoff.
const MAX_RETRY_JITTER_MS: u64 = 250;

/// Validated, sensitive authentication header value kept out of `Debug` output.
#[derive(Clone)]
pub enum AuthHeader {
    Bearer(HeaderValue),
    Cookie(HeaderValue),
}

impl AuthHeader {
    /// Construct a sensitive `Authorization: Bearer <token>` header.
    pub fn pat(token: &str) -> anyhow::Result<Self> {
        if token.is_empty() || token.chars().all(char::is_whitespace) {
            bail!("personal access token must not be empty");
        }
        let mut hv = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
            anyhow::anyhow!("personal access token contains invalid HTTP header characters")
        })?;
        hv.set_sensitive(true);
        Ok(Self::Bearer(hv))
    }

    /// Construct a sensitive `Cookie: <cookie>` header.
    pub fn session_cookie(cookie: &str) -> anyhow::Result<Self> {
        if cookie.is_empty() || cookie.chars().all(char::is_whitespace) {
            bail!("session cookie must not be empty");
        }
        let mut hv = HeaderValue::from_str(cookie).map_err(|_| {
            anyhow::anyhow!("session cookie contains invalid HTTP header characters")
        })?;
        hv.set_sensitive(true);
        Ok(Self::Cookie(hv))
    }

    /// Attach the authentication header ONLY when `target` matches `base` in scheme, host,
    /// and effective port and carries no userinfo.
    pub(crate) fn apply_if_same_origin(&self, headers: &mut HeaderMap, target: &Url, base: &Url) {
        if !is_same_origin_url(target, base) {
            return;
        }
        match self {
            Self::Bearer(hv) => {
                headers.insert(AUTHORIZATION, hv.clone());
            }
            Self::Cookie(hv) => {
                headers.insert(COOKIE, hv.clone());
            }
        }
    }
}

impl fmt::Debug for AuthHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuthHeader::Bearer(_) => f.debug_tuple("Bearer").field(&"<redacted>").finish(),
            AuthHeader::Cookie(_) => f.debug_tuple("Cookie").field(&"<redacted>").finish(),
        }
    }
}

#[derive(Clone)]
pub struct CanvasClient {
    pub(crate) base: Url,
    pub(crate) http: reqwest::Client,
    pub(crate) auth: AuthHeader,
    pub(crate) api_slot: Arc<Semaphore>,
}

impl CanvasClient {
    /// Build a shared Canvas HTTP client with redirects disabled, strict TLS validation,
    /// bounded timeouts, one idle connection per host, and a single shared API permit.
    pub fn new(base: Url, auth: AuthHeader) -> anyhow::Result<Self> {
        validate_client_base(&base)?;

        let http = reqwest::Client::builder()
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(limits::CONNECT_TIMEOUT)
            .read_timeout(limits::IDLE_READ_TIMEOUT)
            .pool_max_idle_per_host(limits::MAX_IDLE_CONNECTIONS_PER_HOST)
            .build()
            .context("failed to build HTTP client")?;

        Ok(Self {
            base,
            http,
            auth,
            api_slot: Arc::new(Semaphore::new(1)),
        })
    }

    pub(crate) fn base_url(&self) -> &Url {
        &self.base
    }

    pub(crate) fn is_same_origin(&self, url: &Url) -> bool {
        is_same_origin_url(url, &self.base)
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) fn attach_auth_if_same_origin(
        &self,
        url: &Url,
        req: reqwest::RequestBuilder,
    ) -> reqwest::RequestBuilder {
        let mut headers = HeaderMap::new();
        self.auth
            .apply_if_same_origin(&mut headers, url, &self.base);
        req.headers(headers)
    }

    pub(crate) async fn acquire_api_permit(&self) -> OwnedSemaphorePermit {
        Arc::clone(&self.api_slot)
            .acquire_owned()
            .await
            .expect("api_slot semaphore is never closed")
    }

    /// Fetch and deserialize a single Canvas JSON detail payload (512 KiB limit).
    pub(crate) async fn get_json_detail<T: DeserializeOwned>(
        &self,
        path_and_query: &str,
        expected_path: &str,
    ) -> ApiResult<T> {
        let (value, _) = self
            .get_json_inner(
                path_and_query,
                expected_path,
                limits::MAX_DETAIL_JSON_BYTES,
                false,
            )
            .await?;
        Ok(value)
    }

    /// Fetch and deserialize a Canvas JSON collection payload (384 KiB limit) along with
    /// validated `prev`/`next` pagination cursors from all `Link` headers.
    pub(crate) async fn get_json_collection<T: DeserializeOwned>(
        &self,
        path_and_query: &str,
        expected_path: &str,
    ) -> ApiResult<(T, PageLinks)> {
        self.get_json_inner(
            path_and_query,
            expected_path,
            limits::MAX_COLLECTION_JSON_BYTES,
            true,
        )
        .await
    }

    /// Resolve the authenticated user's profile ID and bounded sanitized display name.
    pub async fn identity(&self) -> ApiResult<Identity> {
        const PATH: &str = "/api/v1/users/self/profile";
        let profile: ProfileDto = self.get_json_detail(PATH, PATH).await?;
        let raw_name = profile
            .name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                profile
                    .short_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or("Canvas User");
        let name = sanitize_bounded(raw_name.trim(), limits::MAX_DISPLAY_NAME_BYTES);
        Ok(Identity {
            id: profile.id,
            name,
        })
    }

    async fn get_json_inner<T: DeserializeOwned>(
        &self,
        path_and_query: &str,
        expected_path: &str,
        max_bytes: usize,
        want_links: bool,
    ) -> ApiResult<(T, PageLinks)> {
        let url = self.resolve_api_url(path_and_query, expected_path)?;

        for attempt in 0..=limits::MAX_RETRIES {
            let permit = self.acquire_api_permit().await;
            let outcome = tokio::time::timeout(
                limits::API_DEADLINE,
                self.execute_json_attempt::<T>(&url, max_bytes, want_links, attempt),
            )
            .await;
            // Release the shared API permit immediately after the body is read/dropped
            // and before any retry sleep.
            drop(permit);

            match outcome {
                Ok(AttemptResult::Ok(value)) => return Ok(value),
                Ok(AttemptResult::Err(err)) => return Err(err),
                Ok(AttemptResult::Retry { delay, err }) => {
                    if attempt >= limits::MAX_RETRIES {
                        return Err(err);
                    }
                    tokio::time::sleep(delay).await;
                }
                Err(_elapsed) => {
                    let err = ApiError::new(ApiErrorKind::Transport, "API request timed out");
                    if attempt >= limits::MAX_RETRIES {
                        return Err(err);
                    }
                    tokio::time::sleep(default_retry_delay(attempt)).await;
                }
            }
        }

        Err(ApiError::new(
            ApiErrorKind::Transport,
            "API request exceeded retry limit",
        ))
    }

    async fn execute_json_attempt<T: DeserializeOwned>(
        &self,
        url: &Url,
        max_bytes: usize,
        want_links: bool,
        attempt: usize,
    ) -> AttemptResult<(T, PageLinks)> {
        let req = self
            .http
            .get(url.clone())
            .header(ACCEPT, "application/json");
        let req = self.attach_auth_if_same_origin(url, req);

        let mut resp = match req.send().await {
            Ok(resp) => resp,
            Err(err) => {
                let msg = if err.is_timeout() {
                    "API request timed out"
                } else if err.is_connect() {
                    "failed to connect to Canvas"
                } else {
                    "API transport error"
                };
                return AttemptResult::Retry {
                    delay: default_retry_delay(attempt),
                    err: ApiError::new(ApiErrorKind::Transport, msg),
                };
            }
        };

        let status = resp.status();
        let headers = resp.headers();

        if status.is_redirection() {
            return AttemptResult::Err(classify_redirect(headers, url, &self.base));
        }

        match status.as_u16() {
            401 => {
                return AttemptResult::Err(ApiError::new(
                    ApiErrorKind::Authentication,
                    "authentication required (HTTP 401)",
                ));
            }
            403 => {
                if is_rate_limit_exhausted(headers) {
                    return throttle_attempt_result(
                        headers,
                        attempt,
                        "rate limited by Canvas (HTTP 403)",
                    );
                }
                return AttemptResult::Err(ApiError::new(
                    ApiErrorKind::Permission,
                    "access denied for this resource (HTTP 403)",
                ));
            }
            404 => {
                return AttemptResult::Err(ApiError::new(
                    ApiErrorKind::Missing,
                    "resource not found (HTTP 404)",
                ));
            }
            429 => {
                return throttle_attempt_result(
                    headers,
                    attempt,
                    "rate limited by Canvas (HTTP 429)",
                );
            }
            502..=504 => {
                let msg = format!("Canvas temporarily unavailable (HTTP {})", status.as_u16());
                return match resolve_retry_after(headers, attempt) {
                    RetrySchedule::Sleep(delay) => AttemptResult::Retry {
                        delay,
                        err: ApiError::new(ApiErrorKind::Transport, msg),
                    },
                    RetrySchedule::TooLong(secs) => AttemptResult::Err(ApiError::new(
                        ApiErrorKind::Throttled,
                        format!("Canvas temporarily unavailable; retry after {secs}s"),
                    )),
                };
            }
            code if !status.is_success() => {
                return AttemptResult::Err(ApiError::new(
                    ApiErrorKind::InvalidResponse,
                    format!("unexpected HTTP status {code}"),
                ));
            }
            _ => {}
        }

        if let Err(err) = check_json_content_type(headers) {
            return AttemptResult::Err(err);
        }

        let links = if want_links {
            match pagination::parse_link_headers(headers, &self.base, url) {
                Ok(links) => links,
                Err(err) => return AttemptResult::Err(err),
            }
        } else {
            PageLinks::default()
        };

        if let Some(content_len) = resp.content_length()
            && content_len > max_bytes as u64
        {
            return AttemptResult::Err(ApiError::new(
                ApiErrorKind::Limit,
                format!("response exceeds {max_bytes}-byte limit"),
            ));
        }

        let initial_cap = resp
            .content_length()
            .map(|len| (len as usize).min(max_bytes))
            .unwrap_or_else(|| INITIAL_UNKNOWN_BODY_CAP.min(max_bytes));
        let mut buf = Vec::with_capacity(initial_cap);

        loop {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    if chunk.len() > max_bytes.saturating_sub(buf.len()) {
                        drop(buf);
                        return AttemptResult::Err(ApiError::new(
                            ApiErrorKind::Limit,
                            format!("response exceeds {max_bytes}-byte limit"),
                        ));
                    }
                    buf.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(_) => {
                    drop(buf);
                    return AttemptResult::Retry {
                        delay: default_retry_delay(attempt),
                        err: ApiError::new(
                            ApiErrorKind::Transport,
                            "failed while reading response body",
                        ),
                    };
                }
            }
        }
        drop(resp);

        if let Some(err) = check_soft_error_envelope(&buf) {
            drop(buf);
            return AttemptResult::Err(err);
        }

        let parsed = serde_json::from_slice::<T>(&buf);
        drop(buf);

        match parsed {
            Ok(value) => AttemptResult::Ok((value, links)),
            Err(_) => AttemptResult::Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "failed to decode JSON response",
            )),
        }
    }

    fn resolve_api_url(&self, path_and_query: &str, expected_path: &str) -> ApiResult<Url> {
        if path_and_query.is_empty()
            || !path_and_query.starts_with('/')
            || path_and_query.starts_with("//")
            || path_and_query.contains('#')
            || path_and_query
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "invalid API request path",
            ));
        }

        let url = self
            .base
            .join(path_and_query)
            .map_err(|_| ApiError::new(ApiErrorKind::InvalidResponse, "invalid API request URL"))?;

        if !self.is_same_origin(&url) {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "API request origin does not match configured host",
            ));
        }
        if url.fragment().is_some() {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "API request must not contain a fragment",
            ));
        }
        if url.path() != expected_path {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "API request path does not match expected endpoint",
            ));
        }

        Ok(url)
    }
}

impl fmt::Debug for CanvasClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanvasClient")
            .field("origin", &self.base.origin().ascii_serialization())
            .field("auth", &self.auth)
            .finish()
    }
}

#[derive(Deserialize)]
struct ProfileDto {
    #[serde(deserialize_with = "deserialize_id")]
    id: Id,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    short_name: Option<String>,
}

enum AttemptResult<T> {
    Ok(T),
    Retry { delay: Duration, err: ApiError },
    Err(ApiError),
}

enum RetrySchedule {
    Sleep(Duration),
    TooLong(u64),
}

fn validate_client_base(base: &Url) -> anyhow::Result<()> {
    let scheme_ok = base.scheme() == "https" || (base.scheme() == "http" && is_loopback_host(base));
    if !scheme_ok {
        bail!("base URL must use HTTPS");
    }
    if !base.has_host() {
        bail!("base URL must include a host");
    }
    if !base.username().is_empty() || base.password().is_some() {
        bail!("base URL must not include credentials");
    }
    if base.query().is_some() || base.fragment().is_some() {
        bail!("base URL must not include a query or fragment");
    }
    if !base.path().is_empty() && base.path() != "/" {
        bail!("base URL must not include a path beyond '/'");
    }
    Ok(())
}

fn is_loopback_host(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("127.0.0.1" | "localhost" | "[::1]" | "::1")
    )
}

fn is_same_origin_url(target: &Url, base: &Url) -> bool {
    if !matches!(target.scheme(), "https" | "http") || !matches!(base.scheme(), "https" | "http") {
        return false;
    }
    if !target.username().is_empty() || target.password().is_some() {
        return false;
    }
    target.scheme() == base.scheme()
        && target.has_host()
        && base.has_host()
        && target.host() == base.host()
        && target.port_or_known_default() == base.port_or_known_default()
}

fn classify_redirect(headers: &HeaderMap, request_url: &Url, base: &Url) -> ApiError {
    if let Some(raw_loc) = headers.get(LOCATION).and_then(|v| v.to_str().ok())
        && let Ok(target) = request_url.join(raw_loc.trim())
        && (!is_same_origin_url(&target, base) || is_login_path(target.path()))
    {
        return ApiError::new(ApiErrorKind::Authentication, "session redirected to login");
    }
    ApiError::new(
        ApiErrorKind::InvalidResponse,
        "unexpected redirect response",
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

fn check_json_content_type(headers: &HeaderMap) -> ApiResult<()> {
    let Some(raw) = headers.get(CONTENT_TYPE) else {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "missing Content-Type header on JSON response",
        ));
    };
    let value = raw.to_str().map_err(|_| {
        ApiError::new(
            ApiErrorKind::InvalidResponse,
            "invalid Content-Type header encoding",
        )
    })?;
    let media_type = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media_type == "text/html" || media_type == "application/xhtml+xml" {
        return Err(ApiError::new(
            ApiErrorKind::Authentication,
            "authentication required (HTML response)",
        ));
    }
    if media_type == "application/json" || media_type.ends_with("+json") {
        return Ok(());
    }
    Err(ApiError::new(
        ApiErrorKind::InvalidResponse,
        "unexpected non-JSON response content type",
    ))
}

fn is_rate_limit_exhausted(headers: &HeaderMap) -> bool {
    headers
        .get(X_RATE_LIMIT_REMAINING)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .is_some_and(|remaining| remaining.is_finite() && remaining <= 0.0)
}

fn throttle_attempt_result<T>(
    headers: &HeaderMap,
    attempt: usize,
    base_msg: &str,
) -> AttemptResult<T> {
    match resolve_retry_after(headers, attempt) {
        RetrySchedule::Sleep(delay) => AttemptResult::Retry {
            delay,
            err: ApiError::new(ApiErrorKind::Throttled, base_msg),
        },
        RetrySchedule::TooLong(secs) => AttemptResult::Err(ApiError::new(
            ApiErrorKind::Throttled,
            format!("{base_msg}; retry after {secs}s"),
        )),
    }
}

fn resolve_retry_after(headers: &HeaderMap, attempt: usize) -> RetrySchedule {
    if let Some(raw) = headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok())
        && let Some(duration) = parse_retry_after(raw, Utc::now())
    {
        if duration > limits::MAX_RETRY_AFTER {
            let secs = duration.as_secs_f64().ceil().max(1.0) as u64;
            return RetrySchedule::TooLong(secs);
        }
        return RetrySchedule::Sleep(duration);
    }
    RetrySchedule::Sleep(default_retry_delay(attempt))
}

fn parse_retry_after(raw: &str, now: DateTime<Utc>) -> Option<Duration> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(secs) = trimmed.parse::<f64>()
        && secs.is_finite()
        && secs >= 0.0
    {
        // Guard against absurdly large floats overflowing Duration::from_secs_f64.
        let capped = secs.min(u32::MAX as f64);
        return Some(Duration::from_secs_f64(capped));
    }

    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        let delta = dt.with_timezone(&Utc).signed_duration_since(now);
        return Some(delta.to_std().unwrap_or(Duration::ZERO));
    }

    None
}

fn default_retry_delay(attempt: usize) -> Duration {
    let factor = 1u32.checked_shl(attempt.min(4) as u32).unwrap_or(1);
    let base = limits::RETRY_BASE_DELAY.saturating_mul(factor);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let mixed = nanos
        .wrapping_add((attempt as u32).wrapping_mul(0x9E37_79B9))
        .wrapping_mul(2_654_435_761);
    let jitter_ms = u64::from(mixed >> 24) % MAX_RETRY_JITTER_MS;
    base.saturating_add(Duration::from_millis(jitter_ms))
}

#[derive(Deserialize)]
struct SoftErrorEnvelope<'a> {
    #[serde(borrow, default)]
    status: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    message: Option<Cow<'a, str>>,
}

/// Detect Canvas maintenance/auth JSON envelopes returned with HTTP 200.
/// Whitelists explicit error status tokens with a non-empty `message` so valid
/// entities (such as `{"status":"published","message":"ok"}`) never false-positive.
fn check_soft_error_envelope(body: &[u8]) -> Option<ApiError> {
    let first = body.iter().copied().find(|b| !b.is_ascii_whitespace())?;
    if first != b'{' {
        return None;
    }
    let env: SoftErrorEnvelope<'_> = serde_json::from_slice(body).ok()?;
    let status = env.status?;
    let message = env.message?;
    if message.trim().is_empty() {
        return None;
    }

    let normalized = status.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "unauthorized" => Some(ApiError::new(
            ApiErrorKind::Authentication,
            "authentication required",
        )),
        "forbidden" => Some(ApiError::new(
            ApiErrorKind::Permission,
            "access denied for this resource",
        )),
        "not_found" => Some(ApiError::new(ApiErrorKind::Missing, "resource not found")),
        "service_unavailable" | "maintenance" => Some(ApiError::new(
            ApiErrorKind::Transport,
            "Canvas temporarily unavailable",
        )),
        "bad_request" | "unprocessable_entity" | "internal_server_error" => Some(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "Canvas reported an error response",
        )),
        _ => None,
    }
}

/// Percent-encode a single URL path segment using RFC 3986 unreserved characters only.
/// Prevents slugs or identifiers from injecting `/`, `?`, `#`, or control bytes.
pub(crate) fn encode_path_segment(seg: &str) -> String {
    percent_encode_unreserved(seg)
}

/// Build an endpoint path+query string from `base_path`, fixed query pairs, and `PageAt`.
/// When `at.cursor` is present, validates its path matches `base_path` before returning it.
pub(crate) fn build_page_url(
    base_path: &str,
    fixed_query: &[(&str, &str)],
    at: &PageAt,
) -> ApiResult<String> {
    if base_path.is_empty()
        || !base_path.starts_with('/')
        || base_path.starts_with("//")
        || base_path.contains('?')
        || base_path.contains('#')
    {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "invalid pagination endpoint path",
        ));
    }

    if let Some(cursor) = &at.cursor {
        let raw = cursor.as_str();
        if raw.contains('#') {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "pagination cursor must not contain a fragment",
            ));
        }
        let cursor_path = raw.split('?').next().unwrap_or("");
        if cursor_path != base_path {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "pagination cursor path does not match endpoint",
            ));
        }
        return Ok(raw.to_owned());
    }

    let mut out = String::with_capacity(base_path.len() + 32 + fixed_query.len() * 24);
    out.push_str(base_path);
    out.push_str("?per_page=");
    out.push_str(&at.page_size.max(1).to_string());
    for (k, v) in fixed_query {
        out.push('&');
        out.push_str(&percent_encode_unreserved(k));
        out.push('=');
        out.push_str(&percent_encode_unreserved(v));
    }
    Ok(out)
}

fn percent_encode_unreserved(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Strip terminal control characters and truncate to `max_bytes` on a UTF-8 char boundary.
pub(crate) fn sanitize_bounded(input: &str, max_bytes: usize) -> Box<str> {
    bounded_sanitized(input, max_bytes)
}

/// Deserialize a numeric Canvas ID from either a bare `u64` or a decimal string (`"12345"`).
pub(crate) fn deserialize_id<'de, D>(deserializer: D) -> Result<Id, D::Error>
where
    D: Deserializer<'de>,
{
    struct IdVisitor;

    impl Visitor<'_> for IdVisitor {
        type Value = Id;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a u64 integer or decimal string ID")
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Id(v))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            let u = u64::try_from(v).map_err(|_| E::custom("ID must be non-negative"))?;
            Ok(Id(u))
        }

        fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
            let trimmed = s.trim();
            if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(E::custom("ID string must contain only ASCII digits"));
            }
            let u = trimmed
                .parse::<u64>()
                .map_err(|_| E::custom("ID string overflowed u64"))?;
            Ok(Id(u))
        }
    }

    deserializer.deserialize_any(IdVisitor)
}

/// Deserialize an optional numeric Canvas ID from `u64`, decimal string, `null`, or absent.
pub(crate) fn deserialize_opt_id<'de, D>(deserializer: D) -> Result<Option<Id>, D::Error>
where
    D: Deserializer<'de>,
{
    struct OptIdVisitor;

    impl<'de> Visitor<'de> for OptIdVisitor {
        type Value = Option<Id>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a u64 integer, decimal string ID, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            deserialize_id(deserializer).map(Some)
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(Id(v)))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            let u = u64::try_from(v).map_err(|_| E::custom("ID must be non-negative"))?;
            Ok(Some(Id(u)))
        }

        fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
            let trimmed = s.trim();
            if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(E::custom("ID string must contain only ASCII digits"));
            }
            let u = trimmed
                .parse::<u64>()
                .map_err(|_| E::custom("ID string overflowed u64"))?;
            Ok(Some(Id(u)))
        }
    }

    deserializer.deserialize_option(OptIdVisitor)
}

/// Deserialize a `bool` treating `null` (and absent with `#[serde(default)]`) as `false`.
pub(crate) fn deserialize_opt_bool_default_false<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

/// Deserialize an optional finite `f64` from JSON number, decimal string, `null`, or absent.
pub(crate) fn deserialize_opt_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    struct OptF64Visitor;

    impl<'de> Visitor<'de> for OptF64Visitor {
        type Value = Option<f64>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a finite number, decimal string, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            deserializer.deserialize_any(OptF64Visitor)
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
            if !v.is_finite() {
                return Err(E::custom("number must be finite"));
            }
            Ok(Some(v))
        }

        fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(v as f64))
        }

        fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v as f64))
        }

        fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
            let trimmed = s.trim();
            let v = trimmed
                .parse::<f64>()
                .map_err(|_| E::custom("invalid decimal number string"))?;
            if !v.is_finite() {
                return Err(E::custom("number string must be finite"));
            }
            Ok(Some(v))
        }
    }

    deserializer.deserialize_option(OptF64Visitor)
}

/// Deserialize an optional RFC 3339 timestamp converted to UTC.
pub(crate) fn deserialize_opt_datetime<'de, D>(
    deserializer: D,
) -> Result<Option<DateTime<Utc>>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw {
        None => Ok(None),
        Some(s) => {
            let dt = DateTime::parse_from_rfc3339(s.trim())
                .map_err(|_| de::Error::custom("invalid RFC 3339 timestamp"))?;
            Ok(Some(dt.with_timezone(&Utc)))
        }
    }
}

/// Deserialize an optional string sanitized of control characters and bounded to `MAX_TITLE_BYTES`.
pub(crate) fn deserialize_opt_string_bounded<'de, D>(
    deserializer: D,
) -> Result<Option<Box<str>>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw.map(|s| sanitize_bounded(&s, limits::MAX_TITLE_BYTES)))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::models::common::PageCursor;

    struct MockResponse {
        status: &'static str,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
        chunked: bool,
    }

    impl MockResponse {
        fn json(body: impl Into<Vec<u8>>) -> Self {
            Self {
                status: "200 OK",
                headers: vec![("Content-Type", "application/json; charset=utf-8".into())],
                body: body.into(),
                chunked: false,
            }
        }
    }

    struct RecordedRequest {
        raw_head: String,
    }

    impl RecordedRequest {
        fn header(&self, name: &str) -> Option<&str> {
            let prefix = format!("{}:", name.to_ascii_lowercase());
            self.raw_head.lines().skip(1).find_map(|line| {
                let lower = line.to_ascii_lowercase();
                if lower.starts_with(&prefix) {
                    Some(line[prefix.len()..].trim())
                } else {
                    None
                }
            })
        }

        fn request_line(&self) -> &str {
            self.raw_head.lines().next().unwrap_or("")
        }
    }

    struct MockServer {
        base_url: Url,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    impl MockServer {
        async fn start(responses: Vec<MockResponse>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let base_url = Url::parse(&format!("http://127.0.0.1:{}", addr.port())).unwrap();
            let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let requests_clone = Arc::clone(&requests);

            let handle = tokio::spawn(async move {
                loop {
                    let next = { queue.lock().unwrap().pop_front() };
                    let Some(resp) = next else { break };
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };

                    let mut buf = Vec::with_capacity(1024);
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
                    let raw_head = String::from_utf8_lossy(&buf).into_owned();
                    requests_clone
                        .lock()
                        .unwrap()
                        .push(RecordedRequest { raw_head });

                    let mut out = format!("HTTP/1.1 {}\r\nConnection: close\r\n", resp.status);
                    let mut has_content_length = false;
                    for (k, v) in &resp.headers {
                        if k.eq_ignore_ascii_case("content-length") {
                            has_content_length = true;
                        }
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    if resp.chunked {
                        out.push_str("Transfer-Encoding: chunked\r\n\r\n");
                        let _ = stream.write_all(out.as_bytes()).await;
                        for chunk in resp.body.chunks(16 * 1024) {
                            let header = format!("{:X}\r\n", chunk.len());
                            let _ = stream.write_all(header.as_bytes()).await;
                            let _ = stream.write_all(chunk).await;
                            let _ = stream.write_all(b"\r\n").await;
                        }
                        let _ = stream.write_all(b"0\r\n\r\n").await;
                    } else {
                        if !has_content_length {
                            out.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
                        }
                        out.push_str("\r\n");
                        let _ = stream.write_all(out.as_bytes()).await;
                        let _ = stream.write_all(&resp.body).await;
                    }
                    let _ = stream.flush().await;
                }
            });

            Self {
                base_url,
                requests,
                handle,
            }
        }

        fn requests(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.raw_head.clone())
                .collect()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    #[test]
    fn debug_redacts_auth_and_client_secrets() {
        let pat = AuthHeader::pat("super-secret-pat-value").unwrap();
        let pat_dbg = format!("{pat:?}");
        assert!(!pat_dbg.contains("super-secret-pat-value"));
        assert!(pat_dbg.contains("redacted"));

        let cookie = AuthHeader::session_cookie("canvas_session=super-secret-cookie").unwrap();
        let cookie_dbg = format!("{cookie:?}");
        assert!(!cookie_dbg.contains("super-secret-cookie"));
        assert!(cookie_dbg.contains("redacted"));

        let base = Url::parse("https://camino.instructure.com").unwrap();
        let client = CanvasClient::new(base, pat).unwrap();
        let client_dbg = format!("{client:?}");
        assert!(!client_dbg.contains("super-secret-pat-value"));
        assert!(client_dbg.contains("https://camino.instructure.com"));
        assert!(client_dbg.contains("redacted"));
    }

    #[test]
    fn auth_header_validation_and_same_origin_stripping() {
        assert!(AuthHeader::pat("").is_err());
        assert!(AuthHeader::pat("   \t ").is_err());
        assert!(AuthHeader::pat("bad\r\ntoken").is_err());
        assert!(AuthHeader::session_cookie("").is_err());
        assert!(AuthHeader::session_cookie("bad\ncookie").is_err());

        let base = Url::parse("https://camino.instructure.com").unwrap();
        let same = Url::parse("https://camino.instructure.com:443/api/v1/courses").unwrap();
        let cross_host = Url::parse("https://evil.example.com/api/v1/courses").unwrap();
        let downgrade = Url::parse("http://camino.instructure.com/api/v1/courses").unwrap();
        let diff_port = Url::parse("https://camino.instructure.com:8443/api/v1/courses").unwrap();
        let userinfo = Url::parse("https://camino.instructure.com@evil.example.com/x").unwrap();

        let pat = AuthHeader::pat("tok123").unwrap();
        let mut h = HeaderMap::new();
        pat.apply_if_same_origin(&mut h, &same, &base);
        assert_eq!(
            h.get(AUTHORIZATION).unwrap().to_str().unwrap(),
            "Bearer tok123"
        );
        assert!(h.get(AUTHORIZATION).unwrap().is_sensitive());

        for bad in [&cross_host, &downgrade, &diff_port, &userinfo] {
            let mut h = HeaderMap::new();
            pat.apply_if_same_origin(&mut h, bad, &base);
            assert!(h.is_empty(), "auth header leaked to {bad}");
        }

        let cookie = AuthHeader::session_cookie("canvas_session=abc").unwrap();
        let mut hc = HeaderMap::new();
        cookie.apply_if_same_origin(&mut hc, &same, &base);
        assert_eq!(
            hc.get(COOKIE).unwrap().to_str().unwrap(),
            "canvas_session=abc"
        );
        assert!(hc.get(COOKIE).unwrap().is_sensitive());

        let mut hc_cross = HeaderMap::new();
        cookie.apply_if_same_origin(&mut hc_cross, &cross_host, &base);
        assert!(hc_cross.is_empty());
    }

    #[tokio::test]
    async fn identity_handles_numeric_and_quoted_string_ids_and_auth_headers() {
        let server = MockServer::start(vec![
            MockResponse::json(r#"{"id":12345,"name":"Ada\u001b[31m Lovelace"}"#),
            MockResponse::json(r#"{"id":"67890","name":"","short_name":"Grace"}"#),
        ])
        .await;

        let pat_client =
            CanvasClient::new(server.base_url.clone(), AuthHeader::pat("my-pat").unwrap()).unwrap();
        let id1 = pat_client.identity().await.unwrap();
        assert_eq!(id1.id, Id(12345));
        assert!(!id1.name.contains('\u{1b}'));
        assert!(id1.name.contains("Ada"));

        let cookie_client = CanvasClient::new(
            server.base_url.clone(),
            AuthHeader::session_cookie("sid=xyz").unwrap(),
        )
        .unwrap();
        let id2 = cookie_client.identity().await.unwrap();
        assert_eq!(id2.id, Id(67890));
        assert_eq!(&*id2.name, "Grace");

        let reqs = server.requests.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        let expected_ua = concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"));
        assert_eq!(reqs[0].header("user-agent"), Some(expected_ua));
        assert_eq!(reqs[1].header("user-agent"), Some(expected_ua));
        assert_eq!(reqs[0].header("authorization"), Some("Bearer my-pat"));
        assert_eq!(reqs[0].header("cookie"), None);
        assert_eq!(reqs[1].header("cookie"), Some("sid=xyz"));
        assert_eq!(reqs[1].header("authorization"), None);
        assert!(
            reqs[0]
                .request_line()
                .starts_with("GET /api/v1/users/self/profile ")
        );
    }

    #[tokio::test]
    async fn html_response_and_login_redirect_are_authentication_errors() {
        let server = MockServer::start(vec![
            MockResponse {
                status: "200 OK",
                headers: vec![("Content-Type", "text/html; charset=utf-8".into())],
                body: b"<html><body>Sign in</body></html>".to_vec(),
                chunked: false,
            },
            MockResponse {
                status: "302 Found",
                headers: vec![(
                    "Location",
                    "https://login.example.com/saml?relay=secret-query".into(),
                )],
                body: Vec::new(),
                chunked: false,
            },
            MockResponse {
                status: "302 Found",
                headers: vec![("Location", "/login/canvas?token=secret-query".into())],
                body: Vec::new(),
                chunked: false,
            },
        ])
        .await;

        let client =
            CanvasClient::new(server.base_url.clone(), AuthHeader::pat("tok").unwrap()).unwrap();

        for case in 0..3 {
            let err = client.identity().await.unwrap_err();
            assert_eq!(err.kind, ApiErrorKind::Authentication, "case {case}");
            assert!(!err.message.contains("secret-query"));
        }
    }

    #[tokio::test]
    async fn forbidden_rate_limit_retries_while_regular_forbidden_fails_immediately() {
        let server = MockServer::start(vec![
            MockResponse {
                status: "403 Forbidden",
                headers: vec![
                    ("Content-Type", "application/json".into()),
                    ("X-Rate-Limit-Remaining", "0.0".into()),
                    ("Retry-After", "0.02".into()),
                ],
                body: b"{\"message\":\"rate limit exceeded\"}".to_vec(),
                chunked: false,
            },
            MockResponse::json(r#"{"id":1,"name":"Recovered"}"#),
            MockResponse {
                status: "403 Forbidden",
                headers: vec![
                    ("Content-Type", "application/json".into()),
                    ("X-Rate-Limit-Remaining", "450.5".into()),
                ],
                body: b"{\"message\":\"insufficient role\"}".to_vec(),
                chunked: false,
            },
        ])
        .await;

        let client =
            CanvasClient::new(server.base_url.clone(), AuthHeader::pat("tok").unwrap()).unwrap();

        let id = client.identity().await.unwrap();
        assert_eq!(id.id, Id(1));
        assert_eq!(server.requests().len(), 2);

        let err = client.identity().await.unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Permission);
        assert_eq!(server.requests().len(), 3);
    }

    #[tokio::test]
    async fn throttling_retries_short_wait_and_surfaces_long_retry_after_immediately() {
        let server = MockServer::start(vec![
            MockResponse {
                status: "429 Too Many Requests",
                headers: vec![("Retry-After", "0.05".into())],
                body: Vec::new(),
                chunked: false,
            },
            MockResponse::json(r#"{"id":42,"name":"OK"}"#),
            MockResponse {
                status: "429 Too Many Requests",
                headers: vec![("Retry-After", "45".into())],
                body: Vec::new(),
                chunked: false,
            },
        ])
        .await;

        let client =
            CanvasClient::new(server.base_url.clone(), AuthHeader::pat("tok").unwrap()).unwrap();

        let id = client.identity().await.unwrap();
        assert_eq!(id.id, Id(42));

        let start = std::time::Instant::now();
        let err = client.identity().await.unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(err.kind, ApiErrorKind::Throttled);
        assert!(err.message.contains("45s"), "msg: {}", err.message);
        assert_eq!(server.requests().len(), 3);
    }

    #[tokio::test]
    async fn transient_5xx_retries_up_to_two_times_then_fails() {
        let server = MockServer::start(vec![
            MockResponse {
                status: "502 Bad Gateway",
                headers: vec![("Retry-After", "0.01".into())],
                body: Vec::new(),
                chunked: false,
            },
            MockResponse {
                status: "503 Service Unavailable",
                headers: vec![("Retry-After", "0.01".into())],
                body: Vec::new(),
                chunked: false,
            },
            MockResponse {
                status: "504 Gateway Timeout",
                headers: vec![("Retry-After", "0.01".into())],
                body: Vec::new(),
                chunked: false,
            },
        ])
        .await;

        let client =
            CanvasClient::new(server.base_url.clone(), AuthHeader::pat("tok").unwrap()).unwrap();
        let err = client.identity().await.unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Transport);
        assert!(err.message.contains("504"));
        assert_eq!(server.requests().len(), 3);
    }

    #[tokio::test]
    async fn soft_200_errors_detected_without_false_positives() {
        #[derive(Debug, Deserialize)]
        struct Item {
            status: String,
            message: String,
        }

        let server = MockServer::start(vec![
            MockResponse::json(r#"{"status":"unauthorized","message":"please sign in"}"#),
            MockResponse::json(r#"{"status":"published","message":"ok"}"#),
        ])
        .await;

        let client =
            CanvasClient::new(server.base_url.clone(), AuthHeader::pat("tok").unwrap()).unwrap();

        let err = client
            .get_json_detail::<Item>("/api/v1/test", "/api/v1/test")
            .await
            .unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Authentication);
        assert!(!err.message.contains("please sign in"));

        let item = client
            .get_json_detail::<Item>("/api/v1/test", "/api/v1/test")
            .await
            .unwrap();
        assert_eq!(item.status, "published");
        assert_eq!(item.message, "ok");
    }

    #[tokio::test]
    async fn rejects_oversize_content_length_and_chunked_bodies() {
        let big = vec![b' '; limits::MAX_COLLECTION_JSON_BYTES + 1];
        let server = MockServer::start(vec![
            MockResponse {
                status: "200 OK",
                headers: vec![
                    ("Content-Type", "application/json".into()),
                    (
                        "Content-Length",
                        (limits::MAX_COLLECTION_JSON_BYTES + 10).to_string(),
                    ),
                ],
                body: b"[]".to_vec(),
                chunked: false,
            },
            MockResponse {
                status: "200 OK",
                headers: vec![("Content-Type", "application/json".into())],
                body: big,
                chunked: true,
            },
        ])
        .await;

        let client =
            CanvasClient::new(server.base_url.clone(), AuthHeader::pat("tok").unwrap()).unwrap();

        let err1 = client
            .get_json_collection::<Vec<serde_json::Value>>("/api/v1/courses", "/api/v1/courses")
            .await
            .unwrap_err();
        assert_eq!(err1.kind, ApiErrorKind::Limit);

        let err2 = client
            .get_json_collection::<Vec<serde_json::Value>>("/api/v1/courses", "/api/v1/courses")
            .await
            .unwrap_err();
        assert_eq!(err2.kind, ApiErrorKind::Limit);
    }

    #[tokio::test]
    async fn collection_returns_validated_link_headers() {
        let server = MockServer::start(vec![MockResponse {
            status: "200 OK",
            headers: vec![
                ("Content-Type", "application/json".into()),
                (
                    "Link",
                    "</api/v1/courses?page=2&per_page=32>; rel=\"next\"".into(),
                ),
            ],
            body: b"[1,2,3]".to_vec(),
            chunked: false,
        }])
        .await;
        let client =
            CanvasClient::new(server.base_url.clone(), AuthHeader::pat("tok").unwrap()).unwrap();
        let (rows, links) = client
            .get_json_collection::<Vec<u32>>("/api/v1/courses?per_page=32", "/api/v1/courses")
            .await
            .unwrap();
        assert_eq!(rows, vec![1, 2, 3]);
        assert_eq!(
            links.next.unwrap().as_str(),
            "/api/v1/courses?page=2&per_page=32"
        );
    }

    #[test]
    fn retry_after_parses_seconds_and_http_date() {
        let now = DateTime::parse_from_rfc3339("2026-12-20T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            parse_retry_after("0.05", now),
            Some(Duration::from_secs_f64(0.05))
        );
        assert_eq!(parse_retry_after("12", now), Some(Duration::from_secs(12)));
        assert_eq!(
            parse_retry_after("Sun, 20 Dec 2026 00:00:15 GMT", now),
            Some(Duration::from_secs(15))
        );
        assert_eq!(
            parse_retry_after("Sun, 20 Dec 2026 00:00:00 GMT", now),
            Some(Duration::ZERO)
        );
        assert_eq!(parse_retry_after("invalid", now), None);
    }

    #[test]
    fn encode_path_segment_and_build_page_url() {
        assert_eq!(
            encode_path_segment("intro/to rust?a=1#top café"),
            "intro%2Fto%20rust%3Fa%3D1%23top%20caf%C3%A9"
        );
        assert_eq!(encode_path_segment("page-1_v2.0~ok"), "page-1_v2.0~ok");

        let url = build_page_url(
            "/api/v1/courses",
            &[("enrollment_state", "active"), ("include[]", "favorites")],
            &PageAt::first(),
        )
        .unwrap();
        assert_eq!(
            url,
            "/api/v1/courses?per_page=32&enrollment_state=active&include%5B%5D=favorites"
        );

        let good_cursor = PageCursor::from_validated(
            "/api/v1/courses?page=2&per_page=32"
                .to_owned()
                .into_boxed_str(),
        )
        .unwrap();
        let at_cursor = PageAt {
            cursor: Some(good_cursor),
            ordinal: 1,
            page_size: 32,
        };
        assert_eq!(
            build_page_url("/api/v1/courses", &[], &at_cursor).unwrap(),
            "/api/v1/courses?page=2&per_page=32"
        );
        assert_eq!(
            build_page_url("/api/v1/users/self/todo", &[], &at_cursor)
                .unwrap_err()
                .kind,
            ApiErrorKind::InvalidResponse
        );
    }

    #[test]
    fn shared_serde_helpers_handle_canvas_quirks() {
        #[derive(Deserialize)]
        struct Sample {
            #[serde(deserialize_with = "deserialize_id")]
            id: Id,
            #[serde(default, deserialize_with = "deserialize_opt_id")]
            opt_id: Option<Id>,
            #[serde(default, deserialize_with = "deserialize_opt_bool_default_false")]
            excused: bool,
            #[serde(default, deserialize_with = "deserialize_opt_f64")]
            score: Option<f64>,
            #[serde(default, deserialize_with = "deserialize_opt_datetime")]
            due_at: Option<DateTime<Utc>>,
            #[serde(default, deserialize_with = "deserialize_opt_string_bounded")]
            title: Option<Box<str>>,
        }

        let s1: Sample = serde_json::from_str(
            r#"{"id":10,"opt_id":"20","excused":null,"score":"95.5","due_at":"2026-12-20T08:00:00-08:00","title":"Hi\u0007"}"#,
        )
        .unwrap();
        assert_eq!(s1.id, Id(10));
        assert_eq!(s1.opt_id, Some(Id(20)));
        assert!(!s1.excused);
        assert_eq!(s1.score, Some(95.5));
        assert_eq!(s1.due_at.unwrap().to_rfc3339(), "2026-12-20T16:00:00+00:00");
        assert_eq!(s1.title.as_deref(), Some("Hi"));

        let s2: Sample = serde_json::from_str(r#"{"id":"99"}"#).unwrap();
        assert_eq!(s2.id, Id(99));
        assert_eq!(s2.opt_id, None);
        assert!(!s2.excused);
        assert_eq!(s2.score, None);
        assert_eq!(s2.due_at, None);
        assert_eq!(s2.title, None);

        let s3: Sample =
            serde_json::from_str(r#"{"id":1,"opt_id":2,"excused":true,"score":0}"#).unwrap();
        assert_eq!(s3.opt_id, Some(Id(2)));
        assert!(s3.excused);
        assert_eq!(s3.score, Some(0.0));

        assert!(serde_json::from_str::<Sample>(r#"{"id":"abc"}"#).is_err());
        assert!(serde_json::from_str::<Sample>(r#"{"id":1,"score":"NaN"}"#).is_err());
    }
}
