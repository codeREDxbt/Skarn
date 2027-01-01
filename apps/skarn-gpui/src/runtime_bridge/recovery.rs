use super::*;

impl RuntimeBridge {
    pub fn trigger_untrusted_recovery(
        &mut self,
        reason: impl Into<String>,
        requested_mode: Option<AgentModeDto>,
    ) {
        let Some(proj) = self.active_project() else {
            return;
        };
        if self.is_active_workspace_trusted() {
            return;
        }
        self.pending_untrusted_recovery = Some(PendingUntrustedRecovery {
            reason: reason.into(),
            requested_mode,
            workspace_key: project_key(Some(&proj.root)),
        });
    }

    pub fn active_recovery_state(&self) -> Option<ComposerRecoveryState> {
        let session = self.active_session()?;

        // 1. Workspace folder missing on disk (highest priority).
        if let Some(proj_path) = session.project_path.as_deref() {
            let clean = skarn_fs::strip_verbatim_prefix(proj_path.trim()).into_owned();
            let already_relinked = self
                .relinked_missing_folder_sessions
                .get(&session.session_id)
                .is_some_and(|old| project_key(Some(old)) == project_key(Some(&clean)));
            if !clean.is_empty() && !already_relinked && !self.dir_exists_cached(&clean) {
                return Some(ComposerRecoveryState::FolderMissing {
                    path: clean,
                    session_id: session.session_id.clone(),
                });
            }
        } else if let Some(root) = self.workspace_root() {
            let clean = skarn_fs::strip_verbatim_prefix(root.trim()).into_owned();
            if !clean.is_empty() && !self.dir_exists_cached(&clean) {
                return Some(ComposerRecoveryState::FolderMissing {
                    path: clean,
                    session_id: session.session_id.clone(),
                });
            }
        }

        // 2. Workspace trust required (resolves PR #13 follow-up inline).
        if let Some(proj) = self.active_project() {
            if !self.is_active_workspace_trusted() {
                let ws_key = project_key(Some(&proj.root));
                if let Some(pending) = self.pending_untrusted_recovery.as_ref() {
                    if pending.workspace_key == ws_key {
                        return Some(ComposerRecoveryState::WorkspaceUntrusted {
                            reason: pending.reason.clone(),
                            requested_mode: pending.requested_mode,
                        });
                    }
                }
                if let Some(err) = session.last_error.as_ref() {
                    if is_untrusted_error(&err.code, &err.message) {
                        let sig = format!("{}:{}", err.code, err.message);
                        if self.dismissed_turn_error_for.as_ref()
                            != Some(&(session.session_id.clone(), sig))
                        {
                            return Some(ComposerRecoveryState::WorkspaceUntrusted {
                                reason: "Trust this workspace to allow file edits and commands"
                                    .to_string(),
                                requested_mode: None,
                            });
                        }
                    }
                }
            }
        }

        // 3. Branch drift relative to the session's recorded starting/expected branch.
        if let Some(proj) = self.active_project() {
            let same_workspace = match session.project_path.as_deref() {
                Some(p) => project_key(Some(p)) == project_key(Some(&proj.root)),
                None => true,
            };
            if same_workspace && self.git_is_repo {
                if let (Some(expected), Some(current)) = (
                    session
                        .branch_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    self.git_branch
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                ) {
                    if expected != current {
                        return Some(ComposerRecoveryState::BranchDrifted {
                            session_id: session.session_id.clone(),
                            expected: expected.to_string(),
                            current: current.to_string(),
                        });
                    }
                }
            }
        }

        // 4. Most recent turn failed due to provider/auth/model error.
        if !self.is_active_turn_running() {
            if let Some(err) = session.last_error.as_ref() {
                if !is_untrusted_error(&err.code, &err.message) {
                    let sig = format!("{}:{}", err.code, err.message);
                    if self.dismissed_turn_error_for.as_ref()
                        != Some(&(session.session_id.clone(), sig))
                    {
                        let last_user = session
                            .messages
                            .iter()
                            .rev()
                            .find(|m| m.role == skarn_protocol::MessageRole::User);
                        return Some(ComposerRecoveryState::TurnFailed {
                            session_id: session.session_id.clone(),
                            message: compact_human_error(&err.message),
                            retry_message_id: last_user.map(|m| m.message_id.clone()),
                            retry_prompt: last_user.map(|m| m.text.clone()),
                        });
                    }
                }
            }
        }

        None
    }

    pub fn dismiss_recovery_bar(&mut self, cx: &mut Context<Self>) {
        match self.active_recovery_state() {
            Some(ComposerRecoveryState::WorkspaceUntrusted { .. }) => {
                self.pending_untrusted_recovery = None;
                if let Some(session) = self.active_session() {
                    if let Some(err) = session.last_error.as_ref() {
                        if is_untrusted_error(&err.code, &err.message) {
                            let sig = format!("{}:{}", err.code, err.message);
                            self.dismissed_turn_error_for = Some((session.session_id.clone(), sig));
                        }
                    }
                }
                cx.notify();
            }
            Some(ComposerRecoveryState::TurnFailed { session_id, .. }) => {
                if let Some(session) = self
                    .snapshot
                    .sessions
                    .iter()
                    .find(|s| s.session_id == session_id)
                {
                    if let Some(err) = session.last_error.as_ref() {
                        let sig = format!("{}:{}", err.code, err.message);
                        self.dismissed_turn_error_for = Some((session_id, sig));
                    }
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn restore_expected_branch(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ComposerRecoveryState::BranchDrifted { expected, .. }) =
            self.active_recovery_state()
        else {
            return false;
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitSwitchBranch {
                name: expected.clone(),
            },
            None,
        ));
        match res {
            Ok(_) => {
                self.last_error = None;
                self.refresh_git(cx);
                self.push_toast(
                    ToastTone::Ok,
                    format!("Restored branch {expected}"),
                    None,
                    None,
                    cx,
                );
                true
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Warn,
                    format!("Could not switch to {expected}"),
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn keep_current_branch(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ComposerRecoveryState::BranchDrifted {
            session_id,
            current,
            ..
        }) = self.active_recovery_state()
        else {
            return false;
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::SetSessionExpectedBranch {
                session_id: session_id.clone(),
                branch_name: Some(current.clone()),
            },
            Some(session_id.clone()),
        ));
        match res {
            Ok(_) => {
                if let Some(session) = self
                    .snapshot
                    .sessions
                    .iter_mut()
                    .find(|s| s.session_id == session_id)
                {
                    session.branch_name = Some(current.clone());
                }
                self.resync_from_runtime();
                cx.notify();
                true
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Warn,
                    "Could not update session branch",
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn retry_prompt_for_turn(&mut self, prompt: String, cx: &mut Context<Self>) -> bool {
        if self.is_active_turn_running() || prompt.trim().is_empty() {
            return false;
        }
        self.dismissed_turn_error_for = None;
        self.send_prompt(prompt, cx);
        true
    }

    pub fn retry_last_failed_turn(&mut self, cx: &mut Context<Self>) {
        let Some(ComposerRecoveryState::TurnFailed {
            session_id,
            retry_message_id,
            retry_prompt,
            ..
        }) = self.active_recovery_state()
        else {
            return;
        };
        self.dismissed_turn_error_for = None;
        if let Some(message_id) = retry_message_id {
            let res = self.runtime.dispatch_result(self.envelope(
                FrontendCommand::RetryMessage {
                    session_id: session_id.clone(),
                    message_id,
                },
                Some(session_id.clone()),
            ));
            match res {
                Ok(_) => {
                    self.pending_turn_start_ms.insert(session_id, now_unix_ms());
                    self.ensure_turn_timer(cx);
                    self.resync_from_runtime();
                    cx.notify();
                }
                Err(err) => {
                    self.last_error = Some(err.message.clone());
                    self.push_toast(
                        ToastTone::Warn,
                        "Retry unavailable",
                        Some(err.message),
                        None,
                        cx,
                    );
                    cx.notify();
                }
            }
            return;
        }
        if let Some(prompt) = retry_prompt.filter(|p| !p.trim().is_empty()) {
            self.send_prompt(prompt, cx);
        }
    }

    /// Open a modified file from an inline turn file-change pill.
    /// In `AgentsWindow` opens the Right Inspector readable `FilePreviewPaneView` (`Preview | Diff`);
    /// in `EditorWindow` opens or focuses its diff tab in the center workbench.
    pub(super) fn upsert_turn_checkpoint(&mut self, summary: TurnCheckpointSummaryDto) {
        self.turn_checkpoints
            .retain(|cp| !(cp.session_id == summary.session_id && cp.turn_id == summary.turn_id));
        self.turn_checkpoints.push(summary);
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
    }

    pub fn checkpoint_for_turn(
        &self,
        session_id: &SessionId,
        turn_id: &str,
    ) -> Option<&TurnCheckpointSummaryDto> {
        self.turn_checkpoints
            .iter()
            .find(|cp| &cp.session_id == session_id && cp.turn_id.as_str() == turn_id)
    }

    /// Returns `true` iff `(session_id, turn_id)` has a valid, un-undone, conflict-free
    /// checkpoint in `skarn-runtime` with no later non-undone checkpoint or dirty buffer
    /// touching any of the same workspace files.
    pub fn is_checkpoint_safely_undoable(&self, session_id: &SessionId, turn_id: &str) -> bool {
        let Some((idx, cp)) = self
            .turn_checkpoints
            .iter()
            .enumerate()
            .find(|(_, cp)| &cp.session_id == session_id && cp.turn_id.as_str() == turn_id)
        else {
            return false;
        };
        if cp.undone || !cp.conflicts.is_empty() || cp.files.is_empty() {
            return false;
        }
        let norm = |p: &str| {
            let replaced = p.replace('\\', "/");
            #[cfg(windows)]
            {
                replaced.to_ascii_lowercase()
            }
            #[cfg(not(windows))]
            {
                replaced
            }
        };
        let touched: HashSet<String> = cp.files.iter().map(|f| norm(&f.path)).collect();
        // Invalidate if any later non-undone checkpoint in the same session edited the same file.
        for (other_idx, other) in self.turn_checkpoints.iter().enumerate() {
            if other_idx == idx || &other.session_id != session_id || other.undone {
                continue;
            }
            let is_later = other.created_at_ms > cp.created_at_ms
                || (other.created_at_ms == cp.created_at_ms && other_idx > idx);
            if is_later && other.files.iter().any(|f| touched.contains(&norm(&f.path))) {
                return false;
            }
        }
        // Also bail cleanly if an open editor buffer for any touched file has unsaved edits.
        !self
            .open_buffers
            .iter()
            .any(|b| b.dirty && touched.contains(&norm(b.path.as_str())))
    }

    /// Dispatch safe atomic `UndoAgentTurn` via `skarn-runtime` / `TurnCheckpointStore`.
    pub fn undo_agent_turn(
        &mut self,
        session_id: SessionId,
        turn_id: TurnId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let file_count = self
            .checkpoint_for_turn(&session_id, turn_id.as_str())
            .map(|cp| cp.files.len())
            .unwrap_or(0);
        let env = self.envelope(
            FrontendCommand::UndoAgentTurn {
                session_id: session_id.clone(),
                turn_id,
            },
            Some(session_id),
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                self.resync_from_runtime();
                self.reload_git_repo_entries();
                self.push_toast(
                    ToastTone::Ok,
                    format!(
                        "Undone {file_count} {}",
                        if file_count == 1 {
                            "file edit"
                        } else {
                            "file edits"
                        }
                    ),
                    None,
                    None,
                    cx,
                );
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.resync_from_runtime();
                self.push_toast(
                    ToastTone::Warn,
                    "Undo unavailable",
                    Some(err.message.clone()),
                    None,
                    cx,
                );
                cx.notify();
                Err(err.message)
            }
        }
    }
}
