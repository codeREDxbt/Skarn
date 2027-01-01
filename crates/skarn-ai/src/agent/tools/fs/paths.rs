use std::path::{Component, Path, PathBuf};

use crate::chat_types::ToolResult;

// -----------------------------------------------------------------------------
// §17.2 path rooting
// -----------------------------------------------------------------------------

/// Heuristic for paths that commonly contain credentials. This is not a sandbox.
pub(crate) fn is_secret_path(path: &str) -> bool {
    path.replace('\\', "/").split('/').any(|part| {
        let name = part.to_ascii_lowercase();
        name == ".env"
            || name.starts_with(".env.")
            || name.ends_with(".pem")
            || name.ends_with(".key")
            || name.ends_with(".p12")
            || name.ends_with(".pfx")
            || name == ".npmrc"
            || name == ".pypirc"
            || name.contains("credential")
            || name.contains("secret")
            || name.contains("password")
    })
}

pub(crate) fn is_policy_path_rejection(msg: &str) -> bool {
    msg.contains("escapes the workspace root")
        || msg.contains("resolves through a link outside the workspace root")
        || msg.contains("refusing to expose secret-looking path")
        || msg.contains("refusing to operate on the workspace root itself")
        || msg.contains("refusing to delete the workspace root")
}

pub(super) fn path_or_policy_error(id: &str, msg: String) -> ToolResult {
    if is_policy_path_rejection(&msg) {
        ToolResult::policy_blocked(id, msg)
    } else {
        ToolResult::error(id, msg)
    }
}

pub(super) fn reject_secret(root: &Path, resolved: &Path) -> Result<(), String> {
    let rel = rel_display(root, resolved);
    if is_secret_path(&rel) {
        Err(format!("refusing to expose secret-looking path `{rel}`"))
    } else {
        Ok(())
    }
}

/// **§17.2 guard — path rooting.** Resolve the user/model-supplied `user`
/// against the workspace `root`, refusing every escape:
///
/// - `..` traversal that would leave the root (also when it pops past the
///   path's own drive root);
/// - absolute paths outside the root (absolute paths *inside* the root are
///   accepted — §17.2 only rejects escape);
/// - symlink/junction escapes: the deepest *existing* ancestor is
///   canonicalized and re-checked, so a link inside the workspace pointing
///   outside is refused (the target's canonical path fails containment).
///
/// Rejections are `Err(String)`s the router wraps into a tool-result error
/// the model can see and correct. Escaping the root requires the user's
/// per-session opt-in, which does not exist in Lite.
///
/// Returns the **canonical** (symlink-free) path — on Windows this is a
/// `\\?\`-prefixed verbatim path; hand [`de_verbatim`] to processes and
/// [`rel_display`] to the UI.
pub(crate) fn resolve_rooted(root: &Path, user: &str) -> Result<PathBuf, String> {
    let escape = || {
        format!(
            "path `{user}` escapes the workspace root — every path must stay inside {}",
            root.display()
        )
    };

    if user.trim().is_empty() {
        return Err("path must not be empty (use `.` for the workspace root)".to_owned());
    }

    let raw = Path::new(user);
    // An absolute argument replaces the join target (PathBuf::join), which
    // the containment check below then rejects unless it is inside the root.
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };

    // Lexical normalization: fold `.` components and apply `..` by popping.
    // A `..` that pops past the path's own root is an escape by definition.
    let mut norm = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !norm.pop() {
                    return Err(escape());
                }
            }
            other => norm.push(other.as_os_str()),
        }
    }

    // Containment check #1: lexical (catches traversal and absolute escape).
    // Accept either the caller-supplied root or its canonical form so callers
    // passing a non-canonical workspace root (for example a Windows 8.3 short
    // path or symlinked temp directory) still match canonicalized paths inside it.
    let canon_root = canonical_root(root);
    if !is_within(root, &norm) && !is_within(&canon_root, &norm) {
        return Err(escape());
    }

    // Containment check #2: symlink/junction escape. Canonicalize the
    // deepest *existing* ancestor of `norm`; the non-existent tail is
    // re-joined afterwards (it cannot be a link — it does not exist).
    let mut probe = norm;
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&probe) {
            Ok(canon) => {
                let mut resolved = canon;
                for part in tail.iter().rev() {
                    resolved.push(part);
                }
                if !is_within(&canon_root, &resolved) {
                    return Err(format!(
                        "path `{user}` resolves through a link outside the workspace root"
                    ));
                }
                return Ok(resolved);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => match probe.file_name() {
                Some(name) => {
                    tail.push(name.to_os_string());
                    if !probe.pop() {
                        return Err(format!("cannot resolve path `{user}`: {err}"));
                    }
                }
                None => return Err(format!("cannot resolve path `{user}`: {err}")),
            },
            Err(err) => return Err(format!("cannot resolve path `{user}`: {err}")),
        }
    }
}

/// Case-insensitive-on-Windows component-wise containment
/// (`candidate == root` counts as within). `\\?\` verbatim prefixes are
/// stripped on both sides so a canonical path can be checked against a
/// lexical one.
pub(super) fn is_within(root: &Path, candidate: &Path) -> bool {
    let root = de_verbatim(root);
    let candidate = de_verbatim(candidate);
    let mut root = root.components();
    let mut candidate = candidate.components();
    loop {
        match (root.next(), candidate.next()) {
            (None, _) => return true, // candidate is at or below the root
            (Some(_), None) => return false,
            (Some(r), Some(c)) => {
                let r = r.as_os_str().to_string_lossy();
                let c = c.as_os_str().to_string_lossy();
                #[cfg(windows)]
                let equal = r.eq_ignore_ascii_case(&c);
                #[cfg(not(windows))]
                let equal = r == c;
                if !equal {
                    return false;
                }
            }
        }
    }
}

/// Resolve `root` to its canonical path when it exists on disk so symlink/8.3
/// short-name aliases on the workspace root itself do not break containment.
pub(super) fn canonical_root(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// Case-insensitive-on-Windows path equality (verbatim prefixes
/// stripped) — the "is this the workspace root itself?" refusal check.
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    is_within(a, b) && is_within(b, a)
}

/// Strip Windows' `\\?\` verbatim prefix (canonicalize adds it) so a path
/// can be shown to a user, compared lexically, or handed to a child
/// process that may not understand verbatim paths.
pub(crate) fn de_verbatim(path: &Path) -> PathBuf {
    let s = path.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Workspace-relative display form of an already-rooted path
/// (forward slashes, verbatim prefix stripped).
pub(crate) fn rel_display(root: &Path, path: &Path) -> String {
    let plain = de_verbatim(path);
    let plain_root = de_verbatim(root);
    let stripped = plain.strip_prefix(&plain_root).ok().or_else(|| {
        let canon = std::fs::canonicalize(root).ok()?;
        let plain_canon = de_verbatim(&canon);
        plain.strip_prefix(&plain_canon).ok()
    });
    let rel = stripped
        .unwrap_or(&plain)
        .to_string_lossy()
        .replace('\\', "/");
    if rel.is_empty() {
        ".".to_owned()
    } else {
        rel
    }
}

/// Truncate `text` to `cap` **bytes** on a UTF-8 char boundary, appending
/// the §17.2 truncation notice. Returns `(text, truncated)`.
pub(crate) fn cap_output(text: &str, cap: usize) -> (String, bool) {
    if text.len() <= cap {
        return (text.to_owned(), false);
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (
        format!("{}\n[output truncated at {}KB]", &text[..end], cap / 1024),
        true,
    )
}
