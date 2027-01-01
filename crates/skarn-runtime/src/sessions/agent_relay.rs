//! Native agent event stream relay onto the session event log.

use super::*;

/// Relays the agent loop's `AgentEvent` stream onto the protocol channel —
/// the web-shell twin of the egui `spawn_agent` relay (wiring.rs). Every
/// round's `State(Thinking)` rotates the streaming `message_id` (one
/// message id per round, the same way the conversation grows a message per
/// round); the last `ToolCallStarted` names the card in
/// `ApprovalNeeded`; `TurnDone` finalizes the transcript, clears the
/// parked approval, and emits the summary footer.
pub(super) async fn agent_relay(ctx: AgentRelayCtx) {
    let AgentRelayCtx {
        log,
        engine,
        request_id,
        session_id,
        turn_id,
        model_id,
        api_key,
        mut events_rx,
        join,
        initial_conv_len,
        is_cold_start,
        warm_sessions,
    } = ctx;

    let mut current_message: Option<MessageId> = None;
    let mut delta_seq: u64 = 0;
    let mut last_call: Option<skarn_ai::ToolCall> = None;
    let mut done_seen = false;
    let mut auto_dispatch_queue = false;
    let mut compacted = false;
    let mut final_text = String::new();
    let mut delta_buffer = SubagentDeltaBuffer::default();
    let mut failure = None;
    let mut waiting_cold_first_event = is_cold_start;

    while let Some(event) = events_rx.recv().await {
        if engine.fetch_api_key().is_err() {
            if waiting_cold_first_event {
                crate::plane::emit_launch_state(
                    &log,
                    &session_id,
                    &request_id,
                    &skarn_protocol::PlaneId::native_skarn(),
                    None,
                    skarn_ai::now_millis(),
                );
            }
            failure = Some("Credential store unavailable; turn stopped.");
            delta_buffer.pending.clear();
            if let Some(ActiveRequest::Agent { decisions, .. }) = engine
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .active
                .get(&request_id)
            {
                let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
            }
            engine.subagents.cancel_parent(session_id.as_str());
            join.abort();
            break;
        }
        let keys = engine
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        delta_buffer.keys = keys.clone();
        if is_message_boundary(&event) && !delta_buffer.pending.is_empty() {
            // A new message or terminal event ends this message, so a partial
            // key prefix can no longer be completed by a later delta. Ordinary
            // events (tool state, plans, todos) must leave the prefix buffered:
            // the stream may resume and complete the key.
            let text = delta_buffer.push("", &api_key, true);
            final_text.push_str(&text);
            delta_seq += 1;
            let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
            log.record_session(
                FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: request_id.clone(),
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    message_id,
                    sequence: delta_seq,
                    text,
                }),
                Some(request_id.clone()),
                session_id.clone(),
            );
        }
        match event {
            skarn_ai::AgentEvent::State(state) => {
                // A new round is a new streaming message.
                if state == AgentTurnState::Thinking {
                    current_message = Some(fresh_message_id());
                    delta_seq = 0;
                    // On cold start, keep `Connecting` visible until the first stream chunk,
                    // tool call, approval request, error, cancel, or turn completion arrives.
                    if waiting_cold_first_event {
                        continue;
                    }
                } else {
                    waiting_cold_first_event = false;
                }
                let (phase, tool_name) = map_state(&state);
                log.record_session(
                    FrontendEvent::AgentStateChanged(AgentStateDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        state: phase,
                        tool_name: tool_name.map(|name| redact_with_keys(&name, &keys)),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::Delta(delta) => {
                let delta = delta_buffer.push(&delta, &api_key, false);
                if delta.is_empty() {
                    continue;
                }
                if waiting_cold_first_event {
                    waiting_cold_first_event = false;
                    warm_sessions
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(session_id.clone());
                    log.record_session(
                        FrontendEvent::AgentStateChanged(AgentStateDto {
                            request_id: request_id.clone(),
                            session_id: session_id.clone(),
                            turn_id: turn_id.clone(),
                            state: AgentPhase::Thinking,
                            tool_name: None,
                        }),
                        Some(request_id.clone()),
                        session_id.clone(),
                    );
                }
                final_text.push_str(&delta);
                delta_seq += 1;
                let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
                log.record_session(
                    FrontendEvent::ChatDelta(ChatDeltaDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        message_id,
                        sequence: delta_seq,
                        text: delta,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::ToolCallStarted(call) => {
                if waiting_cold_first_event {
                    waiting_cold_first_event = false;
                    warm_sessions
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(session_id.clone());
                }
                match engine.record_tool_calls(&session_id, vec![call.clone()]) {
                    // The keyring is temporarily unreadable: the record is
                    // queued and retried, so the turn continues.
                    Ok(()) | Err(TranscriptAppend::Queued) => {}
                    Err(TranscriptAppend::Failed) => {
                        failure = Some("Could not persist tool call; turn stopped.");
                        if let Some(ActiveRequest::Agent { decisions, .. }) = engine
                            .inner
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .active
                            .get(&request_id)
                        {
                            let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
                        }
                        engine.subagents.cancel_parent(session_id.as_str());
                        join.abort();
                        break;
                    }
                }
                log.record_session(
                    FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        call_id: redact_with_keys(&call.id, &keys),
                        tool_name: redact_with_keys(&call.name, &keys),
                        args_json: redact_json_text(&call.arguments, &keys),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
                last_call = Some(call);
            }
            skarn_ai::AgentEvent::ToolResult(result) => {
                if result.ok
                    && last_call.as_ref().is_some_and(|call| {
                        matches!(
                            call.name.as_str(),
                            "write_file" | "edit_file" | "delete_file"
                        )
                    })
                {
                    engine.refresh_workspace_buffers();
                }
                match engine.record_tool_result(&session_id, &result) {
                    Ok(()) | Err(TranscriptAppend::Queued) => {}
                    Err(TranscriptAppend::Failed) => {
                        failure = Some("Could not persist tool result; turn stopped.");
                        if let Some(ActiveRequest::Agent { decisions, .. }) = engine
                            .inner
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .active
                            .get(&request_id)
                        {
                            let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
                        }
                        engine.subagents.cancel_parent(session_id.as_str());
                        join.abort();
                        break;
                    }
                }
                log.record_session(
                    FrontendEvent::ToolResult(ToolResultDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        call_id: redact_with_keys(&result.id, &keys),
                        result_summary: skarn_fs::scrub_verbatim_prefixes(&redact_with_keys(
                            &result.content,
                            &keys,
                        )),
                        is_err: !result.ok,
                        policy_blocked: result.policy_blocked,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::ApprovalNeeded { approval_id, card } => {
                let card = redact_card_with_keys(card, &keys);
                let tool_name = last_call
                    .as_ref()
                    .map(|call| redact_with_keys(&call.name, &keys))
                    .unwrap_or_else(|| fallback_tool_name(&card));
                let (path_or_command, diff_or_input, workflow) = approval_body(&card);
                let plan = approval_plan(&card);
                let prompt = approval_prompt(&card);
                let approval_id_dto =
                    ApprovalId::new(approval_id.to_string()).expect("uuid string is a valid id");
                let (action_class_dto, risk_dto) =
                    pending_card_classification(&card, engine.trust.is_trusted());
                let question_timeout = if matches!(&card, ApprovalCard::Question(_)) {
                    let timeout = QuestionTimeoutDto {
                        deadline_ms: skarn_ai::now_millis()
                            .saturating_add(skarn_ai::DEFAULT_QUESTION_TIMEOUT_SECS * 1000),
                        auto_continue_allowed: true,
                        timed_out: false,
                        paused: false,
                    };
                    engine
                        .question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(approval_id_dto.clone(), timeout.clone());
                    Some(timeout)
                } else {
                    None
                };
                // Park before announcing: the single-use slot exists before
                // the frontend can possibly answer. Questions use a dedicated
                // slot strictly separate from binary tool approvals.
                let dto = ApprovalDto {
                    approval_id: approval_id_dto.clone(),
                    request_id: request_id.clone(),
                    turn_id: turn_id.clone(),
                    session_id: session_id.clone(),
                    summary: format!("{tool_name} {path_or_command}"),
                    can_approve_all_this_turn: !matches!(
                        &card,
                        ApprovalCard::Plan { .. }
                            | ApprovalCard::Workflow { .. }
                            | ApprovalCard::Question(_)
                    ),
                    plan,
                    decision_prompt: prompt.clone(),
                };
                if matches!(&card, ApprovalCard::Question(_)) {
                    engine.set_pending_question(&session_id, dto, card.clone(), tool_name.clone());
                } else {
                    engine.set_pending_approval(&session_id, dto, card.clone(), tool_name.clone());
                }
                let risk_reasons = skarn_ai::card_risk_reasons(&card);
                log.record_session(
                    FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        approval_id: approval_id_dto,
                        tool_name,
                        path_or_command,
                        diff_or_input,
                        workflow,
                        plan: approval_plan(&card),
                        prompt,
                        subagent_id: None,
                        risk: Some(risk_dto),
                        action_class: Some(action_class_dto),
                        question_timeout,
                        risk_reasons,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::PlanChanged { phase, plan } => {
                engine.sync_plan_store(&session_id);
                log.record_session(
                    FrontendEvent::PlanStateChanged(PlanStateDto {
                        session_id: session_id.clone(),
                        phase: plan_phase_dto(phase),
                        plan: plan
                            .as_ref()
                            .map(|draft| scrub_serializable(plan_approval_dto(draft, ""), &keys)),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::TodosChanged(todos) => {
                engine.sync_plan_store(&session_id);
                log.record_session(
                    FrontendEvent::TodosChanged(TodosDto {
                        session_id: session_id.clone(),
                        todos: todos
                            .iter()
                            .map(|todo| scrub_serializable(todo_dto(todo), &keys))
                            .collect(),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::DecisionTrace(trace) => {
                engine.record_decision_telemetry(&trace);
                log.record_session(
                    FrontendEvent::DecisionTrace(decision_trace_dto(
                        &request_id,
                        &session_id,
                        &turn_id,
                        &trace,
                        &keys,
                    )),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::QuestionCountdown {
                approval_id,
                deadline_ms,
                auto_continue_allowed,
                timed_out,
                paused,
            } => {
                let approval_id_dto =
                    ApprovalId::new(approval_id.to_string()).expect("uuid string is a valid id");
                let timeout = QuestionTimeoutDto {
                    deadline_ms,
                    auto_continue_allowed,
                    timed_out,
                    paused,
                };
                if timed_out {
                    engine
                        .question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&approval_id_dto);
                    let mut inner = engine
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(session) = inner.sessions.get_mut(&session_id) {
                        if session
                            .pending_question
                            .as_ref()
                            .is_some_and(|p| p.approval_id == approval_id_dto)
                        {
                            session.pending_question = None;
                            session.pending_question_card = None;
                            session.pending_question_tool_name = None;
                        }
                        if session
                            .pending_approval
                            .as_ref()
                            .is_some_and(|p| p.approval_id == approval_id_dto)
                        {
                            session.pending_approval = None;
                            session.pending_card = None;
                            session.pending_tool_name = None;
                        }
                    }
                    log.consume_user_question(&approval_id_dto);
                } else {
                    engine
                        .question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(approval_id_dto.clone(), timeout.clone());
                }
                log.record_session(
                    FrontendEvent::QuestionCountdownUpdated(QuestionCountdownUpdatedDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        approval_id: approval_id_dto,
                        timeout,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::ScopedGrantsUpdated(entries) => {
                engine.sync_persisted_grants();
                let grants: Vec<ScopedGrantDto> = entries.iter().map(scoped_grant_dto).collect();
                log.record_session(
                    FrontendEvent::ScopedGrantsChanged(ScopedGrantsChangedDto {
                        session_id: Some(session_id.clone()),
                        grants,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::TurnCheckpointRecorded(manifest) => {
                let summary = engine.record_turn_checkpoint(&session_id, &manifest);
                log.record_session(
                    FrontendEvent::TurnCheckpointUpdated(summary),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::Compacted(cursor) => {
                compacted = true;
                engine.record_compaction(&session_id, cursor);
            }
            skarn_ai::AgentEvent::CompactionFailed(error) => {
                let (message, partial_summary) = match &error {
                    CompactionError::SummaryFailed {
                        message,
                        partial_summary,
                    } => (message.clone(), partial_summary.clone()),
                    other => (other.to_string(), None),
                };
                log.record_session(
                    FrontendEvent::AgentCompactionFailed(AgentCompactionFailedDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        message: redact_with_keys(&message, &keys),
                        partial_summary: partial_summary
                            .map(|summary| redact_with_keys(&summary, &keys)),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::TurnDone(report) => {
                done_seen = true;
                // A queued tool record that still cannot be written is a
                // visible turn failure, never a silent hole in the
                // transcript.
                let persisted = engine.persist_pending_transcript().is_ok();
                let used_model = report.model_id.clone().or_else(|| Some(model_id.clone()));
                // The final answer is the last round's message; an empty
                // final (a tools-only abort) adds nothing.
                let assistant = if report.final_message.trim().is_empty() {
                    None
                } else {
                    let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
                    Some((
                        message_id,
                        redact_with_keys(&report.final_message, &keys),
                        used_model.clone(),
                    ))
                };
                let completed = report.summary.completed && persisted;
                auto_dispatch_queue =
                    completed && !matches!(report.end, skarn_ai::TurnEnd::StoppedByUser);
                let end_message = if persisted {
                    redact_with_keys(&report.end.toast(), &keys)
                } else {
                    "Could not persist tool records; credential store unavailable.".into()
                };
                let turn_error =
                    if completed || matches!(report.end, skarn_ai::TurnEnd::StoppedByUser) {
                        None
                    } else {
                        Some(ProtocolErrorDto {
                            code: if !persisted {
                                "session_persistence_failed".into()
                            } else {
                                report
                                    .error_code
                                    .clone()
                                    .unwrap_or_else(|| "agent_turn_failed".into())
                            },
                            message: end_message.clone(),
                            retryable: !persisted || !report.is_auth_error,
                            is_auth_error: persisted && report.is_auth_error,
                            http_status: if persisted { report.http_status } else { None },
                        })
                    };
                let partial_tool_history = if !report.end.is_completed() {
                    extract_partial_tool_history(
                        &report.conversation,
                        initial_conv_len,
                        compacted,
                        &keys,
                    )
                } else {
                    Vec::new()
                };
                engine.finish_agent(
                    &request_id,
                    &session_id,
                    assistant,
                    partial_tool_history,
                    turn_error.clone(),
                    report.latest_usage,
                );
                let context_usage = engine.session_context_usage(&session_id);
                if final_text.is_empty() && !report.final_message.trim().is_empty() {
                    let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
                    log.record_session(
                        FrontendEvent::ChatDelta(ChatDeltaDto {
                            request_id: request_id.clone(),
                            session_id: session_id.clone(),
                            turn_id: turn_id.clone(),
                            message_id,
                            sequence: 1,
                            text: redact_with_keys(&report.final_message, &keys),
                        }),
                        Some(request_id.clone()),
                        session_id.clone(),
                    );
                }
                log.record_session(
                    FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        total_tokens: report.summary.tokens,
                        cost_usd: report.summary.cost_usd,
                        num_tools: report.summary.tools_used,
                        approved: report.summary.approved,
                        denied: report.summary.denied,
                        completed,
                        end_message,
                        model_id: used_model,
                        error: turn_error,
                        context_usage,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
                break;
            }
        }
    }

    // Always join the loop task (the worker-died pattern, PLAN.md §8): a
    // turn whose event channel closed before `TurnDone` still gets one
    // terminal event — from the report if it completed, else a synthetic
    // `Failed`.
    if !done_seen {
        if failure.is_none() && !delta_buffer.pending.is_empty() {
            let text = delta_buffer.push("", &api_key, true);
            final_text.push_str(&text);
            delta_seq += 1;
            let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
            log.record_session(
                FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: request_id.clone(),
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    message_id,
                    sequence: delta_seq,
                    text,
                }),
                Some(request_id.clone()),
                session_id.clone(),
            );
        }
        if failure.is_none() && engine.persist_pending_transcript().is_err() {
            // The keyring stayed unavailable for the whole turn: report the
            // unwritten tool records instead of ending as if they landed.
            failure = Some("Could not persist tool records; credential store unavailable.");
        }
        let (
            summary,
            end_message,
            used_model,
            raw_err_code,
            raw_is_auth,
            raw_http_status,
            partial_conv,
        ) = if let Some(message) = failure {
            (
                AgentSummary {
                    iterations: 0,
                    tools_used: 0,
                    approved: 0,
                    denied: 0,
                    tokens: 0,
                    cost_usd: 0.0,
                    completed: false,
                },
                message.to_owned(),
                Some(model_id.clone()),
                Some("agent_turn_failed".to_owned()),
                false,
                None,
                None,
            )
        } else {
            match join.await {
                Ok(report) => (
                    report.summary,
                    report.end.toast(),
                    report.model_id.or_else(|| Some(model_id.clone())),
                    report.error_code,
                    report.is_auth_error,
                    report.http_status,
                    (!report.end.is_completed()).then_some(report.conversation),
                ),
                Err(join_error) => (
                    AgentSummary {
                        iterations: 0,
                        tools_used: 0,
                        approved: 0,
                        denied: 0,
                        tokens: 0,
                        cost_usd: 0.0,
                        completed: false,
                    },
                    format!("agent worker died: {join_error}"),
                    Some(model_id.clone()),
                    Some("agent_worker_died".to_owned()),
                    false,
                    None,
                    None,
                ),
            }
        };
        let keys = engine
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let partial_tool_history = partial_conv
            .as_deref()
            .map(|conv| extract_partial_tool_history(conv, initial_conv_len, compacted, &keys))
            .unwrap_or_default();
        let redacted_end = redact_with_keys(&end_message, &keys);
        let turn_error = if summary.completed {
            None
        } else {
            Some(ProtocolErrorDto {
                code: raw_err_code.unwrap_or_else(|| "agent_turn_failed".into()),
                message: redacted_end.clone(),
                retryable: !raw_is_auth,
                is_auth_error: raw_is_auth,
                http_status: raw_http_status,
            })
        };
        auto_dispatch_queue = summary.completed && turn_error.is_none();
        let assistant = if final_text.is_empty() {
            None
        } else {
            Some((fresh_message_id(), final_text.clone(), used_model.clone()))
        };
        engine.finish_agent(
            &request_id,
            &session_id,
            assistant,
            partial_tool_history,
            turn_error.clone(),
            None,
        );
        let context_usage = engine.session_context_usage(&session_id);
        log.record_session(
            FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id,
                total_tokens: summary.tokens,
                cost_usd: summary.cost_usd,
                num_tools: summary.tools_used,
                approved: summary.approved,
                denied: summary.denied,
                completed: summary.completed,
                end_message: redacted_end,
                model_id: used_model,
                error: turn_error,
                context_usage,
            }),
            Some(request_id),
            session_id.clone(),
        );
    }
    if auto_dispatch_queue {
        crate::async_rt::spawn_blocking(move || engine.kick_queue(log, &session_id));
    } else {
        engine.pause_queue(&session_id);
    }
}
