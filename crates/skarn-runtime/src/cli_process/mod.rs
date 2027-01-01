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

use std::time::Duration;

mod discovery;
mod process;
mod sanitize;
mod stdio;
#[cfg(test)]
mod tests;

pub use self::discovery::{
    agy_fallback_paths, agy_fallback_paths_for, build_windows_batch_cmdline, canonical_cwd_path,
    canonical_cwd_string, escape_windows_cmd_arg, find_executable, find_executable_candidate,
    is_runnable_file, is_windows_batch_shim, resolve_override_executable,
    user_local_cli_fallback_paths, user_local_cli_fallback_paths_for, validate_batch_shim_path,
};
pub(crate) use self::process::terminate_pid_tree_sync;
pub use self::process::{run_bounded_cli_probe, BoundedProbeOutput, ManagedChild};
pub use self::sanitize::{looks_like_auth_error, sanitize_diagnostic_text};
pub(crate) use self::stdio::{finish_pipe_task, read_frame, write_cancel_frame};
pub use self::stdio::{
    finish_stderr_drain, parse_jsonrpc_frame, read_bounded_line, spawn_stderr_drain,
    write_json_line, BoundedLine, JsonRpcError, JsonRpcFrame, StderrRing,
};

/// Maximum single NDJSON / JSON-RPC line accepted from a child's stdout (2 MiB).
pub const MAX_STDIO_LINE_BYTES: usize = 2 * 1024 * 1024;

/// Maximum bytes retained in a child's rolling stderr tail ring (16 KiB).
pub const MAX_STDERR_BYTES: usize = 16 * 1024;

/// Maximum bytes included in sanitized diagnostic / error messages.
pub const MAX_DIAGNOSTIC_TEXT: usize = 2_000;

/// Grace period given to a cooperative cancel notification (`session/cancel` or
/// `turn/interrupt`) before escalating to process-tree teardown.
pub const CANCEL_GRACE_WINDOW: Duration = Duration::from_millis(750);

/// Maximum time to wait for the background stderr drain task after exit.
pub(super) const STDERR_DRAIN_GRACE: Duration = Duration::from_millis(500);
