//! Main agent turn execution loop and task spawning.

use std::time::Duration;

use skarn_core::SkarnError;
use tokio::sync::mpsc;

use super::super::router::ToolOutcome;
use super::super::session;
use super::approval::{handle_needs_approval, ApprovalContext, ApprovalOutcome};
use super::gating::{
    emit, emit_plan_changes, emit_traces, estimate_conversation_tokens, gated,
    sanitize_tool_call_pairs, stream_round_gated, Gated, StreamEnd,
};
use super::traits::{ChatStream, ToolRunner};
use super::types::{
    AgentEvent, AgentSummary, AgentTurn, AgentTurnReport, AgentTurnState, TurnDecision, TurnEnd,
    TurnInput,
};
use crate::chat_types::ToolResult;
use crate::types::{compute_cost_usd, ChatMessage, ChatRequest, LatestRoundUsage, ToolCapability};

/// Maximum consecutive invalid-argument errors allowed for the same tool
/// before aborting the turn to prevent infinite self-correction loops.
const MAX_CONSECUTIVE_INVALID_ARG_ERRORS: u32 = 3;

/// Run one agent turn to its end (answer, cap, or user stop) and return
/// the report. Also emits the full [`AgentEvent`] stream on `events` and
/// ends with [`AgentEvent::TurnDone`].
///
/// The conversation grows in place: each tool-call round appends the
/// assistant message (with `tool_calls`) and one tool-result message per
/// call; the next round's request carries all of it (§17.3).
pub async fn run_agent_turn<C, R>(
    input: TurnInput,
    mut chat: C,
    mut tools: R,
    events: mpsc::UnboundedSender<AgentEvent>,
    mut decisions: mpsc::UnboundedReceiver<TurnDecision>,
) -> AgentTurnReport
where
    C: ChatStream,
    R: ToolRunner,
{
    let caps = input.caps.clone();
    let model = input.model.clone();
    let permission_mode = input.permission_mode;
    let live_permission_mode = input.live_permission_mode;
    let question_timeout_secs = input.question_timeout_secs;
    let cancel_token = input.cancel_token.clone();
    let compaction = input.compaction.clone();
    let open_todos = input.open_todos.clone();
    let mut compaction_attempted = false;
    let deadline = if caps.max_turn_secs == 0 {
        None
    } else {
        tokio::time::Instant::now().checked_add(Duration::from_secs(caps.max_turn_secs))
    };

    let mut turn = AgentTurn::new();
    let mut conversation = input.conversation.clone();
    let mut final_message = String::new();
    let mut plan_state = tools.plan_snapshot();
    let end: Option<TurnEnd>;
    let mut ui_gone = false;
    let mut error_code: Option<String> = None;
    let mut latest_usage: Option<LatestRoundUsage> = None;
    let mut is_auth_error = false;
    let mut http_status: Option<u16> = None;
    let mut last_invalid_arg_tool: Option<String> = None;
    let mut consecutive_invalid_arg_errors: u32 = 0;

    if !input.manifest.is_empty() && model.tool_capability != ToolCapability::Supported {
        let (code, reason) = match model.tool_capability {
            ToolCapability::Unsupported => (
                "model_capability_unsupported",
                format!(
                    "Model '{}' does not support tool calling and cannot run agent turns. Choose a tool-capable model.",
                    model.id
                ),
            ),
            ToolCapability::Unknown => (
                "model_capability_unknown",
                format!(
                    "Tool calling capability for model '{}' is unknown and could not be verified. Choose a verified tool-capable model or verify capability first.",
                    model.id
                ),
            ),
            ToolCapability::Supported => unreachable!(),
        };
        let report = AgentTurnReport {
            final_message: String::new(),
            conversation,
            summary: AgentSummary {
                iterations: 0,
                tools_used: 0,
                approved: 0,
                denied: 0,
                tokens: 0,
                cost_usd: 0.0,
                completed: false,
            },
            end: TurnEnd::Failed(reason),
            model_id: Some(model.id.clone()),
            error_code: Some(code.to_owned()),
            is_auth_error: false,
            http_status: None,
            latest_usage: None,
        };
        let _ = emit(&events, AgentEvent::TurnDone(report.clone()));
        return report;
    }

    'turn: loop {
        // --- the caps, checked before every round ------------------------
        if let Some(budget) = caps.context_budget_tokens() {
            let mut estimated = estimate_conversation_tokens(&conversation);
            // §19.5: at ~80% of the budget, run one summarize round
            // through this same chat backend and continue with the
            // summary + open todos + last N messages. One attempt per
            // turn; a failure is typed and preserves the partial summary.
            if let Some(config) = compaction.as_ref() {
                if !compaction_attempted && config.should_compact(estimated, budget) {
                    compaction_attempted = true;
                    let todos_for_compact = tools
                        .plan_snapshot()
                        .map(|snapshot| snapshot.todos)
                        .unwrap_or_else(|| open_todos.clone());
                    let compact_fut = session::compact_conversation(
                        &mut chat,
                        &model.id,
                        &conversation,
                        &todos_for_compact,
                        config.keep_last,
                        0,
                    );
                    enum CompactWait {
                        Done(Result<session::CompactionOutcome, session::CompactionError>),
                        Abort(TurnEnd),
                    }
                    let compact_result = tokio::select! {
                        res = compact_fut => CompactWait::Done(res),
                        _ = async {
                            match deadline {
                                Some(d) => tokio::time::sleep_until(d).await,
                                None => std::future::pending::<()>().await,
                            }
                        } => CompactWait::Abort(TurnEnd::TimeCap {
                            limit_secs: caps.max_turn_secs,
                        }),
                        decision = decisions.recv() => match decision {
                            Some((_, crate::agent::AgentDecision::Stop)) | None => {
                                CompactWait::Abort(TurnEnd::StoppedByUser)
                            }
                            Some(_) => CompactWait::Done(Err(session::CompactionError::SummaryFailed {
                                message: "interrupted during compaction".to_owned(),
                                partial_summary: None,
                            })),
                        },
                    };
                    let compact_result = match compact_result {
                        CompactWait::Done(res) => res,
                        CompactWait::Abort(reason) => {
                            end = Some(reason);
                            break 'turn;
                        }
                    };
                    match compact_result {
                        Ok(outcome) => {
                            conversation = outcome.conversation;
                            estimated = estimate_conversation_tokens(&conversation);
                            latest_usage = None;
                            let _ = emit(&events, AgentEvent::Compacted(outcome.cursor));
                        }
                        Err(error) => {
                            let _ = emit(&events, AgentEvent::CompactionFailed(error.clone()));
                            let partial_summary = match &error {
                                session::CompactionError::SummaryFailed {
                                    partial_summary, ..
                                } => partial_summary.clone(),
                                _ => None,
                            };
                            end = Some(TurnEnd::CompactionFailed {
                                message: error.to_string(),
                                partial_summary,
                            });
                            break 'turn;
                        }
                    }
                }
            }
            if estimated > budget {
                end = Some(TurnEnd::ContextOverflow {
                    estimated_tokens: estimated,
                    budget_tokens: budget,
                });
                break 'turn;
            }
        }
        if deadline.is_some_and(|deadline| deadline <= tokio::time::Instant::now()) {
            end = Some(TurnEnd::TimeCap {
                limit_secs: caps.max_turn_secs,
            });
            break 'turn;
        }
        if ui_gone {
            end = Some(TurnEnd::Failed("agent event receiver dropped".into()));
            break 'turn;
        }

        // --- one streaming round (§17.3) --------------------------------
        turn.state = AgentTurnState::Thinking;
        if !emit(&events, AgentEvent::State(turn.state.clone())) {
            end = Some(TurnEnd::Failed("agent event receiver dropped".into()));
            break 'turn;
        }
        let mut request = ChatRequest::new(model.id.clone(), conversation.clone())
            .with_tools(input.manifest.clone());
        if let Some(temp) = input.temperature {
            request = request.with_temperature(temp as f32);
        }
        if !model.reasoning_capability.is_unsupported() {
            if let Some(ref effort) = input.reasoning_effort {
                request = request.with_reasoning_effort(Some(effort.clone()));
            }
        }
        let round = stream_round_gated(&mut chat, request, &events, &mut decisions, deadline).await;
        ui_gone |= round.ui_gone;

        let receipt = match round.end {
            StreamEnd::Stopped => {
                if !round.text.is_empty() {
                    final_message = round.text.clone();
                }
                end = Some(TurnEnd::StoppedByUser);
                break 'turn;
            }
            StreamEnd::TimeUp => {
                if !round.text.is_empty() {
                    final_message = round.text.clone();
                }
                end = Some(TurnEnd::TimeCap {
                    limit_secs: caps.max_turn_secs,
                });
                break 'turn;
            }
            StreamEnd::Receipt(Err(error)) => {
                if !round.text.is_empty() {
                    final_message = round.text.clone();
                }
                is_auth_error = crate::is_auth_failure(&error);
                http_status = crate::extract_http_status(&error);
                error_code = Some(
                    match crate::classify_failure(&error) {
                        crate::GatewayFailure::Timeout => "timeout",
                        crate::GatewayFailure::Auth => "auth_failed",
                        crate::GatewayFailure::Network => "network_error",
                        crate::GatewayFailure::Unavailable => "gateway_unavailable",
                        crate::GatewayFailure::ModelUnavailable => "model_unavailable",
                        crate::GatewayFailure::ToolUnsupported => "model_capability_unsupported",
                        crate::GatewayFailure::Rejected => "gateway_error",
                        crate::GatewayFailure::InvalidResponse => match &error {
                            SkarnError::Auth(_) => "auth_failed",
                            SkarnError::Net(_) => "network_error",
                            SkarnError::Ai(_) => "gateway_error",
                            _ => "chat_failed",
                        },
                    }
                    .to_owned(),
                );
                end = Some(TurnEnd::Failed(error.to_string()));
                break 'turn;
            }
            StreamEnd::Receipt(Ok(receipt)) => receipt,
        };

        // --- bookkeeping from the receipt --------------------------------
        turn.iterations += 1;
        turn.tokens += u64::from(receipt.prompt_tokens) + u64::from(receipt.completion_tokens);
        latest_usage = Some(LatestRoundUsage {
            input_tokens: u64::from(receipt.prompt_tokens),
            cache_read_tokens: u64::from(receipt.cache_read_tokens),
            output_tokens: u64::from(receipt.completion_tokens),
            is_estimated: receipt.estimated,
        });
        let round_cost = if receipt.cost_usd > 0.0 {
            receipt.cost_usd
        } else {
            // The gateway did not report cost: fall back to the model's
            // price table — the same estimate the cost meter uses.
            compute_cost_usd(&model, receipt.prompt_tokens, receipt.completion_tokens)
        };
        turn.cost_usd += round_cost;
        if !round.text.trim().is_empty() {
            // Ensure a fresh per-round think-tag splitter flushes cleanly so a
            // malformed/unclosed `<think>` tag never swallows the final answer,
            // and never bleeds into the next round.
            let (_reasoning, visible) = crate::sse::split_think_content_safe(&round.text);
            if !visible.trim().is_empty() {
                final_message = visible;
            } else {
                final_message = round.text.clone();
            }
        }

        // --- a tool-free answer ends the turn ----------------------------
        if round.tool_calls.is_empty() {
            conversation.push(ChatMessage::assistant(round.text));
            end = Some(TurnEnd::Completed);
            break 'turn;
        }

        // The cost cap aborts the loop before this round's tools run; a
        // completed final answer (above) never trips it.
        if turn.cost_usd >= caps.max_cost_usd {
            end = Some(TurnEnd::CostCap {
                limit_usd: caps.max_cost_usd,
            });
            break 'turn;
        }

        let mut assistant = ChatMessage::assistant(round.text);
        assistant.tool_calls = Some(round.tool_calls.clone());
        conversation.push(assistant);

        // --- execute the calls in order (§17.3) --------------------------
        let mut pending = round.tool_calls.into_iter();
        while let Some(call) = pending.next() {
            if turn.tools_used >= caps.max_tool_iterations {
                for skipped in std::iter::once(call).chain(pending) {
                    let result = ToolResult::error(
                        skipped.id,
                        format!(
                            "tool call not executed: tool iteration cap ({}) reached",
                            caps.max_tool_iterations
                        ),
                    );
                    conversation.push(ChatMessage::tool_result(&result.id, &result.content));
                    let _ = emit(&events, AgentEvent::ToolResult(result));
                }
                end = Some(TurnEnd::IterationCap {
                    limit: caps.max_tool_iterations,
                });
                break 'turn;
            }

            turn.state = AgentTurnState::RunningTool(call.name.clone());
            if !emit(&events, AgentEvent::State(turn.state.clone()))
                || !emit(&events, AgentEvent::ToolCallStarted(call.clone()))
            {
                end = Some(TurnEnd::Failed("agent event receiver dropped".into()));
                break 'turn;
            }

            // Route through 5b's router: Ready, or a card to park on.
            let mut result: Option<ToolResult> = None;
            let outcome = gated(
                tools.run(call.clone()),
                &mut tools,
                &mut decisions,
                deadline,
            )
            .await;
            emit_traces(&mut tools, &events);
            match outcome {
                Gated::Stopped => {
                    end = Some(TurnEnd::StoppedByUser);
                    break 'turn;
                }
                Gated::TimeUp => {
                    end = Some(TurnEnd::TimeCap {
                        limit_secs: caps.max_turn_secs,
                    });
                    break 'turn;
                }
                Gated::Done(ToolOutcome::Ready(ready)) => result = Some(ready),
                Gated::Done(ToolOutcome::NeedsApproval(card)) => {
                    let approval_ctx = ApprovalContext {
                        deadline,
                        max_turn_secs: caps.max_turn_secs,
                        permission_mode,
                        live_permission_mode: live_permission_mode.as_ref(),
                        question_timeout_secs,
                        cancel_token: &cancel_token,
                        events: &events,
                    };
                    match handle_needs_approval(
                        &approval_ctx,
                        card,
                        &call,
                        &mut turn,
                        &mut tools,
                        &mut decisions,
                    )
                    .await
                    {
                        ApprovalOutcome::Resolved(resolved) => result = Some(resolved),
                        ApprovalOutcome::Approved => {}
                        ApprovalOutcome::TrustRevoked(rejected) => {
                            conversation.push(ChatMessage::tool_result(
                                call.id.clone(),
                                rejected.content.clone(),
                            ));
                            let _ = emit(&events, AgentEvent::ToolResult(rejected));
                            end = Some(TurnEnd::Failed("workspace trust revoked mid-turn".into()));
                            break 'turn;
                        }
                        ApprovalOutcome::Abort(abort_end) => {
                            end = Some(abort_end);
                            break 'turn;
                        }
                    }
                }
            }

            // Approved (or pre-approved): apply the call. For workflows, the
            // router only acknowledges confirmation; the shell owns execution.
            let result = match result {
                Some(result) => result,
                None => {
                    turn.state = AgentTurnState::RunningTool(call.name.clone());
                    let _ = emit(&events, AgentEvent::State(turn.state.clone()));
                    let approved_outcome = gated(
                        tools.run_approved(call.clone()),
                        &mut tools,
                        &mut decisions,
                        deadline,
                    )
                    .await;
                    emit_traces(&mut tools, &events);
                    match approved_outcome {
                        Gated::Stopped => {
                            end = Some(TurnEnd::StoppedByUser);
                            break 'turn;
                        }
                        Gated::TimeUp => {
                            end = Some(TurnEnd::TimeCap {
                                limit_secs: caps.max_turn_secs,
                            });
                            break 'turn;
                        }
                        Gated::Done(result) => result,
                    }
                }
            };

            turn.tools_used += 1;
            let is_invalid_arg_err = !result.ok
                && (result.content.starts_with("Invalid arguments for ")
                    || result.content.contains("Expected schema:"));
            if is_invalid_arg_err {
                if last_invalid_arg_tool.as_deref() == Some(call.name.as_str()) {
                    consecutive_invalid_arg_errors += 1;
                } else {
                    last_invalid_arg_tool = Some(call.name.clone());
                    consecutive_invalid_arg_errors = 1;
                }
            } else {
                last_invalid_arg_tool = None;
                consecutive_invalid_arg_errors = 0;
            }
            conversation.push(ChatMessage::tool_result(call.id, result.content.clone()));
            let _ = emit(&events, AgentEvent::ToolResult(result));
            emit_plan_changes(&tools, &mut plan_state, &events);
            if consecutive_invalid_arg_errors >= MAX_CONSECUTIVE_INVALID_ARG_ERRORS {
                end = Some(TurnEnd::Failed(format!(
                    "stopped after {consecutive_invalid_arg_errors} consecutive invalid-argument calls to `{}`",
                    call.name
                )));
                break 'turn;
            }
        }
        // The batch finished: loop with the grown conversation.
    }

    // --- the report --------------------------------------------------------
    // Never return an orphaned/in-flight `tool_call` without its matching
    // `tool_result` (strict provider wire invariant across early exits).
    sanitize_tool_call_pairs(&mut conversation);
    if let Some(manifest) = tools.commit_turn_checkpoint() {
        let _ = emit(&events, AgentEvent::TurnCheckpointRecorded(manifest));
    }
    turn.state = AgentTurnState::Done;
    let _ = emit(&events, AgentEvent::State(AgentTurnState::Done));
    let end = end.unwrap_or_else(|| {
        // Every exit sets an end; this is a belt-and-braces default that
        // fails visibly instead of reporting a phantom success.
        TurnEnd::Failed("the loop exited without an end state".into())
    });
    let summary = AgentSummary {
        iterations: turn.iterations,
        tools_used: turn.tools_used,
        approved: turn.approved,
        denied: turn.denied,
        tokens: turn.tokens,
        cost_usd: turn.cost_usd,
        completed: end.is_completed(),
    };
    if error_code.is_none() && !end.is_completed() && !matches!(end, TurnEnd::StoppedByUser) {
        error_code = Some("agent_turn_failed".to_owned());
    }
    let report = AgentTurnReport {
        summary,
        end: end.clone(),
        final_message,
        conversation,
        model_id: Some(model.id),
        error_code,
        is_auth_error,
        http_status,
        latest_usage,
    };
    let _ = emit(&events, AgentEvent::TurnDone(report.clone()));
    report
}

/// Spawn the loop as its own task (the runtime-side pattern of the rest
/// of the app, §1.4): the shell keeps the decision sender (fed from
/// `Effect::AgentDecision`) and the join handle.
pub fn spawn_agent_turn<C, R>(
    handle: &tokio::runtime::Handle,
    input: TurnInput,
    chat: C,
    tools: R,
    events: mpsc::UnboundedSender<AgentEvent>,
) -> (
    mpsc::UnboundedSender<TurnDecision>,
    tokio::task::JoinHandle<AgentTurnReport>,
)
where
    C: ChatStream + 'static,
    R: ToolRunner + 'static,
{
    let (decision_tx, decision_rx) = mpsc::unbounded_channel::<TurnDecision>();
    let join = handle.spawn(run_agent_turn(input, chat, tools, events, decision_rx));
    (decision_tx, join)
}
