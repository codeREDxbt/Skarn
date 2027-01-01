//! Versioned DTOs for the Skarn desktop shell boundary.
//!
//! Rust owns files, buffers, gateway credentials and approvals. A frontend
//! receives a safe snapshot and ordered incremental events through this crate.

#![forbid(unsafe_code)]

mod agent;
mod chat;
mod commands;
mod decision;
mod editor;
mod events;
mod git;
mod ids;
mod layout;
mod plane;
mod session;
mod workflow;

#[cfg(test)]
mod tests;

pub use agent::{
    AgentEventDto, AgentPhase, AgentStateDto, AgentTurnDoneDto, ApprovalNeededDto,
    SubagentActivityDto, SubagentArtifactDto, SubagentCancelledDto, SubagentCompletedDto,
    SubagentFinishedDto, SubagentPolicyDto, SubagentProgressDto, SubagentRunState,
    SubagentStartedDto, SubagentTerminalStatus, ToolCallStartedDto, ToolResultDto,
};
pub use chat::{
    AgentDecisionResolutionDto, AgentModeDto, AgentRequestDto, ApiKeyStatusDto, AttachmentDto,
    AttachmentKindDto, ChatCompletedDto, ChatDeltaDto, ChatFailedDto, ChatRequestDto,
    ConnectResultDto, ContextMentionDto, ContextMentionKindDto, DecisionDto, DecisionPromptDto,
    EditorContextDto, MentionCandidateDto, MentionEntryKindDto, MentionSearchResultDto,
    ModelCategoryDto, ModelDto, ModelsDto, ProtocolErrorDto, QuestionPromptOptionDto,
    ReasoningCapabilityDto, ReasoningKindDto, SkarnStatusDto, SkillSourceDto, ToastDto,
    ToastSeverity, ToolCapabilityDto, ToolSupportStatusDto, ALLOWED_IMAGE_MIMES,
    MAX_IMAGES_PER_MESSAGE, MAX_IMAGE_BYTES,
};
pub use commands::FrontendCommand;
pub use decision::{
    ActionClassDto, CandidateProbabilityDto, CustomAuthHeaderModeDto, DecisionCommandReplyDto,
    DecisionEvalProviderReportDto, DecisionEvalReportDto, DecisionEvidenceSummaryDto,
    DecisionPhaseDto, DecisionProviderConfigPatchDto, DecisionProviderKindDto,
    DecisionProviderStatusDto, DecisionProviderTestResultDto, DecisionTelemetryEntryDto,
    DecisionTraceDto, DecisionValidationErrorDto, ExecutionTierDto, GeminiTierModeDto,
    GrantDecisionDto, LayaHardwareProbeDto, LayaLifecycleStateDto, LayaProfileDto,
    LayaSelfTestReportDto, LayaStatusDto, QuestionCountdownUpdatedDto, QuestionTimeoutDto,
    RiskLevelDto, RuleScopeDto, RuleSourceDto, RulesLoadedDto, ScopedGrantDto,
    ScopedGrantsChangedDto, TurnCheckpointFileDto, TurnCheckpointSummaryDto, UndoConflictDto,
};
pub use editor::{
    BufferChangedDto, BufferConflictClearedDto, BufferConflictDto, BufferSnapshotDto,
    BufferVersions, CompletionItemDto, CompletionResultDto, DefinitionLocationDto,
    DefinitionResultDto, DiagnosticDto, DiagnosticSeverity, FeatureFlagsDto, FileTreeDto,
    FileTreeNodeDto, FileTreeNodeKind, FindOptionsDto, HoverResultDto, LspServerHealth,
    LspServerStateDto, RecentProjectDto, SearchHitDto, SearchQueryDto, SearchResultsDto, Selection,
    TerminalCreatedDto, TerminalExitedDto, TerminalOutputDto, TextChange, TextPosition,
    TextRangeDto, WorkspaceDto,
};
pub use events::{
    validate_and_consume_approval, validate_event_order, ApprovalValidationError, BootstrapState,
    CommandAckDto, CommandResultDto, EventEnvelope, EventValidationError, FrontendEvent,
    RequestEnvelope,
};
pub use git::{
    GitBranchDto, GitBranchesReplyDto, GitCommandReplyDto, GitCommitReplyDto, GitConflictSideDto,
    GitDiffDto, GitFileDto, GitLogEntryDto, GitLogReplyDto, GitStashEntryDto, GitStashesReplyDto,
    GitStatusDto,
};
pub use ids::{
    validate_external_url, validate_stable_id, validate_workspace_relative_path, ApprovalId,
    BufferId, CoreInstanceId, MessageId, PlaneId, ProtocolValidationError, RequestId, SessionId,
    TurnId, WorkspaceId, WorkspacePath, ANTIGRAVITY_ACP_PLANE_ID, CLAUDE_AGENT_PLANE_ID,
    CODEX_APP_SERVER_PLANE_ID, GEMINI_CLI_ACP_PLANE_ID, MAX_ID_LENGTH, NATIVE_SKARN_PLANE_ID,
    PROTOCOL_VERSION,
};
pub use layout::{
    clamp_region_size, default_last_active_surface, deserialize_activity_view,
    deserialize_bottom_view, normalize_surface_name, ConnectionStatus, LayoutConstraintsDto,
    LayoutDto, ProviderHarnessConfigDto, RegionId, SettingsPatchDto, SettingsViewDto, StartupMode,
    SurfaceId, ACTIVITY_VIEWS, AGENT_DOCK_DEFAULT_PX, AGENT_DOCK_MAX_PX, AGENT_DOCK_MIN_PX,
    BOTTOM_DOCK_DEFAULT_PX, BOTTOM_DOCK_MAX_PX, BOTTOM_DOCK_MAX_WORKBENCH_RATIO,
    BOTTOM_DOCK_MIN_PX, BOTTOM_VIEWS, EDITOR_MIN_WIDTH_PX, EDITOR_SPLITS_MAX, EDITOR_SPLITS_MIN,
    PRIMARY_SIDEBAR_DEFAULT_PX, PRIMARY_SIDEBAR_MAX_PX, PRIMARY_SIDEBAR_MIN_PX,
    RESIZE_HIT_ZONE_MIN_PX,
};
pub use plane::{
    PlaneAuthState, PlaneBinaryOverridesDto, PlaneCapabilities, PlaneDescriptor, PlaneInstallState,
    PlaneKind, PlaneLaunchStage, PlaneLaunchStateDto, PlaneLoginFlowState, PlaneModelOptionDto,
    PlaneSlashCommand, PlaneUpdateInfoDto, PlaneUpdateState, PlaneUsageSnapshotDto,
    PlaneUsageStatus, UsageGroupDto, UsageWindowDto, UsageWindowKind, WorkspaceIsolation,
};
pub use session::{
    AgentCompactionFailedDto, AgentParkSummaryDto, AgentQueueChangedDto, AgentQueueItemDto,
    AgentQueueStatusDto, AgentSessionLiveDto, AgentSessionRenamedDto, AgentSessionSummaryDto,
    AgentTimelineEntryDto, AgentTimelineEventDto, AgentsSnapshotDto, ApprovalDto, ChatStateDto,
    ContextWindowUsageDto, MessageDto, MessageImageAttachmentDto, MessageRole,
    ModelHandoffEventDto, ModelHandoffModeDto, NewSessionResultDto, PlanApprovalDto, PlanPhaseDto,
    PlanStateDto, SessionDto, SessionModelHandedOffDto, SubagentSnapshotDto, TaskMutationOp,
    TodoDto, TodoStatusDto, TodosDto, DEFAULT_COMPACTION_THRESHOLD_RATIO,
};
pub use workflow::{
    WorkflowApprovalDto, WorkflowApprovalNeededDto, WorkflowArtifactDto, WorkflowArtifactEventDto,
    WorkflowFinishedDto, WorkflowPersistedRunDto, WorkflowPhaseDto, WorkflowPhaseEventDto,
    WorkflowPhaseUsageDto, WorkflowReportDto, WorkflowReportEventDto, WorkflowRunDto,
    WorkflowSpecDto, WorkflowStartedDto, WorkflowStatus, WorkflowStepDto, WorkflowStepEventDto,
};

/// Phase Z3 serde defaults: a pre-Z3 `ChatCompletedDto` JSON (the four
/// id-and-text fields) deserializes with zeroed metering — the cost footer
/// reads 0 tokens / $0 rather than failing to load.
pub(crate) fn default_tokens() -> u64 {
    0
}
pub(crate) fn default_cost_usd() -> f64 {
    0.0
}
pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}
