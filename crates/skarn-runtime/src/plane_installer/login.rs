use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use skarn_protocol::{PlaneId, PlaneLoginFlowState, ProtocolErrorDto};

use crate::cli_process::terminate_pid_tree_sync;
use crate::state::EventLog;

/// Default timeout waiting for `agy acp --login` to print its Google OAuth URL.
pub const LOGIN_URL_TIMEOUT: Duration = Duration::from_secs(15);

/// Default idle timeout while waiting for the user to paste an authorization code.
pub const LOGIN_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Default timeout waiting for `agy acp --login` to finish after receiving a code on stdin.
pub const LOGIN_VERIFY_TIMEOUT: Duration = Duration::from_secs(25);

/// Maximum single stdout/stderr line accepted from `agy acp --login` (16 KiB).
pub(super) const MAX_LOGIN_LINE_BYTES: usize = 16 * 1024;

/// Configurable timeouts for [`PlaneLoginController`] (overridable in unit tests).
#[derive(Clone, Copy, Debug)]
pub struct PlaneLoginTimeouts {
    pub url_timeout: Duration,
    pub idle_timeout: Duration,
    pub verify_timeout: Duration,
    pub probe_timeout: Duration,
}

impl Default for PlaneLoginTimeouts {
    fn default() -> Self {
        Self {
            url_timeout: LOGIN_URL_TIMEOUT,
            idle_timeout: LOGIN_IDLE_TIMEOUT,
            verify_timeout: LOGIN_VERIFY_TIMEOUT,
            probe_timeout: crate::plane_discovery::MODEL_DISCOVERY_TIMEOUT,
        }
    }
}

/// Return `true` when `line` contains an `"Open this link"` prompt hint (ANSI-stripped).
pub fn line_hints_oauth_prompt(line: &str) -> bool {
    crate::plane_discovery::strip_ansi_codes(line)
        .to_ascii_lowercase()
        .contains("open this link")
}

/// Extract a validated `https://` OAuth authorization URL from a CLI stdout/stderr line.
///
/// Strips ANSI escape sequences, tolerates leading indentation (as emitted by `agy acp --login`),
/// and accepts either `https://accounts.google.com/...` directly or any valid `https://` URL
/// appearing on or after an `"Open this link"` prompt line. Rejects non-HTTPS and unrelated URLs.
pub fn extract_oauth_url_from_line(line: &str, after_prompt_hint: bool) -> Option<String> {
    let cleaned = crate::plane_discovery::strip_ansi_codes(line);
    let line_has_hint = cleaned.to_ascii_lowercase().contains("open this link");
    let mut rest = cleaned.trim();
    while let Some(pos) = rest.find("https://") {
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')'))
            .unwrap_or(tail.len());
        let candidate = tail[..end].trim_end_matches(['.', ',', ';', ':']);
        if let Ok(parsed) = url::Url::parse(candidate) {
            if parsed.scheme() == "https" {
                if let Some(host) = parsed.host_str() {
                    if host.eq_ignore_ascii_case("accounts.google.com")
                        || line_has_hint
                        || after_prompt_hint
                    {
                        return Some(candidate.to_owned());
                    }
                }
            }
        }
        rest = &tail["https://".len()..];
    }
    None
}

pub(super) enum LoginStreamEvent {
    Line { is_stderr: bool, line: String },
    Closed,
}

pub(super) struct ActiveLoginSession {
    pub(super) generation: u64,
    pub(super) cancel_tx: Option<tokio::sync::oneshot::Sender<()>>,
    pub(super) stdin_tx: Option<tokio::sync::oneshot::Sender<String>>,
    pub(super) code_submitted: Arc<AtomicBool>,
    pub(super) child_pid: Option<u32>,
    pub(super) done_rx: Option<tokio::sync::oneshot::Receiver<()>>,
}

/// Manages in-process, piped-stdio OAuth sign-in flows for Antigravity (`agy acp --login`).
///
/// Security invariants:
/// - Never logs, persists, or echoes submitted authorization codes or emails/tokens.
/// - Runs with `CREATE_NO_WINDOW` on Windows and isolated `process_group(0)` on Unix.
/// - Kills any prior active login child before spawning a replacement.
/// - Enforces bounded URL (15s), idle (5m), and verification (25s) timeouts.
/// - Terminates active child process trees on cancel and drop.
pub struct PlaneLoginController {
    pub(super) active: Mutex<BTreeMap<PlaneId, ActiveLoginSession>>,
    next_gen: AtomicU64,
    timeouts: Mutex<PlaneLoginTimeouts>,
}

impl Default for PlaneLoginController {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PlaneLoginController {
    fn drop(&mut self) {
        self.cancel_all_sync();
    }
}

impl PlaneLoginController {
    pub fn new() -> Self {
        Self::with_timeouts(PlaneLoginTimeouts::default())
    }

    pub fn with_timeouts(timeouts: PlaneLoginTimeouts) -> Self {
        Self {
            active: Mutex::new(BTreeMap::new()),
            next_gen: AtomicU64::new(1),
            timeouts: Mutex::new(timeouts),
        }
    }

    pub fn set_timeouts(&self, timeouts: PlaneLoginTimeouts) {
        *self.timeouts.lock().unwrap_or_else(|p| p.into_inner()) = timeouts;
    }

    pub(super) fn is_current(&self, plane_id: &PlaneId, generation: u64) -> bool {
        self.active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(plane_id)
            .is_some_and(|s| s.generation == generation)
    }

    pub(super) fn set_child_pid(&self, plane_id: &PlaneId, generation: u64, pid: Option<u32>) {
        if let Some(session) = self
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(plane_id)
        {
            if session.generation == generation {
                session.child_pid = pid;
            }
        }
    }

    pub(super) fn finish_session(&self, plane_id: &PlaneId, generation: u64) {
        let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
        if map
            .get(plane_id)
            .is_some_and(|s| s.generation == generation)
        {
            map.remove(plane_id);
        }
    }

    /// Synchronously cancel all active login flows and kill any unreaped child trees.
    pub fn cancel_all_sync(&self) {
        let drained: Vec<ActiveLoginSession> = {
            let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
            map.values_mut().for_each(|_| {});
            std::mem::take(&mut *map).into_values().collect()
        };
        for mut session in drained {
            if let Some(tx) = session.cancel_tx.take() {
                let _ = tx.send(());
            }
            if let Some(pid) = session.child_pid.take() {
                terminate_pid_tree_sync(pid);
            }
        }
    }

    /// Cancel any active login session for `plane_id` and reset `login_flow` to `Idle`.
    pub fn cancel_login(
        &self,
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        log: &Arc<EventLog>,
        plane_id: &PlaneId,
    ) {
        let prev = self
            .active
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(plane_id);
        if let Some(mut session) = prev {
            if let Some(tx) = session.cancel_tx.take() {
                let _ = tx.send(());
            }
        }
        updater.set_login_flow(log, plane_id, PlaneLoginFlowState::Idle);
    }

    /// Submit a pasted authorization code or redirect URL to an active `AwaitingCode` session.
    ///
    /// Never logs, persists, or echoes `code`. Empty/whitespace input is rejected with
    /// `empty_login_code` while keeping the `AwaitingCode` state (and identical `auth_url`) open.
    pub fn submit_code(
        &self,
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        log: &Arc<EventLog>,
        plane_id: &PlaneId,
        code: &str,
    ) -> Result<(), ProtocolErrorDto> {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            let current_auth_url = match updater
                .snapshot()
                .get(plane_id)
                .and_then(|u| u.login_flow.clone())
            {
                Some(PlaneLoginFlowState::AwaitingCode { auth_url, .. }) => Some(auth_url),
                _ => None,
            };
            if let Some(auth_url) = current_auth_url {
                updater.set_login_flow(
                    log,
                    plane_id,
                    PlaneLoginFlowState::AwaitingCode {
                        auth_url,
                        message: "Paste the authorization code or callback URL first.".to_owned(),
                    },
                );
            }
            return Err(ProtocolErrorDto::new(
                "empty_login_code",
                "Paste the authorization code or callback URL first.",
                false,
            ));
        }

        let (stdin_tx, code_submitted) = {
            let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = map.get_mut(plane_id) else {
                return Err(ProtocolErrorDto::new(
                    "no_active_login",
                    "No active sign-in flow is waiting for a code.",
                    false,
                ));
            };
            let Some(tx) = session.stdin_tx.take() else {
                return Err(ProtocolErrorDto::new(
                    "no_active_login",
                    "Sign-in is not currently waiting for a code.",
                    false,
                ));
            };
            session.code_submitted.store(true, AtomicOrdering::Release);
            (tx, Arc::clone(&session.code_submitted))
        };

        updater.set_login_flow(
            log,
            plane_id,
            PlaneLoginFlowState::Verifying {
                message: "Completing sign-in & loading models…".to_owned(),
            },
        );
        if stdin_tx.send(trimmed.to_owned()).is_err() {
            code_submitted.store(false, AtomicOrdering::Release);
            return Err(ProtocolErrorDto::new(
                "login_process_closed",
                "The sign-in process ended before accepting the code. Click Try again.",
                true,
            ));
        }
        Ok(())
    }

    /// Start a piped OAuth login flow for Antigravity (`agy acp <profile_args> --login`).
    ///
    /// Cancels any previous Antigravity login child process first so no orphaned `agy` remains.
    pub fn start_antigravity_login(
        self: &Arc<Self>,
        updater: Arc<crate::plane_updater::PlaneUpdater>,
        log: Arc<EventLog>,
        exe: PathBuf,
        profile: crate::plane_discovery::AntigravityProfilePaths,
        local_only: bool,
    ) -> Result<(), ProtocolErrorDto> {
        if local_only {
            return Err(ProtocolErrorDto::new(
                "local_only_mode",
                "Sign-in is disabled in Local-only privacy mode.",
                false,
            ));
        }
        let plane_id = PlaneId::antigravity_acp();
        let timeouts = *self.timeouts.lock().unwrap_or_else(|p| p.into_inner());
        let generation = self.next_gen.fetch_add(1, AtomicOrdering::AcqRel);
        let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let code_submitted = Arc::new(AtomicBool::new(false));

        let prev_session = {
            let mut map = self.active.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(
                plane_id.clone(),
                ActiveLoginSession {
                    generation,
                    cancel_tx: Some(cancel_tx),
                    stdin_tx: None,
                    code_submitted: Arc::clone(&code_submitted),
                    child_pid: None,
                    done_rx: Some(done_rx),
                },
            )
        };
        if let Some(mut prev) = prev_session {
            if let Some(tx) = prev.cancel_tx.take() {
                let _ = tx.send(());
            }
            // Also pass `prev.done_rx` + `prev.child_pid` into the task so the old child
            // finishes tearing down before the new `agy --login` touches the profile dir.
            let prev_done = prev.done_rx.take();
            let prev_pid = prev.child_pid.take();
            updater.set_login_flow(
                &log,
                &plane_id,
                PlaneLoginFlowState::Starting {
                    message: "Opening Google sign-in…".to_owned(),
                },
            );
            let controller = Arc::clone(self);
            crate::async_rt::spawn(async move {
                let _done_guard = done_tx;
                if let Some(rx) = prev_done {
                    if tokio::time::timeout(Duration::from_secs(2), rx)
                        .await
                        .is_err()
                    {
                        if let Some(pid) = prev_pid {
                            terminate_pid_tree_sync(pid);
                        }
                    }
                }
                controller
                    .run_antigravity_login_task(
                        generation,
                        plane_id,
                        updater,
                        log,
                        exe,
                        profile,
                        timeouts,
                        code_submitted,
                        &mut cancel_rx,
                    )
                    .await;
            });
            return Ok(());
        }

        updater.set_login_flow(
            &log,
            &plane_id,
            PlaneLoginFlowState::Starting {
                message: "Opening Google sign-in…".to_owned(),
            },
        );
        let controller = Arc::clone(self);
        crate::async_rt::spawn(async move {
            let _done_guard = done_tx;
            controller
                .run_antigravity_login_task(
                    generation,
                    plane_id,
                    updater,
                    log,
                    exe,
                    profile,
                    timeouts,
                    code_submitted,
                    &mut cancel_rx,
                )
                .await;
        });
        Ok(())
    }
}

/// Drop-guard wrapper around `Arc<PlaneLoginController>` so dropping the last
/// `SkarnRuntime` clone synchronously kills any live login child process tree
/// even while a background task still holds an `Arc<PlaneLoginController>`.
pub struct PlaneLoginGuard {
    controller: Arc<PlaneLoginController>,
}

impl Default for PlaneLoginGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PlaneLoginGuard {
    fn drop(&mut self) {
        self.controller.cancel_all_sync();
    }
}

impl PlaneLoginGuard {
    pub fn new() -> Self {
        Self {
            controller: Arc::new(PlaneLoginController::new()),
        }
    }

    pub fn controller(&self) -> Arc<PlaneLoginController> {
        Arc::clone(&self.controller)
    }

    pub fn start_antigravity_login(
        &self,
        updater: Arc<crate::plane_updater::PlaneUpdater>,
        log: Arc<EventLog>,
        exe: PathBuf,
        profile: crate::plane_discovery::AntigravityProfilePaths,
        local_only: bool,
    ) -> Result<(), ProtocolErrorDto> {
        self.controller
            .start_antigravity_login(updater, log, exe, profile, local_only)
    }

    pub fn submit_code(
        &self,
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        log: &Arc<EventLog>,
        plane_id: &PlaneId,
        code: &str,
    ) -> Result<(), ProtocolErrorDto> {
        self.controller.submit_code(updater, log, plane_id, code)
    }

    pub fn cancel_login(
        &self,
        updater: &Arc<crate::plane_updater::PlaneUpdater>,
        log: &Arc<EventLog>,
        plane_id: &PlaneId,
    ) {
        self.controller.cancel_login(updater, log, plane_id);
    }

    pub fn cancel_all_sync(&self) {
        self.controller.cancel_all_sync();
    }
}
