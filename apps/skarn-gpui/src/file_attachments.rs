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
    workspace_path: Option<WorkspacePath>,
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

        let resolved = std::fs::canonicalize(path)
            .map_err(|err| format!("Could not resolve '{}': {err}", path.display()))?;
        let resolved_clean = skarn_fs::strip_verbatim_path(&resolved);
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

        let relative =
            workspace_root.and_then(|root| workspace_relative_path(&resolved_clean, root));
        let workspace_path = relative
            .as_ref()
            .and_then(|rel| WorkspacePath::new(rel.clone()).ok());
        let display_path = relative.unwrap_or_else(|| normalize_slashes(&resolved_clean));
        let byte_size = meta.len();

        Ok(Self {
            id: format!("file-{}", Uuid::new_v4()),
            path: resolved_clean,
            display_path,
            workspace_path,
            name,
            ext,
            byte_size,
        })
    }

    /// Compact human-readable byte size string for tray chips and DTO labels.
    pub fn formatted_size(&self) -> String {
        format_byte_size(self.byte_size.min(usize::MAX as u64) as usize)
    }

    /// Use the validated path captured at attachment time, independent of the display label.
    pub fn to_attachment_dto(&self) -> AttachmentDto {
        let size_label = self.formatted_size();
        let label = if self.workspace_path.is_some() {
            &self.name
        } else {
            &self.display_path
        };
        AttachmentDto {
            path: self.workspace_path.clone(),
            kind: AttachmentKindDto::File,
            selection: None,
            label: Some(format!("{label} ({size_label})")),
            mime_type: None,
            data_base64: None,
            name: Some(self.name.clone()),
            width: None,
            height: None,
        }
    }
}

fn normalize_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn workspace_relative_path(resolved_file: &Path, root: &Path) -> Option<String> {
    let root_resolved = std::fs::canonicalize(root).ok()?;
    let root_clean = skarn_fs::strip_verbatim_path(&root_resolved);
    if let Ok(rel) = resolved_file.strip_prefix(&root_clean) {
        let rel = normalize_slashes(rel);
        return (!rel.is_empty()).then_some(rel);
    }
    #[cfg(windows)]
    {
        let file_norm = normalize_slashes(resolved_file);
        let root_norm = normalize_slashes(&root_clean);
        let rest =
            strip_prefix_ascii_case_insensitive(&file_norm, root_norm.trim_end_matches('/'))?;
        let rel = rest.strip_prefix('/')?;
        (!rel.is_empty()).then(|| rel.to_string())
    }
    #[cfg(not(windows))]
    None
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
        let mut outside_att = PendingFileAttachment::from_path(&outside, Some(ws.path()))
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

        outside_att.display_path = "docs/spec.pdf".to_string();
        assert!(outside_att.to_attachment_dto().path.is_none());
    }
}
