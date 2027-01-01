//! Git status, staging, diff, branch, log, stash, merge, and network handle operations.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use skarn_protocol::{
    GitBranchDto, GitBranchesReplyDto, GitCommitReplyDto, GitConflictSideDto, GitDiffDto,
    GitFileDto, GitLogEntryDto, GitLogReplyDto, GitStashEntryDto, GitStashesReplyDto, GitStatusDto,
    WorkspacePath,
};

use super::{
    errors::{git_error, invalid_path_error, not_a_git_repo, WsResult},
    paths::workspace_relative_to,
    Workspace,
};

impl Workspace {
    /// Snapshot git status; a non-repository workspace is empty, not an error.
    pub fn git_status(&self) -> WsResult<skarn_protocol::GitStatusDto> {
        let git = self.git_lock();
        match git.as_ref() {
            Some(repo) => {
                let status = repo.status().map_err(git_error)?;
                Ok(self.git_status_to_dto(status))
            }
            None => Ok(GitStatusDto {
                branch: None,
                changed_paths: Vec::new(),
                staged_paths: Vec::new(),
                files: Vec::new(),
                conflicts: Vec::new(),
            }),
        }
    }

    /// Stage one workspace-relative path and return fresh status.
    pub fn git_stage(&self, rel: &str) -> WsResult<skarn_protocol::GitStatusDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stage(&abs_path).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Unstage one workspace-relative path and return fresh status.
    pub fn git_unstage(&self, rel: &str) -> WsResult<skarn_protocol::GitStatusDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.unstage(&abs_path).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Commit the index and return fresh status.
    pub fn git_commit(&self, message: &str) -> WsResult<skarn_protocol::GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.commit(message).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Return the unified diff for one workspace-relative path.
    ///
    /// A staged row shows the HEAD→index side; an unstaged row shows the
    /// index→worktree side. A file with both (git `MM`) shows both, staged
    /// first, so the panel never presents an empty diff for a staged row.
    pub fn git_diff(&self, rel: &str) -> WsResult<skarn_protocol::GitDiffDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let status = repo.status().map_err(git_error)?;
        let entry = status
            .entries
            .iter()
            .find(|entry| self.workspace_relative(&entry.abs_path).as_deref() == Some(&rel));

        let mut parts = Vec::new();
        if let Some(entry) = entry {
            if entry.is_staged() {
                let diff = repo.diff_index(&abs_path).map_err(git_error)?;
                parts.push(diff.to_unified());
            }
            if entry.has_worktree_changes() {
                let diff = repo.diff_workdir(&abs_path).map_err(git_error)?;
                parts.push(diff.to_unified());
            }
        }
        if parts.iter().all(|part| part.is_empty()) {
            // Not in status (a stale row or a path outside the repo): keep
            // the old worktree behavior rather than returning nothing.
            let diff = repo.diff_workdir(&abs_path).map_err(git_error)?;
            parts.push(diff.to_unified());
        }
        let unified_diff = parts
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");

        let path = WorkspacePath::new(&rel).map_err(invalid_path_error)?;
        Ok(GitDiffDto { path, unified_diff })
    }

    /// Every local branch, with the checked-out one marked `current`.
    pub fn git_branches(&self) -> WsResult<GitBranchesReplyDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let branches = repo.branches().map_err(git_error)?;
        Ok(GitBranchesReplyDto {
            branches: branches
                .into_iter()
                .map(|branch| GitBranchDto {
                    name: branch.name,
                    current: branch.is_current,
                })
                .collect(),
        })
    }

    /// Create a local branch at HEAD, optionally switching to it. If the
    /// switch fails the new branch is removed again, so the repository never
    /// keeps a branch the user did not get to use.
    pub fn git_create_branch(&self, name: &str, checkout: bool) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.create_branch(name, None).map_err(git_error)?;
        if checkout {
            if let Err(err) = repo.switch_branch(name) {
                let _ = repo.delete_branch(name);
                return Err(git_error(err));
            }
        }
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Check out a local branch (safe: local edits that would be overwritten
    /// abort the switch) and return fresh status.
    pub fn git_switch_branch(&self, name: &str) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.switch_branch(name).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Delete a local branch. The checked-out branch and an unmerged branch
    /// are refused, so the command can never orphan commits.
    pub fn git_delete_branch(&self, name: &str) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.delete_branch(name).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// The newest `count` commits reachable from HEAD, newest first. With
    /// `rel`, only commits that touched that workspace-relative path.
    pub fn git_log(&self, count: u32, rel: Option<&str>) -> WsResult<GitLogReplyDto> {
        let path = match rel {
            Some(rel) => {
                let rel = Self::normalize_relative(rel)?;
                Some(self.resolve_relative(&rel, true)?)
            }
            None => None,
        };
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let commits = repo
            .log(count as usize, path.as_deref())
            .map_err(git_error)?;
        Ok(GitLogReplyDto {
            commits: commits
                .into_iter()
                .map(|commit| GitLogEntryDto {
                    sha: commit.id,
                    summary: commit.summary,
                    author: commit.author_name,
                    timestamp: commit.time_unix,
                })
                .collect(),
        })
    }

    /// One commit's metadata, message, and bounded unified patch.
    pub fn git_show_commit(&self, sha: &str) -> WsResult<GitCommitReplyDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let detail = repo.show_commit(sha).map_err(git_error)?;
        let info = detail.info;
        // The panel needs a non-empty message to render the detail; a commit
        // with an empty message falls back to its summary, then its short id.
        let message = if !info.message.is_empty() {
            info.message
        } else if !info.summary.is_empty() {
            info.summary.clone()
        } else {
            info.short_id.clone()
        };
        Ok(GitCommitReplyDto {
            sha: info.id,
            summary: info.summary,
            author: info.author_name,
            timestamp: info.time_unix,
            message,
            unified_diff: detail.patch,
        })
    }

    /// Discard every local change to one path (working tree and index). An
    /// untracked or newly staged file is deleted; a conflicted path is refused.
    pub fn git_discard(&self, rel: &str) -> WsResult<GitStatusDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.discard_all(&abs_path).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Stage every working-tree change (adds, edits, deletions; never a
    /// conflicted entry, which needs an explicit resolution).
    pub fn git_stage_all(&self) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stage_all().map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Reset the whole index to HEAD.
    pub fn git_unstage_all(&self) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.unstage_all().map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Park the working tree + index in a new stash.
    pub fn git_stash_save(&self, message: Option<&str>) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stash_push(message).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Every stash entry, newest first.
    pub fn git_stash_list(&self) -> WsResult<GitStashesReplyDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let stashes = repo.stash_list().map_err(git_error)?;
        Ok(GitStashesReplyDto {
            stashes: stashes
                .into_iter()
                .map(|entry| GitStashEntryDto {
                    index: u32::try_from(entry.index).unwrap_or(u32::MAX),
                    message: entry.message,
                })
                .collect(),
        })
    }

    /// Apply `stash@{index}` and keep the entry.
    pub fn git_stash_apply(&self, index: u32) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stash_apply(index as usize).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Apply `stash@{index}` and drop it.
    pub fn git_stash_pop(&self, index: u32) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stash_pop(index as usize).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Drop `stash@{index}` without applying it.
    pub fn git_stash_drop(&self, index: u32) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stash_drop(index as usize).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Merge one local branch into the current HEAD. A fast-forward moves the
    /// branch; a true merge leaves the index staged (and reports conflicts in
    /// the returned status) for a later `git_commit`.
    pub fn git_merge(&self, branch: &str) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.merge_branch(branch).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Keep one side of a conflicted path and stage it as resolved.
    pub fn git_resolve_conflict(
        &self,
        rel: &str,
        side: GitConflictSideDto,
    ) -> WsResult<GitStatusDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let side = match side {
            GitConflictSideDto::Ours => skarn_git::ConflictSide::Ours,
            GitConflictSideDto::Theirs => skarn_git::ConflictSide::Theirs,
        };
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.resolve_conflict(&abs_path, side).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    // Fetch, pull and push deliberately live on [`GitNetwork`]: the desktop
    // captures this handle, drops the workspace guard, and only then runs the
    // bounded network call, so save/tree/search never queue behind it.
    /// Capture an owned handle to this workspace's repository for a network
    /// operation run outside the workspace mutex.
    pub fn git_network(&self) -> GitNetwork {
        GitNetwork {
            root: self.root.clone(),
            git: Arc::clone(&self.git),
        }
    }

    fn git_status_to_dto(&self, status: skarn_git::GitStatus) -> GitStatusDto {
        git_status_to_dto_at(&self.root, status)
    }
}

fn git_status_to_dto_at(root: &Path, status: skarn_git::GitStatus) -> GitStatusDto {
    let mut changed_paths = Vec::new();
    let mut staged_paths = Vec::new();
    let mut files = Vec::new();
    for entry in status.entries {
        let Some(rel) = workspace_relative_to(root, &entry.abs_path) else {
            continue;
        };
        let Ok(path) = WorkspacePath::new(rel) else {
            continue;
        };
        // P2: the two slots are independent — a file can be staged *and*
        // carry further working-tree edits. Record both facts per file so
        // the panel can render (and act on) each side separately.
        let staged = entry.staged != skarn_git::Slot::Unmodified;
        let worktree = entry.has_worktree_changes();
        if staged {
            staged_paths.push(path.clone());
        }
        changed_paths.push(path.clone());
        files.push(GitFileDto {
            path,
            staged,
            worktree,
        });
    }
    let conflicts = status
        .conflicts
        .iter()
        .filter_map(|path| {
            workspace_relative_to(root, path).and_then(|rel| WorkspacePath::new(rel).ok())
        })
        .collect();
    GitStatusDto {
        branch: status.branch,
        changed_paths,
        staged_paths,
        files,
        conflicts,
    }
}

/// A cheap, owned handle to the workspace's git repository.
///
/// It clones the shared `Arc<Mutex<Option<GitRepo>>>`, so the desktop can drop
/// the workspace guard and still run a bounded fetch/pull/push against the
/// *same* repository handle. The inner mutex keeps every git operation on one
/// repository serialized exactly as before, without the workspace mutex.
pub struct GitNetwork {
    root: PathBuf,
    git: Arc<Mutex<Option<skarn_git::GitRepo>>>,
}

impl GitNetwork {
    /// The canonical workspace root this handle was captured from.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Fetch from the branch's remote (or `origin`); output is redacted.
    pub fn fetch(&self) -> WsResult<GitStatusDto> {
        self.run(|repo| repo.fetch(None))
    }

    /// Pull the checked-out branch from its remote. A conflicted pull leaves
    /// the index and merge state in place for explicit resolution.
    pub fn pull(&self) -> WsResult<GitStatusDto> {
        self.run(|repo| repo.pull(None, None))
    }

    /// Push the checked-out branch to its remote, never forced.
    pub fn push(&self) -> WsResult<GitStatusDto> {
        self.run(|repo| repo.push(None, None))
    }

    /// Run one network operation on the captured repository, then map its
    /// fresh authoritative status. The workspace guard is not involved.
    fn run(
        &self,
        action: impl FnOnce(
            &skarn_git::GitRepo,
        ) -> Result<skarn_git::RemoteOutcome, skarn_git::GitError>,
    ) -> WsResult<GitStatusDto> {
        let git = self
            .git
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        action(repo).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(git_status_to_dto_at(&self.root, status))
    }
}
