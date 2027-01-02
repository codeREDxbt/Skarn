use std::path::{Path, PathBuf};

use crate::chat_types::ToolResult;

use super::super::MAX_OUTPUT_BYTES;
use super::paths::{
    cap_output, de_verbatim, is_secret_path, path_or_policy_error, reject_secret, rel_display,
    resolve_rooted,
};

// -----------------------------------------------------------------------------
// Read tools (§17.1 — "none (read-only)")
// -----------------------------------------------------------------------------

/// §17.2 "Bounded I/O": a **full** read is ≤4MB — a larger file is refused,
/// and the error names the cap and the actual size. A read with
/// `start_line`/`end_line` streams only that window ([`read_line_slice`]),
/// so it is allowed past the cap; the returned slice is capped at this many
/// bytes too.
pub const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;

/// §17.1 `edit_file`: hits returned before the "show more" notice.
const MAX_SEARCH_HITS: usize = 200;

/// `read_file(path, start_line?, end_line?)` — runtime fs read, path
/// resolved against the workspace root (§17.1). `start_line` /
/// `end_line` are 1-based inclusive. A full read is capped at
/// [`MAX_READ_BYTES`]; a line-slice request may read a larger file because
/// only the requested window is streamed (and capped) — so the cap error's
/// "read a slice" advice is actually actionable.
pub(crate) fn read_file(
    root: &Path,
    id: &str,
    path: &str,
    start_line: Option<u64>,
    end_line: Option<u64>,
) -> ToolResult {
    let resolved = match resolve_rooted(root, path) {
        Ok(p) => p,
        Err(e) => return path_or_policy_error(id, e),
    };
    let rel = rel_display(root, &resolved);
    if let Err(message) = reject_secret(root, &resolved) {
        return ToolResult::policy_blocked(id, message);
    }

    let meta = match std::fs::metadata(&resolved) {
        Ok(m) => m,
        Err(e) => return ToolResult::error(id, format!("cannot read `{rel}`: {e}")),
    };
    if meta.is_dir() {
        return ToolResult::error(id, format!("`{rel}` is a directory (use list_dir)"));
    }
    // §17.2 guard: bounded reads. The cap applies to a full read; a slice
    // request on an oversize file is streamed instead of read whole.
    if meta.len() > MAX_READ_BYTES {
        if start_line.is_none() && end_line.is_none() {
            return ToolResult::error(
                id,
                format!(
                    "`{rel}` is {} bytes — over the 4MB read cap; read a slice with start_line/end_line instead",
                    meta.len()
                ),
            );
        }
        return read_line_slice(id, &rel, &resolved, meta.len(), start_line, end_line);
    }
    let bytes = match std::fs::read(&resolved) {
        Ok(b) => b,
        Err(e) => return ToolResult::error(id, format!("cannot read `{rel}`: {e}")),
    };
    let full = String::from_utf8_lossy(&bytes).into_owned();
    let lines: Vec<&str> = full.lines().collect();
    let total = lines.len() as u64;

    let start = start_line.unwrap_or(1).max(1);
    if start > total {
        return ToolResult::error(
            id,
            format!("`{rel}` has {total} lines — start_line {start} is past the end"),
        );
    }
    let end = end_line.map_or(total, |e| e.min(total));
    if end < start {
        return ToolResult::error(
            id,
            format!("invalid line range: end_line {end} < start_line {start}"),
        );
    }

    let slice: Vec<&str> = lines[(start - 1) as usize..end as usize].to_vec();
    ToolResult {
        id: id.to_owned(),
        ok: true,
        content: format!(
            "{} (lines {}-{} of {}, {} bytes)\n{}",
            rel,
            start,
            end,
            total,
            bytes.len(),
            slice.join("\n")
        ),
        policy_blocked: false,
    }
}

/// §17.2 bounded read of a file larger than [`MAX_READ_BYTES`]: stream it
/// line by line and keep only the `[start_line, end_line]` window. The
/// window text is capped at [`MAX_READ_BYTES`] (a single monster line is cut
/// on a char boundary with a visible notice), and the file is never held in
/// memory whole. The total line count still needs a full pass, but only
/// counters — not content — grow with the file.
fn read_line_slice(
    id: &str,
    rel: &str,
    resolved: &Path,
    file_len: u64,
    start_line: Option<u64>,
    end_line: Option<u64>,
) -> ToolResult {
    let file = match std::fs::File::open(resolved) {
        Ok(f) => f,
        Err(e) => return ToolResult::error(id, format!("cannot read `{rel}`: {e}")),
    };
    let mut reader = std::io::BufReader::new(file);
    let start = start_line.unwrap_or(1).max(1);
    let mut total: u64 = 0;
    let mut kept = String::new();
    let mut truncated = false;
    let mut buf: Vec<u8> = Vec::new();

    loop {
        buf.clear();
        // Bound each line read to MAX_READ_BYTES + 2 so a single multi-GB line
        // cannot allocate unbounded memory before the room check below.
        let line_cap = MAX_READ_BYTES.saturating_add(2);
        let n = match std::io::BufRead::read_until(
            &mut std::io::Read::take(&mut reader, line_cap),
            b'\n',
            &mut buf,
        ) {
            Ok(n) => n,
            Err(e) => return ToolResult::error(id, format!("cannot read `{rel}`: {e}")),
        };
        if n == 0 {
            break;
        }
        total += 1;
        // If the line was longer than `line_cap` without hitting '\n', discard
        // the rest of this line (bounded scratch) so line numbering stays accurate.
        if (n as u64) == line_cap && buf.last() != Some(&b'\n') {
            loop {
                match std::io::BufRead::fill_buf(&mut reader) {
                    Ok([]) => break,
                    Ok(chunk) => {
                        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                            std::io::BufRead::consume(&mut reader, pos + 1);
                            break;
                        }
                        let len = chunk.len();
                        std::io::BufRead::consume(&mut reader, len);
                    }
                    Err(e) => return ToolResult::error(id, format!("cannot read `{rel}`: {e}")),
                }
            }
        }
        if total < start || end_line.is_some_and(|end| total > end) || truncated {
            continue;
        }
        // `str::lines()` semantics: strip the line ending (`\n` or `\r\n`).
        let mut line: &[u8] = &buf;
        if let Some(rest) = line.strip_suffix(b"\n") {
            line = rest;
        }
        if let Some(rest) = line.strip_suffix(b"\r") {
            line = rest;
        }
        let text = String::from_utf8_lossy(line);
        let room = (MAX_READ_BYTES as usize).saturating_sub(kept.len());
        let sep = usize::from(!kept.is_empty());
        if sep + text.len() > room {
            if room > sep {
                if sep == 1 {
                    kept.push('\n');
                }
                let mut cut = room - sep;
                while cut > 0 && !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                kept.push_str(&text[..cut]);
            }
            truncated = true;
            continue;
        }
        if sep == 1 {
            kept.push('\n');
        }
        kept.push_str(&text);
    }

    if start > total {
        return ToolResult::error(
            id,
            format!("`{rel}` has {total} lines — start_line {start} is past the end"),
        );
    }
    let end = end_line.map_or(total, |e| e.min(total));
    if end < start {
        return ToolResult::error(
            id,
            format!("invalid line range: end_line {end} < start_line {start}"),
        );
    }
    let notice = if truncated {
        format!("\n[slice truncated at {}KB]", MAX_READ_BYTES / 1024)
    } else {
        String::new()
    };
    ToolResult {
        id: id.to_owned(),
        ok: true,
        content: format!(
            "{} (lines {}-{} of {}, {} bytes)\n{}{}",
            rel, start, end, total, file_len, kept, notice
        ),
        policy_blocked: false,
    }
}

/// `list_dir(path)` — the `skarn-fs` tree node for one directory (§17.1),
/// rendered one level deep. Entries hidden or `.gitignore`d are skipped
/// (the same walk the file-tree sidebar uses).
pub(crate) fn list_dir(root: &Path, id: &str, path: &str) -> ToolResult {
    let resolved = match resolve_rooted(root, path) {
        Ok(p) => p,
        Err(e) => return path_or_policy_error(id, e),
    };
    let rel = rel_display(root, &resolved);
    if let Err(message) = reject_secret(root, &resolved) {
        return ToolResult::policy_blocked(id, message);
    }
    if !resolved.is_dir() {
        return ToolResult::error(id, format!("`{rel}` is not a directory"));
    }
    // §17.1: the implementation is the skarn-fs tree node — gitignore and
    // hidden-entry semantics come with it.
    let node = skarn_fs::tree::build_tree(&resolved);
    let mut out = String::new();
    for child in &node.children {
        let child_rel = if child.path == resolved {
            child.name.clone()
        } else {
            rel_display(root, &child.path)
        };
        if is_secret_path(&child_rel) {
            continue;
        }
        out.push_str(&child_rel);
        if child.is_dir {
            out.push('/');
        }
        out.push('\n');
    }
    if node.truncated {
        out.push_str(&format!(
            "… (more than {} entries, truncated)\n",
            skarn_fs::tree::MAX_CHILDREN
        ));
    }
    let (capped, _) = cap_output(&out, MAX_OUTPUT_BYTES);
    ToolResult {
        id: id.to_owned(),
        ok: true,
        content: if capped.is_empty() {
            format!("`{rel}` is empty\n")
        } else {
            capped
        },
        policy_blocked: false,
    }
}

/// `fuzzy_find(query)` — `skarn_fs::fuzzy_find` over the workspace's
/// files (§17.1), rendered as workspace-relative paths.
pub(crate) fn fuzzy_find(root: &Path, id: &str, query: &str) -> ToolResult {
    if query.trim().is_empty() {
        return ToolResult::error(id, "query must not be empty");
    }
    let tree = skarn_fs::tree::build_tree(root);
    let mut items: Vec<(PathBuf, String)> = Vec::new();
    collect_files(&tree, root, &mut items);
    items.retain(|(path, _)| !is_secret_path(&path.to_string_lossy()));
    let matches = skarn_fs::fuzzy::fuzzy_find(query, &items);
    if matches.is_empty() {
        // No match is a (successful) empty answer, not a tool error.
        return ToolResult {
            id: id.to_owned(),
            ok: true,
            content: format!("no files match `{query}`"),
            policy_blocked: false,
        };
    }
    let mut out = String::new();
    for m in &matches {
        out.push_str(&m.path.to_string_lossy().replace('\\', "/"));
        out.push('\n');
    }
    let (capped, _) = cap_output(&out, MAX_OUTPUT_BYTES);
    ToolResult {
        id: id.to_owned(),
        ok: true,
        content: format!("{} match(es)\n{}", matches.len(), capped),
        policy_blocked: false,
    }
}

/// Collect the tree's files as fuzzy candidates: `(path, parent tag)`
/// (the tag is the Ctrl+P palette's right column — the parent directory).
fn collect_files(
    node: &skarn_fs::tree::FileTreeNode,
    root: &Path,
    out: &mut Vec<(PathBuf, String)>,
) {
    for child in &node.children {
        if child.is_dir {
            collect_files(child, root, out);
        } else {
            let rel = rel_display(root, &child.path);
            let tag = child
                .path
                .parent()
                .map(|p| rel_display(root, p))
                .unwrap_or_default();
            out.push((PathBuf::from(rel), tag));
        }
    }
}

/// `search_files(query)` — `skarn_fs::search_in_files` (ripgrep when on
/// PATH, else the built-in scanner) over the workspace (§17.1), rendered
/// as `path:line: text` hits.
pub(crate) fn search_files(root: &Path, id: &str, query: &str) -> ToolResult {
    if query.is_empty() {
        return ToolResult::error(id, "query must not be empty");
    }
    let q = skarn_fs::search::SearchQuery::new(query);
    let hits = match skarn_fs::search::search_in_files(&de_verbatim(root), &q) {
        Ok(h) => h,
        Err(e) => return ToolResult::error(id, format!("search failed: {e}")),
    };
    if hits.is_empty() {
        // No hits is a (successful) empty answer, not a tool error.
        return ToolResult {
            id: id.to_owned(),
            ok: true,
            content: format!("no matches for `{query}`"),
            policy_blocked: false,
        };
    }
    let hits: Vec<_> = hits
        .into_iter()
        .filter(|hit| {
            let path = std::fs::canonicalize(&hit.path).unwrap_or_else(|_| hit.path.clone());
            !is_secret_path(&rel_display(root, &path))
                && !is_secret_path(&rel_display(root, &hit.path))
        })
        .collect();
    let total = hits.len();
    let mut out = String::new();
    for hit in hits.iter().take(MAX_SEARCH_HITS) {
        out.push_str(&format!(
            "{}:{}: {}\n",
            rel_display(root, &hit.path),
            hit.line_number,
            hit.line_text.trim_end()
        ));
    }
    if total > MAX_SEARCH_HITS {
        out.push_str(&format!(
            "… (showing the first {MAX_SEARCH_HITS} of {total} matches)\n"
        ));
    }
    let (capped, _) = cap_output(&out, MAX_OUTPUT_BYTES);
    ToolResult {
        id: id.to_owned(),
        ok: true,
        content: format!("{total} match(es)\n{capped}"),
        policy_blocked: false,
    }
}
