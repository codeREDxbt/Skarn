//! Skarn Workflows — the engine core (ARCHITECTURE.md §18, ROADMAP.md 8a).
//!
//! A workflow is a small JavaScript script, authored by the chat agent (via
//! the `run_workflow` tool) or pasted by the user, that orchestrates
//! **subagents**, deterministic command gates, and journaled world reads. This
//! crate is the trusted half of that feature:
//!
//! * [`sandbox`] builds a boa realm that exposes *exactly* the §18.2 facade and
//!   nothing else — no `fetch`, no `fs`, no `process`, no timers, no `Date`.
//!   The facade is the whole attack surface (§18.1).
//! * [`facade`] is the JS-to-Rust bridge. It talks to the world only through
//!   the blocking [`Host`] trait, validates every `ask` result against the
//!   schema the script declared ([`schema`]), and gates `world.run` on the
//!   command set the user confirmed.
//! * [`schema`] is the JSON-schema-ish validator: a mismatch fails the run
//!   naming the offending field — never a silent coercion.
//! * [`journal`], [`budget`] and [`subagent`] are the 8b seams (stubs here).
//!   Durable engine execution is available through [`run_workflow_persisted`];
//!   [`load_workflow_spec`] loads its exact confirmed spec for resume.
//!
//! # Threading
//!
//! Nothing in this crate is async. [`run_workflow`] is a **blocking** call and
//! must run on a `tokio::task::spawn_blocking` worker (ARCHITECTURE.md §18.4),
//! never on the UI thread. The boa [`Context`] is created and dropped inside
//! that call, so it never has to cross a thread boundary.
//!
//! # Example
//!
//! ```no_run
//! use std::sync::Arc;
//! use skarn_workflow::{prepare, run_workflow, Host};
//!
//! # fn demo(host: Arc<dyn Host>) -> Result<(), Box<dyn std::error::Error>> {
//! let confirmation = prepare("review", r#"phase("plan"); phase("done");"#, 5.0)?;
//! let spec = confirmation.spec();
//! let events: skarn_workflow::EventSink = Arc::new(|_event| { /* forward to the shell */ });
//! let outcome = run_workflow(&spec, host, events)?;
//! assert!(outcome.report.status.is_terminal_ok());
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]

pub mod budget;
pub mod effects;
mod error;
pub mod facade;
mod host;
pub mod journal;
mod persisted;
pub mod sandbox;
pub mod schema;
pub mod subagent;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub use budget::Budget;
pub use effects::{
    effect_states, is_side_effecting_tool, load_tool_effects, redacted_tool_arguments,
    stable_effect_id, tool_effects_path, EffectBegin, EffectOutcome, EffectState, ToolEffectLedger,
    ToolEffectPhase, ToolEffectRecord, ToolEffectStep,
};
pub use error::{HostError, WorkflowError};
pub use host::{CommandOutput, EventSink, GitCommit, GrepMatch, Host};
pub use persisted::{
    acknowledge_partial_effects, incomplete_asks, load_workflow_spec, partial_effects,
    run_workflow_persisted, ArtifactRecord, IncompleteAsk, PartialEffects, PhaseUsageRecord,
    ReportItemRecord, RunOptions, StepFinishRecord, StepStartRecord,
};
pub use sandbox::{
    prepare, Confirmation, Limits, DEFAULT_MAX_COST_USD, MAX_SCRIPT_BYTES, MAX_STEPS,
};
pub use schema::{Schema, SchemaError};

/// Identifier of one workflow run. Also the directory name under
/// `.skarn/workflow-runs/` (ARCHITECTURE.md §18.3).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(String);

impl RunId {
    /// Mint a fresh run id (UUID v4, hyphenated).
    #[must_use]
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    /// The id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for RunId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for RunId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for RunId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

/// The confirmed commands a script may hand to `world.run`.
///
/// Extraction happens statically at confirmation time ([`prepare`]) from the
/// string literals in the script; the runtime re-checks every gate against
/// this set. A command assembled at runtime is therefore never silently
/// granted — it fails loudly (see [`WorkflowError::NonLiteralCommand`] and
/// [`WorkflowError::UnconfirmedCommand`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandSet(Vec<String>);

impl CommandSet {
    /// Build a command set from anything stringy.
    pub fn new<I, S>(commands: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut set = Vec::new();
        for command in commands {
            let command = command.into();
            if !set.iter().any(|existing| existing == &command) {
                set.push(command);
            }
        }
        Self(set)
    }

    /// Whether `command` was confirmed.
    #[must_use]
    pub fn contains(&self, command: &str) -> bool {
        self.0.iter().any(|existing| existing == command)
    }

    /// Iterate the confirmed commands, in first-appearance order.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// The confirmed commands as a slice.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    /// Number of confirmed commands.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether nothing was confirmed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<String>> for CommandSet {
    fn from(value: Vec<String>) -> Self {
        Self::new(value)
    }
}

impl FromIterator<String> for CommandSet {
    fn from_iter<T: IntoIterator<Item = String>>(iter: T) -> Self {
        Self::new(iter)
    }
}

/// A confirmed workflow: the script text, the commands it may run, and the
/// run's cost ceiling. Produced by [`Confirmation::spec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowSpec {
    /// Human-readable run name (the panel's run list).
    pub name: String,
    /// The full script text the user approved.
    pub source: String,
    /// The commands extracted from the script at confirmation time.
    pub command_set: CommandSet,
    /// Workflow-level cost ceiling in USD (`workflow.max_cost_usd`, default $5).
    pub max_cost_usd: f64,
}

impl WorkflowSpec {
    /// A spec with the default cost cap and an empty command set. Callers
    /// normally go through [`prepare`] instead, which extracts the set.
    #[must_use]
    pub fn new(name: impl Into<String>, source: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            source: source.into(),
            command_set: CommandSet::default(),
            max_cost_usd: DEFAULT_MAX_COST_USD,
        }
    }
}

/// Run-level lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Created, not started.
    Pending,
    /// Evaluating the script.
    Running,
    /// Parked on an approval card (8b).
    AwaitingApproval,
    /// The script ran to completion.
    Completed,
    /// The script (or the engine contract) failed; see `WorkflowReport::error`.
    Failed,
    /// The user stopped the run.
    Stopped,
    /// The workflow-level cost cap was hit between steps.
    BudgetExceeded,
}

impl RunStatus {
    /// Whether the run finished successfully.
    #[must_use]
    pub fn is_terminal_ok(self) -> bool {
        matches!(self, Self::Completed)
    }

    /// Whether the run will produce no further steps.
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Stopped | Self::BudgetExceeded
        )
    }
}

/// One step's lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    /// Recorded but not started.
    Pending,
    /// In flight.
    Running,
    /// Returned normally.
    Ok,
    /// Failed; the run fails with it.
    Failed,
    /// Not run (journal replay / branch not taken).
    Skipped,
}

/// What kind of facade call a step is. One entry per JS-visible call, which is
/// also the unit counted against the 256-step cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// `phase(name)`
    Phase,
    /// `agent(...).ask(...)`
    Ask,
    /// `world.run(...)`
    WorldRun,
    /// `files.glob` / `files.grep` / `files.read`
    Files,
    /// `git.changedFiles` / `git.diff` / `git.status` / `git.log`
    Git,
    /// `report(item, artifactId?)`
    Report,
    /// `artifact.markdown` / `artifact.file`
    Artifact,
    /// `log(message)`
    Log,
}

/// One journaled step — the panel's step row and the journal's unit (8b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStep {
    /// 1-based, monotonic within the run.
    pub index: u64,
    /// Which facade call this is.
    pub kind: StepKind,
    /// The named agent for `ask` steps.
    pub agent: Option<String>,
    /// Lifecycle.
    pub status: StepStatus,
    /// Human-readable label (`cargo test`, `src/**/*.rs`, …).
    pub detail: String,
    /// Failure text, when `status == Failed`.
    pub error: Option<String>,
}

/// A progressive report item (`report(item, artifactId?)`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportItem {
    /// 1-based index across the run.
    pub index: u64,
    /// The JSON item the script reported.
    pub item: serde_json::Value,
    /// Optional artifact this item belongs to.
    pub artifact_id: Option<String>,
}

/// What an artifact holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "body")]
pub enum ArtifactContent {
    /// Inline markdown (`artifact.markdown`).
    Markdown(String),
    /// A workspace file the panel renders (`artifact.file`).
    File(String),
}

/// An artifact produced by the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    /// Script-chosen id, unique within the run.
    pub id: String,
    /// Optional display title.
    pub title: Option<String>,
    /// Markdown or a file path.
    pub content: ArtifactContent,
}

/// The terminal summary of a run — the panel's run view and the journal's tail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowReport {
    /// Run id (also the journal directory).
    pub run_id: RunId,
    /// Run name.
    pub name: String,
    /// Terminal status.
    pub status: RunStatus,
    /// Wall time spent inside the engine, in milliseconds.
    pub elapsed_ms: u64,
    /// Phases in first-marker order (the panel's graph).
    pub phases: Vec<String>,
    /// Every facade step, in order.
    pub steps: Vec<WorkflowStep>,
    /// Every artifact, in creation order.
    pub artifacts: Vec<Artifact>,
    /// Cumulative spend reported by [`Host::cost_usd`].
    pub cost_usd: f64,
    /// Cumulative receipt tokens, including prior attempts on resume.
    #[serde(default)]
    pub tokens: u64,
    /// Failure text when `status` is not `Completed`.
    pub error: Option<String>,
}

/// What a completed run hands back: the report plus the script's completion
/// value (JSON; `null` when the script returns nothing).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowOutcome {
    /// Terminal summary.
    pub report: WorkflowReport,
    /// The script's last-expression value, as JSON.
    pub value: serde_json::Value,
}

/// Progress events, forwarded to the shell (ARCHITECTURE.md §18.4). One
/// `Finished` event per run, always last — including failed runs, so the panel
/// always gets a terminal event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "event")]
pub enum WorkflowEvent {
    /// The run started.
    Run {
        /// Run id.
        run_id: RunId,
        /// Run name.
        name: String,
    },
    /// A `phase(name)` marker.
    Phase {
        /// Phase name.
        name: String,
    },
    /// A step changed state (`Running`, then `Ok`/`Failed`).
    Step {
        /// The step snapshot.
        step: WorkflowStep,
    },
    /// A `report(item)` item.
    Report {
        /// The reported item.
        item: ReportItem,
    },
    /// An artifact was produced.
    Artifact {
        /// The artifact.
        artifact: Artifact,
    },
    /// A `log(message)` line.
    Log {
        /// The message.
        message: String,
    },
    /// The run ended. Always the last event.
    Finished {
        /// Terminal summary.
        report: WorkflowReport,
    },
}

/// Run a confirmed workflow. **Blocking** — call it from
/// `tokio::task::spawn_blocking`, never the UI thread.
///
/// Emits [`WorkflowEvent::Run`] first and exactly one
/// [`WorkflowEvent::Finished`] last once the script has stopped, on success
/// *and* on failure. Pre-flight rejections (size cap, unconfirmed command, bad
/// spec) return before `Run`, so a rejected run emits nothing. Errors abort the
/// run at the failing step.
///
/// # Errors
/// Any [`WorkflowError`] variant: caps, schema mismatches, unconfirmed
/// commands, host failures, budget, script errors.
pub fn run_workflow(
    spec: &WorkflowSpec,
    host: Arc<dyn Host>,
    sink: EventSink,
) -> Result<WorkflowOutcome, WorkflowError> {
    sandbox::run(spec, host, sink)
}
