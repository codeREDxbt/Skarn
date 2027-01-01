use super::*;

/// Strip optional trailing `:line` or `:line:col` suffixes (preserving Windows drive letters `C:\`).
pub fn strip_line_col_suffix(raw: &str) -> &str {
    let mut s = raw;
    for _ in 0..2 {
        if let Some((head, tail)) = s.rsplit_once(':') {
            if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) && head.len() > 1 {
                s = head;
                continue;
            }
        }
        break;
    }
    s
}

/// Active tab inside the Editor window's left sidebar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EditorLeftTab {
    #[default]
    Files,
    Changes,
}

/// Return the leaf filename from a slash- or backslash-delimited path.
pub fn leaf_filename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

/// Identifies a tab inside the Editor window's center workbench.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum EditorTabKind {
    File(BufferId),
    Diff {
        path: WorkspacePath,
        staged: bool,
    },
    Binary {
        path: WorkspacePath,
        size_bytes: u64,
        file_type: String,
    },
}

/// Human-readable file type label for binary preview cards.
pub fn binary_file_type_label(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "otf" => "OpenType font (.otf)",
        "ttf" => "TrueType font (.ttf)",
        "woff" => "WOFF font (.woff)",
        "woff2" => "WOFF2 font (.woff2)",
        "ico" => "Icon image (.ico)",
        "png" => "PNG image (.png)",
        "jpg" | "jpeg" => "JPEG image",
        "gif" => "GIF image (.gif)",
        "webp" => "WebP image (.webp)",
        "bmp" => "Bitmap image (.bmp)",
        "pdf" => "PDF document (.pdf)",
        "exe" => "Windows executable (.exe)",
        "dll" => "Dynamic library (.dll)",
        "so" => "Shared library (.so)",
        "dylib" => "Dynamic library (.dylib)",
        "lib" | "a" => "Static library",
        "pdb" => "Debug symbols (.pdb)",
        "wasm" => "WebAssembly module (.wasm)",
        "zip" => "ZIP archive (.zip)",
        "tar" | "gz" | "7z" => "Compressed archive",
        "mp3" | "wav" | "ogg" | "flac" => "Audio file",
        "mp4" | "mov" | "avi" | "webm" => "Video file",
        _ => "Binary file",
    }
}

/// Format byte sizes cleanly for binary file preview metadata.
pub fn format_file_size_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// Cached structured diff for a file (`skarn_git::FileDiff` + unified text fallback).
#[derive(Clone, Debug)]
pub struct ActiveDiffState {
    pub path: WorkspacePath,
    pub staged: bool,
    pub file_diff: skarn_git::FileDiff,
    pub fallback_unified: String,
}

/// Compute a minimal single `TextChange` (0-based line, UTF-16 column) converting `old` -> `new`.
pub fn compute_minimal_text_change(old: &str, new: &str) -> Option<TextChange> {
    if old == new {
        return None;
    }
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    let min_len = old_bytes.len().min(new_bytes.len());

    let mut prefix = 0usize;
    while prefix < min_len && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }

    let mut old_suffix = old_bytes.len();
    let mut new_suffix = new_bytes.len();
    while old_suffix > prefix
        && new_suffix > prefix
        && old_bytes[old_suffix - 1] == new_bytes[new_suffix - 1]
    {
        old_suffix -= 1;
        new_suffix -= 1;
    }
    while old_suffix < old_bytes.len() && !old.is_char_boundary(old_suffix) {
        old_suffix += 1;
        new_suffix += 1;
    }
    while new_suffix < new_bytes.len() && !new.is_char_boundary(new_suffix) {
        new_suffix += 1;
    }

    let start = byte_offset_to_text_position(old, prefix);
    let end = byte_offset_to_text_position(old, old_suffix);
    let replacement = new[prefix..new_suffix].to_string();
    Some(TextChange {
        start,
        end,
        replacement,
    })
}

fn byte_offset_to_text_position(text: &str, byte_offset: usize) -> TextPosition {
    let clamped = byte_offset.min(text.len());
    let slice = &text[..clamped];
    let line = slice.bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = slice.rfind('\n').map_or(0, |i| i + 1);
    let utf16_column = slice[line_start..].encode_utf16().count() as u32;
    TextPosition { line, utf16_column }
}

/// Apply a protocol `TextChange` list directly to a string for event hydration.
pub(super) fn apply_text_changes_to_string(base: &mut String, changes: &[TextChange]) {
    for change in changes {
        let start = text_position_to_byte_offset(base, change.start);
        let end = text_position_to_byte_offset(base, change.end);
        let (a, b) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        base.replace_range(a..b, &change.replacement);
    }
}

fn text_position_to_byte_offset(text: &str, pos: TextPosition) -> usize {
    let mut line = 0u32;
    let mut line_start = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if line == pos.line {
            break;
        }
        if b == b'\n' {
            line += 1;
            line_start = idx + 1;
        }
    }
    if line < pos.line {
        return text.len();
    }
    let rest = &text[line_start..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let line_str = &rest[..line_end];
    let mut utf16 = 0u32;
    for (byte_idx, ch) in line_str.char_indices() {
        if utf16 >= pos.utf16_column {
            return line_start + byte_idx;
        }
        utf16 += ch.len_utf16() as u32;
    }
    line_start + line_str.len()
}
