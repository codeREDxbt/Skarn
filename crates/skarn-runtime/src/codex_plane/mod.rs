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

use skarn_protocol::{
    AgentTurnDoneDto, ApprovalId, DecisionDto, FrontendEvent, PlaneCapabilities, PlaneDescriptor,
    PlaneId, PlaneKind, PlaneUsageSnapshotDto, ProtocolErrorDto, RequestId, SessionId, TurnId,
};
use tokio::io::BufReader;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use crate::cli_process::{
    find_executable, finish_stderr_drain, resolve_override_executable,
    user_local_cli_fallback_paths, ManagedChild, StderrRing,
};
use crate::plane::{ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest};
use crate::sessions::SessionEngine;

mod conn;
mod protocol;
#[cfg(test)]
mod tests;
mod turn;
mod usage;

#[cfg(test)]
pub(crate) use self::protocol::{
    codex_approval_decision_payload, codex_permission_params, parse_codex_approval_request,
    parse_codex_notification, CodexEvent,
};
#[cfg(test)]
pub(crate) use self::usage::parse_codex_rate_limits;

use self::protocol::{sanitize_codex_effort_arg, sanitize_codex_model_arg};
use self::turn::run_codex_turn;
use self::usage::spawn_codex_usage_refresh;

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

pub(super) struct CodexSessionConn {
    pub(super) child: ManagedChild,
    pub(super) stdin: ChildStdin,
    pub(super) stdout: BufReader<ChildStdout>,
    pub(super) stderr_ring: StderrRing,
    pub(super) stderr_task: tokio::task::JoinHandle<()>,
    pub(super) thread_id: String,
    pub(super) cwd: String,
    pub(super) next_rpc_id: u64,
    pub(super) pending_rate_limits_ids: BTreeSet<u64>,
}

impl CodexSessionConn {
    pub(super) fn next_id(&mut self) -> u64 {
        let id = self.next_rpc_id;
        self.next_rpc_id = self.next_rpc_id.saturating_add(1);
        id
    }

    pub(super) fn is_healthy_for(&mut self, cwd: &str) -> bool {
        self.cwd == cwd && matches!(self.child.try_wait(), Ok(None))
    }

    pub(super) async fn close(mut self) {
        drop(self.stdin);
        self.child.terminate_tree().await;
        let _ = finish_stderr_drain(self.stderr_task, &self.stderr_ring).await;
    }
}

pub(super) struct PendingCodexApproval {
    pub(super) request_id: RequestId,
    pub(super) session_id: SessionId,
    pub(super) tx: oneshot::Sender<DecisionDto>,
}

pub(super) struct CodexShared {
    pub(super) sessions: Mutex<BTreeMap<SessionId, CodexSessionConn>>,
    pub(super) cancels: Mutex<BTreeMap<RequestId, watch::Sender<bool>>>,
    pub(super) approvals: Mutex<BTreeMap<ApprovalId, PendingCodexApproval>>,
    pub(super) last_usage: Mutex<Option<PlaneUsageSnapshotDto>>,
    pub(super) last_refresh_at: Mutex<Option<std::time::Instant>>,
    pub(super) refresh_in_flight: Mutex<bool>,
}

pub(super) struct CodexTurnCtx {
    pub(super) spec: CodexAppServerSpec,
    pub(super) executable: PathBuf,
    pub(super) cwd: PathBuf,
    pub(super) prompt: String,
    pub(super) model_id: Option<String>,
    pub(super) mode: skarn_protocol::AgentModeDto,
    pub(super) live_mode: Arc<std::sync::atomic::AtomicU8>,
    pub(super) reasoning_effort: Option<String>,
    pub(super) existing_conn: Option<CodexSessionConn>,
    pub(super) shared: Arc<CodexShared>,
    pub(super) engine: Arc<SessionEngine>,
    pub(super) log: Arc<crate::state::EventLog>,
    pub(super) request_id: RequestId,
    pub(super) session_id: SessionId,
    pub(super) turn_id: TurnId,
    pub(super) cancel_rx: watch::Receiver<bool>,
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

impl Drop for CodexAppServerPlane {
    fn drop(&mut self) {
        let mut sessions = self
            .shared
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let drained = std::mem::take(&mut *sessions);
        drop(sessions);
        drop(drained);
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
