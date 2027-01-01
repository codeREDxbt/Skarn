use std::path::Path;
use std::time::Instant;

use ignore::WalkBuilder;
use regex::Regex;

use super::types::{MatchSpan, SearchCancel, SearchError, SearchHit, SearchQuery};
use super::{
    MAX_HITS, MAX_HIT_LINE_CHARS, MAX_SCANNED_BYTES, MAX_SCANNED_FILE_BYTES,
    MAX_SCANNED_LINE_BYTES, MAX_TOTAL_HIT_BYTES,
};

// -----------------------------------------------------------------------------
// The built-in scanner (rg absent)
// -----------------------------------------------------------------------------

/// Line-scan the whole tree under `root` with the `ignore` walker.
///
/// The walker mirrors [`crate::tree::build_tree`]: hidden entries and
/// `.gitignore`/`.ignore` rules are respected (with `require_git(false)`
/// so a plain folder behaves like a workspace). Files are streamed line by
/// line up to [`MAX_SCANNED_FILE_BYTES`], the scan stops after
/// [`MAX_SCANNED_BYTES`] or [`super::SEARCH_DEADLINE`], and a NUL byte marks
/// the file binary (its already-collected hits are retracted, like `rg` skips
/// it).
///
/// `spans_for_line` is the engine: [`find_matches`] for literal queries,
/// [`find_regex_matches`] for regex ones.
pub(super) fn scan_builtin_bounded(
    root: &Path,
    mut spans_for_line: impl FnMut(&str) -> Vec<MatchSpan>,
    cancel: &SearchCancel,
    deadline: Instant,
    byte_budget: u64,
) -> Result<Vec<SearchHit>, SearchError> {
    let mut hits: Vec<SearchHit> = Vec::new();
    let mut total_bytes = 0usize;
    let mut scanned = 0u64;
    let walker = WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .require_git(false)
        .ignore(true)
        .build();

    'files: for entry in walker.flatten() {
        if cancel.is_cancelled() {
            return Err(SearchError::Cancelled);
        }
        if hits.len() >= MAX_HITS
            || total_bytes >= MAX_TOTAL_HIT_BYTES
            || scanned >= byte_budget
            || Instant::now() >= deadline
        {
            break;
        }
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        // A single multi-GB artefact is never editor text; skip it instead of
        // streaming it for minutes (rg applies the same policy).
        if std::fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_SCANNED_FILE_BYTES) {
            continue;
        }
        let Ok(file) = std::fs::File::open(path) else {
            continue; // unreadable (locked, permissions): skip, not fail
        };
        let first_hit = hits.len();
        let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
        let mut line_bytes = Vec::new();
        let mut line_number = 0usize;
        loop {
            if cancel.is_cancelled() {
                return Err(SearchError::Cancelled);
            }
            if Instant::now() >= deadline || scanned >= byte_budget {
                break 'files;
            }
            match read_bounded_line(&mut reader, &mut line_bytes, MAX_SCANNED_LINE_BYTES) {
                Ok(None) => break,
                Ok(Some(overflow)) => {
                    scanned = scanned.saturating_add(line_bytes.len() as u64 + 1);
                    // An over-long line is not represented as a hit; keep
                    // scanning the rest of the file (huge generated files
                    // must not disappear).
                    if overflow {
                        line_number += 1;
                        continue;
                    }
                }
                Err(_) => break, // read error: the rest of this file is unknown
            }
            scanned = scanned.saturating_add(line_bytes.len() as u64 + 1);
            if line_bytes.contains(&0) {
                hits.truncate(first_hit); // binary: retract this file's hits
                continue 'files;
            }
            let text = String::from_utf8_lossy(&line_bytes);
            let line = text.trim_end_matches(['\r', '\n']);
            line_number += 1;
            let spans = spans_for_line(line);
            if !spans.is_empty() {
                let hit = bounded_hit(SearchHit {
                    path: path.to_path_buf(),
                    line_number,
                    line_text: line.to_owned(),
                    spans,
                });
                total_bytes = total_bytes.saturating_add(hit.line_text.len());
                hits.push(hit);
                if hits.len() >= MAX_HITS || total_bytes >= MAX_TOTAL_HIT_BYTES {
                    break;
                }
            }
        }
    }
    Ok(hits)
}

/// Truncate an over-long hit line to [`MAX_HIT_LINE_CHARS`] and drop spans
/// that no longer fit. Minified bundles are one multi-MB line; keeping ten
/// thousand of those is what made a search balloon memory.
pub(super) fn bounded_hit(mut hit: SearchHit) -> SearchHit {
    if hit.line_text.len() > MAX_HIT_LINE_CHARS {
        let cut = hit
            .line_text
            .char_indices()
            .nth(MAX_HIT_LINE_CHARS)
            .map(|(offset, _)| offset)
            .unwrap_or(hit.line_text.len());
        hit.line_text.truncate(cut);
        hit.spans.retain(|span| span.end <= MAX_HIT_LINE_CHARS);
    }
    hit
}

/// Read one newline-terminated line into `buf`, never keeping more than
/// `limit` bytes. Returns `None` at end of input, `Some(true)` when the
/// line exceeded the limit (it was consumed and dropped), and
/// `Some(false)` for a stored line. The line may be returned without its
/// trailing newline at end of file; callers trim `\r\n` themselves.
pub(super) fn read_bounded_line<R: std::io::BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<Option<bool>> {
    buf.clear();
    let mut overflow = false;
    let mut saw_any = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if saw_any { Some(overflow) } else { None });
        }
        let take = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if !overflow {
            if buf.len().saturating_add(take) > limit {
                overflow = true;
                buf.clear();
                buf.shrink_to(64 * 1024);
            } else {
                buf.extend_from_slice(&available[..take]);
            }
        }
        let ended = available
            .get(take.saturating_sub(1))
            .is_some_and(|byte| *byte == b'\n');
        reader.consume(take);
        saw_any = true;
        if ended {
            return Ok(Some(overflow));
        }
    }
}

/// The literal built-in engine with cancellation and the search deadline.
pub(super) fn search_builtin_with(
    root: &Path,
    query: &SearchQuery,
    cancel: &SearchCancel,
    deadline: Instant,
) -> Result<Vec<SearchHit>, SearchError> {
    let needle: Vec<char> = if query.case_sensitive {
        query.pattern.chars().collect()
    } else {
        query.pattern.chars().map(fold_char).collect()
    };
    if needle.is_empty() {
        return Ok(Vec::new());
    }
    scan_builtin_bounded(
        root,
        |line| find_matches(line, &needle, query.case_sensitive, query.whole_word),
        cancel,
        deadline,
        MAX_SCANNED_BYTES,
    )
}

/// Single-char case fold that preserves char count (and therefore column
/// indices): a char lowercases to exactly one char, or stays itself.
/// Multi-char expansions (`İ` → `i̇`) are left unfolded — matching them
/// case-insensitively is out of Lite scope.
pub(super) fn fold_char(c: char) -> char {
    let mut folded = c.to_lowercase();
    let first = folded.next().unwrap_or(c);
    if folded.next().is_none() {
        first
    } else {
        c
    }
}

/// Word characters for the `word` toggle: alphanumeric plus `_` (the same
/// class a regex `\w` uses).
pub(super) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Find every occurrence of `needle` in `line`, returning half-open char
/// spans. `needle` must already carry the caller's case folding; pass the
/// original `case_sensitive` flag so an unfolded needle still matches
/// exactly.
pub(super) fn find_matches(
    line: &str,
    needle: &[char],
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<MatchSpan> {
    let haystack: Vec<char> = if case_sensitive {
        line.chars().collect()
    } else {
        line.chars().map(fold_char).collect()
    };
    let needle_len = needle.len();
    if needle_len == 0 || haystack.len() < needle_len {
        return Vec::new();
    }

    let mut spans = Vec::new();
    let mut at = 0;
    while at + needle_len <= haystack.len() {
        if &haystack[at..at + needle_len] == needle {
            // A boundary applies only at edges that are word characters, so
            // literal and regex whole-word searches agree for patterns such
            // as `@foo`, `C++`, and `->`.
            let start_ok = !whole_word
                || !is_word_char(needle[0])
                || at == 0
                || !is_word_char(haystack[at - 1]);
            let end_ok = !whole_word
                || !is_word_char(needle[needle_len - 1])
                || at + needle_len == haystack.len()
                || !is_word_char(haystack[at + needle_len]);
            let boundary_ok = start_ok && end_ok;
            if boundary_ok {
                spans.push(MatchSpan {
                    start: at,
                    end: at + needle_len,
                });
                at += needle_len;
            } else {
                at += 1;
            }
        } else {
            at += 1;
        }
    }
    spans
}

/// Every non-empty match of `regex` in `line`, as half-open char columns.
pub(super) fn find_regex_matches(line: &str, regex: &Regex) -> Vec<MatchSpan> {
    let mut spans = Vec::new();
    for found in regex.find_iter(line) {
        if found.start() == found.end() {
            continue; // zero-width match: nothing to highlight
        }
        let (Some(start), Some(end)) = (
            byte_to_char(line, found.start()),
            byte_to_char(line, found.end()),
        ) else {
            continue;
        };
        spans.push(MatchSpan { start, end });
    }
    spans
}

/// Convert a byte offset in `line` to a char index; `None` when the
/// offset is out of bounds or lands mid-char.
pub(super) fn byte_to_char(line: &str, byte: usize) -> Option<usize> {
    if byte > line.len() {
        return None;
    }
    let mut chars = 0;
    for (offset, _) in line.char_indices() {
        match offset.cmp(&byte) {
            std::cmp::Ordering::Equal => return Some(chars),
            std::cmp::Ordering::Greater => return None, // mid-char boundary
            std::cmp::Ordering::Less => chars += 1,
        }
    }
    (byte == line.len()).then_some(chars)
}
