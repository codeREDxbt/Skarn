//! Work-tree path containment.
//!
//! Every path that reaches a writing git operation (stage, discard, resolve,
//! log filters) passes through [`checked_relative`]. It rejects absolute paths
//! outside the work tree, `..` traversal, Windows drive/UNC prefixes, and any
//! `.git` component; it then canonicalizes the deepest existing ancestor and
//! verifies the result still sits under the canonical work tree, so a symlink
//! cannot be used to reach outside either.
//!
//! Paths are returned in libgit2's form: repo-relative, `/` separators.

use crate::GitError;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Strip the `\\?\` / `\\?\UNC\` extended-length prefix (and forward-slash
/// equivalents) Windows APIs can produce, so user-visible paths and git's
/// workdir compare equal. Non-UTF-8 Unix paths without a prefix are returned
/// untouched.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if let Some(rest) = text
        .strip_prefix(r"\\?\")
        .filter(|r| {
            r.len() >= 4
                && r.as_bytes()[..3].eq_ignore_ascii_case(b"unc")
                && r.as_bytes()[3] == b'\\'
        })
        .map(|r| &r[4..])
    {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text
        .strip_prefix("//?/")
        .filter(|r| {
            r.len() >= 4
                && r.as_bytes()[..3].eq_ignore_ascii_case(b"unc")
                && r.as_bytes()[3] == b'/'
        })
        .map(|r| &r[4..])
    {
        return PathBuf::from(format!("//{rest}"));
    }
    if let Some(rest) = text
        .strip_prefix(r"\\?\")
        .or_else(|| text.strip_prefix("//?/"))
    {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// Repo-relative path with `/` separators (libgit2's path form; a no-op on
/// Unix where `\` is a valid filename character).
pub(crate) fn forward_slashes(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Lenient variant used by the read-only diff helpers: `None` when the path
/// cannot be mapped into the repository.
#[cfg(test)]
pub(crate) fn repo_relative(workdir: &Path, path: &Path) -> Option<PathBuf> {
    checked_relative(workdir, path).ok()
}

/// Map `path` onto a repo-relative path and prove it stays inside the work
/// tree. Absolute paths must live under `workdir`; relative paths are taken as
/// repo-relative but still cleaned (no `..`, no `.git`).
pub(crate) fn checked_relative(workdir: &Path, path: &Path) -> Result<PathBuf, GitError> {
    let original = normalize(path);
    let raw = if original.is_absolute() {
        match relative_to(workdir, &original) {
            Some(rel) => rel,
            None => return Err(escape(path)),
        }
    } else {
        original.clone()
    };
    let clean = clean_relative(&raw, path)?;
    verify_canonical(workdir, &clean, path)?;
    Ok(clean)
}

fn escape(path: &Path) -> GitError {
    GitError::PathEscape {
        path: path.display().to_string(),
    }
}

/// Canonicalize the deepest existing ancestor of an absolute `path` and rejoin
/// any non-existent tail so Windows 8.3 short-path aliases (`RUNNER~1`) and
/// symlinked parent directories compare identically to `workdir`.
fn canonical_prefix(path: &Path) -> PathBuf {
    let plain = normalize(path);
    if !plain.is_absolute() {
        return plain;
    }
    let mut probe = plain.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match fs::canonicalize(&probe) {
            Ok(canon) => {
                let mut resolved = normalize(&canon);
                for part in tail.iter().rev() {
                    resolved.push(part);
                }
                return resolved;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => match probe.file_name() {
                Some(name) => {
                    tail.push(name.to_os_string());
                    if !probe.pop() {
                        return plain;
                    }
                }
                None => return plain,
            },
            Err(_) => return plain,
        }
    }
}

/// Strip a work directory prefix from an absolute path. Windows folds case
/// and both separator styles; the sibling guard ("repo" vs "repository") is
/// the component-count boundary, and the remainder keeps its original case.
/// Falls back to canonicalized existing prefixes when callers pass an alias
/// (such as a Windows 8.3 short path) that differs from git's workdir.
fn relative_to(workdir: &Path, absolute: &Path) -> Option<PathBuf> {
    if let Some(rest) = strip_workdir_components(&normalize(workdir), &normalize(absolute)) {
        return Some(rest);
    }
    strip_workdir_components(&canonical_prefix(workdir), &canonical_prefix(absolute))
}

fn strip_workdir_components(workdir: &Path, absolute: &Path) -> Option<PathBuf> {
    if let Ok(rest) = absolute.strip_prefix(workdir) {
        if !rest.as_os_str().is_empty() {
            return Some(rest.to_path_buf());
        }
        return None;
    }
    if cfg!(windows) {
        let workdir_parts: Vec<_> = workdir.components().collect();
        let absolute_parts: Vec<_> = absolute.components().collect();
        if absolute_parts.len() <= workdir_parts.len() {
            return None;
        }
        let same_prefix = workdir_parts
            .iter()
            .zip(&absolute_parts)
            .all(|(left, right)| {
                left.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
            });
        if same_prefix {
            let rest: PathBuf = absolute_parts[workdir_parts.len()..].iter().collect();
            if !rest.as_os_str().is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

fn is_git_dir_component(part: &std::ffi::OsStr) -> bool {
    let text = part.to_string_lossy();
    let trimmed = if cfg!(windows) {
        text.trim_end_matches(['.', ' '])
    } else {
        text.as_ref()
    };
    trimmed.eq_ignore_ascii_case(".git")
}

fn contains_git_component(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(part) => is_git_dir_component(part),
        _ => false,
    })
}

fn clean_relative(rel: &Path, original: &Path) -> Result<PathBuf, GitError> {
    let mut out = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                if is_git_dir_component(part) {
                    // Never let a caller address the repository metadata:
                    // that is never a user file and a write there is not a
                    // work-tree operation.
                    return Err(escape(original));
                }
                out.push(part);
            }
            Component::CurDir => {}
            // RootDir, Prefix (drive/UNC) and ParentDir are all escapes.
            _ => return Err(escape(original)),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(escape(original));
    }
    Ok(forward_slashes(&out))
}

/// Canonicalize the deepest existing ancestor of `workdir/clean` and require
/// it to stay under the canonical work tree without traversing into `.git` or
/// through a dangling symlink.
fn verify_canonical(workdir: &Path, clean: &Path, original: &Path) -> Result<(), GitError> {
    let workdir_canon = fs::canonicalize(workdir)
        .map(|path| normalize(&path))
        .unwrap_or_else(|_| normalize(workdir));
    let workdir_folded = fold(&workdir_canon);
    let mut probe = workdir_canon.join(clean);
    loop {
        if !is_within(&workdir_folded, &fold(&probe)) {
            // Walked above the work tree without finding an existing entry:
            // the lexical check already passed, so there is nothing to
            // resolve.
            return Ok(());
        }
        match fs::canonicalize(&probe) {
            Ok(canon) => {
                let canon = normalize(&canon);
                if !is_within(&workdir_folded, &fold(&canon)) {
                    return Err(escape(original));
                }
                if let Some(rel) = strip_workdir_components(&workdir_canon, &canon) {
                    if contains_git_component(&rel) {
                        return Err(escape(original));
                    }
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Reject dangling symlinks (whose target may lie outside the
                // work tree or inside `.git` and would be created on write).
                if let Ok(meta) = fs::symlink_metadata(&probe) {
                    if meta.file_type().is_symlink() {
                        return Err(escape(original));
                    }
                }
                match probe.parent() {
                    Some(parent) => probe = parent.to_path_buf(),
                    None => return Ok(()),
                }
            }
            // Fail closed on ELOOP, PermissionDenied, or other metadata errors.
            Err(_) => return Err(escape(original)),
        }
    }
}

fn is_within(base_folded: &str, candidate_folded: &str) -> bool {
    candidate_folded == base_folded
        || candidate_folded
            .strip_prefix(base_folded)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Compare form: forward slashes, no trailing separator, lowercased only on
/// Windows (Unix paths are case-sensitive).
fn fold(path: &Path) -> String {
    let text = normalize(path).to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/').to_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_rejects_parent_and_git_components() {
        assert!(clean_relative(Path::new("../x"), Path::new("../x")).is_err());
        assert!(clean_relative(Path::new("a/../../x"), Path::new("a/../../x")).is_err());
        assert!(clean_relative(Path::new(".git/config"), Path::new(".git/config")).is_err());
        assert!(clean_relative(Path::new("a/.git/hooks/x"), Path::new("a/.git/hooks/x")).is_err());
        assert!(clean_relative(Path::new(""), Path::new("")).is_err());
        // `.` components are harmless; the result is normalized.
        assert_eq!(
            clean_relative(Path::new("./a/./b.txt"), Path::new("./a/./b.txt")).unwrap(),
            PathBuf::from("a/b.txt")
        );
    }

    #[test]
    fn fold_is_case_insensitive_only_on_windows() {
        let folded = fold(Path::new("C:\\Repo\\Src\\A.RS"));
        if cfg!(windows) {
            assert_eq!(folded, "c:/repo/src/a.rs");
        } else {
            assert_eq!(folded, "C:/Repo/Src/A.RS");
        }
    }

    #[test]
    #[cfg(windows)]
    fn aliased_workdir_resolves_in_tree_and_rejects_escapes() {
        let holder = tempfile::tempdir().expect("holder");
        let real_ws = holder.path().join("real-repo");
        let outside = tempfile::tempdir().expect("outside");
        fs::create_dir_all(&real_ws).expect("mkdir");
        fs::write(real_ws.join("a.txt"), "ok").expect("write a");
        fs::write(outside.path().join("secret.txt"), "secret").expect("write secret");

        let alias_ws = holder.path().join("alias-repo");
        let mut cmd = std::process::Command::new("cmd");
        crate::net::apply_no_window(&mut cmd);
        let status = cmd
            .args(["/C", "mklink", "/J"])
            .arg(&alias_ws)
            .arg(&real_ws)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("spawn cmd");
        if !status.status.success() {
            eprintln!("skipping: cannot create junctions on this host");
            return;
        }
        let inner_link = real_ws.join("escape-link");
        let mut inner_cmd = std::process::Command::new("cmd");
        crate::net::apply_no_window(&mut inner_cmd);
        let inner_status = inner_cmd
            .args(["/C", "mklink", "/J"])
            .arg(&inner_link)
            .arg(outside.path())
            .stdin(std::process::Stdio::null())
            .output()
            .expect("spawn cmd");
        if !inner_status.status.success() {
            eprintln!("skipping: cannot create junctions on this host");
            return;
        }

        let canon_ws = normalize(&fs::canonicalize(&real_ws).expect("canonical"));
        assert_eq!(
            checked_relative(&canon_ws, &alias_ws.join("a.txt")).unwrap(),
            PathBuf::from("a.txt")
        );
        assert_eq!(
            checked_relative(&canon_ws, &alias_ws.join("new/nested.txt")).unwrap(),
            PathBuf::from("new/nested.txt")
        );
        assert!(checked_relative(&canon_ws, &alias_ws.join(".git/config")).is_err());
        assert!(checked_relative(&canon_ws, &alias_ws.join("escape-link/secret.txt")).is_err());
        assert!(checked_relative(&alias_ws, Path::new("escape-link/secret.txt")).is_err());
    }

    #[test]
    fn forward_slashes_respects_platform_separator_semantics() {
        let input = Path::new(r"a\b.txt");
        let output = forward_slashes(input);
        if cfg!(windows) {
            assert_eq!(output, PathBuf::from("a/b.txt"));
        } else {
            assert_eq!(output, PathBuf::from(r"a\b.txt"));
        }
    }

    #[test]
    fn normalize_handles_case_insensitive_unc_and_forward_slashes() {
        assert_eq!(
            normalize(Path::new(r"\\?\Unc\server\share\repo")),
            PathBuf::from(r"\\server\share\repo")
        );
        assert_eq!(
            normalize(Path::new("//?/unc/server/share/repo")),
            PathBuf::from("//server/share/repo")
        );
        assert_eq!(
            normalize(Path::new("//?/C:/repo/src")),
            PathBuf::from("C:/repo/src")
        );
    }

    #[test]
    fn rejects_git_component_and_dangling_symlink() {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");
        if cfg!(windows) {
            assert!(clean_relative(Path::new(".git./config"), Path::new(".git./config")).is_err());
            assert!(clean_relative(Path::new(".git /config"), Path::new(".git /config")).is_err());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let dangling = ws.path().join("dangling");
            symlink(outside.path().join("new.txt"), &dangling).expect("dangling symlink");
            assert!(checked_relative(ws.path(), Path::new("dangling")).is_err());

            let git_dir = ws.path().join(".git");
            fs::create_dir_all(&git_dir).expect("mkdir .git");
            let git_link = ws.path().join("sneaky");
            symlink(&git_dir, &git_link).expect("symlink to .git");
            assert!(checked_relative(ws.path(), Path::new("sneaky/config")).is_err());
        }
        #[cfg(not(unix))]
        let _ = (ws, outside);
    }
}
