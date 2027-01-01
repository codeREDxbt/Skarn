//! Workspace-contained read-only file, glob, and grep helpers for [`WorkflowHost`].

use std::path::{Path, PathBuf};

use skarn_fs::{
    search::{search_in_files, SearchQuery},
    tree::{build_tree, FileTreeNode},
};
use skarn_workflow::{GrepMatch, HostError};

use super::WorkflowHost;

impl WorkflowHost {
    /// Resolve a workspace-relative path and prove it is still inside the root
    /// after canonicalization (the symlink check).
    pub(super) fn resolve_existing(&self, value: &str) -> Result<PathBuf, HostError> {
        let relative = workspace_relative_path(value)?;
        let candidate = self.root.join(&relative);
        let canonical = std::fs::canonicalize(&candidate)
            .map_err(|err| HostError::new(format!("`{value}` cannot be read: {err}")))?;
        if canonical.starts_with(&self.root) {
            Ok(canonical)
        } else {
            Err(outside_error(value))
        }
    }

    /// A workspace-relative, forward-slash path, or `None` when `path` is not
    /// under the root.
    ///
    /// `Path::strip_prefix` alone is not enough on Windows: git and the
    /// canonicalizer can disagree about case (`C:\Users` vs `c:\users`) or
    /// carry a `\\?\` prefix. The folded fallback compares whole components
    /// and maps the length back onto the original text, so the returned path
    /// keeps the caller's casing.
    pub(super) fn workspace_relative(&self, path: &Path) -> Option<String> {
        if let Ok(relative) = path.strip_prefix(&self.root) {
            return Some(relative.to_string_lossy().replace('\\', "/"));
        }
        let text = strip_extended_prefix(&path.as_os_str().to_string_lossy().replace('\\', "/"))
            .to_owned();
        let root =
            strip_extended_prefix(&self.root.as_os_str().to_string_lossy().replace('\\', "/"))
                .trim_end_matches('/')
                .to_owned();
        if text.eq_ignore_ascii_case(&root) {
            return Some(String::new());
        }
        let folded = text.to_ascii_lowercase();
        let root_folded = root.to_ascii_lowercase();
        let rest = folded.strip_prefix(root_folded.as_str())?;
        if !rest.starts_with('/') {
            return None;
        }
        let offset = folded.len() - rest.len();
        Some(text[offset..].trim_start_matches('/').to_owned())
    }

    pub(super) fn files_glob_inner(&self, pattern: &str) -> Result<Vec<String>, HostError> {
        self.ensure_running()?;
        let pattern = normalize_glob(pattern)?;

        let mut files = Vec::new();
        collect_files(&build_tree(&self.root), &mut files);
        let mut paths = Vec::new();
        let mut bytes = 0usize;
        for file in files {
            let Some(relative) = self.workspace_relative(&file) else {
                continue;
            };
            if !glob_matches(&pattern, &relative) {
                continue;
            }
            if paths.len() >= self.config.max_items
                || bytes.saturating_add(relative.len()) > self.config.max_read_bytes
            {
                break;
            }
            bytes += relative.len();
            paths.push(relative);
        }
        paths.sort();
        Ok(paths)
    }

    pub(super) fn files_grep_inner(
        &self,
        pattern: &str,
        glob: Option<&str>,
    ) -> Result<Vec<GrepMatch>, HostError> {
        self.ensure_running()?;
        let glob = glob.map(normalize_glob).transpose()?;
        let hits = search_in_files(&self.root, &SearchQuery::new(pattern))
            .map_err(|err| HostError::new(format!("workspace search failed: {err}")))?;

        let mut matches = Vec::new();
        let mut bytes = 0usize;
        for hit in hits {
            let Some(relative) = self.workspace_relative(&hit.path) else {
                continue;
            };
            if glob
                .as_deref()
                .is_some_and(|glob| !glob_matches(glob, &relative))
            {
                continue;
            }
            if matches.len() >= self.config.max_items
                || bytes.saturating_add(hit.line_text.len()) > self.config.max_read_bytes
            {
                break;
            }
            bytes += hit.line_text.len();
            matches.push(GrepMatch {
                path: relative,
                line: hit.line_number as u64,
                text: hit.line_text,
            });
        }
        Ok(matches)
    }

    pub(super) fn files_read_inner(&self, path: &str) -> Result<String, HostError> {
        self.ensure_running()?;
        let resolved = self.resolve_existing(path)?;
        let metadata = std::fs::metadata(&resolved)
            .map_err(|err| HostError::new(format!("`{path}` cannot be read: {err}")))?;
        if !metadata.is_file() {
            return Err(HostError::new(format!("`{path}` is not a file")));
        }
        if metadata.len() > self.config.max_read_bytes as u64 {
            return Err(HostError::new(format!(
                "`{path}` is {} bytes, over the {}-byte cap",
                metadata.len(),
                self.config.max_read_bytes
            )));
        }
        let bytes = std::fs::read(&resolved)
            .map_err(|err| HostError::new(format!("`{path}` cannot be read: {err}")))?;
        String::from_utf8(bytes).map_err(|_| HostError::new(format!("`{path}` is not UTF-8 text")))
    }
}

pub(super) fn outside_error(value: &str) -> HostError {
    HostError::new(format!("`{value}` is outside the workspace root"))
}

/// Strip a Windows extended-length (`\\?\`) or device (`\\.\`) prefix that has
/// already had its backslashes normalized to forward slashes.
fn strip_extended_prefix(text: &str) -> &str {
    text.strip_prefix("//?/")
        .or_else(|| text.strip_prefix("//./"))
        .unwrap_or(text)
}

/// Validate and normalize a workspace-relative file path: forward slashes, no
/// `.`/`..` segments, no absolute form, no drive letters (the rule
/// `skarn-protocol` uses for every workspace path crossing the bridge).
pub(super) fn workspace_relative_path(value: &str) -> Result<String, HostError> {
    let mut relative = value.trim().replace('\\', "/");
    while let Some(rest) = relative.strip_prefix("./") {
        relative = rest.to_owned();
    }
    skarn_protocol::validate_workspace_relative_path(&relative).map_err(|_| {
        HostError::new(format!(
            "`{value}` is not a workspace-relative path (absolute paths, `..`, and drive letters are rejected)"
        ))
    })?;
    Ok(relative)
}

/// Validate and normalize a `files.*` glob. Glob patterns are matched against
/// workspace-relative paths; `..` may not appear anywhere.
fn normalize_glob(value: &str) -> Result<String, HostError> {
    let mut pattern = value.trim().replace('\\', "/");
    while let Some(rest) = pattern.strip_prefix("./") {
        pattern = rest.to_owned();
    }
    if pattern.is_empty() {
        return Err(HostError::new("the glob pattern must not be empty"));
    }
    let absolute =
        pattern.starts_with('/') || pattern.as_bytes().get(1).is_some_and(|byte| *byte == b':');
    if absolute || pattern.split('/').any(|segment| segment == "..") {
        return Err(HostError::new(format!(
            "the glob pattern `{value}` must stay inside the workspace (no absolute paths, no `..`)"
        )));
    }
    Ok(pattern)
}

/// Collect every file under `node` in the tree's (sorted, gitignore-aware)
/// pre-order.
fn collect_files(node: &FileTreeNode, out: &mut Vec<PathBuf>) {
    if !node.is_dir {
        out.push(node.path.clone());
        return;
    }
    for child in &node.children {
        collect_files(child, out);
    }
}

/// Gitignore-style glob matching over a workspace-relative path.
///
/// `**` matches zero or more path segments; `*` and `?` match within one
/// segment. A pattern with no `/` matches the file name at any depth, so
/// `"*.rs"` is the useful thing a script expects and `"src/**/*.rs"` is the
/// explicit form.
fn glob_matches(pattern: &str, path: &str) -> bool {
    let path_segments: Vec<&str> = path.split('/').collect();
    if !pattern.contains('/') {
        return path_segments
            .last()
            .is_some_and(|name| segment_matches(pattern, name));
    }
    let pattern_segments: Vec<&str> = pattern.split('/').collect();
    match_segments(&pattern_segments, &path_segments)
}

fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| match_segments(rest, &path[skip..])),
        Some((segment, rest)) => match path.split_first() {
            Some((name, tail)) => segment_matches(segment, name) && match_segments(rest, tail),
            None => false,
        },
    }
}

fn segment_matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            mark = n;
        } else if let Some(star_at) = star {
            p = star_at + 1;
            mark += 1;
            n = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}
