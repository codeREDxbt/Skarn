//! Agent Client Protocol (ACP) v1 JSON-RPC 2.0 over stdio execution plane.
//!
//! Powers:
//! - [`AcpPlaneSpec::antigravity`] (`antigravity_acp` -> `agy acp` / `antigravity-acp`)
//! - [`AcpPlaneSpec::gemini_cli`] (`gemini_cli_acp` -> `gemini --acp`)
//! - [`AcpPlaneSpec::custom`] (`PlaneKind::CustomAcp`) for any local ACP server.
//!
//! Non-negotiable Google Antigravity ToS compliance invariants:
//! - Launches ONLY the unmodified `agy acp` (or `antigravity-acp`) executable
//!   over standard ACP JSON-RPC 2.0 stdio. NEVER wraps `agy -p`.
//! - NEVER reads, scrapes, copies, or proxies `~/.gemini` OAuth tokens or
//!   credential files. `agy acp` owns its own credentials and sign-in flow.
//! - NEVER injects outer system-prompt overrides, synthetic tool definitions,
//!   or replayed cross-model transcripts into ACP turns.
//! - NEVER runs automated/background helper loops (auto-titling, silent retries)
//!   against ACP planes; strictly single-user interactive turns.
//! - Surfaces an actionable non-panicking error on authentication-required
//!   JSON-RPC errors (e.g. `-32000`) telling the user to run `agy acp --login`
//!   (or `agy auth login`) and retry.

mod protocol;
mod session;
mod swarm;
mod turn;
mod usage;

#[cfg(test)]
mod tests;

pub use protocol::{
    acp_error_dto, build_acp_permission_response, parse_acp_permission_request,
    parse_acp_session_update, AcpPermissionOption, AcpUpdateEvent,
};
pub use session::acp_preferred_mode_ids;
pub use swarm::{
    acp_swarm_plan_path, is_swarm_coordination_tool, parse_acp_swarm_plan,
    split_worker_tool_call_id, AcpSwarmPlan, AcpSwarmPlanCache, AcpSwarmPlanGoal,
    AcpSwarmPlanThread,
};
pub use usage::{
    parse_antigravity_acp_meta_usage, parse_antigravity_usage_json, AGY_USAGE_PROBE_TIMEOUT,
    ANTIGRAVITY_ISOLATED_USAGE_NOTE,
};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use skarn_protocol::{
    AgentTurnDoneDto, ApprovalId, DecisionDto, FrontendEvent, PlaneAuthState, PlaneCapabilities,
    PlaneDescriptor, PlaneId, PlaneKind, PlaneUsageSnapshotDto, ProtocolErrorDto, RequestId,
    SessionId, TurnId,
};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use crate::cli_process::{
    agy_fallback_paths, find_executable_candidate, resolve_override_executable,
    user_local_cli_fallback_paths,
};
use crate::plane::{ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest};
use crate::sessions::SessionEngine;

use protocol::sanitize_acp_model_arg;
use session::AcpSessionConn;
use turn::{run_acp_turn, AcpTurnCtx};
use usage::{
    cached_discovery_entry, guard_authenticated_usage_snapshot, isolated_acp_tier_fallback,
    spawn_agy_usage_probe,
};

/// Extensible specification for an ACP v1 JSON-RPC 2.0 stdio execution plane.
#[derive(Clone)]
pub struct AcpPlaneSpec {
    pub id: PlaneId,
    pub kind: PlaneKind,
    pub display_name: String,
    /// Ordered `(executable_name, default_args)` pairs searched on `PATH`.
    pub candidates: Vec<(String, Vec<String>)>,
    /// Optional user-local executable fallback paths (never credential files).
    pub extra_fallbacks: Vec<PathBuf>,
    /// Direct executable override (primarily for hermetic self-reexec tests).
    pub fixed_executable: Option<(PathBuf, Vec<String>)>,
    /// Extra environment variables (used only by hermetic self-reexec tests).
    pub fixed_env: Vec<(String, String)>,
    /// Shared user-configured executable path override (set from `settings.plane_binaries`).
    pub user_override: Arc<Mutex<Option<String>>>,
    /// Actionable native CLI sign-in guidance surfaced on `-32000` / auth errors.
    pub auth_guidance: String,
}

impl AcpPlaneSpec {
    /// Built-in preset for unmodified Google Antigravity (`agy acp` / `antigravity-acp`).
    pub fn antigravity() -> Self {
        Self {
            id: PlaneId::antigravity_acp(),
            kind: PlaneKind::AntigravityAcp,
            display_name: "Antigravity".to_owned(),
            candidates: vec![
                ("agy".to_owned(), vec!["acp".to_owned()]),
                ("antigravity-acp".to_owned(), Vec::new()),
            ],
            extra_fallbacks: agy_fallback_paths(),
            fixed_executable: None,
            fixed_env: Vec::new(),
            user_override: Arc::new(Mutex::new(None)),
            auth_guidance: "Authentication required for Antigravity. Sign in natively by \
                            running `agy acp --login` (or `agy auth login`) in your terminal, \
                            then retry."
                .to_owned(),
        }
    }

    /// Built-in preset for unmodified Gemini CLI (`gemini --acp`).
    pub fn gemini_cli() -> Self {
        Self {
            id: PlaneId::gemini_cli_acp(),
            kind: PlaneKind::GeminiCliAcp,
            display_name: "Gemini CLI".to_owned(),
            candidates: vec![("gemini".to_owned(), vec!["--acp".to_owned()])],
            extra_fallbacks: user_local_cli_fallback_paths("gemini"),
            fixed_executable: None,
            fixed_env: Vec::new(),
            user_override: Arc::new(Mutex::new(None)),
            auth_guidance: "Authentication required for Gemini CLI. Sign in natively by \
                            running `gemini` in your terminal (or set your own GEMINI_API_KEY), \
                            then retry."
                .to_owned(),
        }
    }

    /// Construct a custom local ACP v1 server specification.
    pub fn custom(
        id: PlaneId,
        display_name: impl Into<String>,
        executable: impl Into<String>,
        args: Vec<String>,
        auth_guidance: impl Into<String>,
    ) -> Self {
        Self {
            id,
            kind: PlaneKind::CustomAcp,
            display_name: display_name.into(),
            candidates: vec![(executable.into(), args)],
            extra_fallbacks: Vec::new(),
            fixed_executable: None,
            fixed_env: Vec::new(),
            user_override: Arc::new(Mutex::new(None)),
            auth_guidance: auth_guidance.into(),
        }
    }

    pub fn resolve_candidate(&self) -> Option<(PathBuf, Vec<String>)> {
        if let Some((ref path, ref args)) = self.fixed_executable {
            return path.is_file().then(|| (path.clone(), args.clone()));
        }
        let override_raw = self
            .user_override
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(raw) = override_raw {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let primary_args = self
                    .candidates
                    .first()
                    .map(|(_, args)| args.clone())
                    .unwrap_or_default();
                return resolve_override_executable(trimmed).map(|path| (path, primary_args));
            }
        }
        let borrowed: Vec<(&str, Vec<&str>)> = self
            .candidates
            .iter()
            .map(|(name, args)| (name.as_str(), args.iter().map(String::as_str).collect()))
            .collect();
        let pairs: Vec<(&str, &[&str])> = borrowed
            .iter()
            .map(|(name, args)| (*name, args.as_slice()))
            .collect();
        find_executable_candidate(&pairs, &self.extra_fallbacks)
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

struct PendingAcpApproval {
    request_id: RequestId,
    session_id: SessionId,
    tx: oneshot::Sender<DecisionDto>,
}

struct AgyUsageState {
    last_snapshot: Option<PlaneUsageSnapshotDto>,
    last_probed_at: Option<std::time::Instant>,
    last_source_fingerprint: Option<String>,
    in_flight: bool,
}

struct AcpShared {
    sessions: Mutex<BTreeMap<SessionId, AcpSessionConn>>,
    cancels: Mutex<BTreeMap<RequestId, watch::Sender<bool>>>,
    approvals: Mutex<BTreeMap<ApprovalId, PendingAcpApproval>>,
    usage: Mutex<AgyUsageState>,
    discovery_cache: Mutex<Option<Arc<crate::plane_discovery::PlaneDiscoveryCache>>>,
    app_data_dir: Mutex<Option<PathBuf>>,
}

/// Execution plane speaking standard ACP v1 JSON-RPC 2.0 over stdio.
pub struct AcpPlane {
    spec: AcpPlaneSpec,
    shared: Arc<AcpShared>,
}

impl AcpPlane {
    pub fn new(spec: AcpPlaneSpec) -> Self {
        Self {
            spec,
            shared: Arc::new(AcpShared {
                sessions: Mutex::new(BTreeMap::new()),
                cancels: Mutex::new(BTreeMap::new()),
                approvals: Mutex::new(BTreeMap::new()),
                usage: Mutex::new(AgyUsageState {
                    last_snapshot: None,
                    last_probed_at: None,
                    last_source_fingerprint: None,
                    in_flight: false,
                }),
                discovery_cache: Mutex::new(None),
                app_data_dir: Mutex::new(None),
            }),
        }
    }

    pub fn antigravity() -> Self {
        Self::new(AcpPlaneSpec::antigravity())
    }

    pub fn gemini_cli() -> Self {
        Self::new(AcpPlaneSpec::gemini_cli())
    }
}

/// Resolve the isolated Antigravity profile args and env pairs for an ACP launch.
/// Returns unchanged `base_args` and `fixed_env` for non-Antigravity planes.
pub(crate) fn resolve_acp_launch_args_and_env(
    spec: &AcpPlaneSpec,
    app_data_dir: Option<&Path>,
    base_args: &[String],
) -> (Vec<String>, Vec<(String, String)>) {
    if spec.kind != PlaneKind::AntigravityAcp {
        return (base_args.to_vec(), spec.fixed_env.clone());
    }
    let Some(root) = app_data_dir else {
        return (base_args.to_vec(), spec.fixed_env.clone());
    };
    let profile = crate::plane_discovery::antigravity_profile_paths(root);
    let _ = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
    let mut args = base_args.to_vec();
    let has_gemini_dir = args
        .iter()
        .any(|a| a == "--gemini-dir" || a == "--gemini_dir");
    if !has_gemini_dir {
        args.extend(crate::plane_discovery::antigravity_acp_profile_args(
            &profile,
        ));
    }
    let env = crate::plane_discovery::merge_env_overrides(
        crate::plane_discovery::antigravity_isolated_env(&profile),
        &spec.fixed_env,
    );
    (args, env)
}

impl Drop for AcpPlane {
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

impl ExecutionPlane for AcpPlane {
    fn descriptor(&self) -> PlaneDescriptor {
        let resolved = self.spec.resolve_candidate().map(|(path, _)| path);
        let (auth_state, models, account_label, slash_commands) = if resolved.is_none() {
            (PlaneAuthState::NotInstalled, Vec::new(), None, Vec::new())
        } else if let Some(cache) = self
            .shared
            .discovery_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            if let Some(entry) = cache.get(&self.spec.id) {
                (
                    entry.auth_state,
                    entry.models,
                    entry.account_label,
                    entry.slash_commands,
                )
            } else {
                (PlaneAuthState::Unknown, Vec::new(), None, Vec::new())
            }
        } else {
            (PlaneAuthState::Unknown, Vec::new(), None, Vec::new())
        };
        PlaneDescriptor {
            id: self.spec.id.clone(),
            kind: self.spec.kind,
            display_name: self.spec.display_name.clone(),
            capabilities: AcpPlaneSpec::capabilities(),
            available: resolved.is_some(),
            resolved_path: resolved.as_deref().map(skarn_fs::display_path),
            auth_state,
            models,
            account_label,
            slash_commands,
        }
    }

    fn set_discovery_cache(&self, cache: Arc<crate::plane_discovery::PlaneDiscoveryCache>) {
        *self
            .shared
            .discovery_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(cache);
    }

    fn configure_usage_cache_dir(&self, app_data_dir: &std::path::Path) {
        *self
            .shared
            .app_data_dir
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(app_data_dir.to_path_buf());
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
        let Some((executable, base_args)) = self.spec.resolve_candidate() else {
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
        let spec_for_usage = self.spec.clone();
        let shared = Arc::clone(&self.shared);
        let cwd_for_usage = workspace_root.clone();
        let engine_clone = Arc::clone(engine);
        let log = request.log;
        let request_id = request.request_id;
        let session_id = request.payload.session_id;
        let prompt = request.payload.prompt;
        let model_id = request
            .payload
            .model_id
            .as_deref()
            .and_then(|raw| sanitize_acp_model_arg(self.spec.kind, raw));
        let mode = request.payload.mode;
        let live_mode = engine.live_permission_mode_handle();

        crate::async_rt::spawn(async move {
            let (outcome, reusable_conn) = run_acp_turn(AcpTurnCtx {
                spec,
                executable,
                base_args,
                cwd: workspace_root,
                prompt,
                model_id,
                mode,
                live_mode,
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
            // Post-turn settle usage probe for Antigravity (TTL >= 60s).
            if was_completed && spec_for_usage.kind == PlaneKind::AntigravityAcp {
                spawn_agy_usage_probe(spec_for_usage, shared, log, false, Some(cwd_for_usage));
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
                "The ACP permission request is no longer active.",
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
                "Permission response does not match the active ACP turn.",
                false,
            ));
        }
        pending.tx.send(request.decision).map_err(|_| {
            ProtocolErrorDto::new(
                "approval_expired",
                "The ACP permission waiter already closed.",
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
                handle.spawn(conn.close_gracefully());
            } else {
                // Never block the GPUI UI thread on subprocess teardown.
                drop(crate::async_rt::spawn(conn.close_gracefully()));
            }
        }
    }

    fn close_all_sessions(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        let conns: Vec<AcpSessionConn> = {
            let mut guard = self
                .shared
                .sessions
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *guard).into_values().collect()
        };
        Box::pin(async move {
            for conn in conns {
                conn.close_gracefully().await;
            }
        })
    }

    fn usage_snapshot(&self) -> PlaneUsageSnapshotDto {
        if self.spec.kind != PlaneKind::AntigravityAcp {
            return PlaneUsageSnapshotDto::unsupported(
                self.spec.id.clone(),
                "API key / external quota",
            );
        }
        let cached = self
            .shared
            .usage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last_snapshot
            .clone();
        if let Some(snap) = cached {
            return guard_authenticated_usage_snapshot(&self.shared, &self.spec.id, snap);
        }
        if let Some(entry) = cached_discovery_entry(&self.shared, &self.spec.id) {
            if entry.auth_state == PlaneAuthState::Authenticated {
                return isolated_acp_tier_fallback(&self.spec.id, entry.account_label, None);
            }
        }
        PlaneUsageSnapshotDto::unavailable(
            self.spec.id.clone(),
            "No usage data yet · click Refresh",
        )
    }

    fn refresh_usage(
        &self,
        log: Arc<crate::state::EventLog>,
        force: bool,
        workspace_root: Option<PathBuf>,
    ) {
        if self.spec.kind != PlaneKind::AntigravityAcp {
            log.record(
                FrontendEvent::PlaneUsageUpdated {
                    snapshot: self.usage_snapshot(),
                },
                None,
            );
            return;
        }
        spawn_agy_usage_probe(
            self.spec.clone(),
            Arc::clone(&self.shared),
            log,
            force,
            workspace_root,
        );
    }
}
