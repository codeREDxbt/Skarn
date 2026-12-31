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
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use skarn_protocol::{
    AgentPhase, AgentStateDto, AgentTurnDoneDto, ApprovalDto, ApprovalId, ApprovalNeededDto,
    ChatDeltaDto, DecisionDto, FrontendEvent, MessageId, PlaneCapabilities, PlaneDescriptor,
    PlaneId, PlaneKind, PlaneLaunchStage, PlaneUsageSnapshotDto, PlaneUsageStatus,
    ProtocolErrorDto, RequestId, SessionId, ToolCallStartedDto, ToolResultDto, TurnId,
    UsageGroupDto, UsageWindowDto,
};
use tokio::io::BufReader;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use crate::cli_process::{
    canonical_cwd_path, canonical_cwd_string, find_executable, finish_stderr_drain,
    looks_like_auth_error, parse_jsonrpc_frame, read_bounded_line, resolve_override_executable,
    sanitize_diagnostic_text, spawn_stderr_drain, user_local_cli_fallback_paths, write_json_line,
    BoundedLine, JsonRpcFrame, ManagedChild, StderrRing, CANCEL_GRACE_WINDOW, MAX_STDIO_LINE_BYTES,
};
use crate::plane::{
    emit_launch_state, ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest,
};
use crate::plane_usage::{
    classify_window_kind, format_credits_label, now_epoch_secs, parse_timestamp_epoch_secs,
    window_short_label, window_sort_rank, USAGE_CACHE_TTL, USAGE_PROBE_TIMEOUT,
};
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
    /// Shared user-configured executable path override (set from `settings.plane_binaries`).
    pub user_override: Arc<Mutex<Option<String>>>,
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
            extra_fallbacks: user_local_cli_fallback_paths("codex"),
            fixed_executable: None,
            fixed_env: Vec::new(),
            user_override: Arc::new(Mutex::new(None)),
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
        let override_raw = self
            .user_override
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(raw) = override_raw {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return resolve_override_executable(trimmed);
            }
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
            steering: false,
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
    pending_rate_limits_ids: BTreeSet<u64>,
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
    last_usage: Mutex<Option<PlaneUsageSnapshotDto>>,
    last_refresh_at: Mutex<Option<std::time::Instant>>,
    refresh_in_flight: Mutex<bool>,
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
                last_usage: Mutex::new(None),
                last_refresh_at: Mutex::new(None),
                refresh_in_flight: Mutex::new(false),
            }),
        }
    }

    pub fn codex() -> Self {
        Self::new(CodexAppServerSpec::codex())
    }
}

fn record_codex_usage(
    shared: &CodexShared,
    plane_id: &PlaneId,
    log: &crate::state::EventLog,
    params: &Value,
) {
    if let Some(snapshot) = parse_codex_rate_limits(plane_id, params, now_epoch_secs()) {
        *shared.last_usage.lock().unwrap_or_else(|p| p.into_inner()) = Some(snapshot.clone());
        *shared
            .last_refresh_at
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
    }
}

/// Parse Codex `account/rateLimits/updated` notification or `account/rateLimits/read` result.
///
/// Classifies `primary` and `secondary` strictly by `windowDurationMins` (`300` -> `FiveHour`,
/// `10080` -> `Weekly`, fallback `Other`). Never assumes `primary == 5h`.
pub fn parse_codex_rate_limits(
    plane_id: &PlaneId,
    params: &Value,
    updated_at_epoch_secs: i64,
) -> Option<PlaneUsageSnapshotDto> {
    let root = params.get("rateLimits").unwrap_or(params);
    let obj = root.as_object()?;

    let mut windows = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(win_obj) = obj.get(key).and_then(Value::as_object) else {
            continue;
        };
        let duration_mins = win_obj
            .get("windowDurationMins")
            .or_else(|| win_obj.get("window_duration_mins"))
            .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)))
            .map(|m| m.min(u32::MAX as u64) as u32);
        let used_percent = win_obj
            .get("usedPercent")
            .or_else(|| win_obj.get("used_percent"))
            .and_then(Value::as_f64);
        let Some(used) = used_percent.filter(|n| n.is_finite()) else {
            continue;
        };
        let kind = classify_window_kind(duration_mins.unwrap_or(0));
        let label = window_short_label(kind);
        let remaining_percent = (100.0 - used as f32).clamp(0.0, 100.0);
        let resets_at = win_obj
            .get("resetsAt")
            .or_else(|| win_obj.get("resets_at"))
            .and_then(parse_timestamp_epoch_secs);
        windows.push(UsageWindowDto::new(
            kind,
            label,
            remaining_percent,
            resets_at,
            None,
        ));
    }

    windows.sort_by_key(|w| window_sort_rank(w.kind));

    let credits_label = obj.get("credits").and_then(format_credits_label);
    let plan_label = obj
        .get("planType")
        .or_else(|| obj.get("plan_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if windows.is_empty() && credits_label.is_none() && plan_label.is_none() {
        return None;
    }

    let groups = if windows.is_empty() {
        Vec::new()
    } else {
        vec![UsageGroupDto {
            name: None,
            windows,
        }]
    };

    Some(PlaneUsageSnapshotDto {
        plane_id: plane_id.clone(),
        status: PlaneUsageStatus::Available,
        groups,
        credits_label,
        plan_label,
        updated_at_epoch_secs: Some(updated_at_epoch_secs),
        note: None,
    })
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
        let resolved = self.spec.resolve_executable();
        let auth_state = if resolved.is_some() {
            skarn_protocol::PlaneAuthState::Unknown
        } else {
            skarn_protocol::PlaneAuthState::NotInstalled
        };
        PlaneDescriptor {
            id: self.spec.id.clone(),
            kind: self.spec.kind,
            display_name: self.spec.display_name.clone(),
            capabilities: CodexAppServerSpec::capabilities(),
            available: resolved.is_some(),
            resolved_path: resolved.as_deref().map(skarn_fs::display_path),
            auth_state,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        }
    }

    fn set_executable_override(&self, path: Option<String>) {
        let cleaned = path.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        *self
            .spec
            .user_override
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = cleaned;
    }

    fn configured_override(&self) -> Option<String> {
        self.spec
            .user_override
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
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
                    "{} CLI is not installed or the configured binary path was not found. \
                     Open Settings → Providers to install or configure a path, then retry.",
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
        let spec_for_usage = spec.clone();
        let cwd_for_usage = workspace_root.clone();
        let shared = Arc::clone(&self.shared);
        let engine_clone = Arc::clone(engine);
        let log = request.log;
        let request_id = request.request_id;
        let session_id = request.payload.session_id;
        let prompt = request.payload.prompt;
        let model_id = request
            .payload
            .model_id
            .as_deref()
            .and_then(sanitize_codex_model_arg);
        let mode = request.payload.mode;
        let live_mode = engine.live_permission_mode_handle();
        let reasoning_effort = request
            .payload
            .reasoning_effort
            .as_deref()
            .and_then(sanitize_codex_effort_arg);

        crate::async_rt::spawn(async move {
            let (outcome, reusable_conn) = run_codex_turn(CodexTurnCtx {
                spec,
                executable,
                cwd: workspace_root,
                prompt,
                model_id,
                mode,
                live_mode,
                reasoning_effort,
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

            let was_completed = outcome.completed;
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
            // Post-turn TTL-gated usage refresh for Codex (cooldown >= USAGE_CACHE_TTL).
            if was_completed {
                spawn_codex_usage_refresh(spec_for_usage, shared, log, false, Some(cwd_for_usage));
            }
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
                // Never block the GPUI UI thread on subprocess teardown.
                drop(crate::async_rt::spawn(conn.close()));
            }
        }
    }

    fn close_all_sessions(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        let conns: Vec<CodexSessionConn> = {
            let mut guard = self
                .shared
                .sessions
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *guard).into_values().collect()
        };
        Box::pin(async move {
            for conn in conns {
                conn.close().await;
            }
        })
    }

    fn usage_snapshot(&self) -> PlaneUsageSnapshotDto {
        self.shared
            .last_usage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_else(|| {
                PlaneUsageSnapshotDto::unavailable(
                    self.spec.id.clone(),
                    "No Codex usage data yet · click Refresh",
                )
            })
    }

    fn refresh_usage(
        &self,
        log: Arc<crate::state::EventLog>,
        force: bool,
        workspace_root: Option<PathBuf>,
    ) {
        spawn_codex_usage_refresh(
            self.spec.clone(),
            Arc::clone(&self.shared),
            log,
            force,
            workspace_root,
        );
    }
}

fn take_idle_codex_session<T>(sessions: &Mutex<BTreeMap<SessionId, T>>) -> Option<(SessionId, T)> {
    sessions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .pop_first()
}

fn spawn_codex_usage_refresh(
    spec: CodexAppServerSpec,
    shared: Arc<CodexShared>,
    log: Arc<crate::state::EventLog>,
    force: bool,
    workspace_root: Option<PathBuf>,
) {
    if !force {
        let fresh = shared
            .last_refresh_at
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some_and(|at| at.elapsed() < USAGE_CACHE_TTL);
        if fresh {
            let snapshot = shared
                .last_usage
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
                .unwrap_or_else(|| {
                    PlaneUsageSnapshotDto::unavailable(
                        spec.id.clone(),
                        "No usage data yet · click Refresh",
                    )
                });
            log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
            return;
        }
    }

    // If a Codex turn is actively running, avoid spawning a duplicate app-server;
    // the live turn already listens passively to `account/rateLimits/updated`.
    let turn_active = !shared
        .cancels
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .is_empty();
    if turn_active {
        let snapshot = shared
            .last_usage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_else(|| {
                PlaneUsageSnapshotDto::unavailable(
                    spec.id.clone(),
                    "No usage data yet · click Refresh",
                )
            });
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
        return;
    }

    {
        let mut in_flight = shared
            .refresh_in_flight
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if *in_flight {
            return;
        }
        *in_flight = true;
    }

    let idle_conn = take_idle_codex_session(&shared.sessions);

    crate::async_rt::spawn(async move {
        let outcome = probe_codex_rate_limits(&spec, &shared, idle_conn, workspace_root).await;
        *shared
            .refresh_in_flight
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = false;

        if let Some((sid, conn)) = outcome.reusable_conn {
            let mut sessions = shared.sessions.lock().unwrap_or_else(|p| p.into_inner());
            sessions.entry(sid).or_insert(conn);
        }

        let snapshot = match outcome.snapshot {
            Some(snap) => {
                *shared.last_usage.lock().unwrap_or_else(|p| p.into_inner()) = Some(snap.clone());
                *shared
                    .last_refresh_at
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
                snap
            }
            None => {
                *shared
                    .last_refresh_at
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
                outcome.error_snapshot.unwrap_or_else(|| {
                    shared
                        .last_usage
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone()
                        .unwrap_or_else(|| {
                            PlaneUsageSnapshotDto::unavailable(
                                spec.id.clone(),
                                "Rate limits unavailable",
                            )
                        })
                })
            }
        };
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
    });
}

struct CodexProbeOutcome {
    snapshot: Option<PlaneUsageSnapshotDto>,
    error_snapshot: Option<PlaneUsageSnapshotDto>,
    reusable_conn: Option<(SessionId, CodexSessionConn)>,
}

async fn read_rate_limits_from_conn(
    conn: &mut CodexSessionConn,
    spec: &CodexAppServerSpec,
    buf: &mut Vec<u8>,
) -> Result<Option<PlaneUsageSnapshotDto>, ProtocolErrorDto> {
    let rpc_id = conn.next_id();
    let req = json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "method": "account/rateLimits/read",
        "params": {}
    });
    write_json_line(&mut conn.stdin, &req)
        .await
        .map_err(|err| {
            ProtocolErrorDto::new(
                "codex_io_error",
                format!("Failed sending account/rateLimits/read: {err}"),
                false,
            )
        })?;

    let deadline = tokio::time::Instant::now() + USAGE_PROBE_TIMEOUT;
    let mut notif_snapshot: Option<PlaneUsageSnapshotDto> = None;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(notif_snapshot);
        }
        let line_res = tokio::time::timeout(
            remaining,
            read_bounded_line(&mut conn.stdout, buf, MAX_STDIO_LINE_BYTES),
        )
        .await;
        match line_res {
            Err(_) => return Ok(notif_snapshot),
            Ok(Ok(BoundedLine::Eof)) => {
                let stderr = conn.stderr_ring.snapshot_sanitized();
                if looks_like_auth_error(&stderr) {
                    return Err(codex_error_dto(spec, -32000, &stderr));
                }
                return Ok(notif_snapshot);
            }
            Ok(Ok(BoundedLine::TooLong(_))) => continue,
            Ok(Ok(BoundedLine::Line(line))) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = parse_jsonrpc_frame(trimmed) else {
                    continue;
                };
                match frame {
                    JsonRpcFrame::Notification { method, params } => {
                        if method == "account/rateLimits/updated" {
                            if let Some(snap) =
                                parse_codex_rate_limits(&spec.id, &params, now_epoch_secs())
                            {
                                notif_snapshot = Some(snap);
                            }
                        }
                    }
                    JsonRpcFrame::Response { id, result, error } if id.as_u64() == Some(rpc_id) => {
                        if let Some(err) = error {
                            if err.code == -32601 {
                                return Ok(notif_snapshot);
                            }
                            return Err(codex_error_dto(spec, err.code, &err.message));
                        }
                        if let Some(res) = result {
                            if let Some(snap) =
                                parse_codex_rate_limits(&spec.id, &res, now_epoch_secs())
                            {
                                return Ok(Some(snap));
                            }
                        }
                        return Ok(notif_snapshot);
                    }
                    _ => {}
                }
            }
            Ok(Err(err)) => {
                return Err(ProtocolErrorDto::new(
                    "codex_io_error",
                    format!("Error reading Codex rate limits: {err}"),
                    false,
                ));
            }
        }
    }
}

async fn probe_codex_rate_limits(
    spec: &CodexAppServerSpec,
    _shared: &CodexShared,
    idle_conn: Option<(SessionId, CodexSessionConn)>,
    workspace_root: Option<PathBuf>,
) -> CodexProbeOutcome {
    let mut buf = Vec::new();
    // 1. Reuse an idle live app-server connection if healthy.
    if let Some((sid, mut conn)) = idle_conn {
        let healthy = matches!(conn.child.try_wait(), Ok(None));
        if healthy {
            match read_rate_limits_from_conn(&mut conn, spec, &mut buf).await {
                Ok(snap) => {
                    return CodexProbeOutcome {
                        snapshot: snap,
                        error_snapshot: None,
                        reusable_conn: Some((sid, conn)),
                    };
                }
                Err(err) => {
                    let is_auth = err.is_auth_error;
                    conn.close().await;
                    if is_auth {
                        return CodexProbeOutcome {
                            snapshot: None,
                            error_snapshot: Some(PlaneUsageSnapshotDto {
                                plane_id: spec.id.clone(),
                                status: PlaneUsageStatus::AuthRequired,
                                groups: Vec::new(),
                                credits_label: None,
                                plan_label: None,
                                updated_at_epoch_secs: Some(now_epoch_secs()),
                                note: Some("Run `codex login` to view quota".to_owned()),
                            }),
                            reusable_conn: None,
                        };
                    }
                }
            }
        } else {
            conn.close().await;
        }
    }

    // 2. Otherwise run a bounded short-lived probe: initialize -> initialized -> account/rateLimits/read.
    let Some(executable) = spec.resolve_executable() else {
        return CodexProbeOutcome {
            snapshot: None,
            error_snapshot: Some(PlaneUsageSnapshotDto::unavailable(
                spec.id.clone(),
                "Codex CLI not found on PATH",
            )),
            reusable_conn: None,
        };
    };
    let cwd = workspace_root
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let env_refs: Vec<(&str, &str)> = spec
        .fixed_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut child = match ManagedChild::spawn(
        &executable,
        &spec.base_args,
        &canonical_cwd_path(&cwd),
        &env_refs,
        true,
    ) {
        Ok(c) => c,
        Err(err) => {
            return CodexProbeOutcome {
                snapshot: None,
                error_snapshot: Some(PlaneUsageSnapshotDto {
                    plane_id: spec.id.clone(),
                    status: PlaneUsageStatus::Error,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: Some(now_epoch_secs()),
                    note: Some(sanitize_diagnostic_text(&format!(
                        "Failed to start Codex probe: {err}"
                    ))),
                }),
                reusable_conn: None,
            };
        }
    };
    let (Some(stdin), Some(stdout)) = (child.take_stdin(), child.take_stdout()) else {
        child.terminate_tree().await;
        return CodexProbeOutcome {
            snapshot: None,
            error_snapshot: Some(PlaneUsageSnapshotDto::unavailable(
                spec.id.clone(),
                "Codex stdio pipes unavailable",
            )),
            reusable_conn: None,
        };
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
        cwd: canonical_cwd_string(&cwd),
        next_rpc_id: 1,
        pending_rate_limits_ids: BTreeSet::new(),
    };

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
    if write_json_line(&mut conn.stdin, &init_req).await.is_err() {
        conn.close().await;
        return CodexProbeOutcome {
            snapshot: None,
            error_snapshot: None,
            reusable_conn: None,
        };
    }
    let init_res = tokio::time::timeout(
        USAGE_PROBE_TIMEOUT,
        wait_rpc_response(&mut conn, spec, init_id, &mut buf, None, None),
    )
    .await;
    if !matches!(init_res, Ok(Ok(_))) {
        let is_auth = matches!(init_res, Ok(Err(ref e)) if e.is_auth_error);
        conn.close().await;
        return CodexProbeOutcome {
            snapshot: None,
            error_snapshot: if is_auth {
                Some(PlaneUsageSnapshotDto {
                    plane_id: spec.id.clone(),
                    status: PlaneUsageStatus::AuthRequired,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: Some(now_epoch_secs()),
                    note: Some("Run `codex login` to view quota".to_owned()),
                })
            } else {
                None
            },
            reusable_conn: None,
        };
    }
    let _ = write_json_line(
        &mut conn.stdin,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )
    .await;

    let res = read_rate_limits_from_conn(&mut conn, spec, &mut buf).await;
    conn.close().await;
    match res {
        Ok(snap) => CodexProbeOutcome {
            snapshot: snap,
            error_snapshot: None,
            reusable_conn: None,
        },
        Err(err) if err.is_auth_error => CodexProbeOutcome {
            snapshot: None,
            error_snapshot: Some(PlaneUsageSnapshotDto {
                plane_id: spec.id.clone(),
                status: PlaneUsageStatus::AuthRequired,
                groups: Vec::new(),
                credits_label: None,
                plan_label: None,
                updated_at_epoch_secs: Some(now_epoch_secs()),
                note: Some("Run `codex login` to view quota".to_owned()),
            }),
            reusable_conn: None,
        },
        Err(_) => CodexProbeOutcome {
            snapshot: None,
            error_snapshot: None,
            reusable_conn: None,
        },
    }
}

fn sanitize_codex_model_arg(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "default" {
        return None;
    }
    let leaf = lower.rsplit_once('/').map(|(_, l)| l).unwrap_or(&lower);
    if leaf.starts_with("gpt")
        || leaf.starts_with("codex")
        || leaf.starts_with("o1")
        || leaf.starts_with("o3")
        || leaf.starts_with("o4")
        || leaf.starts_with("o5")
        || leaf.starts_with("computer-use")
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Sanitize a Codex App Server `turn/start` `effort` override (non-empty token
/// advertised by `model/list` `supportedReasoningEfforts`, e.g. `low`, `high`,
/// `xhigh`, `max`, `ultra`, `persistent`).
fn sanitize_codex_effort_arg(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return None;
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphanumeric() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn build_codex_turn_start_params(
    thread_id: &str,
    prompt: &str,
    approval_policy: &str,
    model_id: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Value {
    let mut turn_params = json!({
        "threadId": thread_id,
        "input": [{ "type": "text", "text": prompt }],
        "approvalPolicy": approval_policy,
    });
    if let Some(obj) = turn_params.as_object_mut() {
        if let Some(model) = model_id.and_then(sanitize_codex_model_arg) {
            obj.insert("model".to_owned(), json!(model));
        }
        if let Some(effort) = reasoning_effort.and_then(sanitize_codex_effort_arg) {
            obj.insert("effort".to_owned(), json!(effort));
        }
    }
    turn_params
}

/// Map Skarn's permission mode onto Codex App Server `(approvalPolicy, sandbox)`.
pub fn codex_permission_params(mode: skarn_protocol::AgentModeDto) -> (&'static str, &'static str) {
    match mode {
        skarn_protocol::AgentModeDto::ReadOnly => ("on-request", "read-only"),
        skarn_protocol::AgentModeDto::Review => ("on-request", "workspace-write"),
        skarn_protocol::AgentModeDto::Auto => ("on-request", "workspace-write"),
        skarn_protocol::AgentModeDto::Autopilot => ("never", "danger-full-access"),
    }
}

fn effective_codex_mode(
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

struct CodexTurnCtx {
    spec: CodexAppServerSpec,
    executable: PathBuf,
    cwd: PathBuf,
    prompt: String,
    model_id: Option<String>,
    mode: skarn_protocol::AgentModeDto,
    live_mode: Arc<std::sync::atomic::AtomicU8>,
    reasoning_effort: Option<String>,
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

enum CodexConnResult {
    Ready {
        conn: Box<CodexSessionConn>,
        was_cold: bool,
    },
    Cancelled,
    Failed(ProtocolErrorDto),
}

async fn ensure_codex_conn(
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

async fn wait_rpc_response(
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

async fn run_codex_turn(mut ctx: CodexTurnCtx) -> (CodexTurnOutcome, Option<CodexSessionConn>) {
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

/// Insert clean paragraph breaks when Codex emits distinct `agentMessage`
/// items (or resumes prose after tool execution) inside one turn so replies
/// never fuse sentences together like `"PDFs.I found..."`.
fn separator_between_codex_messages(existing: &str, next: &str, new_item: bool) -> &'static str {
    if !new_item || existing.trim().is_empty() || next.is_empty() {
        return "";
    }
    if existing.ends_with("\n\n") || next.starts_with('\n') {
        ""
    } else if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    }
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
    RateLimitsUpdated(Value),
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
        "account/rateLimits/updated" => CodexEvent::RateLimitsUpdated(params.clone()),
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
    fn usage_refresh_takes_idle_session_without_deadlocking() {
        let id = SessionId::new("sess-idle").unwrap();
        let sessions = Mutex::new(BTreeMap::from([(id.clone(), ())]));
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let entry = take_idle_codex_session(&sessions);
            tx.send((entry, sessions.into_inner().unwrap())).unwrap();
        });

        let (entry, remaining) = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("idle session removal did not complete");
        worker.join().unwrap();
        assert_eq!(entry, Some((id, ())));
        assert!(remaining.is_empty());
    }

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

    #[test]
    fn codex_rate_limits_parser_classifies_by_duration_and_handles_weekly_only() {
        let pid = PlaneId::codex_app_server();
        // Both 5h (300m) and 7d (10080m), deliberately putting weekly in `primary`!
        let swapped = json!({
            "rateLimits": {
                "primary": { "windowDurationMins": 10080, "usedPercent": 9.0, "resetsAt": 1767400000 },
                "secondary": { "windowDurationMins": 300, "usedPercent": 18.0, "resetsAt": 1766920800 },
                "credits": { "balance": "120.5" },
                "planType": "pro"
            }
        });
        let snap = parse_codex_rate_limits(&pid, &swapped, 1_766_910_000).unwrap();
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.plan_label.as_deref(), Some("pro"));
        assert_eq!(snap.credits_label.as_deref(), Some("120.5"));
        assert_eq!(snap.groups.len(), 1);
        let windows = &snap.groups[0].windows;
        assert_eq!(windows.len(), 2);
        // Sorted 5h first, weekly second, strictly classified by windowDurationMins.
        assert_eq!(windows[0].kind, skarn_protocol::UsageWindowKind::FiveHour);
        assert_eq!(windows[0].label, "5h");
        assert!((windows[0].remaining_percent - 82.0).abs() < 0.01);
        assert_eq!(windows[1].kind, skarn_protocol::UsageWindowKind::Weekly);
        assert_eq!(windows[1].label, "7d");
        assert!((windows[1].remaining_percent - 91.0).abs() < 0.01);

        // Weekly-only ChatGPT Plus shape (`primary` is 10080m, `secondary` is null).
        let weekly_only = json!({
            "rateLimits": {
                "primary": { "windowDurationMins": 10080, "usedPercent": 86.0, "resetsAt": 1767400000 },
                "secondary": null,
                "credits": { "unlimited": true },
                "planType": "plus"
            }
        });
        let snap2 = parse_codex_rate_limits(&pid, &weekly_only, 1_766_910_000).unwrap();
        assert_eq!(snap2.groups[0].windows.len(), 1);
        assert_eq!(
            snap2.groups[0].windows[0].kind,
            skarn_protocol::UsageWindowKind::Weekly
        );
        assert!((snap2.groups[0].windows[0].remaining_percent - 14.0).abs() < 0.01);
        assert_eq!(snap2.credits_label.as_deref(), Some("Unlimited"));

        // Over-100% usedPercent clamps remaining to 0.0.
        let clamped = json!({
            "primary": { "windowDurationMins": 300, "usedPercent": 125.0 }
        });
        let snap3 = parse_codex_rate_limits(&pid, &clamped, 10).unwrap();
        assert_eq!(snap3.groups[0].windows[0].remaining_percent, 0.0);

        // Notification parser wraps `account/rateLimits/updated`.
        assert!(matches!(
            parse_codex_notification("account/rateLimits/updated", &weekly_only),
            CodexEvent::RateLimitsUpdated(_)
        ));
    }

    #[test]
    fn codex_permission_params_maps_review_auto_autopilot() {
        assert_eq!(
            codex_permission_params(skarn_protocol::AgentModeDto::ReadOnly),
            ("on-request", "read-only")
        );
        assert_eq!(
            codex_permission_params(skarn_protocol::AgentModeDto::Review),
            ("on-request", "workspace-write")
        );
        assert_eq!(
            codex_permission_params(skarn_protocol::AgentModeDto::Auto),
            ("on-request", "workspace-write")
        );
        assert_eq!(
            codex_permission_params(skarn_protocol::AgentModeDto::Autopilot),
            ("never", "danger-full-access")
        );
    }

    #[test]
    fn sanitize_codex_model_arg_blocks_invalid_and_cross_plane_ids() {
        assert_eq!(
            sanitize_codex_model_arg("gpt-5.4").as_deref(),
            Some("gpt-5.4")
        );
        assert_eq!(
            sanitize_codex_model_arg("o3-mini").as_deref(),
            Some("o3-mini")
        );
        assert_eq!(
            sanitize_codex_model_arg("openai/gpt-5.4-mini").as_deref(),
            Some("openai/gpt-5.4-mini")
        );
        assert_eq!(sanitize_codex_model_arg("default"), None);
        assert_eq!(sanitize_codex_model_arg("--model"), None);
        assert_eq!(sanitize_codex_model_arg("claude-sonnet-4-6"), None);
        assert_eq!(sanitize_codex_model_arg("nvidia/nemotron-4-340b"), None);
    }

    #[test]
    fn codex_turn_start_params_forwards_sanitized_effort() {
        for effort in [
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "persistent",
        ] {
            let params = build_codex_turn_start_params(
                "thread-1",
                "hi",
                "on-request",
                Some("gpt-6.3-astra"),
                Some(effort),
            );
            assert_eq!(
                params.get("model").and_then(Value::as_str),
                Some("gpt-6.3-astra")
            );
            assert_eq!(params.get("effort").and_then(Value::as_str), Some(effort));
        }

        for invalid in ["", "   ", "--effort", "high depth", "high\nfoo"] {
            let params = build_codex_turn_start_params(
                "thread-1",
                "hi",
                "on-request",
                Some("gpt-6.3-astra"),
                Some(invalid),
            );
            assert!(
                params.get("effort").is_none(),
                "invalid Codex effort {invalid:?} must be omitted"
            );
        }

        let params_none = build_codex_turn_start_params(
            "thread-1",
            "hi",
            "on-request",
            Some("gpt-6.3-astra"),
            None,
        );
        assert!(params_none.get("effort").is_none());
    }

    #[test]
    fn separator_between_codex_messages_inserts_paragraph_breaks_across_items() {
        assert_eq!(
            separator_between_codex_messages("verify the updated PDFs.", "I found seven.", true),
            "\n\n"
        );
        assert_eq!(
            separator_between_codex_messages("verify the updated PDFs.\n", "I found seven.", true),
            "\n"
        );
        assert_eq!(
            separator_between_codex_messages(
                "verify the updated PDFs.\n\n",
                "I found seven.",
                true
            ),
            ""
        );
        assert_eq!(
            separator_between_codex_messages("verify the updated PDFs.", "\nI found seven.", true),
            ""
        );
        assert_eq!(
            separator_between_codex_messages("", "First message.", true),
            ""
        );
        assert_eq!(
            separator_between_codex_messages("Streaming", " chunk", false),
            ""
        );
    }
}
