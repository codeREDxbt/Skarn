//! Durable agent sessions (ARCHITECTURE.md §19.1, ROADMAP.md Phase 9d).
//!
//! A session is the unit the agent works in: a transcript, a todo list, a
//! mode, a plan, parked cards, the model, and the grown conversation. This
//! module owns the on-disk half:
//!
//! ```text
//! .skarn/agent-sessions/{session_id}/
//!   transcript.jsonl   user / assistant / tool / tool_calls records
//!   todos.json         the todo list
//!   state.json         title, model, mode, plan, open parks, compaction
//! ```
//!
//! Invariants:
//! - the transcript is append-only while a turn runs (one `sync_data()` per
//!   record); a torn tail is ignored on load and truncated before the next
//!   append, never guessed at;
//! - the full transcript is preserved across compaction — compaction writes
//!   a cursor to `state.json`, it never rewrites history;
//! - the session auto-approve flag has no field here, by construction: trust
//!   is session/process state only, so it cannot be restored from disk;
//! - the API key is never a field. A store built with
//!   [`AgentSessionStore::with_redaction_key`] additionally scrubs the key
//!   from every string it writes (defence in depth for model-echoed text).

mod clock;
mod compaction;
mod handoff;
mod store;
mod store_io;
mod types;

#[cfg(test)]
mod tests;

/// Root of the durable session store, workspace-relative.
pub const AGENT_SESSIONS_DIR: &str = ".skarn/agent-sessions";
/// Legacy v1 durable session store root kept for non-destructive read fallback.
pub const LEGACY_AGENT_SESSIONS_DIR: &str = ".selora/agent-sessions"; // skarn-v1-migration-compat
/// The append-only transcript file.
pub const TRANSCRIPT_FILE: &str = "transcript.jsonl";
/// The todo list file.
pub const TODOS_FILE: &str = "todos.json";
/// The session metadata file.
pub const STATE_FILE: &str = "state.json";
/// The on-disk schema. A bump refuses to load older stores.
pub const SESSION_SCHEMA: u32 = 1;

/// Compaction fires at this fraction of the context budget (§19.5: ~80%).
pub const COMPACTION_THRESHOLD: f64 = 0.80;
/// UI / telemetry context window compaction alert ratio (auto-compacts at 85%).
pub const CONTEXT_COMPACTION_THRESHOLD_RATIO: f32 = 0.85;
/// The default number of recent messages carried after the summary.
pub const COMPACTION_KEEP_LAST: usize = 6;
/// Upper bound for the generated summary, in characters.
pub const MAX_SUMMARY_CHARS: usize = 4_000;

pub use clock::{current_local_date_line, days_from_civil, format_local_date_line, now_millis};
pub use compaction::{
    bound_summary, compact_conversation, compacted_conversation, project_context_window_usage,
    should_compact, summary_request, CompactionError, CompactionOutcome,
    ContextWindowProjectionInput, ContextWindowUsage,
};
pub use handoff::{
    build_handoff_summary_with_fallback, extractive_handoff_summary, handoff_summary_request,
    should_compact_for_handoff,
};
pub use store::AgentSessionStore;
#[cfg(test)]
pub use types::TodoStatus;
pub use types::{
    transcript_conversation, AgentSessionMode, AgentSessionState, AgentSessionSummary,
    CompactionCursor, LoadedAgentSession, ModelHandoffEvent, ModelHandoffMode, ParkSummary,
    ParkedCard, PlanState, PlanStatus, SessionErrorInfo, TodoItem, TranscriptContextMention,
    TranscriptEntry, TranscriptImageAttachment, TranscriptLoad, WorkspaceIsolation,
};
