use std::borrow::Cow;
use std::io::Cursor;

use html2text::render::RichAnnotation;
use reqwest::Url;

use crate::api::client::encode_path_segment;
use crate::limits;
use crate::models::common::{ApiError, ApiErrorKind, ApiResult, Id, bounded_sanitized};
use crate::state::navigation::{PageRef, Route};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextStyle {
    #[default]
    Plain,
    Heading,
    Strong,
    Emphasis,
    Code,
    LinkText,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocLinkTarget {
    CanvasFile { course: Id, file: Id },
    CanvasAssignment { course: Id, assignment: Id },
    CanvasPage { course: Id, page: PageRef },
    CanvasAnnouncement { course: Id, topic: Id },
    ExternalUrl(Box<str>),
}

impl DocLinkTarget {
    pub fn kind_label(&self) -> &'static str {
        match self {
            DocLinkTarget::CanvasFile { .. } => "Canvas file",
            DocLinkTarget::CanvasAssignment { .. } => "Assignment",
            DocLinkTarget::CanvasPage { .. } => "Page",
            DocLinkTarget::CanvasAnnouncement { .. } => "Announcement",
            DocLinkTarget::ExternalUrl(_) => "Web link",
        }
    }

    pub fn is_canvas_file(&self) -> bool {
        matches!(self, DocLinkTarget::CanvasFile { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocLink {
    pub label: Box<str>,
    pub target: DocLinkTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpan {
    pub style: TextStyle,
    pub text: Box<str>,
    pub link_index: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextLine {
    pub spans: Vec<TextSpan>,
}

type StyledPart = (TextStyle, Option<u16>, String);

impl TextLine {
    fn from_parts(parts: Vec<StyledPart>) -> Self {
        let mut spans = Vec::with_capacity(parts.len());
        for (style, link_index, text) in parts {
            if !text.is_empty() {
                spans.push(TextSpan {
                    style,
                    text: text.into_boxed_str(),
                    link_index,
                });
            }
        }
        Self { spans }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextDocument {
    pub title: Box<str>,
    pub lines: Vec<TextLine>,
    pub links: Vec<DocLink>,
    pub truncated: bool,
}

impl TextDocument {
    /// Construct an empty document with a sanitized, bounded title.
    pub fn empty(title: impl Into<Box<str>>) -> Self {
        let title_box = title.into();
        let clean_title = bounded_sanitized(&title_box, limits::MAX_TITLE_BYTES);
        Self {
            title: clean_title,
            lines: Vec::new(),
            links: Vec::new(),
            truncated: false,
        }
    }

    /// Replace the document title with a sanitized, bounded string.
    pub fn with_title(mut self, title: impl Into<Box<str>>) -> Self {
        let title_box = title.into();
        self.title = bounded_sanitized(&title_box, limits::MAX_TITLE_BYTES);
        self
    }

    /// Convert HTML into a canonical 100-column styled `TextDocument`.
    ///
    /// Enforces `limits::MAX_HTML_INPUT_BYTES` before parsing and
    /// `limits::MAX_PREPARED_TEXT_BYTES` while assembling output lines.
    pub fn from_html(html: &str) -> ApiResult<Self> {
        Self::from_html_with_title_and_base("", html, None)
    }

    /// Convert HTML into a canonical 100-column styled `TextDocument` with a title.
    pub fn from_html_with_title(title: impl Into<Box<str>>, html: &str) -> ApiResult<Self> {
        Self::from_html_with_title_and_base(title, html, None)
    }

    /// Convert HTML with an optional Canvas origin for classifying internal file/route links.
    pub fn from_html_with_title_and_base(
        title: impl Into<Box<str>>,
        html: &str,
        base_origin: Option<&str>,
    ) -> ApiResult<Self> {
        if html.len() > limits::MAX_HTML_INPUT_BYTES {
            return Err(ApiError::new(
                ApiErrorKind::Limit,
                "HTML document exceeds 64 KiB input limit",
            ));
        }

        let title_box = title.into();
        let clean_title = bounded_sanitized(&title_box, limits::MAX_TITLE_BYTES);

        if html.trim().is_empty() {
            return Ok(Self {
                title: clean_title,
                lines: Vec::new(),
                links: Vec::new(),
                truncated: false,
            });
        }

        let parsed_base = base_origin.and_then(|s| Url::parse(s).ok());

        // Pre-strip ANSI escape sequences and non-whitespace controls from raw HTML
        // so escape sequences cannot be split by line wrapping inside html2text.
        let sanitized_input = strip_controls_cow(html, true, true);
        let reader = Cursor::new(sanitized_input.as_bytes());
        let rendered = html2text::config::rich()
            .allow_width_overflow()
            .lines_from_read(reader, limits::CANONICAL_DOC_WIDTH)
            .map_err(|_| {
                ApiError::new(
                    ApiErrorKind::InvalidResponse,
                    "failed to convert HTML document",
                )
            })?;
        drop(sanitized_input);

        let mut lines = Vec::new();
        let mut links: Vec<DocLink> = Vec::new();
        let mut used_bytes = 0usize;
        let mut prev_blank = true;

        for tagged_line in rendered {
            let mut is_code_line = false;
            let mut parts: Vec<StyledPart> = Vec::new();

            for ts in tagged_line.tagged_strings() {
                if ts
                    .tag
                    .iter()
                    .any(|a| matches!(a, RichAnnotation::Code | RichAnnotation::Preformat(_)))
                {
                    is_code_line = true;
                }
                let style = map_annotations(&ts.tag);
                // Re-sanitize every decoded span to catch HTML entities like &#27;[31m or &#7;.
                let mut clean = String::new();
                strip_controls_into(&ts.s, &mut clean, false, false);
                if clean.is_empty() {
                    continue;
                }
                let link_index = extract_link_url(&ts.tag).and_then(|raw_url| {
                    let trimmed = clean.trim();
                    if trimmed.is_empty() {
                        return None;
                    }
                    let target = classify_link(raw_url, parsed_base.as_ref())?;
                    register_link(&mut links, target, trimmed)
                });
                push_merged_part(&mut parts, style, link_index, &clean);
            }

            if !is_code_line {
                trim_trailing_ascii_spaces(&mut parts);
            }

            let is_blank = parts.iter().all(|(_, _, text)| text.is_empty());
            if is_blank {
                if prev_blank {
                    continue;
                }
                prev_blank = true;
                // Charge one byte per line break so pathological empty lines cannot bypass limits.
                used_bytes = used_bytes.saturating_add(1);
                if used_bytes > limits::MAX_PREPARED_TEXT_BYTES {
                    return Err(ApiError::new(
                        ApiErrorKind::Limit,
                        "prepared document exceeds 96 KiB output limit",
                    ));
                }
                lines.push(TextLine::default());
                continue;
            }

            prev_blank = false;

            if !is_code_line && is_heading_line(&parts) {
                promote_line_to_heading(&mut parts);
            }

            let line_bytes: usize = parts.iter().map(|(_, _, s)| s.len()).sum();
            let separator = usize::from(!lines.is_empty());
            used_bytes = used_bytes
                .saturating_add(separator)
                .saturating_add(line_bytes);
            if used_bytes > limits::MAX_PREPARED_TEXT_BYTES {
                return Err(ApiError::new(
                    ApiErrorKind::Limit,
                    "prepared document exceeds 96 KiB output limit",
                ));
            }

            lines.push(TextLine::from_parts(parts));
        }

        while lines.last().is_some_and(|l| l.spans.is_empty()) {
            lines.pop();
        }
        lines.shrink_to_fit();
        links.shrink_to_fit();

        Ok(Self {
            title: clean_title,
            lines,
            links,
            truncated: false,
        })
    }

    /// Offload HTML conversion onto Tokio's bounded blocking pool and drop the
    /// raw HTML buffer immediately after conversion completes.
    #[allow(dead_code)]
    pub async fn from_html_blocking(html: Box<str>) -> ApiResult<Self> {
        Self::from_html_blocking_with_base(html, None).await
    }

    /// Offload HTML conversion with an optional Canvas origin for classifying internal links.
    pub async fn from_html_blocking_with_base(
        html: Box<str>,
        base_origin: Option<Box<str>>,
    ) -> ApiResult<Self> {
        tokio::task::spawn_blocking(move || {
            let result = Self::from_html_with_title_and_base("", &html, base_origin.as_deref());
            drop(html);
            result
        })
        .await
        .map_err(|_| ApiError::new(ApiErrorKind::LocalIo, "document conversion task failed"))?
    }

    /// Build a sanitized, bounded plain-text document.
    pub fn from_plain_text(title: impl Into<Box<str>>, text: &str) -> ApiResult<Self> {
        let title_box = title.into();
        let clean_title = bounded_sanitized(&title_box, limits::MAX_TITLE_BYTES);

        let mut lines = Vec::new();
        let mut used_bytes = 0usize;

        for raw_line in text.split('\n') {
            let mut clean = String::new();
            strip_controls_into(raw_line, &mut clean, false, false);
            let separator = usize::from(!lines.is_empty());
            used_bytes = used_bytes
                .saturating_add(separator)
                .saturating_add(clean.len());
            if used_bytes > limits::MAX_PREPARED_TEXT_BYTES {
                return Err(ApiError::new(
                    ApiErrorKind::Limit,
                    "prepared document exceeds 96 KiB output limit",
                ));
            }
            if clean.is_empty() {
                lines.push(TextLine::default());
            } else {
                lines.push(TextLine {
                    spans: vec![TextSpan {
                        style: TextStyle::Plain,
                        text: clean.into_boxed_str(),
                        link_index: None,
                    }],
                });
            }
        }

        while lines.last().is_some_and(|l| l.spans.is_empty()) {
            lines.pop();
        }
        lines.shrink_to_fit();

        Ok(Self {
            title: clean_title,
            lines,
            links: Vec::new(),
            truncated: false,
        })
    }

    /// Reflow canonical lines to fit within `width` display columns without
    /// mutating `self`, preserving span styles, link indices, and merging
    /// adjacent spans with identical `(style, link_index)`.
    pub fn reflow(&self, width: usize) -> Vec<TextLine> {
        if width == 0 {
            return Vec::new();
        }

        let mut out = Vec::with_capacity(self.lines.len());
        for line in &self.lines {
            if line.spans.is_empty() {
                out.push(TextLine::default());
                continue;
            }
            let total_width = line_display_width(line);
            if total_width <= width {
                out.push(line.clone());
                continue;
            }
            reflow_line(line, width, &mut out);
        }
        out
    }

    /// Return the first reflowed line index containing `link_idx` at `width`.
    pub fn first_reflowed_line_for_link(&self, width: usize, link_idx: usize) -> Option<usize> {
        let target = u16::try_from(link_idx).ok()?;
        let reflowed = self.reflow(width);
        reflowed
            .iter()
            .position(|line| line.spans.iter().any(|s| s.link_index == Some(target)))
    }
}

/// Canonical browser URL for a document link target (strips `?verifier=` on Canvas files).
pub fn link_canonical_url(target: &DocLinkTarget, base_origin: &str) -> Option<String> {
    let base = base_origin.trim_end_matches('/');
    match target {
        DocLinkTarget::CanvasFile { course, file } => {
            Some(format!("{base}/courses/{course}/files/{file}"))
        }
        DocLinkTarget::CanvasAssignment { course, assignment } => {
            Some(format!("{base}/courses/{course}/assignments/{assignment}"))
        }
        DocLinkTarget::CanvasPage { course, page } => match page {
            PageRef::Slug(slug) => Some(format!(
                "{base}/courses/{course}/pages/{}",
                encode_path_segment(slug)
            )),
            PageRef::Id(id) => Some(format!("{base}/courses/{course}/pages/page_id:{id}")),
        },
        DocLinkTarget::CanvasAnnouncement { course, topic } => {
            Some(format!("{base}/courses/{course}/discussion_topics/{topic}"))
        }
        DocLinkTarget::ExternalUrl(url) => Some(url.as_ref().to_owned()),
    }
}

/// Canonical browser URL for any in-app route (for `Shift+O`).
pub fn route_canonical_url(route: &Route, base_origin: &str) -> String {
    let base = base_origin.trim_end_matches('/');
    match route {
        Route::Dashboard => format!("{base}/"),
        Route::Courses => format!("{base}/courses"),
        Route::CourseHome { course } => format!("{base}/courses/{course}"),
        Route::Modules { course } => format!("{base}/courses/{course}/modules"),
        Route::Page { course, page } => match page {
            PageRef::Slug(slug) => format!(
                "{base}/courses/{course}/pages/{}",
                encode_path_segment(slug)
            ),
            PageRef::Id(id) => format!("{base}/courses/{course}/pages/page_id:{id}"),
        },
        Route::Roster { course } => format!("{base}/courses/{course}/users"),
        Route::Grades { course } => format!("{base}/courses/{course}/grades"),
        Route::Files {
            course,
            folder: None,
        } => format!("{base}/courses/{course}/files"),
        Route::Files {
            course,
            folder: Some(folder),
        } => format!("{base}/courses/{course}/files/folder/{folder}"),
        Route::Assignment { course, assignment } => {
            format!("{base}/courses/{course}/assignments/{assignment}")
        }
        Route::Announcement { course, topic } => {
            format!("{base}/courses/{course}/discussion_topics/{topic}")
        }
    }
}

fn extract_link_url(annotations: &[RichAnnotation]) -> Option<&str> {
    for ann in annotations {
        if let RichAnnotation::Link(url) = ann {
            let trimmed = url.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn register_link(links: &mut Vec<DocLink>, target: DocLinkTarget, label: &str) -> Option<u16> {
    if let Some(pos) = links.iter().position(|existing| existing.target == target) {
        return u16::try_from(pos).ok();
    }
    if links.len() >= limits::MAX_DOC_LINKS {
        return None;
    }
    let idx = u16::try_from(links.len()).ok()?;
    let clean_label = bounded_sanitized(label, limits::MAX_TITLE_BYTES);
    links.push(DocLink {
        label: clean_label,
        target,
    });
    Some(idx)
}

pub(crate) fn classify_link(raw_url: &str, base: Option<&Url>) -> Option<DocLinkTarget> {
    let mut clean = String::new();
    strip_controls_into(raw_url.trim(), &mut clean, false, false);
    if clean.is_empty() || clean.starts_with('#') {
        return None;
    }

    let url = if clean.starts_with('/') {
        base.and_then(|b| b.join(&clean).ok())?
    } else {
        Url::parse(&clean).ok()?
    };

    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }

    if let Some(b) = base
        && url.scheme() == b.scheme()
        && url.host() == b.host()
        && url.port_or_known_default() == b.port_or_known_default()
        && let Some(internal) = classify_canvas_path(url.path())
    {
        return Some(internal);
    }

    if url.as_str().len() > limits::MAX_URL_BYTES {
        return None;
    }
    Some(DocLinkTarget::ExternalUrl(
        url.as_str().to_owned().into_boxed_str(),
    ))
}

fn classify_canvas_path(path: &str) -> Option<DocLinkTarget> {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() < 4 || segs[0] != "courses" {
        return None;
    }
    let course = Id(segs[1].parse::<u64>().ok()?);
    match segs[2] {
        "files" => {
            let file = Id(segs[3].parse::<u64>().ok()?);
            Some(DocLinkTarget::CanvasFile { course, file })
        }
        "assignments" => {
            // Do not hijack /assignments/{id}/submissions/{uid} or /edit links.
            if segs.len() > 4 && !segs[4].is_empty() {
                return None;
            }
            let assignment = Id(segs[3].parse::<u64>().ok()?);
            Some(DocLinkTarget::CanvasAssignment { course, assignment })
        }
        "pages" if segs.len() == 4 => {
            let raw = segs[3];
            if let Some(rest) = raw.strip_prefix("page_id:") {
                let id = Id(rest.parse::<u64>().ok()?);
                Some(DocLinkTarget::CanvasPage {
                    course,
                    page: PageRef::Id(id),
                })
            } else {
                let slug = bounded_sanitized(raw, limits::MAX_SLUG_BYTES);
                if slug.is_empty() {
                    None
                } else {
                    Some(DocLinkTarget::CanvasPage {
                        course,
                        page: PageRef::Slug(slug),
                    })
                }
            }
        }
        "discussion_topics" | "announcements" if segs.len() == 4 => {
            let topic = Id(segs[3].parse::<u64>().ok()?);
            Some(DocLinkTarget::CanvasAnnouncement { course, topic })
        }
        _ => None,
    }
}

fn map_annotations(annotations: &[RichAnnotation]) -> TextStyle {
    let mut style = TextStyle::Plain;
    for ann in annotations {
        match ann {
            RichAnnotation::Code | RichAnnotation::Preformat(_) => return TextStyle::Code,
            RichAnnotation::Strong => style = TextStyle::Strong,
            RichAnnotation::Emphasis if style != TextStyle::Strong => {
                style = TextStyle::Emphasis;
            }
            RichAnnotation::Link(_) if style == TextStyle::Plain => {
                style = TextStyle::LinkText;
            }
            _ => {}
        }
    }
    style
}

fn push_merged_part(
    parts: &mut Vec<StyledPart>,
    style: TextStyle,
    link_index: Option<u16>,
    text: &str,
) {
    if text.is_empty() {
        return;
    }
    if let Some((last_style, last_link, last_text)) = parts.last_mut()
        && *last_style == style
        && *last_link == link_index
    {
        last_text.push_str(text);
        return;
    }
    parts.push((style, link_index, text.to_owned()));
}

fn trim_trailing_ascii_spaces(parts: &mut Vec<StyledPart>) {
    while let Some((_, _, text)) = parts.last_mut() {
        let trimmed_len = text.trim_end_matches(' ').len();
        if trimmed_len == 0 {
            parts.pop();
        } else {
            text.truncate(trimmed_len);
            break;
        }
    }
}

/// Detect `html2text::RichDecorator`'s heading prefix (`# ` .. `###### `).
fn is_heading_line(parts: &[StyledPart]) -> bool {
    let mut hash_count = 0usize;
    for (_, _, text) in parts {
        for ch in text.chars() {
            if ch == '#' && hash_count < 6 {
                hash_count += 1;
            } else {
                return ch == ' ' && hash_count >= 1;
            }
        }
    }
    false
}

fn promote_line_to_heading(parts: &mut [StyledPart]) {
    // Preserve link_index on linked segments inside headings.
    for (style, _, _) in parts.iter_mut() {
        *style = TextStyle::Heading;
    }
}

fn strip_controls_cow<'a>(input: &'a str, keep_newlines: bool, keep_tabs: bool) -> Cow<'a, str> {
    let needs_strip = input
        .chars()
        .any(|ch| is_disallowed_char(ch, keep_newlines, keep_tabs));
    if !needs_strip {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    strip_controls_into(input, &mut out, keep_newlines, keep_tabs);
    Cow::Owned(out)
}

fn strip_controls_into(input: &str, out: &mut String, keep_newlines: bool, keep_tabs: bool) {
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\x1b' => skip_esc_sequence(&mut chars),
            '\u{009B}' => skip_csi_sequence(&mut chars),
            '\u{0090}' | '\u{0098}' | '\u{009D}' | '\u{009E}' | '\u{009F}' => {
                skip_string_sequence(&mut chars)
            }
            '\n' if keep_newlines => out.push('\n'),
            '\t' if keep_tabs => out.push('\t'),
            '\t' => out.push(' '),
            '\n' => out.push(' '),
            c if is_disallowed_char(c, keep_newlines, keep_tabs) => {}
            c => out.push(c),
        }
    }
}

fn is_disallowed_char(ch: char, keep_newlines: bool, keep_tabs: bool) -> bool {
    if ch == '\n' && keep_newlines {
        return false;
    }
    if ch == '\t' && keep_tabs {
        return false;
    }
    if ch == '\x1b' || ch.is_control() {
        return true;
    }
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn skip_esc_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    let Some(&next) = chars.peek() else {
        return;
    };
    match next {
        '[' => {
            chars.next();
            skip_csi_sequence(chars);
        }
        ']' | 'P' | 'X' | '^' | '_' => {
            chars.next();
            skip_string_sequence(chars);
        }
        '(' | ')' | '*' | '+' | '-' | '.' | '/' | '#' | '%' => {
            chars.next();
            if let Some(&arg) = chars.peek()
                && (' '..='~').contains(&arg)
            {
                chars.next();
            }
        }
        '0'..='~' => {
            chars.next();
        }
        _ => {}
    }
}

fn skip_csi_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    for ch in chars.by_ref() {
        if ('@'..='~').contains(&ch) || !(' '..='?').contains(&ch) {
            break;
        }
    }
}

fn skip_string_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(ch) = chars.next() {
        if ch == '\x07' || ch == '\u{009C}' {
            break;
        }
        if ch == '\x1b' && chars.peek() == Some(&'\\') {
            chars.next();
            break;
        }
    }
}

fn line_display_width(line: &TextLine) -> usize {
    line.spans
        .iter()
        .flat_map(|s| s.text.chars())
        .map(char_display_width)
        .sum()
}

fn char_display_width(ch: char) -> usize {
    match ch {
        '\u{0300}'..='\u{036F}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE20}'..='\u{FE2F}' => 0,
        '\u{1100}'..='\u{115F}'
        | '\u{2E80}'..='\u{A4CF}'
        | '\u{AC00}'..='\u{D7A3}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FE10}'..='\u{FE6F}'
        | '\u{FF01}'..='\u{FF60}'
        | '\u{FFE0}'..='\u{FFE6}'
        | '\u{20000}'..='\u{2FFFD}'
        | '\u{30000}'..='\u{3FFFD}' => 2,
        _ => 1,
    }
}

fn reflow_line(line: &TextLine, width: usize, out: &mut Vec<TextLine>) {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum TokenKind {
        Space,
        Word,
    }

    struct StyledToken {
        kind: TokenKind,
        parts: Vec<StyledPart>,
        width: usize,
    }

    // Group adjacent characters into whitespace and non-whitespace tokens while
    // preserving each segment's (TextStyle, link_index).
    let mut tokens: Vec<StyledToken> = Vec::new();
    for span in &line.spans {
        for ch in span.text.chars() {
            let kind = if ch == ' ' {
                TokenKind::Space
            } else {
                TokenKind::Word
            };
            let w = char_display_width(ch);
            match tokens.last_mut() {
                Some(tok) if tok.kind == kind => {
                    push_char_merged(&mut tok.parts, span.style, span.link_index, ch);
                    tok.width += w;
                }
                _ => {
                    let mut s = String::new();
                    s.push(ch);
                    tokens.push(StyledToken {
                        kind,
                        parts: vec![(span.style, span.link_index, s)],
                        width: w,
                    });
                }
            }
        }
    }

    let mut cur_parts: Vec<StyledPart> = Vec::new();
    let mut cur_width = 0usize;
    let mut pending_ws: Vec<StyledPart> = Vec::new();
    let mut pending_ws_width = 0usize;
    let mut at_line_start = true;

    for StyledToken {
        kind,
        parts,
        width: tok_w,
    } in tokens
    {
        match kind {
            TokenKind::Space => {
                if at_line_start {
                    // Preserve leading indentation up to width - 1 columns.
                    let indent_cap = width.saturating_sub(1);
                    for (style, link_idx, text) in parts {
                        for ch in text.chars() {
                            let w = char_display_width(ch);
                            if cur_width + w <= indent_cap {
                                push_char_merged(&mut cur_parts, style, link_idx, ch);
                                cur_width += w;
                            }
                        }
                    }
                } else {
                    for (style, link_idx, text) in parts {
                        push_merged_part(&mut pending_ws, style, link_idx, &text);
                    }
                    pending_ws_width += tok_w;
                }
            }
            TokenKind::Word => {
                at_line_start = false;
                if cur_width + pending_ws_width + tok_w <= width {
                    for (style, link_idx, text) in pending_ws.drain(..) {
                        push_merged_part(&mut cur_parts, style, link_idx, &text);
                    }
                    cur_width += pending_ws_width;
                    pending_ws_width = 0;

                    for (style, link_idx, text) in parts {
                        push_merged_part(&mut cur_parts, style, link_idx, &text);
                    }
                    cur_width += tok_w;
                    continue;
                }

                // Word does not fit on the current line; drop pending break whitespace.
                pending_ws.clear();
                pending_ws_width = 0;

                if cur_width > 0 && !cur_parts.iter().all(|(_, _, s)| s.trim_end().is_empty()) {
                    trim_trailing_ascii_spaces(&mut cur_parts);
                    out.push(TextLine::from_parts(std::mem::take(&mut cur_parts)));
                    cur_width = 0;
                } else if cur_width > 0 && tok_w <= width {
                    // Leading indent plus word exceeded width: drop indent so the word fits cleanly.
                    cur_parts.clear();
                    cur_width = 0;
                }

                if tok_w <= width {
                    for (style, link_idx, text) in parts {
                        push_merged_part(&mut cur_parts, style, link_idx, &text);
                    }
                    cur_width += tok_w;
                } else {
                    // Hard-wrap a single word wider than `width`, preserving styles and links.
                    for (style, link_idx, text) in parts {
                        for ch in text.chars() {
                            let w = char_display_width(ch);
                            if cur_width > 0 && cur_width + w > width {
                                out.push(TextLine::from_parts(std::mem::take(&mut cur_parts)));
                                cur_width = 0;
                            }
                            push_char_merged(&mut cur_parts, style, link_idx, ch);
                            cur_width += w;
                        }
                    }
                }
            }
        }
    }

    if !cur_parts.is_empty() {
        trim_trailing_ascii_spaces(&mut cur_parts);
        if !cur_parts.is_empty() {
            out.push(TextLine::from_parts(cur_parts));
        }
    }
}

fn push_char_merged(
    parts: &mut Vec<StyledPart>,
    style: TextStyle,
    link_index: Option<u16>,
    ch: char,
) {
    if let Some((last_style, last_link, last_text)) = parts.last_mut()
        && *last_style == style
        && *last_link == link_index
    {
        last_text.push(ch);
        return;
    }
    let mut s = String::new();
    s.push(ch);
    parts.push((style, link_index, s));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc_text(doc: &TextDocument) -> String {
        lines_text(&doc.lines)
    }

    fn lines_text(lines: &[TextLine]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.text.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn has_style(doc: &TextDocument, target: TextStyle, needle: &str) -> bool {
        doc.lines.iter().any(|line| {
            line.spans
                .iter()
                .any(|span| span.style == target && span.text.contains(needle))
        })
    }

    #[test]
    fn renders_headings_paragraphs_lists_emphasis_code_and_tables() {
        let html = r#"
            <h1>Syllabus</h1>
            <p>Read <strong>Chapter 1</strong> and <em>Chapter 2</em>.</p>
            <ul>
                <li>First item</li>
                <li>Second item</li>
            </ul>
            <p>Run <code>cargo test</code> before submitting.</p>
            <table>
                <tr><th>Week</th><th>Topic</th></tr>
                <tr><td>1</td><td>Rust basics</td></tr>
            </table>
        "#;

        let doc = TextDocument::from_html_with_title("Course Syllabus", html).unwrap();
        let text = doc_text(&doc);

        assert_eq!(doc.title.as_ref(), "Course Syllabus");
        assert!(text.contains("Syllabus"));
        assert!(text.contains("First item"));
        assert!(text.contains("Second item"));
        assert!(text.contains("Week"));
        assert!(text.contains("Rust basics"));
        assert!(has_style(&doc, TextStyle::Heading, "Syllabus"));
        assert!(has_style(&doc, TextStyle::Strong, "Chapter 1"));
        assert!(has_style(&doc, TextStyle::Emphasis, "Chapter 2"));
        assert!(has_style(&doc, TextStyle::Code, "cargo test"));
    }

    #[test]
    fn renders_links_as_inert_text_without_url_injection() {
        let html = r#"<p>See <a href="https://evil.example/steal?token=secret">Course Guide</a> for details.</p>"#;
        let doc = TextDocument::from_html(html).unwrap();
        let text = doc_text(&doc);

        assert!(text.contains("Course Guide"));
        assert!(!text.contains("evil.example"));
        assert!(!text.contains("token=secret"));
        assert!(!text.contains("\x1b"));
        assert!(has_style(&doc, TextStyle::LinkText, "Course Guide"));
    }

    #[test]
    fn strips_terminal_control_chars_ansi_escapes_c1_and_bidi() {
        let html = "<p>\x1b[31mRed\x1b[0m\r\x07 \u{009B}32mGreen\u{009B}0m \x1b]8;;https://bad.example\x07link\x1b]8;;\x07 \u{202E}rtl &#27;&#7;&#13;&#x202E;Entity</p>";
        let doc = TextDocument::from_html(html).unwrap();
        let text = doc_text(&doc);

        assert!(text.contains("Red"));
        assert!(text.contains("Green"));
        assert!(text.contains("link"));
        assert!(text.contains("rtl"));
        assert!(text.contains("Entity"));
        assert!(!text.contains("[31m"));
        assert!(!text.contains("32m"));
        assert!(!text.contains("bad.example"));
        assert!(!text.contains('\x1b'));
        assert!(!text.contains('\x07'));
        assert!(!text.contains('\r'));
        assert!(!text.contains('\u{202E}'));
        for ch in text.chars() {
            assert!(
                ch == '\n' || (!ch.is_control() && !matches!(ch, '\u{202A}'..='\u{202E}')),
                "unexpected control char: U+{:04X}",
                ch as u32
            );
        }
    }

    #[test]
    fn canonical_width_100_and_reflow_to_40_preserve_styles() {
        let html = "<p>The quick brown fox jumps over the lazy dog <strong>repeatedly across a long paragraph</strong> designed to exceed one hundred canonical terminal columns comfortably.</p>";
        let doc = TextDocument::from_html(html).unwrap();

        for line in &doc.lines {
            assert!(
                line_display_width(line) <= limits::CANONICAL_DOC_WIDTH,
                "canonical line exceeded 100 columns: {}",
                line_display_width(line)
            );
        }

        let original_lines = doc.lines.clone();
        let reflowed = doc.reflow(40);
        assert!(reflowed.len() > doc.lines.len());
        assert_eq!(doc.lines, original_lines);

        for line in &reflowed {
            assert!(
                line_display_width(line) <= 40,
                "reflowed line exceeded 40 columns: {} ({:?})",
                line_display_width(line),
                lines_text(std::slice::from_ref(line))
            );
            for pair in line.spans.windows(2) {
                assert_ne!(
                    pair[0].style, pair[1].style,
                    "adjacent spans should be merged after reflow"
                );
            }
        }

        assert!(reflowed.iter().any(|line| {
            line.spans
                .iter()
                .any(|span| span.style == TextStyle::Strong && span.text.contains("repeatedly"))
        }));
    }

    #[test]
    fn rejects_html_input_over_64_kib() {
        let html = "a".repeat(limits::MAX_HTML_INPUT_BYTES + 1);
        let err = TextDocument::from_html(&html).unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Limit);
    }

    #[test]
    fn rejects_prepared_output_over_96_kib() {
        // Multi-column table borders (3-byte UTF-8 box-drawing chars) amplify
        // output bytes well past 96 KiB from an HTML input under 64 KiB.
        let header = "<tr><th>aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</th><th>bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb</th><th>cccccccccccccccccccccccccccccccc</th></tr>";
        let unit = "<tr><td>1</td><td>2</td><td>3</td></tr>";
        let mut html = String::with_capacity(limits::MAX_HTML_INPUT_BYTES);
        html.push_str("<table>");
        html.push_str(header);
        while html.len() + unit.len() + 8 <= limits::MAX_HTML_INPUT_BYTES {
            html.push_str(unit);
        }
        html.push_str("</table>");
        assert!(html.len() <= limits::MAX_HTML_INPUT_BYTES);

        let err = TextDocument::from_html(&html).unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Limit);
    }

    #[test]
    fn empty_and_malformed_html_produce_clean_documents() {
        let empty = TextDocument::from_html("   \n\t  ").unwrap();
        assert!(empty.lines.is_empty());

        let malformed = TextDocument::from_html("<div><p>Unclosed <b>bold <i>italic").unwrap();
        let text = doc_text(&malformed);
        assert!(text.contains("Unclosed"));
        assert!(text.contains("bold"));
        assert!(text.contains("italic"));
    }

    #[test]
    fn merges_adjacent_same_style_spans() {
        let html = "<p><strong>foo</strong><strong>bar</strong> plain text</p>";
        let doc = TextDocument::from_html(html).unwrap();

        assert_eq!(doc.lines.len(), 1);
        let line = &doc.lines[0];
        for pair in line.spans.windows(2) {
            assert_ne!(
                pair[0].style, pair[1].style,
                "adjacent same-style spans were not merged: {:?}",
                line.spans
            );
        }
        assert!(has_style(&doc, TextStyle::Strong, "foobar"));
    }

    #[test]
    fn from_html_blocking_runs_on_bounded_stack_pool() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(limits::BLOCKING_MAX_THREADS)
            .thread_stack_size(limits::BLOCKING_THREAD_STACK_BYTES)
            .build()
            .unwrap();

        let doc = rt
            .block_on(TextDocument::from_html_blocking(
                "<h2>Title</h2><p>Body text</p>".into(),
            ))
            .unwrap();

        assert!(has_style(&doc, TextStyle::Heading, "Title"));
        assert!(doc_text(&doc).contains("Body text"));
    }

    #[test]
    fn plain_text_strips_controls_and_enforces_limit() {
        let doc =
            TextDocument::from_plain_text("Notes\x07", "line1\r\n\x1b[31mline2\x1b[0m").unwrap();
        assert_eq!(doc.title.as_ref(), "Notes");
        assert_eq!(doc_text(&doc), "line1\nline2");

        let huge = "x".repeat(limits::MAX_PREPARED_TEXT_BYTES + 1);
        let err = TextDocument::from_plain_text("Huge", &huge).unwrap_err();
        assert_eq!(err.kind, ApiErrorKind::Limit);
    }

    #[test]
    fn code_and_pre_preserve_hash_prefix_as_code() {
        let html = "<pre><code># not a heading\nlet x = 1;</code></pre>";
        let doc = TextDocument::from_html(html).unwrap();
        assert!(has_style(&doc, TextStyle::Code, "# not a heading"));
        assert!(!has_style(&doc, TextStyle::Heading, "# not a heading"));
    }

    #[test]
    fn reflow_hard_wraps_single_long_token() {
        let doc = TextDocument::from_html("<p>supercalifragilisticexpialidocious</p>").unwrap();
        let reflowed = doc.reflow(10);
        assert!(reflowed.len() >= 4);
        for line in &reflowed {
            assert!(line_display_width(line) <= 10);
        }
        let joined: String = reflowed
            .iter()
            .flat_map(|l| l.spans.iter())
            .map(|s| s.text.as_ref())
            .collect();
        assert_eq!(joined, "supercalifragilisticexpialidocious");
    }

    #[test]
    fn classifies_canvas_and_external_links_and_strips_verifier() {
        let html = r#"
            <p><a href="https://camino.instructure.com/courses/125607/files/11925498?verifier=secret&amp;wrap=1">Homework</a></p>
            <p><a href="https://camino.instructure.com/courses/125607/files/11925498?verifier=secret&amp;wrap=1"></a></p>
            <p><a href="https://camino.instructure.com/courses/120885/assignments/1080844"><strong>Practicum 1</strong></a></p>
            <p><a href="https://camino.instructure.com/courses/125607/pages/week-one">Week One</a></p>
            <p><a href="https://camino.instructure.com/courses/125607/discussion_topics/42">Notice</a></p>
            <p><a href="https://docs.google.com/spreadsheets/d/abc">Sheet</a></p>
            <p><a href="javascript:alert(1)">Bad</a></p>
        "#;
        let doc = TextDocument::from_html_with_title_and_base(
            "Links",
            html,
            Some("https://camino.instructure.com"),
        )
        .unwrap();
        assert_eq!(doc.links.len(), 5);
        assert_eq!(
            doc.links[0].target,
            DocLinkTarget::CanvasFile {
                course: Id(125607),
                file: Id(11925498),
            }
        );
        assert_eq!(
            link_canonical_url(&doc.links[0].target, "https://camino.instructure.com").as_deref(),
            Some("https://camino.instructure.com/courses/125607/files/11925498")
        );
        assert_eq!(
            doc.links[1].target,
            DocLinkTarget::CanvasAssignment {
                course: Id(120885),
                assignment: Id(1080844),
            }
        );
        assert_eq!(
            doc.links[2].target,
            DocLinkTarget::CanvasPage {
                course: Id(125607),
                page: PageRef::Slug("week-one".into()),
            }
        );
        assert_eq!(
            doc.links[3].target,
            DocLinkTarget::CanvasAnnouncement {
                course: Id(125607),
                topic: Id(42),
            }
        );
        assert_eq!(
            doc.links[4].target,
            DocLinkTarget::ExternalUrl("https://docs.google.com/spreadsheets/d/abc".into())
        );

        let wrapped_line = doc.first_reflowed_line_for_link(30, 1);
        assert!(wrapped_line.is_some());
        assert_eq!(
            route_canonical_url(
                &Route::Assignment {
                    course: Id(120885),
                    assignment: Id(1080844),
                },
                "https://camino.instructure.com"
            ),
            "https://camino.instructure.com/courses/120885/assignments/1080844"
        );
    }
}
