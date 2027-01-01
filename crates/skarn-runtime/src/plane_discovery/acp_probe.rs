use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use skarn_protocol::PlaneSlashCommand;

use crate::cli_process::looks_like_auth_error;

use super::auth::{extract_acp_account_label, sanitize_probe_diagnostic};
use super::cache::AgyAcpProbeResult;
use super::models::parse_acp_available_models;
use super::ACP_COMMANDS_DRAIN_TIMEOUT;

/// Parse an ACP `session/update` `available_commands_update` payload into
/// deduplicated [`PlaneSlashCommand`] entries (full replacement snapshot).
///
/// Accepts either the inner `update` object or the outer `params` object
/// (`{ sessionId, update: { ... } }`). Tolerates both v1 entries
/// (`name`, `description`, optional `input.hint`) and v2 entries
/// (`type: "command"`), ignoring entries with unknown non-empty `type` values.
/// Trims command names, strips any leading `/`, skips empty names, and
/// deduplicates case-insensitively keeping the first occurrence.
pub fn parse_available_commands_update(payload: &Value) -> Option<Vec<PlaneSlashCommand>> {
    let update = payload.get("update").unwrap_or(payload);
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("available_commands_update") {
        return None;
    }
    let arr = update.get("availableCommands").and_then(Value::as_array)?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(entry_type) = obj
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !entry_type.eq_ignore_ascii_case("command") {
                continue;
            }
        }
        let Some(raw_name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let name = raw_name.trim().trim_start_matches('/').trim();
        if name.is_empty() {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let input_hint = item
            .pointer("/input/hint")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        out.push(PlaneSlashCommand {
            name: name.to_owned(),
            description,
            input_hint,
        });
    }
    Some(out)
}

/// Run a bounded, zero-LLM-token ACP JSON-RPC probe (`initialize` -> `session/new` ->
/// bounded `available_commands_update` drain -> `session/close`) against unmodified `agy acp`
/// using Skarn's isolated profile arguments and env.
///
/// Never reads credential files directly and tears down the child process tree cleanly on exit or timeout.
pub async fn probe_antigravity_acp(
    exe: &Path,
    profile_args: &[String],
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> AgyAcpProbeResult {
    probe_antigravity_acp_in_cwd(exe, profile_args, extra_env, None, timeout).await
}

/// Same as [`probe_antigravity_acp`], optionally scoping `session/new` to `workspace_cwd`
/// so repo-local `.agents/skills/*` commands are advertised as well.
pub async fn probe_antigravity_acp_in_cwd(
    exe: &Path,
    profile_args: &[String],
    extra_env: &[(&str, &str)],
    workspace_cwd: Option<&Path>,
    timeout: Duration,
) -> AgyAcpProbeResult {
    let mut args = Vec::with_capacity(1 + profile_args.len());
    args.push("acp".to_owned());
    args.extend(profile_args.iter().cloned());
    probe_antigravity_acp_with_session_result_in_cwd(exe, &args, extra_env, workspace_cwd, timeout)
        .await
        .0
}

/// Run a bounded, zero-LLM-token ACP JSON-RPC probe using caller-provided full `launch_args`
/// (e.g. `["acp", "--gemini-dir", ...]` for `agy`, or `["--gemini-dir", ...]` for `antigravity-acp`).
///
/// Returns both [`AgyAcpProbeResult`] and the raw `session/new` JSON result when authenticated so
/// callers can inspect `_meta.antigravity` tier/quota metadata without a second subprocess.
pub async fn probe_antigravity_acp_with_session_result(
    exe: &Path,
    launch_args: &[String],
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> (AgyAcpProbeResult, Option<Value>) {
    probe_antigravity_acp_with_session_result_in_cwd(exe, launch_args, extra_env, None, timeout)
        .await
}

/// Same as [`probe_antigravity_acp_with_session_result`], optionally scoping `session/new`
/// to `workspace_cwd` (falling back to the OS temp dir when `None` or missing).
pub async fn probe_antigravity_acp_with_session_result_in_cwd(
    exe: &Path,
    launch_args: &[String],
    extra_env: &[(&str, &str)],
    workspace_cwd: Option<&Path>,
    timeout: Duration,
) -> (AgyAcpProbeResult, Option<Value>) {
    use serde_json::json;
    use tokio::io::BufReader;

    use crate::cli_process::{
        canonical_cwd_path, canonical_cwd_string, finish_stderr_drain, parse_jsonrpc_frame,
        read_bounded_line, spawn_stderr_drain, write_json_line, BoundedLine, JsonRpcFrame,
        ManagedChild, StderrRing, MAX_STDIO_LINE_BYTES,
    };

    let raw_cwd = workspace_cwd
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let cwd = canonical_cwd_path(&raw_cwd);
    let cwd_str = canonical_cwd_string(&cwd);

    let mut child = match ManagedChild::spawn(exe, launch_args, &cwd, extra_env, true) {
        Ok(c) => c,
        Err(err) => {
            let reason = sanitize_probe_diagnostic(&format!("failed to start: {err}"));
            return (
                AgyAcpProbeResult::ProtocolUnavailable {
                    reason: (!reason.is_empty()).then_some(reason),
                },
                None,
            );
        }
    };
    let (stderr_ring, stderr_task) = match child.take_stderr() {
        Some(stderr) => spawn_stderr_drain(stderr),
        None => (StderrRing::new(), tokio::spawn(async {})),
    };
    let Some(mut stdin) = child.take_stdin() else {
        child.terminate_tree().await;
        let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
        let clean = sanitize_probe_diagnostic(&stderr_text);
        return (
            AgyAcpProbeResult::ProtocolUnavailable {
                reason: Some(if clean.is_empty() {
                    "stdin pipe unavailable".to_owned()
                } else {
                    clean
                }),
            },
            None,
        );
    };
    let Some(stdout_raw) = child.take_stdout() else {
        drop(stdin);
        child.terminate_tree().await;
        let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
        let clean = sanitize_probe_diagnostic(&stderr_text);
        return (
            AgyAcpProbeResult::ProtocolUnavailable {
                reason: Some(if clean.is_empty() {
                    "stdout pipe unavailable".to_owned()
                } else {
                    clean
                }),
            },
            None,
        );
    };
    let mut stdout = BufReader::new(stdout_raw);
    let mut line_buf = Vec::with_capacity(4096);

    let outcome = tokio::time::timeout(timeout, async {
        let init_msg = json!({
            "jsonrpc": "2.0",
            "id": 1,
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
        if write_json_line(&mut stdin, &init_msg).await.is_err() {
            return (
                AgyAcpProbeResult::ProtocolUnavailable {
                    reason: Some("ACP stdin closed during initialize".to_owned()),
                },
                None,
            );
        }

        // Wait for initialize response (id == 1).
        loop {
            match read_bounded_line(&mut stdout, &mut line_buf, MAX_STDIO_LINE_BYTES).await {
                Ok(BoundedLine::Line(line)) => {
                    if let Ok(JsonRpcFrame::Response { id, error, .. }) = parse_jsonrpc_frame(&line)
                    {
                        if id.as_u64() == Some(1) {
                            if let Some(err) = error {
                                let clean = sanitize_probe_diagnostic(&err.message);
                                if err.code == -32000 || looks_like_auth_error(&err.message) {
                                    return (
                                        AgyAcpProbeResult::AuthRequired {
                                            reason: (!clean.is_empty()).then_some(clean),
                                        },
                                        None,
                                    );
                                }
                                return (
                                    AgyAcpProbeResult::ProtocolUnavailable {
                                        reason: (!clean.is_empty()).then_some(clean),
                                    },
                                    None,
                                );
                            }
                            break;
                        }
                    }
                }
                Ok(BoundedLine::Eof) => {
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: Some("process exited before initialize response".to_owned()),
                        },
                        None,
                    );
                }
                Ok(BoundedLine::TooLong(_)) => {
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: Some("ACP initialize response exceeded size limit".to_owned()),
                        },
                        None,
                    );
                }
                Err(err) => {
                    let clean = sanitize_probe_diagnostic(&err.to_string());
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: (!clean.is_empty()).then_some(clean),
                        },
                        None,
                    );
                }
            }
        }

        let new_msg = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": {
                "cwd": cwd_str,
                "mcpServers": [],
            }
        });
        if write_json_line(&mut stdin, &new_msg).await.is_err() {
            return (
                AgyAcpProbeResult::ProtocolUnavailable {
                    reason: Some("ACP stdin closed during session/new".to_owned()),
                },
                None,
            );
        }

        // Wait for session/new response (id == 2), capturing any early `available_commands_update`.
        let mut slash_commands: Vec<PlaneSlashCommand> = Vec::new();
        let mut saw_commands_update = false;
        let (session_res, sid_opt) = loop {
            match read_bounded_line(&mut stdout, &mut line_buf, MAX_STDIO_LINE_BYTES).await {
                Ok(BoundedLine::Line(line)) => match parse_jsonrpc_frame(&line) {
                    Ok(JsonRpcFrame::Notification { method, params })
                        if method == "session/update" =>
                    {
                        if let Some(cmds) = parse_available_commands_update(&params) {
                            saw_commands_update = true;
                            if !cmds.is_empty() || slash_commands.is_empty() {
                                slash_commands = cmds;
                            }
                        }
                    }
                    Ok(JsonRpcFrame::Response { id, result, error }) if id.as_u64() == Some(2) => {
                        if let Some(err) = error {
                            let clean = sanitize_probe_diagnostic(&err.message);
                            if err.code == -32000 || looks_like_auth_error(&err.message) {
                                return (
                                    AgyAcpProbeResult::AuthRequired {
                                        reason: (!clean.is_empty()).then_some(clean),
                                    },
                                    None,
                                );
                            }
                            return (
                                AgyAcpProbeResult::ProtocolUnavailable {
                                    reason: (!clean.is_empty()).then_some(clean),
                                },
                                None,
                            );
                        }
                        let res = result.unwrap_or(Value::Null);
                        let sid = res
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        break (res, sid);
                    }
                    _ => {}
                },
                Ok(BoundedLine::Eof) => {
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: Some("process exited before session/new response".to_owned()),
                        },
                        None,
                    );
                }
                Ok(BoundedLine::TooLong(_)) => {
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: Some("ACP session/new response exceeded size limit".to_owned()),
                        },
                        None,
                    );
                }
                Err(err) => {
                    let clean = sanitize_probe_diagnostic(&err.to_string());
                    return (
                        AgyAcpProbeResult::ProtocolUnavailable {
                            reason: (!clean.is_empty()).then_some(clean),
                        },
                        None,
                    );
                }
            }
        };

        // Drain post-`session/new` notifications briefly for `available_commands_update`,
        // returning immediately once it arrives (typically ~60–80ms on live `agy acp`).
        if !saw_commands_update {
            let drain_deadline = tokio::time::Instant::now() + ACP_COMMANDS_DRAIN_TIMEOUT;
            loop {
                let remaining =
                    drain_deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(
                    remaining,
                    read_bounded_line(&mut stdout, &mut line_buf, MAX_STDIO_LINE_BYTES),
                )
                .await
                {
                    Ok(Ok(BoundedLine::Line(line))) => {
                        if let Ok(JsonRpcFrame::Notification { method, params }) =
                            parse_jsonrpc_frame(&line)
                        {
                            if method == "session/update" {
                                if let Some(cmds) = parse_available_commands_update(&params) {
                                    slash_commands = cmds;
                                    break;
                                }
                            }
                        }
                    }
                    Ok(Ok(BoundedLine::TooLong(_))) => continue,
                    _ => break,
                }
            }
        }

        let models = session_res
            .get("models")
            .map(parse_acp_available_models)
            .unwrap_or_default();
        let account_label = extract_acp_account_label(&session_res);
        if let Some(sid) = sid_opt.as_deref() {
            let close_msg = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/close",
                "params": { "sessionId": sid },
            });
            let _ = tokio::time::timeout(
                Duration::from_millis(250),
                write_json_line(&mut stdin, &close_msg),
            )
            .await;
        }
        (
            AgyAcpProbeResult::Authenticated {
                account_label,
                models,
                slash_commands,
            },
            Some(session_res),
        )
    })
    .await;

    drop(stdin);
    drop(stdout);
    child.terminate_tree().await;
    let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
    let stderr_reason = {
        let clean = sanitize_probe_diagnostic(&stderr_text);
        (!clean.is_empty()).then_some(clean)
    };

    match outcome {
        Ok((AgyAcpProbeResult::ProtocolUnavailable { reason }, _)) => {
            let final_reason = match (stderr_reason, reason) {
                (Some(stderr), _) => Some(stderr),
                (None, r) => r,
            };
            (
                AgyAcpProbeResult::ProtocolUnavailable {
                    reason: final_reason,
                },
                None,
            )
        }
        Ok(other) => other,
        Err(_) => (AgyAcpProbeResult::TimedOut(timeout), None),
    }
}
