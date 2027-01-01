//! The LSP client actor (ARCHITECTURE.md §5.1): one tokio task per server,
//! owning the child process, framing stdin/stdout, and routing responses by
//! request id.
//!
//! The actor is a `tokio::select!` loop over its inbox (commands from any
//! number of [`LspClient`] handles) and the server's stdout. Requests get
//! an id from a counter and a slot in a pending table; the matching
//! response resolves the caller's oneshot. Responses with an unknown id are
//! dropped silently (ARCHITECTURE.md §5.5 — stale requests). When the
//! server's stdout closes, the actor emits `ServerStatus::Dead`, fails
//! every pending request, and exits; restarting is the manager's job (§5.6).
//!
//! The handshake (`initialize` → `initialized`) runs before any command is
//! forwarded: commands sit in the unbounded inbox until the server reports
//! ready, so callers can use the client immediately after spawn. Until then
//! a deadline bounds the handshake — a server that never answers `initialize`
//! is declared dead instead of hanging the actor.
//!
//! Tests drive [`LspClient::spawn_io`] over an in-memory duplex (the fake
//! server in [`crate::fake`]) and real fast-exiting children for the crash
//! path — no tower-lsp, per PLAN.md §4.5.

mod actor;
mod handle;
mod process;
#[cfg(test)]
mod tests;

pub use handle::LspClient;
pub use process::spawn_process;

use std::time::Duration;

use serde_json::Value;
use skarn_core::SkarnError;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::Child;
use tokio::sync::oneshot;

/// How long the actor waits for the `initialize` response before declaring
/// the server dead.
pub const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(60);

/// Default deadline for a client request. The actor keeps running, so a
/// server that accepts a request but never answers must not leave the caller
/// parked forever (a caller in the manager's loop would stall document sync).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Reserved request id of the `initialize` handshake.
pub(super) const INITIALIZE_ID: u64 = 0;

/// Lifecycle of one server, as reported to the manager / status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerStatus {
    /// Spawned, awaiting the `initialize` response.
    Starting,
    /// Handshake complete; notifications and requests may flow.
    Ready,
    /// The process exited or the stream broke. The reason is the status
    /// bar / toast text.
    Dead(String),
}

/// Events one client actor emits (consumed by the manager, or by tests).
#[derive(Debug, Clone)]
pub enum ClientEvent {
    Status(ServerStatus),
    /// `textDocument/publishDiagnostics`, verbatim from the server.
    Diagnostics {
        uri: String,
        diagnostics: Vec<lsp_types::Diagnostic>,
    },
    /// A `$/progress` report shaped into status-bar text
    /// (`"rust-analyzer: Indexing 42%"`).
    Progress {
        message: String,
    },
}

/// The streams and process handle of one launched server. Tests construct
/// this by hand over an in-memory duplex; [`LspClient::spawn`] fills it from
/// a real child process.
pub struct LaunchedServer {
    pub reader: Box<dyn AsyncRead + Unpin + Send>,
    pub writer: Box<dyn AsyncWrite + Unpin + Send>,
    /// The child, when there is one; dropped (killed) when the actor exits.
    pub child: Option<Child>,
}

/// Commands the actor understands. The handle's methods are thin wrappers.
pub(super) enum Command {
    Notify {
        method: String,
        params: Value,
    },
    Request {
        method: String,
        params: Value,
        reply: oneshot::Sender<Result<Value, SkarnError>>,
    },
    /// Graceful `shutdown` + `exit`, then make sure the child is gone.
    Shutdown,
}

pub(super) fn dead(name: &str) -> SkarnError {
    SkarnError::Lsp(format!("{name} server is not running"))
}
