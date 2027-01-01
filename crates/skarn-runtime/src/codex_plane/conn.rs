use std::collections::BTreeSet;

use serde_json::{json, Value};
use skarn_protocol::{PlaneLaunchStage, ProtocolErrorDto};
use tokio::io::BufReader;
use tokio::sync::watch;

use crate::cli_process::{
    canonical_cwd_path, canonical_cwd_string, finish_stderr_drain, looks_like_auth_error,
    parse_jsonrpc_frame, read_bounded_line, spawn_stderr_drain, write_json_line, BoundedLine,
    JsonRpcFrame, ManagedChild, StderrRing, MAX_STDIO_LINE_BYTES,
};
use crate::plane::emit_launch_state;

use super::protocol::{codex_error_dto, codex_permission_params, effective_codex_mode};
use super::usage::record_codex_usage;
use super::{CodexAppServerSpec, CodexSessionConn, CodexShared, CodexTurnCtx};

pub(super) enum CodexConnResult {
    Ready {
        conn: Box<CodexSessionConn>,
        was_cold: bool,
    },
    Cancelled,
    Failed(ProtocolErrorDto),
}

pub(super) async fn ensure_codex_conn(
    ctx: &CodexTurnCtx,
    existing: Option<CodexSessionConn>,
    buf: &mut Vec<u8>,
    cancel_rx: &mut watch::Receiver<bool>,
    launch_started_at_ms: u64,
) -> CodexConnResult {
    let spec = &ctx.spec;
    let executable = &ctx.executable;
    let cwd = &ctx.cwd;
    let cwd_str = canonical_cwd_string(cwd);
    if let Some(mut conn) = existing {
        if conn.is_healthy_for(&cwd_str) {
            // Warm reuse of an alive subprocess + thread_id: emit ZERO launch stages.
            return CodexConnResult::Ready {
                conn: Box::new(conn),
                was_cold: false,
            };
        }
        conn.close().await;
    }

    if *cancel_rx.borrow() {
        return CodexConnResult::Cancelled;
    }

    emit_launch_state(
        &ctx.log,
        &ctx.session_id,
        &ctx.request_id,
        &spec.id,
        Some(PlaneLaunchStage::Spawning),
        launch_started_at_ms,
    );

    let env_refs: Vec<(&str, &str)> = spec
        .fixed_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut child = match ManagedChild::spawn(
        executable,
        &spec.base_args,
        &canonical_cwd_path(cwd),
        &env_refs,
        true,
    ) {
        Ok(child) => child,
        Err(err) => {
            return CodexConnResult::Failed(ProtocolErrorDto::new(
                "codex_spawn_failed",
                format!("Failed to launch {}: {err}", spec.display_name),
                false,
            ));
        }
    };
    let Some(stdin) = child.take_stdin() else {
        child.terminate_tree().await;
        return CodexConnResult::Failed(ProtocolErrorDto::new(
            "codex_pipe_error",
            "Codex stdin pipe unavailable.",
            false,
        ));
    };
    let Some(stdout) = child.take_stdout() else {
        drop(stdin);
        child.terminate_tree().await;
        return CodexConnResult::Failed(ProtocolErrorDto::new(
            "codex_pipe_error",
            "Codex stdout pipe unavailable.",
            false,
        ));
    };
    let (stderr_ring, stderr_task) = match child.take_stderr() {
        Some(stderr) => spawn_stderr_drain(stderr),
        None => (StderrRing::new(), tokio::spawn(async {})),
    };

    let mut conn = CodexSessionConn {
        child,
        stdin,
        stdout: BufReader::new(stdout),
        stderr_ring,
        stderr_task,
        thread_id: String::new(),
        cwd: cwd_str.clone(),
        next_rpc_id: 1,
        pending_rate_limits_ids: BTreeSet::new(),
    };

    if *cancel_rx.borrow() {
        conn.close().await;
        return CodexConnResult::Cancelled;
    }

    // 1. initialize -> initialized
    emit_launch_state(
        &ctx.log,
        &ctx.session_id,
        &ctx.request_id,
        &spec.id,
        Some(PlaneLaunchStage::Initializing),
        launch_started_at_ms,
    );
    let init_id = conn.next_id();
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": init_id,
        "method": "initialize",
        "params": {
            "clientInfo": {
                "name": "skarn",
                "title": "Skarn",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &init_req).await {
        let stderr = finish_stderr_drain(conn.stderr_task, &conn.stderr_ring).await;
        conn.child.terminate_tree().await;
        return CodexConnResult::Failed(ProtocolErrorDto::new(
            "codex_init_failed",
            format!("Failed sending Codex initialize: {err} {stderr}")
                .trim()
                .to_owned(),
            false,
        ));
    }
    match wait_rpc_response(
        &mut conn,
        spec,
        init_id,
        buf,
        Some((&ctx.shared, &ctx.log)),
        Some(cancel_rx),
    )
    .await
    {
        Ok(_) => {}
        Err(err) if err.code == "codex_cancelled" => {
            conn.close().await;
            return CodexConnResult::Cancelled;
        }
        Err(err) => {
            conn.close().await;
            return CodexConnResult::Failed(err);
        }
    }

    // 2. initialized notification
    let initialized = json!({
        "jsonrpc": "2.0",
        "method": "initialized",
        "params": {}
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &initialized).await {
        conn.close().await;
        return CodexConnResult::Failed(ProtocolErrorDto::new(
            "codex_init_failed",
            format!("Failed sending Codex initialized notification: {err}"),
            false,
        ));
    }

    // 2b. Non-blocking account/rateLimits/read after initialize so quota windows
    //     populate passively without delaying thread/start.
    let rl_id = conn.next_id();
    let rl_req = json!({
        "jsonrpc": "2.0",
        "id": rl_id,
        "method": "account/rateLimits/read",
        "params": {}
    });
    if write_json_line(&mut conn.stdin, &rl_req).await.is_ok() {
        conn.pending_rate_limits_ids.insert(rl_id);
    }

    if *cancel_rx.borrow() {
        conn.close().await;
        return CodexConnResult::Cancelled;
    }

    // 3. thread/start with effective workspace root (direct or Git worktree)
    emit_launch_state(
        &ctx.log,
        &ctx.session_id,
        &ctx.request_id,
        &spec.id,
        Some(PlaneLaunchStage::OpeningSession),
        launch_started_at_ms,
    );
    let thread_req_id = conn.next_id();
    let (approval_policy, sandbox) =
        codex_permission_params(effective_codex_mode(&ctx.live_mode, ctx.mode));
    let thread_req = json!({
        "jsonrpc": "2.0",
        "id": thread_req_id,
        "method": "thread/start",
        "params": {
            "cwd": cwd_str,
            "approvalPolicy": approval_policy,
            "sandbox": sandbox,
        }
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &thread_req).await {
        conn.close().await;
        return CodexConnResult::Failed(ProtocolErrorDto::new(
            "codex_thread_failed",
            format!("Failed sending Codex thread/start: {err}"),
            false,
        ));
    }
    let thread_result = match wait_rpc_response(
        &mut conn,
        spec,
        thread_req_id,
        buf,
        Some((&ctx.shared, &ctx.log)),
        Some(cancel_rx),
    )
    .await
    {
        Ok(val) => val,
        Err(err) if err.code == "codex_cancelled" => {
            conn.close().await;
            return CodexConnResult::Cancelled;
        }
        Err(err) => {
            conn.close().await;
            return CodexConnResult::Failed(err);
        }
    };
    let thread_id = thread_result
        .get("thread")
        .and_then(|t| t.get("id"))
        .and_then(Value::as_str)
        .or_else(|| thread_result.get("threadId").and_then(Value::as_str))
        .map(str::to_owned);
    let Some(thread_id) = thread_id.filter(|s| !s.is_empty()) else {
        conn.close().await;
        return CodexConnResult::Failed(ProtocolErrorDto::new(
            "codex_thread_failed",
            "Codex thread/start response did not include a thread id.",
            false,
        ));
    };
    conn.thread_id = thread_id;
    CodexConnResult::Ready {
        conn: Box::new(conn),
        was_cold: true,
    }
}

pub(super) async fn wait_rpc_response(
    conn: &mut CodexSessionConn,
    spec: &CodexAppServerSpec,
    expected_id: u64,
    buf: &mut Vec<u8>,
    usage_ctx: Option<(&CodexShared, &crate::state::EventLog)>,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<Value, ProtocolErrorDto> {
    loop {
        let line_res = if let Some(rx) = cancel_rx.as_deref_mut() {
            if *rx.borrow() {
                return Err(ProtocolErrorDto::new("codex_cancelled", "Cancelled", false));
            }
            tokio::select! {
                changed = rx.changed() => {
                    if changed.is_ok() && *rx.borrow() {
                        return Err(ProtocolErrorDto::new("codex_cancelled", "Cancelled", false));
                    }
                    continue;
                }
                res = read_bounded_line(&mut conn.stdout, buf, MAX_STDIO_LINE_BYTES) => res,
            }
        } else {
            read_bounded_line(&mut conn.stdout, buf, MAX_STDIO_LINE_BYTES).await
        };
        match line_res {
            Ok(BoundedLine::Eof) => {
                let stderr = conn.stderr_ring.snapshot_sanitized();
                if looks_like_auth_error(&stderr) {
                    return Err(codex_error_dto(spec, -32000, &stderr));
                }
                let msg = if stderr.is_empty() {
                    "Codex app-server closed unexpectedly before responding.".to_owned()
                } else {
                    format!("Codex app-server closed unexpectedly: {stderr}")
                };
                return Err(ProtocolErrorDto::new("codex_eof", msg, false));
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
                                    if let (Some(res), Some((shared, log))) = (result, usage_ctx) {
                                        record_codex_usage(shared, &spec.id, log, &res);
                                    }
                                }
                                continue;
                            }
                            if num_id == expected_id {
                                if let Some(err) = error {
                                    return Err(codex_error_dto(spec, err.code, &err.message));
                                }
                                return Ok(result.unwrap_or(Value::Null));
                            }
                        }
                    }
                    JsonRpcFrame::Notification { method, params }
                        if method == "account/rateLimits/updated" =>
                    {
                        if let Some((shared, log)) = usage_ctx {
                            record_codex_usage(shared, &spec.id, log, &params);
                        }
                    }
                    _ => {}
                }
            }
            Err(err) => {
                return Err(ProtocolErrorDto::new(
                    "codex_io_error",
                    format!("Error reading from Codex app-server: {err}"),
                    false,
                ));
            }
        }
    }
}
