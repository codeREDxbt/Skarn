//! Rich GFM Markdown parser, multi-language syntax highlighter, and GPUI renderer.
//!
//! Uses `pulldown-cmark` with GFM tables, strikethrough, and task lists enabled.
//! Gracefully renders unclosed in-flight code fences while streaming so blocks
//! remain visually stable without flickering.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    div, prelude::*, px, AnyElement, Font, FontStyle, FontWeight, SharedString, StrikethroughStyle,
    StyledText, TextRun, UnderlineStyle,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::theme::{StudioTheme, FONT_MONO, FONT_UI, RADIUS_2, RADIUS_SM};
use crate::ui::icons::{icon, StudioIcon};

/// Inline text span carrying semantic formatting flags.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MdSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: bool,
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

/// Detect whether raw Markdown ends inside an unclosed fenced code block (` ``` ` or `~~~`).
pub fn has_unclosed_code_fence(markdown: &str) -> bool {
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
    open_fence.is_some()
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
            Event::Start(Tag::Link { .. }) => {
                style.link += 1;
                *idx += 1;
            }
            Event::End(TagEnd::Link) => {
                style.link = style.link.saturating_sub(1);
                *idx += 1;
            }
            Event::Text(t) => {
                push_span(&mut loose_spans, t, style, false);
                *idx += 1;
            }
            Event::Code(c) => {
                push_span(&mut loose_spans, c, style, true);
                *idx += 1;
            }
            Event::SoftBreak => {
                push_span(&mut loose_spans, " ", style, false);
                *idx += 1;
            }
            Event::HardBreak => {
                push_span(&mut loose_spans, "\n", style, false);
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

#[derive(Clone, Copy, Default)]
struct InlineStyle {
    bold: usize,
    italic: usize,
    strike: usize,
    link: usize,
}

fn push_span(out: &mut Vec<MdSpan>, text: &str, style: InlineStyle, code: bool) {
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
    };
    if let Some(last) = out.last_mut() {
        if last.bold == next.bold
            && last.italic == next.italic
            && last.strikethrough == next.strikethrough
            && last.code == next.code
            && last.link == next.link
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
            Event::Start(Tag::Link { .. }) => style.link += 1,
            Event::End(TagEnd::Link) => style.link = style.link.saturating_sub(1),
            Event::Text(t) => push_span(&mut out, t, style, false),
            Event::Code(c) => push_span(&mut out, c, style, true),
            Event::SoftBreak => push_span(&mut out, " ", style, false),
            Event::HardBreak => push_span(&mut out, "\n", style, false),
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
        SyntaxKind::Default => theme.syn_default,
        SyntaxKind::Keyword => theme.syn_keyword,
        SyntaxKind::String => theme.syn_string,
        SyntaxKind::Comment => theme.syn_comment,
        SyntaxKind::Number => theme.syn_number,
        SyntaxKind::Type => theme.syn_type,
        SyntaxKind::Function => theme.syn_fn,
        SyntaxKind::Punct => theme.syn_punct,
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

/// Build a GPUI `StyledText` for highlighted code with `CommitMono`.
pub fn render_highlighted_code(code: &str, lang: Option<&str>, theme: StudioTheme) -> StyledText {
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
                color: theme.syn_default.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
    }

    StyledText::new(code.to_string()).with_runs(runs)
}

/// Build a GPUI `StyledText` for rich inline spans (bold, italic, strike, inline `CommitMono` pill, links).
pub fn render_inline_spans(
    spans: &[MdSpan],
    theme: StudioTheme,
    base_weight: FontWeight,
    base_color: gpui::Rgba,
) -> StyledText {
    let mut full = String::new();
    let mut runs = Vec::new();

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        let text = if span.code {
            format!(" {} ", span.text)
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

        let color = if span.code {
            theme.ink_bright
        } else if span.link {
            theme.info
        } else {
            base_color
        };

        runs.push(TextRun {
            len,
            font,
            color: color.into(),
            background_color: span.code.then_some(theme.surface_3.into()),
            underline: span.link.then_some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(theme.info.into()),
                wavy: false,
            }),
            strikethrough: span.strikethrough.then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(theme.ink_muted.into()),
            }),
        });
    }

    StyledText::new(full).with_runs(runs)
}

pub type CopyCodeCallback =
    Arc<dyn Fn(String, String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type CodeBlockContextMenuCallback = Arc<
    dyn Fn(Option<String>, String, gpui::Point<gpui::Pixels>, &mut gpui::Window, &mut gpui::App)
        + 'static,
>;

/// Render parsed Markdown blocks into a vertical GPUI element tree.
/// `on_copy_code` receives `(block_key, code_string)` when a user clicks a fenced code block's Copy button.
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
    let mut code_counter = 0usize;
    render_block_slice(
        msg_id,
        blocks,
        theme,
        copied_key,
        &mut code_counter,
        on_copy_code,
        on_code_context_menu,
    )
}

fn render_block_slice(
    scope_id: &str,
    blocks: &[MdBlock],
    theme: StudioTheme,
    copied_key: Option<&str>,
    code_counter: &mut usize,
    on_copy_code: &CopyCodeCallback,
    on_code_context_menu: Option<&CodeBlockContextMenuCallback>,
) -> AnyElement {
    let mut container = div().w_full().flex().flex_col().gap(px(8.0));

    for (bi, block) in blocks.iter().enumerate() {
        match block {
            MdBlock::Heading { level, spans } => {
                let (font_size, lh, pt) = match level {
                    1 => (18.0, 26.0, 6.0),
                    2 => (15.5, 22.0, 5.0),
                    3 => (14.0, 20.0, 4.0),
                    _ => (13.0, 19.0, 3.0),
                };
                container = container.child(
                    div()
                        .w_full()
                        .pt(px(pt))
                        .text_size(px(font_size))
                        .line_height(px(lh))
                        .text_color(theme.ink_bright)
                        .child(render_inline_spans(
                            spans,
                            theme,
                            FontWeight::SEMIBOLD,
                            theme.ink_bright,
                        )),
                );
            }
            MdBlock::Paragraph(spans) => {
                container = container.child(
                    div()
                        .w_full()
                        .text_size(px(13.5))
                        .line_height(px(21.0))
                        .text_color(theme.ink_primary)
                        .child(render_inline_spans(
                            spans,
                            theme,
                            FontWeight::NORMAL,
                            theme.ink_primary,
                        )),
                );
            }
            MdBlock::BlockQuote(inner) => {
                let inner_el = render_block_slice(
                    &format!("{scope_id}-bq-{bi}"),
                    inner,
                    theme,
                    copied_key,
                    code_counter,
                    on_copy_code,
                    on_code_context_menu,
                );
                container = container.child(
                    div()
                        .w_full()
                        .pl(px(12.0))
                        .pr(px(8.0))
                        .py(px(6.0))
                        .rounded_r(px(RADIUS_2))
                        .bg(theme.faint)
                        .border_l_2()
                        .border_color(theme.pyrite)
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
                let is_copied = copied_key == Some(block_key.as_str());
                let lang_label = lang
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("text")
                    .to_string();
                let copy_key = block_key.clone();
                let copy_text = code.clone();
                let copy_cb = Arc::clone(on_copy_code);
                let menu_cb = on_code_context_menu.cloned();
                let menu_lang = lang.clone();
                let menu_code = code.clone();

                container = container.child(
                    div()
                        .w_full()
                        .rounded(px(RADIUS_SM))
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(if *unclosed {
                            theme.pyrite.alpha(0.5)
                        } else {
                            theme.grid_major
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
                        // Language header strip + 1-click Copy button
                        .child(
                            div()
                                .h(px(28.0))
                                .w_full()
                                .px(px(10.0))
                                .bg(theme.surface)
                                .border_b_1()
                                .border_color(theme.grid_minor)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(11.0))
                                                .text_color(theme.ink_muted)
                                                .child(lang_label),
                                        )
                                        .when(*unclosed, |row| {
                                            row.child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(RADIUS_2))
                                                    .bg(theme.tint_accent)
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(9.5))
                                                    .text_color(theme.pyrite)
                                                    .child("streaming"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("copy-code-{block_key}")))
                                        .h(px(22.0))
                                        .px(px(7.0))
                                        .rounded(px(RADIUS_2))
                                        .hover(|s| s.bg(theme.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(11.0))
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
                                            11.0,
                                            if is_copied {
                                                theme.ok
                                            } else {
                                                theme.ink_secondary
                                            },
                                        ))
                                        .child(if is_copied { "Copied" } else { "Copy" }),
                                ),
                        )
                        // Code body
                        .child(
                            div()
                                .id(SharedString::from(format!("code-scroll-{block_key}")))
                                .w_full()
                                .px(px(12.0))
                                .py(px(10.0))
                                .bg(theme.well)
                                .overflow_x_scroll()
                                .font_family(FONT_MONO)
                                .text_size(px(12.5))
                                .line_height(px(19.0))
                                .child(render_highlighted_code(code, lang.as_deref(), theme)),
                        ),
                );
            }
            MdBlock::List {
                ordered,
                start,
                items,
            } => {
                let mut list_col = div().w_full().flex().flex_col().gap(px(4.0)).pl(px(4.0));
                for (li, item) in items.iter().enumerate() {
                    let marker: AnyElement = if let Some(checked) = item.task_checked {
                        div()
                            .w(px(13.0))
                            .h(px(13.0))
                            .mt(px(4.0))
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
                            .when(checked, |b| b.child(icon(StudioIcon::Check, 9.0, theme.ok)))
                            .into_any_element()
                    } else if *ordered {
                        div()
                            .w(px(20.0))
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .text_size(px(12.0))
                            .text_color(theme.ink_muted)
                            .child(format!("{}.", start + li as u64))
                            .into_any_element()
                    } else {
                        div()
                            .w(px(14.0))
                            .flex_shrink_0()
                            .text_size(px(13.0))
                            .text_color(theme.pyrite)
                            .child("•")
                            .into_any_element()
                    };

                    let body = render_block_slice(
                        &format!("{scope_id}-li-{bi}-{li}"),
                        &item.blocks,
                        theme,
                        copied_key,
                        code_counter,
                        on_copy_code,
                        on_code_context_menu,
                    );

                    list_col = list_col.child(
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .gap(px(6.0))
                            .child(marker)
                            .child(div().flex_1().min_w_0().child(body)),
                    );
                }
                container = container.child(list_col);
            }
            MdBlock::Table { headers, rows } => {
                let mut table = div()
                    .w_full()
                    .rounded(px(RADIUS_SM))
                    .border_1()
                    .border_color(theme.grid_major)
                    .overflow_hidden()
                    .flex()
                    .flex_col();

                if !headers.is_empty() {
                    let mut hdr_row = div()
                        .w_full()
                        .bg(theme.elevated)
                        .border_b_1()
                        .border_color(theme.grid_major)
                        .flex()
                        .flex_row();
                    for cell in headers {
                        hdr_row = hdr_row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(10.0))
                                .py(px(6.0))
                                .text_size(px(12.0))
                                .text_color(theme.ink_bright)
                                .child(render_inline_spans(
                                    cell,
                                    theme,
                                    FontWeight::SEMIBOLD,
                                    theme.ink_bright,
                                )),
                        );
                    }
                    table = table.child(hdr_row);
                }

                for (ri, row) in rows.iter().enumerate() {
                    let is_last = ri + 1 == rows.len();
                    let mut r = div()
                        .w_full()
                        .bg(if ri % 2 == 0 {
                            theme.ground
                        } else {
                            theme.faint
                        })
                        .when(!is_last, |d| d.border_b_1().border_color(theme.grid_minor))
                        .flex()
                        .flex_row();
                    for cell in row {
                        r = r.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(10.0))
                                .py(px(6.0))
                                .text_size(px(12.0))
                                .text_color(theme.ink_primary)
                                .child(render_inline_spans(
                                    cell,
                                    theme,
                                    FontWeight::NORMAL,
                                    theme.ink_primary,
                                )),
                        );
                    }
                    table = table.child(r);
                }
                container = container.child(table);
            }
            MdBlock::Rule => {
                container =
                    container.child(div().w_full().h(px(1.0)).my(px(4.0)).bg(theme.grid_minor));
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
}
