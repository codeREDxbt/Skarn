//! The bash tool (ARCHITECTURE.md §17.5) — Phase 5b's file.
//!
//! Shell resolution (Windows: `pwsh` if installed, else `powershell`; Unix:
//! `$SHELL` when executable, else `/bin/bash`, else `/bin/sh`; an explicit
//! `agent.shell` overrides — see [`resolve_shell`]), cwd root-contained,
//! prefix-allowlist auto-run (else the router builds a command card and
//! the loop parks, §17.4), timeout with child kill, stripped environment,
//! stdout+stderr combined and capped.
//!
//! Guards in this file (each has its own test, citing its §):
//! - **Shell & cwd** (§17.5): [`run_bash`] — cwd defaults to the
//!   workspace root and resolves through the §17.2 path guard.
//! - **Timeout** (§17.5): [`DEFAULT_TIMEOUT_SECS`] / [`MAX_TIMEOUT_SECS`];
//!   on timeout the child is killed and the tool result says so.
//! - **Environment** (§17.5): [`build_child_env`] — a fixed *allowlist*
//!   copied from the app process, so the Skarn key and any app secret
//!   structurally cannot reach the child.
//! - **Output** (§17.2/§17.5): 256KB combined, truncated with a notice.
//! - **Stop** (§17.3): [`BashAbortHandle`] — 5c's Stop button kills the
//!   running child (the handle is a kill *signal*; `run_bash` selects on
//!   it and kills the child it owns).

mod classify;
mod classify_rules;
mod exec;
#[cfg(test)]
mod tests;

pub use classify::{classify_bash_command, BashClassification};
pub(crate) use exec::run_bash;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::sync::Notify;

/// §17.5: default per-command timeout.
pub const DEFAULT_TIMEOUT_SECS: u64 = 120;

/// §17.5: max per-command timeout (a larger `timeout_secs` is clamped).
pub const MAX_TIMEOUT_SECS: u64 = 600;

/// §17.5: the only environment variables the child may see. This is an
/// allowlist, not a denylist: anything not here (the Skarn key, app
/// secrets, tokens) is *structurally* absent from the child's environment.
/// The set is what PowerShell/POSIX shells, git, and cargo minimally need.
const ENV_ALLOWLIST: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATHEXT",
    "PATH",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "LANG",
    "TERM",
    // Unix homes/locales/XDG paths (paths and identities, never secrets):
    // git/cargo and POSIX shells need these to find configs and toolchains.
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    // Toolchain locations (paths, not secrets): rustup/cargo proxies resolve
    // the toolchain through these on machines with nonstandard homes (the
    // Phase 5d real-key smoke hit this). CARGO_TARGET_DIR lets a cargo child
    // share the machine's build cache instead of recompiling per workspace.
    "RUSTUP_HOME",
    "CARGO_HOME",
    "RUSTUP_TOOLCHAIN",
    "CARGO_TARGET_DIR",
];

// -----------------------------------------------------------------------------
// The abort handle (§17.3 Stop button)
// -----------------------------------------------------------------------------

/// The 5c loop's kill switch for a running bash child (§17.3: "a Stop
/// button on the streaming bubble aborts immediately, killing any running
/// bash child").
///
/// The handle is a *signal*, not a raw `Child` reference: `run_bash` owns
/// the child and `select!`s on this handle; `kill()` makes the signal
/// sticky for the rest of the turn (a stopped turn must not run further
/// commands). Construct a fresh [`ToolContext`] per agent turn so each
/// turn gets a fresh handle.
#[derive(Clone, Default)]
pub struct BashAbortHandle {
    inner: Arc<AbortInner>,
}

#[derive(Default)]
struct AbortInner {
    killed: AtomicBool,
    notify: Notify,
}

impl BashAbortHandle {
    /// Signal the running bash child (if any) to die, and mark the turn's
    /// handle as killed. Called by 5c when the user presses Stop.
    pub fn kill(&self) {
        self.inner.killed.store(true, Ordering::SeqCst);
        self.inner.notify.notify_waiters();
    }

    /// Whether [`kill`](Self::kill) has been called on this handle.
    pub fn is_killed(&self) -> bool {
        self.inner.killed.load(Ordering::SeqCst)
    }

    /// Resolves when the handle is killed. The `Notified` future is
    /// created *before* checking the flag (the tokio-documented pattern)
    /// so a kill racing the check is never missed.
    async fn wait(&self) {
        loop {
            let notified = self.inner.notify.notified();
            if self.is_killed() {
                return;
            }
            notified.await;
            if self.is_killed() {
                return;
            }
        }
    }
}

// -----------------------------------------------------------------------------
// §17.5 pieces: allowlist
// -----------------------------------------------------------------------------

/// §17.5 allowlist check: read-only commands auto-run without a card.
///
/// Prefix match on the trimmed command, case-insensitive (PowerShell
/// verbs are), with a word boundary — `cargo testx` must NOT match
/// `cargo test`.
///
/// **Simple-command invariant:** the whole command must be *one* simple
/// invocation. Because `run_bash` hands the entire string to PowerShell
/// as `-Command <string>`, any control operator or expansion would let an
/// allowlisted prefix smuggle in arbitrary work (`git status ; Remove-Item
/// …`, `git status | Invoke-Expression …`, `git status $(…)`, `git status
/// & {…}`, newline/redirection/backtick variants, `--%`). Such a command
/// is **not** allowlisted, so the router builds a command card and the
/// user approves it. The rule is deliberately conservative: false
/// negatives (a harmless command needing a card) are fine; false
/// positives (an auto-run disguised as allowlisted) are not.
pub(crate) fn is_allowlisted(command: &str, allowlist: &[String]) -> bool {
    let command = command.trim();
    if !is_simple_command(command) {
        return false;
    }
    allowlist
        .iter()
        .any(|prefix| prefix_matches(command, prefix.trim()))
}

/// Whether `command` is a simple invocation: no statement separator,
/// pipeline, call operator, subexpression/script block, redirection,
/// escape/expansion character, or line break anywhere (§17.5). A prefix
/// match alone is not enough — PowerShell parses the whole `-Command`
/// string, so one allowlisted word plus `;` still runs everything.
fn is_simple_command(command: &str) -> bool {
    // `;` statement separator, `|` pipeline, `&` call/background operator,
    // `(` `)` subexpressions/groups, `{` `}` script blocks, `<` `>`
    // redirection, `` ` `` PowerShell escape, `$` expansion, newline/CR
    // statement breaks. Rejecting them anywhere is conservative on purpose.
    const CONTROL: &[char] = &[
        ';', '|', '&', '(', ')', '{', '}', '<', '>', '`', '$', '\n', '\r',
    ];
    if command.contains(CONTROL) {
        return false;
    }
    // Any other whitespace beyond an ordinary space/tab is a statement
    // break in some parser (U+2028, U+0085, …) — treat it as unsafe.
    if command
        .chars()
        .any(|c| c.is_whitespace() && c != ' ' && c != '\t')
    {
        return false;
    }
    // PowerShell's stop-parsing token (`--%`) hands the rest of the line to
    // the native command verbatim — never auto-run it.
    !command.contains("--%")
}

/// Case-insensitive prefix match with a whitespace/end boundary.
fn prefix_matches(command: &str, prefix: &str) -> bool {
    if prefix.is_empty() || command.len() < prefix.len() || !command.is_char_boundary(prefix.len())
    {
        return false;
    }
    if !command[..prefix.len()].eq_ignore_ascii_case(prefix) {
        return false;
    }
    let rest = &command[prefix.len()..];
    rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')
}
