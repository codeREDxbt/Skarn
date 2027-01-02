//! `SessionEngine` mid-session model handoff transitions, summaries, and persistence.

use super::*;

pub(super) struct HandoffPlan {
    from_model_id: String,
    target_model_id: String,
    prior_len: usize,
    estimated_tokens: u64,
    use_compact: bool,
    conv_slice: Vec<ChatMessage>,
    todos: Vec<skarn_ai::TodoItem>,
    base_url: String,
}

pub(super) struct PreparedHandoff {
    pub(super) expected_revision: u64,
    plan: Option<HandoffPlan>,
    summary: Option<String>,
    normalize_history: bool,
    pending_notice_only: Option<PendingModelHandoff>,
}

impl PreparedHandoff {
    pub(super) fn noop() -> Self {
        Self {
            expected_revision: 0,
            plan: None,
            summary: None,
            normalize_history: false,
            pending_notice_only: None,
        }
    }
}

pub(super) fn handoff_conflict() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "session_conflict".into(),
        message: "The session changed while preparing the model handoff. Please retry.".into(),
        retryable: true,
        ..Default::default()
    }
}

enum HandoffPlanOutcome {
    NoOp {
        normalize_history: bool,
        pending_notice_only: Option<PendingModelHandoff>,
    },
    Transition(HandoffPlan),
}

impl SessionEngine {
    pub(crate) fn handoff_session_model(
        &self,
        log: &EventLog,
        session_id: &SessionId,
        target_model_id: &str,
        compact: bool,
        request_id: Option<RequestId>,
    ) -> Result<Option<ModelHandoffEventDto>, ProtocolErrorDto> {
        let trimmed = target_model_id.trim();
        if trimmed.is_empty() || trimmed.len() > 512 {
            return Err(ProtocolErrorDto {
                code: "invalid_model".into(),
                message: "Target model id must be 1..=512 non-whitespace characters.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        let target_model = self.resolve_model_for_dispatch(Some(trimmed))?;
        let base_url = self.base_url();

        // Phase 1 (Snapshot): read session state and plan the transition under lock.
        let (expected_revision, plan_outcome) = {
            let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !inner.sessions.contains_key(session_id) {
                let loaded = self.load_session_from_disk(session_id)?;
                inner.sessions.insert(session_id.clone(), loaded);
            }
            let has_active = inner
                .active
                .values()
                .any(|active| active.session_id() == session_id);
            let session = inner
                .sessions
                .get(session_id)
                .ok_or_else(|| unknown_session(session_id))?;
            if session.active_request.is_some() || has_active {
                return Err(session_busy());
            }
            let prior_len = session.messages.len();
            let todos_snap = skarn_ai::plan::snapshot(&session.plan_store).todos;
            let rev = session.revision;
            let outcome = plan_handoff_transition(
                session,
                &base_url,
                &target_model,
                compact,
                prior_len,
                &todos_snap,
            );
            (rev, outcome)
        };

        // Phase 2 (Unlock -> I/O): run any network summary call outside all locks.
        let prepared = match plan_outcome {
            HandoffPlanOutcome::NoOp {
                normalize_history,
                pending_notice_only,
            } => PreparedHandoff {
                expected_revision,
                plan: None,
                summary: None,
                normalize_history,
                pending_notice_only,
            },
            HandoffPlanOutcome::Transition(plan) => {
                let summary = if plan.use_compact {
                    Some(self.try_model_handoff_summary(
                        &plan.base_url,
                        &plan.from_model_id,
                        &plan.conv_slice,
                        &plan.todos,
                    ))
                } else {
                    None
                };
                PreparedHandoff {
                    expected_revision,
                    plan: Some(plan),
                    summary,
                    normalize_history: true,
                    pending_notice_only: None,
                }
            }
        };

        // Phase 3 (Re-lock & Revalidate): reject stale handoff if session mutated in flight.
        let (recorded_event, should_flush) = {
            let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let has_active = inner
                .active
                .values()
                .any(|active| active.session_id() == session_id);
            let is_active_session = inner.active_session.as_ref() == Some(session_id);
            let (recorded_event, durable) = {
                let session = inner
                    .sessions
                    .get_mut(session_id)
                    .ok_or_else(|| unknown_session(session_id))?;
                if session.active_request.is_some() || has_active {
                    return Err(session_busy());
                }
                if session.revision != prepared.expected_revision {
                    return Err(handoff_conflict());
                }
                let transition = apply_handoff_plan(session, prepared);
                session.model = Some(target_model.id.clone());
                session.updated_at = skarn_ai::now_millis();
                session.revision = session.revision.wrapping_add(1);
                (transition.recorded_event, session.durable)
            };
            if is_active_session {
                inner.active_model = Some(target_model.id.clone());
            }
            (recorded_event, durable)
        };
        if let Some(ref ev) = recorded_event {
            self.persist_and_emit_handoff(log, session_id, ev, request_id);
        } else if should_flush {
            self.flush_session(session_id);
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Ok(recorded_event.map(|ev| scrub_serializable(handoff_event_dto(&ev), &keys)))
    }

    /// Snapshot -> Unlock -> optional summary I/O for send paths (`send_chat_inner`
    /// and `send_native_agent_turn`) so `self.inner` is never held across a provider
    /// summary request or thread join.
    pub(super) fn prepare_handoff_for_send(
        &self,
        session_id: &SessionId,
        base_url: &str,
        target_model: &Model,
        retry: Option<&RetryTarget>,
    ) -> Result<Option<PreparedHandoff>, ProtocolErrorDto> {
        let snapshot = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return Ok(None);
            };
            if session.active_request.is_some() {
                return Err(session_busy());
            }
            let effective_prior_len = match retry {
                Some(target) => {
                    let Some(idx) = session
                        .messages
                        .iter()
                        .position(|m| m.message_id == target.message_id)
                    else {
                        return Ok(None);
                    };
                    if session.messages[idx].role != MessageRole::User {
                        return Ok(None);
                    }
                    idx
                }
                None => session.messages.len(),
            };
            let todos_snap = skarn_ai::plan::snapshot(&session.plan_store).todos;
            let rev = session.revision;
            let outcome = plan_handoff_transition(
                session,
                base_url,
                target_model,
                false,
                effective_prior_len,
                &todos_snap,
            );
            (rev, outcome)
        };
        let (expected_revision, outcome) = snapshot;
        match outcome {
            HandoffPlanOutcome::NoOp {
                normalize_history,
                pending_notice_only,
            } => Ok(Some(PreparedHandoff {
                expected_revision,
                plan: None,
                summary: None,
                normalize_history,
                pending_notice_only,
            })),
            HandoffPlanOutcome::Transition(plan) => {
                let summary = if plan.use_compact {
                    Some(self.try_model_handoff_summary(
                        &plan.base_url,
                        &plan.from_model_id,
                        &plan.conv_slice,
                        &plan.todos,
                    ))
                } else {
                    None
                };
                Ok(Some(PreparedHandoff {
                    expected_revision,
                    plan: Some(plan),
                    summary,
                    normalize_history: true,
                    pending_notice_only: None,
                }))
            }
        }
    }

    fn try_model_handoff_summary(
        &self,
        base_url: &str,
        from_model_id: &str,
        conversation: &[ChatMessage],
        todos: &[skarn_ai::TodoItem],
    ) -> String {
        let key_opt = self.config.key_source.get().ok().flatten();
        let base_url = base_url.to_owned();
        let allow_network = !self.trust.effective_local_only() || is_loopback_base_url(&base_url);
        let Some(api_key) = key_opt.filter(|k| !k.trim().is_empty()) else {
            return skarn_ai::extractive_handoff_summary(conversation, todos);
        };
        if !allow_network || from_model_id.trim().is_empty() || from_model_id == "unknown" {
            return skarn_ai::extractive_handoff_summary(conversation, todos);
        }
        let from_id = from_model_id.to_owned();
        let conv_owned = conversation.to_vec();
        let todos_owned = todos.to_vec();
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return skarn_ai::extractive_handoff_summary(&conv_owned, &todos_owned);
            };
            rt.block_on(async move {
                let mut stream = skarn_ai::ClientChatStream::new(skarn_ai::SkarnClient::new(
                    &base_url, &api_key,
                ));
                match tokio::time::timeout(
                    std::time::Duration::from_secs(12),
                    skarn_ai::build_handoff_summary_with_fallback(
                        Some(&mut stream),
                        &from_id,
                        &conv_owned,
                        &todos_owned,
                    ),
                )
                .await
                {
                    Ok(summary) => summary,
                    Err(_) => skarn_ai::extractive_handoff_summary(&conv_owned, &todos_owned),
                }
            })
        })
        .join()
        .unwrap_or_else(|_| skarn_ai::extractive_handoff_summary(conversation, todos))
    }

    pub(super) fn persist_and_emit_handoff(
        &self,
        log: &EventLog,
        session_id: &SessionId,
        event: &skarn_ai::ModelHandoffEvent,
        request_id: Option<RequestId>,
    ) {
        let is_durable = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sessions
            .get(session_id)
            .is_some_and(|s| s.durable);
        if is_durable {
            if let Err(TranscriptAppend::Failed) = self.append_transcript(
                session_id,
                TranscriptEntry::ModelHandoff {
                    id: Uuid::new_v4().to_string(),
                    timestamp: event.timestamp,
                    from_model_id: event.from_model_id.clone(),
                    to_model_id: event.to_model_id.clone(),
                    mode: event.mode,
                    estimated_tokens: event.estimated_tokens,
                    summary: event.summary.clone(),
                },
            ) {
                crate::crash_log::record_warning(
                    "handoff_transcript_append",
                    &format!(
                        "Failed to persist model handoff event for session {}",
                        session_id.as_str()
                    ),
                );
            }
            self.flush_session(session_id);
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let dto = scrub_serializable(handoff_event_dto(event), &keys);
        let context_usage = self.session_context_usage(session_id);
        log.record_session(
            FrontendEvent::SessionModelHandedOff(SessionModelHandedOffDto {
                session_id: session_id.clone(),
                handoff: dto,
                context_usage,
            }),
            request_id,
            session_id.clone(),
        );
    }
}

fn plan_handoff_transition(
    session: &ChatSession,
    base_url: &str,
    target_model: &Model,
    force_compact: bool,
    prior_len: usize,
    todos: &[skarn_ai::TodoItem],
) -> HandoffPlanOutcome {
    let prior_slice = &session.messages[..prior_len.min(session.messages.len())];
    let has_prior_turn = prior_slice
        .iter()
        .any(|msg| msg.role != MessageRole::System);
    if !has_prior_turn {
        return HandoffPlanOutcome::NoOp {
            normalize_history: false,
            pending_notice_only: None,
        };
    }
    if let Some(pending) = session.pending_handoff.as_ref() {
        if pending.to_model_id == target_model.id && !force_compact {
            return HandoffPlanOutcome::NoOp {
                normalize_history: true,
                pending_notice_only: Some(pending.clone()),
            };
        }
        let conv_slice = conversation_tail_slice(session, prior_len);
        let estimated = skarn_ai::estimate_conversation_tokens(&conv_slice) as u64;
        let target_cw = target_model
            .context_window
            .or_else(|| skarn_ai::known_context_window(&target_model.id));
        let use_compact = skarn_ai::should_compact_for_handoff(estimated, target_cw, force_compact);
        return HandoffPlanOutcome::Transition(HandoffPlan {
            from_model_id: pending.from_model_id.clone(),
            target_model_id: target_model.id.clone(),
            prior_len,
            estimated_tokens: estimated,
            use_compact,
            conv_slice,
            todos: todos.to_vec(),
            base_url: base_url.to_owned(),
        });
    }

    let previous_model = prior_slice
        .iter()
        .rev()
        .find_map(|msg| msg.model_id.clone())
        .or_else(|| {
            session
                .handoff_events
                .last()
                .map(|ev| ev.to_model_id.clone())
        })
        .or_else(|| session.model.clone());

    let Some(from_model_id) = previous_model else {
        return HandoffPlanOutcome::NoOp {
            normalize_history: !session.handoff_events.is_empty(),
            pending_notice_only: None,
        };
    };

    if from_model_id == target_model.id && !force_compact {
        return HandoffPlanOutcome::NoOp {
            normalize_history: !session.handoff_events.is_empty(),
            pending_notice_only: None,
        };
    }

    let conv_slice = conversation_tail_slice(session, prior_len);
    let estimated = skarn_ai::estimate_conversation_tokens(&conv_slice) as u64;
    let target_cw = target_model
        .context_window
        .or_else(|| skarn_ai::known_context_window(&target_model.id));
    let use_compact = skarn_ai::should_compact_for_handoff(estimated, target_cw, force_compact);
    HandoffPlanOutcome::Transition(HandoffPlan {
        from_model_id,
        target_model_id: target_model.id.clone(),
        prior_len,
        estimated_tokens: estimated,
        use_compact,
        conv_slice,
        todos: todos.to_vec(),
        base_url: base_url.to_owned(),
    })
}

pub(super) fn apply_handoff_plan(
    session: &mut ChatSession,
    prepared: PreparedHandoff,
) -> HandoffTransition {
    if let Some(pending) = prepared.pending_notice_only {
        session.pending_handoff = None;
        return HandoffTransition {
            recorded_event: None,
            wire_notice: Some(pending),
            normalize_history: prepared.normalize_history,
            summary_already_bridged: session.handoff_bridge_summary.is_some(),
        };
    }
    let Some(plan) = prepared.plan else {
        return HandoffTransition {
            normalize_history: prepared.normalize_history,
            ..Default::default()
        };
    };
    session.pending_handoff = None;
    let mode = if plan.use_compact {
        skarn_ai::ModelHandoffMode::Compacted
    } else {
        skarn_ai::ModelHandoffMode::Carried
    };
    let event = skarn_ai::ModelHandoffEvent {
        from_model_id: plan.from_model_id.clone(),
        to_model_id: plan.target_model_id.clone(),
        mode,
        estimated_tokens: plan.estimated_tokens,
        timestamp: skarn_ai::now_millis(),
        summary: prepared.summary.clone(),
    };
    session.handoff_events.push(event.clone());
    let summary_already_bridged = if plan.use_compact {
        session.handoff_bridge_summary = prepared.summary.clone();
        session.handoff_bridge_after_len = plan.prior_len;
        session.latest_usage = None;
        true
    } else {
        false
    };
    let notice = PendingModelHandoff {
        from_model_id: plan.from_model_id,
        to_model_id: plan.target_model_id,
        summary: prepared.summary,
    };
    session.pending_handoff = Some(notice.clone());
    session.revision = session.revision.wrapping_add(1);
    HandoffTransition {
        recorded_event: Some(event),
        wire_notice: Some(notice),
        normalize_history: true,
        summary_already_bridged,
    }
}
