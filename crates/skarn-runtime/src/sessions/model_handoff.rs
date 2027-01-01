//! `SessionEngine` mid-session model handoff transitions, summaries, and persistence.

use super::*;

impl SessionEngine {
    pub(crate) fn handoff_session_model(
        &self,
        log: &EventLog,
        session_id: &SessionId,
        target_model_id: &str,
        compact: bool,
        request_id: Option<RequestId>,
    ) -> Result<Option<ModelHandoffEventDto>, ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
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
        let (recorded_event, should_flush) = {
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
            let is_active_session = inner.active_session.as_ref() == Some(session_id);
            let (recorded_event, durable) = {
                let session = inner
                    .sessions
                    .get_mut(session_id)
                    .ok_or_else(|| unknown_session(session_id))?;
                if session.active_request.is_some() || has_active {
                    return Err(session_busy());
                }
                let prior_len = session.messages.len();
                let todos_snap = skarn_ai::plan::snapshot(&session.plan_store).todos;
                let transition = self.prepare_session_handoff_in_memory(
                    session,
                    &base_url,
                    &target_model,
                    compact,
                    prior_len,
                    &todos_snap,
                );
                session.model = Some(target_model.id.clone());
                session.updated_at = skarn_ai::now_millis();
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

    pub(super) fn prepare_session_handoff_in_memory(
        &self,
        session: &mut ChatSession,
        base_url: &str,
        target_model: &Model,
        force_compact: bool,
        prior_len: usize,
        todos: &[skarn_ai::TodoItem],
    ) -> HandoffTransition {
        let prior_slice = &session.messages[..prior_len.min(session.messages.len())];
        let has_prior_turn = prior_slice
            .iter()
            .any(|msg| msg.role != MessageRole::System);
        if !has_prior_turn {
            return HandoffTransition::default();
        }
        // Check if an explicit `HandoffSessionModel` already queued a boundary
        // waiting for the very next user turn.
        if let Some(pending) = session.pending_handoff.take() {
            if pending.to_model_id == target_model.id && !force_compact {
                return HandoffTransition {
                    recorded_event: None,
                    wire_notice: Some(pending),
                    normalize_history: true,
                    summary_already_bridged: session.handoff_bridge_summary.is_some(),
                };
            }
            // Switched again to another model before sending: fall through using
            // the intermediate queued target as `from_model_id`.
            let estimated = skarn_ai::estimate_conversation_tokens(&conversation_tail_slice(
                session, prior_len,
            )) as u64;
            return self.create_handoff_transition(
                session,
                base_url,
                pending.from_model_id,
                target_model,
                force_compact,
                prior_len,
                estimated,
                todos,
            );
        }

        // Determine the model that generated the prior turn(s).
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
            return HandoffTransition {
                normalize_history: !session.handoff_events.is_empty(),
                ..Default::default()
            };
        };

        if from_model_id == target_model.id && !force_compact {
            return HandoffTransition {
                normalize_history: !session.handoff_events.is_empty(),
                ..Default::default()
            };
        }

        let conv_slice = conversation_tail_slice(session, prior_len);
        let estimated = skarn_ai::estimate_conversation_tokens(&conv_slice) as u64;
        self.create_handoff_transition(
            session,
            base_url,
            from_model_id,
            target_model,
            force_compact,
            prior_len,
            estimated,
            todos,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_handoff_transition(
        &self,
        session: &mut ChatSession,
        base_url: &str,
        from_model_id: String,
        target_model: &Model,
        force_compact: bool,
        prior_len: usize,
        estimated_tokens: u64,
        todos: &[skarn_ai::TodoItem],
    ) -> HandoffTransition {
        let target_cw = target_model
            .context_window
            .or_else(|| skarn_ai::known_context_window(&target_model.id));
        let use_compact =
            skarn_ai::should_compact_for_handoff(estimated_tokens, target_cw, force_compact);
        let conv_slice = conversation_tail_slice(session, prior_len);
        let summary = if use_compact {
            Some(self.try_model_handoff_summary(base_url, &from_model_id, &conv_slice, todos))
        } else {
            None
        };
        let mode = if use_compact {
            skarn_ai::ModelHandoffMode::Compacted
        } else {
            skarn_ai::ModelHandoffMode::Carried
        };
        let event = skarn_ai::ModelHandoffEvent {
            from_model_id: from_model_id.clone(),
            to_model_id: target_model.id.clone(),
            mode,
            estimated_tokens,
            timestamp: skarn_ai::now_millis(),
            summary: summary.clone(),
        };
        session.handoff_events.push(event.clone());
        let summary_already_bridged = if use_compact {
            session.handoff_bridge_summary = summary.clone();
            session.handoff_bridge_after_len = prior_len;
            session.latest_usage = None;
            true
        } else {
            false
        };
        let notice = PendingModelHandoff {
            from_model_id,
            to_model_id: target_model.id.clone(),
            summary,
        };
        // If called from `HandoffSessionModel`, `pending_handoff` holds the
        // wire notice until the next user turn consumes it. When called inline
        // from `send_*_inner`, caller immediately consumes `transition.wire_notice`.
        session.pending_handoff = Some(notice.clone());
        HandoffTransition {
            recorded_event: Some(event),
            wire_notice: Some(notice),
            normalize_history: true,
            summary_already_bridged,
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
            let _ = self.append_transcript(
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
            );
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
