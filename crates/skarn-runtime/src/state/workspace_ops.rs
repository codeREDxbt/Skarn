use skarn_protocol::{
    CommandResultDto, FrontendEvent, ProtocolErrorDto, RecentProjectDto, RequestId, WorkspaceId,
};
use std::{
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
};

use crate::lsp_bridge::LspBridge;
use crate::workspace::{Workspace, WorkspaceError};

use super::settings_helpers::load_workspace_overrides;
use super::{workspace_id_for, SkarnRuntime};

impl SkarnRuntime {
    /// Persist opened workspace folder into `recent_projects` (in memory and,
    /// when a dedicated settings path is configured, in `settings.json`).
    pub(super) fn record_recent_project(&self, root: &std::path::Path) {
        let now_ms = skarn_ai::now_millis();
        let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let name = skarn_settings::project_basename(&canonical);
        let path_str = skarn_fs::display_path(&canonical);
        if self.preferences_path.is_some() {
            match self.layout_store.load_settings() {
                Ok(mut settings) => {
                    settings.record_recent_project(&canonical, now_ms);
                    let dtos: Vec<RecentProjectDto> = settings
                        .recent_projects
                        .iter()
                        .map(|p| RecentProjectDto {
                            path: skarn_fs::strip_verbatim_prefix(&p.path).into_owned(),
                            name: p.name.clone(),
                            last_opened_at: p.last_opened_at,
                        })
                        .collect();
                    if let Err(err) = self.layout_store.save_settings(&settings) {
                        self.record_settings_save_warning(&err);
                    } else {
                        self.clear_settings_save_warning();
                    }
                    *self
                        .recent_projects
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = dtos;
                    return;
                }
                Err(err) => {
                    self.record_settings_save_warning(&err);
                }
            }
        }
        let mut guard = self
            .recent_projects
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        #[cfg(windows)]
        {
            let key = |path: &str| {
                skarn_fs::strip_verbatim_prefix(path.trim())
                    .replace('\\', "/")
                    .trim_end_matches('/')
                    .to_ascii_lowercase()
            };
            let new_key = key(&path_str);
            guard.retain(|entry| key(&entry.path) != new_key);
        }
        #[cfg(not(windows))]
        guard.retain(|entry| entry.path != path_str);
        guard.insert(
            0,
            RecentProjectDto {
                path: path_str,
                name,
                last_opened_at: now_ms,
            },
        );
        guard.truncate(skarn_settings::MAX_RECENT_PROJECTS);
    }

    /// Attach a workspace root: the service for the explorer/editor/Git and
    /// the agent engine's tool root move together, so "open a folder" means
    /// one thing for the whole app.
    pub(super) fn attach_workspace(&self, root: PathBuf) -> Result<(), WorkspaceError> {
        // A root change must not lose or leak the previous root's recovery
        // data: write its remaining dirty buffers (or clear the snapshot when
        // the old workspace is clean) before its buffers disappear.
        self.hot_exit_save_sync();
        let workspace = Workspace::open(root)?;
        // A terminal is rooted at the workspace it was opened in; switching
        // roots kills every session (and its process tree) before the new
        // workspace becomes visible.
        self.terminals.close_all();
        // The old root's servers must die before the new workspace becomes
        // visible; `reset_lsp` also invalidates any event still in flight.
        self.begin_workspace_switch();
        let root = workspace.root().to_path_buf();
        let ws_id = workspace_id_for(&root);
        self.record_recent_project(&root);
        let is_trusted = self
            .layout_store
            .load_settings()
            .map(|s| s.is_workspace_trusted(&root))
            .unwrap_or(false);
        self.trust.set_trusted(is_trusted);
        if !is_trusted {
            self.sessions.revoke_live_trust();
        }
        let overrides = load_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id);
        self.trust.set_workspace_local_only(overrides.local_only);
        self.sessions
            .set_workspace_provider_order(overrides.provider_order);
        self.refresh_decision_view_in_memory();
        self.sessions().set_workspace_root(Some(root.clone()));
        self.plane_updater.set_workspace_root(Some(root.clone()));
        let rules_dto = self.sessions.load_and_cache_rules(&root, is_trusted);
        self.record_event(FrontendEvent::RulesLoaded(rules_dto), None);
        *self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(workspace);
        *self
            .workspace_root
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(root);
        *self
            .active_buffer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.hot_exit_digests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
        Ok(())
    }

    /// Close the open folder: no buffers, no language servers, no
    /// diagnostics. The bootstrap then reports the no-workspace state.
    pub(super) fn detach_workspace(&self) {
        // Snapshot the remaining dirty buffers before they disappear; a clean
        // workspace removes its snapshot instead of leaving a stale one.
        self.hot_exit_save_sync();
        self.terminals.close_all();
        self.begin_workspace_switch();
        self.trust.set_workspace_local_only(None);
        let global_trusted = self
            .layout_store
            .load_settings()
            .map(|s| s.agent.workspace_trusted)
            .unwrap_or(false);
        self.trust.set_trusted(global_trusted);
        self.sessions.set_workspace_provider_order(None);
        self.refresh_decision_view_in_memory();
        self.sessions().set_workspace_root(None);
        self.plane_updater.set_workspace_root(None);
        *self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        *self
            .workspace_root
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.hot_exit_digests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
    }

    // Withdraw the published root before shutdown. Lazy LSP start stays
    // disabled until the new workspace and its trust state are both installed.
    pub(super) fn begin_workspace_switch(&self) {
        self.workspace_root
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        self.reset_lsp();
    }

    /// Invalidate and drop the language-server bridge. The epoch bump makes
    /// any event the old manager already queued a no-op.
    pub(super) fn reset_lsp(&self) {
        let previous = {
            let mut guard = self.lsp.lock().unwrap_or_else(|p| p.into_inner());
            self.lsp_epoch.fetch_add(1, Ordering::SeqCst);
            guard.take()
        };
        if let Some(bridge) = previous {
            bridge.shutdown();
        }
    }

    /// The live bridge's diagnostics and server states (empty before the
    /// first editor command started it).
    pub(super) fn lsp_snapshot(
        &self,
    ) -> (
        Vec<skarn_protocol::DiagnosticDto>,
        Vec<skarn_protocol::LspServerStateDto>,
    ) {
        let guard = self.lsp.lock().unwrap_or_else(|poison| poison.into_inner());
        match guard.as_ref() {
            Some(bridge) => (bridge.diagnostics(), bridge.server_states()),
            None => (Vec::new(), Vec::new()),
        }
    }

    /// Map a workspace-service failure onto the wire error shape.
    pub(super) fn workspace_error(error: WorkspaceError) -> ProtocolErrorDto {
        ProtocolErrorDto {
            code: error.code.into(),
            message: error.message,
            retryable: error.code == "stale_buffer_version" || error.code == "io_error",
            ..Default::default()
        }
    }

    /// The typed error every workspace command answers before a folder is open.
    pub(super) fn no_workspace_error() -> ProtocolErrorDto {
        ProtocolErrorDto {
            code: "no_workspace".into(),
            message: "Open a folder first.".into(),
            retryable: false,
            ..Default::default()
        }
    }

    /// Run `action` against the open workspace, or answer the typed
    /// `no_workspace` error the empty states already handle.
    pub(super) fn with_workspace<T>(
        &self,
        action: impl FnOnce(&Workspace) -> Result<T, WorkspaceError>,
    ) -> Result<T, ProtocolErrorDto> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match guard.as_ref() {
            Some(workspace) => action(workspace).map_err(Self::workspace_error),
            None => Err(Self::no_workspace_error()),
        }
    }

    /// Run a Git command against the active session's effective workspace root
    /// (its linked worktree when isolated, otherwise the open workspace).
    pub(super) fn with_effective_git_workspace<T>(
        &self,
        action: impl FnOnce(&Workspace) -> Result<T, WorkspaceError>,
    ) -> Result<T, ProtocolErrorDto> {
        if let Some(root) = self.sessions.active_worktree_root() {
            let ws = Workspace::open(root).map_err(Self::workspace_error)?;
            return action(&ws).map_err(Self::workspace_error);
        }
        self.with_workspace(action)
    }

    /// Canonical effective workspace root for the active session.
    pub fn active_effective_workspace_root(&self) -> Option<PathBuf> {
        self.sessions
            .active_effective_workspace_root()
            .or_else(|| self.workspace_root_path())
    }

    /// Access the Skarn-managed Git worktree manager rooted under `app_data_dir/worktrees`.
    pub fn worktree_manager(&self) -> skarn_git::WorktreeManager {
        self.sessions.worktree_manager()
    }

    /// Prepare one interactive search: read the root without the workspace
    /// mutex, then cancel the search already running on that root.
    ///
    /// Cancelling here — before any lock is taken — is what lets a second
    /// query stop a stale monorepo scan. The running scan notices the token
    /// and returns, so the request never queues behind the whole scan.
    pub(super) fn prepare_search(&self) -> Result<(PathBuf, WorkspaceId, u64), ProtocolErrorDto> {
        let root = self
            .workspace_root_hint()
            .ok_or_else(Self::no_workspace_error)?;
        // Take the generation before cancelling so a result that finishes
        // after this point can tell it has already been superseded.
        let epoch = self.search_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        skarn_fs::search::cancel_interactive_search(&root);
        let workspace_id = workspace_id_for(&root);
        Ok((root, workspace_id, epoch))
    }

    /// Run one search off the workspace mutex and publish its hits only while
    /// this request is still the newest and the same workspace is open. A
    /// superseded search is silent: the newer request owns the panel, so the
    /// old reply is not an error.
    pub(super) fn run_search(
        &self,
        request_id: RequestId,
        query: &skarn_protocol::SearchQueryDto,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        let (root, workspace_id, epoch) = self.prepare_search()?;
        match crate::workspace::search_root(&root, query).map_err(Self::workspace_error) {
            Ok(results) => {
                let still_current = self.search_epoch.load(Ordering::SeqCst) == epoch;
                if still_current
                    && self
                        .current_workspace_id()
                        .as_ref()
                        .map(WorkspaceId::as_str)
                        == Some(workspace_id.as_str())
                {
                    self.record_event(FrontendEvent::SearchResults(results), Some(request_id));
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            Err(error) if error.code == "search_cancelled" => {
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            Err(error) => Err(error),
        }
    }

    /// Run a git network operation with only an owned repository handle: the
    /// workspace guard is dropped before the call, so a 180 s fetch/pull/push
    /// no longer queues save/tree/search behind it. The result is published
    /// only when the workspace did not change while the operation ran.
    pub(super) fn run_git_network<T>(
        &self,
        action: impl FnOnce(&crate::workspace::GitNetwork) -> Result<T, WorkspaceError>,
    ) -> Result<Option<T>, ProtocolErrorDto> {
        let handle = self.with_workspace(|workspace| Ok(workspace.git_network()))?;
        let workspace_id = workspace_id_for(handle.root());
        let value = action(&handle).map_err(Self::workspace_error)?;
        if self
            .current_workspace_id()
            .as_ref()
            .map(WorkspaceId::as_str)
            != Some(workspace_id.as_str())
        {
            return Ok(None);
        }
        Ok(Some(value))
    }

    pub fn explorer_with_workspace<T>(
        &self,
        id: &str,
        action: impl FnOnce(&Workspace) -> Result<T, String>,
    ) -> Result<T, String> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let workspace = guard.as_ref().ok_or("Open a folder first.")?;
        if workspace_id_for(workspace.root()).as_str() != id {
            return Err("The active workspace changed. Try again.".into());
        }
        action(workspace)
    }

    pub fn explorer_publish(
        &self,
        workspace_id: &str,
        closed: Vec<skarn_protocol::BufferSnapshotDto>,
    ) {
        if self.current_workspace_id().as_ref().map(|id| id.as_str()) != Some(workspace_id) {
            return;
        }
        for buffer in closed {
            self.forget_closed_buffer(&buffer.buffer_id);
            if let Some(root) = self.workspace_root_path() {
                let absolute = root.join(buffer.path.as_str());
                self.with_lsp(|bridge| {
                    bridge.close(absolute.clone());
                    bridge.unbind_buffer(&absolute);
                });
            }
        }
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(self.bootstrap())),
            None,
        );
    }

    /// Record a buffer as the user's active one, but only if it is actually
    /// open. The bootstrap then reports it instead of path order.
    pub(super) fn set_active_buffer(&self, buffer_id: &skarn_protocol::BufferId) {
        let open = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|workspace| workspace.buffer(buffer_id).is_ok())
            .unwrap_or(false);
        if open {
            *self
                .active_buffer
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(buffer_id.clone());
        }
    }

    /// After a close, drop a stale selection so the next bootstrap falls back
    /// to the first remaining buffer.
    pub(super) fn forget_closed_buffer(&self, buffer_id: &skarn_protocol::BufferId) {
        let mut active = self
            .active_buffer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if active.as_ref() == Some(buffer_id) {
            *active = None;
        }
    }

    /// The open workspace's canonical root, if any.
    pub(super) fn workspace_root_path(&self) -> Option<PathBuf> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard
            .as_ref()
            .map(|workspace| workspace.root().to_path_buf())
    }

    /// The same root read from the lock-free mirror. Use this when the caller
    /// must act *before* taking the workspace mutex (search cancel, git
    /// network); attach/detach keep it in step with `workspace`.
    pub(super) fn workspace_root_hint(&self) -> Option<PathBuf> {
        self.workspace_root
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Address an LSP position request at the buffer's absolute path. The
    /// document must already be open in the manager (the tab's OpenFile did
    /// it); an unknown buffer is a silent no-op.
    pub(super) fn request_lsp(
        &self,
        buffer_id: &skarn_protocol::BufferId,
        action: impl FnOnce(&LspBridge, PathBuf),
    ) {
        let Ok(snapshot) = self.with_workspace(|workspace| workspace.buffer(buffer_id)) else {
            return;
        };
        if let Some(root) = self.workspace_root_path() {
            let absolute = root.join(snapshot.path.as_str());
            self.with_lsp(|bridge| action(bridge, absolute));
        }
    }

    /// Run `action` against the language-server bridge, starting it on first
    /// use (it needs an `AppHandle` to emit through). A missing server is the
    /// manager's story to tell (one toast), never a command failure.
    pub(super) fn with_lsp(&self, action: impl FnOnce(&LspBridge)) {
        let _ = self.with_lsp_result(action);
    }

    /// [`Self::with_lsp`] with a value. `None` means no workspace was open.
    pub(super) fn with_lsp_result<T>(&self, action: impl FnOnce(&LspBridge) -> T) -> Option<T> {
        let started_at = self.lsp_epoch.load(Ordering::SeqCst);
        let root = self.workspace_root_hint()?;
        let mut guard = self.lsp.lock().unwrap_or_else(|poison| poison.into_inner());
        if self.lsp_epoch.load(Ordering::SeqCst) != started_at {
            return None;
        }
        if !self.trust.is_trusted() {
            return None;
        }
        if guard.is_none() {
            let log = Arc::clone(&self.log);
            let epoch = Arc::clone(&self.lsp_epoch);
            let emit: crate::lsp_bridge::Emit = Arc::new(move |event| {
                // A bridge from a workspace that has since been switched or
                // closed must not record anything against the new epoch.
                if epoch.load(Ordering::SeqCst) != started_at {
                    return;
                }
                log.record(event, None);
            });
            *guard = Some(LspBridge::start_with_paths(
                root,
                emit,
                self.lsp_paths.clone(),
            ));
        }
        guard.as_ref().map(action)
    }

    /// Restart one language server for the open workspace.
    pub(super) fn restart_lsp(
        &self,
        language: &str,
    ) -> Result<skarn_protocol::LspServerStateDto, ProtocolErrorDto> {
        match self.with_lsp_result(|bridge| bridge.restart(language)) {
            Some(result) => result,
            None => Err(ProtocolErrorDto {
                code: "no_workspace".into(),
                message: "Open a folder first.".into(),
                retryable: false,
                ..Default::default()
            }),
        }
    }

    /// The id the frontend's envelope context should carry right now.
    pub(super) fn current_workspace_id(&self) -> Option<WorkspaceId> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard
            .as_ref()
            .map(|workspace| workspace_id_for(workspace.root()))
    }
}
