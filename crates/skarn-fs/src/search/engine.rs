use std::path::Path;
use std::time::Instant;

use regex::Regex;

use super::builtin::{find_regex_matches, is_word_char, scan_builtin_bounded, search_builtin_with};
use super::rg::{rg_on_path, run_rg, run_rg_source};
use super::types::{start_interactive_search, SearchCancel, SearchError, SearchHit, SearchQuery};
use super::{MAX_SCANNED_BYTES, SEARCH_DEADLINE};

// -----------------------------------------------------------------------------
// search_in_files
// -----------------------------------------------------------------------------

/// Search `root` for `query` (ARCHITECTURE.md §10.2).
///
/// Shells out to `rg` when one is on PATH, otherwise uses the built-in
/// scanner. `.gitignore` is respected and hidden entries are skipped on
/// both paths. An empty pattern returns no hits. Results are capped at
/// [`super::MAX_HITS`], [`super::MAX_TOTAL_HIT_BYTES`], [`SEARCH_DEADLINE`] and
/// [`MAX_SCANNED_BYTES`].
///
/// This entry point is *isolated*: it never cancels another search. Use
/// [`search_in_files_interactive`] for the panel, where a new search must
/// supersede the running one.
pub fn search_in_files(root: &Path, query: &SearchQuery) -> Result<Vec<SearchHit>, SearchError> {
    search_in_files_cancellable(root, query, &SearchCancel::new())
}

/// [`search_in_files`] with an explicit cancellation token.
pub fn search_in_files_cancellable(
    root: &Path,
    query: &SearchQuery,
    cancel: &SearchCancel,
) -> Result<Vec<SearchHit>, SearchError> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    if cancel.is_cancelled() {
        return Err(SearchError::Cancelled);
    }
    let deadline = Instant::now() + SEARCH_DEADLINE;
    if rg_on_path() {
        run_rg(root, &rg_source(query, true), cancel, deadline)
    } else {
        search_builtin_with(root, query, cancel, deadline)
    }
}

/// Interactive (search panel) search: cancels the previous interactive search
/// on the same root before it starts, so a fast typist never waits for a
/// stale monorepo scan.
pub fn search_in_files_interactive(
    root: &Path,
    query: &SearchQuery,
) -> Result<Vec<SearchHit>, SearchError> {
    let guard = start_interactive_search(root);
    search_in_files_cancellable(root, query, guard.cancel_token())
}

/// Interactive variant of [`search_in_files_regex`] (see
/// [`search_in_files_interactive`]).
pub fn search_in_files_regex_interactive(
    root: &Path,
    query: &SearchQuery,
) -> Result<Vec<SearchHit>, SearchError> {
    let guard = start_interactive_search(root);
    search_in_files_regex_cancellable(root, query, guard.cancel_token())
}

// -----------------------------------------------------------------------------
// The regex engine (`.*` toggle)
// -----------------------------------------------------------------------------

/// Search `root` for `query.pattern` read as a regular expression.
///
/// Same contract as [`search_in_files`]: identical [`SearchHit`]s, char
/// columns, the [`super::MAX_HITS`] cap, and the same `.gitignore` / hidden /
/// binary skipping. The pattern is compiled once per query, so an invalid
/// one is [`SearchError::InvalidPattern`] rather than a panic. Matching is
/// line-oriented, so a pattern can never span lines.
pub fn search_in_files_regex(
    root: &Path,
    query: &SearchQuery,
) -> Result<Vec<SearchHit>, SearchError> {
    search_in_files_regex_cancellable(root, query, &SearchCancel::new())
}

/// [`search_in_files_regex`] with an explicit cancellation token.
pub fn search_in_files_regex_cancellable(
    root: &Path,
    query: &SearchQuery,
    cancel: &SearchCancel,
) -> Result<Vec<SearchHit>, SearchError> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    // Validate locally first: an invalid pattern is the same typed error on
    // both engines, and rg must never be the thing that reports the typo.
    let regex = build_regex(query)?;
    if cancel.is_cancelled() {
        return Err(SearchError::Cancelled);
    }
    let deadline = Instant::now() + SEARCH_DEADLINE;
    if rg_on_path() {
        run_rg_source(root, &rg_source(query, false), cancel, deadline)
    } else {
        scan_builtin_bounded(
            root,
            |line| find_regex_matches(line, &regex),
            cancel,
            deadline,
            MAX_SCANNED_BYTES,
        )
    }
}

/// The one regex source both engines use. `literal` escapes the pattern
/// (`regex::escape`) so the literal path keeps substring semantics; regex
/// mode passes the user's pattern through unchanged.
///
/// `(?i)` is the case toggle. Whole-word boundaries use the same per-edge
/// rule as `builtin::find_matches`: add `\b` only when the corresponding pattern
/// edge is a word character, so `@foo`, `C++` and `->` match exactly like
/// the literal engine. (The `regex` crate has no look-around.)
pub(super) fn rg_source(query: &SearchQuery, literal: bool) -> String {
    let pattern = if literal {
        regex::escape(&query.pattern)
    } else {
        query.pattern.clone()
    };
    let mut source = String::new();
    if !query.case_sensitive {
        source.push_str("(?i)");
    }
    if query.whole_word {
        if edge_is_word(query.pattern.chars().next()) {
            source.push_str(r"\b");
        }
        source.push_str("(?:");
        source.push_str(&pattern);
        source.push(')');
        if edge_is_word(query.pattern.chars().last()) {
            source.push_str(r"\b");
        }
    } else {
        source.push_str(&pattern);
    }
    source
}

/// Compile `query` with the shared source. The built-in regex engine uses
/// the result directly; the `rg` path runs the same string.
pub(super) fn build_regex(query: &SearchQuery) -> Result<Regex, SearchError> {
    Regex::new(&rg_source(query, false)).map_err(|err| SearchError::InvalidPattern(err.to_string()))
}

/// Whether a whole-word boundary can apply at this pattern edge. The literal
/// matcher uses the same word definition (`is_word_char`).
fn edge_is_word(edge: Option<char>) -> bool {
    edge.is_some_and(is_word_char)
}
