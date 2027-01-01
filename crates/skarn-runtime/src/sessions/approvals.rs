//! Native approval and user-question decision handling for `SessionEngine`.

use super::*;

impl SessionEngine {
    pub(crate) fn native_agent_decision_once(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<SessionId>,
        resolution: Option<skarn_protocol::AgentDecisionResolutionDto>,
    ) -> Result<(), ProtocolErrorDto> {
        let (answer, scoped_resolution) = match (decision, resolution) {
            (
                DecisionDto::Answer,
                Some(skarn_protocol::AgentDecisionResolutionDto::Question { option_id, text }),
            ) => {
                let answer = [option_id.unwrap_or_default(), text.unwrap_or_default()].join("\n");
                if answer.trim().is_empty() || answer.len() > 8000 {
                    return Err(ProtocolErrorDto {
                        code: "invalid_answer".into(),
                        message: "An answer must contain 1 to 8000 bytes.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                (Some(answer), None)
            }
            (DecisionDto::Answer, _) => {
                return Err(ProtocolErrorDto {
                    code: "invalid_answer".into(),
                    message: "A structured question answer is required.".into(),
                    retryable: false,
                    ..Default::default()
                })
            }
            (
                DecisionDto::Revise,
                Some(skarn_protocol::AgentDecisionResolutionDto::Plan {
                    feedback: Some(feedback),
                    ..
                }),
            ) => {
                if feedback.len() > 8000 {
                    return Err(ProtocolErrorDto {
                        code: "invalid_answer".into(),
                        message: "Revision feedback exceeds 8000 bytes.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                (
                    Some(format!(
                        "Revision requested; remain in plan mode. User feedback: {feedback}"
                    )),
                    None,
                )
            }
            (
                _,
                Some(skarn_protocol::AgentDecisionResolutionDto::Scoped {
                    grant,
                    target_pattern,
                }),
            ) => (None, Some((grant, target_pattern))),
            _ => (None, None),
        };
        // Stop applies without a pending card (§17.4: honored regardless of
        // which card it names — the nil id carries no card).
        if decision == DecisionDto::Stop {
            return self.stop_chat(request_id, envelope_session);
        }

        // §19.3: a child card lives on its own rail. Validate the request,
        // session and card type, then let the runtime consume the single-use
        // id before forwarding to the child's turn.
        if let Some(route) = self
            .subagent_cards
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(approval_id)
            .cloned()
        {
            if &route.request_id != request_id
                || envelope_session
                    .as_ref()
                    .is_some_and(|session| session != &route.session_id)
            {
                return Err(stale_session());
            }
            let is_answer = decision == DecisionDto::Answer;
            if route.is_question != is_answer {
                return Err(ProtocolErrorDto {
                    code: "approval_card_mismatch".into(),
                    message: if route.is_question {
                        "This subagent card needs a question answer, not an approval decision."
                            .into()
                    } else {
                        "A question answer cannot approve this subagent card.".into()
                    },
                    retryable: false,
                    ..Default::default()
                });
            }
            self.subagent_cards
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(approval_id);
            let loop_id = Uuid::parse_str(approval_id.as_str()).map_err(|_| ProtocolErrorDto {
                code: "approval_mismatch".into(),
                message: "The approval id does not name a pending approval.".into(),
                retryable: false,
                ..Default::default()
            })?;
            return self
                .subagents
                .decide(loop_id, (loop_id, map_decision(decision, answer)))
                .map_err(|error| ProtocolErrorDto {
                    code: "approval_not_pending".into(),
                    message: error.to_string(),
                    retryable: false,
                    ..Default::default()
                });
        }

        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Dedicated question lane: answers route strictly against `pending_question`,
        // and non-answer decisions can never accidentally consume or satisfy a question.
        if decision == DecisionDto::Answer {
            let Some((session_id, session)) = inner
                .sessions
                .iter_mut()
                .find(|(_, session)| {
                    session
                        .pending_question
                        .as_ref()
                        .is_some_and(|q| &q.request_id == request_id)
                })
                .map(|(id, session)| (id.clone(), session))
            else {
                // Reject cleanly if caller tried to answer a binary approval card.
                let targets_approval = inner.sessions.values().any(|session| {
                    session
                        .pending_approval
                        .as_ref()
                        .is_some_and(|a| &a.request_id == request_id)
                });
                return Err(if targets_approval {
                    ProtocolErrorDto {
                        code: "approval_card_mismatch".into(),
                        message: "A question answer cannot approve this card.".into(),
                        retryable: false,
                        ..Default::default()
                    }
                } else {
                    ProtocolErrorDto {
                        code: "question_not_pending".into(),
                        message: "No interactive question is pending for this request.".into(),
                        retryable: false,
                        ..Default::default()
                    }
                });
            };
            let pending_turn = session
                .pending_question
                .as_ref()
                .expect("found by pending question")
                .turn_id
                .clone();
            if envelope_session
                .as_ref()
                .is_some_and(|owner| owner != &session_id)
            {
                return Err(stale_session());
            }
            validate_and_consume_approval(
                &mut session.pending_question,
                request_id,
                &session_id,
                &pending_turn,
                approval_id,
                decision,
            )
            .map_err(|_| ProtocolErrorDto {
                code: "approval_mismatch".into(),
                message: "The answer does not match the pending question.".into(),
                retryable: false,
                ..Default::default()
            })?;
            session.pending_question_card = None;
            session.pending_question_tool_name = None;
            let Ok(loop_id) = Uuid::parse_str(approval_id.as_str()) else {
                return Err(ProtocolErrorDto {
                    code: "approval_mismatch".into(),
                    message: "The question id does not name a pending question.".into(),
                    retryable: false,
                    ..Default::default()
                });
            };
            let Some(ActiveRequest::Agent {
                session_id: owner,
                decisions,
                ..
            }) = inner.active.get(request_id)
            else {
                let sid = session_id.clone();
                drop(inner);
                self.flush_session(&sid);
                return Err(ProtocolErrorDto {
                    code: "approval_expired".into(),
                    message: "The turn this question belongs to has ended.".into(),
                    retryable: false,
                    ..Default::default()
                });
            };
            if envelope_session.is_some_and(|session| session != *owner) {
                return Err(stale_session());
            }
            let result = decisions
                .send((loop_id, map_decision(decision, answer)))
                .map_err(|_| ProtocolErrorDto {
                    code: "approval_expired".into(),
                    message: "The turn this question belongs to has ended.".into(),
                    retryable: false,
                    ..Default::default()
                });
            self.question_timeouts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(approval_id);
            drop(inner);
            self.flush_session(&session_id);
            return result;
        }
        // Reject binary approval decisions that target a pending interactive question id.
        if inner.sessions.values().any(|session| {
            session
                .pending_question
                .as_ref()
                .is_some_and(|q| &q.request_id == request_id && &q.approval_id == approval_id)
        }) {
            return Err(ProtocolErrorDto {
                code: "approval_card_mismatch".into(),
                message: "This card needs a question answer, not an approval decision.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        // The session whose parked card belongs to this request.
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
            return Err(ProtocolErrorDto {
                code: "approval_not_pending".into(),
                message: "No approval is pending for this request.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        let pending_turn = session
            .pending_approval
            .as_ref()
            .expect("found by pending approval")
            .turn_id
            .clone();
        if envelope_session
            .as_ref()
            .is_some_and(|owner| owner != &session_id)
        {
            return Err(stale_session());
        }
        // §19.4: a question card is answered, never approved; an approval
        // card is never answered. Refuse the wrong card type before the
        // single-use gate consumes the id.
        let pending_is_question = session
            .pending_approval
            .as_ref()
            .expect("found by pending approval")
            .decision_prompt
            .is_some();
        if pending_is_question != (decision == DecisionDto::Answer) {
            return Err(ProtocolErrorDto {
                code: "approval_card_mismatch".into(),
                message: if pending_is_question {
                    "This card needs a question answer, not an approval decision.".into()
                } else {
                    "A question answer cannot approve this card.".into()
                },
                retryable: false,
                ..Default::default()
            });
        }
        if decision == DecisionDto::ApproveAllThisTurn
            && session
                .pending_approval
                .as_ref()
                .is_some_and(|approval| !approval.can_approve_all_this_turn)
        {
            return Err(ProtocolErrorDto {
                code: "invalid_decision".into(),
                message: "This card requires its own decision and cannot grant blanket approval."
                    .into(),
                retryable: false,
                ..Default::default()
            });
        }
        if let Some((grant, _)) = scoped_resolution.as_ref() {
            let is_allow_grant = matches!(
                grant,
                GrantDecisionDto::AllowOnce
                    | GrantDecisionDto::AllowSession
                    | GrantDecisionDto::AllowProject
            );
            if is_allow_grant != (decision == DecisionDto::Approve) {
                return Err(ProtocolErrorDto {
                    code: "invalid_decision".into(),
                    message: "Scoped grant polarity must match approve or deny decision.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            let persistent_allow = matches!(
                grant,
                GrantDecisionDto::AllowSession | GrantDecisionDto::AllowProject
            );
            let pending_high_risk = session
                .pending_card
                .as_ref()
                .map(|c| pending_card_classification(c, self.trust.is_trusted()).1)
                .is_some_and(|r| matches!(r, RiskLevelDto::High | RiskLevelDto::Critical));
            if persistent_allow && pending_high_risk {
                return Err(ProtocolErrorDto {
                    code: "grant_exceeds_risk_ceiling".into(),
                    message: "GrantExceedsRiskCeiling: persistent AllowSession or AllowProject is forbidden on High/Critical risk actions.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
        }
        // A restored park has no live turn. Consume it exactly once and tell
        // the caller it expired — never execute the restored action.
        if session.restored_park {
            let matches = session
                .pending_approval
                .as_ref()
                .is_some_and(|approval| &approval.approval_id == approval_id);
            if !matches {
                return Err(ProtocolErrorDto {
                    code: "approval_mismatch".into(),
                    message: "The decision does not match the restored approval.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            session.pending_approval = None;
            session.pending_card = None;
            session.pending_tool_name = None;
            let sid = session_id.clone();
            drop(inner);
            self.flush_session(&sid);
            return Err(ProtocolErrorDto {
                code: "park_expired".into(),
                message: "This approval was restored from disk and has already expired. Ask again to start a new turn.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        // The single-use gate: a mismatch leaves the card parked — only the
        // matching decision consumes it.
        validate_and_consume_approval(
            &mut session.pending_approval,
            request_id,
            &session_id,
            &pending_turn,
            approval_id,
            decision,
        )
        .map_err(|_| ProtocolErrorDto {
            code: "approval_mismatch".into(),
            message: "The decision does not match the pending approval.".into(),
            retryable: false,
            ..Default::default()
        })?;
        session.pending_card = None;
        session.pending_tool_name = None;
        // The loop keys decisions by its own uuid approval id; a decision
        // that survived the gate names a uuid by construction.
        let Ok(loop_id) = Uuid::parse_str(approval_id.as_str()) else {
            return Err(ProtocolErrorDto {
                code: "approval_mismatch".into(),
                message: "The approval id does not name a pending approval.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        let Some(ActiveRequest::Agent {
            session_id: owner,
            decisions,
            ..
        }) = inner.active.get(request_id)
        else {
            let sid = session_id.clone();
            drop(inner);
            self.flush_session(&sid);
            return Err(ProtocolErrorDto {
                code: "approval_expired".into(),
                message: "The turn this approval belongs to has ended.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        if envelope_session.is_some_and(|session| session != *owner) {
            return Err(stale_session());
        }
        let mapped = match scoped_resolution {
            Some((grant, target_pattern)) => skarn_ai::AgentDecision::Scoped {
                grant: grant_decision_from_dto(grant),
                target_pattern,
            },
            None => map_decision(decision, answer),
        };
        let result = decisions
            .send((loop_id, mapped))
            .map_err(|_| ProtocolErrorDto {
                code: "approval_expired".into(),
                message: "The turn this approval belongs to has ended.".into(),
                retryable: false,
                ..Default::default()
            });
        self.question_timeouts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(approval_id);
        drop(inner);
        self.flush_session(&session_id);
        result
    }
}
