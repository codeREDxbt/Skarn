use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use skarn_protocol::{PlaneAuthState, PlaneId, PlaneModelOptionDto};

use crate::cli_process::{run_bounded_cli_probe, sanitize_diagnostic_text, ManagedChild};

use super::auth::{
    classify_agy_auth_probe, classify_claude_auth_probe, classify_codex_auth_probe,
    extract_agy_account_label, extract_claude_account_label, extract_codex_account_label,
    probe_gemini_local_auth_presence_with_label,
};
use super::cache::{AuthProbeResult, ModelProbeOutcome};
use super::models::{parse_agy_models_output, parse_codex_models_response};
use super::{truncate_utf8_chars, MAX_DISCOVERY_PROBE_BYTES};

/// Run a bounded, token-free local auth probe returning both auth state and safe display identity.
pub async fn probe_plane_auth_state_with_label(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> AuthProbeResult {
    let cwd = std::env::temp_dir();
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            let args = vec!["login".to_owned(), "--status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => {
                    let state = classify_agy_auth_probe(out.exit_code, out.timed_out);
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_agy_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
            }
        }
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => {
            let args = vec!["auth".to_owned(), "status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => {
                    let state = classify_claude_auth_probe(
                        out.exit_code,
                        out.timed_out,
                        &out.stdout,
                        &out.stderr,
                    );
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_claude_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
            }
        }
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => {
            let args = vec!["login".to_owned(), "status".to_owned()];
            match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => {
                    let state = classify_codex_auth_probe(
                        out.exit_code,
                        out.timed_out,
                        &out.stdout,
                        &out.stderr,
                    );
                    let account_label = if state == PlaneAuthState::Authenticated {
                        extract_codex_account_label(&out.stdout, &out.stderr)
                    } else {
                        None
                    };
                    AuthProbeResult {
                        state,
                        account_label,
                    }
                }
                Err(_) => AuthProbeResult {
                    state: PlaneAuthState::Unknown,
                    account_label: None,
                },
            }
        }
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => probe_gemini_local_auth_presence_with_label(),
        _ => AuthProbeResult {
            state: PlaneAuthState::Unknown,
            account_label: None,
        },
    }
}

/// Run a bounded, token-free local auth probe for `plane_id`.
pub async fn probe_plane_auth_state(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> PlaneAuthState {
    probe_plane_auth_state_with_label(plane_id, exe, extra_env, timeout)
        .await
        .state
}

/// Run a bounded, token-free live model list query returning an honest outcome
/// (distinguishing timeout, CLI stderr failure, empty output, and loaded models).
pub async fn probe_plane_models_detailed(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> ModelProbeOutcome {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => {
            let cwd = std::env::temp_dir();
            let args = vec!["models".to_owned()];
            let out = match run_bounded_cli_probe(
                exe,
                &args,
                &cwd,
                extra_env,
                timeout,
                MAX_DISCOVERY_PROBE_BYTES,
            )
            .await
            {
                Ok(out) => out,
                Err(err) => {
                    return ModelProbeOutcome::Failed(truncate_utf8_chars(
                        &sanitize_diagnostic_text(&format!("Model refresh failed: {err}")),
                        120,
                    ));
                }
            };
            if out.timed_out {
                return ModelProbeOutcome::TimedOut(timeout);
            }
            if !out.success {
                let raw = if !out.stderr.trim().is_empty() {
                    out.stderr.as_str()
                } else {
                    out.stdout.as_str()
                };
                let sanitized = sanitize_diagnostic_text(raw);
                let first_line = sanitized
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("");
                let msg = if !first_line.is_empty() {
                    truncate_utf8_chars(first_line, 120)
                } else if let Some(code) = out.exit_code {
                    format!("Model refresh failed (exit {code})")
                } else {
                    "Model refresh failed".to_owned()
                };
                return ModelProbeOutcome::Failed(msg);
            }
            let parsed = parse_agy_models_output(&out.stdout);
            if parsed.is_empty() {
                ModelProbeOutcome::Failed("No models returned".to_owned())
            } else {
                ModelProbeOutcome::Loaded(parsed)
            }
        }
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => {
            probe_codex_app_server_models(exe, extra_env, timeout).await
        }
        _ => ModelProbeOutcome::Unsupported,
    }
}

/// Probe Codex App Server's token-free `model/list` JSON-RPC endpoint with a
/// strict wall-clock deadline and guaranteed child-tree teardown.
async fn probe_codex_app_server_models(
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> ModelProbeOutcome {
    let cwd = std::env::temp_dir();
    let args = vec!["app-server".to_owned()];
    let mut child = match ManagedChild::spawn(exe, &args, &cwd, extra_env, true) {
        Ok(c) => c,
        Err(err) => {
            return ModelProbeOutcome::Failed(truncate_utf8_chars(
                &sanitize_diagnostic_text(&format!("Codex model probe failed: {err}")),
                120,
            ));
        }
    };
    let (Some(mut stdin), Some(stdout)) = (child.take_stdin(), child.take_stdout()) else {
        child.terminate_tree().await;
        return ModelProbeOutcome::Failed("Codex stdio pipes unavailable".to_owned());
    };
    // A verbose peer can fill stderr before replying to initialize. Scope the
    // drain to this probe so every early return also aborts a blocked reader.
    let mut drains = tokio::task::JoinSet::new();
    if let Some(mut stderr) = child.take_stderr() {
        drains.spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await });
    }
    let mut reader = tokio::io::BufReader::new(stdout);
    let mut buf = Vec::new();
    let deadline = tokio::time::Instant::now() + timeout;

    let init_frame = format!(
        "{}\n",
        serde_json::json!({
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "skarn", "title": "Skarn", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": false }
            }
        })
    );
    if tokio::io::AsyncWriteExt::write_all(&mut stdin, init_frame.as_bytes())
        .await
        .is_err()
        || tokio::io::AsyncWriteExt::flush(&mut stdin).await.is_err()
    {
        child.terminate_tree().await;
        return ModelProbeOutcome::Failed("Failed to initialize Codex model probe".to_owned());
    }

    let mut initialized = false;
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(
            remaining,
            crate::cli_process::read_bounded_line(&mut reader, &mut buf, MAX_DISCOVERY_PROBE_BYTES),
        )
        .await
        {
            Err(_) => {
                child.terminate_tree().await;
                return ModelProbeOutcome::TimedOut(timeout);
            }
            Ok(Ok(crate::cli_process::BoundedLine::Eof)) => break,
            Ok(Ok(crate::cli_process::BoundedLine::TooLong(_))) => continue,
            Ok(Ok(crate::cli_process::BoundedLine::Line(line))) => {
                let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if val.get("id").and_then(Value::as_u64) == Some(1) {
                    if let Some(err) = val.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex initialization failed");
                        child.terminate_tree().await;
                        return ModelProbeOutcome::Failed(truncate_utf8_chars(
                            &sanitize_diagnostic_text(msg),
                            120,
                        ));
                    }
                    initialized = true;
                    break;
                }
            }
            Ok(Err(err)) => {
                child.terminate_tree().await;
                return ModelProbeOutcome::Failed(truncate_utf8_chars(
                    &sanitize_diagnostic_text(&format!("Codex model probe read error: {err}")),
                    120,
                ));
            }
        }
    }
    if !initialized {
        child.terminate_tree().await;
        return ModelProbeOutcome::Failed("Codex did not respond to initialize".to_owned());
    }

    let req_frame = format!(
        "{}\n{}\n",
        serde_json::json!({ "method": "initialized", "params": {} }),
        serde_json::json!({ "id": 2, "method": "model/list", "params": {} })
    );
    if tokio::io::AsyncWriteExt::write_all(&mut stdin, req_frame.as_bytes())
        .await
        .is_err()
        || tokio::io::AsyncWriteExt::flush(&mut stdin).await.is_err()
    {
        child.terminate_tree().await;
        return ModelProbeOutcome::Failed("Failed to request Codex model list".to_owned());
    }

    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(
            remaining,
            crate::cli_process::read_bounded_line(&mut reader, &mut buf, MAX_DISCOVERY_PROBE_BYTES),
        )
        .await
        {
            Err(_) => {
                child.terminate_tree().await;
                return ModelProbeOutcome::TimedOut(timeout);
            }
            Ok(Ok(crate::cli_process::BoundedLine::Eof)) => break,
            Ok(Ok(crate::cli_process::BoundedLine::TooLong(_))) => continue,
            Ok(Ok(crate::cli_process::BoundedLine::Line(line))) => {
                let Ok(val) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                if val.get("id").and_then(Value::as_u64) == Some(2) {
                    child.terminate_tree().await;
                    if let Some(err) = val.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Codex model/list failed");
                        return ModelProbeOutcome::Failed(truncate_utf8_chars(
                            &sanitize_diagnostic_text(msg),
                            120,
                        ));
                    }
                    let parsed = parse_codex_models_response(&val);
                    return if parsed.is_empty() {
                        ModelProbeOutcome::Failed("No Codex models returned".to_owned())
                    } else {
                        ModelProbeOutcome::Loaded(parsed)
                    };
                }
            }
            Ok(Err(err)) => {
                child.terminate_tree().await;
                return ModelProbeOutcome::Failed(truncate_utf8_chars(
                    &sanitize_diagnostic_text(&format!("Codex model read error: {err}")),
                    120,
                ));
            }
        }
    }
    child.terminate_tree().await;
    ModelProbeOutcome::TimedOut(timeout)
}

/// Run a bounded, token-free live model list query for `plane_id` when supported.
pub async fn probe_plane_models(
    plane_id: &PlaneId,
    exe: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Option<Vec<PlaneModelOptionDto>> {
    match probe_plane_models_detailed(plane_id, exe, extra_env, timeout).await {
        ModelProbeOutcome::Loaded(models) => Some(models),
        _ => None,
    }
}
