//! Chat/agent send dispatch, idempotency conflict errors, and follow-up queue management.

use super::*;

pub(crate) enum QueueMutation {
    Update(RequestId, Box<skarn_protocol::AgentRequestDto>),
    Remove(RequestId),
    Reorder(Vec<RequestId>),
    Clear,
    Resume,
}

pub(crate) fn idempotency_conflict() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "idempotency_conflict".into(),
        message: "This request identity was already accepted with different content.".into(),
        retryable: false,
        ..Default::default()
    }
}

fn invalid_queue(message: &str) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "invalid_agent_queue".into(),
        message: message.into(),
        retryable: false,
        ..Default::default()
    }
}

impl SessionEngine {
    // -----------------------------------------------------------------
    // SendChat
    // -----------------------------------------------------------------

    pub(crate) fn send_chat(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        payload: ChatRequestDto,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        if envelope_session
            .as_ref()
            .is_some_and(|id| id != &payload.session_id)
        {
            return Err(stale_session());
        }
        let identity = serde_json::json!({ "kind": "chat", "request": &payload });
        if self.send_duplicate(&request_id, &identity)? {
            return Ok(());
        }
        self.send_chat_inner(log, envelope_session, request_id.clone(), payload, None)?;
        self.accepted_sends
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, identity);
        Ok(())
    }

    pub(super) fn send_chat_inner(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        payload: ChatRequestDto,
        retry: Option<RetryTarget>,
    ) -> Result<(), ProtocolErrorDto> {
        if envelope_session.is_some_and(|session| session != payload.session_id) {
            return Err(stale_session());
        }
        let api_key = self.fetch_api_key()?;
        let model = self.resolve_model_for_dispatch(payload.model_id.as_deref())?;
        let model_id = model.id.clone();
        let project_meta = self.current_project_metadata();
        let base_url = self.base_url();

        let (recorded_handoff, conversation) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(target) = &retry {
                truncate_for_retry(&mut inner, target)?;
            }
            let spec = RetrySpec::Chat {
                model_id: payload.model_id.clone(),
            };
            let session = begin_turn(
                &mut inner,
                &request_id,
                &payload.session_id,
                &payload.message,
                Some(spec),
                Vec::new(),
                Vec::new(),
            )?;
            if session.project_path.is_none() && project_meta.0.is_some() {
                session.project_path = project_meta.0;
                session.project_name = project_meta.1;
            }
            let prior_len = session.messages.len().saturating_sub(1);
            let todos_snap = skarn_ai::plan::snapshot(&session.plan_store).todos;
            let transition = self.prepare_session_handoff_in_memory(
                session,
                &base_url,
                &model,
                false,
                prior_len,
                &todos_snap,
            );
            session.model = Some(model_id.clone());
            let mut tail = conversation_tail_for_turn(session);
            if transition.normalize_history {
                skarn_ai::normalize_conversation_for_handoff(&mut tail);
            }
            if let Some(pending) = &transition.wire_notice {
                skarn_ai::inject_handoff_boundary_before_last_user(
                    &mut tail,
                    &pending.from_model_id,
                    &pending.to_model_id,
                    if transition.summary_already_bridged {
                        None
                    } else {
                        pending.summary.as_deref()
                    },
                );
            }
            let turn_id = fresh_turn_id();
            let message_id = fresh_message_id();
            let request = ChatRequest::new(model_id, tail);
            let (cancel_tx, cancel_rx) = watch::channel(false);
            inner.active.insert(
                request_id.clone(),
                ActiveRequest::Chat {
                    session_id: payload.session_id.clone(),
                    turn_id: turn_id.clone(),
                    cancel: cancel_tx,
                },
            );
            (
                transition.recorded_event,
                (turn_id, message_id, request, cancel_rx),
            )
        };
        if let Some(ev) = recorded_handoff {
            self.persist_and_emit_handoff(&log, &payload.session_id, &ev, Some(request_id.clone()));
        }
        let (turn_id, message_id, request, cancel_rx) = conversation;

        crate::async_rt::spawn(chat_relay(ChatRelayCtx {
            log,
            engine: Arc::clone(self),
            request_id,
            session_id: payload.session_id,
            turn_id,
            message_id,
            base_url: self.base_url(),
            api_key,
            request,
            cancel_rx,
        }));
        Ok(())
    }

    // -----------------------------------------------------------------
    // SendAgent
    // -----------------------------------------------------------------

    pub(crate) fn send_agent(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        payload: skarn_protocol::AgentRequestDto,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        if envelope_session
            .as_ref()
            .is_some_and(|id| id != &payload.session_id)
        {
            return Err(stale_session());
        }
        {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner
                .sessions
                .get(&payload.session_id)
                .is_some_and(|session| !session.queue.is_empty())
            {
                return Err(session_busy());
            }
        }
        let identity = serde_json::json!({ "kind": "agent", "request": &payload });
        if self.send_duplicate(&request_id, &identity)? {
            return Ok(());
        }
        self.send_agent_inner(log, envelope_session, request_id.clone(), payload, None)?;
        self.accepted_sends
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, identity);
        Ok(())
    }

    fn send_duplicate(
        &self,
        request_id: &RequestId,
        identity: &serde_json::Value,
    ) -> Result<bool, ProtocolErrorDto> {
        let accepted = self
            .accepted_sends
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        match accepted.get(request_id) {
            Some(previous) if previous == identity => Ok(true),
            Some(_) => Err(idempotency_conflict()),
            None => Ok(false),
        }
    }

    pub(crate) fn queue_agent(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        request: skarn_protocol::AgentRequestDto,
    ) -> Result<(), ProtocolErrorDto> {
        {
            let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
            if envelope_session
                .as_ref()
                .is_some_and(|id| id != &request.session_id)
            {
                return Err(stale_session());
            }
            if request.prompt.trim().is_empty()
                && !has_image_attachments(&request.attachments)
                && !has_file_attachments(&request.attachments)
                && request.context_mentions.is_empty()
            {
                return Err(invalid_queue("A queued prompt cannot be empty."));
            }
            validate_attachments(&request.attachments)?;
            let identity = serde_json::json!({ "kind": "agent", "request": &request });
            if self.send_duplicate(&request_id, &identity)? {
                return Ok(());
            }
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let session = inner
                .sessions
                .get_mut(&request.session_id)
                .ok_or_else(|| unknown_session(&request.session_id))?;
            session.queue.push(AgentQueueItemDto {
                request_id: request_id.clone(),
                request: request.clone(),
                created_at: skarn_ai::now_millis(),
                status: AgentQueueStatusDto::Queued,
                error: None,
            });
            self.accepted_sends
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(request_id, identity);
        }
        self.publish_queue(&log, &request.session_id);
        self.kick_queue(log, &request.session_id);
        Ok(())
    }

    pub(crate) fn mutate_queue(
        &self,
        log: &EventLog,
        session_id: &SessionId,
        mutation: QueueMutation,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let session = inner
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| unknown_session(session_id))?;
        match mutation {
            QueueMutation::Update(id, request) => {
                let request = *request;
                if &request.session_id != session_id
                    || (request.prompt.trim().is_empty()
                        && !has_image_attachments(&request.attachments)
                        && !has_file_attachments(&request.attachments)
                        && request.context_mentions.is_empty())
                {
                    return Err(invalid_queue(
                        "The queued prompt must target its existing session and contain text.",
                    ));
                }
                validate_attachments(&request.attachments)?;
                let item = session
                    .queue
                    .iter_mut()
                    .find(|item| item.request_id == id)
                    .ok_or_else(|| invalid_queue("That queued request does not exist."))?;
                item.request = request;
                item.status = AgentQueueStatusDto::Queued;
                item.error = None;
                self.accepted_sends
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(
                        id,
                        serde_json::json!({ "kind": "agent", "request": &item.request }),
                    );
            }
            QueueMutation::Remove(id) => {
                if !session.queue.iter().any(|item| item.request_id == id) {
                    return Err(invalid_queue("That queued request does not exist."));
                }
                session.queue.retain(|item| item.request_id != id);
            }
            QueueMutation::Reorder(ids) => {
                let unique: std::collections::BTreeSet<_> = ids.iter().collect();
                if ids.len() != session.queue.len()
                    || unique.len() != ids.len()
                    || ids
                        .iter()
                        .any(|id| !session.queue.iter().any(|item| &item.request_id == id))
                {
                    return Err(invalid_queue(
                        "Queue order must be an exact permutation of queued request IDs.",
                    ));
                }
                session.queue.sort_by_key(|item| {
                    ids.iter()
                        .position(|id| id == &item.request_id)
                        .expect("validated queue ID")
                });
            }
            QueueMutation::Clear => session.queue.clear(),
            QueueMutation::Resume => {
                session.queue_paused = false;
                if let Some(item) = session.queue.first_mut() {
                    item.status = AgentQueueStatusDto::Queued;
                    item.error = None;
                }
            }
        }
        drop(inner);
        self.publish_queue(log, session_id);
        Ok(())
    }

    fn publish_queue(&self, log: &EventLog, session_id: &SessionId) {
        let queue = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sessions
            .get(session_id)
            .map(|session| session.queue.clone());
        if let Some(queue) = queue {
            let keys = self
                .subagent_redaction_keys
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            log.record_session(
                FrontendEvent::AgentQueueChanged(scrub_serializable(
                    AgentQueueChangedDto {
                        session_id: session_id.clone(),
                        queue,
                    },
                    &keys,
                )),
                None,
                session_id.clone(),
            );
        }
    }

    /// Claims and starts at most one head. Terminal relays are the only automatic drain trigger.
    pub(crate) fn kick_queue(self: &Arc<Self>, log: Arc<EventLog>, session_id: &SessionId) {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let item = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = inner.sessions.get_mut(session_id) else {
                return;
            };
            if session.active_request.is_some() || session.queue_paused {
                return;
            }
            let Some(item) = session.queue.first_mut() else {
                return;
            };
            if item.status != AgentQueueStatusDto::Queued {
                return;
            }
            item.status = AgentQueueStatusDto::Starting;
            item.clone()
        };
        self.publish_queue(&log, session_id);
        // Recheck trust at execution, not just enqueue time. Credentials/model are checked by send.
        let result = if !self.queue_allowed.load(Ordering::SeqCst) {
            Err(ProtocolErrorDto {
                code: "workspace_trust_restart_required".into(),
                message:
                    "Workspace trust changed. Restart Skarn before resuming queued agent work."
                        .into(),
                retryable: false,
                ..Default::default()
            })
        } else {
            self.send_agent_inner(
                Arc::clone(&log),
                Some(session_id.clone()),
                item.request_id.clone(),
                item.request,
                None,
            )
        };
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                match result {
                    Ok(()) => session
                        .queue
                        .retain(|queued| queued.request_id != item.request_id),
                    Err(error) => {
                        session.queue_paused = true;
                        if let Some(head) = session.queue.first_mut() {
                            head.status = AgentQueueStatusDto::Failed;
                            head.error = Some(error);
                        }
                    }
                }
            }
        }
        self.publish_queue(&log, session_id);
    }

    pub(super) fn send_agent_inner(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        payload: skarn_protocol::AgentRequestDto,
        retry: Option<RetryTarget>,
    ) -> Result<(), ProtocolErrorDto> {
        if envelope_session
            .as_ref()
            .is_some_and(|session| session != &payload.session_id)
        {
            return Err(stale_session());
        }
        let requested_plane_id = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sessions
            .get(&payload.session_id)
            .map(|session| session.plane_id.clone())
            .unwrap_or_else(PlaneId::native_skarn);
        let resolution = self.planes.resolve_for_session(&requested_plane_id)?;
        let resolved_plane_id = resolution.resolved_id.clone();
        let effective_workspace_root =
            self.effective_workspace_root_for_session(&payload.session_id);
        self.planes
            .try_record_active_request(request_id.clone(), resolved_plane_id)?;
        if let Err(err) = resolution.plane.start_turn(
            self,
            PlaneTurnRequest {
                log,
                envelope_session,
                request_id: request_id.clone(),
                payload,
                workspace_root: effective_workspace_root,
                retry,
            },
        ) {
            self.planes.clear_active_request(&request_id);
            return Err(err);
        }
        Ok(())
    }
}
