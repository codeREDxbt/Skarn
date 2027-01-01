use super::*;

impl RuntimeBridge {
    /// Lightweight state digest for `SidebarView` observers so pure streaming delta flushes
    /// and 1s timer ticks never rebuild the session rail.
    pub fn sidebar_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.sidebar_open.hash(&mut h);
        (self.agents_sidebar_tab as u8).hash(&mut h);
        self.sidebar_search.hash(&mut h);
        self.active_session_id
            .as_ref()
            .map(SessionId::as_str)
            .hash(&mut h);
        self.unread_sessions.len().hash(&mut h);
        for sid in &self.unread_sessions {
            sid.as_str().hash(&mut h);
        }
        self.bootstrap.active_project_path.hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.bootstrap.workspace.display_name.hash(&mut h);
        self.snapshot.sessions.len().hash(&mut h);
        for s in &self.snapshot.sessions {
            s.session_id.as_str().hash(&mut h);
            s.title.hash(&mut h);
            s.updated_at.hash(&mut h);
            s.pinned.hash(&mut h);
            s.project_path.hash(&mut h);
            s.active_request_id.is_some().hash(&mut h);
            s.state
                .as_ref()
                .map(|st| std::mem::discriminant(&st.state))
                .hash(&mut h);
            s.approvals.len().hash(&mut h);
            s.last_error
                .as_ref()
                .map(|e| (&e.code, &e.message))
                .hash(&mut h);
        }
        self.bootstrap.agent_sessions.len().hash(&mut h);
        for s in &self.bootstrap.agent_sessions {
            s.session_id.as_str().hash(&mut h);
            s.title.hash(&mut h);
            s.updated_at.hash(&mut h);
            s.pinned.hash(&mut h);
            s.project_path.hash(&mut h);
            s.message_count.hash(&mut h);
            s.pending.is_some().hash(&mut h);
        }
        self.workflow_runs.len().hash(&mut h);
        for run in &self.workflow_runs {
            run.run_id.hash(&mut h);
            std::mem::discriminant(&run.status).hash(&mut h);
        }
        self.recent_workspaces.hash(&mut h);
        h.finish()
    }

    /// Lightweight state digest for `InspectorPaneView` observers so pure streaming delta
    /// flushes never rebuild the right inspector pane.
    pub fn inspector_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.inspector_open.hash(&mut h);
        self.inspector_overview_mode.hash(&mut h);
        self.overview_popover_open.hash(&mut h);
        (self.inspector_tab as u8).hash(&mut h);
        self.inspector_width_px.to_bits().hash(&mut h);
        self.inspector_expanded.hash(&mut h);
        self.inspector_resizing.hash(&mut h);
        self.active_session_id
            .as_ref()
            .map(SessionId::as_str)
            .hash(&mut h);
        self.file_preview_revision.hash(&mut h);
        self.file_preview
            .as_ref()
            .map(|fp| (&fp.rel_path, fp.mode as u8, fp.staged))
            .hash(&mut h);
        self.focused_subagent_id.hash(&mut h);
        self.active_swarm_goal().hash(&mut h);
        self.subagent_order.len().hash(&mut h);
        for id in &self.subagent_order {
            id.hash(&mut h);
            if let Some(sa) = self.subagents.get(id) {
                sa.status.map(|s| s.label()).hash(&mut h);
                sa.mission.hash(&mut h);
                sa.step.hash(&mut h);
                sa.max_steps.hash(&mut h);
                sa.active_tool.hash(&mut h);
                sa.summary_line.hash(&mut h);
                sa.task_count.hash(&mut h);
                sa.awaiting_approval.hash(&mut h);
                sa.stop_requested.hash(&mut h);
                sa.logs.len().hash(&mut h);
                (sa.elapsed_ms / 1000).hash(&mut h);
            }
        }
        self.active_terminal_id.hash(&mut h);
        self.terminals.len().hash(&mut h);
        for term in &self.terminals {
            term.terminal_id.hash(&mut h);
            term.exit_code.hash(&mut h);
        }
        self.git_op_in_flight.hash(&mut h);
        self.git_entries.len().hash(&mut h);
        for entry in &self.git_entries {
            entry.path.hash(&mut h);
            (entry.staged as u8).hash(&mut h);
            (entry.worktree as u8).hash(&mut h);
        }
        self.git_branch.hash(&mut h);
        self.is_active_turn_running().hash(&mut h);
        self.workflow_runs.len().hash(&mut h);
        for run in &self.workflow_runs {
            run.run_id.hash(&mut h);
            std::mem::discriminant(&run.status).hash(&mut h);
        }
        self.workflow_approvals.len().hash(&mut h);
        self.pending_decisions_count().hash(&mut h);
        self.decision_traces.len().hash(&mut h);
        self.scoped_grants.len().hash(&mut h);
        self.file_tree
            .root
            .as_ref()
            .map(|r| (&r.name, r.children.len()))
            .hash(&mut h);
        if let Some(session) = self.active_session() {
            std::mem::discriminant(&session.plan_phase).hash(&mut h);
            session.plan.as_ref().map(|p| p.steps.len()).hash(&mut h);
            session.todos.len().hash(&mut h);
            for todo in &session.todos {
                todo.id.hash(&mut h);
                todo.title.hash(&mut h);
                std::mem::discriminant(&todo.status).hash(&mut h);
            }
        }
        h.finish()
    }

    /// Lightweight state digest for `ComposerView` observers so pure streaming delta flushes
    /// and 1s timer ticks never rebuild the composer.
    pub fn composer_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.active_session_id
            .as_ref()
            .map(SessionId::as_str)
            .hash(&mut h);
        (self.work_mode as u8).hash(&mut h);
        std::mem::discriminant(&self.permission_mode).hash(&mut h);
        self.is_active_turn_running().hash(&mut h);
        if let Some((_, launch)) = self.active_session_launch_state() {
            1u8.hash(&mut h);
            launch.plane_id.as_str().hash(&mut h);
            launch.stage.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        self.rich_composer_enabled.hash(&mut h);
        self.local_only.hash(&mut h);
        self.effective_model_id().hash(&mut h);
        self.active_reasoning_effort().hash(&mut h);
        self.draft_plane_id
            .as_ref()
            .map(skarn_protocol::PlaneId::as_str)
            .hash(&mut h);
        self.draft_model_id.hash(&mut h);
        self.draft_reasoning_effort.hash(&mut h);
        self.bootstrap.settings.last_execution_plane.hash(&mut h);
        self.has_configured_provider().hash(&mut h);
        self.active_model_supports_vision().hash(&mut h);
        self.pending_composer_context.is_some().hash(&mut h);
        self.pending_composer_draft.is_some().hash(&mut h);
        self.pending_composer_focus.hash(&mut h);
        self.can_steer_active_turn().hash(&mut h);
        self.is_active_queue_paused().hash(&mut h);
        if let Some(reply) = self.active_reply_target() {
            1u8.hash(&mut h);
            reply.turn_id.hash(&mut h);
            reply.excerpt.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        if let Some(edit) = self.active_edit_target() {
            1u8.hash(&mut h);
            edit.session_id.as_str().hash(&mut h);
            edit.message_id.as_str().hash(&mut h);
            edit.original_text.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        self.pending_edit_load.is_some().hash(&mut h);
        self.bootstrap.active_provider_id.hash(&mut h);
        self.bootstrap.models.len().hash(&mut h);
        self.bootstrap.discovered_models.len().hash(&mut h);
        for base in &self.cached_planes {
            let m = self.build_merged_plane_view(base);
            let p = &m.descriptor;
            p.id.as_str().hash(&mut h);
            p.available.hash(&mut h);
            p.resolved_path.hash(&mut h);
            p.auth_state.hash(&mut h);
            p.account_label.hash(&mut h);
            p.models.len().hash(&mut h);
            p.slash_commands.len().hash(&mut h);
            for cmd in &p.slash_commands {
                cmd.name.hash(&mut h);
                cmd.description.hash(&mut h);
                cmd.input_hint.hash(&mut h);
            }
            m.models_refreshing.hash(&mut h);
            m.refresh_status.hash(&mut h);
            m.login_pending.hash(&mut h);
        }
        self.plane_installs.len().hash(&mut h);
        for (pid, st) in &self.plane_installs {
            pid.as_str().hash(&mut h);
            st.hash(&mut h);
        }
        self.bootstrap.available_skills.len().hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.is_active_workspace_trusted().hash(&mut h);
        if let Some(pending) = self.pending_untrusted_recovery.as_ref() {
            1u8.hash(&mut h);
            pending.reason.hash(&mut h);
            pending
                .requested_mode
                .as_ref()
                .map(std::mem::discriminant)
                .hash(&mut h);
            pending.workspace_key.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        self.dismissed_turn_error_for.hash(&mut h);
        self.relinked_missing_folder_sessions.len().hash(&mut h);
        match self.active_recovery_state() {
            None => 0u8.hash(&mut h),
            Some(ComposerRecoveryState::FolderMissing { path, session_id }) => {
                1u8.hash(&mut h);
                path.hash(&mut h);
                session_id.hash(&mut h);
            }
            Some(ComposerRecoveryState::WorkspaceUntrusted {
                reason,
                requested_mode,
            }) => {
                2u8.hash(&mut h);
                reason.hash(&mut h);
                requested_mode
                    .as_ref()
                    .map(std::mem::discriminant)
                    .hash(&mut h);
            }
            Some(ComposerRecoveryState::BranchDrifted {
                session_id,
                expected,
                current,
            }) => {
                3u8.hash(&mut h);
                session_id.hash(&mut h);
                expected.hash(&mut h);
                current.hash(&mut h);
            }
            Some(ComposerRecoveryState::TurnFailed {
                session_id,
                message,
                retry_message_id,
                retry_prompt,
            }) => {
                4u8.hash(&mut h);
                session_id.hash(&mut h);
                message.hash(&mut h);
                retry_message_id.hash(&mut h);
                retry_prompt.hash(&mut h);
            }
        }
        self.git_is_repo.hash(&mut h);
        self.git_branch.hash(&mut h);
        self.git_diff_stats.files.hash(&mut h);
        self.git_diff_stats.additions.hash(&mut h);
        self.git_diff_stats.deletions.hash(&mut h);
        self.inspector_open.hash(&mut h);
        (self.inspector_tab as u8).hash(&mut h);
        self.active_effective_workspace_root().hash(&mut h);
        let active_plane_id = self.active_session_plane().id;
        active_plane_id.as_str().hash(&mut h);
        self.plane_usage_refreshing
            .contains(&active_plane_id)
            .hash(&mut h);
        self.plane_usage_refreshing.len().hash(&mut h);
        let mut refreshing_xor = 0u64;
        for pid in &self.plane_usage_refreshing {
            let mut ph = std::collections::hash_map::DefaultHasher::new();
            pid.as_str().hash(&mut ph);
            refreshing_xor ^= ph.finish();
        }
        refreshing_xor.hash(&mut h);
        if let Some(usage) = self.plane_usage.get(&active_plane_id) {
            1u8.hash(&mut h);
            usage.status.hash(&mut h);
            usage.credits_label.hash(&mut h);
            usage.plan_label.hash(&mut h);
            usage.updated_at_epoch_secs.hash(&mut h);
            usage.note.hash(&mut h);
            usage.groups.len().hash(&mut h);
            for g in &usage.groups {
                g.name.hash(&mut h);
                g.windows.len().hash(&mut h);
                for w in &g.windows {
                    w.kind.hash(&mut h);
                    w.label.hash(&mut h);
                    w.remaining_percent.to_bits().hash(&mut h);
                    w.resets_at_epoch_secs.hash(&mut h);
                    w.status.hash(&mut h);
                }
            }
        } else {
            0u8.hash(&mut h);
        }
        self.plane_updates_checking.hash(&mut h);
        self.plane_updates.len().hash(&mut h);
        for (pid, info) in &self.plane_updates {
            pid.as_str().hash(&mut h);
            info.state.hash(&mut h);
            info.installed_version.hash(&mut h);
            info.latest_version.hash(&mut h);
            info.can_self_update.hash(&mut h);
            info.manual_command.hash(&mut h);
            info.message.hash(&mut h);
            info.auth_state.hash(&mut h);
            info.account_label.hash(&mut h);
            info.available_models.len().hash(&mut h);
            info.slash_commands.len().hash(&mut h);
            for cmd in &info.slash_commands {
                cmd.name.hash(&mut h);
                cmd.description.hash(&mut h);
                cmd.input_hint.hash(&mut h);
            }
            info.models_refreshing.hash(&mut h);
            info.last_refresh_status.hash(&mut h);
            self.is_plane_streaming(pid).hash(&mut h);
        }
        if let Some(sid) = self.active_session_id.as_ref() {
            if let Some(notes) = self.steering_notes.get(sid) {
                notes.len().hash(&mut h);
                for n in notes {
                    n.id.hash(&mut h);
                    n.has_reply().hash(&mut h);
                }
            }
            if let Some(queued) = self.queued_prompts.get(sid) {
                queued.len().hash(&mut h);
                for q in queued {
                    q.id.hash(&mut h);
                    q.text.hash(&mut h);
                    q.has_reply().hash(&mut h);
                    q.images.len().hash(&mut h);
                    q.snippets.len().hash(&mut h);
                }
            }
        }
        if let Some(session) = self.active_session() {
            session.plane_id.as_str().hash(&mut h);
            std::mem::discriminant(&session.workspace_isolation).hash(&mut h);
            session.worktree_branch.hash(&mut h);
            session.worktree_path.hash(&mut h);
            session.queue.len().hash(&mut h);
            session.approvals.len().hash(&mut h);
            session
                .last_error
                .as_ref()
                .map(|e| (&e.code, &e.message))
                .hash(&mut h);
            session.subagents.len().hash(&mut h);
            session.todos.len().hash(&mut h);
            for todo in &session.todos {
                todo.id.hash(&mut h);
                todo.title.hash(&mut h);
                std::mem::discriminant(&todo.status).hash(&mut h);
            }
            // Bucket context metrics so ring updates only when percentage or subagent count changes.
            let ctx = self.active_context_metrics();
            ctx.percent_rounded.hash(&mut h);
            ctx.subagent_count.hash(&mut h);
        }
        h.finish()
    }

    /// Lightweight state digest for `TitlebarView` observers so pure streaming delta flushes
    /// and 1s timer ticks never rebuild the custom titlebar.
    pub fn titlebar_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        (self.view_mode as u8).hash(&mut h);
        self.active_session_title().hash(&mut h);
        self.sidebar_open.hash(&mut h);
        self.inspector_open.hash(&mut h);
        self.inspector_overview_mode.hash(&mut h);
        self.overview_popover_open.hash(&mut h);
        (self.inspector_tab as u8).hash(&mut h);
        self.bottom_dock_open.hash(&mut h);
        self.window_focused.hash(&mut h);
        self.is_active_turn_running().hash(&mut h);
        self.running_subagents_count().hash(&mut h);
        self.git_entries.len().hash(&mut h);
        for entry in &self.git_entries {
            entry.path.hash(&mut h);
            (entry.staged as u8).hash(&mut h);
        }
        self.running_terminals_count().hash(&mut h);
        self.terminals.len().hash(&mut h);
        self.pending_decisions_count().hash(&mut h);
        self.running_workflows_count().hash(&mut h);
        self.subagent_order.len().hash(&mut h);
        for id in &self.subagent_order {
            id.hash(&mut h);
            if let Some(sa) = self.subagents.get(id) {
                sa.status.map(|s| s.label()).hash(&mut h);
                sa.awaiting_approval.hash(&mut h);
                sa.step.hash(&mut h);
            }
        }
        if let Some(session) = self.active_session() {
            session.todos.len().hash(&mut h);
            for todo in &session.todos {
                todo.id.hash(&mut h);
                std::mem::discriminant(&todo.status).hash(&mut h);
            }
        }
        self.workspace_badge_label().hash(&mut h);
        std::mem::discriminant(&self.update_status).hash(&mut h);
        h.finish()
    }

    /// Lightweight state digest for `AgentsWindow` observers so pure streaming delta flushes
    /// and 1s timer ticks only repaint `TranscriptView` instead of the full window chrome.
    pub fn agents_window_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.sidebar_open.hash(&mut h);
        self.inspector_open.hash(&mut h);
        self.inspector_overview_mode.hash(&mut h);
        self.overview_popover_open.hash(&mut h);
        self.inspector_width_px.to_bits().hash(&mut h);
        self.inspector_expanded.hash(&mut h);
        self.inspector_resizing.hash(&mut h);
        self.bottom_dock_open.hash(&mut h);
        self.pending_terminal_focus.hash(&mut h);
        (self.bottom_dock_tab as u8).hash(&mut h);
        self.bottom_dock_height_px.to_bits().hash(&mut h);
        self.settings_open.hash(&mut h);
        self.quick_open_visible.hash(&mut h);
        self.command_palette_open.hash(&mut h);
        self.lightbox_image.is_some().hash(&mut h);
        self.active_session_id
            .as_ref()
            .map(SessionId::as_str)
            .hash(&mut h);
        self.window_focused.hash(&mut h);
        self.is_scratch_mode().hash(&mut h);
        (self.work_mode as u8).hash(&mut h);
        let toasts = self.toasts.items();
        toasts.len().hash(&mut h);
        for toast in toasts {
            toast.id.hash(&mut h);
        }
        self.trust_banner_dismissed_for.hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.frame_timing_hud_visible.hash(&mut h);
        h.finish()
    }
}
