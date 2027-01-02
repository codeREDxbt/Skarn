//! Durable session lifecycle, transcript persistence hooks, switching, and disk loading.

use super::*;

impl SessionEngine {
    /// The resume picker's list (read-only; newest first).
    pub(crate) fn agent_sessions(&self) -> Vec<AgentSessionSummaryDto> {
        let Some(store) = self.store() else {
            return Vec::new();
        };
        store
            .list()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|summary| {
                Some(AgentSessionSummaryDto {
                    session_id: SessionId::new(summary.session_id).ok()?,
                    title: summary.title,
                    updated_at: summary.updated_at,
                    model: summary.model,
                    mode: summary.mode.as_str().to_owned(),
                    pending: summary.pending.map(|pending| AgentParkSummaryDto {
                        kind: pending.kind,
                        summary: pending.summary,
                    }),
                    compacted: summary.compacted,
                    message_count: summary.message_count,
                    created_at: summary.created_at,
                    branch_name: summary.branch_name,
                    pinned: summary.pinned,
                    reasoning_effort: summary.reasoning_effort,
                    project_path: summary.project_path,
                    project_name: summary.project_name,
                    title_is_custom: summary.title_is_custom,
                    plane_id: PlaneId::new(summary.plane_id)
                        .unwrap_or_else(|_| PlaneId::native_skarn()),
                    workspace_isolation: workspace_isolation_to_dto(summary.workspace_isolation),
                    worktree_path: summary.worktree_path,
                    worktree_branch: summary.worktree_branch,
                    base_repo_root: summary.base_repo_root,
                })
            })
            .collect()
    }

    /// Persist one session's new messages, metadata, and todos.
    ///
    /// Appends are incremental (one fsynced record per new message); the
    /// state/todos files are atomic replacements. A failed append leaves the
    /// durable counter unchanged so the next flush retries it.
    pub(super) fn flush_session(&self, session_id: &SessionId) {
        let mut pending = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = self.store() else {
            return;
        };
        // Queued tool records keep their arrival order relative to the message
        // tail; when they cannot land yet, leave the tail in memory too.
        if self.drain_pending_transcript(&mut pending).is_err() {
            return;
        }
        let (start, entries, pending_images, state, todos) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return;
            };
            if !session.durable {
                return;
            }
            let start = session.durable_entries.min(session.messages.len());
            let slice = &session.messages[start..];
            let entries: Vec<TranscriptEntry> = slice.iter().map(message_entry).collect();
            let pending_images: Vec<MessageImageAttachmentDto> = slice
                .iter()
                .flat_map(|msg| msg.images.iter().cloned())
                .collect();
            (
                start,
                entries,
                pending_images,
                session_state(session_id, session),
                skarn_ai::plan::snapshot(&session.plan_store).todos,
            )
        };
        for img in &pending_images {
            if let Err(err) = store.save_image_attachment(
                session_id.as_str(),
                &img.id,
                &img.mime_type,
                &img.preview_data_url,
                img.name.clone(),
                img.width,
                img.height,
            ) {
                crate::crash_log::record_warning(
                    "session_image_save",
                    &format!(
                        "Failed to persist image attachment {} for session {}: {err}",
                        img.id,
                        session_id.as_str()
                    ),
                );
            }
        }
        let mut appended = 0usize;
        for entry in &entries {
            if let Err(err) = store.append(session_id.as_str(), entry) {
                crate::crash_log::record_warning(
                    "session_transcript_append",
                    &format!(
                        "Failed to append transcript entry for session {}: {err}",
                        session_id.as_str()
                    ),
                );
                break;
            }
            appended += 1;
        }
        if let Err(err) = store.save_state(&state) {
            crate::crash_log::record_warning(
                "session_state_save",
                &format!(
                    "Failed to persist state for session {}: {err}",
                    session_id.as_str()
                ),
            );
        }
        if let Err(err) = store.save_todos(session_id.as_str(), &todos) {
            crate::crash_log::record_warning(
                "session_todos_save",
                &format!(
                    "Failed to persist todos for session {}: {err}",
                    session_id.as_str()
                ),
            );
        }
        if appended > 0 {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                let end = (start + appended).min(session.messages.len());
                session.durable_entries = end;
            }
        }
    }

    /// Append a live tool-call batch to the transcript (not part of the
    /// in-memory message tail).
    pub(super) fn record_tool_calls(
        &self,
        session_id: &SessionId,
        calls: Vec<skarn_ai::ToolCall>,
    ) -> Result<(), TranscriptAppend> {
        self.append_transcript(
            session_id,
            TranscriptEntry::ToolCalls {
                id: Uuid::new_v4().to_string(),
                timestamp: skarn_ai::now_millis(),
                calls,
            },
        )
    }

    /// Append one tool result to the transcript.
    pub(super) fn record_tool_result(
        &self,
        session_id: &SessionId,
        result: &skarn_ai::ToolResult,
    ) -> Result<(), TranscriptAppend> {
        self.append_transcript(
            session_id,
            TranscriptEntry::Tool {
                id: Uuid::new_v4().to_string(),
                timestamp: skarn_ai::now_millis(),
                call_id: result.id.clone(),
                ok: result.ok,
                content: result.content.clone(),
            },
        )
    }

    /// Record a successful compaction cursor. The transcript is not rewritten.
    pub(super) fn record_compaction(
        &self,
        session_id: &SessionId,
        cursor: skarn_ai::CompactionCursor,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.compaction = cursor;
                session.latest_usage = None;
                session.updated_at = skarn_ai::now_millis();
                session.revision = session.revision.wrapping_add(1);
            }
        }
        self.flush_session(session_id);
    }

    /// Switch the dock to a session, restoring it from disk when it is not in
    /// memory. Every session's auto-approve flag is cleared first: trust never
    /// transfers across a switch.
    pub(crate) fn switch_session(&self, session_id: &SessionId) -> Result<(), ProtocolErrorDto> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !inner.sessions.contains_key(session_id) {
            let loaded = self.load_session_from_disk(session_id)?;
            inner.sessions.insert(session_id.clone(), loaded);
        }
        for session in inner.sessions.values_mut() {
            session.auto_approve = false;
        }
        inner.activity_counter += 1;
        let activity = inner.activity_counter;
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.last_activity = activity;
        }
        inner.active_session = Some(session_id.clone());
        Ok(())
    }

    pub(super) fn current_workspace_branch(&self) -> Option<String> {
        let root = self
            .workspace_root
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()?;
        skarn_git::open_repo(&root)
            .ok()
            .and_then(|repo| repo.current_branch())
    }

    /// Create a fresh session and make it active. Its auto-approve flag is
    /// off by construction.
    #[cfg(test)]
    pub(crate) fn new_session(&self) -> Result<SessionId, ProtocolErrorDto> {
        self.new_session_with_effort(None)
    }

    /// Delete a session. Durable agent sessions also lose their on-disk store,
    /// so a deleted tab cannot be resumed later. A running turn refuses the
    /// delete (the user must stop it first).
    ///
    /// The active session changes only when the deleted session *was* active:
    /// deleting a background tab leaves the user's selection alone. The
    /// replacement is a real session the engine still owns (the most recently
    /// touched one), never a synthesized placeholder.
    #[cfg(test)]
    pub(crate) fn delete_session(&self, session_id: &SessionId) -> Result<(), ProtocolErrorDto> {
        self.delete_session_with_options(session_id, false, false)
    }

    pub(crate) fn delete_session_with_options(
        &self,
        session_id: &SessionId,
        cleanup_worktree: bool,
        force_worktree: bool,
    ) -> Result<(), ProtocolErrorDto> {
        if cleanup_worktree {
            // Run the dirty-worktree guard BEFORE deleting durable session metadata
            // so a refused cleanup leaves the session completely intact.
            self.cleanup_session_worktree(session_id, force_worktree)?;
        }
        let mut pending = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let store = self.base_store();
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let open = inner.sessions.get(session_id);
        if let Some(session) = open {
            if session.active_request.is_some()
                || inner
                    .active
                    .values()
                    .any(|request| request.session_id() == session_id)
            {
                return Err(session_busy());
            }
        }
        let known = open.is_some();
        let closed_plane_id = open.map(|session| session.plane_id.clone());
        let durable = open.is_none_or(|session| session.durable);
        match store.as_ref() {
            Some(store) => {
                // A disk-only durable session is known through its store; a
                // session that exists in neither place is a stale tab.
                if !known && !store.exists(session_id.as_str()) {
                    return Err(unknown_session(session_id));
                }
                if durable {
                    store
                        .delete(session_id.as_str())
                        .map_err(|error| session_persistence_error(&error))?;
                }
            }
            None if !known => return Err(unknown_session(session_id)),
            None => {}
        }
        // A queued retry must not resurrect a deleted session's directory.
        if let Some(store) = store {
            pending.retain(|record| {
                record.session_id != *session_id || record.store.root() != store.root()
            });
        }
        inner.sessions.remove(session_id);
        if inner.active_session.as_ref() == Some(session_id) {
            inner.active_session = inner
                .sessions
                .iter()
                .max_by_key(|(_, candidate)| candidate.last_activity)
                .map(|(id, _)| id.clone());
        }
        // Normalize any dangling pointer (a session deleted without an active
        // marker must not keep leaking the old id into the bootstrap).
        if inner
            .active_session
            .as_ref()
            .is_some_and(|id| !inner.sessions.contains_key(id))
        {
            inner.active_session = None;
        }
        drop(inner);
        drop(pending);
        if let Some(plane_id) = closed_plane_id {
            if let Some(plane) = self.planes.get(&plane_id) {
                plane.close_session(session_id);
            }
        }
        Ok(())
    }

    /// Arm/disarm session full access. The flag is session memory only.
    pub(crate) fn set_auto_approve(
        &self,
        session_id: &SessionId,
        enabled: bool,
    ) -> Result<(), ProtocolErrorDto> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(session) = inner.sessions.get_mut(session_id) else {
            return Err(ProtocolErrorDto {
                code: "session_not_found".into(),
                message: "That agent session is not open.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        session.auto_approve = enabled;
        Ok(())
    }

    /// Mirror the live plan/todo store into the durable session record after
    /// a plan or todo event. Phase 9b's events are the only writer of these
    /// fields, so this is where a reload's plan spine is captured.
    pub(super) fn sync_plan_store(&self, session_id: &SessionId) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(session) = inner.sessions.get_mut(session_id) else {
                return;
            };
            session.updated_at = skarn_ai::now_millis();
        }
        self.flush_session(session_id);
    }

    /// Restore one session from disk into the in-memory shape.
    pub(super) fn load_session_from_disk(
        &self,
        session_id: &SessionId,
    ) -> Result<ChatSession, ProtocolErrorDto> {
        let store = self.store().ok_or_else(no_workspace)?;
        let loaded = store
            .load(session_id.as_str())
            .map_err(|error| session_persistence_error(&error))?
            .ok_or_else(|| ProtocolErrorDto {
                code: "session_not_found".into(),
                message: "That agent session does not exist on disk.".into(),
                retryable: false,
                ..Default::default()
            })?;
        let now = skarn_ai::now_millis();
        let mut session = ChatSession::new(loaded.state.title.clone(), now);
        session.created_at = loaded.state.created_at;
        session.updated_at = loaded.state.updated_at;
        session.durable = true;
        session.model = loaded.state.model.clone();
        session.mode = mode_from_disk(loaded.state.mode);
        session.branch_name = loaded.state.branch_name.clone();
        session.pinned = loaded.state.pinned;
        session.reasoning_effort = loaded.state.reasoning_effort.clone();
        session.last_error = loaded
            .state
            .last_error
            .as_ref()
            .map(protocol_error_from_session_info);
        session.project_path = loaded.state.project_path.clone();
        session.project_name = loaded.state.project_name.clone();
        session.handoff_events = loaded.state.handoff_events.clone();
        session.latest_usage = loaded.state.latest_usage;
        session.title_is_custom = loaded.state.title_is_custom;
        session.plane_id =
            PlaneId::new(loaded.state.plane_id.clone()).unwrap_or_else(|_| PlaneId::native_skarn());
        session.workspace_isolation = workspace_isolation_to_dto(loaded.state.workspace_isolation);
        session.worktree_path = loaded.state.worktree_path.as_deref().map(PathBuf::from);
        session.worktree_branch = loaded.state.worktree_branch.clone();
        session.base_repo_root = loaded.state.base_repo_root.as_deref().map(PathBuf::from);
        // Phase 9b's live store hydrates from the durable record: the
        // resume picker must reopen the same plan phase, draft and todos.
        {
            let mut live = skarn_ai::plan::lock(&session.plan_store);
            live.phase = if loaded.state.plan.status == skarn_ai::PlanStatus::Proposed {
                skarn_ai::PlanPhase::Planning
            } else {
                skarn_ai::PlanPhase::Executing
            };
            live.plan = loaded
                .state
                .plan
                .plan
                .as_deref()
                .and_then(plan_draft_from_disk);
            live.todos = loaded.todos.clone();
        }
        session.compaction = loaded.state.compaction;
        session.messages = stored_transcript_with_store(
            Some(&store),
            Some(session_id.as_str()),
            &loaded.transcript.entries,
        );
        session.durable_entries = session.messages.len();
        if !session.title_is_custom && should_auto_retitle(&session.title, false) {
            if let Some(first_user) = session
                .messages
                .iter()
                .find(|m| m.role == MessageRole::User && !m.text.trim().is_empty())
            {
                let derived = derive_session_title(&first_user.text);
                if !derived.is_empty() && !is_placeholder_session_title(&derived) {
                    session.title = derived;
                }
            }
        }
        let mut msg_count_seen = 0usize;
        for entry in &loaded.transcript.entries {
            match entry {
                TranscriptEntry::ModelHandoff { mode, summary, .. } => {
                    if *mode == skarn_ai::ModelHandoffMode::Compacted {
                        if let Some(text) = summary {
                            session.handoff_bridge_summary = Some(text.clone());
                            session.handoff_bridge_after_len = msg_count_seen;
                        }
                    }
                }
                _ => {
                    msg_count_seen += 1;
                }
            }
        }
        // A restored park is shown once. It has no live request, so any
        // decision expires instead of executing (see `agent_decision`).
        if let Some(park) = loaded.state.parks.first() {
            match park {
                ParkedCard::Approval {
                    approval_id,
                    tool_name,
                    card,
                    request_id,
                    turn_id,
                    ..
                } => {
                    if let Ok(approval_id) = ApprovalId::new(approval_id.clone()) {
                        let request_id = request_id
                            .as_deref()
                            .and_then(|id| RequestId::new(id).ok())
                            .unwrap_or_else(|| {
                                RequestId::new(format!("restored-{}", approval_id.as_str()))
                                    .expect("restored request id")
                            });
                        let turn_id = turn_id
                            .as_deref()
                            .and_then(|id| TurnId::new(id).ok())
                            .unwrap_or_else(|| {
                                TurnId::new(format!("restored-{}", approval_id.as_str()))
                                    .expect("restored turn id")
                            });
                        session.pending_approval = Some(ApprovalDto {
                            approval_id: approval_id.clone(),
                            request_id,
                            turn_id,
                            session_id: session_id.clone(),
                            summary: park.summary(),
                            can_approve_all_this_turn: false,
                            plan: approval_plan(card),
                            decision_prompt: approval_prompt(card),
                        });
                        session.pending_card = Some(card.clone());
                        session.pending_tool_name = Some(tool_name.clone());
                        session.restored_park = true;
                    }
                }
                ParkedCard::Question { .. } => {}
            }
        }
        Ok(session)
    }
}
