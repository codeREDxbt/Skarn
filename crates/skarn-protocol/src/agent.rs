use crate::chat::{DecisionPromptDto, ProtocolErrorDto};
use crate::decision::{ActionClassDto, QuestionTimeoutDto, RiskLevelDto};
use crate::ids::{ApprovalId, RequestId, SessionId, TurnId};
use crate::is_false;
use crate::session::{ApprovalDto, ContextWindowUsageDto, PlanApprovalDto};
use crate::workflow::WorkflowApprovalDto;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Phase Z3 — the agent dock's event payloads (docs/ui/PHASE_Z_MIGRATION.md).
//
// Every DTO carries the routing triple (request_id, session_id, turn_id) the
// same way `ChatDeltaDto` does, so the frontend's stale-request dropping is
// one rule across chat and agent events. `call_id` is the model's tool-call
// id (the `ToolCall.id` string), not a protocol stable-id type: the model
// generates it, Rust only relays it.
// ---------------------------------------------------------------------------

/// The loop started one tool call — the tool card header.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolCallStartedDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub call_id: String,
    pub tool_name: String,
    /// The call's `arguments` JSON, verbatim as the model produced it.
    pub args_json: String,
}

/// One tool finished (executed, denied, or errored) — the tool card body.
/// `result_summary` carries the tool's full output (reads ≤4MB, bash/fetch
/// capped at 256KB by the router); "summary" is the Z3 brief's wire name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolResultDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub call_id: String,
    pub result_summary: String,
    pub is_err: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub policy_blocked: bool,
}
/// The loop parked on an approval card (§17.4) — the approval card.
/// `approval_id` is single-use: Rust validates and consumes it before the
/// decision reaches the turn. `PartialEq` only (no `Eq`): the Phase 8
/// `workflow` payload carries an f64 cost cap.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApprovalNeededDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub approval_id: ApprovalId,
    pub tool_name: String,
    /// The card's target: a workspace-relative path for write/edit/delete,
    /// the full command line for bash.
    pub path_or_command: String,
    /// The unified diff for write/edit cards (`None` for delete/bash — a
    /// bash card has no diff and a delete needs none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_or_input: Option<String>,
    /// Phase 8 (§18.1): the `run_workflow` confirmation payload — the script
    /// body, the confirmed command set and the run's cost cap. Additive and
    /// defaulted, so a pre-8 `approval_needed` JSON still loads (with the
    /// field absent) and every non-workflow card omits the key entirely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowApprovalDto>,
    /// Phase 9b: the `exit_plan_mode` plan card — steps plus optional
    /// summary. Additive/defaulted like `workflow`; absent elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanApprovalDto>,
    /// Phase 9a/§19.4: the structured question prompt. Additive and
    /// defaulted like `workflow`; absent on every non-question card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<DecisionPromptDto>,
    /// §19.3: the background child that raised this card, when it is a
    /// subagent's write/bash/question rather than the parent turn's own call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_id: Option<String>,
    /// Stage 3: effective risk tier of the action (`low`, `medium`, `high`, `critical`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<RiskLevelDto>,
    /// Stage 3: capability class of the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_class: Option<ActionClassDto>,
    /// Stage 3: clocked question timeout metadata (present on non-destructive Question cards).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_timeout: Option<QuestionTimeoutDto>,
    /// Concise, human-readable reasons explaining why this action paused for approval.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk_reasons: Vec<String>,
}

/// The agent status line's phase (drives the dock's ThinkingOrb state).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentPhase {
    /// Streaming the model's reply.
    Thinking,
    /// Executing one tool (`tool_name` names it).
    RunningTool,
    /// Parked on an approval card.
    AwaitingApproval,
    /// The turn ended.
    Done,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentStateDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub state: AgentPhase,
    /// The running tool's name — present only in `running_tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
}
/// The turn's summary footer: token/cost totals, tool counts, and how it
/// ended (`completed: false` follows a partial answer — cap, failure, or
/// the Stop button; `end_message` is the toast-ready reason).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentTurnDoneDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub num_tools: u32,
    pub approved: u32,
    pub denied: u32,
    pub completed: bool,
    pub end_message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ProtocolErrorDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextWindowUsageDto>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentEventDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub approval: Option<ApprovalDto>,
    pub message: String,
}

// ---------------------------------------------------------------------------
// Phase 9e - background subagent completion (ARCHITECTURE 19.3).
//
// One event per accepted terminal result, keyed by `child_id` for frontend
// dedupe. `parent_session_id` is explicit so a toast/badge can select the
// right session after the spawning turn has ended. A cancelled child emits
// no completion event at all; a failed child is `ok: false` with `error`.
// ---------------------------------------------------------------------------

/// The child's structural tool policy (19.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentPolicyDto {
    ReadOnly,
    Full,
}

/// One artifact reference a child produced.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentArtifactDto {
    pub kind: String,
    /// Workspace-relative path, or an engine-owned virtual artifact id.
    pub path: String,
}

/// Live state of a child conversation, mirrored from its own turn loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRunState {
    Thinking,
    RunningTool,
    AwaitingApproval,
    Done,
}

/// One live event from a child conversation. `parent_session_id` scopes the
/// view; `child_id` is the stable child-session key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubagentActivityDto {
    Started {
        child_id: String,
        parent_session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        policy: SubagentPolicyDto,
        mission: String,
    },
    Delta {
        child_id: String,
        parent_session_id: SessionId,
        message_id: String,
        sequence: u64,
        text: String,
    },
    ToolCallStarted {
        child_id: String,
        parent_session_id: SessionId,
        call_id: String,
        tool_name: String,
        args_json: String,
    },
    ToolResult {
        child_id: String,
        parent_session_id: SessionId,
        call_id: String,
        result_summary: String,
        is_err: bool,
    },
    StateChanged {
        child_id: String,
        parent_session_id: SessionId,
        state: SubagentRunState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
    },
}

/// Honest terminal outcome for a subagent run. A child that stops due to
/// hitting its tool-iteration cap is NEVER reported as `Completed`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalStatus {
    Completed,
    IterationCapReached,
    Failed,
    Cancelled,
}

impl SubagentTerminalStatus {
    /// Human-readable status badge label matching Studio v3 UI copy.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Completed => "Done",
            Self::IterationCapReached => "Cap Reached",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    pub const fn is_success(self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// Typed lifecycle payload emitted when a subagent starts running.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentStartedDto {
    pub id: String,
    pub parent_session_id: SessionId,
    pub mission: String,
    pub policy: SubagentPolicyDto,
    pub max_steps: u32,
    pub started_at_ms: u64,
}

/// Typed progress telemetry emitted as a subagent advances through tool steps.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentProgressDto {
    pub id: String,
    pub parent_session_id: SessionId,
    pub step: u32,
    pub max_steps: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_line: Option<String>,
    pub elapsed_ms: u64,
}

/// Typed terminal telemetry emitted when a subagent finishes, caps out, fails, or is cancelled.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentFinishedDto {
    pub id: String,
    pub parent_session_id: SessionId,
    pub status: SubagentTerminalStatus,
    pub steps_used: u32,
    pub max_steps: u32,
    pub elapsed_ms: u64,
    pub summary: String,
}

/// Cancellation is a lifecycle signal, never a successful child result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentCancelledDto {
    pub child_id: String,
    pub parent_session_id: SessionId,
}

/// A background subagent's one terminal result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubagentCompletedDto {
    pub child_id: String,
    #[serde(alias = "parent_session")]
    pub parent_session_id: SessionId,
    pub policy: SubagentPolicyDto,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub final_message: String,
    #[serde(default, alias = "artifact_refs")]
    pub artifacts: Vec<SubagentArtifactDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_status: Option<SubagentTerminalStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_used: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

impl SubagentCompletedDto {
    /// Resolve the honest terminal status, falling back gracefully for legacy payloads.
    pub fn resolved_status(&self) -> SubagentTerminalStatus {
        if let Some(status) = self.terminal_status {
            return status;
        }
        if self.ok {
            return SubagentTerminalStatus::Completed;
        }
        if self
            .error
            .as_deref()
            .is_some_and(|e| e.to_ascii_lowercase().contains("iteration cap"))
        {
            SubagentTerminalStatus::IterationCapReached
        } else {
            SubagentTerminalStatus::Failed
        }
    }
}
