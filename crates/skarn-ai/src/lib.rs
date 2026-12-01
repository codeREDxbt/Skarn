//! Skarn AI — OpenAI/Anthropic-compatible BYOK provider client.
//!
//! Responsibility (PLAN.md §5): `GET /v1/models`,
//! `POST /v1/chat/completions` (streaming + non-streaming), the ghost-text
//! provider, and the cost meter. Depends only on `skarn-core` (the error
//! contract) plus the networking stack.
//!
//! Phase 1b (this implementation) covers the gateway client and the SSE
//! stream: [`SkarnClient`], [`parse_sse_event`] and the §11 data model.
//! Ghost text and the settings-backed cost cache land in Phase 4.
//!
//! The SSE parser is a pure function over a byte buffer (`sse` module) and is
//! unit-tested against the mandatory RISKS.md §3 fixture list.

#![forbid(unsafe_code)]

mod agent;
mod chat_types;
mod client;
pub mod decision_providers;
pub mod model_catalog;
pub mod reasoning;
mod sse;
mod types;
pub mod updates;

pub use agent::{
    bound_summary, compact_conversation, compacted_conversation, denied_result, execute_approved,
    execute_tool, new_store, now_millis, plan, plan_approved_result, revise_plan_result,
    run_agent_turn, should_compact, spawn_agent_turn, summary_request, tool_manifest,
    transcript_conversation, wait_tool_result, wait_tool_spec, AgentDecision, AgentEvent,
    AgentQuestion, AgentSessionMode, AgentSessionState, AgentSessionStore, AgentSessionSummary,
    AgentSummary, AgentToolSettings, AgentTurn, AgentTurnReport, AgentTurnState, ApprovalCard,
    ApprovalId, ArtifactRef, BashAbortHandle, CancelToken, ChatStream, ChildId, ChildOutcome,
    ChildState, ClientChatStream, CompactionConfig, CompactionCursor, CompactionError,
    CompactionOutcome, CompletionDisposition, LoadedAgentSession, ParkSummary, ParkedCard,
    PlanDraft, PlanPhase, PlanSession, PlanSnapshot, PlanState, PlanStatus, PlanStore,
    QuestionCard, QuestionOption, RouterToolRunner, SessionErrorInfo, SpawnError, SpawnRequest,
    SubagentActivity, SubagentActivityKind, SubagentBackend, SubagentCard, SubagentCompletion,
    SubagentControlError, SubagentEvent, SubagentHandle, SubagentPolicy, SubagentRunState,
    SubagentRuntime, SubagentSession, TodoItem, TodoStatus, ToolContext, ToolDecisionTrace,
    ToolOutcome, ToolRunner, TranscriptEntry, TranscriptLoad, TurnCaps, TurnDecision, TurnEnd,
    TurnInput, WaitError, WaitOutcome, AGENT_SESSIONS_DIR, COMPACTION_KEEP_LAST,
    COMPACTION_THRESHOLD, DEFAULT_QUESTION_TIMEOUT_SECS, DEFAULT_WAIT_TIMEOUT, DENIED_MESSAGE,
    MAX_SUMMARY_CHARS, MAX_WAIT_TIMEOUT, QUESTION_AUTO_CONTINUE_MESSAGE, SESSION_SCHEMA,
    STATE_FILE, TODOS_FILE, TRANSCRIPT_FILE, WAIT_TOOL_NAME,
};
pub use agent::{
    format_subagent_completion, question_answer_result, run_subagent_turn,
    run_subagent_turn_blocking, spawn_child_turn,
};
pub use chat_types::{ToolCall, ToolCallAccumulator, ToolCallId, ToolResult, ToolSpec};
pub use client::{
    apply_catalog_policy, apply_model_policy, classify_failure, extract_http_status,
    is_auth_failure, is_timeout, safe_provider_label, user_message, GatewayFailure, SkarnClient,
    ToolProbeOutcome, TIMEOUT_MARKER,
};
pub use reasoning::{
    apply_provider_reasoning_policy, infer_reasoning_capability, infer_vision_support,
    is_valid_openai_reasoning_effort, normalize_reasoning_effort, resolve_effort_for_capability,
    ProviderKind, ReasoningCapability, ReasoningKind,
};
pub use sse::{parse_sse_event, SseEvent, MAX_DATA_FIELD_BYTES};
pub use model_catalog::{
    apply_catalog_resolution, classify_model_category, infer_provider_id,
    is_known_tool_capable_family, known_context_window, resolve_catalog_capability,
    CatalogResolution,
};
pub use types::{
    compute_cost_usd, scrub_image_data_urls, validate_image_attachment, ChatEvent, ChatMessage,
    ChatReceipt, ChatRequest, ImageAttachment, Model, ModelCategory, ModelId, Role, SkarnStatus,
    ToolCapability, ToolSupportStatus, ALLOWED_IMAGE_MIMES, MAX_IMAGES_PER_MESSAGE,
    MAX_IMAGE_BYTES,
};
pub use updates::{check_latest_release, ReleaseInfo};
pub use decision_providers::{
    validate_decision_endpoint_url, CustomAuthHeaderMode, CustomDecisionConfig,
    CustomDecisionProvider, GeminiDecisionsConfig, GeminiDecisionsProvider, GeminiTierMode,
    JevConfig, JevDecisionProvider, ReqwestLayaDownloader, DEFAULT_GEMINI_DECISIONS_ENDPOINT,
    DEFAULT_GEMINI_DECISIONS_MODEL, DEFAULT_JEV_ENDPOINT, DEFAULT_JEV_MODEL,
    GEMINI_DECISIONS_PAID_INPUT_USD_PER_M,
};
