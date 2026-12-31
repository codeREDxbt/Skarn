//! General (non-image) file attachment validation, metadata inspection, and DTO conversion.
//!
//! Only lightweight `std::fs::metadata` checks run on the GPUI UI thread; file bodies are
//! never read synchronously here. Files inside the active workspace keep a strict
//! workspace-relative `WorkspacePath` in `AttachmentDto::path`, while files dropped from
//! outside the workspace keep `path: None` (preserving `WorkspacePath` invariants) and
//! carry their normalized absolute path in `AttachmentDto::label`.

use std::path::{Path, PathBuf};

use skarn_protocol::{AttachmentDto, AttachmentKindDto, WorkspacePath};
use uuid::Uuid;

use crate::image_attachments::format_byte_size;

/// Maximum non-image files attached to a single user message.
pub const MAX_FILES_PER_MESSAGE: usize = 10;

/// Validated non-image file attachment waiting in the composer attachment tray.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingFileAttachment {
    pub id: String,
    pub path: PathBuf,
    pub display_path: String,
    pub name: String,
    pub ext: String,
    pub byte_size: u64,
}

impl PendingFileAttachment {
    /// Inspect `path` via lightweight metadata only (never reads file contents on the UI thread).
    ///
    /// Rejects directories (`"Folders cannot be attached directly"`) and missing/unreadable paths.
    /// Computes `display_path` relative to `workspace_root` (forward-slash normalized) when inside
    /// the workspace; otherwise stores the forward-slash normalized absolute path string.
    pub fn from_path(path: &Path, workspace_root: Option<&Path>) -> Result<Self, String> {
        let meta = std::fs::metadata(path)
            .map_err(|err| format!("Could not read '{}': {err}", path.display()))?;
        if meta.is_dir() {
            return Err("Folders cannot be attached directly".to_string());
        }
        if !meta.is_file() {
            return Err(format!("'{}' is not a regular file.", path.display()));
        }

        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let resolved_clean = clean_path(&resolved);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or("file")
            .to_string();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.trim().is_empty())
            .map(|e| e.to_ascii_uppercase())
            .unwrap_or_else(|| "FILE".to_string());

        let display_path = compute_display_path(&resolved_clean, workspace_root);
        let byte_size = meta.len();

        Ok(Self {
            id: format!("file-{}", Uuid::new_v4()),
            path: resolved_clean,
            display_path,
            name,
            ext,
            byte_size,
        })
    }

    /// Compact human-readable byte size string for tray chips and DTO labels.
    pub fn formatted_size(&self) -> String {
        format_byte_size(self.byte_size.min(usize::MAX as u64) as usize)
    }

    /// Convert into wire `AttachmentDto` with `AttachmentKindDto::File`.
    ///
    /// Uses `WorkspacePath::new` when `display_path` is a valid workspace-relative path.
    /// For files outside the workspace, leaves `path: None` (preserving `WorkspacePath`
    /// security invariants) and includes the normalized path + byte size in `label`.
    pub fn to_attachment_dto(&self) -> AttachmentDto {
        let size_label = self.formatted_size();
        match WorkspacePath::new(self.display_path.clone()) {
            Ok(ws_path) => AttachmentDto {
                path: Some(ws_path),
                kind: AttachmentKindDto::File,
                selection: None,
                label: Some(format!("{} ({size_label})", self.name)),
                mime_type: None,
                data_base64: None,
                name: Some(self.name.clone()),
                width: None,
                height: None,
            },
            Err(_) => AttachmentDto {
                path: None,
                kind: AttachmentKindDto::File,
                selection: None,
                label: Some(format!("{} ({size_label})", self.display_path)),
                mime_type: None,
                data_base64: None,
                name: Some(self.name.clone()),
                width: None,
                height: None,
            },
        }
    }
}

fn clean_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let stripped = skarn_fs::strip_verbatim_prefix(&raw);
    PathBuf::from(stripped.into_owned())
}

fn normalize_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn compute_display_path(resolved_file: &Path, workspace_root: Option<&Path>) -> String {
    if let Some(root) = workspace_root {
        let root_resolved = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let root_clean = clean_path(&root_resolved);
        if let Ok(rel) = resolved_file.strip_prefix(&root_clean) {
            let rel_norm = normalize_slashes(rel);
            if !rel_norm.is_empty() {
                return rel_norm;
            }
        }
        #[cfg(windows)]
        {
            let file_norm = normalize_slashes(resolved_file);
            let root_norm = normalize_slashes(&root_clean);
            let root_trimmed = root_norm.trim_end_matches('/');
            if let Some(rest) = strip_prefix_ascii_case_insensitive(&file_norm, root_trimmed) {
                if let Some(rel) = rest.strip_prefix('/') {
                    if !rel.is_empty() {
                        return rel.to_string();
                    }
                }
            }
        }
    }
    normalize_slashes(resolved_file)
}

#[cfg(windows)]
fn strip_prefix_ascii_case_insensitive<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() || !s.is_char_boundary(prefix.len()) {
        return None;
    }
    let head = &s[..prefix.len()];
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_sample(dir: &Path, rel: &str, contents: &[u8]) -> PathBuf {
        let full = dir.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create parent dir");
        }
        std::fs::write(&full, contents).expect("write sample file");
        full
    }

    #[test]
    fn accepts_common_document_and_code_files() {
        let ws = tempfile::tempdir().expect("tempdir");
        let cases = [
            ("report.pdf", "PDF", b"%PDF-1.4\n".as_slice()),
            ("brief.docx", "DOCX", b"PK\x03\x04doc".as_slice()),
            ("notes.md", "MD", b"# Title\nbody".as_slice()),
            ("todo.txt", "TXT", b"hello world".as_slice()),
            ("src/lib.rs", "RS", b"pub fn hi() {}\n".as_slice()),
            ("Makefile", "FILE", b"all:\n\t@true\n".as_slice()),
        ];

        for (rel, expected_ext, data) in cases {
            let file_path = write_sample(ws.path(), rel, data);
            let att = PendingFileAttachment::from_path(&file_path, Some(ws.path()))
                .unwrap_or_else(|e| panic!("failed to attach {rel}: {e}"));
            assert_eq!(att.ext, expected_ext, "ext for {rel}");
            assert_eq!(att.byte_size, data.len() as u64, "size for {rel}");
            assert_eq!(att.display_path, rel, "display_path for {rel}");
            assert!(att.id.starts_with("file-"));
        }
    }

    #[test]
    fn rejects_directories_with_expected_message() {
        let ws = tempfile::tempdir().expect("tempdir");
        let subdir = ws.path().join("docs");
        std::fs::create_dir_all(&subdir).expect("create subdir");

        let err = PendingFileAttachment::from_path(&subdir, Some(ws.path()))
            .expect_err("directory must be rejected");
        assert_eq!(err, "Folders cannot be attached directly");
    }

    #[test]
    fn rejects_missing_files_cleanly() {
        let ws = tempfile::tempdir().expect("tempdir");
        let missing = ws.path().join("does-not-exist.pdf");

        let err = PendingFileAttachment::from_path(&missing, Some(ws.path()))
            .expect_err("missing file must fail");
        assert!(err.contains("Could not read"), "unexpected error: {err}");
    }

    #[test]
    fn distinguishes_inside_and_outside_workspace_display_paths_and_dtos() {
        let ws = tempfile::tempdir().expect("workspace tempdir");
        let outside_dir = tempfile::tempdir().expect("outside tempdir");

        let inside = write_sample(ws.path(), "docs/spec.pdf", b"%PDF-1.7 test payload");
        let inside_att =
            PendingFileAttachment::from_path(&inside, Some(ws.path())).expect("inside attachment");
        assert_eq!(inside_att.display_path, "docs/spec.pdf");
        assert!(!inside_att.display_path.contains('\\'));

        let inside_dto = inside_att.to_attachment_dto();
        assert_eq!(inside_dto.kind, AttachmentKindDto::File);
        assert_eq!(
            inside_dto.path.as_ref().map(WorkspacePath::as_str),
            Some("docs/spec.pdf")
        );
        assert_eq!(inside_dto.name.as_deref(), Some("spec.pdf"));
        assert_eq!(inside_dto.label.as_deref(), Some("spec.pdf (21 B)"));
        assert!(inside_dto.data_base64.is_none());

        let outside = write_sample(outside_dir.path(), "notes.md", b"# External note");
        let outside_att = PendingFileAttachment::from_path(&outside, Some(ws.path()))
            .expect("outside attachment");
        assert!(outside_att.display_path.ends_with("/notes.md"));
        assert!(!outside_att.display_path.contains('\\'));

        let outside_dto = outside_att.to_attachment_dto();
        assert_eq!(outside_dto.kind, AttachmentKindDto::File);
        assert!(outside_dto.path.is_none());
        assert_eq!(outside_dto.name.as_deref(), Some("notes.md"));
        let outside_label = outside_dto.label.as_deref().unwrap_or("");
        assert!(
            outside_label.contains(&outside_att.display_path),
            "label should contain normalized absolute path: {outside_label}"
        );
        assert!(
            outside_label.ends_with("(15 B)"),
            "label should end with byte size: {outside_label}"
        );
    }
}
