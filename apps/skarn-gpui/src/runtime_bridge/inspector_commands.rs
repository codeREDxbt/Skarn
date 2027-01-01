use super::*;

impl RuntimeBridge {
    pub fn toggle_agents_changes(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open && self.inspector_tab == InspectorTab::Changes {
            self.close_inspector(cx);
        } else {
            self.set_inspector_tab(InspectorTab::Changes, cx);
        }
    }

    pub fn toggle_overview_popover(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open && self.inspector_overview_mode {
            self.close_inspector(cx);
            return;
        }
        self.overview_popover_open = !self.overview_popover_open;
        if self.overview_popover_open {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn close_overview_popover(&mut self, cx: &mut Context<Self>) -> bool {
        if self.overview_popover_open {
            self.overview_popover_open = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn dock_inspector_overview(&mut self, cx: &mut Context<Self>) {
        self.overview_popover_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = true;
        self.agents_changes_open = true;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.reload_git_repo_entries();
        cx.notify();
    }

    pub fn open_inspector_overview_mode(&mut self, cx: &mut Context<Self>) {
        self.overview_popover_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = true;
        self.agents_changes_open = true;
        self.file_preview = None;
        self.agents_selected_diff = None;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.reload_git_repo_entries();
        cx.notify();
    }

    pub fn open_inspector_tool(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.inspector_overview_mode = false;
        if tab == InspectorTab::Terminal {
            self.open_inspector_terminal(cx);
        } else {
            self.set_inspector_tab(tab, cx);
        }
    }

    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open {
            self.close_inspector(cx);
        } else {
            self.inspector_open = true;
            self.agents_changes_open = true;
            if let Some(sid) = self.active_session_id.clone() {
                self.inspector_pinned_closed_sessions.remove(&sid);
            }
            if self.inspector_overview_mode || self.inspector_tab == InspectorTab::Changes {
                self.reload_git_repo_entries();
            } else if self.inspector_tab == InspectorTab::Files {
                self.refresh_tree(cx);
            }
            cx.notify();
        }
    }

    pub fn close_inspector(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = false;
        self.agents_changes_open = false;
        self.auto_surface_inspector_pending = false;
        if self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.insert(sid);
        }
        cx.notify();
    }

    pub fn set_inspector_tab(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.inspector_tab = tab;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.file_preview = None;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        if tab == InspectorTab::Changes {
            self.reload_git_repo_entries();
        } else if tab == InspectorTab::Files && self.file_tree.root.is_none() {
            self.refresh_tree(cx);
        }
        cx.notify();
    }

    pub fn effective_inspector_width(&self, window_width_px: f32) -> f32 {
        if self.inspector_expanded {
            expanded_inspector_width(window_width_px, self.sidebar_open)
        } else {
            clamp_inspector_width(self.inspector_width_px, window_width_px, self.sidebar_open)
        }
    }

    #[allow(dead_code)]
    pub fn set_inspector_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.inspector_expanded = false;
        self.inspector_width_px = width_px.clamp(INSPECTOR_MIN_WIDTH_PX, INSPECTOR_MAX_WIDTH_PX);
        cx.notify();
    }

    pub fn toggle_inspector_expanded(&mut self, cx: &mut Context<Self>) {
        self.toggle_inspector_expanded_for_viewport(1280.0, cx);
    }

    /// Expand or restore the right inspector while protecting at least
    /// `TRANSCRIPT_MIN_WIDTH_PX` (`480px`) for the center transcript. If the
    /// left sidebar is open and expanding would crush the transcript below
    /// `480px`, auto-collapse the sidebar and restore it cleanly on Restore.
    pub fn toggle_inspector_expanded_for_viewport(
        &mut self,
        window_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.inspector_expanded {
            self.inspector_expanded = true;
            if self.sidebar_open && expanded_inspector_needs_sidebar_collapse(window_width_px) {
                self.sidebar_open = false;
                self.sidebar_auto_collapsed_by_inspector = true;
            }
        } else {
            self.inspector_expanded = false;
            if self.sidebar_auto_collapsed_by_inspector {
                self.sidebar_open = true;
                self.sidebar_auto_collapsed_by_inspector = false;
            }
        }
        cx.notify();
    }

    pub fn reset_inspector_width(&mut self, cx: &mut Context<Self>) {
        self.inspector_expanded = false;
        self.inspector_resizing = false;
        if self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        self.inspector_width_px = INSPECTOR_DEFAULT_WIDTH_PX;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn begin_inspector_resize(
        &mut self,
        start_x: f32,
        current_rendered_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        self.inspector_resizing = true;
        self.inspector_drag_start_x = start_x;
        self.inspector_drag_start_width = current_rendered_width_px;
        cx.notify();
    }

    pub fn update_inspector_resize(
        &mut self,
        current_x: f32,
        window_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.inspector_resizing {
            return;
        }
        let dx = current_x - self.inspector_drag_start_x;
        let next_w = self.inspector_drag_start_width - dx;
        let was_expanded = self.inspector_expanded;
        self.inspector_expanded = false;
        if was_expanded && self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        let clamped = clamp_inspector_width(next_w, window_width_px, self.sidebar_open);
        if was_expanded || (self.inspector_width_px - clamped).abs() > 0.01 {
            self.inspector_width_px = clamped;
            cx.notify();
        }
    }

    pub fn end_inspector_resize(&mut self, cx: &mut Context<Self>) {
        if self.inspector_resizing {
            self.inspector_resizing = false;
            self.save_gpui_preferences();
            cx.notify();
        }
    }

    pub fn focus_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        self.inspector_tab = InspectorTab::Agents;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.focused_subagent_id = Some(id.to_owned());
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        cx.notify();
    }

    pub fn toggle_focused_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.focused_subagent_id.as_deref() == Some(id) {
            self.focused_subagent_id = None;
        } else {
            self.focused_subagent_id = Some(id.to_owned());
        }
        cx.notify();
    }

    /// Cancel a single running subagent without stopping the parent turn or siblings.
    pub fn cancel_subagent(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let cancelled = self.runtime.cancel_subagent(id);
        if let Some(card) = self.subagents.get_mut(id) {
            if card.is_running() {
                card.stop_requested = true;
                card.active_tool = None;
                card.summary_line = Some("Stopping…".to_string());
                card.push_log(SubagentLogEntry {
                    kind: SubagentLogKind::Status,
                    label: "Stop requested".to_string(),
                    detail: Some(if cancelled {
                        "Cancellation signal sent to subagent.".to_string()
                    } else {
                        "Subagent already finishing or untracked.".to_string()
                    }),
                    is_err: false,
                });
            }
        }
        cx.notify();
        cancelled
    }

    /// Consume any pending fan-out auto-surface request on wide viewports.
    pub fn maybe_auto_surface_inspector(&mut self, viewport_width_px: f32) -> bool {
        if !self.auto_surface_inspector_pending {
            return false;
        }
        self.auto_surface_inspector_pending = false;
        if viewport_width_px < INSPECTOR_AUTO_SURFACE_MIN_VIEWPORT_PX {
            return false;
        }
        // Keep the user in Overview (floating or docked) when swarm workers appear;
        // Overview already renders the live Swarm section directly.
        if self.overview_popover_open || (self.inspector_open && self.inspector_overview_mode) {
            return false;
        }
        if let Some(sid) = self.active_session_id.as_ref() {
            if self.inspector_pinned_closed_sessions.contains(sid) {
                return false;
            }
        }
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Agents;
        true
    }
}
