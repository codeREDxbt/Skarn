//! Rules loading, scoped grants, checkpoints, workspace root, store access, and transcript persistence for `SessionEngine`.

use super::*;

impl SessionEngine {
    pub(crate) fn global_agents_md_path(&self) -> PathBuf {
        self.app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .join("AGENTS.md")
    }

    pub(crate) fn load_and_cache_rules(&self, root: &Path, trusted: bool) -> RulesLoadedDto {
        let global_path = self.global_agents_md_path();
        let loaded = RulesLoader::load_rules(Some(global_path.as_path()), root, trusted);
        let sources: Vec<RuleSourceDto> = loaded.sources.iter().map(rule_source_dto).collect();
        *self
            .rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = (
            sources.clone(),
            loaded.effective_instructions,
            loaded.rules_digest,
        );
        let session_id = self.active_session_id();
        RulesLoadedDto {
            session_id,
            workspace_trusted: trusted,
            sources,
        }
    }

    pub(crate) fn load_scratch_rules(&self, session_id: Option<SessionId>) -> RulesLoadedDto {
        let global_path = self.global_agents_md_path();
        let mut sources = Vec::new();
        let mut instructions = String::new();
        if global_path.is_file() {
            if let Ok(text) = std::fs::read_to_string(&global_path) {
                if !text.trim().is_empty() {
                    instructions = text.trim().to_owned();
                    sources.push(RuleSourceDto {
                        path: skarn_fs::display_path(&global_path),
                        scope: RuleScopeDto::Global,
                        active: true,
                        inactive_reason: None,
                        digest: None,
                    });
                }
            }
        }
        *self
            .rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            (sources.clone(), instructions, None);
        RulesLoadedDto {
            session_id,
            workspace_trusted: false,
            sources,
        }
    }

    pub(crate) fn clear_rules_cache(&self) {
        *self
            .rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = (Vec::new(), String::new(), None);
    }

    pub(crate) fn rules_in_effect_dto(&self) -> Vec<RuleSourceDto> {
        self.rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .0
            .clone()
    }

    pub(crate) fn scoped_grants_dto(&self) -> Vec<ScopedGrantDto> {
        self.scoped_policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries()
            .iter()
            .map(scoped_grant_dto)
            .collect()
    }

    pub(crate) fn turn_checkpoints_dto(&self) -> Vec<TurnCheckpointSummaryDto> {
        self.turn_checkpoints
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn sync_persisted_grants(&self) {
        let entries = self
            .scoped_policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries()
            .to_vec();
        let hook = self
            .sync_grants_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook(&entries);
        }
    }

    pub(crate) fn revoke_scoped_grant(
        &self,
        action_class: ActionClassDto,
        target_pattern: &str,
    ) -> Vec<ScopedGrantDto> {
        {
            let mut store = self
                .scoped_policy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            store.revoke(action_class_from_dto(action_class), target_pattern);
        }
        self.sync_persisted_grants();
        self.scoped_grants_dto()
    }

    pub(crate) fn record_turn_checkpoint(
        &self,
        session_id: &SessionId,
        manifest: &TurnCheckpointManifest,
    ) -> TurnCheckpointSummaryDto {
        let summary = checkpoint_summary_dto(session_id, manifest, false, Vec::new());
        let mut guard = self
            .turn_checkpoints
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.retain(|item| !(item.session_id == *session_id && item.turn_id == summary.turn_id));
        guard.push(summary.clone());
        summary
    }

    pub(super) fn workspace_reader_for(&self, root: &Path) -> Arc<dyn WorkspaceStateReader> {
        let ws = self
            .workspace
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match ws {
            Some(workspace) => Arc::new(DesktopWorkspaceReader::new(
                root.to_path_buf(),
                workspace,
                Arc::clone(&self.trust),
            )),
            None => Arc::new(skarn_decision::FilesystemWorkspaceReader::new(
                root,
                self.trust.is_trusted(),
                self.trust.effective_local_only(),
            )),
        }
    }

    #[allow(clippy::result_large_err)]
    pub(crate) fn undo_or_reapply_turn(
        &self,
        session_id: &SessionId,
        turn_id: &TurnId,
        undo: bool,
    ) -> Result<TurnCheckpointSummaryDto, (Option<TurnCheckpointSummaryDto>, ProtocolErrorDto)>
    {
        let root = self
            .effective_workspace_root_for_session(session_id)
            .ok_or_else(|| (None, no_workspace()))?;
        let ws_id = workspace_id_for(&root);
        let store = self
            .checkpoint_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let manifest = store
            .load_manifest(ws_id.as_str(), session_id.as_str(), turn_id.as_str())
            .map_err(|err| {
                (
                    None,
                    ProtocolErrorDto {
                        code: "checkpoint_not_found".into(),
                        message: format!("Turn checkpoint not found: {err}"),
                        retryable: false,
                        ..Default::default()
                    },
                )
            })?;
        let reader = self.workspace_reader_for(&root);
        let op = if undo {
            store.undo_turn(
                &root,
                ws_id.as_str(),
                session_id.as_str(),
                turn_id.as_str(),
                Some(reader.as_ref()),
            )
        } else {
            store.reapply_turn(
                &root,
                ws_id.as_str(),
                session_id.as_str(),
                turn_id.as_str(),
                Some(reader.as_ref()),
            )
        };
        match op {
            Ok(()) => {
                self.refresh_workspace_buffers();
                let summary = checkpoint_summary_dto(session_id, &manifest, undo, Vec::new());
                let mut guard = self
                    .turn_checkpoints
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.retain(|item| !(item.session_id == *session_id && item.turn_id == *turn_id));
                guard.push(summary.clone());
                Ok(summary)
            }
            Err(CheckpointError::Conflict(conflicts)) => {
                let conflict_dtos: Vec<UndoConflictDto> = conflicts
                    .iter()
                    .map(|c| UndoConflictDto {
                        path: c.rel_path.clone(),
                        reason: c.reason.clone(),
                    })
                    .collect();
                let current_undone = self
                    .turn_checkpoints
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .iter()
                    .find(|item| item.session_id == *session_id && item.turn_id == *turn_id)
                    .is_some_and(|item| item.undone);
                let summary =
                    checkpoint_summary_dto(session_id, &manifest, current_undone, conflict_dtos);
                Err((
                    Some(summary),
                    ProtocolErrorDto {
                        code: "checkpoint_conflict".into(),
                        message: "Cannot apply turn checkpoint due to local file or buffer edits."
                            .into(),
                        retryable: false,
                        ..Default::default()
                    },
                ))
            }
            Err(err) => Err((
                None,
                ProtocolErrorDto {
                    code: "checkpoint_failed".into(),
                    message: format!("Turn checkpoint operation failed: {err}"),
                    retryable: false,
                    ..Default::default()
                },
            )),
        }
    }

    pub(crate) fn set_question_countdown_paused(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        paused: bool,
    ) -> Result<(), ProtocolErrorDto> {
        let loop_id = Uuid::parse_str(approval_id.as_str()).map_err(|_| ProtocolErrorDto {
            code: "approval_mismatch".into(),
            message: "The approval id does not name a pending approval.".into(),
            retryable: false,
            ..Default::default()
        })?;
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let matches_pending = inner.sessions.values().any(|session| {
            session.pending_question.as_ref().is_some_and(|pending| {
                &pending.request_id == request_id && &pending.approval_id == approval_id
            }) || session.pending_approval.as_ref().is_some_and(|pending| {
                pending.decision_prompt.is_some()
                    && &pending.request_id == request_id
                    && &pending.approval_id == approval_id
            })
        });
        if !matches_pending {
            return Err(ProtocolErrorDto {
                code: "approval_not_pending".into(),
                message: "No matching question card is currently pending.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        let Some(ActiveRequest::Agent { decisions, .. }) = inner.active.get(request_id) else {
            return Err(ProtocolErrorDto {
                code: "approval_expired".into(),
                message: "The turn this question belongs to has ended.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        decisions
            .send((
                loop_id,
                skarn_ai::AgentDecision::SetQuestionCountdownPaused(paused),
            ))
            .map_err(|_| ProtocolErrorDto {
                code: "approval_expired".into(),
                message: "The turn this question belongs to has ended.".into(),
                retryable: false,
                ..Default::default()
            })
    }

    pub(crate) fn set_workspace_root(&self, root: Option<PathBuf>) {
        let changed = {
            let mut current = self
                .workspace_root
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *current == root {
                false
            } else {
                *current = root.clone();
                true
            }
        };
        if !changed {
            return;
        }
        let mut external_to_cancel: Vec<(RequestId, SessionId)> = Vec::new();
        let mut sessions_to_close: Vec<(SessionId, PlaneId)> = Vec::new();
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        for (req_id, active) in &inner.active {
            match active {
                ActiveRequest::Chat { cancel, .. } => {
                    let _ = cancel.send(true);
                }
                ActiveRequest::Agent { decisions, .. } => {
                    let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
                    self.subagents.cancel_parent(active.session_id().as_str());
                }
                ActiveRequest::External { session_id, .. } => {
                    external_to_cancel.push((req_id.clone(), session_id.clone()));
                }
            }
        }
        for (sid, sess) in &inner.sessions {
            if !sess.plane_id.is_native_skarn() {
                sessions_to_close.push((sid.clone(), sess.plane_id.clone()));
            }
        }
        inner.sessions.clear();
        inner.active.clear();
        inner.active_session = None;
        drop(inner);
        for (req_id, sid) in external_to_cancel {
            if let Some(plane_id) = self.planes.plane_for_request(&req_id) {
                if let Some(plane) = self.planes.get(&plane_id) {
                    let _ = plane.cancel_turn(
                        self,
                        PlaneCancelRequest {
                            request_id: req_id,
                            envelope_session: Some(sid),
                        },
                    );
                }
            }
        }
        for (sid, plane_id) in sessions_to_close {
            if let Some(plane) = self.planes.get(&plane_id) {
                plane.close_session(&sid);
            }
        }
        self.turn_checkpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        match root.as_ref() {
            Some(path) => {
                let trusted = self.trust.is_trusted();
                let _ = self.load_and_cache_rules(path, trusted);
            }
            None => self.clear_rules_cache(),
        }
    }

    pub(crate) fn set_queue_allowed(&self, allowed: bool) {
        self.queue_allowed.store(allowed, Ordering::SeqCst);
    }

    // -----------------------------------------------------------------
    // Phase 9d — durable sessions
    // -----------------------------------------------------------------

    pub(super) fn current_project_metadata(&self) -> (Option<String>, Option<String>) {
        let root = self
            .workspace_root
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match root {
            Some(path) => (
                Some(skarn_fs::display_path(&path)),
                Some(skarn_settings::project_basename(&path)),
            ),
            None => (None, None),
        }
    }

    fn store_for_project_root(&self, root: Option<&Path>) -> Result<AgentSessionStore, ()> {
        let current = self.config.key_source.get().map_err(|_| ())?;
        if let Some(key) = current {
            self.register_subagent_redaction_key(&key);
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let base_store = match root {
            Some(project_root) => AgentSessionStore::new(project_root),
            None => {
                let scratch_dir = self
                    .app_data_dir
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .join("scratch-sessions");
                AgentSessionStore::from_store_root(scratch_dir)
            }
        };
        Ok(keys
            .iter()
            .fold(base_store, |store, key| store.with_redaction_key(key)))
    }

    /// The store rooted at the live workspace, or `<app_data_dir>/scratch-sessions`
    /// when in Scratch (`No Project`) mode.
    pub(super) fn store(&self) -> Option<AgentSessionStore> {
        self.store_with_keys().ok().flatten()
    }

    /// [`Self::store`] that distinguishes a transient keyring failure (`Err`)
    /// from an unconfigured store (`Ok(None)`). Writing without the active key
    /// would leak it into the durable transcript.
    pub(super) fn store_with_keys(&self) -> Result<Option<AgentSessionStore>, ()> {
        let root = self
            .workspace_root
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if root.is_none() && !self.allow_scratch_store.load(Ordering::SeqCst) {
            return Ok(None);
        }
        self.store_for_project_root(root.as_deref()).map(Some)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn save_pending_image_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
        mime_type: &str,
        data_base64: &str,
        name: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<(), String> {
        let Some(store) = self.store() else {
            return Ok(());
        };
        store
            .save_image_attachment(
                session_id,
                attachment_id,
                mime_type,
                data_base64,
                name,
                width,
                height,
            )
            .map_err(|err| err.to_string())
    }

    pub(crate) fn remove_pending_image_attachment(&self, session_id: &str, attachment_id: &str) {
        if let Some(store) = self.store() {
            store.remove_image_attachment(session_id, attachment_id);
        }
    }

    /// Append one live transcript record. A transient keyring failure queues
    /// the record instead of dropping it; the next successful store access
    /// retries the whole queue in arrival order.
    pub(super) fn append_transcript(
        &self,
        session_id: &SessionId,
        entry: TranscriptEntry,
    ) -> Result<(), TranscriptAppend> {
        let store = match self.store_with_keys() {
            Ok(Some(store)) => store,
            Ok(None) => return Err(TranscriptAppend::Failed),
            Err(()) => {
                self.pending_transcript
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(PendingTranscriptRecord {
                        session_id: session_id.clone(),
                        entry,
                    });
                return Err(TranscriptAppend::Queued);
            }
        };
        // Earlier records must land first: a queued call cannot follow its
        // own result on disk.
        self.drain_pending_transcript(&store)?;
        store
            .append(session_id.as_str(), &entry)
            .map_err(|_| TranscriptAppend::Failed)
    }

    /// Append every queued record, keeping the queue intact when an append
    /// fails so a later retry still delivers it.
    pub(super) fn drain_pending_transcript(
        &self,
        store: &AgentSessionStore,
    ) -> Result<(), TranscriptAppend> {
        let mut pending = self
            .pending_transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while let Some(record) = pending.first() {
            store
                .append(record.session_id.as_str(), &record.entry)
                .map_err(|_| TranscriptAppend::Failed)?;
            pending.remove(0);
        }
        Ok(())
    }

    /// Retry queued tool records. `Ok(())` when nothing is queued, even while
    /// the keyring is unavailable.
    pub(super) fn persist_pending_transcript(&self) -> Result<(), ()> {
        if self
            .pending_transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_empty()
        {
            return Ok(());
        }
        let store = self.store_with_keys().map_err(|_| ())?.ok_or(())?;
        self.drain_pending_transcript(&store).map_err(|_| ())
    }
}
