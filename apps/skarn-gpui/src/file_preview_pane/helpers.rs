use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::diff_view::DiffRow;
use crate::media_preview::is_pdf_path;
use crate::runtime_bridge::{FilePreviewMode, InspectorTab, RuntimeBridge};

const MAX_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;

/// Extract leaf filename and dimmed directory prefix from a workspace-relative path.
pub fn split_leaf_and_dir(rel_path: &str) -> (&str, Option<&str>) {
    let norm = rel_path.replace('\\', "/");
    if let Some((dir, leaf)) = rel_path.rsplit_once(['/', '\\']) {
        if !dir.is_empty() && !leaf.is_empty() {
            return (leaf, Some(dir));
        }
    }
    let _ = norm;
    (rel_path, None)
}

/// Detect Markdown files for rich GFM reading preview.
pub fn is_markdown_path(path: &str, inline_lang: Option<&str>) -> bool {
    if let Some(lang) = inline_lang {
        if matches!(
            lang.to_ascii_lowercase().as_str(),
            "md" | "markdown" | "mdx"
        ) {
            return true;
        }
    }
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".mdx") || lower.ends_with(".markdown")
}

/// Infer syntax highlighter language tag from a filename extension.
pub fn language_for_path(path: &str, inline_lang: Option<&str>) -> Option<&'static str> {
    if let Some(lang) = inline_lang {
        let lower = lang.trim().to_ascii_lowercase();
        return match lower.as_str() {
            "rs" | "rust" => Some("rust"),
            "ts" | "tsx" | "typescript" => Some("typescript"),
            "js" | "jsx" | "javascript" | "mjs" | "cjs" => Some("javascript"),
            "json" | "jsonc" => Some("json"),
            "toml" => Some("toml"),
            "yaml" | "yml" => Some("yaml"),
            "py" | "python" => Some("python"),
            "sh" | "bash" | "zsh" | "shell" => Some("bash"),
            "ps1" | "powershell" => Some("powershell"),
            "css" | "scss" => Some("css"),
            "html" | "htm" | "xml" | "svg" => Some("html"),
            "sql" => Some("sql"),
            "md" | "markdown" | "mdx" => Some("markdown"),
            "go" => Some("go"),
            _ => None,
        };
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    match ext.as_str() {
        "rs" => Some("rust"),
        "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "json" | "jsonc" => Some("json"),
        "toml" => Some("toml"),
        "yaml" | "yml" => Some("yaml"),
        "py" => Some("python"),
        "sh" | "bash" | "zsh" => Some("bash"),
        "ps1" | "psm1" => Some("powershell"),
        "css" | "scss" => Some("css"),
        "html" | "htm" | "xml" | "svg" => Some("html"),
        "sql" => Some("sql"),
        "md" | "mdx" | "markdown" => Some("markdown"),
        "go" => Some("go"),
        _ => None,
    }
}

/// Safely resolve and read a workspace-relative file inside `ws_root`.
/// Rejects path traversal and symlink escapes outside the canonicalized workspace root.
pub fn read_workspace_file_safe(
    ws_root: &str,
    rel_path: &str,
) -> Result<(PathBuf, String, Option<SystemTime>, u64), String> {
    let root_canon =
        std::fs::canonicalize(ws_root).map_err(|e| format!("Workspace root unavailable: {e}"))?;
    let candidate = root_canon.join(rel_path);
    let target_canon =
        std::fs::canonicalize(&candidate).map_err(|e| format!("Could not open {rel_path}: {e}"))?;
    if !target_canon.starts_with(&root_canon) {
        return Err("Blocked path outside active workspace root.".to_string());
    }
    let meta = std::fs::metadata(&target_canon)
        .map_err(|e| format!("Could not read metadata for {rel_path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{rel_path} is not a regular file."));
    }
    let len = meta.len();
    if len > MAX_PREVIEW_BYTES {
        return Err(format!(
            "File is too large for inline preview ({:.1} MB). Open it in the Editor.",
            len as f64 / (1024.0 * 1024.0)
        ));
    }
    let bytes =
        std::fs::read(&target_canon).map_err(|e| format!("Failed reading {rel_path}: {e}"))?;
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return Err("Binary file cannot be previewed as text.".to_string());
    }
    let content =
        String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8 text.".to_string())?;
    let mtime = meta.modified().ok();
    Ok((target_canon, content, mtime, len))
}

/// Extract 1-based line numbers added in the current diff for subtle preview gutter markers.
pub fn added_lines_from_diff(rows: &[DiffRow]) -> HashSet<u32> {
    rows.iter()
        .filter_map(|row| match row {
            DiffRow::Line {
                origin: '+',
                new_no: Some(n),
                ..
            } => Some(*n),
            _ => None,
        })
        .collect()
}

#[derive(Clone, Debug)]
pub(super) struct BinaryPreviewMeta {
    pub(super) file_name: String,
    pub(super) file_type: String,
    pub(super) size_bytes: u64,
    pub(super) abs_path: PathBuf,
}

pub(super) fn resolve_workspace_media_path(
    ws_root: &str,
    rel_path: &str,
) -> Result<(PathBuf, u64, Option<SystemTime>), String> {
    let root_canon =
        std::fs::canonicalize(ws_root).map_err(|e| format!("Workspace root unavailable: {e}"))?;
    let candidate = root_canon.join(rel_path);
    let target_canon =
        std::fs::canonicalize(&candidate).map_err(|e| format!("Could not open {rel_path}: {e}"))?;
    if !target_canon.starts_with(&root_canon) {
        return Err("Blocked path outside active workspace root.".to_string());
    }
    let meta = std::fs::metadata(&target_canon)
        .map_err(|e| format!("Could not read metadata for {rel_path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{rel_path} is not a regular file."));
    }
    Ok((target_canon, meta.len(), meta.modified().ok()))
}

pub(super) fn pdf_slot_visible(b: &RuntimeBridge) -> bool {
    b.inspector_open
        && !b.inspector_overview_mode
        && b.inspector_tab == InspectorTab::Files
        && !b.settings_open
        && !b.command_palette_open
        && !b.quick_open_visible
        && !b.overview_popover_open
        && b.file_preview.as_ref().is_some_and(|fp| {
            fp.inline_content.is_none()
                && fp.mode == FilePreviewMode::Preview
                && is_pdf_path(&fp.rel_path)
        })
}
