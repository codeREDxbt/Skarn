use std::path::Path;

use gpui::{Context, Task};

use crate::diff_view::{flatten_file_diff, parse_unified_diff};
use crate::markdown::parse_markdown;
use crate::media_preview::{
    drop_render_image, is_image_preview_path, is_pdf_path, load_decoded_image_from_path,
    PREVIEW_MAX_EDGE_PX,
};
use crate::runtime_bridge::binary_file_type_label;

use super::helpers::{
    added_lines_from_diff, is_markdown_path, language_for_path, read_workspace_file_safe,
    resolve_workspace_media_path, split_leaf_and_dir, BinaryPreviewMeta,
};
use super::FilePreviewPaneView;

impl FilePreviewPaneView {
    pub(super) fn sync_from_bridge(&mut self, force: bool, cx: &mut Context<Self>) {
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
}
