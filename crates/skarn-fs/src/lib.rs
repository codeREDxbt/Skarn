//! Skarn FS — file tree, fuzzy finder, search.
//!
//! Responsibility (PLAN.md §5): file tree traversal (with `.gitignore`
//! support via the `ignore` crate), fuzzy find, search-in-files.
//!
//! Module layout (fixed by the orchestrator before Phase 2's parallel
//! subagents; `mod` declarations in this file are owned by the orchestrator):
//! - `tree` (Phase 2b) — directory walking → `FileTreeNode`.
//! - `fuzzy` (Phase 2c) — `nucleo-matcher` fuzzy matching.

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub mod fuzzy;
pub mod search;
pub mod tree;

/// Strip Windows extended-length verbatim prefixes (`\\?\` / `\\?\UNC\`) and
/// forward-slash equivalents (`//?/` / `//?/UNC/`) at display and API boundaries.
///
/// Normal Windows (`C:\foo`, `\\server\share`) and POSIX (`/home/user/repo`)
/// paths are returned borrowed without allocation.
pub fn strip_verbatim_prefix(raw: &str) -> Cow<'_, str> {
    if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        return Cow::Owned(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw
        .strip_prefix("//?/UNC/")
        .or_else(|| raw.strip_prefix("//?/unc/"))
    {
        return Cow::Owned(format!("//{rest}"));
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        return Cow::Borrowed(rest);
    }
    if let Some(rest) = raw.strip_prefix("//?/") {
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(raw)
}

/// Return `path` with any Windows verbatim prefix (`\\?\` / `\\?\UNC\`) removed.
pub fn strip_verbatim_path(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    let stripped = strip_verbatim_prefix(&raw);
    PathBuf::from(stripped.as_ref())
}

/// Render a filesystem path safely for system prompts, DTOs, logs, and UI text
/// with Windows verbatim prefixes stripped.
pub fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    strip_verbatim_prefix(&raw).into_owned()
}

/// Remove embedded Windows verbatim prefixes (`\\?\UNC\` -> `\\`, `\\?\` -> ``,
/// plus forward-slash equivalents) from arbitrary text such as tool outputs or
/// error messages so verbatim paths never leak to LLM replies or UI tooltips.
pub fn scrub_verbatim_prefixes(text: &str) -> String {
    if !text.contains(r"\\?\") && !text.contains("//?/") {
        return text.to_owned();
    }
    text.replace(r"\\?\UNC\", r"\\")
        .replace(r"\\?\unc\", r"\\")
        .replace("//?/UNC/", "//")
        .replace("//?/unc/", "//")
        .replace(r"\\?\", "")
        .replace("//?/", "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_verbatim_prefix_handles_windows_unc_and_posix_paths() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\foo\bar"), r"C:\foo\bar");
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share\repo"),
            r"\\server\share\repo"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\unc\fileserver\team\proj"),
            r"\\fileserver\team\proj"
        );
        assert_eq!(strip_verbatim_prefix("//?/C:/foo/bar"), "C:/foo/bar");
        assert_eq!(
            strip_verbatim_prefix("//?/UNC/server/share/repo"),
            "//server/share/repo"
        );
        assert_eq!(strip_verbatim_prefix(r"C:\normal\path"), r"C:\normal\path");
        assert_eq!(
            strip_verbatim_prefix(r"\\server\share\path"),
            r"\\server\share\path"
        );
        assert_eq!(
            strip_verbatim_prefix("/usr/local/src/skarn"),
            "/usr/local/src/skarn"
        );
        assert_eq!(
            strip_verbatim_prefix("relative/path.rs"),
            "relative/path.rs"
        );

        assert_eq!(
            display_path(Path::new(r"\\?\E:\Projects\Skarn")),
            r"E:\Projects\Skarn"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\nas\code\skarn")),
            r"\\nas\code\skarn"
        );
        assert_eq!(
            strip_verbatim_path(Path::new(r"\\?\D:\work")),
            PathBuf::from(r"D:\work")
        );
        assert_eq!(
            strip_verbatim_path(Path::new("/home/dev/skarn")),
            PathBuf::from("/home/dev/skarn")
        );
        assert_eq!(
            scrub_verbatim_prefixes(r"Read \\?\C:\repo\a.rs and \\?\UNC\srv\sh\b.rs"),
            r"Read C:\repo\a.rs and \\srv\sh\b.rs"
        );
        assert_eq!(
            scrub_verbatim_prefixes("/home/dev/repo/a.rs"),
            "/home/dev/repo/a.rs"
        );
    }
}
