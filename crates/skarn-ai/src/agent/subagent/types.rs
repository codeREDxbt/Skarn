//! Data types, policies, events, and cancellation token for background subagents.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::agent::{ApprovalCard, ApprovalId};

use super::ChildId;

/// §19.3's two policies. `ReadOnly` is structural at the router: the child
/// is constructed without write/bash tools. `Full` keeps the manifest and
/// still parks writes on approval cards in the parent's window.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentPolicy {
    #[default]
    ReadOnly,
    Full,
}

impl SubagentPolicy {
    /// The tools a read-only child may ever see or route.
    pub const READ_ONLY_TOOLS: [&'static str; 6] = [
        "read_file",
        "list_dir",
        "fuzzy_find",
        "search_files",
        "web_search",
        "web_fetch",
    ];

    /// The full child surface: §17.1 only. Orchestration tools
    /// (`spawn_subagent`, `ask_user_question`, `wait`, `send_message`) are
    /// intentionally absent, so a subagent cannot fan out nested children.
    pub const FULL_TOOLS: [&'static str; 10] = [
        "read_file",
        "list_dir",
        "fuzzy_find",
        "search_files",
        "write_file",
        "edit_file",
        "delete_file",
        "bash",
        "web_search",
        "web_fetch",
    ];

    /// The stable wire spelling (`read_only` / `full`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Full => "full",
        }
    }

    /// Whether this policy permits `tool` on either router path.
    #[must_use]
    pub fn allows(self, tool: &str) -> bool {
        match self {
            Self::ReadOnly => Self::READ_ONLY_TOOLS.contains(&tool),
            Self::Full => Self::FULL_TOOLS.contains(&tool),
        }
    }

    /// The manifest this policy arms. Filtering the canonical manifest keeps
    /// names/descriptions in one place while making the absent tools a fact.
    #[must_use]
    pub fn manifest(self) -> Vec<crate::chat_types::ToolSpec> {
        crate::agent::router::tool_manifest()
            .into_iter()
            .filter(|spec| self.allows(&spec.name))
            .collect()
    }

    /// Parse the model-facing spelling. Unknown spellings are rejected (never
    /// widened to `full`).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "read-only" | "read_only" | "readonly" => Some(Self::ReadOnly),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// One artifact a child produced. `kind` is deliberately a string: Phase 8's
/// engine mints artifact kinds and this type must not become a second,
/// conflicting enum.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub kind: String,
    /// Workspace-relative path, or an engine-owned artifact id when the
    /// artifact is virtual.
    pub path: String,
}

impl ArtifactRef {
    pub fn new(kind: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            path: path.into(),
        }
    }
}

/// Honest terminal status for a subagent run. A child that stops because of
/// hitting its tool-iteration cap is NEVER reported as `Completed`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalStatus {
    Completed,
    IterationCapReached,
    Failed,
    Cancelled,
}

/// Live step/progress telemetry snapshot emitted as a child executes tools.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentProgress {
    pub child_id: ChildId,
    pub parent_session: String,
    pub step: u32,
    pub max_steps: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_line: Option<String>,
    pub elapsed_ms: u64,
}

/// What a child conversation returns when it finishes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChildOutcome {
    pub ok: bool,
    /// Present exactly when `ok` is false (a cancelled child never reaches
    /// this type - cancellation is handled by the runtime).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub final_message: String,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_status: Option<SubagentTerminalStatus>,
    #[serde(default)]
    pub steps_used: u32,
    #[serde(default)]
    pub max_steps: u32,
    #[serde(default)]
    pub elapsed_ms: u64,
}

impl ChildOutcome {
    pub fn success(final_message: impl Into<String>) -> Self {
        Self {
            ok: true,
            error: None,
            final_message: final_message.into(),
            artifacts: Vec::new(),
            terminal_status: Some(SubagentTerminalStatus::Completed),
            steps_used: 0,
            max_steps: 0,
            elapsed_ms: 0,
        }
    }

    pub fn failed(error: impl Into<String>) -> Self {
        let error = error.into();
        Self {
            ok: false,
            error: Some(error),
            final_message: String::new(),
            artifacts: Vec::new(),
            terminal_status: Some(SubagentTerminalStatus::Failed),
            steps_used: 0,
            max_steps: 0,
            elapsed_ms: 0,
        }
    }

    pub fn iteration_cap(error: impl Into<String>, final_message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            final_message: final_message.into(),
            artifacts: Vec::new(),
            terminal_status: Some(SubagentTerminalStatus::IterationCapReached),
            steps_used: 0,
            max_steps: 0,
            elapsed_ms: 0,
        }
    }

    pub fn with_telemetry(mut self, steps_used: u32, max_steps: u32, elapsed_ms: u64) -> Self {
        self.steps_used = steps_used;
        self.max_steps = max_steps;
        self.elapsed_ms = elapsed_ms;
        self
    }

    pub fn with_terminal_status(mut self, status: SubagentTerminalStatus) -> Self {
        self.terminal_status = Some(status);
        self.ok = matches!(status, SubagentTerminalStatus::Completed);
        self
    }

    pub fn resolved_status(&self) -> SubagentTerminalStatus {
        if let Some(status) = self.terminal_status {
            return status;
        }
        if self.ok {
            SubagentTerminalStatus::Completed
        } else if self
            .error
            .as_deref()
            .is_some_and(|e| e.to_ascii_lowercase().contains("iteration cap"))
        {
            SubagentTerminalStatus::IterationCapReached
        } else {
            SubagentTerminalStatus::Failed
        }
    }

    pub fn with_artifacts(mut self, artifacts: Vec<ArtifactRef>) -> Self {
        self.artifacts = artifacts;
        self
    }
}

/// The payload of the one completion event. `parent_session` is explicit:
/// the toast/badge route by it even when the turn that spawned the child is
/// long gone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubagentCompletion {
    pub child_id: ChildId,
    pub parent_session: String,
    pub policy: SubagentPolicy,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub final_message: String,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_status: Option<SubagentTerminalStatus>,
    #[serde(default)]
    pub steps_used: u32,
    #[serde(default)]
    pub max_steps: u32,
    #[serde(default)]
    pub elapsed_ms: u64,
}

impl SubagentCompletion {
    pub fn resolved_status(&self) -> SubagentTerminalStatus {
        if let Some(status) = self.terminal_status {
            return status;
        }
        if self.ok {
            SubagentTerminalStatus::Completed
        } else if self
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

/// The typed event stream. Exactly one `Completed` is emitted per accepted
/// child, and exactly one `Cancelled` per running child that is stopped;
/// `Activity` carries the live transcript mirrored from the child's turn.
/// `ApprovalNeeded` is the §19.3 child-card rail: a child's write/bash or
/// question parks here and is answered through [`SubagentRuntime::decide`](super::SubagentRuntime::decide).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum SubagentEvent {
    Completed(SubagentCompletion),
    ApprovalNeeded(SubagentCard),
    Activity(SubagentActivity),
    Progress(SubagentProgress),
    Cancelled {
        child_id: ChildId,
        parent_session: String,
    },
}

/// One live step of a child conversation. The parent session scopes the view;
/// `child_id` is the stable child session key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubagentActivity {
    pub child_id: ChildId,
    pub parent_session: String,
    pub kind: SubagentActivityKind,
}

impl SubagentActivity {
    pub fn new(
        child_id: impl Into<ChildId>,
        parent_session: impl Into<String>,
        kind: SubagentActivityKind,
    ) -> Self {
        Self {
            child_id: child_id.into(),
            parent_session: parent_session.into(),
            kind,
        }
    }
}

/// The live child transcript vocabulary. `Delta` text is incremental and its
/// `sequence` is monotonic across the child's whole run; `message_id` changes
/// once per assistant output round.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubagentActivityKind {
    Started {
        name: String,
        policy: SubagentPolicy,
        mission: String,
    },
    Delta {
        message_id: String,
        sequence: u64,
        text: String,
    },
    ToolCallStarted {
        call_id: String,
        tool_name: String,
        args_json: String,
    },
    ToolResult {
        call_id: String,
        result_summary: String,
        is_err: bool,
    },
    StateChanged {
        state: SubagentRunState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
    },
}

/// The child's live status line. `AwaitingApproval` mirrors the turn parking
/// on a child card; `Done` is the turn-end state, not the terminal result.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRunState {
    Thinking,
    RunningTool,
    AwaitingApproval,
    Done,
}

/// A child card waiting on the parent session's normal decision rail. The id
/// is the single-use key; `decide` consumes it before forwarding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubagentCard {
    pub child_id: ChildId,
    pub parent_session: String,
    pub approval_id: ApprovalId,
    pub card: ApprovalCard,
}

/// Why steering or answering a child card was refused. Every message is safe
/// to show the parent model.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SubagentControlError {
    #[error("subagent `{0}` is unknown")]
    Unknown(ChildId),
    #[error("subagent `{0}` is not running")]
    NotRunning(ChildId),
    #[error("no matching live subagent approval (stale or already used)")]
    StaleApproval,
    #[error("the subagent turn is no longer live")]
    Closed,
}

/// One spawn request. `parent_turn` is diagnostic only (the session is the
/// cancellation scope); it lets a host audit which turn started a child.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpawnRequest {
    pub child_id: ChildId,
    pub parent_session: String,
    pub policy: SubagentPolicy,
    pub mission: String,
    /// False for an inline ask that the caller joins itself.
    pub background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_turn: Option<String>,
    /// Optional stable name for the transcript; the driver mints one when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional persona/system supplement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    /// Optional seed conversation (Phase 8 passes its per-agent history).
    /// The mission is appended as a user message regardless.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<Vec<crate::types::ChatMessage>>,
}

impl SpawnRequest {
    pub fn new(
        parent_session: impl Into<String>,
        child_id: impl Into<String>,
        policy: SubagentPolicy,
        mission: impl Into<String>,
    ) -> Self {
        Self {
            child_id: child_id.into(),
            parent_session: parent_session.into(),
            policy,
            mission: mission.into(),
            background: true,
            parent_turn: None,
            name: None,
            persona: None,
            conversation: None,
        }
    }

    pub fn background(mut self, background: bool) -> Self {
        self.background = background;
        self
    }

    pub fn parent_turn(mut self, turn: impl Into<String>) -> Self {
        self.parent_turn = Some(turn.into());
        self
    }

    /// Builder-style name.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Builder-style persona.
    pub fn with_persona(mut self, persona: impl Into<String>) -> Self {
        self.persona = Some(persona.into());
        self
    }

    /// Builder-style seed conversation.
    pub fn with_conversation(mut self, conversation: Vec<crate::types::ChatMessage>) -> Self {
        self.conversation = Some(conversation);
        self
    }
}

/// A registered run handle. The id is the dedupe key for completion and the
/// key `wait` accepts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubagentHandle {
    pub child_id: ChildId,
    pub parent_session: String,
    pub policy: SubagentPolicy,
}

impl SubagentHandle {
    pub fn id(&self) -> &str {
        &self.child_id
    }
}

/// The states a child can be in. Cancelled is terminal but produces no
/// result (the UI must never show a cancellation as a completion).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildState {
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl ChildState {
    pub(super) fn terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

/// What `complete` did with the outcome. The bool-returning convenience
/// surface is [`SubagentRuntime::complete`](super::SubagentRuntime::complete); hosts that need to audit
/// duplicate/late deliveries use this.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompletionDisposition {
    /// Stored and one event was emitted.
    Emitted,
    /// The child already had a terminal outcome (dedupe).
    Duplicate,
    /// The child or its parent was cancelled; the result was discarded.
    Discarded,
    /// No child with that id is registered.
    Unknown,
}

impl CompletionDisposition {
    pub fn emitted(self) -> bool {
        matches!(self, Self::Emitted)
    }
}

/// A spawn refused up front: duplicate id or an empty id/mission.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SpawnError {
    #[error("subagent id is empty")]
    EmptyId,
    #[error("subagent `{0}` already exists")]
    Duplicate(ChildId),
    #[error("subagent mission is empty")]
    EmptyMission,
    #[error("no tokio runtime is running for background subagent work")]
    NoRuntime,
    #[error("the parent turn has been cancelled")]
    Cancelled,
}

/// The `wait` answer. A timeout is not an error: it tells the parent the
/// truth so it can continue or wait again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WaitOutcome {
    /// Every requested child reached a terminal result.
    Completed { results: Vec<SubagentCompletion> },
    /// At least one child is still running at the bound.
    Timeout {
        pending: Vec<ChildId>,
        waited_ms: u64,
    },
}

/// Why a `wait` could not answer. Both are model-visible errors.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WaitError {
    #[error("unknown subagent id(s): {0}")]
    UnknownIds(String),
    #[error("wait cancelled: the parent turn is no longer running")]
    Cancelled,
}

/// A cooperative cancellation flag for one parent turn. The host flips it
/// when Stop is pressed; `wait` wakes immediately instead of waiting out its
/// bound. The session-level `cancel_parent` remains authoritative for late
/// results.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    inner: Arc<CancelState>,
}

#[derive(Debug, Default)]
struct CancelState {
    flag: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        if !self
            .inner
            .flag
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.inner.notify.notify_waiters();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.flag.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Resolve when cancelled (immediately when already set).
    pub async fn cancelled(&self) {
        let notified = self.inner.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}
