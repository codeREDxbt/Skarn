//! Session state snapshots (`chat_state`, `live_sessions`), redaction, and renaming.

use super::*;

impl SessionEngine {
    /// The bootstrap's `chat` block: every session, the flattened
    /// transcript, the live request/turn ids, the newest parked approval,
    /// and the active session's authoritative todos.
    pub(crate) fn chat_state(&self) -> ChatStateDto {
        let key_available = self
            .config
            .key_source
            .get()
            .map(|key| {
                if let Some(key) = key {
                    self.register_subagent_redaction_key(&key);
                }
            })
            .is_ok();
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let rules_chars = self
            .rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .1
            .chars()
            .count();
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut sessions = Vec::new();
        let mut messages = Vec::new();
        let mut active_session_id = inner
            .active_session
            .clone()
            .filter(|id| inner.sessions.contains_key(id));
        let mut active_request_id = None;
        let mut active_turn_id = None;
        let mut pending_approval = None;
        let mut pending_approvals: Vec<(SessionId, ApprovalDto)> = Vec::new();
        // Recency order (most recent last): `active_session_id` picks the
        // most recently touched session that is still running a request.
        let mut ordered: Vec<(&SessionId, &ChatSession)> = inner.sessions.iter().collect();
        ordered.sort_by_key(|(_, session)| session.last_activity);
        for (session_id, session) in ordered {
            let plan = skarn_ai::plan::snapshot(&session.plan_store);
            sessions.push(SessionDto {
                session_id: session_id.clone(),
                title: if key_available {
                    redact_with_keys(&session.title, &keys)
                } else {
                    "[REDACTED]".into()
                },
                message_ids: session
                    .messages
                    .iter()
                    .map(|message| message.message_id.clone())
                    .collect(),
                active: session.active_request.is_some(),
                plan_phase: plan_phase_dto(plan.phase),
                plan: plan.plan.as_ref().map(|draft| {
                    if key_available {
                        scrub_serializable(plan_approval_dto(draft, ""), &keys)
                    } else {
                        PlanApprovalDto {
                            summary: None,
                            steps: Vec::new(),
                        }
                    }
                }),
                todos: if key_available {
                    plan.todos
                        .iter()
                        .map(|todo| scrub_serializable(todo_dto(todo), &keys))
                        .collect()
                } else {
                    Vec::new()
                },
                created_at: (session.created_at != 0).then_some(session.created_at),
                updated_at: (session.updated_at != 0).then_some(session.updated_at),
                model_id: if key_available {
                    session.model.as_deref().map(|m| redact_with_keys(m, &keys))
                } else {
                    None
                },
                branch_name: if key_available {
                    session
                        .branch_name
                        .as_deref()
                        .map(|b| redact_with_keys(b, &keys))
                } else {
                    None
                },
                pinned: session.pinned,
                reasoning_effort: session.reasoning_effort.clone(),
                last_error: if key_available {
                    session
                        .last_error
                        .as_ref()
                        .map(|err| scrub_serializable(err.clone(), &keys))
                } else {
                    None
                },
                project_path: session.project_path.clone(),
                project_name: session.project_name.clone(),
                handoff_events: if key_available {
                    session
                        .handoff_events
                        .iter()
                        .map(|ev| scrub_serializable(handoff_event_dto(ev), &keys))
                        .collect()
                } else {
                    Vec::new()
                },
                context_usage: if key_available {
                    Some(self.project_session_context_usage_locked(&inner, session, rules_chars))
                } else {
                    None
                },
            });
            for message in &session.messages {
                messages.push(MessageDto {
                    message_id: message.message_id.clone(),
                    session_id: session_id.clone(),
                    role: message.role,
                    text: if key_available {
                        redact_with_keys(&message.text, &keys)
                    } else {
                        "[REDACTED]".into()
                    },
                    model_id: if key_available {
                        message
                            .model_id
                            .as_deref()
                            .map(|m| redact_with_keys(m, &keys))
                    } else {
                        None
                    },
                    images: if key_available {
                        message.images.clone()
                    } else {
                        Vec::new()
                    },
                    context_mentions: if key_available {
                        scrub_serializable(message.context_mentions.clone(), &keys)
                    } else {
                        Vec::new()
                    },
                });
            }
            if let Some(request_id) = &session.active_request {
                if active_session_id.is_none() {
                    active_session_id = Some(session_id.clone());
                }
                if let Some(active) = inner
                    .active
                    .get(request_id)
                    .filter(|_| active_session_id.as_ref() == Some(session_id))
                {
                    active_request_id = Some(request_id.clone());
                    active_turn_id = Some(active.turn_id().clone());
                }
            }
            if let Some(approval) = &session.pending_approval {
                if key_available {
                    pending_approvals.push((
                        session_id.clone(),
                        scrub_serializable(approval.clone(), &keys),
                    ));
                }
            }
            if let Some(question) = &session.pending_question {
                if key_available {
                    pending_approvals.push((
                        session_id.clone(),
                        scrub_serializable(question.clone(), &keys),
                    ));
                }
            }
        }
        // Prefer the active session's park; otherwise the first in recency
        // order (the pre-9d behaviour).
        if let Some(active) = &active_session_id {
            pending_approval = pending_approvals
                .iter()
                .find(|(session, _)| session == active)
                .map(|(_, approval)| approval.clone());
        }
        ChatStateDto {
            sessions,
            messages,
            active_session_id: active_session_id.clone(),
            active_request_id,
            active_turn_id,
            pending_approval,
            pending_approvals: pending_approvals
                .into_iter()
                .map(|(_, approval)| approval)
                .collect(),
            todos: if !key_available {
                Vec::new()
            } else {
                active_session_id
                    .as_ref()
                    .and_then(|id| inner.sessions.get(id))
                    .map(|session| {
                        skarn_ai::plan::snapshot(&session.plan_store)
                            .todos
                            .iter()
                            .map(|todo| scrub_serializable(todo_dto(todo), &keys))
                            .collect()
                    })
                    .unwrap_or_default()
            },
        }
    }

    /// The session the engine currently considers active (new/switch/send).
    pub(crate) fn active_session_id(&self) -> Option<SessionId> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.active_session.clone().or_else(|| {
            inner
                .sessions
                .iter()
                .max_by_key(|(_, session)| session.last_activity)
                .map(|(id, _)| id.clone())
        })
    }

    pub(crate) fn live_sessions(&self) -> Vec<AgentSessionLiveDto> {
        let rules_chars = self
            .rules_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .1
            .chars()
            .count();
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner
            .sessions
            .iter()
            .map(|(session_id, session)| {
                let plan = skarn_ai::plan::snapshot(&session.plan_store);
                let active = session
                    .active_request
                    .as_ref()
                    .and_then(|id| inner.active.get(id));
                let mut approvals: Vec<ApprovalNeededDto> = session
                    .pending_approval
                    .as_ref()
                    .map(|approval| {
                        let (path_or_command, diff_or_input, workflow) = session
                            .pending_card
                            .as_ref()
                            .map(approval_body)
                            .unwrap_or_else(|| (approval.summary.clone(), None, None));
                        let (action_class, risk) = session
                            .pending_card
                            .as_ref()
                            .map(|c| pending_card_classification(c, self.trust.is_trusted()))
                            .map(|(c, r)| (Some(c), Some(r)))
                            .unwrap_or((None, None));
                        let question_timeout = self
                            .question_timeouts
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .get(&approval.approval_id)
                            .cloned();
                        let risk_reasons = session
                            .pending_card
                            .as_ref()
                            .map(skarn_ai::card_risk_reasons)
                            .unwrap_or_default();
                        ApprovalNeededDto {
                            request_id: approval.request_id.clone(),
                            session_id: session_id.clone(),
                            turn_id: approval.turn_id.clone(),
                            approval_id: approval.approval_id.clone(),
                            tool_name: session.pending_tool_name.clone().unwrap_or_default(),
                            path_or_command,
                            diff_or_input,
                            workflow,
                            plan: approval.plan.clone(),
                            prompt: approval.decision_prompt.clone(),
                            subagent_id: None,
                            risk,
                            action_class,
                            question_timeout,
                            risk_reasons,
                        }
                    })
                    .into_iter()
                    .collect();
                if let Some(question) = session.pending_question.as_ref() {
                    let (path_or_command, diff_or_input, workflow) = session
                        .pending_question_card
                        .as_ref()
                        .map(approval_body)
                        .unwrap_or_else(|| (question.summary.clone(), None, None));
                    let (action_class, risk) = session
                        .pending_question_card
                        .as_ref()
                        .map(|c| pending_card_classification(c, self.trust.is_trusted()))
                        .map(|(c, r)| (Some(c), Some(r)))
                        .unwrap_or((None, None));
                    let question_timeout = self
                        .question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .get(&question.approval_id)
                        .cloned();
                    let risk_reasons = session
                        .pending_question_card
                        .as_ref()
                        .map(skarn_ai::card_risk_reasons)
                        .unwrap_or_default();
                    approvals.push(ApprovalNeededDto {
                        request_id: question.request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: question.turn_id.clone(),
                        approval_id: question.approval_id.clone(),
                        tool_name: session
                            .pending_question_tool_name
                            .clone()
                            .unwrap_or_else(|| "ask_user_question".into()),
                        path_or_command,
                        diff_or_input,
                        workflow,
                        plan: question.plan.clone(),
                        prompt: question.decision_prompt.clone(),
                        subagent_id: None,
                        risk,
                        action_class,
                        question_timeout,
                        risk_reasons,
                    });
                }
                AgentSessionLiveDto {
                    session_id: session_id.clone(),
                    title: session.title.clone(),
                    created_at: (session.created_at != 0).then_some(session.created_at),
                    updated_at: (session.updated_at != 0).then_some(session.updated_at),
                    model_id: session.model.clone(),
                    mode: session.mode,
                    durable: session.durable,
                    active_request_id: session.active_request.clone(),
                    active_turn_id: active.map(|request| request.turn_id().clone()),
                    state: None,
                    messages: session
                        .messages
                        .iter()
                        .map(|message| MessageDto {
                            message_id: message.message_id.clone(),
                            session_id: session_id.clone(),
                            role: message.role,
                            text: message.text.clone(),
                            model_id: message.model_id.clone(),
                            images: message.images.clone(),
                            context_mentions: message.context_mentions.clone(),
                        })
                        .collect(),
                    timeline: Vec::new(),
                    approvals,
                    plan_phase: plan_phase_dto(plan.phase),
                    plan: plan.plan.as_ref().map(|draft| plan_approval_dto(draft, "")),
                    todos: plan.todos.iter().map(todo_dto).collect(),
                    queue: session.queue.clone(),
                    subagents: Vec::new(),
                    branch_name: session.branch_name.clone(),
                    pinned: session.pinned,
                    reasoning_effort: session.reasoning_effort.clone(),
                    last_error: session.last_error.clone(),
                    project_path: session.project_path.clone(),
                    project_name: session.project_name.clone(),
                    handoff_events: session
                        .handoff_events
                        .iter()
                        .map(handoff_event_dto)
                        .collect(),
                    context_usage: Some(self.project_session_context_usage_locked(
                        &inner,
                        session,
                        rules_chars,
                    )),
                    title_is_custom: session.title_is_custom,
                    plane_id: session.plane_id.clone(),
                    workspace_isolation: session.workspace_isolation,
                    worktree_path: session.worktree_path.as_deref().map(skarn_fs::display_path),
                    worktree_branch: session.worktree_branch.clone(),
                    base_repo_root: session
                        .base_repo_root
                        .as_deref()
                        .map(skarn_fs::display_path),
                    launch_state: None,
                }
            })
            .collect()
    }

    pub(crate) fn redact_live_sessions(&self, sessions: &mut Vec<AgentSessionLiveDto>) {
        if self.config.key_source.get().is_err() {
            for session in sessions {
                session.title = "[REDACTED]".into();
                session.messages.clear();
                session.timeline.clear();
                session.approvals.clear();
                session.plan = None;
                session.todos.clear();
                session.queue.clear();
                session.subagents.clear();
                session.last_error = None;
            }
            return;
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        *sessions = scrub_serializable(sessions.clone(), &keys);
    }

    pub(crate) fn rename_session(
        &self,
        session_id: &SessionId,
        title: String,
    ) -> Result<AgentSessionRenamedDto, ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 200 || title.chars().any(char::is_control) {
            return Err(ProtocolErrorDto {
                code: "invalid_session_title".into(),
                message:
                    "A session title must contain 1 to 200 characters without control characters."
                        .into(),
                retryable: false,
                ..Default::default()
            });
        }
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let now = skarn_ai::now_millis();
        let durable = inner
            .sessions
            .get(session_id)
            .is_none_or(|session| session.durable);
        if durable {
            let store = store.ok_or_else(no_workspace)?;
            let mut state = if let Some(session) = inner.sessions.get(session_id) {
                session_state(session_id, session)
            } else {
                store
                    .load_state(session_id.as_str())
                    .map_err(|e| session_persistence_error(&e))?
                    .ok_or_else(|| unknown_session(session_id))?
            };
            state.title = title.to_owned();
            state.title_is_custom = true;
            state.updated_at = now;
            store
                .save_state(&state)
                .map_err(|e| session_persistence_error(&e))?;
        } else if !inner.sessions.contains_key(session_id) {
            return Err(unknown_session(session_id));
        }
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.title = title.to_owned();
            session.title_is_custom = true;
            session.updated_at = now;
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Ok(AgentSessionRenamedDto {
            session_id: session_id.clone(),
            title: redact_with_keys(title, &keys),
            updated_at: now,
        })
    }
}
