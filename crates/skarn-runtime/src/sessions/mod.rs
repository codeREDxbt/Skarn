//! Phase Z3 — the agent dock's engine (docs/ui/PHASE_Z_MIGRATION.md).
//!
//! Owns the chat/agent sessions behind the dock: the in-memory transcripts
//! (the bootstrap's `chat` snapshot), the in-flight requests keyed by
//! `RequestId`, the single-use approval slots, and the two relays that turn
//! `skarn-ai`'s event streams into protocol events on `skarn://event`
//! through [`crate::state::EventLog`].
//!
//! The routing vocabulary is the four `FrontendCommand` arms this slice
//! un-stubs:
//! - `SendChat` → [`SessionEngine::send_chat`] → `SkarnClient::stream_chat`
//!   behind a cancel watch; deltas arrive as `ChatDelta`, the terminal as
//!   `ChatCompleted`/`ChatFailed` (a cancelled stop ends *silently* with the
//!   partial bubble finalized into the transcript — a user stop is never an
//!   error, Phase R1's precedent).
//! - `SendAgent` → [`SessionEngine::send_agent`] →
//!   `skarn_ai::spawn_agent_turn` over `ClientChatStream` +
//!   `RouterToolRunner` (the `ToolContext` rooted at the workspace root, so
//!   every tool path is contained, §17.2). The loop's events map to
//!   `ToolCallStarted` / `ToolResult` / `ApprovalNeeded` /
//!   `AgentStateChanged` / `ChatDelta` / `AgentTurnDone`.
//! - `AgentDecision` → [`SessionEngine::agent_decision`] → the parked
//!   approval is validated and consumed (`validate_and_consume_approval`)
//!   *before* the decision is forwarded on the turn's decision channel —
//!   single-use, strictly in Rust. `Stop` needs no pending card and is
//!   forwarded regardless (§17.4: the Stop button is live for the whole
//!   turn).
//! - `StopChat` routes to either kind: a chat's cancel watch flips (the
//!   request future is dropped, the SSE connection closes); an agent turn's
//!   decision channel gets `Stop` (the loop kills bash children through the
//!   router's abort handle). One stop story.
//!
//! Invariants (the Z3 brief's gate list):
//! - approval ids are consumed exactly once, on the matching decision only;
//! - the API key never crosses into an event (every error string that could
//!   carry it is redacted at the seam);
//! - one in-flight request per session (`session_busy` otherwise);
//! - every event rides the shared monotonic sequence (the `EventLog`).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use skarn_ai::{
    AgentSessionMode, AgentSessionState, AgentSessionStore, AgentSummary, AgentTurnState,
    ApprovalCard, ChatEvent, ChatMessage, ChatReceipt, ChatRequest, CompactionConfig,
    CompactionError, Model, ModelCategory, ParkedCard, RouterToolRunner, ToolCapability,
    ToolContext, ToolProbeOutcome, ToolRunner, ToolSpec, ToolSupportStatus, TranscriptEntry,
    TranscriptImageAttachment, TurnCaps, TurnInput,
};
use skarn_core::SkarnError;
use skarn_decision::{
    ActionClass, CheckpointError, DecisionCancelToken, DecisionOrchestrator, DecisionPhase,
    DecisionProvider, DecisionProviderPreference, DecisionTelemetryRecord, DecisionTelemetrySink,
    DevMockLayaRuntimeAdapter, ExecutionTier, GrantDecision, LayaInstallProfile, PermissionMode,
    RiskLevel, RuleScope, RulesBoundaryPolicy, RulesLoader, ScopedGrantEntry, ScopedPolicyStore,
    TurnCheckpointManifest, TurnCheckpointStore, WorkspaceStateReader,
};
use skarn_protocol::{
    validate_and_consume_approval, ActionClassDto, AgentCompactionFailedDto, AgentModeDto,
    AgentParkSummaryDto, AgentPhase, AgentSessionSummaryDto, AgentStateDto, AgentTurnDoneDto,
    ApprovalDto, ApprovalId, ApprovalNeededDto, AttachmentKindDto, CandidateProbabilityDto,
    ChatCompletedDto, ChatDeltaDto, ChatFailedDto, ChatRequestDto, ChatStateDto, ConnectionStatus,
    ContextMentionDto, ContextWindowUsageDto, DecisionDto, DecisionEvidenceSummaryDto,
    DecisionPhaseDto, DecisionPromptDto, DecisionProviderKindDto, DecisionTraceDto,
    DecisionValidationErrorDto, ExecutionTierDto, FrontendEvent, GrantDecisionDto, MessageDto,
    MessageId, MessageImageAttachmentDto, MessageRole, ModelCategoryDto, ModelDto,
    ModelHandoffEventDto, ModelHandoffModeDto, ModelsDto, PlanApprovalDto, PlanPhaseDto,
    PlanStateDto, PlaneDescriptor, PlaneId, ProtocolErrorDto, QuestionCountdownUpdatedDto,
    QuestionPromptOptionDto, QuestionTimeoutDto, ReasoningCapabilityDto, ReasoningKindDto,
    RequestId, RiskLevelDto, RuleScopeDto, RuleSourceDto, RulesLoadedDto, ScopedGrantDto,
    ScopedGrantsChangedDto, SessionDto, SessionId, SessionModelHandedOffDto, SkarnStatusDto,
    SubagentActivityDto, SubagentArtifactDto, SubagentCancelledDto, SubagentCompletedDto,
    SubagentPolicyDto, SubagentRunState, SubagentTerminalStatus, TaskMutationOp, ToastDto,
    ToastSeverity, TodoDto, TodoStatusDto, TodosDto, ToolCallStartedDto, ToolCapabilityDto,
    ToolResultDto, ToolSupportStatusDto, TurnCheckpointFileDto, TurnCheckpointSummaryDto, TurnId,
    UndoConflictDto, WorkflowApprovalDto,
};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::plane::{
    PlaneApprovalRequest, PlaneCancelRequest, PlaneRegistry, PlaneResolution, PlaneTurnRequest,
};
use crate::state::{workspace_id_for, EventLog};
use crate::workspace::{DesktopWorkspaceReader, LiveTrustState, Workspace};
use skarn_protocol::{
    AgentQueueChangedDto, AgentQueueItemDto, AgentQueueStatusDto, AgentSessionLiveDto,
    AgentSessionRenamedDto,
};

mod agent_relay;
mod approvals;
mod catalog;
mod chat_relay;
mod decision_setup;
mod dto_mapping;
mod keys_and_cache;
mod lifecycle_and_models;
mod message_edits;
mod model_config;
mod model_handoff;
mod native_turn;
mod persistence;
mod planes;
mod prompt;
mod redact_errors;
mod rules_and_storage;
mod send_and_queue;
mod session_store;
mod snapshots;
mod subagent_relay;
mod title;
mod turn_control;
mod worktrees_and_tasks;

#[cfg(test)]
mod tests;

use agent_relay::agent_relay;
use catalog::model_unavailable_error;
pub(crate) use catalog::{
    bare_model_with_policy, discovery_error_message, ensure_tool_capability_ready, model_dto,
};
pub use catalog::{
    discovery_protocol_error, empty_catalog_protocol_error, reconcile_catalog_active_model,
};
use chat_relay::{chat_relay, ChatRelayCtx};
use dto_mapping::{
    action_class_from_dto, approval_body, approval_plan, approval_prompt, checkpoint_summary_dto,
    decision_trace_dto, estimate_system_and_tools_breakdown, fallback_tool_name,
    grant_decision_from_dto, manifest_for, map_decision, map_state, pending_card_classification,
    permission_mode_from_dto, plan_approval_dto, plan_phase_dto, rule_source_dto, scoped_grant_dto,
    subagent_activity_dto, subagent_completed_dto, todo_dto, todo_status_from_dto,
};
pub use keys_and_cache::{ApiKeySource, ToolCapabilityCache};
pub(crate) use keys_and_cache::{CachedCapabilityEntry, DecisionKeyStore};
use lifecycle_and_models::{extract_partial_tool_history, AgentRelayCtx};
use persistence::{
    fresh_message_id, fresh_turn_id, handoff_event_dto, message_entry, mode_from_disk,
    persist_mode, plan_draft_from_disk, protocol_error_from_session_info,
    session_persistence_error, session_state, stored_message, stored_transcript_with_store,
    workspace_isolation_to_dto,
};
use prompt::{
    agent_tool_settings, begin_turn, clear_session_turn_state, conversation_tail_for_turn,
    conversation_tail_slice, has_file_attachments, has_image_attachments, is_loopback_base_url,
    push_message, stored_message_to_chat, system_prompt_for_scope_with_mentions,
    truncate_for_retry, validate_attachments, HandoffTransition,
};
#[cfg(test)]
use prompt::{local_utc_offset_minutes, system_prompt};
#[cfg(test)]
use redact_errors::redact_card;
pub use redact_errors::status_changed_with_error;
pub(crate) use redact_errors::to_protocol_error;
use redact_errors::{
    no_model_selected, no_workspace, not_a_user_message, redact, redact_card_with_keys,
    redact_json_text, scrub_serializable, session_busy, stale_session, status_changed,
    unknown_message, unknown_session,
};
pub(crate) use send_and_queue::{idempotency_conflict, QueueMutation};
use subagent_relay::{
    is_message_boundary, redact_with_keys, subagent_relay, DesktopSubagentBackend,
    SubagentDeltaBuffer, SubagentRelayCtx,
};
use title::title_from;
pub use title::{
    derive_session_title, is_placeholder_session_title, should_auto_retitle, DEFAULT_SESSION_TITLE,
};
pub use turn_control::QueuedSteeringNote;
use turn_control::SteeringChatStream;

/// The read-only half of the §17.1 manifest — `explore` mode arms exactly
/// these (the model cannot request a side effect). Phase 9b's todo tools
/// are session state, not workspace writes, so they stay available.
const EXPLORE_TOOLS: [&str; 12] = [
    "read_file",
    "list_dir",
    "fuzzy_find",
    "search_files",
    "web_search",
    "web_fetch",
    "todo_read",
    "todo_write",
    "manage_todo",
    "wait",
    "enter_plan_mode",
    "exit_plan_mode",
];

/// Full presentation history is retained; request prompts remain independently bounded.
/// How many trailing transcript messages ride each request (the egui
/// restore's 20-turn precedent keeps prompts bounded without a settings
/// field).
const REQUEST_HISTORY_MESSAGES: usize = 20;

/// Everything the engine needs from the loaded settings, extracted once at
/// construction (base URL and the `agent.*` caps are not editable through
/// the web shell in Z3).
pub(crate) struct EngineConfig {
    pub base_url: String,
    pub active_model: Option<String>,
    pub agent: skarn_settings::AgentSettings,
    pub key_source: ApiKeySource,
}

/// One in-flight request. Registered synchronously in `dispatch` (so the
/// busy/approval guards are race-free) and removed by the relay at its
/// terminal event.
enum ActiveRequest {
    Chat {
        session_id: SessionId,
        turn_id: TurnId,
        cancel: watch::Sender<bool>,
    },
    Agent {
        session_id: SessionId,
        turn_id: TurnId,
        decisions: mpsc::UnboundedSender<skarn_ai::TurnDecision>,
    },
    External {
        session_id: SessionId,
        turn_id: TurnId,
    },
}

impl ActiveRequest {
    fn session_id(&self) -> &SessionId {
        match self {
            Self::Chat { session_id, .. }
            | Self::Agent { session_id, .. }
            | Self::External { session_id, .. } => session_id,
        }
    }
    fn turn_id(&self) -> &TurnId {
        match self {
            Self::Chat { turn_id, .. }
            | Self::Agent { turn_id, .. }
            | Self::External { turn_id, .. } => turn_id,
        }
    }
}

/// One live transcript record waiting for the OS keyring to become readable
/// again. Records are kept in arrival order so the durable transcript never
/// reorders a tool call after the result that answers it.
struct PendingTranscriptRecord {
    store: AgentSessionStore,
    session_id: SessionId,
    entry: TranscriptEntry,
}

/// Why a live tool record did not reach disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranscriptAppend {
    /// The keyring could not be read; the record is queued for retry. The
    /// turn may continue: no durable data was lost.
    Queued,
    /// There is no store, or the append itself failed. The turn must fail
    /// visibly.
    Failed,
}

/// One finalized transcript entry (the streaming half lives in the relay
/// until it lands here at the terminal event).
struct StoredMessage {
    message_id: MessageId,
    role: MessageRole,
    text: String,
    /// How this user message was dispatched, so `RetryMessage` can re-send the
    /// same content through the same path exactly once. Assistant messages
    /// carry `None`.
    retry: Option<RetrySpec>,
    /// Assistant-side tool calls (restored sessions keep the pairing).
    tool_calls: Option<Vec<skarn_ai::ToolCall>>,
    /// The call a tool-result message answers.
    tool_call_id: Option<String>,
    /// Actual wire model id used to generate this message (assistant replies).
    model_id: Option<String>,
    /// Safe user-message image attachments (local preview data URL + metadata).
    images: Vec<MessageImageAttachmentDto>,
    /// Safe user-message `@` context mention badges.
    context_mentions: Vec<ContextMentionDto>,
    ok: bool,
    timestamp: u64,
}

/// The dispatch path a user message took. Capability fields are copied from
/// the original request — a retry must not silently change mode, model, or
/// reasoning depth.
#[derive(Clone)]
enum RetrySpec {
    Chat {
        model_id: Option<String>,
    },
    Agent {
        model_id: Option<String>,
        mode: AgentModeDto,
        reasoning_effort: Option<String>,
        system_instructions: Option<String>,
        temperature: Option<f64>,
    },
}

/// Which stored user message a retry re-dispatches. The send paths truncate
/// the tail and register the new turn under one engine lock, so a concurrent
/// send cannot slip between the truncation and the dispatch.
#[derive(Clone)]
pub(crate) struct RetryTarget {
    session_id: SessionId,
    message_id: MessageId,
}

struct ChatSession {
    title: String,
    messages: Vec<StoredMessage>,
    active_request: Option<RequestId>,
    /// The turn's parked approval (§17.4) — `None` while none is pending.
    /// Consumed exactly once by a matching `AgentDecision`.
    pending_approval: Option<ApprovalDto>,
    /// Dedicated slot for an interactive user question (`ask_user_question`),
    /// completely decoupled from binary `Approve / Deny` tool approvals so
    /// questions and approvals can never race, overwrite, or swallow each other.
    pending_question: Option<ApprovalDto>,
    pending_question_card: Option<ApprovalCard>,
    pending_question_tool_name: Option<String>,
    /// Phase 9b: session-scoped plan mode + todos. Shared with the turn's
    /// `ToolContext`, so tool writes land here and the bootstrap hydrates
    /// them after a reload.
    plan_store: skarn_ai::PlanStore,
    /// The parked card itself (needed to persist/restore the resume view).
    pending_card: Option<ApprovalCard>,
    pending_tool_name: Option<String>,
    /// The restored park's underlying card (resume renders it; a decision
    /// expires without reaching any turn).
    restored_park: bool,
    /// Monotonic recency stamp (bootstrap's `active_session_id` = the most
    /// recently touched session).
    last_activity: u64,
    // ---- Phase 9d: durable session fields -----------------------------
    created_at: u64,
    updated_at: u64,
    model: Option<String>,
    mode: AgentModeDto,
    /// Session full access. Deliberately never written to disk (the store
    /// has no field for it) and reset on switch/new/restart.
    auto_approve: bool,
    /// How many `messages` entries have already been appended to the
    /// transcript. Tool-call/tool-result records are appended live and are
    /// not part of this count.
    durable_entries: usize,
    /// `true` for an agent session (persisted under `.skarn/agent-sessions`).
    /// Plain chat sessions stay in memory.
    durable: bool,
    /// The last successful compaction cursor (full transcript stays on disk).
    compaction: skarn_ai::CompactionCursor,
    queue: Vec<AgentQueueItemDto>,
    queue_paused: bool,
    branch_name: Option<String>,
    pinned: bool,
    reasoning_effort: Option<String>,
    last_error: Option<ProtocolErrorDto>,
    /// Pass H1: Owning project folder (`None` = No Project / Scratch chat).
    project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    project_name: Option<String>,
    /// Pass H1: Durable model handoff events recorded on this session.
    handoff_events: Vec<skarn_ai::ModelHandoffEvent>,
    /// Pass H1: Wire-level handoff boundary queued to be injected before the next user turn.
    pending_handoff: Option<PendingModelHandoff>,
    /// Pass H1: Compacted context bridge summary active for subsequent turns.
    handoff_bridge_summary: Option<String>,
    /// Pass H1: Number of transcript messages superseded by `handoff_bridge_summary`.
    handoff_bridge_after_len: usize,
    /// Monotonic revision bumped on handoff-relevant mutations so lock-free
    /// summary/network I/O can revalidate before applying updates.
    revision: u64,
    /// Latest provider token usage observed on the session's most recent turn.
    latest_usage: Option<skarn_ai::LatestRoundUsage>,
    /// `true` once the user explicitly renamed this session (auto-titling must never overwrite it).
    title_is_custom: bool,
    /// Execution plane assigned to this session (defaults to `native_skarn`).
    plane_id: PlaneId,
    /// Workspace isolation mode (`Direct` by default, `Worktree` when isolated).
    workspace_isolation: skarn_protocol::WorkspaceIsolation,
    /// Linked Git worktree path when `workspace_isolation == Worktree`.
    worktree_path: Option<PathBuf>,
    /// Branch checked out in the session's managed worktree.
    worktree_branch: Option<String>,
    /// Main repository root from which the session's worktree was branched.
    base_repo_root: Option<PathBuf>,
    /// Update 5: mid-flight steering notes queued while an agent turn is active.
    /// Drained cleanly before the agent's next LLM/tool round via `SteeringChatStream`.
    steering_queue: Arc<Mutex<Vec<QueuedSteeringNote>>>,
}

#[derive(Clone, Debug)]
struct PendingModelHandoff {
    from_model_id: String,
    to_model_id: String,
    summary: Option<String>,
}

impl ChatSession {
    fn new(title: String, now: u64) -> Self {
        Self {
            title,
            messages: Vec::new(),
            active_request: None,
            pending_approval: None,
            pending_question: None,
            pending_question_card: None,
            pending_question_tool_name: None,
            pending_card: None,
            pending_tool_name: None,
            restored_park: false,
            last_activity: now,
            created_at: now,
            updated_at: now,
            model: None,
            mode: AgentModeDto::Review,
            plan_store: skarn_ai::new_store(),
            auto_approve: false,
            durable_entries: 0,
            durable: false,
            compaction: skarn_ai::CompactionCursor::default(),
            queue: Vec::new(),
            queue_paused: false,
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            pending_handoff: None,
            handoff_bridge_summary: None,
            handoff_bridge_after_len: 0,
            revision: 0,
            latest_usage: None,
            title_is_custom: false,
            plane_id: PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            steering_queue: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

/// §19.3: one child card's routing facts. The runtime owns the single-use
/// decision slot; this record lets the engine refuse a stale session or the
/// wrong card type before forwarding.
#[derive(Clone)]
struct SubagentCardRoute {
    request_id: RequestId,
    session_id: SessionId,
    is_question: bool,
    child_id: String,
}

struct EngineInner {
    connection_generation: u64,
    base_url: String,
    active_model: Option<String>,
    sessions: BTreeMap<SessionId, ChatSession>,
    active: BTreeMap<RequestId, ActiveRequest>,
    models: Vec<Model>,
    provider_models: BTreeMap<String, skarn_settings::ProviderHarnessConfig>,
    connection: ConnectionStatus,
    last_connection_error: Option<String>,
    activity_counter: u64,
    /// The session the user explicitly selected (new/switch/send). While a
    /// turn is live, `chat_state` prefers that turn's session so the frontend
    /// always routes events to the stream it can see.
    active_session: Option<SessionId>,
}

pub(crate) type SyncGrantsHook = Arc<dyn Fn(&[ScopedGrantEntry]) + Send + Sync>;

/// The Z3 session engine. Every mutation locks [`EngineInner`] briefly on
/// the calling thread — never across an await (the relays only call the
/// `finish_*`/`set_*` seams between awaits).
pub struct SessionEngine {
    inner: Mutex<EngineInner>,
    /// Serializes dispatch, queue claims, and decisions without holding the model lock over I/O.
    operations: Mutex<()>,
    accepted_sends: Mutex<BTreeMap<RequestId, serde_json::Value>>,
    accepted_decisions: Mutex<BTreeMap<ApprovalId, serde_json::Value>>,
    /// Serialize metadata writes, deletion, and ordered retries across root changes.
    metadata_io: Mutex<VecDeque<PendingTranscriptRecord>>,
    pub(crate) action_operations: Mutex<()>,
    pub(crate) action_results:
        Mutex<BTreeMap<RequestId, (serde_json::Value, skarn_protocol::CommandResultDto)>>,
    config: EngineConfig,
    tool_capability_cache: Arc<ToolCapabilityCache>,
    /// Phase 9e: the session-scoped background subagent runtime. It
    /// outlives individual turns, so a child started by one turn can finish
    /// while the user edits in another. The `wait` tool reads it through
    /// `ToolContext`.
    subagents: skarn_ai::SubagentRuntime,
    /// §19.3: the one relay receiver for the runtime's completion and card
    /// events. Taken by the first agent turn; the relay then lives for the
    /// engine's lifetime so a child may finish while the user edits.
    subagent_events: Mutex<Option<mpsc::Receiver<skarn_ai::SubagentEvent>>>,
    /// Child cards waiting on the parent's decision rail. The runtime owns the
    /// single-use decision slot; this map only validates request/session/card
    /// type before forwarding.
    subagent_cards: Mutex<BTreeMap<ApprovalId, SubagentCardRoute>>,
    /// Keys captured by child backends, including keys rotated before activity arrives.
    subagent_redaction_keys: Mutex<Vec<String>>,
    /// Steering notes left unconsumed when a turn finished, errored, or was
    /// cancelled, preserved so the frontend can promote them into the Follow-Up
    /// Queue instead of silently dropping them.
    unconsumed_steering: Mutex<HashMap<SessionId, Vec<QueuedSteeringNote>>>,
    /// The agent tools' root. The Z3 shell has no folder picker (that lands
    /// in Z4 with the workbench), so `SKARN_WORKSPACE_ROOT` (or legacy `SELORA_WORKSPACE_ROOT`) is the one way // skarn-v1-migration-compat
    /// to point the tools at a real tree today; without it `SendAgent`
    /// answers the typed `no_workspace` error.
    workspace_root: Mutex<Option<PathBuf>>,
    /// Stage 3: live trust and privacy state shared with `DesktopState` & `WorkspaceStateReader`.
    trust: Arc<LiveTrustState>,
    /// Stage 3: desktop workspace reference for live buffer snapshots and post-mutation refreshes.
    workspace: Mutex<Option<Arc<Mutex<Option<Workspace>>>>>,
    refresh_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    sync_grants_hook: Mutex<Option<SyncGrantsHook>>,
    scoped_policy: Arc<Mutex<ScopedPolicyStore>>,
    app_data_dir: Mutex<PathBuf>,
    allow_scratch_store: AtomicBool,
    checkpoint_store: Mutex<Arc<TurnCheckpointStore>>,
    turn_checkpoints: Mutex<Vec<TurnCheckpointSummaryDto>>,
    active_cancel_tokens: Mutex<BTreeMap<RequestId, DecisionCancelToken>>,
    live_permission_mode: Arc<std::sync::atomic::AtomicU8>,
    question_timeouts: Mutex<BTreeMap<ApprovalId, QuestionTimeoutDto>>,
    rules_state: Mutex<(Vec<RuleSourceDto>, String, Option<String>)>,
    decision_settings: Mutex<skarn_settings::DecisionProviderSettings>,
    workspace_provider_order: Mutex<Option<Vec<String>>>,
    decision_keys: DecisionKeyStore,
    telemetry_sink: Mutex<Arc<DecisionTelemetrySink>>,
    /// Registry of pluggable execution planes (`NativeSkarnPlane` + any future CLI/ACP planes).
    planes: PlaneRegistry,
}
