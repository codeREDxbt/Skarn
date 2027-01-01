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
    extract_oauth_url_from_line, line_hints_oauth_prompt, LoginStreamEvent, PlaneLoginController,
    PlaneLoginTimeouts, MAX_LOGIN_LINE_BYTES,
};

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

        let (line_tx, mut line_rx) = tokio::sync::mpsc::channel::<LoginStreamEvent>(64);
        let stdout_ring = StderrRing::new();
        let stderr_ring = StderrRing::new();
        let stdout_task = child.take_stdout().map(|stdout| {
            let tx = line_tx.clone();
            let ring = stdout_ring.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut buf = Vec::with_capacity(1024);
                while let Ok(BoundedLine::Line(line)) =
                    read_bounded_line(&mut reader, &mut buf, MAX_LOGIN_LINE_BYTES).await
                {
                    ring.push(line.as_bytes());
                    ring.push(b"\n");
                    let _ = tx
                        .send(LoginStreamEvent::Line {
                            is_stderr: false,
                            line,
                        })
                        .await;
                }
                let _ = tx.send(LoginStreamEvent::Closed).await;
            })
        });
        let stderr_task = child.take_stderr().map(|stderr| {
            let tx = line_tx.clone();
            let ring = stderr_ring.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buf = Vec::with_capacity(1024);
                while let Ok(BoundedLine::Line(line)) =
                    read_bounded_line(&mut reader, &mut buf, MAX_LOGIN_LINE_BYTES).await
                {
                    ring.push(line.as_bytes());
                    ring.push(b"\n");
                    let _ = tx
                        .send(LoginStreamEvent::Line {
                            is_stderr: true,
                            line,
                        })
                        .await;
                }
                let _ = tx.send(LoginStreamEvent::Closed).await;
            })
        });
        drop(line_tx);

        // Phase A: Wait for OAuth URL (bounded by `url_timeout`), or early exit.
        let mut saw_prompt_stdout = false;
        let mut saw_prompt_stderr = false;
        let mut auth_url: Option<String> = None;
        let mut exit_status: Option<std::process::ExitStatus> = None;
        let url_deadline = tokio::time::Instant::now() + timeouts.url_timeout;
        let mut cancelled = false;
        let mut timed_out_msg: Option<String> = None;

        while auth_url.is_none() && exit_status.is_none() {
            tokio::select! {
                biased;
                _ = &mut *cancel_rx => {
                    cancelled = true;
                    break;
                }
                _ = tokio::time::sleep_until(url_deadline) => {
                    timed_out_msg = Some(format!(
                        "Sign-in link did not appear within {}s. Click Try again.",
                        timeouts.url_timeout.as_secs()
                    ));
                    break;
                }
                status = child.wait() => {
                    exit_status = status.ok();
                    break;
                }
                maybe_ev = line_rx.recv() => {
                    match maybe_ev {
                        Some(LoginStreamEvent::Line { is_stderr, line }) => {
                            let hint = if is_stderr {
                                &mut saw_prompt_stderr
                            } else {
                                &mut saw_prompt_stdout
                            };
                            if let Some(url) = extract_oauth_url_from_line(&line, *hint) {
                                auth_url = Some(url);
                                break;
                            }
                            if line_hints_oauth_prompt(&line) {
                                *hint = true;
                            }
                        }
                        Some(LoginStreamEvent::Closed) => {}
                        None => {
                            exit_status = child.wait().await.ok();
                            break;
                        }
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
            while exit_status.is_none() && submitted_code.is_none() && timed_out_msg.is_none() {
                tokio::select! {
                    biased;
                    _ = &mut *cancel_rx => {
                        cancelled = true;
                        break;
                    }
                    code_res = &mut code_rx => {
                        match code_res {
                            Ok(code) => {
                                submitted_code = Some(code);
                                break;
                            }
                            Err(_) => {
                                cancelled = true;
                                break;
                            }
                        }
                    }
                    _ = tokio::time::sleep_until(idle_deadline) => {
                        timed_out_msg = Some(
                            "Sign-in timed out after waiting for a code. Click Try again."
                                .to_owned(),
                        );
                        break;
                    }
                    status = child.wait() => {
                        exit_status = status.ok();
                        break;
                    }
                    maybe_ev = line_rx.recv() => {
                        if maybe_ev.is_none() {
                            exit_status = child.wait().await.ok();
                            break;
                        }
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
            if let Err(err) = stdin.write_all(payload.as_bytes()).await {
                drop(stdin);
                child.terminate_tree().await;
                self.set_child_pid(&plane_id, generation, None);
                if let Some(t) = stdout_task {
                    t.abort();
                }
                if let Some(t) = stderr_task {
                    t.abort();
                }
                if self.is_current(&plane_id, generation) {
                    let msg = crate::plane_discovery::sanitize_login_diagnostic(
                        &format!("Could not send code to sign-in process: {err}"),
                        submitted_code.as_deref(),
                    );
                    self.finish_session(&plane_id, generation);
                    updater.set_login_flow(
                        &log,
                        &plane_id,
                        PlaneLoginFlowState::Failed { message: msg },
                    );
                }
                return;
            }
            let _ = stdin.flush().await;
            drop(stdin);

            let verify_deadline = tokio::time::Instant::now() + timeouts.verify_timeout;
            while exit_status.is_none() && timed_out_msg.is_none() {
                tokio::select! {
                    biased;
                    _ = &mut *cancel_rx => {
                        cancelled = true;
                        break;
                    }
                    _ = tokio::time::sleep_until(verify_deadline) => {
                        timed_out_msg = Some(format!(
                            "Sign-in timed out after {}s while verifying. Click Try again.",
                            timeouts.verify_timeout.as_secs()
                        ));
                        break;
                    }
                    status = child.wait() => {
                        exit_status = status.ok();
                        break;
                    }
                    maybe_ev = line_rx.recv() => {
                        if maybe_ev.is_none() {
                            exit_status = child.wait().await.ok();
                            break;
                        }
                    }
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

        if let Some(timeout_msg) = timed_out_msg {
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
        drop(line_rx);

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
