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
pub mod metadata_http;
pub mod model_catalog;
pub mod reasoning;
mod sse;
mod types;
pub mod updates;

pub use agent::turn::estimate_conversation_tokens;
pub use agent::{
    bound_summary, build_handoff_summary_with_fallback, card_risk_reasons, classify_bash_command,
    compact_conversation, compacted_conversation, current_local_date_line, days_from_civil,
    decode_permission_mode, denied_result, encode_permission_mode, execute_approved, execute_tool,
    extractive_handoff_summary, format_local_date_line, handoff_summary_request, new_store,
    now_millis, plan, plan_approved_result, project_context_window_usage, revise_plan_result,
    run_agent_turn, sanitize_tool_call_pairs, should_compact, should_compact_for_handoff,
    spawn_agent_turn, summary_request, tool_manifest, transcript_conversation, wait_tool_result,
    wait_tool_spec, AgentDecision, AgentEvent, AgentQuestion, AgentSessionMode, AgentSessionState,
    AgentSessionStore, AgentSessionSummary, AgentSummary, AgentToolSettings, AgentTurn,
    AgentTurnReport, AgentTurnState, ApprovalCard, ApprovalId, ArtifactRef, BashAbortHandle,
    BashClassification, CancelToken, ChatStream, ChildId, ChildOutcome, ChildState,
    ClientChatStream, CompactionConfig, CompactionCursor, CompactionError, CompactionOutcome,
    CompletionDisposition, ContextWindowProjectionInput, ContextWindowUsage, LatestRoundUsage,
    LoadedAgentSession, ModelHandoffEvent, ModelHandoffMode, ParkSummary, ParkedCard, PlanDraft,
    PlanPhase, PlanSession, PlanSnapshot, PlanState, PlanStatus, PlanStore, QuestionCard,
    QuestionOption, RouterToolRunner, SessionErrorInfo, SpawnError, SpawnRequest, SubagentActivity,
    SubagentActivityKind, SubagentBackend, SubagentCard, SubagentCompletion, SubagentControlError,
    SubagentEvent, SubagentHandle, SubagentPolicy, SubagentProgress, SubagentRunState,
    SubagentRuntime, SubagentSession, SubagentTerminalStatus, TodoItem, TodoStatus, ToolContext,
    ToolDecisionTrace, ToolOutcome, ToolRunner, TranscriptContextMention, TranscriptEntry,
    TranscriptImageAttachment, TranscriptLoad, TurnCaps, TurnDecision, TurnEnd, TurnInput,
    WaitError, WaitOutcome, WorkspaceIsolation, AGENT_SESSIONS_DIR, COMPACTION_KEEP_LAST,
    COMPACTION_THRESHOLD, CONTEXT_COMPACTION_THRESHOLD_RATIO, DEFAULT_QUESTION_TIMEOUT_SECS,
    DEFAULT_WAIT_TIMEOUT, DENIED_MESSAGE, MAX_SUMMARY_CHARS, MAX_WAIT_TIMEOUT,
    QUESTION_AUTO_CONTINUE_MESSAGE, SESSION_SCHEMA, STATE_FILE, TODOS_FILE, TRANSCRIPT_FILE,
    WAIT_TOOL_NAME,
};
pub use agent::{
    format_subagent_completion, format_tool_activity_ticker, question_answer_result,
    run_subagent_turn, run_subagent_turn_blocking, spawn_child_turn, strip_think_blocks,
};
pub use chat_types::{
    repair_json_arguments, ToolCall, ToolCallAccumulator, ToolCallId, ToolResult, ToolSpec,
};
pub use client::{
    apply_catalog_policy, apply_model_policy, classify_failure, extract_http_status,
    handoff_boundary_prompt, inject_handoff_boundary_before_last_user, is_auth_failure, is_timeout,
    normalize_conversation_for_handoff, safe_provider_label, scrub_non_portable_thinking,
    user_message, GatewayFailure, SkarnClient, ToolProbeOutcome, TIMEOUT_MARKER,
};
pub use decision_providers::{
    validate_decision_endpoint_url, CustomAuthHeaderMode, CustomDecisionConfig,
    CustomDecisionProvider, GeminiDecisionsConfig, GeminiDecisionsProvider, GeminiTierMode,
    JevConfig, JevDecisionProvider, ReqwestLayaDownloader, DEFAULT_GEMINI_DECISIONS_ENDPOINT,
    DEFAULT_GEMINI_DECISIONS_MODEL, DEFAULT_JEV_ENDPOINT, DEFAULT_JEV_MODEL,
    GEMINI_DECISIONS_PAID_INPUT_USD_PER_M,
};
pub use metadata_http::fetch_bounded_metadata_text;
pub use model_catalog::{
    apply_catalog_resolution, classify_model_category, infer_provider_id,
    is_known_tool_capable_family, known_context_window, resolve_catalog_capability,
    CatalogResolution,
};
pub use reasoning::{
    apply_provider_reasoning_policy, infer_reasoning_capability, infer_vision_support,
    is_valid_openai_reasoning_effort, normalize_reasoning_effort, resolve_effort_for_capability,
    ProviderKind, ReasoningCapability, ReasoningKind,
};
pub use sse::{
    parse_sse_event, split_think_content_safe, SseEvent, ThinkSplitChunk, ThinkTagStreamSplitter,
    MAX_DATA_FIELD_BYTES,
};
pub use types::{
    compute_cost_usd, scrub_image_data_urls, validate_image_attachment, ChatEvent, ChatMessage,
    ChatReceipt, ChatRequest, ImageAttachment, Model, ModelCategory, ModelId, Role, SkarnStatus,
    ToolCapability, ToolSupportStatus, ALLOWED_IMAGE_MIMES, MAX_IMAGES_PER_MESSAGE,
    MAX_IMAGE_BYTES,
};
pub use updates::{check_latest_release, ReleaseInfo};
