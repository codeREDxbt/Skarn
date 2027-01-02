#![cfg_attr(not(any(windows, unix)), allow(dead_code, unused_imports))]

//! The embedded terminal backend: Windows ConPTY and Unix PTY sessions.
//!
//! One [`TerminalManager`] owns at most [`MAX_TERMINAL_SESSIONS`] live shells.
//! `TerminalCreate` opens a pseudo console through `portable-pty` (the ConPTY
//! implementation WezTerm uses), starts `pwsh` when it is installed and falls
//! back to Windows PowerShell, and roots the child at the open workspace's
//! canonical root. There is no cwd or shell field on the wire: the caller
//! cannot point the process at a path the workspace does not own.
//!
//! # Containment
//!
//! Each child is assigned to its own kill-on-close Job Object through the
//! helper in [`crate::workflows_process`]. Every later descendant joins the
//! job, so closing a session, switching or closing the workspace, or the app
//! exiting kills the whole tree — not just the shell. A job that cannot be
//! created or assigned fails the create and the child is killed; a terminal is
//! never left running uncontained.
//!
//! # Output
//!
//! The ConPTY reader feeds [`OutputBatcher`], which holds incomplete UTF-8
//! sequences, bounds what one event may carry ([`MAX_OUTPUT_BATCH_BYTES`]),
//! bounds the pending buffer ([`MAX_OUTPUT_PENDING_BYTES`]) and marks dropped
//! output with a truncation line. A flusher tick emits whatever is pending
//! within [`OUTPUT_FLUSH_INTERVAL`], so interactive typists see echoes without
//! one IPC call per byte.
//!
//! # Environment
//!
//! `CommandBuilder::env_clear` starts the child with nothing inherited. Only
//! [`ENV_ALLOWLIST`] names are copied from Skarn's environment, and a name
//! that looks like a credential (`*_API_KEY`, `*TOKEN*`, `*SECRET*`, ...) is
//! dropped even if it was allowlisted. Gateway keys are never exported to a
//! PTY.
//!
//! # Errors
//!
//! Every failure is a typed [`ProtocolErrorDto`]: `invalid_terminal_size`,
//! `terminal_limit`, `terminal_not_found`, `terminal_cwd_unavailable`,

#[cfg(any(windows, unix))]
use skarn_protocol::TerminalOutputDto;
#[cfg(any(windows, unix))]
use std::{
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Instant,
};

mod batcher;
mod env;
#[cfg(not(any(windows, unix)))]
mod platform_stub;
#[cfg(unix)]
mod platform_unix;
#[cfg(windows)]
mod platform_windows;
#[cfg(test)]
mod tests;

use skarn_protocol::{FrontendEvent, ProtocolErrorDto};
use std::{path::Path, sync::Arc, time::Duration};

pub(crate) use batcher::OutputBatcher;
pub(crate) use env::allowed_environment;

#[cfg(not(any(windows, unix)))]
pub(crate) use platform_stub::TerminalManager;
#[cfg(unix)]
pub(crate) use platform_unix::TerminalManager;
#[cfg(windows)]
pub(crate) use platform_windows::TerminalManager;

/// Hard cap on concurrent sessions (the wire's `terminal_limit`).
pub(crate) const MAX_TERMINAL_SESSIONS: usize = 8;
/// Largest `data` string one `TerminalOutput` event may carry.
pub(crate) const MAX_OUTPUT_BATCH_BYTES: usize = 8 * 1024;
/// Largest byte buffer one session may hold before the oldest output drops.
pub(crate) const MAX_OUTPUT_PENDING_BYTES: usize = 64 * 1024;
/// How often pending output is flushed while the reader is idle.
pub(crate) const OUTPUT_FLUSH_INTERVAL: Duration = Duration::from_millis(16);
/// Largest `TerminalInput.data` accepted in one command.
pub(crate) const MAX_INPUT_BYTES: usize = 64 * 1024;
/// How long `close`/`close_all` wait for a killed tree to be reaped before
/// returning. The kill is already issued at that point; the wait only makes
/// `close` a proof of teardown instead of a signal.
pub(crate) const CLOSE_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
/// ConPTY size bounds (a zero would make the console invalid).
pub(crate) const MIN_TERMINAL_COLS: u16 = 1;
pub(crate) const MAX_TERMINAL_COLS: u16 = 1000;
pub(crate) const MIN_TERMINAL_ROWS: u16 = 1;
pub(crate) const MAX_TERMINAL_ROWS: u16 = 1000;

/// Emitted in place of dropped output so the user knows the stream has a gap.
pub(crate) const TRUNCATION_MARKER: &str = "\r\n[output truncated]\r\n";

/// Where a session sends its events. Production wraps `EventLog::record`;
/// tests collect into a vector.
pub(crate) type Emit = Arc<dyn Fn(FrontendEvent) + Send + Sync>;

fn invalid_size() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "invalid_terminal_size".into(),
        message: format!(
            "Terminal size must be between {MIN_TERMINAL_COLS} and {MAX_TERMINAL_COLS} columns \
             and {MIN_TERMINAL_ROWS} and {MAX_TERMINAL_ROWS} rows."
        ),
        retryable: false,
        ..Default::default()
    }
}

fn validate_size(cols: u16, rows: u16) -> Result<(), ProtocolErrorDto> {
    if !(MIN_TERMINAL_COLS..=MAX_TERMINAL_COLS).contains(&cols)
        || !(MIN_TERMINAL_ROWS..=MAX_TERMINAL_ROWS).contains(&rows)
    {
        return Err(invalid_size());
    }
    Ok(())
}

fn not_found(terminal_id: &str) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "terminal_not_found".into(),
        message: format!("Terminal {terminal_id} is not open."),
        retryable: false,
        ..Default::default()
    }
}

fn limit_reached(max: usize) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "terminal_limit".into(),
        message: format!("At most {max} terminals can be open at once. Close one and try again."),
        retryable: false,
        ..Default::default()
    }
}

fn workspace_changed() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "terminal_workspace_changed".into(),
        message: "The active workspace changed while starting the terminal. Try again.".into(),
        retryable: true,
        ..Default::default()
    }
}

/// Resolve the default cwd for a terminal launched without an open project
/// folder (`No project` mode): user's home directory, falling back to current
/// directory, then temp directory. Cross-platform on Windows and Unix.
pub(crate) fn default_terminal_cwd() -> std::path::PathBuf {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let drive = std::env::var_os("HOMEDRIVE")?;
            let path = std::env::var_os("HOMEPATH")?;
            let mut combined = drive;
            combined.push(path);
            Some(std::path::PathBuf::from(combined))
        });
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);

    if let Some(dir) = home.filter(|p| p.is_dir()) {
        return dir;
    }
    if let Ok(cur) = std::env::current_dir() {
        if cur.is_dir() {
            return cur;
        }
    }
    std::env::temp_dir()
}

/// Canonicalize the workspace root a session must start in.
///
/// The terminal wire carries no path, so this is the only cwd a session can
/// get. A root that is gone (workspace closed mid-flight) or not a directory
/// is a typed refusal, never a fallback to the process cwd.
pub(crate) fn workspace_cwd(root: &Path) -> Result<std::path::PathBuf, ProtocolErrorDto> {
    let canonical = std::fs::canonicalize(root).map_err(|error| ProtocolErrorDto {
        code: "terminal_cwd_unavailable".into(),
        message: format!("The workspace folder is not available for a terminal: {error}"),
        retryable: false,
        ..Default::default()
    })?;
    let clean = skarn_fs::strip_verbatim_path(&canonical);
    if !clean.is_dir() {
        return Err(ProtocolErrorDto {
            code: "terminal_cwd_unavailable".into(),
            message: "The workspace root is not a directory.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(clean)
}

#[cfg(any(windows, unix))]
fn emit_chunks(emit: &Emit, terminal_id: &str, chunks: Vec<String>) {
    for chunk in chunks {
        emit(FrontendEvent::TerminalOutput(TerminalOutputDto {
            terminal_id: terminal_id.to_string(),
            data: chunk,
        }));
    }
}

#[cfg(any(windows, unix))]
fn flush_pending(pending: &Mutex<OutputBatcher>, emit: &Emit, terminal_id: &str) {
    let chunks = pending
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .flush(Instant::now());
    emit_chunks(emit, terminal_id, chunks);
}

#[cfg(any(windows, unix))]
fn read_output(
    mut reader: Box<dyn Read + Send>,
    terminal_id: String,
    emit: Emit,
    pending: Arc<Mutex<OutputBatcher>>,
    stop: Arc<AtomicBool>,
    reader_done: Arc<AtomicBool>,
) {
    let mut buffer = [0u8; 8192];
    loop {
        #[cfg(unix)]
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            // Keep draining ConPTY while ClosePseudoConsole flushes its output.
            // Otherwise a full pipe can block the master handle's destructor.
            Ok(_) if stop.load(Ordering::SeqCst) => continue,
            Ok(read) => {
                let chunks = {
                    let mut batcher = pending.lock().unwrap_or_else(|poison| poison.into_inner());
                    batcher.push(&buffer[..read], Instant::now())
                };
                emit_chunks(&emit, &terminal_id, chunks);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    flush_pending(&pending, &emit, &terminal_id);
    reader_done.store(true, Ordering::SeqCst);
}
