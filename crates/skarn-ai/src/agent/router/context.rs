use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use skarn_decision::{
    ActionClass, CalibrationTable, DecisionCancelToken, DecisionOrchestrator,
    DeterministicRuleProvider, FilesystemWorkspaceReader, PermissionMode, RiskLevel,
    RoutingExplanation, ScopedGrantEntry, ScopedPolicyStore, TurnCheckpointManifest,
    TurnCheckpointStore, TurnFileChange, WorkspaceSnapshot, WorkspaceStateReader,
};

use super::super::plan;
use super::super::tools::{bash, fs};
use super::types::{decode_permission_mode, AgentToolSettings, ToolDecisionTrace};

#[derive(Clone, Debug)]
pub(super) struct PendingExecutionState {
    pub(super) snapshot: WorkspaceSnapshot,
    pub(super) precondition: Option<fs::ExpectedFilePrecondition>,
    pub(super) action_id: String,
    #[allow(dead_code)]
    pub(super) action_class: ActionClass,
    pub(super) risk: RiskLevel,
    #[allow(dead_code)]
    pub(super) target: String,
    pub(super) target_paths: Vec<String>,
    pub(super) explanation: RoutingExplanation,
}

/// Everything a tool execution needs: the workspace `root` (canonicalized
/// once, so §17.2 containment is cheap and consistent), the settings,
/// and the turn's [`BashAbortHandle`] (§17.3 Stop).
///
/// **Construct one per agent turn** — the abort handle is turn-scoped
/// (killing it is sticky for the rest of the turn) and 5c clones it
/// before awaiting `execute_tool` so the Stop button can kill a running
/// bash child.
#[derive(Clone)]
pub struct ToolContext {
    /// Canonicalized workspace root; every path resolves against it
    /// (§17.2).
    pub root: PathBuf,
    /// The `agent.*` settings slice (§17.5).
    pub settings: AgentToolSettings,
    /// The Stop button's kill switch for bash children (§17.3).
    pub abort: bash::BashAbortHandle,
    /// Phase 9b: the session's plan/todo state. Shared with the desktop
    /// session record, so turns survive and the chat snapshot hydrates it.
    pub plan: plan::PlanStore,
    /// Phase 9e: the session-owned background subagent runtime, when the
    /// host has one. `wait` is a model-visible error without it (never a
    /// silent no-op).
    pub subagents: Option<crate::agent::subagent::SubagentRuntime>,
    /// Phase 9e: the parent session `wait` scopes to. Required with
    /// `subagents`.
    pub parent_session: Option<String>,
    /// §19.3: structural tool policy. `None` is the ordinary parent Agent Mode
    /// context; `Some(policy)` is a child, whose calls are rejected on **both**
    /// router entry points when the policy does not allow them.
    pub policy: Option<crate::agent::SubagentPolicy>,
    /// §19.3: the backend that runs a spawned child's turns. `None` keeps
    /// `spawn_subagent` a model-visible error instead of a silent no-op.
    pub subagent_backend: Option<std::sync::Arc<dyn crate::agent::SubagentBackend>>,
    /// The model and caps a spawned child turn uses. Set with
    /// [`Self::with_subagent_backend`]; absent means `spawn_subagent` errors.
    pub subagent_model: Option<crate::types::Model>,
    pub subagent_caps: Option<crate::agent::TurnCaps>,
    /// Stage 3: canonical 4-mode permission policy.
    pub permission_mode: PermissionMode,
    /// Optional live-updated permission mode cell shared with the runtime so
    /// mid-turn switches (e.g. to `Turbo`) take effect immediately.
    pub live_permission_mode: Option<Arc<std::sync::atomic::AtomicU8>>,
    /// Stage 3: live workspace state reader (open buffers, trust epoch, local_only).
    pub workspace_reader: Arc<dyn WorkspaceStateReader>,
    /// Stage 3: provider-neutral decision orchestrator.
    pub orchestrator: Arc<DecisionOrchestrator>,
    /// Stage 3: session + persisted project scoped grants store.
    pub scoped_policy: Arc<Mutex<ScopedPolicyStore>>,
    /// Stage 3: optional content-addressed turn checkpoint store.
    pub checkpoint_store: Option<Arc<TurnCheckpointStore>>,
    pub checkpoint_workspace_id: Option<String>,
    pub checkpoint_session_id: Option<String>,
    pub checkpoint_turn_id: Option<String>,
    /// Stage 3: cooperative race-free cancel token (Stop + trust revocation).
    pub cancel_token: DecisionCancelToken,
    /// Pass H1: `true` when an active project folder is attached; `false` in
    /// Scratch ("No Project") mode where workspace filesystem/execution tools
    /// return structured attach-project guidance instead of raw path errors.
    pub has_workspace: bool,
    /// When `true` (e.g. background workflow agents), every `bash` invocation
    /// emits `ApprovalCard::Command` regardless of read-only classification or
    /// auto-approve settings.
    pub force_bash_approval: bool,
    pub(super) pending_executions: Arc<Mutex<HashMap<String, PendingExecutionState>>>,
    pub(super) turn_changes: Arc<Mutex<Vec<TurnFileChange>>>,
    traces: Arc<Mutex<Vec<ToolDecisionTrace>>>,
}

impl ToolContext {
    /// Build a context: `root` is canonicalized (falling back to the path
    /// as given when it does not exist — the tools will report that). The
    /// plan store starts in execution mode; `with_plan` attaches a real
    /// session.
    pub fn new(root: impl Into<PathBuf>, settings: AgentToolSettings) -> Self {
        let root = root.into();
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let reader: Arc<dyn WorkspaceStateReader> = Arc::new(FilesystemWorkspaceReader::new(
            &root,
            settings.workspace_trusted,
            settings.local_only,
        ));
        let orchestrator = Arc::new(DecisionOrchestrator::new(
            CalibrationTable::with_default_local("tier1-deterministic"),
            vec![Arc::new(DeterministicRuleProvider::new(
                "tier1-deterministic",
            ))],
        ));
        Self {
            root,
            settings,
            abort: bash::BashAbortHandle::default(),
            plan: plan::new_store(),
            subagents: None,
            parent_session: None,
            policy: None,
            subagent_backend: None,
            subagent_model: None,
            subagent_caps: None,
            permission_mode: PermissionMode::Review,
            live_permission_mode: None,
            workspace_reader: reader,
            orchestrator,
            scoped_policy: Arc::new(Mutex::new(ScopedPolicyStore::new())),
            checkpoint_store: None,
            checkpoint_workspace_id: None,
            checkpoint_session_id: None,
            checkpoint_turn_id: None,
            cancel_token: DecisionCancelToken::new(),
            has_workspace: true,
            force_bash_approval: false,
            pending_executions: Arc::new(Mutex::new(HashMap::new())),
            turn_changes: Arc::new(Mutex::new(Vec::new())),
            traces: Arc::new(Mutex::new(Vec::new())),
        }
    }

    #[must_use]
    pub fn with_has_workspace(mut self, has_workspace: bool) -> Self {
        self.has_workspace = has_workspace;
        self
    }

    /// Construct a `ToolContext` for Scratch ("No Project") mode where web,
    /// todo, and reasoning/planning tools run normally and workspace filesystem
    /// tools return structured attach-project guidance.
    pub fn scratch(settings: AgentToolSettings) -> Self {
        let fallback = std::env::temp_dir().join("skarn-scratch-workspace");
        Self::new(fallback, settings).with_has_workspace(false)
    }

    #[must_use]
    pub fn with_permission_mode(mut self, mode: PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }

    #[must_use]
    pub fn with_live_permission_mode(mut self, mode: Arc<std::sync::atomic::AtomicU8>) -> Self {
        self.live_permission_mode = Some(mode);
        self
    }

    pub fn effective_permission_mode(&self) -> PermissionMode {
        self.live_permission_mode
            .as_ref()
            .map(|a| decode_permission_mode(a.load(std::sync::atomic::Ordering::Acquire)))
            .unwrap_or(self.permission_mode)
    }

    #[must_use]
    pub fn with_workspace_reader(mut self, reader: Arc<dyn WorkspaceStateReader>) -> Self {
        self.workspace_reader = reader;
        self
    }

    #[must_use]
    pub fn with_orchestrator(mut self, orchestrator: Arc<DecisionOrchestrator>) -> Self {
        self.orchestrator = orchestrator;
        self
    }

    #[must_use]
    pub fn with_scoped_policy(mut self, scoped_policy: Arc<Mutex<ScopedPolicyStore>>) -> Self {
        self.scoped_policy = scoped_policy;
        self
    }

    #[must_use]
    pub fn with_checkpoint_store(
        mut self,
        store: Arc<TurnCheckpointStore>,
        workspace_id: impl Into<String>,
        session_id: impl Into<String>,
        turn_id: impl Into<String>,
    ) -> Self {
        self.checkpoint_store = Some(store);
        self.checkpoint_workspace_id = Some(workspace_id.into());
        self.checkpoint_session_id = Some(session_id.into());
        self.checkpoint_turn_id = Some(turn_id.into());
        self
    }

    #[must_use]
    pub fn with_cancel_token(mut self, cancel_token: DecisionCancelToken) -> Self {
        self.cancel_token = cancel_token;
        self
    }

    pub fn drain_traces(&self) -> Vec<ToolDecisionTrace> {
        let mut guard = self
            .traces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *guard)
    }

    pub fn push_trace(&self, trace: ToolDecisionTrace) {
        self.traces
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(trace);
    }

    pub fn evaluate_scoped_grant(
        &self,
        action_class: ActionClass,
        target: &str,
        risk: RiskLevel,
    ) -> Option<skarn_decision::GrantDecision> {
        self.scoped_policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .evaluate(action_class, target, risk)
    }

    pub fn insert_scoped_grant(
        &self,
        entry: ScopedGrantEntry,
    ) -> Result<Vec<ScopedGrantEntry>, skarn_decision::PolicyError> {
        let mut guard = self
            .scoped_policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.insert_grant(entry)?;
        Ok(guard.entries().to_vec())
    }

    pub fn commit_turn_checkpoint(&self) -> Option<TurnCheckpointManifest> {
        let store = self.checkpoint_store.as_ref()?;
        let ws_id = self.checkpoint_workspace_id.as_deref()?;
        let sess_id = self.checkpoint_session_id.as_deref()?;
        let turn_id = self.checkpoint_turn_id.as_deref()?;
        let changes = {
            let mut guard = self
                .turn_changes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.is_empty() {
                return None;
            }
            std::mem::take(&mut *guard)
        };
        store
            .record_turn(
                ws_id,
                sess_id,
                turn_id,
                super::super::session::now_millis(),
                &changes,
            )
            .ok()
    }

    /// Scope this context to a subagent policy. A read-only context has no
    /// write/bash route on either `execute_tool` or `execute_approved`.
    #[must_use]
    pub fn with_policy(mut self, policy: crate::agent::SubagentPolicy) -> Self {
        self.policy = Some(policy);
        self
    }

    /// Give this parent turn the backend that runs spawned child turns.
    #[must_use]
    pub fn with_subagent_backend(
        mut self,
        backend: std::sync::Arc<dyn crate::agent::SubagentBackend>,
        model: crate::types::Model,
        caps: crate::agent::TurnCaps,
    ) -> Self {
        self.subagent_backend = Some(backend);
        self.subagent_model = Some(model);
        self.subagent_caps = Some(caps);
        self
    }

    /// Attach a session's shared plan/todo store (Phase 9b).
    pub fn with_plan(mut self, plan: plan::PlanStore) -> Self {
        self.plan = plan;
        self
    }

    /// Attach the session's background subagent runtime for the `wait`
    /// tool. The runtime must outlive this turn (the session owns it).
    pub fn with_subagents(
        mut self,
        runtime: crate::agent::subagent::SubagentRuntime,
        parent_session: impl Into<String>,
    ) -> Self {
        self.subagents = Some(runtime);
        self.parent_session = Some(parent_session.into());
        self
    }
}
