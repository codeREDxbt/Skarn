//! OpenAI Codex App Server execution plane (`codex app-server`).
//!
//! Speaks OpenAI's official bidirectional JSON-RPC protocol over stdio,
//! reusing the bounded line reader, stderr ring buffer, JSON-RPC frame parser,
//! and cross-platform process-tree teardown in [`crate::cli_process`].
//!
//! Lifecycle: `initialize` -> `initialized` notification -> `thread/start`
//! (with effective direct or Git worktree `cwd`) -> `turn/start`, consuming
//! `item/started`, `item/*/delta`, `item/completed`, and `turn/completed`
//! notifications, routing server-initiated approval requests through Skarn's
//! native single-use approval handshake, and sending `turn/interrupt` on
//! cancel with a bounded grace window before process-tree teardown.
//!
//! Compliance invariants:
//! - Launches only the unmodified user-installed `codex app-server` binary.
//! - Never reads, copies, scrapes, or proxies `~/.codex` or vendor tokens.
//! - Never injects outer system prompts, synthetic tools, or cross-model transcripts.
//! - Never runs background auto-titling or silent retry loops.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use skarn_protocol::{
    AgentPhase, AgentStateDto, AgentTurnDoneDto, ApprovalDto, ApprovalId, ApprovalNeededDto,
    ChatDeltaDto, DecisionDto, FrontendEvent, MessageId, PlaneCapabilities, PlaneDescriptor,
    PlaneId, PlaneKind, ProtocolErrorDto, RequestId, SessionId, ToolCallStartedDto, ToolResultDto,
    TurnId,
};
use tokio::io::BufReader;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use crate::cli_process::{
    canonical_cwd_path, canonical_cwd_string, find_executable, finish_stderr_drain,
    looks_like_auth_error, parse_jsonrpc_frame, read_bounded_line, sanitize_diagnostic_text,
    spawn_stderr_drain, write_json_line, BoundedLine, JsonRpcFrame, ManagedChild, StderrRing,
    CANCEL_GRACE_WINDOW, MAX_STDIO_LINE_BYTES,
};
use crate::plane::{ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest};
use crate::sessions::SessionEngine;

/// Configuration for a Codex App Server JSON-RPC stdio plane.
#[derive(Clone)]
pub struct CodexAppServerSpec {
    pub id: PlaneId,
    pub kind: PlaneKind,
    pub display_name: String,
    pub executable_names: Vec<String>,
    pub base_args: Vec<String>,
    pub extra_fallbacks: Vec<PathBuf>,
    pub fixed_executable: Option<PathBuf>,
    /// Extra environment variables (used only by hermetic self-reexec tests).
    pub fixed_env: Vec<(String, String)>,
    pub auth_guidance: String,
}

impl CodexAppServerSpec {
    /// Built-in preset for the unmodified user-installed `codex app-server`.
    pub fn codex() -> Self {
        Self {
            id: PlaneId::codex_app_server(),
            kind: PlaneKind::CodexAppServer,
            display_name: "Codex".to_owned(),
            executable_names: vec!["codex".to_owned()],
            base_args: vec!["app-server".to_owned()],
            extra_fallbacks: Vec::new(),
            fixed_executable: None,
            fixed_env: Vec::new(),
            auth_guidance: "Authentication required for Codex. Sign in natively by running \
                            `codex login` in your terminal (or set your own OPENAI_API_KEY), \
                            then retry."
                .to_owned(),
        }
    }

    pub fn resolve_executable(&self) -> Option<PathBuf> {
        if let Some(ref fixed) = self.fixed_executable {
            return fixed.is_file().then(|| fixed.clone());
        }
        let names: Vec<&str> = self.executable_names.iter().map(String::as_str).collect();
        find_executable(&names, &self.extra_fallbacks)
    }

    pub fn capabilities() -> PlaneCapabilities {
        PlaneCapabilities {
            streaming: true,
            checkpoints: false,
            approvals: true,
            vision: false,
            worktrees: true,
        }
    }
}

struct CodexSessionConn {
    child: ManagedChild,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr_ring: StderrRing,
    stderr_task: tokio::task::JoinHandle<()>,
    thread_id: String,
    cwd: String,
    next_rpc_id: u64,
}

impl CodexSessionConn {
    fn next_id(&mut self) -> u64 {
        let id = self.next_rpc_id;
        self.next_rpc_id = self.next_rpc_id.saturating_add(1);
        id
    }

    fn is_healthy_for(&mut self, cwd: &str) -> bool {
        self.cwd == cwd && matches!(self.child.try_wait(), Ok(None))
    }

    async fn close(mut self) {
        drop(self.stdin);
        self.child.terminate_tree().await;
        let _ = finish_stderr_drain(self.stderr_task, &self.stderr_ring).await;
    }
}

struct PendingCodexApproval {
    request_id: RequestId,
    session_id: SessionId,
    tx: oneshot::Sender<DecisionDto>,
}

struct CodexShared {
    sessions: Mutex<BTreeMap<SessionId, CodexSessionConn>>,
    cancels: Mutex<BTreeMap<RequestId, watch::Sender<bool>>>,
    approvals: Mutex<BTreeMap<ApprovalId, PendingCodexApproval>>,
}

/// Execution plane speaking OpenAI's official `codex app-server` JSON-RPC protocol.
pub struct CodexAppServerPlane {
    spec: CodexAppServerSpec,
    shared: Arc<CodexShared>,
}

impl CodexAppServerPlane {
    pub fn new(spec: CodexAppServerSpec) -> Self {
        Self {
            spec,
            shared: Arc::new(CodexShared {
                sessions: Mutex::new(BTreeMap::new()),
                cancels: Mutex::new(BTreeMap::new()),
                approvals: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    pub fn codex() -> Self {
        Self::new(CodexAppServerSpec::codex())
    }
}

impl Drop for CodexAppServerPlane {
    fn drop(&mut self) {
        let mut sessions = self
            .shared
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        sessions.clear();
    }
}

impl ExecutionPlane for CodexAppServerPlane {
    fn descriptor(&self) -> PlaneDescriptor {
        PlaneDescriptor {
            id: self.spec.id.clone(),
            kind: self.spec.kind,
            display_name: self.spec.display_name.clone(),
            capabilities: CodexAppServerSpec::capabilities(),
            available: self.spec.resolve_executable().is_some(),
        }
    }

    fn start_turn(
        &self,
        engine: &Arc<SessionEngine>,
        request: PlaneTurnRequest,
    ) -> Result<(), ProtocolErrorDto> {
        let Some(executable) = self.spec.resolve_executable() else {
            return Err(ProtocolErrorDto {
                code: "execution_plane_unavailable".into(),
                message: format!(
                    "{} executable was not found on PATH. Install it and run `codex login`, then retry.",
                    self.spec.display_name
                ),
                retryable: false,
                ..Default::default()
            });
        };
        let workspace_root = engine.effective_or_scratch_workspace_root(
            &request.payload.session_id,
            request.workspace_root.as_deref(),
        )?;
        let turn_id = TurnId::new(format!("turn-{}", Uuid::new_v4())).expect("uuid turn id");
        engine.begin_external_turn(
            &request.request_id,
            &request.payload.session_id,
            request.envelope_session.as_ref(),
            &turn_id,
            &request.payload.prompt,
        )?;

        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.shared
            .cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request.request_id.clone(), cancel_tx);

        let existing_conn = self
            .shared
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&request.payload.session_id);

        let spec = self.spec.clone();
        let shared = Arc::clone(&self.shared);
        let engine_clone = Arc::clone(engine);
        let log = request.log;
        let request_id = request.request_id;
        let session_id = request.payload.session_id;
        let prompt = request.payload.prompt;

        crate::async_rt::spawn(async move {
            let (outcome, reusable_conn) = run_codex_turn(CodexTurnCtx {
                spec,
                executable,
                cwd: workspace_root,
                prompt,
                existing_conn,
                shared: Arc::clone(&shared),
                engine: Arc::clone(&engine_clone),
                log: Arc::clone(&log),
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                cancel_rx,
            })
            .await;

            shared
                .cancels
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&request_id);
            shared
                .approvals
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .retain(|_, pending| pending.request_id != request_id);

            if let Some(conn) = reusable_conn {
                shared
                    .sessions
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(session_id.clone(), conn);
            }

            engine_clone.finish_external_turn(
                &request_id,
                &session_id,
                outcome.assistant_message,
                outcome.error.clone(),
            );
            log.record_session(
                FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                    request_id: request_id.clone(),
                    session_id: session_id.clone(),
                    turn_id,
                    total_tokens: 0,
                    cost_usd: 0.0,
                    num_tools: outcome.num_tools,
                    approved: outcome.approved,
                    denied: outcome.denied,
                    completed: outcome.completed,
                    end_message: outcome.end_message,
                    model_id: None,
                    error: outcome.error,
                    context_usage: None,
                }),
                Some(request_id),
                session_id,
            );
        });

        Ok(())
    }

    fn cancel_turn(
        &self,
        _engine: &SessionEngine,
        request: PlaneCancelRequest,
    ) -> Result<(), ProtocolErrorDto> {
        if let Some(tx) = self
            .shared
            .cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&request.request_id)
        {
            let _ = tx.send(true);
        }
        Ok(())
    }

    fn respond_approval(
        &self,
        engine: &SessionEngine,
        request: PlaneApprovalRequest,
    ) -> Result<(), ProtocolErrorDto> {
        // Validate and consume the single-use approval card strictly in SessionEngine first.
        engine.consume_external_approval(
            &request.request_id,
            &request.approval_id,
            request.decision,
            request.envelope_session.as_ref(),
        )?;
        let pending = self
            .shared
            .approvals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&request.approval_id);
        let Some(pending) = pending else {
            return Err(ProtocolErrorDto::new(
                "approval_expired",
                "The Codex approval request is no longer active.",
                false,
            ));
        };
        if pending.request_id != request.request_id
            || request
                .envelope_session
                .as_ref()
                .is_some_and(|s| s != &pending.session_id)
        {
            return Err(ProtocolErrorDto::new(
                "stale_session",
                "Approval response does not match the active Codex turn.",
                false,
            ));
        }
        pending.tx.send(request.decision).map_err(|_| {
            ProtocolErrorDto::new(
                "approval_expired",
                "The Codex approval waiter already closed.",
                false,
            )
        })
    }

    fn close_session(&self, session_id: &SessionId) {
        let conn = self
            .shared
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(session_id);
        if let Some(conn) = conn {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(conn.close());
            } else {
                crate::async_rt::block_on(conn.close());
            }
        }
    }
}

struct CodexTurnCtx {
    spec: CodexAppServerSpec,
    executable: PathBuf,
    cwd: PathBuf,
    prompt: String,
    existing_conn: Option<CodexSessionConn>,
    shared: Arc<CodexShared>,
    engine: Arc<SessionEngine>,
    log: Arc<crate::state::EventLog>,
    request_id: RequestId,
    session_id: SessionId,
    turn_id: TurnId,
    cancel_rx: watch::Receiver<bool>,
}

struct CodexTurnOutcome {
    assistant_message: Option<(MessageId, String, Option<String>)>,
    num_tools: u32,
    approved: u32,
    denied: u32,
    completed: bool,
    end_message: String,
    error: Option<ProtocolErrorDto>,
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

fn codex_error_dto(spec: &CodexAppServerSpec, code: i64, message: &str) -> ProtocolErrorDto {
    let is_auth = code == -32000 || code == -32001 || looks_like_auth_error(message);
    ProtocolErrorDto {
        code: if is_auth {
            "codex_auth_required".into()
        } else {
            "codex_turn_failed".into()
        },
        message: if is_auth {
            spec.auth_guidance.clone()
        } else {
            sanitize_diagnostic_text(message)
        },
        retryable: false,
        is_auth_error: is_auth,
        http_status: None,
    }
}

/// Format the JSON-RPC response payload for a Codex approval request.
pub fn codex_approval_decision_payload(decision: DecisionDto) -> Value {
    let decision_str = match decision {
        DecisionDto::Approve | DecisionDto::Answer => "accept",
        DecisionDto::ApproveAllThisTurn => "acceptForSession",
        DecisionDto::Deny | DecisionDto::Revise => "decline",
        DecisionDto::Stop => "cancel",
    };
    json!({ "decision": decision_str })
}

async fn ensure_codex_conn(
    spec: &CodexAppServerSpec,
    executable: &Path,
    cwd: &Path,
    existing: Option<CodexSessionConn>,
    buf: &mut Vec<u8>,
) -> Result<CodexSessionConn, ProtocolErrorDto> {
    let cwd_str = canonical_cwd_string(cwd);
    if let Some(mut conn) = existing {
        if conn.is_healthy_for(&cwd_str) {
            return Ok(conn);
        }
        conn.close().await;
    }

    let env_refs: Vec<(&str, &str)> = spec
        .fixed_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut child = ManagedChild::spawn(
        executable,
        &spec.base_args,
        &canonical_cwd_path(cwd),
        &env_refs,
        true,
    )
    .map_err(|err| {
        ProtocolErrorDto::new(
            "codex_spawn_failed",
            format!("Failed to launch {}: {err}", spec.display_name),
            false,
        )
    })?;
    let stdin = child.take_stdin().ok_or_else(|| {
        ProtocolErrorDto::new("codex_pipe_error", "Codex stdin pipe unavailable.", false)
    })?;
    let stdout = child.take_stdout().ok_or_else(|| {
        ProtocolErrorDto::new("codex_pipe_error", "Codex stdout pipe unavailable.", false)
    })?;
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
    };

    // 1. initialize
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
        return Err(ProtocolErrorDto::new(
            "codex_init_failed",
            format!("Failed sending Codex initialize: {err} {stderr}")
                .trim()
                .to_owned(),
            false,
        ));
    }
    if let Err(err) = wait_rpc_response(&mut conn, spec, init_id, buf).await {
        conn.close().await;
        return Err(err);
    }

    // 2. initialized notification
    let initialized = json!({
        "jsonrpc": "2.0",
        "method": "initialized",
        "params": {}
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &initialized).await {
        conn.close().await;
        return Err(ProtocolErrorDto::new(
            "codex_init_failed",
            format!("Failed sending Codex initialized notification: {err}"),
            false,
        ));
    }

    // 3. thread/start with effective workspace root (direct or Git worktree)
    let thread_req_id = conn.next_id();
    let thread_req = json!({
        "jsonrpc": "2.0",
        "id": thread_req_id,
        "method": "thread/start",
        "params": {
            "cwd": cwd_str,
        }
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &thread_req).await {
        conn.close().await;
        return Err(ProtocolErrorDto::new(
            "codex_thread_failed",
            format!("Failed sending Codex thread/start: {err}"),
            false,
        ));
    }
    let thread_result = match wait_rpc_response(&mut conn, spec, thread_req_id, buf).await {
        Ok(val) => val,
        Err(err) => {
            conn.close().await;
            return Err(err);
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
        return Err(ProtocolErrorDto::new(
            "codex_thread_failed",
            "Codex thread/start response did not include a thread id.",
            false,
        ));
    };
    conn.thread_id = thread_id;
    Ok(conn)
}

async fn wait_rpc_response(
    conn: &mut CodexSessionConn,
    spec: &CodexAppServerSpec,
    expected_id: u64,
    buf: &mut Vec<u8>,
) -> Result<Value, ProtocolErrorDto> {
    loop {
        match read_bounded_line(&mut conn.stdout, buf, MAX_STDIO_LINE_BYTES).await {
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
                if let JsonRpcFrame::Response { id, result, error } = frame {
                    if id.as_u64() == Some(expected_id) {
                        if let Some(err) = error {
                            return Err(codex_error_dto(spec, err.code, &err.message));
                        }
                        return Ok(result.unwrap_or(Value::Null));
                    }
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

async fn run_codex_turn(mut ctx: CodexTurnCtx) -> (CodexTurnOutcome, Option<CodexSessionConn>) {
    let message_id = MessageId::new(format!("msg-{}", Uuid::new_v4())).expect("uuid msg id");
    let mut seq: u64 = 0;
    let mut streamed_text = String::new();
    let mut delta_items: BTreeSet<String> = BTreeSet::new();
    let mut started_tools: BTreeSet<String> = BTreeSet::new();
    let mut num_tools: u32 = 0;
    let mut approved: u32 = 0;
    let mut denied: u32 = 0;
    let mut buf = Vec::new();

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

    let mut conn = match ensure_codex_conn(
        &ctx.spec,
        &ctx.executable,
        &ctx.cwd,
        ctx.existing_conn,
        &mut buf,
    )
    .await
    {
        Ok(conn) => conn,
        Err(err) => {
            return (error_outcome(message_id, streamed_text, 0, 0, 0, err), None);
        }
    };

    let turn_rpc_id = conn.next_id();
    let turn_req = json!({
        "jsonrpc": "2.0",
        "id": turn_rpc_id,
        "method": "turn/start",
        "params": {
            "threadId": conn.thread_id,
            "input": [{ "type": "text", "text": ctx.prompt }],
        }
    });
    if let Err(err) = write_json_line(&mut conn.stdin, &turn_req).await {
        conn.close().await;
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
                    cancel_deadline = Some(tokio::time::Instant::now() + CANCEL_GRACE_WINDOW);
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
                        let _ = write_json_line(&mut conn.stdin, &resp).await;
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
                    let _ = write_json_line(&mut conn.stdin, &interrupt).await;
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
            line_res = read_bounded_line(&mut conn.stdout, &mut buf, MAX_STDIO_LINE_BYTES) => {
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
                                if id.as_u64() == Some(turn_rpc_id) {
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
                                            if let Some(id) = item_id {
                                                delta_items.insert(id);
                                            }
                                            streamed_text.push_str(&text);
                                            seq += 1;
                                            ctx.log.record_session(
                                                FrontendEvent::ChatDelta(ChatDeltaDto {
                                                    request_id: ctx.request_id.clone(),
                                                    session_id: ctx.session_id.clone(),
                                                    turn_id: ctx.turn_id.clone(),
                                                    message_id: message_id.clone(),
                                                    sequence: seq,
                                                    text,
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
                                            streamed_text.push_str(&text);
                                            seq += 1;
                                            ctx.log.record_session(
                                                FrontendEvent::ChatDelta(ChatDeltaDto {
                                                    request_id: ctx.request_id.clone(),
                                                    session_id: ctx.session_id.clone(),
                                                    turn_id: ctx.turn_id.clone(),
                                                    message_id: message_id.clone(),
                                                    sequence: seq,
                                                    text,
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

/// Normalized events parsed from Codex App Server notifications.
#[derive(Debug, Clone, PartialEq)]
pub enum CodexEvent {
    AgentDelta {
        item_id: Option<String>,
        text: String,
    },
    AgentMessageCompleted {
        item_id: Option<String>,
        text: String,
    },
    Thinking,
    ToolStarted {
        call_id: String,
        tool_name: String,
        args_json: String,
    },
    ToolCompleted {
        call_id: String,
        summary: String,
        is_err: bool,
    },
    TurnCompleted {
        status: String,
        error_message: Option<String>,
    },
    Error {
        message: String,
    },
    Ignore,
}

/// Parse a server-initiated Codex approval request (`item/commandExecution/requestApproval`
/// or `item/fileChange/requestApproval`) into `(tool_name, path_or_command, diff_or_input)`.
pub fn parse_codex_approval_request(
    method: &str,
    params: &Value,
) -> Option<(String, String, Option<String>)> {
    match method {
        "item/commandExecution/requestApproval" => {
            let cmd = params
                .get("command")
                .and_then(Value::as_str)
                .or_else(|| params.get("reason").and_then(Value::as_str))
                .unwrap_or("Command execution")
                .to_owned();
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(("codex.command".to_owned(), cmd, reason))
        }
        "item/fileChange/requestApproval" => {
            let target = params
                .get("reason")
                .and_then(Value::as_str)
                .or_else(|| params.get("grantRoot").and_then(Value::as_str))
                .unwrap_or("File modification")
                .to_owned();
            let detail = params.get("changes").map(Value::to_string);
            Some(("codex.file_change".to_owned(), target, detail))
        }
        _ => None,
    }
}

/// Parse a Codex App Server notification into a normalized [`CodexEvent`].
pub fn parse_codex_notification(method: &str, params: &Value) -> CodexEvent {
    match method {
        "item/agentMessage/delta" => {
            let text = params
                .get("delta")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let item_id = params
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            CodexEvent::AgentDelta { item_id, text }
        }
        "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => CodexEvent::Thinking,
        "item/started" => {
            let Some(item) = params.get("item").and_then(Value::as_object) else {
                return CodexEvent::Ignore;
            };
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
            let call_id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("codex-item")
                .to_owned();
            match item_type {
                "commandExecution" => CodexEvent::ToolStarted {
                    call_id,
                    tool_name: "codex.command".to_owned(),
                    args_json: json!({
                        "command": item.get("command").cloned().unwrap_or(Value::Null)
                    })
                    .to_string(),
                },
                "fileChange" => CodexEvent::ToolStarted {
                    call_id,
                    tool_name: "codex.file_change".to_owned(),
                    args_json: item
                        .get("changes")
                        .map(Value::to_string)
                        .unwrap_or_else(|| "{}".to_owned()),
                },
                "mcpToolCall" => CodexEvent::ToolStarted {
                    call_id,
                    tool_name: item
                        .get("tool")
                        .and_then(Value::as_str)
                        .unwrap_or("codex.mcp_tool")
                        .to_owned(),
                    args_json: item
                        .get("arguments")
                        .map(Value::to_string)
                        .unwrap_or_else(|| "{}".to_owned()),
                },
                "reasoning" => CodexEvent::Thinking,
                _ => CodexEvent::Ignore,
            }
        }
        "item/completed" => {
            let Some(item) = params.get("item").and_then(Value::as_object) else {
                return CodexEvent::Ignore;
            };
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
            let call_id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("codex-item")
                .to_owned();
            match item_type {
                "agentMessage" => {
                    let text = item
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    CodexEvent::AgentMessageCompleted {
                        item_id: Some(call_id),
                        text,
                    }
                }
                "commandExecution" | "fileChange" | "mcpToolCall" => {
                    let status = item.get("status").and_then(Value::as_str).unwrap_or("");
                    let exit_code = item.get("exitCode").and_then(Value::as_i64);
                    let is_err = matches!(status, "failed" | "declined" | "error")
                        || exit_code.is_some_and(|c| c != 0);
                    let summary = item
                        .get("aggregatedOutput")
                        .or_else(|| item.get("output"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            if status.is_empty() {
                                "completed".to_owned()
                            } else {
                                status.to_owned()
                            }
                        });
                    CodexEvent::ToolCompleted {
                        call_id,
                        summary,
                        is_err,
                    }
                }
                _ => CodexEvent::Ignore,
            }
        }
        "turn/completed" => {
            let turn = params.get("turn").unwrap_or(params);
            let status = turn
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("completed")
                .to_owned();
            let error_message = turn
                .get("error")
                .and_then(|e| {
                    e.as_str()
                        .or_else(|| e.get("message").and_then(Value::as_str))
                })
                .map(str::to_owned);
            CodexEvent::TurnCompleted {
                status,
                error_message,
            }
        }
        "error" => {
            let message = params
                .get("error")
                .and_then(|e| {
                    e.as_str()
                        .or_else(|| e.get("message").and_then(Value::as_str))
                })
                .or_else(|| params.get("message").and_then(Value::as_str))
                .unwrap_or("Codex reported an error.")
                .to_owned();
            CodexEvent::Error { message }
        }
        _ => CodexEvent::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_spec_and_notification_parser_handle_lifecycle_events() {
        let spec = CodexAppServerSpec::codex();
        assert_eq!(spec.id.as_str(), "codex_app_server");
        assert_eq!(spec.kind, PlaneKind::CodexAppServer);
        assert_eq!(spec.base_args, vec!["app-server"]);
        let caps = CodexAppServerSpec::capabilities();
        assert!(caps.streaming && caps.worktrees && caps.approvals);
        assert!(!caps.checkpoints && !caps.vision);

        assert_eq!(
            parse_codex_notification(
                "item/agentMessage/delta",
                &json!({"itemId": "m1", "delta": "hi"})
            ),
            CodexEvent::AgentDelta {
                item_id: Some("m1".into()),
                text: "hi".into(),
            }
        );
        assert_eq!(
            parse_codex_notification(
                "item/started",
                &json!({"item": {"id": "c1", "type": "commandExecution", "command": "cargo test"}})
            ),
            CodexEvent::ToolStarted {
                call_id: "c1".into(),
                tool_name: "codex.command".into(),
                args_json: r#"{"command":"cargo test"}"#.into(),
            }
        );
        assert_eq!(
            parse_codex_notification(
                "item/completed",
                &json!({"item": {"id": "c1", "type": "commandExecution", "status": "completed", "exitCode": 0, "aggregatedOutput": "ok"}})
            ),
            CodexEvent::ToolCompleted {
                call_id: "c1".into(),
                summary: "ok".into(),
                is_err: false,
            }
        );
        assert_eq!(
            parse_codex_notification(
                "turn/completed",
                &json!({"turn": {"id": "t1", "status": "interrupted"}})
            ),
            CodexEvent::TurnCompleted {
                status: "interrupted".into(),
                error_message: None,
            }
        );
        assert_eq!(
            parse_codex_notification("item/futureEvent/v2", &json!({})),
            CodexEvent::Ignore
        );

        let approval = parse_codex_approval_request(
            "item/commandExecution/requestApproval",
            &json!({"command": "git status", "reason": "Inspect repo"}),
        )
        .unwrap();
        assert_eq!(approval.0, "codex.command");
        assert_eq!(approval.1, "git status");
        assert_eq!(
            codex_approval_decision_payload(DecisionDto::Approve),
            json!({"decision": "accept"})
        );
        assert_eq!(
            codex_approval_decision_payload(DecisionDto::Deny),
            json!({"decision": "decline"})
        );
        assert_eq!(
            codex_approval_decision_payload(DecisionDto::Stop),
            json!({"decision": "cancel"})
        );
    }
}
