use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;

use skarn_protocol::{PlaneId, PlaneLoginFlowState};
use tokio::io::{AsyncWriteExt, BufReader};

use crate::cli_process::{
    finish_stderr_drain, read_bounded_line, BoundedLine, ManagedChild, StderrRing,
};
use crate::state::EventLog;

use super::login::{
    extract_oauth_url_from_line, line_hints_oauth_prompt, PlaneLoginController, PlaneLoginTimeouts,
    MAX_LOGIN_LINE_BYTES,
};

async fn drain_login_stream(
    stream: impl tokio::io::AsyncRead + Unpin,
    tx: tokio::sync::mpsc::Sender<(bool, String)>,
    ring: StderrRing,
    is_stderr: bool,
) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::with_capacity(1024);
    while let Ok(frame) = read_bounded_line(&mut reader, &mut buf, MAX_LOGIN_LINE_BYTES).await {
        match frame {
            BoundedLine::TooLong(_) => continue,
            BoundedLine::Eof => break,
            BoundedLine::Line(line) => {
                ring.push(line.as_bytes());
                ring.push(b"\n");
                // After URL discovery only the bounded diagnostic tail is needed.
                if !tx.is_closed() {
                    let _ = tx.send((is_stderr, line)).await;
                }
            }
        }
    }
}

impl PlaneLoginController {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_antigravity_login_task(
        self: Arc<Self>,
        generation: u64,
        plane_id: PlaneId,
        updater: Arc<crate::plane_updater::PlaneUpdater>,
        log: Arc<EventLog>,
        exe: PathBuf,
        profile: crate::plane_discovery::AntigravityProfilePaths,
        timeouts: PlaneLoginTimeouts,
        code_submitted: Arc<AtomicBool>,
        cancel_rx: &mut tokio::sync::oneshot::Receiver<()>,
    ) {
        if !self.is_current(&plane_id, generation) {
            return;
        }
        if let Err(err) = crate::plane_discovery::ensure_antigravity_profile_dirs(&profile) {
            let msg = crate::plane_discovery::sanitize_probe_diagnostic(&format!(
                "Could not prepare Antigravity profile: {err}"
            ));
            if self.is_current(&plane_id, generation) {
                self.finish_session(&plane_id, generation);
                updater.set_login_flow(
                    &log,
                    &plane_id,
                    PlaneLoginFlowState::Failed { message: msg },
                );
            }
            return;
        }

        let profile_args = crate::plane_discovery::antigravity_acp_profile_args(&profile);
        let mut args = Vec::with_capacity(2 + profile_args.len());
        args.push("acp".to_owned());
        args.extend(profile_args.iter().cloned());
        args.push("--login".to_owned());

        let env_pairs = crate::plane_discovery::antigravity_isolated_env(&profile);
        let env_refs: Vec<(&str, &str)> = env_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let cwd = crate::cli_process::canonical_cwd_path(&std::env::temp_dir());

        let mut child = match ManagedChild::spawn(&exe, &args, &cwd, &env_refs, true) {
            Ok(c) => c,
            Err(err) => {
                let msg = crate::plane_discovery::sanitize_probe_diagnostic(&format!(
                    "Could not start Antigravity sign-in: {err}"
                ));
                if self.is_current(&plane_id, generation) {
                    self.finish_session(&plane_id, generation);
                    updater.set_login_flow(
                        &log,
                        &plane_id,
                        PlaneLoginFlowState::Failed { message: msg },
                    );
                }
                return;
            }
        };
        self.set_child_pid(&plane_id, generation, child.pid());

        let Some(mut stdin) = child.take_stdin() else {
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if self.is_current(&plane_id, generation) {
                self.finish_session(&plane_id, generation);
                updater.set_login_flow(
                    &log,
                    &plane_id,
                    PlaneLoginFlowState::Failed {
                        message: "Sign-in stdin pipe unavailable.".to_owned(),
                    },
                );
            }
            return;
        };

        let (line_tx, mut line_rx) = tokio::sync::mpsc::channel(64);
        let stdout_ring = StderrRing::new();
        let stderr_ring = StderrRing::new();
        let stdout_task = child.take_stdout().map(|stdout| {
            tokio::spawn(drain_login_stream(
                stdout,
                line_tx.clone(),
                stdout_ring.clone(),
                false,
            ))
        });
        let stderr_task = child.take_stderr().map(|stderr| {
            tokio::spawn(drain_login_stream(
                stderr,
                line_tx,
                stderr_ring.clone(),
                true,
            ))
        });

        // Phase A: Wait for OAuth URL (bounded by `url_timeout`), or early exit.
        let mut saw_prompt_stdout = false;
        let mut saw_prompt_stderr = false;
        let mut auth_url: Option<String> = None;
        let mut exit_status: Option<std::process::ExitStatus> = None;
        let url_deadline = tokio::time::Instant::now() + timeouts.url_timeout;
        let mut cancelled = false;
        let mut failure_message: Option<String> = None;

        while auth_url.is_none() && exit_status.is_none() {
            tokio::select! {
                biased;
                _ = &mut *cancel_rx => {
                    cancelled = true;
                    break;
                }
                _ = tokio::time::sleep_until(url_deadline) => {
                    failure_message = Some(format!(
                        "Sign-in link did not appear within {}s. Click Try again.",
                        timeouts.url_timeout.as_secs()
                    ));
                    break;
                }
                status = child.wait() => {
                    exit_status = status.ok();
                    break;
                }
                // EOF disables this branch. Child exit, cancellation and the
                // deadline must remain selectable even with both pipes closed.
                Some((is_stderr, line)) = line_rx.recv() => {
                    let hint = if is_stderr { &mut saw_prompt_stderr } else { &mut saw_prompt_stdout };
                    if let Some(url) = extract_oauth_url_from_line(&line, *hint) {
                        auth_url = Some(url);
                        break;
                    }
                    if line_hints_oauth_prompt(&line) {
                        *hint = true;
                    }
                }
            }
        }
        drop(line_rx);

        if cancelled {
            drop(stdin);
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            self.finish_session(&plane_id, generation);
            return;
        }

        // Phase B: If an OAuth URL appeared, publish `AwaitingCode` and wait for code / exit / idle timeout.
        let mut submitted_code: Option<String> = None;
        if let Some(url) = auth_url {
            let (code_tx, mut code_rx) = tokio::sync::oneshot::channel::<String>();
            let installed = {
                let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(session) = map.get_mut(&plane_id) {
                    if session.generation == generation {
                        session.stdin_tx = Some(code_tx);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if !installed {
                drop(stdin);
                child.terminate_tree().await;
                self.set_child_pid(&plane_id, generation, None);
                if let Some(t) = stdout_task {
                    t.abort();
                }
                if let Some(t) = stderr_task {
                    t.abort();
                }
                return;
            }
            if !code_submitted.load(AtomicOrdering::Acquire) {
                updater.set_login_flow(
                    &log,
                    &plane_id,
                    PlaneLoginFlowState::AwaitingCode {
                        auth_url: url,
                        message: "Paste the authorization code or callback URL from your browser."
                            .to_owned(),
                    },
                );
            }

            let idle_deadline = tokio::time::Instant::now() + timeouts.idle_timeout;
            {
                tokio::select! {
                    biased;
                    _ = &mut *cancel_rx => {
                        cancelled = true;
                    }
                    code_res = &mut code_rx => {
                        match code_res {
                            Ok(code) => {
                                submitted_code = Some(code);
                            }
                            Err(_) => {
                                cancelled = true;
                            }
                        }
                    }
                    _ = tokio::time::sleep_until(idle_deadline) => {
                        failure_message = Some(
                            "Sign-in timed out after waiting for a code. Click Try again."
                                .to_owned(),
                        );
                    }
                    status = child.wait() => {
                        exit_status = status.ok();
                    }
                }
            }
        }

        if cancelled {
            drop(stdin);
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            self.finish_session(&plane_id, generation);
            return;
        }

        // Phase C: Write submitted code to child stdin and wait for exit (bounded by `verify_timeout`).
        if let Some(ref code) = submitted_code {
            let mut payload = String::with_capacity(code.len() + 1);
            payload.push_str(code);
            payload.push('\n');
            // Include backpressured stdin in the verification deadline.
            let verify = async {
                stdin.write_all(payload.as_bytes()).await?;
                stdin.flush().await?;
                drop(stdin);
                child.wait().await
            };
            tokio::select! {
                biased;
                _ = &mut *cancel_rx => cancelled = true,
                _ = tokio::time::sleep(timeouts.verify_timeout) => {
                    failure_message = Some(format!(
                        "Sign-in timed out after {}s while verifying. Click Try again.",
                        timeouts.verify_timeout.as_secs()
                    ));
                }
                result = verify => match result {
                    Ok(status) => exit_status = Some(status),
                    Err(error) => failure_message = Some(crate::plane_discovery::sanitize_login_diagnostic(
                        &format!("Could not verify sign-in code: {error}"), Some(code),
                    )),
                }
            }
        } else {
            drop(stdin);
        }

        if cancelled {
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            self.finish_session(&plane_id, generation);
            return;
        }

        if let Some(timeout_msg) = failure_message {
            child.terminate_tree().await;
            self.set_child_pid(&plane_id, generation, None);
            if let Some(t) = stdout_task {
                t.abort();
            }
            if let Some(t) = stderr_task {
                t.abort();
            }
            if self.is_current(&plane_id, generation) {
                self.finish_session(&plane_id, generation);
                updater.set_login_flow(
                    &log,
                    &plane_id,
                    PlaneLoginFlowState::Failed {
                        message: timeout_msg,
                    },
                );
            }
            return;
        }

        // Child exited cleanly or with error; clear live PID immediately.
        self.set_child_pid(&plane_id, generation, None);
        let stderr_tail = match stderr_task {
            Some(t) => finish_stderr_drain(t, &stderr_ring).await,
            None => String::new(),
        };
        let stdout_tail = match stdout_task {
            Some(t) => finish_stderr_drain(t, &stdout_ring).await,
            None => String::new(),
        };

        if !self.is_current(&plane_id, generation) {
            return;
        }

        match exit_status {
            Some(status) if status.success() => {
                // Force-resync the `usage-home` bridge immediately so quota reads switch to the new account.
                let _ = crate::plane_discovery::sync_antigravity_usage_home(&profile, true);
                // Immediately probe the isolated ACP profile to update auth_state, account_label, and live models.
                let probe_res = crate::plane_discovery::probe_antigravity_acp(
                    &exe,
                    &profile_args,
                    &env_refs,
                    timeouts.probe_timeout,
                )
                .await;
                if !self.is_current(&plane_id, generation) {
                    return;
                }
                let next_flow = match &probe_res {
                    crate::plane_discovery::AgyAcpProbeResult::AuthRequired { .. } => {
                        PlaneLoginFlowState::Failed {
                            message: "Sign-in did not complete. Click Try again.".to_owned(),
                        }
                    }
                    _ => PlaneLoginFlowState::Idle,
                };
                self.finish_session(&plane_id, generation);
                updater.apply_antigravity_probe_result(&log, &plane_id, probe_res, Some(next_flow));
            }
            status_opt => {
                let raw_err = if !stderr_tail.trim().is_empty() {
                    stderr_tail.as_str()
                } else {
                    stdout_tail.as_str()
                };
                let sanitized = crate::plane_discovery::sanitize_login_diagnostic(
                    raw_err,
                    submitted_code.as_deref(),
                );
                let message = if !sanitized.is_empty() {
                    sanitized
                } else if let Some(code) = status_opt.and_then(|s| s.code()) {
                    format!("Sign-in failed (exit {code}).")
                } else {
                    "Sign-in failed. Click Try again.".to_owned()
                };
                self.finish_session(&plane_id, generation);
                updater.set_login_flow(&log, &plane_id, PlaneLoginFlowState::Failed { message });
            }
        }
    }
}

#[test]
fn login_reader_skips_oversized_frames_and_reports_eof() {
    crate::async_rt::block_on(async {
        let mut input = vec![b'x'; MAX_LOGIN_LINE_BYTES + 1];
        input.extend_from_slice(b"\nnext\n");
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        drain_login_stream(input.as_slice(), tx, StderrRing::new(), false).await;
        assert_eq!(rx.recv().await, Some((false, "next".to_owned())));
        assert_eq!(rx.recv().await, None);
    });
}
