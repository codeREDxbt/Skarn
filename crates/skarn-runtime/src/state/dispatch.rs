use std::{path::PathBuf, time::Instant};

use skarn_protocol::{
    BootstrapState, CommandAckDto, CommandResultDto, FrontendCommand, FrontendEvent, ModelsDto,
    ProtocolErrorDto, RequestEnvelope, RequestId, PROTOCOL_VERSION,
};

use super::layout_lifecycle::resolve_editor_open_file_path;
use super::workflow_history::workflow_terminal_status;
use super::workflow_runtime::{
    workflow_budget_exhausted_error, workflow_incomplete_asks_message,
    workflow_partial_effects_message, workflow_persistence_error, WorkflowLaunch,
};
use super::{AppSurface, SkarnRuntime};

impl SkarnRuntime {
    /// The Z1-era envelope validation (Ã‚Â§2.3 steps 1Ã¢â‚¬â€œ3), unchanged, then the
    /// Z2 layout arms and the Z3 session arms. The typed reply is a
    /// [`CommandResultDto`]: reads/folder opens keep the full bootstrap
    /// shape, event-backed mutations answer the small ack. See the protocol
    /// doc comment for the additive contract. [`Self::dispatch`] keeps the
    /// pre-existing `BootstrapState` signature for internal callers/tests.
    pub fn dispatch_result(
        &self,
        envelope: RequestEnvelope<FrontendCommand>,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        let action = matches!(
            &envelope.payload,
            FrontendCommand::SendChat { .. }
                | FrontendCommand::SendAgent { .. }
                | FrontendCommand::StopChat { .. }
                | FrontendCommand::AgentDecision { .. }
                | FrontendCommand::NewSession
                | FrontendCommand::CreateSession { .. }
                | FrontendCommand::SwitchSession { .. }
                | FrontendCommand::DeleteSession { .. }
                | FrontendCommand::CleanupWorktree { .. }
                | FrontendCommand::RetryMessage { .. }
                | FrontendCommand::EditMessage { .. }
                | FrontendCommand::RenameSession { .. }
                | FrontendCommand::QueueAgent { .. }
                | FrontendCommand::UpdateQueuedAgent { .. }
                | FrontendCommand::RemoveQueuedAgent { .. }
                | FrontendCommand::ReorderAgentQueue { .. }
                | FrontendCommand::ClearAgentQueue { .. }
                | FrontendCommand::ResumeAgentQueue { .. }
                | FrontendCommand::SetAgentAutoApprove { .. }
                | FrontendCommand::UndoAgentTurn { .. }
                | FrontendCommand::ReapplyAgentTurn { .. }
                | FrontendCommand::RevokeScopedGrant { .. }
                | FrontendCommand::SetQuestionCountdown { .. }
                | FrontendCommand::SetSessionReasoningEffort { .. }
                | FrontendCommand::SetSessionPinned { .. }
                | FrontendCommand::SetSessionExpectedBranch { .. }
                | FrontendCommand::SetSessionPlane { .. }
                | FrontendCommand::ToggleSessionTask { .. }
                | FrontendCommand::MutateSessionTasks { .. }
                | FrontendCommand::HandoffSessionModel { .. }
        );
        if !action {
            return self.dispatch_result_once(envelope);
        }
        let _operation = self
            .sessions
            .action_operations
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let identity = serde_json::to_value(&envelope).expect("serializable request");
        if let Some((previous, result)) = self
            .sessions
            .action_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&envelope.request_id)
        {
            return if previous == &identity {
                Ok(result.clone())
            } else {
                Err(crate::sessions::idempotency_conflict())
            };
        }
        let request_id = envelope.request_id.clone();
        let started = Instant::now();
        let cmd_kind = std::mem::discriminant(&envelope.payload);
        let result = self.dispatch_result_once(envelope)?;
        let elapsed_ms = started.elapsed().as_millis();
        if elapsed_ms >= 1_500 {
            crate::crash_log::record_stall(&format!("dispatch_result:{cmd_kind:?}"), elapsed_ms);
        }
        self.sessions
            .action_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, (identity, result.clone()));
        Ok(result)
    }

    fn dispatch_result_once(
        &self,
        envelope: RequestEnvelope<FrontendCommand>,
    ) -> Result<CommandResultDto, ProtocolErrorDto> {
        if envelope.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolErrorDto {
                code: "protocol_version_mismatch".into(),
                message: "Unsupported protocol version.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        if envelope.core_instance_id.as_ref() != Some(&self.log.core_instance_id()) {
            return Err(ProtocolErrorDto {
                code: "stale_core_instance".into(),
                message: "Request a fresh bootstrap snapshot.".into(),
                retryable: true,
                ..Default::default()
            });
        }
        // The Z3 session commands carry their session in the payload; the
        // envelope's session id is allowed for them (and validated against
        // the payload inside the engine). Every other command keeps the
        // Z1/Z2 rule: no session on the envelope.
        let session_scoped = matches!(
            envelope.payload,
            FrontendCommand::SendChat { .. }
                | FrontendCommand::StopChat { .. }
                | FrontendCommand::SendAgent { .. }
                | FrontendCommand::AgentDecision { .. }
                | FrontendCommand::RetryMessage { .. }
                | FrontendCommand::EditMessage { .. }
                | FrontendCommand::SwitchSession { .. }
                | FrontendCommand::DeleteSession { .. }
                | FrontendCommand::CleanupWorktree { .. }
                | FrontendCommand::NewSession
                | FrontendCommand::CreateSession { .. }
                | FrontendCommand::ListAgentSessions
                | FrontendCommand::SetAgentAutoApprove { .. }
                | FrontendCommand::RenameSession { .. }
                | FrontendCommand::QueueAgent { .. }
                | FrontendCommand::UpdateQueuedAgent { .. }
                | FrontendCommand::RemoveQueuedAgent { .. }
                | FrontendCommand::ReorderAgentQueue { .. }
                | FrontendCommand::ClearAgentQueue { .. }
                | FrontendCommand::ResumeAgentQueue { .. }
                | FrontendCommand::SetSessionReasoningEffort { .. }
                | FrontendCommand::SetSessionPinned { .. }
                | FrontendCommand::SetSessionExpectedBranch { .. }
                | FrontendCommand::SetSessionPlane { .. }
                | FrontendCommand::ToggleSessionTask { .. }
                | FrontendCommand::MutateSessionTasks { .. }
                | FrontendCommand::HandoffSessionModel { .. }
        );
        // Ã‚Â§2.3: a command may name the workspace it was composed against Ã¢â‚¬â€
        // "no-workspace" before one is open, or the live id after. An
        // unknown id means the frontend is stale and must re-bootstrap.
        let current_workspace = self.current_workspace_id();
        let sent_workspace = envelope
            .workspace_id
            .as_ref()
            .map(skarn_protocol::WorkspaceId::as_str);
        let workspace_ok = match (current_workspace.as_ref(), sent_workspace) {
            // No claim, or the pre-open placeholder: the command names the
            // workspace by being sent to this core instance.
            (_, None) | (_, Some("no-workspace")) => true,
            (Some(current), Some(sent)) => current.as_str() == sent,
            (None, Some(_)) => false,
        };
        if !workspace_ok || (envelope.session_id.is_some() && !session_scoped) {
            return Err(ProtocolErrorDto {
                code: "stale_workspace_or_session".into(),
                message: "Request a fresh bootstrap snapshot.".into(),
                retryable: true,
                ..Default::default()
            });
        }
        let request_id = envelope.request_id.clone();
        let target = match &envelope.payload {
            FrontendCommand::SwitchSession { session_id }
            | FrontendCommand::DeleteSession { session_id, .. }
            | FrontendCommand::CleanupWorktree { session_id, .. }
            | FrontendCommand::RenameSession { session_id, .. }
            | FrontendCommand::SetAgentAutoApprove { session_id, .. }
            | FrontendCommand::UpdateQueuedAgent { session_id, .. }
            | FrontendCommand::RemoveQueuedAgent { session_id, .. }
            | FrontendCommand::ReorderAgentQueue { session_id, .. }
            | FrontendCommand::ClearAgentQueue { session_id }
            | FrontendCommand::ResumeAgentQueue { session_id }
            | FrontendCommand::SetSessionReasoningEffort { session_id, .. }
            | FrontendCommand::SetSessionPinned { session_id, .. }
            | FrontendCommand::SetSessionExpectedBranch { session_id, .. }
            | FrontendCommand::SetSessionPlane { session_id, .. }
            | FrontendCommand::ToggleSessionTask { session_id, .. }
            | FrontendCommand::MutateSessionTasks { session_id, .. }
            | FrontendCommand::HandoffSessionModel { session_id, .. } => Some(session_id),
            _ => None,
        };
        if target.is_some_and(|target| {
            envelope
                .session_id
                .as_ref()
                .is_some_and(|owner| owner != target)
        }) {
            return Err(ProtocolErrorDto {
                code: "stale_session".into(),
                message: "The command and envelope must target the same session.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        let envelope_session_id = envelope.session_id;
        match envelope.payload {
            FrontendCommand::GetBootstrapState => {
                Ok(CommandResultDto::Snapshot(Box::new(self.bootstrap())))
            }
            command @ (FrontendCommand::SendChat { .. }
            | FrontendCommand::StopChat { .. }
            | FrontendCommand::SendAgent { .. }
            | FrontendCommand::AgentDecision { .. }
            | FrontendCommand::NewSession
            | FrontendCommand::CreateSession { .. }
            | FrontendCommand::CleanupWorktree { .. }
            | FrontendCommand::SetSessionReasoningEffort { .. }
            | FrontendCommand::SetSessionPinned { .. }
            | FrontendCommand::SetSessionExpectedBranch { .. }
            | FrontendCommand::ToggleSessionTask { .. }
            | FrontendCommand::MutateSessionTasks { .. }
            | FrontendCommand::RenameSession { .. }
            | FrontendCommand::QueueAgent { .. }
            | FrontendCommand::UpdateQueuedAgent { .. }
            | FrontendCommand::RemoveQueuedAgent { .. }
            | FrontendCommand::ReorderAgentQueue { .. }
            | FrontendCommand::ClearAgentQueue { .. }
            | FrontendCommand::ResumeAgentQueue { .. }
            | FrontendCommand::SwitchSession { .. }
            | FrontendCommand::DeleteSession { .. }
            | FrontendCommand::RetryMessage { .. }
            | FrontendCommand::EditMessage { .. }
            | FrontendCommand::ListAgentSessions
            | FrontendCommand::SetAgentAutoApprove { .. }
            | FrontendCommand::UndoAgentTurn { .. }
            | FrontendCommand::ReapplyAgentTurn { .. }
            | FrontendCommand::RevokeScopedGrant { .. }
            | FrontendCommand::SetQuestionCountdown { .. }) => {
                self.dispatch_session_command(command, request_id, envelope_session_id)
            }
            command @ (FrontendCommand::SetSessionPlane { .. }
            | FrontendCommand::RefreshPlaneUsage { .. }
            | FrontendCommand::CheckPlaneUpdates
            | FrontendCommand::RedetectPlanes
            | FrontendCommand::RefreshPlaneModels { .. }
            | FrontendCommand::UpdatePlaneCli { .. }
            | FrontendCommand::InstallPlaneCli { .. }
            | FrontendCommand::LoginPlaneCli { .. }
            | FrontendCommand::SubmitPlaneLoginCode { .. }
            | FrontendCommand::CancelPlaneLogin { .. }
            | FrontendCommand::UninstallPlaneCli { .. }) => {
                self.dispatch_plane_command(command, request_id)
            }
            command @ (FrontendCommand::ToggleSurface { .. }
            | FrontendCommand::ResizeRegion { .. }
            | FrontendCommand::SaveLayout
            | FrontendCommand::TerminalCreate { .. }
            | FrontendCommand::TerminalInput { .. }
            | FrontendCommand::TerminalResize { .. }
            | FrontendCommand::TerminalClose { .. }
            | FrontendCommand::OpenExternal { .. }
            | FrontendCommand::OpenLogs
            | FrontendCommand::OpenFolder
            | FrontendCommand::OpenFolderAt { .. }
            | FrontendCommand::SelectProject { .. }
            | FrontendCommand::CloseFolder
            | FrontendCommand::ClearActiveProject
            | FrontendCommand::HandoffSessionModel { .. }
            | FrontendCommand::SearchMentions { .. }
            | FrontendCommand::RefreshTree
            | FrontendCommand::RevealInExplorer { .. }
            | FrontendCommand::OpenFile { .. }
            | FrontendCommand::CloseBuffer { .. }
            | FrontendCommand::SaveBuffer { .. }
            | FrontendCommand::ReloadBufferFromDisk { .. }
            | FrontendCommand::KeepBufferEdits { .. }
            | FrontendCommand::ApplyEditorChange { .. }
            | FrontendCommand::SetSelection { .. }
            | FrontendCommand::SetActiveBuffer { .. }
            | FrontendCommand::HoverAt { .. }
            | FrontendCommand::DefinitionAt { .. }
            | FrontendCommand::CompletionAt { .. }
            | FrontendCommand::LspRestart { .. }
            | FrontendCommand::Search { .. }
            | FrontendCommand::GitStage { .. }
            | FrontendCommand::GitUnstage { .. }
            | FrontendCommand::GitCommit { .. }
            | FrontendCommand::OpenGitDiff { .. }
            | FrontendCommand::GitBranches
            | FrontendCommand::GitCreateBranch { .. }
            | FrontendCommand::GitSwitchBranch { .. }
            | FrontendCommand::GitDeleteBranch { .. }
            | FrontendCommand::GitLog { .. }
            | FrontendCommand::GitShowCommit { .. }
            | FrontendCommand::GitDiscard { .. }
            | FrontendCommand::GitStageAll
            | FrontendCommand::GitUnstageAll
            | FrontendCommand::GitStashSave { .. }
            | FrontendCommand::GitStashList
            | FrontendCommand::GitStashApply { .. }
            | FrontendCommand::GitStashPop { .. }
            | FrontendCommand::GitStashDrop { .. }
            | FrontendCommand::GitMerge { .. }
            | FrontendCommand::GitResolveConflict { .. }
            | FrontendCommand::GitFetch
            | FrontendCommand::GitPull
            | FrontendCommand::GitPush) => self.dispatch_workspace_command(command, request_id),
            FrontendCommand::SettingsUpdate { patch } => {
                // The settings mutation emits its own full bootstrap snapshot;
                // the command reply is only an ack.
                self.apply_settings_update(patch, Some(request_id))?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetStartupMode { mode } => {
                self.update_persisted_settings(|settings| {
                    settings.startup_mode = mode;
                    Ok(())
                })?;
                *self
                    .startup_mode
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = mode;
                self.settings
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .startup_mode = mode;
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::SetKeepRunningInTray { enabled } => {
                self.update_persisted_settings(|settings| {
                    settings.keep_running_in_tray = enabled;
                    Ok(())
                })?;
                *self
                    .keep_running_in_tray
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = enabled;
                self.host_services().sync_tray_icon(enabled)?;
                let snapshot = self.bootstrap();
                self.record_event(
                    FrontendEvent::BootstrapState(Box::new(snapshot)),
                    Some(request_id),
                );
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::OpenEditorWindow {
                project_path,
                file_path,
            } => {
                let mut workspace_changed = false;
                if let Some(raw_project) = project_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    let requested = PathBuf::from(raw_project);
                    let requested_canon =
                        std::fs::canonicalize(&requested).unwrap_or_else(|_| requested.clone());
                    let already_open = self
                        .workspace_root_path()
                        .is_some_and(|current| current == requested_canon || current == requested);
                    if !already_open {
                        self.attach_workspace(requested)
                            .map_err(Self::workspace_error)?;
                        self.publish_hot_exit_restore(Some(request_id.clone()));
                        workspace_changed = true;
                    }
                }
                if let Some(raw_file) = file_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    let rel_file = resolve_editor_open_file_path(
                        self.workspace_root_path().as_deref(),
                        raw_file,
                    );
                    let buffer = self.with_workspace(|workspace| workspace.open_file(&rel_file))?;
                    if !buffer.dirty {
                        self.hot_exit_record_buffer_digest(&buffer);
                    }
                    self.set_active_buffer(&buffer.buffer_id);
                    self.record_event(
                        FrontendEvent::BufferSnapshot(buffer.clone()),
                        Some(request_id.clone()),
                    );
                    if let Some(root) = self.workspace_root_path() {
                        let absolute = root.join(buffer.path.as_str());
                        self.with_lsp(|bridge| {
                            bridge.bind_buffer(absolute.clone(), buffer.buffer_id.clone());
                            bridge.open(absolute, buffer.text.clone());
                        });
                    }
                }
                let surface_changed = self.set_last_active_surface_sync(AppSurface::Editor)?;
                if workspace_changed || surface_changed {
                    let snapshot = self.bootstrap();
                    self.record_event(
                        FrontendEvent::BootstrapState(Box::new(snapshot)),
                        Some(request_id),
                    );
                }
                self.host_services().ensure_editor_window()?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            // Phase 8 wave 2: dispatch only. The workflow commands carry
            // their own request id (the lifetime id `WorkflowStop` names and
            // every stream event echoes), like the session commands.
            FrontendCommand::WorkflowRun {
                request_id: command_request,
                spec,
            } => {
                self.start_workflow(command_request, spec)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::WorkflowStop {
                request_id: command_request,
            } => {
                self.stop_workflow(&command_request)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::WorkflowResume {
                request_id,
                run_id,
                allow_incomplete_asks,
                acknowledge_partial_effects,
            } => {
                let root = self.workspace_root_path().ok_or_else(|| ProtocolErrorDto {
                    code: "no_workspace".into(),
                    message: "Open the workflow's workspace before resuming it.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
                let run_id = skarn_workflow::RunId::from(run_id);
                let spec = skarn_workflow::load_workflow_spec(&root, &run_id)
                    .map_err(workflow_persistence_error)?;
                let journal = skarn_workflow::journal::Journal::load(&root, run_id.clone())
                    .map_err(|error| ProtocolErrorDto {
                        code: "workflow_resume_rejected".into(),
                        message: error.to_string(),
                        retryable: false,
                        ..Default::default()
                    })?;
                // Synchronous preflight: a cap that already fired is a terminal
                // state. Refuse before any host, worker, or event exists, and
                // never let a resume raise the confirmed budget silently.
                let terminal = workflow_terminal_status(&journal);
                if terminal == Some(skarn_workflow::journal::RunStatus::BudgetExceeded) {
                    return Err(workflow_budget_exhausted_error(
                        spec.max_cost_usd,
                        journal.resume_plan().spent_usd(),
                    ));
                }
                let completed = terminal == Some(skarn_workflow::journal::RunStatus::Completed);
                if completed {
                    return Err(ProtocolErrorDto {
                        code: "workflow_already_completed".into(),
                        message: "A completed workflow cannot be resumed or charged again.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                // Durable ledger evidence: an unfinished tool effect, or an
                // effect owned by an ask the resume would dispatch again.
                // This is a SEPARATE action from ordinary Resume; the flag
                // defaults false. A corrupt ledger is a typed refusal.
                let partial = match skarn_workflow::partial_effects(&root, &run_id) {
                    Ok(partial) => partial,
                    Err(skarn_workflow::WorkflowError::ToolEffectLedger { message }) => {
                        return Err(ProtocolErrorDto {
                            code: "workflow_effect_ledger_corrupt".into(),
                            message: format!(
                                "The tool-effect ledger cannot be verified, so resume is refused: {message}"
                            ),
                            retryable: false,
                            ..Default::default()
                        });
                    }
                    Err(error) => return Err(workflow_persistence_error(error)),
                };
                if !partial.is_empty() && !acknowledge_partial_effects {
                    return Err(ProtocolErrorDto {
                        code: "workflow_partial_effects".into(),
                        message: workflow_partial_effects_message(partial),
                        retryable: false,
                        ..Default::default()
                    });
                }
                // Fail closed before a worker or event exists: a resume that
                // would dispatch an unfinished ask again may re-run tools whose
                // earlier effects already landed. The user's explicit
                // confirmation is the flag; never infer it. A partial-effect
                // acknowledgement names those same effects, so it covers the
                // ask re-dispatch too.
                let pending = if allow_incomplete_asks || acknowledge_partial_effects {
                    Vec::new()
                } else {
                    skarn_workflow::incomplete_asks(&root, &run_id)
                        .map_err(workflow_persistence_error)?
                };
                if !pending.is_empty() {
                    return Err(ProtocolErrorDto {
                        code: "workflow_incomplete_asks".into(),
                        message: workflow_incomplete_asks_message(&pending),
                        retryable: false,
                        ..Default::default()
                    });
                }
                self.launch_workflow(
                    request_id,
                    root,
                    spec,
                    run_id,
                    WorkflowLaunch::Resume {
                        allow_incomplete_asks,
                        acknowledge_partial_effects,
                    },
                )?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            FrontendCommand::WorkflowDecision {
                request_id: command_request,
                approval_id,
                decision,
            } => {
                self.workflow_decision(&command_request, &approval_id, decision)?;
                Ok(CommandResultDto::Ack(self.command_ack()))
            }
            command @ (FrontendCommand::SetDecisionProviderKey { .. }
            | FrontendCommand::DeleteDecisionProviderKey { .. }
            | FrontendCommand::TestDecisionProvider { .. }
            | FrontendCommand::ProbeLayaHardware
            | FrontendCommand::InstallLaya { .. }
            | FrontendCommand::SelfTestLaya
            | FrontendCommand::RollbackLaya
            | FrontendCommand::UninstallLaya
            | FrontendCommand::GetDecisionTelemetry
            | FrontendCommand::RunDecisionEval { .. }) => {
                self.dispatch_decision_command(command, request_id)
            }
            command @ (FrontendCommand::SetProviderEnabledModels { .. }
            | FrontendCommand::AddCustomProviderModel { .. }
            | FrontendCommand::RemoveCustomProviderModel { .. }
            | FrontendCommand::ProbeModelToolSupport { .. }) => {
                self.dispatch_provider_model_command(command, request_id)
            }
            // Everything outside Z4 keeps the typed unsupported_phase_slice
            // error (the contract's "Explicit non-goals" list; adapter.rs).
            other => Err(crate::adapter::unsupported(&other)),
        }
    }

    pub(super) fn publish_models_and_bootstrap(&self, request_id: Option<RequestId>) {
        self.record_event(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: self.sessions.models_dto(),
                discovered_models: self.sessions.discovered_models_dto(),
                active_model_id: self.sessions.active_model_id(),
            }),
            request_id.clone(),
        );
        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot)),
            request_id,
        );
    }

    /// The pre-Phase-9 dispatch signature: run the command and materialize a
    /// full bootstrap for callers (tests, internal seams) that inspect it.
    /// The IPC path uses [`Self::dispatch_result`] so an event-backed
    /// mutation does not pay for a tree walk and libgit2 status.
    #[cfg(any(test, feature = "test-support"))]
    pub fn dispatch(
        &self,
        envelope: RequestEnvelope<FrontendCommand>,
    ) -> Result<BootstrapState, ProtocolErrorDto> {
        match self.dispatch_result(envelope)? {
            CommandResultDto::Snapshot(snapshot) => Ok(*snapshot),
            // A typed git reply is data for the IPC caller; the in-process
            // helper still materializes the state the same way an ack does.
            CommandResultDto::Ack(_)
            | CommandResultDto::Git(_)
            | CommandResultDto::NewSession(_)
            | CommandResultDto::Decision(_)
            | CommandResultDto::Mentions(_) => Ok(self.bootstrap()),
        }
    }

    /// The small mutation reply (no tree walk, no Git status, no transcript).
    pub(super) fn command_ack(&self) -> CommandAckDto {
        CommandAckDto {
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: self.log.core_instance_id(),
            snapshot_sequence: self.log.snapshot_sequence(),
            acknowledged: true,
            session_id: self.sessions.active_session_id(),
        }
    }

    /// Emit the full snapshot a session transition hydrates from, and return
    /// it for callers that still want the body. The event is the contract:
    /// the frontend ignores command replies.
    pub(super) fn publish_chat_bootstrap(&self, request_id: Option<RequestId>) -> BootstrapState {
        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
            request_id,
        );
        snapshot
    }
}
