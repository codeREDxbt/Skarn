//! Shell resolution, environment stripping, timeout clamping, and process execution (§17.5).

#[cfg(unix)]
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::agent::router::ToolContext;
use crate::agent::tools::fs::{cap_output, de_verbatim, is_policy_path_rejection, resolve_rooted};
use crate::agent::tools::MAX_OUTPUT_BYTES;
use crate::chat_types::ToolResult;

use super::{DEFAULT_TIMEOUT_SECS, ENV_ALLOWLIST, MAX_TIMEOUT_SECS};

/// §17.5 shell resolution. On Windows: `pwsh` if installed, else
/// `powershell`. On Unix: `$SHELL` when it is an executable absolute path,
/// else `/bin/bash`, else `/bin/sh`. An explicit non-empty `agent.shell`
/// setting wins; a bare "powershell"/"pwsh" counts as auto (the legacy
/// default value), so it resolves to the platform shell.
pub(crate) fn resolve_shell(preferred: &str) -> String {
    let preferred = preferred.trim();
    let auto = preferred.is_empty()
        || preferred.eq_ignore_ascii_case("powershell")
        || preferred.eq_ignore_ascii_case("pwsh");
    if !auto {
        return preferred.to_owned();
    }
    #[cfg(unix)]
    {
        let shell_env = std::env::var("SHELL").ok();
        resolve_unix_shell_auto(shell_env.as_deref())
    }
    #[cfg(windows)]
    {
        if find_on_path("pwsh").is_some() {
            "pwsh".to_owned()
        } else {
            "powershell".to_owned()
        }
    }
}

/// Unix auto-resolution: `$SHELL` if it names an executable file, else the
/// first executable of `/bin/bash` and `/bin/sh`, else bare `sh`.
#[cfg(unix)]
fn resolve_unix_shell_auto(shell_env: Option<&str>) -> String {
    if let Some(raw) = shell_env.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = Path::new(raw);
        if candidate.is_absolute() && unix_is_executable_file(candidate) {
            return raw.to_owned();
        }
    }
    for fallback in ["/bin/bash", "/bin/sh"] {
        if unix_is_executable_file(Path::new(fallback)) {
            return fallback.to_owned();
        }
    }
    "sh".to_owned()
}

#[cfg(unix)]
pub(super) fn unix_is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

/// Whether the resolved shell needs PowerShell flags. On Windows the shell
/// contract stays PowerShell-first; on Unix only an explicitly configured
/// `pwsh`/`powershell` executable gets PowerShell flags — every other shell
/// is POSIX (`-c`).
pub(super) fn shell_uses_powershell_flags(shell: &str) -> bool {
    #[cfg(not(unix))]
    {
        let _ = shell;
        true
    }
    #[cfg(unix)]
    {
        let name = Path::new(shell)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(shell);
        let lower = name.to_ascii_lowercase();
        let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
        stem == "pwsh" || stem == "powershell"
    }
}

/// §17.5 environment: build the child's env from the fixed
/// [`ENV_ALLOWLIST`] only — the Skarn key and app secrets are never
/// copied. (§17.2: "the API key never leaves the client.")
pub(crate) fn build_child_env() -> Vec<(String, String)> {
    ENV_ALLOWLIST
        .iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| ((*key).to_owned(), value))
        })
        .collect()
}

/// §17.5 timeout: default 120s, clamped into 1..=600.
pub(crate) fn clamp_timeout(requested: Option<u64>) -> u64 {
    requested
        .unwrap_or(DEFAULT_TIMEOUT_SECS)
        .clamp(1, MAX_TIMEOUT_SECS)
}

#[cfg(windows)]
fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for candidate in [dir.join(name), dir.join(format!("{name}.exe"))] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

// -----------------------------------------------------------------------------
// The tool
// -----------------------------------------------------------------------------

/// Run one bash command (§17.5). Called by the router either directly
/// (allowlisted auto-run) or through `execute_approved` (the user
/// approved the command card) — **only** those two paths reach here.
///
/// `cwd` (the tool's argument) defaults to the workspace root and must
/// resolve inside it (§17.5 "cwd root-contained", via the §17.2 guard).
pub(crate) async fn run_bash(
    ctx: &ToolContext,
    id: &str,
    command: &str,
    timeout_secs: Option<u64>,
    cwd: Option<&str>,
) -> ToolResult {
    if command.trim().is_empty() {
        return ToolResult::error(id, "command must not be empty");
    }

    // §17.5: cwd is the workspace root, or the tool's cwd argument —
    // still root-contained (the §17.2 path guard rejects escapes).
    let cwd = match cwd {
        Some(dir) => match resolve_rooted(&ctx.root, dir) {
            Ok(p) if p.is_dir() => p,
            Ok(_) => return ToolResult::error(id, format!("cwd `{dir}` is not a directory")),
            Err(e) => {
                return if is_policy_path_rejection(&e) {
                    ToolResult::policy_blocked(id, e)
                } else {
                    ToolResult::error(id, e)
                };
            }
        },
        None => ctx.root.clone(),
    };

    let shell = resolve_shell(&ctx.settings.shell);
    let mut cmd = Command::new(&shell);
    if shell_uses_powershell_flags(&shell) {
        cmd.arg("-NoProfile").arg("-NonInteractive").arg("-Command");
    } else {
        cmd.arg("-c");
    }
    cmd.arg(command)
        // §17.5: a clean, stripped environment.
        .env_clear()
        .envs(build_child_env())
        .current_dir(de_verbatim(&cwd))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    skarn_core::apply_no_window_group(cmd.as_std_mut());

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return ToolResult::error(id, format!("failed to start `{shell}`: {e}")),
    };

    // Read both pipes in tasks (each capped, so a chatty child can never
    // grow memory unboundedly); wait for exit while selecting on the
    // Stop signal and the timeout.
    let out_task = spawn_read(child.stdout.take().expect("piped stdout"));
    let err_task = spawn_read(child.stderr.take().expect("piped stderr"));
    let timeout = Duration::from_secs(clamp_timeout(timeout_secs));

    // Pin the wait future so the &mut borrow of `child` can be dropped
    // (explicitly, below) before `kill()` needs it again.
    let mut wait = Box::pin(child.wait());
    enum RunEnd {
        Status(std::io::Result<std::process::ExitStatus>),
        Stopped,
        Timeout,
    }
    let end = tokio::select! {
        status = &mut wait => RunEnd::Status(status),
        _ = ctx.abort.wait() => RunEnd::Stopped,
        _ = tokio::time::sleep(timeout) => RunEnd::Timeout,
    };
    drop(wait); // release &mut child before kill()

    match end {
        RunEnd::Stopped => {
            // start_kill is the *synchronous* TerminateProcess — tokio's
            // `kill()` is async (kill + wait) and must be awaited, which
            // the Stop path must not do unboundedly.
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
            let _ = drain(out_task).await;
            let _ = drain(err_task).await;
            ToolResult::error(id, "command stopped by the user")
        }
        RunEnd::Timeout => {
            // §17.5: on timeout the child is killed and the result says so.
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
            let _ = drain(out_task).await;
            let _ = drain(err_task).await;
            ToolResult::error(
                id,
                format!(
                    "command timed out after {}s and was killed — pass a larger timeout_secs (max {MAX_TIMEOUT_SECS}) for long-running commands",
                    timeout.as_secs()
                ),
            )
        }
        RunEnd::Status(status) => {
            // Bounded drain: a child that spawned a *grandchild* holding
            // the pipe write-end must not hang the tool past the parent's
            // exit — after 2s we report what we have.
            let out = drain(out_task).await.unwrap_or_default();
            let err = drain(err_task).await.unwrap_or_default();
            let status = match status {
                Ok(s) => s,
                Err(e) => return ToolResult::error(id, format!("command failed: {e}")),
            };
            // §17.5/§17.2: stdout+stderr combined, ≤256KB, truncated with
            // a notice (cap_output appends it). Streams are concatenated,
            // not interleaved.
            let mut text = String::from_utf8_lossy(&out).into_owned();
            if !err.is_empty() {
                text.push_str("\n[stderr]\n");
                text.push_str(&String::from_utf8_lossy(&err));
            }
            let (text, _) = cap_output(&text, MAX_OUTPUT_BYTES);
            let content = format!("(exit code {})\n{}", status.code().unwrap_or(-1), text);
            ToolResult {
                id: id.to_owned(),
                ok: true,
                content,
                policy_blocked: false,
            }
        }
    }
}

/// Read one pipe to EOF, keeping at most `MAX_OUTPUT_BYTES + 1` bytes —
/// one byte past the cap, so the §17.2 truncation notice is emitted for
/// output that merely *equals* the cap in combined form. Memory stays
/// bounded regardless of how chatty the child is.
async fn read_capped(pipe: &mut (impl tokio::io::AsyncRead + Unpin), buf: &mut Vec<u8>) {
    let keep = MAX_OUTPUT_BYTES + 1;
    let mut scratch = [0u8; 8 * 1024];
    loop {
        match pipe.read(&mut scratch).await {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < keep {
                    let room = keep - buf.len();
                    buf.extend_from_slice(&scratch[..n.min(room)]);
                }
                // Past the keep-limit: keep draining so the child never
                // blocks on a full pipe, but keep nothing.
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn spawn_read(
    mut pipe: impl tokio::io::AsyncRead + Unpin + Send + 'static,
) -> tokio::task::JoinHandle<Vec<u8>> {
    tokio::spawn(async move {
        let mut buf = Vec::new();
        read_capped(&mut pipe, &mut buf).await;
        buf
    })
}

/// After a kill, give the pipe tasks a moment to observe EOF and finish
/// (they normally complete immediately — the OS closes the handles).
async fn drain(task: tokio::task::JoinHandle<Vec<u8>>) -> Result<Vec<u8>, tokio::task::JoinError> {
    match tokio::time::timeout(Duration::from_secs(2), task).await {
        Ok(result) => result,
        Err(_) => Ok(Vec::new()),
    }
}
