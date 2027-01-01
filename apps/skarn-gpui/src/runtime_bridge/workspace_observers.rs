use super::*;

impl RuntimeBridge {
    /// Lightweight per-view state digests eliminating unconditional `cx.observe(&bridge, ...)` storms.
    pub fn settings_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.settings_open.hash(&mut h);
        if self.settings_open || self.settings_focused_plane.is_some() {
            (self.settings_tab as u8).hash(&mut h);
            self.settings_focused_plane
                .as_ref()
                .map(|p| p.as_str())
                .hash(&mut h);
            self.local_only.hash(&mut h);
            self.sound_cues_enabled.hash(&mut h);
            self.rich_composer_enabled.hash(&mut h);
            self.auto_open_task_list.hash(&mut h);
            self.check_updates_on_startup.hash(&mut h);
            self.startup_surface.key().hash(&mut h);
            self.is_provider_connecting.hash(&mut h);
            self.provider_feedback.hash(&mut h);
            self.cached_api_key_status.connected.hash(&mut h);
            self.cached_api_key_status.has_key.hash(&mut h);
            self.cached_api_key_status.base_url.hash(&mut h);
            self.cached_api_key_status.key_hint.hash(&mut h);
            self.bootstrap.models.len().hash(&mut h);
            self.bootstrap.discovered_models.len().hash(&mut h);
            self.effective_model_id().hash(&mut h);
            self.bootstrap.workspace.root.hash(&mut h);
            self.is_active_workspace_trusted().hash(&mut h);
            std::mem::discriminant(&self.update_status).hash(&mut h);
            self.plane_updates_checking.hash(&mut h);
            self.plane_redetecting.hash(&mut h);
            self.plane_updates.len().hash(&mut h);
            for (pid, info) in &self.plane_updates {
                pid.as_str().hash(&mut h);
                info.state.hash(&mut h);
                info.installed_version.hash(&mut h);
                info.latest_version.hash(&mut h);
                info.message.hash(&mut h);
                info.auth_state.hash(&mut h);
                info.account_label.hash(&mut h);
                info.available_models.len().hash(&mut h);
                info.models_refreshing.hash(&mut h);
                info.last_refresh_status.hash(&mut h);
                match info.login_flow.as_ref() {
                    None | Some(skarn_protocol::PlaneLoginFlowState::Idle) => 0u8.hash(&mut h),
                    Some(skarn_protocol::PlaneLoginFlowState::Starting { message }) => {
                        1u8.hash(&mut h);
                        message.hash(&mut h);
                    }
                    Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode {
                        auth_url,
                        message,
                    }) => {
                        2u8.hash(&mut h);
                        auth_url.hash(&mut h);
                        message.hash(&mut h);
                    }
                    Some(skarn_protocol::PlaneLoginFlowState::Verifying { message }) => {
                        3u8.hash(&mut h);
                        message.hash(&mut h);
                    }
                    Some(skarn_protocol::PlaneLoginFlowState::Failed { message }) => {
                        4u8.hash(&mut h);
                        message.hash(&mut h);
                    }
                }
            }
            for p in &self.cached_planes {
                p.id.as_str().hash(&mut h);
                p.available.hash(&mut h);
                p.resolved_path.hash(&mut h);
                p.auth_state.hash(&mut h);
                p.account_label.hash(&mut h);
                p.models.len().hash(&mut h);
                self.plane_models_refreshing.contains(&p.id).hash(&mut h);
                self.plane_refresh_status.get(&p.id).hash(&mut h);
            }
            let pb = &self.bootstrap.settings.plane_binaries;
            pb.antigravity.hash(&mut h);
            pb.claude_agent.hash(&mut h);
            pb.codex.hash(&mut h);
            pb.gemini_cli.hash(&mut h);
            self.bootstrap.settings.plane_install_root.hash(&mut h);
            self.bootstrap
                .settings
                .default_plane_install_root
                .hash(&mut h);
            self.plane_installs.len().hash(&mut h);
            for (pid, st) in &self.plane_installs {
                pid.as_str().hash(&mut h);
                st.hash(&mut h);
            }
            self.plane_login_pending.len().hash(&mut h);
            for pid in &self.plane_login_pending {
                pid.as_str().hash(&mut h);
            }
        }
        h.finish()
    }

    pub fn decisions_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.local_only.hash(&mut h);
        self.scoped_grants.len().hash(&mut h);
        for g in &self.scoped_grants {
            std::mem::discriminant(&g.action_class).hash(&mut h);
            g.target_pattern.hash(&mut h);
            std::mem::discriminant(&g.decision).hash(&mut h);
            std::mem::discriminant(&g.max_risk).hash(&mut h);
        }
        self.decision_traces.len().hash(&mut h);
        if let Some(first) = self.decision_traces.first() {
            first.trace_id.hash(&mut h);
            std::mem::discriminant(&first.phase).hash(&mut h);
        }
        if let Some(last) = self.decision_traces.last() {
            last.trace_id.hash(&mut h);
            std::mem::discriminant(&last.phase).hash(&mut h);
        }
        self.pending_decisions_count().hash(&mut h);
        h.finish()
    }

    pub fn terminal_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.active_terminal_id.hash(&mut h);
        self.terminals.len().hash(&mut h);
        for tm in &self.terminals {
            tm.terminal_id.hash(&mut h);
            tm.title.hash(&mut h);
            tm.exit_code.hash(&mut h);
            tm.scroll_offset.hash(&mut h);
            tm.cols.hash(&mut h);
            tm.rows.hash(&mut h);
            tm.parser.screen().contents().hash(&mut h);
        }
        h.finish()
    }

    pub fn workflows_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.file_tree_revision.hash(&mut h);
        self.active_workflow_run_id.hash(&mut h);
        self.workflow_approvals.len().hash(&mut h);
        self.workflow_runs.len().hash(&mut h);
        for r in &self.workflow_runs {
            r.run_id.hash(&mut h);
            std::mem::discriminant(&r.status).hash(&mut h);
            r.steps.len().hash(&mut h);
            r.phases.len().hash(&mut h);
            r.reports.len().hash(&mut h);
            r.artifacts.len().hash(&mut h);
            r.tokens.hash(&mut h);
        }
        h.finish()
    }

    pub fn command_palette_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.command_palette_open.hash(&mut h);
        if self.command_palette_open {
            self.file_tree_revision.hash(&mut h);
            self.active_session_id
                .as_ref()
                .map(SessionId::as_str)
                .hash(&mut h);
            self.snapshot.sessions.len().hash(&mut h);
            self.bootstrap.models.len().hash(&mut h);
            self.effective_model_id().hash(&mut h);
        }
        h.finish()
    }

    pub fn explorer_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.file_tree_revision.hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.git_entries.len().hash(&mut h);
        self.active_buffer_id
            .as_ref()
            .map(|b| b.as_str())
            .hash(&mut h);
        h.finish()
    }

    pub fn quick_open_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.quick_open_visible.hash(&mut h);
        if self.quick_open_visible {
            self.file_tree_revision.hash(&mut h);
            self.bootstrap.workspace.root.hash(&mut h);
        }
        h.finish()
    }

    pub fn file_preview_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.file_preview_revision.hash(&mut h);
        self.file_tree_revision.hash(&mut h);
        self.inspector_open.hash(&mut h);
        self.inspector_overview_mode.hash(&mut h);
        (self.inspector_tab as u8).hash(&mut h);
        self.settings_open.hash(&mut h);
        self.command_palette_open.hash(&mut h);
        self.quick_open_visible.hash(&mut h);
        self.overview_popover_open.hash(&mut h);
        self.file_preview
            .as_ref()
            .map(|fp| (&fp.rel_path, fp.mode as u8, fp.staged))
            .hash(&mut h);
        self.git_entries.len().hash(&mut h);
        h.finish()
    }

    pub fn git_pane_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.git_op_in_flight.hash(&mut h);
        self.git_branch.hash(&mut h);
        self.git_is_repo.hash(&mut h);
        self.git_feedback.hash(&mut h);
        self.git_entries.len().hash(&mut h);
        for e in &self.git_entries {
            e.path.hash(&mut h);
            (e.staged as u8).hash(&mut h);
            (e.worktree as u8).hash(&mut h);
        }
        h.finish()
    }

    pub fn code_editor_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.active_buffer_id
            .as_ref()
            .map(|b| b.as_str())
            .hash(&mut h);
        self.open_buffers.len().hash(&mut h);
        for buf in &self.open_buffers {
            buf.buffer_id.as_str().hash(&mut h);
            buf.version.hash(&mut h);
            buf.dirty.hash(&mut h);
        }
        self.diagnostics.len().hash(&mut h);
        h.finish()
    }

    pub fn editor_window_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.editor_left_sidebar_open.hash(&mut h);
        (self.editor_left_tab as u8).hash(&mut h);
        self.editor_right_dock_open.hash(&mut h);
        self.editor_left_width_px.to_bits().hash(&mut h);
        self.editor_right_width_px.to_bits().hash(&mut h);
        self.bottom_dock_open.hash(&mut h);
        (self.bottom_dock_tab as u8).hash(&mut h);
        self.bottom_dock_height_px.to_bits().hash(&mut h);
        self.quick_open_visible.hash(&mut h);
        self.command_palette_open.hash(&mut h);
        self.settings_open.hash(&mut h);
        self.live_browser_open.hash(&mut h);
        self.active_buffer_id
            .as_ref()
            .map(|b| b.as_str())
            .hash(&mut h);
        self.open_tabs.len().hash(&mut h);
        self.active_tab.hash(&mut h);
        self.last_error.hash(&mut h);
        self.toasts.items().len().hash(&mut h);
        for toast in self.toasts.items() {
            toast.id.hash(&mut h);
        }
        self.window_focused.hash(&mut h);
        h.finish()
    }

    pub fn live_browser_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.live_browser_open.hash(&mut h);
        h.finish()
    }

    pub fn question_card_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.is_active_turn_running().hash(&mut h);
        h.finish()
    }
}
