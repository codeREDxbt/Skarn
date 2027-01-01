use super::*;

impl RuntimeBridge {
    // -----------------------------------------------------------------------
    // Dual-Window IDE Workspace, Explorer, Editor, Git & LSP Methods
    // -----------------------------------------------------------------------

    pub fn runtime(&self) -> Arc<SkarnRuntime> {
        Arc::clone(&self.runtime)
    }

    pub fn preferred_startup_surface(&self) -> StartupSurface {
        self.startup_surface
    }

    pub fn record_surface_focus(&self, surface: AppSurface) {
        self.runtime.record_surface_focus(surface);
    }

    pub fn workspace_root(&self) -> Option<&str> {
        self.bootstrap.workspace.root.as_deref()
    }

    /// Explicit workspace representation: `None` means `Scratch (No Project)` mode.
    pub fn active_project(&self) -> Option<WorkspaceProject> {
        let raw_root = self.bootstrap.workspace.root.as_deref()?.trim();
        if raw_root.is_empty() {
            return None;
        }
        let root = skarn_fs::strip_verbatim_prefix(raw_root).into_owned();
        let raw_name = self.bootstrap.workspace.display_name.trim();
        let name = if raw_name.is_empty() || raw_name == "No workspace open" {
            skarn_settings::project_basename(Path::new(&root))
        } else {
            raw_name.to_string()
        };
        Some(WorkspaceProject {
            root,
            name,
            branch: self.git_branch.clone(),
            is_git_repo: self.git_is_repo,
        })
    }

    pub fn is_scratch_mode(&self) -> bool {
        self.active_project().is_none()
    }

    pub fn workspace_display_name(&self) -> String {
        self.active_project()
            .map(|p| p.name)
            .unwrap_or_else(|| "Scratch".to_string())
    }

    /// Compact grounding label for composer badge & workspace switchers.
    pub fn workspace_badge_label(&self) -> String {
        match self.active_project() {
            Some(proj) => match proj.branch.as_deref().filter(|b| !b.is_empty()) {
                Some(branch) => format!("{} · {branch}", proj.name),
                None => proj.name,
            },
            None => "Scratch · No Project".to_string(),
        }
    }

    /// Deduplicated, verbatim-stripped recent project list ordered newest-first.
    pub fn recent_workspace_entries(&self) -> Vec<RecentWorkspaceEntry> {
        let active_key = self.active_project().map(|p| project_key(Some(&p.root)));
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_path = |raw: &str, name_hint: Option<&str>| {
            let clean = skarn_fs::strip_verbatim_prefix(raw.trim()).into_owned();
            if clean.is_empty() {
                return;
            }
            let key = project_key(Some(&clean));
            if !seen.insert(key.clone()) {
                return;
            }
            let name = name_hint
                .map(str::trim)
                .filter(|n| !n.is_empty() && *n != "No workspace open")
                .map(str::to_string)
                .unwrap_or_else(|| skarn_settings::project_basename(Path::new(&clean)));
            let is_trusted = self.runtime.is_workspace_trusted(Path::new(&clean));
            out.push(RecentWorkspaceEntry {
                is_active: active_key.as_deref() == Some(key.as_str()),
                path: clean,
                name,
                is_trusted,
            });
        };
        for p in &self.recent_workspaces {
            push_path(p, None);
        }
        for p in &self.bootstrap.recent_projects {
            push_path(&p.path, Some(&p.name));
        }
        out.truncate(skarn_settings::MAX_RECENT_PROJECTS);
        out
    }

    pub fn set_folder_picker_hook(&mut self, hook: FolderPickerHook) {
        self.folder_picker_hook = Some(hook);
    }

    fn record_recent_workspace(&mut self, clean_root: &str) {
        let clean = skarn_fs::strip_verbatim_prefix(clean_root.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        let key = project_key(Some(&clean));
        self.recent_workspaces
            .retain(|p| project_key(Some(p)) != key);
        self.recent_workspaces.insert(0, clean.clone());
        self.recent_workspaces
            .truncate(skarn_settings::MAX_RECENT_PROJECTS);
        self.last_workspace = Some(PathBuf::from(clean));
    }

    pub(super) fn sync_workspace_from_bootstrap(&mut self) {
        self.file_tree = self.bootstrap.file_tree.clone();
        self.file_tree_revision = self.file_tree_revision.wrapping_add(1);
        self.open_buffers = self.bootstrap.buffers.clone();
        self.active_buffer_id = self.bootstrap.active_buffer_id.clone();
        self.git_status = self.bootstrap.git.clone();
        self.diagnostics = self.bootstrap.diagnostics.clone();
        self.lsp_servers = self.bootstrap.lsp_servers.clone();
        self.scoped_grants = self.bootstrap.scoped_grants.clone();
        for w in &self.bootstrap.workflows {
            if !self.workflow_runs.iter().any(|r| r.run_id == w.run_id) {
                self.workflow_runs.push(WorkflowRunDto {
                    run_id: w.run_id.clone(),
                    name: w.name.clone(),
                    status: w.status,
                    phases: w
                        .phases
                        .iter()
                        .map(|name| skarn_protocol::WorkflowPhaseDto {
                            name: name.clone(),
                            status: w.status,
                        })
                        .collect(),
                    steps: w.steps.clone(),
                    reports: w.reports.clone(),
                    artifacts: w.artifacts.clone(),
                    phase_usage: w.phase_usage.clone(),
                    tokens: w.tokens,
                    cost_usd: w.cost_usd,
                    max_cost_usd: 5.0,
                    error: w.detail.clone(),
                });
            }
        }

        // Keep open diff tabs intact while pruning closed file tabs.
        let valid_ids: HashSet<BufferId> = self
            .open_buffers
            .iter()
            .map(|b| b.buffer_id.clone())
            .collect();
        self.open_tabs.retain(|tab| match tab {
            EditorTabKind::File(id) => valid_ids.contains(id),
            EditorTabKind::Diff { .. } | EditorTabKind::Binary { .. } => true,
        });
        for buf in &self.open_buffers {
            let tab = EditorTabKind::File(buf.buffer_id.clone());
            if !self.open_tabs.contains(&tab) {
                self.open_tabs.push(tab);
            }
        }
        if let Some(active) = &self.active_tab {
            if !self.open_tabs.contains(active) {
                self.active_tab = self
                    .active_buffer_id
                    .clone()
                    .map(EditorTabKind::File)
                    .or_else(|| self.open_tabs.first().cloned());
            }
        } else {
            self.active_tab = self
                .active_buffer_id
                .clone()
                .map(EditorTabKind::File)
                .or_else(|| self.open_tabs.first().cloned());
        }

        self.reload_git_repo_entries();
    }

    pub(super) fn upsert_buffer_snapshot(&mut self, buf: BufferSnapshotDto) {
        if let Some(existing) = self
            .open_buffers
            .iter_mut()
            .find(|b| b.buffer_id == buf.buffer_id)
        {
            *existing = buf.clone();
        } else {
            self.open_buffers.push(buf.clone());
        }
        let tab = EditorTabKind::File(buf.buffer_id);
        if !self.open_tabs.contains(&tab) {
            self.open_tabs.push(tab);
        }
    }

    pub fn reload_git_repo_entries(&mut self) {
        let (is_repo, entries, branch, diff_stats) =
            read_git_repo_entries(self.active_effective_workspace_root());
        self.git_is_repo = is_repo;
        self.git_entries = entries;
        self.git_diff_stats = diff_stats;
        if branch.is_some() {
            self.git_branch = branch;
        } else if self.git_status.branch.is_some() {
            self.git_branch = self.git_status.branch.clone();
        } else if !is_repo {
            self.git_branch = None;
        }
    }

    pub fn buffer_by_id(&self, id: &BufferId) -> Option<&BufferSnapshotDto> {
        self.open_buffers.iter().find(|b| &b.buffer_id == id)
    }

    pub fn active_buffer(&self) -> Option<&BufferSnapshotDto> {
        match &self.active_tab {
            Some(EditorTabKind::File(id)) => self.buffer_by_id(id),
            _ => self
                .active_buffer_id
                .as_ref()
                .and_then(|id| self.buffer_by_id(id)),
        }
    }

    pub fn diagnostics_for_path(&self, rel_path: &str) -> Vec<&DiagnosticDto> {
        let norm = rel_path.replace('\\', "/");
        self.diagnostics
            .iter()
            .filter(|d| d.path.as_str().replace('\\', "/") == norm)
            .collect()
    }

    pub fn diagnostic_counts(&self, rel_path: Option<&str>) -> (usize, usize) {
        let norm = rel_path.map(|p| p.replace('\\', "/"));
        let mut errors = 0usize;
        let mut warnings = 0usize;
        for d in &self.diagnostics {
            if let Some(target) = &norm {
                if d.path.as_str().replace('\\', "/") != *target {
                    continue;
                }
            }
            match d.severity {
                DiagnosticSeverity::Error => errors += 1,
                DiagnosticSeverity::Warning => warnings += 1,
                _ => {}
            }
        }
        (errors, warnings)
    }

    pub fn open_folder_at(&mut self, root: String, cx: &mut Context<Self>) {
        let clean_root = skarn_fs::strip_verbatim_prefix(root.trim()).into_owned();
        let prev_missing = self
            .active_session()
            .and_then(|s| s.project_path.clone().map(|p| (s.session_id.clone(), p)))
            .filter(|(_, p)| {
                let norm = skarn_fs::strip_verbatim_prefix(p.trim());
                !norm.is_empty() && !Path::new(norm.as_ref()).is_dir()
            });
        let env = self.envelope(FrontendCommand::OpenFolderAt { root: clean_root }, None);
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.trust_banner_dismissed_for = None;
        self.pending_untrusted_recovery = None;
        self.resync_from_runtime();
        self.permission_mode = self.runtime.effective_permission_mode();
        if ok {
            if let Some((sid, missing_path)) = prev_missing {
                self.relinked_missing_folder_sessions
                    .insert(sid, missing_path);
            }
            if let Some(ws_root) = self.workspace_root().map(str::to_string) {
                self.record_recent_workspace(&ws_root);
                self.save_gpui_preferences();
            }
        }
        cx.notify();
    }

    /// Detach the active workspace and return cleanly to `Scratch (No Project)`
    /// mode without closing open peer windows or wiping chat history.
    pub fn close_project(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::CloseFolder, None);
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.open_buffers.clear();
        self.active_buffer_id = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.git_entries.clear();
        self.git_branch = None;
        self.git_is_repo = false;
        self.git_diff_stats = WorkingTreeDiffStats::default();
        self.trust_banner_dismissed_for = None;
        self.pending_untrusted_recovery = None;
        self.resync_from_runtime();
        self.permission_mode = self.runtime.effective_permission_mode();
        if ok {
            self.last_workspace = None;
            self.save_gpui_preferences();
            self.push_toast(
                ToastTone::Info,
                "Project closed",
                Some("Returned to Scratch (No Project) mode.".into()),
                None,
                cx,
            );
        }
        cx.notify();
    }

    /// Open the native OS directory picker via GPUI `cx.prompt_for_paths`,
    /// or invoke the registered headless hook when running in tests.
    pub fn prompt_open_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(hook) = self.folder_picker_hook.clone() {
            if let Some(path) = hook() {
                self.open_folder_at(skarn_fs::display_path(&path), cx);
            }
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Project Folder".into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(path) = paths.into_iter().next() {
                    let clean = skarn_fs::display_path(&path);
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.open_folder_at(clean, cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Create and attach an isolated Git worktree for a parallel session so
    /// concurrent sessions do not collide on the main checkout.
    pub fn new_session_in_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(root_str) = self.workspace_root().map(str::to_string) else {
            self.push_toast(
                ToastTone::Warn,
                "No project open",
                Some("Open a Git repository before creating a worktree session.".into()),
                None,
                cx,
            );
            return;
        };
        let root_path = PathBuf::from(&root_str);
        let short_id = Uuid::new_v4().simple().to_string()[..6].to_string();
        let repo_name = skarn_settings::project_basename(&root_path);
        let wt_name = format!("{repo_name}-wt-{short_id}");
        let branch_name = format!("skarn/session-{short_id}");
        let parent_dir = root_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root_path.clone());
        let target_dir = parent_dir.join(".skarn-worktrees").join(&wt_name);

        self.push_toast(
            ToastTone::Info,
            "Creating worktree…",
            Some(branch_name.clone()),
            None,
            cx,
        );

        let bg = cx.background_executor().clone();
        let branch_for_task = branch_name.clone();
        let task = bg.spawn(async move {
            let repo = skarn_git::GitRepo::open(&root_path)
                .map_err(|err| ("Not a Git repository", err.to_string()))?;
            repo.create_worktree(&wt_name, &branch_for_task, &target_dir)
                .map_err(|err| {
                    (
                        "Could not create worktree",
                        skarn_fs::scrub_verbatim_prefixes(&err.to_string()),
                    )
                })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |bridge, cx| match result {
                Ok(wt_path) => {
                    let display_wt = skarn_fs::display_path(&wt_path);
                    bridge.open_folder_at(display_wt.clone(), cx);
                    bridge.new_session(cx);
                    bridge.push_toast(
                        ToastTone::Ok,
                        format!("Worktree created: {branch_name}"),
                        Some(display_wt),
                        None,
                        cx,
                    );
                }
                Err((title, detail)) => {
                    bridge.push_toast(
                        ToastTone::Error,
                        title,
                        Some(detail),
                        Some(SoundCue::Error),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::RefreshTree, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn close_folder(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::CloseFolder, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.resync_from_runtime();
        cx.notify();
    }

    /// Strictly resolve a candidate file path against the active workspace root ONLY.
    /// Rejects traversal escapes, symlinks escaping the workspace, and missing/non-file targets.
    pub fn resolve_workspace_file_path(&self, raw: &str) -> Option<String> {
        let root_str = self.bootstrap.workspace.root.as_deref()?;
        let root = std::fs::canonicalize(root_str).ok()?;
        let cleaned = raw
            .trim()
            .trim_matches(|c: char| matches!(c, '`' | '"' | '\''))
            .strip_prefix("./")
            .or_else(|| raw.trim().strip_prefix(".\\"))
            .unwrap_or(raw.trim());
        // Strip trailing `:line` or `:line:col` suffixes cleanly.
        let path_part = strip_line_col_suffix(cleaned);
        if path_part.is_empty()
            || path_part.contains('\0')
            || path_part.starts_with("http://")
            || path_part.starts_with("https://")
            || path_part.starts_with("mailto:")
        {
            return None;
        }
        let candidate_path = Path::new(path_part);
        let joined = if candidate_path.is_absolute() {
            candidate_path.to_path_buf()
        } else {
            root.join(candidate_path)
        };
        let canonical = std::fs::canonicalize(&joined).ok()?;
        if !canonical.starts_with(&root) || !canonical.is_file() {
            return None;
        }
        let rel = canonical.strip_prefix(&root).ok()?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            return None;
        }
        Some(rel_str)
    }
}
