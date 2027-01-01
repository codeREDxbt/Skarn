use skarn_protocol::{
    ApprovalId, FrontendEvent, RequestId, ToastDto, ToastSeverity, WorkflowApprovalNeededDto,
    WorkflowArtifactDto, WorkflowArtifactEventDto, WorkflowFinishedDto, WorkflowPhaseDto,
    WorkflowPhaseEventDto, WorkflowReportDto, WorkflowReportEventDto, WorkflowStartedDto,
    WorkflowStatus, WorkflowStepDto, WorkflowStepEventDto, WorkspaceId,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use uuid::Uuid;

use crate::lsp_bridge::LspBridge;
use crate::workspace::Workspace;

use super::event_log::EventLog;
use super::workflow_history::workflow_run_history;
use super::workspace_id_for;

// ---------------------------------------------------------------------------
// Phase 8 wave 2 Ã¢â‚¬â€  workflow dispatch (ROADMAP 8c, ARCHITECTURE Ã‚Â§18).
//
// `state.rs` owns the command/event mapping only: `skarn-workflow` runs the
// script, `workflows_host.rs` implements the blocking `Host`, and the run map
// here gives `WorkflowStop`/`WorkflowDecision` their address. The engine is a
// blocking call and always rides `spawn_blocking` (ARCHITECTURE Ã‚Â§18.4).
// ---------------------------------------------------------------------------

/// One run's stop switch: `workflows_host::WorkflowHost::cancel` captured as a
/// closure, so the run map never needs the concrete host type.
pub(crate) type WorkflowCancel = Arc<dyn Fn() + Send + Sync>;

pub(crate) type WorkflowDecide = Arc<
    dyn Fn(Uuid, skarn_ai::AgentDecision) -> Result<(), skarn_workflow::HostError> + Send + Sync,
>;

/// What one run needs from `workflows_host.rs`: the engine host and its stop
/// switch, both built for the workspace root the run was started in.
pub(crate) struct WorkflowHostBundle {
    pub(crate) host: Arc<dyn skarn_workflow::Host>,
    pub(crate) cancel: WorkflowCancel,
    pub(crate) decide: Option<WorkflowDecide>,
}

/// The shell-owned half of the host config: the gateway endpoint, key and
/// model are read from the session engine at run start. The host's cap
/// defaults live in `workflows_host.rs`.
pub(crate) struct WorkflowHostSettings {
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
    pub(crate) model_metadata: Option<skarn_ai::Model>,
    pub(crate) model_error: Option<String>,
    pub(crate) catalog_models: Vec<skarn_ai::Model>,
    pub(crate) capability_cache: Arc<crate::sessions::ToolCapabilityCache>,
    pub(crate) caps: skarn_ai::TurnCaps,
    pub(crate) workspace_trusted: bool,
    pub(crate) on_approval: crate::workflows_host::WorkflowApprovalHandler,
    /// Durable run identity for the per-run tool-effect ledger.
    pub(crate) durable_run_id: String,
}

/// Builds one host per run. Production is [`production_workflow_host`]; tests
/// install a fake through [`SkarnRuntime::install_workflow_host_factory`].
pub(crate) type WorkflowHostFactory =
    Arc<dyn Fn(PathBuf, WorkflowHostSettings) -> WorkflowHostBundle + Send + Sync>;

/// The construction contract this slice expects from `workflows_host.rs`:
/// `WorkflowHost::new(root, WorkflowHostConfig) -> Arc<WorkflowHost>`, plus
/// `impl skarn_workflow::Host for WorkflowHost` and `WorkflowHost::cancel`.
/// `WorkflowHostConfig::new(base_url, api_key, model)` is the shell's entry
/// point; every cap stays at the host's §18 defaults. The builder also
/// attaches the per-run tool-effect ledger with
/// `with_tool_effect_ledger(path, run_id)`.
pub(super) fn production_workflow_host(
    root: PathBuf,
    settings: WorkflowHostSettings,
) -> WorkflowHostBundle {
    // Match the host's own root canonicalization so the ledger lands in the
    // same run directory the engine writes its journal to.
    let ledger_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let mut config = crate::workflows_host::WorkflowHostConfig::new(
        settings.base_url,
        settings.api_key,
        settings.model,
    )
    .with_turn_caps(settings.caps)
    .with_workspace_trusted(settings.workspace_trusted)
    .with_capability_context(settings.capability_cache, settings.catalog_models)
    .with_tool_effect_ledger(
        skarn_workflow::tool_effects_path(
            &ledger_root,
            &skarn_workflow::RunId::from(settings.durable_run_id.as_str()),
        ),
        settings.durable_run_id,
    )
    .with_approval_handler(settings.on_approval);
    if let Some(model) = settings.model_metadata {
        config = config.with_model(model);
    }
    if let Some(error) = settings.model_error {
        config = config.with_model_error(Some(error));
    }
    let host = crate::workflows_host::WorkflowHost::new(root, config);
    let cancel_host = Arc::clone(&host);
    let decision_host = Arc::clone(&host);
    WorkflowHostBundle {
        host,
        cancel: Arc::new(move || cancel_host.cancel()),
        decide: Some(Arc::new(move |id, decision| {
            decision_host.decide(id, decision)
        })),
    }
}

/// One live run, keyed by the `request_id` the `WorkflowRun` command carried
/// (the id `WorkflowStop`/`WorkflowDecision` name). The host is kept alive for
/// the run's lifetime and its `cancel` closure is the stop switch.
pub(super) struct ActiveRun {
    /// Kept for the run's lifetime; the engine's own `Arc` clone does the work.
    /// The `WorkflowDecision` slice will read the approval slot through it.
    #[allow(dead_code)]
    pub(super) host: Arc<dyn skarn_workflow::Host>,
    pub(super) cancel: WorkflowCancel,
    pub(super) decide: Option<WorkflowDecide>,
    pub(super) run_id: String,
    pub(super) workspace_id: WorkspaceId,
    /// Distinguishes this run from a later run that reuses the request id.
    pub(super) token: Uuid,
}

/// The bridge from the engine's blocking progress events to `skarn://event`.
///
/// It owns the per-run protocol context (request id, cost cap, latest phase)
/// and the exactly-once guard for `WorkflowFinished`. The sink is an `Fn`, so
/// the mutable pieces are behind locks/atomics; each call is short and takes
/// no `await`.
pub(super) struct WorkflowStream {
    pub(super) log: Arc<EventLog>,
    pub(super) request_id: RequestId,
    pub(super) workspace_id: WorkspaceId,
    /// The workspace the run was started in. The terminal refresh uses it to
    /// prove the user is still looking at the same workspace.
    pub(super) workspace_root: PathBuf,
    /// The shell's one open-workspace slot. The terminal refresh locks it,
    /// reloads clean buffers, then releases it before emitting any event.
    pub(super) workspace: Arc<Mutex<Option<Workspace>>>,
    /// The language-server bridge slot. A clean reload sends the new full
    /// text and retracts stale diagnostics before the next request.
    pub(super) lsp: Arc<Mutex<Option<LspBridge>>>,
    /// The settings-fed LSP paths/args/enabled, used when this run is the
    /// first thing to start the workspace's bridge. Shared with the shell so
    /// a settings override is never silently dropped on the workflow path.
    pub(super) lsp_paths: skarn_lsp::LspServerPaths,
    pub(super) lsp_epoch: Arc<AtomicU64>,
    pub(super) started_lsp_epoch: u64,
    pub(super) trust: Arc<crate::workspace::LiveTrustState>,
    pub(super) max_cost_usd: f64,
    pub(super) name: String,
    pub(super) started: AtomicBool,
    /// The most recent `phase()` marker: the engine's steps carry no phase.
    pub(super) phase: Mutex<String>,
    /// Engine-minted run id, filled by the first (`Run`) event.
    pub(super) run_id: Arc<Mutex<Option<String>>>,
    pub(super) finished: AtomicBool,
}

impl WorkflowStream {
    fn record(&self, payload: FrontendEvent) {
        self.log.record(payload, Some(self.request_id.clone()));
    }

    /// The engine emits `Run` before evaluating, so every later event has an
    /// id. The request id is only a defensive fallback for a misbehaving sink.
    fn current_run_id(&self) -> String {
        self.run_id
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
            .unwrap_or_else(|| self.request_id.as_str().to_owned())
    }

    /// Post-run disk refresh (ROADMAP P8 gap 3): a workflow edits files
    /// directly, so open editor tabs must re-read them.
    ///
    /// The refresh only runs when the open workspace is still the one this run
    /// started in Ã¢â‚¬â€  a workspace switch during the run must never update the
    /// new workspace's buffers, raise its conflicts, or sync its language
    /// server. The workspace lock is taken for the reload only: the engine
    /// call already finished, and every event is emitted after the guard is
    /// dropped.
    fn refresh_workspace_buffers(&self) {
        let outcome = {
            let guard = self
                .workspace
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let Some(workspace) = guard.as_ref() else {
                return;
            };
            if workspace.root() != self.workspace_root.as_path()
                || workspace_id_for(workspace.root()) != self.workspace_id
            {
                return;
            }
            workspace.refresh_clean_buffers()
        };
        self.publish_refresh(outcome);
    }

    /// Emit one `BufferSnapshot` per changed clean buffer (after syncing its
    /// language server), one `BufferConflict` per dirty buffer whose disk text
    /// changed, one `BufferConflictCleared` for a marker that no longer
    /// applies, and one warning toast naming files the refresh could not read.
    /// Dirty local text is never replaced here.
    fn publish_refresh(&self, outcome: crate::workspace::BufferRefreshOutcome) {
        let same_workspace = {
            let workspace = self
                .workspace
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            workspace
                .as_ref()
                .is_some_and(|workspace| workspace.root() == self.workspace_root)
        };
        if !same_workspace {
            return;
        }
        for snapshot in outcome.updated {
            self.sync_lsp_reload(&snapshot.path, &snapshot.text);
            self.record(FrontendEvent::BufferSnapshot(snapshot));
        }
        for cleared in outcome.cleared {
            self.record(FrontendEvent::BufferConflictCleared(cleared));
        }
        for skipped in &outcome.skipped {
            let absolute = self.workspace_root.join(skipped.path.as_str());
            self.with_lsp(|bridge| bridge.invalidate_diagnostics(&absolute));
        }
        for conflict in outcome.conflicts {
            self.record(FrontendEvent::BufferConflict(conflict));
        }
        if outcome.skipped.is_empty() {
            return;
        }
        let notes = outcome
            .skipped
            .iter()
            .map(|skipped| format!("'{}' ({})", skipped.path.as_str(), skipped.message))
            .collect::<Vec<_>>();
        self.record(FrontendEvent::Toast(ToastDto {
            severity: ToastSeverity::Warning,
            message: format!(
                "Workflow files changed on disk; the editor {}.",
                notes.join("; ")
            ),
        }));
    }

    /// Send the reloaded text to the language server, then retract this path's
    /// diagnostics from the old text. A bridge that never started has no open
    /// document and no diagnostics, so there is nothing to sync.
    fn sync_lsp_reload(&self, path: &skarn_protocol::WorkspacePath, text: &str) {
        let absolute = self.workspace_root.join(path.as_str());
        self.with_lsp(|bridge| bridge.reload(absolute, text.to_owned()));
    }

    /// Run `action` against the run workspace's bridge, starting it if needed.
    /// Only called after the run's workspace identity matched the open one.
    fn with_lsp(&self, action: impl FnOnce(&LspBridge)) {
        if !self.trust.is_trusted() {
            return;
        }
        let log: Arc<EventLog> = Arc::clone(&self.log);
        let epoch = self.lsp_epoch.clone();
        let started = self.started_lsp_epoch;
        let emit: crate::lsp_bridge::Emit = Arc::new(move |event| {
            if epoch.load(Ordering::SeqCst) != started {
                return;
            }
            log.record(event, None);
        });
        let mut guard = self.lsp.lock().unwrap_or_else(|poison| poison.into_inner());
        if self.lsp_epoch.load(Ordering::SeqCst) != started {
            return;
        }
        if guard.is_none() {
            *guard = Some(LspBridge::start_with_paths(
                self.workspace_root.clone(),
                emit,
                self.lsp_paths.clone(),
            ));
        }
        if let Some(bridge) = guard.as_ref() {
            action(bridge);
        }
    }

    fn record_started(&self, name: String) {
        if !self.started.swap(true, Ordering::SeqCst) {
            self.record(FrontendEvent::WorkflowStarted(WorkflowStartedDto {
                run_id: self.current_run_id(),
                request_id: self.request_id.clone(),
                workspace_id: Some(self.workspace_id.clone()),
                name,
                max_cost_usd: self.max_cost_usd,
            }));
        }
    }

    pub(super) fn on_approval(&self, id: Uuid, card: skarn_ai::ApprovalCard) {
        if self.finished.load(Ordering::SeqCst) {
            return;
        }
        let (summary, path_or_command, diff_or_input) = match card {
            skarn_ai::ApprovalCard::Diff { path, diff } => {
                (format!("Write {path}"), path, Some(diff))
            }
            skarn_ai::ApprovalCard::Delete { path } => (format!("Delete {path}"), path, None),
            skarn_ai::ApprovalCard::Command { command } => {
                (format!("Run {command}"), command, None)
            }
            // Nested workflow tools are not armed by WorkflowHost. Do not
            // turn an unexpected nested grant into a generic write card.
            skarn_ai::ApprovalCard::Workflow { .. } => return,
            // Phase 9b plan cards belong to a chat session, not a workflow
            // subagent; an unexpected one is never rendered as a write.
            skarn_ai::ApprovalCard::Plan { .. } => return,
            // §19.4 question cards are a chat-session park, never a
            // workflow grant.
            skarn_ai::ApprovalCard::Question(_) => return,
        };
        self.record(FrontendEvent::WorkflowApprovalNeeded(
            WorkflowApprovalNeededDto {
                run_id: self.current_run_id(),
                request_id: self.request_id.clone(),
                approval_id: ApprovalId::new(id.to_string()).expect("UUID is a valid approval id"),
                summary,
                path_or_command,
                diff_or_input,
                can_approve_all_this_turn: false,
            },
        ));
    }

    pub(super) fn on_event(&self, event: skarn_workflow::WorkflowEvent) {
        use skarn_workflow::WorkflowEvent;
        match event {
            WorkflowEvent::Run { run_id, name } => {
                let run_id = run_id.to_string();
                *self
                    .run_id
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(run_id.clone());
                self.record_started(name);
            }
            WorkflowEvent::Phase { name } => {
                *self
                    .phase
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = name.clone();
                self.record(FrontendEvent::WorkflowPhase(WorkflowPhaseEventDto {
                    run_id: self.current_run_id(),
                    phase: WorkflowPhaseDto {
                        name,
                        status: WorkflowStatus::Running,
                    },
                }));
            }
            WorkflowEvent::Step { step } => {
                let phase = self
                    .phase
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                self.record(FrontendEvent::WorkflowStep(WorkflowStepEventDto {
                    run_id: self.current_run_id(),
                    step: workflow_step_dto(step, phase),
                }));
            }
            WorkflowEvent::Report { item } => {
                let phase = self
                    .phase
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                self.record(FrontendEvent::WorkflowReport(WorkflowReportEventDto {
                    run_id: self.current_run_id(),
                    report: WorkflowReportDto {
                        id: format!("report-{}", item.index),
                        item: workflow_report_item_text(&item.item),
                        artifact_id: item.artifact_id,
                        phase: (!phase.trim().is_empty()).then_some(phase),
                    },
                }));
            }
            WorkflowEvent::Artifact { artifact } => {
                let phase = self
                    .phase
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                let (kind, body) = match artifact.content {
                    skarn_workflow::ArtifactContent::Markdown(body) => {
                        ("markdown".to_owned(), body)
                    }
                    skarn_workflow::ArtifactContent::File(path) => ("file".to_owned(), path),
                };
                self.record(FrontendEvent::WorkflowArtifact(WorkflowArtifactEventDto {
                    run_id: self.current_run_id(),
                    artifact: WorkflowArtifactDto {
                        id: artifact.id,
                        title: artifact.title.unwrap_or_default(),
                        kind,
                        body,
                        phase: (!phase.trim().is_empty()).then_some(phase),
                    },
                }));
            }
            // The protocol union has no `workflow_log` arm; the run log the
            // panel shows is the step/report stream. Engine log lines are
            // intentionally dropped rather than smuggled into a toast.
            WorkflowEvent::Log { .. } => {}
            WorkflowEvent::Finished { report } => {
                if self.finished.swap(true, Ordering::SeqCst) {
                    return;
                }
                let run_id = report.run_id.to_string();
                *self
                    .run_id
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(run_id.clone());
                self.record(FrontendEvent::WorkflowFinished(WorkflowFinishedDto {
                    run_id,
                    request_id: self.request_id.clone(),
                    status: workflow_run_status(report.status),
                    // The engine reports cost, not tokens; the run summary
                    // carries what the host actually meters.
                    tokens: report.tokens,
                    cost_usd: report.cost_usd,
                    max_cost_usd: self.max_cost_usd,
                    phase_usage: self.phase_usage(),
                    error: report.error,
                }));
                // Terminal event recorded: files the run wrote are now safe to
                // reload into clean tabs.
                self.refresh_workspace_buffers();
            }
        }
    }

    /// The defensive terminal event for a run whose engine returned before it
    /// could emit `Finished` (a pre-`Run` rejection, a worker panic, or an
    /// engine contract break). The normal path is guarded by
    /// [`Self::finished`], so this is a no-op after the engine's own terminal
    /// event.
    pub(super) fn finish_fallback(
        &self,
        status: WorkflowStatus,
        cost_usd: f64,
        tokens: u64,
        error: Option<String>,
    ) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        // Once dispatch accepted a worker, even a persistence preflight
        // failure needs a visible run row, not an orphaned terminal event.
        self.record_started(self.name.clone());
        self.record(FrontendEvent::WorkflowFinished(WorkflowFinishedDto {
            run_id: self.current_run_id(),
            request_id: self.request_id.clone(),
            status,
            tokens,
            cost_usd,
            max_cost_usd: self.max_cost_usd,
            phase_usage: self.phase_usage(),
            error,
        }));
        // A worker that never reached the engine's `Finished` still may have
        // written files before the panic/pre-Run rejection.
        self.refresh_workspace_buffers();
    }

    /// Read phase-attributed receipt deltas after the engine has journaled its
    /// terminal report. This keeps live panels truthful without estimating from
    /// the run-wide total, while bootstrap remains the durable fallback.
    fn phase_usage(&self) -> Vec<skarn_protocol::WorkflowPhaseUsageDto> {
        let run_id = self
            .run_id
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        let Some(run_id) = run_id else {
            return Vec::new();
        };
        let id = skarn_workflow::RunId::from(run_id.as_str());
        let Ok(journal) = skarn_workflow::journal::Journal::load(&self.workspace_root, id) else {
            return Vec::new();
        };
        workflow_run_history(&journal).phase_usage
    }
}

pub(super) fn workflow_run_status(status: skarn_workflow::RunStatus) -> WorkflowStatus {
    use skarn_workflow::RunStatus;
    match status {
        RunStatus::Pending => WorkflowStatus::Pending,
        RunStatus::Running => WorkflowStatus::Running,
        RunStatus::AwaitingApproval => WorkflowStatus::AwaitingApproval,
        RunStatus::Completed => WorkflowStatus::Completed,
        RunStatus::Failed => WorkflowStatus::Failed,
        RunStatus::Stopped => WorkflowStatus::Stopped,
        // The protocol has no separate budget state; a cap trip is a failure
        // whose `error` names the budget.
        RunStatus::BudgetExceeded => WorkflowStatus::Failed,
    }
}

pub(super) fn workflow_step_status(status: skarn_workflow::StepStatus) -> WorkflowStatus {
    use skarn_workflow::StepStatus;
    match status {
        StepStatus::Pending => WorkflowStatus::Pending,
        StepStatus::Running => WorkflowStatus::Running,
        StepStatus::Ok => WorkflowStatus::Completed,
        StepStatus::Failed => WorkflowStatus::Failed,
        // No `skipped` arm exists on the wire; `stopped` keeps a journal-skipped
        // step from reading as a success.
        StepStatus::Skipped => WorkflowStatus::Stopped,
    }
}

pub(super) fn workflow_step_label(kind: skarn_workflow::StepKind) -> &'static str {
    use skarn_workflow::StepKind;
    match kind {
        StepKind::Phase => "phase",
        StepKind::Ask => "agent",
        StepKind::WorldRun => "command",
        StepKind::Files => "files",
        StepKind::Git => "git",
        StepKind::Report => "report",
        StepKind::Artifact => "artifact",
        StepKind::Log => "log",
    }
}

pub(super) fn workflow_step_dto(
    step: skarn_workflow::WorkflowStep,
    phase: String,
) -> WorkflowStepDto {
    // The engine's `detail` is the human label (`cargo test`, `read
    // src/main.rs`, an ask's instructions truncated to 80 chars); the wire
    // `label` is that action. The wire `detail` is the diagnostic slot, so a
    // failed step puts its error there.
    let label = if step.detail.is_empty() {
        workflow_step_label(step.kind).to_owned()
    } else {
        step.detail
    };
    WorkflowStepDto {
        id: format!("step-{}", step.index),
        phase,
        label,
        status: workflow_step_status(step.status),
        agent: step.agent,
        detail: step.error,
    }
}

pub(super) fn workflow_report_item_text(item: &serde_json::Value) -> String {
    match item {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}
