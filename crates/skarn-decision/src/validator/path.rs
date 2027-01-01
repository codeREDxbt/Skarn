use std::path::{Component, Path, PathBuf};

use crate::types::ValidationError;

use super::MAX_PATH_LEN;

/// Strip Windows' `\\?\` or `\\?\UNC\` verbatim prefix.
pub fn de_verbatim(path: &Path) -> PathBuf {
    let s = path.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Canonicalize `root` (resolving symlinks/junctions) and strip Windows `\\?\`.
pub fn canonical_root(root: &Path) -> PathBuf {
    let canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    de_verbatim(&canon)
}

/// Component-wise containment check (`candidate == root` counts as within).
/// Strips Windows `\\?\` prefixes and compares case-insensitively on Windows.
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    let root = de_verbatim(root);
    let candidate = de_verbatim(candidate);
    let mut root = root.components();
    let mut candidate = candidate.components();
    loop {
        match (root.next(), candidate.next()) {
            (None, _) => return true,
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

pub fn same_path(a: &Path, b: &Path) -> bool {
    if is_within(a, b) && is_within(b, a) {
        return true;
    }
    let ca = canonical_root(a);
    let cb = canonical_root(b);
    is_within(&ca, &cb) && is_within(&cb, &ca)
}

pub fn rel_display(root: &Path, path: &Path) -> String {
    let plain = de_verbatim(path);
    let root_plain = de_verbatim(root);
    let stripped = plain.strip_prefix(&root_plain).ok().or_else(|| {
        let canon_root = canonical_root(root);
        plain.strip_prefix(&canon_root).ok()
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

pub fn is_secret_path(path: &str) -> bool {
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

/// Resolve `user` relative to `root`, rejecting empty paths, null bytes,
/// drive-relative Windows paths, `..` traversal escapes, external absolute
/// paths, and symlink/junction escapes outside the canonicalized `root`.
pub fn resolve_rooted(root: &Path, user: &str) -> Result<PathBuf, ValidationError> {
    if user.contains('\0') {
        return Err(ValidationError::new(
            "null_byte",
            "path",
            "path contains null byte",
        ));
    }
    if user.len() > MAX_PATH_LEN {
        return Err(ValidationError::new(
            "path_too_long",
            "path",
            "path exceeds maximum allowed length",
        ));
    }
    if user.trim().is_empty() {
        return Err(ValidationError::new(
            "empty_path",
            "path",
            "path must not be empty",
        ));
    }

    let canon_root = canonical_root(root);
    let raw = Path::new(user);

    // Reject Windows drive-relative paths like `C:foo` or verbatim prefixes with escapes.
    let has_prefix = raw.components().any(|c| matches!(c, Component::Prefix(_)));
    let has_root_dir = raw.components().any(|c| matches!(c, Component::RootDir));
    if has_prefix && !has_root_dir {
        return Err(ValidationError::new(
            "path_escape",
            "path",
            format!("drive-relative path `{user}` is not permitted"),
        ));
    }

    let joined = if raw.is_absolute() || has_root_dir {
        de_verbatim(raw)
    } else {
        canon_root.join(raw)
    };

    let mut norm = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !norm.pop() {
                    return Err(ValidationError::new(
                        "path_escape",
                        "path",
                        format!("path `{user}` escapes workspace root"),
                    ));
                }
            }
            other => norm.push(other.as_os_str()),
        }
    }

    if !is_within(root, &norm) && !is_within(&canon_root, &norm) {
        return Err(ValidationError::new(
            "path_escape",
            "path",
            format!("path `{user}` escapes workspace root"),
        ));
    }

    let mut probe = norm;
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&probe) {
            Ok(canon) => {
                let mut resolved = de_verbatim(&canon);
                for part in tail.iter().rev() {
                    resolved.push(part);
                }
                if !is_within(&canon_root, &resolved) {
                    return Err(ValidationError::new(
                        "symlink_escape",
                        "path",
                        format!("path `{user}` resolves through a link outside workspace root"),
                    ));
                }
                return Ok(resolved);
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => match probe.file_name() {
                Some(name) => {
                    tail.push(name.to_os_string());
                    if !probe.pop() {
                        return Err(ValidationError::new(
                            "path_resolve_error",
                            "path",
                            format!("cannot resolve path `{user}`: {err}"),
                        ));
                    }
                }
                None => {
                    return Err(ValidationError::new(
                        "path_resolve_error",
                        "path",
                        format!("cannot resolve path `{user}`: {err}"),
                    ))
                }
            },
            Err(err) => {
                return Err(ValidationError::new(
                    "path_resolve_error",
                    "path",
                    format!("cannot resolve path `{user}`: {err}"),
                ))
            }
        }
    }
}
