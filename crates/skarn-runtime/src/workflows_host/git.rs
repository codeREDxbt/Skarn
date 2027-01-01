//! Read-only git queries (`skarn-git` and bounded `git` CLI reads) for [`WorkflowHost`].

use std::process::Stdio;

use skarn_git::GitRepo;
use skarn_workflow::{GitCommit, HostError};

use super::{
    config::{WorkflowHostConfig, DEFAULT_GIT_LOG_COUNT, MAX_GIT_LOG_COUNT},
    files::workspace_relative_path,
    WorkflowHost,
};

/// Key-bearing names the host strips from any child it starts itself.
const SECRET_ENV_VARS: [&str; 3] = [
    "SKARN_API_KEY",
    "SELORA_API_KEY", // skarn-v1-migration-compat
    "OPENAI_API_KEY",
];

impl WorkflowHost {
    fn open_repo(&self) -> Result<GitRepo, HostError> {
        GitRepo::open(&self.root).map_err(|err| {
            HostError::new(format!(
                "`{}` does not expose a git repository: {err}",
                self.root_display
            ))
        })
    }

    /// Run a fixed, read-only git command in the workspace, with the gateway
    /// key removed from the child's environment.
    fn git_command(&self, args: &[String]) -> Result<std::process::Output, HostError> {
        let mut command = skarn_core::hidden_std_command("git");
        command
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in SECRET_ENV_VARS {
            command.env_remove(name);
        }
        command.args(args);
        command.output().map_err(|err| {
            HostError::new(format!(
                "this git read needs the `git` CLI, which could not be started: {err}"
            ))
        })
    }

    fn git_stdout(&self, args: &[String]) -> Result<String, HostError> {
        let output = self.git_command(args)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(HostError::new(format!(
                "`git {}` failed: {}",
                args.join(" "),
                stderr.trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn reject_oversize_diff(&self, diff: String) -> Result<String, HostError> {
        if diff.len() > self.config.max_read_bytes {
            return Err(HostError::new(format!(
                "the diff is {} bytes, over the {}-byte cap — pass a path to narrow it",
                diff.len(),
                self.config.max_read_bytes
            )));
        }
        Ok(diff)
    }

    /// Append the staged (HEAD→index) and unstaged (index→worktree) sides of
    /// one workspace file, exactly like the git panel chooses a row's diff.
    fn push_workspace_diff(
        &self,
        repo: &GitRepo,
        relative: &str,
        parts: &mut Vec<String>,
    ) -> Result<(), HostError> {
        let absolute = self.root.join(relative);
        let index = repo
            .diff_index(&absolute)
            .map_err(|err| HostError::new(format!("git diff `{relative}` failed: {err}")))?;
        if !index.is_empty() {
            parts.push(index.to_unified());
        }
        let worktree = repo
            .diff_workdir(&absolute)
            .map_err(|err| HostError::new(format!("git diff `{relative}` failed: {err}")))?;
        if !worktree.is_empty() {
            parts.push(worktree.to_unified());
        }
        Ok(())
    }

    pub(super) fn git_changed_files_inner(
        &self,
        base: Option<&str>,
    ) -> Result<Vec<String>, HostError> {
        self.ensure_running()?;
        match base {
            None => {
                let repo = self.open_repo()?;
                let status = repo
                    .status()
                    .map_err(|err| HostError::new(format!("git status failed: {err}")))?;
                let mut paths: Vec<String> = status
                    .entries
                    .iter()
                    .filter_map(|entry| self.workspace_relative(&entry.abs_path))
                    .collect();
                paths.sort();
                paths.dedup();
                Ok(paths)
            }
            Some(base) => {
                let base = validate_rev(base)?;
                let stdout = self.git_stdout(&[
                    "diff".to_owned(),
                    "--no-ext-diff".to_owned(),
                    "--no-textconv".to_owned(),
                    "--name-only".to_owned(),
                    base,
                    "--".to_owned(),
                    ".".to_owned(),
                ])?;
                Ok(cap_lines(&stdout, &self.config))
            }
        }
    }

    pub(super) fn git_diff_inner(
        &self,
        base: Option<&str>,
        path: Option<&str>,
    ) -> Result<String, HostError> {
        self.ensure_running()?;
        let relative = path.map(workspace_relative_path).transpose()?;

        match base {
            None => {
                let repo = self.open_repo()?;
                let status = repo
                    .status()
                    .map_err(|err| HostError::new(format!("git status failed: {err}")))?;
                let mut parts = Vec::new();
                if let Some(relative) = &relative {
                    self.push_workspace_diff(&repo, relative, &mut parts)?;
                } else {
                    for entry in &status.entries {
                        let Some(entry_path) = self.workspace_relative(&entry.abs_path) else {
                            continue;
                        };
                        self.push_workspace_diff(&repo, &entry_path, &mut parts)?;
                    }
                }
                self.reject_oversize_diff(
                    parts
                        .into_iter()
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            }
            Some(base) => {
                let base = validate_rev(base)?;
                let mut args = vec![
                    "diff".to_owned(),
                    "--no-ext-diff".to_owned(),
                    "--no-textconv".to_owned(),
                    base,
                ];
                match &relative {
                    Some(relative) => {
                        args.push("--".to_owned());
                        args.push(relative.clone());
                    }
                    None => {
                        // `.` keeps a subdirectory workspace from reporting the
                        // whole enclosing repository.
                        args.push("--".to_owned());
                        args.push(".".to_owned());
                    }
                }
                let diff = self.git_stdout(&args)?;
                self.reject_oversize_diff(diff)
            }
        }
    }

    pub(super) fn git_status_inner(&self) -> Result<String, HostError> {
        self.ensure_running()?;
        let repo = self.open_repo()?;
        let status = repo
            .status()
            .map_err(|err| HostError::new(format!("git status failed: {err}")))?;

        let mut out = String::new();
        match status.branch.as_deref() {
            Some(branch) => out.push_str(&format!("On branch {branch}\n")),
            None => out.push_str("HEAD is detached\n"),
        }
        let entries: Vec<_> = status
            .entries
            .iter()
            .filter(|entry| self.workspace_relative(&entry.abs_path).is_some())
            .collect();
        if entries.is_empty() {
            out.push_str("nothing to commit, working tree clean\n");
            return Ok(out);
        }
        out.push_str("Changes:\n");
        for entry in entries {
            let Some(relative) = self.workspace_relative(&entry.abs_path) else {
                continue;
            };
            let (staged, worktree) = if entry.is_untracked() {
                ('?', '?')
            } else {
                (entry.staged.letter(), entry.worktree.letter())
            };
            out.push_str(&format!("{staged}{worktree} {relative}\n"));
        }
        Ok(truncate_text(out, self.config.max_read_bytes))
    }

    pub(super) fn git_log_inner(&self, count: Option<usize>) -> Result<Vec<GitCommit>, HostError> {
        self.ensure_running()?;
        let count = count
            .unwrap_or(DEFAULT_GIT_LOG_COUNT)
            .clamp(1, MAX_GIT_LOG_COUNT);
        let output = self.git_command(&[
            "log".to_owned(),
            "-n".to_owned(),
            count.to_string(),
            "--format=%h%x09%s".to_owned(),
            "--".to_owned(),
        ])?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // An unborn HEAD (fresh repository) has no history yet; that is an
            // empty log, not a failure.
            if stderr.contains("does not have any commits")
                || stderr.contains("unknown revision")
                || stderr.contains("bad default revision")
            {
                return Ok(Vec::new());
            }
            return Err(HostError::new(format!(
                "`git log` failed: {}",
                stderr.trim()
            )));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut commits = Vec::new();
        let mut bytes = 0usize;
        for line in stdout.lines() {
            let Some((sha, summary)) = line.split_once('\t') else {
                continue;
            };
            if bytes.saturating_add(sha.len() + summary.len()) > self.config.max_read_bytes {
                break;
            }
            bytes += sha.len() + summary.len();
            commits.push(GitCommit {
                sha: sha.to_owned(),
                summary: summary.to_owned(),
            });
        }
        Ok(commits)
    }
}

/// Reject a `base` that would be read as a git option or carry shell-ish
/// bytes. `HEAD~1`, `main`, `origin/main` and `v1.2.3` all pass.
fn validate_rev(base: &str) -> Result<String, HostError> {
    let base = base.trim();
    let valid = !base.is_empty()
        && !base.starts_with('-')
        && base.chars().all(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | '~' | '^' | '@')
        });
    if valid {
        Ok(base.to_owned())
    } else {
        Err(HostError::new(format!(
            "`{base}` is not a safe git revision (letters, digits, `/._~^@-`; never a leading `-`)"
        )))
    }
}

fn cap_lines(text: &str, config: &WorkflowHostConfig) -> Vec<String> {
    let mut lines = Vec::new();
    let mut bytes = 0usize;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if lines.len() >= config.max_items
            || bytes.saturating_add(line.len()) > config.max_read_bytes
        {
            break;
        }
        bytes += line.len();
        lines.push(line.to_owned());
    }
    lines
}

fn truncate_text(mut text: String, limit: usize) -> String {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}
