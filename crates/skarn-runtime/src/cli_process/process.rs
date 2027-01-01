use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

use super::discovery::{canonical_cwd_path, is_windows_batch_shim};
use super::stdio::{finish_stderr_drain, spawn_stderr_drain, StderrRing};
use super::STDERR_DRAIN_GRACE;

/// Grace period given to a Unix process group after `SIGTERM` before `SIGKILL`.
#[cfg(unix)]
const SIGTERM_GRACE_WINDOW: Duration = Duration::from_millis(250);

/// Hard upper bound for process-tree teardown (`taskkill` / child wait) so
/// closing or switching sessions can never wedge teardown indefinitely.
const PROCESS_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Output captured from a short-lived bounded CLI probe (such as `agy usage --json`).
#[derive(Debug, Clone)]
pub struct BoundedProbeOutput {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

/// Run a short-lived non-interactive CLI probe with fixed argv, bounded stdout,
/// bounded stderr ring, strict wall-clock timeout, and guaranteed process-tree teardown.
pub async fn run_bounded_cli_probe(
    program: &Path,
    args: &[String],
    cwd: &Path,
    extra_env: &[(&str, &str)],
    timeout: Duration,
    max_stdout_bytes: usize,
) -> io::Result<BoundedProbeOutput> {
    let mut child = ManagedChild::spawn(program, args, cwd, extra_env, false)?;
    let stdout = child.take_stdout();
    let (stderr_ring, stderr_task) = match child.take_stderr() {
        Some(stderr) => spawn_stderr_drain(stderr),
        None => (StderrRing::new(), tokio::spawn(async {})),
    };

    let stdout_task = tokio::spawn(async move {
        let mut collected = Vec::new();
        if let Some(mut out) = stdout {
            let mut chunk = [0u8; 4096];
            loop {
                match out.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(n) => {
                        let room = max_stdout_bytes.saturating_sub(collected.len());
                        if room > 0 {
                            collected.extend_from_slice(&chunk[..n.min(room)]);
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        }
        String::from_utf8_lossy(&collected).into_owned()
    });

    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => {
            let stdout_text = tokio::time::timeout(STDERR_DRAIN_GRACE, stdout_task)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
            Ok(BoundedProbeOutput {
                stdout: stdout_text,
                stderr: stderr_text,
                success: status.success(),
                exit_code: status.code(),
                timed_out: false,
            })
        }
        Ok(Err(err)) => {
            stdout_task.abort();
            child.terminate_tree().await;
            let _ = finish_stderr_drain(stderr_task, &stderr_ring).await;
            Err(err)
        }
        Err(_) => {
            stdout_task.abort();
            child.terminate_tree().await;
            let stderr_text = finish_stderr_drain(stderr_task, &stderr_ring).await;
            Ok(BoundedProbeOutput {
                stdout: String::new(),
                stderr: stderr_text,
                success: false,
                exit_code: None,
                timed_out: true,
            })
        }
    }
}

/// Spawned external CLI / ACP child process with cross-platform process-tree
/// ownership and guaranteed teardown on cancel or drop.
pub struct ManagedChild {
    child: Option<Child>,
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<crate::workflows_process::ProcessTree>,
    reaped: bool,
}

impl ManagedChild {
    pub fn spawn(
        program: &Path,
        args: &[String],
        cwd: &Path,
        extra_env: &[(&str, &str)],
        pipe_stdin: bool,
    ) -> io::Result<Self> {
        let safe_cwd = canonical_cwd_path(cwd);
        let mut command = if cfg!(windows) && is_windows_batch_shim(program) {
            #[cfg(windows)]
            {
                let comspec = std::env::var_os("ComSpec")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| std::path::PathBuf::from("cmd.exe"));
                let payload = super::discovery::build_windows_batch_cmdline(program, args)?;
                let mut cmd = Command::new(comspec);
                cmd.args(["/d", "/v:off", "/s", "/c"]);
                cmd.raw_arg(payload);
                cmd
            }
            #[cfg(not(windows))]
            {
                let mut cmd = Command::new(program);
                cmd.args(args);
                cmd
            }
        } else {
            let mut cmd = Command::new(program);
            cmd.args(args);
            cmd
        };

        command
            .current_dir(&safe_cwd)
            .stdin(if pipe_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        for (k, v) in extra_env {
            command.env(k, v);
        }

        #[cfg(windows)]
        {
            skarn_core::apply_no_window_group(command.as_std_mut());
        }
        #[cfg(unix)]
        {
            command.process_group(0);
        }

        let child = command.spawn()?;
        let pid = child.id();

        // Best-effort Job Object containment on Windows. If Skarn itself runs
        // inside a restrictive nested Job Object, fall back cleanly to
        // `taskkill /T /F /PID` during tree teardown.
        #[cfg(windows)]
        let job = {
            if let Some(raw) = child.raw_handle() {
                crate::workflows_process::ProcessTree::create()
                    .ok()
                    .and_then(|tree| tree.assign(raw).ok().map(|()| tree))
            } else {
                None
            }
        };

        Ok(Self {
            child: Some(child),
            pid,
            #[cfg(windows)]
            job,
            reaped: false,
        })
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.as_mut().and_then(|c| c.stdin.take())
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.as_mut().and_then(|c| c.stdout.take())
    }

    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.as_mut().and_then(|c| c.stderr.take())
    }

    pub fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        let status = child.try_wait()?;
        if status.is_some() {
            self.reaped = true;
        }
        Ok(status)
    }

    pub async fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        let Some(child) = self.child.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "child handle already taken",
            ));
        };
        let status = child.wait().await?;
        self.reaped = true;
        Ok(status)
    }

    /// Terminate the entire child process tree and reap the direct child.
    pub async fn terminate_tree(&mut self) {
        if self.reaped {
            return;
        }
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                let _ = job.terminate();
            }
            if let Some(pid) = self.pid {
                let _ = tokio::task::spawn_blocking(move || taskkill_windows_tree(pid)).await;
            }
            if let Some(child) = self.child.as_mut() {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(PROCESS_TEARDOWN_TIMEOUT, child.wait()).await;
            }
            self.reaped = true;
        }
        #[cfg(unix)]
        {
            if let Some(pid) = self.pid {
                if pid > 1 {
                    // Send SIGTERM to the entire child process group (`-pid`).
                    // SAFETY: `pid` is a positive child pid returned by `spawn`
                    // with `process_group(0)`, so `-pid` targets only that group.
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGTERM);
                    }
                }
            }
            let deadline = tokio::time::Instant::now() + SIGTERM_GRACE_WINDOW;
            while tokio::time::Instant::now() < deadline {
                if let Some(child) = self.child.as_mut() {
                    if let Ok(Some(_)) = child.try_wait() {
                        self.reaped = true;
                        return;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if let Some(pid) = self.pid {
                if pid > 1 {
                    // SAFETY: same dedicated process group owned by this child.
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                }
            }
            if let Some(child) = self.child.as_mut() {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(PROCESS_TEARDOWN_TIMEOUT, child.wait()).await;
            }
            self.reaped = true;
        }
        #[cfg(not(any(windows, unix)))]
        {
            if let Some(child) = self.child.as_mut() {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(PROCESS_TEARDOWN_TIMEOUT, child.wait()).await;
            }
            self.reaped = true;
        }
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                let _ = job.terminate();
            }
            if let Some(pid) = self.pid {
                taskkill_windows_tree(pid);
            }
        }
        #[cfg(unix)]
        {
            if let Some(pid) = self.pid {
                if pid > 1 {
                    // SAFETY: child was spawned in its own process group (`pgid == pid`).
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                }
            }
        }
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
            let _ = child.try_wait();
        }
        self.reaped = true;
    }
}

#[cfg(windows)]
fn taskkill_windows_tree(pid: u32) {
    let pid_str = pid.to_string();
    let mut cmd = skarn_core::hidden_std_command("taskkill");
    cmd.args(["/T", "/F", "/PID", pid_str.as_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let deadline = std::time::Instant::now() + PROCESS_TEARDOWN_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.try_wait();
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Synchronously terminate a live child process tree owned by this runtime.
/// Callers must clear the stored PID immediately upon reaping so PIDs are never reused.
pub(crate) fn terminate_pid_tree_sync(pid: u32) {
    #[cfg(windows)]
    {
        taskkill_windows_tree(pid);
    }
    #[cfg(unix)]
    {
        if pid > 1 {
            // SAFETY: callers only pass unreaped child PIDs spawned with `process_group(0)`.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
    }
}
