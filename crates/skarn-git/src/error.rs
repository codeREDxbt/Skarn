//! Git error type (PLAN.md §8: every fallible operation returns a
//! `Result`; no silent failures).

/// Everything that can go wrong in the git surface.
///
/// The app shell maps this onto `SkarnError::Git` at the wiring seam
/// (`skarn-git` deliberately depends on no other workspace crate, per the
/// inter-crate rules in PLAN.md §5).
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    /// A libgit2 operation failed.
    #[error("git: {0}")]
    Git(#[from] git2::Error),
    /// A path that must stay inside the work tree escaped it (an absolute
    /// path outside the repository, a `..` component, a `.git` component).
    #[error("`{path}` is outside the repository")]
    PathEscape { path: String },
    /// A branch, remote, or revision name failed validation before it was
    /// used. The name is echoed — it is caller input, never a credential.
    #[error("invalid {kind} name `{name}`: {reason}")]
    InvalidName {
        kind: &'static str,
        name: String,
        reason: String,
    },
    /// A network operation (`fetch` / `pull` / `push`) failed. The message is
    /// already redacted: remote URLs never carry userinfo or tokens into an
    /// error or an event, and the length is bounded.
    #[error("git {operation} failed: {message}")]
    Network {
        operation: &'static str,
        message: String,
    },
    /// A network operation exceeded its wall-clock bound and was stopped, so a
    /// dead remote, a stalled transport helper or a blocking credential prompt
    /// can never hang the request path forever. `detail` is already redacted
    /// and bounded, like [`GitError::Network`].
    #[error("git {operation} timed out after {seconds}s and was stopped: {detail}")]
    Timeout {
        operation: &'static str,
        seconds: u64,
        detail: String,
    },
    /// A Skarn-side precondition failed (empty commit message, a bare repo,
    /// no git identity configured, no remote, a conflict that needs an
    /// explicit resolution…).
    #[error("{0}")]
    Other(String),
    /// The target directory is not inside a Git repository.
    #[error("`{path}` is not a git repository")]
    NotAGitRepo { path: String },
    /// The repository has no commits yet, so a linked worktree cannot branch
    /// from HEAD or a revision.
    #[error("git repository at `{path}` has no commits yet")]
    EmptyRepo { path: String },
    /// Refused to remove a managed worktree that still has uncommitted or
    /// untracked changes (caller may prompt the user and retry with `force`).
    #[error(
        "worktree `{path}` has uncommitted changes ({dirty_count} modified, {untracked_count} untracked)"
    )]
    DirtyWorktree {
        path: String,
        dirty_count: usize,
        untracked_count: usize,
    },
}

impl GitError {
    /// The stable error code the shell can branch on without parsing prose.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Git(_) => "git",
            Self::PathEscape { .. } => "path_escape",
            Self::InvalidName { .. } => "invalid_name",
            Self::Network { .. } => "network",
            Self::Timeout { .. } => "network_timeout",
            Self::Other(_) => "git",
            Self::NotAGitRepo { .. } => "not_a_git_repo",
            Self::EmptyRepo { .. } => "empty_repo",
            Self::DirtyWorktree { .. } => "dirty_worktree",
        }
    }
}
