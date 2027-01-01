//! Turn stop/steering controls, subagent relay bootstrap, and approval decision dispatch.

use super::*;

/// A queued mid-flight steering note attached to a running session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueuedSteeringNote {
    pub id: String,
    pub text: String,
}

/// Wraps any `skarn_ai::ChatStream` and injects queued mid-flight steering notes
/// as a user message immediately before the next round starts.
pub(super) struct SteeringChatStream<C> {
    inner: C,
    queue: Arc<Mutex<Vec<QueuedSteeringNote>>>,
}

impl<C> SteeringChatStream<C> {
    pub(super) fn new(inner: C, queue: Arc<Mutex<Vec<QueuedSteeringNote>>>) -> Self {
        Self { inner, queue }
    }

    pub(super) fn drain_into_request(&self, request: &mut skarn_ai::ChatRequest) -> usize {
        let notes = {
            let mut guard = self.queue.lock().unwrap_or_else(|p| p.into_inner());
            if guard.is_empty() {
                return 0;
            }
            std::mem::take(&mut *guard)
        };
        let count = notes.len();
        let body = if count == 1 {
            notes[0].text.clone()
        } else {
            notes
                .iter()
                .enumerate()
                .map(|(idx, n)| format!("{}. {}", idx + 1, n.text))
                .collect::<Vec<_>>()
                .join("\n")
        };
        request.messages.push(ChatMessage::user(format!(
            "[Mid-flight steering note from user — incorporate before continuing:]\n{body}"
        )));
        count
    }
}

impl<C: skarn_ai::ChatStream> skarn_ai::ChatStream for SteeringChatStream<C> {
    fn stream_round(
        &mut self,
        mut request: skarn_ai::ChatRequest,
        events: mpsc::UnboundedSender<skarn_ai::ChatEvent>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<skarn_ai::ChatReceipt, skarn_core::SkarnError>>
                + Send
                + '_,
        >,
    > {
        let _ = self.drain_into_request(&mut request);
        self.inner.stream_round(request, events)
    }
}

impl SessionEngine {
    /// Take the runtime's one event receiver and start the session relay.
    /// Called by the first agent turn; later turns reuse the running relay.
    pub(super) fn ensure_subagent_relay(self: &Arc<Self>, log: Arc<EventLog>) {
        let receiver = self
            .subagent_events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(events_rx) = receiver else {
            return;
        };
        crate::async_rt::spawn(subagent_relay(SubagentRelayCtx {
            log,
            engine: Arc::clone(self),
            events_rx,
        }));
    }

    /// Phase 9e: start one background child and emit its single typed
    /// completion event. The runtime outlives the parent turn; the relay
    /// only maps the one accepted result onto `skarn://event`. A cancelled
    /// child emits nothing, and a late result is discarded by the runtime.
    ///
    /// The host-facing spawn tool (Phase 9c) calls this seam; keeping the
    /// relay here means every consumer gets the same event contract.
    #[allow(dead_code)]
    /// Cancel a single running subagent without stopping its siblings or parent turn.
    pub fn cancel_subagent(&self, child_id: &str) -> bool {
        self.subagents.cancel_child(child_id)
    }

    #[allow(dead_code)]
    pub(crate) fn spawn_background_subagent<F>(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        request: skarn_ai::SpawnRequest,
        work: F,
    ) -> Result<skarn_ai::SubagentHandle, skarn_ai::SpawnError>
    where
        F: std::future::Future<Output = skarn_ai::ChildOutcome> + Send + 'static,
    {
        let child_id = request.child_id.clone();
        let handle = self.subagents.spawn_background(request, work)?;
        let runtime = self.subagents.clone();
        crate::async_rt::spawn(async move {
            if let Some(completion) = runtime.wait_for_child(&child_id).await {
                let Ok(parent) = SessionId::new(completion.parent_session.clone()) else {
                    return;
                };
                log.record_session(
                    FrontendEvent::SubagentCompleted(subagent_completed_dto(completion)),
                    None,
                    parent,
                );
            }
        });
        Ok(handle)
    }

    // -----------------------------------------------------------------
    // StopChat / AgentDecision
    // -----------------------------------------------------------------

    /// One stop story for both kinds: a chat's cancel watch flips (the
    /// request future is dropped); an agent turn's decision channel gets
    /// `Stop` (the loop kills bash children via the router's abort handle).
    /// Stopping an unknown or finished request is a silent success — the
    /// terminal event already told the frontend how it ended.
    pub(crate) fn session_id_for_request(&self, request_id: &RequestId) -> Option<SessionId> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .active
            .get(request_id)
            .map(|active| active.session_id().clone())
    }

    pub(crate) fn stop_chat(
        &self,
        request_id: &RequestId,
        envelope_session: Option<SessionId>,
    ) -> Result<(), ProtocolErrorDto> {
        let plane_id = self
            .planes
            .plane_for_request(request_id)
            .or_else(|| {
                let inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let owner = inner.active.get(request_id)?.session_id();
                inner.sessions.get(owner).map(|s| s.plane_id.clone())
            })
            .unwrap_or_else(PlaneId::native_skarn);
        let resolution = self.planes.resolve_for_session(&plane_id)?;
        resolution.plane.cancel_turn(
            self,
            PlaneCancelRequest {
                request_id: request_id.clone(),
                envelope_session,
            },
        )
    }

    pub(crate) fn stop_native_chat(
        &self,
        request_id: &RequestId,
        envelope_session: Option<SessionId>,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = inner
            .active
            .get(request_id)
            .map(|active| active.session_id().clone());
        if let Some(owner) = owner.as_ref() {
            if envelope_session
                .as_ref()
                .is_some_and(|session| session != owner)
            {
                return Err(stale_session());
            }
            if let Some(session) = inner.sessions.get_mut(owner) {
                session.queue_paused = true;
                self.capture_and_clear_steering(owner, session);
                // Aborting the turn cleanly cancels any parked interactive question
                // without waiting for the background loop task to drain.
                if let Some(question) = session.pending_question.take() {
                    self.question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&question.approval_id);
                }
                session.pending_question_card = None;
                session.pending_question_tool_name = None;
            }
        }
        if let Some(active) = inner.active.get(request_id) {
            if envelope_session.is_some_and(|session| session != *active.session_id()) {
                return Err(stale_session());
            }
            match active {
                ActiveRequest::Chat { cancel, .. } => {
                    let _ = cancel.send(true);
                }
                ActiveRequest::Agent { decisions, .. } => {
                    // Phase 9e: stopping the parent stops its children. The
                    // runtime drops any result that arrives afterwards.
                    let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
                    self.subagents.cancel_parent(active.session_id().as_str());
                }
                ActiveRequest::External { .. } => {}
            }
        }
        Ok(())
    }

    /// Queue a mid-flight steering note for an active session turn.
    /// Drained cleanly before the agent's next LLM/tool round via `SteeringChatStream`.
    pub fn queue_steering_note(
        &self,
        session_id: &SessionId,
        text: String,
    ) -> Option<QueuedSteeringNote> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let queue = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let session = inner.sessions.get(session_id)?;
            Arc::clone(&session.steering_queue)
        };
        let note = QueuedSteeringNote {
            id: format!("steer-{}", Uuid::new_v4().simple()),
            text: trimmed.to_string(),
        };
        queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(note.clone());
        Some(note)
    }

    /// Remove a queued mid-flight steering note before it is injected into the next round.
    pub fn cancel_steering_note(&self, session_id: &SessionId, note_id: &str) -> bool {
        let queue = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return false;
            };
            Arc::clone(&session.steering_queue)
        };
        let mut guard = queue.lock().unwrap_or_else(|p| p.into_inner());
        let before = guard.len();
        guard.retain(|n| n.id != note_id);
        guard.len() != before
    }

    /// Return the currently queued (not yet consumed) steering notes for `session_id`.
    pub fn queued_steering_notes(&self, session_id: &SessionId) -> Vec<QueuedSteeringNote> {
        let queue = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return Vec::new();
            };
            Arc::clone(&session.steering_queue)
        };
        let guard = queue.lock().unwrap_or_else(|p| p.into_inner());
        guard.clone()
    }

    /// Return `true` only when `session_id` has an active turn on a steer-capable
    /// plane and is not currently parked on an approval or interactive question.
    pub fn can_steer_session(&self, session_id: &SessionId) -> bool {
        let (has_active, is_parked, plane_id) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return false;
            };
            (
                session.active_request.is_some(),
                session.pending_approval.is_some() || session.pending_question.is_some(),
                session.plane_id.clone(),
            )
        };
        if !has_active || is_parked {
            return false;
        }
        self.planes
            .resolve_for_session(&plane_id)
            .is_ok_and(|res| res.plane.descriptor().capabilities.steering)
    }

    /// Drain any steering notes left unconsumed when the previous turn ended,
    /// errored, or was cancelled so the UI can preserve them in the Follow-Up Queue.
    pub fn take_unconsumed_steering_notes(
        &self,
        session_id: &SessionId,
    ) -> Vec<QueuedSteeringNote> {
        self.unconsumed_steering
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(session_id)
            .unwrap_or_default()
    }

    /// Pause automatic queue dispatch for `session_id` (used on error/cancel).
    pub(crate) fn pause_queue(&self, session_id: &SessionId) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.queue_paused = true;
        }
    }

    pub(super) fn capture_and_clear_steering(&self, session_id: &SessionId, session: &ChatSession) {
        let leftover = {
            let mut guard = session
                .steering_queue
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if guard.is_empty() {
                return;
            }
            std::mem::take(&mut *guard)
        };
        let mut map = self
            .unconsumed_steering
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(session_id.clone()).or_default();
        for note in leftover {
            if !entry.iter().any(|existing| existing.id == note.id) {
                entry.push(note);
            }
        }
    }

    /// The approval gate: the parked card is validated and consumed
    /// strictly here — only the matching decision gets through, exactly
    /// once. `Stop` needs no card and forwards to whatever is running.
    #[cfg(test)]
    pub(crate) fn agent_decision(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<SessionId>,
    ) -> Result<(), ProtocolErrorDto> {
        self.agent_decision_with_resolution(
            request_id,
            approval_id,
            decision,
            envelope_session,
            None,
        )
    }

    /// Dedicated typed response channel for interactive user questions
    /// (`ask_user_question`), completely separate from binary tool approvals
    /// (`Approve / Deny`).
    pub fn submit_user_question_answer(
        &self,
        submission: crate::events::SubmitUserQuestionAnswer,
    ) -> Result<(), ProtocolErrorDto> {
        self.agent_decision_with_resolution(
            &submission.request_id,
            &submission.question_id,
            DecisionDto::Answer,
            submission.session_id,
            Some(skarn_protocol::AgentDecisionResolutionDto::Question {
                option_id: submission.option_id,
                text: submission.text,
            }),
        )
    }

    pub(crate) fn agent_decision_with_resolution(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<SessionId>,
        resolution: Option<skarn_protocol::AgentDecisionResolutionDto>,
    ) -> Result<(), ProtocolErrorDto> {
        if decision == DecisionDto::Stop {
            return self.stop_chat(request_id, envelope_session);
        }
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let identity = serde_json::json!({ "request_id": request_id, "session_id": envelope_session, "decision": decision, "resolution": &resolution });
        if let Some(previous) = self
            .accepted_decisions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(approval_id)
        {
            if previous != &identity {
                return Err(idempotency_conflict());
            }
            let still_running = self
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .active
                .contains_key(request_id);
            if still_running {
                return Ok(());
            }
        }
        let result = self.agent_decision_once(
            request_id,
            approval_id,
            decision,
            envelope_session,
            resolution,
        );
        if result.is_ok() {
            self.accepted_decisions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(approval_id.clone(), identity);
        }
        result
    }

    fn agent_decision_once(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<SessionId>,
        resolution: Option<skarn_protocol::AgentDecisionResolutionDto>,
    ) -> Result<(), ProtocolErrorDto> {
        let plane_id = self
            .planes
            .plane_for_request(request_id)
            .unwrap_or_else(PlaneId::native_skarn);
        let resolved = self.planes.resolve_for_session(&plane_id)?;
        resolved.plane.respond_approval(
            self,
            PlaneApprovalRequest {
                request_id: request_id.clone(),
                approval_id: approval_id.clone(),
                decision,
                envelope_session,
                resolution,
            },
        )
    }
}
