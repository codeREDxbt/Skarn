use super::*;

impl RuntimeBridge {
    /// Read-only: whether the active session runs inside a Skarn-managed Git worktree.
    pub fn active_session_is_worktree(&self) -> bool {
        self.active_session().is_some_and(|s| {
            s.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree
                && s.worktree_path
                    .as_deref()
                    .is_some_and(|p| !p.trim().is_empty())
        })
    }

    /// Read-only: checked-out branch of the active session's managed worktree, if any.
    pub fn active_session_worktree_branch(&self) -> Option<&str> {
        let session = self.active_session()?;
        if session.workspace_isolation != skarn_protocol::WorkspaceIsolation::Worktree {
            return None;
        }
        session
            .worktree_branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
    }

    /// Read-only: effective workspace root for the active session (linked
    /// worktree root when isolated, otherwise the open workspace root).
    pub fn active_effective_workspace_root(&self) -> Option<&str> {
        if let Some(session) = self.active_session() {
            if session.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree {
                if let Some(wt) = session
                    .worktree_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                {
                    return Some(wt);
                }
            }
        }
        self.bootstrap.workspace.root.as_deref()
    }

    /// Resolve explicit `(plane_id, model_id, reasoning_effort)` arguments for
    /// creating a session from the empty welcome screen (`active_session_id == None`).
    pub(crate) fn draft_create_session_args(
        &self,
    ) -> (
        Option<skarn_protocol::PlaneId>,
        Option<String>,
        Option<String>,
    ) {
        if self.active_session_id.is_some() {
            return (None, None, None);
        }
        let resolved = self.resolved_draft_plane();
        let model_for_plane = if resolved.id.is_native_skarn() {
            self.draft_model_id
                .clone()
                .or_else(|| self.selected_model_id.clone())
                .or_else(|| self.bootstrap.active_model_id.clone())
        } else {
            self.draft_model_id
                .clone()
                .or_else(|| resolved.models.first().map(|m| m.id.clone()))
        };
        (
            Some(resolved.id),
            model_for_plane,
            self.draft_reasoning_effort.clone(),
        )
    }

    /// Create a new session with opt-in workspace isolation (defaults to `Direct`).
    /// When creating from the empty welcome screen (`active_session_id == None`),
    /// forwards the draft execution plane, model, and reasoning effort explicitly
    /// so turn 1 launches directly on the selected plane.
    pub fn create_session_with_isolation(
        &mut self,
        isolation: skarn_protocol::WorkspaceIsolation,
        base_ref: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let (plane_id, model_id, reasoning_effort) = self.draft_create_session_args();
        let env = self.envelope(
            FrontendCommand::CreateSession {
                isolation,
                base_ref,
                plane_id,
                model_id,
                reasoning_effort,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        match res {
            Ok(skarn_protocol::CommandResultDto::NewSession(created)) => {
                self.active_session_id = Some(created.session_id);
                self.clear_reply_state();
                self.last_error = None;
            }
            Ok(_) => {}
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    /// Safely remove a session's managed Git worktree. Returns
    /// `Err(ProtocolErrorDto)` (e.g. code `"dirty_worktree"`) when `force == false`
    /// and uncommitted changes exist, so the Workspace HUD popover can render an
    /// inline two-step confirmation without emitting a noisy error toast.
    pub fn cleanup_session_worktree(
        &mut self,
        session_id: SessionId,
        force: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let env = self.envelope(
            FrontendCommand::CleanupWorktree {
                session_id: session_id.clone(),
                force,
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        let out = match res {
            Ok(_) => {
                self.last_error = None;
                Ok(())
            }
            Err(err) => {
                if force || err.code != "dirty_worktree" {
                    self.last_error = Some(err.message.clone());
                    self.push_toast(
                        ToastTone::Error,
                        "Could not remove worktree",
                        Some(err.message.clone()),
                        Some(SoundCue::Error),
                        cx,
                    );
                }
                Err(err)
            }
        };
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
        out
    }

    pub fn pin_session(&mut self, session_id: SessionId, pinned: bool, cx: &mut Context<Self>) {
        let env = self.envelope(
            FrontendCommand::SetSessionPinned {
                session_id: session_id.clone(),
                pinned,
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn rename_session(&mut self, session_id: SessionId, title: String, cx: &mut Context<Self>) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let env = self.envelope(
            FrontendCommand::RenameSession {
                session_id: session_id.clone(),
                title: trimmed.to_string(),
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn delete_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        self.delete_session_with_options(session_id, false, false, cx);
    }

    pub fn delete_session_with_options(
        &mut self,
        session_id: SessionId,
        cleanup_worktree: bool,
        force_worktree: bool,
        cx: &mut Context<Self>,
    ) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let was_active = self.active_session_id.as_ref() == Some(&session_id);
        let env = self.envelope(
            FrontendCommand::DeleteSession {
                session_id: session_id.clone(),
                cleanup_worktree,
                force_worktree,
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        if ok {
            self.projection.remove_session(&session_id);
            self.unread_sessions.remove(&session_id);
            self.active_turn_anchor.remove(&session_id);
            self.pending_turn_start_ms.remove(&session_id);
            self.user_cancelled_sessions.remove(&session_id);
            if was_active {
                self.last_stream_message_id = None;
                self.clear_reply_state();
            }
        }
        self.resync_from_runtime();
        // Ensure safe fallback if active session was deleted (never leave a dangling id).
        if ok && (was_active || self.active_session_id.as_ref() == Some(&session_id)) {
            if self.active_session_id.as_ref() == Some(&session_id) {
                self.active_session_id = self
                    .snapshot
                    .sessions
                    .iter()
                    .find(|s| s.session_id != session_id)
                    .map(|s| s.session_id.clone());
            }
            self.last_stream_message_id = None;
            self.clear_reply_state();
        }
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn new_session(&mut self, cx: &mut Context<Self>) {
        self.clear_reply_state();
        let env = self.envelope(FrontendCommand::NewSession, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn switch_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        self.clear_reply_state();
        self.last_stream_message_id = None;
        self.unread_sessions.remove(&session_id);
        self.active_session_id = Some(session_id.clone());
        let env = self.envelope(
            FrontendCommand::SwitchSession {
                session_id: session_id.clone(),
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }
}
