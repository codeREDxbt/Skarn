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
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use skarn_protocol::{
    AgentPhase, AgentStateDto, AgentTurnDoneDto, ApprovalDto, ApprovalId, ApprovalNeededDto,
    ChatDeltaDto, DecisionDto, FrontendEvent, MessageId, PlaneAuthState, PlaneCapabilities,
    PlaneDescriptor, PlaneId, PlaneKind, PlaneLaunchStage, PlaneSlashCommand,
    PlaneUsageSnapshotDto, PlaneUsageStatus, ProtocolErrorDto, RequestId, SessionId,
    SubagentActivityDto, SubagentPolicyDto, SubagentRunState, SubagentTerminalStatus,
    ToolCallStartedDto, ToolResultDto, TurnId, UsageGroupDto, UsageWindowDto,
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
use crate::events::{RuntimeEvent, SwarmWorkerMeta};
use crate::plane::{
    emit_launch_state, ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest,
};
use crate::plane_usage::{
    classify_window_name, format_credits_label, now_epoch_secs, parse_timestamp_epoch_secs,
    window_short_label, window_sort_rank, MAX_USAGE_PROBE_BYTES, USAGE_CACHE_TTL,
};

/// Wall-clock timeout for `agy usage --json` (live Windows cold calls take ~7s,
/// exceeding the generic 5s `USAGE_PROBE_TIMEOUT`).
pub const AGY_USAGE_PROBE_TIMEOUT: Duration = Duration::from_secs(20);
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

/// Honest note shown when an authenticated isolated Antigravity ACP profile
/// exposes plan/tier metadata (e.g. `Google AI Pro · Trial`) without percentage
/// quota windows (`agy usage` lacks `--gemini-dir` / `--app-data-dir` in v1.6.5).
pub const ANTIGRAVITY_ISOLATED_USAGE_NOTE: &str = "Quota meter unavailable in isolated ACP mode";

fn cached_discovery_entry(
    shared: &AcpShared,
    plane_id: &PlaneId,
) -> Option<crate::plane_discovery::CachedDiscovery> {
    let cache = shared
        .discovery_cache
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()?;
    cache.get(plane_id)
}

fn isolated_acp_tier_fallback(
    plane_id: &PlaneId,
    account_label: Option<String>,
    updated_at_epoch_secs: Option<i64>,
) -> PlaneUsageSnapshotDto {
    let plan_label = account_label
        .and_then(|s| crate::plane_discovery::sanitize_account_label(&s))
        .filter(|s| s != "Google OAuth (isolated)");
    PlaneUsageSnapshotDto {
        plane_id: plane_id.clone(),
        status: PlaneUsageStatus::Unavailable,
        groups: Vec::new(),
        credits_label: None,
        plan_label,
        updated_at_epoch_secs,
        note: Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE.to_owned()),
    }
}

fn guard_authenticated_usage_snapshot(
    shared: &AcpShared,
    plane_id: &PlaneId,
    snap: PlaneUsageSnapshotDto,
) -> PlaneUsageSnapshotDto {
    if snap.status == PlaneUsageStatus::AuthRequired {
        if let Some(entry) = cached_discovery_entry(shared, plane_id) {
            if entry.auth_state == PlaneAuthState::Authenticated {
                return isolated_acp_tier_fallback(
                    plane_id,
                    entry.account_label,
                    snap.updated_at_epoch_secs,
                );
            }
        }
    }
    snap
}

fn parse_usage_groups_and_credits(
    data: &Value,
) -> (Vec<UsageGroupDto>, Option<String>, Option<String>) {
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
                    } else if let Some(frac) = b_obj
                        .get("remaining_fraction")
                        .or_else(|| b_obj.get("remainingFraction"))
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite())
                    {
                        if frac <= 1.0 {
                            (frac as f32 * 100.0).clamp(0.0, 100.0)
                        } else {
                            (frac as f32).clamp(0.0, 100.0)
                        }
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
        .and_then(crate::plane_discovery::sanitize_account_label);
    (groups, credits_label, plan_label)
}

/// Extract a secret-free usage/tier snapshot from an authenticated Antigravity
/// ACP `session/new` JSON result (`_meta.antigravity`).
///
/// Parses real quota `groups`/`credits` if a newer `agy acp` emits them under
/// `_meta.antigravity`, `_meta.antigravity.usage`, or `_meta.antigravity.quota`.
/// Otherwise (as in `agy v1.6.5`), exposes the sanitized tier name in
/// `plan_label` with [`PlaneUsageStatus::Unavailable`] and
/// [`ANTIGRAVITY_ISOLATED_USAGE_NOTE`] — never `AuthRequired`.
pub fn parse_antigravity_acp_meta_usage(
    plane_id: &PlaneId,
    session_new_result: &Value,
    updated_at_epoch_secs: i64,
) -> PlaneUsageSnapshotDto {
    let tier_label = crate::plane_discovery::extract_acp_tier_name(session_new_result);
    let meta = session_new_result.pointer("/_meta/antigravity");

    let mut groups = Vec::new();
    let mut credits_label = None;
    let mut plan_label = tier_label;

    if let Some(meta_val) = meta {
        for candidate in [Some(meta_val), meta_val.get("usage"), meta_val.get("quota")]
            .into_iter()
            .flatten()
        {
            let (cand_groups, cand_credits, cand_plan) = parse_usage_groups_and_credits(candidate);
            if groups.is_empty() && !cand_groups.is_empty() {
                groups = cand_groups;
            }
            if credits_label.is_none() {
                credits_label = cand_credits;
            }
            if plan_label.is_none() {
                plan_label = cand_plan;
            }
        }
    }

    if !groups.is_empty() {
        PlaneUsageSnapshotDto {
            plane_id: plane_id.clone(),
            status: PlaneUsageStatus::Available,
            groups,
            credits_label,
            plan_label,
            updated_at_epoch_secs: Some(updated_at_epoch_secs),
            note: None,
        }
    } else {
        PlaneUsageSnapshotDto {
            plane_id: plane_id.clone(),
            status: PlaneUsageStatus::Unavailable,
            groups: Vec::new(),
            credits_label,
            plan_label,
            updated_at_epoch_secs: Some(updated_at_epoch_secs),
            note: Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE.to_owned()),
        }
    }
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
    let (groups, credits_label, plan_label) = parse_usage_groups_and_credits(data);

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

async fn run_agy_usage_cli_probe(
    plane_id: &PlaneId,
    executable: &Path,
    cwd: &Path,
    merged_env: &[(String, String)],
    now: i64,
) -> PlaneUsageSnapshotDto {
    let args = vec!["usage".to_owned(), "--json".to_owned()];
    let env_refs: Vec<(&str, &str)> = merged_env
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let probe_res = run_bounded_cli_probe(
        executable,
        &args,
        &canonical_cwd_path(cwd),
        &env_refs,
        AGY_USAGE_PROBE_TIMEOUT,
        MAX_USAGE_PROBE_BYTES,
    )
    .await;

    match probe_res {
        Ok(out) if out.timed_out => PlaneUsageSnapshotDto {
            plane_id: plane_id.clone(),
            status: PlaneUsageStatus::Unavailable,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(now),
            note: Some("Usage check timed out".to_owned()),
        },
        Ok(out) if !out.success => {
            if !out.stdout.trim().is_empty() && out.stdout.trim_start().starts_with('{') {
                parse_antigravity_usage_json(plane_id, &out.stdout, now)
            } else if looks_like_auth_error(&out.stderr) {
                PlaneUsageSnapshotDto {
                    plane_id: plane_id.clone(),
                    status: PlaneUsageStatus::AuthRequired,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: Some(now),
                    note: Some("Run `agy acp --login` to view quota".to_owned()),
                }
            } else {
                PlaneUsageSnapshotDto::unsupported(plane_id.clone(), "API key / external quota")
            }
        }
        Ok(out) => parse_antigravity_usage_json(plane_id, &out.stdout, now),
        Err(err) => PlaneUsageSnapshotDto {
            plane_id: plane_id.clone(),
            status: PlaneUsageStatus::Error,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(now),
            note: Some(sanitize_diagnostic_text(&format!(
                "Usage probe failed: {err}"
            ))),
        },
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
    let app_data_dir = shared
        .app_data_dir
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    let current_source_fp = app_data_dir.as_deref().and_then(|root| {
        let profile = crate::plane_discovery::antigravity_profile_paths(root);
        crate::plane_discovery::antigravity_source_token_fingerprint(&profile)
    });
    {
        let mut usage = shared.usage.lock().unwrap_or_else(|p| p.into_inner());
        let source_unchanged =
            app_data_dir.is_none() || usage.last_source_fingerprint == current_source_fp;
        if !force && source_unchanged {
            if let Some(last) = usage.last_probed_at {
                if last.elapsed() < USAGE_CACHE_TTL {
                    if let Some(snap) = usage.last_snapshot.clone() {
                        drop(usage);
                        let guarded = guard_authenticated_usage_snapshot(&shared, &spec.id, snap);
                        log.record(FrontendEvent::PlaneUsageUpdated { snapshot: guarded }, None);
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

    // NEVER read vendor OAuth token contents; `agy` owns its credentials in
    // OS Keychain / Credential Manager or Skarn's isolated profile (`usage-home`
    // only performs a metadata-gated raw byte copy).
    let Some((executable, base_args)) = spec.resolve_candidate() else {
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

    crate::async_rt::spawn(async move {
        let now = now_epoch_secs();
        let mut probed_source_fp = current_source_fp;
        let snapshot = if let Some(ref root) = app_data_dir {
            let profile = crate::plane_discovery::antigravity_profile_paths(root);
            let _ = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile);
            let cached_before = cached_discovery_entry(&shared, &spec.id);
            let prev_plan_label = shared
                .usage
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .last_snapshot
                .as_ref()
                .and_then(|s| s.plan_label.clone());
            let known_plan_label = cached_before
                .as_ref()
                .and_then(|e| e.account_label.clone())
                .and_then(|s| crate::plane_discovery::sanitize_account_label(&s))
                .filter(|s| s != "Google OAuth (isolated)")
                .or(prev_plan_label.clone());
            let synced = crate::plane_discovery::sync_antigravity_usage_home(&profile, false)
                .unwrap_or(false);
            probed_source_fp =
                crate::plane_discovery::antigravity_source_token_fingerprint(&profile);

            if synced {
                let usage_env = crate::plane_discovery::merge_env_overrides(
                    crate::plane_discovery::antigravity_usage_home_env(&profile),
                    &spec.fixed_env,
                );
                let mut cli_snap =
                    run_agy_usage_cli_probe(&spec.id, &executable, &cwd, &usage_env, now).await;
                if cli_snap.status == PlaneUsageStatus::AuthRequired
                    && crate::plane_discovery::sync_antigravity_usage_home(&profile, true)
                        .unwrap_or(false)
                {
                    probed_source_fp =
                        crate::plane_discovery::antigravity_source_token_fingerprint(&profile);
                    cli_snap =
                        run_agy_usage_cli_probe(&spec.id, &executable, &cwd, &usage_env, now).await;
                }
                if cli_snap.status == PlaneUsageStatus::Available
                    || (cli_snap.status == PlaneUsageStatus::Unavailable
                        && cli_snap.note.as_deref() == Some("Usage check timed out"))
                {
                    if cli_snap.plan_label.is_none() {
                        cli_snap.plan_label = known_plan_label;
                    }
                    cli_snap
                } else {
                    isolated_acp_tier_fallback(&spec.id, known_plan_label, Some(now))
                }
            } else {
                // No isolated file token present yet: fall back to the zero-token ACP
                // probe for `_meta.antigravity` tier/quota metadata and live discovery.
                let (launch_args, merged_env) =
                    resolve_acp_launch_args_and_env(&spec, Some(root.as_path()), &base_args);
                let env_refs: Vec<(&str, &str)> = merged_env
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let (probe_res, session_result) =
                    crate::plane_discovery::probe_antigravity_acp_with_session_result_in_cwd(
                        &executable,
                        &launch_args,
                        &env_refs,
                        Some(cwd.as_path()),
                        crate::plane_discovery::MODEL_DISCOVERY_TIMEOUT,
                    )
                    .await;
                match probe_res {
                    crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                        account_label,
                        models,
                        slash_commands,
                    } => {
                        if let Some(cache) = shared
                            .discovery_cache
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone()
                        {
                            cache.set_auth_state(&spec.id, PlaneAuthState::Authenticated);
                            cache.set_account_label(&spec.id, account_label.clone());
                            if !models.is_empty() {
                                cache.set_models(&spec.id, models);
                            }
                            if !slash_commands.is_empty() {
                                cache.set_slash_commands(&spec.id, slash_commands);
                            }
                        }
                        match session_result {
                            Some(val) => parse_antigravity_acp_meta_usage(&spec.id, &val, now),
                            None => isolated_acp_tier_fallback(
                                &spec.id,
                                account_label.or(prev_plan_label),
                                Some(now),
                            ),
                        }
                    }
                    crate::plane_discovery::AgyAcpProbeResult::AuthRequired { reason } => {
                        if let Some(cache) = shared
                            .discovery_cache
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .clone()
                        {
                            cache.set_auth_state(&spec.id, PlaneAuthState::AuthRequired);
                        }
                        PlaneUsageSnapshotDto {
                            plane_id: spec.id.clone(),
                            status: PlaneUsageStatus::AuthRequired,
                            groups: Vec::new(),
                            credits_label: None,
                            plan_label: None,
                            updated_at_epoch_secs: Some(now),
                            note: Some(reason.unwrap_or_else(|| {
                                "Run `agy acp --login` to view quota".to_owned()
                            })),
                        }
                    }
                    crate::plane_discovery::AgyAcpProbeResult::TimedOut(_) => {
                        if cached_before
                            .as_ref()
                            .is_some_and(|e| e.auth_state == PlaneAuthState::Authenticated)
                        {
                            isolated_acp_tier_fallback(&spec.id, known_plan_label, Some(now))
                        } else {
                            PlaneUsageSnapshotDto {
                                plane_id: spec.id.clone(),
                                status: PlaneUsageStatus::Unavailable,
                                groups: Vec::new(),
                                credits_label: None,
                                plan_label: None,
                                updated_at_epoch_secs: Some(now),
                                note: Some("Usage check timed out".to_owned()),
                            }
                        }
                    }
                    crate::plane_discovery::AgyAcpProbeResult::ProtocolUnavailable { reason } => {
                        if cached_before
                            .as_ref()
                            .is_some_and(|e| e.auth_state == PlaneAuthState::Authenticated)
                        {
                            isolated_acp_tier_fallback(&spec.id, known_plan_label, Some(now))
                        } else {
                            PlaneUsageSnapshotDto {
                                plane_id: spec.id.clone(),
                                status: PlaneUsageStatus::Error,
                                groups: Vec::new(),
                                credits_label: None,
                                plan_label: None,
                                updated_at_epoch_secs: Some(now),
                                note: Some(
                                    reason.unwrap_or_else(|| "Usage probe failed".to_owned()),
                                ),
                            }
                        }
                    }
                }
            }
        } else {
            let (_, merged_env) = resolve_acp_launch_args_and_env(&spec, None, &[]);
            let raw_snapshot =
                run_agy_usage_cli_probe(&spec.id, &executable, &cwd, &merged_env, now).await;
            guard_authenticated_usage_snapshot(&shared, &spec.id, raw_snapshot)
        };

        {
            let mut usage = shared.usage.lock().unwrap_or_else(|p| p.into_inner());
            usage.in_flight = false;
            usage.last_probed_at = Some(std::time::Instant::now());
            usage.last_source_fingerprint = probed_source_fp;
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

fn record_available_commands_update(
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

async fn wait_acp_response(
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

async fn run_acp_turn(mut ctx: AcpTurnCtx) -> (AcpTurnOutcome, Option<AcpSessionConn>) {
    let mut message_id = MessageId::new(format!("msg-{}", Uuid::new_v4())).expect("uuid msg id");
    let mut seq: u64 = 0;
    let mut streamed_text = String::new();
    let mut last_non_empty_segment: Option<(MessageId, String)> = None;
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
    let mut swarm_tracker = AcpSwarmTracker::new(
        ctx.session_id.clone(),
        swarm_app_data,
        conn.acp_session_id.clone(),
    );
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
                if let Some(worker_id) = approval_workers.remove(&approval_id) {
                    swarm_tracker.on_permission_resolved(&ctx.log, &worker_id);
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
                                        swarm_tracker.on_permission_requested(&ctx.log, worker_id, &tool_name);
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
                                        AcpUpdateEvent::ToolCall { call_id, subagent_id, tool_name, args_json } => {
                                            if started_tools.insert(call_id.clone()) {
                                                // Rotate message_id when a tool call arrives after
                                                // visible prose so mid-turn progress updates stay
                                                // inside the work drawer as InterimNarration rather
                                                // than concatenating into the final summary.
                                                if !streamed_text.trim().is_empty() {
                                                    last_non_empty_segment = Some((
                                                        message_id.clone(),
                                                        std::mem::take(&mut streamed_text),
                                                    ));
                                                    message_id = MessageId::new(format!(
                                                        "msg-{}",
                                                        Uuid::new_v4()
                                                    ))
                                                    .expect("uuid msg id");
                                                    seq = 0;
                                                }
                                                num_tools = num_tools.saturating_add(1);
                                                if let Some(worker_id) = subagent_id.as_deref() {
                                                    swarm_tracker.on_tool_call(
                                                        &ctx.log,
                                                        worker_id,
                                                        &call_id,
                                                        &tool_name,
                                                        &args_json,
                                                    );
                                                } else if is_swarm_coordination_tool(&tool_name) {
                                                    swarm_tracker.on_swarm_coordination_tool(&ctx.log);
                                                }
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
                                        AcpUpdateEvent::ToolCallUpdate { call_id, subagent_id, status, summary } => {
                                            let is_terminal = matches!(
                                                status.as_str(),
                                                "completed" | "failed" | "error" | "cancelled" | "canceled"
                                            );
                                            if let Some(worker_id) = subagent_id.as_deref() {
                                                swarm_tracker.on_tool_call_update(
                                                    &ctx.log,
                                                    worker_id,
                                                    &call_id,
                                                    &status,
                                                    &summary,
                                                );
                                            }
                                            if is_terminal {
                                                ctx.log.record_session(
                                                    FrontendEvent::ToolResult(ToolResultDto {
                                                        request_id: ctx.request_id.clone(),
                                                        session_id: ctx.session_id.clone(),
                                                        turn_id: ctx.turn_id.clone(),
                                                        call_id,
                                                        result_summary: sanitize_diagnostic_text(&summary),
                                                        is_err: matches!(
                                                            status.as_str(),
                                                            "failed" | "error" | "cancelled" | "canceled"
                                                        ),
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
                                        AcpUpdateEvent::AvailableCommands(cmds) => {
                                            record_available_commands_update(
                                                &ctx.shared,
                                                &ctx.spec.id,
                                                cmds,
                                            );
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

    let (settle_status, settle_summary) = if cancelled {
        (SubagentTerminalStatus::Cancelled, "Stopped by user")
    } else if turn_error.is_some() {
        (SubagentTerminalStatus::Failed, "Turn failed")
    } else {
        (SubagentTerminalStatus::Completed, "Completed with turn")
    };
    swarm_tracker.settle_all(&ctx.log, settle_status, settle_summary);

    let reusable = if keep_conn && turn_error.is_none() {
        Some(conn)
    } else {
        conn.close_gracefully().await;
        None
    };

    let assistant_message = if streamed_text.trim().is_empty() {
        last_non_empty_segment.map(|(mid, text)| (mid, text, None))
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

/// Split an ACP `toolCallId` formatted as `<worker_conversation_id>:<tool_call_id>`.
///
/// Only accepts a UUID or a worker/conversation-style identifier prefix (length 12..=64,
/// ASCII `[A-Za-z0-9_-]`, containing at least one digit) with a non-empty remainder so
/// ordinary tool IDs and namespaced tools (e.g. `mcp:read_file`, `http://...`) remain
/// attributed to the coordinator (`None`).
pub fn split_worker_tool_call_id(raw_id: &str) -> (Option<String>, String) {
    let Some((prefix, rest)) = raw_id.split_once(':') else {
        return (None, raw_id.to_owned());
    };
    let prefix = prefix.trim();
    let rest = rest.trim();
    if prefix.is_empty() || rest.is_empty() || rest.starts_with("//") {
        return (None, raw_id.to_owned());
    }
    let looks_like_uuid = Uuid::parse_str(prefix).is_ok();
    let looks_like_worker_id = (12..=64).contains(&prefix.len())
        && prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && prefix.bytes().any(|b| b.is_ascii_digit());
    if looks_like_uuid || looks_like_worker_id {
        (Some(prefix.to_owned()), rest.to_owned())
    } else {
        (None, raw_id.to_owned())
    }
}

/// Returns `true` for coordinator swarm coordination tools (`swarm`, `read_board`,
/// `post_message`, `swarm_wait`), optionally prefixed by a tool namespace (`ns:tool` / `ns.tool`).
pub fn is_swarm_coordination_tool(tool_name: &str) -> bool {
    let trimmed = tool_name.trim();
    let leaf = trimmed
        .rsplit([':', '.', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    matches!(
        leaf.to_ascii_lowercase().as_str(),
        "swarm" | "read_board" | "post_message" | "swarm_wait"
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AcpSwarmPlanGoal {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub line: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AcpSwarmPlanThread {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub tasks: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AcpSwarmPlan {
    #[serde(default)]
    pub goal: Option<AcpSwarmPlanGoal>,
    #[serde(default)]
    pub tasks: BTreeMap<String, String>,
    #[serde(default)]
    pub threads: Vec<AcpSwarmPlanThread>,
}

/// Fail-soft, tolerant parser for ACP swarm `plan.json` files.
/// Never panics and tolerates missing, partial, or differently typed fields.
pub fn parse_acp_swarm_plan(raw: &str) -> Option<AcpSwarmPlan> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let obj = value.as_object()?;
    let goal = obj.get("goal").and_then(|g| {
        let gobj = g.as_object()?;
        let title = gobj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let line = gobj
            .get("line")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        (title.is_some() || line.is_some()).then_some(AcpSwarmPlanGoal { title, line })
    });
    let mut tasks = BTreeMap::new();
    if let Some(tobj) = obj.get("tasks").and_then(Value::as_object) {
        for (k, v) in tobj {
            let key = k.trim();
            if key.is_empty() {
                continue;
            }
            let desc = v
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if let Some(desc) = desc {
                tasks.insert(key.to_owned(), desc);
            }
        }
    }
    let mut threads = Vec::new();
    if let Some(arr) = obj.get("threads").and_then(Value::as_array) {
        for item in arr {
            let Some(th) = item.as_object() else {
                continue;
            };
            let id = th
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let title = th
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let thread_goal = th
                .get("goal")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let thread_tasks = th
                .get("tasks")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|t| {
                            t.as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .or_else(|| {
                                    t.as_object()
                                        .and_then(|o| o.get("title").or_else(|| o.get("name")))
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned)
                                })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            threads.push(AcpSwarmPlanThread {
                id,
                title,
                goal: thread_goal,
                tasks: thread_tasks,
            });
        }
    }
    if goal.is_none() && tasks.is_empty() && threads.is_empty() {
        return None;
    }
    Some(AcpSwarmPlan {
        goal,
        tasks,
        threads,
    })
}

/// Build the fail-soft path `<isolated_app_data>/brain/<acp_session_id>/.system_generated/swarm/plan.json`,
/// returning `None` if `acp_session_id` is empty or contains path separators / traversal.
pub fn acp_swarm_plan_path(isolated_app_data: &Path, acp_session_id: &str) -> Option<PathBuf> {
    let sid = acp_session_id.trim();
    if sid.is_empty()
        || sid.contains('/')
        || sid.contains('\\')
        || sid.contains("..")
        || sid.contains('\0')
    {
        return None;
    }
    Some(
        isolated_app_data
            .join("brain")
            .join(sid)
            .join(".system_generated")
            .join("swarm")
            .join("plan.json"),
    )
}

/// Event-driven mtime-cached reader for `plan.json` (zero background polling).
#[derive(Default)]
pub struct AcpSwarmPlanCache {
    last_mtime: Option<SystemTime>,
    last_len: Option<u64>,
    cached: Option<AcpSwarmPlan>,
}

impl AcpSwarmPlanCache {
    /// Returns `(current_plan, did_change)`.
    pub fn load_if_changed(&mut self, path: &Path) -> (Option<&AcpSwarmPlan>, bool) {
        let Ok(meta) = std::fs::metadata(path) else {
            return (self.cached.as_ref(), false);
        };
        let mtime = meta.modified().ok();
        let len = Some(meta.len());
        if mtime.is_some() && mtime == self.last_mtime && len == self.last_len {
            return (self.cached.as_ref(), false);
        }
        let Ok(raw) = std::fs::read_to_string(path) else {
            return (self.cached.as_ref(), false);
        };
        self.last_mtime = mtime;
        self.last_len = len;
        let next = parse_acp_swarm_plan(&raw);
        let changed = next != self.cached;
        if next.is_some() {
            self.cached = next;
        }
        (self.cached.as_ref(), changed && self.cached.is_some())
    }
}

struct AcpWorkerState {
    ordinal: usize,
    title: String,
    task_preview: Option<String>,
    task_count: usize,
    steps: u32,
    active_tool: Option<String>,
    summary_line: Option<String>,
    started_at_ms: u64,
    settled: bool,
}

/// Tracks ACP swarm workers within a single coordinator turn and projects them into
/// Skarn's existing `RuntimeEvent::Subagent*` + `SwarmPlanUpdated` pipeline.
pub(crate) struct AcpSwarmTracker {
    parent_session_id: SessionId,
    plan_path: Option<PathBuf>,
    plan_cache: AcpSwarmPlanCache,
    workers: BTreeMap<String, AcpWorkerState>,
    order: Vec<String>,
}

impl AcpSwarmTracker {
    pub(crate) fn new(
        parent_session_id: SessionId,
        isolated_app_data: Option<PathBuf>,
        acp_session_id: String,
    ) -> Self {
        let plan_path = isolated_app_data
            .as_deref()
            .and_then(|dir| acp_swarm_plan_path(dir, &acp_session_id));
        Self {
            parent_session_id,
            plan_path,
            plan_cache: AcpSwarmPlanCache::default(),
            workers: BTreeMap::new(),
            order: Vec::new(),
        }
    }

    fn worker_meta_from_plan(plan: &AcpSwarmPlan, worker_id: &str) -> Option<SwarmWorkerMeta> {
        let thread = plan
            .threads
            .iter()
            .find(|th| th.id.as_deref() == Some(worker_id))?;
        let title = thread.title.clone()?;
        let task_count = thread.tasks.len();
        let task_preview = thread
            .goal
            .clone()
            .or_else(|| thread.tasks.first().cloned())
            .or_else(|| {
                plan.tasks
                    .get(&title)
                    .cloned()
                    .or_else(|| plan.tasks.get(worker_id).cloned())
            });
        Some(SwarmWorkerMeta {
            id: worker_id.to_owned(),
            title,
            task_preview,
            task_count,
        })
    }

    fn refresh_plan(&mut self, log: &crate::state::EventLog) {
        let Some(path) = self.plan_path.clone() else {
            return;
        };
        let (plan_opt, changed) = self.plan_cache.load_if_changed(&path);
        let Some(plan) = plan_opt.cloned() else {
            return;
        };
        let mut updated_workers = Vec::new();
        for worker_id in &self.order {
            if let Some(meta) = Self::worker_meta_from_plan(&plan, worker_id) {
                if let Some(state) = self.workers.get_mut(worker_id) {
                    if state.title != meta.title
                        || state.task_preview != meta.task_preview
                        || state.task_count != meta.task_count
                    {
                        state.title = meta.title.clone();
                        state.task_preview = meta.task_preview.clone();
                        state.task_count = meta.task_count;
                    }
                }
                updated_workers.push(meta);
            }
        }
        // Also emit thread metadata for any plan.json threads not yet seen on the wire.
        for th in &plan.threads {
            let Some(tid) = th.id.as_deref() else {
                continue;
            };
            if updated_workers.iter().any(|w| w.id == tid) {
                continue;
            }
            if let Some(meta) = Self::worker_meta_from_plan(&plan, tid) {
                updated_workers.push(meta);
            }
        }
        if changed {
            let goal_title = plan.goal.as_ref().and_then(|g| g.title.clone());
            let goal_line = plan.goal.as_ref().and_then(|g| g.line.clone());
            log.emit_runtime_event(RuntimeEvent::SwarmPlanUpdated {
                parent_session_id: self.parent_session_id.clone(),
                goal_title,
                goal_line,
                workers: updated_workers,
            });
        }
    }

    fn ensure_worker(
        &mut self,
        log: &crate::state::EventLog,
        worker_id: &str,
    ) -> &mut AcpWorkerState {
        if !self.workers.contains_key(worker_id) {
            let ordinal = self.order.len() + 1;
            let now_ms = skarn_ai::now_millis();
            let (title, task_preview, task_count) = self
                .plan_cache
                .cached
                .as_ref()
                .and_then(|plan| Self::worker_meta_from_plan(plan, worker_id))
                .map(|m| (m.title, m.task_preview, m.task_count))
                .unwrap_or_else(|| (format!("Worker {ordinal}"), None, 0));
            self.order.push(worker_id.to_owned());
            self.workers.insert(
                worker_id.to_owned(),
                AcpWorkerState {
                    ordinal,
                    title: title.clone(),
                    task_preview: task_preview.clone(),
                    task_count,
                    steps: 0,
                    active_tool: None,
                    summary_line: Some("Starting…".to_owned()),
                    started_at_ms: now_ms,
                    settled: false,
                },
            );
            log.emit_runtime_event(RuntimeEvent::SubagentStarted {
                id: worker_id.to_owned(),
                parent_session_id: self.parent_session_id.clone(),
                mission: title.clone(),
                policy: SubagentPolicyDto::ReadOnly,
                max_steps: 0,
                started_at_ms: now_ms,
            });
            if task_preview.is_some() || task_count > 0 {
                log.emit_runtime_event(RuntimeEvent::SwarmPlanUpdated {
                    parent_session_id: self.parent_session_id.clone(),
                    goal_title: self
                        .plan_cache
                        .cached
                        .as_ref()
                        .and_then(|p| p.goal.as_ref())
                        .and_then(|g| g.title.clone()),
                    goal_line: self
                        .plan_cache
                        .cached
                        .as_ref()
                        .and_then(|p| p.goal.as_ref())
                        .and_then(|g| g.line.clone()),
                    workers: vec![SwarmWorkerMeta {
                        id: worker_id.to_owned(),
                        title,
                        task_preview,
                        task_count,
                    }],
                });
            }
        }
        self.workers
            .get_mut(worker_id)
            .expect("worker just inserted")
    }

    pub(crate) fn on_swarm_coordination_tool(&mut self, log: &crate::state::EventLog) {
        self.refresh_plan(log);
    }

    pub(crate) fn on_tool_call(
        &mut self,
        log: &crate::state::EventLog,
        worker_id: &str,
        call_id: &str,
        tool_name: &str,
        args_json: &str,
    ) {
        self.refresh_plan(log);
        let parent_session_id = self.parent_session_id.clone();
        let ticker = skarn_ai::format_tool_activity_ticker(tool_name, args_json);
        let state = self.ensure_worker(log, worker_id);
        state.steps = state.steps.saturating_add(1);
        state.active_tool = Some(tool_name.to_owned());
        state.summary_line = Some(ticker.clone());
        let elapsed_ms = skarn_ai::now_millis().saturating_sub(state.started_at_ms);
        let steps = state.steps;
        log.record_session(
            FrontendEvent::SubagentActivity(SubagentActivityDto::ToolCallStarted {
                child_id: worker_id.to_owned(),
                parent_session_id: parent_session_id.clone(),
                call_id: call_id.to_owned(),
                tool_name: tool_name.to_owned(),
                args_json: args_json.to_owned(),
            }),
            RequestId::new(worker_id.to_owned()).ok(),
            parent_session_id.clone(),
        );
        log.emit_runtime_event(RuntimeEvent::SubagentProgress {
            id: worker_id.to_owned(),
            parent_session_id,
            step: steps,
            max_steps: 0,
            active_tool: Some(tool_name.to_owned()),
            summary_line: Some(ticker),
            elapsed_ms,
        });
    }

    pub(crate) fn on_tool_call_update(
        &mut self,
        log: &crate::state::EventLog,
        worker_id: &str,
        call_id: &str,
        status: &str,
        summary: &str,
    ) {
        self.refresh_plan(log);
        let parent_session_id = self.parent_session_id.clone();
        let is_terminal = matches!(status, "completed" | "failed" | "error");
        let is_err = matches!(status, "failed" | "error");
        let clean = sanitize_diagnostic_text(summary);
        let state = self.ensure_worker(log, worker_id);
        let steps = state.steps;
        let elapsed_ms = skarn_ai::now_millis().saturating_sub(state.started_at_ms);
        if is_terminal {
            state.active_tool = None;
            if !clean.trim().is_empty() {
                state.summary_line = Some(clean.clone());
            }
            log.record_session(
                FrontendEvent::SubagentActivity(SubagentActivityDto::ToolResult {
                    child_id: worker_id.to_owned(),
                    parent_session_id: parent_session_id.clone(),
                    call_id: call_id.to_owned(),
                    result_summary: clean.clone(),
                    is_err,
                }),
                RequestId::new(worker_id.to_owned()).ok(),
                parent_session_id.clone(),
            );
            log.emit_runtime_event(RuntimeEvent::SubagentProgress {
                id: worker_id.to_owned(),
                parent_session_id,
                step: steps,
                max_steps: 0,
                active_tool: None,
                summary_line: (!clean.trim().is_empty()).then_some(clean),
                elapsed_ms,
            });
        } else {
            let line = if clean.trim().is_empty() {
                None
            } else {
                state.summary_line = Some(clean.clone());
                Some(clean)
            };
            log.emit_runtime_event(RuntimeEvent::SubagentProgress {
                id: worker_id.to_owned(),
                parent_session_id,
                step: steps,
                max_steps: 0,
                active_tool: state.active_tool.clone(),
                summary_line: line,
                elapsed_ms,
            });
        }
    }

    pub(crate) fn on_permission_requested(
        &mut self,
        log: &crate::state::EventLog,
        worker_id: &str,
        tool_name: &str,
    ) {
        self.refresh_plan(log);
        let parent_session_id = self.parent_session_id.clone();
        let state = self.ensure_worker(log, worker_id);
        state.active_tool = Some(tool_name.to_owned());
        state.summary_line = Some("Waiting approval".to_owned());
        let steps = state.steps;
        let elapsed_ms = skarn_ai::now_millis().saturating_sub(state.started_at_ms);
        log.record_session(
            FrontendEvent::SubagentActivity(SubagentActivityDto::StateChanged {
                child_id: worker_id.to_owned(),
                parent_session_id: parent_session_id.clone(),
                state: SubagentRunState::AwaitingApproval,
                tool_name: Some(tool_name.to_owned()),
            }),
            RequestId::new(worker_id.to_owned()).ok(),
            parent_session_id.clone(),
        );
        log.emit_runtime_event(RuntimeEvent::SubagentProgress {
            id: worker_id.to_owned(),
            parent_session_id,
            step: steps,
            max_steps: 0,
            active_tool: Some(tool_name.to_owned()),
            summary_line: Some("Waiting approval".to_owned()),
            elapsed_ms,
        });
    }

    pub(crate) fn on_permission_resolved(&mut self, log: &crate::state::EventLog, worker_id: &str) {
        let Some(state) = self.workers.get_mut(worker_id) else {
            return;
        };
        if state.settled {
            return;
        }
        let next_line = state
            .active_tool
            .as_deref()
            .map(|t| format!("Running {t}"))
            .unwrap_or_else(|| "Running…".to_owned());
        state.summary_line = Some(next_line.clone());
        let steps = state.steps;
        let active_tool = state.active_tool.clone();
        let elapsed_ms = skarn_ai::now_millis().saturating_sub(state.started_at_ms);
        let parent_session_id = self.parent_session_id.clone();
        log.emit_runtime_event(RuntimeEvent::SubagentProgress {
            id: worker_id.to_owned(),
            parent_session_id,
            step: steps,
            max_steps: 0,
            active_tool,
            summary_line: Some(next_line),
            elapsed_ms,
        });
    }

    pub(crate) fn settle_all(
        &mut self,
        log: &crate::state::EventLog,
        status: SubagentTerminalStatus,
        summary: &str,
    ) {
        if self.order.is_empty() {
            return;
        }
        let now_ms = skarn_ai::now_millis();
        for worker_id in self.order.clone() {
            let Some(state) = self.workers.get_mut(&worker_id) else {
                continue;
            };
            if state.settled {
                continue;
            }
            state.settled = true;
            state.active_tool = None;
            let elapsed_ms = now_ms.saturating_sub(state.started_at_ms);
            let final_summary = state
                .summary_line
                .clone()
                .filter(|s| !s.trim().is_empty() && s != "Waiting approval" && s != "Starting…")
                .unwrap_or_else(|| summary.to_owned());
            let _ = state.ordinal;
            log.emit_runtime_event(RuntimeEvent::SubagentFinished {
                id: worker_id,
                parent_session_id: self.parent_session_id.clone(),
                status,
                steps_used: state.steps,
                max_steps: 0,
                elapsed_ms,
                summary: final_summary,
            });
        }
    }
}

/// Normalized ACP v1 `session/update` notification variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpUpdateEvent {
    MessageChunk(String),
    ThoughtChunk,
    ToolCall {
        call_id: String,
        subagent_id: Option<String>,
        tool_name: String,
        args_json: String,
    },
    ToolCallUpdate {
        call_id: String,
        subagent_id: Option<String>,
        status: String,
        summary: String,
    },
    AvailableCommands(Vec<PlaneSlashCommand>),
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
        "available_commands_update" => {
            match crate::plane_discovery::parse_available_commands_update(params) {
                Some(cmds) => AcpUpdateEvent::AvailableCommands(cmds),
                None => AcpUpdateEvent::Ignore,
            }
        }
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
            let (subagent_id, _) = split_worker_tool_call_id(&call_id);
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
                subagent_id,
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
            let (subagent_id, _) = split_worker_tool_call_id(&call_id);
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
                subagent_id,
                status,
                summary,
            }
        }
        _ => AcpUpdateEvent::Ignore,
    }
}

/// Parse an ACP v1 `session/request_permission` request into
/// `(tool_name, path_or_command, diff_or_input, options, subagent_id)`.
pub fn parse_acp_permission_request(
    params: &Value,
) -> (
    String,
    String,
    Option<String>,
    Vec<AcpPermissionOption>,
    Option<String>,
) {
    let tool = params.get("toolCall");
    let raw_call_id = tool
        .and_then(|t| t.get("toolCallId"))
        .or_else(|| params.get("toolCallId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let (subagent_id, _) = split_worker_tool_call_id(raw_call_id);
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
    (
        tool_name,
        path_or_command,
        diff_or_input,
        options,
        subagent_id,
    )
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
                subagent_id: None,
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
                subagent_id: None,
                status: "completed".into(),
                summary: "file contents".into(),
            }
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": { "sessionUpdate": "usage_update", "used": 0, "size": 1048576 }
            })),
            AcpUpdateEvent::Ignore
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        { "name": "swarm", "description": "Run swarm" },
                        { "name": "/boost", "description": "Boost", "input": { "hint": "goal" } }
                    ]
                }
            })),
            AcpUpdateEvent::AvailableCommands(vec![
                PlaneSlashCommand {
                    name: "swarm".into(),
                    description: "Run swarm".into(),
                    input_hint: None,
                },
                PlaneSlashCommand {
                    name: "boost".into(),
                    description: "Boost".into(),
                    input_hint: Some("goal".into()),
                },
            ])
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": { "sessionUpdate": "future_acp_update_v9" }
            })),
            AcpUpdateEvent::Ignore
        );

        let (_name, target, _input, options, subagent_id) = parse_acp_permission_request(&json!({
            "toolCall": { "toolCallId": "tc2", "title": "Run cargo test", "kind": "execute" },
            "options": [
                { "optionId": "allow-1", "name": "Allow once", "kind": "allow_once" },
                { "optionId": "allow-all", "name": "Always allow", "kind": "allow_always" },
                { "optionId": "deny-1", "name": "Reject", "kind": "reject_once" }
            ]
        }));
        assert!(subagent_id.is_none());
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
        assert_eq!(args[2], skarn_fs::display_path(&profile.root));
        assert_eq!(args[3], "--app-data-dir");
        assert_eq!(args[4], crate::plane_discovery::AGY_ACP_APP_DATA_SUBDIR);
        assert!(env.contains(&(
            crate::plane_discovery::AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(
            crate::plane_discovery::AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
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

    #[test]
    fn parse_antigravity_acp_meta_usage_handles_tier_only_quota_and_secret_scrubbing() {
        let pid = PlaneId::antigravity_acp();

        // Live agy v1.6.5 shape: tier metadata only, no quota percentages.
        let v165_session_new = json!({
            "sessionId": "session-test-1",
            "_meta": {
                "antigravity": {
                    "tier": {
                        "name": "Google AI Pro · Trial",
                        "id": "g1-pro-tier",
                        "upgradeUri": "https://example.invalid/upgrade"
                    }
                }
            }
        });
        let snap = parse_antigravity_acp_meta_usage(&pid, &v165_session_new, 1_766_910_000);
        assert_eq!(snap.status, PlaneUsageStatus::Unavailable);
        assert!(snap.groups.is_empty());
        assert_eq!(snap.plan_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(snap.note.as_deref(), Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE));
        assert!(!snap
            .note
            .as_deref()
            .unwrap_or("")
            .contains("agy acp --login"));

        // Future agy shape exposing quota groups & credits inside _meta.antigravity.
        let with_quota = json!({
            "_meta": {
                "antigravity": {
                    "tier": { "name": "Example Pro Tier" },
                    "usage": {
                        "credits": { "balance": 120 },
                        "groups": [
                            {
                                "name": "Gemini Models",
                                "buckets": [
                                    { "window": "five_hour", "remaining_percent": 68.0, "resets_at": 1766920800 }
                                ]
                            }
                        ]
                    }
                }
            }
        });
        let q_snap = parse_antigravity_acp_meta_usage(&pid, &with_quota, 1_766_910_100);
        assert_eq!(q_snap.status, PlaneUsageStatus::Available);
        assert_eq!(q_snap.plan_label.as_deref(), Some("Example Pro Tier"));
        assert_eq!(q_snap.credits_label.as_deref(), Some("120"));
        assert_eq!(q_snap.groups.len(), 1);
        assert_eq!(q_snap.groups[0].windows[0].label, "5h");
        assert!((q_snap.groups[0].windows[0].remaining_percent - 68.0).abs() < 0.01);
        assert_eq!(q_snap.note, None);

        // Secret-bearing tier name is scrubbed safely.
        let leaky = json!({
            "_meta": {
                "antigravity": {
                    "tier": { "name": "Bearer secret_token_value" }
                }
            }
        });
        let scrubbed = parse_antigravity_acp_meta_usage(&pid, &leaky, 1_766_910_200);
        assert_eq!(scrubbed.plan_label, None);
        assert_eq!(scrubbed.status, PlaneUsageStatus::Unavailable);
    }

    #[test]
    fn authenticated_antigravity_usage_snapshot_never_prompts_login() {
        let plane = AcpPlane::antigravity();
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        cache.replace(
            &PlaneId::antigravity_acp(),
            PlaneAuthState::Authenticated,
            Some("Google AI Pro · Trial".to_owned()),
            Vec::new(),
            None,
        );
        plane.set_discovery_cache(cache);

        // Before any probe, returns tier-aware Unavailable (never AuthRequired / --login).
        let initial = plane.usage_snapshot();
        assert_eq!(initial.status, PlaneUsageStatus::Unavailable);
        assert_eq!(initial.plan_label.as_deref(), Some("Google AI Pro · Trial"));
        assert!(!initial
            .note
            .as_deref()
            .unwrap_or("")
            .contains("agy acp --login"));

        // Even if a stale AuthRequired snapshot was cached, guard overrides it.
        plane
            .shared
            .usage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last_snapshot = Some(PlaneUsageSnapshotDto {
            plane_id: PlaneId::antigravity_acp(),
            status: PlaneUsageStatus::AuthRequired,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(1_766_910_000),
            note: Some("Run `agy acp --login` to view quota".to_owned()),
        });
        let guarded = plane.usage_snapshot();
        assert_eq!(guarded.status, PlaneUsageStatus::Unavailable);
        assert_eq!(guarded.plan_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(
            guarded.note.as_deref(),
            Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE)
        );
        assert!(!guarded
            .note
            .as_deref()
            .unwrap_or("")
            .contains("agy acp --login"));
    }

    #[cfg(unix)]
    fn write_unix_script_acp(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write unix test script");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod unix test script");
        path
    }

    #[cfg(windows)]
    fn write_windows_ps_shim_acp(dir: &Path, name: &str, ps_body: &str) -> PathBuf {
        let ps_path = dir.join(format!("{name}.ps1"));
        let cmd_path = dir.join(format!("{name}.cmd"));
        std::fs::write(&ps_path, ps_body).expect("write ps1 script");
        let cmd_body = format!(
            "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
            ps_path.display()
        );
        std::fs::write(&cmd_path, cmd_body).expect("write cmd shim");
        cmd_path
    }

    #[test]
    fn isolated_antigravity_refresh_usage_uses_acp_probe_instead_of_usage_cli() {
        let tmp = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let exe = write_unix_script_acp(
            tmp.path(),
            "fake-agy-acp-usage",
            r#"#!/bin/sh
if [ "$1" = "usage" ]; then
  echo "Error: Please sign in to view account usage." >&2
  exit 1
fi
IFS= read -r _init || exit 2
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r _new || exit 3
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"}]},"_meta":{"antigravity":{"tier":{"name":"Example AI Pro \u00b7 Trial"}}}}}'
IFS= read -r _close || true
exit 0
"#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim_acp(
            tmp.path(),
            "fake-agy-acp-usage",
            r#"
if ($args.Count -gt 0 -and $args[0] -eq 'usage') {
  [Console]::Error.WriteLine('Error: Please sign in to view account usage.')
  exit 1
}
$null = [Console]::In.ReadLine()
[Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
[Console]::Out.Flush()
$newLine = [Console]::In.ReadLine()
if ([string]::IsNullOrEmpty($newLine)) { exit 3 }
[Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"}]},"_meta":{"antigravity":{"tier":{"name":"Example AI Pro \u00b7 Trial"}}}}}')
[Console]::Out.Flush()
$null = [Console]::In.ReadLine()
exit 0
"#,
        );

        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((exe, vec!["acp".to_owned()]));
        let plane = AcpPlane::new(spec);
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        plane.set_discovery_cache(Arc::clone(&cache));
        plane.configure_usage_cache_dir(tmp.path());

        let core =
            skarn_protocol::CoreInstanceId::new(Uuid::new_v4().to_string()).expect("valid core id");
        let log = Arc::new(crate::state::EventLog::new(core));
        let mut rx = log.subscribe();
        plane.refresh_usage(Arc::clone(&log), true, None);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut got_snapshot = None;
        while std::time::Instant::now() < deadline {
            if let Ok(rt_event) = rx.try_recv() {
                if let Some(env) = rt_event.envelope() {
                    if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                        got_snapshot = Some(snapshot.clone());
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let snap = got_snapshot.expect("expected PlaneUsageUpdated event");
        assert_eq!(snap.status, PlaneUsageStatus::Unavailable);
        assert_eq!(snap.plan_label.as_deref(), Some("Example AI Pro · Trial"));
        assert_eq!(snap.note.as_deref(), Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE));
        assert!(!snap
            .note
            .as_deref()
            .unwrap_or("")
            .contains("agy acp --login"));

        let cached_entry = cache.get(&PlaneId::antigravity_acp()).expect("cache entry");
        assert_eq!(cached_entry.auth_state, PlaneAuthState::Authenticated);
        assert_eq!(
            cached_entry.account_label.as_deref(),
            Some("Example AI Pro · Trial")
        );
        assert_eq!(cached_entry.models.len(), 1);
    }

    #[test]
    fn parse_antigravity_usage_json_parses_real_sanitized_remaining_fraction_schema() {
        let pid = PlaneId::antigravity_acp();
        let fixture = r#"{
            "conversation_id": "",
            "status": "SUCCESS",
            "response": "Gemini Models\tWeekly Limit Remaining\t33%\t2027-01-04T15:28:50Z\nGemini Models\tFive Hour Limit Remaining\t0%\t2026-12-29T22:15:17Z\n",
            "duration_seconds": 0,
            "num_turns": 0,
            "usage": {
                "input_tokens": 0,
                "output_tokens": 0,
                "thinking_tokens": 0,
                "cache_read_tokens": 0,
                "total_tokens": 0
            },
            "command": {
                "name": "usage",
                "data": {
                    "description": "Within each group, models share a weekly limit and a 5-hour limit.",
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "Models within this group: Gemini Helium, Gemini Hydrogen",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.3344425559043884,
                                    "reset_time": "2027-01-04T15:28:50Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0,
                                    "reset_time": "2026-12-29T22:15:17Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude / GPT Models",
                            "description": "Models within this group: Claude, GPT",
                            "buckets": [
                                {
                                    "id": "claude-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.72,
                                    "reset_time": "2027-01-04T15:28:50Z"
                                },
                                {
                                    "id": "claude-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.5,
                                    "reset_time": "2026-12-29T22:15:17Z"
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;

        let snap = parse_antigravity_usage_json(&pid, fixture, 1_798_582_200);
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.groups.len(), 2);
        assert_eq!(snap.note, None);

        let gemini = &snap.groups[0];
        assert_eq!(gemini.name.as_deref(), Some("Gemini Models"));
        assert_eq!(gemini.windows.len(), 2);
        assert_eq!(gemini.windows[0].label, "5h");
        assert!((gemini.windows[0].remaining_percent - 0.0).abs() < 0.01);
        assert_eq!(gemini.windows[0].resets_at_epoch_secs, Some(1_798_582_517));
        assert_eq!(gemini.windows[1].label, "7d");
        assert!((gemini.windows[1].remaining_percent - 33.444).abs() < 0.05);
        assert_eq!(gemini.windows[1].resets_at_epoch_secs, Some(1_799_076_530));

        let other = &snap.groups[1];
        assert_eq!(other.name.as_deref(), Some("Claude / GPT Models"));
        assert_eq!(other.windows.len(), 2);
        assert_eq!(other.windows[0].label, "5h");
        assert!((other.windows[0].remaining_percent - 50.0).abs() < 0.01);
        assert_eq!(other.windows[1].label, "7d");
        assert!((other.windows[1].remaining_percent - 72.0).abs() < 0.01);
    }

    #[test]
    fn isolated_antigravity_usage_home_probe_runs_usage_cli_and_preserves_plan_label() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());
        crate::plane_discovery::ensure_antigravity_profile_dirs(&profile).unwrap();
        std::fs::write(
            crate::plane_discovery::antigravity_source_token_path(&profile),
            b"opaque-test-fixture",
        )
        .unwrap();

        #[cfg(unix)]
        let exe = write_unix_script_acp(
            tmp.path(),
            "fake-agy-usage-home",
            r#"#!/bin/sh
if [ "$1" != "usage" ] || [ "$2" != "--json" ]; then
  echo "unexpected args" >&2
  exit 2
fi
if [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" != "1" ] || [ "$AGY_ACP_FORCE_FILE_TOKEN_STORAGE" != "1" ] || [ "$AGY_CLI_DISABLE_AUTO_UPDATE" != "true" ]; then
  echo "missing env" >&2
  exit 3
fi
if [ ! -f "$HOME/.gemini/antigravity-cli/antigravity-oauth-token" ]; then
  echo "missing synced token" >&2
  exit 4
fi
printf '%s\n' '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.4,"reset_time":"2027-01-04T15:28:50Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-29T22:15:17Z"}]}]}}}'
exit 0
"#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim_acp(
            tmp.path(),
            "fake-agy-usage-home",
            r#"
if ($args.Count -lt 2 -or $args[0] -ne 'usage' -or $args[1] -ne '--json') {
  [Console]::Error.WriteLine('unexpected args')
  exit 2
}
if ($env:AGY_CLI_FORCE_FILE_TOKEN_STORAGE -ne '1' -or $env:AGY_ACP_FORCE_FILE_TOKEN_STORAGE -ne '1' -or $env:AGY_CLI_DISABLE_AUTO_UPDATE -ne 'true') {
  [Console]::Error.WriteLine('missing env')
  exit 3
}
$tok = Join-Path $env:USERPROFILE '.gemini\antigravity-cli\antigravity-oauth-token'
if (-not (Test-Path -LiteralPath $tok)) {
  [Console]::Error.WriteLine('missing synced token')
  exit 4
}
[Console]::Out.WriteLine('{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.4,"reset_time":"2027-01-04T15:28:50Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-29T22:15:17Z"}]}]}}}')
exit 0
"#,
        );

        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((exe, vec!["acp".to_owned()]));
        let plane = AcpPlane::new(spec);
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        cache.replace(
            &PlaneId::antigravity_acp(),
            PlaneAuthState::Authenticated,
            Some("Example AI Pro · Trial".to_owned()),
            Vec::new(),
            None,
        );
        plane.set_discovery_cache(cache);
        plane.configure_usage_cache_dir(tmp.path());

        let core =
            skarn_protocol::CoreInstanceId::new(Uuid::new_v4().to_string()).expect("valid core id");
        let log = Arc::new(crate::state::EventLog::new(core));
        let mut rx = log.subscribe();
        plane.refresh_usage(Arc::clone(&log), false, None);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut got_snapshot = None;
        while std::time::Instant::now() < deadline {
            if let Ok(rt_event) = rx.try_recv() {
                if let Some(env) = rt_event.envelope() {
                    if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                        got_snapshot = Some(snapshot.clone());
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let snap = got_snapshot.expect("expected PlaneUsageUpdated event");
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.plan_label.as_deref(), Some("Example AI Pro · Trial"));
        assert_eq!(snap.groups.len(), 1);
        assert_eq!(snap.groups[0].windows[0].label, "5h");
        assert!((snap.groups[0].windows[0].remaining_percent - 80.0).abs() < 0.01);
        assert_eq!(snap.groups[0].windows[1].label, "7d");
        assert!((snap.groups[0].windows[1].remaining_percent - 40.0).abs() < 0.01);
        assert!(
            AGY_USAGE_PROBE_TIMEOUT >= Duration::from_secs(15),
            "agy usage --json cold calls need >5s headroom"
        );
    }

    #[test]
    fn record_available_commands_update_retains_non_empty_and_notifies_listener() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_exe = tmp.path().join("fake-agy");
        std::fs::write(&fake_exe, b"").expect("write dummy executable");
        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((fake_exe, vec!["acp".to_owned()]));
        let plane = AcpPlane::new(spec);
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);
        cache.set_change_listener(Arc::new(move |pid| {
            assert_eq!(pid.as_str(), "antigravity_acp");
            calls_cb.fetch_add(1, Ordering::Relaxed);
        }));
        plane.set_discovery_cache(Arc::clone(&cache));

        let cmds = vec![PlaneSlashCommand {
            name: "swarm".into(),
            description: "Run swarm".into(),
            input_hint: None,
        }];
        record_available_commands_update(&plane.shared, &PlaneId::antigravity_acp(), cmds.clone());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(plane.descriptor().slash_commands, cmds);

        // Identical list does not double-notify.
        record_available_commands_update(&plane.shared, &PlaneId::antigravity_acp(), cmds.clone());
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Empty update retains previously cached non-empty commands.
        record_available_commands_update(&plane.shared, &PlaneId::antigravity_acp(), Vec::new());
        assert_eq!(plane.descriptor().slash_commands, cmds);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn acp_plane_usage_refresh_deduplicates_in_flight_and_respects_cooldown() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());
        crate::plane_discovery::ensure_antigravity_profile_dirs(&profile).unwrap();
        std::fs::write(
            crate::plane_discovery::antigravity_source_token_path(&profile),
            b"opaque-dedup-fixture",
        )
        .unwrap();
        let counter_path = tmp.path().join("probe-count.txt");
        let counter_str = skarn_fs::display_path(&counter_path);

        #[cfg(unix)]
        let exe = {
            let escaped = counter_str.replace('\'', "'\\''");
            write_unix_script_acp(
                tmp.path(),
                "fake-agy-usage-dedup",
                &format!(
                    r#"#!/bin/sh
printf '1\n' >> '{escaped}'
sleep 0.25
printf '%s\n' '{{"status":"SUCCESS","command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-29T22:15:17Z"}}]}}]}}}}}}'
exit 0
"#
                ),
            )
        };
        #[cfg(windows)]
        let exe = {
            let escaped = counter_str.replace('\'', "''");
            write_windows_ps_shim_acp(
                tmp.path(),
                "fake-agy-usage-dedup",
                &format!(
                    r#"
Add-Content -LiteralPath '{escaped}' -Value '1'
Start-Sleep -Milliseconds 250
[Console]::Out.WriteLine('{{"status":"SUCCESS","command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-29T22:15:17Z"}}]}}]}}}}}}')
exit 0
"#
                ),
            )
        };

        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((exe, vec!["acp".to_owned()]));
        let plane = AcpPlane::new(spec);
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        cache.replace(
            &PlaneId::antigravity_acp(),
            PlaneAuthState::Authenticated,
            Some("Example Plan".to_owned()),
            Vec::new(),
            None,
        );
        plane.set_discovery_cache(cache);
        plane.configure_usage_cache_dir(tmp.path());

        let core =
            skarn_protocol::CoreInstanceId::new(Uuid::new_v4().to_string()).expect("valid core id");
        let log = Arc::new(crate::state::EventLog::new(core));
        let mut rx = log.subscribe();

        let wait_for_usage =
            |rx: &mut tokio::sync::broadcast::Receiver<crate::events::RuntimeEvent>| {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while std::time::Instant::now() < deadline {
                    if let Ok(rt_event) = rx.try_recv() {
                        if let Some(env) = rt_event.envelope() {
                            if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                                return snapshot.clone();
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                panic!("timed out waiting for PlaneUsageUpdated");
            };

        // Two concurrent non-forced refreshes coalesce into a single probe subprocess.
        plane.refresh_usage(Arc::clone(&log), false, None);
        plane.refresh_usage(Arc::clone(&log), false, None);
        let first = wait_for_usage(&mut rx);
        assert_eq!(first.status, PlaneUsageStatus::Available);
        // Let any duplicate task (if dedup were broken) finish writing to the counter file.
        std::thread::sleep(Duration::from_millis(350));
        let count_lines = |p: &std::path::Path| -> usize {
            std::fs::read_to_string(p)
                .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
                .unwrap_or(0)
        };
        assert_eq!(
            count_lines(&counter_path),
            1,
            "concurrent refreshes must coalesce into one subprocess"
        );

        // Immediate non-forced refresh within USAGE_CACHE_TTL serves cache with zero new spawn.
        plane.refresh_usage(Arc::clone(&log), false, None);
        let cached = wait_for_usage(&mut rx);
        assert_eq!(cached.status, PlaneUsageStatus::Available);
        assert_eq!(
            count_lines(&counter_path),
            1,
            "non-forced refresh within cooldown must reuse cached snapshot"
        );

        // Explicit forced refresh bypasses cooldown and spawns a second subprocess.
        plane.refresh_usage(Arc::clone(&log), true, None);
        let forced = wait_for_usage(&mut rx);
        assert_eq!(forced.status, PlaneUsageStatus::Available);
        assert_eq!(
            count_lines(&counter_path),
            2,
            "forced refresh must bypass cooldown"
        );
    }

    #[test]
    fn split_worker_tool_call_id_and_swarm_tool_detection_handle_edge_cases() {
        let worker_uuid = "f47ac10b-58cc-4372-a567-0e02b2c3d479";
        assert_eq!(
            split_worker_tool_call_id(&format!("{worker_uuid}:call-42")),
            (Some(worker_uuid.to_owned()), "call-42".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id("worker-alpha-1:read_file"),
            (Some("worker-alpha-1".to_owned()), "read_file".to_owned())
        );
        // Ordinary / namespaced IDs remain coordinator calls.
        assert_eq!(
            split_worker_tool_call_id("call_12345"),
            (None, "call_12345".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id("mcp:read_file"),
            (None, "mcp:read_file".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id("tool:abc"),
            (None, "tool:abc".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id("http://example.com"),
            (None, "http://example.com".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id(":call-1"),
            (None, ":call-1".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id(&format!("{worker_uuid}:")),
            (None, format!("{worker_uuid}:"))
        );

        // Swarm coordination tool names (optionally namespaced).
        assert!(is_swarm_coordination_tool("swarm"));
        assert!(is_swarm_coordination_tool("default_api:swarm"));
        assert!(is_swarm_coordination_tool("acp.read_board"));
        assert!(is_swarm_coordination_tool("post_message"));
        assert!(is_swarm_coordination_tool("swarm_wait"));
        assert!(!is_swarm_coordination_tool("read_file"));
        assert!(!is_swarm_coordination_tool("edit_file"));

        // ACP update & permission parsing preserve full call_id and populate subagent_id.
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": format!("{worker_uuid}:tc-9"),
                    "title": "read_file",
                    "rawInput": { "path": "Cargo.toml" }
                }
            })),
            AcpUpdateEvent::ToolCall {
                call_id: format!("{worker_uuid}:tc-9"),
                subagent_id: Some(worker_uuid.to_owned()),
                tool_name: "read_file".into(),
                args_json: r#"{"path":"Cargo.toml"}"#.into(),
            }
        );
        let (_, _, _, _, perm_worker) = parse_acp_permission_request(&json!({
            "toolCall": {
                "toolCallId": format!("{worker_uuid}:perm-1"),
                "title": "Run tests",
                "kind": "execute"
            },
            "options": [
                { "optionId": "allow-1", "name": "Allow", "kind": "allow_once" }
            ]
        }));
        assert_eq!(perm_worker.as_deref(), Some(worker_uuid));
    }

    #[test]
    fn acp_swarm_plan_cache_enriches_workers_and_tolerates_partial_or_malformed_json() {
        assert!(parse_acp_swarm_plan("").is_none());
        assert!(parse_acp_swarm_plan("{not json").is_none());
        assert!(parse_acp_swarm_plan("{}").is_none());

        let partial = parse_acp_swarm_plan(r#"{"goal":{"title":"Audit runtime"}}"#)
            .expect("partial goal-only plan should parse");
        assert_eq!(
            partial.goal.as_ref().and_then(|g| g.title.as_deref()),
            Some("Audit runtime")
        );
        assert!(partial.threads.is_empty());

        let tmp = tempfile::tempdir().expect("tempdir");
        let acp_sid = "sess-swarm-01";
        let plan_path = acp_swarm_plan_path(tmp.path(), acp_sid).expect("valid plan path");
        assert!(acp_swarm_plan_path(tmp.path(), "../escape").is_none());
        assert!(acp_swarm_plan_path(tmp.path(), "a/b").is_none());

        let mut cache = AcpSwarmPlanCache::default();
        // Absent file returns None cleanly without error.
        let (absent, changed) = cache.load_if_changed(&plan_path);
        assert!(absent.is_none());
        assert!(!changed);

        std::fs::create_dir_all(plan_path.parent().expect("parent")).expect("mkdir");
        let worker_id = "11111111-2222-3333-4444-555555555555";
        std::fs::write(
            &plan_path,
            json!({
                "goal": { "title": "Ship Tracks 2.2 and 3.2", "line": "Parallel workers" },
                "tasks": { "researcher": "Inspect ACP wire framing" },
                "threads": [{
                    "id": worker_id,
                    "title": "ACP Researcher",
                    "goal": "Map worker tool IDs",
                    "tasks": ["Check tool_call", "Check permissions"]
                }]
            })
            .to_string(),
        )
        .expect("write plan.json");

        let (loaded, did_change) = cache.load_if_changed(&plan_path);
        assert!(did_change);
        let plan = loaded.expect("plan loaded");
        assert_eq!(
            plan.goal.as_ref().and_then(|g| g.title.as_deref()),
            Some("Ship Tracks 2.2 and 3.2")
        );
        assert_eq!(plan.threads.len(), 1);
        assert_eq!(plan.threads[0].tasks.len(), 2);

        // Unchanged file hits mtime+size cache.
        let (_, changed_again) = cache.load_if_changed(&plan_path);
        assert!(!changed_again);
    }

    #[test]
    fn acp_swarm_tracker_lifecycle_settles_workers_cleanly_on_turn_end() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let acp_sid = "sess-lifecycle-01";
        let worker_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let plan_path = acp_swarm_plan_path(tmp.path(), acp_sid).expect("plan path");
        std::fs::create_dir_all(plan_path.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &plan_path,
            json!({
                "goal": { "title": "Refactor Overview" },
                "threads": [{
                    "id": worker_id,
                    "title": "UI Worker",
                    "tasks": ["Move Overview card", "Run tests"]
                }]
            })
            .to_string(),
        )
        .expect("write plan");

        let log = crate::state::EventLog::new(
            skarn_protocol::CoreInstanceId::new("core-test-swarm").expect("core id"),
        );
        let mut rx = log.subscribe();
        let parent = SessionId::new("sess-parent-1").expect("session id");
        let mut tracker = AcpSwarmTracker::new(
            parent.clone(),
            Some(tmp.path().to_path_buf()),
            acp_sid.into(),
        );

        tracker.on_tool_call(
            &log,
            worker_id,
            &format!("{worker_id}:c1"),
            "read_file",
            r#"{"path":"src/main.rs"}"#,
        );
        tracker.on_tool_call_update(
            &log,
            worker_id,
            &format!("{worker_id}:c1"),
            "completed",
            "Read 120 lines",
        );
        tracker.on_permission_requested(&log, worker_id, "bash");
        tracker.on_permission_resolved(&log, worker_id);
        tracker.settle_all(&log, SubagentTerminalStatus::Completed, "Done");

        let mut saw_plan = false;
        let mut saw_started = false;
        let mut saw_waiting = false;
        let mut saw_finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                RuntimeEvent::SwarmPlanUpdated { goal_title, .. } => {
                    assert_eq!(goal_title.as_deref(), Some("Refactor Overview"));
                    saw_plan = true;
                }
                RuntimeEvent::SubagentStarted { id, mission, .. } => {
                    assert_eq!(id, worker_id);
                    assert_eq!(mission, "UI Worker");
                    saw_started = true;
                }
                RuntimeEvent::SubagentProgress { summary_line, .. } => {
                    if summary_line.as_deref() == Some("Waiting approval") {
                        saw_waiting = true;
                    }
                }
                RuntimeEvent::SubagentFinished {
                    id,
                    status,
                    steps_used,
                    ..
                } => {
                    assert_eq!(id, worker_id);
                    assert_eq!(status, SubagentTerminalStatus::Completed);
                    assert_eq!(steps_used, 1);
                    saw_finished = true;
                }
                _ => {}
            }
        }
        assert!(saw_plan, "expected SwarmPlanUpdated");
        assert!(saw_started, "expected SubagentStarted");
        assert!(saw_waiting, "expected Waiting approval progress");
        assert!(saw_finished, "expected SubagentFinished");
    }
}
