use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use gpui::TextRun;

use crate::theme::{StudioTheme, ThemeVariant};

use super::parser::{mark_last_code_block_unclosed, parse_markdown};
use super::syntax::compute_highlighted_code_runs;
use super::MdBlock;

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
    #[cfg(test)]
    pub hash: u64,
    pub blocks: Vec<MdBlock>,
    /// Pre-highlighted `TextRun` vectors indexed in DFS traversal order of `MdBlock::CodeBlock`.
    pub highlighted_runs: Vec<Vec<TextRun>>,
    #[cfg(test)]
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
    #[cfg(test)]
    pub reused_prefix_count: usize,
    #[cfg(test)]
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
            #[cfg(test)]
            hash,
            blocks: parsed_blocks,
            highlighted_runs,
            #[cfg(test)]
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
                #[cfg(test)]
                reused_prefix_count: 0,
                #[cfg(test)]
                parsed_tail_count: 0,
            };
        }
        let raw_blocks = split_top_level_blocks(markdown);
        let mut out = Vec::with_capacity(raw_blocks.len());
        #[cfg(test)]
        let mut reused_prefix_count = 0usize;
        #[cfg(test)]
        let mut parsed_tail_count = 0usize;
        #[cfg(test)]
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
                #[cfg(test)]
                if still_in_prefix {
                    reused_prefix_count += 1;
                }
                out.push(Arc::clone(cached));
                continue;
            }

            #[cfg(test)]
            {
                still_in_prefix = false;
                parsed_tail_count += 1;
            }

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
                #[cfg(test)]
                hash,
                blocks: parsed_blocks,
                highlighted_runs,
                #[cfg(test)]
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
            #[cfg(test)]
            reused_prefix_count,
            #[cfg(test)]
            parsed_tail_count,
        }
    }
}
