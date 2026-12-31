//! Shared cross-platform subprocess hygiene, binary discovery, bounded stdio
//! framing, stderr ring buffering, and JSON-RPC 2.0 line helpers for external
//! CLI / ACP execution planes.
//!
//! Security and compliance invariants:
//! - Never executes untrusted binaries during availability discovery.
//! - Fixed argv only; never interpolates prompts or paths into a shell string.
//! - On Windows, prefers native `.exe` over `.cmd`/`.bat` shims; batch shims
//!   are strictly validated and invoked via `cmd.exe /d /v:off /s /c` with
//!   `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` and newline/NUL rejection.
//! - Never reads, copies, scrapes, or proxies vendor credential files.
//! - Enforces a 2 MiB line cap on stdout so hostile/huge output cannot OOM.
//! - Drains stderr continuously into a bounded 16 KiB tail ring buffer.
//! - Tears down the full process tree on cancel or drop (Job Object + `taskkill
//!   /T /F` on Windows; process-group `SIGTERM` -> bounded grace -> `SIGKILL`
//!   on Unix).

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

/// Maximum single NDJSON / JSON-RPC line accepted from a child's stdout (2 MiB).
pub const MAX_STDIO_LINE_BYTES: usize = 2 * 1024 * 1024;

/// Maximum bytes retained in a child's rolling stderr tail ring (16 KiB).
pub const MAX_STDERR_BYTES: usize = 16 * 1024;

/// Maximum bytes included in sanitized diagnostic / error messages.
pub const MAX_DIAGNOSTIC_TEXT: usize = 2_000;

/// Grace period given to a cooperative cancel notification (`session/cancel` or
/// `turn/interrupt`) before escalating to process-tree teardown.
pub const CANCEL_GRACE_WINDOW: Duration = Duration::from_millis(750);

/// Grace period given to a Unix process group after `SIGTERM` before `SIGKILL`.
#[cfg(unix)]
const SIGTERM_GRACE_WINDOW: Duration = Duration::from_millis(250);

/// Maximum time to wait for the background stderr drain task after exit.
const STDERR_DRAIN_GRACE: Duration = Duration::from_millis(500);

/// Hard upper bound for process-tree teardown (`taskkill` / child wait) so
/// closing or switching sessions can never wedge teardown indefinitely.
const PROCESS_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Canonicalize `cwd` (when it exists on disk) and strip Windows `\\?\` /
/// `\\?\UNC\` verbatim prefixes so external runtimes accept it cleanly.
pub fn canonical_cwd_path(cwd: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    skarn_fs::strip_verbatim_path(&resolved)
}

/// Canonical display string for `cwd` without Windows verbatim `\\?\` prefixes.
pub fn canonical_cwd_string(cwd: &Path) -> String {
    let resolved = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    skarn_fs::display_path(&resolved)
}

/// Build user-local fallback paths for `agy` from explicit env roots (pure helper for tests).
pub fn agy_fallback_paths_for(
    local_app_data: Option<&Path>,
    user_profile: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        if let Some(dir) = local_app_data {
            paths.push(dir.join("agy").join("bin").join("agy.exe"));
        }
        if let Some(dir) = user_profile {
            paths.push(dir.join(".local").join("bin").join("agy.exe"));
        }
        let _ = home;
    }
    #[cfg(unix)]
    {
        let _ = (local_app_data, user_profile);
        if let Some(dir) = home {
            paths.push(dir.join(".local").join("bin").join("agy"));
        }
    }
    paths
}

/// User-local fallback paths for the unmodified Antigravity CLI (`agy`).
/// Checks only executable locations — never reads `~/.gemini` or credentials.
pub fn agy_fallback_paths() -> Vec<PathBuf> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let user_profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    agy_fallback_paths_for(
        local_app_data.as_deref(),
        user_profile.as_deref(),
        home.as_deref(),
    )
}

/// Build user-local fallback paths for standard external CLIs (`claude`, `codex`, `gemini`)
/// when GUI processes inherit a trimmed `PATH` (pure helper for tests).
/// Checks only executable/shim locations — never reads credential directories.
pub fn user_local_cli_fallback_paths_for(
    bin_name: &str,
    app_data: Option<&Path>,
    user_profile: Option<&Path>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        if let Some(dir) = user_profile {
            paths.push(
                dir.join(".local")
                    .join("bin")
                    .join(format!("{bin_name}.exe")),
            );
        }
        if let Some(dir) = app_data {
            // Prefer native `.exe` before `.cmd` shim in `%APPDATA%\npm`.
            paths.push(dir.join("npm").join(format!("{bin_name}.exe")));
            paths.push(dir.join("npm").join(format!("{bin_name}.cmd")));
        }
        let _ = home;
    }
    #[cfg(unix)]
    {
        let _ = (app_data, user_profile);
        if let Some(dir) = home {
            paths.push(dir.join(".local").join("bin").join(bin_name));
            paths.push(dir.join(".npm-global").join("bin").join(bin_name));
        }
    }
    paths
}

/// User-local fallback paths for external CLI binaries (`claude`, `codex`, `gemini`).
pub fn user_local_cli_fallback_paths(bin_name: &str) -> Vec<PathBuf> {
    let app_data = std::env::var_os("APPDATA").map(PathBuf::from);
    let user_profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    user_local_cli_fallback_paths_for(
        bin_name,
        app_data.as_deref(),
        user_profile.as_deref(),
        home.as_deref(),
    )
}

/// Resolve a user-configured per-plane executable path override strictly.
/// Rejects empty or relative paths (no CWD-hijacking) and requires a runnable file.
pub fn resolve_override_executable(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return None;
    }
    is_runnable_file(&path).then_some(path)
}

/// Discover an executable on `PATH` followed by `extra_fallbacks`, without
/// executing any candidate binary.
pub fn find_executable(names: &[&str], extra_fallbacks: &[PathBuf]) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
        for name in names {
            if let Some(found) = find_name_in_dirs(name, &dirs) {
                return Some(found);
            }
        }
    }
    for candidate in extra_fallbacks {
        if is_runnable_file(candidate) {
            return Some(candidate.clone());
        }
    }
    None
}

/// Search candidate executables paired with their fixed default args, returning
/// the first discovered `(path, args)` pair.
pub fn find_executable_candidate<'a>(
    candidates: &[(&'a str, &'a [&'a str])],
    extra_fallbacks: &[PathBuf],
) -> Option<(PathBuf, Vec<String>)> {
    if let Some(path_var) = std::env::var_os("PATH") {
        let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
        for (name, args) in candidates {
            if let Some(found) = find_name_in_dirs(name, &dirs) {
                return Some((found, args.iter().map(|s| (*s).to_owned()).collect()));
            }
        }
    }
    // Fallbacks map to the primary candidate's arguments (e.g. `agy` -> `["acp"]`).
    if let Some((_, primary_args)) = candidates.first() {
        for candidate in extra_fallbacks {
            if is_runnable_file(candidate) {
                return Some((
                    candidate.clone(),
                    primary_args.iter().map(|s| (*s).to_owned()).collect(),
                ));
            }
        }
    }
    None
}

fn find_name_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let as_path = Path::new(name);
    if as_path.is_absolute() || name.contains(['/', '\\']) {
        return is_runnable_file(as_path).then(|| as_path.to_path_buf());
    }
    #[cfg(windows)]
    {
        let has_ext = as_path.extension().is_some();
        // Two passes: prefer native `.exe` anywhere on PATH before accepting a
        // `.cmd` / `.bat` shim, minimizing cmd.exe indirection.
        let extensions: &[&str] = if has_ext {
            &[""]
        } else {
            &[".exe", ".cmd", ".bat"]
        };
        for ext in extensions {
            let filename = if ext.is_empty() {
                name.to_owned()
            } else {
                format!("{name}{ext}")
            };
            for dir in dirs {
                let candidate = dir.join(&filename);
                if is_runnable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        for dir in dirs {
            let candidate = dir.join(name);
            if is_runnable_file(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

pub fn is_runnable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// Return `true` if `path` ends with `.cmd` or `.bat` (case-insensitive).
pub fn is_windows_batch_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// Validate a Windows batch shim path before passing it to `cmd.exe /d /v:off /s /c`.
pub fn validate_batch_shim_path(path: &Path) -> io::Result<()> {
    if !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("batch shim does not exist: {}", path.display()),
        ));
    }
    let text = path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch shim path is not valid UTF-8",
        )
    })?;
    if text.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '"' | '%' | '!' | '^' | '&' | '|' | '<' | '>' | '(' | ')'
            )
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch shim path contains unsafe shell metacharacters",
        ));
    }
    Ok(())
}

/// Quote/escape one argument for `cmd.exe /d /v:off /s /c "<command>"`.
///
/// Rejects `\0`, `\r`, and `\n` because `cmd.exe` cannot safely pass newlines
/// in a command line (CVE-2024-24576 class). Rejects unescaped `%VAR%` expansion
/// when invoking a batch shim only if unsafe control characters appear; escapes
/// internal quotes and metacharacters using `cmd.exe` caret rules outside quotes
/// so user prompts cannot break out into chained commands.
pub fn escape_windows_cmd_arg(arg: &str) -> io::Result<String> {
    if arg.contains(['\0', '\r', '\n']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot pass newline or NUL characters through a Windows .cmd/.bat shim; \
             install the native executable instead",
        ));
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => {
                backslashes += 1;
                out.push('\\');
            }
            '"' => {
                // Double preceding backslashes for MSVC CRT parsing, then escape quote.
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                // Close quote context, emit literal caret-escaped quote, re-open quote context.
                out.push_str("\"^\"\"");
            }
            _ => {
                backslashes = 0;
                if matches!(ch, '%' | '!' | '^' | '&' | '|' | '<' | '>' | '(' | ')') {
                    // Close quote context, caret-escape metacharacter, re-open quote context.
                    out.push('"');
                    out.push('^');
                    out.push(ch);
                    out.push('"');
                } else {
                    out.push(ch);
                }
            }
        }
    }
    for _ in 0..backslashes {
        out.push('\\');
    }
    out.push('"');
    Ok(out)
}

/// Build the full `cmd.exe /d /v:off /s /c` payload for a verified Windows batch shim.
pub fn build_windows_batch_cmdline(shim: &Path, args: &[String]) -> io::Result<String> {
    validate_batch_shim_path(shim)?;
    let shim_str = shim.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "batch shim path is not valid UTF-8",
        )
    })?;
    let mut inner = String::with_capacity(shim_str.len() + 16);
    inner.push('"');
    inner.push_str(shim_str);
    inner.push('"');
    for arg in args {
        inner.push(' ');
        inner.push_str(&escape_windows_cmd_arg(arg)?);
    }
    Ok(format!("\"{inner}\""))
}

/// Rolling tail ring buffer capturing at most [`MAX_STDERR_BYTES`] from child stderr.
#[derive(Clone)]
pub struct StderrRing {
    inner: Arc<Mutex<VecDeque<u8>>>,
}

impl Default for StderrRing {
    fn default() -> Self {
        Self::new()
    }
}

impl StderrRing {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    pub fn push(&self, bytes: &[u8]) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if bytes.len() >= MAX_STDERR_BYTES {
            guard.clear();
            let tail = &bytes[bytes.len() - MAX_STDERR_BYTES..];
            guard.extend(tail);
            return;
        }
        let overflow = (guard.len() + bytes.len()).saturating_sub(MAX_STDERR_BYTES);
        if overflow > 0 {
            guard.drain(..overflow);
        }
        guard.extend(bytes);
    }

    pub fn snapshot_raw(&self) -> String {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let bytes: Vec<u8> = guard.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn snapshot_sanitized(&self) -> String {
        sanitize_diagnostic_text(&self.snapshot_raw())
    }
}

/// Continuously drain child stderr into a bounded [`StderrRing`] so the child
/// never deadlocks on a full OS pipe.
pub fn spawn_stderr_drain(mut stderr: ChildStderr) -> (StderrRing, tokio::task::JoinHandle<()>) {
    let ring = StderrRing::new();
    let ring_clone = ring.clone();
    let handle = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match stderr.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => ring_clone.push(&buf[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    (ring, handle)
}

/// Await the stderr drain task briefly after child exit without hanging forever
/// if a stray descendant kept the stderr write handle open.
pub async fn finish_stderr_drain(handle: tokio::task::JoinHandle<()>, ring: &StderrRing) -> String {
    let _ = tokio::time::timeout(STDERR_DRAIN_GRACE, handle).await;
    ring.snapshot_sanitized()
}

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

/// Outcome of reading one newline-delimited frame with a strict byte bound.
#[derive(Debug, Eq, PartialEq)]
pub enum BoundedLine {
    Line(String),
    TooLong(usize),
    Eof,
}

/// Read one line terminated by `\n` (stripping trailing `\r`), never allocating
/// more than `max_bytes`. Oversized lines are drained to the next `\n` and
/// reported as [`BoundedLine::TooLong`] so framing stays synchronized.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<BoundedLine> {
    buf.clear();
    let mut overflow = false;
    let mut total_bytes = 0usize;

    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if overflow {
                return Ok(BoundedLine::TooLong(total_bytes));
            }
            if buf.is_empty() {
                return Ok(BoundedLine::Eof);
            }
            break;
        }
        if let Some(nl) = chunk.iter().position(|&b| b == b'\n') {
            if !overflow {
                if buf.len().saturating_add(nl) > max_bytes {
                    overflow = true;
                    total_bytes = buf.len().saturating_add(nl);
                } else {
                    buf.extend_from_slice(&chunk[..nl]);
                }
            } else {
                total_bytes = total_bytes.saturating_add(nl);
            }
            reader.consume(nl + 1);
            break;
        }
        let len = chunk.len();
        if !overflow {
            if buf.len().saturating_add(len) > max_bytes {
                overflow = true;
                total_bytes = buf.len().saturating_add(len);
            } else {
                buf.extend_from_slice(chunk);
            }
        } else {
            total_bytes = total_bytes.saturating_add(len);
        }
        reader.consume(len);
    }

    if overflow {
        return Ok(BoundedLine::TooLong(total_bytes));
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(BoundedLine::Line(String::from_utf8_lossy(buf).into_owned()))
}

/// Parsed incoming newline-delimited JSON-RPC 2.0 frame.
///
/// Accepts both strict `"jsonrpc": "2.0"` envelopes (ACP v1) and envelopes
/// where `"jsonrpc"` is omitted (OpenAI `codex app-server`).
#[derive(Debug, Clone, PartialEq)]
pub enum JsonRpcFrame {
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<JsonRpcError>,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

/// Parse one JSON-RPC line into a typed frame.
pub fn parse_jsonrpc_frame(line: &str) -> Result<JsonRpcFrame, serde_json::Error> {
    let val: Value = serde_json::from_str(line)?;
    let Some(obj) = val.as_object() else {
        return Ok(JsonRpcFrame::Unknown);
    };
    let method = obj.get("method").and_then(Value::as_str);
    let id = obj.get("id").filter(|v| !v.is_null());

    match (method, id) {
        (Some(method), Some(id)) => Ok(JsonRpcFrame::Request {
            id: id.clone(),
            method: method.to_owned(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (Some(method), None) => Ok(JsonRpcFrame::Notification {
            method: method.to_owned(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (None, Some(id)) => {
            let error = obj.get("error").map(|err| JsonRpcError {
                code: err.get("code").and_then(Value::as_i64).unwrap_or(-32000),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown JSON-RPC error")
                    .to_owned(),
                data: err.get("data").cloned(),
            });
            let result = obj.get("result").cloned();
            Ok(JsonRpcFrame::Response {
                id: id.clone(),
                result,
                error,
            })
        }
        (None, None) => Ok(JsonRpcFrame::Unknown),
    }
}

/// Serialize `value` as compact single-line JSON terminated by `\n` and flush.
pub async fn write_json_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &Value,
) -> io::Result<()> {
    let mut line =
        serde_json::to_vec(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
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
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("cmd.exe"));
                let payload = build_windows_batch_cmdline(program, args)?;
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

/// Sanitize and bound diagnostic text from external CLIs so credentials,
/// bearer headers, URL userinfo, and control characters never leak to UI events.
pub fn sanitize_diagnostic_text(text: &str) -> String {
    let normalized = text.replace('\r', "");
    let mut out = String::new();
    for (idx, line) in normalized.lines().take(60).enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&redact_diagnostic_line(line));
        if out.len() >= MAX_DIAGNOSTIC_TEXT {
            break;
        }
    }
    let mut trimmed = out.trim().to_owned();
    if trimmed.len() > MAX_DIAGNOSTIC_TEXT {
        let mut cut = MAX_DIAGNOSTIC_TEXT;
        while cut > 0 && !trimmed.is_char_boundary(cut) {
            cut -= 1;
        }
        trimmed.truncate(cut);
        trimmed.push('…');
    }
    trimmed
}

fn redact_diagnostic_line(line: &str) -> String {
    let mut s = redact_auth_headers(line);
    s = redact_url_userinfo(&s);
    s = redact_secret_assignments(&s);
    s = redact_token_prefixes(&s);
    s.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn redact_auth_headers(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if let Some(pos) = lower.find("authorization:") {
        let end = pos + "authorization:".len();
        return format!("{} ***", &line[..end]);
    }
    if let Some(pos) = lower.find("bearer ") {
        let end = pos + "bearer ".len();
        let rest = &line[end..];
        let tok_end = rest
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';'))
            .unwrap_or(rest.len());
        return format!("{}***{}", &line[..end], &rest[tok_end..]);
    }
    line.to_owned()
}

fn redact_url_userinfo(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at_scheme) = rest.find("://") {
        let auth_start = at_scheme + 3;
        out.push_str(&rest[..auth_start]);
        let after = &rest[auth_start..];
        let auth_end = after
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '/' | '?' | '#'))
            .unwrap_or(after.len());
        let authority = &after[..auth_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &after[auth_end..];
    }
    out.push_str(rest);
    out
}

fn redact_secret_assignments(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for word in line.split_inclusive(char::is_whitespace) {
        let trimmed_end = word.trim_end_matches(char::is_whitespace).len();
        let (body, tail) = word.split_at(trimmed_end);
        if let Some((key, _)) = body.split_once('=') {
            let lower = key
                .trim_start_matches(|ch: char| !ch.is_ascii_alphanumeric())
                .to_ascii_lowercase();
            let sensitive = [
                "password",
                "passwd",
                "token",
                "secret",
                "authorization",
                "api_key",
                "apikey",
                "access_token",
            ]
            .iter()
            .any(|needle| lower.contains(needle));
            if sensitive {
                out.push_str(key);
                out.push_str("=***");
                out.push_str(tail);
                continue;
            }
        }
        out.push_str(word);
    }
    out
}

fn redact_token_prefixes(line: &str) -> String {
    const PREFIXES: [&str; 6] = ["sk-", "ghp_", "gho_", "ghu_", "ghs_", "github_pat_"];
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while !rest.is_empty() {
        let next = PREFIXES
            .iter()
            .filter_map(|p| rest.find(p).map(|idx| (idx, *p)))
            .min_by_key(|(idx, _)| *idx);
        match next {
            Some((idx, prefix)) => {
                out.push_str(&rest[..idx]);
                let after = &rest[idx + prefix.len()..];
                let end = after
                    .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '-')
                    .unwrap_or(after.len());
                // Only redact token-shaped suffixes (at least 8 chars) so prose like `sk-test` isn't mangled.
                if end >= 8 {
                    out.push_str(prefix);
                    out.push_str("***");
                } else {
                    out.push_str(&rest[idx..idx + prefix.len() + end]);
                }
                rest = &after[end..];
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

/// Detect whether an external CLI/ACP error message indicates an unauthenticated
/// session so Skarn can display clear native login guidance.
pub fn looks_like_auth_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged in",
        "not authenticated",
        "unauthenticated",
        "authentication required",
        "auth required",
        "please log in",
        "please login",
        "please sign in",
        "invalid api key",
        "missing api key",
        "api key not found",
        "oauth token expired",
        "unauthorized",
        "auth login",
        "run `claude auth",
        "run `codex login",
        "agy acp --login",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[test]
    fn bounded_line_reader_caps_huge_lines_and_keeps_framing() {
        let mut raw = b"first\n".to_vec();
        raw.extend(std::iter::repeat_n(b'x', 200));
        raw.push(b'\n');
        raw.extend_from_slice(b"after\r\n");

        let (first, second, third, fourth) = crate::async_rt::block_on(async {
            let mut reader = BufReader::new(std::io::Cursor::new(raw));
            let mut buf = Vec::new();
            let a = read_bounded_line(&mut reader, &mut buf, 64).await.unwrap();
            let b = read_bounded_line(&mut reader, &mut buf, 64).await.unwrap();
            let c = read_bounded_line(&mut reader, &mut buf, 64).await.unwrap();
            let d = read_bounded_line(&mut reader, &mut buf, 64).await.unwrap();
            (a, b, c, d)
        });
        assert_eq!(first, BoundedLine::Line("first".into()));
        assert_eq!(second, BoundedLine::TooLong(200));
        assert_eq!(third, BoundedLine::Line("after".into()));
        assert_eq!(fourth, BoundedLine::Eof);
    }

    #[test]
    fn stderr_ring_retains_bounded_tail() {
        let ring = StderrRing::new();
        let big = vec![b'a'; MAX_STDERR_BYTES + 100];
        ring.push(&big);
        ring.push(b"TAIL_MARKER");
        let raw = ring.snapshot_raw();
        assert_eq!(raw.len(), MAX_STDERR_BYTES);
        assert!(raw.ends_with("TAIL_MARKER"));
    }

    #[test]
    fn diagnostic_sanitizer_redacts_secrets_and_auth_detector_matches() {
        let dirty = "Authorization: Bearer super_secret_token_12345\n\
                     https://alice:hunter2@example.com/api\n\
                     OPENAI_API_KEY=sk-1234567890abcdef";
        let clean = sanitize_diagnostic_text(dirty);
        assert!(!clean.contains("super_secret_token_12345"));
        assert!(!clean.contains("hunter2"));
        assert!(!clean.contains("1234567890abcdef"));
        assert!(clean.contains("***"));
        assert!(looks_like_auth_error(
            "Error: Authentication required (-32000)"
        ));
        assert!(looks_like_auth_error("Not logged in. Please run login."));
        assert!(!looks_like_auth_error("Syntax error on line 42"));
    }

    #[test]
    fn jsonrpc_frame_parser_accepts_strict_and_codex_omitted_jsonrpc() {
        let req = parse_jsonrpc_frame(
            r#"{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"a":1}}"#,
        )
        .unwrap();
        assert!(matches!(req, JsonRpcFrame::Request { id, method, .. }
            if id == serde_json::json!(7) && method == "session/request_permission"));

        let notif =
            parse_jsonrpc_frame(r#"{"method":"item/agentMessage/delta","params":{"delta":"hi"}}"#)
                .unwrap();
        assert!(matches!(notif, JsonRpcFrame::Notification { method, .. }
            if method == "item/agentMessage/delta"));

        let err = parse_jsonrpc_frame(
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"auth required"}}"#,
        )
        .unwrap();
        assert!(matches!(err, JsonRpcFrame::Response { error: Some(e), .. } if e.code == -32000));
    }

    #[test]
    fn windows_cmd_arg_escaping_rejects_newlines_and_escapes_metacharacters() {
        assert!(escape_windows_cmd_arg("line1\nline2").is_err());
        assert!(escape_windows_cmd_arg("line1\rline2").is_err());
        assert!(escape_windows_cmd_arg("a\0b").is_err());
        let escaped = escape_windows_cmd_arg("hello & world %PATH% \"q\"").unwrap();
        assert!(escaped.starts_with('"') && escaped.ends_with('"'));
        assert!(escaped.contains("^&"));
        assert!(escaped.contains("^%"));
        assert!(escaped.contains("^\""));
    }

    #[test]
    fn canonical_cwd_strips_windows_verbatim_prefix_when_present() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = canonical_cwd_string(tmp.path());
        assert!(!cwd.starts_with(r"\\?\"));
    }

    #[test]
    fn fallback_probing_and_strict_override_resolution_cover_user_local_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let local_app = tmp.path().join("localappdata");
        let app_data = tmp.path().join("appdata");
        let profile = tmp.path().join("profile");
        let home = tmp.path().join("home");

        let agy_paths = agy_fallback_paths_for(Some(&local_app), Some(&profile), Some(&home));
        #[cfg(windows)]
        {
            assert!(agy_paths.contains(&local_app.join("agy").join("bin").join("agy.exe")));
            let claude_paths = user_local_cli_fallback_paths_for(
                "claude",
                Some(&app_data),
                Some(&profile),
                Some(&home),
            );
            assert!(claude_paths.contains(&profile.join(".local").join("bin").join("claude.exe")));
            let npm_exe = app_data.join("npm").join("claude.exe");
            let npm_cmd = app_data.join("npm").join("claude.cmd");
            let exe_idx = claude_paths.iter().position(|p| p == &npm_exe).unwrap();
            let cmd_idx = claude_paths.iter().position(|p| p == &npm_cmd).unwrap();
            assert!(exe_idx < cmd_idx, "native .exe must precede .cmd shim");
        }
        #[cfg(unix)]
        {
            assert_eq!(agy_paths, vec![home.join(".local").join("bin").join("agy")]);
            let codex_paths = user_local_cli_fallback_paths_for(
                "codex",
                Some(&app_data),
                Some(&profile),
                Some(&home),
            );
            assert!(codex_paths.contains(&home.join(".local").join("bin").join("codex")));
            assert!(codex_paths.contains(&home.join(".npm-global").join("bin").join("codex")));
        }

        // Strict override rejects relative paths and missing files; accepts runnable file.
        assert!(resolve_override_executable("").is_none());
        assert!(resolve_override_executable("relative/agy").is_none());
        assert!(
            resolve_override_executable(&tmp.path().join("missing-agy").to_string_lossy())
                .is_none()
        );

        let fake_bin = tmp.path().join(if cfg!(windows) {
            "custom-agy.exe"
        } else {
            "custom-agy"
        });
        std::fs::write(&fake_bin, "stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).unwrap();
        }
        assert_eq!(
            resolve_override_executable(&fake_bin.to_string_lossy()),
            Some(fake_bin)
        );
    }
}
