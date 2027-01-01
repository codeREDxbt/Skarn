//! One-shot NDJSON subprocess execution plane (currently powering Claude Agent).
//!
//! Compliance invariants:
//! - Launches only the unmodified, user-installed vendor binary with fixed argv.
//! - Never reads, scrapes, copies, or proxies `~/.claude` or `CLAUDE_CODE_OAUTH_TOKEN`.
//! - Never injects outer system prompts, synthetic tools, or cross-model transcripts.
//! - Never runs background auto-titling or silent retry loops.
//! - Uses display name `"Claude Agent"` per third-party branding requirements.
//! - Inspects `is_error == true` on `result` frames even when `subtype == "success"`.

mod stream_parse;
mod turn;
mod usage;

#[cfg(test)]
mod tests;

pub use stream_parse::{parse_claude_stream_line, ClaudeStreamEvent};
pub use usage::parse_claude_rate_limit_event;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use skarn_protocol::{
    AgentTurnDoneDto, FrontendEvent, PlaneCapabilities, PlaneDescriptor, PlaneId, PlaneKind,
    PlaneUsageSnapshotDto, ProtocolErrorDto, RequestId, TurnId,
};
use tokio::sync::watch;
use uuid::Uuid;

use crate::cli_process::{
    find_executable, resolve_override_executable, user_local_cli_fallback_paths,
};
use crate::plane::{ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest};
use crate::plane_usage::{claude_usage_cache_path, load_cached_usage};
use crate::sessions::SessionEngine;

use turn::{build_claude_turn_args, run_claude_ndjson_turn, ClaudeTurnCtx};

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
    cancels: Arc<Mutex<BTreeMap<RequestId, watch::Sender<bool>>>>,
    last_usage: Arc<Mutex<Option<PlaneUsageSnapshotDto>>>,
    cache_path: Arc<Mutex<Option<PathBuf>>>,
}

impl ExternalCliPlane {
    pub fn new(spec: ExternalCliSpec) -> Self {
        Self {
            spec,
            cancels: Arc::default(),
            last_usage: Arc::new(Mutex::new(None)),
            cache_path: Arc::new(Mutex::new(None)),
        }
    }

    pub fn claude_agent() -> Self {
        Self::new(ExternalCliSpec::claude_agent())
    }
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
        let cancels = Arc::clone(&self.cancels);
        cancels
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

            cancels
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&request_id);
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
