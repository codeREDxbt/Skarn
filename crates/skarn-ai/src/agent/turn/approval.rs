//! Approval-card classification, parked decision waits, and policy resolution.

use std::time::Duration;

use tokio::sync::mpsc;
use uuid::Uuid;

use super::super::router;
use super::super::{session, tools, AgentDecision, ApprovalCard, ApprovalId};
use super::gating::{emit, far_future};
use super::traits::ToolRunner;
use super::types::{AgentEvent, AgentTurn, AgentTurnState, TurnDecision, TurnEnd};
use super::QUESTION_AUTO_CONTINUE_MESSAGE;
use crate::chat_types::{ToolCall, ToolResult};

/// Read-only turn policy passed into approval resolution.
pub(super) struct ApprovalContext<'a> {
    pub(super) deadline: Option<tokio::time::Instant>,
    pub(super) max_turn_secs: u64,
    pub(super) permission_mode: skarn_decision::PermissionMode,
    pub(super) live_permission_mode: Option<&'a std::sync::Arc<std::sync::atomic::AtomicU8>>,
    pub(super) question_timeout_secs: u64,
    pub(super) cancel_token: &'a skarn_decision::DecisionCancelToken,
    pub(super) events: &'a mpsc::UnboundedSender<AgentEvent>,
}

/// Outcome of processing one [`router::ToolOutcome::NeedsApproval`] card.
pub(super) enum ApprovalOutcome {
    /// Denied, answered, timed out, or errored — do not call `run_approved`.
    Resolved(ToolResult),
    /// Approved (or auto-approved) — execute via `run_approved`.
    Approved,
    /// Workspace trust was revoked mid-turn — record tool result and abort.
    TrustRevoked(ToolResult),
    /// Stop, time cap, or dropped UI channel — abort the turn.
    Abort(TurnEnd),
}

/// How the approval park ended.
enum Parked {
    /// The user answered the pending card.
    Decided(AgentDecision),
    /// Stop (any card it names, or the Stop button's nil id).
    Stop,
    /// The turn's wall-clock cap fired while parked.
    TimeUp,
    /// Cooperative cancel token fired (e.g. live workspace trust revocation).
    TrustRevoked,
    /// Non-destructive Question countdown expired without user answer.
    QuestionTimedOut,
    /// The decision channel closed — the UI is gone; waiting is pointless.
    ChannelClosed,
}

/// The loop is parked on an approval card (§17.4): wait for the user's
/// decision, the turn deadline, Stop, cooperative trust revocation, or (for
/// non-destructive Questions only) the clocked countdown timer.
async fn park_for_decision(
    decisions: &mut mpsc::UnboundedReceiver<TurnDecision>,
    approval_id: ApprovalId,
    deadline: Option<tokio::time::Instant>,
    question_timeout_secs: Option<u64>,
    cancel_token: &skarn_decision::DecisionCancelToken,
    events: &mpsc::UnboundedSender<AgentEvent>,
) -> Parked {
    let sleep = tokio::time::sleep_until(deadline.unwrap_or_else(far_future));
    tokio::pin!(sleep);

    let mut paused = false;
    let mut remaining = question_timeout_secs
        .filter(|&s| s > 0)
        .map(Duration::from_secs);
    let mut q_deadline = remaining.map(|d| tokio::time::Instant::now() + d);
    let q_sleep = tokio::time::sleep_until(q_deadline.unwrap_or_else(far_future));
    tokio::pin!(q_sleep);

    loop {
        let q_active = q_deadline.is_some() && !paused;
        tokio::select! {
            biased;
            _ = cancel_token.cancelled() => return Parked::TrustRevoked,
            decision = decisions.recv() => match decision {
                Some((id, decision)) => {
                    // Stop applies regardless of which card it names.
                    if decision == AgentDecision::Stop {
                        return Parked::Stop;
                    }
                    if id == approval_id {
                        if let AgentDecision::SetQuestionCountdownPaused(next_paused) = decision {
                            if let Some(rem) = remaining.as_mut() {
                                if next_paused && !paused {
                                    if let Some(dl) = q_deadline {
                                        *rem = dl.saturating_duration_since(tokio::time::Instant::now());
                                    }
                                    paused = true;
                                    q_deadline = None;
                                    q_sleep.as_mut().reset(far_future());
                                    let _ = emit(
                                        events,
                                        AgentEvent::QuestionCountdown {
                                            approval_id,
                                            deadline_ms: 0,
                                            auto_continue_allowed: true,
                                            timed_out: false,
                                            paused: true,
                                        },
                                    );
                                } else if !next_paused && paused {
                                    paused = false;
                                    let next_dl = tokio::time::Instant::now() + *rem;
                                    q_deadline = Some(next_dl);
                                    q_sleep.as_mut().reset(next_dl);
                                    let deadline_ms = session::now_millis()
                                        .saturating_add(rem.as_millis() as u64);
                                    let _ = emit(
                                        events,
                                        AgentEvent::QuestionCountdown {
                                            approval_id,
                                            deadline_ms,
                                            auto_continue_allowed: true,
                                            timed_out: false,
                                            paused: false,
                                        },
                                    );
                                }
                            }
                            continue;
                        }
                        return Parked::Decided(decision);
                    }
                }
                // The UI is gone: no decision can ever arrive.
                None => return Parked::ChannelClosed,
            },
            _ = &mut q_sleep, if q_active => {
                let _ = emit(
                    events,
                    AgentEvent::QuestionCountdown {
                        approval_id,
                        deadline_ms: session::now_millis(),
                        auto_continue_allowed: true,
                        timed_out: true,
                        paused: false,
                    },
                );
                return Parked::QuestionTimedOut;
            }
            _ = &mut sleep, if deadline.is_some() => return Parked::TimeUp,
        }
    }
}

fn classify_card(
    card: &ApprovalCard,
) -> (
    skarn_decision::ActionClass,
    skarn_decision::RiskLevel,
    String,
) {
    match card {
        ApprovalCard::Diff { path, .. } => (
            skarn_decision::ActionClass::FileEdit,
            skarn_decision::RiskLevel::Medium,
            path.clone(),
        ),
        ApprovalCard::Delete { path } => (
            skarn_decision::ActionClass::FileDelete,
            skarn_decision::RiskLevel::High,
            path.clone(),
        ),
        ApprovalCard::Command { command } => {
            let class = tools::bash::classify_bash_command(command);
            (class.action_class, class.risk, command.clone())
        }
        ApprovalCard::Workflow { name, .. } => (
            skarn_decision::ActionClass::Workflow,
            skarn_decision::RiskLevel::High,
            name.clone(),
        ),
        ApprovalCard::Plan { .. } => (
            skarn_decision::ActionClass::PlanControl,
            skarn_decision::RiskLevel::High,
            "plan".to_owned(),
        ),
        ApprovalCard::Question(_) => (
            skarn_decision::ActionClass::Question,
            skarn_decision::RiskLevel::Low,
            "question".to_owned(),
        ),
    }
}

pub(super) async fn handle_needs_approval(
    ctx: &ApprovalContext<'_>,
    card: ApprovalCard,
    call: &ToolCall,
    turn: &mut AgentTurn,
    tools: &mut dyn ToolRunner,
    decisions: &mut mpsc::UnboundedReceiver<TurnDecision>,
) -> ApprovalOutcome {
    let (action_class, risk, target) = classify_card(&card);
    let mut result: Option<ToolResult> = None;
    let scoped_grant = tools.evaluate_scoped_grant(action_class, &target, risk);
    if scoped_grant.is_some_and(|g| g.is_deny()) {
        turn.denied += 1;
        result = Some(router::denied_result(call));
    } else {
        let explicit_card = matches!(
            &card,
            crate::agent::ApprovalCard::Workflow { .. }
                | crate::agent::ApprovalCard::Plan { .. }
                | crate::agent::ApprovalCard::Question(_)
        );
        let effective_mode = ctx
            .live_permission_mode
            .as_ref()
            .map(|a| router::decode_permission_mode(a.load(std::sync::atomic::Ordering::Acquire)))
            .unwrap_or(ctx.permission_mode);
        // `Autopilot` is truly unrestricted: auto-approves all
        // non-question tool calls including `HIGH RISK` commands
        // (hard `Deny*` scoped grants still win above).
        // `Auto` dynamically auto-approves safe, reversible edits
        // and allowlisted commands (`risk < High`).
        let auto_by_mode = match effective_mode {
            skarn_decision::PermissionMode::Autopilot => !explicit_card,
            skarn_decision::PermissionMode::Auto => {
                risk < skarn_decision::RiskLevel::High
                    && matches!(
                        action_class,
                        skarn_decision::ActionClass::ReadInspect
                            | skarn_decision::ActionClass::FileEdit
                            | skarn_decision::ActionClass::CommandAllowlisted
                    )
            }
            skarn_decision::PermissionMode::Review | skarn_decision::PermissionMode::ReadOnly => {
                risk < skarn_decision::RiskLevel::High
                    && action_class == skarn_decision::ActionClass::ReadInspect
            }
        };
        let auto_by_grant = risk < skarn_decision::RiskLevel::High
            && action_class != skarn_decision::ActionClass::Question
            && matches!(
                scoped_grant,
                Some(
                    skarn_decision::GrantDecision::AllowSession
                        | skarn_decision::GrantDecision::AllowProject
                )
            );
        if (turn.approve_all && !explicit_card) || auto_by_mode || auto_by_grant {
            turn.approved += 1;
        } else {
            let approval_id = Uuid::new_v4();
            turn.state = AgentTurnState::AwaitingApproval(approval_id);
            if !emit(ctx.events, AgentEvent::State(turn.state.clone()))
                || !emit(
                    ctx.events,
                    AgentEvent::ApprovalNeeded {
                        approval_id,
                        card: card.clone(),
                    },
                )
            {
                return ApprovalOutcome::Abort(TurnEnd::Failed(
                    "agent event receiver dropped".into(),
                ));
            }
            let question_card = matches!(&card, crate::agent::ApprovalCard::Question(_));
            if question_card && ctx.question_timeout_secs > 0 {
                let deadline_ms = session::now_millis()
                    .saturating_add(ctx.question_timeout_secs.saturating_mul(1000));
                let _ = emit(
                    ctx.events,
                    AgentEvent::QuestionCountdown {
                        approval_id,
                        deadline_ms,
                        auto_continue_allowed: true,
                        timed_out: false,
                        paused: false,
                    },
                );
            }
            let q_timeout = if question_card {
                Some(ctx.question_timeout_secs)
            } else {
                None
            };
            match park_for_decision(
                decisions,
                approval_id,
                ctx.deadline,
                q_timeout,
                ctx.cancel_token,
                ctx.events,
            )
            .await
            {
                Parked::Stop => {
                    return ApprovalOutcome::Abort(TurnEnd::StoppedByUser);
                }
                Parked::TimeUp => {
                    return ApprovalOutcome::Abort(TurnEnd::TimeCap {
                        limit_secs: ctx.max_turn_secs,
                    });
                }
                Parked::TrustRevoked => {
                    turn.denied += 1;
                    let _ = emit(
                        ctx.events,
                        AgentEvent::DecisionTrace(router::ToolDecisionTrace {
                            call_id: call.id.clone(),
                            action_id: call.name.clone(),
                            risk,
                            phase: skarn_decision::DecisionPhase::Rejected,
                            explanation: skarn_decision::RoutingExplanation {
                                trace_id: format!("trace-{}", Uuid::new_v4()),
                                selected_tier: skarn_decision::ExecutionTier::Tier1Deterministic,
                                candidate_tiers: vec![
                                    skarn_decision::ExecutionTier::Tier1Deterministic,
                                ],
                                candidate_providers: vec!["tier1-deterministic".to_owned()],
                                provider_id: Some("tier1-deterministic".to_owned()),
                                model_id: Some("deterministic-ide".to_owned()),
                                hop_count: 0,
                                privacy_blocked_cloud: false,
                                reason_code: "trust_revoked".to_owned(),
                                calibrated_threshold: None,
                                raw_confidence: Some(1.0),
                                fsm_path: vec![
                                    skarn_decision::DecisionPhase::Snapshotted,
                                    skarn_decision::DecisionPhase::ApprovalPending,
                                    skarn_decision::DecisionPhase::Rejected,
                                ],
                                usage: None,
                                latency_ms: 0,
                            },
                            candidate_probabilities: Vec::new(),
                            evidence_items: Vec::new(),
                            validation_errors: Vec::new(),
                            risk_reasons: Vec::new(),
                        }),
                    );
                    let rejected = ToolResult::policy_blocked(
                        &call.id,
                        "workspace trust revoked mid-turn; parked action aborted",
                    );
                    return ApprovalOutcome::TrustRevoked(rejected);
                }
                Parked::QuestionTimedOut => {
                    result = Some(crate::agent::subagent_turn::question_answer_result(
                        call,
                        QUESTION_AUTO_CONTINUE_MESSAGE,
                    ));
                }
                Parked::ChannelClosed => {
                    return ApprovalOutcome::Abort(TurnEnd::Failed(
                        "agent decision channel closed".into(),
                    ));
                }
                Parked::Decided(AgentDecision::Approve) => {
                    if question_card {
                        result = Some(ToolResult::error(
                            &call.id,
                            "this card needs an answer, not approval",
                        ));
                    } else {
                        turn.approved += 1;
                    }
                }
                Parked::Decided(AgentDecision::ApproveAllThisTurn) => {
                    if question_card {
                        result = Some(ToolResult::error(
                            &call.id,
                            "this card needs an answer, not approval",
                        ));
                    } else {
                        turn.approved += 1;
                        if !matches!(call.name.as_str(), "exit_plan_mode" | "run_workflow") {
                            turn.approve_all = true;
                        }
                    }
                }
                Parked::Decided(AgentDecision::Scoped {
                    grant,
                    target_pattern,
                }) => {
                    if question_card {
                        result = Some(ToolResult::error(
                            &call.id,
                            "this card needs an answer, not a scoped grant",
                        ));
                    } else if matches!(
                        grant,
                        skarn_decision::GrantDecision::AllowSession
                            | skarn_decision::GrantDecision::AllowProject
                    ) && risk >= skarn_decision::RiskLevel::High
                    {
                        turn.denied += 1;
                        result = Some(ToolResult::error(
                            &call.id,
                            "GrantExceedsRiskCeiling: persistent AllowSession/AllowProject is forbidden on High/Critical risk actions",
                        ));
                    } else if grant.is_deny() {
                        if matches!(
                            grant,
                            skarn_decision::GrantDecision::DenySession
                                | skarn_decision::GrantDecision::DenyProject
                        ) {
                            if let Ok(updated) =
                                tools.insert_scoped_grant(skarn_decision::ScopedGrantEntry {
                                    action_class,
                                    target_pattern: target_pattern
                                        .unwrap_or_else(|| target.clone()),
                                    decision: grant,
                                    max_risk: risk,
                                })
                            {
                                let _ = emit(ctx.events, AgentEvent::ScopedGrantsUpdated(updated));
                            }
                        }
                        turn.denied += 1;
                        result = Some(router::denied_result(call));
                    } else {
                        if matches!(
                            grant,
                            skarn_decision::GrantDecision::AllowSession
                                | skarn_decision::GrantDecision::AllowProject
                        ) {
                            match tools.insert_scoped_grant(skarn_decision::ScopedGrantEntry {
                                action_class,
                                target_pattern: target_pattern.unwrap_or_else(|| target.clone()),
                                decision: grant,
                                max_risk: risk,
                            }) {
                                Ok(updated) => {
                                    let _ =
                                        emit(ctx.events, AgentEvent::ScopedGrantsUpdated(updated));
                                }
                                Err(err) => {
                                    turn.denied += 1;
                                    result = Some(ToolResult::error(&call.id, err.to_string()));
                                }
                            }
                        }
                        if result.is_none() {
                            turn.approved += 1;
                        }
                    }
                }
                Parked::Decided(AgentDecision::Deny) => {
                    turn.denied += 1;
                    result = Some(router::denied_result(call));
                }
                Parked::Decided(AgentDecision::Answer(answer)) => {
                    result = Some(if question_card {
                        crate::agent::subagent_turn::question_answer_result(call, &answer)
                    } else {
                        ToolResult::error(
                            &call.id,
                            "this card is not a question — an answer cannot approve it",
                        )
                    });
                }
                Parked::Decided(AgentDecision::Revise) => {
                    turn.denied += 1;
                    result = Some(if call.name == "exit_plan_mode" {
                        router::revise_plan_result(call)
                    } else {
                        router::denied_result(call)
                    });
                }
                Parked::Decided(AgentDecision::Stop) => {
                    return ApprovalOutcome::Abort(TurnEnd::StoppedByUser);
                }
                Parked::Decided(AgentDecision::SetQuestionCountdownPaused(_)) => {}
            }
        }
    }
    match result {
        Some(result) => ApprovalOutcome::Resolved(result),
        None => ApprovalOutcome::Approved,
    }
}
