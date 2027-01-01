use crate::chat::{
    AgentDecisionResolutionDto, AgentRequestDto, AttachmentDto, ChatRequestDto, DecisionDto,
};
use crate::decision::{ActionClassDto, DecisionProviderKindDto, LayaProfileDto};
use crate::editor::{FindOptionsDto, SearchQueryDto, Selection, TextChange, TextPosition};
use crate::git::{default_git_log_limit, GitConflictSideDto};
use crate::ids::{
    ApprovalId, BufferId, MessageId, PlaneId, RequestId, SessionId, TurnId, WorkspacePath,
};
use crate::layout::{RegionId, SettingsPatchDto, StartupMode, SurfaceId};
use crate::plane::WorkspaceIsolation;
use crate::session::{TaskMutationOp, TodoStatusDto};
use crate::workflow::WorkflowSpecDto;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum FrontendCommand {
    GetBootstrapState,
    OpenFolder,
    /// Phase Z4: open a workspace at an absolute root path. The folder
    /// picker (pick_folder) supplies the path; tests use this arm
    /// directly so no native dialog runs in the gate.
    OpenFolderAt {
        root: String,
    },
    /// P1: close the open folder. Drops every buffer, stops the language
    /// servers and clears their diagnostics; the shell returns to the
    /// no-workspace state.
    CloseFolder,
    /// Phase Z4: rebuild the file tree from disk and emit
    /// FileTreeChanged (the explorer's refresh affordance).
    RefreshTree,
    /// Phase Z4: select a workspace-relative file in the OS file manager.
    RevealInExplorer {
        path: WorkspacePath,
    },
    OpenFile {
        path: WorkspacePath,
    },
    CloseBuffer {
        buffer_id: BufferId,
    },
    /// P1 active-buffer fix: the web shell's tab switch. Bootstrap then
    /// reports the buffer the user actually selected, not the first one in
    /// path order.
    SetActiveBuffer {
        buffer_id: BufferId,
    },
    SaveBuffer {
        buffer_id: BufferId,
    },
    /// P2 gap 3: a dirty buffer changed on disk. Reload it from disk,
    /// discarding the local edits, and sync the language server.
    ReloadBufferFromDisk {
        buffer_id: BufferId,
    },
    /// P2 gap 3: keep the local edits and clear the external-change marker.
    KeepBufferEdits {
        buffer_id: BufferId,
    },
    ApplyEditorChange {
        buffer_id: BufferId,
        version: u64,
        changes: Vec<TextChange>,
    },
    SetSelection {
        buffer_id: BufferId,
        selection: Selection,
    },
    /// Phase Z4b: resolve hover at a buffer position (the editor's 600 ms
    /// hold). The answer is a `HoverResult` event.
    HoverAt {
        buffer_id: BufferId,
        position: TextPosition,
    },
    /// Phase Z4b: go-to-definition at a buffer position.
    DefinitionAt {
        buffer_id: BufferId,
        position: TextPosition,
    },
    /// Phase Z4b: completions at a buffer position.
    CompletionAt {
        buffer_id: BufferId,
        position: TextPosition,
    },
    /// P1: restart one language server (truthful status follows as
    /// `LspServerStateChanged` events). `language` is a wire language id
    /// (`rust`, `typescript`, `javascript`) or a server name.
    LspRestart {
        language: String,
    },
    SendChat {
        request_id: RequestId,
        request: ChatRequestDto,
    },
    StopChat {
        request_id: RequestId,
    },
    SendAgent {
        request_id: RequestId,
        request: AgentRequestDto,
    },
    AgentDecision {
        request_id: RequestId,
        approval_id: ApprovalId,
        decision: DecisionDto,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<AgentDecisionResolutionDto>,
    },
    RetryMessage {
        session_id: SessionId,
        message_id: MessageId,
    },
    /// Rewind a session to the named user message (dropping that message and
    /// everything after it from the conversation while leaving files on disk
    /// untouched) and immediately re-send the edited prompt.
    EditMessage {
        session_id: SessionId,
        message_id: MessageId,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentDto>,
    },
    SwitchSession {
        session_id: SessionId,
    },
    /// Delete a session: remove it from the dock and, for a durable agent
    /// session, remove its `.skarn/agent-sessions/{id}` store.
    /// When `cleanup_worktree` is true, also removes the session's managed
    /// Git worktree (refusing dirty worktrees unless `force_worktree` is true).
    DeleteSession {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cleanup_worktree: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force_worktree: bool,
    },
    NewSession,
    /// Opt-in session creation supporting Git worktree isolation (defaults to `Direct`)
    /// and optional explicit execution plane, model, and reasoning effort for turn 1.
    CreateSession {
        #[serde(default)]
        isolation: WorkspaceIsolation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plane_id: Option<PlaneId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_effort: Option<String>,
    },
    /// Safely remove a session's Skarn-managed Git worktree (returns
    /// `dirty_worktree` when dirty and `force == false`).
    CleanupWorktree {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
    },
    RenameSession {
        session_id: SessionId,
        title: String,
    },
    QueueAgent {
        request_id: RequestId,
        request: AgentRequestDto,
    },
    UpdateQueuedAgent {
        session_id: SessionId,
        request_id: RequestId,
        request: AgentRequestDto,
    },
    RemoveQueuedAgent {
        session_id: SessionId,
        request_id: RequestId,
    },
    ReorderAgentQueue {
        session_id: SessionId,
        request_ids: Vec<RequestId>,
    },
    ClearAgentQueue {
        session_id: SessionId,
    },
    ResumeAgentQueue {
        session_id: SessionId,
    },
    /// Phase 9d: refresh the resume picker. The answer is a full bootstrap
    /// whose `agent_sessions` is freshly scanned from disk.
    ListAgentSessions,
    /// Phase 9d: arm/disarm session full access. The flag lives only in the
    /// engine's session memory: it is never written to disk and resets on
    /// switch/new/restart.
    SetAgentAutoApprove {
        session_id: SessionId,
        enabled: bool,
    },
    Search {
        query: SearchQueryDto,
    },
    FindInBuffer {
        buffer_id: BufferId,
        query: String,
        options: FindOptionsDto,
    },
    ReplaceCurrent {
        buffer_id: BufferId,
        replacement: String,
    },
    ReplaceAll {
        buffer_id: BufferId,
        replacement: String,
    },
    GitStage {
        path: WorkspacePath,
    },
    GitUnstage {
        path: WorkspacePath,
    },
    GitCommit {
        message: String,
    },
    OpenGitDiff {
        path: WorkspacePath,
    },
    // Daily git (typed commands for the branch / history / stash / merge and
    // network surface). Every path is a `WorkspacePath`, so the protocol
    // already rejects traversal and absolute paths at the parse boundary; the
    // backend re-checks containment against the real work tree.
    // Payload field names match `apps/skarn-desktop/frontend/src/bridge/
    // bridge.ts` exactly (`checkout`, `count`, `sha`, `message`, `resolution`);
    // the reply shapes live in [`GitCommandReplyDto`].
    GitBranches,
    GitCreateBranch {
        name: String,
        #[serde(default)]
        checkout: bool,
    },
    GitSwitchBranch {
        name: String,
    },
    GitDeleteBranch {
        name: String,
    },
    GitLog {
        #[serde(default = "default_git_log_limit")]
        count: u32,
        #[serde(default)]
        path: Option<WorkspacePath>,
    },
    GitShowCommit {
        sha: String,
    },
    /// Discard every local change to one path: the working-tree edit and any
    /// staged entry. An untracked (or newly staged) file is deleted.
    GitDiscard {
        path: WorkspacePath,
    },
    GitStageAll,
    GitUnstageAll,
    GitStashSave {
        #[serde(default)]
        message: Option<String>,
    },
    GitStashList,
    GitStashApply {
        #[serde(default)]
        index: u32,
    },
    GitStashPop {
        #[serde(default)]
        index: u32,
    },
    GitStashDrop {
        index: u32,
    },
    GitMerge {
        branch: String,
    },
    #[serde(rename = "git_conflict_resolve")]
    GitResolveConflict {
        path: WorkspacePath,
        resolution: GitConflictSideDto,
    },
    // The bridge sends no payload for the network commands: the backend uses
    // the branch's configured remote and the checked-out branch. Unit
    // variants keep that wire shape exact.
    GitFetch,
    GitPull,
    GitPush,
    ToggleSurface {
        surface: SurfaceId,
    },
    ResizeRegion {
        region: RegionId,
        size_px: f32,
    },
    SaveLayout,
    OpenExternal {
        url: String,
    },
    /// Open the app-data log directory (the rotating panic/fatal log) in the
    /// OS file manager. Needs no workspace: it is a support action.
    OpenLogs,
    SettingsUpdate {
        patch: SettingsPatchDto,
    },
    // Phase 8 — workflows. `WorkflowRun` is the confirmation card's Approve;
    // `WorkflowResume` replays/unpauses a journaled run; `WorkflowStop` kills
    // the run and its in-flight children; `WorkflowDecision` answers a
    // `WorkflowApprovalNeeded` card (single-use, like `AgentDecision`).
    WorkflowRun {
        request_id: RequestId,
        spec: WorkflowSpecDto,
    },
    WorkflowResume {
        request_id: RequestId,
        run_id: String,
        /// Whether the user has accepted that resume may dispatch an `ask`
        /// again whose tools already applied effects. False by default, so a
        /// pre-flag payload resumes fail-closed.
        #[serde(default)]
        allow_incomplete_asks: bool,
        // No `max_cost_usd` here on purpose: resume replays the confirmed
        // grant and never raises it. A run that exhausted its cap is refused
        // with `workflow_budget_exhausted`; continuing needs a new run and a
        // newly confirmed budget.
        /// Whether the user has accepted durable evidence that tool effects
        /// may already exist for this run (an unfinished `started` record, or
        /// an effect owned by an unfinished ask). This is a separate action
        /// from ordinary Resume; false by default so old payloads refuse.
        #[serde(default)]
        acknowledge_partial_effects: bool,
    },
    WorkflowStop {
        request_id: RequestId,
    },
    WorkflowDecision {
        request_id: RequestId,
        approval_id: ApprovalId,
        decision: DecisionDto,
    },
    // Phase 10 — the embedded terminal. `TerminalCreate` names the request so
    // the invoke and its retry are correlated at the transport level; the
    // `TerminalCreated` event carries the minted session id every later
    // command names. There is no `cwd` or `shell` field on purpose: the
    // backend roots every session at the open workspace and picks the shell
    // itself, so a payload cannot point a process outside the workspace.
    TerminalCreate {
        request_id: RequestId,
        cols: u16,
        rows: u16,
    },
    TerminalInput {
        terminal_id: String,
        data: String,
    },
    TerminalResize {
        terminal_id: String,
        cols: u16,
        rows: u16,
    },
    TerminalClose {
        terminal_id: String,
    },
    // Stage 3 — turn checkpoints, scoped grants, and clocked question countdowns.
    UndoAgentTurn {
        session_id: SessionId,
        turn_id: TurnId,
    },
    ReapplyAgentTurn {
        session_id: SessionId,
        turn_id: TurnId,
    },
    RevokeScopedGrant {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        action_class: ActionClassDto,
        target_pattern: String,
    },
    SetQuestionCountdown {
        request_id: RequestId,
        approval_id: ApprovalId,
        paused: bool,
    },
    // Stage 4 — BYOK decision providers, Laya lifecycle, telemetry & offline A/B eval.
    SetDecisionProviderKey {
        provider: DecisionProviderKindDto,
        api_key: String,
    },
    DeleteDecisionProviderKey {
        provider: DecisionProviderKindDto,
    },
    TestDecisionProvider {
        provider: DecisionProviderKindDto,
    },
    ProbeLayaHardware,
    InstallLaya {
        profile: LayaProfileDto,
    },
    SelfTestLaya,
    RollbackLaya,
    UninstallLaya,
    GetDecisionTelemetry,
    RunDecisionEval {
        #[serde(default)]
        include_live_cloud: bool,
    },
    // Card W1 — per-session reasoning effort, session pin, and live task list mutations.
    SetSessionReasoningEffort {
        session_id: SessionId,
        #[serde(default)]
        effort: Option<String>,
    },
    SetSessionPinned {
        session_id: SessionId,
        pinned: bool,
    },
    SetSessionExpectedBranch {
        session_id: SessionId,
        #[serde(default)]
        branch_name: Option<String>,
    },
    SetSessionPlane {
        session_id: SessionId,
        plane_id: PlaneId,
    },
    RefreshPlaneUsage {
        plane_id: PlaneId,
    },
    CheckPlaneUpdates,
    RedetectPlanes,
    RefreshPlaneModels {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plane_id: Option<PlaneId>,
    },
    UpdatePlaneCli {
        plane_id: PlaneId,
    },
    InstallPlaneCli {
        plane_id: PlaneId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_dir: Option<String>,
    },
    LoginPlaneCli {
        plane_id: PlaneId,
    },
    SubmitPlaneLoginCode {
        plane_id: PlaneId,
        code: String,
    },
    CancelPlaneLogin {
        plane_id: PlaneId,
    },
    UninstallPlaneCli {
        plane_id: PlaneId,
    },
    ToggleSessionTask {
        session_id: SessionId,
        task_id: String,
        status: TodoStatusDto,
    },
    MutateSessionTasks {
        session_id: SessionId,
        op: TaskMutationOp,
    },
    // Card M1 — per-provider model allowlist, custom models, and live tool probe.
    SetProviderEnabledModels {
        provider_id: String,
        model_ids: Vec<String>,
    },
    AddCustomProviderModel {
        provider_id: String,
        model_id: String,
    },
    RemoveCustomProviderModel {
        provider_id: String,
        model_id: String,
    },
    ProbeModelToolSupport {
        provider_id: String,
        model_id: String,
    },
    // Pass H1 — Project-wise workspace switching, Scratch mode, and mid-session model handoff.
    SelectProject {
        path: String,
    },
    ClearActiveProject,
    HandoffSessionModel {
        session_id: SessionId,
        target_model_id: String,
        #[serde(default)]
        compact: bool,
    },
    /// Composer `@` mention discovery query (workspace files/folders, skills, and rules).
    SearchMentions {
        #[serde(default)]
        query: String,
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Create or focus the Code Editor peer window on demand, optionally switching workspace and opening a file.
    OpenEditorWindow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_path: Option<String>,
    },
    /// Persist the preferred boot surface (`agents_standalone`, `editor_split`, `restore_last`).
    SetStartupMode {
        mode: StartupMode,
    },
    /// Persist whether closing the last window keeps the core alive in the system tray.
    SetKeepRunningInTray {
        enabled: bool,
    },
}
