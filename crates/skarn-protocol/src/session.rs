use crate::agent::{
    AgentStateDto, AgentTurnDoneDto, ApprovalNeededDto, SubagentActivityDto, SubagentCompletedDto,
    SubagentRunState, ToolCallStartedDto, ToolResultDto,
};
use crate::chat::{
    AgentModeDto, AgentRequestDto, ChatCompletedDto, ChatDeltaDto, ChatFailedDto,
    ContextMentionDto, DecisionPromptDto, ProtocolErrorDto,
};
use crate::ids::{ApprovalId, CoreInstanceId, MessageId, PlaneId, RequestId, SessionId, TurnId};
use crate::plane::{PlaneLaunchStateDto, WorkspaceIsolation};
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelHandoffModeDto {
    #[default]
    Carried,
    Compacted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModelHandoffEventDto {
    pub from_model_id: String,
    pub to_model_id: String,
    pub mode: ModelHandoffModeDto,
    pub estimated_tokens: u64,
    pub timestamp: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

pub const DEFAULT_COMPACTION_THRESHOLD_RATIO: f32 = 0.85;

fn default_compaction_threshold_ratio() -> f32 {
    DEFAULT_COMPACTION_THRESHOLD_RATIO
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextWindowUsageDto {
    #[serde(default)]
    pub used_tokens: u64,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default = "default_compaction_threshold_ratio")]
    pub compaction_threshold_ratio: f32,
    #[serde(default)]
    pub system_and_tools_tokens: u64,
    #[serde(default)]
    pub system_and_rules_tokens: u64,
    #[serde(default)]
    pub tools_tokens: u64,
    #[serde(default)]
    pub messages_tokens: u64,
    #[serde(default)]
    pub attachments_tokens: u64,
    #[serde(default)]
    pub is_estimated: bool,
}

impl Default for ContextWindowUsageDto {
    fn default() -> Self {
        Self {
            used_tokens: 0,
            context_window: 0,
            compaction_threshold_ratio: DEFAULT_COMPACTION_THRESHOLD_RATIO,
            system_and_tools_tokens: 0,
            system_and_rules_tokens: 0,
            tools_tokens: 0,
            messages_tokens: 0,
            attachments_tokens: 0,
            is_estimated: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionModelHandedOffDto {
    pub session_id: SessionId,
    pub handoff: ModelHandoffEventDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextWindowUsageDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionDto {
    pub session_id: SessionId,
    pub title: String,
    pub message_ids: Vec<MessageId>,
    pub active: bool,
    /// Phase 9b: the session's plan phase, hydrated into the dock's plan
    /// spine. Defaulted so a pre-9b snapshot still loads (as executing).
    #[serde(default)]
    pub plan_phase: PlanPhaseDto,
    /// Phase 9b: the approved/proposed plan, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanApprovalDto>,
    /// Phase 9b: the session's stored todos.
    #[serde(default)]
    pub todos: Vec<TodoDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ProtocolErrorDto>,
    /// Pass H1: Owning project folder path (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Pass H1: Durable mid-session model handoff boundaries recorded for this session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff_events: Vec<ModelHandoffEventDto>,
    /// Projected active context window usage telemetry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextWindowUsageDto>,
}

// ---------------------------------------------------------------------------
// Phase 9b — plan mode and live todos (ROADMAP Phase 9b). Additive to
// protocol_version 1; every field has a serde default so pre-9b payloads
// still load.
// ---------------------------------------------------------------------------

/// The session's plan phase. `executing` is the pre-9b behavior.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanPhaseDto {
    Planning,
    #[default]
    Executing,
}

/// The plan card's payload: optional one-line context and the ordered steps.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlanApprovalDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub steps: Vec<String>,
}

/// One stored todo item.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TodoDto {
    pub id: String,
    #[serde(alias = "text")]
    pub title: String,
    #[serde(default)]
    pub status: TodoStatusDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatusDto {
    #[default]
    Pending,
    InProgress,
    Completed,
    Blocked,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskMutationOp {
    Add {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_form: Option<String>,
    },
    ClearCompleted,
    ClearAll,
}

/// `PlanStateChanged` — the session's phase or proposed/approved plan moved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlanStateDto {
    pub session_id: SessionId,
    #[serde(default)]
    pub phase: PlanPhaseDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanApprovalDto>,
}

/// `TodosChanged` — the session's stored list was replaced.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TodosDto {
    pub session_id: SessionId,
    #[serde(default)]
    pub todos: Vec<TodoDto>,
}
/// Safe user-message image attachment metadata and local preview URL carried on [`MessageDto`].
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct MessageImageAttachmentDto {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub size_bytes: usize,
    pub preview_data_url: String,
}

impl fmt::Debug for MessageImageAttachmentDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageImageAttachmentDto")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("mime_type", &self.mime_type)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("size_bytes", &self.size_bytes)
            .field(
                "preview_data_url",
                &format!("[image: {}, {}B]", self.mime_type, self.size_bytes),
            )
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MessageDto {
    pub message_id: MessageId,
    pub session_id: SessionId,
    pub role: MessageRole,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<MessageImageAttachmentDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_mentions: Vec<ContextMentionDto>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    Tool,
    System,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApprovalDto {
    pub approval_id: ApprovalId,
    pub request_id: RequestId,
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub summary: String,
    pub can_approve_all_this_turn: bool,
    /// Phase 9b: the plan payload for a parked `exit_plan_mode` card, so a
    /// reload can rebuild the same plan card. Absent on every other card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanApprovalDto>,
    /// Phase 9a/§19.4: the parked question's prompt, so a reload rebuilds the
    /// same question card. Absent on every non-question card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_prompt: Option<DecisionPromptDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatStateDto {
    pub sessions: Vec<SessionDto>,
    pub messages: Vec<MessageDto>,
    pub active_session_id: Option<SessionId>,
    pub active_request_id: Option<RequestId>,
    pub active_turn_id: Option<TurnId>,
    pub pending_approval: Option<ApprovalDto>,
    /// Every session's park; the singular field remains the selected session projection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_approvals: Vec<ApprovalDto>,
    /// Phase 9 session slice: the active session's authoritative todo list.
    /// Additive and serde-defaulted, so a pre-Phase-9 bootstrap loads with no
    /// todos rather than failing. Per-session copies ride [`SessionDto`].
    #[serde(default)]
    pub todos: Vec<TodoDto>,
}

/// Complete process-live Agents state, independent of the replay retention ring.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentsSnapshotDto {
    pub protocol_version: u32,
    pub core_instance_id: CoreInstanceId,
    pub workspace_id: String,
    pub snapshot_sequence: u64,
    pub selected_session_id: Option<SessionId>,
    pub sessions: Vec<AgentSessionLiveDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionLiveDto {
    pub session_id: SessionId,
    pub title: String,
    pub created_at: Option<u64>,
    pub updated_at: Option<u64>,
    pub model_id: Option<String>,
    pub mode: AgentModeDto,
    pub durable: bool,
    pub active_request_id: Option<RequestId>,
    pub active_turn_id: Option<TurnId>,
    pub state: Option<AgentStateDto>,
    pub messages: Vec<MessageDto>,
    pub timeline: Vec<AgentTimelineEntryDto>,
    pub approvals: Vec<ApprovalNeededDto>,
    pub plan_phase: PlanPhaseDto,
    pub plan: Option<PlanApprovalDto>,
    pub todos: Vec<TodoDto>,
    pub queue: Vec<AgentQueueItemDto>,
    pub subagents: Vec<SubagentSnapshotDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ProtocolErrorDto>,
    /// Pass H1: Owning project folder path (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Pass H1: Durable mid-session model handoff boundaries recorded for this session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff_events: Vec<ModelHandoffEventDto>,
    /// Projected active context window usage telemetry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextWindowUsageDto>,
    /// `true` once the user explicitly renamed this session (auto-titling must never overwrite it).
    #[serde(default)]
    pub title_is_custom: bool,
    /// Execution plane assigned to this session (defaults to `native_skarn`).
    #[serde(default)]
    pub plane_id: PlaneId,
    /// Workspace isolation mode (`direct` by default, `worktree` when isolated).
    #[serde(default)]
    pub workspace_isolation: WorkspaceIsolation,
    /// Linked Git worktree path when `workspace_isolation == Worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// Branch checked out in the session's managed worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    /// Main repository root from which the session's worktree was branched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_repo_root: Option<String>,
    /// Active cold-start launch phase (`None` once the first response event, error, cancel, or turn completion arrives).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_state: Option<PlaneLaunchStateDto>,
}

impl AgentSessionLiveDto {
    /// Canonical effective workspace root for this session: returns the linked
    /// worktree path when isolated, or `project_path` when running directly.
    pub fn effective_workspace_root(&self) -> Option<&str> {
        if self.workspace_isolation == WorkspaceIsolation::Worktree {
            if let Some(wt) = self
                .worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                return Some(wt);
            }
        }
        self.project_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentTimelineEntryDto {
    pub sequence: u64,
    pub event: AgentTimelineEventDto,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum AgentTimelineEventDto {
    /// Full accumulated text, not an incremental delta. Sequence is the last delta ordinal.
    Message(ChatDeltaDto),
    ToolCallStarted(ToolCallStartedDto),
    ToolResult(ToolResultDto),
    ChatCompleted(ChatCompletedDto),
    ChatFailed(ChatFailedDto),
    AgentTurnDone(AgentTurnDoneDto),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubagentSnapshotDto {
    pub started: SubagentActivityDto,
    pub state: SubagentRunState,
    pub tool_name: Option<String>,
    pub timeline: Vec<SubagentActivityDto>,
    pub completed: Option<SubagentCompletedDto>,
    pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentQueueItemDto {
    pub request_id: RequestId,
    pub request: AgentRequestDto,
    pub created_at: u64,
    pub status: AgentQueueStatusDto,
    pub error: Option<ProtocolErrorDto>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentQueueStatusDto {
    Queued,
    Starting,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentQueueChangedDto {
    pub session_id: SessionId,
    pub queue: Vec<AgentQueueItemDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionRenamedDto {
    pub session_id: SessionId,
    pub title: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewSessionResultDto {
    pub session_id: SessionId,
}

// ---------------------------------------------------------------------------
// Phase 9d — durable agent sessions (ARCHITECTURE §19.1).
//
// The resume picker's data comes from `.skarn/agent-sessions/{id}/`. It is a
// read-only projection: a switch/resume restores the transcript, todos, plan,
// model, mode and parked cards; the session auto-approve flag has no wire
// field because it must never survive a process or a switch.
// ---------------------------------------------------------------------------

/// One durable session in the resume picker (newest first).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionSummaryDto {
    pub session_id: SessionId,
    pub title: String,
    /// Wall-clock milliseconds since the Unix epoch (the store's unit).
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `execute` / `explore` / `plan`; `auto` is never persisted.
    #[serde(default)]
    pub mode: String,
    /// The restored park, if any. It is shown once and never auto-executes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<AgentParkSummaryDto>,
    /// True once a compaction cursor was recorded (full transcript preserved).
    #[serde(default)]
    pub compacted: bool,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Pass H1: Owning project folder path (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// `true` once the user explicitly renamed this session.
    #[serde(default)]
    pub title_is_custom: bool,
    /// Execution plane assigned to this session (defaults to `native_skarn`).
    #[serde(default)]
    pub plane_id: PlaneId,
    /// Workspace isolation mode (`direct` by default, `worktree` when isolated).
    #[serde(default)]
    pub workspace_isolation: WorkspaceIsolation,
    /// Linked Git worktree path when `workspace_isolation == Worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// Branch checked out in the session's managed worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    /// Main repository root from which the session's worktree was branched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_repo_root: Option<String>,
}

impl AgentSessionSummaryDto {
    /// Canonical effective workspace root for this session summary.
    pub fn effective_workspace_root(&self) -> Option<&str> {
        if self.workspace_isolation == WorkspaceIsolation::Worktree {
            if let Some(wt) = self
                .worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                return Some(wt);
            }
        }
        self.project_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentParkSummaryDto {
    /// `approval` or `question`.
    pub kind: String,
    pub summary: String,
}

/// The typed compaction failure. `partial_summary` is the text streamed before
/// the summarize round failed — surfaced, never silently dropped.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentCompactionFailedDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_summary: Option<String>,
}
