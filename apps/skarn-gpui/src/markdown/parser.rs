use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use super::cache::has_unclosed_code_fence;
use super::{MdBlock, MdListItem, MdSpan};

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

pub(super) fn mark_last_code_block_unclosed(blocks: &mut [MdBlock]) {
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
