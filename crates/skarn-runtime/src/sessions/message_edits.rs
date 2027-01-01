//! In-memory and durable message retry and edit operations for `SessionEngine`.

use super::*;

impl SessionEngine {
    // -----------------------------------------------------------------
    // RetryMessage
    // -----------------------------------------------------------------

    /// Remove the failed tail (the named user message and everything after
    /// it) and re-dispatch that message's exact content once. The named
    /// message must be an existing user turn with a recorded dispatch path;
    /// a live turn or an unknown/non-user message is refused without
    /// touching the transcript.
    pub(crate) fn retry_message(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        session_id: SessionId,
        message_id: MessageId,
    ) -> Result<RequestId, ProtocolErrorDto> {
        if envelope_session
            .as_ref()
            .is_some_and(|session| session != &session_id)
        {
            return Err(stale_session());
        }
        if self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sessions
            .get(&session_id)
            .is_none_or(|session| session.durable)
        {
            let request_id = RequestId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
            self.retry_durable_message(log, request_id.clone(), session_id, message_id)?;
            return Ok(request_id);
        }
        let (spec, text) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let session = inner
                .sessions
                .get(&session_id)
                .ok_or_else(|| unknown_session(&session_id))?;
            if session.active_request.is_some() {
                return Err(session_busy());
            }
            let message = session
                .messages
                .iter()
                .find(|message| message.message_id == message_id)
                .ok_or_else(|| unknown_message(&message_id))?;
            if message.role != MessageRole::User {
                return Err(not_a_user_message(&message_id));
            }
            let spec = message.retry.clone().ok_or_else(|| ProtocolErrorDto {
                code: "retry_unavailable".into(),
                message: "That message has no recorded dispatch to retry.".into(),
                retryable: false,
                ..Default::default()
            })?;
            (spec, message.text.clone())
        };
        if envelope_session.is_some_and(|session| session != session_id) {
            return Err(stale_session());
        }

        let request_id = RequestId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
        let target = RetryTarget {
            session_id: session_id.clone(),
            message_id,
        };
        match spec {
            RetrySpec::Chat { model_id } => self.send_chat_inner(
                log,
                Some(session_id.clone()),
                request_id.clone(),
                ChatRequestDto {
                    session_id,
                    message: text,
                    model_id,
                },
                Some(target),
            )?,
            RetrySpec::Agent {
                model_id,
                mode,
                reasoning_effort,
                system_instructions,
                temperature,
            } => self.send_agent_inner(
                log,
                Some(session_id.clone()),
                request_id.clone(),
                skarn_protocol::AgentRequestDto {
                    session_id,
                    prompt: text,
                    model_id,
                    mode,
                    reasoning_effort,
                    system_instructions,
                    temperature,
                    editor_context: None,
                    attachments: Vec::new(),
                    context_mentions: Vec::new(),
                },
                Some(target),
            )?,
        }
        Ok(request_id)
    }

    // -----------------------------------------------------------------
    // EditMessage (conversation-only rewind & resend)
    // -----------------------------------------------------------------

    /// Rewind the session to `message_id` (dropping that user message and
    /// every turn after it from the conversation while leaving files on disk
    /// untouched) and immediately re-send the edited prompt.
    pub(crate) fn edit_message(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        session_id: SessionId,
        message_id: MessageId,
        content: String,
        attachments: Vec<skarn_protocol::AttachmentDto>,
    ) -> Result<RequestId, ProtocolErrorDto> {
        if envelope_session
            .as_ref()
            .is_some_and(|session| session != &session_id)
        {
            return Err(stale_session());
        }
        let has_images = attachments
            .iter()
            .any(|a| a.kind == skarn_protocol::AttachmentKindDto::Image);
        if content.trim().is_empty() && attachments.is_empty() && !has_images {
            return Err(ProtocolErrorDto {
                code: "empty_prompt".into(),
                message: "Edited prompt cannot be empty.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        if self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sessions
            .get(&session_id)
            .is_none_or(|session| session.durable)
        {
            let request_id = RequestId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
            self.edit_durable_message(
                log,
                request_id.clone(),
                session_id,
                message_id,
                content,
                attachments,
            )?;
            return Ok(request_id);
        }
        let (spec, active_plane_id) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let session = inner
                .sessions
                .get(&session_id)
                .ok_or_else(|| unknown_session(&session_id))?;
            if session.active_request.is_some() {
                return Err(session_busy());
            }
            let message = session
                .messages
                .iter()
                .find(|message| message.message_id == message_id)
                .ok_or_else(|| unknown_message(&message_id))?;
            if message.role != MessageRole::User {
                return Err(not_a_user_message(&message_id));
            }
            let spec = message.retry.clone().unwrap_or_else(|| RetrySpec::Agent {
                model_id: session.model.clone(),
                mode: session.mode,
                reasoning_effort: session.reasoning_effort.clone(),
                system_instructions: None,
                temperature: None,
            });
            (spec, session.plane_id.clone())
        };

        let target = RetryTarget {
            session_id: session_id.clone(),
            message_id,
        };
        // Reset any remote CLI/ACP handle and truncate locally before dispatching
        // on external planes (native turns defer truncation inside `send_native_agent_turn`
        // so key/model preflight failures cannot mutate the transcript).
        let deferred_target = if !active_plane_id.is_native_skarn() {
            {
                let mut inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                truncate_for_retry(&mut inner, &target)?;
            }
            if let Some(plane) = self.planes.get(&active_plane_id) {
                plane.close_session(&session_id);
            }
            None
        } else {
            Some(target)
        };

        let request_id = RequestId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
        match spec {
            RetrySpec::Chat { model_id } => self.send_chat_inner(
                log,
                Some(session_id.clone()),
                request_id.clone(),
                ChatRequestDto {
                    session_id,
                    message: content,
                    model_id,
                },
                deferred_target,
            )?,
            RetrySpec::Agent {
                model_id,
                mode,
                reasoning_effort,
                system_instructions,
                temperature,
            } => self.send_agent_inner(
                log,
                Some(session_id.clone()),
                request_id.clone(),
                skarn_protocol::AgentRequestDto {
                    session_id,
                    prompt: content,
                    model_id,
                    mode,
                    reasoning_effort,
                    system_instructions,
                    temperature,
                    editor_context: None,
                    attachments,
                    context_mentions: Vec::new(),
                },
                deferred_target,
            )?,
        }
        Ok(request_id)
    }

    // -----------------------------------------------------------------
    // Phase 9d — RetryMessage
    // -----------------------------------------------------------------

    /// Rewind the session to just before `message_id` and re-send that user
    /// message as a new turn. The rewritten transcript drops the abandoned
    /// branch; the full history of *other* sessions is untouched.
    fn retry_durable_message(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        request_id: RequestId,
        session_id: SessionId,
        message_id: MessageId,
    ) -> Result<(), ProtocolErrorDto> {
        let store = self.store().ok_or_else(no_workspace)?;
        let (prompt, model, mode, entries) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner
                .sessions
                .get(&session_id)
                .is_some_and(|session| session.active_request.is_some())
            {
                return Err(ProtocolErrorDto {
                    code: "session_busy".into(),
                    message: "A request is already running for this session — stop it first."
                        .into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            if !inner.sessions.contains_key(&session_id) {
                let restored = self.load_session_from_disk(&session_id)?;
                inner.sessions.insert(session_id.clone(), restored);
            }
            let session = inner.sessions.get_mut(&session_id).expect("inserted above");
            let index = session
                .messages
                .iter()
                .position(|message| message.message_id == message_id)
                .ok_or_else(|| ProtocolErrorDto {
                    code: "message_not_found".into(),
                    message: "That message is not in this session.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
            if session.messages[index].role != MessageRole::User {
                return Err(ProtocolErrorDto {
                    code: "retry_requires_user_message".into(),
                    message: "Only a user message can be retried.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            let prompt = session.messages[index].text.clone();
            let loaded = store
                .load(session_id.as_str())
                .map_err(|error| session_persistence_error(&error))?
                .ok_or_else(|| unknown_session(&session_id))?;
            let durable_index = loaded
                .transcript
                .entries
                .iter()
                .position(|entry| entry.id() == message_id.as_str())
                .ok_or_else(|| unknown_message(&message_id))?;
            if loaded.transcript.entries[durable_index..]
                .iter()
                .any(|entry| {
                    let calls = match entry {
                        TranscriptEntry::ToolCalls { calls, .. } => Some(calls),
                        TranscriptEntry::Assistant { tool_calls, .. } => tool_calls.as_ref(),
                        _ => None,
                    };
                    calls.is_some_and(|calls| {
                        calls
                            .iter()
                            .any(|call| skarn_ai::plan::is_side_effecting_tool(&call.name))
                    })
                })
            {
                return Err(ProtocolErrorDto {
                    code: "retry_partial_effects".into(),
                    message: "This turn attempted side effects. Start a new turn to inspect the result; retry could duplicate writes or commands.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            let entries = loaded.transcript.entries[..durable_index].to_vec();
            store
                .rewrite_transcript(session_id.as_str(), &entries)
                .map_err(|error| session_persistence_error(&error))?;
            session.messages =
                stored_transcript_with_store(Some(&store), Some(session_id.as_str()), &entries);
            session.durable_entries = session.messages.len();
            session.pending_approval = None;
            session.pending_card = None;
            session.pending_tool_name = None;
            session.restored_park = false;
            session.updated_at = skarn_ai::now_millis();
            let model = session.model.clone();
            let mode = session.mode;
            inner.active_session = Some(session_id.clone());
            (prompt, model, mode, entries)
        };
        let _ = entries;
        self.flush_session(&session_id);
        self.send_agent(
            log,
            Some(session_id.clone()),
            request_id,
            skarn_protocol::AgentRequestDto {
                session_id: session_id.clone(),
                prompt,
                model_id: model,
                mode,
                reasoning_effort: None,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments: Vec::new(),
                context_mentions: Vec::new(),
            },
        )
    }

    /// Rewind a durable session strictly to `message_id` (conversation-only;
    /// files on disk are left untouched), clear stale turn/approval state,
    /// close any active external plane handle, persist the truncated history,
    /// and dispatch the edited prompt immediately.
    fn edit_durable_message(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        request_id: RequestId,
        session_id: SessionId,
        message_id: MessageId,
        content: String,
        attachments: Vec<skarn_protocol::AttachmentDto>,
    ) -> Result<(), ProtocolErrorDto> {
        let store = self.store().ok_or_else(no_workspace)?;
        let (model, mode, reasoning_effort, active_plane_id) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner
                .sessions
                .get(&session_id)
                .is_some_and(|session| session.active_request.is_some())
            {
                return Err(session_busy());
            }
            if !inner.sessions.contains_key(&session_id) {
                let restored = self.load_session_from_disk(&session_id)?;
                inner.sessions.insert(session_id.clone(), restored);
            }
            let session = inner.sessions.get_mut(&session_id).expect("inserted above");
            let index = session
                .messages
                .iter()
                .position(|message| message.message_id == message_id)
                .ok_or_else(|| unknown_message(&message_id))?;
            if session.messages[index].role != MessageRole::User {
                return Err(not_a_user_message(&message_id));
            }
            let loaded = store
                .load(session_id.as_str())
                .map_err(|error| session_persistence_error(&error))?
                .ok_or_else(|| unknown_session(&session_id))?;
            let durable_index = loaded
                .transcript
                .entries
                .iter()
                .position(|entry| entry.id() == message_id.as_str())
                .ok_or_else(|| unknown_message(&message_id))?;
            let entries = loaded.transcript.entries[..durable_index].to_vec();
            store
                .rewrite_transcript(session_id.as_str(), &entries)
                .map_err(|error| session_persistence_error(&error))?;
            session.messages =
                stored_transcript_with_store(Some(&store), Some(session_id.as_str()), &entries);
            session.durable_entries = session.messages.len();
            if index <= session.handoff_bridge_after_len {
                session.handoff_bridge_after_len = 0;
                session.handoff_bridge_summary = None;
            }
            clear_session_turn_state(session);
            session.updated_at = skarn_ai::now_millis();
            let model = session.model.clone();
            let mode = session.mode;
            let reasoning_effort = session.reasoning_effort.clone();
            let active_plane_id = session.plane_id.clone();
            inner.active_session = Some(session_id.clone());
            (model, mode, reasoning_effort, active_plane_id)
        };
        if !active_plane_id.is_native_skarn() {
            if let Some(plane) = self.planes.get(&active_plane_id) {
                plane.close_session(&session_id);
            }
        }
        self.flush_session(&session_id);
        self.send_agent(
            log,
            Some(session_id.clone()),
            request_id,
            skarn_protocol::AgentRequestDto {
                session_id: session_id.clone(),
                prompt: content,
                model_id: model,
                mode,
                reasoning_effort,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments,
                context_mentions: Vec::new(),
            },
        )
    }
}
