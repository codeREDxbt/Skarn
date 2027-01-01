use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use skarn_decision::scrub_secrets;
use skarn_protocol::{validate_workspace_relative_path, ProtocolErrorDto};

pub(super) fn invalid_mention(message: impl Into<String>) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "invalid_attachment".into(),
        message: message.into(),
        retryable: false,
        ..Default::default()
    }
}

pub(super) fn truncate_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = input[..end].to_owned();
    out.push_str("\n… [truncated]");
    (out, true)
}

pub(super) fn scrub_text(input: &str, keys: &[String]) -> String {
    let mut out = scrub_secrets(input);
    for key in keys {
        if !key.trim().is_empty() && out.contains(key.as_str()) {
            out = out.replace(key.as_str(), "[REDACTED]");
        }
    }
    out
}

pub(super) fn is_link(metadata: &fs::Metadata) -> bool {
    let link = metadata.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        link || metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        link
    }
}

/// Canonicalize a workspace-relative path and prove every segment stays strictly
/// inside `root` without crossing symlinks or junctions.
pub(crate) fn resolve_confined_workspace_path(
    root: &Path,
    raw_relative: &str,
) -> Result<PathBuf, ProtocolErrorDto> {
    let normalized = raw_relative.trim().replace('\\', "/");
    validate_workspace_relative_path(&normalized).map_err(|_| {
        invalid_mention(format!(
            "Mention path `{raw_relative}` must be workspace-relative and cannot traverse outside the workspace."
        ))
    })?;
    if normalized
        .split('/')
        .any(|segment| segment.eq_ignore_ascii_case(".git"))
    {
        return Err(invalid_mention(
            "Mention path cannot reference internal `.git` metadata.",
        ));
    }
    let canonical_root = fs::canonicalize(root)
        .map_err(|err| invalid_mention(format!("Workspace root unavailable: {err}")))?;
    let mut cursor = canonical_root.clone();
    for part in normalized.split('/') {
        cursor.push(part);
        let meta = fs::symlink_metadata(&cursor).map_err(|err| {
            invalid_mention(format!("Mention target `{normalized}` not found: {err}"))
        })?;
        if is_link(&meta) {
            return Err(invalid_mention(format!(
                "Mention target `{normalized}` cannot traverse symbolic links or junctions."
            )));
        }
        cursor = fs::canonicalize(&cursor)
            .map_err(|err| invalid_mention(format!("Could not resolve `{normalized}`: {err}")))?;
        if !cursor.starts_with(&canonical_root) {
            return Err(invalid_mention(format!(
                "Mention target `{normalized}` escapes the workspace root."
            )));
        }
    }
    Ok(cursor)
}

pub(super) fn read_bounded_utf8_file(
    path: &Path,
    max_bytes: usize,
) -> Result<(String, bool), ProtocolErrorDto> {
    let meta = fs::symlink_metadata(path)
        .map_err(|err| invalid_mention(format!("Could not inspect `{}`: {err}", path.display())))?;
    if is_link(&meta) || !meta.is_file() {
        return Err(invalid_mention(format!(
            "Mention target `{}` must be a regular file.",
            path.display()
        )));
    }
    let file = fs::File::open(path)
        .map_err(|err| invalid_mention(format!("Could not read `{}`: {err}", path.display())))?;
    let mut bytes = Vec::new();
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| invalid_mention(format!("Could not read `{}`: {err}", path.display())))?;
    let truncated = bytes.len() > max_bytes;
    bytes.truncate(max_bytes);
    if bytes.contains(&0) {
        return Err(invalid_mention(format!(
            "Binary file `{}` cannot be injected as text context.",
            path.display()
        )));
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        text.push_str("\n… [truncated]");
    }
    Ok((text, truncated))
}
