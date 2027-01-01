//! Stable workspace error type and domain-specific error constructors.

use skarn_protocol::{BufferId, TextPosition};

/// A stable, machine-readable workspace service error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceError {
    /// Stable error code consumed by the frontend.
    pub code: &'static str,
    /// Human-readable detail (never required for control flow).
    pub message: String,
}

impl WorkspaceError {
    /// Construct an error with a stable code and a human-readable message.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for WorkspaceError {}

/// Result type returned by [super::Workspace] operations.
pub type WsResult<T> = Result<T, WorkspaceError>;

pub(super) fn invalid_rel(rel: &str) -> WorkspaceError {
    WorkspaceError::new(
        "invalid_path",
        format!("'{rel}' is not a safe workspace-relative path"),
    )
}

pub(super) fn invalid_path_error(err: skarn_protocol::ProtocolValidationError) -> WorkspaceError {
    WorkspaceError::new("invalid_path", err.to_string())
}

/// Map a search-engine failure: a bad regex is the user's typo
/// (`invalid_query`), a superseded search is not an error to retry
/// (`search_cancelled`), everything else is I/O.
pub(super) fn search_error(err: skarn_fs::search::SearchError) -> WorkspaceError {
    let code = match &err {
        skarn_fs::search::SearchError::InvalidPattern(_) => "invalid_query",
        skarn_fs::search::SearchError::Cancelled => "search_cancelled",
        _ => "io_error",
    };
    WorkspaceError::new(code, err.to_string())
}

pub(super) fn path_escape_error(path: &str) -> WorkspaceError {
    WorkspaceError::new(
        "path_escape",
        format!("'{path}' resolves outside the workspace root"),
    )
}

pub(super) fn unknown_buffer_error(id: &BufferId) -> WorkspaceError {
    WorkspaceError::new(
        "unknown_buffer",
        format!("buffer '{}' is not open", id.as_str()),
    )
}

pub(super) fn out_of_bounds_change(position: TextPosition) -> WorkspaceError {
    WorkspaceError::new(
        "invalid_change",
        format!(
            "text position {}:{} is outside the buffer",
            position.line, position.utf16_column
        ),
    )
}

pub(super) fn not_a_git_repo() -> WorkspaceError {
    WorkspaceError::new(
        "not_a_git_repo",
        "the current workspace is not inside a git repository",
    )
}

pub(super) fn git_error(err: skarn_git::GitError) -> WorkspaceError {
    let code = match &err {
        skarn_git::GitError::Timeout { .. } => "network_timeout",
        skarn_git::GitError::DirtyWorktree { .. } => "dirty_worktree",
        skarn_git::GitError::NotAGitRepo { .. } => "not_a_git_repo",
        skarn_git::GitError::EmptyRepo { .. } => "empty_repo",
        _ => "git_error",
    };
    WorkspaceError::new(code, err.to_string())
}
