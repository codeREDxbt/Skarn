use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::chat_types::ToolResult;

use super::diff::unified_diff;
use super::paths::{
    canonical_root, path_or_policy_error, reject_secret, rel_display, resolve_rooted, same_path,
};
use super::read::MAX_READ_BYTES;

// -----------------------------------------------------------------------------
// Write tools (§17.1 / §17.4 — planned, then applied on approval)
// -----------------------------------------------------------------------------

/// Compare-and-swap precondition captured at tool planning time to eliminate
/// TOCTOU drift between approval card creation and disk apply.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExpectedFilePrecondition {
    pub existed: bool,
    pub sha256: Option<String>,
}

/// Result of a CAS filesystem mutation, returning both the model-visible tool
/// result and the exact before/after bytes for [`skarn_decision::TurnCheckpointStore`].
#[derive(Clone, Debug)]
pub(crate) struct CasMutationResult {
    pub tool_result: ToolResult,
    pub file_change: Option<skarn_decision::TurnFileChange>,
}

/// Exact-match replacement parameters for [`apply_edit_cas`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct EditRequest<'a> {
    pub path: &'a str,
    pub old_str: &'a str,
    pub new_str: &'a str,
    pub replace_all: bool,
}

fn read_bounded_for_cas(resolved: &Path, label: &str) -> Result<Option<Vec<u8>>, String> {
    let meta = match std::fs::metadata(resolved) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot read `{label}`: {err}")),
    };
    if meta.len() > MAX_READ_BYTES {
        return Err(format!(
            "`{label}` is {} bytes — over the 4MB cap",
            meta.len()
        ));
    }
    match std::fs::read(resolved) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read `{label}`: {err}")),
    }
}

pub(crate) fn capture_file_precondition(
    resolved: &Path,
) -> Result<ExpectedFilePrecondition, String> {
    let label = skarn_fs::display_path(resolved);
    match read_bounded_for_cas(resolved, &label)? {
        Some(bytes) => Ok(ExpectedFilePrecondition {
            existed: true,
            sha256: Some(skarn_decision::sha256_bytes(&bytes)),
        }),
        None => Ok(ExpectedFilePrecondition {
            existed: false,
            sha256: None,
        }),
    }
}

fn verify_cas_precondition(
    resolved: &Path,
    rel: &str,
    expected: Option<&ExpectedFilePrecondition>,
) -> Result<Option<Vec<u8>>, String> {
    let live = read_bounded_for_cas(resolved, rel)?;
    if let Some(exp) = expected {
        match (&live, exp.existed) {
            (Some(bytes), true) => {
                let live_sha = skarn_decision::sha256_bytes(bytes);
                if exp.sha256.as_deref() != Some(live_sha.as_str()) {
                    return Err(format!(
                        "`{rel}` changed on disk after planning/approval (SHA-256 mismatch) — aborting CAS mutation"
                    ));
                }
            }
            (Some(_), false) => {
                return Err(format!(
                    "`{rel}` was created on disk after planning/approval — aborting CAS mutation"
                ));
            }
            (None, true) => {
                return Err(format!(
                    "`{rel}` was deleted from disk after planning/approval — aborting CAS mutation"
                ));
            }
            (None, false) => {}
        }
    }
    Ok(live)
}

/// Plan a `write_file(path, content)`: resolve the path (§17.2), refuse
/// oversize content and directories, read the current bytes for the diff,
/// and build the unified diff (create = all additions). The router turns
/// the `(rel_path, diff)` into `ApprovalCard::Diff`; nothing is written.
pub(crate) fn plan_write(
    root: &Path,
    path: &str,
    content: &str,
) -> Result<(String, String), String> {
    let resolved = resolve_rooted(root, path)?;
    reject_secret(root, &resolved)?;
    if same_path(&resolved, &canonical_root(root)) {
        return Err("refusing to operate on the workspace root itself".to_owned());
    }
    if resolved.is_dir() {
        return Err(format!(
            "`{}` is a directory; write_file writes files",
            rel_display(root, &resolved)
        ));
    }
    // §17.2 bounded I/O (write side of the cap): an approved write may not
    // exceed 4MB.
    if content.len() as u64 > MAX_READ_BYTES {
        return Err(format!(
            "content is {} bytes — over the 4MB write cap",
            content.len()
        ));
    }
    let rel = rel_display(root, &resolved);
    let old = match std::fs::metadata(&resolved) {
        Ok(meta) if meta.is_file() => {
            if meta.len() > MAX_READ_BYTES {
                return Err(format!(
                    "`{}` is {} bytes — over the 4MB cap, cannot build a diff for it",
                    rel_display(root, &resolved),
                    meta.len()
                ));
            }
            String::from_utf8_lossy(&std::fs::read(&resolved).map_err(|e| e.to_string())?)
                .into_owned()
        }
        _ => String::new(), // create (or a dangling symlink, which the write replaces)
    };
    // An empty `content` is a full-file delete, not a write. Refuse it when
    // the target holds bytes: the agent's own `delete_file` (and its card) is
    // the explicit path for that, so a malformed/empty tool argument can
    // never silently truncate a file the user is looking at.
    if content.is_empty() && !old.is_empty() {
        return Err(format!(
            "refusing to replace non-empty `{rel}` with empty content — pass the file's full new content, or use `delete_file` to delete it"
        ));
    }
    let diff = unified_diff(&rel, &old, content);
    Ok((rel, diff))
}

/// Plan an `edit_file(path, old_str, new_str, replace_all?)`: resolve the
/// path (§17.2), read the current bytes, and validate the match
/// (§17.1 "exact-match string replace"): not found, ambiguous without
/// `replace_all`, and no-op are all model-visible errors. Returns the
/// `(rel_path, diff)` for the approval card; nothing is written.
pub(crate) fn plan_edit(
    root: &Path,
    path: &str,
    old_str: &str,
    new_str: &str,
    replace_all: bool,
) -> Result<(String, String), String> {
    let resolved = resolve_rooted(root, path)?;
    reject_secret(root, &resolved)?;
    if same_path(&resolved, &canonical_root(root)) {
        return Err("refusing to operate on the workspace root itself".to_owned());
    }
    if !resolved.is_file() {
        return Err(format!(
            "`{}` is not an existing file",
            rel_display(root, &resolved)
        ));
    }
    if old_str.is_empty() {
        return Err("old_str must not be empty".to_owned());
    }
    if old_str == new_str {
        return Err("old_str and new_str are identical — the edit would change nothing".to_owned());
    }
    let meta = std::fs::metadata(&resolved).map_err(|e| e.to_string())?;
    if meta.len() > MAX_READ_BYTES {
        return Err(format!(
            "`{}` is {} bytes — over the 4MB cap",
            rel_display(root, &resolved),
            meta.len()
        ));
    }
    let bytes = std::fs::read(&resolved).map_err(|e| e.to_string())?;
    let old = std::str::from_utf8(&bytes)
        .map_err(|_| {
            format!(
                "`{}` is not valid UTF-8 — refusing to edit to avoid corrupting binary/non-UTF-8 bytes",
                rel_display(root, &resolved)
            )
        })?
        .to_owned();

    let occurrences = old.matches(old_str).count();
    match occurrences {
        0 => {
            return Err(format!(
                "old_str not found in `{}` — copy it exactly from the file (read_file first)",
                rel_display(root, &resolved)
            ))
        }
        n if n > 1 && !replace_all => {
            return Err(format!(
                "old_str occurs {n} times in `{}` — add surrounding context to make it unique, or pass replace_all: true",
                rel_display(root, &resolved)
            ))
        }
        _ => {}
    }

    let new_content = if replace_all {
        old.replace(old_str, new_str)
    } else {
        old.replacen(old_str, new_str, 1)
    };
    if new_content.len() as u64 > MAX_READ_BYTES {
        return Err(format!(
            "edited content is {} bytes — over the 4MB write cap",
            new_content.len()
        ));
    }
    let rel = rel_display(root, &resolved);
    let diff = unified_diff(&rel, &old, &new_content);
    Ok((rel, diff))
}

/// Apply an **approved** `write_file` (§17.4): delegates to [`apply_write_cas`].
#[cfg(test)]
pub(crate) fn apply_write(root: &Path, id: &str, path: &str, content: &str) -> ToolResult {
    apply_write_cas(root, id, path, content, None, true).tool_result
}

/// CAS-protected `write_file` apply: validates `expected` (when supplied),
/// writes atomically via `.skarn-tmp-*` sibling + rename, and returns before/after
/// bytes for `TurnCheckpointStore`.
pub(crate) fn apply_write_cas(
    root: &Path,
    id: &str,
    path: &str,
    content: &str,
    expected: Option<&ExpectedFilePrecondition>,
    write_backup: bool,
) -> CasMutationResult {
    if let Err(e) = plan_write(root, path, content) {
        return CasMutationResult {
            tool_result: path_or_policy_error(id, e),
            file_change: None,
        };
    }
    let resolved = match resolve_rooted(root, path) {
        Ok(p) => p,
        Err(e) => {
            return CasMutationResult {
                tool_result: path_or_policy_error(id, e),
                file_change: None,
            }
        }
    };
    let rel = rel_display(root, &resolved);
    let before_bytes = match verify_cas_precondition(&resolved, &rel, expected) {
        Ok(bytes) => bytes,
        Err(e) => {
            return CasMutationResult {
                tool_result: ToolResult::error(id, e),
                file_change: None,
            }
        }
    };
    match write_atomic_with_backup(&resolved, content, write_backup) {
        Ok(backup) => CasMutationResult {
            tool_result: ToolResult {
                id: id.to_owned(),
                ok: true,
                content: match backup {
                    Some(backup) => format!(
                        "wrote {} bytes to `{rel}` (previous content saved to `{}`)",
                        content.len(),
                        rel_display(root, &backup)
                    ),
                    None => format!("wrote {} bytes to `{rel}`", content.len()),
                },
                policy_blocked: false,
            },
            file_change: Some(skarn_decision::TurnFileChange {
                rel_path: rel,
                before_bytes,
                after_bytes: Some(content.as_bytes().to_vec()),
            }),
        },
        Err(e) => CasMutationResult {
            tool_result: ToolResult::error(id, format!("write to `{rel}` failed: {e}")),
            file_change: None,
        },
    }
}

/// Apply an **approved** `edit_file` (§17.4): delegates to [`apply_edit_cas`].
#[cfg(test)]
pub(crate) fn apply_edit(
    root: &Path,
    id: &str,
    path: &str,
    old_str: &str,
    new_str: &str,
    replace_all: bool,
) -> ToolResult {
    apply_edit_cas(
        root,
        id,
        EditRequest {
            path,
            old_str,
            new_str,
            replace_all,
        },
        None,
        true,
    )
    .tool_result
}

/// CAS-protected `edit_file` apply: validates `expected` SHA-256 (when supplied)
/// and `old_str` uniqueness, writes atomically via `.skarn-tmp-*` sibling + rename,
/// and returns before/after bytes for `TurnCheckpointStore`.
pub(crate) fn apply_edit_cas(
    root: &Path,
    id: &str,
    edit: EditRequest<'_>,
    expected: Option<&ExpectedFilePrecondition>,
    write_backup: bool,
) -> CasMutationResult {
    let EditRequest {
        path,
        old_str,
        new_str,
        replace_all,
    } = edit;
    let resolved = match resolve_rooted(root, path) {
        Ok(p) => p,
        Err(e) => {
            return CasMutationResult {
                tool_result: path_or_policy_error(id, e),
                file_change: None,
            }
        }
    };
    if let Err(e) = reject_secret(root, &resolved) {
        return CasMutationResult {
            tool_result: path_or_policy_error(id, e),
            file_change: None,
        };
    }
    if old_str.is_empty() {
        return CasMutationResult {
            tool_result: ToolResult::error(id, "old_str must not be empty"),
            file_change: None,
        };
    }
    if old_str == new_str {
        return CasMutationResult {
            tool_result: ToolResult::error(
                id,
                "old_str and new_str are identical — the edit would change nothing",
            ),
            file_change: None,
        };
    }
    let rel = rel_display(root, &resolved);
    if !resolved.is_file() {
        return CasMutationResult {
            tool_result: ToolResult::error(id, format!("`{rel}` is not an existing file")),
            file_change: None,
        };
    }
    let before_bytes = match verify_cas_precondition(&resolved, &rel, expected) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            return CasMutationResult {
                tool_result: ToolResult::error(id, format!("`{rel}` does not exist")),
                file_change: None,
            }
        }
        Err(e) => {
            return CasMutationResult {
                tool_result: ToolResult::error(id, e),
                file_change: None,
            }
        }
    };
    let old = match std::str::from_utf8(&before_bytes) {
        Ok(s) => s,
        Err(_) => {
            return CasMutationResult {
                tool_result: ToolResult::error(
                    id,
                    format!(
                        "`{rel}` is not valid UTF-8 — refusing to edit to avoid corrupting binary/non-UTF-8 bytes"
                    ),
                ),
                file_change: None,
            }
        }
    };
    let occurrences = old.matches(old_str).count();
    if occurrences == 0 {
        return CasMutationResult {
            tool_result: ToolResult::error(
                id,
                format!(
                    "`{rel}` changed since the edit was approved — old_str no longer matches; re-request the edit"
                ),
            ),
            file_change: None,
        };
    }
    if occurrences > 1 && !replace_all {
        return CasMutationResult {
            tool_result: ToolResult::error(
                id,
                format!(
                    "`{rel}` changed since the edit was approved — old_str is now ambiguous; re-request the edit"
                ),
            ),
            file_change: None,
        };
    }
    let new_content = if replace_all {
        old.replace(old_str, new_str)
    } else {
        old.replacen(old_str, new_str, 1)
    };
    if new_content.len() as u64 > MAX_READ_BYTES {
        return CasMutationResult {
            tool_result: ToolResult::error(
                id,
                format!(
                    "edited content is {} bytes — over the 4MB write cap",
                    new_content.len()
                ),
            ),
            file_change: None,
        };
    }
    match write_atomic_with_backup(&resolved, &new_content, write_backup) {
        Ok(backup) => CasMutationResult {
            tool_result: ToolResult {
                id: id.to_owned(),
                ok: true,
                content: match backup {
                    Some(backup) => format!(
                        "edited `{rel}` ({occurrences} replacement(s); previous content saved to `{}`)",
                        rel_display(root, &backup)
                    ),
                    None => format!("edited `{rel}` ({occurrences} replacement(s))"),
                },
                policy_blocked: false,
            },
            file_change: Some(skarn_decision::TurnFileChange {
                rel_path: rel,
                before_bytes: Some(before_bytes),
                after_bytes: Some(new_content.as_bytes().to_vec()),
            }),
        },
        Err(e) => CasMutationResult {
            tool_result: ToolResult::error(id, format!("edit of `{rel}` failed: {e}")),
            file_change: None,
        },
    }
}

/// Apply an **approved** `delete_file` (§17.4): delegates to [`apply_delete_cas`].
#[cfg(test)]
pub(crate) fn apply_delete(root: &Path, id: &str, path: &str) -> ToolResult {
    apply_delete_cas(root, id, path, None).tool_result
}

/// CAS-protected `delete_file` apply: validates `expected` SHA-256 (when supplied),
/// removes the file, and returns before/after bytes for `TurnCheckpointStore`.
pub(crate) fn apply_delete_cas(
    root: &Path,
    id: &str,
    path: &str,
    expected: Option<&ExpectedFilePrecondition>,
) -> CasMutationResult {
    let resolved = match resolve_rooted(root, path) {
        Ok(p) => p,
        Err(e) => {
            return CasMutationResult {
                tool_result: path_or_policy_error(id, e),
                file_change: None,
            }
        }
    };
    if let Err(e) = reject_secret(root, &resolved) {
        return CasMutationResult {
            tool_result: path_or_policy_error(id, e),
            file_change: None,
        };
    }
    let rel = rel_display(root, &resolved);
    if same_path(&resolved, &canonical_root(root)) {
        return CasMutationResult {
            tool_result: ToolResult::policy_blocked(
                id,
                "refusing to delete the workspace root".to_owned(),
            ),
            file_change: None,
        };
    }
    match std::fs::symlink_metadata(&resolved) {
        Ok(meta) if meta.is_dir() => {
            return CasMutationResult {
                tool_result: ToolResult::error(
                    id,
                    format!("`{rel}` is a directory — delete_file deletes files only"),
                ),
                file_change: None,
            }
        }
        Ok(_) => {}
        Err(e) => {
            return CasMutationResult {
                tool_result: ToolResult::error(id, format!("cannot delete `{rel}`: {e}")),
                file_change: None,
            }
        }
    }
    let before_bytes = match verify_cas_precondition(&resolved, &rel, expected) {
        Ok(bytes) => bytes,
        Err(e) => {
            return CasMutationResult {
                tool_result: ToolResult::error(id, e),
                file_change: None,
            }
        }
    };
    match std::fs::remove_file(&resolved) {
        Ok(()) => CasMutationResult {
            tool_result: ToolResult {
                id: id.to_owned(),
                ok: true,
                content: format!("deleted `{rel}`"),
                policy_blocked: false,
            },
            file_change: Some(skarn_decision::TurnFileChange {
                rel_path: rel,
                before_bytes,
                after_bytes: None,
            }),
        },
        Err(e) => CasMutationResult {
            tool_result: ToolResult::error(id, format!("cannot delete `{rel}`: {e}")),
            file_change: None,
        },
    }
}

/// A unique sibling temp path for `target`:
/// `.<name>.skarn-tmp-<pid>-<seq>`. The process id plus a per-process
/// atomic counter means two concurrent approved writes to the same target
/// never share a temp file (the old deterministic sidecar name made them
/// truncate each other's temp).
pub(super) fn temp_sibling(target: &Path) -> PathBuf {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    target
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{name}.skarn-tmp-{}-{seq}", std::process::id()))
}

/// The one-slot recovery sidecar for `target`: `.<name>.skarn-bak`.
/// Replaced (atomically) on every write, so the file the user was looking at
/// is always available after an approved overwrite.
pub(super) fn backup_sibling(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    target
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".{name}.skarn-bak"))
}

/// Copy the current bytes of `target` to [`backup_sibling`], atomically.
/// Returns `None` when the target does not exist yet (a create has nothing
/// to preserve) or is not a regular file. A backup failure aborts the write:
/// losing the recovery copy is worse than failing the edit.
fn backup_existing(target: &Path) -> std::io::Result<Option<PathBuf>> {
    match std::fs::metadata(target) {
        Ok(meta) if meta.is_file() => {
            let backup = backup_sibling(target);
            let tmp = temp_sibling(&backup);
            if let Err(e) = std::fs::copy(target, &tmp) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            match std::fs::rename(&tmp, &backup) {
                Ok(()) => Ok(Some(backup)),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(e)
                }
            }
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Atomic-ish write: a unique temp file in the target directory, then
/// rename over the target (std's rename replaces an existing file on
/// Windows). Parent directories are created (write_file into a new folder is
/// a create). The temp is created with `create_new` so even a cross-process
/// name clash is an error rather than silently sharing a temp file, and it
/// is removed if writing or renaming fails.
///
/// Before replacing an existing regular file, its current bytes are copied
/// to [`backup_sibling`] (also via temp + rename). Returns the backup path
/// when one was written.
#[cfg(test)]
pub(super) fn write_atomic(target: &Path, content: &str) -> std::io::Result<Option<PathBuf>> {
    write_atomic_with_backup(target, content, true)
}

fn write_atomic_with_backup(
    target: &Path,
    content: &str,
    create_backup: bool,
) -> std::io::Result<Option<PathBuf>> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let backup = if create_backup {
        backup_existing(target)?
    } else {
        None
    };
    let tmp = temp_sibling(target);
    #[cfg(unix)]
    let existing_perms = std::fs::metadata(target).ok().map(|m| m.permissions());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    #[cfg(unix)]
    if let Some(perms) = existing_perms {
        let _ = file.set_permissions(perms);
    }
    if let Err(e) =
        std::io::Write::write_all(&mut file, content.as_bytes()).and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // Windows cannot rename over the target while our temp handle is open.
    drop(file);
    match std::fs::rename(&tmp, target) {
        Ok(()) => Ok(backup),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}
