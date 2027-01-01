use skarn_protocol::{
    ApprovalId, DecisionDto, ProtocolErrorDto, RequestId, WorkflowSpecDto, WorkflowStatus,
};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use uuid::Uuid;

#[cfg(test)]
use super::workflow_stream::WorkflowHostFactory;
use super::workflow_stream::{
    workflow_run_status, ActiveRun, WorkflowHostSettings, WorkflowStream,
};
use super::{workspace_id_for, SkarnRuntime};

fn workflow_run_not_found() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "workflow_run_not_found".into(),
        message: "No workflow run is active for that request.".into(),
        retryable: false,
        ..Default::default()
    }
}

fn workflow_spec_error(error: skarn_workflow::WorkflowError) -> ProtocolErrorDto {
    use skarn_workflow::WorkflowError;
    let code = match error {
        WorkflowError::ScriptTooLarge { .. } => "workflow_script_too_large",
        WorkflowError::Syntax { .. } => "workflow_script_invalid",
        WorkflowError::NonLiteralCommand { .. } => "workflow_command_not_literal",
        _ => "invalid_workflow_spec",
    };
    ProtocolErrorDto {
        code: code.into(),
        message: error.to_string(),
        retryable: false,
        ..Default::default()
    }
}

pub(super) fn workflow_persistence_error(error: skarn_workflow::WorkflowError) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "workflow_resume_rejected".into(),
        message: error.to_string(),
        retryable: false,
        ..Default::default()
    }
}

/// A run whose cost cap already fired cannot resume: the confirmed grant is
/// spent, and resume never raises it silently. Continuing needs a new run with
/// a newly confirmed budget.
pub(super) fn workflow_budget_exhausted_error(
    max_cost_usd: f64,
    spent_usd: f64,
) -> ProtocolErrorDto {
    let spend = if spent_usd > 0.0 {
        format!(" (${spent_usd:.2} spent)")
    } else {
        String::new()
    };
    ProtocolErrorDto {
        code: "workflow_budget_exhausted".into(),
        message: format!(
            "This run reached its ${max_cost_usd:.2} cost cap{spend}. A resume cannot raise the confirmed budget: start a new run and confirm a new budget to continue."
        ),
        retryable: false,
        ..Default::default()
    }
}

/// The resume refusal that asks for a second confirmation. It names the count,
/// the first few step/agent labels, and the effect risk in one string (the
/// protocol error has no structured detail slot).
pub(super) fn workflow_incomplete_asks_message(asks: &[skarn_workflow::IncompleteAsk]) -> String {
    const SHOWN: usize = 3;
    let names = asks
        .iter()
        .take(SHOWN)
        .map(|ask| match &ask.label {
            Some(label) => format!("step {} ({}: {label})", ask.step_id, ask.agent),
            None => format!("step {} ({})", ask.step_id, ask.agent),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let more = asks.len().saturating_sub(SHOWN);
    let suffix = if more > 0 {
        format!(", and {more} more")
    } else {
        String::new()
    };
    format!(
        "Resume would dispatch {} unfinished ask step(s) again: {names}{suffix}. Tools in those steps may already have applied effects. Confirm to resume anyway.",
        asks.len()
    )
}

/// The separate partial-effect refusal. Names what the durable ledger proved,
/// then asks for the separate acknowledgement (never the ordinary Resume).
pub(super) fn workflow_partial_effects_message(partial: skarn_workflow::PartialEffects) -> String {
    let mut reasons = Vec::new();
    if partial.unfinished_effects > 0 {
        reasons.push(format!(
            "{} tool call(s) started without a recorded finish",
            partial.unfinished_effects
        ));
    }
    if partial.failed_effects > 0 {
        reasons.push(format!(
            "{} tool call(s) reported an error and may have applied part of the effect",
            partial.failed_effects
        ));
    }
    if partial.unfinished_ask_effects > 0 {
        reasons.push(format!(
            "{} side effect(s) belong to an unfinished ask",
            partial.unfinished_ask_effects
        ));
    }
    if partial.unattributed_effects > 0 {
        reasons.push(format!(
            "{} side effect(s) cannot be attributed to a completed step",
            partial.unattributed_effects
        ));
    }
    format!(
        "Resume would replay a run whose tools may already have applied effects ({}). Files or commands may already exist; resume does not undo them. Acknowledge partial effects to resume anyway.",
        reasons.join("; ")
    )
}

/// §18.1's confirmation contract, restated at the command boundary: the size
/// cap and the syntax scan run through [`skarn_workflow::prepare`], and every
/// command the script actually runs must be in the set the user confirmed.
/// The engine re-checks both when the run starts (it refuses to trust the
/// spec); doing it here means a bad request gets a typed command error instead
/// of a phantom run.
fn build_workflow_spec(
    spec: WorkflowSpecDto,
) -> Result<skarn_workflow::WorkflowSpec, ProtocolErrorDto> {
    let WorkflowSpecDto {
        name,
        script,
        commands,
        max_cost_usd,
    } = spec;
    let prepared =
        skarn_workflow::prepare(name, script, max_cost_usd).map_err(workflow_spec_error)?;
    let approved = skarn_workflow::CommandSet::new(commands);
    for command in prepared.command_set.iter() {
        if !approved.contains(command) {
            return Err(ProtocolErrorDto {
                code: "workflow_command_not_confirmed".into(),
                message: format!(
                    "The workflow script runs `{command}`, which is not in the confirmed command set."
                ),
                retryable: false,
                ..Default::default()
            });
        }
    }
    Ok(skarn_workflow::WorkflowSpec {
        name: prepared.name,
        source: prepared.script,
        command_set: approved,
        max_cost_usd: prepared.max_cost_usd,
    })
}

/// How [`SkarnRuntime::launch_workflow`] should open the durable run.
pub(super) enum WorkflowLaunch {
    /// A newly confirmed run.
    New,
    /// Replay an existing run; the flags are the user's explicit consents:
    /// re-dispatch unfinished asks, and replay effects that may already exist.
    Resume {
        allow_incomplete_asks: bool,
        acknowledge_partial_effects: bool,
    },
}

impl SkarnRuntime {
    /// Hermetic tests swap the real `workflows_host::WorkflowHost` for a fake
    /// whose commands complete without a gateway. Kept `cfg(test)` so no
    /// production path can silently bypass the real host.
    #[cfg(test)]
    pub(super) fn install_workflow_host_factory(&self, factory: WorkflowHostFactory) {
        *self
            .workflow_hosts
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = factory;
    }

    // -----------------------------------------------------------------
    // Phase 8 wave 2 Ã¢â‚¬â€  WorkflowRun / WorkflowStop / WorkflowDecision
    // -----------------------------------------------------------------

    /// Validate a `WorkflowRun` spec, reserve its request id, and start the
    /// blocking engine on a worker thread.
    ///
    /// Policy: **concurrent runs are allowed** Ã¢â‚¬â€  every protocol event is
    /// `run_id`-scoped, so the panel can follow more than one graph Ã¢â‚¬â€  but a
    /// new run may not reuse a *live* request id. `WorkflowStop` and
    /// `WorkflowDecision` address a run by that id, so it has to stay unique
    /// while the run is active. (The engine's per-run cost cap already bounds
    /// each run; there is no global workflow budget in this slice.)
    pub(super) fn start_workflow(
        &self,
        request_id: RequestId,
        spec: WorkflowSpecDto,
    ) -> Result<(), ProtocolErrorDto> {
        let spec = build_workflow_spec(spec)?;
        let root = self.workspace_root_path().ok_or_else(|| ProtocolErrorDto {
            code: "no_workspace".into(),
            message: "A workflow needs a workspace root Ã¢â‚¬â€  open a folder first.".into(),
            retryable: false,
            ..Default::default()
        })?;
        self.launch_workflow(
            request_id,
            root,
            spec,
            skarn_workflow::RunId::new(),
            WorkflowLaunch::New,
        )
    }

    pub(super) fn launch_workflow(
        &self,
        request_id: RequestId,
        root: PathBuf,
        spec: skarn_workflow::WorkflowSpec,
        durable_run_id: skarn_workflow::RunId,
        launch: WorkflowLaunch,
    ) -> Result<(), ProtocolErrorDto> {
        let (resume, allow_incomplete_asks, acknowledge_partial_effects) = match launch {
            WorkflowLaunch::New => (false, false, false),
            WorkflowLaunch::Resume {
                allow_incomplete_asks,
                acknowledge_partial_effects,
            } => (true, allow_incomplete_asks, acknowledge_partial_effects),
        };
        let workspace_id = workspace_id_for(&root);
        let run_id = Arc::new(Mutex::new(Some(durable_run_id.to_string())));
        let stream = Arc::new(WorkflowStream {
            lsp_epoch: self.lsp_epoch.clone(),
            started_lsp_epoch: self.lsp_epoch.load(Ordering::SeqCst),
            trust: Arc::clone(&self.trust),
            log: self.event_log(),
            request_id: request_id.clone(),
            workspace_id: workspace_id.clone(),
            workspace_root: root.clone(),
            workspace: Arc::clone(&self.workspace),
            lsp: Arc::clone(&self.lsp),
            lsp_paths: self.lsp_paths.clone(),
            max_cost_usd: spec.max_cost_usd,
            name: spec.name.clone(),
            started: AtomicBool::new(false),
            phase: Mutex::new(String::new()),
            run_id,
            finished: AtomicBool::new(false),
        });
        // Clone the factory out under the lock; the lock is never held while
        // the host is built or the worker is spawned.
        let factory = {
            let guard = self
                .workflow_hosts
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            Arc::clone(&*guard)
        };
        // A workflow can be pure files/git/commands, so a missing gateway key
        // does not block the run: the host's `ask` reports it at the failing
        // step and the run finishes `failed` with that error.
        let approval_stream = Arc::clone(&stream);
        let resolved_model = self.sessions.resolve_model_for_dispatch(None);
        let active_model = resolved_model
            .as_ref()
            .map(|model| model.id.clone())
            .unwrap_or_else(|_| self.sessions.active_model_id().unwrap_or_default());
        let (model_metadata, model_error) = match resolved_model {
            Ok(model) => (Some(model), None),
            Err(err) => (None, Some(err.message)),
        };
        let caps = self.sessions.workflow_turn_caps(
            model_metadata
                .as_ref()
                .and_then(|model| model.context_window)
                .unwrap_or(0),
        );
        let workspace_trusted = self.trust.is_trusted();
        let bundle = factory(
            root.clone(),
            WorkflowHostSettings {
                base_url: self.sessions.base_url(),
                api_key: self.sessions.fetch_api_key().unwrap_or_default(),
                model: active_model,
                model_metadata,
                model_error,
                catalog_models: self.sessions.catalog_models(),
                capability_cache: self.sessions.tool_capability_cache(),
                caps,
                workspace_trusted,
                on_approval: Arc::new(move |id, card| approval_stream.on_approval(id, card)),
                durable_run_id: durable_run_id.to_string(),
            },
        );
        let token = Uuid::new_v4();
        {
            let mut runs = self
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if runs.contains_key(&request_id) {
                return Err(ProtocolErrorDto {
                    code: "workflow_run_already_active".into(),
                    message: "That request already owns a live workflow run.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            if runs.values().any(|run| {
                run.run_id == durable_run_id.as_str() && run.workspace_id == workspace_id
            }) {
                return Err(ProtocolErrorDto {
                    code: "workflow_run_already_active".into(),
                    message: "That persisted workflow already has a live worker.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            runs.insert(
                request_id.clone(),
                ActiveRun {
                    host: Arc::clone(&bundle.host),
                    cancel: bundle.cancel,
                    decide: bundle.decide,
                    run_id: durable_run_id.to_string(),
                    workspace_id,
                    token,
                },
            );
        }

        let sink_stream = Arc::clone(&stream);
        let sink: skarn_workflow::EventSink = Arc::new(move |event| sink_stream.on_event(event));

        let runs = Arc::clone(&self.workflow_runs);
        crate::async_rt::spawn_blocking(move || {
            let host = bundle.host;
            let usage_host = Arc::clone(&host);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                skarn_workflow::run_workflow_persisted(
                    &spec,
                    host,
                    sink,
                    skarn_workflow::RunOptions {
                        workspace_root: root,
                        run_id: durable_run_id,
                        resume,
                        // Only a user-confirmed resume passes `true`; a new
                        // run and an unconfirmed resume keep the fail-closed
                        // default for unfinished asks. The partial-effect
                        // acknowledgement is its own explicit action.
                        allow_incomplete_asks,
                        acknowledge_partial_effects,
                    },
                )
            }));
            match outcome {
                Ok(Ok(outcome)) => stream.finish_fallback(
                    workflow_run_status(outcome.report.status),
                    outcome.report.cost_usd,
                    outcome.report.tokens,
                    outcome.report.error,
                ),
                Ok(Err(error)) => {
                    // The engine emits `Finished` before returning a post-Run
                    // error, so the guard makes this a no-op on that path. It
                    // only fires for a pre-Run rejection (which the validation
                    // above should make unreachable).
                    let status = if matches!(error, skarn_workflow::WorkflowError::Stopped) {
                        WorkflowStatus::Stopped
                    } else {
                        WorkflowStatus::Failed
                    };
                    stream.finish_fallback(
                        status,
                        usage_host.cost_usd(),
                        usage_host.tokens(),
                        Some(error.to_string()),
                    );
                }
                Err(_) => stream.finish_fallback(
                    WorkflowStatus::Failed,
                    usage_host.cost_usd(),
                    usage_host.tokens(),
                    Some("the workflow worker panicked".into()),
                ),
            }
            // Token-checked removal: a later run may already have reused the
            // request id once this one finished, and must not be evicted.
            let mut active = runs.lock().unwrap_or_else(|poison| poison.into_inner());
            if active
                .get(&request_id)
                .is_some_and(|run| run.token == token)
            {
                active.remove(&request_id);
            }
        });
        Ok(())
    }

    /// `WorkflowStop`: flip the active host's cancel switch. The engine then
    /// ends the script and emits its one `WorkflowFinished(stopped)`; the
    /// worker removes the entry. A finished/unknown run is a typed error, not
    /// silent success Ã¢â‚¬â€  the protocol's stop names a live run.
    pub(super) fn stop_workflow(&self, request_id: &RequestId) -> Result<(), ProtocolErrorDto> {
        let cancel = {
            let runs = self
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            runs.get(request_id).map(|run| Arc::clone(&run.cancel))
        };
        let Some(cancel) = cancel else {
            return Err(workflow_run_not_found());
        };
        cancel();
        Ok(())
    }

    /// `WorkflowDecision`: workflow approvals are the subagent cards of the
    /// next slice. Wave 2 has no approval slot on the engine host, so the
    /// decision is typed-unsupported and the run is left intact (the panel can
    /// still Stop it).
    pub(super) fn workflow_decision(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
    ) -> Result<(), ProtocolErrorDto> {
        if decision == DecisionDto::Stop {
            return self.stop_workflow(request_id);
        }
        let (decide, workspace_id) = {
            let runs = self
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let run = runs.get(request_id).ok_or_else(workflow_run_not_found)?;
            (run.decide.clone(), run.workspace_id.clone())
        };
        if self.current_workspace_id().as_ref() != Some(&workspace_id) {
            return Err(ProtocolErrorDto {
                code: "workflow_workspace_changed".into(),
                message: "Return to the workflow's workspace before deciding its approval.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        let decide = decide.ok_or_else(|| ProtocolErrorDto {
            code: "workflow_approval_unavailable".into(),
            message: "This workflow host has no approval channel.".into(),
            retryable: false,
            ..Default::default()
        })?;
        let id = Uuid::parse_str(approval_id.as_str()).map_err(|_| ProtocolErrorDto {
            code: "workflow_approval_not_found".into(),
            message: "No pending workflow approval matches that id.".into(),
            retryable: false,
            ..Default::default()
        })?;
        let decision =
            match decision {
                DecisionDto::Answer => return Err(ProtocolErrorDto {
                    code: "invalid_workflow_decision".into(),
                    message:
                        "Workflow effects require an explicit approval or denial, not an answer."
                            .into(),
                    retryable: false,
                    ..Default::default()
                }),
                DecisionDto::Approve => skarn_ai::AgentDecision::Approve,
                DecisionDto::Deny => skarn_ai::AgentDecision::Deny,
                DecisionDto::ApproveAllThisTurn => {
                    return Err(ProtocolErrorDto {
                        code: "workflow_blanket_approval_rejected".into(),
                        message: "Approve each workflow side effect separately.".into(),
                        retryable: false,
                        ..Default::default()
                    })
                }
                DecisionDto::Stop => unreachable!("handled before approval lookup"),
                DecisionDto::Revise => {
                    return Err(ProtocolErrorDto {
                        code: "workflow_approval_not_revisable".into(),
                        message: "Workflow approvals cannot be revised.".into(),
                        retryable: false,
                        ..Default::default()
                    })
                }
            };
        decide(id, decision).map_err(|error| ProtocolErrorDto {
            code: "workflow_approval_not_found".into(),
            message: error.to_string(),
            retryable: false,
            ..Default::default()
        })
    }
}
