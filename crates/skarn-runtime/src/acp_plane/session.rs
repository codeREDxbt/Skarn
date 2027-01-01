//! ACP subprocess session lifecycle, initialization handshake, mode selection,
//! and JSON-RPC response waiting.

use std::time::Duration;

use serde_json::{json, Value};
use skarn_protocol::{
    FrontendEvent, PlaneAuthState, PlaneId, PlaneKind, PlaneLaunchStage, PlaneSlashCommand,
    ProtocolErrorDto,
};
use tokio::io::BufReader;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::watch;

use crate::cli_process::{
    canonical_cwd_path, canonical_cwd_string, finish_stderr_drain, looks_like_auth_error,
    parse_jsonrpc_frame, read_bounded_line, spawn_stderr_drain, write_json_line, BoundedLine,
    JsonRpcFrame, ManagedChild, StderrRing, MAX_STDIO_LINE_BYTES,
};
use crate::plane::emit_launch_state;
use crate::plane_usage::now_epoch_secs;

use super::protocol::{acp_error_dto, parse_acp_session_update, AcpUpdateEvent};
use super::turn::AcpTurnCtx;
use super::usage::parse_antigravity_acp_meta_usage;
use super::{resolve_acp_launch_args_and_env, AcpPlaneSpec, AcpShared};

/// Grace period for `session/close` before terminating the child process tree.
const SESSION_CLOSE_GRACE: Duration = Duration::from_millis(250);

pub(super) struct AcpSessionConn {
    pub(super) child: ManagedChild,
    pub(super) stdin: ChildStdin,
    pub(super) stdout: BufReader<ChildStdout>,
    pub(super) stderr_ring: StderrRing,
    pub(super) stderr_task: tokio::task::JoinHandle<()>,
    pub(super) acp_session_id: String,
    pub(super) cwd: String,
    pub(super) next_rpc_id: u64,
    pub(super) supports_model_selection: bool,
    pub(super) active_model_id: Option<String>,
    pub(super) available_mode_ids: Vec<String>,
    pub(super) active_mode_id: Option<String>,
}

/// Ordered candidate ACP mode IDs matching Skarn's permission mode.
pub fn acp_preferred_mode_ids(
    _kind: PlaneKind,
    mode: skarn_protocol::AgentModeDto,
) -> &'static [&'static str] {
    match mode {
        skarn_protocol::AgentModeDto::ReadOnly => &["plan", "read_only", "readOnly", "ask"],
        skarn_protocol::AgentModeDto::Review => &["review", "ask", "default", "code"],
        skarn_protocol::AgentModeDto::Auto => &[
            "auto",
            "auto_edit",
            "acceptEdits",
            "accept_edits",
            "autoEdit",
        ],
        skarn_protocol::AgentModeDto::Autopilot => &[
            "turbo",
            "yolo",
            "full_access",
            "bypassPermissions",
            "bypass",
            "always_proceed",
            "agent_decides",
        ],
    }
}

pub(super) fn effective_acp_mode(
    live: &std::sync::atomic::AtomicU8,
    _fallback: skarn_protocol::AgentModeDto,
) -> skarn_protocol::AgentModeDto {
    let raw = live.load(std::sync::atomic::Ordering::Acquire);
    match skarn_ai::decode_permission_mode(raw) {
        skarn_decision::PermissionMode::ReadOnly => skarn_protocol::AgentModeDto::ReadOnly,
        skarn_decision::PermissionMode::Review => skarn_protocol::AgentModeDto::Review,
        skarn_decision::PermissionMode::Auto => skarn_protocol::AgentModeDto::Auto,
        skarn_decision::PermissionMode::Autopilot => skarn_protocol::AgentModeDto::Autopilot,
    }
}

pub(super) fn select_acp_mode_id(
    kind: PlaneKind,
    mode: skarn_protocol::AgentModeDto,
    available: &[String],
) -> Option<String> {
    for candidate in acp_preferred_mode_ids(kind, mode) {
        if let Some(found) = available
            .iter()
            .find(|id| id.eq_ignore_ascii_case(candidate))
        {
            return Some(found.clone());
        }
    }
    None
}

impl AcpSessionConn {
    pub(super) fn next_id(&mut self) -> u64 {
        let id = self.next_rpc_id;
        self.next_rpc_id = self.next_rpc_id.saturating_add(1);
        id
    }

    pub(super) fn is_healthy_for(&mut self, cwd: &str) -> bool {
        self.cwd == cwd && matches!(self.child.try_wait(), Ok(None))
    }

    pub(super) async fn close_gracefully(mut self) {
        if !self.acp_session_id.is_empty() {
            let close_id = self.next_id();
            let msg = json!({
                "jsonrpc": "2.0",
                "id": close_id,
                "method": "session/close",
                "params": {
                    "sessionId": self.acp_session_id,
                }
            });
            let _ =
                tokio::time::timeout(SESSION_CLOSE_GRACE, write_json_line(&mut self.stdin, &msg))
                    .await;
        }
        drop(self.stdin);
        // Give the peer a brief grace window to process `session/close` / EOF
        // and exit cleanly before forcing process-tree teardown.
        let _ = tokio::time::timeout(SESSION_CLOSE_GRACE, self.child.wait()).await;
        self.child.terminate_tree().await;
        let _ = finish_stderr_drain(self.stderr_task, &self.stderr_ring).await;
    }
}

pub(super) enum AcpConnResult {
    Ready {
        conn: Box<AcpSessionConn>,
        was_cold: bool,
    },
    Cancelled,
    Failed(ProtocolErrorDto),
}

pub(super) async fn ensure_acp_conn(
    ctx: &AcpTurnCtx,
    existing: Option<AcpSessionConn>,
    buf: &mut Vec<u8>,
    cancel_rx: &mut watch::Receiver<bool>,
    launch_started_at_ms: u64,
) -> AcpConnResult {
    let spec = &ctx.spec;
    let executable = &ctx.executable;
    let base_args = &ctx.base_args;
    let cwd = &ctx.cwd;
    let cwd_str = canonical_cwd_string(cwd);
    if let Some(mut conn) = existing {
        if conn.is_healthy_for(&cwd_str) {
            // Warm reuse of an alive subprocess + acp_session_id: emit ZERO launch stages.
            return AcpConnResult::Ready {
                conn: Box::new(conn),
                was_cold: false,
            };
        }
        conn.close_gracefully().await;
    }

    if *cancel_rx.borrow() {
        return AcpConnResult::Cancelled;
    }

    emit_launch_state(
        &ctx.log,
        &ctx.session_id,
        &ctx.request_id,
        &spec.id,
        Some(PlaneLaunchStage::Spawning),
        launch_started_at_ms,
    );

    let app_data_dir = ctx
        .shared
        .app_data_dir
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let (launch_args, merged_env) =
        resolve_acp_launch_args_and_env(spec, app_data_dir.as_deref(), base_args);
    let env_refs: Vec<(&str, &str)> = merged_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut child = match ManagedChild::spawn(
        executable,
        &launch_args,
        &canonical_cwd_path(cwd),
        &env_refs,
        true,
    ) {
        Ok(child) => child,
        Err(err) => {
            return AcpConnResult::Failed(ProtocolErrorDto::new(
                "acp_spawn_failed",
                format!("Failed to launch {}: {err}", spec.display_name),
                false,
            ));
        }
    };
    let Some(stdin) = child.take_stdin() else {
        child.terminate_tree().await;
        return AcpConnResult::Failed(ProtocolErrorDto::new(
            "acp_pipe_error",
            "ACP stdin pipe unavailable.",
            false,
        ));
    };
    let Some(stdout) = child.take_stdout() else {
        drop(stdin);
        child.terminate_tree().await;
        return AcpConnResult::Failed(ProtocolErrorDto::new(
            "acp_pipe_error",
            "ACP stdout pipe unavailable.",
            false,
        ));
    };
    let (stderr_ring, stderr_task) = match child.take_stderr() {
        Some(stderr) => spawn_stderr_drain(stderr),
        None => (StderrRing::new(), tokio::spawn(async {})),
    };

    let mut conn = AcpSessionConn {
        child,
        stdin,
        stdout: BufReader::new(stdout),
        stderr_ring,
        stderr_task,
        acp_session_id: String::new(),
        cwd: cwd_str.clone(),
        next_rpc_id: 1,
        supports_model_selection: false,
        active_model_id: None,
        available_mode_ids: Vec::new(),
        active_mode_id: None,
    };

    if *cancel_rx.borrow() {
        conn.close_gracefully().await;
        return AcpConnResult::Cancelled;
    }

    // 1. initialize (protocolVersion: 1, conservative clientCapabilities: {})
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
            "protocolVersion": 1,
            "clientCapabilities": {},
            "clientInfo": {
                "name": "skarn",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &init_req).await {
        let stderr = finish_stderr_drain(conn.stderr_task, &conn.stderr_ring).await;
        conn.child.terminate_tree().await;
        return AcpConnResult::Failed(ProtocolErrorDto::new(
            "acp_init_failed",
            format!("Failed sending ACP initialize: {err} {stderr}")
                .trim()
                .to_owned(),
            false,
        ));
    }
    match wait_acp_response(&mut conn, spec, &ctx.shared, init_id, buf, Some(cancel_rx)).await {
        Ok(_) => {}
        Err(err) if err.code == "acp_cancelled" => {
            conn.close_gracefully().await;
            return AcpConnResult::Cancelled;
        }
        Err(err) => {
            conn.close_gracefully().await;
            return AcpConnResult::Failed(err);
        }
    }

    if *cancel_rx.borrow() {
        conn.close_gracefully().await;
        return AcpConnResult::Cancelled;
    }

    // 2. session/new with canonical cwd (no `\\?\` prefix) and empty mcpServers.
    emit_launch_state(
        &ctx.log,
        &ctx.session_id,
        &ctx.request_id,
        &spec.id,
        Some(PlaneLaunchStage::OpeningSession),
        launch_started_at_ms,
    );
    let session_req_id = conn.next_id();
    let session_req = json!({
        "jsonrpc": "2.0",
        "id": session_req_id,
        "method": "session/new",
        "params": {
            "cwd": cwd_str,
            "mcpServers": []
        }
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &session_req).await {
        conn.close_gracefully().await;
        return AcpConnResult::Failed(ProtocolErrorDto::new(
            "acp_session_failed",
            format!("Failed sending ACP session/new: {err}"),
            false,
        ));
    }
    let session_result = match wait_acp_response(
        &mut conn,
        spec,
        &ctx.shared,
        session_req_id,
        buf,
        Some(cancel_rx),
    )
    .await
    {
        Ok(val) => val,
        Err(err) if err.code == "acp_cancelled" => {
            conn.close_gracefully().await;
            return AcpConnResult::Cancelled;
        }
        Err(err) => {
            conn.close_gracefully().await;
            return AcpConnResult::Failed(err);
        }
    };
    let Some(acp_session_id) = session_result
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        conn.close_gracefully().await;
        return AcpConnResult::Failed(ProtocolErrorDto::new(
            "acp_session_failed",
            "ACP session/new response did not include a sessionId.",
            false,
        ));
    };
    conn.acp_session_id = acp_session_id;
    if let Some(models) = session_result.get("models") {
        let parsed_models = crate::plane_discovery::parse_acp_available_models(models);
        let has_available = !parsed_models.is_empty();
        if has_available {
            if let Some(cache) = ctx
                .shared
                .discovery_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
            {
                cache.set_auth_state(&spec.id, PlaneAuthState::Authenticated);
                cache.set_models(&spec.id, parsed_models);
                if spec.kind == PlaneKind::AntigravityAcp {
                    let label = crate::plane_discovery::extract_acp_account_label(&session_result);
                    cache.set_account_label(&spec.id, label);
                }
            }
        }
        let current = models
            .get("currentModelId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        conn.supports_model_selection = has_available || current.is_some();
        conn.active_model_id = current;
    }
    if spec.kind == PlaneKind::AntigravityAcp {
        let snap = parse_antigravity_acp_meta_usage(&spec.id, &session_result, now_epoch_secs());
        {
            let mut usage = ctx.shared.usage.lock().unwrap_or_else(|p| p.into_inner());
            usage.last_snapshot = Some(snap.clone());
            usage.last_probed_at = Some(std::time::Instant::now());
        }
        ctx.log
            .record(FrontendEvent::PlaneUsageUpdated { snapshot: snap }, None);
    }
    if let Some(modes) = session_result.get("modes") {
        let available = modes
            .get("availableModes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let current = modes
            .get("currentModeId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        conn.available_mode_ids = available;
        conn.active_mode_id = current;
    }
    AcpConnResult::Ready {
        conn: Box::new(conn),
        was_cold: true,
    }
}

pub(super) fn record_available_commands_update(
    shared: &AcpShared,
    plane_id: &PlaneId,
    commands: Vec<PlaneSlashCommand>,
) {
    if commands.is_empty() {
        return;
    }
    if let Some(cache) = shared
        .discovery_cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
    {
        cache.set_slash_commands(plane_id, commands);
    }
}

pub(super) async fn wait_acp_response(
    conn: &mut AcpSessionConn,
    spec: &AcpPlaneSpec,
    shared: &AcpShared,
    expected_id: u64,
    buf: &mut Vec<u8>,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<Value, ProtocolErrorDto> {
    loop {
        let line_res = if let Some(rx) = cancel_rx.as_deref_mut() {
            if *rx.borrow() {
                return Err(ProtocolErrorDto::new("acp_cancelled", "Cancelled", false));
            }
            tokio::select! {
                changed = rx.changed() => {
                    if changed.is_ok() && *rx.borrow() {
                        return Err(ProtocolErrorDto::new("acp_cancelled", "Cancelled", false));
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
                    return Err(acp_error_dto(spec, -32000, &stderr));
                }
                let msg = if stderr.is_empty() {
                    format!(
                        "{} closed unexpectedly before responding.",
                        spec.display_name
                    )
                } else {
                    format!("{} closed unexpectedly: {stderr}", spec.display_name)
                };
                return Err(ProtocolErrorDto::new("acp_eof", msg, false));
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
                    JsonRpcFrame::Notification { method, params } if method == "session/update" => {
                        if let AcpUpdateEvent::AvailableCommands(cmds) =
                            parse_acp_session_update(&params)
                        {
                            record_available_commands_update(shared, &spec.id, cmds);
                        }
                    }
                    JsonRpcFrame::Response { id, result, error }
                        if id.as_u64() == Some(expected_id) =>
                    {
                        if let Some(err) = error {
                            return Err(acp_error_dto(spec, err.code, &err.message));
                        }
                        return Ok(result.unwrap_or(Value::Null));
                    }
                    _ => {}
                }
            }
            Err(err) => {
                return Err(ProtocolErrorDto::new(
                    "acp_io_error",
                    format!("Error reading from {}: {err}", spec.display_name),
                    false,
                ));
            }
        }
    }
}
