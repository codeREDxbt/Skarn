//! Safe, opt-in per-session Git worktree management.
//!
//! Worktrees are stored **outside** the repository working tree under Skarn's
//! app-data directory (`<data_root>/<repo-hash>/<session-short-id>`) so
//! creating a session worktree never dirties `git status` in the main checkout.
//!
//! # Why `git` CLI instead of `git2` for worktree mutations?
//! `git2`'s worktree APIs hold Windows `.git` file handles longer, rely on
//! relative/absolute `gitdir` conventions that behave inconsistently across
//! drives/8.3 short paths, and lack `worktree remove --force` or safe selective
//! pruning. Using the real `git` executable with fixed argv (zero shell,
//! `CREATE_NO_WINDOW`, bounded pipe capture, and wall-clock timeout via
//! [`crate::net::run_git_command`]) avoids those quirks while keeping read-only
//! inspection (`inspect_worktree`) fast and in-process via `git2`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::branch::validate_branch_name;
use crate::net::{run_git_command, sanitize_remote_text};
use crate::{branch_name, path, GitError};

/// Wall-clock bound for a local `git worktree` subprocess.
const WORKTREE_TIMEOUT: Duration = Duration::from_secs(60);
/// Branch prefix for all Skarn-managed session worktrees.
pub const SKARN_WORKTREE_BRANCH_PREFIX: &str = "skarn/";

/// Metadata describing a Skarn-managed linked Git worktree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManagedWorktree {
    pub repo_root: PathBuf,
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub base_commit: String,
}

/// Live status snapshot of a worktree directory.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorktreeStatus {
    pub path: PathBuf,
    pub exists: bool,
    pub branch: Option<String>,
    pub dirty_count: usize,
    pub untracked_count: usize,
    pub ahead: usize,
    pub behind: usize,
}

impl WorktreeStatus {
    pub fn is_dirty(&self) -> bool {
        self.dirty_count > 0 || self.untracked_count > 0
    }
}

/// Summary of stale Skarn-managed worktree admin entries pruned.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorktreePruneReport {
    pub pruned_paths: Vec<PathBuf>,
}

/// Manages Skarn-owned linked Git worktrees under a dedicated external root
/// (typically `<app_data_dir>/worktrees`).
#[derive(Clone, Debug)]
pub struct WorktreeManager {
    data_root: PathBuf,
}

impl WorktreeManager {
    /// Construct a manager rooted at `data_root` (outside user repositories).
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self {
            data_root: path::normalize(&data_root.into()),
        }
    }

    /// Root directory under which all managed worktrees live.
    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// Deterministic directory path for a session's managed worktree:
    /// `<data_root>/<repo-hash>/<session-short-id>`.
    pub fn worktree_path_for(&self, repo_root: &Path, session_id: &str) -> PathBuf {
        let canonical = canonical_or_normalized(repo_root);
        let repo_hash = hash_path_hex(&canonical);
        let short_id = session_short_id(session_id);
        self.data_root.join(repo_hash).join(short_id)
    }

    /// Create an isolated linked Git worktree for `session_id` branching off
    /// `base_ref` (or `HEAD` when `None`).
    ///
    /// Supports named branches and detached `HEAD`. Returns structured errors
    /// when `repo_root` is not a Git repository or has zero commits.
    pub fn create_session_worktree(
        &self,
        repo_root: &Path,
        session_id: &str,
        base_ref: Option<&str>,
    ) -> Result<ManagedWorktree, GitError> {
        let repo = git2::Repository::discover(repo_root).map_err(|_| GitError::NotAGitRepo {
            path: path::normalize(repo_root).display().to_string(),
        })?;
        let canonical_repo = repo.workdir().map(canonical_or_normalized).ok_or_else(|| {
            GitError::Other("bare repositories are not supported for session worktrees".to_owned())
        })?;

        let requested_ref = base_ref
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("HEAD");
        let base_commit_obj = if requested_ref == "HEAD" {
            repo.head()
                .map_err(|err| {
                    if err.code() == git2::ErrorCode::UnbornBranch {
                        GitError::EmptyRepo {
                            path: canonical_repo.display().to_string(),
                        }
                    } else {
                        GitError::Git(err)
                    }
                })?
                .peel_to_commit()
                .map_err(|_| GitError::EmptyRepo {
                    path: canonical_repo.display().to_string(),
                })?
        } else {
            repo.revparse_single(requested_ref)
                .map_err(|_| {
                    GitError::Other(format!(
                        "base ref `{requested_ref}` does not resolve to a commit"
                    ))
                })?
                .peel_to_commit()
                .map_err(|_| {
                    GitError::Other(format!(
                        "base ref `{requested_ref}` does not resolve to a commit"
                    ))
                })?
        };
        let base_commit = base_commit_obj.id().to_string();

        // Pick a deterministic, collision-safe branch name and target path.
        let short_id = session_short_id(session_id);
        let repo_bucket = self.data_root.join(hash_path_hex(&canonical_repo));
        let (branch_name, target_path) =
            pick_unique_branch_and_path(&repo, &repo_bucket, &short_id)?;
        validate_branch_name(&branch_name)?;

        // Never create a managed worktree inside the repository itself.
        if is_same_or_within(&canonical_repo, &target_path) {
            return Err(GitError::PathEscape {
                path: target_path.display().to_string(),
            });
        }

        // Drop the libgit2 handle before calling `git worktree add` (important
        // on Windows so no repository file handle is held).
        drop(base_commit_obj);
        drop(repo);

        fs::create_dir_all(&repo_bucket).map_err(|err| {
            GitError::Other(format!(
                "cannot create worktree container `{}`: {err}",
                repo_bucket.display()
            ))
        })?;

        let args = vec![
            "worktree".to_owned(),
            "add".to_owned(),
            "-b".to_owned(),
            branch_name.clone(),
            "--".to_owned(),
            target_path.to_string_lossy().into_owned(),
            base_commit.clone(),
        ];
        let (status, stdout, stderr) =
            run_git_command(&canonical_repo, &args, "worktree_add", WORKTREE_TIMEOUT)?;
        if !status.success() {
            // Ensure no partial directory lingers after a failed creation.
            if target_path.exists() {
                let _ = remove_dir_resilient(&target_path);
            }
            let detail = sanitize_remote_text(if stderr.trim().is_empty() {
                &stdout
            } else {
                &stderr
            });
            return Err(GitError::Other(if detail.is_empty() {
                format!("git worktree add exited with {status}")
            } else {
                format!("git worktree add failed: {detail}")
            }));
        }

        Ok(ManagedWorktree {
            repo_root: canonical_repo,
            worktree_path: canonical_or_normalized(&target_path),
            branch_name,
            base_commit,
        })
    }

    /// Inspect a worktree directory for existence, current branch, dirty and
    /// untracked file counts, and ahead/behind counts vs. its upstream branch.
    pub fn inspect_worktree(&self, worktree_path: &Path) -> Result<WorktreeStatus, GitError> {
        let normalized = canonical_or_normalized(worktree_path);
        if !normalized.exists() {
            return Ok(WorktreeStatus {
                path: normalized,
                exists: false,
                branch: None,
                dirty_count: 0,
                untracked_count: 0,
                ahead: 0,
                behind: 0,
            });
        }
        let repo = git2::Repository::open(&normalized).map_err(|_| GitError::NotAGitRepo {
            path: normalized.display().to_string(),
        })?;
        let branch = branch_name(&repo);
        let mut options = git2::StatusOptions::new();
        options
            .include_untracked(true)
            .recurse_untracked_dirs(true)
            .renames_head_to_index(true);
        let statuses = repo.statuses(Some(&mut options))?;
        let mut dirty_count = 0usize;
        let mut untracked_count = 0usize;
        for entry in statuses.iter() {
            let flags = entry.status();
            if flags.contains(git2::Status::IGNORED) {
                continue;
            }
            if flags.contains(git2::Status::WT_NEW)
                && !flags.intersects(
                    git2::Status::INDEX_NEW
                        | git2::Status::INDEX_MODIFIED
                        | git2::Status::INDEX_DELETED
                        | git2::Status::INDEX_RENAMED
                        | git2::Status::INDEX_TYPECHANGE
                        | git2::Status::WT_MODIFIED
                        | git2::Status::WT_DELETED
                        | git2::Status::WT_RENAMED
                        | git2::Status::WT_TYPECHANGE
                        | git2::Status::CONFLICTED,
                )
            {
                untracked_count += 1;
            } else if flags.intersects(
                git2::Status::INDEX_NEW
                    | git2::Status::INDEX_MODIFIED
                    | git2::Status::INDEX_DELETED
                    | git2::Status::INDEX_RENAMED
                    | git2::Status::INDEX_TYPECHANGE
                    | git2::Status::WT_MODIFIED
                    | git2::Status::WT_DELETED
                    | git2::Status::WT_RENAMED
                    | git2::Status::WT_TYPECHANGE
                    | git2::Status::CONFLICTED,
            ) {
                dirty_count += 1;
            }
        }
        drop(statuses);
        let (ahead, behind) = ahead_behind(&repo);
        drop(repo);
        Ok(WorktreeStatus {
            path: normalized,
            exists: true,
            branch,
            dirty_count,
            untracked_count,
            ahead,
            behind,
        })
    }

    /// Safely remove a Skarn-managed session worktree.
    ///
    /// Refuses to remove a worktree with uncommitted changes or untracked files
    /// when `force == false`, returning [`GitError::DirtyWorktree`]. Refuses to
    /// remove any path outside [`Self::data_root`].
    pub fn remove_session_worktree(
        &self,
        repo_root: &Path,
        worktree_path: &Path,
        branch_name: Option<&str>,
        force: bool,
    ) -> Result<(), GitError> {
        let data_root_canon = canonical_or_normalized(&self.data_root);
        let wt_canon = canonical_or_normalized(worktree_path);
        if !is_strictly_within(&data_root_canon, &wt_canon) {
            return Err(GitError::PathEscape {
                path: wt_canon.display().to_string(),
            });
        }

        if !force && wt_canon.exists() {
            let status = self.inspect_worktree(&wt_canon)?;
            if status.is_dirty() {
                return Err(GitError::DirtyWorktree {
                    path: wt_canon.display().to_string(),
                    dirty_count: status.dirty_count,
                    untracked_count: status.untracked_count,
                });
            }
        }

        let repo_canon = canonical_or_normalized(repo_root);
        if repo_canon.exists() {
            let mut args = vec!["worktree".to_owned(), "remove".to_owned()];
            if force {
                args.push("--force".to_owned());
            }
            args.push("--".to_owned());
            args.push(wt_canon.to_string_lossy().into_owned());
            if let Err(err) =
                run_git_command(&repo_canon, &args, "worktree_remove", WORKTREE_TIMEOUT)
            {
                let unregistered = err
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("is not a working tree");
                if !force && !unregistered {
                    return Err(err);
                }
            }
        }

        if wt_canon.exists() {
            remove_dir_resilient(&wt_canon)?;
        }

        if repo_canon.exists() {
            let _ = self.prune_stale_skarn_worktrees(&repo_canon);
            // Clean up the managed branch when it uses the `skarn/` prefix.
            if let Some(branch) = branch_name
                .map(str::trim)
                .filter(|b| b.starts_with(SKARN_WORKTREE_BRANCH_PREFIX))
            {
                if validate_branch_name(branch).is_ok() {
                    let flag = if force { "-D" } else { "-d" };
                    let branch_args = vec![
                        "branch".to_owned(),
                        flag.to_owned(),
                        "--".to_owned(),
                        branch.to_owned(),
                    ];
                    let _ = run_git_command(
                        &repo_canon,
                        &branch_args,
                        "worktree_branch_delete",
                        WORKTREE_TIMEOUT,
                    );
                }
            }
        }

        Ok(())
    }

    /// Prune stale metadata **only** for dead worktrees that live under
    /// [`Self::data_root`]. User-created worktrees (including temporarily
    /// unmounted ones outside `data_root`) are never touched.
    pub fn prune_stale_skarn_worktrees(
        &self,
        repo_root: &Path,
    ) -> Result<WorktreePruneReport, GitError> {
        let repo = git2::Repository::discover(repo_root).map_err(|_| GitError::NotAGitRepo {
            path: path::normalize(repo_root).display().to_string(),
        })?;
        let common_dir = canonical_or_normalized(repo.commondir());
        drop(repo);

        let admin_dir = common_dir.join("worktrees");
        if !admin_dir.is_dir() {
            return Ok(WorktreePruneReport::default());
        }

        let data_root_canon = canonical_or_normalized(&self.data_root);
        let mut pruned_paths = Vec::new();
        let entries = fs::read_dir(&admin_dir).map_err(|err| {
            GitError::Other(format!(
                "cannot read git worktree metadata `{}`: {err}",
                admin_dir.display()
            ))
        })?;
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|ft| ft.is_symlink()) {
                continue;
            }
            let entry_dir = entry.path();
            if !entry_dir.is_dir() {
                continue;
            }
            let gitdir_file = entry_dir.join("gitdir");
            let Ok(raw_gitdir) = fs::read_to_string(&gitdir_file) else {
                continue;
            };
            let gitdir_trimmed = raw_gitdir.trim();
            if gitdir_trimmed.is_empty() {
                continue;
            }
            let raw_gitdir_path = Path::new(gitdir_trimmed);
            let gitdir_path = if raw_gitdir_path.is_absolute() {
                path::normalize(raw_gitdir_path)
            } else {
                path::normalize(&entry_dir.join(raw_gitdir_path))
            };
            let wt_path = match gitdir_path.file_name().and_then(|n| n.to_str()) {
                Some(".git") => gitdir_path
                    .parent()
                    .map(canonical_or_normalized)
                    .unwrap_or(gitdir_path),
                _ => canonical_or_normalized(&gitdir_path),
            };
            // Strictly scope pruning to Skarn-managed paths under `data_root`.
            if !is_strictly_within(&data_root_canon, &wt_path) {
                continue;
            }
            // Only prune if the managed worktree directory is gone or its `.git`
            // back-pointer file is missing.
            if wt_path.exists() && wt_path.join(".git").exists() {
                continue;
            }
            if remove_dir_resilient(&entry_dir).is_ok() {
                pruned_paths.push(wt_path);
            }
        }
        pruned_paths.sort();
        Ok(WorktreePruneReport { pruned_paths })
    }
}

fn pick_unique_branch_and_path(
    repo: &git2::Repository,
    repo_bucket: &Path,
    short_id: &str,
) -> Result<(String, PathBuf), GitError> {
    for attempt in 0..64u32 {
        let suffix = if attempt == 0 {
            short_id.to_owned()
        } else {
            format!("{short_id}-{}", attempt + 1)
        };
        let branch = format!("{SKARN_WORKTREE_BRANCH_PREFIX}{suffix}");
        let target = repo_bucket.join(&suffix);
        let branch_exists = repo.find_branch(&branch, git2::BranchType::Local).is_ok();
        if !branch_exists && !target.exists() {
            return Ok((branch, target));
        }
    }
    Err(GitError::Other(format!(
        "could not allocate a unique worktree branch for session `{short_id}`"
    )))
}

fn ahead_behind(repo: &git2::Repository) -> (usize, usize) {
    let Ok(head) = repo.head() else {
        return (0, 0);
    };
    if !head.is_branch() {
        return (0, 0);
    }
    let Some(local_oid) = head.target() else {
        return (0, 0);
    };
    let Ok(name) = head.shorthand() else {
        return (0, 0);
    };
    let Ok(local_branch) = repo.find_branch(name, git2::BranchType::Local) else {
        return (0, 0);
    };
    let Ok(upstream) = local_branch.upstream() else {
        return (0, 0);
    };
    let Some(upstream_oid) = upstream.get().target() else {
        return (0, 0);
    };
    repo.graph_ahead_behind(local_oid, upstream_oid)
        .unwrap_or((0, 0))
}

fn session_short_id(session_id: &str) -> String {
    let trimmed = session_id.trim();
    let base = trimmed.strip_prefix("sess-").unwrap_or(trimmed);
    let mut slug = String::new();
    for ch in base.chars() {
        let mapped = if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            ch.to_ascii_lowercase()
        } else {
            '-'
        };
        if slug.len() < 16 {
            slug.push(mapped);
        }
    }
    let slug = slug.trim_matches(['-', '_', '.']).to_owned();
    let hash = fnv1a_64(trimmed.as_bytes());
    let hex = format!("{:06x}", hash & 0x00ff_ffff);
    if slug.is_empty() {
        format!("s-{hex}")
    } else {
        format!("{slug}-{hex}")
    }
}

fn hash_path_hex(p: &Path) -> String {
    let folded = fold_path(p);
    format!("{:016x}", fnv1a_64(folded.as_bytes()))
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn canonical_or_normalized(p: &Path) -> PathBuf {
    let plain = path::normalize(p);
    if !plain.is_absolute() {
        return plain;
    }
    let mut probe = plain.clone();
    let mut tail = Vec::new();
    loop {
        match fs::canonicalize(&probe) {
            Ok(canon) => {
                let mut resolved = path::normalize(&canon);
                for part in tail.iter().rev() {
                    resolved.push(part);
                }
                return resolved;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => match probe.file_name() {
                Some(name) => {
                    tail.push(name.to_os_string());
                    if !probe.pop() {
                        return plain;
                    }
                }
                None => return plain,
            },
            Err(_) => return plain,
        }
    }
}

fn fold_path(p: &Path) -> String {
    let text = path::normalize(p).to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/').to_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn is_same_or_within(base: &Path, candidate: &Path) -> bool {
    let base_f = fold_path(base);
    let cand_f = fold_path(candidate);
    cand_f == base_f
        || cand_f
            .strip_prefix(&base_f)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn is_strictly_within(base: &Path, candidate: &Path) -> bool {
    let base_f = fold_path(base);
    let cand_f = fold_path(candidate);
    cand_f != base_f
        && cand_f
            .strip_prefix(&base_f)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Remove a directory resiliently, clearing read-only attributes on Windows
/// (git object files and packfiles may carry read-only flags) and retrying
/// briefly for transient handle releases.
fn remove_dir_resilient(dir: &Path) -> Result<(), GitError> {
    if !dir.exists() {
        return Ok(());
    }
    let mut last_err = None;
    for attempt in 0..4u32 {
        clear_readonly_recursive(dir);
        match fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(50 * u64::from(attempt + 1)));
                }
            }
        }
    }
    Err(GitError::Other(format!(
        "cannot remove `{}`: {}",
        dir.display(),
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown io error".to_owned())
    )))
}

#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)] // Windows-only: clears DOS read-only flag on git objects/packfiles before removal.
fn clear_readonly_recursive(dir: &Path) {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    if let Ok(meta) = fs::symlink_metadata(dir) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(dir, perms);
        }
        // Skip both symlinks and NTFS junctions/mount points (reparse points).
        if meta.is_dir()
            && !meta.file_type().is_symlink()
            && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
        {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    clear_readonly_recursive(&entry.path());
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn clear_readonly_recursive(_dir: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GitRepo;

    fn init_repo_with_commit(dir: &Path) -> GitRepo {
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        let raw = git2::Repository::init_opts(dir, &init_opts).expect("init repo");
        let mut cfg = raw.config().expect("cfg");
        cfg.set_str("user.name", "Skarn Test").expect("user.name");
        cfg.set_str("user.email", "skarn-test@example.com")
            .expect("user.email");
        drop(cfg);
        drop(raw);
        fs::write(dir.join("README.md"), "hello\n").expect("write readme");
        let repo = GitRepo::open(dir).expect("open");
        repo.stage(&dir.join("README.md")).expect("stage");
        repo.commit("initial commit").expect("commit");
        repo
    }

    #[test]
    fn worktree_lifecycle_isolation_dirty_guard_and_selective_prune() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo_dir = tmp.path().join("repo");
        let data_root = tmp.path().join("skarn-data").join("worktrees");
        let user_wt_dir = tmp.path().join("user-created-wt");
        let dead_user_wt_dir = tmp.path().join("dead-user-wt");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let main_repo = init_repo_with_commit(&repo_dir);
        let manager = WorktreeManager::new(&data_root);

        // Create a user-owned worktree outside Skarn's data_root and one dead user worktree.
        let (st, _, err) = run_git_command(
            &repo_dir,
            &[
                "worktree".into(),
                "add".into(),
                "-b".into(),
                "user/feature".into(),
                "--".into(),
                user_wt_dir.to_string_lossy().into_owned(),
                "HEAD".into(),
            ],
            "test_user_wt",
            WORKTREE_TIMEOUT,
        )
        .expect("spawn user wt");
        assert!(st.success(), "user wt failed: {err}");

        let (st2, _, err2) = run_git_command(
            &repo_dir,
            &[
                "worktree".into(),
                "add".into(),
                "-b".into(),
                "user/dead".into(),
                "--".into(),
                dead_user_wt_dir.to_string_lossy().into_owned(),
                "HEAD".into(),
            ],
            "test_dead_user_wt",
            WORKTREE_TIMEOUT,
        )
        .expect("spawn dead user wt");
        assert!(st2.success(), "dead user wt failed: {err2}");
        remove_dir_resilient(&dead_user_wt_dir).expect("delete dead user wt dir");

        // Create managed session worktree outside the main checkout.
        let wt = manager
            .create_session_worktree(&repo_dir, "sess-alpha-1234", None)
            .expect("create session worktree");
        assert!(wt.worktree_path.exists());
        assert!(wt
            .worktree_path
            .starts_with(canonical_or_normalized(&data_root)));
        assert!(!wt
            .worktree_path
            .starts_with(canonical_or_normalized(&repo_dir)));
        assert!(wt.branch_name.starts_with(SKARN_WORKTREE_BRANCH_PREFIX));

        // Main checkout must remain 100% clean.
        assert!(main_repo.status().expect("main status").entries.is_empty());

        // Modify tracked file and add untracked file inside the worktree.
        fs::write(wt.worktree_path.join("README.md"), "modified in worktree\n").expect("modify");
        fs::write(wt.worktree_path.join("scratch.txt"), "new file\n").expect("untracked");
        assert!(main_repo
            .status()
            .expect("main still clean")
            .entries
            .is_empty());

        let status = manager
            .inspect_worktree(&wt.worktree_path)
            .expect("inspect dirty");
        assert!(status.exists);
        assert_eq!(status.branch.as_deref(), Some(wt.branch_name.as_str()));
        assert_eq!(status.dirty_count, 1);
        assert_eq!(status.untracked_count, 1);
        assert!(status.is_dirty());

        // Refuses removal when dirty and force == false.
        let err = manager
            .remove_session_worktree(&repo_dir, &wt.worktree_path, Some(&wt.branch_name), false)
            .expect_err("dirty worktree must fail without force");
        assert_eq!(err.code(), "dirty_worktree");
        assert!(matches!(
            err,
            GitError::DirtyWorktree {
                dirty_count: 1,
                untracked_count: 1,
                ..
            }
        ));
        assert!(wt.worktree_path.exists());

        // Create a second managed worktree, delete its directory behind git's back, and prune.
        let stale = manager
            .create_session_worktree(&repo_dir, "sess-stale-5678", None)
            .expect("create stale worktree");
        remove_dir_resilient(&stale.worktree_path).expect("simulate missing stale dir");
        let report = manager
            .prune_stale_skarn_worktrees(&repo_dir)
            .expect("prune stale");
        assert_eq!(report.pruned_paths.len(), 1);
        assert_eq!(
            fold_path(&report.pruned_paths[0]),
            fold_path(&stale.worktree_path)
        );

        // User-created worktrees (both live and dead!) must NOT have been pruned or removed.
        assert!(user_wt_dir.exists());
        let (list_st, list_out, _) = run_git_command(
            &repo_dir,
            &["worktree".into(), "list".into(), "--porcelain".into()],
            "list_wt",
            WORKTREE_TIMEOUT,
        )
        .expect("list wt");
        assert!(list_st.success());
        assert!(list_out.contains("user/feature"));
        assert!(list_out.contains("user/dead"));

        // Force-remove the dirty session worktree cleanly.
        manager
            .remove_session_worktree(&repo_dir, &wt.worktree_path, Some(&wt.branch_name), true)
            .expect("force remove");
        assert!(!wt.worktree_path.exists());
        assert!(user_wt_dir.exists());
        assert!(main_repo
            .status()
            .expect("main clean after cleanup")
            .entries
            .is_empty());
    }

    #[test]
    fn non_git_and_empty_repo_guards_return_clean_errors() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let plain_dir = tmp.path().join("plain-folder");
        let data_root = tmp.path().join("worktrees");
        fs::create_dir_all(&plain_dir).expect("mkdir plain");

        let manager = WorktreeManager::new(&data_root);
        let err = manager
            .create_session_worktree(&plain_dir, "sess-nogit", None)
            .expect_err("non-git must fail");
        assert_eq!(err.code(), "not_a_git_repo");
        assert!(!data_root.exists(), "no partial worktree dirs created");

        // Empty repo with zero commits.
        let empty_repo = tmp.path().join("empty-repo");
        fs::create_dir_all(&empty_repo).expect("mkdir empty");
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        git2::Repository::init_opts(&empty_repo, &init_opts).expect("init empty");
        let err = manager
            .create_session_worktree(&empty_repo, "sess-empty", None)
            .expect_err("empty repo must fail");
        assert_eq!(err.code(), "empty_repo");
        assert!(!data_root.exists(), "no partial worktree dirs created");
    }

    #[test]
    fn create_worktree_supports_detached_head_and_avoids_branch_collisions() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo_dir = tmp.path().join("repo");
        let data_root = tmp.path().join("worktrees");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");
        let _repo = init_repo_with_commit(&repo_dir);

        // Detach HEAD.
        let raw = git2::Repository::open(&repo_dir).expect("open raw");
        let head_oid = raw.head().expect("head").target().expect("oid");
        raw.set_head_detached(head_oid).expect("detach");
        drop(raw);

        let manager = WorktreeManager::new(&data_root);
        let wt1 = manager
            .create_session_worktree(&repo_dir, "sess-same", None)
            .expect("wt1");
        let wt2 = manager
            .create_session_worktree(&repo_dir, "sess-same", None)
            .expect("wt2 collision-safe");
        assert_ne!(wt1.branch_name, wt2.branch_name);
        assert_ne!(wt1.worktree_path, wt2.worktree_path);
        assert_eq!(wt1.base_commit, head_oid.to_string());
        assert_eq!(wt2.base_commit, head_oid.to_string());
    }
}
