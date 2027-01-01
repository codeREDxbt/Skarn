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

mod helpers;
mod render;
mod sync;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui::{ClipboardItem, Context, Task, Window};

use crate::markdown::MdBlock;
use crate::media_preview::{
    drop_render_image, BoundedMediaImageCache, DecodedMediaImage, PdfWebViewHost,
    PREVIEW_IMAGE_CACHE_CAPACITY,
};
use crate::runtime_bridge::RuntimeBridge;
use crate::toasts::ToastTone;

#[cfg(test)]
pub use self::helpers::{
    is_markdown_path, language_for_path, read_workspace_file_safe, split_leaf_and_dir,
};
use self::helpers::{pdf_slot_visible, BinaryPreviewMeta};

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
}
