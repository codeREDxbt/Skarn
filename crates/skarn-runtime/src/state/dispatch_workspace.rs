use skarn_protocol::{
    clamp_region_size, CommandResultDto, FrontendCommand, FrontendEvent, GitCommandReplyDto,
    ProtocolErrorDto, RequestId,
};
use std::{path::PathBuf, sync::Arc};

use super::layout_lifecycle::{validate_external_url, ExternalUrlRejection};
use super::SkarnRuntime;

impl SkarnRuntime {
    pub(super) fn dispatch_workspace_command(
        &self,
        command: FrontendCommand,
        request_id: RequestId,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        match command {
            FrontendCommand::ToggleSurface { surface } => {
                // Ã‚Â§2.2: the region a surface acts on is determined in Rust,
                // never by the frontend. Every accepted toggle changes state,
                // so an event always follows.
                let layout = self.apply_toggle(surface);
                self.record_event(
                    FrontendEvent::WorkspaceLayoutChanged(layout),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::ResizeRegion { region, size_px } => {
                // Ã‚Â§2.3 item 5: finite out-of-range values are clamped, never
                // rejected. The error branch is a Rust-internal invariant
                // guard Ã¢â‚¬â€  unreachable from the wire.
                let clamped = clamp_region_size(region, size_px).map_err(|_| ProtocolErrorDto {
                    code: "invalid_region_size".into(),
                    message: "Region size must be a finite number.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
                if let Some(layout) = self.apply_resize(region, clamped) {
                    self.record_event(
                        FrontendEvent::WorkspaceLayoutChanged(layout),
                        Some(request_id),
                    );
                }
                // An idempotent drag end: success, no event (Ã‚Â§2.3 item 5).
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SaveLayout => {
                // Ã‚Â§2.3 item 7: persistence failure Ã¢â€ â€™ `layout_save_failed`
                // (retryable); the in-memory layout is unaffected.
                self.persist_layout().map_err(|error| ProtocolErrorDto {
                    code: "layout_save_failed".into(),
                    message: format!("Failed to save the layout: {error}"),
                    retryable: true,
                    ..Default::default()
                })?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Phase 10 — the embedded terminal. When a workspace is open,
            // root the shell there; in folderless ("No project") mode, default
            // to the user's home directory. Input/resize/close name a live
            // session; an unknown id is a typed error rather than a silent no-op.
            FrontendCommand::TerminalCreate {
                request_id: _request_id,
                cols,
                rows,
            } => {
                // Capture the generation before reading the workspace root so a
                // concurrent switch/close invalidates this in-flight create.
                let expected_generation = self.terminals.workspace_generation();
                let root = self
                    .active_effective_workspace_root()
                    .unwrap_or_else(crate::terminal::default_terminal_cwd);
                let log = Arc::clone(&self.log);
                let emit: crate::terminal::Emit = Arc::new(move |event| log.record(event, None));
                self.terminals.create_for_generation(
                    &emit,
                    &root,
                    cols,
                    rows,
                    expected_generation,
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::TerminalInput { terminal_id, data } => {
                self.terminals.input(&terminal_id, &data)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::TerminalResize {
                terminal_id,
                cols,
                rows,
            } => {
                self.terminals.resize(&terminal_id, cols, rows)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::TerminalClose { terminal_id } => {
                self.terminals.close(&terminal_id)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenExternal { url } => {
                // The About dialog's repository link and the update toast's
                // download link: a WebView anchor cannot navigate, so the
                // backend validates the host and hands the URL to the OS
                // default browser (`main.rs` registers the opener plugin).
                let target = validate_external_url(&url)
                    .map_err(ExternalUrlRejection::into_protocol_error)?;
                self.host_services().open_external_url(target.as_str())?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenLogs => {
                // P2: the rotating crash log lives beside `settings.json` in
                // the app-data directory. Ensure the folder exists (a first
                // run has no log yet), then reuse the same file-manager
                // launcher as `RevealInExplorer`.
                let dir = crate::crash_log::ensure_log_dir().map_err(|error| ProtocolErrorDto {
                    code: "logs_unavailable".into(),
                    message: format!("Could not open the log directory: {error}"),
                    retryable: true,
                    ..Default::default()
                })?;
                self.host_services().reveal_in_file_explorer(&dir)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenFolder => {
                // The keyboard/palette entry: prefer the boot override, and
                // point the UI at the native picker otherwise.
                let root = skarn_settings::env_var_with_legacy_fallback(
                    "SKARN_WORKSPACE_ROOT",
                    "SELORA_WORKSPACE_ROOT", // skarn-v1-migration-compat
                )
                .map(PathBuf::from)
                .filter(|path| path.is_dir())
                .ok_or_else(|| ProtocolErrorDto {
                    code: "use_folder_picker".into(),
                    message: "Choose a folder with the native picker.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
                self.attach_workspace(root).map_err(Self::workspace_error)?;
                self.publish_hot_exit_restore(Some(request_id.clone()));
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::OpenFolderAt { root }
            | FrontendCommand::SelectProject { path: root } => {
                self.attach_workspace(PathBuf::from(root))
                    .map_err(Self::workspace_error)?;
                self.publish_hot_exit_restore(Some(request_id.clone()));
                // The workspace id changed: emit the full snapshot so the
                // frontend's envelope context follows without a reload.
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::CloseFolder | FrontendCommand::ClearActiveProject => {
                self.detach_workspace();
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::HandoffSessionModel {
                session_id,
                target_model_id,
                compact,
            } => {
                self.sessions.handoff_session_model(
                    &self.log,
                    &session_id,
                    &target_model_id,
                    compact,
                    Some(request_id.clone()),
                )?;
                let snapshot = self.publish_chat_bootstrap(Some(request_id));
                Ok(CommandResultDto::Snapshot(Box::new(snapshot)))
            }
            FrontendCommand::SearchMentions { query, limit } => {
                let root = self.workspace_root_path();
                let app_data = self.hot_exit_app_data_dir();
                let skills = crate::mentions::discover_skills(root.as_deref(), Some(&app_data));
                let rules = self.sessions.rules_in_effect_dto();
                let result = crate::mentions::search_mentions(
                    root.as_deref(),
                    &query,
                    limit,
                    &skills,
                    &rules,
                );
                Ok(CommandResultDto::Mentions(result))
            }
            FrontendCommand::RefreshTree => {
                let tree = self.with_workspace(|workspace| workspace.tree())?;
                self.record_event(FrontendEvent::FileTreeChanged(tree), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::RevealInExplorer { path } => {
                let root = self.workspace_root_path().ok_or_else(|| ProtocolErrorDto {
                    code: "no_workspace".into(),
                    message: "Open a folder first.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
                self.host_services()
                    .reveal_in_file_explorer(&root.join(path.as_str()))?;
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::OpenFile { path } => {
                let buffer = self.with_workspace(|workspace| workspace.open_file(path.as_str()))?;
                if !buffer.dirty {
                    self.hot_exit_record_buffer_digest(&buffer);
                }
                self.set_active_buffer(&buffer.buffer_id);
                self.record_event(
                    FrontendEvent::BufferSnapshot(buffer.clone()),
                    Some(request_id),
                );
                if let Some(root) = self.workspace_root_path() {
                    let absolute = root.join(buffer.path.as_str());
                    self.with_lsp(|bridge| {
                        bridge.bind_buffer(absolute.clone(), buffer.buffer_id.clone());
                        bridge.open(absolute, buffer.text.clone());
                    });
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::CloseBuffer { buffer_id } => {
                let buffer = self.with_workspace(|workspace| workspace.buffer(&buffer_id))?;
                let root = self.workspace_root_path();
                self.with_workspace(|workspace| workspace.close_buffer(&buffer_id))?;
                self.forget_closed_buffer(&buffer_id);
                if let Some(root) = root {
                    let absolute = root.join(buffer.path.as_str());
                    self.with_lsp(|bridge| {
                        bridge.close(absolute.clone());
                        bridge.unbind_buffer(&absolute);
                    });
                }
                // The closed buffer may have been the last dirty one.
                self.hot_exit_capture();
                // Closing is the one buffer mutation with no per-buffer event:
                // there is no BufferClosed in the union, and the frontend
                // ignores a command's return value. Publish the resulting
                // bootstrap so the tab strip actually drops the buffer.
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SaveBuffer { buffer_id } => {
                let buffer = self.with_workspace(|workspace| workspace.save_buffer(&buffer_id))?;
                self.hot_exit_record_buffer_digest(&buffer);
                // The saved text is now the disk baseline and no longer
                // dirty; if it was the last dirty buffer the snapshot is
                // removed.
                self.hot_exit_capture();
                self.record_event(
                    FrontendEvent::BufferSnapshot(buffer.clone()),
                    Some(request_id.clone()),
                );
                if let Some(root) = self.workspace_root_path() {
                    let absolute = root.join(buffer.path.as_str());
                    self.with_lsp(|bridge| bridge.save(absolute));
                }
                // A save writes the local text, so any external-change marker
                // is resolved. Clear the banner explicitly.
                if let Some(cleared) =
                    self.with_workspace(|workspace| Ok(workspace.take_conflict(&buffer_id)))?
                {
                    self.record_event(
                        FrontendEvent::BufferConflictCleared(cleared),
                        Some(request_id),
                    );
                }
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::ReloadBufferFromDisk { buffer_id } => {
                let buffer =
                    self.with_workspace(|workspace| workspace.reload_buffer_from_disk(&buffer_id))?;
                self.hot_exit_record_buffer_digest(&buffer);
                self.hot_exit_capture();
                if let Some(root) = self.workspace_root_path() {
                    let absolute = root.join(buffer.path.as_str());
                    self.with_lsp(|bridge| bridge.reload(absolute, buffer.text.clone()));
                }
                self.record_event(
                    FrontendEvent::BufferSnapshot(buffer.clone()),
                    Some(request_id.clone()),
                );
                self.record_event(
                    FrontendEvent::BufferConflictCleared(
                        skarn_protocol::BufferConflictClearedDto {
                            buffer_id: buffer.buffer_id,
                            path: buffer.path,
                        },
                    ),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::KeepBufferEdits { buffer_id } => {
                let buffer =
                    self.with_workspace(|workspace| workspace.keep_buffer_edits(&buffer_id))?;
                self.hot_exit_keep_buffer_digest(&buffer);
                self.hot_exit_capture();
                self.record_event(
                    FrontendEvent::BufferConflictCleared(
                        skarn_protocol::BufferConflictClearedDto {
                            buffer_id: buffer.buffer_id,
                            path: buffer.path,
                        },
                    ),
                    Some(request_id),
                );
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::ApplyEditorChange {
                buffer_id,
                version,
                changes,
            } => {
                let changed = self.with_workspace(|workspace| {
                    workspace.apply_change(&buffer_id, version, &changes)
                })?;
                self.set_active_buffer(&buffer_id);
                // Edits are snapshotted immediately (on the background
                // writer); the periodic timer is only a safety net.
                self.hot_exit_capture();
                self.record_event(FrontendEvent::BufferChanged(changed), Some(request_id));
                if let Ok(snapshot) = self.with_workspace(|workspace| workspace.buffer(&buffer_id))
                {
                    if let Some(root) = self.workspace_root_path() {
                        let absolute = root.join(snapshot.path.as_str());
                        self.with_lsp(|bridge| bridge.change(absolute, snapshot.text.clone()));
                    }
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetSelection {
                buffer_id,
                selection,
            } => {
                self.with_workspace(|workspace| workspace.set_selection(&buffer_id, selection))?;
                self.set_active_buffer(&buffer_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetActiveBuffer { buffer_id } => {
                // Reject unknown/closed buffers instead of recording a
                // selection the next bootstrap would silently drop. The
                // workspace keeps the neighbour rule for close; the state
                // copy backs bootstrap when a path bypasses the workspace.
                self.with_workspace(|workspace| workspace.set_active_buffer(&buffer_id))?;
                self.set_active_buffer(&buffer_id);
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::HoverAt {
                buffer_id,
                position,
            } => {
                self.request_lsp(&buffer_id, |bridge, absolute| {
                    bridge.hover(absolute, position)
                });
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::DefinitionAt {
                buffer_id,
                position,
            } => {
                self.request_lsp(&buffer_id, |bridge, absolute| {
                    bridge.definition(absolute, position)
                });
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::CompletionAt {
                buffer_id,
                position,
            } => {
                self.request_lsp(&buffer_id, |bridge, absolute| {
                    bridge.completion(absolute, position)
                });
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::LspRestart { language } => {
                self.restart_lsp(&language)?;
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            FrontendCommand::Search { query } => self.run_search(request_id, &query),
            FrontendCommand::GitStage { path } => {
                let status = self
                    .with_effective_git_workspace(|workspace| workspace.git_stage(path.as_str()))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitUnstage { path } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_unstage(path.as_str())
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitCommit { message } => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_commit(&message))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenGitDiff { path } => {
                let diff = self
                    .with_effective_git_workspace(|workspace| workspace.git_diff(path.as_str()))?;
                self.record_event(FrontendEvent::GitDiffReady(diff), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Daily git. Read commands answer typed data (the panel parses the
            // reply); mutations answer an ack and publish the authoritative
            // `GitStatusChanged`, exactly like stage/unstage/commit above.
            FrontendCommand::GitBranches => {
                let branches =
                    self.with_effective_git_workspace(|workspace| workspace.git_branches())?;
                Ok(CommandResultDto::Git(GitCommandReplyDto::Branches(
                    branches,
                )))
            }
            FrontendCommand::GitCreateBranch { name, checkout } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_create_branch(&name, checkout)
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitSwitchBranch { name } => {
                let status = self
                    .with_effective_git_workspace(|workspace| workspace.git_switch_branch(&name))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitDeleteBranch { name } => {
                let status = self
                    .with_effective_git_workspace(|workspace| workspace.git_delete_branch(&name))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitLog { count, path } => {
                let path = path.map(|path| path.as_str().to_owned());
                let log = self.with_effective_git_workspace(|workspace| {
                    workspace.git_log(count, path.as_deref())
                })?;
                Ok(CommandResultDto::Git(GitCommandReplyDto::Log(log)))
            }
            FrontendCommand::GitShowCommit { sha } => {
                let detail =
                    self.with_effective_git_workspace(|workspace| workspace.git_show_commit(&sha))?;
                Ok(CommandResultDto::Git(GitCommandReplyDto::Commit(Box::new(
                    detail,
                ))))
            }
            FrontendCommand::GitDiscard { path } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_discard(path.as_str())
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStageAll => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_stage_all())?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitUnstageAll => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_unstage_all())?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStashSave { message } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_stash_save(message.as_deref())
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStashList => {
                let stashes =
                    self.with_effective_git_workspace(|workspace| workspace.git_stash_list())?;
                Ok(CommandResultDto::Git(GitCommandReplyDto::Stashes(stashes)))
            }
            FrontendCommand::GitStashApply { index } => {
                let status = self
                    .with_effective_git_workspace(|workspace| workspace.git_stash_apply(index))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStashPop { index } => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_stash_pop(index))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitStashDrop { index } => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_stash_drop(index))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitMerge { branch } => {
                let status =
                    self.with_effective_git_workspace(|workspace| workspace.git_merge(&branch))?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitResolveConflict { path, resolution } => {
                let status = self.with_effective_git_workspace(|workspace| {
                    workspace.git_resolve_conflict(path.as_str(), resolution)
                })?;
                self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitFetch => {
                if let Some(status) = self.run_git_network(|git| git.fetch())? {
                    self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitPull => {
                if let Some(status) = self.run_git_network(|git| git.pull())? {
                    self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::GitPush => {
                if let Some(status) = self.run_git_network(|git| git.push())? {
                    self.record_event(FrontendEvent::GitStatusChanged(status), Some(request_id));
                }
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            other => Err(crate::adapter::unsupported(&other)),
        }
    }
}
