use crate::ids::{ApprovalId, RequestId, WorkspaceId};
use crate::{default_cost_usd, default_tokens};
use serde::{Deserialize, Serialize};

/// One durable run discovered under `.skarn/workflow-runs/` at bootstrap
/// (with read-only fallback to legacy `.selora/workflow-runs/`). // skarn-v1-migration-compat
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPersistedRunDto {
    pub run_id: String,
    pub name: String,
    pub status: WorkflowStatus,
    /// False when the journal proved the run ambiguous (an interrupted command)
    /// and replay would be unsafe, when the tool-effect ledger proves a partial
    /// effect, or when the run already completed.
    pub resumable: bool,
    /// True when durable ledger evidence says a side effect may already have
    /// applied. Resume stays unavailable; a separate explicit
    /// `acknowledge_partial_effects` action is required.
    #[serde(default)]
    pub partial_effects: bool,
    /// Why resume is unavailable, or the terminal journal's error text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Phase names from the run's `phase_started` records, in first-marker
    /// order. Empty when the journal does not carry them.
    #[serde(default)]
    pub phases: Vec<String>,
    /// Steps reconstructed from `engine_step_started`/`engine_step_finished`
    /// records, with the phase recorded for each step.
    #[serde(default)]
    pub steps: Vec<WorkflowStepDto>,
    /// Report items reconstructed from `engine_report_item` records, keyed by
    /// their run-wide ordinal. A journal that predates those records falls
    /// back to the successful report steps' inputs.
    #[serde(default)]
    pub reports: Vec<WorkflowReportDto>,
    /// Artifacts reconstructed from `engine_artifact` records (or the terminal
    /// report on an older journal), with their full content.
    #[serde(default)]
    pub artifacts: Vec<WorkflowArtifactDto>,
    /// Per-phase usage from `engine_phase_usage` deltas (or, on a journal that
    /// predates them, the step records grouped by phase). A run with no
    /// phase-attributed spend leaves this empty; a phase with no billed step
    /// is present with 0 tokens and $0.
    #[serde(default)]
    pub phase_usage: Vec<WorkflowPhaseUsageDto>,
    /// Receipt tokens: the terminal report's total, or the step records' sum.
    #[serde(default = "default_tokens")]
    pub tokens: u64,
    /// Spend: the terminal report's total, or the step records' sum.
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
}

// ---------------------------------------------------------------------------
// Phase 8 — workflow wire contract (ROADMAP Phase 8, ARCHITECTURE §18).
//
// Additive to protocol_version 1: the four commands and seven progress events
// are new arms on the existing tagged enums, so a pre-8 payload keeps loading.
// The engine owns orchestration; these shapes are the whole surface the shell
// reducer and the Workflows panel consume. Every run/phase/step/report/
// artifact id is an engine-minted opaque string (script-generated names are
// common), not a stable-id type.
// ---------------------------------------------------------------------------

/// The run's lifecycle — also the per-phase and per-step state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    #[default]
    Pending,
    Running,
    AwaitingApproval,
    Completed,
    Failed,
    Stopped,
}

/// One phase node in the run graph (the facade's `phase()` marker).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPhaseDto {
    pub name: String,
    #[serde(default)]
    pub status: WorkflowStatus,
}

/// One unit of work inside a phase.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStepDto {
    pub id: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub status: WorkflowStatus,
    /// The named agent (`agent()` facade) that ran the step, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// A short human-readable progress/diagnostic line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One entry in the run's report list; `artifact_id` links it to an artifact
/// when the report carries more than its item line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowReportDto {
    pub id: String,
    #[serde(default)]
    pub item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    /// The phase marker in effect when the item was reported, when known.
    /// Additive: old payloads omit it and loaders may leave it absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// One artifact produced by a run (`kind` is the producer's spelling, e.g.
/// `markdown` or `file`; the panel decides how to render it).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowArtifactDto {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub body: String,
    /// The phase marker in effect when the artifact was produced, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// Per-phase usage for the run's phase summary: receipt tokens and USD that
/// the engine attributed to one `phase()` marker.
///
/// Tokens and cost default to 0 so an older payload (or a phase with no billed
/// step) loads as an explicit zero, never a missing row the panel must guess.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPhaseUsageDto {
    pub phase: String,
    #[serde(default = "default_tokens")]
    pub tokens: u64,
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
}

/// The ARCHITECTURE §18.1 workflow-level cost cap default ($5).
pub(crate) fn default_workflow_max_cost_usd() -> f64 {
    5.0
}

/// A full run snapshot — the panel's starting state and resume answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowRunDto {
    pub run_id: String,
    pub name: String,
    #[serde(default)]
    pub status: WorkflowStatus,
    #[serde(default)]
    pub phases: Vec<WorkflowPhaseDto>,
    #[serde(default)]
    pub steps: Vec<WorkflowStepDto>,
    #[serde(default)]
    pub reports: Vec<WorkflowReportDto>,
    #[serde(default)]
    pub artifacts: Vec<WorkflowArtifactDto>,
    /// Per-phase usage, aligned with `phases`. Empty when the producer has no
    /// phase-attributed usage; each entry's numbers are receipt facts only.
    #[serde(default)]
    pub phase_usage: Vec<WorkflowPhaseUsageDto>,
    #[serde(default = "default_tokens")]
    pub tokens: u64,
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The confirmation card's payload: the script body, the extracted command set
/// and the run's cost cap. `WorkflowRun` starts nothing until this is approved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowSpecDto {
    pub name: String,
    pub script: String,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
}

/// The `run_workflow` confirmation payload as it rides the agent's
/// `approval_needed` event (`ApprovalNeededDto::workflow`). Same four facts as
/// the `WorkflowSpecDto` the panel's Approve sends, but carried on the tool
/// card so the chat renders the grant where the model requested it. Every
/// field is defaulted: a partial payload still renders (an absent cap falls to
/// the §18.1 default rather than inventing zero).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowApprovalDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub script: String,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
}

/// `WorkflowStarted` — the run was accepted; the panel can open its graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStartedDto {
    pub run_id: String,
    pub request_id: RequestId,
    /// Captured run origin, not the workspace selected when the event arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    pub name: String,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
}

/// `WorkflowPhase` — a graph node appeared or changed state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPhaseEventDto {
    pub run_id: String,
    pub phase: WorkflowPhaseDto,
}

/// `WorkflowStep` — a live step's status/label/detail changed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStepEventDto {
    pub run_id: String,
    pub step: WorkflowStepDto,
}

/// `WorkflowReport` — one confirmed finding landed in the run log.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowReportEventDto {
    pub run_id: String,
    pub report: WorkflowReportDto,
}

/// `WorkflowArtifact` — a markdown/file artifact became available.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowArtifactEventDto {
    pub run_id: String,
    pub artifact: WorkflowArtifactDto,
}

/// `WorkflowApprovalNeeded` — a subagent's write/bash parked on the same card
/// shape as chat (§17.4 semantics unchanged). `WorkflowDecision` answers it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowApprovalNeededDto {
    pub run_id: String,
    pub request_id: RequestId,
    pub approval_id: ApprovalId,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub path_or_command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_or_input: Option<String>,
    #[serde(default)]
    pub can_approve_all_this_turn: bool,
}

/// `WorkflowFinished` — the terminal summary (completed, failed or stopped).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowFinishedDto {
    pub run_id: String,
    pub request_id: RequestId,
    #[serde(default)]
    pub status: WorkflowStatus,
    #[serde(default = "default_tokens")]
    pub tokens: u64,
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
    /// Additive per-phase receipt usage available when the terminal event is
    /// emitted. Older producers omit this field and the panel keeps its prior
    /// snapshot unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phase_usage: Vec<WorkflowPhaseUsageDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
