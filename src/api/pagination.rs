use std::borrow::Cow;

use reqwest::Url;
use reqwest::header::{HeaderMap, LINK};

use crate::limits;
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, PageCursor};

/// Validated `prev` and `next` pagination cursors extracted from HTTP `Link` headers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct PageLinks {
    pub prev: Option<PageCursor>,
    pub next: Option<PageCursor>,
}

/// Credential-like query parameter keys rejected inside pagination cursors (lowercase).
const FORBIDDEN_QUERY_KEYS: &[&str] = &[
    "access_token",
    "api_key",
    "apikey",
    "auth",
    "auth_token",
    "authenticity_token",
    "authorization",
    "bearer",
    "client_secret",
    "cookie",
    "csrf_token",
    "id_token",
    "passwd",
    "password",
    "refresh_token",
    "secret",
    "signature",
    "token",
    "x-amz-credential",
    "x-amz-security-token",
    "x-amz-signature",
    "x-goog-credential",
    "x-goog-signature",
];

/// Parse all `Link` header values from `headers`, keeping and validating only `prev` and `next`.
///
/// Exact origin matching is enforced against `base` (scheme, host, and effective port).
/// Non-HTTPS bases are rejected except for loopback HTTP fixture origins (`127.0.0.1`,
/// `::1`, `localhost`).
pub(crate) fn parse_link_headers(
    headers: &HeaderMap,
    base: &Url,
    request_url: &Url,
) -> ApiResult<PageLinks> {
    if !is_allowed_base(base) {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination base origin must use HTTPS",
        ));
    }

    let mut links = PageLinks::default();

    for value in headers.get_all(LINK) {
        let raw = value.to_str().map_err(|_| {
            ApiError::new(
                ApiErrorKind::InvalidResponse,
                "invalid Link header encoding",
            )
        })?;

        for (target, rels) in parse_link_header_value(raw) {
            let wants_prev = rels.iter().any(|r| r == "prev");
            let wants_next = rels.iter().any(|r| r == "next");
            if !wants_prev && !wants_next {
                continue;
            }

            let cursor = validate_cursor(&target, base, request_url)?;
            if wants_prev && links.prev.is_none() {
                links.prev = Some(cursor.clone());
            }
            if wants_next && links.next.is_none() {
                links.next = Some(cursor);
            }
        }
    }

    Ok(links)
}

/// Parse a single RFC 8288 `Link` header value into `(target_uri_ref, lowercase_rels)` entries.
///
/// Handles:
/// - commas inside `<...>` URI references
/// - commas, semicolons, and escaped characters inside quoted parameter values
/// - unquoted `rel=next` and quoted whitespace-separated `rel="next last"`
/// - mixed-case parameter and relation names
/// - arbitrary extra parameters before or after `rel`
/// - RFC 8288 §3.3 rule: only the first `rel` parameter on a link-value is significant
pub(crate) fn parse_link_header_value(raw: &str) -> Vec<(String, Vec<String>)> {
    let mut results = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        if bytes[i] != b'<' {
            i = skip_to_next_entry(raw, i);
            continue;
        }

        i += 1; // consume '<'
        let target_start = i;
        while i < bytes.len() && bytes[i] != b'>' {
            i += 1;
        }
        if i >= bytes.len() {
            // Unclosed '<'; stop parsing.
            break;
        }
        let target = raw[target_start..i].trim().to_owned();
        i += 1; // consume '>'

        let mut rels: Option<Vec<String>> = None;
        let mut malformed = false;

        loop {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b',' {
                i += 1;
                break;
            }
            if bytes[i] != b';' {
                malformed = true;
                i = skip_to_next_entry(raw, i);
                break;
            }
            i += 1; // consume ';'

            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] == b';' || bytes[i] == b',' {
                continue;
            }

            let name_start = i;
            while i < bytes.len() && is_token_char(bytes[i]) {
                i += 1;
            }
            if i == name_start {
                malformed = true;
                i = skip_to_next_entry(raw, i);
                break;
            }
            let name = &raw[name_start..i];

            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }

            let param_value = if i < bytes.len() && bytes[i] == b'=' {
                i += 1; // consume '='
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'"' {
                    match parse_quoted_string(raw, &mut i) {
                        Some(val) => Some(val),
                        None => {
                            malformed = true;
                            break;
                        }
                    }
                } else {
                    let val_start = i;
                    while i < bytes.len() && is_token_char(bytes[i]) {
                        i += 1;
                    }
                    Some(raw[val_start..i].to_owned())
                }
            } else {
                None
            };

            if name.eq_ignore_ascii_case("rel") && rels.is_none() {
                let parsed = param_value
                    .unwrap_or_default()
                    .split_ascii_whitespace()
                    .filter(|tok| !tok.is_empty())
                    .map(|tok| tok.to_ascii_lowercase())
                    .collect();
                rels = Some(parsed);
            }
        }

        if !malformed
            && !target.is_empty()
            && let Some(rel_list) = rels
            && !rel_list.is_empty()
        {
            results.push((target, rel_list));
        }
    }

    results
}

/// Resolve and strictly validate a single `prev`/`next` link target against `base` and `request_url`.
pub(crate) fn validate_cursor(
    raw_target: &str,
    base: &Url,
    request_url: &Url,
) -> ApiResult<PageCursor> {
    if !is_allowed_base(base) {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination base origin must use HTTPS",
        ));
    }

    if raw_target.is_empty() {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor is empty",
        ));
    }

    if has_raw_userinfo(raw_target) {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor must not contain userinfo",
        ));
    }

    let candidate = request_url.join(raw_target).map_err(|_| {
        ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor is not a valid URL",
        )
    })?;

    if !candidate.username().is_empty() || candidate.password().is_some() {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor must not contain userinfo",
        ));
    }

    if candidate.fragment().is_some() {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor must not contain a fragment",
        ));
    }

    if candidate.scheme() != base.scheme() {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor scheme does not match configured origin",
        ));
    }

    if candidate.host_str() != base.host_str()
        || candidate.port_or_known_default() != base.port_or_known_default()
        || candidate.origin() != base.origin()
    {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor origin does not match configured origin",
        ));
    }

    if candidate.path() != request_url.path() {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor path does not match endpoint path",
        ));
    }

    for (key, _) in candidate.query_pairs() {
        let lower = key.to_ascii_lowercase();
        if FORBIDDEN_QUERY_KEYS.contains(&lower.as_str()) {
            return Err(ApiError::new(
                ApiErrorKind::InvalidResponse,
                "pagination cursor contains a forbidden credential parameter",
            ));
        }
    }

    if is_same_request(&candidate, request_url) {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor points back to the current request",
        ));
    }

    let cursor_str = match candidate.query() {
        Some(q) if !q.is_empty() => format!("{}?{q}", candidate.path()),
        _ => candidate.path().to_owned(),
    };

    if cursor_str.len() > limits::MAX_CURSOR_BYTES {
        return Err(ApiError::new(
            ApiErrorKind::InvalidResponse,
            "pagination cursor exceeds allowed size",
        ));
    }

    PageCursor::from_validated(cursor_str.into_boxed_str())
}

/// Extract an exact query parameter value from a URL without substring ambiguity
/// (e.g., `"page"` will never match `"per_page"`).
#[allow(dead_code)]
pub(crate) fn query_param<'a>(url: &'a Url, key: &str) -> Option<Cow<'a, str>> {
    url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn is_allowed_base(base: &Url) -> bool {
    if base.host_str().is_none() {
        return false;
    }
    match base.scheme() {
        "https" => true,
        "http" => is_loopback_host(base),
        _ => false,
    }
}

fn is_loopback_host(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("127.0.0.1") | Some("localhost") | Some("[::1]") | Some("::1")
    )
}

fn has_raw_userinfo(raw: &str) -> bool {
    // Only inspect authority portion on targets carrying a scheme separator (`://`)
    // or scheme-relative prefix (`//`).
    let rest = if let Some(idx) = raw.find("://") {
        &raw[idx + 3..]
    } else if let Some(stripped) = raw.strip_prefix("//") {
        stripped
    } else {
        return false;
    };

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest[..authority_end].contains('@')
}

fn is_same_request(candidate: &Url, request_url: &Url) -> bool {
    if candidate.path() != request_url.path() {
        return false;
    }

    let mut cand_pairs: Vec<(Cow<'_, str>, Cow<'_, str>)> = candidate.query_pairs().collect();
    let mut req_pairs: Vec<(Cow<'_, str>, Cow<'_, str>)> = request_url.query_pairs().collect();
    cand_pairs.sort();
    req_pairs.sort();
    cand_pairs == req_pairs
}

fn parse_quoted_string(raw: &str, idx: &mut usize) -> Option<String> {
    let bytes = raw.as_bytes();
    if *idx >= bytes.len() || bytes[*idx] != b'"' {
        return None;
    }
    *idx += 1; // consume opening '"'

    let mut out = String::new();
    let mut chars = raw[*idx..].char_indices();
    while let Some((rel_pos, ch)) = chars.next() {
        match ch {
            '"' => {
                *idx += rel_pos + 1;
                return Some(out);
            }
            '\\' => {
                let (_, escaped) = chars.next()?;
                out.push(escaped);
            }
            other => out.push(other),
        }
    }
    None
}

fn skip_to_next_entry(raw: &str, mut idx: usize) -> usize {
    let bytes = raw.as_bytes();
    let mut in_quotes = false;
    let mut escaped = false;

    while idx < bytes.len() {
        let b = bytes[idx];
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b',' {
            return idx + 1;
        }
        idx += 1;
    }
    idx
}

/// RFC 9110 §5.6.2 token character (`tchar`).
fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    fn base_url() -> Url {
        Url::parse("https://camino.instructure.com").unwrap()
    }

    fn req_courses() -> Url {
        Url::parse("https://camino.instructure.com/api/v1/courses?per_page=32").unwrap()
    }

    fn make_headers(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for v in values {
            headers.append(LINK, HeaderValue::from_str(v).unwrap());
        }
        headers
    }

    #[test]
    fn parses_multiple_link_headers() {
        let headers = make_headers(&[
            r#"<https://camino.instructure.com/api/v1/courses?page=prev&per_page=32>; rel="prev""#,
            r#"<https://camino.instructure.com/api/v1/courses?page=next&per_page=32>; rel="next""#,
        ]);

        let links = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap();
        assert_eq!(
            links.prev.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?page=prev&per_page=32")
        );
        assert_eq!(
            links.next.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?page=next&per_page=32")
        );
    }

    #[test]
    fn handles_commas_in_uris_and_quoted_params_with_escaped_quotes() {
        let raw = r#"<https://camino.instructure.com/api/v1/courses?a=1,2&bookmark=ok>; title="a, b; rel=prev \"quoted\""; REL="NEXT last""#;
        let parsed = parse_link_header_value(raw);
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            parsed[0].0,
            "https://camino.instructure.com/api/v1/courses?a=1,2&bookmark=ok"
        );
        assert_eq!(parsed[0].1, vec!["next", "last"]);

        let headers = make_headers(&[raw]);
        let links = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap();
        assert!(links.prev.is_none());
        assert_eq!(
            links.next.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?a=1,2&bookmark=ok")
        );
    }

    #[test]
    fn handles_unquoted_rel_extra_params_and_mixed_case() {
        let raw = r#"<https://camino.instructure.com/api/v1/courses?bookmark=2>; foo=bar; ReL=NeXt; baz="1,2", <https://camino.instructure.com/api/v1/courses?bookmark=0>; type="text/plain"; rel=FIRST"#;
        let headers = make_headers(&[raw]);
        let links = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap();
        assert!(links.prev.is_none());
        assert_eq!(
            links.next.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?bookmark=2")
        );
    }

    #[test]
    fn honors_first_rel_parameter_only_per_rfc8288() {
        let raw =
            r#"<https://camino.instructure.com/api/v1/courses?bookmark=2>; rel="next"; rel="prev""#;
        let parsed = parse_link_header_value(raw);
        assert_eq!(parsed[0].1, vec!["next"]);
    }

    #[test]
    fn ignores_non_navigation_rels_even_if_external() {
        let raw = r#"<https://other.example/docs>; rel="help", <https://camino.instructure.com/api/v1/courses?bookmark=2>; rel="next""#;
        let headers = make_headers(&[raw]);
        let links = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap();
        assert!(links.prev.is_none());
        assert_eq!(
            links.next.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?bookmark=2")
        );
    }

    #[test]
    fn resolves_relative_link_targets() {
        let headers = make_headers(&[
            r#"</api/v1/courses?bookmark=rel_abs>; rel="next", <?bookmark=rel_query>; rel="prev""#,
        ]);
        let links = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap();
        assert_eq!(
            links.next.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?bookmark=rel_abs")
        );
        assert_eq!(
            links.prev.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?bookmark=rel_query")
        );
    }

    #[test]
    fn allows_loopback_http_origin_for_fixture_tests() {
        let base = Url::parse("http://127.0.0.1:45678").unwrap();
        let req = Url::parse("http://127.0.0.1:45678/api/v1/courses?per_page=8").unwrap();
        let headers =
            make_headers(&[r#"<http://127.0.0.1:45678/api/v1/courses?bookmark=p2>; rel="next""#]);
        let links = parse_link_headers(&headers, &base, &req).unwrap();
        assert_eq!(
            links.next.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?bookmark=p2")
        );

        // Non-loopback HTTP base is still rejected.
        let bad_base = Url::parse("http://camino.instructure.com").unwrap();
        let bad_req = Url::parse("http://camino.instructure.com/api/v1/courses").unwrap();
        let err = parse_link_headers(&headers, &bad_base, &bad_req).unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::InvalidResponse);
    }

    #[test]
    fn rejects_cross_origin_and_scheme_downgrade_and_port_mismatch() {
        let cases = [
            r#"<https://evil.example/api/v1/courses?bookmark=2>; rel="next""#,
            r#"<//evil.example/api/v1/courses?bookmark=2>; rel="next""#,
            r#"<http://camino.instructure.com/api/v1/courses?bookmark=2>; rel="next""#,
            r#"<https://camino.instructure.com:8443/api/v1/courses?bookmark=2>; rel="next""#,
        ];

        for raw in cases {
            let headers = make_headers(&[raw]);
            let err = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap_err();
            assert_eq!(err.kind, ApiErrorKind::InvalidResponse, "case: {raw}");
        }
    }

    #[test]
    fn accepts_explicit_default_https_port() {
        let headers = make_headers(&[
            r#"<https://camino.instructure.com:443/api/v1/courses?bookmark=2>; rel="next""#,
        ]);
        let links = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap();
        assert_eq!(
            links.next.as_ref().map(PageCursor::as_str),
            Some("/api/v1/courses?bookmark=2")
        );
    }

    #[test]
    fn rejects_path_change_userinfo_and_fragments() {
        let cases = [
            r#"<https://camino.instructure.com/api/v1/users?bookmark=2>; rel="next""#,
            r#"</api/v1/courses/../users?bookmark=2>; rel="next""#,
            r#"<https://user:pass@camino.instructure.com/api/v1/courses?bookmark=2>; rel="next""#,
            r#"<https://@camino.instructure.com/api/v1/courses?bookmark=2>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?bookmark=2#section>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?bookmark=2#>; rel="next""#,
        ];

        for raw in cases {
            let headers = make_headers(&[raw]);
            let err = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap_err();
            assert_eq!(err.kind, ApiErrorKind::InvalidResponse, "case: {raw}");
        }
    }

    #[test]
    fn rejects_credential_query_parameters() {
        let cases = [
            r#"<https://camino.instructure.com/api/v1/courses?access_token=abc>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?ACCESS%5FTOKEN=abc>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?api_key=abc>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?token=abc>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?Auth=abc>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?authorization=bearer>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?cookie=sid>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?signature=xyz>; rel="next""#,
            r#"<https://camino.instructure.com/api/v1/courses?X-Amz-Signature=xyz>; rel="next""#,
        ];

        for raw in cases {
            let headers = make_headers(&[raw]);
            let err = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap_err();
            assert_eq!(err.kind, ApiErrorKind::InvalidResponse, "case: {raw}");
        }
    }

    #[test]
    fn rejects_self_referential_cursor_including_reordered_query() {
        let req =
            Url::parse("https://camino.instructure.com/api/v1/courses?page=1&per_page=32").unwrap();
        let headers_same = make_headers(&[
            r#"<https://camino.instructure.com/api/v1/courses?page=1&per_page=32>; rel="next""#,
        ]);
        assert_eq!(
            parse_link_headers(&headers_same, &base_url(), &req)
                .unwrap_err()
                .kind,
            ApiErrorKind::InvalidResponse
        );

        let headers_reordered = make_headers(&[
            r#"<https://camino.instructure.com/api/v1/courses?per_page=32&page=1>; rel="next""#,
        ]);
        assert_eq!(
            parse_link_headers(&headers_reordered, &base_url(), &req)
                .unwrap_err()
                .kind,
            ApiErrorKind::InvalidResponse
        );
    }

    #[test]
    fn rejects_oversized_cursor() {
        let path_prefix = "/api/v1/courses?bookmark=";
        let filler_len = limits::MAX_CURSOR_BYTES - path_prefix.len() + 1;
        let oversized = format!(
            "<https://camino.instructure.com{path_prefix}{}>; rel=\"next\"",
            "a".repeat(filler_len)
        );
        let headers = make_headers(&[&oversized]);
        let err = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::InvalidResponse);

        let exact_filler = limits::MAX_CURSOR_BYTES - path_prefix.len();
        let exact = format!(
            "<https://camino.instructure.com{path_prefix}{}>; rel=\"next\"",
            "a".repeat(exact_filler)
        );
        let ok_headers = make_headers(&[&exact]);
        let links = parse_link_headers(&ok_headers, &base_url(), &req_courses()).unwrap();
        assert_eq!(links.next.unwrap().as_str().len(), limits::MAX_CURSOR_BYTES);
    }

    #[test]
    fn missing_prev_is_none_and_query_param_avoids_substring_bug() {
        let headers = make_headers(&[
            r#"<https://camino.instructure.com/api/v1/courses?per_page=10&page=5>; rel="next""#,
        ]);
        let links = parse_link_headers(&headers, &base_url(), &req_courses()).unwrap();
        assert!(links.prev.is_none());

        let next_url = base_url().join(links.next.unwrap().as_str()).unwrap();
        assert_eq!(query_param(&next_url, "page").as_deref(), Some("5"));
        assert_eq!(query_param(&next_url, "per_page").as_deref(), Some("10"));
    }

    #[test]
    fn handles_malformed_segments_gracefully_without_panicking() {
        let unclosed_quote =
            r#"<https://camino.instructure.com/api/v1/courses?a=1>; title="unterminated"#;
        assert!(parse_link_header_value(unclosed_quote).is_empty());

        let unclosed_angle = r#"<https://camino.instructure.com/api/v1/courses?a=1"#;
        assert!(parse_link_header_value(unclosed_angle).is_empty());

        let utf8_escaped =
            r#"<https://camino.instructure.com/api/v1/courses?a=2>; title="caf\é"; rel="next""#;
        let parsed = parse_link_header_value(utf8_escaped);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].1, vec!["next"]);
    }
}
