//! One-shot NDJSON subprocess execution plane (currently powering Claude Agent).
//!
//! Compliance invariants:
//! - Launches only the unmodified, user-installed vendor binary with fixed argv.
//! - Never reads, scrapes, copies, or proxies `~/.claude` or `CLAUDE_CODE_OAUTH_TOKEN`.
//! - Never injects outer system prompts, synthetic tools, or cross-model transcripts.
//! - Never runs background auto-titling or silent retry loops.
//! - Uses display name `"Claude Agent"` per third-party branding requirements.
//! - Inspects `is_error == true` on `result` frames even when `subtype == "success"`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use skarn_protocol::{
    AgentPhase, AgentStateDto, AgentTurnDoneDto, ChatDeltaDto, FrontendEvent, MessageId,
    PlaneCapabilities, PlaneDescriptor, PlaneId, PlaneKind, PlaneLaunchStage,
    PlaneUsageSnapshotDto, PlaneUsageStatus, ProtocolErrorDto, RequestId, ToolCallStartedDto,
    ToolResultDto, TurnId, UsageGroupDto, UsageWindowDto, UsageWindowKind,
};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::watch;
use uuid::Uuid;

use crate::cli_process::{
    canonical_cwd_path, find_executable, finish_stderr_drain, looks_like_auth_error,
    read_bounded_line, resolve_override_executable, sanitize_diagnostic_text, spawn_stderr_drain,
    user_local_cli_fallback_paths, BoundedLine, ManagedChild, MAX_STDIO_LINE_BYTES,
};
use crate::plane::{
    emit_launch_state, ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest,
};
use crate::plane_usage::{
    classify_window_name, claude_usage_cache_path, load_cached_usage, now_epoch_secs,
    parse_timestamp_epoch_secs, save_cached_usage, window_short_label, window_sort_rank,
};
use crate::sessions::SessionEngine;

type ArgBuilder = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;

/// Specification for a one-shot NDJSON CLI execution plane.
#[derive(Clone)]
pub struct ExternalCliSpec {
    pub id: PlaneId,
    pub kind: PlaneKind,
    pub display_name: String,
    pub executable_names: Vec<String>,
    pub extra_fallbacks: Vec<PathBuf>,
    pub fixed_executable: Option<PathBuf>,
    /// Extra environment variables (used only by hermetic self-reexec tests;
    /// always empty for vendor binaries).
    pub fixed_env: Vec<(String, String)>,
    /// Shared user-configured executable path override (set from `settings.plane_binaries`).
    pub user_override: Arc<Mutex<Option<String>>>,
    pub auth_guidance: String,
    pub build_args: ArgBuilder,
}

/// Map Skarn's permission mode onto Claude Code CLI permission flags.
pub fn claude_permission_args(mode: skarn_protocol::AgentModeDto) -> &'static [&'static str] {
    match mode {
        skarn_protocol::AgentModeDto::ReadOnly => &["--permission-mode", "plan"],
        skarn_protocol::AgentModeDto::Review => &[],
        skarn_protocol::AgentModeDto::Auto => &["--permission-mode", "acceptEdits"],
        skarn_protocol::AgentModeDto::Autopilot => &["--dangerously-skip-permissions"],
    }
}

impl ExternalCliSpec {
    /// Built-in preset for the unmodified user-installed `claude` CLI.
    pub fn claude_agent() -> Self {
        Self {
            id: PlaneId::claude_agent_cli(),
            kind: PlaneKind::ClaudeAgentCli,
            display_name: "Claude Agent".to_owned(),
            executable_names: vec!["claude".to_owned()],
            extra_fallbacks: user_local_cli_fallback_paths("claude"),
            fixed_executable: None,
            fixed_env: Vec::new(),
            user_override: Arc::new(Mutex::new(None)),
            auth_guidance: "Authentication required for Claude Agent. Sign in natively by \
                            running `claude auth login` in your terminal (or set your own \
                            ANTHROPIC_API_KEY), then retry."
                .to_owned(),
            build_args: Arc::new(|_| {
                vec![
                    "-p".to_owned(),
                    "--output-format".to_owned(),
                    "stream-json".to_owned(),
                    "--verbose".to_owned(),
                    "--include-partial-messages".to_owned(),
                ]
            }),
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
            approvals: false,
            vision: false,
            worktrees: true,
            steering: false,
        }
    }
}

/// Execution plane driving a one-shot NDJSON CLI subprocess per turn.
pub struct ExternalCliPlane {
    spec: ExternalCliSpec,
    cancels: Mutex<BTreeMap<RequestId, watch::Sender<bool>>>,
    last_usage: Arc<Mutex<Option<PlaneUsageSnapshotDto>>>,
    cache_path: Arc<Mutex<Option<PathBuf>>>,
}

impl ExternalCliPlane {
    pub fn new(spec: ExternalCliSpec) -> Self {
        Self {
            spec,
            cancels: Mutex::new(BTreeMap::new()),
            last_usage: Arc::new(Mutex::new(None)),
            cache_path: Arc::new(Mutex::new(None)),
        }
    }

    pub fn claude_agent() -> Self {
        Self::new(ExternalCliSpec::claude_agent())
    }
}

/// Parse a Claude Agent `stream-json` `rate_limit_event` frame.
///
/// Prefers `rate_limit_info.unifiedWindows.{five_hour, seven_day}` (fixing Claude CLI 2.1.x+
/// missing flat utilization) and falls back to legacy top-level `rateLimitType` + `utilization`.
pub fn parse_claude_rate_limit_event(
    plane_id: &PlaneId,
    val: &Value,
    updated_at_epoch_secs: i64,
) -> Option<PlaneUsageSnapshotDto> {
    let info = val
        .get("rate_limit_info")
        .or_else(|| val.get("rateLimitInfo"))
        .and_then(Value::as_object)
        .or_else(|| val.as_object())?;

    let top_status = info
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut windows = Vec::new();

    if let Some(unified) = info
        .get("unifiedWindows")
        .or_else(|| info.get("unified_windows"))
        .and_then(Value::as_object)
    {
        for (key, kind) in [
            ("five_hour", UsageWindowKind::FiveHour),
            ("seven_day", UsageWindowKind::Weekly),
        ] {
            let Some(win_obj) = unified.get(key).and_then(Value::as_object) else {
                continue;
            };
            let Some(utilization) = win_obj
                .get("utilization")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite())
            else {
                continue;
            };
            let remaining_percent = ((1.0 - utilization as f32) * 100.0).clamp(0.0, 100.0);
            let resets_at = win_obj
                .get("resetsAt")
                .or_else(|| win_obj.get("resets_at"))
                .and_then(parse_timestamp_epoch_secs);
            let status = win_obj
                .get("status")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| top_status.clone());
            windows.push(UsageWindowDto::new(
                kind,
                window_short_label(kind),
                remaining_percent,
                resets_at,
                status,
            ));
        }
    }

    // Legacy fallback when `unifiedWindows` is absent or empty.
    if windows.is_empty() {
        let raw_type = info
            .get("rateLimitType")
            .or_else(|| info.get("rate_limit_type"))
            .and_then(Value::as_str);
        let utilization = info
            .get("utilization")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite());
        if let (Some(rate_type), Some(util)) = (raw_type, utilization) {
            let kind = classify_window_name(rate_type, None);
            let remaining_percent = ((1.0 - util as f32) * 100.0).clamp(0.0, 100.0);
            let resets_at = info
                .get("resetsAt")
                .or_else(|| info.get("resets_at"))
                .and_then(parse_timestamp_epoch_secs);
            windows.push(UsageWindowDto::new(
                kind,
                window_short_label(kind),
                remaining_percent,
                resets_at,
                top_status,
            ));
        }
    }

    if windows.is_empty() {
        return None;
    }

    windows.sort_by_key(|w| window_sort_rank(w.kind));
    Some(PlaneUsageSnapshotDto {
        plane_id: plane_id.clone(),
        status: PlaneUsageStatus::Available,
        groups: vec![UsageGroupDto {
            name: None,
            windows,
        }],
        credits_label: None,
        plan_label: None,
        updated_at_epoch_secs: Some(updated_at_epoch_secs),
        note: Some("Updates on next turn".to_owned()),
    })
}

impl ExecutionPlane for ExternalCliPlane {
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
            capabilities: ExternalCliSpec::capabilities(),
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
        self.cancels
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request.request_id.clone(), cancel_tx);

        let base_args = (self.spec.build_args)(&request.payload.prompt);
        let args = if self.spec.kind == PlaneKind::ClaudeAgentCli {
            build_claude_turn_args(
                base_args,
                request.payload.mode,
                request.payload.model_id.as_deref(),
                request.payload.reasoning_effort.as_deref(),
            )
        } else {
            base_args
        };
        let prompt = request.payload.prompt;
        let env_pairs = self.spec.fixed_env.clone();
        let auth_guidance = self.spec.auth_guidance.clone();
        let display_name = self.spec.display_name.clone();
        let plane_id = self.spec.id.clone();
        let plane_kind = self.spec.kind;
        let last_usage = Arc::clone(&self.last_usage);
        let cache_path = Arc::clone(&self.cache_path);
        let engine_clone = Arc::clone(engine);
        let log = request.log;
        let request_id = request.request_id;
        let session_id = request.payload.session_id;

        crate::async_rt::spawn(async move {
            let outcome = run_claude_ndjson_turn(ClaudeTurnCtx {
                executable,
                args,
                prompt,
                cwd: workspace_root,
                env_pairs,
                auth_guidance,
                display_name,
                plane_id,
                plane_kind,
                last_usage,
                cache_path,
                log: Arc::clone(&log),
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                cancel_rx,
            })
            .await;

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
                    total_tokens: outcome.total_tokens,
                    cost_usd: outcome.cost_usd,
                    num_tools: outcome.num_tools,
                    approved: 0,
                    denied: 0,
                    completed: outcome.completed,
                    end_message: outcome.end_message,
                    model_id: outcome.model_id,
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
        _engine: &SessionEngine,
        _request: PlaneApprovalRequest,
    ) -> Result<(), ProtocolErrorDto> {
        Err(ProtocolErrorDto {
            code: "approval_not_supported".into(),
            message: format!(
                "{} runs as a one-shot CLI plane and does not support interactive approvals.",
                self.spec.display_name
            ),
            retryable: false,
            ..Default::default()
        })
    }

    fn usage_snapshot(&self) -> PlaneUsageSnapshotDto {
        if self.spec.kind != PlaneKind::ClaudeAgentCli {
            return PlaneUsageSnapshotDto::unsupported(
                self.spec.id.clone(),
                "API key / external quota",
            );
        }
        self.last_usage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_else(|| {
                PlaneUsageSnapshotDto::unavailable(self.spec.id.clone(), "Updates on next turn")
            })
    }

    fn configure_usage_cache_dir(&self, app_data_dir: &std::path::Path) {
        if self.spec.kind != PlaneKind::ClaudeAgentCli {
            return;
        }
        let path = claude_usage_cache_path(app_data_dir);
        if let Some(cached) = load_cached_usage(&path, &self.spec.id) {
            let mut guard = self.last_usage.lock().unwrap_or_else(|p| p.into_inner());
            if guard.is_none() {
                *guard = Some(cached);
            }
        }
        *self.cache_path.lock().unwrap_or_else(|p| p.into_inner()) = Some(path);
    }

    fn refresh_usage(
        &self,
        log: Arc<crate::state::EventLog>,
        _force: bool,
        _workspace_root: Option<PathBuf>,
    ) {
        // Claude usage is strictly passive (captured from `rate_limit_event` during turns).
        // Zero extra CLI or network calls; surface the cached snapshot with an honest note.
        let mut snapshot = self.usage_snapshot();
        if self.spec.kind == PlaneKind::ClaudeAgentCli {
            snapshot.note = Some("Updates on next turn".to_owned());
        }
        log.record(FrontendEvent::PlaneUsageUpdated { snapshot }, None);
    }
}

struct ClaudeTurnCtx {
    executable: PathBuf,
    args: Vec<String>,
    prompt: String,
    cwd: PathBuf,
    env_pairs: Vec<(String, String)>,
    auth_guidance: String,
    display_name: String,
    plane_id: PlaneId,
    plane_kind: PlaneKind,
    last_usage: Arc<Mutex<Option<PlaneUsageSnapshotDto>>>,
    cache_path: Arc<Mutex<Option<PathBuf>>>,
    log: Arc<crate::state::EventLog>,
    request_id: RequestId,
    session_id: skarn_protocol::SessionId,
    turn_id: TurnId,
    cancel_rx: watch::Receiver<bool>,
}

fn sanitize_claude_model_arg(raw: &str) -> Option<String> {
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
    if lower.starts_with("claude")
        || matches!(
            lower.as_str(),
            "sonnet" | "opus" | "haiku" | "fable" | "opusplan" | "best"
        )
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Strictly allow only the effort levels verified from `claude --help`:
/// `low`, `medium`, `high`, `xhigh`, `max`.
fn sanitize_claude_effort_arg(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if crate::plane_discovery::CLAUDE_SUPPORTED_EFFORTS.contains(&lower.as_str()) {
        Some(lower)
    } else {
        None
    }
}

/// Build CLI arguments for a single Claude Agent turn with sanitized permission,
/// `--model`, and `--effort` flags.
fn build_claude_turn_args(
    mut args: Vec<String>,
    mode: skarn_protocol::AgentModeDto,
    model_id: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Vec<String> {
    for flag in claude_permission_args(mode) {
        args.push((*flag).to_owned());
    }
    if let Some(model_arg) = model_id.and_then(sanitize_claude_model_arg) {
        args.push("--model".to_owned());
        args.push(model_arg);
    }
    if let Some(effort_arg) = reasoning_effort.and_then(sanitize_claude_effort_arg) {
        args.push("--effort".to_owned());
        args.push(effort_arg);
    }
    args
}

struct TurnOutcome {
    assistant_message: Option<(MessageId, String, Option<String>)>,
    total_tokens: u64,
    cost_usd: f64,
    num_tools: u32,
    completed: bool,
    end_message: String,
    model_id: Option<String>,
    error: Option<ProtocolErrorDto>,
}

async fn run_claude_ndjson_turn(mut ctx: ClaudeTurnCtx) -> TurnOutcome {
    let message_id = MessageId::new(format!("msg-{}", Uuid::new_v4())).expect("uuid msg id");
    let mut seq: u64 = 0;
    let mut streamed_text = String::new();
    let mut saw_stream_delta = false;
    let mut started_tools: BTreeSet<String> = BTreeSet::new();
    let mut num_tools: u32 = 0;
    let mut model_id: Option<String> = None;
    let mut total_tokens: u64 = 0;
    let mut cost_usd: f64 = 0.0;
    let mut result_text: Option<String> = None;
    let mut result_error: Option<ProtocolErrorDto> = None;
    let launch_started_at_ms = skarn_ai::now_millis();
    let mut launch_cleared = false;

    // ExternalCliPlane spawns a fresh subprocess per turn: emit `Spawning` until
    // the very first `stream-json` frame arrives (or cancel/error/EOF clears it).
    emit_launch_state(
        &ctx.log,
        &ctx.session_id,
        &ctx.request_id,
        &ctx.plane_id,
        Some(PlaneLaunchStage::Spawning),
        launch_started_at_ms,
    );

    let env_refs: Vec<(&str, &str)> = ctx
        .env_pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut child = match ManagedChild::spawn(
        &ctx.executable,
        &ctx.args,
        &canonical_cwd_path(&ctx.cwd),
        &env_refs,
        true,
    ) {
        Ok(child) => child,
        Err(err) => {
            emit_launch_state(
                &ctx.log,
                &ctx.session_id,
                &ctx.request_id,
                &ctx.plane_id,
                None,
                launch_started_at_ms,
            );
            let msg = format!("Failed to launch {}: {err}", ctx.display_name);
            return TurnOutcome {
                assistant_message: None,
                total_tokens: 0,
                cost_usd: 0.0,
                num_tools: 0,
                completed: false,
                end_message: msg.clone(),
                model_id: None,
                error: Some(ProtocolErrorDto::new("cli_spawn_failed", msg, false)),
            };
        }
    };

    let Some(mut stdin) = child.take_stdin() else {
        child.terminate_tree().await;
        emit_launch_state(
            &ctx.log,
            &ctx.session_id,
            &ctx.request_id,
            &ctx.plane_id,
            None,
            launch_started_at_ms,
        );
        let msg = format!("{} did not expose stdin pipe.", ctx.display_name);
        return TurnOutcome {
            assistant_message: None,
            total_tokens: 0,
            cost_usd: 0.0,
            num_tools: 0,
            completed: false,
            end_message: msg.clone(),
            model_id: None,
            error: Some(ProtocolErrorDto::new("cli_pipe_error", msg, false)),
        };
    };
    let Some(stdout) = child.take_stdout() else {
        drop(stdin);
        child.terminate_tree().await;
        emit_launch_state(
            &ctx.log,
            &ctx.session_id,
            &ctx.request_id,
            &ctx.plane_id,
            None,
            launch_started_at_ms,
        );
        let msg = format!("{} did not expose stdout pipe.", ctx.display_name);
        return TurnOutcome {
            assistant_message: None,
            total_tokens: 0,
            cost_usd: 0.0,
            num_tools: 0,
            completed: false,
            end_message: msg.clone(),
            model_id: None,
            error: Some(ProtocolErrorDto::new("cli_pipe_error", msg, false)),
        };
    };
    let (stderr_ring, stderr_task) = match child.take_stderr() {
        Some(stderr) => spawn_stderr_drain(stderr),
        None => {
            let ring = crate::cli_process::StderrRing::new();
            let handle = tokio::spawn(async {});
            (ring, handle)
        }
    };

    // Write the prompt on a dedicated task concurrently with draining stdout/stderr
    // so prompts larger than the OS pipe buffer (>64 KiB) cannot deadlock, then
    // shut down/drop stdin cleanly so `claude -p` sees EOF and starts streaming.
    let prompt_bytes = ctx.prompt.into_bytes();
    let stdin_task = tokio::spawn(async move {
        let res = match stdin.write_all(&prompt_bytes).await {
            Ok(()) => stdin.shutdown().await,
            Err(err) => Err(err),
        };
        drop(stdin);
        res
    });

    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    let mut cancelled = false;

    loop {
        tokio::select! {
            changed = ctx.cancel_rx.changed() => {
                if changed.is_ok() && *ctx.cancel_rx.borrow() {
                    cancelled = true;
                    break;
                }
            }
            line_res = read_bounded_line(&mut reader, &mut buf, MAX_STDIO_LINE_BYTES) => {
                match line_res {
                    Ok(BoundedLine::Eof) => break,
                    Ok(BoundedLine::TooLong(_)) => continue,
                    Ok(BoundedLine::Line(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        for ev in parse_claude_stream_line(trimmed) {
                            if !launch_cleared {
                                launch_cleared = true;
                                emit_launch_state(
                                    &ctx.log,
                                    &ctx.session_id,
                                    &ctx.request_id,
                                    &ctx.plane_id,
                                    None,
                                    launch_started_at_ms,
                                );
                            }
                            match ev {
                                ClaudeStreamEvent::Model(m) => {
                                    if model_id.is_none() {
                                        model_id = Some(m);
                                    }
                                }
                                ClaudeStreamEvent::Thinking => {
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
                                ClaudeStreamEvent::TextDelta(text) => {
                                    if text.is_empty() {
                                        continue;
                                    }
                                    saw_stream_delta = true;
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
                                ClaudeStreamEvent::AssistantText(text) => {
                                    if !saw_stream_delta && !text.is_empty() {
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
                                ClaudeStreamEvent::ToolStarted { call_id, tool_name, args_json } => {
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
                                ClaudeStreamEvent::ToolFinished { call_id, summary, is_err } => {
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
                                ClaudeStreamEvent::ResultOk { final_text, tokens, cost } => {
                                    if let Some(t) = final_text {
                                        result_text = Some(t);
                                    }
                                    total_tokens = total_tokens.max(tokens);
                                    if cost > cost_usd {
                                        cost_usd = cost;
                                    }
                                }
                                ClaudeStreamEvent::ResultError { message } => {
                                    let is_auth = looks_like_auth_error(&message);
                                    let clean = if is_auth {
                                        ctx.auth_guidance.clone()
                                    } else {
                                        sanitize_diagnostic_text(&message)
                                    };
                                    result_error = Some(ProtocolErrorDto {
                                        code: if is_auth {
                                            "cli_auth_required".into()
                                        } else {
                                            "cli_turn_failed".into()
                                        },
                                        message: clean,
                                        retryable: false,
                                        is_auth_error: is_auth,
                                        http_status: None,
                                    });
                                }
                                ClaudeStreamEvent::RateLimit(mut snapshot) => {
                                    if ctx.plane_kind == PlaneKind::ClaudeAgentCli {
                                        snapshot.plane_id = ctx.plane_id.clone();
                                        *ctx
                                            .last_usage
                                            .lock()
                                            .unwrap_or_else(|p| p.into_inner()) =
                                            Some(snapshot.clone());
                                        if let Some(path) = ctx
                                            .cache_path
                                            .lock()
                                            .unwrap_or_else(|p| p.into_inner())
                                            .clone()
                                        {
                                            let _ = save_cached_usage(&path, &snapshot);
                                        }
                                        ctx.log.record(
                                            FrontendEvent::PlaneUsageUpdated { snapshot },
                                            Some(ctx.request_id.clone()),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => {
                        let msg = format!("Error reading {} output: {err}", ctx.display_name);
                        result_error = Some(ProtocolErrorDto::new("cli_io_error", msg, false));
                        break;
                    }
                }
            }
        }
    }

    if cancelled {
        stdin_task.abort();
        child.terminate_tree().await;
        let _ = finish_stderr_drain(stderr_task, &stderr_ring).await;
        if !launch_cleared {
            emit_launch_state(
                &ctx.log,
                &ctx.session_id,
                &ctx.request_id,
                &ctx.plane_id,
                None,
                launch_started_at_ms,
            );
        }
        let assistant_message = if streamed_text.trim().is_empty() {
            None
        } else {
            Some((message_id, streamed_text, model_id.clone()))
        };
        return TurnOutcome {
            assistant_message,
            total_tokens,
            cost_usd,
            num_tools,
            completed: false,
            end_message: "Stopped by user".to_owned(),
            model_id,
            error: None,
        };
    }

    let exit_status = child.wait().await;
    if tokio::time::timeout(std::time::Duration::from_millis(500), stdin_task)
        .await
        .is_err()
    {
        // Timed out waiting for stdin writer after child exited; likely a stray
        // descendant still holds the read end of the pipe.
    }
    let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
    if !launch_cleared {
        emit_launch_state(
            &ctx.log,
            &ctx.session_id,
            &ctx.request_id,
            &ctx.plane_id,
            None,
            launch_started_at_ms,
        );
    }

    if let Some(err) = result_error {
        let assistant_message = if streamed_text.trim().is_empty() {
            None
        } else {
            Some((message_id, streamed_text, model_id.clone()))
        };
        return TurnOutcome {
            assistant_message,
            total_tokens,
            cost_usd,
            num_tools,
            completed: false,
            end_message: err.message.clone(),
            model_id,
            error: Some(err),
        };
    }

    match exit_status {
        Ok(status) if status.success() => {
            if streamed_text.is_empty() {
                if let Some(final_text) = result_text.filter(|t| !t.is_empty()) {
                    streamed_text = final_text.clone();
                    seq += 1;
                    ctx.log.record_session(
                        FrontendEvent::ChatDelta(ChatDeltaDto {
                            request_id: ctx.request_id.clone(),
                            session_id: ctx.session_id.clone(),
                            turn_id: ctx.turn_id.clone(),
                            message_id: message_id.clone(),
                            sequence: seq,
                            text: final_text,
                        }),
                        Some(ctx.request_id.clone()),
                        ctx.session_id.clone(),
                    );
                }
            }
            let assistant_message = if streamed_text.trim().is_empty() {
                None
            } else {
                Some((message_id, streamed_text, model_id.clone()))
            };
            TurnOutcome {
                assistant_message,
                total_tokens,
                cost_usd,
                num_tools,
                completed: true,
                end_message: "Done".to_owned(),
                model_id,
                error: None,
            }
        }
        Ok(status) => {
            let combined = if stderr_text.is_empty() {
                format!("{} exited with status {status}", ctx.display_name)
            } else {
                format!(
                    "{} exited with status {status}: {stderr_text}",
                    ctx.display_name
                )
            };
            let is_auth = looks_like_auth_error(&stderr_text);
            let message = if is_auth {
                ctx.auth_guidance.clone()
            } else {
                combined
            };
            let assistant_message = if streamed_text.trim().is_empty() {
                None
            } else {
                Some((message_id, streamed_text, model_id.clone()))
            };
            TurnOutcome {
                assistant_message,
                total_tokens,
                cost_usd,
                num_tools,
                completed: false,
                end_message: message.clone(),
                model_id,
                error: Some(ProtocolErrorDto {
                    code: if is_auth {
                        "cli_auth_required".into()
                    } else {
                        "cli_exit_nonzero".into()
                    },
                    message,
                    retryable: false,
                    is_auth_error: is_auth,
                    http_status: None,
                }),
            }
        }
        Err(err) => {
            let message = format!("Failed waiting for {}: {err}", ctx.display_name);
            TurnOutcome {
                assistant_message: if streamed_text.trim().is_empty() {
                    None
                } else {
                    Some((message_id, streamed_text, model_id.clone()))
                },
                total_tokens,
                cost_usd,
                num_tools,
                completed: false,
                end_message: message.clone(),
                model_id,
                error: Some(ProtocolErrorDto::new("cli_wait_failed", message, false)),
            }
        }
    }
}

/// Normalized events extracted from one Claude Agent `stream-json` NDJSON line.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeStreamEvent {
    Model(String),
    Thinking,
    TextDelta(String),
    AssistantText(String),
    ToolStarted {
        call_id: String,
        tool_name: String,
        args_json: String,
    },
    ToolFinished {
        call_id: String,
        summary: String,
        is_err: bool,
    },
    ResultOk {
        final_text: Option<String>,
        tokens: u64,
        cost: f64,
    },
    ResultError {
        message: String,
    },
    RateLimit(PlaneUsageSnapshotDto),
}

/// Parse one NDJSON line emitted by `claude -p --output-format stream-json --verbose --include-partial-messages`.
/// Unknown future event types and malformed lines return an empty `Vec`.
pub fn parse_claude_stream_line(line: &str) -> Vec<ClaudeStreamEvent> {
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let Some(obj) = val.as_object() else {
        return Vec::new();
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    match kind {
        "system" => {
            if let Some(model) = obj
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                out.push(ClaudeStreamEvent::Model(model.to_owned()));
            }
        }
        "stream_event" => {
            if let Some(ev) = obj.get("event").and_then(Value::as_object) {
                match ev.get("type").and_then(Value::as_str) {
                    Some("content_block_delta") => {
                        if let Some(delta) = ev.get("delta").and_then(Value::as_object) {
                            match delta.get("type").and_then(Value::as_str) {
                                Some("text_delta") => {
                                    if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                        out.push(ClaudeStreamEvent::TextDelta(text.to_owned()));
                                    }
                                }
                                Some("thinking_delta") => {
                                    out.push(ClaudeStreamEvent::Thinking);
                                }
                                _ => {}
                            }
                        }
                    }
                    Some("content_block_start") => {
                        if let Some(block) = ev.get("content_block").and_then(Value::as_object) {
                            if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                                let call_id = block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool-call")
                                    .to_owned();
                                let tool_name = block
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool")
                                    .to_owned();
                                let args_json = block
                                    .get("input")
                                    .map(Value::to_string)
                                    .unwrap_or_else(|| "{}".to_owned());
                                out.push(ClaudeStreamEvent::ToolStarted {
                                    call_id,
                                    tool_name,
                                    args_json,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "assistant" => {
            if let Some(msg) = obj.get("message").and_then(Value::as_object) {
                if let Some(model) = msg
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    out.push(ClaudeStreamEvent::Model(model.to_owned()));
                }
                if let Some(content) = msg.get("content").and_then(Value::as_array) {
                    for block in content {
                        let Some(b) = block.as_object() else {
                            continue;
                        };
                        match b.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(text) = b.get("text").and_then(Value::as_str) {
                                    out.push(ClaudeStreamEvent::AssistantText(text.to_owned()));
                                }
                            }
                            Some("thinking") => {
                                out.push(ClaudeStreamEvent::Thinking);
                            }
                            Some("tool_use") => {
                                let call_id = b
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool-call")
                                    .to_owned();
                                let tool_name = b
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool")
                                    .to_owned();
                                let args_json = b
                                    .get("input")
                                    .map(Value::to_string)
                                    .unwrap_or_else(|| "{}".to_owned());
                                out.push(ClaudeStreamEvent::ToolStarted {
                                    call_id,
                                    tool_name,
                                    args_json,
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        "user" => {
            if let Some(content) = obj
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
            {
                for block in content {
                    let Some(b) = block.as_object() else {
                        continue;
                    };
                    if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let call_id = b
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .unwrap_or("tool-call")
                            .to_owned();
                        let is_err = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        let summary = extract_tool_result_text(b.get("content"));
                        out.push(ClaudeStreamEvent::ToolFinished {
                            call_id,
                            summary,
                            is_err,
                        });
                    }
                }
            }
        }
        "result" => {
            // Compliance invariant: always inspect `is_error == true` even when
            // `subtype == "success"`.
            let is_error = obj
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let subtype = obj.get("subtype").and_then(Value::as_str).unwrap_or("");
            if is_error || subtype.starts_with("error") {
                let message = obj
                    .get("result")
                    .and_then(Value::as_str)
                    .or_else(|| obj.get("error").and_then(Value::as_str))
                    .or_else(|| {
                        obj.get("errors")
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.first())
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("Claude Agent turn failed.")
                    .to_owned();
                out.push(ClaudeStreamEvent::ResultError { message });
            } else {
                let final_text = obj.get("result").and_then(Value::as_str).map(str::to_owned);
                let usage = obj.get("usage").and_then(Value::as_object);
                let input_tok = usage
                    .and_then(|u| u.get("input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let output_tok = usage
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let cost = obj
                    .get("total_cost_usd")
                    .or_else(|| obj.get("cost_usd"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                out.push(ClaudeStreamEvent::ResultOk {
                    final_text,
                    tokens: input_tok.saturating_add(output_tok),
                    cost,
                });
            }
        }
        "rate_limit_event" => {
            if let Some(snapshot) =
                parse_claude_rate_limit_event(&PlaneId::claude_agent_cli(), &val, now_epoch_secs())
            {
                out.push(ClaudeStreamEvent::RateLimit(snapshot));
            }
        }
        "error" => {
            let message = obj
                .get("error")
                .and_then(|e| {
                    e.as_str()
                        .or_else(|| e.get("message").and_then(Value::as_str))
                })
                .or_else(|| obj.get("message").and_then(Value::as_str))
                .unwrap_or("Claude Agent reported an error.")
                .to_owned();
            out.push(ClaudeStreamEvent::ResultError { message });
        }
        _ => {}
    }
    out
}

fn extract_tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| item.get("text").and_then(Value::as_str))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_agent_descriptor_follows_branding_and_capability_rules() {
        let spec = ExternalCliSpec::claude_agent();
        assert_eq!(spec.id.as_str(), "claude_agent_cli");
        assert_eq!(spec.kind, PlaneKind::ClaudeAgentCli);
        assert_eq!(spec.display_name, "Claude Agent");
        assert!(!spec.display_name.contains("Claude Code"));

        let args = (spec.build_args)("line1\r\nline2 & %PATH% \"quoted\"");
        assert_eq!(
            args,
            vec![
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
            ]
        );
        assert!(!args
            .iter()
            .any(|a| a.contains("line1") || a.contains('\n') || a.contains('\r')));
        assert!(!args.iter().any(|a| a == "--bare"));

        let caps = ExternalCliSpec::capabilities();
        assert!(caps.streaming);
        assert!(caps.worktrees);
        assert!(!caps.approvals);
        assert!(!caps.checkpoints);
        assert!(!caps.vision);
    }

    #[test]
    fn claude_stream_parser_handles_deltas_tools_unknown_types_and_is_error_on_success() {
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#
            ),
            vec![ClaudeStreamEvent::TextDelta("Hel".into())]
        );
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"..."}}}"#
            ),
            vec![ClaudeStreamEvent::Thinking]
        );
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"assistant","message":{"model":"claude-sonnet","content":[{"type":"tool_use","id":"call_1","name":"Read","input":{"path":"a.rs"}}]}}"#
            ),
            vec![
                ClaudeStreamEvent::Model("claude-sonnet".into()),
                ClaudeStreamEvent::ToolStarted {
                    call_id: "call_1".into(),
                    tool_name: "Read".into(),
                    args_json: r#"{"path":"a.rs"}"#.into(),
                }
            ]
        );
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call_1","content":"ok","is_error":false}]}}"#
            ),
            vec![ClaudeStreamEvent::ToolFinished {
                call_id: "call_1".into(),
                summary: "ok".into(),
                is_err: false,
            }]
        );
        // Critical: `is_error: true` MUST surface as ResultError even with `subtype: "success"`.
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in. Please run /login"}"#
            ),
            vec![ClaudeStreamEvent::ResultError {
                message: "Not logged in. Please run /login".into(),
            }]
        );
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"result","subtype":"success","is_error":false,"result":"Done","usage":{"input_tokens":10,"output_tokens":5},"total_cost_usd":0.01}"#
            ),
            vec![ClaudeStreamEvent::ResultOk {
                final_text: Some("Done".into()),
                tokens: 15,
                cost: 0.01,
            }]
        );
        // Unknown future event types and malformed lines are skipped cleanly.
        assert!(parse_claude_stream_line(r#"{"type":"future_event_v9","data":123}"#).is_empty());
        assert!(parse_claude_stream_line("not valid json {{{").is_empty());
    }

    #[test]
    fn claude_rate_limit_parser_prefers_unified_windows_and_persists_cache() {
        let pid = PlaneId::claude_agent_cli();
        // Claude CLI 2.1.x+ shape: `unifiedWindows` present, NO flat `utilization`.
        let unified_line = r#"{
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed",
                "unifiedWindows": {
                    "five_hour": { "utilization": 0.25, "resetsAt": 1766920800 },
                    "seven_day": { "utilization": 0.10, "resetsAt": 1767400000 }
                }
            }
        }"#;
        let events = parse_claude_stream_line(unified_line);
        assert_eq!(events.len(), 1);
        let ClaudeStreamEvent::RateLimit(snap) = &events[0] else {
            panic!("expected RateLimit event");
        };
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.note.as_deref(), Some("Updates on next turn"));
        assert_eq!(snap.groups[0].windows.len(), 2);
        assert_eq!(snap.groups[0].windows[0].kind, UsageWindowKind::FiveHour);
        assert!((snap.groups[0].windows[0].remaining_percent - 75.0).abs() < 0.01);
        assert_eq!(snap.groups[0].windows[1].kind, UsageWindowKind::Weekly);
        assert!((snap.groups[0].windows[1].remaining_percent - 90.0).abs() < 0.01);

        // Legacy fallback when `unifiedWindows` is absent.
        let legacy_line = r#"{
            "type": "rate_limit_event",
            "rate_limit_info": {
                "rateLimitType": "five_hour",
                "utilization": 0.86,
                "resetsAt": 1766920800,
                "status": "allowed_warning"
            }
        }"#;
        let legacy_events = parse_claude_stream_line(legacy_line);
        assert_eq!(legacy_events.len(), 1);
        let ClaudeStreamEvent::RateLimit(legacy_snap) = &legacy_events[0] else {
            panic!("expected RateLimit event");
        };
        assert_eq!(legacy_snap.groups[0].windows.len(), 1);
        assert_eq!(
            legacy_snap.groups[0].windows[0].kind,
            UsageWindowKind::FiveHour
        );
        assert!((legacy_snap.groups[0].windows[0].remaining_percent - 14.0).abs() < 0.01);

        // Cache persistence across fresh plane instances.
        let dir = tempfile::tempdir().unwrap();
        let cache = claude_usage_cache_path(dir.path());
        save_cached_usage(&cache, snap).unwrap();
        let fresh_plane = ExternalCliPlane::claude_agent();
        fresh_plane.configure_usage_cache_dir(dir.path());
        let loaded = fresh_plane.usage_snapshot();
        assert_eq!(loaded.plane_id, pid);
        assert_eq!(loaded.status, PlaneUsageStatus::Available);
        assert_eq!(loaded.groups[0].windows.len(), 2);
    }

    #[test]
    fn claude_permission_args_maps_all_modes() {
        assert_eq!(
            claude_permission_args(skarn_protocol::AgentModeDto::ReadOnly),
            &["--permission-mode", "plan"]
        );
        assert_eq!(
            claude_permission_args(skarn_protocol::AgentModeDto::Review),
            &[] as &[&str]
        );
        assert_eq!(
            claude_permission_args(skarn_protocol::AgentModeDto::Auto),
            &["--permission-mode", "acceptEdits"]
        );
        assert_eq!(
            claude_permission_args(skarn_protocol::AgentModeDto::Autopilot),
            &["--dangerously-skip-permissions"]
        );
    }

    #[test]
    fn sanitize_claude_model_arg_blocks_invalid_and_cross_plane_ids() {
        assert_eq!(
            sanitize_claude_model_arg("claude-sonnet-4-6").as_deref(),
            Some("claude-sonnet-4-6")
        );
        assert_eq!(
            sanitize_claude_model_arg("sonnet").as_deref(),
            Some("sonnet")
        );
        assert_eq!(sanitize_claude_model_arg("default"), None);
        assert_eq!(sanitize_claude_model_arg("--model"), None);
        assert_eq!(sanitize_claude_model_arg("openai/gpt-5.4"), None);
        assert_eq!(sanitize_claude_model_arg("meta/llama-3.3-70b"), None);
        assert_eq!(sanitize_claude_model_arg("claude sonnet"), None);
    }

    #[test]
    fn sanitize_and_forward_claude_effort_flag() {
        for level in ["low", "medium", "high", "xhigh", "max"] {
            let args = build_claude_turn_args(
                vec!["-p".to_owned()],
                skarn_protocol::AgentModeDto::Review,
                Some("sonnet"),
                Some(&level.to_ascii_uppercase()),
            );
            let idx = args
                .iter()
                .position(|a| a == "--effort")
                .expect("--effort flag present");
            assert_eq!(args.get(idx + 1).map(String::as_str), Some(level));
        }

        for invalid in [
            "",
            "none",
            "minimal",
            "ultra",
            "persistent",
            "--effort",
            "high;id",
        ] {
            assert_eq!(sanitize_claude_effort_arg(invalid), None);
            let args = build_claude_turn_args(
                vec!["-p".to_owned()],
                skarn_protocol::AgentModeDto::Review,
                Some("opus"),
                Some(invalid),
            );
            assert!(
                !args.iter().any(|a| a == "--effort"),
                "invalid effort {invalid:?} must be omitted"
            );
        }
    }
}
