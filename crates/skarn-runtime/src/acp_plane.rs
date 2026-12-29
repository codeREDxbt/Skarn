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

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use skarn_protocol::{
    AgentPhase, AgentStateDto, AgentTurnDoneDto, ApprovalDto, ApprovalId, ApprovalNeededDto,
    ChatDeltaDto, DecisionDto, FrontendEvent, MessageId, PlaneAuthState, PlaneCapabilities,
    PlaneDescriptor, PlaneId, PlaneKind, PlaneLaunchStage, PlaneUsageSnapshotDto, PlaneUsageStatus,
    ProtocolErrorDto, RequestId, SessionId, ToolCallStartedDto, ToolResultDto, TurnId,
    UsageGroupDto, UsageWindowDto,
};
use tokio::io::BufReader;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use crate::cli_process::{
    agy_fallback_paths, canonical_cwd_path, canonical_cwd_string, find_executable_candidate,
    finish_stderr_drain, looks_like_auth_error, parse_jsonrpc_frame, read_bounded_line,
    resolve_override_executable, run_bounded_cli_probe, sanitize_diagnostic_text,
    spawn_stderr_drain, user_local_cli_fallback_paths, write_json_line, BoundedLine, JsonRpcFrame,
    ManagedChild, StderrRing, CANCEL_GRACE_WINDOW, MAX_STDIO_LINE_BYTES,
};
use crate::plane::{
    emit_launch_state, ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest,
};
use crate::plane_usage::{
    classify_window_name, format_credits_label, now_epoch_secs, parse_timestamp_epoch_secs,
    window_short_label, window_sort_rank, MAX_USAGE_PROBE_BYTES, USAGE_CACHE_TTL,
    USAGE_PROBE_TIMEOUT,
};
use crate::sessions::SessionEngine;

/// Grace period for `session/close` before terminating the child process tree.
const SESSION_CLOSE_GRACE: Duration = Duration::from_millis(250);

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

/// Option offered by an ACP `session/request_permission` prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

struct AcpSessionConn {
    child: ManagedChild,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr_ring: StderrRing,
    stderr_task: tokio::task::JoinHandle<()>,
    acp_session_id: String,
    cwd: String,
    next_rpc_id: u64,
    supports_model_selection: bool,
    active_model_id: Option<String>,
    available_mode_ids: Vec<String>,
    active_mode_id: Option<String>,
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

fn effective_acp_mode(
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

fn select_acp_mode_id(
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
    fn next_id(&mut self) -> u64 {
        let id = self.next_rpc_id;
        self.next_rpc_id = self.next_rpc_id.saturating_add(1);
        id
    }

    fn is_healthy_for(&mut self, cwd: &str) -> bool {
        self.cwd == cwd && matches!(self.child.try_wait(), Ok(None))
    }

    async fn close_gracefully(mut self) {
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

struct PendingAcpApproval {
    request_id: RequestId,
    session_id: SessionId,
    tx: oneshot::Sender<DecisionDto>,
}

struct AgyUsageState {
    last_snapshot: Option<PlaneUsageSnapshotDto>,
    last_probed_at: Option<std::time::Instant>,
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

/// Parse the JSON stdout emitted by unmodified `agy usage --json`.
///
/// Handles `remaining_percent` / `used_percent` / `utilization` bucket schemas
/// and returns `PlaneUsageStatus::Unsupported` cleanly for API-key sessions or
/// non-JSON outputs without panicking.
pub fn parse_antigravity_usage_json(
    plane_id: &PlaneId,
    stdout: &str,
    updated_at_epoch_secs: i64,
) -> PlaneUsageSnapshotDto {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota");
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota");
    };
    let Some(obj) = val.as_object() else {
        return PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota");
    };

    if let Some(status) = obj.get("status").and_then(Value::as_str) {
        let upper = status.trim().to_ascii_uppercase();
        if upper != "SUCCESS" {
            let msg = obj
                .get("message")
                .or_else(|| obj.get("error"))
                .or_else(|| val.pointer("/command/message"))
                .or_else(|| val.pointer("/command/error"))
                .and_then(|v| {
                    v.as_str()
                        .or_else(|| v.get("message").and_then(Value::as_str))
                })
                .unwrap_or("");
            if matches!(upper.as_str(), "AUTH_REQUIRED" | "UNAUTHENTICATED")
                || looks_like_auth_error(msg)
            {
                return PlaneUsageSnapshotDto {
                    plane_id: plane_id.clone(),
                    status: PlaneUsageStatus::AuthRequired,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: Some(updated_at_epoch_secs),
                    note: Some("Run `agy acp --login` to view quota".to_owned()),
                };
            }
            let lower_msg = msg.to_ascii_lowercase();
            if lower_msg.contains("api key")
                || lower_msg.contains("api_key")
                || lower_msg.contains("unsupported")
                || lower_msg.contains("not available")
            {
                return PlaneUsageSnapshotDto::unsupported(
                    plane_id.clone(),
                    "API key / external quota",
                );
            }
            return PlaneUsageSnapshotDto {
                plane_id: plane_id.clone(),
                status: PlaneUsageStatus::Unavailable,
                groups: Vec::new(),
                credits_label: None,
                plan_label: None,
                updated_at_epoch_secs: Some(updated_at_epoch_secs),
                note: Some(if msg.is_empty() {
                    "Usage unavailable".to_owned()
                } else {
                    sanitize_diagnostic_text(msg)
                }),
            };
        }
    }

    let data = val
        .pointer("/command/data")
        .or_else(|| val.get("data"))
        .unwrap_or(&val);
    let raw_groups = data.get("groups").and_then(Value::as_array);
    let mut groups = Vec::new();
    if let Some(arr) = raw_groups {
        for group_val in arr {
            let Some(g_obj) = group_val.as_object() else {
                continue;
            };
            let name = g_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let mut windows = Vec::new();
            if let Some(buckets) = g_obj.get("buckets").and_then(Value::as_array) {
                for bucket in buckets {
                    let Some(b_obj) = bucket.as_object() else {
                        continue;
                    };
                    let remaining_percent = if let Some(rem) = b_obj
                        .get("remaining_percent")
                        .or_else(|| b_obj.get("remainingPercent"))
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite())
                    {
                        (rem as f32).clamp(0.0, 100.0)
                    } else if let Some(used) = b_obj
                        .get("used_percent")
                        .or_else(|| b_obj.get("usedPercent"))
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite())
                    {
                        (100.0 - used as f32).clamp(0.0, 100.0)
                    } else if let Some(util) = b_obj
                        .get("utilization")
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite())
                    {
                        if util <= 1.0 {
                            ((1.0 - util as f32) * 100.0).clamp(0.0, 100.0)
                        } else {
                            (100.0 - util as f32).clamp(0.0, 100.0)
                        }
                    } else {
                        continue;
                    };
                    let window_raw = b_obj
                        .get("window")
                        .or_else(|| b_obj.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let duration_mins = b_obj
                        .get("duration_mins")
                        .or_else(|| b_obj.get("windowDurationMins"))
                        .and_then(Value::as_u64)
                        .map(|m| m.min(u32::MAX as u64) as u32);
                    let kind = classify_window_name(window_raw, duration_mins);
                    let resets_at = b_obj
                        .get("resets_at")
                        .or_else(|| b_obj.get("resetsAt"))
                        .or_else(|| b_obj.get("reset_time"))
                        .or_else(|| b_obj.get("resetTime"))
                        .and_then(parse_timestamp_epoch_secs);
                    let status = b_obj
                        .get("status")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    windows.push(UsageWindowDto::new(
                        kind,
                        window_short_label(kind),
                        remaining_percent,
                        resets_at,
                        status,
                    ));
                }
            }
            windows.sort_by_key(|w| window_sort_rank(w.kind));
            if !windows.is_empty() {
                groups.push(UsageGroupDto { name, windows });
            }
        }
    }

    let credits_label = data
        .get("credits")
        .or_else(|| data.get("ai_credits"))
        .or_else(|| data.get("aiCredits"))
        .and_then(format_credits_label);
    let plan_label = data
        .get("plan")
        .or_else(|| data.get("plan_type"))
        .or_else(|| data.get("planType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if groups.is_empty() {
        return PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota");
    }

    PlaneUsageSnapshotDto {
        plane_id: plane_id.clone(),
        status: PlaneUsageStatus::Available,
        groups,
        credits_label,
        plan_label,
        updated_at_epoch_secs: Some(updated_at_epoch_secs),
        note: None,
    }
}

fn spawn_agy_usage_probe(
    spec: AcpPlaneSpec,
    shared: Arc<AcpShared>,
    log: Arc<crate::state::EventLog>,
    force: bool,
    workspace_root: Option<PathBuf>,
) {
    if spec.kind != PlaneKind::AntigravityAcp {
        return;
    }
    {
        let mut usage = shared.usage.lock().unwrap_or_else(|p| p.into_inner());
        if !force {
            if let Some(last) = usage.last_probed_at {
                if last.elapsed() < USAGE_CACHE_TTL {
                    if let Some(snap) = usage.last_snapshot.clone() {
                        drop(usage);
                        log.record(FrontendEvent::PlaneUsageUpdated { snapshot: snap }, None);
                    }
                    return;
                }
            }
        }
        if usage.in_flight {
            return;
        }
        usage.in_flight = true;
    }

    // NEVER pre-check vendor OAuth token files on disk; `agy` manages its own
    // credentials in OS Keychain / Credential Manager.
    let Some((executable, _)) = spec.resolve_candidate() else {
        let mut usage = shared.usage.lock().unwrap_or_else(|p| p.into_inner());
        usage.in_flight = false;
        let snap =
            PlaneUsageSnapshotDto::unavailable(spec.id.clone(), "Antigravity CLI not installed");
        usage.last_snapshot = Some(snap.clone());
        drop(usage);
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot: snap }, None);
        return;
    };

    let cwd = workspace_root
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let args = vec!["usage".to_owned(), "--json".to_owned()];

    let app_data_dir = shared
        .app_data_dir
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let (_, merged_env) = resolve_acp_launch_args_and_env(&spec, app_data_dir.as_deref(), &[]);

    crate::async_rt::spawn(async move {
        let env_refs: Vec<(&str, &str)> = merged_env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let probe_res = run_bounded_cli_probe(
            &executable,
            &args,
            &canonical_cwd_path(&cwd),
            &env_refs,
            USAGE_PROBE_TIMEOUT,
            MAX_USAGE_PROBE_BYTES,
        )
        .await;

        let now = now_epoch_secs();
        let snapshot = match probe_res {
            Ok(out) if out.timed_out => PlaneUsageSnapshotDto {
                plane_id: spec.id.clone(),
                status: PlaneUsageStatus::Unavailable,
                groups: Vec::new(),
                credits_label: None,
                plan_label: None,
                updated_at_epoch_secs: Some(now),
                note: Some("Usage check timed out".to_owned()),
            },
            Ok(out) if !out.success => {
                if !out.stdout.trim().is_empty() && out.stdout.trim_start().starts_with('{') {
                    parse_antigravity_usage_json(&spec.id, &out.stdout, now)
                } else if looks_like_auth_error(&out.stderr) {
                    PlaneUsageSnapshotDto {
                        plane_id: spec.id.clone(),
                        status: PlaneUsageStatus::AuthRequired,
                        groups: Vec::new(),
                        credits_label: None,
                        plan_label: None,
                        updated_at_epoch_secs: Some(now),
                        note: Some("Run `agy acp --login` to view quota".to_owned()),
                    }
                } else {
                    PlaneUsageSnapshotDto::unsupported(spec.id.clone(), "API key / external quota")
                }
            }
            Ok(out) => parse_antigravity_usage_json(&spec.id, &out.stdout, now),
            Err(err) => PlaneUsageSnapshotDto {
                plane_id: spec.id.clone(),
                status: PlaneUsageStatus::Error,
                groups: Vec::new(),
                credits_label: None,
                plan_label: None,
                updated_at_epoch_secs: Some(now),
                note: Some(sanitize_diagnostic_text(&format!(
                    "Usage probe failed: {err}"
                ))),
            },
        };

        {
            let mut usage = shared.usage.lock().unwrap_or_else(|p| p.into_inner());
            usage.in_flight = false;
            usage.last_probed_at = Some(std::time::Instant::now());
            usage.last_snapshot = Some(snapshot.clone());
        }
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
    });
}

impl Drop for AcpPlane {
    fn drop(&mut self) {
        let mut sessions = self
            .shared
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        sessions.clear();
    }
}

impl ExecutionPlane for AcpPlane {
    fn descriptor(&self) -> PlaneDescriptor {
        let resolved = self.spec.resolve_candidate().map(|(path, _)| path);
        let (auth_state, models, account_label) = if resolved.is_none() {
            (PlaneAuthState::NotInstalled, Vec::new(), None)
        } else if let Some(cache) = self
            .shared
            .discovery_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            if let Some(entry) = cache.get(&self.spec.id) {
                (entry.auth_state, entry.models, entry.account_label)
            } else {
                (PlaneAuthState::Unknown, Vec::new(), None)
            }
        } else {
            (PlaneAuthState::Unknown, Vec::new(), None)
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
                crate::async_rt::block_on(conn.close_gracefully());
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
        self.shared
            .usage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last_snapshot
            .clone()
            .unwrap_or_else(|| {
                PlaneUsageSnapshotDto::unavailable(
                    self.spec.id.clone(),
                    "No usage data yet · click Refresh",
                )
            })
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

fn sanitize_acp_model_arg(kind: PlaneKind, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('-')
        || trimmed.contains('/')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "default" {
        return None;
    }
    match kind {
        PlaneKind::AntigravityAcp => {
            if lower.starts_with("gemini") || lower.starts_with("claude") {
                Some(trimmed.to_owned())
            } else {
                None
            }
        }
        PlaneKind::GeminiCliAcp => {
            if lower.starts_with("gemini") {
                Some(trimmed.to_owned())
            } else {
                None
            }
        }
        _ => Some(trimmed.to_owned()),
    }
}

struct AcpTurnCtx {
    spec: AcpPlaneSpec,
    executable: PathBuf,
    base_args: Vec<String>,
    cwd: PathBuf,
    prompt: String,
    model_id: Option<String>,
    mode: skarn_protocol::AgentModeDto,
    live_mode: Arc<std::sync::atomic::AtomicU8>,
    existing_conn: Option<AcpSessionConn>,
    shared: Arc<AcpShared>,
    engine: Arc<SessionEngine>,
    log: Arc<crate::state::EventLog>,
    request_id: RequestId,
    session_id: SessionId,
    turn_id: TurnId,
    cancel_rx: watch::Receiver<bool>,
}

struct AcpTurnOutcome {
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

/// Map an ACP JSON-RPC error into a clear, non-panicking [`ProtocolErrorDto`].
/// Code `-32000` (authentication required) returns actionable native login guidance.
pub fn acp_error_dto(spec: &AcpPlaneSpec, code: i64, message: &str) -> ProtocolErrorDto {
    let is_auth = code == -32000 || looks_like_auth_error(message);
    ProtocolErrorDto {
        code: if is_auth {
            "acp_auth_required".into()
        } else {
            "acp_turn_failed".into()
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

/// Build the ACP v1 JSON-RPC response payload for `session/request_permission`.
pub fn build_acp_permission_response(
    options: &[AcpPermissionOption],
    decision: DecisionDto,
) -> Value {
    match decision {
        DecisionDto::Approve | DecisionDto::Answer => {
            let chosen = options
                .iter()
                .find(|o| o.kind == "allow_once")
                .or_else(|| options.iter().find(|o| o.kind.starts_with("allow")))
                .or_else(|| options.first());
            match chosen {
                Some(opt) => json!({
                    "outcome": { "outcome": "selected", "optionId": opt.option_id }
                }),
                None => json!({ "outcome": { "outcome": "cancelled" } }),
            }
        }
        DecisionDto::ApproveAllThisTurn => {
            let chosen = options
                .iter()
                .find(|o| o.kind == "allow_always")
                .or_else(|| options.iter().find(|o| o.kind == "allow_once"))
                .or_else(|| options.iter().find(|o| o.kind.starts_with("allow")))
                .or_else(|| options.first());
            match chosen {
                Some(opt) => json!({
                    "outcome": { "outcome": "selected", "optionId": opt.option_id }
                }),
                None => json!({ "outcome": { "outcome": "cancelled" } }),
            }
        }
        DecisionDto::Deny | DecisionDto::Revise => {
            let chosen = options
                .iter()
                .find(|o| o.kind == "reject_once")
                .or_else(|| options.iter().find(|o| o.kind.starts_with("reject")));
            match chosen {
                Some(opt) => json!({
                    "outcome": { "outcome": "selected", "optionId": opt.option_id }
                }),
                None => json!({ "outcome": { "outcome": "cancelled" } }),
            }
        }
        DecisionDto::Stop => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

enum AcpConnResult {
    Ready {
        conn: Box<AcpSessionConn>,
        was_cold: bool,
    },
    Cancelled,
    Failed(ProtocolErrorDto),
}

async fn ensure_acp_conn(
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
    match wait_acp_response(&mut conn, spec, init_id, buf, Some(cancel_rx)).await {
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
    let session_result =
        match wait_acp_response(&mut conn, spec, session_req_id, buf, Some(cancel_rx)).await {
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

async fn wait_acp_response(
    conn: &mut AcpSessionConn,
    spec: &AcpPlaneSpec,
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
                if let JsonRpcFrame::Response { id, result, error } = frame {
                    if id.as_u64() == Some(expected_id) {
                        if let Some(err) = error {
                            return Err(acp_error_dto(spec, err.code, &err.message));
                        }
                        return Ok(result.unwrap_or(Value::Null));
                    }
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

async fn run_acp_turn(mut ctx: AcpTurnCtx) -> (AcpTurnOutcome, Option<AcpSessionConn>) {
    let message_id = MessageId::new(format!("msg-{}", Uuid::new_v4())).expect("uuid msg id");
    let mut seq: u64 = 0;
    let mut streamed_text = String::new();
    let mut started_tools: BTreeSet<String> = BTreeSet::new();
    let mut num_tools: u32 = 0;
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
            return (error_outcome(message_id, streamed_text, 0, 0, 0, err), None);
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
                message_id,
                streamed_text,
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
                        let _ = write_json_line(&mut conn.stdin, &resp).await;
                    }
                    let cancel_notif = json!({
                        "jsonrpc": "2.0",
                        "method": "session/cancel",
                        "params": {
                            "sessionId": conn.acp_session_id,
                        }
                    });
                    let _ = write_json_line(&mut conn.stdin, &cancel_notif).await;
                }
            }
            _ = cancel_sleep, if cancelled => {
                // Subprocess did not settle within grace window: escalate to tree kill.
                keep_conn = false;
                break;
            }
            Some((rpc_id, approval_id, options, decision)) = perm_reply_rx.recv() => {
                pending_permissions.remove(&approval_id);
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
            line_res = read_bounded_line(&mut conn.stdout, &mut buf, MAX_STDIO_LINE_BYTES) => {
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
                                    let (tool_name, path_or_command, diff_or_input, options) =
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
                                    match parse_acp_session_update(&params) {
                                        AcpUpdateEvent::MessageChunk(text) => {
                                            if !text.is_empty() {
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
                                        AcpUpdateEvent::ThoughtChunk => {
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
                                        AcpUpdateEvent::ToolCall { call_id, tool_name, args_json } => {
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
                                        AcpUpdateEvent::ToolCallUpdate { call_id, status, summary } => {
                                            if matches!(status.as_str(), "completed" | "failed" | "error") {
                                                ctx.log.record_session(
                                                    FrontendEvent::ToolResult(ToolResultDto {
                                                        request_id: ctx.request_id.clone(),
                                                        session_id: ctx.session_id.clone(),
                                                        turn_id: ctx.turn_id.clone(),
                                                        call_id,
                                                        result_summary: sanitize_diagnostic_text(&summary),
                                                        is_err: matches!(status.as_str(), "failed" | "error"),
                                                        policy_blocked: false,
                                                    }),
                                                    Some(ctx.request_id.clone()),
                                                    ctx.session_id.clone(),
                                                );
                                            } else {
                                                ctx.log.record_session(
                                                    FrontendEvent::AgentStateChanged(AgentStateDto {
                                                        request_id: ctx.request_id.clone(),
                                                        session_id: ctx.session_id.clone(),
                                                        turn_id: ctx.turn_id.clone(),
                                                        state: AgentPhase::RunningTool,
                                                        tool_name: None,
                                                    }),
                                                    Some(ctx.request_id.clone()),
                                                    ctx.session_id.clone(),
                                                );
                                            }
                                        }
                                        AcpUpdateEvent::Ignore => {}
                                    }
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

    let reusable = if keep_conn && turn_error.is_none() {
        Some(conn)
    } else {
        conn.close_gracefully().await;
        None
    };

    let assistant_message = if streamed_text.trim().is_empty() {
        None
    } else {
        Some((message_id, streamed_text, None))
    };

    let outcome = if cancelled {
        AcpTurnOutcome {
            assistant_message,
            num_tools,
            approved,
            denied,
            completed: false,
            end_message: "Stopped by user".to_owned(),
            error: None,
        }
    } else if let Some(err) = turn_error {
        AcpTurnOutcome {
            assistant_message,
            num_tools,
            approved,
            denied,
            completed: false,
            end_message: err.message.clone(),
            error: Some(err),
        }
    } else {
        AcpTurnOutcome {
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

/// Normalized ACP v1 `session/update` notification variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpUpdateEvent {
    MessageChunk(String),
    ThoughtChunk,
    ToolCall {
        call_id: String,
        tool_name: String,
        args_json: String,
    },
    ToolCallUpdate {
        call_id: String,
        status: String,
        summary: String,
    },
    Ignore,
}

/// Parse an ACP v1 `session/update` notification payload. Unknown variants return `Ignore`.
pub fn parse_acp_session_update(params: &Value) -> AcpUpdateEvent {
    let update = params.get("update").unwrap_or(params);
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            let text = update
                .get("content")
                .and_then(|c| c.as_str().or_else(|| c.get("text").and_then(Value::as_str)))
                .unwrap_or_default()
                .to_owned();
            AcpUpdateEvent::MessageChunk(text)
        }
        "agent_thought_chunk" => AcpUpdateEvent::ThoughtChunk,
        "tool_call" => {
            let call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("acp-tool")
                .to_owned();
            let tool_name = update
                .get("title")
                .or_else(|| update.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("acp.tool")
                .to_owned();
            let args_json = update
                .get("rawInput")
                .map(Value::to_string)
                .unwrap_or_else(|| "{}".to_owned());
            AcpUpdateEvent::ToolCall {
                call_id,
                tool_name,
                args_json,
            }
        }
        "tool_call_update" => {
            let call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("acp-tool")
                .to_owned();
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("in_progress")
                .to_owned();
            let summary = update
                .get("rawOutput")
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string())
                })
                .or_else(|| {
                    update.get("content").and_then(Value::as_array).map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                item.get("content")
                                    .and_then(|c| c.get("text"))
                                    .and_then(Value::as_str)
                                    .or_else(|| item.get("text").and_then(Value::as_str))
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                })
                .unwrap_or_else(|| status.clone());
            AcpUpdateEvent::ToolCallUpdate {
                call_id,
                status,
                summary,
            }
        }
        _ => AcpUpdateEvent::Ignore,
    }
}

/// Parse an ACP v1 `session/request_permission` request into
/// `(tool_name, path_or_command, diff_or_input, options)`.
pub fn parse_acp_permission_request(
    params: &Value,
) -> (String, String, Option<String>, Vec<AcpPermissionOption>) {
    let tool = params.get("toolCall");
    let tool_name = tool
        .and_then(|t| t.get("kind").or_else(|| t.get("title")))
        .and_then(Value::as_str)
        .unwrap_or("acp.permission")
        .to_owned();
    let path_or_command = tool
        .and_then(|t| t.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("Permission requested")
        .to_owned();
    let diff_or_input = tool.and_then(|t| t.get("rawInput")).map(Value::to_string);
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|opt| {
                    let option_id = opt.get("optionId")?.as_str()?.to_owned();
                    let name = opt
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(&option_id)
                        .to_owned();
                    let kind = opt
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("allow_once")
                        .to_owned();
                    Some(AcpPermissionOption {
                        option_id,
                        name,
                        kind,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    (tool_name, path_or_command, diff_or_input, options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_presets_and_auth_error_guidance_match_tos_invariants() {
        let agy = AcpPlaneSpec::antigravity();
        assert_eq!(agy.id.as_str(), "antigravity_acp");
        assert_eq!(agy.kind, PlaneKind::AntigravityAcp);
        assert_eq!(agy.candidates[0].0, "agy");
        assert_eq!(agy.candidates[0].1, vec!["acp"]);
        assert!(!agy.candidates[0].1.iter().any(|a| a == "-p"));
        assert_eq!(agy.candidates[1].0, "antigravity-acp");

        let auth_err = acp_error_dto(&agy, -32000, "Authentication required");
        assert!(auth_err.is_auth_error);
        assert!(!auth_err.retryable);
        assert!(auth_err.message.contains("agy acp --login"));
        assert!(auth_err.message.contains("agy auth login"));

        let gem = AcpPlaneSpec::gemini_cli();
        assert_eq!(gem.id.as_str(), "gemini_cli_acp");
        assert_eq!(gem.kind, PlaneKind::GeminiCliAcp);
        assert_eq!(gem.candidates[0].0, "gemini");
        assert_eq!(gem.candidates[0].1, vec!["--acp"]);

        let custom = AcpPlaneSpec::custom(
            PlaneId::new("my_local_acp").unwrap(),
            "My ACP",
            "my-acp-bin",
            vec!["--stdio".into()],
            "Run my-acp-bin login.",
        );
        assert_eq!(custom.kind, PlaneKind::CustomAcp);
    }

    #[test]
    fn acp_preferred_mode_ids_maps_review_auto_autopilot() {
        assert!(
            select_acp_mode_id(
                PlaneKind::AntigravityAcp,
                skarn_protocol::AgentModeDto::Review,
                &["ask".into(), "auto".into(), "turbo".into()]
            )
            .as_deref()
                == Some("ask")
        );
        assert!(
            select_acp_mode_id(
                PlaneKind::AntigravityAcp,
                skarn_protocol::AgentModeDto::Auto,
                &["ask".into(), "auto".into(), "turbo".into()]
            )
            .as_deref()
                == Some("auto")
        );
        assert!(
            select_acp_mode_id(
                PlaneKind::AntigravityAcp,
                skarn_protocol::AgentModeDto::Autopilot,
                &["ask".into(), "auto".into(), "turbo".into()]
            )
            .as_deref()
                == Some("turbo")
        );
    }

    #[test]
    fn acp_update_parser_and_permission_response_round_trip() {
        assert_eq!(
            parse_acp_session_update(&json!({
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "hello " }
                }
            })),
            AcpUpdateEvent::MessageChunk("hello ".into())
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": { "sessionUpdate": "agent_thought_chunk", "content": { "text": "hmm" } }
            })),
            AcpUpdateEvent::ThoughtChunk
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc1",
                    "title": "read_file",
                    "rawInput": { "path": "src/main.rs" }
                }
            })),
            AcpUpdateEvent::ToolCall {
                call_id: "tc1".into(),
                tool_name: "read_file".into(),
                args_json: r#"{"path":"src/main.rs"}"#.into(),
            }
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc1",
                    "status": "completed",
                    "rawOutput": "file contents"
                }
            })),
            AcpUpdateEvent::ToolCallUpdate {
                call_id: "tc1".into(),
                status: "completed".into(),
                summary: "file contents".into(),
            }
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": { "sessionUpdate": "future_acp_update_v9" }
            })),
            AcpUpdateEvent::Ignore
        );

        let (_name, target, _input, options) = parse_acp_permission_request(&json!({
            "toolCall": { "toolCallId": "tc2", "title": "Run cargo test", "kind": "execute" },
            "options": [
                { "optionId": "allow-1", "name": "Allow once", "kind": "allow_once" },
                { "optionId": "allow-all", "name": "Always allow", "kind": "allow_always" },
                { "optionId": "deny-1", "name": "Reject", "kind": "reject_once" }
            ]
        }));
        assert_eq!(target, "Run cargo test");
        assert_eq!(
            build_acp_permission_response(&options, DecisionDto::Approve),
            json!({ "outcome": { "outcome": "selected", "optionId": "allow-1" } })
        );
        assert_eq!(
            build_acp_permission_response(&options, DecisionDto::ApproveAllThisTurn),
            json!({ "outcome": { "outcome": "selected", "optionId": "allow-all" } })
        );
        assert_eq!(
            build_acp_permission_response(&options, DecisionDto::Deny),
            json!({ "outcome": { "outcome": "selected", "optionId": "deny-1" } })
        );
        assert_eq!(
            build_acp_permission_response(&options, DecisionDto::Stop),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
    }

    #[test]
    fn antigravity_usage_parser_handles_multigroup_schemas_unsupported_and_malformed() {
        let pid = PlaneId::antigravity_acp();
        let multi = r#"{
            "status": "SUCCESS",
            "command": {
                "data": {
                    "credits": { "balance": 250 },
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                { "id": "b1", "window": "weekly", "used_percent": 15.0, "resets_at": "2026-12-31T09:00:00Z" },
                                { "id": "b2", "window": "five_hour", "remaining_percent": 82.5, "resets_at": 1766920800 }
                            ]
                        },
                        {
                            "name": "Partner Models",
                            "buckets": [
                                { "id": "b3", "window": "five_hour", "utilization": 0.4, "status": "ok" }
                            ]
                        }
                    ]
                }
            }
        }"#;
        let snap = parse_antigravity_usage_json(&pid, multi, 1_766_910_000);
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.credits_label.as_deref(), Some("250"));
        assert_eq!(snap.groups.len(), 2);
        assert_eq!(snap.groups[0].name.as_deref(), Some("Gemini Models"));
        // Sorted 5h before 7d regardless of wire order.
        assert_eq!(snap.groups[0].windows[0].label, "5h");
        assert!((snap.groups[0].windows[0].remaining_percent - 82.5).abs() < 0.01);
        assert_eq!(snap.groups[0].windows[1].label, "7d");
        assert!((snap.groups[0].windows[1].remaining_percent - 85.0).abs() < 0.01);
        assert_eq!(snap.groups[1].name.as_deref(), Some("Partner Models"));
        assert!((snap.groups[1].windows[0].remaining_percent - 60.0).abs() < 0.01);

        // API-key / unsupported responses return Unsupported cleanly.
        let api_key_resp =
            r#"{"status":"ERROR","message":"Usage is not available for API key sessions"}"#;
        let unsupported = parse_antigravity_usage_json(&pid, api_key_resp, 10);
        assert_eq!(unsupported.status, PlaneUsageStatus::Unsupported);
        assert!(unsupported.groups.is_empty());

        // Auth required response maps to AuthRequired.
        let auth_resp = r#"{"status":"AUTH_REQUIRED","message":"Please sign in"}"#;
        assert_eq!(
            parse_antigravity_usage_json(&pid, auth_resp, 10).status,
            PlaneUsageStatus::AuthRequired
        );

        // Malformed or empty output never panics and returns Unsupported.
        assert_eq!(
            parse_antigravity_usage_json(&pid, "not json at all {{{", 10).status,
            PlaneUsageStatus::Unsupported
        );
        assert_eq!(
            parse_antigravity_usage_json(&pid, "   ", 10).status,
            PlaneUsageStatus::Unsupported
        );
    }

    #[test]
    fn sanitize_acp_model_arg_blocks_invalid_and_cross_plane_ids() {
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "gemini-4-hydrogen-high").as_deref(),
            Some("gemini-4-hydrogen-high")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "gemini-pro-orchestrator").as_deref(),
            Some("gemini-pro-orchestrator")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "claude-opus-5-5-xhigh").as_deref(),
            Some("claude-opus-5-5-xhigh")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "gemini-2.5-pro").as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "claude-sonnet-4-6").as_deref(),
            Some("claude-sonnet-4-6")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "nvidia/nemotron-4-340b"),
            None
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "gpt-5.4"),
            None
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::GeminiCliAcp, "gemini-2.5-flash").as_deref(),
            Some("gemini-2.5-flash")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::GeminiCliAcp, "claude-sonnet-4-6"),
            None
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "--bad"),
            None
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "default"),
            None
        );
    }

    #[test]
    fn antigravity_acp_launch_injects_isolated_profile_args_and_env() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let spec = AcpPlaneSpec::antigravity();
        let base_args = vec!["acp".to_owned()];
        let (args, env) = resolve_acp_launch_args_and_env(&spec, Some(tmp.path()), &base_args);
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());
        assert_eq!(args[0], "acp");
        assert_eq!(args[1], "--gemini-dir");
        assert_eq!(args[2], skarn_fs::display_path(&profile.gemini_home));
        assert_eq!(args[3], "--app-data-dir");
        assert_eq!(args[4], skarn_fs::display_path(&profile.app_data_dir));
        assert!(env.contains(&(
            crate::plane_discovery::AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(
            crate::plane_discovery::AGY_ACP_FORCE_FILE_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(
            crate::plane_discovery::GEMINI_HOME_ENV.to_owned(),
            skarn_fs::display_path(&profile.gemini_home)
        )));

        // Non-Antigravity planes (Gemini CLI) keep original args/env untouched.
        let gemini_spec = AcpPlaneSpec::gemini_cli();
        let (g_args, g_env) =
            resolve_acp_launch_args_and_env(&gemini_spec, Some(tmp.path()), &["--acp".to_owned()]);
        assert_eq!(g_args, vec!["--acp".to_owned()]);
        assert!(g_env.is_empty());

        // Calling again with already-present --gemini-dir does not duplicate args.
        let (args2, _) = resolve_acp_launch_args_and_env(&spec, Some(tmp.path()), &args);
        assert_eq!(args2, args);
    }
}
