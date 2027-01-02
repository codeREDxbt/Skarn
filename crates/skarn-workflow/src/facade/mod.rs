//! The JS-to-Rust bridge: the §18.2 facade over [`Host`].
//!
//! The script sees exactly eight globals — `agent`, `phase`, `world`, `files`,
//! `git`, `report`, `artifact`, `log` — installed here. Everything the facade
//! does goes through the blocking [`Host`] trait; the engine itself never
//! touches the filesystem, the network, or a process.
//!
//! Three invariants live in this file:
//!
//! * **`world.run` is gated.** The command must be in the confirmed
//!   [`crate::CommandSet`]; a command that was not a literal at confirmation
//!   time fails loudly ([`WorkflowError::UnconfirmedCommand`]).
//! * **`ask` results are validated, never coerced.** A schema mismatch
//!   ([`WorkflowError::SchemaMismatch`]) names the offending field.
//! * **Every facade call is a step.** Steps are counted against the 256-step
//!   cap, journaled, and emitted as [`WorkflowEvent::Step`].
//!
//! Facade errors abort the run even if the script catches the JS exception: a
//! confirmed workflow cannot paper over a broken contract with `try`/`catch`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_engine::{Context, JsResult, JsValue};

use crate::budget::Budget;
use crate::persisted::{persistence_error, ArtifactRecord, Durable, ReportItemRecord};
use crate::sandbox::Limits;
use crate::subagent::{AgentRef, AgentRegistry};
use crate::{
    Artifact, ArtifactContent, CommandSet, EventSink, Host, ReportItem, RunId, StepKind,
    StepStatus, WorkflowError, WorkflowEvent, WorkflowReport, WorkflowSpec, WorkflowStep,
};

mod handlers;
mod helpers;

use handlers::{
    js_agent, js_artifact_file, js_artifact_markdown, js_files_glob, js_files_grep, js_files_read,
    js_git_changed_files, js_git_diff, js_git_log, js_git_status, js_log, js_phase, js_report,
    js_world_run,
};
use helpers::{define_global, namespace, native, FACADE_GLOBALS};

/// Opaque handle stored as context host data so the zero-capture native
/// functions can find the run they belong to.
pub(crate) struct FacadeHandle(Rc<Facade>);

/// Run-scoped facade state. Shared by every native function of one run.
pub(crate) struct Facade {
    inner: RefCell<State>,
}

struct State {
    run_id: RunId,
    name: String,
    host: Arc<dyn Host>,
    sink: EventSink,
    limits: Limits,
    command_set: CommandSet,
    budget: Budget,
    agents: AgentRegistry,
    steps: u64,
    steps_log: Vec<WorkflowStep>,
    phases: Vec<String>,
    /// The `phase()` marker in effect; stamped onto every journaled record so
    /// history can group steps, reports and artifacts without guessing.
    current_phase: Option<String>,
    /// The step whose body is running; report/artifact records join it back
    /// to its step identity.
    current_step: Option<u64>,
    artifacts: Vec<Artifact>,
    report_items: u64,
    spent_usd: f64,
    tokens: u64,
    durable: Option<Durable>,
    replaying: bool,
    fatal: Option<WorkflowError>,
}

impl Facade {
    pub(crate) fn new(
        run_id: RunId,
        spec: &WorkflowSpec,
        limits: Limits,
        host: Arc<dyn Host>,
        sink: EventSink,
    ) -> Self {
        Self {
            inner: RefCell::new(State {
                run_id,
                name: spec.name.clone(),
                host,
                sink,
                limits,
                command_set: spec.command_set.clone(),
                budget: Budget::new(spec.max_cost_usd),
                agents: AgentRegistry::default(),
                steps: 0,
                steps_log: Vec::new(),
                phases: Vec::new(),
                current_phase: None,
                current_step: None,
                artifacts: Vec::new(),
                report_items: 0,
                spent_usd: 0.0,
                tokens: 0,
                durable: None,
                replaying: false,
                fatal: None,
            }),
        }
    }

    pub(crate) fn with_durable(self, durable: Durable) -> Self {
        {
            let mut state = self.inner.borrow_mut();
            state.spent_usd = durable.spent_usd;
            state.tokens = durable.tokens;
            state.durable = Some(durable);
        }
        self
    }

    pub(crate) fn persist_report(&self, report: &WorkflowReport) -> Result<(), WorkflowError> {
        let mut state = self.inner.borrow_mut();
        if let Some(durable) = &mut state.durable {
            durable.append(
                "engine_run_finished",
                serde_json::to_value(report).map_err(persistence_error)?,
            )?;
        }
        Ok(())
    }

    pub(crate) fn verify_replayed(&self) -> Result<(), WorkflowError> {
        let state = self.inner.borrow();
        if let Some(durable) = &state.durable {
            durable.verify_replayed(state.steps)?;
        }
        Ok(())
    }

    fn host(&self) -> Arc<dyn Host> {
        self.inner.borrow().host.clone()
    }

    fn emit(&self, event: WorkflowEvent) {
        let sink = self.inner.borrow().sink.clone();
        sink(event);
    }

    fn is_confirmed(&self, command: &str) -> bool {
        self.inner.borrow().command_set.contains(command)
    }

    fn intern_agent(&self, name: &str, persona: Option<&str>) -> AgentRef {
        self.inner.borrow_mut().agents.intern(name, persona)
    }

    fn registered_agent(&self, name: &str) -> Option<AgentRef> {
        self.inner
            .borrow()
            .agents
            .agents()
            .iter()
            .find(|agent| agent.name == name)
            .cloned()
    }

    fn set_spent(&self, spent_usd: f64) {
        let mut state = self.inner.borrow_mut();
        if state.durable.is_none() {
            state.spent_usd = spent_usd;
            state.tokens = state.host.tokens();
        }
    }

    /// Record the first fatal error of the run.
    pub(crate) fn fail(&self, error: WorkflowError) {
        let mut state = self.inner.borrow_mut();
        if state.fatal.is_none() {
            state.fatal = Some(error);
        }
    }

    /// The run's fatal error, if any.
    pub(crate) fn fatal(&self) -> Option<WorkflowError> {
        self.inner.borrow().fatal.clone()
    }

    pub(crate) fn cancellation(&self) -> Option<WorkflowError> {
        self.host().is_cancelled().then_some(WorkflowError::Stopped)
    }

    /// A budget violation that appeared after the last step boundary.
    pub(crate) fn budget_violation(&self) -> Option<WorkflowError> {
        let state = self.inner.borrow();
        if state.budget.allows(state.spent_usd) {
            None
        } else {
            Some(WorkflowError::BudgetExceeded {
                limit: state.budget.limit(),
                spent: state.spent_usd,
            })
        }
    }

    /// Run `body` as one counted, journaled step.
    pub(crate) fn step<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        kind: StepKind,
        agent: Option<&str>,
        detail: impl Into<String>,
        inputs: serde_json::Value,
        body: impl FnOnce() -> Result<T, WorkflowError>,
    ) -> Result<T, WorkflowError> {
        if self.host().is_cancelled() {
            return Err(WorkflowError::Stopped);
        }
        let index = self.begin_step(kind, agent, &detail.into(), &inputs)?;
        let replay = {
            let state = self.inner.borrow();
            state
                .durable
                .as_ref()
                .map(|durable| {
                    durable.replay(state.steps_log.last().expect("step started"), &inputs)
                })
                .transpose()?
                .flatten()
        };
        let mut agent_state = None;
        let result = (|| {
            if replay.is_some() && kind == StepKind::Ask {
                let checkpoint = self
                    .inner
                    .borrow()
                    .durable
                    .as_ref()
                    .and_then(|durable| durable.agent_state(index))
                    .cloned();
                if let Some(checkpoint) = checkpoint {
                    self.host().restore_agent(
                        agent.ok_or_else(|| {
                            persistence_error("ask checkpoint has no agent identity")
                        })?,
                        &checkpoint,
                    )?;
                }
            }
            let value = if let Some(value) = &replay {
                if matches!(
                    kind,
                    StepKind::Phase | StepKind::Report | StepKind::Artifact | StepKind::Log
                ) {
                    self.inner.borrow_mut().replaying = true;
                    let result = body();
                    self.inner.borrow_mut().replaying = false;
                    result
                } else {
                    serde_json::from_value(value.clone()).map_err(persistence_error)
                }
            } else {
                body()
            }?;
            if replay.is_none() && kind == StepKind::Ask && self.inner.borrow().durable.is_some() {
                agent_state =
                    self.host().snapshot_agent(agent.ok_or_else(|| {
                        persistence_error("ask checkpoint has no agent identity")
                    })?)?;
            }
            Ok(value)
        })();
        let result = result.map_err(|error| self.cancellation().unwrap_or(error));
        match result {
            Ok(value) => {
                self.finish_step(
                    index,
                    StepStatus::Ok,
                    None,
                    Some(serde_json::to_value(&value).map_err(persistence_error)?),
                    replay.is_some(),
                    agent_state,
                )?;
                Ok(value)
            }
            Err(error) => {
                self.finish_step(
                    index,
                    StepStatus::Failed,
                    Some(error.to_string()),
                    None,
                    replay.is_some(),
                    None,
                )?;
                Err(error)
            }
        }
    }

    fn begin_step(
        &self,
        kind: StepKind,
        agent: Option<&str>,
        detail: &str,
        inputs: &serde_json::Value,
    ) -> Result<u64, WorkflowError> {
        let (index, event, started_step) = {
            let mut state = self.inner.borrow_mut();
            if let Some(error) = &state.fatal {
                return Err(error.clone());
            }
            if state.steps as usize >= state.limits.max_steps {
                let error = WorkflowError::StepLimitExceeded {
                    limit: state.limits.max_steps,
                };
                state.fatal = Some(error.clone());
                return Err(error);
            }
            let step = WorkflowStep {
                index: state.steps + 1,
                kind,
                agent: agent.map(str::to_owned),
                status: StepStatus::Running,
                detail: detail.to_owned(),
                error: None,
            };
            let replay = state
                .durable
                .as_ref()
                .map(|durable| durable.replay(&step, inputs))
                .transpose()?
                .flatten()
                .is_some();
            if !replay && !state.budget.allows(state.spent_usd) {
                let error = WorkflowError::BudgetExceeded {
                    limit: state.budget.limit(),
                    spent: state.spent_usd,
                };
                state.fatal = Some(error.clone());
                return Err(error);
            }
            state.steps += 1;
            let phase = state.current_phase.clone();
            if !replay {
                if let Some(durable) = &mut state.durable {
                    durable.start(&step, inputs.clone(), phase)?;
                }
            }
            state.current_step = Some(step.index);
            state.steps_log.push(step.clone());
            let started_step = (!replay).then(|| step.clone());
            (step.index, WorkflowEvent::Step { step }, started_step)
        };
        // Before any body runs: a tool inside this step can now attribute its
        // ledger records to the durable step/ask identity.
        if let Some(step) = started_step {
            self.host().note_step_started(&step);
        }
        self.emit(event);
        Ok(index)
    }

    fn finish_step(
        &self,
        index: u64,
        status: StepStatus,
        error: Option<String>,
        value: Option<serde_json::Value>,
        replay: bool,
        agent_state: Option<serde_json::Value>,
    ) -> Result<(), WorkflowError> {
        let event = {
            let mut state = self.inner.borrow_mut();
            let Some(step) = state.steps_log.iter_mut().find(|step| step.index == index) else {
                return Ok(());
            };
            step.status = status;
            step.error = error;
            let snapshot = step.clone();
            let phase = state.current_phase.clone();
            state.current_step = None;
            if !replay {
                let host = state.host.clone();
                if let Some(durable) = &mut state.durable {
                    durable.finish(&snapshot, value, agent_state, phase, host.as_ref())?;
                    let spent = durable.spent_usd;
                    let tokens = durable.tokens;
                    state.spent_usd = spent;
                    state.tokens = tokens;
                }
            }
            WorkflowEvent::Step { step: snapshot }
        };
        self.emit(event);
        Ok(())
    }

    fn record_phase(&self, name: &str) -> Result<(), WorkflowError> {
        {
            let mut state = self.inner.borrow_mut();
            if !state.replaying {
                if let Some(durable) = &mut state.durable {
                    durable.append("phase_started", serde_json::json!({"phase": name}))?;
                }
            }
            if !state.phases.iter().any(|phase| phase == name) {
                state.phases.push(name.to_owned());
            }
            state.current_phase = Some(name.to_owned());
        }
        self.emit(WorkflowEvent::Phase {
            name: name.to_owned(),
        });
        Ok(())
    }

    fn record_report(
        &self,
        item: serde_json::Value,
        artifact_id: Option<String>,
    ) -> Result<ReportItem, WorkflowError> {
        let bytes = serde_json::to_vec(&item).map_or(usize::MAX, |encoded| encoded.len());
        let recorded = {
            let mut state = self.inner.borrow_mut();
            if state.report_items as usize >= state.limits.max_report_items {
                return Err(WorkflowError::LimitExceeded {
                    what: "report item count".to_owned(),
                    limit: state.limits.max_report_items,
                });
            }
            if bytes > state.limits.max_report_item_bytes {
                return Err(WorkflowError::LimitExceeded {
                    what: format!("report item size ({bytes} bytes)"),
                    limit: state.limits.max_report_item_bytes,
                });
            }
            state.report_items += 1;
            ReportItem {
                index: state.report_items,
                item,
                artifact_id,
            }
        };
        let replaying = self.inner.borrow().replaying;
        if !replaying {
            self.host()
                .report(&recorded.item, recorded.artifact_id.as_deref())?;
        }
        if !replaying {
            let mut state = self.inner.borrow_mut();
            if let Some(step_id) = state.current_step {
                let record = ReportItemRecord {
                    step_id,
                    phase: state.current_phase.clone(),
                    index: recorded.index,
                    item: recorded.item.clone(),
                    artifact_id: recorded.artifact_id.clone(),
                };
                if let Some(durable) = &mut state.durable {
                    durable.report_item(&record)?;
                }
            }
        }
        self.emit(WorkflowEvent::Report {
            item: recorded.clone(),
        });
        Ok(recorded)
    }

    fn record_artifact(&self, artifact: Artifact) -> Result<(), WorkflowError> {
        let size = match &artifact.content {
            ArtifactContent::Markdown(content) => content.len(),
            ArtifactContent::File(path) => path.len(),
        };
        {
            let state = self.inner.borrow();
            if state
                .artifacts
                .iter()
                .any(|existing| existing.id == artifact.id)
            {
                return Err(WorkflowError::Script {
                    message: format!("artifact id `{}` was already used", artifact.id),
                });
            }
            if size > state.limits.max_artifact_bytes {
                return Err(WorkflowError::LimitExceeded {
                    what: format!("artifact size ({size} bytes)"),
                    limit: state.limits.max_artifact_bytes,
                });
            }
        }
        let host = self.host();
        let replaying = self.inner.borrow().replaying;
        if !replaying {
            match &artifact.content {
                ArtifactContent::Markdown(content) => {
                    host.artifact_markdown(&artifact.id, artifact.title.as_deref(), content)?;
                }
                ArtifactContent::File(path) => {
                    host.artifact_file(&artifact.id, artifact.title.as_deref(), path)?;
                }
            }
        }
        if !replaying {
            let mut state = self.inner.borrow_mut();
            if let Some(step_id) = state.current_step {
                let record = ArtifactRecord {
                    step_id,
                    phase: state.current_phase.clone(),
                    artifact: artifact.clone(),
                };
                if let Some(durable) = &mut state.durable {
                    durable.artifact(&record)?;
                }
            }
        }
        self.inner.borrow_mut().artifacts.push(artifact.clone());
        self.emit(WorkflowEvent::Artifact { artifact });
        Ok(())
    }

    /// The terminal report snapshot.
    pub(crate) fn report(
        &self,
        status: crate::RunStatus,
        error: Option<String>,
        elapsed_ms: u64,
    ) -> WorkflowReport {
        let state = self.inner.borrow();
        WorkflowReport {
            run_id: state.run_id.clone(),
            name: state.name.clone(),
            status,
            elapsed_ms,
            phases: state.phases.clone(),
            steps: state.steps_log.clone(),
            artifacts: state.artifacts.clone(),
            cost_usd: state.spent_usd,
            tokens: state.tokens,
            error,
        }
    }
}

/// Install the facade into `ctx` as the realm's only extra globals.
///
/// # Errors
/// A JS failure while defining a global (should not happen on a fresh realm).
pub(crate) fn install(ctx: &mut Context, facade: Rc<Facade>) -> JsResult<()> {
    ctx.insert_data(FacadeHandle(facade));

    let agent_fn = native(ctx, js_agent, "agent", 2);
    let phase_fn = native(ctx, js_phase, "phase", 1);
    let report_fn = native(ctx, js_report, "report", 2);
    let log_fn = native(ctx, js_log, "log", 1);

    let world_run = native(ctx, js_world_run, "run", 3);
    let files_glob = native(ctx, js_files_glob, "glob", 1);
    let files_grep = native(ctx, js_files_grep, "grep", 2);
    let files_read = native(ctx, js_files_read, "read", 1);
    let git_changed_files = native(ctx, js_git_changed_files, "changedFiles", 1);
    let git_diff = native(ctx, js_git_diff, "diff", 2);
    let git_status = native(ctx, js_git_status, "status", 0);
    let git_log = native(ctx, js_git_log, "log", 1);
    let artifact_markdown = native(ctx, js_artifact_markdown, "markdown", 3);
    let artifact_file = native(ctx, js_artifact_file, "file", 3);

    let world = namespace(ctx, &[("run", world_run)]);
    let files = namespace(
        ctx,
        &[
            ("glob", files_glob),
            ("grep", files_grep),
            ("read", files_read),
        ],
    );
    let git = namespace(
        ctx,
        &[
            ("changedFiles", git_changed_files),
            ("diff", git_diff),
            ("status", git_status),
            ("log", git_log),
        ],
    );
    let artifact = namespace(
        ctx,
        &[("markdown", artifact_markdown), ("file", artifact_file)],
    );

    let global = ctx.global_object();
    for (name, value) in [
        ("agent", agent_fn),
        ("phase", phase_fn),
        ("world", JsValue::from(world)),
        ("files", JsValue::from(files)),
        ("git", JsValue::from(git)),
        ("report", report_fn),
        ("artifact", JsValue::from(artifact)),
        ("log", log_fn),
    ] {
        define_global(&global, name, value, ctx)?;
    }
    debug_assert_eq!(FACADE_GLOBALS.len(), 8);
    Ok(())
}
