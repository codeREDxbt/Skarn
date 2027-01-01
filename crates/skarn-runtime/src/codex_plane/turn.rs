use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};
use skarn_protocol::{
    AgentPhase, AgentStateDto, ApprovalDto, ApprovalId, ApprovalNeededDto, ChatDeltaDto,
    DecisionDto, FrontendEvent, MessageId, ProtocolErrorDto, ToolCallStartedDto, ToolResultDto,
};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::cli_process::{
    looks_like_auth_error, parse_jsonrpc_frame, read_frame, sanitize_diagnostic_text,
    write_json_line, BoundedLine, JsonRpcFrame, CANCEL_GRACE_WINDOW, MAX_STDIO_LINE_BYTES,
};
use crate::plane::emit_launch_state;

use super::conn::{ensure_codex_conn, CodexConnResult};
use super::protocol::{
    build_codex_turn_start_params, codex_approval_decision_payload, codex_error_dto,
    codex_permission_params, effective_codex_mode, parse_codex_approval_request,
    parse_codex_notification, separator_between_codex_messages, CodexEvent,
};
use super::usage::record_codex_usage;
use super::{CodexSessionConn, CodexTurnCtx, PendingCodexApproval};

pub(super) struct CodexTurnOutcome {
    pub(super) assistant_message: Option<(MessageId, String, Option<String>)>,
    pub(super) num_tools: u32,
    pub(super) approved: u32,
    pub(super) denied: u32,
    pub(super) completed: bool,
    pub(super) end_message: String,
    pub(super) error: Option<ProtocolErrorDto>,
}

fn error_outcome(
    message_id: MessageId,
    streamed: String,
    num_tools: u32,
    approved: u32,
    denied: u32,
    err: ProtocolErrorDto,
) -> CodexTurnOutcome {
    let assistant_message = if streamed.trim().is_empty() {
        None
    } else {
        Some((message_id, streamed, None))
    };
    CodexTurnOutcome {
        assistant_message,
        num_tools,
        approved,
        denied,
        completed: false,
        end_message: err.message.clone(),
        error: Some(err),
    }
}

pub(super) async fn run_codex_turn(
    mut ctx: CodexTurnCtx,
) -> (CodexTurnOutcome, Option<CodexSessionConn>) {
    let message_id = MessageId::new(format!("msg-{}", Uuid::new_v4())).expect("uuid msg id");
    let mut seq: u64 = 0;
    let mut streamed_text = String::new();
    let mut last_message_item_id: Option<String> = None;
    let mut saw_tool_since_last_text = false;
    let mut delta_items: BTreeSet<String> = BTreeSet::new();
    let mut started_tools: BTreeSet<String> = BTreeSet::new();
    let mut num_tools: u32 = 0;
    let mut approved: u32 = 0;
    let mut denied: u32 = 0;
    let mut buf = Vec::new();
    let launch_started_at_ms = skarn_ai::now_millis();
    let existing_conn = ctx.existing_conn.take();
    let mut cancel_rx = ctx.cancel_rx.clone();

    let (mut conn, was_cold) = match ensure_codex_conn(
        &ctx,
        existing_conn,
        &mut buf,
        &mut cancel_rx,
        launch_started_at_ms,
    )
    .await
    {
        CodexConnResult::Ready { conn, was_cold } => (*conn, was_cold),
        CodexConnResult::Cancelled => {
            emit_launch_state(
                &ctx.log,
                &ctx.session_id,
                &ctx.request_id,
                &ctx.spec.id,
                None,
                launch_started_at_ms,
            );
            return (
                CodexTurnOutcome {
                    assistant_message: None,
                    num_tools: 0,
                    approved: 0,
                    denied: 0,
                    completed: false,
                    end_message: "Stopped by user".to_owned(),
                    error: None,
                },
                None,
            );
        }
        CodexConnResult::Failed(err) => {
            emit_launch_state(
                &ctx.log,
                &ctx.session_id,
                &ctx.request_id,
                &ctx.spec.id,
                None,
                launch_started_at_ms,
            );
            return (error_outcome(message_id, streamed_text, 0, 0, 0, err), None);
        }
    };
    ctx.cancel_rx = cancel_rx;

    // Warm follow-up turns skip straight to `Thinking` without emitting any launch stage.
    // Cold starts remain in `OpeningSession` until the first delta/thinking/tool/approval/error/done.
    if !was_cold {
        ctx.log.record_session(
            FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: ctx.request_id.clone(),
                session_id: ctx.session_id.clone(),
                turn_id: ctx.turn_id.clone(),
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
            Some(ctx.request_id.clone()),
            ctx.session_id.clone(),
        );
    }

    let turn_rpc_id = conn.next_id();
    let (turn_approval_policy, _) =
        codex_permission_params(effective_codex_mode(&ctx.live_mode, ctx.mode));
    let turn_params = build_codex_turn_start_params(
        &conn.thread_id,
        &ctx.prompt,
        turn_approval_policy,
        ctx.model_id.as_deref(),
        ctx.reasoning_effort.as_deref(),
    );
    let turn_req = json!({
        "jsonrpc": "2.0",
        "id": turn_rpc_id,
        "method": "turn/start",
        "params": turn_params
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &turn_req).await {
        conn.close().await;
        if was_cold {
            emit_launch_state(
                &ctx.log,
                &ctx.session_id,
                &ctx.request_id,
                &ctx.spec.id,
                None,
                launch_started_at_ms,
            );
        }
        return (
            error_outcome(
                message_id,
                streamed_text,
                0,
                0,
                0,
                ProtocolErrorDto::new(
                    "codex_turn_failed",
                    format!("Failed sending Codex turn/start: {err}"),
                    false,
                ),
            ),
            None,
        );
    }

    let (perm_reply_tx, mut perm_reply_rx) =
        mpsc::unbounded_channel::<(Value, ApprovalId, DecisionDto)>();
    let mut pending_rpc_approvals: BTreeMap<ApprovalId, Value> = BTreeMap::new();
    let mut server_turn_id: Option<String> = None;
    let mut cancelled = false;
    let mut consumed = 0;
    let mut cancel_deadline: Option<tokio::time::Instant> = None;
    let mut keep_conn = true;
    let mut turn_error: Option<ProtocolErrorDto> = None;

    loop {
        let cancel_sleep = async {
            if let Some(deadline) = cancel_deadline {
                tokio::time::sleep_until(deadline).await;
            } else {
                std::future::pending::<()>().await;
            }
        };

        tokio::select! {
            changed = ctx.cancel_rx.changed(), if !cancelled => {
                if changed.is_ok() && *ctx.cancel_rx.borrow() {
                    cancelled = true;
                    let deadline = tokio::time::Instant::now() + CANCEL_GRACE_WINDOW;
                    cancel_deadline = Some(deadline);
                    // Cancel all parked server-initiated approval requests immediately.
                    for (approval_id, rpc_id) in std::mem::take(&mut pending_rpc_approvals) {
                        ctx.shared
                            .approvals
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .remove(&approval_id);
                        ctx.engine.clear_external_approval(&ctx.session_id, &approval_id);
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": codex_approval_decision_payload(DecisionDto::Stop),
                        });
                        let _ = crate::cli_process::write_cancel_frame(&mut conn.stdin, &resp, deadline).await;
                    }
                    let interrupt_id = conn.next_id();
                    let interrupt = json!({
                        "jsonrpc": "2.0",
                        "id": interrupt_id,
                        "method": "turn/interrupt",
                        "params": {
                            "threadId": conn.thread_id,
                            "turnId": server_turn_id.as_deref().unwrap_or(""),
                        }
                    });
                    if crate::cli_process::write_cancel_frame(&mut conn.stdin, &interrupt, deadline).await.is_err() {
                        keep_conn = false;
                        break;
                    }
                }
            }
            _ = cancel_sleep, if cancelled => {
                // Subprocess did not settle within grace window: escalate to tree kill.
                keep_conn = false;
                break;
            }
            Some((rpc_id, approval_id, decision)) = perm_reply_rx.recv() => {
                pending_rpc_approvals.remove(&approval_id);
                match decision {
                    DecisionDto::Approve | DecisionDto::ApproveAllThisTurn | DecisionDto::Answer => {
                        approved = approved.saturating_add(1);
                    }
                    DecisionDto::Deny | DecisionDto::Revise => {
                        denied = denied.saturating_add(1);
                    }
                    DecisionDto::Stop => {}
                }
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "result": codex_approval_decision_payload(decision),
                });
                if write_json_line(&mut conn.stdin, &resp).await.is_err() {
                    keep_conn = false;
                    turn_error = Some(ProtocolErrorDto::new(
                        "codex_io_error",
                        "Failed writing approval decision to Codex app-server.",
                        false,
                    ));
                    break;
                }
                ctx.log.record_session(
                    FrontendEvent::AgentStateChanged(AgentStateDto {
                        request_id: ctx.request_id.clone(),
                        session_id: ctx.session_id.clone(),
                        turn_id: ctx.turn_id.clone(),
                        state: AgentPhase::Thinking,
                        tool_name: None,
                    }),
                    Some(ctx.request_id.clone()),
                    ctx.session_id.clone(),
                );
            }
            line_res = read_frame(&mut conn.stdout, &mut buf, &mut consumed, MAX_STDIO_LINE_BYTES) => {
                match line_res {
                    Ok(BoundedLine::Eof) => {
                        keep_conn = false;
                        if !cancelled {
                            let stderr = conn.stderr_ring.snapshot_sanitized();
                            if looks_like_auth_error(&stderr) {
                                turn_error = Some(codex_error_dto(&ctx.spec, -32000, &stderr));
                            } else {
                                let msg = if stderr.is_empty() {
                                    "Codex app-server exited unexpectedly.".to_owned()
                                } else {
                                    format!("Codex app-server exited unexpectedly: {stderr}")
                                };
                                turn_error = Some(ProtocolErrorDto::new("codex_eof", msg, false));
                            }
                        }
                        break;
                    }
                    Ok(BoundedLine::TooLong(_)) => continue,
                    Ok(BoundedLine::Line(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(frame) = parse_jsonrpc_frame(trimmed) else {
                            continue;
                        };
                        match frame {
                            JsonRpcFrame::Response { id, result, error } => {
                                if let Some(num_id) = id.as_u64() {
                                    if conn.pending_rate_limits_ids.remove(&num_id) {
                                        if error.is_none() {
                                            if let Some(res) = result {
                                                record_codex_usage(
                                                    &ctx.shared,
                                                    &ctx.spec.id,
                                                    &ctx.log,
                                                    &res,
                                                );
                                            }
                                        }
                                        continue;
                                    }
                                    if num_id == turn_rpc_id {
                                        if let Some(err) = error {
                                            turn_error = Some(codex_error_dto(&ctx.spec, err.code, &err.message));
                                            break;
                                        }
                                        if let Some(res) = result {
                                            server_turn_id = res
                                                .get("turn")
                                                .and_then(|t| t.get("id"))
                                                .and_then(Value::as_str)
                                                .or_else(|| res.get("turnId").and_then(Value::as_str))
                                                .map(str::to_owned);
                                        }
                                    }
                                }
                            }
                            JsonRpcFrame::Request { id, method, params } => {
                                if let Some((tool_name, path_or_command, diff_or_input)) =
                                    parse_codex_approval_request(&method, &params)
                                {
                                    if cancelled {
                                        let resp = json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": codex_approval_decision_payload(DecisionDto::Stop),
                                        });
                                        let _ = write_json_line(&mut conn.stdin, &resp).await;
                                        continue;
                                    }
                                    if effective_codex_mode(&ctx.live_mode, ctx.mode)
                                        == skarn_protocol::AgentModeDto::Autopilot
                                    {
                                        let resp = json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": codex_approval_decision_payload(DecisionDto::Approve),
                                        });
                                        let _ = write_json_line(&mut conn.stdin, &resp).await;
                                        continue;
                                    }
                                    let approval_id = ApprovalId::new(Uuid::new_v4().to_string())
                                        .expect("uuid approval id");
                                    let (tx, rx) = oneshot::channel();
                                    ctx.shared.approvals.lock().unwrap_or_else(|p| p.into_inner()).insert(
                                        approval_id.clone(),
                                        PendingCodexApproval {
                                            request_id: ctx.request_id.clone(),
                                            session_id: ctx.session_id.clone(),
                                            tx,
                                        },
                                    );
                                    pending_rpc_approvals.insert(approval_id.clone(), id.clone());
                                    ctx.engine.park_external_approval(
                                        &ctx.session_id,
                                        ApprovalDto {
                                            approval_id: approval_id.clone(),
                                            request_id: ctx.request_id.clone(),
                                            turn_id: ctx.turn_id.clone(),
                                            session_id: ctx.session_id.clone(),
                                            summary: path_or_command.clone(),
                                            can_approve_all_this_turn: true,
                                            plan: None,
                                            decision_prompt: None,
                                        },
                                        tool_name.clone(),
                                    );
                                    ctx.log.record_session(
                                        FrontendEvent::AgentStateChanged(AgentStateDto {
                                            request_id: ctx.request_id.clone(),
                                            session_id: ctx.session_id.clone(),
                                            turn_id: ctx.turn_id.clone(),
                                            state: AgentPhase::AwaitingApproval,
                                            tool_name: Some(tool_name.clone()),
                                        }),
                                        Some(ctx.request_id.clone()),
                                        ctx.session_id.clone(),
                                    );
                                    ctx.log.record_session(
                                        FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                                            request_id: ctx.request_id.clone(),
                                            session_id: ctx.session_id.clone(),
                                            turn_id: ctx.turn_id.clone(),
                                            approval_id: approval_id.clone(),
                                            tool_name,
                                            path_or_command,
                                            diff_or_input,
                                            workflow: None,
                                            plan: None,
                                            prompt: None,
                                            subagent_id: None,
                                            risk: None,
                                            action_class: None,
                                            question_timeout: None,
                                            risk_reasons: Vec::new(),
                                        }),
                                        Some(ctx.request_id.clone()),
                                        ctx.session_id.clone(),
                                    );
                                    let reply_tx = perm_reply_tx.clone();
                                    tokio::spawn(async move {
                                        if let Ok(decision) = rx.await {
                                            let _ = reply_tx.send((id, approval_id, decision));
                                        }
                                    });
                                } else {
                                    let resp = json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "error": {
                                            "code": -32601,
                                            "message": "Method not supported by Skarn client"
                                        }
                                    });
                                    let _ = write_json_line(&mut conn.stdin, &resp).await;
                                }
                            }
                            JsonRpcFrame::Notification { method, params } => {
                                match parse_codex_notification(&method, &params) {
                                    CodexEvent::AgentDelta { item_id, text } => {
                                        if !text.is_empty() {
                                            let is_new_item = saw_tool_since_last_text
                                                || (item_id.is_some()
                                                    && last_message_item_id.is_some()
                                                    && item_id != last_message_item_id);
                                            let sep = separator_between_codex_messages(
                                                &streamed_text,
                                                &text,
                                                is_new_item,
                                            );
                                            if let Some(id) = item_id {
                                                delta_items.insert(id.clone());
                                                last_message_item_id = Some(id);
                                            }
                                            saw_tool_since_last_text = false;
                                            let chunk = if sep.is_empty() {
                                                text
                                            } else {
                                                format!("{sep}{text}")
                                            };
                                            streamed_text.push_str(&chunk);
                                            seq += 1;
                                            ctx.log.record_session(
                                                FrontendEvent::ChatDelta(ChatDeltaDto {
                                                    request_id: ctx.request_id.clone(),
                                                    session_id: ctx.session_id.clone(),
                                                    turn_id: ctx.turn_id.clone(),
                                                    message_id: message_id.clone(),
                                                    sequence: seq,
                                                    text: chunk,
                                                }),
                                                Some(ctx.request_id.clone()),
                                                ctx.session_id.clone(),
                                            );
                                        }
                                    }
                                    CodexEvent::AgentMessageCompleted { item_id, text } => {
                                        let already_streamed = item_id
                                            .as_deref()
                                            .is_some_and(|id| delta_items.contains(id));
                                        if !already_streamed && !text.is_empty() {
                                            let is_new_item = saw_tool_since_last_text
                                                || (item_id.is_some()
                                                    && last_message_item_id.is_some()
                                                    && item_id != last_message_item_id);
                                            let sep = separator_between_codex_messages(
                                                &streamed_text,
                                                &text,
                                                is_new_item,
                                            );
                                            if let Some(id) = item_id {
                                                last_message_item_id = Some(id);
                                            }
                                            saw_tool_since_last_text = false;
                                            let chunk = if sep.is_empty() {
                                                text
                                            } else {
                                                format!("{sep}{text}")
                                            };
                                            streamed_text.push_str(&chunk);
                                            seq += 1;
                                            ctx.log.record_session(
                                                FrontendEvent::ChatDelta(ChatDeltaDto {
                                                    request_id: ctx.request_id.clone(),
                                                    session_id: ctx.session_id.clone(),
                                                    turn_id: ctx.turn_id.clone(),
                                                    message_id: message_id.clone(),
                                                    sequence: seq,
                                                    text: chunk,
                                                }),
                                                Some(ctx.request_id.clone()),
                                                ctx.session_id.clone(),
                                            );
                                        }
                                    }
                                    CodexEvent::Thinking => {
                                        ctx.log.record_session(
                                            FrontendEvent::AgentStateChanged(AgentStateDto {
                                                request_id: ctx.request_id.clone(),
                                                session_id: ctx.session_id.clone(),
                                                turn_id: ctx.turn_id.clone(),
                                                state: AgentPhase::Thinking,
                                                tool_name: None,
                                            }),
                                            Some(ctx.request_id.clone()),
                                            ctx.session_id.clone(),
                                        );
                                    }
                                    CodexEvent::ToolStarted { call_id, tool_name, args_json } => {
                                        saw_tool_since_last_text = true;
                                        if started_tools.insert(call_id.clone()) {
                                            num_tools = num_tools.saturating_add(1);
                                            ctx.log.record_session(
                                                FrontendEvent::AgentStateChanged(AgentStateDto {
                                                    request_id: ctx.request_id.clone(),
                                                    session_id: ctx.session_id.clone(),
                                                    turn_id: ctx.turn_id.clone(),
                                                    state: AgentPhase::RunningTool,
                                                    tool_name: Some(tool_name.clone()),
                                                }),
                                                Some(ctx.request_id.clone()),
                                                ctx.session_id.clone(),
                                            );
                                            ctx.log.record_session(
                                                FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                                                    request_id: ctx.request_id.clone(),
                                                    session_id: ctx.session_id.clone(),
                                                    turn_id: ctx.turn_id.clone(),
                                                    call_id,
                                                    tool_name,
                                                    args_json,
                                                }),
                                                Some(ctx.request_id.clone()),
                                                ctx.session_id.clone(),
                                            );
                                        }
                                    }
                                    CodexEvent::ToolCompleted { call_id, summary, is_err } => {
                                        saw_tool_since_last_text = true;
                                        ctx.log.record_session(
                                            FrontendEvent::ToolResult(ToolResultDto {
                                                request_id: ctx.request_id.clone(),
                                                session_id: ctx.session_id.clone(),
                                                turn_id: ctx.turn_id.clone(),
                                                call_id,
                                                result_summary: sanitize_diagnostic_text(&summary),
                                                is_err,
                                                policy_blocked: false,
                                            }),
                                            Some(ctx.request_id.clone()),
                                            ctx.session_id.clone(),
                                        );
                                    }
                                    CodexEvent::TurnCompleted { status, error_message } => {
                                        match status.as_str() {
                                            "interrupted" => {
                                                cancelled = true;
                                            }
                                            "failed" => {
                                                let msg = error_message
                                                    .as_deref()
                                                    .unwrap_or("Codex turn failed.");
                                                turn_error = Some(codex_error_dto(&ctx.spec, -32000, msg));
                                            }
                                            _ => {}
                                        }
                                        break;
                                    }
                                    CodexEvent::Error { message } => {
                                        turn_error = Some(codex_error_dto(&ctx.spec, -32000, &message));
                                    }
                                    CodexEvent::RateLimitsUpdated(params) => {
                                        record_codex_usage(
                                            &ctx.shared,
                                            &ctx.spec.id,
                                            &ctx.log,
                                            &params,
                                        );
                                    }
                                    CodexEvent::Ignore => {}
                                }
                            }
                            JsonRpcFrame::Unknown => {}
                        }
                    }
                    Err(err) => {
                        keep_conn = false;
                        turn_error = Some(ProtocolErrorDto::new(
                            "codex_io_error",
                            format!("Error reading from Codex app-server: {err}"),
                            false,
                        ));
                        break;
                    }
                }
            }
        }
    }

    for (approval_id, _) in pending_rpc_approvals {
        ctx.engine
            .clear_external_approval(&ctx.session_id, &approval_id);
    }

    let reusable = if keep_conn && turn_error.is_none() {
        Some(conn)
    } else {
        conn.close().await;
        None
    };

    let assistant_message = if streamed_text.trim().is_empty() {
        None
    } else {
        Some((message_id, streamed_text, None))
    };

    let outcome = if cancelled {
        CodexTurnOutcome {
            assistant_message,
            num_tools,
            approved,
            denied,
            completed: false,
            end_message: "Stopped by user".to_owned(),
            error: None,
        }
    } else if let Some(err) = turn_error {
        CodexTurnOutcome {
            assistant_message,
            num_tools,
            approved,
            denied,
            completed: false,
            end_message: err.message.clone(),
            error: Some(err),
        }
    } else {
        CodexTurnOutcome {
            assistant_message,
            num_tools,
            approved,
            denied,
            completed: true,
            end_message: "Done".to_owned(),
            error: None,
        }
    };

    (outcome, reusable)
}
