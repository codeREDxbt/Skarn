//! Studio v3 Readable File Preview Pane (`Preview | Diff`) for the Right Inspector.
//!
//! Opens beside the chat whenever the user clicks an agent-edited file pill,
//! a file in `Changes` / `Files`, or `Open in Preview` from a context menu:
//! - Header bar: Back, leaf filename + dimmed relative path, `+N -M` change badge
//!   (`CommitMono` `tnum`), segmented `Preview | Diff` toggle, `Copy Path`,
//!   `Copy Content`, and 1-click `Open in Editor`.
//! - `Preview` view:
//!   - Markdown (`.md` / `.mdx`): rich formatted GFM via `markdown.rs`.
//!   - Source / config files: virtualized `uniform_list` syntax-highlighted lines
//!     with right-aligned `CommitMono` `tnum` line numbers and subtle left gutter
//!     markers highlighting lines added/modified in the current turn.
//! - `Diff` view: switches seamlessly to `diff_view::render_diff_rows_only` without
//!   losing panel state or scroll position.
//! - Auto-refreshes live when the agent edits the currently previewed file on disk.

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use gpui::{
    canvas, div, prelude::*, px, uniform_list, AnyElement, ClipboardItem, Context, FontWeight,
    Render, StyledText, Task, TextRun, Window,
};

use crate::diff_view::{flatten_file_diff, parse_unified_diff, render_diff_rows_only, DiffRow};
use crate::image_preview_window::open_image_preview_window;
use crate::markdown::{
    parse_markdown, render_markdown_blocks, syntax_color, tokenize_code_line, CopyCodeCallback,
    MdBlock,
};
use crate::media_preview::{
    drop_render_image, is_image_preview_path, is_pdf_path, load_decoded_image_from_path,
    render_binary_or_pdf_card, render_inline_image_surface, BoundedMediaImageCache,
    DecodedMediaImage, PdfWebViewHost, PREVIEW_IMAGE_CACHE_CAPACITY, PREVIEW_MAX_EDGE_PX,
};
use crate::open_or_focus_editor_window;
use crate::runtime_bridge::{
    binary_file_type_label, format_file_size_bytes, FilePreviewMode, FilePreviewState,
    InspectorTab, RuntimeBridge,
};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3,
    SPACE_4, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::toasts::ToastTone;
use crate::ui::{
    context_menu::{open_file_externally, reveal_in_file_explorer},
    icon, ButtonVariant, StudioButton, StudioEmptyState, StudioIcon, ICON_SM,
};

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
struct BinaryPreviewMeta {
    file_name: String,
    file_type: String,
    size_bytes: u64,
    abs_path: PathBuf,
}

fn resolve_workspace_media_path(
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

fn pdf_slot_visible(b: &RuntimeBridge) -> bool {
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

pub struct FilePreviewPaneView {
    bridge: gpui::Entity<RuntimeBridge>,
    loaded_key: Option<(String, bool, bool)>, // (rel_path, staged, is_inline)
    loaded_revision: u64,
    loaded_tree_revision: Option<u64>,
    last_mtime: Option<SystemTime>,
    last_len: u64,
    content: String,
    lines: Vec<String>,
    md_blocks: Vec<MdBlock>,
    is_markdown: bool,
    language: Option<&'static str>,
    binary_meta: Option<BinaryPreviewMeta>,
    image_preview: Option<(PathBuf, DecodedMediaImage)>,
    image_cache: BoundedMediaImageCache<DecodedMediaImage>,
    image_cache_scope: (Option<String>, Option<String>),
    image_loading: bool,
    image_load_gen: u64,
    pdf_meta: Option<BinaryPreviewMeta>,
    pdf_host: Option<PdfWebViewHost>,
    last_pdf_rect: Option<(f32, f32, f32, f32)>,
    pdf_init_error: Option<String>,
    load_error: Option<String>,
    added_lines: HashSet<u32>,
    copied_key: Option<String>,
    _image_load_task: Task<()>,
    _copy_reset_task: Task<()>,
    last_observer_key: u64,
}

impl FilePreviewPaneView {
    pub fn new(bridge: gpui::Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let initial_key = bridge.read(cx).file_preview_observer_key();
        cx.observe(&bridge, |this, b, cx| {
            let (key, show_pdf) = b.read_with(cx, |br, _| {
                (br.file_preview_observer_key(), pdf_slot_visible(br))
            });
            if !show_pdf && this.pdf_host.is_some() {
                this.pdf_host = None;
                this.last_pdf_rect = None;
            }
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            this.sync_from_bridge(false, cx);
            cx.notify();
        })
        .detach();
        let mut view = Self {
            bridge,
            loaded_key: None,
            loaded_revision: 0,
            loaded_tree_revision: None,
            last_mtime: None,
            last_len: 0,
            content: String::new(),
            lines: Vec::new(),
            md_blocks: Vec::new(),
            is_markdown: false,
            language: None,
            binary_meta: None,
            image_preview: None,
            image_cache: BoundedMediaImageCache::new(PREVIEW_IMAGE_CACHE_CAPACITY),
            image_cache_scope: (None, None),
            image_loading: false,
            image_load_gen: 0,
            pdf_meta: None,
            pdf_host: None,
            last_pdf_rect: None,
            pdf_init_error: None,
            load_error: None,
            added_lines: HashSet::new(),
            copied_key: None,
            _image_load_task: Task::ready(()),
            _copy_reset_task: Task::ready(()),
            last_observer_key: initial_key,
        };
        view.sync_from_bridge(true, cx);
        view
    }

    fn ensure_pdf_host_for_slot(
        &mut self,
        abs_path: &Path,
        slot: (f32, f32, f32, f32),
        window: &mut Window,
    ) {
        if self.pdf_init_error.is_some() {
            return;
        }
        if let Some(host) = &self.pdf_host {
            if host.abs_path == abs_path {
                let changed = self.last_pdf_rect.is_none_or(|prev| {
                    (slot.0 - prev.0).abs() >= 1.5
                        || (slot.1 - prev.1).abs() >= 1.5
                        || (slot.2 - prev.2).abs() >= 1.5
                        || (slot.3 - prev.3).abs() >= 1.5
                });
                if changed {
                    host.set_bounds(slot);
                    self.last_pdf_rect = Some(slot);
                }
                return;
            }
            self.pdf_host = None;
            self.last_pdf_rect = None;
        }
        match PdfWebViewHost::create(window, abs_path, slot) {
            Ok(host) => {
                self.last_pdf_rect = Some(slot);
                self.pdf_host = Some(host);
            }
            Err(err) => {
                self.pdf_init_error = Some(err);
            }
        }
    }

    /// Force-reload the currently previewed file from disk and refresh added-line markers.
    #[allow(dead_code)]
    pub fn refresh_from_disk(&mut self, cx: &mut Context<Self>) {
        self.sync_from_bridge(true, cx);
        cx.notify();
    }

    #[cfg(test)]
    pub fn loaded_content(&self) -> &str {
        &self.content
    }

    #[cfg(test)]
    pub fn loaded_is_markdown(&self) -> bool {
        self.is_markdown
    }

    fn copy_with_feedback(
        &mut self,
        key: String,
        text: String,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied_key = Some(key);
        let msg = label.to_string();
        self.bridge.update(cx, |b, cx| {
            b.push_toast(ToastTone::Info, msg, None, None, cx);
        });
        self._copy_reset_task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1400))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.copied_key = None;
                cx.notify();
            });
        });
        cx.notify();
    }

    fn drop_active_image(&mut self, cx: &mut Context<Self>) {
        if let Some((_, old)) = self.image_preview.take() {
            drop_render_image(old.render_image, cx);
        }
    }

    fn clear_image_cache(&mut self, cx: &mut Context<Self>) {
        self.drop_active_image(cx);
        for (_, old) in self.image_cache.clear() {
            drop_render_image(old.render_image, cx);
        }
    }

    fn sync_from_bridge(&mut self, force: bool, cx: &mut Context<Self>) {
        let (preview, ws_root, session_id, rev, tree_rev, diff_rows) =
            self.bridge.read_with(cx, |b, _| {
                let preview = b.file_preview.clone();
                let ws_root = b.active_effective_workspace_root().map(|s| s.to_string());
                let session_id = b.active_session_id.as_ref().map(|s| s.as_str().to_string());
                let rev = b.file_preview_revision;
                let tree_rev = b.file_tree_revision;
                let rows = preview
                    .as_ref()
                    .filter(|fp| fp.inline_content.is_none())
                    .and_then(|fp| b.diff_for(&fp.rel_path, fp.staged))
                    .map(|d| {
                        if !d.file_diff.is_empty() || d.file_diff.truncated {
                            flatten_file_diff(&d.file_diff)
                        } else {
                            parse_unified_diff(&d.fallback_unified)
                        }
                    })
                    .unwrap_or_default();
                (preview, ws_root, session_id, rev, tree_rev, rows)
            });

        let next_scope = (ws_root.clone(), session_id);
        if self.image_cache_scope != next_scope {
            self.image_cache_scope = next_scope;
            self.clear_image_cache(cx);
        }

        let Some(fp) = preview else {
            self.loaded_key = None;
            self.content.clear();
            self.lines.clear();
            self.md_blocks.clear();
            self.added_lines.clear();
            self.binary_meta = None;
            self.clear_image_cache(cx);
            self.image_loading = false;
            self.image_load_gen = self.image_load_gen.wrapping_add(1);
            self._image_load_task = Task::ready(());
            self.pdf_meta = None;
            self.pdf_host = None;
            self.last_pdf_rect = None;
            self.pdf_init_error = None;
            self.load_error = None;
            return;
        };

        let is_inline = fp.inline_content.is_some();
        let next_key = (fp.rel_path.clone(), fp.staged, is_inline);
        let key_changed = self.loaded_key.as_ref() != Some(&next_key);
        let rev_changed = self.loaded_revision != rev;
        let tree_rev_changed = self.loaded_tree_revision != Some(tree_rev);

        // Skip synchronous filesystem canonicalize/metadata calls on unrelated streaming
        // bridge notifications; probe disk only when key, preview revision, tree revision,
        // or explicit refresh changes.
        if !force && !key_changed && !rev_changed && !tree_rev_changed {
            return;
        }

        if !is_inline {
            self.added_lines = added_lines_from_diff(&diff_rows);
        } else {
            self.added_lines.clear();
        }

        if let Some(inline) = fp.inline_content {
            if force || key_changed || rev_changed {
                let is_md = is_markdown_path(&fp.rel_path, fp.inline_lang.as_deref());
                let lang = language_for_path(&fp.rel_path, fp.inline_lang.as_deref());
                self.is_markdown = is_md;
                self.language = lang;
                self.md_blocks = if is_md {
                    parse_markdown(&inline)
                } else {
                    Vec::new()
                };
                self.lines = inline.split('\n').map(|s| s.to_string()).collect();
                self.content = inline;
                self.binary_meta = None;
                self.clear_image_cache(cx);
                self.image_loading = false;
                self.pdf_meta = None;
                self.pdf_host = None;
                self.last_pdf_rect = None;
                self.pdf_init_error = None;
                self.load_error = None;
                self.loaded_key = Some(next_key);
                self.loaded_revision = rev;
                self.last_mtime = None;
                self.last_len = 0;
            }
            return;
        }

        let Some(root) = ws_root else {
            self.binary_meta = None;
            self.clear_image_cache(cx);
            self.image_loading = false;
            self.pdf_meta = None;
            self.pdf_host = None;
            self.last_pdf_rect = None;
            self.pdf_init_error = None;
            self.load_error = Some("Open a workspace folder to preview files from disk.".into());
            self.loaded_key = Some(next_key);
            self.loaded_revision = rev;
            return;
        };

        // Live mtime check so external agent edits immediately refresh the open preview.
        let disk_meta = std::fs::canonicalize(&root).ok().and_then(|r| {
            let target = std::fs::canonicalize(r.join(&fp.rel_path)).ok()?;
            if !target.starts_with(&r) {
                return None;
            }
            std::fs::metadata(target).ok()
        });
        let cur_mtime = disk_meta.as_ref().and_then(|m| m.modified().ok());
        let cur_len = disk_meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let disk_changed = cur_mtime != self.last_mtime || cur_len != self.last_len;

        if !force && !key_changed && !rev_changed && !disk_changed {
            return;
        }

        self.loaded_key = Some(next_key);
        self.loaded_revision = rev;
        self.loaded_tree_revision = Some(tree_rev);

        // Handle PDFs and raster images directly without the 2 MB text-preview cap.
        if is_pdf_path(&fp.rel_path) {
            self.content.clear();
            self.lines.clear();
            self.md_blocks.clear();
            self.binary_meta = None;
            self.clear_image_cache(cx);
            self.image_loading = false;
            self.image_load_gen = self.image_load_gen.wrapping_add(1);
            self._image_load_task = Task::ready(());
            self.pdf_host = None;
            self.last_pdf_rect = None;
            self.pdf_init_error = None;
            match resolve_workspace_media_path(&root, &fp.rel_path) {
                Ok((abs_path, size_bytes, mtime)) => {
                    let (leaf, _) = split_leaf_and_dir(&fp.rel_path);
                    self.pdf_meta = Some(BinaryPreviewMeta {
                        file_name: leaf.to_string(),
                        file_type: binary_file_type_label(&fp.rel_path).to_string(),
                        size_bytes,
                        abs_path,
                    });
                    self.last_mtime = mtime;
                    self.last_len = size_bytes;
                    self.load_error = None;
                }
                Err(err) => {
                    self.pdf_meta = None;
                    self.last_mtime = None;
                    self.last_len = 0;
                    self.load_error = Some(err);
                }
            }
            return;
        }

        if is_image_preview_path(&fp.rel_path) {
            self.content.clear();
            self.lines.clear();
            self.md_blocks.clear();
            self.binary_meta = None;
            self.pdf_meta = None;
            self.pdf_host = None;
            self.last_pdf_rect = None;
            self.pdf_init_error = None;
            match resolve_workspace_media_path(&root, &fp.rel_path) {
                Ok((abs_path, size_bytes, mtime)) => {
                    let prev_mtime = self.last_mtime;
                    let prev_len = self.last_len;
                    self.last_mtime = mtime;
                    self.last_len = size_bytes;
                    self.load_error = None;
                    let cache_key = format!(
                        "{}:{}:{}",
                        abs_path.display(),
                        size_bytes,
                        mtime
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_millis())
                            .unwrap_or(0)
                    );
                    if let Some(cached) = self.image_cache.get_touch(&cache_key).cloned() {
                        if let Some((old_path, old)) =
                            self.image_preview.replace((abs_path, cached))
                        {
                            if old_path != self.image_preview.as_ref().unwrap().0
                                || prev_mtime != mtime
                                || prev_len != size_bytes
                            {
                                drop_render_image(old.render_image, cx);
                            }
                        }
                        self.image_loading = false;
                        return;
                    }
                    self.image_loading = true;
                    self.drop_active_image(cx);
                    self.image_load_gen = self.image_load_gen.wrapping_add(1);
                    let gen = self.image_load_gen;
                    let seed = format!("preview-img-{cache_key}");
                    let path_for_task = abs_path.clone();
                    let task = cx.background_executor().spawn(async move {
                        load_decoded_image_from_path(&path_for_task, &seed, PREVIEW_MAX_EDGE_PX)
                    });
                    self._image_load_task = cx.spawn(async move |this, cx| {
                        let outcome = task.await;
                        let _ = this.update(cx, |view, cx| {
                            if view.image_load_gen != gen {
                                if let Ok(stale) = outcome {
                                    drop_render_image(stale.render_image, cx);
                                }
                                return;
                            }
                            view.image_loading = false;
                            match outcome {
                                Ok(data) => {
                                    let evicted = view.image_cache.insert(cache_key, data.clone());
                                    for (_, old) in evicted {
                                        drop_render_image(old.render_image, cx);
                                    }
                                    view.drop_active_image(cx);
                                    view.image_preview = Some((abs_path, data));
                                    view.load_error = None;
                                }
                                Err(err) => {
                                    view.drop_active_image(cx);
                                    view.load_error = Some(err);
                                }
                            }
                            cx.notify();
                        });
                    });
                }
                Err(err) => {
                    self.drop_active_image(cx);
                    self.image_loading = false;
                    self.last_mtime = None;
                    self.last_len = 0;
                    self.load_error = Some(err);
                }
            }
            return;
        }

        self.clear_image_cache(cx);
        self.image_loading = false;
        self.image_load_gen = self.image_load_gen.wrapping_add(1);
        self._image_load_task = Task::ready(());
        self.pdf_meta = None;
        self.pdf_host = None;
        self.last_pdf_rect = None;
        self.pdf_init_error = None;

        match read_workspace_file_safe(&root, &fp.rel_path) {
            Ok((_path, content, mtime, len)) => {
                let is_md = is_markdown_path(&fp.rel_path, None);
                let lang = language_for_path(&fp.rel_path, None);
                self.is_markdown = is_md;
                self.language = lang;
                self.md_blocks = if is_md {
                    parse_markdown(&content)
                } else {
                    Vec::new()
                };
                self.lines = content.split('\n').map(|s| s.to_string()).collect();
                self.content = content;
                self.last_mtime = mtime;
                self.last_len = len;
                self.binary_meta = None;
                self.load_error = None;
            }
            Err(err) => {
                self.content.clear();
                self.lines.clear();
                self.md_blocks.clear();
                self.last_mtime = None;
                self.last_len = 0;
                if err == "Binary file cannot be previewed as text."
                    || err == "File is not valid UTF-8 text."
                {
                    let abs_path = std::fs::canonicalize(Path::new(&root).join(&fp.rel_path))
                        .unwrap_or_else(|_| Path::new(&root).join(&fp.rel_path));
                    let size_bytes = std::fs::metadata(&abs_path).map(|m| m.len()).unwrap_or(0);
                    let (leaf, _) = split_leaf_and_dir(&fp.rel_path);
                    self.binary_meta = Some(BinaryPreviewMeta {
                        file_name: leaf.to_string(),
                        file_type: binary_file_type_label(&fp.rel_path).to_string(),
                        size_bytes,
                        abs_path,
                    });
                    self.load_error = None;
                } else {
                    self.binary_meta = None;
                    self.load_error = Some(err);
                }
            }
        }
    }

    fn render_header(
        &self,
        fp: &FilePreviewState,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (leaf, dir) = split_leaf_and_dir(&fp.rel_path);
        let is_inline = fp.inline_content.is_some();
        let copy_path_val = fp.rel_path.clone();
        let copy_content_val = self.content.clone();
        let open_editor_path = fp.rel_path.clone();
        let copied_path = self.copied_key.as_deref() == Some("path");
        let copied_content = self.copied_key.as_deref() == Some("content");
        let mode = fp.mode;

        div()
            .id("file-preview-header")
            .w_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.grid_major)
            .px(px(SPACE_2))
            .py(px(SPACE_2))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            // Row 1: Back + Leaf filename + dimmed dir + +N/-M badge
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .flex_1()
                            .child(
                                StudioButton::icon_only(
                                    "file-preview-back-btn",
                                    t,
                                    StudioIcon::ArrowLeft,
                                    22.0,
                                    t.ink_secondary,
                                    t.surface_hover,
                                )
                                .tooltip(crate::ui::studio_tooltip(t, "Back to pane"))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| b.close_file_preview(cx));
                                    },
                                )),
                            )
                            .child(icon(StudioIcon::File, ICON_SM, t.ink_muted))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(SPACE_1))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child(leaf.to_string()),
                                    )
                                    .when_some(dir, |el, d| {
                                        el.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(d.to_string()),
                                        )
                                    }),
                            ),
                    )
                    .when(
                        !is_inline && (fp.additions > 0 || fp.deletions > 0),
                        |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_1))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .child(
                                        div().text_color(t.ok).child(format!("+{}", fp.additions)),
                                    )
                                    .child(
                                        div().text_color(t.err).child(format!("-{}", fp.deletions)),
                                    ),
                            )
                        },
                    ),
            )
            // Row 2: Segmented Preview | Diff toggle + Copy Path + Copy Content + Open in Editor
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id("file-preview-mode-toggle")
                            .flex()
                            .items_center()
                            .p(px(SPACE_HALF))
                            .rounded(px(RADIUS_SM))
                            .bg(t.well)
                            .border_1()
                            .border_color(t.grid_minor)
                            .child(
                                div()
                                    .id("file-preview-tab-preview")
                                    .h(px(20.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(if mode == FilePreviewMode::Preview {
                                        t.elevated
                                    } else {
                                        t.well.alpha(0.0)
                                    })
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .font_weight(if mode == FilePreviewMode::Preview {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if mode == FilePreviewMode::Preview {
                                        t.ink_bright
                                    } else {
                                        t.ink_muted
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.set_file_preview_mode(FilePreviewMode::Preview, cx);
                                        });
                                    }))
                                    .child("Preview"),
                            )
                            .when(!is_inline, |seg| {
                                seg.child(
                                    div()
                                        .id("file-preview-tab-diff")
                                        .h(px(20.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .bg(if mode == FilePreviewMode::Diff {
                                            t.elevated
                                        } else {
                                            t.well.alpha(0.0)
                                        })
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(TYPE_META))
                                        .font_weight(if mode == FilePreviewMode::Diff {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(if mode == FilePreviewMode::Diff {
                                            t.ink_bright
                                        } else {
                                            t.ink_muted
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.bridge.update(cx, |b, cx| {
                                                b.set_file_preview_mode(FilePreviewMode::Diff, cx);
                                            });
                                        }))
                                        .child("Diff"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .flex_shrink_0()
                            .child(
                                StudioButton::icon_only(
                                    "file-preview-copy-path",
                                    t,
                                    if copied_path {
                                        StudioIcon::Check
                                    } else {
                                        StudioIcon::Copy
                                    },
                                    22.0,
                                    if copied_path { t.ok } else { t.ink_muted },
                                    t.surface_hover,
                                )
                                .tooltip(crate::ui::studio_tooltip(
                                    t,
                                    if copied_path {
                                        "Path copied"
                                    } else {
                                        "Copy file path"
                                    },
                                ))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_with_feedback(
                                            "path".into(),
                                            copy_path_val.clone(),
                                            "Copied relative path",
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                StudioButton::new(
                                    "file-preview-copy-content",
                                    if copied_content { "Copied" } else { "Copy" },
                                    t,
                                    ButtonVariant::Ghost,
                                    None,
                                    self.content.is_empty(),
                                )
                                .h(px(22.0))
                                .px(px(SPACE_2))
                                .text_size(px(TYPE_BADGE))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_with_feedback(
                                            "content".into(),
                                            copy_content_val.clone(),
                                            "Copied file content",
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .when(!is_inline, |acts| {
                                acts.child(
                                    StudioButton::new(
                                        "file-preview-open-editor",
                                        "Open in Editor",
                                        t,
                                        ButtonVariant::Hairline,
                                        Some(StudioIcon::PopOut),
                                        false,
                                    )
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_BADGE))
                                    .debug_selector(|| "file-preview-open-editor".to_string())
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            let bridge = this.bridge.clone();
                                            bridge.update(cx, |b, cx| {
                                                b.record_editor_handoff(&open_editor_path, cx);
                                            });
                                            open_or_focus_editor_window(bridge, cx);
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_code_preview(&self, t: StudioTheme) -> AnyElement {
        let count = self.lines.len();
        let lines = self.lines.clone();
        let lang = self.language;
        let added = self.added_lines.clone();

        div()
            .id("file-preview-code-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.well)
            .child(
                uniform_list(
                    "file-preview-code-lines",
                    count,
                    move |range: Range<usize>, _window, _cx| {
                        range
                            .map(|idx| {
                                let line_no = (idx + 1) as u32;
                                let is_added = added.contains(&line_no);
                                let raw = lines[idx].trim_end_matches('\r');
                                let display = if raw.is_empty() { " " } else { raw };
                                let tokens = tokenize_code_line(lang, display);
                                let runs: Vec<TextRun> = if tokens.is_empty() {
                                    vec![TextRun {
                                        len: display.len(),
                                        font: gpui::font(FONT_MONO),
                                        color: t.syn_default.into(),
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    }]
                                } else {
                                    tokens
                                        .into_iter()
                                        .map(|(r, kind)| TextRun {
                                            len: r.end.saturating_sub(r.start),
                                            font: gpui::font(FONT_MONO),
                                            color: syntax_color(kind, t).into(),
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        })
                                        .collect()
                                };
                                let styled = StyledText::new(display.to_string()).with_runs(runs);
                                div()
                                    .w_full()
                                    .h(px(20.0))
                                    .bg(if is_added { t.diff_add_bg } else { t.well })
                                    .flex()
                                    .items_center()
                                    .overflow_hidden()
                                    .child(
                                        div().w(px(2.0)).h_full().flex_shrink_0().bg(if is_added {
                                            t.ok
                                        } else {
                                            t.well.alpha(0.0)
                                        }),
                                    )
                                    .child(
                                        div()
                                            .w(px(44.0))
                                            .h_full()
                                            .flex_shrink_0()
                                            .pr(px(SPACE_2))
                                            .bg(if is_added {
                                                t.diff_add_gutter
                                            } else {
                                                t.ground
                                            })
                                            .border_r_1()
                                            .border_color(t.grid_minor)
                                            .flex()
                                            .items_center()
                                            .justify_end()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_added {
                                                t.ok
                                            } else {
                                                t.editor_gutter_ink
                                            })
                                            .child(format!("{line_no}")),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .pl(px(SPACE_3))
                                            .pr(px(SPACE_3))
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_UI))
                                            .overflow_hidden()
                                            .child(styled),
                                    )
                            })
                            .collect()
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn render_markdown_preview(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity().clone();
        let on_copy: CopyCodeCallback = Arc::new(move |key, code, _, cx| {
            entity.update(cx, |view, cx| {
                view.copy_with_feedback(key, code, "Copied code block", cx);
            });
        });
        div()
            .id("file-preview-md-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .bg(t.ground)
            .px(px(SPACE_4))
            .py(px(SPACE_3))
            .child(render_markdown_blocks(
                "file-preview-md",
                &self.md_blocks,
                t,
                self.copied_key.as_deref(),
                &on_copy,
            ))
            .into_any_element()
    }
}

impl Render for FilePreviewPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, preview, diff_rows, show_pdf_slot) = self.bridge.read_with(cx, |b, _| {
            let preview = b.file_preview.clone();
            let rows = preview
                .as_ref()
                .filter(|fp| fp.inline_content.is_none())
                .and_then(|fp| b.diff_for(&fp.rel_path, fp.staged))
                .map(|d| {
                    if !d.file_diff.is_empty() || d.file_diff.truncated {
                        flatten_file_diff(&d.file_diff)
                    } else {
                        parse_unified_diff(&d.fallback_unified)
                    }
                })
                .unwrap_or_default();
            (b.theme(), preview, rows, pdf_slot_visible(b))
        });

        let Some(fp) = preview else {
            return div()
                .size_full()
                .child(StudioEmptyState::render(
                    t,
                    StudioIcon::File,
                    "No file selected",
                    "Click any edited file pill or choose Open in Preview to inspect it here.",
                    None,
                ))
                .into_any_element();
        };

        let header = self.render_header(&fp, t, cx);
        let body = match fp.mode {
            FilePreviewMode::Diff => render_diff_rows_only("file-preview-diff", diff_rows, t),
            FilePreviewMode::Preview => {
                if let Some((abs_path, data)) = self.image_preview.clone() {
                    let bridge_for_pop = self.bridge.clone();
                    let pop_data = data.to_preview_data();
                    render_inline_image_surface("file-preview", &data, abs_path, t, move |_, cx| {
                        open_image_preview_window(pop_data.clone(), bridge_for_pop.clone(), cx);
                    })
                } else if self.image_loading {
                    div()
                        .id("file-preview-image-loading")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .bg(t.well)
                        .child(StudioEmptyState::render(
                            t,
                            StudioIcon::Image,
                            "Loading image…",
                            fp.rel_path.clone(),
                            None,
                        ))
                        .into_any_element()
                } else if let Some(meta) = self.pdf_meta.clone() {
                    let abs_for_slot = meta.abs_path.clone();
                    let abs_for_reveal = meta.abs_path.clone();
                    let abs_for_ext = meta.abs_path.clone();
                    let weak_self = cx.entity().downgrade();
                    let pdf_area = if show_pdf_slot
                        && cfg!(all(windows, not(test)))
                        && self.pdf_init_error.is_none()
                    {
                        let slot_probe = canvas(
                            move |bounds, window, cx| {
                                let x = f32::from(bounds.origin.x);
                                let y = f32::from(bounds.origin.y);
                                let w = f32::from(bounds.size.width);
                                let h = f32::from(bounds.size.height);
                                if w > 40.0 && h > 40.0 {
                                    let path = abs_for_slot.clone();
                                    let _ = weak_self.update(cx, |this, _| {
                                        this.ensure_pdf_host_for_slot(&path, (x, y, w, h), window);
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full();
                        div()
                            .id("file-preview-pdf-host")
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .bg(t.well)
                            .child(slot_probe)
                            .into_any_element()
                    } else {
                        let subtitle = self.pdf_init_error.clone();
                        render_binary_or_pdf_card(
                            "file-preview-pdf",
                            meta.file_name.clone(),
                            &meta.file_type,
                            meta.size_bytes,
                            Some(meta.abs_path.clone()),
                            subtitle,
                            t,
                        )
                    };
                    let footer = div()
                        .w_full()
                        .flex_shrink_0()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .bg(t.surface)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_muted)
                                .child(format!(
                                    "PDF · {}",
                                    format_file_size_bytes(meta.size_bytes)
                                )),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(
                                    StudioButton::new(
                                        "file-preview-pdf-reveal",
                                        "Reveal",
                                        t,
                                        ButtonVariant::Ghost,
                                        Some(StudioIcon::Folder),
                                        false,
                                    )
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_BADGE))
                                    .on_click(
                                        move |_, _, _| {
                                            reveal_in_file_explorer(&abs_for_reveal);
                                        },
                                    ),
                                )
                                .child(
                                    StudioButton::new(
                                        "file-preview-pdf-external",
                                        "Open externally",
                                        t,
                                        ButtonVariant::Hairline,
                                        Some(StudioIcon::PopOut),
                                        false,
                                    )
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_BADGE))
                                    .on_click(
                                        move |_, _, _| {
                                            open_file_externally(&abs_for_ext);
                                        },
                                    ),
                                ),
                        );
                    div()
                        .id("file-preview-pdf-root")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .bg(t.well)
                        .child(pdf_area)
                        .child(footer)
                        .into_any_element()
                } else if let Some(meta) = self.binary_meta.clone() {
                    render_binary_or_pdf_card(
                        "file-preview-binary",
                        meta.file_name,
                        &meta.file_type,
                        meta.size_bytes,
                        Some(meta.abs_path),
                        None,
                        t,
                    )
                } else if let Some(err) = self.load_error.clone() {
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(StudioEmptyState::render(
                            t,
                            StudioIcon::Warning,
                            "Preview unavailable",
                            err,
                            None,
                        ))
                        .into_any_element()
                } else if self.is_markdown {
                    self.render_markdown_preview(t, cx)
                } else {
                    self.render_code_preview(t)
                }
            }
        };

        div()
            .id("file-preview-pane")
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(t.well)
            .child(header)
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_leaf_and_directory_cleanly() {
        assert_eq!(
            split_leaf_and_dir("src/ui/context_menu.rs"),
            ("context_menu.rs", Some("src/ui"))
        );
        assert_eq!(split_leaf_and_dir("README.md"), ("README.md", None));
    }

    #[test]
    fn detects_markdown_and_source_languages() {
        assert!(is_markdown_path("docs/plan.md", None));
        assert!(is_markdown_path("snippet", Some("mdx")));
        assert!(!is_markdown_path("src/main.rs", None));
        assert_eq!(language_for_path("src/main.rs", None), Some("rust"));
        assert_eq!(language_for_path("Cargo.toml", None), Some("toml"));
        assert_eq!(language_for_path("package.json", None), Some("json"));
    }

    #[test]
    fn safe_read_blocks_path_traversal_outside_workspace() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::write(dir.path().join("secret.txt"), "nope").expect("write secret");
        let err = read_workspace_file_safe(&ws.to_string_lossy(), "../secret.txt")
            .expect_err("must reject traversal");
        assert!(
            err.contains("outside active workspace"),
            "unexpected err: {err}"
        );
    }

    #[gpui::test]
    async fn preview_pane_switches_between_markdown_code_and_diff_and_refreshes_live(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("repo");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
        std::fs::write(ws.join("README.md"), "# Hello Skarn\n\n- Item 1\n").expect("write md");
        std::fs::write(ws.join("src/lib.rs"), "pub fn greet() -> i32 { 42 }\n").expect("write rs");

        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(460.0), px(520.0)),
        };
        let ws_str = ws.to_string_lossy().into_owned();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_str.clone(), cx);
                            b.open_file_preview("README.md", false, FilePreviewMode::Preview, cx);
                        });
                        cx.new(|cx| FilePreviewPaneView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open preview window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let pane = window.root(&mut vcx).expect("preview root");
        let bridge = pane.read_with(&vcx, |p, _| p.bridge.clone());

        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        pane.read_with(&vcx, |p, _| {
            assert!(p.loaded_is_markdown());
            assert!(p.loaded_content().contains("Hello Skarn"));
        });

        // Switch to source code file and toggle Preview -> Diff -> Preview.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_file_preview("src/lib.rs", false, FilePreviewMode::Preview, cx);
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        pane.read_with(&vcx, |p, _| {
            assert!(!p.loaded_is_markdown());
            assert!(p.loaded_content().contains("pub fn greet()"));
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_file_preview_mode(FilePreviewMode::Diff, cx);
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.file_preview.as_ref().map(|fp| fp.mode)),
            Some(FilePreviewMode::Diff)
        );

        // Live refresh when file changes on disk.
        std::fs::write(ws.join("src/lib.rs"), "pub fn greet() -> i32 { 99 }\n").expect("update rs");
        vcx.update(|_, cx| {
            pane.update(cx, |p, cx| p.refresh_from_disk(cx));
        });
        pane.read_with(&vcx, |p, _| {
            assert!(p.loaded_content().contains("99"));
        });
    }
}
