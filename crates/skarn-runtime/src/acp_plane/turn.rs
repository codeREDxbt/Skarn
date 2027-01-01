//! ACP interactive turn execution loop (`session/prompt`, permissions, and streaming).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};
use skarn_protocol::{
    AgentPhase, AgentStateDto, ApprovalDto, ApprovalId, ApprovalNeededDto, DecisionDto,
    FrontendEvent, MessageId, PlaneKind, ProtocolErrorDto, RequestId, SessionId,
    SubagentTerminalStatus, TurnId,
};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use crate::cli_process::{
    looks_like_auth_error, parse_jsonrpc_frame, read_frame, write_json_line, BoundedLine,
    JsonRpcFrame, CANCEL_GRACE_WINDOW, MAX_STDIO_LINE_BYTES,
};
use crate::plane::emit_launch_state;
use crate::sessions::SessionEngine;

use super::protocol::{
    acp_error_dto, build_acp_permission_response, handle_session_update,
    parse_acp_permission_request, AcpPermissionOption, TurnStreamState,
};
use super::session::{
    effective_acp_mode, ensure_acp_conn, select_acp_mode_id, wait_acp_response, AcpConnResult,
    AcpSessionConn,
};
use super::swarm::AcpSwarmTracker;
use super::{AcpPlaneSpec, AcpShared, PendingAcpApproval};

pub(super) struct AcpTurnCtx {
    pub(super) spec: AcpPlaneSpec,
    pub(super) executable: PathBuf,
    pub(super) base_args: Vec<String>,
    pub(super) cwd: PathBuf,
    pub(super) prompt: String,
    pub(super) model_id: Option<String>,
    pub(super) mode: skarn_protocol::AgentModeDto,
    pub(super) live_mode: Arc<std::sync::atomic::AtomicU8>,
    pub(super) existing_conn: Option<AcpSessionConn>,
    pub(super) shared: Arc<AcpShared>,
    pub(super) engine: Arc<SessionEngine>,
    pub(super) log: Arc<crate::state::EventLog>,
    pub(super) request_id: RequestId,
    pub(super) session_id: SessionId,
    pub(super) turn_id: TurnId,
    pub(super) cancel_rx: watch::Receiver<bool>,
}

pub(super) struct AcpTurnOutcome {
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
) -> AcpTurnOutcome {
    let assistant_message = if streamed.trim().is_empty() {
        None
    } else {
        Some((message_id, streamed, None))
    };
    AcpTurnOutcome {
        assistant_message,
        num_tools,
        approved,
        denied,
        completed: false,
        end_message: err.message.clone(),
        error: Some(err),
    }
}

pub(super) async fn run_acp_turn(mut ctx: AcpTurnCtx) -> (AcpTurnOutcome, Option<AcpSessionConn>) {
    let initial_message_id =
        MessageId::new(format!("msg-{}", Uuid::new_v4())).expect("uuid msg id");
    let mut approved: u32 = 0;
    let mut denied: u32 = 0;
    let mut buf = Vec::new();
    let launch_started_at_ms = skarn_ai::now_millis();
    let existing_conn = ctx.existing_conn.take();
    let mut cancel_rx = ctx.cancel_rx.clone();

    let (mut conn, was_cold) = match ensure_acp_conn(
        &ctx,
        existing_conn,
        &mut buf,
        &mut cancel_rx,
        launch_started_at_ms,
    )
    .await
    {
        AcpConnResult::Ready { conn, was_cold } => (*conn, was_cold),
        AcpConnResult::Cancelled => {
            emit_launch_state(
                &ctx.log,
                &ctx.session_id,
                &ctx.request_id,
                &ctx.spec.id,
                None,
                launch_started_at_ms,
            );
            return (
                AcpTurnOutcome {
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
        AcpConnResult::Failed(err) => {
            emit_launch_state(
                &ctx.log,
                &ctx.session_id,
                &ctx.request_id,
                &ctx.spec.id,
                None,
                launch_started_at_ms,
            );
            return (
                error_outcome(initial_message_id, String::new(), 0, 0, 0, err),
                None,
            );
        }
    };
    ctx.cancel_rx = cancel_rx;

    // Warm follow-up turns skip straight to `Thinking` without emitting any launch stage.
    // Cold starts remain in `OpeningSession` until the first chunk/thought/tool/permission/error/done.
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

    // Best-effort model selection when the ACP server advertises model support.
    if let Some(ref target_model) = ctx.model_id {
        if conn.supports_model_selection
            && conn.active_model_id.as_deref() != Some(target_model.as_str())
        {
            let set_model_id = conn.next_id();
            let set_model_req = json!({
                "jsonrpc": "2.0",
                "id": set_model_id,
                "method": "session/set_model",
                "params": {
                    "sessionId": conn.acp_session_id,
                    "modelId": target_model,
                }
            });
            if write_json_line(&mut conn.stdin, &set_model_req)
                .await
                .is_ok()
                && wait_acp_response(
                    &mut conn,
                    &ctx.spec,
                    &ctx.shared,
                    set_model_id,
                    &mut buf,
                    Some(&mut ctx.cancel_rx),
                )
                .await
                .is_ok()
            {
                conn.active_model_id = Some(target_model.clone());
            }
        }
    }

    // Best-effort mode selection when the ACP server advertises mode support.
    let current_mode = effective_acp_mode(&ctx.live_mode, ctx.mode);
    if let Some(target_mode_id) =
        select_acp_mode_id(ctx.spec.kind, current_mode, &conn.available_mode_ids)
    {
        if conn.active_mode_id.as_deref() != Some(target_mode_id.as_str()) {
            let set_mode_id = conn.next_id();
            let set_mode_req = json!({
                "jsonrpc": "2.0",
                "id": set_mode_id,
                "method": "session/set_mode",
                "params": {
                    "sessionId": conn.acp_session_id,
                    "modeId": target_mode_id,
                }
            });
            if write_json_line(&mut conn.stdin, &set_mode_req)
                .await
                .is_ok()
                && wait_acp_response(
                    &mut conn,
                    &ctx.spec,
                    &ctx.shared,
                    set_mode_id,
                    &mut buf,
                    Some(&mut ctx.cancel_rx),
                )
                .await
                .is_ok()
            {
                conn.active_mode_id = Some(target_mode_id);
            }
        }
    }

    // Send strictly the raw user prompt text block (zero system-prompt override,
    // zero synthetic tool definitions, zero replayed cross-model transcripts).
    let prompt_rpc_id = conn.next_id();
    let prompt_req = json!({
        "jsonrpc": "2.0",
        "id": prompt_rpc_id,
        "method": "session/prompt",
        "params": {
            "sessionId": conn.acp_session_id,
            "prompt": [{ "type": "text", "text": ctx.prompt }],
        }
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &prompt_req).await {
        conn.close_gracefully().await;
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
                initial_message_id,
                String::new(),
                0,
                0,
                0,
                ProtocolErrorDto::new(
                    "acp_prompt_failed",
                    format!("Failed sending ACP session/prompt: {err}"),
                    false,
                ),
            ),
            None,
        );
    }

    let (perm_reply_tx, mut perm_reply_rx) =
        mpsc::unbounded_channel::<(Value, ApprovalId, Vec<AcpPermissionOption>, DecisionDto)>();
    let mut pending_permissions: BTreeMap<ApprovalId, (Value, Vec<AcpPermissionOption>)> =
        BTreeMap::new();
    let mut approval_workers: BTreeMap<ApprovalId, String> = BTreeMap::new();
    let swarm_app_data = ctx
        .shared
        .app_data_dir
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_deref()
        .map(|root| {
            if ctx.spec.kind == PlaneKind::AntigravityAcp {
                crate::plane_discovery::antigravity_profile_paths(root).app_data_dir
            } else {
                root.to_path_buf()
            }
        });
    let mut stream = TurnStreamState {
        message_id: initial_message_id,
        seq: 0,
        streamed_text: String::new(),
        last_non_empty_segment: None,
        started_tools: BTreeSet::new(),
        num_tools: 0,
        swarm_tracker: AcpSwarmTracker::new(
            ctx.session_id.clone(),
            swarm_app_data,
            conn.acp_session_id.clone(),
        ),
    };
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
                    for (approval_id, (rpc_id, options)) in std::mem::take(&mut pending_permissions) {
                        ctx.shared
                            .approvals
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .remove(&approval_id);
                        ctx.engine.clear_external_approval(&ctx.session_id, &approval_id);
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": rpc_id,
                            "result": build_acp_permission_response(&options, DecisionDto::Stop),
                        });
                        let _ = crate::cli_process::write_cancel_frame(&mut conn.stdin, &resp, deadline).await;
                    }
                    let cancel_notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/cancel",
                        "params": {
                            "sessionId": conn.acp_session_id,
                        }
                    });
                    if crate::cli_process::write_cancel_frame(&mut conn.stdin, &cancel_notif, deadline).await.is_err() {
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
            Some((rpc_id, approval_id, options, decision)) = perm_reply_rx.recv() => {
                pending_permissions.remove(&approval_id);
                if let Some(worker_id) = approval_workers.remove(&approval_id) {
                    stream.swarm_tracker.on_permission_resolved(&ctx.log, &worker_id);
                }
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
                    "result": build_acp_permission_response(&options, decision),
                });
                if write_json_line(&mut conn.stdin, &resp).await.is_err() {
                    keep_conn = false;
                    turn_error = Some(ProtocolErrorDto::new(
                        "acp_io_error",
                        "Failed writing ACP permission response.",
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
                                turn_error = Some(acp_error_dto(&ctx.spec, -32000, &stderr));
                            } else {
                                let msg = if stderr.is_empty() {
                                    format!("{} exited unexpectedly.", ctx.spec.display_name)
                                } else {
                                    format!("{} exited unexpectedly: {stderr}", ctx.spec.display_name)
                                };
                                turn_error = Some(ProtocolErrorDto::new("acp_eof", msg, false));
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
                                if id.as_u64() == Some(prompt_rpc_id) {
                                    if let Some(err) = error {
                                        turn_error = Some(acp_error_dto(&ctx.spec, err.code, &err.message));
                                    } else if let Some(stop_reason) = result
                                        .as_ref()
                                        .and_then(|v| v.get("stopReason"))
                                        .and_then(Value::as_str)
                                    {
                                        if stop_reason == "cancelled" {
                                            cancelled = true;
                                        }
                                    }
                                    break;
                                }
                            }
                            JsonRpcFrame::Request { id, method, params } => {
                                if method == "session/request_permission" {
                                    let (tool_name, path_or_command, diff_or_input, options, subagent_id) =
                                        parse_acp_permission_request(&params);
                                    if cancelled {
                                        let resp = json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": build_acp_permission_response(&options, DecisionDto::Stop),
                                        });
                                        let _ = write_json_line(&mut conn.stdin, &resp).await;
                                        continue;
                                    }
                                    if effective_acp_mode(&ctx.live_mode, ctx.mode)
                                        == skarn_protocol::AgentModeDto::Autopilot
                                    {
                                        let resp = json!({
                                            "jsonrpc": "2.0",
                                            "id": id,
                                            "result": build_acp_permission_response(
                                                &options,
                                                DecisionDto::ApproveAllThisTurn,
                                            ),
                                        });
                                        let _ = write_json_line(&mut conn.stdin, &resp).await;
                                        continue;
                                    }
                                    let approval_id = ApprovalId::new(Uuid::new_v4().to_string())
                                        .expect("uuid approval id");
                                    let (tx, rx) = oneshot::channel();
                                    ctx.shared.approvals.lock().unwrap_or_else(|p| p.into_inner()).insert(
                                        approval_id.clone(),
                                        PendingAcpApproval {
                                            request_id: ctx.request_id.clone(),
                                            session_id: ctx.session_id.clone(),
                                            tx,
                                        },
                                    );
                                    pending_permissions.insert(approval_id.clone(), (id.clone(), options.clone()));
                                    if let Some(worker_id) = subagent_id.as_deref() {
                                        approval_workers.insert(approval_id.clone(), worker_id.to_owned());
                                        stream.swarm_tracker.on_permission_requested(&ctx.log, worker_id, &tool_name);
                                    }
                                    ctx.engine.park_external_approval(
                                        &ctx.session_id,
                                        ApprovalDto {
                                            approval_id: approval_id.clone(),
                                            request_id: ctx.request_id.clone(),
                                            turn_id: ctx.turn_id.clone(),
                                            session_id: ctx.session_id.clone(),
                                            summary: path_or_command.clone(),
                                            can_approve_all_this_turn: options
                                                .iter()
                                                .any(|o| o.kind == "allow_always"),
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
                                            subagent_id,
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
                                            let _ = reply_tx.send((id, approval_id, options, decision));
                                        }
                                    });
                                } else {
                                    let resp = json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "error": {
                                            "code": -32601,
                                            "message": "Method not supported by Skarn ACP client"
                                        }
                                    });
                                    let _ = write_json_line(&mut conn.stdin, &resp).await;
                                }
                            }
                            JsonRpcFrame::Notification { method, params } => {
                                if method == "session/update" {
                                    handle_session_update(&ctx, &params, &mut stream);
                                }
                            }
                            JsonRpcFrame::Unknown => {}
                        }
                    }
                    Err(err) => {
                        keep_conn = false;
                        turn_error = Some(ProtocolErrorDto::new(
                            "acp_io_error",
                            format!("Error reading from {}: {err}", ctx.spec.display_name),
                            false,
                        ));
                        break;
                    }
                }
            }
        }
    }

    for (approval_id, _) in pending_permissions {
        ctx.engine
            .clear_external_approval(&ctx.session_id, &approval_id);
    }

    let (settle_status, settle_summary) = if cancelled {
        (SubagentTerminalStatus::Cancelled, "Stopped by user")
    } else if turn_error.is_some() {
        (SubagentTerminalStatus::Failed, "Turn failed")
    } else {
        (SubagentTerminalStatus::Completed, "Completed with turn")
    };
    stream
        .swarm_tracker
        .settle_all(&ctx.log, settle_status, settle_summary);

    let reusable = if keep_conn && turn_error.is_none() {
        Some(conn)
    } else {
        conn.close_gracefully().await;
        None
    };

    let assistant_message = if stream.streamed_text.trim().is_empty() {
        stream
            .last_non_empty_segment
            .map(|(mid, text)| (mid, text, None))
    } else {
        Some((stream.message_id, stream.streamed_text, None))
    };

    let outcome = if cancelled {
        AcpTurnOutcome {
            assistant_message,
            num_tools: stream.num_tools,
            approved,
            denied,
            completed: false,
            end_message: "Stopped by user".to_owned(),
            error: None,
        }
    } else if let Some(err) = turn_error {
        AcpTurnOutcome {
            assistant_message,
            num_tools: stream.num_tools,
            approved,
            denied,
            completed: false,
            end_message: err.message.clone(),
            error: Some(err),
        }
    } else {
        AcpTurnOutcome {
            assistant_message,
            num_tools: stream.num_tools,
            approved,
            denied,
            completed: true,
            end_message: "Done".to_owned(),
            error: None,
        }
    };

    (outcome, reusable)
}
