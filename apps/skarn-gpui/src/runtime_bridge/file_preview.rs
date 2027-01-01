use super::*;

impl RuntimeBridge {
    /// Open and focus the docked Right Inspector directly on the `Changes` tab list.
    pub fn open_changes_inspector(&mut self, cx: &mut Context<Self>) {
        self.file_preview = None;
        self.agents_selected_diff = None;
        self.set_inspector_tab(InspectorTab::Changes, cx);
    }

    pub fn open_turn_file_diff(&mut self, rel_path: &str, in_editor: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        if in_editor {
            self.open_git_diff_tab(&normalized, false, cx);
        } else {
            self.open_file_preview(&normalized, false, FilePreviewMode::Preview, cx);
        }
    }

    /// Open a workspace file in `AgentsWindow`'s Right Inspector readable Preview pane.
    pub fn open_file_preview(
        &mut self,
        rel_path: &str,
        staged: bool,
        mode: FilePreviewMode,
        cx: &mut Context<Self>,
    ) {
        let normalized = rel_path.replace('\\', "/");
        if let Ok(ws_path) = WorkspacePath::new(normalized.clone()) {
            self.load_git_diff_into_cache(&ws_path, staged);
        }
        let (additions, deletions) = self
            .compute_preview_diff_counts(&normalized, staged)
            .unwrap_or((0, 0));
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = if staged || mode == FilePreviewMode::Diff {
            InspectorTab::Changes
        } else {
            InspectorTab::Files
        };
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.agents_selected_diff = None;
        self.file_preview = Some(FilePreviewState {
            rel_path: normalized,
            mode,
            staged,
            additions,
            deletions,
            inline_content: None,
            inline_lang: None,
        });
        self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
        self.reload_git_repo_entries();
        cx.notify();
    }

    /// Open an inline assistant message / code snippet in the readable Preview pane.
    pub fn open_inline_preview(
        &mut self,
        title: String,
        content: String,
        lang: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Files;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.agents_selected_diff = None;
        self.file_preview = Some(FilePreviewState {
            rel_path: title,
            mode: FilePreviewMode::Preview,
            staged: false,
            additions: 0,
            deletions: 0,
            inline_content: Some(content),
            inline_lang: lang,
        });
        self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
        cx.notify();
    }

    /// Toggle `Preview | Diff` inside the active readable file preview pane.
    pub fn set_file_preview_mode(&mut self, mode: FilePreviewMode, cx: &mut Context<Self>) {
        let Some(ref mut fp) = self.file_preview else {
            return;
        };
        if fp.mode != mode {
            fp.mode = mode;
            if mode == FilePreviewMode::Diff && fp.inline_content.is_none() {
                let path = fp.rel_path.clone();
                let staged = fp.staged;
                if let Ok(ws_path) = WorkspacePath::new(path) {
                    self.load_git_diff_into_cache(&ws_path, staged);
                }
            }
            cx.notify();
        }
    }

    /// Close the readable file preview pane and return to the inspector tab content.
    pub fn close_file_preview(&mut self, cx: &mut Context<Self>) {
        if self.file_preview.take().is_some() {
            cx.notify();
        }
    }

    /// Refresh diff cache and bump preview revision so `FilePreviewPaneView` reloads from disk.
    #[allow(dead_code)]
    pub fn bump_file_preview_revision(&mut self, cx: &mut Context<Self>) {
        if let Some((path, staged)) = self
            .file_preview
            .as_ref()
            .filter(|fp| fp.inline_content.is_none())
            .map(|fp| (fp.rel_path.clone(), fp.staged))
        {
            if let Ok(ws_path) = WorkspacePath::new(path.clone()) {
                self.load_git_diff_into_cache(&ws_path, staged);
            }
            if let Some((a, d)) = self.compute_preview_diff_counts(&path, staged) {
                if let Some(ref mut fp) = self.file_preview {
                    fp.additions = a;
                    fp.deletions = d;
                }
            }
            self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
            cx.notify();
        }
    }

    fn compute_preview_diff_counts(&self, rel_path: &str, staged: bool) -> Option<(usize, usize)> {
        let diff = self.diff_for(rel_path, staged)?;
        let rows = if !diff.file_diff.is_empty() || diff.file_diff.truncated {
            crate::diff_view::flatten_file_diff(&diff.file_diff)
        } else {
            crate::diff_view::parse_unified_diff(&diff.fallback_unified)
        };
        Some(crate::diff_view::diff_line_counts(&rows))
    }
}
