//! Execution plane registry, routing, usage refresh, and external turn lifecycle for `SessionEngine`.

use super::*;

impl SessionEngine {
    /// Access the execution plane registry for registering adapters or inspecting routing state.
    pub fn planes(&self) -> &PlaneRegistry {
        &self.planes
    }

    /// List descriptors for all registered execution planes.
    pub fn available_planes(&self) -> Vec<PlaneDescriptor> {
        self.planes.list_planes()
    }

    /// Return the current cached, secret-free usage snapshot map across all registered planes.
    pub fn plane_usage_map(&self) -> BTreeMap<PlaneId, skarn_protocol::PlaneUsageSnapshotDto> {
        self.planes.usage_map()
    }

    /// Return the current cached, secret-free usage snapshot for a single plane.
    pub fn plane_usage(&self, plane_id: &PlaneId) -> skarn_protocol::PlaneUsageSnapshotDto {
        self.planes.usage_for(plane_id)
    }

    /// Refresh usage windows for `plane_id` (forced by user `Refresh` click or TTL-gated post-turn).
    pub fn refresh_plane_usage(
        &self,
        log: Arc<EventLog>,
        plane_id: &PlaneId,
        force: bool,
        workspace_root: Option<PathBuf>,
    ) -> Result<(), ProtocolErrorDto> {
        self.planes
            .refresh_usage(plane_id, log, force, workspace_root)
    }

    /// Atomically ensure no session has an active turn on `plane_id` and claim
    /// the exclusive CLI update slot on [`PlaneRegistry`].
    pub(crate) fn try_claim_plane_update(
        &self,
        plane_id: &PlaneId,
    ) -> Result<bool, ProtocolErrorDto> {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let session_busy_on_plane = inner
            .sessions
            .values()
            .any(|s| s.plane_id == *plane_id && s.active_request.is_some())
            || inner.active.values().any(|req| {
                inner
                    .sessions
                    .get(req.session_id())
                    .is_some_and(|s| s.plane_id == *plane_id)
            });
        if session_busy_on_plane {
            return Err(ProtocolErrorDto::new(
                "session_busy",
                "A turn is currently running on this plane. Wait for it to finish before updating.",
                true,
            ));
        }
        self.planes.try_claim_plane_update(plane_id)
    }

    /// Resolve the active execution plane for `session_id`, falling back to
    /// `NativeSkarn` if the session's saved plane is missing or unavailable.
    pub fn resolve_session_plane(
        &self,
        session_id: &SessionId,
    ) -> Result<PlaneResolution, ProtocolErrorDto> {
        let requested = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sessions
            .get(session_id)
            .map(|s| s.plane_id.clone())
            .unwrap_or_else(PlaneId::native_skarn);
        self.planes.resolve_for_session(&requested)
    }

    /// Assign a session's execution plane, rejecting mid-stream switches and
    /// unregistered/unavailable planes without mutating state. Persists the
    /// choice to durable `AgentSessionState` and closes any persistent session
    /// owned by the previous plane.
    pub fn set_session_plane(
        &self,
        session_id: &SessionId,
        plane_id: PlaneId,
    ) -> Result<(), ProtocolErrorDto> {
        let Some(target_plane) = self.planes.get(&plane_id) else {
            return Err(ProtocolErrorDto::new(
                "execution_plane_unavailable",
                format!("Execution plane '{}' is not registered.", plane_id.as_str()),
                false,
            ));
        };
        let target_desc = target_plane.descriptor();
        if !target_desc.available {
            return Err(ProtocolErrorDto::new(
                "execution_plane_unavailable",
                format!(
                    "Execution plane '{}' is not installed or available on this system.",
                    target_desc.display_name
                ),
                false,
            ));
        }

        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(session) = inner.sessions.get(session_id) {
            if session.active_request.is_some()
                || inner
                    .active
                    .values()
                    .any(|request| request.session_id() == session_id)
            {
                return Err(session_busy());
            }
        }
        let previous_plane_id = inner
            .sessions
            .get(session_id)
            .map(|session| session.plane_id.clone());
        let switching_plane = previous_plane_id
            .as_ref()
            .is_some_and(|prev| prev != &plane_id);
        let durable = inner
            .sessions
            .get(session_id)
            .is_none_or(|session| session.durable);
        if durable {
            if let Some(store) = store {
                let mut state = if let Some(session) = inner.sessions.get(session_id) {
                    session_state(session_id, session)
                } else {
                    store
                        .load_state(session_id.as_str())
                        .map_err(|e| session_persistence_error(&e))?
                        .ok_or_else(|| unknown_session(session_id))?
                };
                state.plane_id = plane_id.as_str().to_owned();
                if switching_plane {
                    // Never leak a previous plane's model ID (e.g. Gemini on Claude).
                    state.model = None;
                }
                state.updated_at = skarn_ai::now_millis();
                store
                    .save_state(&state)
                    .map_err(|e| session_persistence_error(&e))?;
            } else if !inner.sessions.contains_key(session_id) {
                return Err(no_workspace());
            }
        } else if !inner.sessions.contains_key(session_id) {
            return Err(unknown_session(session_id));
        }
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.plane_id = plane_id.clone();
            if switching_plane {
                session.model = None;
            }
            session.updated_at = skarn_ai::now_millis();
        }
        drop(inner);
        if let Some(prev) = previous_plane_id {
            if prev != plane_id {
                if let Some(old_plane) = self.planes.get(&prev) {
                    old_plane.close_session(session_id);
                }
            }
        }
        Ok(())
    }

    /// Persist a session-scoped `model_id` without modifying the global Native
    /// Skarn BYOK `active_model` setting.
    pub fn set_session_model_only(
        &self,
        session_id: &SessionId,
        model_id: Option<&str>,
    ) -> Result<(), ProtocolErrorDto> {
        let cleaned = model_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let durable = inner
            .sessions
            .get(session_id)
            .is_none_or(|session| session.durable);
        if durable {
            if let Some(store) = store {
                let mut state = if let Some(session) = inner.sessions.get(session_id) {
                    session_state(session_id, session)
                } else {
                    store
                        .load_state(session_id.as_str())
                        .map_err(|e| session_persistence_error(&e))?
                        .ok_or_else(|| unknown_session(session_id))?
                };
                state.model = cleaned.clone();
                state.updated_at = skarn_ai::now_millis();
                store
                    .save_state(&state)
                    .map_err(|e| session_persistence_error(&e))?;
            } else if !inner.sessions.contains_key(session_id) {
                return Err(no_workspace());
            }
        } else if !inner.sessions.contains_key(session_id) {
            return Err(unknown_session(session_id));
        }
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.model = cleaned;
            session.updated_at = skarn_ai::now_millis();
        }
        Ok(())
    }

    /// Effective workspace root for an external plane turn, falling back to
    /// Skarn's isolated scratch workspace directory (never `/` or `System32`).
    pub(crate) fn effective_or_scratch_workspace_root(
        &self,
        session_id: &SessionId,
        requested: Option<&Path>,
    ) -> Result<PathBuf, ProtocolErrorDto> {
        if let Some(root) = requested {
            return Ok(root.to_path_buf());
        }
        if let Some(root) = self.effective_workspace_root_for_session(session_id) {
            return Ok(root);
        }
        let scratch = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .join("scratch-workspace");
        std::fs::create_dir_all(&scratch).map_err(|err| {
            ProtocolErrorDto::new(
                "workspace_unavailable",
                format!("Could not prepare scratch workspace directory: {err}"),
                false,
            )
        })?;
        Ok(scratch)
    }

    /// Begin a single interactive turn on an external execution plane.
    /// Does NOT invoke LLM auto-titling, does NOT touch API keys, and does
    /// NOT inject system prompt overrides or cross-model transcripts.
    pub(crate) fn begin_external_turn(
        &self,
        request_id: &RequestId,
        session_id: &SessionId,
        envelope_session: Option<&SessionId>,
        turn_id: &TurnId,
        prompt: &str,
    ) -> Result<(), ProtocolErrorDto> {
        if envelope_session.is_some_and(|owner| owner != session_id) {
            return Err(stale_session());
        }
        let project_meta = self.current_project_metadata();
        let branch_name = self
            .effective_workspace_root_for_session(session_id)
            .and_then(|root| skarn_git::open_repo(&root).ok())
            .and_then(|repo| repo.current_branch());
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let session = begin_turn(
                &mut inner,
                request_id,
                session_id,
                prompt,
                None,
                Vec::new(),
                Vec::new(),
            )?;
            session.durable = true;
            session.updated_at = skarn_ai::now_millis();
            if session.project_path.is_none() && project_meta.0.is_some() {
                session.project_path = project_meta.0;
                session.project_name = project_meta.1;
            }
            if session.branch_name.is_none() {
                session.branch_name = branch_name;
            }
            if session.restored_park {
                session.pending_approval = None;
                session.pending_card = None;
                session.pending_tool_name = None;
                session.pending_question = None;
                session.pending_question_card = None;
                session.pending_question_tool_name = None;
                session.restored_park = false;
            }
            inner.active.insert(
                request_id.clone(),
                ActiveRequest::External {
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                },
            );
        }
        self.flush_session(session_id);
        Ok(())
    }

    /// Park a single-use approval card originating from an external plane (ACP / Codex).
    pub(crate) fn park_external_approval(
        &self,
        session_id: &SessionId,
        approval: ApprovalDto,
        tool_name: String,
    ) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.pending_approval = Some(approval);
                session.pending_card = None;
                session.pending_tool_name = Some(tool_name);
                session.restored_park = false;
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.flush_session(session_id);
    }

    /// Validate and consume a parked external-plane approval card strictly once.
    pub(crate) fn consume_external_approval(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<&SessionId>,
    ) -> Result<(), ProtocolErrorDto> {
        let consumed_session = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some((session_id, session)) = inner
                .sessions
                .iter_mut()
                .find(|(_, session)| {
                    session
                        .pending_approval
                        .as_ref()
                        .is_some_and(|approval| &approval.request_id == request_id)
                })
                .map(|(id, session)| (id.clone(), session))
            else {
                return Err(ProtocolErrorDto::new(
                    "approval_not_pending",
                    "No approval is pending for this request.",
                    false,
                ));
            };
            if envelope_session.is_some_and(|owner| owner != &session_id) {
                return Err(stale_session());
            }
            let pending_turn = session
                .pending_approval
                .as_ref()
                .expect("found by pending approval")
                .turn_id
                .clone();
            validate_and_consume_approval(
                &mut session.pending_approval,
                request_id,
                &session_id,
                &pending_turn,
                approval_id,
                decision,
            )
            .map_err(|_| {
                ProtocolErrorDto::new(
                    "approval_mismatch",
                    "The approval decision does not match the pending card.",
                    false,
                )
            })?;
            session.pending_card = None;
            session.pending_tool_name = None;
            session.updated_at = skarn_ai::now_millis();
            session_id
        };
        self.flush_session(&consumed_session);
        Ok(())
    }

    /// Clear a parked external approval when a turn is cancelled before the user replies.
    pub(crate) fn clear_external_approval(&self, session_id: &SessionId, approval_id: &ApprovalId) {
        let mut cleared = false;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                if session
                    .pending_approval
                    .as_ref()
                    .is_some_and(|a| &a.approval_id == approval_id)
                {
                    session.pending_approval = None;
                    session.pending_card = None;
                    session.pending_tool_name = None;
                    session.updated_at = skarn_ai::now_millis();
                    cleared = true;
                }
            }
        }
        if cleared {
            self.flush_session(session_id);
        }
    }

    /// Finalize an external plane turn, persist assistant text, clear busy state,
    /// and release active-request ownership in [`PlaneRegistry`].
    pub(crate) fn finish_external_turn(
        &self,
        request_id: &RequestId,
        session_id: &SessionId,
        assistant: Option<(MessageId, String, Option<String>)>,
        last_error: Option<ProtocolErrorDto>,
    ) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            inner.active.remove(request_id);
            if let Some(session) = inner.sessions.get_mut(session_id) {
                if session.active_request.as_ref() == Some(request_id) {
                    session.active_request = None;
                }
                self.capture_and_clear_steering(session_id, session);
                if last_error.is_some() {
                    session.queue_paused = true;
                }
                session.last_error = last_error;
                session.pending_approval = None;
                session.pending_card = None;
                session.pending_tool_name = None;
                session.restored_park = false;
                if let Some((message_id, text, model_id)) = assistant {
                    push_message(
                        session,
                        message_id,
                        MessageRole::Assistant,
                        text,
                        None,
                        model_id,
                        Vec::new(),
                        Vec::new(),
                    );
                }
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.planes.clear_active_request(request_id);
        self.flush_session(session_id);
    }
}
