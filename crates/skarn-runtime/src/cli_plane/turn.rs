//! Turn argument sanitization and NDJSON subprocess execution loop.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use skarn_protocol::{
    AgentPhase, AgentStateDto, ChatDeltaDto, FrontendEvent, MessageId, PlaneId, PlaneKind,
    PlaneLaunchStage, PlaneUsageSnapshotDto, ProtocolErrorDto, RequestId, ToolCallStartedDto,
    ToolResultDto, TurnId,
};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::watch;
use uuid::Uuid;

use crate::cli_process::{
    canonical_cwd_path, finish_stderr_drain, looks_like_auth_error, read_bounded_line,
    sanitize_diagnostic_text, spawn_stderr_drain, BoundedLine, ManagedChild, MAX_STDIO_LINE_BYTES,
};
use crate::plane::emit_launch_state;
use crate::plane_usage::save_cached_usage;

use super::claude_permission_args;
use super::stream_parse::{parse_claude_stream_line, ClaudeStreamEvent};

pub(super) struct ClaudeTurnCtx {
    pub(super) executable: PathBuf,
    pub(super) args: Vec<String>,
    pub(super) prompt: String,
    pub(super) cwd: PathBuf,
    pub(super) env_pairs: Vec<(String, String)>,
    pub(super) auth_guidance: String,
    pub(super) display_name: String,
    pub(super) plane_id: PlaneId,
    pub(super) plane_kind: PlaneKind,
    pub(super) last_usage: Arc<Mutex<Option<PlaneUsageSnapshotDto>>>,
    pub(super) cache_path: Arc<Mutex<Option<PathBuf>>>,
    pub(super) log: Arc<crate::state::EventLog>,
    pub(super) request_id: RequestId,
    pub(super) session_id: skarn_protocol::SessionId,
    pub(super) turn_id: TurnId,
    pub(super) cancel_rx: watch::Receiver<bool>,
}

pub(super) fn sanitize_claude_model_arg(raw: &str) -> Option<String> {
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
pub(super) fn sanitize_claude_effort_arg(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if crate::plane_discovery::CLAUDE_SUPPORTED_EFFORTS.contains(&lower.as_str()) {
        Some(lower)
    } else {
        None
    }
}

/// Build CLI arguments for a single Claude Agent turn with sanitized permission,
/// `--model`, and `--effort` flags.
pub(super) fn build_claude_turn_args(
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

pub(super) struct TurnOutcome {
    pub(super) assistant_message: Option<(MessageId, String, Option<String>)>,
    pub(super) total_tokens: u64,
    pub(super) cost_usd: f64,
    pub(super) num_tools: u32,
    pub(super) completed: bool,
    pub(super) end_message: String,
    pub(super) model_id: Option<String>,
    pub(super) error: Option<ProtocolErrorDto>,
}

pub(super) async fn run_claude_ndjson_turn(mut ctx: ClaudeTurnCtx) -> TurnOutcome {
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
    let exit_status = loop {
        tokio::select! {
            changed = ctx.cancel_rx.changed() => {
                if changed.is_err() || *ctx.cancel_rx.borrow() {
                    break None;
                }
            }
            line_res = read_bounded_line(&mut reader, &mut buf, MAX_STDIO_LINE_BYTES) => {
                match line_res {
                    Ok(BoundedLine::Eof) => {
                        // A child may close stdout before it exits. Stop must
                        // still be able to interrupt the wait.
                        break tokio::select! {
                            status = child.wait() => Some(status),
                            _ = ctx.cancel_rx.changed() => None,
                        };
                    }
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
                                        let path = ctx
                                            .cache_path
                                            .lock()
                                            .unwrap_or_else(|p| p.into_inner())
                                            .clone();
                                        if let Some(path) = path {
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
                        child.terminate_tree().await;
                        break Some(Err(err));
                    }
                }
            }
        }
    };

    let Some(exit_status) = exit_status else {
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
    };
    crate::cli_process::finish_pipe_task(stdin_task, crate::cli_process::STDERR_DRAIN_GRACE).await;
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
