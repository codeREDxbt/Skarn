use super::*;

impl RuntimeBridge {
    pub fn open_file_tab(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.last_error = Some(format!("Invalid workspace path: {normalized}"));
            cx.notify();
            return;
        };
        let env = self.envelope(
            FrontendCommand::OpenFile {
                path: ws_path.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(err) = res {
            if err.code == "binary_file" {
                let size_bytes = self
                    .workspace_root()
                    .and_then(|root| std::fs::metadata(Path::new(root).join(&normalized)).ok())
                    .map(|m| m.len())
                    .unwrap_or(0);
                let tab = EditorTabKind::Binary {
                    path: ws_path,
                    size_bytes,
                    file_type: binary_file_type_label(&normalized).to_string(),
                };
                if !self.open_tabs.iter().any(|existing| match existing {
                    EditorTabKind::Binary { path, .. } => {
                        path.as_str().replace('\\', "/") == normalized
                    }
                    _ => false,
                }) {
                    self.open_tabs.push(tab.clone());
                }
                self.active_tab = Some(tab);
                self.last_error = None;
                cx.notify();
                return;
            }
            self.last_error = Some(err.message);
            cx.notify();
            return;
        }
        self.last_error = None;
        self.resync_from_runtime();
        if let Some(buf) = self
            .open_buffers
            .iter()
            .find(|b| b.path.as_str().replace('\\', "/") == normalized)
        {
            let id = buf.buffer_id.clone();
            self.active_buffer_id = Some(id.clone());
            self.active_tab = Some(EditorTabKind::File(id.clone()));
            let _ = self.runtime.dispatch_result(
                self.envelope(FrontendCommand::SetActiveBuffer { buffer_id: id }, None),
            );
        }
        cx.notify();
    }

    pub fn set_active_tab(&mut self, tab: EditorTabKind, cx: &mut Context<Self>) {
        if let EditorTabKind::File(ref id) = tab {
            self.active_buffer_id = Some(id.clone());
            let _ = self.runtime.dispatch_result(self.envelope(
                FrontendCommand::SetActiveBuffer {
                    buffer_id: id.clone(),
                },
                None,
            ));
        }
        self.active_tab = Some(tab);
        cx.notify();
    }

    pub fn close_tab(&mut self, tab: &EditorTabKind, cx: &mut Context<Self>) {
        if let Some(idx) = self.open_tabs.iter().position(|t| t == tab) {
            self.open_tabs.remove(idx);
            if let EditorTabKind::File(id) = tab {
                let _ = self.runtime.dispatch_result(self.envelope(
                    FrontendCommand::CloseBuffer {
                        buffer_id: id.clone(),
                    },
                    None,
                ));
                self.open_buffers.retain(|b| &b.buffer_id != id);
            } else if let EditorTabKind::Diff { path, staged } = tab {
                self.diffs.remove(&(path.as_str().to_string(), *staged));
            }
            if self.active_tab.as_ref() == Some(tab) {
                let next = if self.open_tabs.is_empty() {
                    None
                } else {
                    let pick = idx.min(self.open_tabs.len() - 1);
                    Some(self.open_tabs[pick].clone())
                };
                self.active_tab = next.clone();
                if let Some(EditorTabKind::File(id)) = next {
                    self.active_buffer_id = Some(id);
                } else {
                    self.active_buffer_id = None;
                }
            }
            cx.notify();
        }
    }

    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.active_tab.clone() {
            self.close_tab(&active, cx);
        }
    }

    pub fn apply_buffer_text(
        &mut self,
        buffer_id: &BufferId,
        new_text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((version, change)) = self
            .buffer_by_id(buffer_id)
            .and_then(|b| compute_minimal_text_change(&b.text, new_text).map(|c| (b.version, c)))
        else {
            return false;
        };
        let env = self.envelope(
            FrontendCommand::ApplyEditorChange {
                buffer_id: buffer_id.clone(),
                version,
                changes: vec![change.clone()],
            },
            None,
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                if let Some(buf) = self
                    .open_buffers
                    .iter_mut()
                    .find(|b| &b.buffer_id == buffer_id)
                {
                    buf.text = new_text.to_string();
                    buf.version = version.saturating_add(1);
                    buf.dirty = true;
                }
                self.last_error = None;
                cx.notify();
                true
            }
            Err(err) => {
                self.last_error = Some(err.message.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Save failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn save_buffer(&mut self, buffer_id: &BufferId, cx: &mut Context<Self>) -> bool {
        let env = self.envelope(
            FrontendCommand::SaveBuffer {
                buffer_id: buffer_id.clone(),
            },
            None,
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                self.last_error = None;
                if let Some(buf) = self
                    .open_buffers
                    .iter_mut()
                    .find(|b| &b.buffer_id == buffer_id)
                {
                    buf.dirty = false;
                }
                self.resync_from_runtime();
                cx.notify();
                true
            }
            Err(err) => {
                self.last_error = Some(err.message.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Save failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn save_active_buffer(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(EditorTabKind::File(id)) = self.active_tab.clone() else {
            return false;
        };
        self.save_buffer(&id, cx)
    }

    pub fn record_editor_handoff(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        self.last_editor_handoff_path = Some(rel_path.replace('\\', "/"));
        self.open_file_tab(rel_path, cx);
    }

    pub fn toggle_quick_open(&mut self, cx: &mut Context<Self>) {
        self.quick_open_visible = !self.quick_open_visible;
        cx.notify();
    }

    pub fn close_quick_open(&mut self, cx: &mut Context<Self>) {
        if self.quick_open_visible {
            self.quick_open_visible = false;
            cx.notify();
        }
    }

    pub fn open_command_palette(&mut self, cx: &mut Context<Self>) {
        self.command_palette_open = true;
        self.quick_open_visible = false;
        cx.notify();
    }

    pub fn close_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette_open {
            self.command_palette_open = false;
            cx.notify();
        }
    }

    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette_open {
            self.close_command_palette(cx);
        } else {
            self.open_command_palette(cx);
        }
    }

    pub fn toggle_frame_timing_hud(&mut self, cx: &mut Context<Self>) {
        self.frame_timing_hud_visible = !self.frame_timing_hud_visible;
        cx.notify();
    }

    pub fn live_sidebar_width_px(&self) -> f32 {
        f32::from_bits(
            self.live_sidebar_width_bits
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub fn set_live_sidebar_width_px(&self, width_px: f32) {
        self.live_sidebar_width_bits.store(
            width_px.max(0.0).to_bits(),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    pub fn toggle_editor_left_sidebar(&mut self, cx: &mut Context<Self>) {
        self.editor_left_sidebar_open = !self.editor_left_sidebar_open;
        cx.notify();
    }

    pub fn set_editor_left_tab(&mut self, tab: EditorLeftTab, cx: &mut Context<Self>) {
        self.editor_left_tab = tab;
        self.editor_left_sidebar_open = true;
        if tab == EditorLeftTab::Changes {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn toggle_editor_right_dock(&mut self, cx: &mut Context<Self>) {
        self.editor_right_dock_open = !self.editor_right_dock_open;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_editor_left_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.editor_left_width_px = width_px.clamp(180.0, 460.0);
        cx.notify();
    }

    pub fn set_editor_right_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.editor_right_width_px = width_px.clamp(280.0, 620.0);
        cx.notify();
    }
}
