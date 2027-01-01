use crate::ids::WorkspacePath;
use serde::{Deserialize, Serialize};

/// Default history page size for `GitLog` when the caller omits `limit`.
pub(crate) fn default_git_log_limit() -> u32 {
    50
}

/// P2: one changed file's two *independent* git slots.
///
/// `changed_paths` / `staged_paths` below are the legacy flattened view and
/// cannot express a file that has a staged edit and *further* unstaged
/// edits on top. `staged` / `worktree` keep the index and working-tree
/// sides separate so the panel can show such a file in both of its
/// sections (and offer the right stage/unstage action on each).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitFileDto {
    pub path: WorkspacePath,
    /// Index side — `FileStatus.staged != Slot::Unmodified`.
    pub staged: bool,
    /// Working-tree side — `FileStatus::has_worktree_changes()`; an
    /// untracked file is worktree-only (`staged: false`, `worktree: true`).
    pub worktree: bool,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitStatusDto {
    pub branch: Option<String>,
    /// Legacy flattened view: every changed file, staged or not.
    pub changed_paths: Vec<WorkspacePath>,
    /// Legacy flattened view: files with an index (staged) change.
    pub staged_paths: Vec<WorkspacePath>,
    /// P2: the precise per-slot source. Additive and defaulted so old
    /// payloads (which omit the key) still deserialize; when empty, readers
    /// fall back to `changed_paths` / `staged_paths`.
    #[serde(default)]
    pub files: Vec<GitFileDto>,
    /// Additive: conflicted paths from the current merge/rebase, sorted. A
    /// conflicted path is *not* in `changed_paths` (its two status slots are
    /// unmodified); the panel renders it in the conflict banner instead.
    #[serde(default)]
    pub conflicts: Vec<WorkspacePath>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitDiffDto {
    pub path: WorkspacePath,
    pub unified_diff: String,
}
// ---------------------------------------------------------------------------
// Daily git reply DTOs (branches, history, stash).
//
// Field names match the shapes `GitPanelView.tsx` validates (`name`/`current`,
// `sha`/`summary`/`author`/`timestamp`, `index`/`message`). `CommandResultDto::
// Git` carries one of these; the authoritative file state still arrives as a
// `GitStatusChanged` event, and failures are `ProtocolErrorDto`.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitConflictSideDto {
    Ours,
    Theirs,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitBranchDto {
    pub name: String,
    /// Whether this is the checked-out branch (the panel's `current` field).
    pub current: bool,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitBranchesReplyDto {
    pub branches: Vec<GitBranchDto>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitLogEntryDto {
    /// Full hex object id.
    pub sha: String,
    /// First line of the message.
    pub summary: String,
    pub author: String,
    /// Author time, seconds since the Unix epoch.
    pub timestamp: i64,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitLogReplyDto {
    pub commits: Vec<GitLogEntryDto>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitCommitReplyDto {
    pub sha: String,
    pub summary: String,
    pub author: String,
    /// Author time, seconds since the Unix epoch.
    pub timestamp: i64,
    /// Full commit message (never empty: `git_commit` refuses an empty one).
    pub message: String,
    /// Unified patch, bounded by `skarn-git`'s `MAX_PATCH_BYTES`.
    pub unified_diff: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitStashEntryDto {
    pub index: u32,
    pub message: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitStashesReplyDto {
    pub stashes: Vec<GitStashEntryDto>,
}
/// The typed data reply of a read-only git command. The union is untagged
/// because each variant has a distinct required key; `GitPanelView` accepts
/// both this named-key shape and a bare array.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GitCommandReplyDto {
    Branches(GitBranchesReplyDto),
    Log(GitLogReplyDto),
    Commit(Box<GitCommitReplyDto>),
    Stashes(GitStashesReplyDto),
}
