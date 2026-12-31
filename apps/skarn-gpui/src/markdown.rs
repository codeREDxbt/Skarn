//! Rich GFM Markdown parser, multi-language syntax highlighter, and GPUI renderer.
//!
//! Uses `pulldown-cmark` with GFM tables, strikethrough, and task lists enabled.
//! Gracefully renders unclosed in-flight code fences while streaming so blocks
//! remain visually stable without flickering.

use std::cell::{Cell, RefCell};
use std::collections::{hash_map::DefaultHasher, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    div, point, prelude::*, px, quad, size, AnyElement, App, BorderStyle, Bounds, Corners,
    CursorStyle, DispatchPhase, Edges, Element, ElementId, Font, FontStyle, FontWeight,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, MouseButton,
    MouseDownEvent, MouseUpEvent, Pixels, Point, SharedString, StrikethroughStyle, StyledText,
    TextRun, UnderlineStyle, Window,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::theme::{
    lh_prose, lh_tight, lh_ui, tabular_nums, StudioTheme, ThemeVariant, FONT_MONO, FONT_UI,
    RADIUS_2, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_HALF, TYPE_BADGE, TYPE_BODY,
    TYPE_COMPACT, TYPE_HEADING, TYPE_META, TYPE_UI,
};
use crate::ui::icons::{icon, StudioIcon};

use crate::ui::{ICON_SM, ICON_XS};
/// Inline text span carrying semantic formatting flags.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MdSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: bool,
    pub link_dest: Option<String>,
}

/// One item in an ordered, unordered, or GFM task list.
#[derive(Clone, Debug, PartialEq)]
pub struct MdListItem {
    pub task_checked: Option<bool>,
    pub blocks: Vec<MdBlock>,
}

/// Parsed Markdown block node ready for GPUI rendering.
#[derive(Clone, Debug, PartialEq)]
pub enum MdBlock {
    Heading {
        level: u8,
        spans: Vec<MdSpan>,
    },
    Paragraph(Vec<MdSpan>),
    BlockQuote(Vec<MdBlock>),
    CodeBlock {
        lang: Option<String>,
        code: String,
        unclosed: bool,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<MdListItem>,
    },
    Table {
        headers: Vec<Vec<MdSpan>>,
        rows: Vec<Vec<Vec<MdSpan>>>,
    },
    Rule,
}

/// Detect whether raw Markdown ends inside an unclosed fenced code block (` ``` ` or `~~~`),
/// returning the opening `(fence_char, fence_len)` when unclosed.
pub fn unclosed_code_fence_marker(markdown: &str) -> Option<(char, usize)> {
    let mut open_fence: Option<(char, usize)> = None;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some((fence_char, fence_len)) = open_fence {
            let count = trimmed.chars().take_while(|&c| c == fence_char).count();
            if count >= fence_len && trimmed[count * fence_char.len_utf8()..].trim().is_empty() {
                open_fence = None;
            }
        } else {
            let first = trimmed.chars().next();
            if matches!(first, Some('`' | '~')) {
                let ch = first.unwrap();
                let count = trimmed.chars().take_while(|&c| c == ch).count();
                if count >= 3 {
                    let info = &trimmed[count * ch.len_utf8()..];
                    if ch != '`' || !info.contains('`') {
                        open_fence = Some((ch, count));
                    }
                }
            }
        }
    }
    open_fence
}

/// Detect whether raw Markdown ends inside an unclosed fenced code block (` ``` ` or `~~~`).
pub fn has_unclosed_code_fence(markdown: &str) -> bool {
    unclosed_code_fence_marker(markdown).is_some()
}

/// Split raw Markdown into contiguous top-level raw block slices so completed prefix blocks
/// can be memoized independently during token-by-token streaming.
pub fn split_top_level_blocks(input: &str) -> Vec<&str> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    let line_end =
        |pos: usize| -> usize { input[pos..].find('\n').map_or(len, |off| pos + off + 1) };
    let is_blank = |line: &str| line.trim().is_empty();
    let is_fence_open = |line: &str| -> Option<(char, usize)> {
        let trimmed = line.trim_start();
        let ch = trimmed.chars().next()?;
        if !matches!(ch, '`' | '~') {
            return None;
        }
        let count = trimmed.chars().take_while(|&c| c == ch).count();
        if count < 3 {
            return None;
        }
        let info = &trimmed[count * ch.len_utf8()..];
        if ch == '`' && info.contains('`') {
            return None;
        }
        Some((ch, count))
    };
    let is_fence_close = |line: &str, fence_char: char, fence_len: usize| -> bool {
        let trimmed = line.trim_start();
        let count = trimmed.chars().take_while(|&c| c == fence_char).count();
        count >= fence_len && trimmed[count * fence_char.len_utf8()..].trim().is_empty()
    };
    let is_atx_heading = |line: &str| -> bool {
        let trimmed = line.trim_start();
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        (1..=6).contains(&hashes)
            && trimmed
                .as_bytes()
                .get(hashes)
                .is_none_or(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    };
    let is_rule = |line: &str| -> bool {
        let trimmed = line.trim();
        let mut chars = trimmed.chars().filter(|c| !c.is_whitespace());
        let Some(first) = chars.next() else {
            return false;
        };
        if !matches!(first, '-' | '*' | '_') {
            return false;
        }
        let rest_count = chars.take_while(|&c| c == first).count();
        rest_count >= 2 && trimmed.chars().all(|c| c == first || c.is_whitespace())
    };
    let is_table_line = |line: &str| line.trim_start().contains('|');
    let is_list_line = |line: &str| -> bool {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let _ = rest;
            return true;
        }
        let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        digits > 0
            && trimmed[digits..]
                .strip_prefix(". ")
                .or_else(|| trimmed[digits..].strip_prefix(") "))
                .is_some()
    };

    while i < len {
        // Skip leading blank lines between top-level blocks.
        let mut end = line_end(i);
        while i < len && is_blank(&input[i..end]) {
            i = end;
            if i < len {
                end = line_end(i);
            }
        }
        if i >= len {
            break;
        }
        let block_start = i;
        let first_line = &input[i..end];

        // 1. Fenced code block: consume until matching closing fence or EOF.
        if let Some((fch, flen)) = is_fence_open(first_line) {
            i = end;
            while i < len {
                let le = line_end(i);
                let line = &input[i..le];
                i = le;
                if is_fence_close(line, fch, flen) {
                    break;
                }
            }
            blocks.push(input[block_start..i].trim_end_matches(['\r', '\n']));
            continue;
        }

        // 2. ATX heading or horizontal rule: single line block.
        if is_atx_heading(first_line) || is_rule(first_line) {
            i = end;
            blocks.push(input[block_start..i].trim_end_matches(['\r', '\n']));
            continue;
        }

        // 3. Blockquote: consume consecutive `>` lines (or blank lines only if next line is `>`).
        if first_line.trim_start().starts_with('>') {
            i = end;
            while i < len {
                let le = line_end(i);
                let line = &input[i..le];
                if line.trim_start().starts_with('>') {
                    i = le;
                } else {
                    break;
                }
            }
            blocks.push(input[block_start..i].trim_end_matches(['\r', '\n']));
            continue;
        }

        // 4. List block: keep consecutive list items and indented continuations together.
        if is_list_line(first_line) {
            i = end;
            let mut open_inner_fence: Option<(char, usize)> = None;
            while i < len {
                let le = line_end(i);
                let line = &input[i..le];
                if let Some((fch, flen)) = open_inner_fence {
                    i = le;
                    if is_fence_close(line, fch, flen) {
                        open_inner_fence = None;
                    }
                    continue;
                }
                if is_blank(line) {
                    // Peek next non-blank line; continue only if indented or another list item.
                    let mut peek = le;
                    let mut found_cont = false;
                    while peek < len {
                        let pe = line_end(peek);
                        let pline = &input[peek..pe];
                        if is_blank(pline) {
                            peek = pe;
                            continue;
                        }
                        if pline.starts_with("  ") || pline.starts_with('\t') || is_list_line(pline)
                        {
                            found_cont = true;
                        }
                        break;
                    }
                    if found_cont {
                        i = le;
                        continue;
                    }
                    break;
                }
                if let Some(fence) = is_fence_open(line) {
                    open_inner_fence = Some(fence);
                    i = le;
                    continue;
                }
                if is_list_line(line) || line.starts_with("  ") || line.starts_with('\t') {
                    i = le;
                } else if is_atx_heading(line)
                    || is_rule(line)
                    || line.trim_start().starts_with('>')
                {
                    break;
                } else {
                    // Tight lazy continuation line inside list item.
                    i = le;
                }
            }
            blocks.push(input[block_start..i].trim_end_matches(['\r', '\n']));
            continue;
        }

        // 5. GFM table or paragraph: consume until blank line or block starter.
        let started_table = is_table_line(first_line);
        i = end;
        while i < len {
            let le = line_end(i);
            let line = &input[i..le];
            if is_blank(line) {
                break;
            }
            if is_fence_open(line).is_some()
                || is_atx_heading(line)
                || line.trim_start().starts_with('>')
                || is_list_line(line)
            {
                break;
            }
            if started_table && !is_table_line(line) {
                break;
            }
            if is_rule(line) {
                // Setext underline (`---` or `===`) stays attached to paragraph.
                let t = line.trim();
                if t.chars().all(|c| c == '-' || c == '=') {
                    i = le;
                }
                break;
            }
            i = le;
        }
        blocks.push(input[block_start..i].trim_end_matches(['\r', '\n']));
    }

    blocks
}

fn hash_block_key(raw: &str, unclosed: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    raw.hash(&mut hasher);
    unclosed.hash(&mut hasher);
    hasher.finish()
}

/// Memoized parsed + syntax-highlighted top-level Markdown block.
pub struct CachedMdBlock {
    #[cfg_attr(not(test), allow(dead_code))]
    pub hash: u64,
    pub blocks: Vec<MdBlock>,
    /// Pre-highlighted `TextRun` vectors indexed in DFS traversal order of `MdBlock::CodeBlock`.
    pub highlighted_runs: Vec<Vec<TextRun>>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub unclosed: bool,
}

fn collect_highlighted_code(blocks: &[MdBlock], theme: StudioTheme, out: &mut Vec<Vec<TextRun>>) {
    for block in blocks {
        match block {
            MdBlock::CodeBlock { lang, code, .. } => {
                out.push(compute_highlighted_code_runs(code, lang.as_deref(), theme));
            }
            MdBlock::BlockQuote(inner) => collect_highlighted_code(inner, theme, out),
            MdBlock::List { items, .. } => {
                for item in items {
                    collect_highlighted_code(&item.blocks, theme, out);
                }
            }
            _ => {}
        }
    }
}

/// Result of an incremental block-memoized parse.
pub struct IncrementalMarkdownResult {
    pub blocks: Vec<Arc<CachedMdBlock>>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub reused_prefix_count: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    pub parsed_tail_count: usize,
}

const MAX_MARKDOWN_CACHE_ENTRIES: usize = 512;

/// Block-memoized Markdown parser & syntax-highlighting cache keyed by `(block_hash, theme_id)`.
#[derive(Default)]
pub struct MarkdownBlockCache {
    entries: HashMap<(u64, ThemeVariant), Arc<CachedMdBlock>>,
}

impl MarkdownBlockCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse or retrieve a single top-level raw Markdown block from the memoized cache.
    pub fn parse_single_block(
        &mut self,
        raw: &str,
        unclosed: bool,
        theme: StudioTheme,
    ) -> Arc<CachedMdBlock> {
        let hash = hash_block_key(raw, unclosed);
        let key = (hash, theme.variant);
        if let Some(cached) = self.entries.get(&key) {
            return Arc::clone(cached);
        }
        let unclosed_marker = unclosed.then(|| unclosed_code_fence_marker(raw)).flatten();
        let mut parsed_blocks = if let Some((ch, count)) = unclosed_marker {
            let closing: String = std::iter::repeat_n(ch, count).collect();
            let synthetic = format!("{raw}\n{closing}");
            let mut b = parse_markdown(&synthetic);
            mark_last_code_block_unclosed(&mut b);
            b
        } else {
            parse_markdown(raw)
        };
        if unclosed {
            mark_last_code_block_unclosed(&mut parsed_blocks);
        }
        let mut highlighted_runs = Vec::new();
        collect_highlighted_code(&parsed_blocks, theme, &mut highlighted_runs);
        let entry = Arc::new(CachedMdBlock {
            hash,
            blocks: parsed_blocks,
            highlighted_runs,
            unclosed,
        });
        if self.entries.len() >= MAX_MARKDOWN_CACHE_ENTRIES {
            let drop_n = MAX_MARKDOWN_CACHE_ENTRIES / 4;
            let victims: Vec<_> = self.entries.keys().take(drop_n).copied().collect();
            for v in victims {
                self.entries.remove(&v);
            }
        }
        self.entries.insert(key, Arc::clone(&entry));
        entry
    }

    /// Incrementally split and parse `markdown`, reusing cached prefix blocks verbatim and
    /// parsing/highlighting only uncached blocks (typically just the final streaming block).
    pub fn parse_incremental(
        &mut self,
        markdown: &str,
        theme: StudioTheme,
    ) -> IncrementalMarkdownResult {
        if markdown.trim().is_empty() {
            return IncrementalMarkdownResult {
                blocks: Vec::new(),
                reused_prefix_count: 0,
                parsed_tail_count: 0,
            };
        }
        let raw_blocks = split_top_level_blocks(markdown);
        let mut out = Vec::with_capacity(raw_blocks.len());
        let mut reused_prefix_count = 0usize;
        let mut parsed_tail_count = 0usize;
        let mut still_in_prefix = true;
        let last_idx = raw_blocks.len().saturating_sub(1);

        for (idx, raw) in raw_blocks.into_iter().enumerate() {
            let unclosed_marker = if idx == last_idx {
                unclosed_code_fence_marker(raw)
            } else {
                None
            };
            let unclosed = unclosed_marker.is_some();
            let hash = hash_block_key(raw, unclosed);
            let key = (hash, theme.variant);

            if let Some(cached) = self.entries.get(&key) {
                if still_in_prefix {
                    reused_prefix_count += 1;
                }
                out.push(Arc::clone(cached));
                continue;
            }

            still_in_prefix = false;
            parsed_tail_count += 1;

            // Close unclosed streaming fence cleanly before parsing so code blocks render
            // immediately without raw backtick flicker mid-generation.
            let mut parsed_blocks = if let Some((ch, count)) = unclosed_marker {
                let closing: String = std::iter::repeat_n(ch, count).collect();
                let synthetic = format!("{raw}\n{closing}");
                let mut b = parse_markdown(&synthetic);
                mark_last_code_block_unclosed(&mut b);
                b
            } else {
                parse_markdown(raw)
            };
            if unclosed {
                mark_last_code_block_unclosed(&mut parsed_blocks);
            }
            let mut highlighted_runs = Vec::new();
            collect_highlighted_code(&parsed_blocks, theme, &mut highlighted_runs);

            let entry = Arc::new(CachedMdBlock {
                hash,
                blocks: parsed_blocks,
                highlighted_runs,
                unclosed,
            });
            if self.entries.len() >= MAX_MARKDOWN_CACHE_ENTRIES {
                // Evict oldest quarter cheaply to keep memory bounded during long sessions.
                let drop_n = MAX_MARKDOWN_CACHE_ENTRIES / 4;
                let victims: Vec<_> = self.entries.keys().take(drop_n).copied().collect();
                for v in victims {
                    self.entries.remove(&v);
                }
            }
            self.entries.insert(key, Arc::clone(&entry));
            out.push(entry);
        }

        IncrementalMarkdownResult {
            blocks: out,
            reused_prefix_count,
            parsed_tail_count,
        }
    }
}

/// Returns `true` for fenced code block languages eligible for the header `Run` action.
pub fn is_shell_language(lang: Option<&str>) -> bool {
    let Some(raw) = lang else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "sh" | "bash"
            | "zsh"
            | "shell"
            | "console"
            | "pwsh"
            | "powershell"
            | "ps1"
            | "cmd"
            | "bat"
            | "dos"
    )
}

/// Decode `%XX` percent escapes in a local path token into UTF-8 text.
/// Malformed `%` sequences are kept verbatim.
fn percent_decode_path(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Normalize a markdown link destination, image path, or inline code token into
/// a candidate local file path (supporting spaces, `%20`, `file:///` URIs, `./`,
/// and `:line[:col]` suffixes). Never returns web/script/data schemes.
pub fn normalize_local_file_candidate(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | '<' | '>'));
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.contains('\0')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("javascript:")
        || lower.starts_with("data:")
    {
        return None;
    }
    let candidate = if lower.starts_with("file://") {
        let parsed = url::Url::parse(trimmed).ok()?;
        let path = parsed.to_file_path().ok()?;
        path.to_string_lossy().replace('\\', "/")
    } else {
        let stripped = trimmed
            .strip_prefix("./")
            .or_else(|| trimmed.strip_prefix(".\\"))
            .unwrap_or(trimmed);
        percent_decode_path(stripped)
    };
    let path_part = crate::runtime_bridge::strip_line_col_suffix(&candidate).trim();
    (!path_part.is_empty() && !path_part.contains('\0')).then(|| path_part.to_string())
}

/// Lightweight heuristic checking whether an inline code token could be a workspace file path.
/// Intentionally rejects spaces so prose snippets in backticks do not probe the filesystem.
pub fn looks_like_file_path(raw: &str) -> bool {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '`' | '"' | '\''));
    if trimmed.is_empty()
        || trimmed.len() > 240
        || trimmed.contains('\n')
        || trimmed.contains(' ')
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("mailto:")
    {
        return false;
    }
    // Must contain a path separator or a dot-extension (e.g. `Cargo.toml`, `src/main.rs:42`).
    let core = trimmed
        .rsplit_once(':')
        .filter(|(_, tail)| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()))
        .map_or(trimmed, |(h, _)| h);
    core.contains('/') || core.contains('\\') || {
        core.rsplit_once('.')
            .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty() && ext.len() <= 12)
    }
}

/// Broader local file heuristic for explicit markdown links/images (`[label](<dir with spaces/file.pdf>)`
/// or `![alt](out/chart.png)` or `file:///...`). Allows spaces and percent-encoding.
pub fn looks_like_link_file_path(raw: &str) -> bool {
    let Some(core) = normalize_local_file_candidate(raw) else {
        return false;
    };
    core.contains('/') || core.contains('\\') || {
        core.rsplit_once('.')
            .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty() && ext.len() <= 12)
    }
}

/// Extract deduplicated local file path candidates referenced in markdown via links,
/// images, or inline code tokens, preserving first-seen order.
pub fn extract_referenced_local_paths(markdown: &str) -> Vec<String> {
    if markdown.trim().is_empty() {
        return Vec::new();
    }
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |raw: &str| {
        if let Some(norm) = normalize_local_file_candidate(raw) {
            if seen.insert(norm.clone()) {
                out.push(norm);
            }
        }
    };
    for ev in Parser::new_ext(markdown, options) {
        match ev {
            Event::Start(Tag::Link { dest_url, .. })
            | Event::Start(Tag::Image { dest_url, .. }) => {
                if looks_like_link_file_path(&dest_url) {
                    push(&dest_url);
                }
            }
            Event::Code(c) if looks_like_file_path(&c) => {
                push(&c);
            }
            _ => {}
        }
    }
    out
}

/// Parse GFM Markdown into a clean block tree for GPUI rendering.
pub fn parse_markdown(input: &str) -> Vec<MdBlock> {
    if input.trim().is_empty() {
        return Vec::new();
    }

    let unclosed_tail = has_unclosed_code_fence(input);
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let events: Vec<Event<'_>> = Parser::new_ext(input, options).collect();
    let mut idx = 0usize;
    let mut blocks = parse_blocks_until(&events, &mut idx, None);

    if unclosed_tail {
        mark_last_code_block_unclosed(&mut blocks);
    }

    blocks
}

fn mark_last_code_block_unclosed(blocks: &mut [MdBlock]) {
    if let Some(last) = blocks.last_mut() {
        match last {
            MdBlock::CodeBlock { unclosed, .. } => *unclosed = true,
            MdBlock::BlockQuote(inner) => mark_last_code_block_unclosed(inner),
            MdBlock::List { items, .. } => {
                if let Some(item) = items.last_mut() {
                    mark_last_code_block_unclosed(&mut item.blocks);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum BlockEnd {
    BlockQuote,
    Item,
}

fn parse_blocks_until(
    events: &[Event<'_>],
    idx: &mut usize,
    stop: Option<BlockEnd>,
) -> Vec<MdBlock> {
    let mut out = Vec::new();
    while *idx < events.len() {
        match &events[*idx] {
            Event::End(TagEnd::BlockQuote(_)) if stop == Some(BlockEnd::BlockQuote) => {
                *idx += 1;
                break;
            }
            Event::End(TagEnd::Item) if stop == Some(BlockEnd::Item) => {
                *idx += 1;
                break;
            }
            Event::Start(Tag::Heading { level, .. }) => {
                let lvl = *level as u8;
                *idx += 1;
                let spans = parse_inline_until(events, idx, |e| {
                    matches!(e, Event::End(TagEnd::Heading(_)))
                });
                out.push(MdBlock::Heading { level: lvl, spans });
            }
            Event::Start(Tag::Paragraph) => {
                *idx += 1;
                let spans =
                    parse_inline_until(events, idx, |e| matches!(e, Event::End(TagEnd::Paragraph)));
                if !spans.is_empty() {
                    out.push(MdBlock::Paragraph(spans));
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                *idx += 1;
                let inner = parse_blocks_until(events, idx, Some(BlockEnd::BlockQuote));
                if !inner.is_empty() {
                    out.push(MdBlock::BlockQuote(inner));
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        let first = info
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        (!first.is_empty()).then_some(first)
                    }
                    CodeBlockKind::Indented => None,
                };
                *idx += 1;
                let mut code = String::new();
                while *idx < events.len() {
                    match &events[*idx] {
                        Event::End(TagEnd::CodeBlock) => {
                            *idx += 1;
                            break;
                        }
                        Event::Text(t) | Event::Code(t) => {
                            code.push_str(t);
                            *idx += 1;
                        }
                        _ => {
                            *idx += 1;
                        }
                    }
                }
                if code.ends_with('\n') {
                    code.pop();
                }
                out.push(MdBlock::CodeBlock {
                    lang,
                    code,
                    unclosed: false,
                });
            }
            Event::Start(Tag::List(start)) => {
                let ordered = start.is_some();
                let start_num = start.unwrap_or(1);
                *idx += 1;
                let mut items = Vec::new();
                while *idx < events.len() {
                    match &events[*idx] {
                        Event::End(TagEnd::List(_)) => {
                            *idx += 1;
                            break;
                        }
                        Event::Start(Tag::Item) => {
                            *idx += 1;
                            let mut task_checked = None;
                            if let Some(Event::TaskListMarker(checked)) = events.get(*idx) {
                                task_checked = Some(*checked);
                                *idx += 1;
                            }
                            let blocks = parse_list_item_blocks(events, idx, &mut task_checked);
                            items.push(MdListItem {
                                task_checked,
                                blocks,
                            });
                        }
                        _ => {
                            *idx += 1;
                        }
                    }
                }
                if !items.is_empty() {
                    out.push(MdBlock::List {
                        ordered,
                        start: start_num,
                        items,
                    });
                }
            }
            Event::Start(Tag::Table(_)) => {
                *idx += 1;
                let mut headers = Vec::new();
                let mut rows = Vec::new();
                let mut in_head = false;
                while *idx < events.len() {
                    match &events[*idx] {
                        Event::End(TagEnd::Table) => {
                            *idx += 1;
                            break;
                        }
                        Event::Start(Tag::TableHead) => {
                            in_head = true;
                            *idx += 1;
                        }
                        Event::End(TagEnd::TableHead) => {
                            in_head = false;
                            *idx += 1;
                        }
                        Event::Start(Tag::TableRow) => {
                            *idx += 1;
                            let mut row = Vec::new();
                            while *idx < events.len() {
                                match &events[*idx] {
                                    Event::End(TagEnd::TableRow) => {
                                        *idx += 1;
                                        break;
                                    }
                                    Event::Start(Tag::TableCell) => {
                                        *idx += 1;
                                        let cell = parse_inline_until(events, idx, |e| {
                                            matches!(e, Event::End(TagEnd::TableCell))
                                        });
                                        row.push(cell);
                                    }
                                    _ => *idx += 1,
                                }
                            }
                            if !row.is_empty() {
                                if in_head {
                                    headers = row;
                                } else {
                                    rows.push(row);
                                }
                            }
                        }
                        Event::Start(Tag::TableCell) if in_head => {
                            *idx += 1;
                            let cell = parse_inline_until(events, idx, |e| {
                                matches!(e, Event::End(TagEnd::TableCell))
                            });
                            headers.push(cell);
                        }
                        _ => *idx += 1,
                    }
                }
                if !headers.is_empty() || !rows.is_empty() {
                    out.push(MdBlock::Table { headers, rows });
                }
            }
            Event::Rule => {
                out.push(MdBlock::Rule);
                *idx += 1;
            }
            Event::Text(t) => {
                if !t.trim().is_empty() {
                    out.push(MdBlock::Paragraph(vec![MdSpan {
                        text: t.to_string(),
                        ..Default::default()
                    }]));
                }
                *idx += 1;
            }
            _ => {
                *idx += 1;
            }
        }
    }
    out
}

fn parse_list_item_blocks(
    events: &[Event<'_>],
    idx: &mut usize,
    task_checked: &mut Option<bool>,
) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut loose_spans: Vec<MdSpan> = Vec::new();
    let mut style = InlineStyle::default();

    while *idx < events.len() {
        match &events[*idx] {
            Event::End(TagEnd::Item) => {
                *idx += 1;
                break;
            }
            Event::TaskListMarker(checked) => {
                *task_checked = Some(*checked);
                *idx += 1;
            }
            Event::Start(Tag::Paragraph)
            | Event::Start(Tag::BlockQuote(_))
            | Event::Start(Tag::CodeBlock(_))
            | Event::Start(Tag::List(_))
            | Event::Start(Tag::Heading { .. })
            | Event::Start(Tag::Table(_)) => {
                flush_spans(&mut loose_spans, &mut blocks);
                // Parse one block without consuming the Item end tag
                let nested = parse_single_block(events, idx);
                blocks.extend(nested);
            }
            Event::Start(Tag::Strong) => {
                style.bold += 1;
                *idx += 1;
            }
            Event::End(TagEnd::Strong) => {
                style.bold = style.bold.saturating_sub(1);
                *idx += 1;
            }
            Event::Start(Tag::Emphasis) => {
                style.italic += 1;
                *idx += 1;
            }
            Event::End(TagEnd::Emphasis) => {
                style.italic = style.italic.saturating_sub(1);
                *idx += 1;
            }
            Event::Start(Tag::Strikethrough) => {
                style.strike += 1;
                *idx += 1;
            }
            Event::End(TagEnd::Strikethrough) => {
                style.strike = style.strike.saturating_sub(1);
                *idx += 1;
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                style.link += 1;
                style.link_dest = Some(dest_url.to_string());
                *idx += 1;
            }
            Event::End(TagEnd::Link) => {
                style.link = style.link.saturating_sub(1);
                if style.link == 0 {
                    style.link_dest = None;
                }
                *idx += 1;
            }
            Event::Text(t) => {
                push_span(&mut loose_spans, t, &style, false);
                *idx += 1;
            }
            Event::Code(c) => {
                push_span(&mut loose_spans, c, &style, true);
                *idx += 1;
            }
            Event::SoftBreak => {
                push_span(&mut loose_spans, " ", &style, false);
                *idx += 1;
            }
            Event::HardBreak => {
                push_span(&mut loose_spans, "\n", &style, false);
                *idx += 1;
            }
            _ => {
                *idx += 1;
            }
        }
    }
    flush_spans(&mut loose_spans, &mut blocks);
    blocks
}

fn parse_single_block(events: &[Event<'_>], idx: &mut usize) -> Vec<MdBlock> {
    let mut sub = Vec::new();
    match &events[*idx] {
        Event::Start(Tag::Paragraph) => {
            *idx += 1;
            let spans =
                parse_inline_until(events, idx, |e| matches!(e, Event::End(TagEnd::Paragraph)));
            if !spans.is_empty() {
                sub.push(MdBlock::Paragraph(spans));
            }
        }
        Event::Start(Tag::BlockQuote(_)) => {
            *idx += 1;
            let inner = parse_blocks_until(events, idx, Some(BlockEnd::BlockQuote));
            if !inner.is_empty() {
                sub.push(MdBlock::BlockQuote(inner));
            }
        }
        Event::Start(Tag::Heading { level, .. }) => {
            let lvl = *level as u8;
            *idx += 1;
            let spans =
                parse_inline_until(events, idx, |e| matches!(e, Event::End(TagEnd::Heading(_))));
            sub.push(MdBlock::Heading { level: lvl, spans });
        }
        Event::Start(Tag::CodeBlock(_))
        | Event::Start(Tag::List(_))
        | Event::Start(Tag::Table(_)) => {
            let slice_start = *idx;
            let mut depth = 0usize;
            while *idx < events.len() {
                match &events[*idx] {
                    Event::Start(_) => depth += 1,
                    Event::End(_) => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            *idx += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                *idx += 1;
            }
            let mut inner_idx = 0usize;
            sub = parse_blocks_until(&events[slice_start..*idx], &mut inner_idx, None);
        }
        _ => {
            *idx += 1;
        }
    }
    sub
}

fn flush_spans(spans: &mut Vec<MdSpan>, blocks: &mut Vec<MdBlock>) {
    if !spans.is_empty() {
        let taken = std::mem::take(spans);
        if taken.iter().any(|s| !s.text.trim().is_empty()) {
            blocks.push(MdBlock::Paragraph(taken));
        }
    }
}

#[derive(Clone, Default)]
struct InlineStyle {
    bold: usize,
    italic: usize,
    strike: usize,
    link: usize,
    link_dest: Option<String>,
}

fn push_span(out: &mut Vec<MdSpan>, text: &str, style: &InlineStyle, code: bool) {
    if text.is_empty() {
        return;
    }
    let next = MdSpan {
        text: text.to_string(),
        bold: style.bold > 0,
        italic: style.italic > 0,
        strikethrough: style.strike > 0,
        code,
        link: style.link > 0,
        link_dest: (style.link > 0).then(|| style.link_dest.clone()).flatten(),
    };
    if let Some(last) = out.last_mut() {
        if last.bold == next.bold
            && last.italic == next.italic
            && last.strikethrough == next.strikethrough
            && last.code == next.code
            && last.link == next.link
            && last.link_dest == next.link_dest
        {
            last.text.push_str(&next.text);
            return;
        }
    }
    out.push(next);
}

fn parse_inline_until(
    events: &[Event<'_>],
    idx: &mut usize,
    is_end: impl Fn(&Event<'_>) -> bool,
) -> Vec<MdSpan> {
    let mut out = Vec::new();
    let mut style = InlineStyle::default();
    while *idx < events.len() {
        let ev = &events[*idx];
        if is_end(ev) {
            *idx += 1;
            break;
        }
        match ev {
            Event::Start(Tag::Strong) => style.bold += 1,
            Event::End(TagEnd::Strong) => style.bold = style.bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => style.italic += 1,
            Event::End(TagEnd::Emphasis) => style.italic = style.italic.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => style.strike += 1,
            Event::End(TagEnd::Strikethrough) => style.strike = style.strike.saturating_sub(1),
            Event::Start(Tag::Link { dest_url, .. }) => {
                style.link += 1;
                style.link_dest = Some(dest_url.to_string());
            }
            Event::End(TagEnd::Link) => {
                style.link = style.link.saturating_sub(1);
                if style.link == 0 {
                    style.link_dest = None;
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                style.link += 1;
                style.link_dest = Some(dest_url.to_string());
                let prev_len = out.len();
                *idx += 1;
                while *idx < events.len() {
                    match &events[*idx] {
                        Event::End(TagEnd::Image) => {
                            if out.len() == prev_len {
                                let label = dest_url
                                    .rsplit(['/', '\\'])
                                    .next()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("image");
                                push_span(&mut out, label, &style, false);
                            }
                            style.link = style.link.saturating_sub(1);
                            if style.link == 0 {
                                style.link_dest = None;
                            }
                            break;
                        }
                        Event::Text(t) => push_span(&mut out, t, &style, false),
                        Event::Code(c) => push_span(&mut out, c, &style, true),
                        _ => {}
                    }
                    *idx += 1;
                }
            }
            Event::Text(t) => push_span(&mut out, t, &style, false),
            Event::Code(c) => push_span(&mut out, c, &style, true),
            Event::SoftBreak => push_span(&mut out, " ", &style, false),
            Event::HardBreak => push_span(&mut out, "\n", &style, false),
            _ => {}
        }
        *idx += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Lightweight Multi-Language Syntax Tokenizer (zero extra crate dependencies)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyntaxKind {
    Default,
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Function,
    Punct,
    Attr,
}

pub fn syntax_color(kind: SyntaxKind, theme: StudioTheme) -> gpui::Rgba {
    match kind {
        SyntaxKind::Default => theme.prose_ink,
        SyntaxKind::Keyword => theme.syntax_keyword,
        SyntaxKind::String => theme.syntax_string,
        SyntaxKind::Comment => theme.syntax_comment,
        SyntaxKind::Number => theme.syntax_number,
        SyntaxKind::Type => theme.syntax_type,
        SyntaxKind::Function => theme.syntax_fn,
        SyntaxKind::Punct => theme.syntax_punctuation,
        SyntaxKind::Attr => theme.syn_attr,
    }
}

fn is_keyword(lang: &str, word: &str) -> bool {
    match lang {
        "rs" | "rust" => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "for"
                | "in"
                | "while"
                | "loop"
                | "if"
                | "else"
                | "match"
                | "return"
                | "use"
                | "mod"
                | "crate"
                | "super"
                | "self"
                | "Self"
                | "where"
                | "async"
                | "await"
                | "move"
                | "const"
                | "static"
                | "type"
                | "ref"
                | "unsafe"
                | "extern"
                | "as"
                | "true"
                | "false"
        ),
        "ts" | "tsx" | "js" | "jsx" | "typescript" | "javascript" => matches!(
            word,
            "const"
                | "let"
                | "var"
                | "function"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "import"
                | "export"
                | "from"
                | "default"
                | "class"
                | "extends"
                | "interface"
                | "type"
                | "enum"
                | "new"
                | "async"
                | "await"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "true"
                | "false"
                | "null"
                | "undefined"
                | "as"
                | "typeof"
                | "of"
                | "in"
        ),
        "py" | "python" => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "async"
                | "await"
                | "pass"
                | "break"
                | "continue"
                | "lambda"
                | "and"
                | "or"
                | "not"
                | "None"
                | "True"
                | "False"
                | "self"
                | "yield"
        ),
        "go" => matches!(
            word,
            "func"
                | "package"
                | "import"
                | "var"
                | "const"
                | "type"
                | "struct"
                | "interface"
                | "map"
                | "chan"
                | "go"
                | "defer"
                | "return"
                | "if"
                | "else"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "select"
                | "true"
                | "false"
                | "nil"
        ),
        "sql" => matches!(
            word.to_ascii_lowercase().as_str(),
            "select"
                | "from"
                | "where"
                | "insert"
                | "into"
                | "values"
                | "update"
                | "set"
                | "delete"
                | "create"
                | "table"
                | "index"
                | "join"
                | "left"
                | "right"
                | "inner"
                | "on"
                | "group"
                | "order"
                | "by"
                | "limit"
                | "as"
                | "and"
                | "or"
                | "not"
                | "null"
                | "true"
                | "false"
        ),
        "json" => matches!(word, "true" | "false" | "null"),
        "sh" | "bash" | "zsh" | "shell" | "ps1" | "powershell" => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "function"
                | "return"
                | "export"
                | "local"
                | "true"
                | "false"
                | "exit"
                | "echo"
                | "cd"
                | "cargo"
                | "git"
                | "npm"
                | "node"
        ),
        _ => matches!(
            word,
            "fn" | "def"
                | "func"
                | "function"
                | "let"
                | "const"
                | "var"
                | "pub"
                | "struct"
                | "class"
                | "enum"
                | "impl"
                | "if"
                | "else"
                | "for"
                | "while"
                | "return"
                | "import"
                | "export"
                | "use"
                | "true"
                | "false"
                | "null"
                | "None"
        ),
    }
}

fn uses_hash_comments(lang: &str) -> bool {
    matches!(
        lang,
        "py" | "python"
            | "sh"
            | "bash"
            | "zsh"
            | "shell"
            | "ps1"
            | "powershell"
            | "toml"
            | "yaml"
            | "yml"
    )
}

/// Tokenize a single code line into `(byte_range, SyntaxKind)` spans for GPUI `StyledText`.
pub fn tokenize_code_line(lang: Option<&str>, line: &str) -> Vec<(Range<usize>, SyntaxKind)> {
    let norm_lang = lang.unwrap_or("").trim().to_ascii_lowercase();
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];

        // Whitespace
        if b.is_ascii_whitespace() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            tokens.push((start..i, SyntaxKind::Default));
            continue;
        }

        // Line comments (`//`, `--` for SQL, `#` for scripting/config)
        if (b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/')
            || (b == b'#' && uses_hash_comments(&norm_lang))
            || (b == b'-' && norm_lang == "sql" && i + 1 < bytes.len() && bytes[i + 1] == b'-')
        {
            tokens.push((i..bytes.len(), SyntaxKind::Comment));
            break;
        }

        // Rust attributes `#[...]`
        if b == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let start = i;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            tokens.push((start..i, SyntaxKind::Attr));
            continue;
        }

        // Strings (`"..."`, `'...'`, `` `...` ``)
        if b == b'"' || b == b'\'' || b == b'`' {
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            // In JSON, `"key":` is colored as Attr
            let mut kind = SyntaxKind::String;
            if norm_lang == "json" {
                let rest = line[i..].trim_start();
                if rest.starts_with(':') {
                    kind = SyntaxKind::Attr;
                }
            }
            tokens.push((start..i, kind));
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            tokens.push((start..i, SyntaxKind::Number));
            continue;
        }

        // Identifiers / keywords / types / function calls
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let next_non_ws = line[i..].trim_start().as_bytes().first().copied();
            let kind = if is_keyword(&norm_lang, word) {
                SyntaxKind::Keyword
            } else if matches!(next_non_ws, Some(b'(')) {
                SyntaxKind::Function
            } else if word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && word.chars().any(|c| c.is_ascii_lowercase())
            {
                SyntaxKind::Type
            } else {
                SyntaxKind::Default
            };
            tokens.push((start..i, kind));
            continue;
        }

        // Punctuation / operators (UTF-8 safe advance)
        let start = i;
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
        let kind = if matches!(
            b,
            b'(' | b')'
                | b'{'
                | b'}'
                | b'['
                | b']'
                | b';'
                | b','
                | b':'
                | b'.'
                | b'='
                | b'+'
                | b'-'
                | b'*'
                | b'/'
                | b'<'
                | b'>'
                | b'&'
                | b'|'
                | b'!'
        ) {
            SyntaxKind::Punct
        } else {
            SyntaxKind::Default
        };
        tokens.push((start..i, kind));
    }

    tokens
}

/// Compute syntax-highlighted `TextRun`s for code with `CommitMono` (memoizable across frames).
pub fn compute_highlighted_code_runs(
    code: &str,
    lang: Option<&str>,
    theme: StudioTheme,
) -> Vec<TextRun> {
    let mut runs = Vec::new();
    let lines: Vec<&str> = code.split('\n').collect();
    let last_idx = lines.len().saturating_sub(1);

    for (line_idx, line) in lines.iter().enumerate() {
        for (range, kind) in tokenize_code_line(lang, line) {
            let len = range.end - range.start;
            if len == 0 {
                continue;
            }
            let font = Font {
                family: FONT_MONO.into(),
                weight: if kind == SyntaxKind::Keyword {
                    FontWeight::BOLD
                } else if theme.variant.is_light() {
                    FontWeight(450.0)
                } else {
                    FontWeight::NORMAL
                },
                style: if kind == SyntaxKind::Comment {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            };
            runs.push(TextRun {
                len,
                font,
                color: syntax_color(kind, theme).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        if line_idx < last_idx {
            runs.push(TextRun {
                len: 1,
                font: Font {
                    family: FONT_MONO.into(),
                    ..Default::default()
                },
                color: theme.prose_ink.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
    }

    runs
}

/// Build a GPUI `StyledText` for highlighted code with `CommitMono`.
#[allow(dead_code)]
pub fn render_highlighted_code(code: &str, lang: Option<&str>, theme: StudioTheme) -> StyledText {
    StyledText::new(code.to_string()).with_runs(compute_highlighted_code_runs(code, lang, theme))
}

/// Rounded matte inline-code pill metadata painted behind `SelectableText` glyphs
/// so borders and corner radii remain crisp without breaking continuous selection
/// or `tail_fade` byte-offset alignment.
#[derive(Clone, Debug, PartialEq)]
pub struct CodePillStyle {
    pub range: Range<usize>,
    pub bg: Hsla,
    pub border: Hsla,
}

#[inline]
fn inline_code_pill_colors(theme: StudioTheme) -> (Hsla, Hsla) {
    let mut bg: Hsla = theme.code_inline_bg.into();
    bg.a = if theme.variant.is_light() { 0.85 } else { 0.72 };
    let border = Hsla::transparent_black();
    (bg, border)
}

#[inline]
fn prose_bold_color(theme: StudioTheme, base_color: gpui::Rgba) -> gpui::Rgba {
    if base_color == theme.prose_ink || base_color == theme.ink_primary {
        theme.prose_strong
    } else {
        base_color
    }
}

#[inline]
fn prose_italic_color(theme: StudioTheme, base_color: gpui::Rgba) -> gpui::Rgba {
    if base_color == theme.prose_ink || base_color == theme.ink_primary {
        theme.prose_muted
    } else {
        base_color
    }
}

/// Build `(full_text, runs, code_pills)` for rich inline spans using rounded matte pill
/// quads instead of sharp `TextRun.background_color` boxes.
/// Inline-code padding uses non-breaking spaces (`\u{00A0}`) so GPUI never wraps between
/// the leading pad space and the code token.
pub fn build_inline_spans_runs_with_pills(
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
) -> (String, Vec<TextRun>, Vec<CodePillStyle>) {
    let mut full = String::new();
    let mut runs = Vec::new();
    let mut pills = Vec::new();
    let (pill_bg, pill_border) = inline_code_pill_colors(theme);

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let text = if span.code {
            format!("\u{00A0}{}\u{00A0}", span.text)
        } else {
            span.text.clone()
        };
        let start = full.len();
        let len = text.len();
        full.push_str(&text);

        if span.code {
            pills.push(CodePillStyle {
                range: start..start + len,
                bg: pill_bg,
                border: pill_border,
            });
        }

        let font = if span.code {
            Font {
                family: FONT_MONO.into(),
                weight: if theme.variant.is_light() {
                    FontWeight(450.0)
                } else {
                    FontWeight::NORMAL
                },
                style: FontStyle::Normal,
                ..Default::default()
            }
        } else {
            Font {
                family: FONT_UI.into(),
                weight: if span.bold {
                    FontWeight::SEMIBOLD
                } else {
                    base_weight
                },
                style: if span.italic {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            }
        };

        let is_safe_link = span.link
            && span
                .link_dest
                .as_deref()
                .is_some_and(crate::ui::context_menu::is_safe_http_url);
        let color = if span.code {
            theme.code_inline_ink
        } else if is_safe_link {
            theme.info
        } else if span.bold {
            prose_bold_color(theme, base_color)
        } else if span.italic {
            prose_italic_color(theme, base_color)
        } else {
            base_color
        };

        runs.push(TextRun {
            len,
            font,
            color: color.into(),
            background_color: None,
            underline: is_safe_link.then_some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.info.alpha(0.65).into()),
                wavy: false,
            }),
            strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(theme.prose_muted.into()),
            }),
        });
    }

    (full, runs, pills)
}

/// Build `(full_text, runs)` for rich inline spans (bold, italic, strike, inline `CommitMono` pill, links).
/// Inline-code padding uses non-breaking spaces (`\u{00A0}`) so GPUI never wraps between the leading
/// pad space and the code token.
pub fn build_inline_spans_runs(
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
) -> (String, Vec<TextRun>) {
    let mut full = String::new();
    let mut runs = Vec::new();

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let text = if span.code {
            format!("\u{00A0}{}\u{00A0}", span.text)
        } else {
            span.text.clone()
        };
        let len = text.len();
        full.push_str(&text);

        let font = if span.code {
            Font {
                family: FONT_MONO.into(),
                weight: if theme.variant.is_light() {
                    FontWeight(450.0)
                } else {
                    FontWeight::NORMAL
                },
                style: FontStyle::Normal,
                ..Default::default()
            }
        } else {
            Font {
                family: FONT_UI.into(),
                weight: if span.bold {
                    FontWeight::SEMIBOLD
                } else {
                    base_weight
                },
                style: if span.italic {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            }
        };

        let is_safe_link = span.link
            && span
                .link_dest
                .as_deref()
                .is_some_and(crate::ui::context_menu::is_safe_http_url);
        let color = if span.code {
            theme.code_inline_ink
        } else if is_safe_link {
            theme.info
        } else if span.bold {
            prose_bold_color(theme, base_color)
        } else if span.italic {
            prose_italic_color(theme, base_color)
        } else {
            base_color
        };

        runs.push(TextRun {
            len,
            font,
            color: color.into(),
            background_color: span.code.then_some(theme.code_inline_bg.into()),
            underline: is_safe_link.then_some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.info.alpha(0.65).into()),
                wavy: false,
            }),
            strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(theme.prose_muted.into()),
            }),
        });
    }

    (full, runs)
}

/// Build a GPUI `StyledText` for rich inline spans (bold, italic, strike, inline `CommitMono` pill, links).
#[allow(dead_code)]
pub fn render_inline_spans(
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
) -> StyledText {
    let (full, runs) = build_inline_spans_runs(spans, theme, base_weight, base_color);
    StyledText::new(full).with_runs(runs)
}

pub type CopyCodeCallback =
    Arc<dyn Fn(String, String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type RunCodeCallback = Arc<dyn Fn(String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type ToggleWrapCallback = Arc<dyn Fn(String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type ResolveFileChipCallback = Arc<dyn Fn(&str) -> Option<String> + 'static>;

pub type OpenFileChipCallback = Arc<dyn Fn(String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type CodeBlockContextMenuCallback = Arc<
    dyn Fn(Option<String>, String, gpui::Point<gpui::Pixels>, &mut gpui::Window, &mut gpui::App)
        + 'static,
>;

/// Maximum Euclidean pointer travel (in pixels) treated as a stationary click rather than a drag.
pub const SELECTION_DRAG_THRESHOLD_PX: f32 = 3.0;

/// Compute Euclidean pixel distance between two window-space points.
pub fn point_distance_px(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let dx = f32::from(a.x) - f32::from(b.x);
    let dy = f32::from(a.y) - f32::from(b.y);
    (dx * dx + dy * dy).sqrt()
}

/// Clamp `byte_offset` down to a valid UTF-8 character boundary within `s`.
pub fn clamp_to_char_boundary(s: &str, byte_offset: usize) -> usize {
    let mut idx = byte_offset.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Split `runs` at `selected_range.start` and `selected_range.end`, applying
/// `background_color = Some(selection_bg)` strictly to the selected slice while
/// preserving every run's font, weight, style, color, underline, strikethrough,
/// and exact total byte length.
pub fn apply_selection_highlight(
    runs: &[TextRun],
    text_len: usize,
    selected_range: Option<Range<usize>>,
    selection_bg: Hsla,
) -> Vec<TextRun> {
    let Some(range) = selected_range else {
        return runs.to_vec();
    };
    let sel_start = range.start.min(text_len);
    let sel_end = range.end.min(text_len);
    if sel_start >= sel_end || text_len == 0 || runs.is_empty() {
        return runs.to_vec();
    }

    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut cursor = 0usize;

    for run in runs {
        if run.len == 0 {
            continue;
        }
        let run_start = cursor;
        let run_end = cursor + run.len;
        cursor = run_end;

        let overlap_start = run_start.max(sel_start);
        let overlap_end = run_end.min(sel_end);

        if overlap_start >= overlap_end {
            out.push(run.clone());
            continue;
        }

        if run_start < overlap_start {
            let mut before = run.clone();
            before.len = overlap_start - run_start;
            out.push(before);
        }

        let mut mid = run.clone();
        mid.len = overlap_end - overlap_start;
        mid.background_color = Some(selection_bg);
        out.push(mid);

        if overlap_end < run_end {
            let mut after = run.clone();
            after.len = run_end - overlap_end;
            out.push(after);
        }
    }

    out
}

/// Per-block tail alpha fade context threaded strictly during active streaming.
/// Tracks a sequential rendered-byte cursor across segments within a single block so
/// multi-paragraph / multi-row streaming blocks map smoothly without shifting settled text.
#[derive(Clone)]
pub struct TailFadeContext<'a> {
    pub spans: &'a [(Range<usize>, f32)],
    byte_cursor: Rc<Cell<usize>>,
}

impl<'a> TailFadeContext<'a> {
    pub fn new(spans: &'a [(Range<usize>, f32)]) -> Self {
        Self {
            spans,
            byte_cursor: Rc::new(Cell::new(0)),
        }
    }

    /// Reserve a segment inside this block's rendered byte space and return its local fades.
    pub fn next_segment_spans(&self, text_len: usize) -> Vec<(Range<usize>, f32)> {
        let base = self.byte_cursor.get();
        self.byte_cursor.set(base + text_len);
        let seg_end = base + text_len;
        let mut local = Vec::new();
        for (range, alpha) in self.spans {
            let s = range.start.max(base);
            let e = range.end.min(seg_end);
            if s < e && *alpha < 0.999 {
                local.push(((s - base)..(e - base), *alpha));
            }
        }
        local
    }
}

/// Clamp every `(range, alpha)` span strictly onto valid UTF-8 character boundaries of `text`.
/// Prevents `gpui::StyledText::with_runs` from panicking with `"invalid text run"` when
/// streaming Markdown markers collapse or insert multi-byte `\u{00A0}` / punctuation bytes.
pub fn clamp_fade_spans_utf8(
    text: &str,
    fade_spans: &[(Range<usize>, f32)],
) -> Vec<(Range<usize>, f32)> {
    let mut out = Vec::with_capacity(fade_spans.len());
    for (range, alpha) in fade_spans {
        let s = clamp_to_char_boundary(text, range.start);
        let e = clamp_to_char_boundary(text, range.end);
        if s < e && alpha.is_finite() {
            out.push((s..e, alpha.clamp(0.0, 1.0)));
        }
    }
    out
}

/// Split `runs` at active fade boundaries and multiply foreground (and pill background) alpha
/// smoothly while preserving exact font, weight, color RGB, underline, strikethrough, and byte length.
pub fn apply_tail_alpha_fade(
    runs: &[TextRun],
    text_len: usize,
    fade_spans: &[(Range<usize>, f32)],
) -> Vec<TextRun> {
    if fade_spans.is_empty() || text_len == 0 || runs.is_empty() {
        return runs.to_vec();
    }
    let mut out = Vec::with_capacity(runs.len() + fade_spans.len());
    let mut cursor = 0usize;

    for run in runs {
        if run.len == 0 {
            continue;
        }
        let run_start = cursor;
        let run_end = (cursor + run.len).min(text_len);
        cursor += run.len;

        // Collect all split boundaries strictly inside `(run_start, run_end)`.
        let mut cuts = Vec::new();
        for (range, _) in fade_spans {
            if range.start > run_start && range.start < run_end {
                cuts.push(range.start);
            }
            if range.end > run_start && range.end < run_end {
                cuts.push(range.end);
            }
        }
        if cuts.is_empty() {
            let alpha = fade_spans
                .iter()
                .rev()
                .find(|(r, _)| r.start <= run_start && r.end >= run_end)
                .map_or(1.0, |(_, a)| a.clamp(0.0, 1.0));
            let mut piece = run.clone();
            if alpha < 0.999 {
                piece.color.a *= alpha;
                if let Some(bg) = piece.background_color.as_mut() {
                    bg.a *= alpha;
                }
            }
            out.push(piece);
            continue;
        }

        cuts.sort_unstable();
        cuts.dedup();
        let mut sub_start = run_start;
        for cut in cuts.into_iter().chain(std::iter::once(run_end)) {
            if cut <= sub_start {
                continue;
            }
            let alpha = fade_spans
                .iter()
                .rev()
                .find(|(r, _)| r.start <= sub_start && r.end > sub_start)
                .map_or(1.0, |(_, a)| a.clamp(0.0, 1.0));
            let mut piece = run.clone();
            piece.len = cut - sub_start;
            if alpha < 0.999 {
                piece.color.a *= alpha;
                if let Some(bg) = piece.background_color.as_mut() {
                    bg.a *= alpha;
                }
            }
            out.push(piece);
            sub_start = cut;
        }
    }

    out
}

/// UTF-8-safe wrapper around [`apply_tail_alpha_fade`] that guarantees every split boundary
/// lies strictly on a valid UTF-8 character boundary of `text`.
#[cfg(test)]
pub fn apply_tail_alpha_fade_utf8(
    text: &str,
    runs: &[TextRun],
    fade_spans: &[(Range<usize>, f32)],
) -> Vec<TextRun> {
    if fade_spans.is_empty() || text.is_empty() || runs.is_empty() {
        return runs.to_vec();
    }
    let safe_spans = clamp_fade_spans_utf8(text, fade_spans);
    if safe_spans.is_empty() {
        return runs.to_vec();
    }
    apply_tail_alpha_fade(runs, text.len(), &safe_spans)
}

/// Sum plain-text byte length across parsed `MdBlock`s matching the rendered text layout.
pub fn estimate_rendered_block_byte_len(blocks: &[MdBlock]) -> usize {
    fn sum_spans(spans: &[MdSpan]) -> usize {
        spans
            .iter()
            .filter(|s| !s.text.is_empty())
            .map(|s| {
                if s.code {
                    // Matches `\u{00A0}{text}\u{00A0}` (2 bytes each).
                    s.text.len() + 4
                } else {
                    s.text.len()
                }
            })
            .sum()
    }
    let mut total = 0usize;
    for b in blocks {
        match b {
            MdBlock::Heading { spans, .. } | MdBlock::Paragraph(spans) => {
                total += sum_spans(spans);
            }
            MdBlock::BlockQuote(inner) => {
                total += estimate_rendered_block_byte_len(inner);
            }
            MdBlock::CodeBlock { code, .. } => {
                total += code.len();
            }
            MdBlock::List { items, .. } => {
                for item in items {
                    total += estimate_rendered_block_byte_len(&item.blocks);
                }
            }
            MdBlock::Table { headers, rows } => {
                for h in headers {
                    total += sum_spans(h);
                }
                for row in rows {
                    for cell in row {
                        total += sum_spans(cell);
                    }
                }
            }
            MdBlock::Rule => {}
        }
    }
    total
}

/// Geometry and layout handle for one rendered selectable text segment.
#[derive(Clone)]
pub struct SelectableBlockGeometry {
    pub item_ix: usize,
    pub base_offset: usize,
    pub text: SharedString,
    pub bounds: Bounds<Pixels>,
    pub layout: gpui::TextLayout,
}

/// Shared per-frame registry of visible selectable text layouts captured during `prepaint`.
#[derive(Clone, Default)]
pub struct SelectableBlockRegistry {
    inner: Rc<RefCell<Vec<SelectableBlockGeometry>>>,
}

impl SelectableBlockRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        self.inner.borrow_mut().clear();
    }

    pub fn upsert(&self, geo: SelectableBlockGeometry) {
        let mut list = self.inner.borrow_mut();
        if let Some(existing) = list
            .iter_mut()
            .find(|g| g.item_ix == geo.item_ix && g.base_offset == geo.base_offset)
        {
            *existing = geo;
        } else {
            list.push(geo);
        }
    }

    pub fn borrow(&self) -> std::cell::Ref<'_, Vec<SelectableBlockGeometry>> {
        self.inner.borrow()
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> Vec<SelectableBlockGeometry> {
        self.inner.borrow().clone()
    }
}

/// Per-item selection context threaded through Markdown and transcript text rendering.
#[derive(Clone)]
pub struct SelectionContext {
    pub item_ix: usize,
    pub selected_range: Option<Range<usize>>,
    pub selection_bg: Hsla,
    pub registry: SelectableBlockRegistry,
    pub is_dragging: Rc<Cell<bool>>,
    byte_cursor: Rc<Cell<usize>>,
}

impl SelectionContext {
    pub fn new(
        item_ix: usize,
        selected_range: Option<Range<usize>>,
        selection_bg: Hsla,
        registry: SelectableBlockRegistry,
        is_dragging: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            item_ix,
            selected_range,
            selection_bg,
            registry,
            is_dragging,
            byte_cursor: Rc::new(Cell::new(0)),
        }
    }

    /// Reserve a contiguous slice inside this item's virtual byte space.
    /// Adjacent segments are separated by 1 byte (`\n`).
    pub fn next_base_offset(&self, text_len: usize) -> usize {
        let base = self.byte_cursor.get();
        self.byte_cursor.set(base + text_len + 1);
        base
    }

    /// Intersect this item's active selection range with a segment's `[base, base + len)` range.
    pub fn local_range(&self, base_offset: usize, text_len: usize) -> Option<Range<usize>> {
        let sel = self.selected_range.as_ref()?;
        let seg_end = base_offset + text_len;
        let start = sel.start.max(base_offset);
        let end = sel.end.min(seg_end);
        (start < end).then(|| (start - base_offset)..(end - base_offset))
    }
}

type PendingChipClick = Rc<Cell<Option<(usize, Point<Pixels>)>>>;

#[derive(Default)]
struct SelectableClickState {
    mouse_down: PendingChipClick,
}

/// Lightweight selectable wrapper around `StyledText` that:
/// - Sets `CursorStyle::IBeam` over readable text (and `CursorStyle::PointingHand` over clickable file chips)
/// - Captures `TextLayout` + window `Bounds<Pixels>` during `prepaint` for native hit-testing
/// - Distinguishes stationary clicks (`<= 3px`) from drag selections (`> 3px`) on clickable file chips
pub struct SelectableText {
    element_id: ElementId,
    raw_text: SharedString,
    text: StyledText,
    selection_meta: Option<(usize, usize, SelectableBlockRegistry)>,
    is_dragging: Option<Rc<Cell<bool>>>,
    code_pills: Vec<CodePillStyle>,
    clickable_ranges: Vec<Range<usize>>,
    clickable_paths: Arc<Vec<String>>,
    on_open_file: Option<OpenFileChipCallback>,
}

impl SelectableText {
    /// Build a selectable text element from pre-computed `StyledText` runs and optional selection context.
    pub fn styled(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        runs: Vec<TextRun>,
        selection: Option<&SelectionContext>,
    ) -> Self {
        Self::styled_faded_with_pills(id, text, runs, Vec::new(), selection, None, None)
    }

    /// Build a selectable text element applying optional per-run streaming tail alpha fades
    /// before overlaying selection highlights (zero extra allocation when `tail_fade` is `None`).
    pub fn styled_faded(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        runs: Vec<TextRun>,
        selection: Option<&SelectionContext>,
        tail_fade: Option<&TailFadeContext<'_>>,
        fallback_color: gpui::Rgba,
    ) -> Self {
        Self::styled_faded_with_pills(
            id,
            text,
            runs,
            Vec::new(),
            selection,
            tail_fade,
            Some(fallback_color),
        )
    }

    /// Build a selectable text element with rounded matte inline-code pill quads,
    /// UTF-8-safe streaming tail alpha fades, and selection highlight overlay.
    #[allow(clippy::too_many_arguments)]
    pub fn styled_faded_with_pills(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        runs: Vec<TextRun>,
        mut code_pills: Vec<CodePillStyle>,
        selection: Option<&SelectionContext>,
        tail_fade: Option<&TailFadeContext<'_>>,
        fallback_color: Option<gpui::Rgba>,
    ) -> Self {
        let raw_text: SharedString = text.into();
        let faded_runs = if let Some(ctx) = tail_fade {
            let local = clamp_fade_spans_utf8(&raw_text, &ctx.next_segment_spans(raw_text.len()));
            if local.is_empty() {
                runs
            } else {
                for pill in &mut code_pills {
                    if let Some((_, alpha)) = local
                        .iter()
                        .rev()
                        .find(|(r, _)| r.start <= pill.range.start && r.end > pill.range.start)
                    {
                        let a = alpha.clamp(0.0, 1.0);
                        if a < 0.999 {
                            pill.bg.a *= a;
                            pill.border.a *= a;
                        }
                    }
                }
                apply_tail_alpha_fade(&runs, raw_text.len(), &local)
            }
        } else {
            runs
        };
        let (final_runs, selection_meta, is_dragging) = if let Some(ctx) = selection {
            let base = ctx.next_base_offset(raw_text.len());
            let local = ctx.local_range(base, raw_text.len()).and_then(|r| {
                let s = clamp_to_char_boundary(&raw_text, r.start);
                let e = clamp_to_char_boundary(&raw_text, r.end);
                (s < e).then_some(s..e)
            });
            let highlighted =
                apply_selection_highlight(&faded_runs, raw_text.len(), local, ctx.selection_bg);
            (
                highlighted,
                Some((ctx.item_ix, base, ctx.registry.clone())),
                Some(ctx.is_dragging.clone()),
            )
        } else {
            (faded_runs, None, None)
        };
        // Defensive guarantee against `gpui::StyledText::with_runs` panicking if any
        // external run producer ever mismatches `raw_text.len()`.
        let safe_runs = {
            let mut valid = true;
            let mut rem = raw_text.as_ref();
            for run in &final_runs {
                if let Some(next) = rem.get(run.len..) {
                    rem = next;
                } else {
                    valid = false;
                    break;
                }
            }
            if valid && rem.is_empty() {
                final_runs
            } else if raw_text.is_empty() {
                Vec::new()
            } else {
                let fallback = final_runs.first().cloned().unwrap_or_else(|| TextRun {
                    len: raw_text.len(),
                    font: Font {
                        family: FONT_UI.into(),
                        ..Default::default()
                    },
                    color: fallback_color.unwrap_or_default().into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                vec![TextRun {
                    len: raw_text.len(),
                    ..fallback
                }]
            }
        };
        Self {
            element_id: id.into(),
            text: StyledText::new(raw_text.clone()).with_runs(safe_runs),
            raw_text,
            selection_meta,
            is_dragging,
            code_pills,
            clickable_ranges: Vec::new(),
            clickable_paths: Arc::new(Vec::new()),
            on_open_file: None,
        }
    }

    /// Build a selectable plain-text element inheriting parent `text_size` / `line_height`.
    pub fn plain(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        font_family: &'static str,
        weight: FontWeight,
        color: gpui::Rgba,
        selection: Option<&SelectionContext>,
    ) -> Self {
        let raw_text: SharedString = text.into();
        let runs = if raw_text.is_empty() {
            Vec::new()
        } else {
            vec![TextRun {
                len: raw_text.len(),
                font: Font {
                    family: font_family.into(),
                    weight,
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                color: color.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }]
        };
        Self::styled(id, raw_text, runs, selection)
    }

    /// Attach clickable file-chip ranges that preserve `PointingHand` hover cursor and only
    /// fire on stationary single clicks (`<= 3px` travel).
    pub fn with_clickable_ranges(
        mut self,
        ranges: Vec<Range<usize>>,
        paths: Arc<Vec<String>>,
        opener: OpenFileChipCallback,
    ) -> Self {
        self.clickable_ranges = ranges;
        self.clickable_paths = paths;
        self.on_open_file = Some(opener);
        self
    }
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.element_id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.text.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.text
            .prepaint(None, inspector_id, bounds, state, window, cx);
        if let Some((item_ix, base_offset, ref registry)) = self.selection_meta {
            registry.upsert(SelectableBlockGeometry {
                item_ix,
                base_offset,
                text: self.raw_text.clone(),
                bounds,
                layout: self.text.layout().clone(),
            });
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let text_layout = self.text.layout().clone();
        let dragging_now = self.is_dragging.as_ref().is_some_and(|d| d.get());
        let hovering_chip = !dragging_now
            && !self.clickable_ranges.is_empty()
            && text_layout
                .index_for_position(window.mouse_position())
                .is_ok_and(|ix| self.clickable_ranges.iter().any(|r| r.contains(&ix)));
        window.set_cursor_style(
            if hovering_chip {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            },
            hitbox,
        );

        if !self.clickable_ranges.is_empty() {
            if let (Some(opener), Some(gid)) = (self.on_open_file.take(), global_id) {
                let clickable_ranges = std::mem::take(&mut self.clickable_ranges);
                let paths = Arc::clone(&self.clickable_paths);
                window.with_element_state::<SelectableClickState, _>(gid, |state, window| {
                    let state = state.unwrap_or_default();
                    let mouse_down = state.mouse_down.clone();

                    let down_hitbox = hitbox.clone();
                    let down_layout = text_layout.clone();
                    let down_ranges = clickable_ranges.clone();
                    let down_slot = mouse_down.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && down_hitbox.is_hovered(window)
                        {
                            let hit_chip = if event.click_count == 1 {
                                down_layout
                                    .index_for_position(event.position)
                                    .ok()
                                    .filter(|idx| down_ranges.iter().any(|r| r.contains(idx)))
                            } else {
                                None
                            };
                            if let Some(idx) = hit_chip {
                                down_slot.set(Some((idx, event.position)));
                            } else {
                                down_slot.set(None);
                            }
                        }
                    });

                    let up_hitbox = hitbox.clone();
                    let up_layout = text_layout.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            if let Some((down_idx, down_pos)) = mouse_down.take() {
                                if up_hitbox.is_hovered(window)
                                    && point_distance_px(down_pos, event.position)
                                        <= SELECTION_DRAG_THRESHOLD_PX
                                {
                                    if let Ok(up_idx) = up_layout.index_for_position(event.position)
                                    {
                                        for (range_ix, range) in clickable_ranges.iter().enumerate()
                                        {
                                            if range.contains(&down_idx) && range.contains(&up_idx)
                                            {
                                                if let Some(path) = paths.get(range_ix) {
                                                    if crate::ui::context_menu::is_safe_http_url(
                                                        path,
                                                    ) {
                                                        crate::ui::context_menu::open_url_externally(
                                                            path,
                                                        );
                                                    } else {
                                                        opener(path.clone(), window, cx);
                                                    }
                                                }
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    });

                    ((), state)
                });
            }
        }

        if !self.code_pills.is_empty() {
            let lh = text_layout.line_height();
            let inset_y = px(2.0);
            let pill_h = (lh - inset_y * 2.0).max(px(12.0));
            let radii = Corners::all(px(RADIUS_2));
            let border_w = Edges::all(px(1.0));
            for pill in &self.code_pills {
                let start = clamp_to_char_boundary(&self.raw_text, pill.range.start);
                let end = clamp_to_char_boundary(&self.raw_text, pill.range.end);
                if start >= end {
                    continue;
                }
                let (Some(p_start), Some(p_end)) = (
                    text_layout.position_for_index(start),
                    text_layout.position_for_index(end),
                ) else {
                    continue;
                };
                let pill_border_w = if pill.border.a > 0.001 {
                    border_w
                } else {
                    Edges::all(px(0.0))
                };
                if (f32::from(p_end.y) - f32::from(p_start.y)).abs() <= 1.0 {
                    let w = (p_end.x - p_start.x).max(px(0.0));
                    if w > px(0.5) {
                        window.paint_quad(quad(
                            Bounds::new(point(p_start.x, p_start.y + inset_y), size(w, pill_h)),
                            radii,
                            pill.bg,
                            pill_border_w,
                            pill.border,
                            BorderStyle::Solid,
                        ));
                    }
                } else {
                    // Wrapped multi-line inline code span: paint clean horizontal pill slices per line.
                    let mut y = p_start.y;
                    let step_y = lh.max(px(12.0));
                    let max_y = p_end.y + px(0.5);
                    let mut first_line = true;
                    while y <= max_y {
                        let is_last_line = (f32::from(p_end.y) - f32::from(y)).abs() <= 1.0;
                        let seg_left = if first_line { p_start.x } else { bounds.left() };
                        let seg_right = if is_last_line {
                            p_end.x
                        } else {
                            bounds.right()
                        };
                        let w = (seg_right - seg_left).max(px(0.0));
                        if w > px(0.5) {
                            window.paint_quad(quad(
                                Bounds::new(point(seg_left, y + inset_y), size(w, pill_h)),
                                radii,
                                pill.bg,
                                pill_border_w,
                                pill.border,
                                BorderStyle::Solid,
                            ));
                        }
                        if is_last_line {
                            break;
                        }
                        first_line = false;
                        y += step_y;
                    }
                }
            }
        }

        self.text
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
    }
}

/// Extract plain displayed text segments for parsed Markdown blocks, matching the exact
/// segment order and `\n` separators used by `SelectableText` inside `render_block_slice`.
pub fn extract_markdown_blocks_plain_text(blocks: &[MdBlock]) -> String {
    let mut parts = Vec::new();
    collect_markdown_block_segments(blocks, &mut parts);
    parts.join("\n")
}

fn collect_spans_plain_text(spans: &[MdSpan]) -> String {
    let mut out = String::new();
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        out.push_str(&span.text);
    }
    out
}

fn collect_markdown_block_segments(blocks: &[MdBlock], out: &mut Vec<String>) {
    for block in blocks {
        match block {
            MdBlock::Heading { spans, .. } | MdBlock::Paragraph(spans) => {
                out.push(collect_spans_plain_text(spans));
            }
            MdBlock::BlockQuote(inner) => collect_markdown_block_segments(inner, out),
            MdBlock::CodeBlock { code, .. } => {
                out.push(code.clone());
            }
            MdBlock::List { items, .. } => {
                for item in items {
                    collect_markdown_block_segments(&item.blocks, out);
                }
            }
            MdBlock::Table { headers, rows } => {
                for cell in headers {
                    out.push(collect_spans_plain_text(cell));
                }
                for row in rows {
                    for cell in row {
                        out.push(collect_spans_plain_text(cell));
                    }
                }
            }
            MdBlock::Rule => {}
        }
    }
}

/// Minimum and maximum content-aware column floor widths for Markdown tables.
pub const TABLE_MIN_COL_PX: f32 = 96.0;
pub const TABLE_PROSE_MIN_COL_PX: f32 = 140.0;
pub const TABLE_MAX_MIN_COL_PX: f32 = 220.0;

/// Compute content-aware minimum widths for every column in a GFM table so
/// narrow panes scroll horizontally instead of shattering headers or words.
pub fn compute_table_column_min_widths(
    headers: &[Vec<MdSpan>],
    rows: &[Vec<Vec<MdSpan>>],
) -> Vec<f32> {
    let num_cols = headers
        .len()
        .max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
    if num_cols == 0 {
        return Vec::new();
    }

    let longest_normal_word = |text: &str| -> usize {
        text.split_whitespace()
            .map(|w| {
                w.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | ',' | '.' | ':' | ';'))
            })
            .filter(|w| w.chars().count() <= 24)
            .map(|w| w.chars().count())
            .max()
            .unwrap_or(0)
    };

    let mut widths = Vec::with_capacity(num_cols);
    for ci in 0..num_cols {
        let mut header_len = 0usize;
        let mut header_word_max = 0usize;
        if let Some(cell) = headers.get(ci) {
            let plain = collect_spans_plain_text(cell);
            header_len = plain.chars().count();
            header_word_max = longest_normal_word(&plain);
        }

        let mut max_cell_len = 0usize;
        let mut body_word_max = 0usize;
        let mut has_wide_code_or_path = false;
        for row in rows {
            if let Some(cell) = row.get(ci) {
                let plain = collect_spans_plain_text(cell);
                let len = plain.chars().count();
                let code_bonus = cell
                    .iter()
                    .filter(|s| s.code)
                    .map(|s| s.text.chars().count())
                    .sum::<usize>();
                max_cell_len = max_cell_len.max(len + usize::from(code_bonus > 0) * 2);
                body_word_max = body_word_max.max(longest_normal_word(&plain));
                if code_bonus >= 16 || looks_like_file_path(&plain) {
                    has_wide_code_or_path = true;
                }
            }
        }

        let header_floor =
            (header_word_max as f32 * 7.8 + 28.0).max(header_len.min(18) as f32 * 6.8 + 24.0);
        let body_word_floor = body_word_max as f32 * 7.2 + 24.0;
        let prose_floor = if max_cell_len > 28 || has_wide_code_or_path {
            let extra = max_cell_len.saturating_sub(28).min(40) as f32 * 2.0;
            TABLE_PROSE_MIN_COL_PX + extra
        } else {
            TABLE_MIN_COL_PX
        };

        let col_min = TABLE_MIN_COL_PX
            .max(header_floor)
            .max(body_word_floor)
            .max(prose_floor)
            .clamp(TABLE_MIN_COL_PX, TABLE_MAX_MIN_COL_PX);
        widths.push(col_min);
    }

    widths
}

/// Options bundle for upgraded Markdown rendering (memoized highlight reuse, wrap toggle,
/// shell `Run`, workspace file chips, context menus, and optional text selection).
pub struct MarkdownRenderOptions<'a> {
    pub copied_key: Option<&'a str>,
    pub wrapped_keys: Option<&'a HashSet<String>>,
    pub on_copy_code: &'a CopyCodeCallback,
    pub on_run_code: Option<&'a RunCodeCallback>,
    pub on_toggle_wrap: Option<&'a ToggleWrapCallback>,
    pub on_code_context_menu: Option<&'a CodeBlockContextMenuCallback>,
    pub resolve_file_path: Option<&'a ResolveFileChipCallback>,
    pub on_open_file: Option<&'a OpenFileChipCallback>,
    pub selection: Option<&'a SelectionContext>,
    pub tail_fade: Option<TailFadeContext<'a>>,
}

/// Render parsed Markdown blocks into a vertical GPUI element tree.
/// `on_copy_code` receives `(block_key, code_string)` when a user clicks a fenced code block's Copy button.
#[allow(dead_code)]
pub fn render_markdown_blocks(
    msg_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    copied_key: Option<&str>,
    on_copy_code: &CopyCodeCallback,
) -> AnyElement {
    render_markdown_blocks_with_menu(msg_id, blocks, theme, copied_key, on_copy_code, None)
}

/// Same as `render_markdown_blocks`, plus an optional right-click callback for fenced code blocks.
pub fn render_markdown_blocks_with_menu(
    msg_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    copied_key: Option<&str>,
    on_copy_code: &CopyCodeCallback,
    on_code_context_menu: Option<&CodeBlockContextMenuCallback>,
) -> AnyElement {
    let opts = MarkdownRenderOptions {
        copied_key,
        wrapped_keys: None,
        on_copy_code,
        on_run_code: None,
        on_toggle_wrap: None,
        on_code_context_menu,
        resolve_file_path: None,
        on_open_file: None,
        selection: None,
        tail_fade: None,
    };
    let mut code_counter = 0usize;
    let mut hl_cursor = 0usize;
    render_block_slice(
        msg_id,
        blocks,
        theme,
        None,
        &mut hl_cursor,
        &mut code_counter,
        &opts,
    )
}

/// Render a single pre-cached top-level Markdown block reusing its memoized syntax runs.
pub fn render_single_cached_markdown_block(
    scope_id: &str,
    cached: &Arc<CachedMdBlock>,
    theme: StudioTheme,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let mut hl_cursor = 0usize;
    let mut code_counter = 0usize;
    render_block_slice(
        scope_id,
        &cached.blocks,
        theme,
        Some(&cached.highlighted_runs),
        &mut hl_cursor,
        &mut code_counter,
        opts,
    )
}

/// Render block-memoized Markdown blocks reusing pre-highlighted `StyledText` runs per cached block.
#[cfg_attr(not(test), allow(dead_code))]
pub fn render_cached_markdown_blocks(
    msg_id: &str,
    cached_blocks: &[Arc<CachedMdBlock>],
    theme: StudioTheme,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let mut container = div().w_full().flex().flex_col().gap(px(SPACE_3));
    let mut code_counter = 0usize;
    for (ci, cached) in cached_blocks.iter().enumerate() {
        let mut hl_cursor = 0usize;
        container = container.child(render_block_slice(
            &format!("{msg_id}-b{ci}"),
            &cached.blocks,
            theme,
            Some(&cached.highlighted_runs),
            &mut hl_cursor,
            &mut code_counter,
            opts,
        ));
    }
    container.into_any_element()
}

fn render_inline_paragraph(
    scope_id: &str,
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let can_resolve = opts.resolve_file_path.is_some() && opts.on_open_file.is_some();
    let has_safe_http_link = spans.iter().any(|s| {
        s.link
            && s.link_dest
                .as_deref()
                .is_some_and(crate::ui::context_menu::is_safe_http_url)
    });
    if !can_resolve && !has_safe_http_link {
        let (full, runs, pills) =
            build_inline_spans_runs_with_pills(spans, theme, base_weight, base_color);
        return div()
            .w_full()
            .min_w_0()
            .child(SelectableText::styled_faded_with_pills(
                SharedString::from(format!("{scope_id}-sel")),
                full,
                runs,
                pills,
                opts.selection,
                opts.tail_fade.as_ref(),
                Some(base_color),
            ))
            .into_any_element();
    }

    let resolver = opts.resolve_file_path;
    let noop_opener: OpenFileChipCallback = Arc::new(|_, _, _| {});
    let opener = opts.on_open_file.unwrap_or(&noop_opener);

    let mut full = String::new();
    let mut runs = Vec::new();
    let mut pills = Vec::new();
    let (pill_bg, pill_border) = inline_code_pill_colors(theme);
    let mut clickable_ranges: Vec<Range<usize>> = Vec::new();
    let mut clickable_paths: Vec<String> = Vec::new();

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let candidate = if span.code && looks_like_file_path(&span.text) {
            Some(span.text.as_str())
        } else if span.link {
            span.link_dest
                .as_deref()
                .filter(|d| looks_like_link_file_path(d))
        } else {
            None
        };
        let resolved = candidate.and_then(|c| resolver.and_then(|r| r(c)));
        let safe_external_url = if resolved.is_none() && span.link {
            span.link_dest
                .as_deref()
                .filter(|d| crate::ui::context_menu::is_safe_http_url(d))
                .map(|d| d.trim().to_string())
        } else {
            None
        };

        let text = if span.code {
            format!("\u{00A0}{}\u{00A0}", span.text)
        } else {
            span.text.clone()
        };
        let start = full.len();
        let len = text.len();
        full.push_str(&text);

        if span.code {
            pills.push(CodePillStyle {
                range: start..start + len,
                bg: pill_bg,
                border: pill_border,
            });
        }

        if let Some(rel_path) = resolved {
            clickable_ranges.push(start..start + len);
            clickable_paths.push(rel_path);
            runs.push(TextRun {
                len,
                font: Font {
                    family: FONT_MONO.into(),
                    weight: if theme.variant.is_light() {
                        FontWeight(450.0)
                    } else {
                        FontWeight::NORMAL
                    },
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                color: theme.ink_primary.into(),
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(theme.ink_muted.alpha(0.45).into()),
                    wavy: false,
                }),
                strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(theme.ink_muted.into()),
                }),
            });
        } else if let Some(url) = safe_external_url {
            clickable_ranges.push(start..start + len);
            clickable_paths.push(url);
            runs.push(TextRun {
                len,
                font: Font {
                    family: if span.code {
                        FONT_MONO.into()
                    } else {
                        FONT_UI.into()
                    },
                    weight: if span.bold {
                        FontWeight::SEMIBOLD
                    } else {
                        base_weight
                    },
                    style: if span.italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    },
                    ..Default::default()
                },
                color: theme.info.into(),
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(theme.info.alpha(0.65).into()),
                    wavy: false,
                }),
                strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(theme.ink_muted.into()),
                }),
            });
        } else {
            let font = if span.code {
                Font {
                    family: FONT_MONO.into(),
                    weight: if theme.variant.is_light() {
                        FontWeight(450.0)
                    } else {
                        FontWeight::NORMAL
                    },
                    style: FontStyle::Normal,
                    ..Default::default()
                }
            } else {
                Font {
                    family: FONT_UI.into(),
                    weight: if span.bold {
                        FontWeight::SEMIBOLD
                    } else {
                        base_weight
                    },
                    style: if span.italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    },
                    ..Default::default()
                }
            };
            let color = if span.code {
                theme.code_inline_ink
            } else if span.bold {
                prose_bold_color(theme, base_color)
            } else if span.italic {
                prose_italic_color(theme, base_color)
            } else {
                base_color
            };
            runs.push(TextRun {
                len,
                font,
                color: color.into(),
                background_color: None,
                underline: None,
                strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(theme.prose_muted.into()),
                }),
            });
        }
    }

    if clickable_ranges.is_empty() {
        return div()
            .w_full()
            .min_w_0()
            .child(SelectableText::styled_faded_with_pills(
                SharedString::from(format!("{scope_id}-sel")),
                full,
                runs,
                pills,
                opts.selection,
                opts.tail_fade.as_ref(),
                Some(base_color),
            ))
            .into_any_element();
    }

    let opener = Arc::clone(opener);
    let paths = Arc::new(clickable_paths);
    let interactive_id = SharedString::from(format!("{scope_id}-interactive"));
    div()
        .w_full()
        .min_w_0()
        .child(
            SelectableText::styled_faded_with_pills(
                interactive_id,
                full,
                runs,
                pills,
                opts.selection,
                opts.tail_fade.as_ref(),
                Some(base_color),
            )
            .with_clickable_ranges(clickable_ranges, paths, opener),
        )
        .into_any_element()
}

fn render_block_slice(
    scope_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    prehighlighted: Option<&[Vec<TextRun>]>,
    hl_cursor: &mut usize,
    code_counter: &mut usize,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    render_block_slice_with_color_and_depth(
        scope_id,
        blocks,
        theme,
        theme.prose_ink,
        0,
        prehighlighted,
        hl_cursor,
        code_counter,
        opts,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_block_slice_with_color_and_depth(
    scope_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    prose_color: gpui::Rgba,
    list_depth: usize,
    prehighlighted: Option<&[Vec<TextRun>]>,
    hl_cursor: &mut usize,
    code_counter: &mut usize,
    opts: &MarkdownRenderOptions<'_>,
) -> AnyElement {
    let mut container = div().w_full().flex().flex_col();
    let block_count = blocks.len();

    for (bi, block) in blocks.iter().enumerate() {
        let is_last_block = bi + 1 == block_count;
        match block {
            MdBlock::Heading { level, spans } => {
                let (font_size, lh, mt_after, mb, weight) = match level {
                    1 => (
                        TYPE_HEADING,
                        lh_tight(TYPE_HEADING),
                        SPACE_4,
                        SPACE_2,
                        FontWeight::SEMIBOLD,
                    ),
                    2 => (
                        TYPE_HEADING,
                        lh_tight(TYPE_HEADING),
                        SPACE_4,
                        SPACE_1,
                        FontWeight::SEMIBOLD,
                    ),
                    3 => (
                        TYPE_BODY,
                        lh_tight(TYPE_BODY),
                        SPACE_3,
                        SPACE_1,
                        FontWeight::SEMIBOLD,
                    ),
                    _ => (
                        TYPE_COMPACT,
                        lh_tight(TYPE_COMPACT),
                        SPACE_3,
                        SPACE_1,
                        FontWeight::SEMIBOLD,
                    ),
                };
                let mt = if bi > 0 { mt_after } else { SPACE_HALF };
                let (full, runs, pills) =
                    build_inline_spans_runs_with_pills(spans, theme, weight, theme.prose_strong);
                container = container.child(
                    div()
                        .w_full()
                        .pt(px(mt))
                        .pb(px(if *level == 1 {
                            SPACE_1
                        } else if is_last_block {
                            0.0
                        } else {
                            mb
                        }))
                        .when(*level == 1, |h| {
                            h.mb(px(if is_last_block { 0.0 } else { mb }))
                                .border_b_1()
                                .border_color(theme.hairline_faint)
                        })
                        .text_size(px(font_size))
                        .line_height(lh)
                        .text_color(theme.prose_strong)
                        .child(SelectableText::styled_faded_with_pills(
                            SharedString::from(format!("{scope_id}-h-{bi}")),
                            full,
                            runs,
                            pills,
                            opts.selection,
                            opts.tail_fade.as_ref(),
                            Some(theme.prose_strong),
                        )),
                );
            }
            MdBlock::Paragraph(spans) => {
                container = container.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .pb(px(if is_last_block {
                            0.0
                        } else if list_depth > 0 {
                            SPACE_1
                        } else {
                            12.0
                        }))
                        .text_size(px(TYPE_BODY))
                        .line_height(lh_prose(TYPE_BODY))
                        .text_color(prose_color)
                        .child(render_inline_paragraph(
                            &format!("{scope_id}-p-{bi}"),
                            spans,
                            theme,
                            FontWeight::NORMAL,
                            prose_color,
                            opts,
                        )),
                );
            }
            MdBlock::BlockQuote(inner) => {
                let inner_el = render_block_slice_with_color_and_depth(
                    &format!("{scope_id}-bq-{bi}"),
                    inner,
                    theme,
                    theme.prose_muted,
                    list_depth,
                    prehighlighted,
                    hl_cursor,
                    code_counter,
                    opts,
                );
                container = container.child(
                    div()
                        .w_full()
                        .mb(px(if is_last_block { 0.0 } else { 12.0 }))
                        .pl(px(SPACE_3))
                        .pr(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded_r(px(RADIUS_2))
                        .bg(theme.faint.alpha(0.65))
                        .border_l_2()
                        .border_color(theme.prose_muted.alpha(0.55))
                        .child(inner_el),
                );
            }
            MdBlock::CodeBlock {
                lang,
                code,
                unclosed,
            } => {
                let block_key = format!("{scope_id}-code-{}", *code_counter);
                *code_counter += 1;
                let code_runs = prehighlighted
                    .and_then(|arr| arr.get(*hl_cursor))
                    .cloned()
                    .unwrap_or_else(|| compute_highlighted_code_runs(code, lang.as_deref(), theme));
                *hl_cursor += 1;
                let highlighted = SelectableText::styled_faded(
                    SharedString::from(format!("code-text-{block_key}")),
                    code.clone(),
                    code_runs,
                    opts.selection,
                    opts.tail_fade.as_ref(),
                    theme.prose_ink,
                );

                let is_copied = opts.copied_key == Some(block_key.as_str());
                let is_wrapped = opts
                    .wrapped_keys
                    .is_some_and(|set| set.contains(&block_key));
                let is_shell = is_shell_language(lang.as_deref());
                let lang_label = lang
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("text")
                    .to_string();
                let copy_key = block_key.clone();
                let copy_text = code.clone();
                let copy_cb = Arc::clone(opts.on_copy_code);
                let run_cb = opts.on_run_code.cloned().filter(|_| is_shell && !*unclosed);
                let run_text = code.clone();
                let wrap_cb = opts.on_toggle_wrap.cloned();
                let wrap_key = block_key.clone();
                let menu_cb = opts.on_code_context_menu.cloned();
                let menu_lang = lang.clone();
                let menu_code = code.clone();

                let mut body = div()
                    .id(SharedString::from(format!("code-scroll-{block_key}")))
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_3))
                    .py(px(SPACE_3))
                    .bg(theme.code_block_bg)
                    .font_family(FONT_MONO)
                    .text_size(px(TYPE_UI))
                    .line_height(lh_ui(TYPE_UI))
                    .child(highlighted);
                if !is_wrapped {
                    body = body
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .on_scroll(|_, _, cx| cx.stop_propagation());
                }

                container = container.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .mb(px(if is_last_block { 0.0 } else { 12.0 }))
                        .rounded(px(RADIUS_SM))
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(if *unclosed {
                            theme.pyrite.alpha(0.5)
                        } else {
                            theme.grid_minor
                        })
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .when_some(menu_cb, |el, cb| {
                            el.on_mouse_down(gpui::MouseButton::Right, move |ev, window, cx| {
                                cx.stop_propagation();
                                cb(
                                    menu_lang.clone(),
                                    menu_code.clone(),
                                    ev.position,
                                    window,
                                    cx,
                                );
                            })
                        })
                        // Language header strip + compact borderless actions (Run / Wrap / Copy)
                        .child(
                            div()
                                .h(px(30.0))
                                .w_full()
                                .min_w_0()
                                .px(px(SPACE_3))
                                .bg(theme.surface)
                                .border_b_1()
                                .border_color(theme.grid_minor)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_META))
                                                .text_color(theme.prose_muted)
                                                .child(lang_label),
                                        )
                                        .when(*unclosed, |row| {
                                            row.child(
                                                div()
                                                    .px(px(SPACE_1))
                                                    .py(px(SPACE_HALF))
                                                    .rounded(px(RADIUS_2))
                                                    .bg(theme.tint_accent)
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(theme.pyrite)
                                                    .child("streaming"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_HALF))
                                        .when_some(run_cb, |actions, cb| {
                                            actions.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "run-code-{block_key}"
                                                    )))
                                                    .h(px(22.0))
                                                    .px(px(SPACE_2))
                                                    .rounded(px(RADIUS_2))
                                                    .hover(|s| s.bg(theme.surface_hover))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .text_size(px(TYPE_META))
                                                    .text_color(theme.pyrite)
                                                    .on_click(move |_, window, cx| {
                                                        cb(run_text.clone(), window, cx);
                                                    })
                                                    .child(icon(
                                                        StudioIcon::Play,
                                                        ICON_XS,
                                                        theme.pyrite,
                                                    ))
                                                    .child("Run"),
                                            )
                                        })
                                        .when_some(wrap_cb, |actions, cb| {
                                            actions.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "wrap-code-{block_key}"
                                                    )))
                                                    .h(px(22.0))
                                                    .px(px(SPACE_2))
                                                    .rounded(px(RADIUS_2))
                                                    .when(is_wrapped, |b| {
                                                        b.bg(theme.surface_active)
                                                    })
                                                    .hover(|s| s.bg(theme.surface_hover))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .text_size(px(TYPE_META))
                                                    .text_color(if is_wrapped {
                                                        theme.ink_bright
                                                    } else {
                                                        theme.ink_secondary
                                                    })
                                                    .on_click(move |_, window, cx| {
                                                        cb(wrap_key.clone(), window, cx);
                                                    })
                                                    .child(if is_wrapped {
                                                        "No wrap"
                                                    } else {
                                                        "Wrap"
                                                    }),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "copy-code-{block_key}"
                                                )))
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_2))
                                                .hover(|s| s.bg(theme.surface_hover))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_META))
                                                .text_color(if is_copied {
                                                    theme.ok
                                                } else {
                                                    theme.ink_secondary
                                                })
                                                .on_click(move |_, window, cx| {
                                                    copy_cb(
                                                        copy_key.clone(),
                                                        copy_text.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                })
                                                .child(icon(
                                                    if is_copied {
                                                        StudioIcon::Check
                                                    } else {
                                                        StudioIcon::Copy
                                                    },
                                                    ICON_SM,
                                                    if is_copied {
                                                        theme.ok
                                                    } else {
                                                        theme.ink_secondary
                                                    },
                                                ))
                                                .child(if is_copied { "Copied" } else { "Copy" }),
                                        ),
                                ),
                        )
                        // Code body
                        .child(body),
                );
            }
            MdBlock::List {
                ordered,
                start,
                items,
            } => {
                let item_gap = if list_depth == 0 { SPACE_2 } else { SPACE_1 };
                let indent_px = if list_depth == 0 { SPACE_HALF } else { SPACE_1 };
                let bullet_glyph = match list_depth {
                    0 => "•",
                    1 => "◦",
                    _ => "▪",
                };
                let mut list_col = div()
                    .w_full()
                    .when(list_depth > 0, |l| l.pt(px(SPACE_1)))
                    .mb(px(if is_last_block {
                        0.0
                    } else if list_depth > 0 {
                        SPACE_1
                    } else {
                        12.0
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(item_gap))
                    .pl(px(indent_px));
                for (li, item) in items.iter().enumerate() {
                    let marker: AnyElement = if let Some(checked) = item.task_checked {
                        div()
                            .w(px(13.0))
                            .h(px(13.0))
                            .mt(px(SPACE_1))
                            .rounded(px(RADIUS_2))
                            .border_1()
                            .border_color(if checked {
                                theme.ok
                            } else {
                                theme.grid_intersect
                            })
                            .bg(if checked { theme.ok_well } else { theme.well })
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(checked, |b| {
                                b.child(icon(StudioIcon::Check, ICON_XS, theme.ok))
                            })
                            .into_any_element()
                    } else if *ordered {
                        div()
                            .w(px(22.0))
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_COMPACT))
                            .line_height(lh_prose(TYPE_BODY))
                            .text_color(theme.prose_muted)
                            .child(format!("{}.", start + li as u64))
                            .into_any_element()
                    } else {
                        div()
                            .w(px(14.0))
                            .flex_shrink_0()
                            .text_size(px(TYPE_BODY))
                            .line_height(lh_prose(TYPE_BODY))
                            .text_color(theme.prose_muted)
                            .child(bullet_glyph)
                            .into_any_element()
                    };

                    let body = render_block_slice_with_color_and_depth(
                        &format!("{scope_id}-li-{bi}-{li}"),
                        &item.blocks,
                        theme,
                        prose_color,
                        list_depth + 1,
                        prehighlighted,
                        hl_cursor,
                        code_counter,
                        opts,
                    );

                    list_col = list_col.child(
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .gap(px(SPACE_2))
                            .child(marker)
                            .child(div().flex_1().min_w_0().child(body)),
                    );
                }
                container = container.child(list_col);
            }
            MdBlock::Table { headers, rows } => {
                let col_widths = compute_table_column_min_widths(headers, rows);
                let total_min_w: f32 = col_widths.iter().sum();
                let table_scroll_id = format!("{scope_id}-table-scroll-{bi}");
                let table_scroll_dbg = table_scroll_id.clone();

                let mut inner_table = div().min_w(px(total_min_w)).w_full().flex().flex_col();

                if !headers.is_empty() {
                    let hdr_dbg = format!("{scope_id}-th-row-{bi}");
                    let mut hdr_row = div()
                        .debug_selector(move || hdr_dbg.clone())
                        .w_full()
                        .bg(theme.surface)
                        .border_b_1()
                        .border_color(theme.grid_major)
                        .flex()
                        .flex_row()
                        .items_stretch();
                    for (ci, &col_w) in col_widths.iter().enumerate() {
                        let cell_dbg = format!("{scope_id}-th-{bi}-{ci}");
                        let content: AnyElement = if let Some(cell) = headers.get(ci) {
                            let (full, runs, pills) = build_inline_spans_runs_with_pills(
                                cell,
                                theme,
                                FontWeight::SEMIBOLD,
                                theme.prose_strong,
                            );
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .child(SelectableText::styled_faded_with_pills(
                                    SharedString::from(format!("{scope_id}-th-{bi}-{ci}")),
                                    full,
                                    runs,
                                    pills,
                                    opts.selection,
                                    opts.tail_fade.as_ref(),
                                    Some(theme.prose_strong),
                                ))
                                .into_any_element()
                        } else {
                            div().into_any_element()
                        };
                        hdr_row = hdr_row.child(
                            div()
                                .debug_selector(move || cell_dbg.clone())
                                .flex_grow(1.0)
                                .flex_shrink_0()
                                .flex_basis(px(col_w))
                                .min_w(px(col_w))
                                .px(px(SPACE_3))
                                .py(px(SPACE_2))
                                .overflow_hidden()
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_UI))
                                .line_height(px(18.0))
                                .text_color(theme.prose_strong)
                                .child(content),
                        );
                    }
                    inner_table = inner_table.child(hdr_row);
                }

                for (ri, row) in rows.iter().enumerate() {
                    let is_last = ri + 1 == rows.len();
                    let row_dbg = format!("{scope_id}-tr-{bi}-{ri}");
                    let mut r = div()
                        .debug_selector(move || row_dbg.clone())
                        .w_full()
                        .bg(theme.ground)
                        .when(!is_last, |d| d.border_b_1().border_color(theme.grid_minor))
                        .flex()
                        .flex_row()
                        .items_stretch();
                    for (ci, &col_w) in col_widths.iter().enumerate() {
                        let content: AnyElement = if let Some(cell) = row.get(ci) {
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .child(render_inline_paragraph(
                                    &format!("{scope_id}-td-{bi}-{ri}-{ci}"),
                                    cell,
                                    theme,
                                    FontWeight::NORMAL,
                                    theme.prose_ink,
                                    opts,
                                ))
                                .into_any_element()
                        } else {
                            div().into_any_element()
                        };
                        r = r.child(
                            div()
                                .flex_grow(1.0)
                                .flex_shrink_0()
                                .flex_basis(px(col_w))
                                .min_w(px(col_w))
                                .px(px(SPACE_3))
                                .py(px(SPACE_2))
                                .overflow_hidden()
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_COMPACT))
                                .line_height(lh_ui(TYPE_COMPACT))
                                .text_color(theme.prose_ink)
                                .child(content),
                        );
                    }
                    inner_table = inner_table.child(r);
                }

                let table_scroll = div()
                    .id(SharedString::from(table_scroll_id))
                    .debug_selector(move || table_scroll_dbg.clone())
                    .w_full()
                    .mb(px(if is_last_block { 0.0 } else { 12.0 }))
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .rounded(px(RADIUS_SM))
                    .border_1()
                    .border_color(theme.grid_minor)
                    .bg(theme.ground)
                    .on_scroll(|ev, window, cx| {
                        let delta = ev.delta.pixel_delta(window.line_height());
                        let is_horizontal = ev.modifiers.shift
                            || (delta.x.abs() > px(0.0) && delta.x.abs() >= delta.y.abs());
                        if is_horizontal {
                            cx.stop_propagation();
                        }
                    })
                    .child(inner_table);

                container = container.child(table_scroll);
            }
            MdBlock::Rule => {
                container = container.child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(if is_last_block { 0.0 } else { 6.0 }))
                        .bg(theme.prose_muted.alpha(0.35)),
                );
            }
        }
    }

    container.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_lists_blockquotes_and_inline_styles() {
        let md = "\
# Title

Hello **bold** *italic* ~~old~~ `code`!

> Quoted note

- [x] Done task
- [ ] Open task
";
        let blocks = parse_markdown(md);
        assert!(matches!(&blocks[0], MdBlock::Heading { level: 1, .. }));
        if let MdBlock::Paragraph(spans) = &blocks[1] {
            assert!(spans.iter().any(|s| s.bold && s.text.contains("bold")));
            assert!(spans.iter().any(|s| s.italic && s.text.contains("italic")));
            assert!(spans
                .iter()
                .any(|s| s.strikethrough && s.text.contains("old")));
            assert!(spans.iter().any(|s| s.code && s.text.contains("code")));
        } else {
            panic!("expected paragraph");
        }
        assert!(matches!(&blocks[2], MdBlock::BlockQuote(_)));
        if let MdBlock::List { items, .. } = &blocks[3] {
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].task_checked, Some(true));
            assert_eq!(items[1].task_checked, Some(false));
        } else {
            panic!("expected task list");
        }
    }

    #[test]
    fn parses_gfm_tables_cleanly() {
        let md = "\
| Model | Context | Status |
| --- | --- | --- |
| Claude | 200k | Ready |
| DeepSeek | 128k | Ready |
";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            MdBlock::Table { headers, rows } => {
                assert_eq!(headers.len(), 3);
                assert_eq!(headers[0][0].text, "Model");
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[1][0][0].text, "DeepSeek");
            }
            other => panic!("expected table, got {other:?}"),
        }
    }

    #[test]
    fn handles_unclosed_streaming_code_fence_without_dropping_content() {
        let streaming = "Working on it:\n\n```rust\nfn main() {\n    println!(\"hi\");";
        assert!(has_unclosed_code_fence(streaming));
        let blocks = parse_markdown(streaming);
        assert_eq!(blocks.len(), 2);
        match &blocks[1] {
            MdBlock::CodeBlock {
                lang,
                code,
                unclosed,
            } => {
                assert_eq!(lang.as_deref(), Some("rust"));
                assert!(code.contains("fn main()"));
                assert!(*unclosed, "unclosed streaming fence must be marked");
            }
            other => panic!("expected code block, got {other:?}"),
        }

        let closed = format!("{streaming}\n}} \n```");
        assert!(!has_unclosed_code_fence(&closed));
    }

    #[test]
    fn syntax_tokenizer_classifies_rust_and_json_tokens() {
        let tokens = tokenize_code_line(Some("rust"), "pub fn greet() // hi");
        assert!(tokens.iter().any(|(_, k)| *k == SyntaxKind::Keyword));
        assert!(tokens.iter().any(|(_, k)| *k == SyntaxKind::Function));
        assert!(tokens.iter().any(|(_, k)| *k == SyntaxKind::Comment));

        let json_tokens = tokenize_code_line(Some("json"), r#"{"ok": true, "n": 42}"#);
        assert!(json_tokens.iter().any(|(_, k)| *k == SyntaxKind::Attr));
        assert!(json_tokens.iter().any(|(_, k)| *k == SyntaxKind::Keyword));
        assert!(json_tokens.iter().any(|(_, k)| *k == SyntaxKind::Number));
    }

    #[test]
    fn block_memoized_cache_reuses_completed_prefix_and_renders_unclosed_fence_mid_stream() {
        let mut cache = MarkdownBlockCache::new();
        let dark = ThemeVariant::BasaltDark.palette();
        let light = ThemeVariant::AlabasterDaylight.palette();

        let prefix = "# Heading\n\nFirst paragraph with **bold** text.\n\n";
        let frame1 = format!("{prefix}```rust\nfn main() {{\n");
        let r1 = cache.parse_incremental(&frame1, dark);
        assert_eq!(r1.blocks.len(), 3);
        assert_eq!(r1.reused_prefix_count, 0);
        assert_eq!(r1.parsed_tail_count, 3);
        assert!(r1.blocks[2].unclosed);
        assert!(matches!(
            &r1.blocks[2].blocks[0],
            MdBlock::CodeBlock {
                lang: Some(l),
                unclosed: true,
                ..
            } if l == "rust"
        ));

        // Append more streaming tokens to the final code block: prefix blocks MUST be reused verbatim.
        let frame2 = format!("{frame1}    println!(\"hello\");");
        let r2 = cache.parse_incremental(&frame2, dark);
        assert_eq!(r2.blocks.len(), 3);
        assert_eq!(
            r2.reused_prefix_count, 2,
            "both completed prefix blocks must be reused"
        );
        assert_eq!(
            r2.parsed_tail_count, 1,
            "only the final incomplete block should re-parse"
        );
        assert_eq!(r2.blocks[0].hash, r1.blocks[0].hash);
        assert_eq!(r2.blocks[1].hash, r1.blocks[1].hash);
        assert!(Arc::ptr_eq(&r2.blocks[0], &r1.blocks[0]));
        assert!(Arc::ptr_eq(&r2.blocks[1], &r1.blocks[1]));
        assert!(r2.blocks[2].unclosed);

        // Closing the fence transitions unclosed -> false while preserving prefix cache hits.
        let frame3 = format!("{frame2}\n}}\n```");
        let r3 = cache.parse_incremental(&frame3, dark);
        assert_eq!(r3.reused_prefix_count, 2);
        assert!(!r3.blocks[2].unclosed);

        // Theme switch caches separately keyed by (hash, theme_variant).
        let r_light = cache.parse_incremental(&frame3, light);
        assert_eq!(r_light.blocks.len(), 3);
        assert!(!Arc::ptr_eq(&r_light.blocks[0], &r3.blocks[0]));
    }

    #[test]
    fn shell_language_and_file_path_heuristics_classify_accurately() {
        for lang in [
            "sh",
            "bash",
            "zsh",
            "shell",
            "pwsh",
            "powershell",
            "ps1",
            "cmd",
        ] {
            assert!(is_shell_language(Some(lang)), "{lang} should be shell");
        }
        assert!(!is_shell_language(Some("rust")));
        assert!(!is_shell_language(Some("json")));
        assert!(!is_shell_language(None));

        assert!(looks_like_file_path("apps/skarn-gpui/src/main.rs"));
        assert!(looks_like_file_path("Cargo.toml"));
        assert!(looks_like_file_path("src/lib.rs:42"));
        assert!(!looks_like_file_path("https://example.com/a/b.rs"));
        assert!(!looks_like_file_path("plain word"));
    }

    #[gpui::test]
    async fn inline_file_chip_paragraph_wraps_within_760px_and_uses_nbsp_padding(
        cx: &mut gpui::TestAppContext,
    ) {
        let theme = ThemeVariant::BasaltDark.palette();
        let md = format!(
            "Updated `apps/skarn-gpui/src/transcript.rs` and `apps/skarn-gpui/src/markdown.rs` so {}",
            "long prose wraps seamlessly without any horizontal overflow even when very long words appear ".repeat(3)
        );
        let blocks = parse_markdown(&md);
        let MdBlock::Paragraph(spans) = &blocks[0] else {
            panic!("expected paragraph");
        };
        let (full_text, _runs) =
            build_inline_spans_runs(spans, theme, FontWeight::NORMAL, theme.ink_primary);
        assert!(
            full_text.contains("\u{00A0}apps/skarn-gpui/src/transcript.rs\u{00A0}"),
            "inline code pill padding must use non-breaking spaces"
        );

        let captured = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = captured.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(760.0), px(300.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let copy_cb: CopyCodeCallback = Arc::new(|_, _, _, _| {});
                        let resolve_cb: ResolveFileChipCallback =
                            Arc::new(|raw| looks_like_file_path(raw).then(|| raw.to_string()));
                        let open_cb: OpenFileChipCallback = Arc::new(|_, _, _| {});
                        struct TestView {
                            blocks: Vec<MdBlock>,
                            theme: StudioTheme,
                            copy_cb: CopyCodeCallback,
                            resolve_cb: ResolveFileChipCallback,
                            open_cb: OpenFileChipCallback,
                            sink:
                                std::rc::Rc<std::cell::RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
                        }
                        impl gpui::Render for TestView {
                            fn render(
                                &mut self,
                                _window: &mut gpui::Window,
                                _cx: &mut gpui::Context<Self>,
                            ) -> impl gpui::IntoElement {
                                let opts = MarkdownRenderOptions {
                                    copied_key: None,
                                    wrapped_keys: None,
                                    on_copy_code: &self.copy_cb,
                                    on_run_code: None,
                                    on_toggle_wrap: None,
                                    on_code_context_menu: None,
                                    resolve_file_path: Some(&self.resolve_cb),
                                    on_open_file: Some(&self.open_cb),
                                    selection: None,
                                    tail_fade: None,
                                };
                                let mut hl = 0usize;
                                let mut cc = 0usize;
                                let sink = self.sink.clone();
                                div()
                                    .relative()
                                    .w(px(760.0))
                                    .child(render_block_slice(
                                        "test-chip-wrap",
                                        &self.blocks,
                                        self.theme,
                                        None,
                                        &mut hl,
                                        &mut cc,
                                        &opts,
                                    ))
                                    .child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                *sink.borrow_mut() = Some(b);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                    )
                            }
                        }
                        cx.new(|_| TestView {
                            blocks,
                            theme,
                            copy_cb,
                            resolve_cb,
                            open_cb,
                            sink,
                        })
                    },
                )
            })
            .await
            .expect("open markdown test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let measured = captured.borrow().expect("measured paragraph bounds");
        assert!(
            f32::from(measured.size.width) <= 760.5,
            "inline file chip paragraph overflowed 760px: {:?}",
            measured
        );
    }

    #[test]
    fn apply_selection_highlight_splits_mixed_runs_and_utf8_cleanly() {
        let theme = StudioTheme::basalt_dark();
        let spans = vec![
            MdSpan {
                text: "Hello ".into(),
                ..Default::default()
            },
            MdSpan {
                text: "böld".into(),
                bold: true,
                ..Default::default()
            },
            MdSpan {
                text: " ".into(),
                ..Default::default()
            },
            MdSpan {
                text: "fn_x".into(),
                code: true,
                ..Default::default()
            },
            MdSpan {
                text: " ✓ end".into(),
                ..Default::default()
            },
        ];
        let (full, runs) =
            build_inline_spans_runs(&spans, theme, FontWeight::NORMAL, theme.ink_primary);
        let sel_bg: Hsla = theme.editor_selection.into();

        // Select starting mid-bold ("ld") through mid-code ("\u{00A0}fn")
        let start = full.find("ld").expect("ld");
        let end = full.find("fn").expect("fn") + 2;
        assert!(full.is_char_boundary(start) && full.is_char_boundary(end));

        let out = apply_selection_highlight(&runs, full.len(), Some(start..end), sel_bg);
        let total_len: usize = out.iter().map(|r| r.len).sum();
        assert_eq!(total_len, full.len(), "total byte length must remain exact");

        let mut cursor = 0usize;
        let mut selected_bytes = String::new();
        let mut saw_bold_selected = false;
        let mut saw_mono_selected = false;
        let mut saw_unselected_utf8_tail = false;

        for run in &out {
            let r_start = cursor;
            let r_end = cursor + run.len;
            cursor = r_end;
            let is_sel = run.background_color == Some(sel_bg);
            if r_end <= start || r_start >= end {
                assert!(
                    !is_sel,
                    "run {r_start}..{r_end} outside {start}..{end} must NOT receive selection_bg"
                );
                if full[r_start..r_end].contains('✓') {
                    saw_unselected_utf8_tail = true;
                    assert_eq!(run.color, theme.ink_primary.into());
                }
            } else {
                assert!(
                    is_sel,
                    "run {r_start}..{r_end} inside {start}..{end} MUST receive selection_bg"
                );
                selected_bytes.push_str(&full[r_start..r_end]);
                if run.font.weight == FontWeight::SEMIBOLD {
                    saw_bold_selected = true;
                    assert_eq!(run.color, theme.prose_strong.into());
                }
                if run.font.family.as_ref() == FONT_MONO {
                    saw_mono_selected = true;
                    assert_eq!(run.color, theme.code_inline_ink.into());
                }
            }
        }

        assert_eq!(selected_bytes, &full[start..end]);
        assert!(saw_bold_selected, "bold run weight must be preserved");
        assert!(
            saw_mono_selected,
            "inline code mono family must be preserved"
        );
        assert!(
            saw_unselected_utf8_tail,
            "multi-byte UTF-8 tail must stay unselected"
        );

        // None / empty selection leaves runs untouched.
        assert_eq!(
            apply_selection_highlight(&runs, full.len(), None, sel_bg),
            runs
        );
        assert_eq!(
            apply_selection_highlight(&runs, full.len(), Some(3..3), sel_bg),
            runs
        );
    }

    #[gpui::test]
    async fn markdown_table_in_narrow_inspector_preserves_min_column_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        let theme = ThemeVariant::BasaltDark.palette();
        let md = "\
| Gate | Status | Source File | Expected Outcome | Verification Command |
| --- | --- | --- | --- | --- |
| Format | Pass | `apps/skarn-gpui/src/inspector_pane.rs` | All files conform cleanly to rustfmt rules without diffs | `cargo fmt --all -- --check` |
| Layout | Ready | `apps/skarn-gpui/src/markdown.rs` | Narrow 360px inspector scrolls horizontally without shattering words | `cargo test -p skarn-gpui` |
";
        let blocks = parse_markdown(md);
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(360.0), px(420.0)),
        };

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let copy_cb: CopyCodeCallback = Arc::new(|_, _, _, _| {});
                        struct NarrowTableView {
                            blocks: Vec<MdBlock>,
                            theme: StudioTheme,
                            copy_cb: CopyCodeCallback,
                        }
                        impl gpui::Render for NarrowTableView {
                            fn render(
                                &mut self,
                                _window: &mut gpui::Window,
                                _cx: &mut gpui::Context<Self>,
                            ) -> impl gpui::IntoElement {
                                let opts = MarkdownRenderOptions {
                                    copied_key: None,
                                    wrapped_keys: None,
                                    on_copy_code: &self.copy_cb,
                                    on_run_code: None,
                                    on_toggle_wrap: None,
                                    on_code_context_menu: None,
                                    resolve_file_path: None,
                                    on_open_file: None,
                                    selection: None,
                                    tail_fade: None,
                                };
                                let mut hl = 0usize;
                                let mut cc = 0usize;
                                div()
                                    .id("narrow-inspector-preview")
                                    .w(px(360.0))
                                    .h(px(420.0))
                                    .overflow_y_scroll()
                                    .child(render_block_slice(
                                        "narrow-tbl",
                                        &self.blocks,
                                        self.theme,
                                        None,
                                        &mut hl,
                                        &mut cc,
                                        &opts,
                                    ))
                            }
                        }
                        cx.new(|_| NarrowTableView {
                            blocks,
                            theme,
                            copy_cb,
                        })
                    },
                )
            })
            .await
            .expect("open narrow table window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let scroll_bounds = vcx
            .debug_bounds("narrow-tbl-table-scroll-0")
            .expect("table scroll container bounds");
        assert!(
            f32::from(scroll_bounds.size.width) <= 360.5,
            "outer table scroll wrapper must fit inside 360px inspector, got {:?}",
            scroll_bounds.size.width
        );

        const TH_KEYS: [&str; 5] = [
            "narrow-tbl-th-0-0",
            "narrow-tbl-th-0-1",
            "narrow-tbl-th-0-2",
            "narrow-tbl-th-0-3",
            "narrow-tbl-th-0-4",
        ];
        let mut prev_right = None;
        let mut total_header_w = 0.0f32;
        for (ci, &key) in TH_KEYS.iter().enumerate() {
            let b = vcx
                .debug_bounds(key)
                .unwrap_or_else(|| panic!("missing header bounds for {key}"));
            let w = f32::from(b.size.width);
            assert!(
                w >= TABLE_MIN_COL_PX - 0.5,
                "column {ci} crushed to {w}px (must be >= {TABLE_MIN_COL_PX}px, never <= 60px)"
            );
            if ci >= 2 {
                assert!(
                    w >= TABLE_PROSE_MIN_COL_PX - 0.5,
                    "wide prose/path column {ci} expected >= {TABLE_PROSE_MIN_COL_PX}px, got {w}px"
                );
            }
            if let Some(pr) = prev_right {
                assert!(
                    f32::from(b.left()) >= pr - 0.5,
                    "column {ci} overlaps previous column: left={:?}, prev_right={pr}",
                    b.left()
                );
            }
            prev_right = Some(f32::from(b.right()));
            total_header_w += w;
        }
        assert!(
            total_header_w > 360.0,
            "5-column table must overflow horizontally inside 360px scroll container, got {total_header_w}px"
        );

        let hdr_row = vcx
            .debug_bounds("narrow-tbl-th-row-0")
            .expect("header row bounds");
        let row0 = vcx
            .debug_bounds("narrow-tbl-tr-0-0")
            .expect("body row 0 bounds");
        let row1 = vcx
            .debug_bounds("narrow-tbl-tr-0-1")
            .expect("body row 1 bounds");
        assert!(
            f32::from(hdr_row.bottom()) <= f32::from(row0.top()) + 0.5,
            "header overlaps row 0: hdr_bottom={:?}, row0_top={:?}",
            hdr_row.bottom(),
            row0.top()
        );
        assert!(
            f32::from(row0.bottom()) <= f32::from(row1.top()) + 0.5,
            "row 0 overlaps row 1: row0_bottom={:?}, row1_top={:?}",
            row0.bottom(),
            row1.top()
        );
    }

    #[gpui::test]
    async fn editorial_typography_preserves_selection_and_tail_fade_alignment(
        cx: &mut gpui::TestAppContext,
    ) {
        let md = "\
# Heading One

Paragraph with **bold term**, `inline_code()`, and an em-dash — plus emoji 🌍 and [link](https://example.com).

## Heading Two

- First item with `src/main.rs`
- Second item with **emphasis**

1. Step one
2. Step two

> Calm editorial quote with `token` inside.

```rust
pub fn render() -> bool { true }
```

| Metric | Value | Note |
| :--- | :--- | :--- |
| Frame | 8.33ms | `120Hz` |
| Fade | 280ms | Ink bloom |
";

        let blocks = parse_markdown(md);
        let expected_plain = extract_markdown_blocks_plain_text(&blocks);
        let estimated_len = estimate_rendered_block_byte_len(&blocks);
        assert!(expected_plain.contains("inline_code()"));
        assert!(expected_plain.contains("em-dash — plus emoji 🌍"));
        assert!(estimated_len > 0);

        // Regression check for `gpui-0.3.0/src/elements/text.rs:509` ("invalid text run"):
        // Misaligned stale fade offsets landing INSIDE multi-byte UTF-8 (`—`, `\u{00A0}`, `🌍`)
        // must never panic or produce invalid runs for either Basalt Dark or Alabaster Daylight.
        for variant in [ThemeVariant::BasaltDark, ThemeVariant::AlabasterDaylight] {
            let t = variant.palette();
            let MdBlock::Paragraph(spans) = &blocks[1] else {
                panic!("expected paragraph at index 1");
            };
            let (full, runs, pills) =
                build_inline_spans_runs_with_pills(spans, t, FontWeight::NORMAL, t.ink_primary);
            assert!(!pills.is_empty(), "inline code must produce pill metadata");
            assert!(
                runs.iter().all(|r| r.background_color.is_none()),
                "pill spans must not emit sharp unrounded TextRun.background_color"
            );
            // Bold term steps up to `prose_strong` + SemiBold for scannability.
            let bold_run = runs
                .iter()
                .find(|r| r.font.weight == FontWeight::SEMIBOLD)
                .expect("bold span must use SemiBold");
            assert_eq!(bold_run.color, gpui::Hsla::from(t.prose_strong));
            let code_run = runs
                .iter()
                .find(|r| r.font.family.as_ref() == FONT_MONO)
                .expect("inline code must use FONT_MONO");
            assert_eq!(code_run.color, gpui::Hsla::from(t.code_inline_ink));
            let (expected_pill_bg, expected_pill_border) = inline_code_pill_colors(t);
            assert_eq!(pills[0].bg, expected_pill_bg);
            assert_eq!(pills[0].border, expected_pill_border);

            // Sweep every single byte offset (including mid-UTF-8 continuation bytes!)
            // as stale fade boundaries and verify zero panic + exact byte coverage.
            for cut in 0..full.len() {
                let stale_fades = vec![(cut..(cut + 3).min(full.len()), 0.35)];
                let faded = apply_tail_alpha_fade_utf8(&full, &runs, &stale_fades);
                let mut cursor = &*full;
                for r in &faded {
                    cursor = cursor
                        .get(r.len..)
                        .expect("fade run must slice strictly on valid UTF-8 boundary");
                }
                assert!(cursor.is_empty(), "faded runs must cover full text");
            }
        }

        // Render full editorial document headless with both active `tail_fade` and `selection`.
        let theme = ThemeVariant::BasaltDark.palette();
        let copy_cb: CopyCodeCallback = Arc::new(|_, _, _, _| {});
        let registry = SelectableBlockRegistry::new();
        let is_dragging = Rc::new(Cell::new(false));
        let sel_ctx = SelectionContext::new(
            0,
            Some(5..28),
            theme.editor_selection.into(),
            registry.clone(),
            is_dragging,
        );
        let fade_spans = vec![
            (3..17, 0.25),
            (estimated_len.saturating_sub(24)..estimated_len, 0.55),
        ];

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(760.0), px(900.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        struct EditorialView {
                            blocks: Vec<MdBlock>,
                            theme: StudioTheme,
                            copy_cb: CopyCodeCallback,
                            sel_ctx: SelectionContext,
                            fade_spans: Vec<(Range<usize>, f32)>,
                        }
                        impl gpui::Render for EditorialView {
                            fn render(
                                &mut self,
                                _window: &mut gpui::Window,
                                _cx: &mut gpui::Context<Self>,
                            ) -> impl gpui::IntoElement {
                                let opts = MarkdownRenderOptions {
                                    copied_key: None,
                                    wrapped_keys: None,
                                    on_copy_code: &self.copy_cb,
                                    on_run_code: None,
                                    on_toggle_wrap: None,
                                    on_code_context_menu: None,
                                    resolve_file_path: None,
                                    on_open_file: None,
                                    selection: Some(&self.sel_ctx),
                                    tail_fade: Some(TailFadeContext::new(&self.fade_spans)),
                                };
                                let mut hl = 0usize;
                                let mut cc = 0usize;
                                div().w(px(760.0)).child(render_block_slice(
                                    "editorial-test",
                                    &self.blocks,
                                    self.theme,
                                    None,
                                    &mut hl,
                                    &mut cc,
                                    &opts,
                                ))
                            }
                        }
                        cx.new(|_| EditorialView {
                            blocks,
                            theme,
                            copy_cb,
                            sel_ctx,
                            fade_spans,
                        })
                    },
                )
            })
            .await
            .expect("open editorial markdown window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let geos = registry.snapshot();
        assert!(
            geos.len() >= 8,
            "expected selectable geometries for heading, prose, list, quote, code, and table"
        );
        // Verify captured base offsets remain strictly monotonic and non-overlapping.
        let mut sorted = geos;
        sorted.sort_by_key(|g| g.base_offset);
        for w in sorted.windows(2) {
            assert!(
                w[0].base_offset + w[0].text.len() <= w[1].base_offset,
                "selectable segment offsets overlapped: {:?} vs {:?}",
                w[0].base_offset,
                w[1].base_offset
            );
        }
    }

    #[gpui::test]
    async fn inline_code_bold_nested_bullets_and_streaming_tail_render_semantic_hierarchy(
        cx: &mut gpui::TestAppContext,
    ) {
        let md = "\
## Summary

- **Target:** `apps/skarn-gpui/src/markdown.rs`
  - *Note:* nested bullet keeps hanging indent
    - deepest item with `code_block_bg`
- **Done!** Verified `prose_strong` contrast.
";
        let mut cache = MarkdownBlockCache::new();
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            // Full completed parse vs streaming incremental parse both produce identical semantic tokens.
            let blocks = parse_markdown(md);
            assert!(matches!(&blocks[0], MdBlock::Heading { level: 2, .. }));
            let MdBlock::List { items, .. } = &blocks[1] else {
                panic!("expected outer list");
            };
            let MdBlock::Paragraph(first_spans) = &items[0].blocks[0] else {
                panic!("expected paragraph in first bullet");
            };
            let (_full, runs, pills) =
                build_inline_spans_runs_with_pills(first_spans, t, FontWeight::NORMAL, t.prose_ink);
            let bold_run = runs
                .iter()
                .find(|r| r.font.weight == FontWeight::SEMIBOLD)
                .expect("bold lead-in must use SemiBold");
            assert_eq!(bold_run.color, gpui::Hsla::from(t.prose_strong));
            let code_run = runs
                .iter()
                .find(|r| r.font.family.as_ref() == FONT_MONO)
                .expect("inline code must use FONT_MONO");
            assert_eq!(code_run.color, gpui::Hsla::from(t.code_inline_ink));
            let (expected_pill_bg, expected_pill_border) = inline_code_pill_colors(t);
            assert_eq!(pills[0].bg, expected_pill_bg);
            assert_eq!(pills[0].border, expected_pill_border);

            // Nested list item italic side-note steps down to `prose_muted`.
            let MdBlock::List {
                items: nested_items,
                ..
            } = &items[0].blocks[1]
            else {
                panic!("expected nested bullet list");
            };
            let MdBlock::Paragraph(nested_spans) = &nested_items[0].blocks[0] else {
                panic!("expected nested paragraph");
            };
            let (_n_full, n_runs, _) = build_inline_spans_runs_with_pills(
                nested_spans,
                t,
                FontWeight::NORMAL,
                t.prose_ink,
            );
            let italic_run = n_runs
                .iter()
                .find(|r| r.font.style == FontStyle::Italic)
                .expect("italic side-note must keep Italic style");
            assert_eq!(italic_run.color, gpui::Hsla::from(t.prose_muted));

            // Streaming partial prefix produces exact same bold + inline code pill styling.
            let streaming_partial = "- **Target:** `apps/skarn-gpui/src/markdown.rs` in progress";
            let cached = cache.parse_single_block(streaming_partial, false, t);
            let MdBlock::List { items: s_items, .. } = &cached.blocks[0] else {
                panic!("expected streaming list");
            };
            let MdBlock::Paragraph(s_spans) = &s_items[0].blocks[0] else {
                panic!("expected streaming paragraph");
            };
            let (_, s_runs, s_pills) =
                build_inline_spans_runs_with_pills(s_spans, t, FontWeight::NORMAL, t.prose_ink);
            assert!(s_runs.iter().any(|r| r.font.weight == FontWeight::SEMIBOLD
                && r.color == gpui::Hsla::from(t.prose_strong)));
            assert!(s_runs.iter().any(|r| r.font.family.as_ref() == FONT_MONO
                && r.color == gpui::Hsla::from(t.code_inline_ink)));
            assert!(!s_pills.is_empty());
        }

        // Render nested bullets across all 3 themes headless without panic or layout collapse.
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(720.0), px(320.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                let blocks = parse_markdown(md);
                let theme = ThemeVariant::CordieriteGalaxy.palette();
                let copy_cb: CopyCodeCallback = Arc::new(|_, _, _, _| {});
                struct NestedListView {
                    blocks: Vec<MdBlock>,
                    theme: StudioTheme,
                    copy_cb: CopyCodeCallback,
                }
                impl gpui::Render for NestedListView {
                    fn render(
                        &mut self,
                        _window: &mut gpui::Window,
                        _cx: &mut gpui::Context<Self>,
                    ) -> impl gpui::IntoElement {
                        let opts = MarkdownRenderOptions {
                            copied_key: None,
                            wrapped_keys: None,
                            on_copy_code: &self.copy_cb,
                            on_run_code: None,
                            on_toggle_wrap: None,
                            on_code_context_menu: None,
                            resolve_file_path: None,
                            on_open_file: None,
                            selection: None,
                            tail_fade: None,
                        };
                        let mut hl = 0usize;
                        let mut cc = 0usize;
                        div().w(px(720.0)).p(px(SPACE_3)).child(render_block_slice(
                            "nested-list-test",
                            &self.blocks,
                            self.theme,
                            None,
                            &mut hl,
                            &mut cc,
                            &opts,
                        ))
                    }
                }
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        cx.new(|_| NestedListView {
                            blocks,
                            theme,
                            copy_cb,
                        })
                    },
                )
            })
            .await
            .expect("open nested list window");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
    }

    #[test]
    fn local_path_normalization_and_extraction_support_spaces_images_and_filter_schemes() {
        assert_eq!(
            normalize_local_file_candidate(
                "  <01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>  "
            ),
            Some("01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf".to_string())
        );
        assert_eq!(
            normalize_local_file_candidate("./out/Quarterly%20Report%202027.pdf:12:4"),
            Some("out/Quarterly Report 2027.pdf".to_string())
        );
        assert_eq!(
            normalize_local_file_candidate("https://example.com/a.pdf"),
            None
        );
        assert_eq!(
            normalize_local_file_candidate("http://example.com/a.png"),
            None
        );
        assert_eq!(normalize_local_file_candidate("javascript:alert(1)"), None);
        assert_eq!(
            normalize_local_file_candidate("data:image/png;base64,AAAA"),
            None
        );

        assert!(looks_like_link_file_path(
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf"
        ));
        assert!(!looks_like_link_file_path("https://example.com/file.pdf"));

        let md = "\
- [Quarterly Report 2027 – Notes](<01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>)\n\
- ![Preview chart](out/render%20v1.png)\n\
- [Docs](https://example.com/docs.pdf)\n\
- Updated `src/main.rs:42` and [again](<01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>).\n";

        let extracted = extract_referenced_local_paths(md);
        assert_eq!(
            extracted,
            vec![
                "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf",
                "out/render v1.png",
                "src/main.rs",
            ]
        );

        let parsed = parse_markdown("![Chart](out/chart.png)\n\n![](out/fallback.png)");
        let first_para = match &parsed[0] {
            MdBlock::Paragraph(spans) => spans,
            other => panic!("expected paragraph, got {other:?}"),
        };
        assert_eq!(first_para[0].text, "Chart");
        assert!(first_para[0].link);
        assert_eq!(first_para[0].link_dest.as_deref(), Some("out/chart.png"));
        let second_para = match &parsed[1] {
            MdBlock::Paragraph(spans) => spans,
            other => panic!("expected paragraph, got {other:?}"),
        };
        assert_eq!(second_para[0].text, "fallback.png");
        assert!(second_para[0].link);
        assert_eq!(
            second_para[0].link_dest.as_deref(),
            Some("out/fallback.png")
        );
    }
}
