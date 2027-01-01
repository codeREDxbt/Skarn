//! Path containment, normalization, language detection, and atomic file writes.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use super::{
    errors::{invalid_rel, path_escape_error, WorkspaceError, WsResult},
    Workspace,
};

impl Workspace {
    pub(super) fn normalize_relative(rel: &str) -> WsResult<String> {
        if rel.is_empty()
            || rel.chars().any(char::is_control)
            || rel.starts_with(['/', '\\'])
            || rel.as_bytes().get(1).is_some_and(|byte| *byte == b':')
        {
            return Err(invalid_rel(rel));
        }
        let normalized = rel.replace('\\', "/");
        if Path::new(&normalized).is_absolute()
            || normalized.split('/').any(|segment| {
                segment.is_empty() || segment == "." || segment == ".." || segment.contains(':')
            })
        {
            return Err(invalid_rel(rel));
        }
        Ok(normalized)
    }

    pub(super) fn resolve_relative(
        &self,
        normalized: &str,
        allow_missing: bool,
    ) -> WsResult<PathBuf> {
        let candidate = self.root.join(normalized);
        if allow_missing {
            match fs::canonicalize(&candidate) {
                Ok(path) => return self.ensure_inside(path),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    let parent = candidate.parent().ok_or_else(|| invalid_rel(normalized))?;
                    let name = candidate
                        .file_name()
                        .ok_or_else(|| invalid_rel(normalized))?;
                    let parent = fs::canonicalize(parent).map_err(|err| {
                        WorkspaceError::new(
                            "io_error",
                            format!("cannot resolve '{normalized}': {err}"),
                        )
                    })?;
                    let parent = self.ensure_inside(parent)?;
                    let joined = parent.join(name);
                    if joined.starts_with(&self.root) {
                        return Ok(joined);
                    }
                    return Err(path_escape_error(normalized));
                }
                Err(err) => {
                    return Err(WorkspaceError::new(
                        "io_error",
                        format!("cannot resolve '{normalized}': {err}"),
                    ));
                }
            }
        }
        let path = fs::canonicalize(&candidate).map_err(|err| {
            WorkspaceError::new("io_error", format!("cannot resolve '{normalized}': {err}"))
        })?;
        self.ensure_inside(path)
    }

    fn ensure_inside(&self, path: PathBuf) -> WsResult<PathBuf> {
        if path.starts_with(&self.root) {
            Ok(path)
        } else {
            Err(path_escape_error(&path.to_string_lossy()))
        }
    }
}

/// The root with the Windows verbatim prefix removed, so a path returned by
/// git can be matched against the workspace root.
fn plain_root_of(root: &Path) -> PathBuf {
    skarn_fs::strip_verbatim_path(root)
}

/// `path` relative to `root`, in the forward-slash form the protocol uses.
pub(super) fn workspace_relative_to(root: &Path, path: &Path) -> Option<String> {
    let plain_root = plain_root_of(root);
    let relative = path
        .strip_prefix(root)
        .or_else(|_| path.strip_prefix(&plain_root))
        .ok()?;
    Some(path_to_forward_slashes(relative))
}

pub(super) fn language_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("rs") => "rust",
        Some("ts" | "tsx") => "typescript",
        Some("js" | "jsx") => "javascript",
        Some("css") => "css",
        Some("json") => "json",
        Some("md") => "markdown",
        Some("toml") => "toml",
        _ => "text",
    }
}

fn path_to_forward_slashes(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file has no parent"))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file has no name"))?;

    for _ in 0..100 {
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{}.skarn-{}-{sequence}.tmp",
            file_name.to_string_lossy(),
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&temporary);
                    return Err(err);
                }
                drop(file);
                if let Err(err) = fs::rename(&temporary, path) {
                    let _ = fs::remove_file(&temporary);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a temporary save file",
    ))
}
