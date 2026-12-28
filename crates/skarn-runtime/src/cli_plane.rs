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
    PlaneCapabilities, PlaneDescriptor, PlaneId, PlaneKind, ProtocolErrorDto, RequestId,
    ToolCallStartedDto, ToolResultDto, TurnId,
};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::watch;
use uuid::Uuid;

use crate::cli_process::{
    canonical_cwd_path, find_executable, finish_stderr_drain, looks_like_auth_error,
    read_bounded_line, sanitize_diagnostic_text, spawn_stderr_drain, BoundedLine, ManagedChild,
    MAX_STDIO_LINE_BYTES,
};
use crate::plane::{ExecutionPlane, PlaneApprovalRequest, PlaneCancelRequest, PlaneTurnRequest};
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
    pub auth_guidance: String,
    pub build_args: ArgBuilder,
}

impl ExternalCliSpec {
    /// Built-in preset for the unmodified user-installed `claude` CLI.
    pub fn claude_agent() -> Self {
        Self {
            id: PlaneId::claude_agent_cli(),
            kind: PlaneKind::ClaudeAgentCli,
            display_name: "Claude Agent".to_owned(),
            executable_names: vec!["claude".to_owned()],
            extra_fallbacks: Vec::new(),
            fixed_executable: None,
            fixed_env: Vec::new(),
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
        }
    }
}

/// Execution plane driving a one-shot NDJSON CLI subprocess per turn.
pub struct ExternalCliPlane {
    spec: ExternalCliSpec,
    cancels: Mutex<BTreeMap<RequestId, watch::Sender<bool>>>,
}

impl ExternalCliPlane {
    pub fn new(spec: ExternalCliSpec) -> Self {
        Self {
            spec,
            cancels: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn claude_agent() -> Self {
        Self::new(ExternalCliSpec::claude_agent())
    }
}

impl ExecutionPlane for ExternalCliPlane {
    fn descriptor(&self) -> PlaneDescriptor {
        PlaneDescriptor {
            id: self.spec.id.clone(),
            kind: self.spec.kind,
            display_name: self.spec.display_name.clone(),
            capabilities: ExternalCliSpec::capabilities(),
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
                    "{} executable was not found on PATH. Install it and sign in natively, then retry.",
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

        let args = (self.spec.build_args)(&request.payload.prompt);
        let prompt = request.payload.prompt;
        let env_pairs = self.spec.fixed_env.clone();
        let auth_guidance = self.spec.auth_guidance.clone();
        let display_name = self.spec.display_name.clone();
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
}

struct ClaudeTurnCtx {
    executable: PathBuf,
    args: Vec<String>,
    prompt: String,
    cwd: PathBuf,
    env_pairs: Vec<(String, String)>,
    auth_guidance: String,
    display_name: String,
    log: Arc<crate::state::EventLog>,
    request_id: RequestId,
    session_id: skarn_protocol::SessionId,
    turn_id: TurnId,
    cancel_rx: watch::Receiver<bool>,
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
}
