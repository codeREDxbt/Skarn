use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// -----------------------------------------------------------------------------
// Query / results types
// -----------------------------------------------------------------------------

/// Identity of one search request, used to drop stale results (a second
/// `Enter` before the first search's worker replies). Generated from a
/// process-wide counter — no `uuid` dependency needed in this crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SearchId(u64);

impl SearchId {
    /// A fresh, never-before-returned id.
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        SearchId(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// The raw counter value (debugging, logging).
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

/// A cooperative cancellation flag shared with a running search.
///
/// Clone it cheaply and cancel from any thread: the built-in scanner checks
/// per line, and the `rg` path kills the child process from a watchdog
/// thread (a blocked stdout read would otherwise never see the flag).
#[derive(Clone, Debug, Default)]
pub struct SearchCancel {
    cancelled: Arc<AtomicBool>,
}

impl SearchCancel {
    /// A fresh, uncancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Request cancellation. Idempotent and safe from any thread.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// A guard that cancels this token when dropped (for `spawn_blocking`
    /// request lifetimes where the caller may simply drop the task).
    pub fn guard(&self) -> SearchCancelGuard {
        SearchCancelGuard(self.clone())
    }
}

/// Cancels its [`SearchCancel`] token on drop.
#[derive(Debug)]
pub struct SearchCancelGuard(SearchCancel);

impl Drop for SearchCancelGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Owns one interactive search's slot on a root. Dropping it releases the
/// slot and cancels the token, so an abandoned search stops even when its
/// worker never returns.
#[derive(Debug)]
pub struct SearchGuard {
    root: PathBuf,
    cancel: SearchCancel,
}

impl SearchGuard {
    /// Whether this search has been superseded or cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// The cooperative token to hand to the cancellable engine.
    pub fn cancel_token(&self) -> &SearchCancel {
        &self.cancel
    }
}

impl Drop for SearchGuard {
    fn drop(&mut self) {
        end_interactive(&self.root, &self.cancel);
        self.cancel.cancel();
    }
}

/// The per-root "latest interactive search wins" slots. A new interactive
/// search on the same root cancels the running one and takes its place; the
/// entry is removed when that search returns. Isolated searches (agent tools,
/// workflows) never register here, so they cannot cancel each other.
fn interactive_slots() -> &'static Mutex<std::collections::HashMap<PathBuf, SearchCancel>> {
    static SLOTS: OnceLock<Mutex<std::collections::HashMap<PathBuf, SearchCancel>>> =
        OnceLock::new();
    SLOTS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Register `root` as the running interactive search, cancelling the previous
/// one, and return the guard that owns the new slot.
pub fn start_interactive_search(root: &Path) -> SearchGuard {
    let cancel = SearchCancel::new();
    let mut slots = interactive_slots()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some(previous) = slots.insert(root.to_path_buf(), cancel.clone()) {
        previous.cancel();
    }
    SearchGuard {
        root: root.to_path_buf(),
        cancel,
    }
}

/// Cancel `root`'s running interactive search, if any, without registering a
/// new one.
///
/// The desktop calls this before it takes the workspace mutex: the running
/// scan then stops and releases the mutex, so a newer request is not queued
/// behind a stale one. Returns whether a search was actually cancelled.
pub fn cancel_interactive_search(root: &Path) -> bool {
    let mut slots = interactive_slots()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    match slots.remove(root) {
        Some(running) => {
            running.cancel();
            true
        }
        None => false,
    }
}

/// Remove `root`'s slot if it still points at `token` (a newer search may
/// already have replaced it).
fn end_interactive(root: &Path, token: &SearchCancel) {
    let mut slots = interactive_slots()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if slots
        .get(root)
        .is_some_and(|current| Arc::ptr_eq(&current.cancelled, &token.cancelled))
    {
        slots.remove(root);
    }
}

/// What to search for (UI_SPEC.md §9 query bar: query text plus the
/// `case` and `word` toggles — plain substring, never regex).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    /// The literal substring to find.
    pub pattern: String,
    /// `case` toggle (`Aa`): distinguish upper/lower case.
    pub case_sensitive: bool,
    /// `word` toggle (`\b`): match only at word boundaries.
    pub whole_word: bool,
}

impl SearchQuery {
    /// A case-insensitive, substring query for `pattern`.
    pub fn new(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            case_sensitive: false,
            whole_word: false,
        }
    }

    /// Set the `case` toggle.
    pub fn case_sensitive(mut self, on: bool) -> Self {
        self.case_sensitive = on;
        self
    }

    /// Set the `word` toggle.
    pub fn whole_word(mut self, on: bool) -> Self {
        self.whole_word = on;
        self
    }

    /// Whether the pattern is empty (an empty pattern matches nothing).
    pub fn is_empty(&self) -> bool {
        self.pattern.is_empty()
    }
}

/// One matched substring inside a [`SearchHit::line_text`]: half-open char
/// columns `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchSpan {
    /// First matched char column (0-based).
    pub start: usize,
    /// One past the last matched char column.
    pub end: usize,
}

/// One matching line (ARCHITECTURE.md: "path, line number, line text,
/// match column spans").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// The file the line belongs to.
    pub path: PathBuf,
    /// 1-based line number.
    pub line_number: usize,
    /// The line's text (trailing `\n` / `\r\n` trimmed).
    pub line_text: String,
    /// Every occurrence on the line, left to right.
    pub spans: Vec<MatchSpan>,
}

/// Error type for the search engine.
///
/// Same crate-local shape as [`crate::tree::FsError`]: `skarn-fs` does
/// not depend on `skarn-core` (Cargo.toml is orchestrator-owned), so the
/// variants map one-to-one onto `SkarnError::Io` / `SkarnError::Other`.
#[derive(Debug)]
pub enum SearchError {
    /// A filesystem operation failed (spawning `rg`, reading a file).
    Io(io::Error),
    /// `rg` ran and failed (bad arguments, unreadable root, …).
    Rg(String),
    /// The user's regex pattern did not compile (`.*` toggle is on).
    InvalidPattern(String),
    /// A newer search superseded this one, or the caller cancelled it. The
    /// child process is killed before this is returned.
    Cancelled,
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SearchError::Io(err) => write!(f, "io error: {err}"),
            SearchError::Rg(message) => write!(f, "ripgrep failed: {message}"),
            SearchError::InvalidPattern(message) => {
                write!(f, "invalid regular expression: {message}")
            }
            SearchError::Cancelled => write!(f, "search cancelled"),
        }
    }
}

impl std::error::Error for SearchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SearchError::Io(err) => Some(err),
            SearchError::Rg(_) | SearchError::InvalidPattern(_) | SearchError::Cancelled => None,
        }
    }
}

impl From<io::Error> for SearchError {
    fn from(err: io::Error) -> Self {
        SearchError::Io(err)
    }
}
