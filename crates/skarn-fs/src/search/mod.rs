//! Search-in-files (Phase 3c) — ARCHITECTURE.md §10.2, UI_SPEC.md §9.
//!
//! [`search_in_files`] answers "which lines in the workspace contain this
//! text?" with plain substring semantics (UI_SPEC.md §9: the `case` and
//! `word` toggles). [`search_in_files_regex`] answers the same question
//! with the user's regular expression (the panel's `.*` toggle) and emits
//! the same [`SearchHit`] shape. Both engines — literal and regex — use
//! ripgrep when an `rg` binary is on PATH and the built-in scanner otherwise:
//!
//! 1. **ripgrep, when an `rg` binary is on PATH** (ARCHITECTURE.md §10.2:
//!    we shell out because a full grep engine is a big dependency and
//!    the subprocess is ~40 LOC). The same regex source the built-in
//!    engine compiles is handed to `rg`, so literal escaping, the case
//!    toggle and whole-word edges agree on both paths. `--json` gives
//!    line-delimited match records that `rg::parse_rg_line` reduces into
//!    [`SearchHit`]s. `rg` respects `.gitignore` and skips hidden and binary
//!    files natively.
//! 2. **The built-in line scanner** over the `ignore`-crate walker (the
//!    same `hidden` / `git_ignore` / `ignore` configuration as
//!    [`crate::tree::build_tree`]) when `rg` is absent. It streams each
//!    file line by line up to [`MAX_SCANNED_FILE_BYTES`], bounds a single
//!    pathological line by [`MAX_SCANNED_LINE_BYTES`], and stops after
//!    [`MAX_SCANNED_BYTES`] / [`SEARCH_DEADLINE`].
//!
//! Both engines are bounded: [`MAX_HITS`], [`MAX_TOTAL_HIT_BYTES`] and
//! [`MAX_HIT_LINE_CHARS`] cap the result set; [`SEARCH_DEADLINE`] caps the
//! run time; [`SearchCancel`] cancels cooperatively (the `rg` child is
//! killed from a watchdog thread, and `ChildKiller` kills it on any exit or
//! panic). [`search_in_files_interactive`] additionally supersedes the
//! previous interactive search on the same root, so a new query never waits
//! behind a stale monorepo scan.
//!
//! Synchronous and pure like `build_tree`: the app shell calls it off the
//! frame path (`spawn_blocking` + `Effect::Search`, ARCHITECTURE.md §2.2)
//! and delivers the finished `Vec<SearchHit>` to the UI through
//! `AppMessage::SearchResults`.
//!
//! Match positions are **char columns** (not byte offsets): the panel
//! paints highlights from them, and the rg path converts its byte spans
//! via `rg::byte_span_to_char_span`. `line_number` is 1-based, `span` is
//! half-open `[start, end)` over [`SearchHit::line_text`].

mod builtin;
mod engine;
mod json;
mod rg;
mod types;

#[cfg(test)]
mod tests;

use std::time::Duration;

/// Total hits per search cap. A monorepo-wide search for `fn` can produce
/// millions; the panel is not virtualized in Lite, so the engine stops
/// here. (Result streaming is a v2 concern.)
pub const MAX_HITS: usize = 10_000;

/// The longest hit line kept in memory. A minified bundle is one multi-MB
/// line; storing 10k of those would blow the result buffer. Longer lines are
/// truncated to this many **chars** and their out-of-range spans dropped.
pub const MAX_HIT_LINE_CHARS: usize = 4_000;

/// Total bytes of `line_text` the engine keeps across all hits. Together with
/// [`MAX_HITS`] this bounds a result set at ~8 MiB of preview text (or the
/// 4 KiB-per-line cap, whichever is smaller per hit).
pub const MAX_TOTAL_HIT_BYTES: usize = 8 * 1024 * 1024;

/// Bytes the built-in scanner may read in one search before it returns the
/// hits found so far. A 512 MiB read on a cold disk is seconds, not minutes.
pub const MAX_SCANNED_BYTES: u64 = 512 * 1024 * 1024;

/// A single file larger than this is skipped by the built-in scanner. It is
/// almost always a binary blob or a generated artefact; `rg` applies the same
/// policy via its own size heuristics.
pub const MAX_SCANNED_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Wall-clock budget for one search. The engine returns partial results when
/// it expires, so a search can never hold the workspace lock for minutes.
pub const SEARCH_DEADLINE: Duration = Duration::from_secs(30);

/// The longest single line the built-in scanner buffers. This is a
/// memory-safety guard, not a file-size limit: files of any size are
/// streamed to the end. A line over the cap is skipped (the rest of the
/// file is still searched) so a generated one-line file cannot exhaust
/// memory.
pub const MAX_SCANNED_LINE_BYTES: usize = 8 * 1024 * 1024;

/// The longest ripgrep JSON record the subprocess reader buffers. A record
/// embeds its matched line (plus JSON escaping), so this bounds one record
/// while keeping the hit stream and its [`MAX_HITS`] cap.
pub const MAX_RG_RECORD_BYTES: usize = 16 * 1024 * 1024;

pub use engine::{
    search_in_files, search_in_files_cancellable, search_in_files_interactive,
    search_in_files_regex, search_in_files_regex_cancellable, search_in_files_regex_interactive,
};
pub use types::{
    cancel_interactive_search, start_interactive_search, MatchSpan, SearchCancel,
    SearchCancelGuard, SearchError, SearchGuard, SearchHit, SearchId, SearchQuery,
};
