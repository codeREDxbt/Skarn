//! Subagent event relay, delta redaction buffer, and desktop subagent backend.

use super::*;

// ---------------------------------------------------------------------------
// The subagent relay (completions + child cards)
// ---------------------------------------------------------------------------

pub(super) struct SubagentRelayCtx {
    pub(super) log: Arc<EventLog>,
    pub(super) engine: std::sync::Weak<SessionEngine>,
    pub(super) events_rx: mpsc::Receiver<skarn_ai::SubagentEvent>,
}

#[derive(Default)]
pub(super) struct SubagentDeltaBuffer {
    pub(super) pending: String,
    pub(super) keys: Vec<String>,
    sequence: u64,
}

impl SubagentDeltaBuffer {
    pub(super) fn push(&mut self, text: &str, key: &str, flush: bool) -> String {
        if !key.is_empty() && !self.keys.iter().any(|known| known == key) {
            self.keys.push(key.to_owned());
        }
        self.pending.push_str(text);
        let mut output = String::new();
        let mut consumed = 0;
        while consumed < self.pending.len() {
            let remaining = &self.pending[consumed..];
            if !flush
                && self
                    .keys
                    .iter()
                    .any(|key| key.len() > remaining.len() && key.starts_with(remaining))
            {
                break;
            } else if let Some(key) = self
                .keys
                .iter()
                .filter(|key| remaining.starts_with(key.as_str()))
                .max_by_key(|key| key.len())
            {
                consumed += key.len();
                output.push_str("[REDACTED]");
            } else {
                let ch = remaining.chars().next().expect("remaining is not empty");
                consumed += ch.len_utf8();
                output.push(ch);
            }
        }
        self.pending.drain(..consumed);
        output
    }
}

type SubagentDeltaBuffers = BTreeMap<(String, String, String), SubagentDeltaBuffer>;

/// True for events that end one streaming message: only there can a buffered
/// key prefix never be completed by a later delta. Every other event is
/// ordinary output and must preserve the buffered text.
pub(super) fn is_message_boundary(event: &skarn_ai::AgentEvent) -> bool {
    matches!(
        event,
        skarn_ai::AgentEvent::State(AgentTurnState::Thinking) | skarn_ai::AgentEvent::TurnDone(_)
    )
}

pub(super) fn redact_with_keys(text: &str, keys: &[String]) -> String {
    let mut buffer = SubagentDeltaBuffer {
        keys: keys.iter().filter(|key| !key.is_empty()).cloned().collect(),
        ..Default::default()
    };
    skarn_ai::scrub_image_data_urls(&buffer.push(text, "", true))
}

fn emit_subagent_delta(
    log: &EventLog,
    identity: &(String, String, String),
    buffer: &mut SubagentDeltaBuffer,
    text: String,
) {
    if text.is_empty() {
        return;
    }
    let Ok(parent) = SessionId::new(identity.0.clone()) else {
        return;
    };
    buffer.sequence += 1;
    log.record_session(
        FrontendEvent::SubagentActivity(SubagentActivityDto::Delta {
            child_id: identity.1.clone(),
            parent_session_id: parent.clone(),
            message_id: redact_with_keys(&identity.2, &buffer.keys),
            sequence: buffer.sequence,
            text,
        }),
        RequestId::new(identity.1.clone()).ok(),
        parent,
    );
}

fn flush_subagent_deltas(
    buffers: &mut SubagentDeltaBuffers,
    log: &EventLog,
    child: Option<(&str, &str)>,
    key: &str,
) {
    buffers.retain(|identity, buffer| {
        if child.is_some_and(|(parent, child)| identity.0 != parent || identity.1 != child) {
            return true;
        }
        let text = buffer.push("", key, true);
        emit_subagent_delta(log, identity, buffer, text);
        false
    });
}

/// Map the shared runtime's events onto the normal session stream. A
/// completion lands in the roster once (the frontend dedupes by child id) and
/// a child card parks on the same approval rail as the parent's own cards.
pub(super) async fn subagent_relay(ctx: SubagentRelayCtx) {
    let SubagentRelayCtx {
        log,
        engine: owner,
        mut events_rx,
    } = ctx;
    let mut delta_buffers = SubagentDeltaBuffers::new();
    let Some(mut changes) = owner
        .upgrade()
        .map(|engine| engine.subagents.subscribe_changes())
    else {
        return;
    };
    let mut sink_closed = false;
    loop {
        let Some(engine) = owner.upgrade() else {
            return;
        };
        // Drain already queued activity before terminal events retained on
        // overflow. The retained terminal is bounded to one per child.
        let event = match events_rx.try_recv() {
            Ok(event) => Some(event),
            Err(mpsc::error::TryRecvError::Disconnected) => {
                sink_closed = true;
                engine.subagents.take_sink_terminal()
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                if let Some(event) = engine.subagents.take_sink_terminal() {
                    Some(event)
                } else {
                    // The engine owns the sender. Do not keep it alive waiting for itself.
                    drop(engine);
                    tokio::select! {
                        event = events_rx.recv() => event,
                        _ = changes.changed() => continue,
                    }
                }
            }
        };
        let Some(event) = event else { break };
        let Some(engine) = owner.upgrade() else {
            return;
        };
        // Preserve event order while the keyring is unavailable. No event or
        // buffered text is emitted until the active key can be read again.
        let Ok(api_key) = engine.fetch_api_key() else {
            // Cancel the child before discarding a card that cannot be shown.
            let child = match &event {
                skarn_ai::SubagentEvent::Activity(activity) => Some(activity.child_id.as_str()),
                skarn_ai::SubagentEvent::ApprovalNeeded(card) => Some(card.child_id.as_str()),
                _ => None,
            };
            if let Some(child) = child {
                engine.subagents.cancel_child(child);
                engine
                    .subagent_cards
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .retain(|_, route| route.child_id != child);
            }
            if matches!(
                &event,
                skarn_ai::SubagentEvent::Cancelled { .. } | skarn_ai::SubagentEvent::Completed(_)
            ) {
                engine.subagents.defer_sink_terminal(event);
                if sink_closed {
                    // No producer remains to wake this relay again; keep the
                    // terminal reserved for the next reader instead of
                    // spinning on it while the keyring is down.
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            delta_buffers.clear();
            continue;
        };
        engine.register_subagent_redaction_key(&api_key);
        let keys = engine
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for buffer in delta_buffers.values_mut() {
            for key in &keys {
                if !buffer.keys.contains(key) {
                    buffer.keys.push(key.clone());
                }
            }
        }
        match event {
            skarn_ai::SubagentEvent::Completed(completion) => {
                flush_subagent_deltas(
                    &mut delta_buffers,
                    &log,
                    Some((&completion.parent_session, &completion.child_id)),
                    &api_key,
                );
                let Ok(parent) = SessionId::new(completion.parent_session.clone()) else {
                    continue;
                };
                let mut dto = subagent_completed_dto(completion);
                dto.error = dto.error.map(|text| redact_with_keys(&text, &keys));
                dto.final_message =
                    redact_with_keys(&skarn_ai::strip_think_blocks(&dto.final_message), &keys);
                for artifact in &mut dto.artifacts {
                    artifact.kind = redact_with_keys(&artifact.kind, &keys);
                    artifact.path = redact_with_keys(&artifact.path, &keys);
                }
                let status = dto.resolved_status();
                let steps_used = dto.steps_used.unwrap_or(0);
                let max_steps = dto.max_steps.unwrap_or(0);
                let elapsed_ms = dto.elapsed_ms.unwrap_or(0);
                let summary = if dto.final_message.trim().is_empty() {
                    dto.error.clone().unwrap_or_default()
                } else {
                    dto.final_message.clone()
                };
                let finished_event = crate::events::RuntimeEvent::SubagentFinished {
                    id: dto.child_id.clone(),
                    parent_session_id: parent.clone(),
                    status,
                    steps_used,
                    max_steps,
                    elapsed_ms,
                    summary,
                };
                log.record_session(FrontendEvent::SubagentCompleted(dto), None, parent);
                log.emit_runtime_event(finished_event);
            }
            skarn_ai::SubagentEvent::Progress(progress) => {
                let Ok(parent) = SessionId::new(progress.parent_session.clone()) else {
                    continue;
                };
                let active_tool = progress
                    .active_tool
                    .map(|tool| redact_with_keys(&tool, &keys));
                let summary_line = progress
                    .summary_line
                    .map(|line| redact_with_keys(&skarn_ai::strip_think_blocks(&line), &keys))
                    .filter(|line| !line.is_empty());
                log.emit_runtime_event(crate::events::RuntimeEvent::SubagentProgress {
                    id: progress.child_id,
                    parent_session_id: parent,
                    step: progress.step,
                    max_steps: progress.max_steps,
                    active_tool,
                    summary_line,
                    elapsed_ms: progress.elapsed_ms,
                });
            }
            skarn_ai::SubagentEvent::Activity(activity) => {
                if let skarn_ai::SubagentActivityKind::Delta {
                    message_id, text, ..
                } = &activity.kind
                {
                    if SessionId::new(activity.parent_session.clone()).is_err() {
                        continue;
                    }
                    let identity = (
                        activity.parent_session.clone(),
                        activity.child_id.clone(),
                        message_id.clone(),
                    );
                    let buffer = delta_buffers.entry(identity.clone()).or_default();
                    buffer.keys = keys.clone();
                    let text = buffer.push(text, &api_key, false);
                    emit_subagent_delta(&log, &identity, buffer, text);
                    continue;
                }
                let child_id = activity.child_id.clone();
                let Ok(parent) = SessionId::new(activity.parent_session.clone()) else {
                    continue;
                };
                let Some(activity) = subagent_activity_dto(activity, &keys) else {
                    continue;
                };
                let started_event = match &activity {
                    SubagentActivityDto::Started {
                        child_id,
                        parent_session_id,
                        mission,
                        policy,
                        ..
                    } => {
                        let (_, max_steps, started_at_ms) = engine
                            .subagents
                            .child_telemetry(child_id)
                            .unwrap_or((0, 0, skarn_ai::now_millis()));
                        Some(crate::events::RuntimeEvent::SubagentStarted {
                            id: child_id.clone(),
                            parent_session_id: parent_session_id.clone(),
                            mission: mission.clone(),
                            policy: *policy,
                            max_steps,
                            started_at_ms,
                        })
                    }
                    _ => None,
                };
                log.record_session(
                    FrontendEvent::SubagentActivity(activity),
                    RequestId::new(child_id).ok(),
                    parent,
                );
                if let Some(ev) = started_event {
                    log.emit_runtime_event(ev);
                }
            }
            skarn_ai::SubagentEvent::Cancelled {
                child_id,
                parent_session,
            } => {
                engine
                    .subagent_cards
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .retain(|_, route| route.child_id != child_id);
                flush_subagent_deltas(
                    &mut delta_buffers,
                    &log,
                    Some((&parent_session, &child_id)),
                    &api_key,
                );
                let Ok(parent) = SessionId::new(parent_session) else {
                    continue;
                };
                let (steps_used, max_steps, started_at_ms) = engine
                    .subagents
                    .child_telemetry(&child_id)
                    .unwrap_or((0, 0, 0));
                let elapsed_ms = if started_at_ms > 0 {
                    skarn_ai::now_millis().saturating_sub(started_at_ms)
                } else {
                    0
                };
                log.record_session(
                    FrontendEvent::SubagentCancelled(SubagentCancelledDto {
                        child_id: child_id.clone(),
                        parent_session_id: parent.clone(),
                    }),
                    RequestId::new(child_id.clone()).ok(),
                    parent.clone(),
                );
                log.emit_runtime_event(crate::events::RuntimeEvent::SubagentFinished {
                    id: child_id,
                    parent_session_id: parent,
                    status: SubagentTerminalStatus::Cancelled,
                    steps_used,
                    max_steps,
                    elapsed_ms,
                    summary: "Cancelled by user.".into(),
                });
            }
            skarn_ai::SubagentEvent::ApprovalNeeded(child_card) => {
                if matches!(
                    engine.subagents.child_state(&child_card.child_id),
                    Some(skarn_ai::ChildState::Cancelled)
                ) {
                    continue;
                }
                let Ok(session_id) = SessionId::new(child_card.parent_session.clone()) else {
                    continue;
                };
                let approval_id = ApprovalId::new(child_card.approval_id.to_string())
                    .expect("uuid string is a valid id");
                let child_id = child_card.child_id.clone();
                let card = redact_card_with_keys(child_card.card, &keys);
                let tool_name = fallback_tool_name(&card);
                let (path_or_command, diff_or_input, workflow) = approval_body(&card);
                let plan = approval_plan(&card);
                let prompt = approval_prompt(&card);
                let is_question = matches!(&card, ApprovalCard::Question(_));
                let (request_id, turn_id) = engine
                    .active_request_for_session(&session_id)
                    .unwrap_or_else(|| {
                        (
                            RequestId::new(format!("subagent-{child_id}"))
                                .expect("minted request id"),
                            TurnId::new(format!("turn-{child_id}")).expect("minted turn id"),
                        )
                    });
                engine
                    .subagent_cards
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(
                        approval_id.clone(),
                        SubagentCardRoute {
                            request_id: request_id.clone(),
                            session_id: session_id.clone(),
                            is_question,
                            child_id: child_id.clone(),
                        },
                    );
                let (action_class_dto, risk_dto) =
                    pending_card_classification(&card, engine.trust.is_trusted());
                let risk_reasons = skarn_ai::card_risk_reasons(&card);
                log.record_session(
                    FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id,
                        approval_id,
                        tool_name,
                        path_or_command,
                        diff_or_input,
                        workflow,
                        plan,
                        prompt,
                        subagent_id: Some(child_id),
                        risk: Some(risk_dto),
                        action_class: Some(action_class_dto),
                        question_timeout: None,
                        risk_reasons,
                    }),
                    Some(request_id),
                    session_id,
                );
            }
        }
    }
    let Some(engine) = owner.upgrade() else {
        return;
    };
    if let Ok(api_key) = engine.fetch_api_key() {
        if !api_key.is_empty() {
            engine.register_subagent_redaction_key(&api_key);
            let keys = engine
                .subagent_redaction_keys
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            for buffer in delta_buffers.values_mut() {
                buffer.keys = keys.clone();
            }
            flush_subagent_deltas(&mut delta_buffers, &log, None, &api_key);
        }
    }
}

/// The desktop subagent backend: one fresh chat stream and one policy-scoped
/// router per child turn. It deliberately carries no session approval grant.
pub(super) struct DesktopSubagentBackend {
    pub(super) root: PathBuf,
    pub(super) has_workspace: bool,
    pub(super) settings: skarn_ai::AgentToolSettings,
    pub(super) base_url: String,
    pub(super) api_key: String,
    pub(super) orchestrator: Arc<DecisionOrchestrator>,
}

impl skarn_ai::SubagentBackend for DesktopSubagentBackend {
    fn chat(&self) -> Result<Box<dyn skarn_ai::ChatStream>, String> {
        Ok(Box::new(skarn_ai::ClientChatStream::new(
            skarn_ai::SkarnClient::new(&self.base_url, &self.api_key),
        )))
    }

    fn tools(&self, policy: skarn_ai::SubagentPolicy) -> Result<Box<dyn ToolRunner>, String> {
        let context = ToolContext::new(self.root.clone(), self.settings.clone())
            .with_has_workspace(self.has_workspace)
            .with_policy(policy)
            .with_orchestrator(Arc::clone(&self.orchestrator));
        Ok(Box::new(RouterToolRunner::new(context)))
    }
}
