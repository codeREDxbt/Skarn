use crate::agent::{
    AgentEventDto, AgentStateDto, AgentTurnDoneDto, ApprovalNeededDto, SubagentActivityDto,
    SubagentCancelledDto, SubagentCompletedDto, ToolCallStartedDto, ToolResultDto,
};
use crate::chat::{
    ChatCompletedDto, ChatDeltaDto, ChatFailedDto, DecisionDto, MentionSearchResultDto, ModelDto,
    ModelsDto, ProtocolErrorDto, SkarnStatusDto, SkillSourceDto, ToastDto,
};
use crate::decision::{
    DecisionCommandReplyDto, DecisionEvalReportDto, DecisionProviderStatusDto,
    DecisionTelemetryEntryDto, DecisionTraceDto, LayaStatusDto, QuestionCountdownUpdatedDto,
    RuleSourceDto, RulesLoadedDto, ScopedGrantDto, ScopedGrantsChangedDto,
    TurnCheckpointSummaryDto,
};
use crate::editor::{
    BufferChangedDto, BufferConflictClearedDto, BufferConflictDto, BufferSnapshotDto,
    CompletionResultDto, DefinitionResultDto, DiagnosticDto, FeatureFlagsDto, FileTreeDto,
    HoverResultDto, LspServerStateDto, RecentProjectDto, SearchResultsDto, TerminalCreatedDto,
    TerminalExitedDto, TerminalOutputDto, WorkspaceDto,
};
use crate::git::{GitCommandReplyDto, GitDiffDto, GitStatusDto};
use crate::ids::{
    ApprovalId, BufferId, CoreInstanceId, PlaneId, RequestId, SessionId, TurnId, WorkspaceId,
};
use crate::layout::{
    default_last_active_surface, ConnectionStatus, LayoutConstraintsDto, LayoutDto,
    SettingsViewDto, StartupMode,
};
use crate::plane::{
    PlaneInstallState, PlaneLaunchStateDto, PlaneUpdateInfoDto, PlaneUsageSnapshotDto,
};
use crate::session::{
    AgentCompactionFailedDto, AgentQueueChangedDto, AgentSessionRenamedDto, AgentSessionSummaryDto,
    ApprovalDto, ChatStateDto, NewSessionResultDto, PlanStateDto, SessionModelHandedOffDto,
    TodosDto,
};
use crate::workflow::{
    WorkflowApprovalNeededDto, WorkflowArtifactEventDto, WorkflowFinishedDto,
    WorkflowPersistedRunDto, WorkflowPhaseEventDto, WorkflowReportEventDto, WorkflowStartedDto,
    WorkflowStepEventDto,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BootstrapState {
    pub protocol_version: u32,
    pub core_instance_id: CoreInstanceId,
    pub snapshot_sequence: u64,
    pub workspace: WorkspaceDto,
    pub buffers: Vec<BufferSnapshotDto>,
    pub active_buffer_id: Option<BufferId>,
    pub file_tree: FileTreeDto,
    pub models: Vec<ModelDto>,
    /// Card M1: full uncurated discovered catalog (plus custom models) for provider harness curation.
    #[serde(default)]
    pub discovered_models: Vec<ModelDto>,
    /// Card M1: canonical provider id inferred for the active gateway endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_provider_id: Option<String>,
    pub active_model_id: Option<String>,
    pub connection: ConnectionStatus,
    pub chat: ChatStateDto,
    pub settings: SettingsViewDto,
    pub layout: LayoutDto,
    /// §5.1: the §1.1 bounds as delivered to the frontend — no bound is ever
    /// a JS literal. No serde default: the bootstrap is always generated
    /// whole.
    pub layout_constraints: LayoutConstraintsDto,
    pub git: GitStatusDto,
    pub diagnostics: Vec<DiagnosticDto>,
    /// P1: live language-server state from the bridge store. Additive and
    /// defaulted so pre-P1 payloads still deserialize.
    #[serde(default)]
    pub lsp_servers: Vec<LspServerStateDto>,
    pub feature_flags: FeatureFlagsDto,
    /// Phase 8: unmounted durable runs found in the open workspace. Live runs
    /// arrive as `workflow_*` events instead.
    #[serde(default)]
    pub workflows: Vec<WorkflowPersistedRunDto>,
    /// Phase 9d: durable agent sessions found in the open workspace (the
    /// resume picker). Read-only projection — switching loads the session.
    #[serde(default)]
    pub agent_sessions: Vec<AgentSessionSummaryDto>,
    /// Stage 3: active scoped grants (session + persisted project grants).
    #[serde(default)]
    pub scoped_grants: Vec<ScopedGrantDto>,
    /// Stage 3: rules sources discovered (global + workspace, with active flags).
    #[serde(default)]
    pub rules_in_effect: Vec<RuleSourceDto>,
    /// Stage 3: turn checkpoints available for Undo/Reapply in the active workspace.
    #[serde(default)]
    pub turn_checkpoints: Vec<TurnCheckpointSummaryDto>,
    /// Pass H1: Currently selected workspace folder path (`None` = No Project / Scratch mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_project_path: Option<String>,
    /// Pass H1: Recently opened workspace folders persisted in settings.
    #[serde(default)]
    pub recent_projects: Vec<RecentProjectDto>,
    /// Discovered workspace and global skills for composer `@` / `/` discovery.
    #[serde(default)]
    pub available_skills: Vec<SkillSourceDto>,
    /// Phase 1A: Preferred boot surface (`agents_standalone` | `editor_split` | `restore_last`).
    #[serde(default)]
    pub startup_mode: StartupMode,
    /// Phase 1A: Most recently focused surface (`"editor"` | `"agents"`).
    #[serde(default = "default_last_active_surface")]
    pub last_active_surface: String,
    /// Phase 1A: Whether closing the last open window keeps the core alive in the system tray.
    #[serde(default)]
    pub keep_running_in_tray: bool,
    /// Structured per-plane subscription usage snapshots (additive; secret-free).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plane_usage: BTreeMap<PlaneId, PlaneUsageSnapshotDto>,
    /// Cached per-plane external CLI version and update status (additive; secret-free).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plane_updates: BTreeMap<PlaneId, PlaneUpdateInfoDto>,
    /// Active or recent per-plane one-click CLI install progress (additive; secret-free).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plane_installs: BTreeMap<PlaneId, PlaneInstallState>,
}

/// The reply shape of `dispatch_command` (P1 state slice).
///
/// Additive strategy: the union is untagged, so every reply is still one JSON
/// object. `GetBootstrapState` (and the two folder-open commands) keep the
/// exact pre-existing `BootstrapState` shape, so a protocol client that reads
/// those replies is unaffected. Commands that previously answered
/// `unsupported_phase_slice`, plus event-backed mutations, may answer the
/// small [`CommandAckDto`] instead: a client that only used the event stream
/// (the shipped frontend) sees no difference, and a client that reads the
/// reply can distinguish the two by `acknowledged`. `protocol_version` stays
/// 1 because the variants are additive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)]
pub enum CommandResultDto {
    Snapshot(Box<BootstrapState>),
    Ack(CommandAckDto),
    NewSession(NewSessionResultDto),
    /// A read-only daily git command's typed data (`git_branches`,
    /// `git_log`, `git_show_commit`, `git_stash_list`). Serialized as one
    /// object whose key names the list (`branches` / `commits` / `stashes`) or
    /// the commit fields directly — both shapes `GitPanelView` validates.
    Git(GitCommandReplyDto),
    /// Stage 4: typed reply for decision provider, Laya lifecycle, telemetry,
    /// and offline A/B eval commands.
    Decision(DecisionCommandReplyDto),
    /// Typed reply for composer `@` mention discovery (`SearchMentions`).
    Mentions(MentionSearchResultDto),
}

/// A mutation acknowledgement: the core identity, the log position after the
/// mutation, and the session the engine now considers active (if any). It is
/// intentionally much smaller than a `BootstrapState` (no tree walk, no
/// libgit2 status, no transcript).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommandAckDto {
    pub protocol_version: u32,
    pub core_instance_id: CoreInstanceId,
    pub snapshot_sequence: u64,
    /// Always true: the command was accepted and the mutation applied (or was
    /// an idempotent no-op). Failures come back as `ProtocolErrorDto`.
    pub acknowledged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum FrontendEvent {
    BootstrapState(Box<BootstrapState>),
    AgentQueueChanged(AgentQueueChangedDto),
    AgentSessionRenamed(AgentSessionRenamedDto),
    ChatDelta(ChatDeltaDto),
    ChatCompleted(ChatCompletedDto),
    ChatFailed(ChatFailedDto),
    AgentEvent(AgentEventDto),
    // Phase Z3 — the agent dock's stream. `AgentEvent` above is the Z1-era
    // generic carrier; it never had a producer and is superseded by the
    // typed payloads below (kept additively — protocol_version stays 1).
    ToolCallStarted(ToolCallStartedDto),
    ToolResult(ToolResultDto),
    ApprovalNeeded(ApprovalNeededDto),
    AgentStateChanged(AgentStateDto),
    AgentTurnDone(AgentTurnDoneDto),
    /// Phase 9d: the summarize round failed. The turn ends with a typed
    /// `CompactionFailed` end too; this event carries the partial summary.
    AgentCompactionFailed(AgentCompactionFailedDto),
    /// Phase 9e: one background child reached a terminal result. Keyed by
    /// `child_id`; never emitted for a cancelled child.
    SubagentCompleted(SubagentCompletedDto),
    /// One live step of a child conversation, keyed by `child_id`.
    SubagentActivity(SubagentActivityDto),
    /// One running child was cancelled; closes its UI without a result.
    SubagentCancelled(SubagentCancelledDto),
    DiagnosticsChanged(Vec<DiagnosticDto>),
    /// P1: one language server changed lifecycle (starting/ready/failed).
    /// `failed` carries a truthful, typed reason for the UI.
    LspServerStateChanged(LspServerStateDto),
    // Phase Z4b — the LSP request answers (each echoes the buffer so the
    // editor can drop a result for a tab that closed mid-flight).
    HoverResult(HoverResultDto),
    CompletionResult(CompletionResultDto),
    DefinitionResult(DefinitionResultDto),
    FileTreeChanged(FileTreeDto),
    BufferSnapshot(BufferSnapshotDto),
    BufferChanged(BufferChangedDto),
    /// P2 gap 3: a dirty tab's file changed on disk; local text is untouched.
    BufferConflict(BufferConflictDto),
    /// P2 gap 3: the tab's external-change marker is cleared.
    BufferConflictCleared(BufferConflictClearedDto),
    SearchResults(SearchResultsDto),
    GitStatusChanged(GitStatusDto),
    GitDiffReady(GitDiffDto),
    ModelsChanged(ModelsDto),
    #[serde(rename = "skarn_status_changed")]
    SkarnStatusChanged(SkarnStatusDto),
    WorkspaceLayoutChanged(LayoutDto),
    Toast(ToastDto),
    // Phase 8 — the workflow engine's progress stream (§18.4). Each payload
    // carries `run_id`; the three command-scoped ones also echo `request_id`.
    WorkflowStarted(WorkflowStartedDto),
    WorkflowPhase(WorkflowPhaseEventDto),
    WorkflowStep(WorkflowStepEventDto),
    WorkflowReport(WorkflowReportEventDto),
    WorkflowArtifact(WorkflowArtifactEventDto),
    WorkflowApprovalNeeded(WorkflowApprovalNeededDto),
    WorkflowFinished(WorkflowFinishedDto),
    // Phase 9b — plan mode and live todos. Additive; a pre-9b consumer
    // ignores the arms it does not know.
    PlanStateChanged(PlanStateDto),
    TodosChanged(TodosDto),
    // Phase 10 — the embedded terminal's stream. `TerminalCreated` precedes
    // every `TerminalOutput` for a session; `TerminalExited` is last and is
    // emitted exactly once for each created session.
    TerminalCreated(TerminalCreatedDto),
    TerminalOutput(TerminalOutputDto),
    TerminalExited(TerminalExitedDto),
    // Stage 3 — decision traces, turn checkpoints, scoped grants, rules, question timer.
    DecisionTrace(DecisionTraceDto),
    TurnCheckpointUpdated(TurnCheckpointSummaryDto),
    ScopedGrantsChanged(ScopedGrantsChangedDto),
    RulesLoaded(RulesLoadedDto),
    QuestionCountdownUpdated(QuestionCountdownUpdatedDto),
    // Stage 4 — decision provider status, Laya lifecycle, telemetry & A/B eval.
    DecisionProviderStatusChanged(DecisionProviderStatusDto),
    LayaStatusChanged(LayaStatusDto),
    DecisionTelemetryLoaded(Vec<DecisionTelemetryEntryDto>),
    DecisionEvalCompleted(DecisionEvalReportDto),
    // Pass H1 — Mid-session model context handoff event.
    SessionModelHandedOff(SessionModelHandedOffDto),
    // v0.2.0 — Passive or user-refreshed plane usage window update.
    PlaneUsageUpdated {
        snapshot: PlaneUsageSnapshotDto,
    },
    // v0.2.0 — External execution plane CLI version check / update status change.
    PlaneUpdatesChanged {
        updates: BTreeMap<PlaneId, PlaneUpdateInfoDto>,
    },
    // v0.2.0 — External execution plane one-click CLI install status change.
    PlaneInstallsChanged {
        installs: BTreeMap<PlaneId, PlaneInstallState>,
    },
    // v0.2.0 — Resolved CLI login command ready to execute in Skarn's unified Terminal pane.
    PlaneLoginCommandReady {
        plane_id: PlaneId,
        command: String,
    },
    // v0.2.0 — Cold-start execution plane launch phase transition (`None` clears atomically).
    PlaneLaunchStateChanged {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<RequestId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        launch_state: Option<PlaneLaunchStateDto>,
    },
    Error(ProtocolErrorDto),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RequestEnvelope<T> {
    pub protocol_version: u32,
    pub workspace_id: Option<WorkspaceId>,
    pub core_instance_id: Option<CoreInstanceId>,
    pub request_id: RequestId,
    pub session_id: Option<SessionId>,
    pub payload: T,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope<T> {
    pub protocol_version: u32,
    pub workspace_id: Option<WorkspaceId>,
    pub core_instance_id: CoreInstanceId,
    pub sequence: u64,
    pub request_id: Option<RequestId>,
    pub session_id: Option<SessionId>,
    pub payload: T,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EventValidationError {
    ProtocolVersionMismatch {
        expected: u32,
        received: u32,
    },
    CoreInstanceMismatch {
        expected: CoreInstanceId,
        received: CoreInstanceId,
    },
    SequenceGap {
        expected: u64,
        received: u64,
    },
    StaleSequence {
        last_seen: u64,
        received: u64,
    },
}
impl fmt::Display for EventValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProtocolVersionMismatch { expected, received } => write!(
                f,
                "protocol version mismatch: expected {expected}, received {received}"
            ),
            Self::CoreInstanceMismatch { expected, received } => write!(
                f,
                "core instance mismatch: expected {}, received {}",
                expected.as_str(),
                received.as_str()
            ),
            Self::SequenceGap { expected, received } => write!(
                f,
                "event sequence gap: expected {expected}, received {received}"
            ),
            Self::StaleSequence {
                last_seen,
                received,
            } => write!(
                f,
                "stale event sequence: last seen {last_seen}, received {received}"
            ),
        }
    }
}
impl std::error::Error for EventValidationError {}
pub fn validate_event_order<T>(
    event: &EventEnvelope<T>,
    expected_version: u32,
    expected_core: &CoreInstanceId,
    last_seen: Option<u64>,
) -> Result<(), EventValidationError> {
    if event.protocol_version != expected_version {
        return Err(EventValidationError::ProtocolVersionMismatch {
            expected: expected_version,
            received: event.protocol_version,
        });
    }
    if &event.core_instance_id != expected_core {
        return Err(EventValidationError::CoreInstanceMismatch {
            expected: expected_core.clone(),
            received: event.core_instance_id.clone(),
        });
    }
    if let Some(last) = last_seen {
        if event.sequence <= last {
            return Err(EventValidationError::StaleSequence {
                last_seen: last,
                received: event.sequence,
            });
        }
        if event.sequence != last.saturating_add(1) {
            return Err(EventValidationError::SequenceGap {
                expected: last.saturating_add(1),
                received: event.sequence,
            });
        }
    }
    Ok(())
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApprovalValidationError {
    NoPendingApproval,
    RequestMismatch,
    SessionMismatch,
    TurnMismatch,
    ApprovalMismatch,
}
pub fn validate_and_consume_approval(
    pending: &mut Option<ApprovalDto>,
    request_id: &RequestId,
    session_id: &SessionId,
    turn_id: &TurnId,
    approval_id: &ApprovalId,
    decision: DecisionDto,
) -> Result<DecisionDto, ApprovalValidationError> {
    let approval = pending
        .take()
        .ok_or(ApprovalValidationError::NoPendingApproval)?;
    if &approval.request_id != request_id {
        *pending = Some(approval);
        return Err(ApprovalValidationError::RequestMismatch);
    }
    if &approval.session_id != session_id {
        *pending = Some(approval);
        return Err(ApprovalValidationError::SessionMismatch);
    }
    if &approval.turn_id != turn_id {
        *pending = Some(approval);
        return Err(ApprovalValidationError::TurnMismatch);
    }
    if &approval.approval_id != approval_id {
        *pending = Some(approval);
        return Err(ApprovalValidationError::ApprovalMismatch);
    }
    Ok(decision)
}
