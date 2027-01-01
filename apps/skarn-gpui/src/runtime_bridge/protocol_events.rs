use super::*;

impl RuntimeBridge {
    pub(super) fn apply_protocol_event(
        &mut self,
        envelope: &skarn_protocol::EventEnvelope<FrontendEvent>,
        needs_snapshot: &mut bool,
        needs_bootstrap: &mut bool,
        turn_activity_seen: &mut bool,
        cx: &mut Context<Self>,
    ) {
        self.projection.apply(envelope);
        match &envelope.payload {
            FrontendEvent::ToolCallStarted(started) => {
                self.record_turn_event_timing(&started.session_id, started.turn_id.as_str(), false);
                *turn_activity_seen = true;
            }
            FrontendEvent::ToolResult(result) => {
                self.record_turn_event_timing(&result.session_id, result.turn_id.as_str(), false);
                if result.is_err && is_untrusted_error("", &result.result_summary) {
                    self.trigger_untrusted_recovery(
                        "Trust this workspace to allow file edits and commands",
                        None,
                    );
                }
                *turn_activity_seen = true;
            }
            FrontendEvent::BootstrapState(bs) => {
                let prev_startup_mode = self.bootstrap.startup_mode;
                self.bootstrap = (**bs).clone();
                if self.bootstrap.startup_mode != prev_startup_mode {
                    self.startup_surface = StartupSurface::from_startup_mode(
                        self.bootstrap.startup_mode,
                        &self.bootstrap.last_active_surface,
                    );
                }
                self.turn_checkpoints = self.bootstrap.turn_checkpoints.clone();
                for (pid, snap) in &self.bootstrap.plane_usage {
                    self.plane_usage.insert(pid.clone(), snap.clone());
                }
                let updates = self.bootstrap.plane_updates.clone();
                self.apply_plane_updates_metadata(&updates, Some(cx));
                self.plane_updates = updates;
                self.prune_opened_login_urls();
                self.plane_updates_checking = self
                    .plane_updates
                    .values()
                    .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
                self.plane_installs = self.bootstrap.plane_installs.clone();
                self.refresh_runtime_caches();
                self.sync_cached_planes_from_updates();
                self.sync_workspace_from_bootstrap();
                *needs_snapshot = true;
            }
            FrontendEvent::PlaneUsageUpdated { snapshot } => {
                self.plane_usage_refreshing.remove(&snapshot.plane_id);
                match snapshot.status {
                    skarn_protocol::PlaneUsageStatus::AuthRequired => {
                        let already_authed =
                            self.plane_updates.get(&snapshot.plane_id).is_some_and(|u| {
                                u.auth_state == skarn_protocol::PlaneAuthState::Authenticated
                            });
                        if !already_authed {
                            self.plane_auth_required.insert(snapshot.plane_id.clone());
                        }
                    }
                    skarn_protocol::PlaneUsageStatus::Available => {
                        self.plane_auth_required.remove(&snapshot.plane_id);
                    }
                    _ => {}
                }
                self.plane_usage
                    .insert(snapshot.plane_id.clone(), snapshot.clone());
                self.sync_cached_planes_from_updates();
            }
            FrontendEvent::PlaneUpdatesChanged { updates } => {
                self.apply_plane_updates_metadata(updates, Some(cx));
                self.sync_plane_login_flows(updates, cx);
                self.plane_updates = updates.clone();
                self.plane_updates_checking = updates
                    .values()
                    .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
                self.plane_redetecting = false;
                self.cached_planes = self.runtime.available_planes();
                self.sync_cached_planes_from_updates();
            }
            FrontendEvent::PlaneInstallsChanged { installs } => {
                for (pid, st) in installs {
                    if let skarn_protocol::PlaneInstallState::Installed { resolved_path } = st {
                        self.bootstrap.settings.plane_binaries = self
                            .bootstrap
                            .settings
                            .plane_binaries
                            .clone()
                            .with_plane_override(pid, Some(resolved_path.clone()));
                        self.plane_auth_required.remove(pid);
                    }
                }
                self.plane_installs = installs.clone();
                self.cached_planes = self.runtime.available_planes();
                self.sync_cached_planes_from_updates();
            }
            FrontendEvent::PlaneLoginCommandReady { plane_id, command } => {
                self.settings_open = false;
                self.plane_login_pending.insert(plane_id.clone());
                self.run_command_in_terminal(command, cx);
                let name = skarn_runtime::managed_plane_display_name(plane_id);
                self.push_toast(
                    ToastTone::Info,
                    format!("Opening {name} sign-in in Terminal"),
                    Some(
                        "Finish sign-in in the Terminal — paste the auth code there if prompted."
                            .to_owned(),
                    ),
                    None,
                    cx,
                );
            }
            FrontendEvent::FileTreeChanged(tree) => {
                self.file_tree = tree.clone();
                self.file_tree_revision = self.file_tree_revision.wrapping_add(1);
                self.cached_dir_exists.borrow_mut().clear();
            }
            FrontendEvent::BufferSnapshot(buf) => {
                self.upsert_buffer_snapshot(buf.clone());
            }
            FrontendEvent::BufferChanged(changed) => {
                if let Some(existing) = self
                    .open_buffers
                    .iter_mut()
                    .find(|b| b.buffer_id == changed.buffer_id)
                {
                    apply_text_changes_to_string(&mut existing.text, &changed.changes);
                    existing.version = changed.version;
                    existing.dirty = true;
                }
            }
            FrontendEvent::GitStatusChanged(status) => {
                self.git_status = status.clone();
                if status.branch.is_some() {
                    self.git_branch = status.branch.clone();
                }
                self.reload_git_repo_entries();
            }
            FrontendEvent::GitDiffReady(diff) => {
                let key = (diff.path.as_str().to_string(), false);
                self.diffs
                    .entry(key)
                    .and_modify(|d| {
                        d.fallback_unified = diff.unified_diff.clone();
                    })
                    .or_insert_with(|| ActiveDiffState {
                        path: diff.path.clone(),
                        staged: false,
                        file_diff: skarn_git::FileDiff::default(),
                        fallback_unified: diff.unified_diff.clone(),
                    });
            }
            FrontendEvent::DiagnosticsChanged(diags) => {
                self.diagnostics = diags.clone();
            }
            FrontendEvent::LspServerStateChanged(state) => {
                if let Some(existing) = self
                    .lsp_servers
                    .iter_mut()
                    .find(|s| s.language == state.language)
                {
                    *existing = state.clone();
                } else {
                    self.lsp_servers.push(state.clone());
                }
            }
            FrontendEvent::ModelsChanged(_) | FrontendEvent::SkarnStatusChanged(_) => {
                *needs_bootstrap = true;
            }
            FrontendEvent::TerminalCreated(created) => {
                let id = created.terminal_id.clone();
                let buf = TerminalSessionBuffer::new(
                    id.clone(),
                    created.shell.clone(),
                    created.cwd.clone(),
                    self.last_terminal_cols,
                    self.last_terminal_rows,
                );
                if !self.terminals.iter().any(|t| t.terminal_id == id) {
                    self.terminals.push(buf);
                }
                self.active_terminal_id = Some(id.clone());
                if let Some(pending_cmd) = self.pending_terminal_command.take() {
                    let payload = if pending_cmd.ends_with('\n') || pending_cmd.ends_with('\r') {
                        pending_cmd
                    } else {
                        format!("{pending_cmd}\r")
                    };
                    self.send_terminal_input(&id, &payload);
                }
            }
            FrontendEvent::TerminalOutput(out) => {
                let replies = if let Some(term) = self
                    .terminals
                    .iter_mut()
                    .find(|t| t.terminal_id == out.terminal_id)
                {
                    term.push_output(&out.data)
                } else {
                    Vec::new()
                };
                for reply in replies {
                    self.send_terminal_input(&out.terminal_id, &reply);
                }
            }
            FrontendEvent::TerminalExited(exited) => {
                if let Some(term) = self
                    .terminals
                    .iter_mut()
                    .find(|t| t.terminal_id == exited.terminal_id)
                {
                    term.exit_code = Some(exited.code);
                }
            }
            FrontendEvent::WorkflowStarted(started) => {
                self.workflow_request_ids
                    .insert(started.run_id.clone(), started.request_id.clone());
                if let Some(run) = self
                    .workflow_runs
                    .iter_mut()
                    .find(|r| r.run_id == started.run_id)
                {
                    run.status = WorkflowStatus::Running;
                } else {
                    self.workflow_runs.insert(
                        0,
                        WorkflowRunDto {
                            run_id: started.run_id.clone(),
                            name: started.name.clone(),
                            status: WorkflowStatus::Running,
                            phases: Vec::new(),
                            steps: Vec::new(),
                            reports: Vec::new(),
                            artifacts: Vec::new(),
                            phase_usage: Vec::new(),
                            tokens: 0,
                            cost_usd: 0.0,
                            max_cost_usd: started.max_cost_usd,
                            error: None,
                        },
                    );
                }
                self.active_workflow_run_id = Some(started.run_id.clone());
            }
            FrontendEvent::WorkflowPhase(ev) => {
                if let Some(run) = self
                    .workflow_runs
                    .iter_mut()
                    .find(|r| r.run_id == ev.run_id)
                {
                    if let Some(existing) = run.phases.iter_mut().find(|p| p.name == ev.phase.name)
                    {
                        *existing = ev.phase.clone();
                    } else {
                        run.phases.push(ev.phase.clone());
                    }
                }
            }
            FrontendEvent::WorkflowStep(ev) => {
                if let Some(run) = self
                    .workflow_runs
                    .iter_mut()
                    .find(|r| r.run_id == ev.run_id)
                {
                    if let Some(existing) = run.steps.iter_mut().find(|s| s.id == ev.step.id) {
                        *existing = ev.step.clone();
                    } else {
                        run.steps.push(ev.step.clone());
                    }
                }
            }
            FrontendEvent::WorkflowReport(ev) => {
                if let Some(run) = self
                    .workflow_runs
                    .iter_mut()
                    .find(|r| r.run_id == ev.run_id)
                {
                    run.reports.push(ev.report.clone());
                }
            }
            FrontendEvent::WorkflowArtifact(ev) => {
                if let Some(run) = self
                    .workflow_runs
                    .iter_mut()
                    .find(|r| r.run_id == ev.run_id)
                {
                    run.artifacts.push(ev.artifact.clone());
                }
            }
            FrontendEvent::WorkflowApprovalNeeded(ev) => {
                if !self
                    .workflow_approvals
                    .iter()
                    .any(|a| a.approval_id == ev.approval_id)
                {
                    self.workflow_approvals.push(ev.clone());
                }
                if let Some(run) = self
                    .workflow_runs
                    .iter_mut()
                    .find(|r| r.run_id == ev.run_id)
                {
                    run.status = WorkflowStatus::AwaitingApproval;
                }
                self.push_toast(
                    ToastTone::Warn,
                    "Workflow approval needed",
                    Some(ev.summary.clone()),
                    Some(SoundCue::ApprovalRequired),
                    cx,
                );
            }
            FrontendEvent::WorkflowFinished(ev) => {
                let mut wf_name = ev.run_id.clone();
                if let Some(run) = self
                    .workflow_runs
                    .iter_mut()
                    .find(|r| r.run_id == ev.run_id)
                {
                    wf_name = run.name.clone();
                    run.status = ev.status;
                    run.tokens = ev.tokens;
                    run.cost_usd = ev.cost_usd;
                    run.max_cost_usd = ev.max_cost_usd;
                    if !ev.phase_usage.is_empty() {
                        run.phase_usage = ev.phase_usage.clone();
                    }
                    run.error = ev.error.clone();
                }
                self.workflow_approvals.retain(|a| a.run_id != ev.run_id);
                let (tone, label) = match ev.status {
                    WorkflowStatus::Completed => (ToastTone::Ok, "Workflow completed"),
                    WorkflowStatus::Stopped => (ToastTone::Info, "Workflow stopped"),
                    _ => (ToastTone::Error, "Workflow failed"),
                };
                self.push_toast(
                    tone,
                    label,
                    Some(ev.error.clone().unwrap_or(wf_name)),
                    Some(SoundCue::WorkflowFinished),
                    cx,
                );
            }
            FrontendEvent::ScopedGrantsChanged(changed) => {
                self.scoped_grants = changed.grants.clone();
            }
            FrontendEvent::TurnCheckpointUpdated(summary) => {
                self.upsert_turn_checkpoint(summary.clone());
                *needs_snapshot = true;
            }
            FrontendEvent::DecisionTrace(trace) => {
                self.decision_traces.insert(0, trace.clone());
                if self.decision_traces.len() > MAX_DECISION_TRACES {
                    self.decision_traces.truncate(MAX_DECISION_TRACES);
                }
            }
            FrontendEvent::Toast(t) => {
                let tone = match t.severity {
                    skarn_protocol::ToastSeverity::Error => ToastTone::Error,
                    skarn_protocol::ToastSeverity::Warning => ToastTone::Warn,
                    skarn_protocol::ToastSeverity::Success => ToastTone::Ok,
                    skarn_protocol::ToastSeverity::Info => ToastTone::Info,
                };
                let cue = (tone == ToastTone::Error).then_some(SoundCue::Error);
                self.push_toast(tone, t.message.clone(), None, cue, cx);
            }
            FrontendEvent::SubagentActivity(activity) => {
                self.record_subagent_activity_log(activity);
            }
            FrontendEvent::Error(err) => {
                self.last_error = Some(err.message.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Runtime error",
                    Some(err.message.clone()),
                    Some(SoundCue::Error),
                    cx,
                );
            }
            _ => {}
        }
    }
}
