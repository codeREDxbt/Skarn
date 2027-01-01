use super::*;

impl RuntimeBridge {
    pub fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.reload_git_repo_entries();
        self.resync_from_runtime();
        // Refresh any open diff tabs so stage/unstage/edit changes show immediately.
        let open_diff_keys: Vec<(WorkspacePath, bool)> = self
            .diffs
            .values()
            .map(|d| (d.path.clone(), d.staged))
            .collect();
        for (path, staged) in open_diff_keys {
            self.load_git_diff_into_cache(&path, staged);
        }
        cx.notify();
    }

    pub fn git_stage(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitStage { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = None;
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_unstage(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitUnstage { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = None;
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_discard(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitDiscard { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = Some(Ok(format!("Discarded changes in {normalized}.")));
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_commit(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            self.git_feedback = Some(Err("Commit message cannot be empty.".to_string()));
            cx.notify();
            return false;
        }
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitCommit {
                message: trimmed.to_string(),
            },
            None,
        ));
        match res {
            Ok(_) => {
                let short_sha = self.latest_git_short_sha();
                let summary = match short_sha {
                    Some(sha) => format!("Committed {sha}"),
                    None => format!("Committed: {trimmed}"),
                };
                self.git_feedback = Some(Ok(summary.clone()));
                self.push_toast(ToastTone::Ok, summary, Some(trimmed.to_string()), None, cx);
                self.refresh_git(cx);
                true
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    fn latest_git_short_sha(&self) -> Option<String> {
        let root = self.bootstrap.workspace.root.as_deref()?;
        let repo = skarn_git::GitRepo::open(Path::new(root)).ok()?;
        let commits = repo.log(1, None).ok()?;
        commits.into_iter().next().map(|c| c.short_id)
    }

    /// Commit staged changes (or stage all tracked/untracked workspace changes when
    /// nothing is staged yet) from the Right Inspector `Changes` rail, honoring
    /// workspace trust and refreshing status immediately.
    pub fn commit_workspace_changes(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = message.trim();
        if trimmed.is_empty() || self.git_op_in_flight {
            return false;
        }
        if !self.is_active_workspace_trusted() {
            let reason = "Trust this workspace to allow file edits and commands";
            self.trigger_untrusted_recovery(reason, None);
            self.git_feedback = Some(Err("Trust this workspace to commit changes.".to_string()));
            self.push_toast(
                ToastTone::Warn,
                "Workspace trust required",
                Some("Trust this workspace to commit changes.".to_string()),
                None,
                cx,
            );
            cx.notify();
            return false;
        }
        self.git_op_in_flight = true;
        cx.notify();

        let has_staged = self.git_entries.iter().any(|e| e.is_staged());
        if !has_staged {
            let stage_res = self
                .runtime
                .dispatch_result(self.envelope(FrontendCommand::GitStageAll, None));
            if let Err(err) = stage_res {
                self.git_op_in_flight = false;
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                return false;
            }
        }

        let commit_res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitCommit {
                message: trimmed.to_string(),
            },
            None,
        ));
        self.git_op_in_flight = false;
        match commit_res {
            Ok(_) => {
                let short_sha = self.latest_git_short_sha();
                let summary = match short_sha {
                    Some(sha) => format!("Committed {sha}"),
                    None => format!("Committed: {trimmed}"),
                };
                self.git_feedback = Some(Ok(summary.clone()));
                self.push_toast(ToastTone::Ok, summary, Some(trimmed.to_string()), None, cx);
                self.refresh_git(cx);
                true
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                self.refresh_git(cx);
                false
            }
        }
    }

    pub(super) fn load_git_diff_into_cache(&mut self, path: &WorkspacePath, staged: bool) {
        let mut file_diff = skarn_git::FileDiff::default();
        if let Some(root) = self.active_effective_workspace_root() {
            if let Ok(repo) = skarn_git::GitRepo::open(Path::new(root)) {
                let rel = Path::new(path.as_str());
                let res = if staged {
                    repo.diff_index(rel)
                } else {
                    repo.diff_workdir(rel)
                };
                if let Ok(d) = res {
                    file_diff = d;
                }
            }
        }
        let fallback_unified = file_diff.to_unified();
        self.diffs.insert(
            (path.as_str().to_string(), staged),
            ActiveDiffState {
                path: path.clone(),
                staged,
                file_diff,
                fallback_unified,
            },
        );
    }

    pub fn open_git_diff_tab(&mut self, rel_path: &str, staged: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.git_feedback = Some(Err(format!("Invalid diff path: {normalized}")));
            cx.notify();
            return;
        };
        self.load_git_diff_into_cache(&ws_path, staged);
        let tab = EditorTabKind::Diff {
            path: ws_path,
            staged,
        };
        if !self.open_tabs.contains(&tab) {
            self.open_tabs.push(tab.clone());
        }
        self.active_tab = Some(tab);
        self.agents_selected_diff = Some((normalized, staged));
        cx.notify();
    }

    pub fn select_agents_diff(&mut self, rel_path: &str, staged: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            return;
        };
        self.load_git_diff_into_cache(&ws_path, staged);
        self.agents_selected_diff = Some((normalized, staged));
        cx.notify();
    }

    pub fn clear_agents_diff(&mut self, cx: &mut Context<Self>) {
        self.agents_selected_diff = None;
        cx.notify();
    }

    pub fn diff_for(&self, rel_path: &str, staged: bool) -> Option<&ActiveDiffState> {
        let normalized = rel_path.replace('\\', "/");
        self.diffs.get(&(normalized, staged))
    }
}

pub(super) fn read_git_repo_entries(
    root: Option<&str>,
) -> (
    bool,
    Vec<skarn_git::FileStatus>,
    Option<String>,
    WorkingTreeDiffStats,
) {
    let Some(root_str) = root.filter(|s| !s.trim().is_empty()) else {
        return (false, Vec::new(), None, WorkingTreeDiffStats::default());
    };
    let Ok(repo) = skarn_git::GitRepo::open(Path::new(root_str)) else {
        return (false, Vec::new(), None, WorkingTreeDiffStats::default());
    };
    match repo.status() {
        Ok(status) => {
            let stats = compute_working_tree_diff_stats(&repo, &status.entries);
            (true, status.entries, status.branch, stats)
        }
        Err(_) => (true, Vec::new(), None, WorkingTreeDiffStats::default()),
    }
}

fn compute_working_tree_diff_stats(
    repo: &skarn_git::GitRepo,
    entries: &[skarn_git::FileStatus],
) -> WorkingTreeDiffStats {
    let mut additions = 0usize;
    let mut deletions = 0usize;
    const MAX_DIFF_STAT_FILES: usize = 64;
    for entry in entries.iter().take(MAX_DIFF_STAT_FILES) {
        if entry.staged != skarn_git::Slot::Unmodified {
            if let Ok(diff) = repo.diff_index(&entry.path) {
                let (a, d) = count_file_diff_lines(&diff);
                additions += a;
                deletions += d;
            }
        }
        if entry.worktree != skarn_git::Slot::Unmodified {
            if let Ok(diff) = repo.diff_workdir(&entry.path) {
                let (a, d) = count_file_diff_lines(&diff);
                additions += a;
                deletions += d;
            }
        }
    }
    WorkingTreeDiffStats {
        files: entries.len(),
        additions,
        deletions,
    }
}

fn count_file_diff_lines(diff: &skarn_git::FileDiff) -> (usize, usize) {
    let mut add = 0usize;
    let mut del = 0usize;
    for hunk in &diff.hunks {
        for line in &hunk.lines {
            match line.origin {
                '+' => add += 1,
                '-' => del += 1,
                _ => {}
            }
        }
    }
    (add, del)
}
