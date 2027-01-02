//! Contained workflow run paths, run-id validation, and link rejection.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::RunId;

use super::JournalError;

/// Workspace-relative directory holding every run (ROADMAP.md Phase 8).
pub const JOURNAL_DIR: &str = ".skarn/workflow-runs";
/// Legacy v1 workflow runs directory kept for non-destructive read fallback.
pub const LEGACY_JOURNAL_DIR: &str = ".selora/workflow-runs"; // skarn-v1-migration-compat
/// Primary workspace dot-directory name.
const SKARN_DOT_DIR: &str = ".skarn";
/// Legacy v1 workspace dot-directory name (read-only fallback).
const LEGACY_DOT_DIR: &str = ".selora"; // skarn-v1-migration-compat
/// Subdirectory under the workspace dot-directory holding workflow runs.
const WORKFLOW_RUNS_SUBDIR: &str = "workflow-runs";
/// The journal file inside one run's directory.
pub const JOURNAL_FILE: &str = "journal.jsonl";

/// Longest accepted run id; a UUID is 36 characters.
const MAX_RUN_ID_LEN: usize = 128;

/// The directory of one run: `{workspace}/.skarn/workflow-runs/{run_id}`.
#[must_use]
pub fn run_dir(workspace: &Path, run_id: &RunId) -> PathBuf {
    workspace.join(JOURNAL_DIR).join(run_id.as_str())
}

/// The journal path of one run.
#[must_use]
pub fn journal_path(workspace: &Path, run_id: &RunId) -> PathBuf {
    run_dir(workspace, run_id).join(JOURNAL_FILE)
}

pub(super) fn validate_run_id(run_id: &str) -> Result<(), JournalError> {
    let upper = run_id.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            upper.strip_prefix(prefix).is_some_and(|suffix| {
                suffix.len() == 1 && matches!(suffix.as_bytes()[0], b'1'..=b'9')
            })
        });
    let valid = !run_id.is_empty()
        && !reserved
        && run_id.len() <= MAX_RUN_ID_LEN
        && run_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if valid {
        Ok(())
    } else {
        Err(JournalError::InvalidRunId {
            run_id: run_id.to_owned(),
        })
    }
}

/// Seed `.skarn/.gitignore` with `*` when the workspace has none.
///
/// Best effort: failing the append because an ignore file could not be
/// created would be the wrong trade — the journal itself is the contract.
pub(super) fn ensure_skarn_gitignored(workspace: &Path) {
    let dir = workspace.join(SKARN_DOT_DIR);
    let ignore = dir.join(".gitignore");
    if let Ok(mut file) = OpenOptions::new().write(true).create_new(true).open(ignore) {
        let _ = file.write_all(b"*\n");
    }
}

/// Resolve only beneath the canonical workspace, rejecting symlinks and reparse points.
///
/// Writes (`create == true`) always target `.skarn/workflow-runs`. Reads
/// (`create == false`) check `.skarn/workflow-runs` first and fall back
/// non-destructively to legacy `.selora/workflow-runs` when present. // skarn-v1-migration-compat
pub(crate) fn checked_run_dir(
    workspace: &Path,
    run_id: &RunId,
    create: bool,
) -> Result<PathBuf, JournalError> {
    validate_run_id(run_id.as_str())?;
    let root = fs::canonicalize(workspace).map_err(|source| JournalError::Read {
        path: workspace.to_path_buf(),
        source,
    })?;
    let primary = checked_run_dir_under(&root, SKARN_DOT_DIR, run_id, create)?;
    if create || primary.is_dir() {
        return Ok(primary);
    }
    let legacy_candidate = root
        .join(LEGACY_DOT_DIR)
        .join(WORKFLOW_RUNS_SUBDIR)
        .join(run_id.as_str());
    if fs::symlink_metadata(&legacy_candidate).is_ok() {
        return checked_run_dir_under(&root, LEGACY_DOT_DIR, run_id, false);
    }
    Ok(primary)
}

fn checked_run_dir_under(
    root: &Path,
    dot_dir: &str,
    run_id: &RunId,
    create: bool,
) -> Result<PathBuf, JournalError> {
    let mut dir = root.to_path_buf();
    let segments = [dot_dir, WORKFLOW_RUNS_SUBDIR, run_id.as_str()];
    for name in segments {
        dir.push(name);
        if create {
            match fs::symlink_metadata(&dir) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    create_dir_private(&dir).map_err(|source| JournalError::CreateDir {
                        path: dir.clone(),
                        source,
                    })?;
                }
                Err(source) => return Err(JournalError::Read { path: dir, source }),
            }
        }
        match fs::symlink_metadata(&dir) {
            Ok(meta) => {
                if is_link(&meta)
                    || !meta.is_dir()
                    || !fs::canonicalize(&dir)
                        .map_err(|source| JournalError::Read {
                            path: dir.clone(),
                            source,
                        })?
                        .starts_with(root)
                {
                    return Err(JournalError::Unsafe(format!(
                        "untrusted directory {}",
                        strip_verbatim_display(&dir)
                    )));
                }
            }
            Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(JournalError::Read { path: dir, source }),
        }
    }
    Ok(dir)
}

fn create_dir_private(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(dir)
    }
}

fn strip_verbatim_display(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw
        .strip_prefix(r"\\?\")
        .filter(|r| {
            r.len() >= 4
                && r.as_bytes()[..3].eq_ignore_ascii_case(b"unc")
                && r.as_bytes()[3] == b'\\'
        })
        .map(|r| &r[4..])
    {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = raw
        .strip_prefix("//?/")
        .filter(|r| {
            r.len() >= 4
                && r.as_bytes()[..3].eq_ignore_ascii_case(b"unc")
                && r.as_bytes()[3] == b'/'
        })
        .map(|r| &r[4..])
    {
        return format!("//{rest}");
    }
    if let Some(rest) = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
    {
        return rest.to_owned();
    }
    raw.into_owned()
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

pub(crate) fn check_file(path: &Path) -> Result<(), JournalError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_link(&meta) || !meta.is_file() => Err(JournalError::Unsafe(format!(
            "untrusted file {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(JournalError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}
