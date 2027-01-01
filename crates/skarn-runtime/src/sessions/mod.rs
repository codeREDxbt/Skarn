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

use std::collections::{BTreeMap, HashMap};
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

mod catalog;
mod chat_relay;
mod dto_mapping;
mod keys_and_cache;
mod model_config;
mod model_handoff;
mod persistence;
mod planes;
mod prompt;
mod redact_errors;
mod rules_and_storage;
mod subagent_relay;
mod title;
mod worktrees_and_tasks;

#[cfg(test)]
mod tests;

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
use subagent_relay::{
    is_message_boundary, redact_with_keys, subagent_relay, DesktopSubagentBackend,
    SubagentDeltaBuffer, SubagentRelayCtx,
};
use title::title_from;
pub use title::{
    derive_session_title, is_placeholder_session_title, should_auto_retitle, DEFAULT_SESSION_TITLE,
};

pub(crate) enum QueueMutation {
    Update(RequestId, Box<skarn_protocol::AgentRequestDto>),
    Remove(RequestId),
    Reorder(Vec<RequestId>),
    Clear,
    Resume,
}

pub(crate) fn idempotency_conflict() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "idempotency_conflict".into(),
        message: "This request identity was already accepted with different content.".into(),
        retryable: false,
        ..Default::default()
    }
}

fn invalid_queue(message: &str) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "invalid_agent_queue".into(),
        message: message.into(),
        retryable: false,
        ..Default::default()
    }
}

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

/// A queued mid-flight steering note attached to a running session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueuedSteeringNote {
    pub id: String,
    pub text: String,
}

/// Wraps any `skarn_ai::ChatStream` and injects queued mid-flight steering notes
/// as a user message immediately before the next round starts.
struct SteeringChatStream<C> {
    inner: C,
    queue: Arc<Mutex<Vec<QueuedSteeringNote>>>,
}

impl<C> SteeringChatStream<C> {
    fn new(inner: C, queue: Arc<Mutex<Vec<QueuedSteeringNote>>>) -> Self {
        Self { inner, queue }
    }

    fn drain_into_request(&self, request: &mut skarn_ai::ChatRequest) -> usize {
        let notes = {
            let mut guard = self.queue.lock().unwrap_or_else(|p| p.into_inner());
            if guard.is_empty() {
                return 0;
            }
            std::mem::take(&mut *guard)
        };
        let count = notes.len();
        let body = if count == 1 {
            notes[0].text.clone()
        } else {
            notes
                .iter()
                .enumerate()
                .map(|(idx, n)| format!("{}. {}", idx + 1, n.text))
                .collect::<Vec<_>>()
                .join("\n")
        };
        request.messages.push(ChatMessage::user(format!(
            "[Mid-flight steering note from user — incorporate before continuing:]\n{body}"
        )));
        count
    }
}

impl<C: skarn_ai::ChatStream> skarn_ai::ChatStream for SteeringChatStream<C> {
    fn stream_round(
        &mut self,
        mut request: skarn_ai::ChatRequest,
        events: mpsc::UnboundedSender<skarn_ai::ChatEvent>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<skarn_ai::ChatReceipt, skarn_core::SkarnError>>
                + Send
                + '_,
        >,
    > {
        let _ = self.drain_into_request(&mut request);
        self.inner.stream_round(request, events)
    }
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
    metadata_io: Mutex<()>,
    queue_allowed: AtomicBool,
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
    /// Tool records that arrived while the keyring was unavailable. Drained in
    /// arrival order by the next store access; never dropped.
    pending_transcript: Mutex<Vec<PendingTranscriptRecord>>,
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

impl SessionEngine {
    pub(crate) fn new(config: EngineConfig) -> Self {
        let initial_key = config.key_source.get().ok().flatten();
        let decision_keys = DecisionKeyStore::from_api_source(&config.key_source);
        let initial_telemetry = if config.key_source.is_test_override() {
            Arc::new(DecisionTelemetrySink::new_in_memory(256))
        } else if let Some(path) = skarn_decision::telemetry::default_telemetry_jsonl_path() {
            Arc::new(DecisionTelemetrySink::with_jsonl_path(512, path))
        } else {
            Arc::new(DecisionTelemetrySink::new_in_memory(512))
        };
        // Never fabricate models or report Connected before real discovery.
        let initial_connection = ConnectionStatus::Disconnected;
        let initial_models = Vec::new();
        let initial_active_model = config
            .active_model
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let trust = Arc::new(LiveTrustState::new(
            config.agent.workspace_trusted,
            config.agent.local_only,
        ));
        let scoped_store = ScopedPolicyStore::load_persisted(config.agent.scoped_grants.clone());
        let app_data_dir = skarn_settings::Settings::default_path()
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let checkpoint_store = Arc::new(TurnCheckpointStore::new(app_data_dir.join("checkpoints")));

        let tool_capability_cache = Arc::new(ToolCapabilityCache::default());
        if !config.key_source.is_test_override() {
            tool_capability_cache
                .configure_cache_path(Some(app_data_dir.join("tool-capability-cache.json")));
        }

        let planes = PlaneRegistry::with_builtin_planes();
        if !config.key_source.is_test_override() {
            planes.configure_usage_cache_dir(&app_data_dir);
        }

        let runtime = skarn_ai::SubagentRuntime::new();
        let (tx, rx) = mpsc::channel(256);
        runtime.set_event_sink(tx);
        Self {
            operations: Mutex::new(()),
            accepted_sends: Mutex::new(BTreeMap::new()),
            accepted_decisions: Mutex::new(BTreeMap::new()),
            metadata_io: Mutex::new(()),
            queue_allowed: AtomicBool::new(true),
            action_operations: Mutex::new(()),
            action_results: Mutex::new(BTreeMap::new()),
            inner: Mutex::new(EngineInner {
                base_url: config.base_url.clone(),
                active_model: initial_active_model,
                sessions: BTreeMap::new(),
                active: BTreeMap::new(),
                models: initial_models,
                provider_models: BTreeMap::new(),
                connection: initial_connection,
                last_connection_error: None,
                activity_counter: 0,
                active_session: None,
            }),
            config,
            tool_capability_cache,
            workspace_root: Mutex::new(None),
            trust,
            workspace: Mutex::new(None),
            refresh_hook: Mutex::new(None),
            sync_grants_hook: Mutex::new(None),
            scoped_policy: Arc::new(Mutex::new(scoped_store)),
            app_data_dir: Mutex::new(app_data_dir),
            allow_scratch_store: AtomicBool::new(false),
            checkpoint_store: Mutex::new(checkpoint_store),
            turn_checkpoints: Mutex::new(Vec::new()),
            active_cancel_tokens: Mutex::new(BTreeMap::new()),
            live_permission_mode: Arc::new(std::sync::atomic::AtomicU8::new(
                skarn_ai::encode_permission_mode(PermissionMode::Review),
            )),
            question_timeouts: Mutex::new(BTreeMap::new()),
            rules_state: Mutex::new((Vec::new(), String::new(), None)),
            decision_settings: Mutex::new(skarn_settings::DecisionProviderSettings::default()),
            workspace_provider_order: Mutex::new(None),
            decision_keys,
            telemetry_sink: Mutex::new(initial_telemetry),
            subagents: runtime,
            subagent_events: Mutex::new(Some(rx)),
            subagent_cards: Mutex::new(BTreeMap::new()),
            subagent_redaction_keys: Mutex::new(initial_key.into_iter().collect()),
            pending_transcript: Mutex::new(Vec::new()),
            unconsumed_steering: Mutex::new(HashMap::new()),
            planes,
        }
    }

    /// Share `LiveTrustState`, `Workspace`, `app_data_dir`, refresh hook, and
    /// grant persistence callback from `DesktopState`.
    pub(crate) fn configure_desktop(
        &self,
        trust: Arc<LiveTrustState>,
        workspace: Arc<Mutex<Option<Workspace>>>,
        app_data_dir: PathBuf,
        refresh_hook: Arc<dyn Fn() + Send + Sync>,
        sync_grants_hook: SyncGrantsHook,
    ) {
        // Keep the same `Arc<LiveTrustState>`? Replace internal state? Wait:
        // `SessionEngine` holds `trust: Arc<LiveTrustState>`. Wait — if `SessionEngine`
        // uses `trust` initialized in `new`, let's overwrite `self.trust`? No,
        // `trust` is not behind a Mutex unless we either pass `trust` into `EngineConfig`
        // OR expose `engine.trust()`. Look! Even cleaner: `DesktopState` shares
        // `let trust = engine.live_trust()` OR `DesktopState` initializes `trust` from
        // `sessions.live_trust()`! Let's keep both working cleanly: sync initial values
        // into `self.trust` AND expose `pub(crate) fn live_trust(&self) -> Arc<LiveTrustState>`!
        self.trust.set_trusted(trust.is_trusted());
        self.trust.set_global_local_only(trust.global_local_only());
        self.trust
            .set_workspace_local_only(trust.workspace_local_only());
        *self
            .workspace
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(workspace);
        *self
            .refresh_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(refresh_hook);
        *self
            .sync_grants_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sync_grants_hook);
        *self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = app_data_dir.clone();
        self.allow_scratch_store.store(true, Ordering::SeqCst);
        *self
            .checkpoint_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Arc::new(TurnCheckpointStore::new(app_data_dir.join("checkpoints")));
        self.tool_capability_cache
            .configure_cache_path(Some(app_data_dir.join("tool-capability-cache.json")));
        self.planes.configure_usage_cache_dir(&app_data_dir);
        let telemetry_path = app_data_dir.join("telemetry").join("decisions.jsonl");
        let sink = if self.config.key_source.is_test_override() {
            Arc::new(DecisionTelemetrySink::with_jsonl_path(256, telemetry_path))
        } else if let Some(default_path) = skarn_decision::telemetry::default_telemetry_jsonl_path()
        {
            Arc::new(DecisionTelemetrySink::with_jsonl_path(512, default_path))
        } else {
            Arc::new(DecisionTelemetrySink::with_jsonl_path(512, telemetry_path))
        };
        *self
            .telemetry_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = sink;
    }

    pub(crate) fn live_trust(&self) -> Arc<LiveTrustState> {
        Arc::clone(&self.trust)
    }

    pub(crate) fn decision_keys(&self) -> &DecisionKeyStore {
        &self.decision_keys
    }

    pub(crate) fn set_decision_settings(&self, settings: skarn_settings::DecisionProviderSettings) {
        *self
            .decision_settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;
    }

    pub(crate) fn decision_settings(&self) -> skarn_settings::DecisionProviderSettings {
        self.decision_settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn set_workspace_provider_order(&self, order: Option<Vec<String>>) {
        *self
            .workspace_provider_order
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = order;
    }

    pub(crate) fn workspace_provider_order(&self) -> Option<Vec<String>> {
        self.workspace_provider_order
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn telemetry_snapshot(&self) -> Vec<DecisionTelemetryRecord> {
        let sink = self
            .telemetry_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        sink.snapshot()
    }

    pub(crate) fn record_decision_telemetry(&self, trace: &skarn_ai::ToolDecisionTrace) {
        let sink = self
            .telemetry_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let validation_outcome = if trace.validation_errors.is_empty() {
            "passed".to_owned()
        } else {
            "rejected".to_owned()
        };
        let approval_outcome = match trace.phase {
            DecisionPhase::ApprovalPending => "pending",
            DecisionPhase::Executed | DecisionPhase::Verified => "approved_or_auto",
            DecisionPhase::Rejected => "rejected",
            DecisionPhase::Cancelled => "cancelled",
            DecisionPhase::Stale => "stale",
            DecisionPhase::Failed => "failed",
            _ => "none",
        };
        let escalation_outcome = if trace.explanation.hop_count > 1 {
            format!("hop_{}", trace.explanation.hop_count)
        } else if trace.explanation.privacy_blocked_cloud {
            "local_only_blocked".to_owned()
        } else {
            "direct".to_owned()
        };
        let verification_outcome = match trace.phase {
            DecisionPhase::Verified => "verified",
            DecisionPhase::Failed => "failed",
            DecisionPhase::Stale => "stale",
            DecisionPhase::Cancelled => "cancelled",
            DecisionPhase::Rejected => "rejected",
            _ => "pending",
        };
        let record = DecisionTelemetryRecord {
            trace_id: skarn_decision::scrub_secrets(&trace.explanation.trace_id),
            timestamp_ms: skarn_ai::now_millis(),
            provider_id: trace
                .explanation
                .provider_id
                .as_deref()
                .map(skarn_decision::scrub_secrets),
            model_id: trace
                .explanation
                .model_id
                .as_deref()
                .map(skarn_decision::scrub_secrets),
            decision_type: skarn_decision::DecisionType::Action,
            confidence_bucket: trace
                .explanation
                .raw_confidence
                .and_then(skarn_decision::ConfidenceBucket::from_confidence),
            latency_ms: trace.explanation.latency_ms,
            validation_outcome,
            approval_outcome: approval_outcome.to_owned(),
            escalation_outcome,
            verification_outcome: verification_outcome.to_owned(),
            estimated_cost_usd: trace
                .explanation
                .usage
                .map(|u| u.estimated_cost_usd)
                .unwrap_or(0.0),
        };
        sink.record(record);
    }

    pub(crate) fn build_decision_provider_for_test(
        &self,
        kind: DecisionProviderKindDto,
    ) -> Result<Arc<dyn DecisionProvider>, ProtocolErrorDto> {
        let ds = self.decision_settings();
        match kind {
            DecisionProviderKindDto::Laya => {
                Ok(Arc::new(DevMockLayaRuntimeAdapter::new(ds.laya_profile)))
            }
            DecisionProviderKindDto::Jev => {
                let key = self
                    .decision_keys
                    .get(DecisionProviderKindDto::Jev)?
                    .ok_or_else(|| ProtocolErrorDto {
                        code: "missing_decision_provider_key".into(),
                        message: "Jev API key is not configured in the OS keyring.".into(),
                        retryable: false,
                        ..Default::default()
                    })?;
                self.register_subagent_redaction_key(&key);
                if let Err(err) = skarn_ai::validate_decision_endpoint_url(&ds.jev_base_url) {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_config".into(),
                        message: err.to_string(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                Ok(Arc::new(skarn_ai::JevDecisionProvider::new(
                    skarn_ai::JevConfig {
                        base_url: ds.jev_base_url,
                        model: ds.jev_model,
                        api_key: key,
                    },
                )))
            }
            DecisionProviderKindDto::Gemini => {
                let key = self
                    .decision_keys
                    .get(DecisionProviderKindDto::Gemini)?
                    .ok_or_else(|| ProtocolErrorDto {
                        code: "missing_decision_provider_key".into(),
                        message: "Gemini Decisions API key is not configured in the OS keyring."
                            .into(),
                        retryable: false,
                        ..Default::default()
                    })?;
                self.register_subagent_redaction_key(&key);
                if let Err(err) = skarn_ai::validate_decision_endpoint_url(&ds.gemini_base_url) {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_config".into(),
                        message: err.to_string(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                let tier_mode = match ds.gemini_tier_mode {
                    skarn_settings::GeminiTierMode::Free => skarn_ai::GeminiTierMode::Free,
                    skarn_settings::GeminiTierMode::Paid => skarn_ai::GeminiTierMode::Paid,
                };
                Ok(Arc::new(skarn_ai::GeminiDecisionsProvider::new(
                    skarn_ai::GeminiDecisionsConfig {
                        base_url: ds.gemini_base_url,
                        model: ds.gemini_model,
                        api_key: key,
                        tier_mode,
                        free_tier_acknowledged: ds.gemini_free_tier_acknowledged,
                    },
                )))
            }
            DecisionProviderKindDto::Custom => {
                let key = self
                    .decision_keys
                    .get(DecisionProviderKindDto::Custom)?
                    .ok_or_else(|| ProtocolErrorDto {
                        code: "missing_decision_provider_key".into(),
                        message:
                            "Custom decision provider API key is not configured in the OS keyring."
                                .into(),
                        retryable: false,
                        ..Default::default()
                    })?;
                self.register_subagent_redaction_key(&key);
                if let Err(err) = skarn_ai::validate_decision_endpoint_url(&ds.custom_endpoint_url)
                {
                    return Err(ProtocolErrorDto {
                        code: "invalid_decision_provider_config".into(),
                        message: err.to_string(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                let auth_header_mode = match ds.custom_auth_header_mode {
                    skarn_settings::CustomAuthHeaderMode::Bearer => {
                        skarn_ai::CustomAuthHeaderMode::Bearer
                    }
                    skarn_settings::CustomAuthHeaderMode::XApiKey => {
                        skarn_ai::CustomAuthHeaderMode::XApiKey
                    }
                };
                Ok(Arc::new(skarn_ai::CustomDecisionProvider::new(
                    skarn_ai::CustomDecisionConfig {
                        endpoint_url: ds.custom_endpoint_url,
                        model_id: ds.custom_model_id,
                        auth_header_mode,
                        api_key: key,
                    },
                )))
            }
        }
    }

    pub(crate) fn build_decision_orchestrator(&self) -> Arc<DecisionOrchestrator> {
        let ds = self.decision_settings();
        let ws_order = self.workspace_provider_order();
        let local_only = self.trust.effective_local_only();
        let mut providers: Vec<Arc<dyn DecisionProvider>> = Vec::new();
        if ds.laya_enabled && ds.laya_profile != LayaInstallProfile::NotNow {
            providers.push(Arc::new(DevMockLayaRuntimeAdapter::new(ds.laya_profile)));
        }
        if !local_only {
            if ds.jev_enabled {
                if let Ok(p) = self.build_decision_provider_for_test(DecisionProviderKindDto::Jev) {
                    providers.push(p);
                }
            }
            if ds.gemini_enabled {
                if let Ok(p) =
                    self.build_decision_provider_for_test(DecisionProviderKindDto::Gemini)
                {
                    providers.push(p);
                }
            }
            if ds.custom_enabled {
                if let Ok(p) =
                    self.build_decision_provider_for_test(DecisionProviderKindDto::Custom)
                {
                    providers.push(p);
                }
            }
        }
        Arc::new(
            DecisionOrchestrator::new(skarn_decision::CalibrationTable::default(), providers)
                .with_preferences(&DecisionProviderPreference {
                    provider_order: ds.provider_order,
                    workspace_override: ws_order,
                }),
        )
    }

    #[cfg(test)]
    pub(crate) fn set_app_data_dir(&self, dir: PathBuf) {
        *self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = dir.clone();
        self.allow_scratch_store.store(true, Ordering::SeqCst);
        *self
            .checkpoint_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Arc::new(TurnCheckpointStore::new(dir.join("checkpoints")));
        self.tool_capability_cache
            .configure_cache_path(Some(dir.join("tool-capability-cache.json")));
        self.planes.configure_usage_cache_dir(&dir);
        let sink = Arc::new(DecisionTelemetrySink::with_jsonl_path(
            256,
            dir.join("telemetry").join("decisions.jsonl"),
        ));
        *self
            .telemetry_sink
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = sink;
    }

    pub(crate) fn refresh_workspace_buffers(&self) {
        let hook = self
            .refresh_hook
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// Shared atomic handle tracking the live permission mode for running turns
    /// and external execution planes.
    pub(crate) fn live_permission_mode_handle(&self) -> Arc<std::sync::atomic::AtomicU8> {
        Arc::clone(&self.live_permission_mode)
    }

    /// Propagate a validated permission mode change into running turns and the
    /// active session immediately (including mid-turn switches to `Autopilot`).
    pub(crate) fn set_live_permission_mode(&self, mode: AgentModeDto) {
        let perm = permission_mode_from_dto(mode);
        self.live_permission_mode.store(
            skarn_ai::encode_permission_mode(perm),
            std::sync::atomic::Ordering::Release,
        );
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let active_sid = inner.active_session.clone();
        if let Some(sid) = active_sid {
            if let Some(session) = inner.sessions.get_mut(&sid) {
                session.mode = persist_mode(mode);
                session.auto_approve = matches!(mode, AgentModeDto::Autopilot);
            }
        }
    }

    pub(crate) fn revoke_live_trust(&self) {
        self.live_permission_mode.store(
            skarn_ai::encode_permission_mode(PermissionMode::Review),
            std::sync::atomic::Ordering::Release,
        );
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for session in inner.sessions.values_mut() {
                session.auto_approve = false;
                if matches!(session.mode, AgentModeDto::Auto | AgentModeDto::Autopilot) {
                    session.mode = AgentModeDto::Review;
                }
            }
        }
        let tokens: Vec<DecisionCancelToken> = self
            .active_cancel_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        for token in tokens {
            token.cancel();
        }
    }

    /// The resume picker's list (read-only; newest first).
    pub(crate) fn agent_sessions(&self) -> Vec<AgentSessionSummaryDto> {
        let Some(store) = self.store() else {
            return Vec::new();
        };
        store
            .list()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|summary| {
                Some(AgentSessionSummaryDto {
                    session_id: SessionId::new(summary.session_id).ok()?,
                    title: summary.title,
                    updated_at: summary.updated_at,
                    model: summary.model,
                    mode: summary.mode.as_str().to_owned(),
                    pending: summary.pending.map(|pending| AgentParkSummaryDto {
                        kind: pending.kind,
                        summary: pending.summary,
                    }),
                    compacted: summary.compacted,
                    message_count: summary.message_count,
                    created_at: summary.created_at,
                    branch_name: summary.branch_name,
                    pinned: summary.pinned,
                    reasoning_effort: summary.reasoning_effort,
                    project_path: summary.project_path,
                    project_name: summary.project_name,
                    title_is_custom: summary.title_is_custom,
                    plane_id: PlaneId::new(summary.plane_id)
                        .unwrap_or_else(|_| PlaneId::native_skarn()),
                    workspace_isolation: workspace_isolation_to_dto(summary.workspace_isolation),
                    worktree_path: summary.worktree_path,
                    worktree_branch: summary.worktree_branch,
                    base_repo_root: summary.base_repo_root,
                })
            })
            .collect()
    }

    /// Persist one session's new messages, metadata, and todos.
    ///
    /// Appends are incremental (one fsynced record per new message); the
    /// state/todos files are atomic replacements. A failed append leaves the
    /// durable counter unchanged so the next flush retries it.
    fn flush_session(&self, session_id: &SessionId) {
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let Some(store) = self.store() else {
            return;
        };
        // Queued tool records keep their arrival order relative to the message
        // tail; when they cannot land yet, leave the tail in memory too.
        if self.drain_pending_transcript(&store).is_err() {
            return;
        }
        let (start, entries, pending_images, state, todos) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return;
            };
            if !session.durable {
                return;
            }
            let start = session.durable_entries.min(session.messages.len());
            let slice = &session.messages[start..];
            let entries: Vec<TranscriptEntry> = slice.iter().map(message_entry).collect();
            let pending_images: Vec<MessageImageAttachmentDto> = slice
                .iter()
                .flat_map(|msg| msg.images.iter().cloned())
                .collect();
            (
                start,
                entries,
                pending_images,
                session_state(session_id, session),
                skarn_ai::plan::snapshot(&session.plan_store).todos,
            )
        };
        for img in &pending_images {
            let _ = store.save_image_attachment(
                session_id.as_str(),
                &img.id,
                &img.mime_type,
                &img.preview_data_url,
                img.name.clone(),
                img.width,
                img.height,
            );
        }
        let mut appended = 0usize;
        for entry in &entries {
            if store.append(session_id.as_str(), entry).is_err() {
                break;
            }
            appended += 1;
        }
        let _ = store.save_state(&state);
        let _ = store.save_todos(session_id.as_str(), &todos);
        if appended > 0 {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                let end = (start + appended).min(session.messages.len());
                session.durable_entries = end;
            }
        }
    }

    /// Append a live tool-call batch to the transcript (not part of the
    /// in-memory message tail).
    fn record_tool_calls(
        &self,
        session_id: &SessionId,
        calls: Vec<skarn_ai::ToolCall>,
    ) -> Result<(), TranscriptAppend> {
        self.append_transcript(
            session_id,
            TranscriptEntry::ToolCalls {
                id: Uuid::new_v4().to_string(),
                timestamp: skarn_ai::now_millis(),
                calls,
            },
        )
    }

    /// Append one tool result to the transcript.
    fn record_tool_result(
        &self,
        session_id: &SessionId,
        result: &skarn_ai::ToolResult,
    ) -> Result<(), TranscriptAppend> {
        self.append_transcript(
            session_id,
            TranscriptEntry::Tool {
                id: Uuid::new_v4().to_string(),
                timestamp: skarn_ai::now_millis(),
                call_id: result.id.clone(),
                ok: result.ok,
                content: result.content.clone(),
            },
        )
    }

    /// Record a successful compaction cursor. The transcript is not rewritten.
    fn record_compaction(&self, session_id: &SessionId, cursor: skarn_ai::CompactionCursor) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.compaction = cursor;
                session.latest_usage = None;
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.flush_session(session_id);
    }

    /// Switch the dock to a session, restoring it from disk when it is not in
    /// memory. Every session's auto-approve flag is cleared first: trust never
    /// transfers across a switch.
    pub(crate) fn switch_session(&self, session_id: &SessionId) -> Result<(), ProtocolErrorDto> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !inner.sessions.contains_key(session_id) {
            let loaded = self.load_session_from_disk(session_id)?;
            inner.sessions.insert(session_id.clone(), loaded);
        }
        for session in inner.sessions.values_mut() {
            session.auto_approve = false;
        }
        inner.activity_counter += 1;
        let activity = inner.activity_counter;
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.last_activity = activity;
        }
        inner.active_session = Some(session_id.clone());
        Ok(())
    }

    fn current_workspace_branch(&self) -> Option<String> {
        let root = self
            .workspace_root
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()?;
        skarn_git::open_repo(&root)
            .ok()
            .and_then(|repo| repo.current_branch())
    }

    /// Create a fresh session and make it active. Its auto-approve flag is
    /// off by construction.
    #[cfg(test)]
    pub(crate) fn new_session(&self) -> Result<SessionId, ProtocolErrorDto> {
        self.new_session_with_effort(None)
    }

    /// Delete a session. Durable agent sessions also lose their on-disk store,
    /// so a deleted tab cannot be resumed later. A running turn refuses the
    /// delete (the user must stop it first).
    ///
    /// The active session changes only when the deleted session *was* active:
    /// deleting a background tab leaves the user's selection alone. The
    /// replacement is a real session the engine still owns (the most recently
    /// touched one), never a synthesized placeholder.
    #[cfg(test)]
    pub(crate) fn delete_session(&self, session_id: &SessionId) -> Result<(), ProtocolErrorDto> {
        self.delete_session_with_options(session_id, false, false)
    }

    pub(crate) fn delete_session_with_options(
        &self,
        session_id: &SessionId,
        cleanup_worktree: bool,
        force_worktree: bool,
    ) -> Result<(), ProtocolErrorDto> {
        if cleanup_worktree {
            // Run the dirty-worktree guard BEFORE deleting durable session metadata
            // so a refused cleanup leaves the session completely intact.
            self.cleanup_session_worktree(session_id, force_worktree)?;
        }
        let store = self.store();
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let open = inner.sessions.get(session_id);
        if let Some(session) = open {
            if session.active_request.is_some()
                || inner
                    .active
                    .values()
                    .any(|request| request.session_id() == session_id)
            {
                return Err(session_busy());
            }
        }
        let known = open.is_some();
        let closed_plane_id = open.map(|session| session.plane_id.clone());
        let durable = open.is_none_or(|session| session.durable);
        match store.as_ref() {
            Some(store) => {
                // A disk-only durable session is known through its store; a
                // session that exists in neither place is a stale tab.
                if !known && !store.exists(session_id.as_str()) {
                    return Err(unknown_session(session_id));
                }
                if durable {
                    store
                        .delete(session_id.as_str())
                        .map_err(|error| session_persistence_error(&error))?;
                }
            }
            None if !known => return Err(unknown_session(session_id)),
            None => {}
        }
        // A queued retry must not resurrect a deleted session's directory.
        self.pending_transcript
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|record| record.session_id != *session_id);
        inner.sessions.remove(session_id);
        if inner.active_session.as_ref() == Some(session_id) {
            inner.active_session = inner
                .sessions
                .iter()
                .max_by_key(|(_, candidate)| candidate.last_activity)
                .map(|(id, _)| id.clone());
        }
        // Normalize any dangling pointer (a session deleted without an active
        // marker must not keep leaking the old id into the bootstrap).
        if inner
            .active_session
            .as_ref()
            .is_some_and(|id| !inner.sessions.contains_key(id))
        {
            inner.active_session = None;
        }
        drop(inner);
        if let Some(plane_id) = closed_plane_id {
            if let Some(plane) = self.planes.get(&plane_id) {
                plane.close_session(session_id);
            }
        }
        Ok(())
    }

    /// Arm/disarm session full access. The flag is session memory only.
    pub(crate) fn set_auto_approve(
        &self,
        session_id: &SessionId,
        enabled: bool,
    ) -> Result<(), ProtocolErrorDto> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(session) = inner.sessions.get_mut(session_id) else {
            return Err(ProtocolErrorDto {
                code: "session_not_found".into(),
                message: "That agent session is not open.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        session.auto_approve = enabled;
        Ok(())
    }

    /// Mirror the live plan/todo store into the durable session record after
    /// a plan or todo event. Phase 9b's events are the only writer of these
    /// fields, so this is where a reload's plan spine is captured.
    fn sync_plan_store(&self, session_id: &SessionId) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(session) = inner.sessions.get_mut(session_id) else {
                return;
            };
            session.updated_at = skarn_ai::now_millis();
        }
        self.flush_session(session_id);
    }

    /// Restore one session from disk into the in-memory shape.
    fn load_session_from_disk(
        &self,
        session_id: &SessionId,
    ) -> Result<ChatSession, ProtocolErrorDto> {
        let store = self.store().ok_or_else(no_workspace)?;
        let loaded = store
            .load(session_id.as_str())
            .map_err(|error| session_persistence_error(&error))?
            .ok_or_else(|| ProtocolErrorDto {
                code: "session_not_found".into(),
                message: "That agent session does not exist on disk.".into(),
                retryable: false,
                ..Default::default()
            })?;
        let now = skarn_ai::now_millis();
        let mut session = ChatSession::new(loaded.state.title.clone(), now);
        session.created_at = loaded.state.created_at;
        session.updated_at = loaded.state.updated_at;
        session.durable = true;
        session.model = loaded.state.model.clone();
        session.mode = mode_from_disk(loaded.state.mode);
        session.branch_name = loaded.state.branch_name.clone();
        session.pinned = loaded.state.pinned;
        session.reasoning_effort = loaded.state.reasoning_effort.clone();
        session.last_error = loaded
            .state
            .last_error
            .as_ref()
            .map(protocol_error_from_session_info);
        session.project_path = loaded.state.project_path.clone();
        session.project_name = loaded.state.project_name.clone();
        session.handoff_events = loaded.state.handoff_events.clone();
        session.latest_usage = loaded.state.latest_usage;
        session.title_is_custom = loaded.state.title_is_custom;
        session.plane_id =
            PlaneId::new(loaded.state.plane_id.clone()).unwrap_or_else(|_| PlaneId::native_skarn());
        session.workspace_isolation = workspace_isolation_to_dto(loaded.state.workspace_isolation);
        session.worktree_path = loaded.state.worktree_path.as_deref().map(PathBuf::from);
        session.worktree_branch = loaded.state.worktree_branch.clone();
        session.base_repo_root = loaded.state.base_repo_root.as_deref().map(PathBuf::from);
        // Phase 9b's live store hydrates from the durable record: the
        // resume picker must reopen the same plan phase, draft and todos.
        {
            let mut live = skarn_ai::plan::lock(&session.plan_store);
            live.phase = if loaded.state.plan.status == skarn_ai::PlanStatus::Proposed {
                skarn_ai::PlanPhase::Planning
            } else {
                skarn_ai::PlanPhase::Executing
            };
            live.plan = loaded
                .state
                .plan
                .plan
                .as_deref()
                .and_then(plan_draft_from_disk);
            live.todos = loaded.todos.clone();
        }
        session.compaction = loaded.state.compaction;
        session.messages = stored_transcript_with_store(
            Some(&store),
            Some(session_id.as_str()),
            &loaded.transcript.entries,
        );
        session.durable_entries = session.messages.len();
        if !session.title_is_custom && should_auto_retitle(&session.title, false) {
            if let Some(first_user) = session
                .messages
                .iter()
                .find(|m| m.role == MessageRole::User && !m.text.trim().is_empty())
            {
                let derived = derive_session_title(&first_user.text);
                if !derived.is_empty() && !is_placeholder_session_title(&derived) {
                    session.title = derived;
                }
            }
        }
        let mut msg_count_seen = 0usize;
        for entry in &loaded.transcript.entries {
            match entry {
                TranscriptEntry::ModelHandoff { mode, summary, .. } => {
                    if *mode == skarn_ai::ModelHandoffMode::Compacted {
                        if let Some(text) = summary {
                            session.handoff_bridge_summary = Some(text.clone());
                            session.handoff_bridge_after_len = msg_count_seen;
                        }
                    }
                }
                _ => {
                    msg_count_seen += 1;
                }
            }
        }
        // A restored park is shown once. It has no live request, so any
        // decision expires instead of executing (see `agent_decision`).
        if let Some(park) = loaded.state.parks.first() {
            match park {
                ParkedCard::Approval {
                    approval_id,
                    tool_name,
                    card,
                    request_id,
                    turn_id,
                    ..
                } => {
                    if let Ok(approval_id) = ApprovalId::new(approval_id.clone()) {
                        let request_id = request_id
                            .as_deref()
                            .and_then(|id| RequestId::new(id).ok())
                            .unwrap_or_else(|| {
                                RequestId::new(format!("restored-{}", approval_id.as_str()))
                                    .expect("restored request id")
                            });
                        let turn_id = turn_id
                            .as_deref()
                            .and_then(|id| TurnId::new(id).ok())
                            .unwrap_or_else(|| {
                                TurnId::new(format!("restored-{}", approval_id.as_str()))
                                    .expect("restored turn id")
                            });
                        session.pending_approval = Some(ApprovalDto {
                            approval_id: approval_id.clone(),
                            request_id,
                            turn_id,
                            session_id: session_id.clone(),
                            summary: park.summary(),
                            can_approve_all_this_turn: false,
                            plan: approval_plan(card),
                            decision_prompt: approval_prompt(card),
                        });
                        session.pending_card = Some(card.clone());
                        session.pending_tool_name = Some(tool_name.clone());
                        session.restored_park = true;
                    }
                }
                ParkedCard::Question { .. } => {}
            }
        }
        Ok(session)
    }

    /// The bootstrap's `chat` block: every session, the flattened
    /// transcript, the live request/turn ids, the newest parked approval,
    /// and the active session's authoritative todos.
    pub(crate) fn chat_state(&self) -> ChatStateDto {
        let key_available = self
            .config
            .key_source
            .get()
            .map(|key| {
                if let Some(key) = key {
                    self.register_subagent_redaction_key(&key);
                }
            })
            .is_ok();
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let rules_chars = self
            .rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .1
            .chars()
            .count();
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut sessions = Vec::new();
        let mut messages = Vec::new();
        let mut active_session_id = inner
            .active_session
            .clone()
            .filter(|id| inner.sessions.contains_key(id));
        let mut active_request_id = None;
        let mut active_turn_id = None;
        let mut pending_approval = None;
        let mut pending_approvals: Vec<(SessionId, ApprovalDto)> = Vec::new();
        // Recency order (most recent last): `active_session_id` picks the
        // most recently touched session that is still running a request.
        let mut ordered: Vec<(&SessionId, &ChatSession)> = inner.sessions.iter().collect();
        ordered.sort_by_key(|(_, session)| session.last_activity);
        for (session_id, session) in ordered {
            let plan = skarn_ai::plan::snapshot(&session.plan_store);
            sessions.push(SessionDto {
                session_id: session_id.clone(),
                title: if key_available {
                    redact_with_keys(&session.title, &keys)
                } else {
                    "[REDACTED]".into()
                },
                message_ids: session
                    .messages
                    .iter()
                    .map(|message| message.message_id.clone())
                    .collect(),
                active: session.active_request.is_some(),
                plan_phase: plan_phase_dto(plan.phase),
                plan: plan.plan.as_ref().map(|draft| {
                    if key_available {
                        scrub_serializable(plan_approval_dto(draft, ""), &keys)
                    } else {
                        PlanApprovalDto {
                            summary: None,
                            steps: Vec::new(),
                        }
                    }
                }),
                todos: if key_available {
                    plan.todos
                        .iter()
                        .map(|todo| scrub_serializable(todo_dto(todo), &keys))
                        .collect()
                } else {
                    Vec::new()
                },
                created_at: (session.created_at != 0).then_some(session.created_at),
                updated_at: (session.updated_at != 0).then_some(session.updated_at),
                model_id: if key_available {
                    session.model.as_deref().map(|m| redact_with_keys(m, &keys))
                } else {
                    None
                },
                branch_name: if key_available {
                    session
                        .branch_name
                        .as_deref()
                        .map(|b| redact_with_keys(b, &keys))
                } else {
                    None
                },
                pinned: session.pinned,
                reasoning_effort: session.reasoning_effort.clone(),
                last_error: if key_available {
                    session
                        .last_error
                        .as_ref()
                        .map(|err| scrub_serializable(err.clone(), &keys))
                } else {
                    None
                },
                project_path: session.project_path.clone(),
                project_name: session.project_name.clone(),
                handoff_events: if key_available {
                    session
                        .handoff_events
                        .iter()
                        .map(|ev| scrub_serializable(handoff_event_dto(ev), &keys))
                        .collect()
                } else {
                    Vec::new()
                },
                context_usage: if key_available {
                    Some(self.project_session_context_usage_locked(&inner, session, rules_chars))
                } else {
                    None
                },
            });
            for message in &session.messages {
                messages.push(MessageDto {
                    message_id: message.message_id.clone(),
                    session_id: session_id.clone(),
                    role: message.role,
                    text: if key_available {
                        redact_with_keys(&message.text, &keys)
                    } else {
                        "[REDACTED]".into()
                    },
                    model_id: if key_available {
                        message
                            .model_id
                            .as_deref()
                            .map(|m| redact_with_keys(m, &keys))
                    } else {
                        None
                    },
                    images: if key_available {
                        message.images.clone()
                    } else {
                        Vec::new()
                    },
                    context_mentions: if key_available {
                        scrub_serializable(message.context_mentions.clone(), &keys)
                    } else {
                        Vec::new()
                    },
                });
            }
            if let Some(request_id) = &session.active_request {
                if active_session_id.is_none() {
                    active_session_id = Some(session_id.clone());
                }
                if let Some(active) = inner
                    .active
                    .get(request_id)
                    .filter(|_| active_session_id.as_ref() == Some(session_id))
                {
                    active_request_id = Some(request_id.clone());
                    active_turn_id = Some(active.turn_id().clone());
                }
            }
            if let Some(approval) = &session.pending_approval {
                if key_available {
                    pending_approvals.push((
                        session_id.clone(),
                        scrub_serializable(approval.clone(), &keys),
                    ));
                }
            }
            if let Some(question) = &session.pending_question {
                if key_available {
                    pending_approvals.push((
                        session_id.clone(),
                        scrub_serializable(question.clone(), &keys),
                    ));
                }
            }
        }
        // Prefer the active session's park; otherwise the first in recency
        // order (the pre-9d behaviour).
        if let Some(active) = &active_session_id {
            pending_approval = pending_approvals
                .iter()
                .find(|(session, _)| session == active)
                .map(|(_, approval)| approval.clone());
        }
        ChatStateDto {
            sessions,
            messages,
            active_session_id: active_session_id.clone(),
            active_request_id,
            active_turn_id,
            pending_approval,
            pending_approvals: pending_approvals
                .into_iter()
                .map(|(_, approval)| approval)
                .collect(),
            todos: if !key_available {
                Vec::new()
            } else {
                active_session_id
                    .as_ref()
                    .and_then(|id| inner.sessions.get(id))
                    .map(|session| {
                        skarn_ai::plan::snapshot(&session.plan_store)
                            .todos
                            .iter()
                            .map(|todo| scrub_serializable(todo_dto(todo), &keys))
                            .collect()
                    })
                    .unwrap_or_default()
            },
        }
    }

    /// The session the engine currently considers active (new/switch/send).
    pub(crate) fn active_session_id(&self) -> Option<SessionId> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.active_session.clone().or_else(|| {
            inner
                .sessions
                .iter()
                .max_by_key(|(_, session)| session.last_activity)
                .map(|(id, _)| id.clone())
        })
    }

    pub(crate) fn live_sessions(&self) -> Vec<AgentSessionLiveDto> {
        let rules_chars = self
            .rules_state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .1
            .chars()
            .count();
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner
            .sessions
            .iter()
            .map(|(session_id, session)| {
                let plan = skarn_ai::plan::snapshot(&session.plan_store);
                let active = session
                    .active_request
                    .as_ref()
                    .and_then(|id| inner.active.get(id));
                let mut approvals: Vec<ApprovalNeededDto> = session
                    .pending_approval
                    .as_ref()
                    .map(|approval| {
                        let (path_or_command, diff_or_input, workflow) = session
                            .pending_card
                            .as_ref()
                            .map(approval_body)
                            .unwrap_or_else(|| (approval.summary.clone(), None, None));
                        let (action_class, risk) = session
                            .pending_card
                            .as_ref()
                            .map(|c| pending_card_classification(c, self.trust.is_trusted()))
                            .map(|(c, r)| (Some(c), Some(r)))
                            .unwrap_or((None, None));
                        let question_timeout = self
                            .question_timeouts
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .get(&approval.approval_id)
                            .cloned();
                        let risk_reasons = session
                            .pending_card
                            .as_ref()
                            .map(skarn_ai::card_risk_reasons)
                            .unwrap_or_default();
                        ApprovalNeededDto {
                            request_id: approval.request_id.clone(),
                            session_id: session_id.clone(),
                            turn_id: approval.turn_id.clone(),
                            approval_id: approval.approval_id.clone(),
                            tool_name: session.pending_tool_name.clone().unwrap_or_default(),
                            path_or_command,
                            diff_or_input,
                            workflow,
                            plan: approval.plan.clone(),
                            prompt: approval.decision_prompt.clone(),
                            subagent_id: None,
                            risk,
                            action_class,
                            question_timeout,
                            risk_reasons,
                        }
                    })
                    .into_iter()
                    .collect();
                if let Some(question) = session.pending_question.as_ref() {
                    let (path_or_command, diff_or_input, workflow) = session
                        .pending_question_card
                        .as_ref()
                        .map(approval_body)
                        .unwrap_or_else(|| (question.summary.clone(), None, None));
                    let (action_class, risk) = session
                        .pending_question_card
                        .as_ref()
                        .map(|c| pending_card_classification(c, self.trust.is_trusted()))
                        .map(|(c, r)| (Some(c), Some(r)))
                        .unwrap_or((None, None));
                    let question_timeout = self
                        .question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .get(&question.approval_id)
                        .cloned();
                    let risk_reasons = session
                        .pending_question_card
                        .as_ref()
                        .map(skarn_ai::card_risk_reasons)
                        .unwrap_or_default();
                    approvals.push(ApprovalNeededDto {
                        request_id: question.request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: question.turn_id.clone(),
                        approval_id: question.approval_id.clone(),
                        tool_name: session
                            .pending_question_tool_name
                            .clone()
                            .unwrap_or_else(|| "ask_user_question".into()),
                        path_or_command,
                        diff_or_input,
                        workflow,
                        plan: question.plan.clone(),
                        prompt: question.decision_prompt.clone(),
                        subagent_id: None,
                        risk,
                        action_class,
                        question_timeout,
                        risk_reasons,
                    });
                }
                AgentSessionLiveDto {
                    session_id: session_id.clone(),
                    title: session.title.clone(),
                    created_at: (session.created_at != 0).then_some(session.created_at),
                    updated_at: (session.updated_at != 0).then_some(session.updated_at),
                    model_id: session.model.clone(),
                    mode: session.mode,
                    durable: session.durable,
                    active_request_id: session.active_request.clone(),
                    active_turn_id: active.map(|request| request.turn_id().clone()),
                    state: None,
                    messages: session
                        .messages
                        .iter()
                        .map(|message| MessageDto {
                            message_id: message.message_id.clone(),
                            session_id: session_id.clone(),
                            role: message.role,
                            text: message.text.clone(),
                            model_id: message.model_id.clone(),
                            images: message.images.clone(),
                            context_mentions: message.context_mentions.clone(),
                        })
                        .collect(),
                    timeline: Vec::new(),
                    approvals,
                    plan_phase: plan_phase_dto(plan.phase),
                    plan: plan.plan.as_ref().map(|draft| plan_approval_dto(draft, "")),
                    todos: plan.todos.iter().map(todo_dto).collect(),
                    queue: session.queue.clone(),
                    subagents: Vec::new(),
                    branch_name: session.branch_name.clone(),
                    pinned: session.pinned,
                    reasoning_effort: session.reasoning_effort.clone(),
                    last_error: session.last_error.clone(),
                    project_path: session.project_path.clone(),
                    project_name: session.project_name.clone(),
                    handoff_events: session
                        .handoff_events
                        .iter()
                        .map(handoff_event_dto)
                        .collect(),
                    context_usage: Some(self.project_session_context_usage_locked(
                        &inner,
                        session,
                        rules_chars,
                    )),
                    title_is_custom: session.title_is_custom,
                    plane_id: session.plane_id.clone(),
                    workspace_isolation: session.workspace_isolation,
                    worktree_path: session.worktree_path.as_deref().map(skarn_fs::display_path),
                    worktree_branch: session.worktree_branch.clone(),
                    base_repo_root: session
                        .base_repo_root
                        .as_deref()
                        .map(skarn_fs::display_path),
                    launch_state: None,
                }
            })
            .collect()
    }

    pub(crate) fn redact_live_sessions(&self, sessions: &mut Vec<AgentSessionLiveDto>) {
        if self.config.key_source.get().is_err() {
            for session in sessions {
                session.title = "[REDACTED]".into();
                session.messages.clear();
                session.timeline.clear();
                session.approvals.clear();
                session.plan = None;
                session.todos.clear();
                session.queue.clear();
                session.subagents.clear();
                session.last_error = None;
            }
            return;
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        *sessions = scrub_serializable(sessions.clone(), &keys);
    }

    pub(crate) fn rename_session(
        &self,
        session_id: &SessionId,
        title: String,
    ) -> Result<AgentSessionRenamedDto, ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let _metadata = self.metadata_io.lock().unwrap_or_else(|p| p.into_inner());
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 200 || title.chars().any(char::is_control) {
            return Err(ProtocolErrorDto {
                code: "invalid_session_title".into(),
                message:
                    "A session title must contain 1 to 200 characters without control characters."
                        .into(),
                retryable: false,
                ..Default::default()
            });
        }
        let store = self.store_with_keys().map_err(|_| ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "Credential store unavailable.".into(),
            retryable: true,
            ..Default::default()
        })?;
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let now = skarn_ai::now_millis();
        let durable = inner
            .sessions
            .get(session_id)
            .is_none_or(|session| session.durable);
        if durable {
            let store = store.ok_or_else(no_workspace)?;
            let mut state = if let Some(session) = inner.sessions.get(session_id) {
                session_state(session_id, session)
            } else {
                store
                    .load_state(session_id.as_str())
                    .map_err(|e| session_persistence_error(&e))?
                    .ok_or_else(|| unknown_session(session_id))?
            };
            state.title = title.to_owned();
            state.title_is_custom = true;
            state.updated_at = now;
            store
                .save_state(&state)
                .map_err(|e| session_persistence_error(&e))?;
        } else if !inner.sessions.contains_key(session_id) {
            return Err(unknown_session(session_id));
        }
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.title = title.to_owned();
            session.title_is_custom = true;
            session.updated_at = now;
        }
        let keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Ok(AgentSessionRenamedDto {
            session_id: session_id.clone(),
            title: redact_with_keys(title, &keys),
            updated_at: now,
        })
    }

    // -----------------------------------------------------------------
    // NewSession / SwitchSession
    // -----------------------------------------------------------------

    // -----------------------------------------------------------------
    // RetryMessage
    // -----------------------------------------------------------------

    /// Remove the failed tail (the named user message and everything after
    /// it) and re-dispatch that message's exact content once. The named
    /// message must be an existing user turn with a recorded dispatch path;
    /// a live turn or an unknown/non-user message is refused without
    /// touching the transcript.
    pub(crate) fn retry_message(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        session_id: SessionId,
        message_id: MessageId,
    ) -> Result<RequestId, ProtocolErrorDto> {
        if envelope_session
            .as_ref()
            .is_some_and(|session| session != &session_id)
        {
            return Err(stale_session());
        }
        if self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sessions
            .get(&session_id)
            .is_none_or(|session| session.durable)
        {
            let request_id = RequestId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
            self.retry_durable_message(log, request_id.clone(), session_id, message_id)?;
            return Ok(request_id);
        }
        let (spec, text) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let session = inner
                .sessions
                .get(&session_id)
                .ok_or_else(|| unknown_session(&session_id))?;
            if session.active_request.is_some() {
                return Err(session_busy());
            }
            let message = session
                .messages
                .iter()
                .find(|message| message.message_id == message_id)
                .ok_or_else(|| unknown_message(&message_id))?;
            if message.role != MessageRole::User {
                return Err(not_a_user_message(&message_id));
            }
            let spec = message.retry.clone().ok_or_else(|| ProtocolErrorDto {
                code: "retry_unavailable".into(),
                message: "That message has no recorded dispatch to retry.".into(),
                retryable: false,
                ..Default::default()
            })?;
            (spec, message.text.clone())
        };
        if envelope_session.is_some_and(|session| session != session_id) {
            return Err(stale_session());
        }

        let request_id = RequestId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
        let target = RetryTarget {
            session_id: session_id.clone(),
            message_id,
        };
        match spec {
            RetrySpec::Chat { model_id } => self.send_chat_inner(
                log,
                Some(session_id.clone()),
                request_id.clone(),
                ChatRequestDto {
                    session_id,
                    message: text,
                    model_id,
                },
                Some(target),
            )?,
            RetrySpec::Agent {
                model_id,
                mode,
                reasoning_effort,
                system_instructions,
                temperature,
            } => self.send_agent_inner(
                log,
                Some(session_id.clone()),
                request_id.clone(),
                skarn_protocol::AgentRequestDto {
                    session_id,
                    prompt: text,
                    model_id,
                    mode,
                    reasoning_effort,
                    system_instructions,
                    temperature,
                    editor_context: None,
                    attachments: Vec::new(),
                    context_mentions: Vec::new(),
                },
                Some(target),
            )?,
        }
        Ok(request_id)
    }

    // -----------------------------------------------------------------
    // EditMessage (conversation-only rewind & resend)
    // -----------------------------------------------------------------

    /// Rewind the session to `message_id` (dropping that user message and
    /// every turn after it from the conversation while leaving files on disk
    /// untouched) and immediately re-send the edited prompt.
    pub(crate) fn edit_message(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        session_id: SessionId,
        message_id: MessageId,
        content: String,
        attachments: Vec<skarn_protocol::AttachmentDto>,
    ) -> Result<RequestId, ProtocolErrorDto> {
        if envelope_session
            .as_ref()
            .is_some_and(|session| session != &session_id)
        {
            return Err(stale_session());
        }
        let has_images = attachments
            .iter()
            .any(|a| a.kind == skarn_protocol::AttachmentKindDto::Image);
        if content.trim().is_empty() && attachments.is_empty() && !has_images {
            return Err(ProtocolErrorDto {
                code: "empty_prompt".into(),
                message: "Edited prompt cannot be empty.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        if self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .sessions
            .get(&session_id)
            .is_none_or(|session| session.durable)
        {
            let request_id = RequestId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
            self.edit_durable_message(
                log,
                request_id.clone(),
                session_id,
                message_id,
                content,
                attachments,
            )?;
            return Ok(request_id);
        }
        let (spec, active_plane_id) = {
            let inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let session = inner
                .sessions
                .get(&session_id)
                .ok_or_else(|| unknown_session(&session_id))?;
            if session.active_request.is_some() {
                return Err(session_busy());
            }
            let message = session
                .messages
                .iter()
                .find(|message| message.message_id == message_id)
                .ok_or_else(|| unknown_message(&message_id))?;
            if message.role != MessageRole::User {
                return Err(not_a_user_message(&message_id));
            }
            let spec = message.retry.clone().unwrap_or_else(|| RetrySpec::Agent {
                model_id: session.model.clone(),
                mode: session.mode,
                reasoning_effort: session.reasoning_effort.clone(),
                system_instructions: None,
                temperature: None,
            });
            (spec, session.plane_id.clone())
        };

        let target = RetryTarget {
            session_id: session_id.clone(),
            message_id,
        };
        // Reset any remote CLI/ACP handle and truncate locally before dispatching
        // on external planes (native turns defer truncation inside `send_native_agent_turn`
        // so key/model preflight failures cannot mutate the transcript).
        let deferred_target = if !active_plane_id.is_native_skarn() {
            {
                let mut inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                truncate_for_retry(&mut inner, &target)?;
            }
            if let Some(plane) = self.planes.get(&active_plane_id) {
                plane.close_session(&session_id);
            }
            None
        } else {
            Some(target)
        };

        let request_id = RequestId::new(Uuid::new_v4().to_string()).expect("uuid is valid");
        match spec {
            RetrySpec::Chat { model_id } => self.send_chat_inner(
                log,
                Some(session_id.clone()),
                request_id.clone(),
                ChatRequestDto {
                    session_id,
                    message: content,
                    model_id,
                },
                deferred_target,
            )?,
            RetrySpec::Agent {
                model_id,
                mode,
                reasoning_effort,
                system_instructions,
                temperature,
            } => self.send_agent_inner(
                log,
                Some(session_id.clone()),
                request_id.clone(),
                skarn_protocol::AgentRequestDto {
                    session_id,
                    prompt: content,
                    model_id,
                    mode,
                    reasoning_effort,
                    system_instructions,
                    temperature,
                    editor_context: None,
                    attachments,
                    context_mentions: Vec::new(),
                },
                deferred_target,
            )?,
        }
        Ok(request_id)
    }

    // -----------------------------------------------------------------
    // SendChat
    // -----------------------------------------------------------------

    pub(crate) fn send_chat(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        payload: ChatRequestDto,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        if envelope_session
            .as_ref()
            .is_some_and(|id| id != &payload.session_id)
        {
            return Err(stale_session());
        }
        let identity = serde_json::json!({ "kind": "chat", "request": &payload });
        if self.send_duplicate(&request_id, &identity)? {
            return Ok(());
        }
        self.send_chat_inner(log, envelope_session, request_id.clone(), payload, None)?;
        self.accepted_sends
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, identity);
        Ok(())
    }

    fn send_chat_inner(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        payload: ChatRequestDto,
        retry: Option<RetryTarget>,
    ) -> Result<(), ProtocolErrorDto> {
        if envelope_session.is_some_and(|session| session != payload.session_id) {
            return Err(stale_session());
        }
        let api_key = self.fetch_api_key()?;
        let model = self.resolve_model_for_dispatch(payload.model_id.as_deref())?;
        let model_id = model.id.clone();
        let project_meta = self.current_project_metadata();
        let base_url = self.base_url();

        let (recorded_handoff, conversation) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(target) = &retry {
                truncate_for_retry(&mut inner, target)?;
            }
            let spec = RetrySpec::Chat {
                model_id: payload.model_id.clone(),
            };
            let session = begin_turn(
                &mut inner,
                &request_id,
                &payload.session_id,
                &payload.message,
                Some(spec),
                Vec::new(),
                Vec::new(),
            )?;
            if session.project_path.is_none() && project_meta.0.is_some() {
                session.project_path = project_meta.0;
                session.project_name = project_meta.1;
            }
            let prior_len = session.messages.len().saturating_sub(1);
            let todos_snap = skarn_ai::plan::snapshot(&session.plan_store).todos;
            let transition = self.prepare_session_handoff_in_memory(
                session,
                &base_url,
                &model,
                false,
                prior_len,
                &todos_snap,
            );
            session.model = Some(model_id.clone());
            let mut tail = conversation_tail_for_turn(session);
            if transition.normalize_history {
                skarn_ai::normalize_conversation_for_handoff(&mut tail);
            }
            if let Some(pending) = &transition.wire_notice {
                skarn_ai::inject_handoff_boundary_before_last_user(
                    &mut tail,
                    &pending.from_model_id,
                    &pending.to_model_id,
                    if transition.summary_already_bridged {
                        None
                    } else {
                        pending.summary.as_deref()
                    },
                );
            }
            let turn_id = fresh_turn_id();
            let message_id = fresh_message_id();
            let request = ChatRequest::new(model_id, tail);
            let (cancel_tx, cancel_rx) = watch::channel(false);
            inner.active.insert(
                request_id.clone(),
                ActiveRequest::Chat {
                    session_id: payload.session_id.clone(),
                    turn_id: turn_id.clone(),
                    cancel: cancel_tx,
                },
            );
            (
                transition.recorded_event,
                (turn_id, message_id, request, cancel_rx),
            )
        };
        if let Some(ev) = recorded_handoff {
            self.persist_and_emit_handoff(&log, &payload.session_id, &ev, Some(request_id.clone()));
        }
        let (turn_id, message_id, request, cancel_rx) = conversation;

        crate::async_rt::spawn(chat_relay(ChatRelayCtx {
            log,
            engine: Arc::clone(self),
            request_id,
            session_id: payload.session_id,
            turn_id,
            message_id,
            base_url: self.base_url(),
            api_key,
            request,
            cancel_rx,
        }));
        Ok(())
    }

    // -----------------------------------------------------------------
    // SendAgent
    // -----------------------------------------------------------------

    pub(crate) fn send_agent(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        payload: skarn_protocol::AgentRequestDto,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        if envelope_session
            .as_ref()
            .is_some_and(|id| id != &payload.session_id)
        {
            return Err(stale_session());
        }
        {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if inner
                .sessions
                .get(&payload.session_id)
                .is_some_and(|session| !session.queue.is_empty())
            {
                return Err(session_busy());
            }
        }
        let identity = serde_json::json!({ "kind": "agent", "request": &payload });
        if self.send_duplicate(&request_id, &identity)? {
            return Ok(());
        }
        self.send_agent_inner(log, envelope_session, request_id.clone(), payload, None)?;
        self.accepted_sends
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(request_id, identity);
        Ok(())
    }

    fn send_duplicate(
        &self,
        request_id: &RequestId,
        identity: &serde_json::Value,
    ) -> Result<bool, ProtocolErrorDto> {
        let accepted = self
            .accepted_sends
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        match accepted.get(request_id) {
            Some(previous) if previous == identity => Ok(true),
            Some(_) => Err(idempotency_conflict()),
            None => Ok(false),
        }
    }

    pub(crate) fn queue_agent(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        request: skarn_protocol::AgentRequestDto,
    ) -> Result<(), ProtocolErrorDto> {
        {
            let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
            if envelope_session
                .as_ref()
                .is_some_and(|id| id != &request.session_id)
            {
                return Err(stale_session());
            }
            if request.prompt.trim().is_empty()
                && !has_image_attachments(&request.attachments)
                && !has_file_attachments(&request.attachments)
                && request.context_mentions.is_empty()
            {
                return Err(invalid_queue("A queued prompt cannot be empty."));
            }
            validate_attachments(&request.attachments)?;
            let identity = serde_json::json!({ "kind": "agent", "request": &request });
            if self.send_duplicate(&request_id, &identity)? {
                return Ok(());
            }
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let session = inner
                .sessions
                .get_mut(&request.session_id)
                .ok_or_else(|| unknown_session(&request.session_id))?;
            session.queue.push(AgentQueueItemDto {
                request_id: request_id.clone(),
                request: request.clone(),
                created_at: skarn_ai::now_millis(),
                status: AgentQueueStatusDto::Queued,
                error: None,
            });
            self.accepted_sends
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(request_id, identity);
        }
        self.publish_queue(&log, &request.session_id);
        self.kick_queue(log, &request.session_id);
        Ok(())
    }

    pub(crate) fn mutate_queue(
        &self,
        log: &EventLog,
        session_id: &SessionId,
        mutation: QueueMutation,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let session = inner
            .sessions
            .get_mut(session_id)
            .ok_or_else(|| unknown_session(session_id))?;
        match mutation {
            QueueMutation::Update(id, request) => {
                let request = *request;
                if &request.session_id != session_id
                    || (request.prompt.trim().is_empty()
                        && !has_image_attachments(&request.attachments)
                        && !has_file_attachments(&request.attachments)
                        && request.context_mentions.is_empty())
                {
                    return Err(invalid_queue(
                        "The queued prompt must target its existing session and contain text.",
                    ));
                }
                validate_attachments(&request.attachments)?;
                let item = session
                    .queue
                    .iter_mut()
                    .find(|item| item.request_id == id)
                    .ok_or_else(|| invalid_queue("That queued request does not exist."))?;
                item.request = request;
                item.status = AgentQueueStatusDto::Queued;
                item.error = None;
                self.accepted_sends
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(
                        id,
                        serde_json::json!({ "kind": "agent", "request": &item.request }),
                    );
            }
            QueueMutation::Remove(id) => {
                if !session.queue.iter().any(|item| item.request_id == id) {
                    return Err(invalid_queue("That queued request does not exist."));
                }
                session.queue.retain(|item| item.request_id != id);
            }
            QueueMutation::Reorder(ids) => {
                let unique: std::collections::BTreeSet<_> = ids.iter().collect();
                if ids.len() != session.queue.len()
                    || unique.len() != ids.len()
                    || ids
                        .iter()
                        .any(|id| !session.queue.iter().any(|item| &item.request_id == id))
                {
                    return Err(invalid_queue(
                        "Queue order must be an exact permutation of queued request IDs.",
                    ));
                }
                session.queue.sort_by_key(|item| {
                    ids.iter()
                        .position(|id| id == &item.request_id)
                        .expect("validated queue ID")
                });
            }
            QueueMutation::Clear => session.queue.clear(),
            QueueMutation::Resume => {
                session.queue_paused = false;
                if let Some(item) = session.queue.first_mut() {
                    item.status = AgentQueueStatusDto::Queued;
                    item.error = None;
                }
            }
        }
        drop(inner);
        self.publish_queue(log, session_id);
        Ok(())
    }

    fn publish_queue(&self, log: &EventLog, session_id: &SessionId) {
        let queue = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sessions
            .get(session_id)
            .map(|session| session.queue.clone());
        if let Some(queue) = queue {
            let keys = self
                .subagent_redaction_keys
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            log.record_session(
                FrontendEvent::AgentQueueChanged(scrub_serializable(
                    AgentQueueChangedDto {
                        session_id: session_id.clone(),
                        queue,
                    },
                    &keys,
                )),
                None,
                session_id.clone(),
            );
        }
    }

    /// Claims and starts at most one head. Terminal relays are the only automatic drain trigger.
    pub(crate) fn kick_queue(self: &Arc<Self>, log: Arc<EventLog>, session_id: &SessionId) {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let item = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = inner.sessions.get_mut(session_id) else {
                return;
            };
            if session.active_request.is_some() || session.queue_paused {
                return;
            }
            let Some(item) = session.queue.first_mut() else {
                return;
            };
            if item.status != AgentQueueStatusDto::Queued {
                return;
            }
            item.status = AgentQueueStatusDto::Starting;
            item.clone()
        };
        self.publish_queue(&log, session_id);
        // Recheck trust at execution, not just enqueue time. Credentials/model are checked by send.
        let result = if !self.queue_allowed.load(Ordering::SeqCst) {
            Err(ProtocolErrorDto {
                code: "workspace_trust_restart_required".into(),
                message:
                    "Workspace trust changed. Restart Skarn before resuming queued agent work."
                        .into(),
                retryable: false,
                ..Default::default()
            })
        } else {
            self.send_agent_inner(
                Arc::clone(&log),
                Some(session_id.clone()),
                item.request_id.clone(),
                item.request,
                None,
            )
        };
        {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                match result {
                    Ok(()) => session
                        .queue
                        .retain(|queued| queued.request_id != item.request_id),
                    Err(error) => {
                        session.queue_paused = true;
                        if let Some(head) = session.queue.first_mut() {
                            head.status = AgentQueueStatusDto::Failed;
                            head.error = Some(error);
                        }
                    }
                }
            }
        }
        self.publish_queue(&log, session_id);
    }

    fn send_agent_inner(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        envelope_session: Option<SessionId>,
        request_id: RequestId,
        payload: skarn_protocol::AgentRequestDto,
        retry: Option<RetryTarget>,
    ) -> Result<(), ProtocolErrorDto> {
        if envelope_session
            .as_ref()
            .is_some_and(|session| session != &payload.session_id)
        {
            return Err(stale_session());
        }
        let requested_plane_id = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .sessions
            .get(&payload.session_id)
            .map(|session| session.plane_id.clone())
            .unwrap_or_else(PlaneId::native_skarn);
        let resolution = self.planes.resolve_for_session(&requested_plane_id)?;
        let resolved_plane_id = resolution.resolved_id.clone();
        let effective_workspace_root =
            self.effective_workspace_root_for_session(&payload.session_id);
        self.planes
            .try_record_active_request(request_id.clone(), resolved_plane_id)?;
        if let Err(err) = resolution.plane.start_turn(
            self,
            PlaneTurnRequest {
                log,
                envelope_session,
                request_id: request_id.clone(),
                payload,
                workspace_root: effective_workspace_root,
                retry,
            },
        ) {
            self.planes.clear_active_request(&request_id);
            return Err(err);
        }
        Ok(())
    }

    pub(crate) fn send_native_agent_turn(
        self: &Arc<Self>,
        request: PlaneTurnRequest,
        is_cold_start: bool,
        warm_sessions: Arc<Mutex<std::collections::BTreeSet<SessionId>>>,
    ) -> Result<(), ProtocolErrorDto> {
        let PlaneTurnRequest {
            log,
            envelope_session,
            request_id,
            payload,
            workspace_root: request_workspace_root,
            retry,
        } = request;
        if envelope_session.is_some_and(|session| session != payload.session_id) {
            return Err(stale_session());
        }
        let validated_images = validate_attachments(&payload.attachments)?;
        let api_key = self.fetch_api_key()?;
        let mut model = self.resolve_model_for_dispatch(payload.model_id.as_deref())?;
        let base_url = self.base_url();
        if !validated_images.is_empty() {
            if self.trust.effective_local_only() && !is_loopback_base_url(&base_url) {
                return Err(ProtocolErrorDto {
                    code: "local_only_blocked".into(),
                    message: "Local-only mode blocks sending images to cloud endpoints. Switch to a local Ollama vision endpoint or disable local-only mode.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            if !model.supports_vision && !skarn_ai::infer_vision_support(&model.id) {
                return Err(ProtocolErrorDto {
                    code: "vision_unsupported".into(),
                    message: "Selected model does not support images — switch to a vision model or remove attachments.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
        }
        let workspace_root_opt = request_workspace_root
            .or_else(|| self.effective_workspace_root_for_session(&payload.session_id));
        let has_workspace = workspace_root_opt.is_some();
        let project_meta = self.current_project_metadata();
        let branch_name = workspace_root_opt
            .as_ref()
            .and_then(|root| skarn_git::open_repo(root).ok())
            .and_then(|repo| repo.current_branch());
        let catalog_snapshot = self.catalog_models();
        let previous_cap = model.tool_capability;
        let check_result = ensure_tool_capability_ready(
            &self.tool_capability_cache,
            &catalog_snapshot,
            &base_url,
            &api_key,
            &mut model,
        );
        if model.tool_capability != previous_cap {
            self.update_catalog_tool_capability(&model.id, model.tool_capability);
        }
        check_result?;
        let rules_dto = match workspace_root_opt.as_ref() {
            Some(root) => self.load_and_cache_rules(root, self.trust.is_trusted()),
            None => self.load_scratch_rules(Some(payload.session_id.clone())),
        };
        let rules_instructions = self
            .rules_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .1
            .clone();
        let app_data_dir_for_skills = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let available_skills = crate::mentions::discover_skills(
            workspace_root_opt.as_deref(),
            Some(&app_data_dir_for_skills),
        );
        let mut redaction_keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if !api_key.trim().is_empty() && !redaction_keys.contains(&api_key) {
            redaction_keys.push(api_key.clone());
        }
        let resolved_mentions = crate::mentions::resolve_context_mentions(
            workspace_root_opt.as_deref(),
            &payload.context_mentions,
            &available_skills,
            &rules_dto.sources,
            has_workspace && self.trust.is_trusted(),
            &redaction_keys,
        )?;
        let turn_id = fresh_turn_id();

        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(target) = &retry {
            truncate_for_retry(&mut inner, target)?;
        }
        let spec = RetrySpec::Agent {
            model_id: payload.model_id.clone(),
            mode: payload.mode,
            reasoning_effort: payload.reasoning_effort.clone(),
            system_instructions: payload.system_instructions.clone(),
            temperature: payload.temperature,
        };
        let message_images: Vec<MessageImageAttachmentDto> = validated_images
            .iter()
            .map(|img| MessageImageAttachmentDto {
                id: format!("img-{}", Uuid::new_v4()),
                name: img.name.clone(),
                mime_type: img.mime_type.clone(),
                width: img.width,
                height: img.height,
                size_bytes: img.decoded_bytes,
                preview_data_url: img.to_data_url(),
            })
            .collect();
        let prior_title_state = inner
            .sessions
            .get(&payload.session_id)
            .map(|s| (s.title.clone(), s.title_is_custom));
        let session = begin_turn(
            &mut inner,
            &request_id,
            &payload.session_id,
            &payload.prompt,
            Some(spec),
            message_images,
            resolved_mentions.badges,
        )?;
        let auto_renamed_state = if prior_title_state
            .as_ref()
            .is_some_and(|(title, is_custom)| {
                !is_custom
                    && should_auto_retitle(title, false)
                    && session.title != *title
                    && !is_placeholder_session_title(&session.title)
            }) {
            Some((
                session.title.clone(),
                session.updated_at,
                session.durable,
                session_state(&payload.session_id, session),
            ))
        } else {
            None
        };
        let prior_len = session.messages.len().saturating_sub(1);
        let open_todos = skarn_ai::plan::snapshot(&session.plan_store).todos;
        let transition = self.prepare_session_handoff_in_memory(
            session,
            &base_url,
            &model,
            false,
            prior_len,
            &open_todos,
        );
        // Mode and model are durable session facts. Autopilot is not: the
        // flag lives only in this `ChatSession` and is reset on switch/new.
        // Hard trust gate: untrusted workspaces can NEVER run Auto or Autopilot.
        let effective_mode = if has_workspace
            && !self.trust.is_trusted()
            && matches!(payload.mode, AgentModeDto::Auto | AgentModeDto::Autopilot)
        {
            AgentModeDto::Review
        } else {
            payload.mode
        };
        session.model = Some(model.id.clone());
        session.mode = persist_mode(effective_mode);
        session.auto_approve = matches!(effective_mode, AgentModeDto::Autopilot);
        session.durable = true;
        session.updated_at = skarn_ai::now_millis();
        if session.project_path.is_none() && project_meta.0.is_some() {
            session.project_path = project_meta.0;
            session.project_name = project_meta.1;
        }
        if session.branch_name.is_none() {
            session.branch_name = branch_name;
        }
        if let Some(ref raw_effort) = payload.reasoning_effort {
            session.reasoning_effort = skarn_ai::normalize_reasoning_effort(raw_effort);
        }
        let effective_effort = payload
            .reasoning_effort
            .as_deref()
            .and_then(skarn_ai::normalize_reasoning_effort)
            .or_else(|| session.reasoning_effort.clone());
        if session.restored_park {
            // A new turn supersedes a restored park: it can never execute.
            session.pending_approval = None;
            session.pending_card = None;
            session.pending_tool_name = None;
            session.pending_question = None;
            session.pending_question_card = None;
            session.pending_question_tool_name = None;
            session.restored_park = false;
        }
        let mut tail = conversation_tail_for_turn(session);
        if transition.normalize_history {
            skarn_ai::normalize_conversation_for_handoff(&mut tail);
        }
        if let Some(pending) = &transition.wire_notice {
            skarn_ai::inject_handoff_boundary_before_last_user(
                &mut tail,
                &pending.from_model_id,
                &pending.to_model_id,
                if transition.summary_already_bridged {
                    None
                } else {
                    pending.summary.as_deref()
                },
            );
        }
        if !validated_images.is_empty() {
            if let Some(last) = tail.last_mut() {
                if last.role == skarn_ai::Role::User {
                    last.images = validated_images;
                }
            }
        }
        let plan_store = session.plan_store.clone();
        let steering_queue = Arc::clone(&session.steering_queue);
        self.subagents.begin_turn(payload.session_id.as_str());
        drop(inner);
        if let Some((new_title, updated_at, durable, mut state_snapshot)) = auto_renamed_state {
            if durable {
                if let Ok(Some(store)) = self.store_with_keys() {
                    state_snapshot.title = new_title.clone();
                    state_snapshot.updated_at = updated_at;
                    let _ = store.save_state(&state_snapshot);
                }
            }
            let redacted_title = redact_with_keys(&new_title, &redaction_keys);
            log.record_session(
                FrontendEvent::AgentSessionRenamed(AgentSessionRenamedDto {
                    session_id: payload.session_id.clone(),
                    title: redacted_title,
                    updated_at,
                }),
                Some(request_id.clone()),
                payload.session_id.clone(),
            );
        }
        if let Some(ev) = transition.recorded_event {
            self.persist_and_emit_handoff(&log, &payload.session_id, &ev, Some(request_id.clone()));
        }
        let perm_mode = permission_mode_from_dto(effective_mode);
        self.live_permission_mode.store(
            skarn_ai::encode_permission_mode(perm_mode),
            std::sync::atomic::Ordering::Release,
        );
        let effective_local_only = self.trust.effective_local_only();
        let _ = RulesBoundaryPolicy::enforce_immutable_frame(
            perm_mode,
            perm_mode,
            RiskLevel::Low,
            RiskLevel::Low,
            effective_local_only,
            effective_local_only,
        );
        let sys_prompt = system_prompt_for_scope_with_mentions(
            &payload,
            workspace_root_opt.as_deref(),
            &rules_instructions,
            &resolved_mentions.prompt_block,
        );
        let mut conversation: Vec<ChatMessage> = vec![ChatMessage::system(sys_prompt)];
        conversation.extend(tail);
        self.flush_session(&payload.session_id);
        log.record_session(
            FrontendEvent::RulesLoaded(rules_dto),
            Some(request_id.clone()),
            payload.session_id.clone(),
        );

        // The turn: 5c's loop over 5a's client and 5b's router, rooted and
        // capped exactly like the egui shell's `spawn_agent` (§17.6).
        let caps = TurnCaps {
            max_tool_iterations: self.config.agent.max_iterations,
            max_turn_secs: self.config.agent.max_turn_secs,
            max_cost_usd: self.config.agent.max_cost_usd,
            ..TurnCaps::spec_defaults(model.context_window.unwrap_or(0))
        };
        let cancel_token = DecisionCancelToken::new();
        let mut input = TurnInput::new(model.clone(), conversation)
            .with_caps(caps.clone())
            .with_manifest(manifest_for(effective_mode))
            .with_permission_mode(perm_mode)
            .with_live_permission_mode(Arc::clone(&self.live_permission_mode))
            .with_question_timeout_secs(skarn_ai::DEFAULT_QUESTION_TIMEOUT_SECS)
            .with_cancel_token(cancel_token.clone())
            .with_compaction(CompactionConfig::default())
            .with_open_todos(open_todos);
        if let Some(temp) = payload.temperature {
            input = input.with_temperature(temp);
        }
        if let Some(ref effort) = effective_effort {
            input = input.with_reasoning_effort(effort.clone());
        }
        let mut tool_settings = agent_tool_settings(&self.config.agent, self.brave_key());
        tool_settings.workspace_trusted = has_workspace && self.trust.is_trusted();
        tool_settings.local_only = effective_local_only;
        // §19.3: a child never inherits the parent's command allowlist or
        // session auto-approve grant: `full` means writes and bash still card
        // in the parent session.
        let child_settings = skarn_ai::AgentToolSettings {
            auto_approve_commands: Vec::new(),
            ..tool_settings.clone()
        };
        self.register_subagent_redaction_key(&api_key);
        let orchestrator = self.build_decision_orchestrator();
        let scratch_root = self
            .app_data_dir
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .join("scratch-workspace");
        let tool_root = workspace_root_opt.clone().unwrap_or(scratch_root);
        let backend: Arc<dyn skarn_ai::SubagentBackend> = Arc::new(DesktopSubagentBackend {
            root: tool_root.clone(),
            has_workspace,
            settings: child_settings,
            base_url: self.base_url(),
            api_key: api_key.clone(),
            orchestrator: Arc::clone(&orchestrator),
        });
        let tool_ctx = if let Some(ref root) = workspace_root_opt {
            let checkpoint_store = self
                .checkpoint_store
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let ws_id = workspace_id_for(root);
            ToolContext::new(root.clone(), tool_settings)
                .with_plan(plan_store)
                .with_subagents(self.subagents.clone(), payload.session_id.as_str())
                .with_subagent_backend(backend, model.clone(), caps.clone())
                .with_permission_mode(perm_mode)
                .with_live_permission_mode(Arc::clone(&self.live_permission_mode))
                .with_workspace_reader(self.workspace_reader_for(root))
                .with_orchestrator(orchestrator)
                .with_scoped_policy(Arc::clone(&self.scoped_policy))
                .with_checkpoint_store(
                    checkpoint_store,
                    ws_id.as_str(),
                    payload.session_id.as_str(),
                    turn_id.as_str(),
                )
                .with_cancel_token(cancel_token.clone())
        } else {
            ToolContext::new(tool_root, tool_settings)
                .with_has_workspace(false)
                .with_plan(plan_store)
                .with_subagents(self.subagents.clone(), payload.session_id.as_str())
                .with_subagent_backend(backend, model.clone(), caps.clone())
                .with_permission_mode(perm_mode)
                .with_live_permission_mode(Arc::clone(&self.live_permission_mode))
                .with_orchestrator(orchestrator)
                .with_scoped_policy(Arc::clone(&self.scoped_policy))
                .with_cancel_token(cancel_token.clone())
        };
        let tools = RouterToolRunner::new(tool_ctx);
        self.active_cancel_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(request_id.clone(), cancel_token);
        let chat = SteeringChatStream::new(
            skarn_ai::ClientChatStream::new(skarn_ai::SkarnClient::new(&self.base_url(), &api_key)),
            steering_queue,
        );
        let (events_tx, events_rx) = mpsc::unbounded_channel::<skarn_ai::AgentEvent>();
        // The loop spawns on tauri's async runtime; the decision sender
        // stays here (parked in the active map) for `AgentDecision`.
        let tokio_handle = crate::async_rt::handle();
        let initial_conv_len = input.conversation.len();
        let (decision_tx, join) =
            skarn_ai::spawn_agent_turn(&tokio_handle, input, chat, tools, events_tx);
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.active.insert(
                request_id.clone(),
                ActiveRequest::Agent {
                    session_id: payload.session_id.clone(),
                    turn_id: turn_id.clone(),
                    decisions: decision_tx,
                },
            );
        }

        self.ensure_subagent_relay(Arc::clone(&log));
        if is_cold_start {
            crate::plane::emit_launch_state(
                &log,
                &payload.session_id,
                &request_id,
                &skarn_protocol::PlaneId::native_skarn(),
                Some(skarn_protocol::PlaneLaunchStage::Connecting),
                skarn_ai::now_millis(),
            );
        }
        crate::async_rt::spawn(agent_relay(AgentRelayCtx {
            log,
            engine: Arc::clone(self),
            request_id,
            session_id: payload.session_id,
            turn_id,
            model_id: model.id,
            api_key,
            events_rx,
            join,
            initial_conv_len,
            is_cold_start,
            warm_sessions,
        }));
        Ok(())
    }

    /// Take the runtime's one event receiver and start the session relay.
    /// Called by the first agent turn; later turns reuse the running relay.
    fn ensure_subagent_relay(self: &Arc<Self>, log: Arc<EventLog>) {
        let receiver = self
            .subagent_events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(events_rx) = receiver else {
            return;
        };
        crate::async_rt::spawn(subagent_relay(SubagentRelayCtx {
            log,
            engine: Arc::clone(self),
            events_rx,
        }));
    }

    /// Phase 9e: start one background child and emit its single typed
    /// completion event. The runtime outlives the parent turn; the relay
    /// only maps the one accepted result onto `skarn://event`. A cancelled
    /// child emits nothing, and a late result is discarded by the runtime.
    ///
    /// The host-facing spawn tool (Phase 9c) calls this seam; keeping the
    /// relay here means every consumer gets the same event contract.
    #[allow(dead_code)]
    /// Cancel a single running subagent without stopping its siblings or parent turn.
    pub fn cancel_subagent(&self, child_id: &str) -> bool {
        self.subagents.cancel_child(child_id)
    }

    #[allow(dead_code)]
    pub(crate) fn spawn_background_subagent<F>(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        request: skarn_ai::SpawnRequest,
        work: F,
    ) -> Result<skarn_ai::SubagentHandle, skarn_ai::SpawnError>
    where
        F: std::future::Future<Output = skarn_ai::ChildOutcome> + Send + 'static,
    {
        let child_id = request.child_id.clone();
        let handle = self.subagents.spawn_background(request, work)?;
        let runtime = self.subagents.clone();
        crate::async_rt::spawn(async move {
            if let Some(completion) = runtime.wait_for_child(&child_id).await {
                let Ok(parent) = SessionId::new(completion.parent_session.clone()) else {
                    return;
                };
                log.record_session(
                    FrontendEvent::SubagentCompleted(subagent_completed_dto(completion)),
                    None,
                    parent,
                );
            }
        });
        Ok(handle)
    }

    // -----------------------------------------------------------------
    // StopChat / AgentDecision
    // -----------------------------------------------------------------

    /// One stop story for both kinds: a chat's cancel watch flips (the
    /// request future is dropped); an agent turn's decision channel gets
    /// `Stop` (the loop kills bash children via the router's abort handle).
    /// Stopping an unknown or finished request is a silent success — the
    /// terminal event already told the frontend how it ended.
    pub(crate) fn session_id_for_request(&self, request_id: &RequestId) -> Option<SessionId> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner
            .active
            .get(request_id)
            .map(|active| active.session_id().clone())
    }

    pub(crate) fn stop_chat(
        &self,
        request_id: &RequestId,
        envelope_session: Option<SessionId>,
    ) -> Result<(), ProtocolErrorDto> {
        let plane_id = self
            .planes
            .plane_for_request(request_id)
            .or_else(|| {
                let inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let owner = inner.active.get(request_id)?.session_id();
                inner.sessions.get(owner).map(|s| s.plane_id.clone())
            })
            .unwrap_or_else(PlaneId::native_skarn);
        let resolution = self.planes.resolve_for_session(&plane_id)?;
        resolution.plane.cancel_turn(
            self,
            PlaneCancelRequest {
                request_id: request_id.clone(),
                envelope_session,
            },
        )
    }

    pub(crate) fn stop_native_chat(
        &self,
        request_id: &RequestId,
        envelope_session: Option<SessionId>,
    ) -> Result<(), ProtocolErrorDto> {
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = inner
            .active
            .get(request_id)
            .map(|active| active.session_id().clone());
        if let Some(owner) = owner.as_ref() {
            if envelope_session
                .as_ref()
                .is_some_and(|session| session != owner)
            {
                return Err(stale_session());
            }
            if let Some(session) = inner.sessions.get_mut(owner) {
                session.queue_paused = true;
                self.capture_and_clear_steering(owner, session);
                // Aborting the turn cleanly cancels any parked interactive question
                // without waiting for the background loop task to drain.
                if let Some(question) = session.pending_question.take() {
                    self.question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&question.approval_id);
                }
                session.pending_question_card = None;
                session.pending_question_tool_name = None;
            }
        }
        if let Some(active) = inner.active.get(request_id) {
            if envelope_session.is_some_and(|session| session != *active.session_id()) {
                return Err(stale_session());
            }
            match active {
                ActiveRequest::Chat { cancel, .. } => {
                    let _ = cancel.send(true);
                }
                ActiveRequest::Agent { decisions, .. } => {
                    // Phase 9e: stopping the parent stops its children. The
                    // runtime drops any result that arrives afterwards.
                    let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
                    self.subagents.cancel_parent(active.session_id().as_str());
                }
                ActiveRequest::External { .. } => {}
            }
        }
        Ok(())
    }

    /// Queue a mid-flight steering note for an active session turn.
    /// Drained cleanly before the agent's next LLM/tool round via `SteeringChatStream`.
    pub fn queue_steering_note(
        &self,
        session_id: &SessionId,
        text: String,
    ) -> Option<QueuedSteeringNote> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        let queue = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let session = inner.sessions.get(session_id)?;
            Arc::clone(&session.steering_queue)
        };
        let note = QueuedSteeringNote {
            id: format!("steer-{}", Uuid::new_v4().simple()),
            text: trimmed.to_string(),
        };
        queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(note.clone());
        Some(note)
    }

    /// Remove a queued mid-flight steering note before it is injected into the next round.
    pub fn cancel_steering_note(&self, session_id: &SessionId, note_id: &str) -> bool {
        let queue = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return false;
            };
            Arc::clone(&session.steering_queue)
        };
        let mut guard = queue.lock().unwrap_or_else(|p| p.into_inner());
        let before = guard.len();
        guard.retain(|n| n.id != note_id);
        guard.len() != before
    }

    /// Return the currently queued (not yet consumed) steering notes for `session_id`.
    pub fn queued_steering_notes(&self, session_id: &SessionId) -> Vec<QueuedSteeringNote> {
        let queue = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return Vec::new();
            };
            Arc::clone(&session.steering_queue)
        };
        let guard = queue.lock().unwrap_or_else(|p| p.into_inner());
        guard.clone()
    }

    /// Return `true` only when `session_id` has an active turn on a steer-capable
    /// plane and is not currently parked on an approval or interactive question.
    pub fn can_steer_session(&self, session_id: &SessionId) -> bool {
        let (has_active, is_parked, plane_id) = {
            let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let Some(session) = inner.sessions.get(session_id) else {
                return false;
            };
            (
                session.active_request.is_some(),
                session.pending_approval.is_some() || session.pending_question.is_some(),
                session.plane_id.clone(),
            )
        };
        if !has_active || is_parked {
            return false;
        }
        self.planes
            .resolve_for_session(&plane_id)
            .is_ok_and(|res| res.plane.descriptor().capabilities.steering)
    }

    /// Drain any steering notes left unconsumed when the previous turn ended,
    /// errored, or was cancelled so the UI can preserve them in the Follow-Up Queue.
    pub fn take_unconsumed_steering_notes(
        &self,
        session_id: &SessionId,
    ) -> Vec<QueuedSteeringNote> {
        self.unconsumed_steering
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(session_id)
            .unwrap_or_default()
    }

    /// Pause automatic queue dispatch for `session_id` (used on error/cancel).
    pub(crate) fn pause_queue(&self, session_id: &SessionId) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.queue_paused = true;
        }
    }

    fn capture_and_clear_steering(&self, session_id: &SessionId, session: &ChatSession) {
        let leftover = {
            let mut guard = session
                .steering_queue
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if guard.is_empty() {
                return;
            }
            std::mem::take(&mut *guard)
        };
        let mut map = self
            .unconsumed_steering
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(session_id.clone()).or_default();
        for note in leftover {
            if !entry.iter().any(|existing| existing.id == note.id) {
                entry.push(note);
            }
        }
    }

    /// The approval gate: the parked card is validated and consumed
    /// strictly here — only the matching decision gets through, exactly
    /// once. `Stop` needs no card and forwards to whatever is running.
    #[cfg(test)]
    pub(crate) fn agent_decision(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<SessionId>,
    ) -> Result<(), ProtocolErrorDto> {
        self.agent_decision_with_resolution(
            request_id,
            approval_id,
            decision,
            envelope_session,
            None,
        )
    }

    /// Dedicated typed response channel for interactive user questions
    /// (`ask_user_question`), completely separate from binary tool approvals
    /// (`Approve / Deny`).
    pub fn submit_user_question_answer(
        &self,
        submission: crate::events::SubmitUserQuestionAnswer,
    ) -> Result<(), ProtocolErrorDto> {
        self.agent_decision_with_resolution(
            &submission.request_id,
            &submission.question_id,
            DecisionDto::Answer,
            submission.session_id,
            Some(skarn_protocol::AgentDecisionResolutionDto::Question {
                option_id: submission.option_id,
                text: submission.text,
            }),
        )
    }

    pub(crate) fn agent_decision_with_resolution(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<SessionId>,
        resolution: Option<skarn_protocol::AgentDecisionResolutionDto>,
    ) -> Result<(), ProtocolErrorDto> {
        if decision == DecisionDto::Stop {
            return self.stop_chat(request_id, envelope_session);
        }
        let _operation = self.operations.lock().unwrap_or_else(|p| p.into_inner());
        let identity = serde_json::json!({ "request_id": request_id, "session_id": envelope_session, "decision": decision, "resolution": &resolution });
        if let Some(previous) = self
            .accepted_decisions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(approval_id)
        {
            if previous != &identity {
                return Err(idempotency_conflict());
            }
            let still_running = self
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .active
                .contains_key(request_id);
            if still_running {
                return Ok(());
            }
        }
        let result = self.agent_decision_once(
            request_id,
            approval_id,
            decision,
            envelope_session,
            resolution,
        );
        if result.is_ok() {
            self.accepted_decisions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(approval_id.clone(), identity);
        }
        result
    }

    fn agent_decision_once(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<SessionId>,
        resolution: Option<skarn_protocol::AgentDecisionResolutionDto>,
    ) -> Result<(), ProtocolErrorDto> {
        let plane_id = self
            .planes
            .plane_for_request(request_id)
            .unwrap_or_else(PlaneId::native_skarn);
        let resolved = self.planes.resolve_for_session(&plane_id)?;
        resolved.plane.respond_approval(
            self,
            PlaneApprovalRequest {
                request_id: request_id.clone(),
                approval_id: approval_id.clone(),
                decision,
                envelope_session,
                resolution,
            },
        )
    }

    pub(crate) fn native_agent_decision_once(
        &self,
        request_id: &RequestId,
        approval_id: &ApprovalId,
        decision: DecisionDto,
        envelope_session: Option<SessionId>,
        resolution: Option<skarn_protocol::AgentDecisionResolutionDto>,
    ) -> Result<(), ProtocolErrorDto> {
        let (answer, scoped_resolution) = match (decision, resolution) {
            (
                DecisionDto::Answer,
                Some(skarn_protocol::AgentDecisionResolutionDto::Question { option_id, text }),
            ) => {
                let answer = [option_id.unwrap_or_default(), text.unwrap_or_default()].join("\n");
                if answer.trim().is_empty() || answer.len() > 8000 {
                    return Err(ProtocolErrorDto {
                        code: "invalid_answer".into(),
                        message: "An answer must contain 1 to 8000 bytes.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                (Some(answer), None)
            }
            (DecisionDto::Answer, _) => {
                return Err(ProtocolErrorDto {
                    code: "invalid_answer".into(),
                    message: "A structured question answer is required.".into(),
                    retryable: false,
                    ..Default::default()
                })
            }
            (
                DecisionDto::Revise,
                Some(skarn_protocol::AgentDecisionResolutionDto::Plan {
                    feedback: Some(feedback),
                    ..
                }),
            ) => {
                if feedback.len() > 8000 {
                    return Err(ProtocolErrorDto {
                        code: "invalid_answer".into(),
                        message: "Revision feedback exceeds 8000 bytes.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
                (
                    Some(format!(
                        "Revision requested; remain in plan mode. User feedback: {feedback}"
                    )),
                    None,
                )
            }
            (
                _,
                Some(skarn_protocol::AgentDecisionResolutionDto::Scoped {
                    grant,
                    target_pattern,
                }),
            ) => (None, Some((grant, target_pattern))),
            _ => (None, None),
        };
        // Stop applies without a pending card (§17.4: honored regardless of
        // which card it names — the nil id carries no card).
        if decision == DecisionDto::Stop {
            return self.stop_chat(request_id, envelope_session);
        }

        // §19.3: a child card lives on its own rail. Validate the request,
        // session and card type, then let the runtime consume the single-use
        // id before forwarding to the child's turn.
        if let Some(route) = self
            .subagent_cards
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(approval_id)
            .cloned()
        {
            if &route.request_id != request_id
                || envelope_session
                    .as_ref()
                    .is_some_and(|session| session != &route.session_id)
            {
                return Err(stale_session());
            }
            let is_answer = decision == DecisionDto::Answer;
            if route.is_question != is_answer {
                return Err(ProtocolErrorDto {
                    code: "approval_card_mismatch".into(),
                    message: if route.is_question {
                        "This subagent card needs a question answer, not an approval decision."
                            .into()
                    } else {
                        "A question answer cannot approve this subagent card.".into()
                    },
                    retryable: false,
                    ..Default::default()
                });
            }
            self.subagent_cards
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(approval_id);
            let loop_id = Uuid::parse_str(approval_id.as_str()).map_err(|_| ProtocolErrorDto {
                code: "approval_mismatch".into(),
                message: "The approval id does not name a pending approval.".into(),
                retryable: false,
                ..Default::default()
            })?;
            return self
                .subagents
                .decide(loop_id, (loop_id, map_decision(decision, answer)))
                .map_err(|error| ProtocolErrorDto {
                    code: "approval_not_pending".into(),
                    message: error.to_string(),
                    retryable: false,
                    ..Default::default()
                });
        }

        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Dedicated question lane: answers route strictly against `pending_question`,
        // and non-answer decisions can never accidentally consume or satisfy a question.
        if decision == DecisionDto::Answer {
            let Some((session_id, session)) = inner
                .sessions
                .iter_mut()
                .find(|(_, session)| {
                    session
                        .pending_question
                        .as_ref()
                        .is_some_and(|q| &q.request_id == request_id)
                })
                .map(|(id, session)| (id.clone(), session))
            else {
                // Reject cleanly if caller tried to answer a binary approval card.
                let targets_approval = inner.sessions.values().any(|session| {
                    session
                        .pending_approval
                        .as_ref()
                        .is_some_and(|a| &a.request_id == request_id)
                });
                return Err(if targets_approval {
                    ProtocolErrorDto {
                        code: "approval_card_mismatch".into(),
                        message: "A question answer cannot approve this card.".into(),
                        retryable: false,
                        ..Default::default()
                    }
                } else {
                    ProtocolErrorDto {
                        code: "question_not_pending".into(),
                        message: "No interactive question is pending for this request.".into(),
                        retryable: false,
                        ..Default::default()
                    }
                });
            };
            let pending_turn = session
                .pending_question
                .as_ref()
                .expect("found by pending question")
                .turn_id
                .clone();
            if envelope_session
                .as_ref()
                .is_some_and(|owner| owner != &session_id)
            {
                return Err(stale_session());
            }
            validate_and_consume_approval(
                &mut session.pending_question,
                request_id,
                &session_id,
                &pending_turn,
                approval_id,
                decision,
            )
            .map_err(|_| ProtocolErrorDto {
                code: "approval_mismatch".into(),
                message: "The answer does not match the pending question.".into(),
                retryable: false,
                ..Default::default()
            })?;
            session.pending_question_card = None;
            session.pending_question_tool_name = None;
            let Ok(loop_id) = Uuid::parse_str(approval_id.as_str()) else {
                return Err(ProtocolErrorDto {
                    code: "approval_mismatch".into(),
                    message: "The question id does not name a pending question.".into(),
                    retryable: false,
                    ..Default::default()
                });
            };
            let Some(ActiveRequest::Agent {
                session_id: owner,
                decisions,
                ..
            }) = inner.active.get(request_id)
            else {
                let sid = session_id.clone();
                drop(inner);
                self.flush_session(&sid);
                return Err(ProtocolErrorDto {
                    code: "approval_expired".into(),
                    message: "The turn this question belongs to has ended.".into(),
                    retryable: false,
                    ..Default::default()
                });
            };
            if envelope_session.is_some_and(|session| session != *owner) {
                return Err(stale_session());
            }
            let result = decisions
                .send((loop_id, map_decision(decision, answer)))
                .map_err(|_| ProtocolErrorDto {
                    code: "approval_expired".into(),
                    message: "The turn this question belongs to has ended.".into(),
                    retryable: false,
                    ..Default::default()
                });
            self.question_timeouts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(approval_id);
            drop(inner);
            self.flush_session(&session_id);
            return result;
        }
        // Reject binary approval decisions that target a pending interactive question id.
        if inner.sessions.values().any(|session| {
            session
                .pending_question
                .as_ref()
                .is_some_and(|q| &q.request_id == request_id && &q.approval_id == approval_id)
        }) {
            return Err(ProtocolErrorDto {
                code: "approval_card_mismatch".into(),
                message: "This card needs a question answer, not an approval decision.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        // The session whose parked card belongs to this request.
        let Some((session_id, session)) = inner
            .sessions
            .iter_mut()
            .find(|(_, session)| {
                session
                    .pending_approval
                    .as_ref()
                    .is_some_and(|approval| &approval.request_id == request_id)
            })
            .map(|(id, session)| (id.clone(), session))
        else {
            return Err(ProtocolErrorDto {
                code: "approval_not_pending".into(),
                message: "No approval is pending for this request.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        let pending_turn = session
            .pending_approval
            .as_ref()
            .expect("found by pending approval")
            .turn_id
            .clone();
        if envelope_session
            .as_ref()
            .is_some_and(|owner| owner != &session_id)
        {
            return Err(stale_session());
        }
        // §19.4: a question card is answered, never approved; an approval
        // card is never answered. Refuse the wrong card type before the
        // single-use gate consumes the id.
        let pending_is_question = session
            .pending_approval
            .as_ref()
            .expect("found by pending approval")
            .decision_prompt
            .is_some();
        if pending_is_question != (decision == DecisionDto::Answer) {
            return Err(ProtocolErrorDto {
                code: "approval_card_mismatch".into(),
                message: if pending_is_question {
                    "This card needs a question answer, not an approval decision.".into()
                } else {
                    "A question answer cannot approve this card.".into()
                },
                retryable: false,
                ..Default::default()
            });
        }
        if decision == DecisionDto::ApproveAllThisTurn
            && session
                .pending_approval
                .as_ref()
                .is_some_and(|approval| !approval.can_approve_all_this_turn)
        {
            return Err(ProtocolErrorDto {
                code: "invalid_decision".into(),
                message: "This card requires its own decision and cannot grant blanket approval."
                    .into(),
                retryable: false,
                ..Default::default()
            });
        }
        if let Some((grant, _)) = scoped_resolution.as_ref() {
            let is_allow_grant = matches!(
                grant,
                GrantDecisionDto::AllowOnce
                    | GrantDecisionDto::AllowSession
                    | GrantDecisionDto::AllowProject
            );
            if is_allow_grant != (decision == DecisionDto::Approve) {
                return Err(ProtocolErrorDto {
                    code: "invalid_decision".into(),
                    message: "Scoped grant polarity must match approve or deny decision.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            let persistent_allow = matches!(
                grant,
                GrantDecisionDto::AllowSession | GrantDecisionDto::AllowProject
            );
            let pending_high_risk = session
                .pending_card
                .as_ref()
                .map(|c| pending_card_classification(c, self.trust.is_trusted()).1)
                .is_some_and(|r| matches!(r, RiskLevelDto::High | RiskLevelDto::Critical));
            if persistent_allow && pending_high_risk {
                return Err(ProtocolErrorDto {
                    code: "grant_exceeds_risk_ceiling".into(),
                    message: "GrantExceedsRiskCeiling: persistent AllowSession or AllowProject is forbidden on High/Critical risk actions.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
        }
        // A restored park has no live turn. Consume it exactly once and tell
        // the caller it expired — never execute the restored action.
        if session.restored_park {
            let matches = session
                .pending_approval
                .as_ref()
                .is_some_and(|approval| &approval.approval_id == approval_id);
            if !matches {
                return Err(ProtocolErrorDto {
                    code: "approval_mismatch".into(),
                    message: "The decision does not match the restored approval.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            session.pending_approval = None;
            session.pending_card = None;
            session.pending_tool_name = None;
            let sid = session_id.clone();
            drop(inner);
            self.flush_session(&sid);
            return Err(ProtocolErrorDto {
                code: "park_expired".into(),
                message: "This approval was restored from disk and has already expired. Ask again to start a new turn.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        // The single-use gate: a mismatch leaves the card parked — only the
        // matching decision consumes it.
        validate_and_consume_approval(
            &mut session.pending_approval,
            request_id,
            &session_id,
            &pending_turn,
            approval_id,
            decision,
        )
        .map_err(|_| ProtocolErrorDto {
            code: "approval_mismatch".into(),
            message: "The decision does not match the pending approval.".into(),
            retryable: false,
            ..Default::default()
        })?;
        session.pending_card = None;
        session.pending_tool_name = None;
        // The loop keys decisions by its own uuid approval id; a decision
        // that survived the gate names a uuid by construction.
        let Ok(loop_id) = Uuid::parse_str(approval_id.as_str()) else {
            return Err(ProtocolErrorDto {
                code: "approval_mismatch".into(),
                message: "The approval id does not name a pending approval.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        let Some(ActiveRequest::Agent {
            session_id: owner,
            decisions,
            ..
        }) = inner.active.get(request_id)
        else {
            let sid = session_id.clone();
            drop(inner);
            self.flush_session(&sid);
            return Err(ProtocolErrorDto {
                code: "approval_expired".into(),
                message: "The turn this approval belongs to has ended.".into(),
                retryable: false,
                ..Default::default()
            });
        };
        if envelope_session.is_some_and(|session| session != *owner) {
            return Err(stale_session());
        }
        let mapped = match scoped_resolution {
            Some((grant, target_pattern)) => skarn_ai::AgentDecision::Scoped {
                grant: grant_decision_from_dto(grant),
                target_pattern,
            },
            None => map_decision(decision, answer),
        };
        let result = decisions
            .send((loop_id, mapped))
            .map_err(|_| ProtocolErrorDto {
                code: "approval_expired".into(),
                message: "The turn this approval belongs to has ended.".into(),
                retryable: false,
                ..Default::default()
            });
        self.question_timeouts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(approval_id);
        drop(inner);
        self.flush_session(&session_id);
        result
    }

    // -----------------------------------------------------------------
    // Phase 9d — RetryMessage
    // -----------------------------------------------------------------

    /// Rewind the session to just before `message_id` and re-send that user
    /// message as a new turn. The rewritten transcript drops the abandoned
    /// branch; the full history of *other* sessions is untouched.
    fn retry_durable_message(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        request_id: RequestId,
        session_id: SessionId,
        message_id: MessageId,
    ) -> Result<(), ProtocolErrorDto> {
        let store = self.store().ok_or_else(no_workspace)?;
        let (prompt, model, mode, entries) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner
                .sessions
                .get(&session_id)
                .is_some_and(|session| session.active_request.is_some())
            {
                return Err(ProtocolErrorDto {
                    code: "session_busy".into(),
                    message: "A request is already running for this session — stop it first."
                        .into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            if !inner.sessions.contains_key(&session_id) {
                let restored = self.load_session_from_disk(&session_id)?;
                inner.sessions.insert(session_id.clone(), restored);
            }
            let session = inner.sessions.get_mut(&session_id).expect("inserted above");
            let index = session
                .messages
                .iter()
                .position(|message| message.message_id == message_id)
                .ok_or_else(|| ProtocolErrorDto {
                    code: "message_not_found".into(),
                    message: "That message is not in this session.".into(),
                    retryable: false,
                    ..Default::default()
                })?;
            if session.messages[index].role != MessageRole::User {
                return Err(ProtocolErrorDto {
                    code: "retry_requires_user_message".into(),
                    message: "Only a user message can be retried.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            let prompt = session.messages[index].text.clone();
            let loaded = store
                .load(session_id.as_str())
                .map_err(|error| session_persistence_error(&error))?
                .ok_or_else(|| unknown_session(&session_id))?;
            let durable_index = loaded
                .transcript
                .entries
                .iter()
                .position(|entry| entry.id() == message_id.as_str())
                .ok_or_else(|| unknown_message(&message_id))?;
            if loaded.transcript.entries[durable_index..]
                .iter()
                .any(|entry| {
                    let calls = match entry {
                        TranscriptEntry::ToolCalls { calls, .. } => Some(calls),
                        TranscriptEntry::Assistant { tool_calls, .. } => tool_calls.as_ref(),
                        _ => None,
                    };
                    calls.is_some_and(|calls| {
                        calls
                            .iter()
                            .any(|call| skarn_ai::plan::is_side_effecting_tool(&call.name))
                    })
                })
            {
                return Err(ProtocolErrorDto {
                    code: "retry_partial_effects".into(),
                    message: "This turn attempted side effects. Start a new turn to inspect the result; retry could duplicate writes or commands.".into(),
                    retryable: false,
                    ..Default::default()
                });
            }
            let entries = loaded.transcript.entries[..durable_index].to_vec();
            store
                .rewrite_transcript(session_id.as_str(), &entries)
                .map_err(|error| session_persistence_error(&error))?;
            session.messages =
                stored_transcript_with_store(Some(&store), Some(session_id.as_str()), &entries);
            session.durable_entries = session.messages.len();
            session.pending_approval = None;
            session.pending_card = None;
            session.pending_tool_name = None;
            session.restored_park = false;
            session.updated_at = skarn_ai::now_millis();
            let model = session.model.clone();
            let mode = session.mode;
            inner.active_session = Some(session_id.clone());
            (prompt, model, mode, entries)
        };
        let _ = entries;
        self.flush_session(&session_id);
        self.send_agent(
            log,
            Some(session_id.clone()),
            request_id,
            skarn_protocol::AgentRequestDto {
                session_id: session_id.clone(),
                prompt,
                model_id: model,
                mode,
                reasoning_effort: None,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments: Vec::new(),
                context_mentions: Vec::new(),
            },
        )
    }

    /// Rewind a durable session strictly to `message_id` (conversation-only;
    /// files on disk are left untouched), clear stale turn/approval state,
    /// close any active external plane handle, persist the truncated history,
    /// and dispatch the edited prompt immediately.
    fn edit_durable_message(
        self: &Arc<Self>,
        log: Arc<EventLog>,
        request_id: RequestId,
        session_id: SessionId,
        message_id: MessageId,
        content: String,
        attachments: Vec<skarn_protocol::AttachmentDto>,
    ) -> Result<(), ProtocolErrorDto> {
        let store = self.store().ok_or_else(no_workspace)?;
        let (model, mode, reasoning_effort, active_plane_id) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner
                .sessions
                .get(&session_id)
                .is_some_and(|session| session.active_request.is_some())
            {
                return Err(session_busy());
            }
            if !inner.sessions.contains_key(&session_id) {
                let restored = self.load_session_from_disk(&session_id)?;
                inner.sessions.insert(session_id.clone(), restored);
            }
            let session = inner.sessions.get_mut(&session_id).expect("inserted above");
            let index = session
                .messages
                .iter()
                .position(|message| message.message_id == message_id)
                .ok_or_else(|| unknown_message(&message_id))?;
            if session.messages[index].role != MessageRole::User {
                return Err(not_a_user_message(&message_id));
            }
            let loaded = store
                .load(session_id.as_str())
                .map_err(|error| session_persistence_error(&error))?
                .ok_or_else(|| unknown_session(&session_id))?;
            let durable_index = loaded
                .transcript
                .entries
                .iter()
                .position(|entry| entry.id() == message_id.as_str())
                .ok_or_else(|| unknown_message(&message_id))?;
            let entries = loaded.transcript.entries[..durable_index].to_vec();
            store
                .rewrite_transcript(session_id.as_str(), &entries)
                .map_err(|error| session_persistence_error(&error))?;
            session.messages =
                stored_transcript_with_store(Some(&store), Some(session_id.as_str()), &entries);
            session.durable_entries = session.messages.len();
            if index <= session.handoff_bridge_after_len {
                session.handoff_bridge_after_len = 0;
                session.handoff_bridge_summary = None;
            }
            clear_session_turn_state(session);
            session.updated_at = skarn_ai::now_millis();
            let model = session.model.clone();
            let mode = session.mode;
            let reasoning_effort = session.reasoning_effort.clone();
            let active_plane_id = session.plane_id.clone();
            inner.active_session = Some(session_id.clone());
            (model, mode, reasoning_effort, active_plane_id)
        };
        if !active_plane_id.is_native_skarn() {
            if let Some(plane) = self.planes.get(&active_plane_id) {
                plane.close_session(&session_id);
            }
        }
        self.flush_session(&session_id);
        self.send_agent(
            log,
            Some(session_id.clone()),
            request_id,
            skarn_protocol::AgentRequestDto {
                session_id: session_id.clone(),
                prompt: content,
                model_id: model,
                mode,
                reasoning_effort,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments,
                context_mentions: Vec::new(),
            },
        )
    }

    // -----------------------------------------------------------------
    // The boot connection probe (the model picker's data path)
    // -----------------------------------------------------------------

    /// Read the key, probe the gateway (`list_models` — connected means up
    /// AND the key is valid), cache the catalog, and announce it through
    /// `ModelsChanged` + `SkarnStatusChanged`. A missing key or a failed
    /// probe is a quiet `Disconnected` (never fabricates a catalog and never
    /// overwrites an explicit persisted model selection).
    pub(crate) async fn connect_probe(self: &Arc<Self>, log: Arc<EventLog>) {
        let key = match self.fetch_api_key() {
            Ok(key) => key,
            Err(err) => {
                let is_keyring_err = err.code == "keyring_unavailable";
                let reason = if err.code == "not_connected" {
                    None
                } else {
                    Some(err.message)
                };
                {
                    let mut inner = self
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    inner.connection = ConnectionStatus::Disconnected;
                    inner.last_connection_error = reason.clone();
                }
                let active = self.active_model_id();
                log.record(
                    status_changed_with_error(ConnectionStatus::Disconnected, &active, reason),
                    None,
                );
                if is_keyring_err {
                    log.record(

                        FrontendEvent::Toast(ToastDto {
                            severity: ToastSeverity::Warning,
                            message: "Saved API key could not be read from Windows Credential Manager — click Connect to re-enter it.".into(),
                        }),
                        None,
                    );
                }
                return;
            }
        };
        let base_url = self.base_url();
        let client = skarn_ai::SkarnClient::new(&base_url, &key);
        let models = match client.list_models().await {
            Ok(models) if !models.is_empty() => models,
            Ok(_) => {
                let reason = discovery_error_message(
                    &base_url,
                    &key,
                    &SkarnError::Ai("provider returned an empty model catalog".into()),
                );
                {
                    let mut inner = self
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    inner.connection = ConnectionStatus::Disconnected;
                    inner.last_connection_error = Some(reason.clone());
                }
                let active = self.active_model_id();
                log.record(
                    status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(reason),
                    ),
                    None,
                );
                return;
            }
            Err(err) => {
                let reason = discovery_error_message(&base_url, &key, &err);
                {
                    let mut inner = self
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    inner.connection = ConnectionStatus::Disconnected;
                    inner.last_connection_error = Some(reason.clone());
                }
                let active = self.active_model_id();
                log.record(
                    status_changed_with_error(
                        ConnectionStatus::Disconnected,
                        &active,
                        Some(reason),
                    ),
                    None,
                );
                return;
            }
        };
        let mut models = models;
        self.apply_cached_capabilities_to_models(&mut models);
        self.clear_capability_cache_for(&base_url);
        let active_model = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let active_model = reconcile_catalog_active_model(inner.active_model.clone(), &models);
            inner.models = models;
            inner.connection = ConnectionStatus::Connected;
            inner.last_connection_error = None;
            inner.active_model = active_model.clone();
            active_model
        };
        log.record(
            FrontendEvent::ModelsChanged(ModelsDto {
                models: self.models_dto(),
                discovered_models: self.discovered_models_dto(),
                active_model_id: active_model.clone(),
            }),
            None,
        );
        log.record(
            status_changed(ConnectionStatus::Connected, &active_model),
            None,
        );
    }

    pub(crate) fn set_connection(&self, status: ConnectionStatus) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .connection = status;
    }

    // -----------------------------------------------------------------
    // Relay-side seams (called between awaits, never across one)
    // -----------------------------------------------------------------

    /// The relay's terminal for a chat stream: unregisters the request and
    /// lands the (possibly partial) assistant message in the transcript.
    fn finish_chat(
        &self,
        request_id: &RequestId,
        session_id: &SessionId,
        assistant: Option<(MessageId, String, Option<String>)>,
        last_error: Option<ProtocolErrorDto>,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.active.remove(request_id);
            if let Some(session) = inner.sessions.get_mut(session_id) {
                if session.active_request.as_ref() == Some(request_id) {
                    session.active_request = None;
                }
                self.capture_and_clear_steering(session_id, session);
                if last_error.is_some() {
                    session.queue_paused = true;
                }
                session.last_error = last_error;
                if let Some((message_id, text, model_id)) = assistant {
                    push_message(
                        session,
                        message_id,
                        MessageRole::Assistant,
                        text,
                        None,
                        model_id,
                        Vec::new(),
                        Vec::new(),
                    );
                }
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.planes.clear_active_request(request_id);
        self.flush_session(session_id);
    }

    /// The relay's terminal for an agent turn: same teardown, plus clearing
    /// any parked approval (a decision for a dead turn can never apply).
    fn finish_agent(
        &self,
        request_id: &RequestId,
        session_id: &SessionId,
        assistant: Option<(MessageId, String, Option<String>)>,
        partial_tool_history: Vec<ChatMessage>,
        last_error: Option<ProtocolErrorDto>,
        latest_usage: Option<skarn_ai::LatestRoundUsage>,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner.active.remove(request_id);
            if let Some(session) = inner.sessions.get_mut(session_id) {
                if session.active_request.as_ref() == Some(request_id) {
                    session.active_request = None;
                }
                self.capture_and_clear_steering(session_id, session);
                if last_error.is_some() {
                    session.queue_paused = true;
                }
                session.last_error = last_error;
                if let Some(usage) = latest_usage {
                    session.latest_usage = Some(usage);
                }
                if let Some(approval) = session.pending_approval.take() {
                    self.question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&approval.approval_id);
                }
                if let Some(question) = session.pending_question.take() {
                    self.question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&question.approval_id);
                }
                session.pending_card = None;
                session.pending_tool_name = None;
                session.pending_question_card = None;
                session.pending_question_tool_name = None;
                session.restored_park = false;
                let pre_partial_len = session.messages.len();
                let was_fully_flushed = session.durable_entries == pre_partial_len;
                let has_steering_user = partial_tool_history
                    .iter()
                    .any(|m| m.role == skarn_ai::Role::User);
                let pushed_partial = !partial_tool_history.is_empty();
                let assistant_model = assistant.as_ref().and_then(|(_, _, m)| m.clone());
                for msg in partial_tool_history {
                    let mut stored = stored_message(&msg, skarn_ai::now_millis());
                    if stored.role == MessageRole::Assistant {
                        stored.model_id = assistant_model.clone();
                    }
                    session.messages.push(stored);
                }
                // `ToolCallStarted` / `ToolResult` were already appended live to the
                // durable JSONL transcript during the turn; advance `durable_entries`
                // past them so `flush_session` does not duplicate them on disk.
                if pushed_partial && was_fully_flushed && session.durable && !has_steering_user {
                    session.durable_entries = session.messages.len();
                }
                if let Some((message_id, text, model_id)) = assistant {
                    let trimmed = text.trim();
                    let already_in_partial = pushed_partial
                        && !trimmed.is_empty()
                        && session.messages[pre_partial_len..]
                            .iter()
                            .any(|m| m.role == MessageRole::Assistant && m.text.trim() == trimmed);
                    if !already_in_partial {
                        push_message(
                            session,
                            message_id,
                            MessageRole::Assistant,
                            text,
                            None,
                            model_id,
                            Vec::new(),
                            Vec::new(),
                        );
                    }
                }
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.active_cancel_tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(request_id);
        self.planes.clear_active_request(request_id);
        self.flush_session(session_id);
    }

    /// Park the turn's approval card (the single-use slot). The relay calls
    /// this *before* emitting `ApprovalNeeded`, so a decision can never race
    /// the announcement.
    fn set_pending_approval(
        &self,
        session_id: &SessionId,
        approval: ApprovalDto,
        card: ApprovalCard,
        tool_name: String,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.pending_approval = Some(approval);
                session.pending_card = Some(card);
                session.pending_tool_name = Some(tool_name);
                session.restored_park = false;
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.flush_session(session_id);
    }

    /// Park an interactive user question in its dedicated slot so it never
    /// overwrites or races with a binary tool approval gate.
    fn set_pending_question(
        &self,
        session_id: &SessionId,
        question: ApprovalDto,
        card: ApprovalCard,
        tool_name: String,
    ) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.pending_question = Some(question);
                session.pending_question_card = Some(card);
                session.pending_question_tool_name = Some(tool_name);
                session.updated_at = skarn_ai::now_millis();
            }
        }
        self.flush_session(session_id);
    }

    // -----------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------

    pub(crate) fn fetch_api_key(&self) -> Result<String, ProtocolErrorDto> {
        let key = self.config.key_source.get().and_then(|key| {
            key.ok_or_else(|| ProtocolErrorDto {
                code: "not_connected".into(),
                message: "No API key is stored — connect first.".into(),
                retryable: true,
                is_auth_error: true,
                http_status: None,
            })
        })?;
        self.register_subagent_redaction_key(&key);
        Ok(key)
    }

    pub(crate) fn register_subagent_redaction_key(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let mut keys = self
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !keys.iter().any(|known| known == key) {
            keys.push(key.to_owned());
        }
    }

    pub(crate) fn resolve_model(&self, preferred: Option<&str>) -> Result<Model, ProtocolErrorDto> {
        let id = preferred
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.active_model_id()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
            })
            .ok_or_else(no_model_selected)?;
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let catalog = self.build_discovered_catalog(&inner);
        if let Some(found) = catalog.iter().find(|model| {
            model.id == id
                || model.id.eq_ignore_ascii_case(&id)
                || model.display_name.eq_ignore_ascii_case(&id)
        }) {
            return Ok(found.clone());
        }
        Ok(bare_model_with_policy(
            id,
            &inner.base_url,
            &self.tool_capability_cache,
        ))
    }

    /// Resolve a model for live dispatch (plain chat, agent turn, or workflow ask).
    ///
    /// - Explicit `preferred` model IDs win for that request.
    /// - Without `preferred`, uses the synchronized active fallback model.
    /// - Refuses retired/unavailable models (e.g. HTTP 410 models).
    /// - Refuses an active fallback model that disappeared from a non-empty
    ///   discovered catalog instead of silently swapping it.
    pub fn resolve_model_for_dispatch(
        &self,
        preferred: Option<&str>,
    ) -> Result<Model, ProtocolErrorDto> {
        let explicit = preferred.map(str::trim).filter(|value| !value.is_empty());
        let id = explicit
            .map(str::to_owned)
            .or_else(|| {
                self.active_model_id()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
            })
            .ok_or_else(no_model_selected)?;
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let catalog = self.build_discovered_catalog(&inner);
        if let Some(found) = catalog.iter().find(|model| {
            model.id == id
                || model.id.eq_ignore_ascii_case(&id)
                || model.display_name.eq_ignore_ascii_case(&id)
        }) {
            if !found.is_available() {
                return Err(model_unavailable_error(&found.id, &catalog, true));
            }
            return Ok(found.clone());
        }
        if explicit.is_none() && !catalog.is_empty() {
            return Err(model_unavailable_error(&id, &catalog, false));
        }
        let bare = bare_model_with_policy(id, &inner.base_url, &self.tool_capability_cache);
        if !bare.is_available() {
            return Err(model_unavailable_error(&bare.id, &catalog, true));
        }
        Ok(bare)
    }

    /// Workflow asks inherit the same per-turn limits, but not session approval grants.
    pub(crate) fn workflow_turn_caps(&self, context_window: u32) -> TurnCaps {
        TurnCaps {
            max_tool_iterations: self.config.agent.max_iterations,
            max_turn_secs: self.config.agent.max_turn_secs,
            max_cost_usd: self.config.agent.max_cost_usd,
            ..TurnCaps::spec_defaults(context_window)
        }
    }

    /// The test seam over [`SessionEngine::resolve_model`] (the boot probe
    /// test proves the cached catalog feeds model resolution).
    #[cfg(test)]
    pub(crate) fn resolve_model_for_test(
        &self,
        preferred: Option<&str>,
    ) -> Result<Model, ProtocolErrorDto> {
        self.resolve_model(preferred)
    }

    /// The Brave key (§17.1 `web_search`): the settings field first, the
    /// keyring entry second (R5's seam — the key never lives in a file once
    /// migrated). Never logged, never in an event.
    fn brave_key(&self) -> Option<String> {
        let from_settings = self
            .config
            .agent
            .brave_search_api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
            .map(str::to_owned);
        from_settings.or_else(|| match self.config.key_source {
            ApiKeySource::Keyring => skarn_settings::keyring::brave_key_get().ok().flatten(),
            ApiKeySource::NoKeyring => None,
            #[cfg(any(test, feature = "test-support"))]
            ApiKeySource::Fixed(_) | ApiKeySource::Mutable(_) => None,
        })
    }
}

// ---------------------------------------------------------------------------
// The agent relay
// ---------------------------------------------------------------------------

struct AgentRelayCtx {
    log: Arc<EventLog>,
    engine: Arc<SessionEngine>,
    request_id: RequestId,
    session_id: SessionId,
    turn_id: TurnId,
    model_id: String,
    api_key: String,
    events_rx: mpsc::UnboundedReceiver<skarn_ai::AgentEvent>,
    join: tokio::task::JoinHandle<skarn_ai::AgentTurnReport>,
    initial_conv_len: usize,
    is_cold_start: bool,
    warm_sessions: Arc<Mutex<std::collections::BTreeSet<SessionId>>>,
}

/// Extract completed `(assistant tool_calls, matching tool_results)` pairs from
/// an early-terminated turn's conversation, redacting secrets and enforcing the
/// strict provider wire invariant (zero orphaned `tool_calls` or `tool_results`).
fn extract_partial_tool_history(
    conversation: &[ChatMessage],
    initial_conv_len: usize,
    compacted: bool,
    keys: &[String],
) -> Vec<ChatMessage> {
    let mut slice = if !compacted && initial_conv_len <= conversation.len() {
        &conversation[initial_conv_len..]
    } else if let Some(last_user) = conversation
        .iter()
        .rposition(|m| m.role == skarn_ai::Role::User)
    {
        &conversation[last_user + 1..]
    } else {
        &[]
    };
    while slice.last().is_some_and(|m| {
        m.role == skarn_ai::Role::Assistant
            && m.tool_calls.as_ref().is_none_or(|calls| calls.is_empty())
    }) {
        slice = &slice[..slice.len() - 1];
    }
    let mut out: Vec<ChatMessage> = slice.to_vec();
    skarn_ai::sanitize_tool_call_pairs(&mut out);
    if !out.iter().any(|m| {
        m.role == skarn_ai::Role::Tool || m.tool_calls.as_ref().is_some_and(|c| !c.is_empty())
    }) {
        return Vec::new();
    }
    for msg in &mut out {
        msg.content = redact_with_keys(&msg.content, keys);
        if let Some(calls) = msg.tool_calls.as_mut() {
            for call in calls {
                call.id = redact_with_keys(&call.id, keys);
                call.name = redact_with_keys(&call.name, keys);
                call.arguments = redact_json_text(&call.arguments, keys);
            }
        }
        if let Some(id) = msg.tool_call_id.as_mut() {
            *id = redact_with_keys(id, keys);
        }
    }
    out
}

/// Relays the agent loop's `AgentEvent` stream onto the protocol channel —
/// the web-shell twin of the egui `spawn_agent` relay (wiring.rs). Every
/// round's `State(Thinking)` rotates the streaming `message_id` (one
/// message id per round, the same way the conversation grows a message per
/// round); the last `ToolCallStarted` names the card in
/// `ApprovalNeeded`; `TurnDone` finalizes the transcript, clears the
/// parked approval, and emits the summary footer.
async fn agent_relay(ctx: AgentRelayCtx) {
    let AgentRelayCtx {
        log,
        engine,
        request_id,
        session_id,
        turn_id,
        model_id,
        api_key,
        mut events_rx,
        join,
        initial_conv_len,
        is_cold_start,
        warm_sessions,
    } = ctx;

    let mut current_message: Option<MessageId> = None;
    let mut delta_seq: u64 = 0;
    let mut last_call: Option<skarn_ai::ToolCall> = None;
    let mut done_seen = false;
    let mut auto_dispatch_queue = false;
    let mut compacted = false;
    let mut final_text = String::new();
    let mut delta_buffer = SubagentDeltaBuffer::default();
    let mut failure = None;
    let mut waiting_cold_first_event = is_cold_start;

    while let Some(event) = events_rx.recv().await {
        if engine.fetch_api_key().is_err() {
            if waiting_cold_first_event {
                crate::plane::emit_launch_state(
                    &log,
                    &session_id,
                    &request_id,
                    &skarn_protocol::PlaneId::native_skarn(),
                    None,
                    skarn_ai::now_millis(),
                );
            }
            failure = Some("Credential store unavailable; turn stopped.");
            delta_buffer.pending.clear();
            if let Some(ActiveRequest::Agent { decisions, .. }) = engine
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .active
                .get(&request_id)
            {
                let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
            }
            engine.subagents.cancel_parent(session_id.as_str());
            join.abort();
            break;
        }
        let keys = engine
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        delta_buffer.keys = keys.clone();
        if is_message_boundary(&event) && !delta_buffer.pending.is_empty() {
            // A new message or terminal event ends this message, so a partial
            // key prefix can no longer be completed by a later delta. Ordinary
            // events (tool state, plans, todos) must leave the prefix buffered:
            // the stream may resume and complete the key.
            let text = delta_buffer.push("", &api_key, true);
            final_text.push_str(&text);
            delta_seq += 1;
            let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
            log.record_session(
                FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: request_id.clone(),
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    message_id,
                    sequence: delta_seq,
                    text,
                }),
                Some(request_id.clone()),
                session_id.clone(),
            );
        }
        match event {
            skarn_ai::AgentEvent::State(state) => {
                // A new round is a new streaming message.
                if state == AgentTurnState::Thinking {
                    current_message = Some(fresh_message_id());
                    delta_seq = 0;
                    // On cold start, keep `Connecting` visible until the first stream chunk,
                    // tool call, approval request, error, cancel, or turn completion arrives.
                    if waiting_cold_first_event {
                        continue;
                    }
                } else {
                    waiting_cold_first_event = false;
                }
                let (phase, tool_name) = map_state(&state);
                log.record_session(
                    FrontendEvent::AgentStateChanged(AgentStateDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        state: phase,
                        tool_name: tool_name.map(|name| redact_with_keys(&name, &keys)),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::Delta(delta) => {
                let delta = delta_buffer.push(&delta, &api_key, false);
                if delta.is_empty() {
                    continue;
                }
                if waiting_cold_first_event {
                    waiting_cold_first_event = false;
                    warm_sessions
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(session_id.clone());
                    log.record_session(
                        FrontendEvent::AgentStateChanged(AgentStateDto {
                            request_id: request_id.clone(),
                            session_id: session_id.clone(),
                            turn_id: turn_id.clone(),
                            state: AgentPhase::Thinking,
                            tool_name: None,
                        }),
                        Some(request_id.clone()),
                        session_id.clone(),
                    );
                }
                final_text.push_str(&delta);
                delta_seq += 1;
                let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
                log.record_session(
                    FrontendEvent::ChatDelta(ChatDeltaDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        message_id,
                        sequence: delta_seq,
                        text: delta,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::ToolCallStarted(call) => {
                if waiting_cold_first_event {
                    waiting_cold_first_event = false;
                    warm_sessions
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(session_id.clone());
                }
                match engine.record_tool_calls(&session_id, vec![call.clone()]) {
                    // The keyring is temporarily unreadable: the record is
                    // queued and retried, so the turn continues.
                    Ok(()) | Err(TranscriptAppend::Queued) => {}
                    Err(TranscriptAppend::Failed) => {
                        failure = Some("Could not persist tool call; turn stopped.");
                        if let Some(ActiveRequest::Agent { decisions, .. }) = engine
                            .inner
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .active
                            .get(&request_id)
                        {
                            let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
                        }
                        engine.subagents.cancel_parent(session_id.as_str());
                        join.abort();
                        break;
                    }
                }
                log.record_session(
                    FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        call_id: redact_with_keys(&call.id, &keys),
                        tool_name: redact_with_keys(&call.name, &keys),
                        args_json: redact_json_text(&call.arguments, &keys),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
                last_call = Some(call);
            }
            skarn_ai::AgentEvent::ToolResult(result) => {
                if result.ok
                    && last_call.as_ref().is_some_and(|call| {
                        matches!(
                            call.name.as_str(),
                            "write_file" | "edit_file" | "delete_file"
                        )
                    })
                {
                    engine.refresh_workspace_buffers();
                }
                match engine.record_tool_result(&session_id, &result) {
                    Ok(()) | Err(TranscriptAppend::Queued) => {}
                    Err(TranscriptAppend::Failed) => {
                        failure = Some("Could not persist tool result; turn stopped.");
                        if let Some(ActiveRequest::Agent { decisions, .. }) = engine
                            .inner
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .active
                            .get(&request_id)
                        {
                            let _ = decisions.send((Uuid::nil(), skarn_ai::AgentDecision::Stop));
                        }
                        engine.subagents.cancel_parent(session_id.as_str());
                        join.abort();
                        break;
                    }
                }
                log.record_session(
                    FrontendEvent::ToolResult(ToolResultDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        call_id: redact_with_keys(&result.id, &keys),
                        result_summary: skarn_fs::scrub_verbatim_prefixes(&redact_with_keys(
                            &result.content,
                            &keys,
                        )),
                        is_err: !result.ok,
                        policy_blocked: result.policy_blocked,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::ApprovalNeeded { approval_id, card } => {
                let card = redact_card_with_keys(card, &keys);
                let tool_name = last_call
                    .as_ref()
                    .map(|call| redact_with_keys(&call.name, &keys))
                    .unwrap_or_else(|| fallback_tool_name(&card));
                let (path_or_command, diff_or_input, workflow) = approval_body(&card);
                let plan = approval_plan(&card);
                let prompt = approval_prompt(&card);
                let approval_id_dto =
                    ApprovalId::new(approval_id.to_string()).expect("uuid string is a valid id");
                let (action_class_dto, risk_dto) =
                    pending_card_classification(&card, engine.trust.is_trusted());
                let question_timeout = if matches!(&card, ApprovalCard::Question(_)) {
                    let timeout = QuestionTimeoutDto {
                        deadline_ms: skarn_ai::now_millis()
                            .saturating_add(skarn_ai::DEFAULT_QUESTION_TIMEOUT_SECS * 1000),
                        auto_continue_allowed: true,
                        timed_out: false,
                        paused: false,
                    };
                    engine
                        .question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(approval_id_dto.clone(), timeout.clone());
                    Some(timeout)
                } else {
                    None
                };
                // Park before announcing: the single-use slot exists before
                // the frontend can possibly answer. Questions use a dedicated
                // slot strictly separate from binary tool approvals.
                let dto = ApprovalDto {
                    approval_id: approval_id_dto.clone(),
                    request_id: request_id.clone(),
                    turn_id: turn_id.clone(),
                    session_id: session_id.clone(),
                    summary: format!("{tool_name} {path_or_command}"),
                    can_approve_all_this_turn: !matches!(
                        &card,
                        ApprovalCard::Plan { .. }
                            | ApprovalCard::Workflow { .. }
                            | ApprovalCard::Question(_)
                    ),
                    plan,
                    decision_prompt: prompt.clone(),
                };
                if matches!(&card, ApprovalCard::Question(_)) {
                    engine.set_pending_question(&session_id, dto, card.clone(), tool_name.clone());
                } else {
                    engine.set_pending_approval(&session_id, dto, card.clone(), tool_name.clone());
                }
                let risk_reasons = skarn_ai::card_risk_reasons(&card);
                log.record_session(
                    FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        approval_id: approval_id_dto,
                        tool_name,
                        path_or_command,
                        diff_or_input,
                        workflow,
                        plan: approval_plan(&card),
                        prompt,
                        subagent_id: None,
                        risk: Some(risk_dto),
                        action_class: Some(action_class_dto),
                        question_timeout,
                        risk_reasons,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::PlanChanged { phase, plan } => {
                engine.sync_plan_store(&session_id);
                log.record_session(
                    FrontendEvent::PlanStateChanged(PlanStateDto {
                        session_id: session_id.clone(),
                        phase: plan_phase_dto(phase),
                        plan: plan
                            .as_ref()
                            .map(|draft| scrub_serializable(plan_approval_dto(draft, ""), &keys)),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::TodosChanged(todos) => {
                engine.sync_plan_store(&session_id);
                log.record_session(
                    FrontendEvent::TodosChanged(TodosDto {
                        session_id: session_id.clone(),
                        todos: todos
                            .iter()
                            .map(|todo| scrub_serializable(todo_dto(todo), &keys))
                            .collect(),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::DecisionTrace(trace) => {
                engine.record_decision_telemetry(&trace);
                log.record_session(
                    FrontendEvent::DecisionTrace(decision_trace_dto(
                        &request_id,
                        &session_id,
                        &turn_id,
                        &trace,
                        &keys,
                    )),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::QuestionCountdown {
                approval_id,
                deadline_ms,
                auto_continue_allowed,
                timed_out,
                paused,
            } => {
                let approval_id_dto =
                    ApprovalId::new(approval_id.to_string()).expect("uuid string is a valid id");
                let timeout = QuestionTimeoutDto {
                    deadline_ms,
                    auto_continue_allowed,
                    timed_out,
                    paused,
                };
                if timed_out {
                    engine
                        .question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&approval_id_dto);
                    let mut inner = engine
                        .inner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(session) = inner.sessions.get_mut(&session_id) {
                        if session
                            .pending_question
                            .as_ref()
                            .is_some_and(|p| p.approval_id == approval_id_dto)
                        {
                            session.pending_question = None;
                            session.pending_question_card = None;
                            session.pending_question_tool_name = None;
                        }
                        if session
                            .pending_approval
                            .as_ref()
                            .is_some_and(|p| p.approval_id == approval_id_dto)
                        {
                            session.pending_approval = None;
                            session.pending_card = None;
                            session.pending_tool_name = None;
                        }
                    }
                    log.consume_user_question(&approval_id_dto);
                } else {
                    engine
                        .question_timeouts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(approval_id_dto.clone(), timeout.clone());
                }
                log.record_session(
                    FrontendEvent::QuestionCountdownUpdated(QuestionCountdownUpdatedDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        approval_id: approval_id_dto,
                        timeout,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::ScopedGrantsUpdated(entries) => {
                engine.sync_persisted_grants();
                let grants: Vec<ScopedGrantDto> = entries.iter().map(scoped_grant_dto).collect();
                log.record_session(
                    FrontendEvent::ScopedGrantsChanged(ScopedGrantsChangedDto {
                        session_id: Some(session_id.clone()),
                        grants,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::TurnCheckpointRecorded(manifest) => {
                let summary = engine.record_turn_checkpoint(&session_id, &manifest);
                log.record_session(
                    FrontendEvent::TurnCheckpointUpdated(summary),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::Compacted(cursor) => {
                compacted = true;
                engine.record_compaction(&session_id, cursor);
            }
            skarn_ai::AgentEvent::CompactionFailed(error) => {
                let (message, partial_summary) = match &error {
                    CompactionError::SummaryFailed {
                        message,
                        partial_summary,
                    } => (message.clone(), partial_summary.clone()),
                    other => (other.to_string(), None),
                };
                log.record_session(
                    FrontendEvent::AgentCompactionFailed(AgentCompactionFailedDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        message: redact_with_keys(&message, &keys),
                        partial_summary: partial_summary
                            .map(|summary| redact_with_keys(&summary, &keys)),
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            skarn_ai::AgentEvent::TurnDone(report) => {
                done_seen = true;
                // A queued tool record that still cannot be written is a
                // visible turn failure, never a silent hole in the
                // transcript.
                let persisted = engine.persist_pending_transcript().is_ok();
                let used_model = report.model_id.clone().or_else(|| Some(model_id.clone()));
                // The final answer is the last round's message; an empty
                // final (a tools-only abort) adds nothing.
                let assistant = if report.final_message.trim().is_empty() {
                    None
                } else {
                    let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
                    Some((
                        message_id,
                        redact_with_keys(&report.final_message, &keys),
                        used_model.clone(),
                    ))
                };
                let completed = report.summary.completed && persisted;
                auto_dispatch_queue =
                    completed && !matches!(report.end, skarn_ai::TurnEnd::StoppedByUser);
                let end_message = if persisted {
                    redact_with_keys(&report.end.toast(), &keys)
                } else {
                    "Could not persist tool records; credential store unavailable.".into()
                };
                let turn_error =
                    if completed || matches!(report.end, skarn_ai::TurnEnd::StoppedByUser) {
                        None
                    } else {
                        Some(ProtocolErrorDto {
                            code: if !persisted {
                                "session_persistence_failed".into()
                            } else {
                                report
                                    .error_code
                                    .clone()
                                    .unwrap_or_else(|| "agent_turn_failed".into())
                            },
                            message: end_message.clone(),
                            retryable: !persisted || !report.is_auth_error,
                            is_auth_error: persisted && report.is_auth_error,
                            http_status: if persisted { report.http_status } else { None },
                        })
                    };
                let partial_tool_history = if !report.end.is_completed() {
                    extract_partial_tool_history(
                        &report.conversation,
                        initial_conv_len,
                        compacted,
                        &keys,
                    )
                } else {
                    Vec::new()
                };
                engine.finish_agent(
                    &request_id,
                    &session_id,
                    assistant,
                    partial_tool_history,
                    turn_error.clone(),
                    report.latest_usage,
                );
                let context_usage = engine.session_context_usage(&session_id);
                if final_text.is_empty() && !report.final_message.trim().is_empty() {
                    let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
                    log.record_session(
                        FrontendEvent::ChatDelta(ChatDeltaDto {
                            request_id: request_id.clone(),
                            session_id: session_id.clone(),
                            turn_id: turn_id.clone(),
                            message_id,
                            sequence: 1,
                            text: redact_with_keys(&report.final_message, &keys),
                        }),
                        Some(request_id.clone()),
                        session_id.clone(),
                    );
                }
                log.record_session(
                    FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        total_tokens: report.summary.tokens,
                        cost_usd: report.summary.cost_usd,
                        num_tools: report.summary.tools_used,
                        approved: report.summary.approved,
                        denied: report.summary.denied,
                        completed,
                        end_message,
                        model_id: used_model,
                        error: turn_error,
                        context_usage,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
                break;
            }
        }
    }

    // Always join the loop task (the worker-died pattern, PLAN.md §8): a
    // turn whose event channel closed before `TurnDone` still gets one
    // terminal event — from the report if it completed, else a synthetic
    // `Failed`.
    if !done_seen {
        if failure.is_none() && !delta_buffer.pending.is_empty() {
            let text = delta_buffer.push("", &api_key, true);
            final_text.push_str(&text);
            delta_seq += 1;
            let message_id = current_message.get_or_insert_with(fresh_message_id).clone();
            log.record_session(
                FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: request_id.clone(),
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    message_id,
                    sequence: delta_seq,
                    text,
                }),
                Some(request_id.clone()),
                session_id.clone(),
            );
        }
        if failure.is_none() && engine.persist_pending_transcript().is_err() {
            // The keyring stayed unavailable for the whole turn: report the
            // unwritten tool records instead of ending as if they landed.
            failure = Some("Could not persist tool records; credential store unavailable.");
        }
        let (
            summary,
            end_message,
            used_model,
            raw_err_code,
            raw_is_auth,
            raw_http_status,
            partial_conv,
        ) = if let Some(message) = failure {
            (
                AgentSummary {
                    iterations: 0,
                    tools_used: 0,
                    approved: 0,
                    denied: 0,
                    tokens: 0,
                    cost_usd: 0.0,
                    completed: false,
                },
                message.to_owned(),
                Some(model_id.clone()),
                Some("agent_turn_failed".to_owned()),
                false,
                None,
                None,
            )
        } else {
            match join.await {
                Ok(report) => (
                    report.summary,
                    report.end.toast(),
                    report.model_id.or_else(|| Some(model_id.clone())),
                    report.error_code,
                    report.is_auth_error,
                    report.http_status,
                    (!report.end.is_completed()).then_some(report.conversation),
                ),
                Err(join_error) => (
                    AgentSummary {
                        iterations: 0,
                        tools_used: 0,
                        approved: 0,
                        denied: 0,
                        tokens: 0,
                        cost_usd: 0.0,
                        completed: false,
                    },
                    format!("agent worker died: {join_error}"),
                    Some(model_id.clone()),
                    Some("agent_worker_died".to_owned()),
                    false,
                    None,
                    None,
                ),
            }
        };
        let keys = engine
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let partial_tool_history = partial_conv
            .as_deref()
            .map(|conv| extract_partial_tool_history(conv, initial_conv_len, compacted, &keys))
            .unwrap_or_default();
        let redacted_end = redact_with_keys(&end_message, &keys);
        let turn_error = if summary.completed {
            None
        } else {
            Some(ProtocolErrorDto {
                code: raw_err_code.unwrap_or_else(|| "agent_turn_failed".into()),
                message: redacted_end.clone(),
                retryable: !raw_is_auth,
                is_auth_error: raw_is_auth,
                http_status: raw_http_status,
            })
        };
        auto_dispatch_queue = summary.completed && turn_error.is_none();
        let assistant = if final_text.is_empty() {
            None
        } else {
            Some((fresh_message_id(), final_text.clone(), used_model.clone()))
        };
        engine.finish_agent(
            &request_id,
            &session_id,
            assistant,
            partial_tool_history,
            turn_error.clone(),
            None,
        );
        let context_usage = engine.session_context_usage(&session_id);
        log.record_session(
            FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id,
                total_tokens: summary.tokens,
                cost_usd: summary.cost_usd,
                num_tools: summary.tools_used,
                approved: summary.approved,
                denied: summary.denied,
                completed: summary.completed,
                end_message: redacted_end,
                model_id: used_model,
                error: turn_error,
                context_usage,
            }),
            Some(request_id),
            session_id.clone(),
        );
    }
    if auto_dispatch_queue {
        crate::async_rt::spawn_blocking(move || engine.kick_queue(log, &session_id));
    } else {
        engine.pause_queue(&session_id);
    }
}
