use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use skarn_core::{Position, SkarnError};

use crate::client::{spawn_process, LaunchedServer, ServerStatus, REQUEST_TIMEOUT};
use crate::registry::{LanguageId, LspRegistry, ServerSpec};

/// `didChange` debounce (deliverable 4): a commit's full text is sent this
/// long after the last edit.
pub const DEBOUNCE: Duration = Duration::from_millis(250);

/// First automatic-restart delay; doubles per attempt up to
/// [`MAX_RESTART_DELAY`].
pub const RESTART_BASE_DELAY: Duration = Duration::from_millis(500);

/// Upper bound on one automatic-restart delay.
pub const MAX_RESTART_DELAY: Duration = Duration::from_secs(30);

/// Automatic restarts allowed before the manager gives up and waits for the
/// user (status bar restart). A stable run resets the budget.
pub const MAX_RESTARTS: u32 = 5;

/// A server must stay up this long for its restart budget to reset.
pub const STABLE_AFTER: Duration = Duration::from_secs(60);

/// The repaint seam, identical to `wiring.rs`'s `Notify`.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// How a server is launched: the default spawns the real process; tests
/// inject an in-memory fake (`crate::fake`).
pub type Launcher = Arc<dyn Fn(&ServerSpec) -> Result<LaunchedServer, SkarnError> + Send + Sync>;

/// Requests the main thread sends *to* LSP (the app's `Effect` variants map
/// 1:1 onto these — see the crate docs for the verbatim proposal).
#[derive(Debug)]
pub enum LspEffect {
    /// A document was opened (first paint of a tab). Carries the full text.
    Open { path: PathBuf, text: String },
    /// The buffer changed (the full text of the new revision).
    Change { path: PathBuf, text: String },
    /// The buffer was saved (Ctrl+S).
    Save { path: PathBuf },
    /// The buffer's tab was closed.
    Close { path: PathBuf },
    /// Hover at a position (`Ctrl+K Ctrl+I` / the 600 ms hover hold).
    Hover { path: PathBuf, position: Position },
    /// Go to definition (F12).
    Definition { path: PathBuf, position: Position },
    /// Completions at a position (Ctrl+Space).
    Completion { path: PathBuf, position: Position },
    /// Restart a (dead) server — the status bar button (§5.6).
    Restart(LanguageId),
}

/// The three position requests the manager serves off its main loop.
#[derive(Debug, Clone, Copy)]
pub(super) enum PositionRequest {
    Hover,
    Definition,
    Completion,
}

impl PositionRequest {
    pub(super) fn method(self) -> &'static str {
        match self {
            Self::Hover => "textDocument/hover",
            Self::Definition => "textDocument/definition",
            Self::Completion => "textDocument/completion",
        }
    }
}

/// Messages LSP sends *to* the main thread (the app's `AppMessage` variants
/// map 1:1 onto these). Plain data only: no `lsp-types` types cross this
/// boundary.
#[derive(Debug, Clone)]
pub enum LspEvent {
    /// Server lifecycle for the status bar (and the death toast).
    ServerStatus {
        server: LanguageId,
        status: ServerStatus,
    },
    /// No command could be resolved for a language — the one-time toast
    /// "install it or set the path in settings" (ARCHITECTURE.md §5.3).
    ServerMissing { server: LanguageId },
    /// Fresh diagnostics for a document (the squiggle overlay's input).
    Diagnostics {
        path: PathBuf,
        diagnostics: Vec<LspDiagnostic>,
    },
    /// Hover resolved (content as a plain markdown text block; `None` = the
    /// server had nothing). The requested position rides along so the app
    /// can drop stale results (§5.5).
    Hover {
        path: PathBuf,
        position: Position,
        content: Option<String>,
    },
    /// Definition resolved (possibly into another file).
    Definition {
        path: PathBuf,
        position: Position,
        locations: Vec<LspLocation>,
    },
    /// Completions resolved for a position.
    Completions {
        path: PathBuf,
        position: Position,
        items: Vec<LspCompletionItem>,
    },
    /// A work-done progress line for the status bar center
    /// ("rust-analyzer: Indexing 42%").
    Progress { server: LanguageId, message: String },
}

/// An LSP (line, UTF-16 character) position — the wire coordinate. The
/// editor-side overlay converts it to code-point columns against the line
/// text it already has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LspSeverity {
    Error,
    Warning,
    Information,
    Hint,
}

/// One diagnostic, in app-side coordinates (UI_SPEC.md §3.6).
#[derive(Debug, Clone, PartialEq)]
pub struct LspDiagnostic {
    pub range: LspRange,
    pub severity: LspSeverity,
    pub source: Option<String>,
    pub message: String,
}

/// A definition target: a file plus a UTF-16 range in it.
#[derive(Debug, Clone, PartialEq)]
pub struct LspLocation {
    pub path: PathBuf,
    pub range: LspRange,
}

/// One completion entry (the popup's data).
#[derive(Debug, Clone, PartialEq)]
pub struct LspCompletionItem {
    pub label: String,
    /// Raw LSP `CompletionItemKind` number (the editor maps it to a tag).
    pub kind: Option<i32>,
    pub detail: Option<String>,
    /// The string the server wants sorting by, when it differs from the
    /// label.
    pub sort_text: Option<String>,
}

/// Manager tunables. Defaults match the spec; tests shrink the debounce and
/// inject the in-memory launcher.
#[derive(Clone)]
pub struct LspManagerConfig {
    pub registry: LspRegistry,
    /// The workspace root handed to servers at `initialize`.
    pub root: Option<PathBuf>,
    /// `didChange` hold-off (default [`DEBOUNCE`]).
    pub debounce: Duration,
    /// Deadline for one hover/definition/completion request (default
    /// [`REQUEST_TIMEOUT`]).
    pub request_timeout: Duration,
    /// First automatic-restart delay (default [`RESTART_BASE_DELAY`]).
    pub restart_base: Duration,
    /// Automatic restarts before giving up until the user restarts
    /// (default [`MAX_RESTARTS`]).
    pub max_restarts: u32,
    /// Uptime that resets the restart budget (default [`STABLE_AFTER`]).
    pub stable_after: Duration,
    /// Server launcher (default: real processes).
    pub launcher: Launcher,
}

impl LspManagerConfig {
    pub fn new(registry: LspRegistry) -> Self {
        Self {
            registry,
            root: None,
            debounce: DEBOUNCE,
            request_timeout: REQUEST_TIMEOUT,
            restart_base: RESTART_BASE_DELAY,
            max_restarts: MAX_RESTARTS,
            stable_after: STABLE_AFTER,
            launcher: Arc::new(spawn_process),
        }
    }

    /// The workspace root handed to servers at `initialize`.
    pub fn with_root(mut self, root: Option<PathBuf>) -> Self {
        self.root = root;
        self
    }
}
