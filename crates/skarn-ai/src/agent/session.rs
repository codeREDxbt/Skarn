//! Durable agent sessions (ARCHITECTURE.md Â§19.1, ROADMAP.md Phase 9d).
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
//! - the full transcript is preserved across compaction â€” compaction writes
//!   a cursor to `state.json`, it never rewrites history;
//! - the session auto-approve flag has no field here, by construction: trust
//!   is session/process state only, so it cannot be restored from disk;
//! - the API key is never a field. A store built with
//!   [`AgentSessionStore::with_redaction_key`] additionally scrubs the key
//!   from every string it writes (defence in depth for model-echoed text).

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use skarn_core::SkarnError;
use tokio::sync::mpsc;

use super::turn::ChatStream;
use super::ApprovalCard;
use crate::chat_types::ToolCall;
use crate::types::{ChatEvent, ChatMessage, ChatRequest, Role};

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
/// Non-destructive tombstone file inside `.skarn/agent-sessions` recording
/// deleted legacy session IDs so the read-only legacy fallback stays intact
/// without resurrecting deleted threads on resync or restart.
const DELETED_LEGACY_FILE: &str = ".deleted-legacy.json";
/// The on-disk schema. A bump refuses to load older stores.
pub const SESSION_SCHEMA: u32 = 1;

/// Compaction fires at this fraction of the context budget (Â§19.5: ~80%).
pub const COMPACTION_THRESHOLD: f64 = 0.80;
/// UI / telemetry context window compaction alert ratio (auto-compacts at 85%).
pub const CONTEXT_COMPACTION_THRESHOLD_RATIO: f32 = 0.85;
/// The default number of recent messages carried after the summary.
pub const COMPACTION_KEEP_LAST: usize = 6;
/// Upper bound for the generated summary, in characters.
pub const MAX_SUMMARY_CHARS: usize = 4_000;

/// Wall-clock milliseconds since the Unix epoch (the store's timestamp unit).
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Howard Hinnant's `civil_from_days`: `(year, month, day)` from days since `1970-01-01`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

/// Inverse of [`civil_from_days`]: days since `1970-01-01` for a proleptic Gregorian date.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Format a single-line runtime context header with date-only granularity so
/// provider prompt caches stay warm across turns on the same local calendar day:
/// `Current local date: YYYY-MM-DD (Weekday), UTC+HH:MM`.
pub fn format_local_date_line(utc_secs: i64, utc_offset_minutes: i32) -> String {
    const WEEKDAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let local_secs = utc_secs.saturating_add(i64::from(utc_offset_minutes) * 60);
    let days = local_secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    // 1970-01-01 was a Thursday (index 4).
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let sign = if utc_offset_minutes >= 0 { '+' } else { '-' };
    let abs_mins = utc_offset_minutes.unsigned_abs();
    let offset_hours = abs_mins / 60;
    let offset_mins = abs_mins % 60;
    format!(
        "Current local date: {year:04}-{month:02}-{day:02} ({weekday}), UTC{sign}{offset_hours:02}:{offset_mins:02}"
    )
}

/// Current local calendar date + UTC offset line (`Current local date: YYYY-MM-DD (Weekday), UTC±HH:MM`).
pub fn current_local_date_line(utc_offset_minutes: Option<i32>) -> String {
    let utc_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    format_local_date_line(utc_secs, utc_offset_minutes.unwrap_or(0))
}

/// The persisted session mode. `Autopilot` is deliberately absent: unrestricted
/// autopilot is session-scoped trust, never a durable agent-session-store mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSessionMode {
    #[default]
    #[serde(alias = "ask_before_changes", alias = "review", alias = "ask")]
    Execute,
    #[serde(alias = "read_only")]
    Explore,
    Plan,
    #[serde(
        alias = "auto_edit",
        alias = "auto",
        alias = "accept_edits",
        alias = "auto_edits"
    )]
    AutoEdit,
}

impl AgentSessionMode {
    /// The wire spelling used by the resume picker.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Execute => "execute",
            Self::Explore => "explore",
            Self::Plan => "plan",
            Self::AutoEdit => "auto_edit",
        }
    }
}

/// The session's plan state (Phase 9b's plan/apply split, persisted here).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    #[default]
    None,
    Proposed,
    Approved,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlanState {
    #[serde(default)]
    pub status: PlanStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

// Phase 9b owns the todo shape (`plan::TodoItem`); durable sessions persist
// the same type so the transcript, the tool and the UI cannot drift.
pub use super::plan::{TodoItem, TodoStatus};

impl TodoStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in progress",
            Self::Completed => "completed",
            Self::Blocked => "blocked",
        }
    }
}

/// A card parked when the session was last written. A restored park is a
/// historical fact: it is shown once, is never auto-executed, and any
/// decision on it expires without reaching a turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParkedCard {
    Approval {
        approval_id: String,
        tool_name: String,
        card: ApprovalCard,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
        #[serde(default)]
        created_at: u64,
    },
    Question {
        question_id: String,
        prompt: String,
        #[serde(default)]
        options: Vec<String>,
        #[serde(default)]
        created_at: u64,
    },
}

impl ParkedCard {
    /// The one-line label the resume picker shows.
    pub fn summary(&self) -> String {
        match self {
            Self::Approval {
                tool_name, card, ..
            } => match card {
                ApprovalCard::Diff { path, .. } | ApprovalCard::Delete { path } => {
                    format!("{tool_name} {path}")
                }
                ApprovalCard::Command { command } => format!("{tool_name} {command}"),
                ApprovalCard::Plan { steps, .. } => {
                    format!("{tool_name} plan with {} step(s)", steps.len())
                }
                ApprovalCard::Workflow { name, .. } => format!("{tool_name} {name}"),
                ApprovalCard::Question(card) => card
                    .questions
                    .first()
                    .map(|question| format!("{tool_name} {}", question.question))
                    .unwrap_or_else(|| format!("{tool_name} question")),
            },
            Self::Question { prompt, .. } => prompt.clone(),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Approval { .. } => "approval",
            Self::Question { .. } => "question",
        }
    }
}

/// Safe metadata for an attached user image stored alongside `transcript.jsonl`.
///
/// The base64 payload lives in `<session_dir>/attachments/<id>.b64` rather than
/// inline in `transcript.jsonl`, keeping transcript logs compact and free of raw
/// base64 blobs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptImageAttachment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub size_bytes: usize,
}

/// Safe user-message context mention badge preserved in transcript history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptContextMention {
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<String>,
}

/// One transcript record (`transcript.jsonl`, one JSON object per line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptEntry {
    User {
        id: String,
        timestamp: u64,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<TranscriptImageAttachment>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        context_mentions: Vec<TranscriptContextMention>,
    },
    Assistant {
        id: String,
        timestamp: u64,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_calls: Option<Vec<ToolCall>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
    },
    /// The model's tool-call batch for one round (ordered before its results).
    ToolCalls {
        id: String,
        timestamp: u64,
        calls: Vec<ToolCall>,
    },
    Tool {
        id: String,
        timestamp: u64,
        call_id: String,
        ok: bool,
        content: String,
    },
    /// Pass H1: Durable mid-session model handoff boundary record.
    ModelHandoff {
        id: String,
        timestamp: u64,
        from_model_id: String,
        to_model_id: String,
        #[serde(default)]
        mode: ModelHandoffMode,
        #[serde(default)]
        estimated_tokens: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
}

impl TranscriptEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::Assistant { id, .. }
            | Self::ToolCalls { id, .. }
            | Self::Tool { id, .. }
            | Self::ModelHandoff { id, .. } => id,
        }
    }

    pub fn timestamp(&self) -> u64 {
        match self {
            Self::User { timestamp, .. }
            | Self::Assistant { timestamp, .. }
            | Self::ToolCalls { timestamp, .. }
            | Self::Tool { timestamp, .. }
            | Self::ModelHandoff { timestamp, .. } => *timestamp,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelHandoffMode {
    #[default]
    Carried,
    Compacted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelHandoffEvent {
    pub from_model_id: String,
    pub to_model_id: String,
    #[serde(default)]
    pub mode: ModelHandoffMode,
    #[serde(default)]
    pub estimated_tokens: u64,
    #[serde(default)]
    pub timestamp: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Structured transient error metadata persisted for a session's last failed turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionErrorInfo {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub is_auth_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

/// Workspace isolation mode for durable agent sessions (mirrors
/// `skarn_protocol::WorkspaceIsolation` without adding a dependency edge).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceIsolation {
    #[default]
    Direct,
    Worktree,
}

pub const DEFAULT_NATIVE_PLANE_ID: &str = "native_skarn";

fn default_native_plane_id() -> String {
    DEFAULT_NATIVE_PLANE_ID.to_owned()
}

/// The persisted session metadata (never trust: no auto-approve field).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionState {
    pub schema: u32,
    pub session_id: String,
    pub title: String,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: AgentSessionMode,
    #[serde(default)]
    pub plan: PlanState,
    /// Open approval/question parks. A restore surfaces these but never
    /// executes them.
    #[serde(default)]
    pub parks: Vec<ParkedCard>,
    #[serde(default)]
    pub compaction: CompactionCursor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<SessionErrorInfo>,
    /// Pass H1: Owning project folder path (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Pass H1: Durable mid-session model handoff boundaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff_events: Vec<ModelHandoffEvent>,
    /// Latest provider token usage observed on the session's most recent turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_usage: Option<crate::types::LatestRoundUsage>,
    /// `true` once the user explicitly renamed this session (auto-titling must never overwrite it).
    #[serde(default)]
    pub title_is_custom: bool,
    /// Execution plane assigned to this session (defaults to `"native_skarn"`).
    #[serde(default = "default_native_plane_id")]
    pub plane_id: String,
    /// Workspace isolation mode (`direct` by default, `worktree` when isolated).
    #[serde(default)]
    pub workspace_isolation: WorkspaceIsolation,
    /// Linked Git worktree path when `workspace_isolation == Worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// Branch checked out in the managed worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    /// Main repository root from which the managed worktree was branched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_repo_root: Option<String>,
}

impl AgentSessionState {
    /// Canonical effective workspace root for this durable session.
    pub fn effective_workspace_root(&self) -> Option<&str> {
        if self.workspace_isolation == WorkspaceIsolation::Worktree {
            if let Some(wt) = self
                .worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                return Some(wt);
            }
        }
        self.project_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompactionCursor {
    #[serde(default)]
    pub compacted_at: u64,
    #[serde(default)]
    pub messages_before: usize,
    #[serde(default)]
    pub messages_after: usize,
    #[serde(default)]
    pub summary_chars: usize,
    #[serde(default)]
    pub keep_last: usize,
}

impl CompactionCursor {
    pub fn is_compacted(&self) -> bool {
        self.compacted_at != 0
    }
}

/// What a resume picker needs without loading the transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionSummary {
    pub session_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub mode: AgentSessionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<ParkSummary>,
    pub compacted: bool,
    pub message_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Pass H1: Owning project folder path (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// `true` once the user explicitly renamed this session.
    #[serde(default)]
    pub title_is_custom: bool,
    /// Execution plane assigned to this session (defaults to `"native_skarn"`).
    #[serde(default = "default_native_plane_id")]
    pub plane_id: String,
    /// Workspace isolation mode (`direct` by default, `worktree` when isolated).
    #[serde(default)]
    pub workspace_isolation: WorkspaceIsolation,
    /// Linked Git worktree path when `workspace_isolation == Worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// Branch checked out in the managed worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    /// Main repository root from which the managed worktree was branched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_repo_root: Option<String>,
}

impl AgentSessionSummary {
    /// Canonical effective workspace root for this session summary.
    pub fn effective_workspace_root(&self) -> Option<&str> {
        if self.workspace_isolation == WorkspaceIsolation::Worktree {
            if let Some(wt) = self
                .worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                return Some(wt);
            }
        }
        self.project_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkSummary {
    pub kind: String,
    pub summary: String,
}

/// A transcript load result, including tail-recovery information.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptLoad {
    pub entries: Vec<TranscriptEntry>,
    /// Byte length of the valid, parseable prefix.
    pub valid_bytes: usize,
    /// `true` when unparseable bytes were dropped from the tail.
    pub recovered_tail: bool,
}

/// A fully loaded session.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedAgentSession {
    pub state: AgentSessionState,
    pub todos: Vec<TodoItem>,
    pub transcript: TranscriptLoad,
}

impl LoadedAgentSession {
    /// The transcript as request messages. A `ToolCalls` record attaches to
    /// the preceding assistant message (its natural place in the wire shape).
    pub fn conversation(&self) -> Vec<ChatMessage> {
        transcript_conversation(&self.transcript.entries)
    }
}

/// Convert transcript records into the chat wire shape.
pub fn transcript_conversation(entries: &[TranscriptEntry]) -> Vec<ChatMessage> {
    let mut messages: Vec<ChatMessage> = Vec::new();
    for entry in entries {
        match entry {
            TranscriptEntry::User { content, .. } => messages.push(ChatMessage::user(content)),
            TranscriptEntry::Assistant {
                content,
                tool_calls,
                ..
            } => {
                let mut message = ChatMessage::assistant(content);
                message.tool_calls = tool_calls.clone();
                messages.push(message);
            }
            TranscriptEntry::ToolCalls { calls, .. } => {
                // Merge into the immediately preceding assistant message when
                // it has no calls yet; otherwise start an assistant message
                // so the result pairing stays valid.
                let attached = messages
                    .last_mut()
                    .filter(|message| message.role == Role::Assistant)
                    .map(|message| {
                        if message.tool_calls.is_none() {
                            message.tool_calls = Some(calls.clone());
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !attached {
                    let mut message = ChatMessage::assistant("");
                    message.tool_calls = Some(calls.clone());
                    messages.push(message);
                }
            }
            TranscriptEntry::Tool {
                call_id, content, ..
            } => messages.push(ChatMessage::tool_result(call_id, content)),
            TranscriptEntry::ModelHandoff {
                from_model_id,
                to_model_id,
                summary,
                ..
            } => {
                crate::client::normalize_conversation_for_handoff(&mut messages);
                messages.push(ChatMessage::system(crate::client::handoff_boundary_prompt(
                    from_model_id,
                    to_model_id,
                    summary.as_deref(),
                )));
            }
        }
    }
    messages
}

fn store_project_basename(path: &Path) -> String {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let rendered = path.to_string_lossy();
    let trimmed = rendered.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        rendered.into_owned()
    } else {
        trimmed.to_owned()
    }
}

/// The durable store rooted at one workspace or scratch directory.
#[derive(Clone)]
pub struct AgentSessionStore {
    root: PathBuf,
    /// Optional legacy `.selora/agent-sessions` root for non-destructive reads. // skarn-v1-migration-compat
    legacy_root: Option<PathBuf>,
    redaction_keys: Vec<String>,
    project_path: Option<String>,
    project_name: Option<String>,
}

impl std::fmt::Debug for AgentSessionStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentSessionStore")
            .field("root", &self.root)
            .field("project_path", &self.project_path)
            .finish_non_exhaustive()
    }
}

impl AgentSessionStore {
    /// A store writing to `<workspace_root>/.skarn/agent-sessions`, with
    /// non-destructive read fallback to `<workspace_root>/.selora/agent-sessions`. // skarn-v1-migration-compat
    pub fn new(workspace_root: impl AsRef<Path>) -> Self {
        let ws = workspace_root.as_ref();
        let project_path = Some(ws.to_string_lossy().into_owned());
        let project_name = Some(store_project_basename(ws));
        Self {
            root: ws.join(AGENT_SESSIONS_DIR),
            legacy_root: Some(ws.join(LEGACY_AGENT_SESSIONS_DIR)),
            redaction_keys: Vec::new(),
            project_path,
            project_name,
        }
    }

    /// A store rooted directly at `store_root` (e.g. `<app_data_dir>/scratch-sessions`)
    /// with `project_path = None` (`No Project / Scratch` mode).
    pub fn from_store_root(store_root: impl AsRef<Path>) -> Self {
        Self {
            root: store_root.as_ref().to_path_buf(),
            legacy_root: None,
            redaction_keys: Vec::new(),
            project_path: None,
            project_name: None,
        }
    }

    pub fn with_project_metadata(
        mut self,
        project_path: Option<String>,
        project_name: Option<String>,
    ) -> Self {
        self.project_path = project_path;
        self.project_name = project_name;
        self
    }

    pub fn project_path(&self) -> Option<&str> {
        self.project_path.as_deref()
    }

    pub fn project_name(&self) -> Option<&str> {
        self.project_name.as_deref()
    }

    /// Scrub this key from every string the store writes. The key is never a
    /// persisted field; this is defence in depth.
    pub fn with_redaction_key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        if !key.is_empty() && !self.redaction_keys.contains(&key) {
            self.redaction_keys.push(key);
        }
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/{session_id}` after validating the id cannot escape the root.
    pub fn session_dir(&self, session_id: &str) -> Result<PathBuf, SkarnError> {
        validate_session_id(session_id)?;
        Ok(self.root.join(session_id))
    }

    /// Path to `<root>/.deleted-legacy.json` when this store has a legacy fallback.
    fn deleted_legacy_path(&self) -> Option<PathBuf> {
        self.legacy_root
            .as_ref()
            .map(|_| self.root.join(DELETED_LEGACY_FILE))
    }

    fn load_deleted_legacy(&self) -> HashSet<String> {
        let Some(path) = self.deleted_legacy_path() else {
            return HashSet::new();
        };
        let Ok(text) = fs::read_to_string(path) else {
            return HashSet::new();
        };
        serde_json::from_str::<Vec<String>>(&text)
            .map(|ids| ids.into_iter().collect())
            .unwrap_or_default()
    }

    fn save_deleted_legacy(&self, ids: &HashSet<String>) -> Result<(), SkarnError> {
        let Some(path) = self.deleted_legacy_path() else {
            return Ok(());
        };
        fs::create_dir_all(&self.root)?;
        let mut sorted: Vec<&String> = ids.iter().collect();
        sorted.sort();
        let json = serde_json::to_string_pretty(&sorted)
            .map_err(|error| SkarnError::Config(format!("deleted legacy tombstones: {error}")))?;
        atomic_write(&path, json.as_bytes())
    }

    fn record_deleted_legacy(&self, session_id: &str) -> Result<(), SkarnError> {
        let mut ids = self.load_deleted_legacy();
        if ids.insert(session_id.to_owned()) {
            self.save_deleted_legacy(&ids)?;
        }
        Ok(())
    }

    fn clear_deleted_legacy(&self, session_id: &str) -> Result<(), SkarnError> {
        let Some(path) = self.deleted_legacy_path() else {
            return Ok(());
        };
        if !path.is_file() {
            return Ok(());
        }
        let mut ids = self.load_deleted_legacy();
        if ids.remove(session_id) {
            self.save_deleted_legacy(&ids)?;
        }
        Ok(())
    }

    /// Resolve the session directory for reads: primary `.skarn/agent-sessions`
    /// wins, falling back non-destructively to legacy `.selora/agent-sessions` // skarn-v1-migration-compat
    /// when the primary store has no `state.json` for `session_id` and the id
    /// has not been tombstoned by [`Self::delete`].
    fn read_session_dir(&self, session_id: &str) -> Result<PathBuf, SkarnError> {
        let primary = self.session_dir(session_id)?;
        if primary.join(STATE_FILE).is_file() {
            return Ok(primary);
        }
        if let Some(legacy_root) = &self.legacy_root {
            if !self.load_deleted_legacy().contains(session_id) {
                let legacy = legacy_root.join(session_id);
                if legacy.join(STATE_FILE).is_file() {
                    return Ok(legacy);
                }
            }
        }
        Ok(primary)
    }

    pub fn exists(&self, session_id: &str) -> bool {
        self.read_session_dir(session_id)
            .map(|dir| dir.join(STATE_FILE).is_file())
            .unwrap_or(false)
    }

    /// Create a new session directory and state. The transcript starts empty.
    pub fn create(
        &self,
        session_id: &str,
        title: &str,
        model: Option<&str>,
        mode: AgentSessionMode,
    ) -> Result<AgentSessionState, SkarnError> {
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let now = now_millis();
        let state = AgentSessionState {
            schema: SESSION_SCHEMA,
            session_id: session_id.to_owned(),
            title: self.scrub(title),
            created_at: now,
            updated_at: now,
            model: model.map(|model| self.scrub(model)),
            mode,
            plan: PlanState::default(),
            parks: Vec::new(),
            compaction: CompactionCursor::default(),
            reasoning_effort: None,
            pinned: false,
            branch_name: None,
            last_error: None,
            project_path: self.project_path.clone(),
            project_name: self.project_name.clone(),
            handoff_events: Vec::new(),
            latest_usage: None,
            title_is_custom: false,
            plane_id: default_native_plane_id(),
            workspace_isolation: WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
        };
        self.save_state(&state)?;
        self.save_todos(session_id, &[])?;
        // Materialize the transcript so a resume picker can see the session
        // even before its first record.
        let transcript = dir.join(TRANSCRIPT_FILE);
        if !transcript.exists() {
            let file = File::create(&transcript)?;
            file.sync_all()?;
        }
        self.clear_deleted_legacy(session_id)?;
        Ok(state)
    }

    /// Remove a session directory and its transcript. Missing directories are
    /// a no-op so a stale tab can still close. When `session_id` exists in the
    /// read-only legacy fallback root, record a tombstone in `.skarn` so the
    /// legacy files stay untouched while the session never resurrects on
    /// resync or restart.
    pub fn delete(&self, session_id: &str) -> Result<(), SkarnError> {
        let dir = self.session_dir(session_id)?;
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        if let Some(legacy_root) = &self.legacy_root {
            if legacy_root.join(session_id).join(STATE_FILE).is_file() {
                self.record_deleted_legacy(session_id)?;
            }
        }
        Ok(())
    }

    pub fn load_state(&self, session_id: &str) -> Result<Option<AgentSessionState>, SkarnError> {
        let dir = self.read_session_dir(session_id)?;
        let path = dir.join(STATE_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path)?;
        let mut state: AgentSessionState = serde_json::from_str(&text).map_err(|error| {
            SkarnError::Config(format!("failed to read agent session state: {error}"))
        })?;
        if state.schema != SESSION_SCHEMA {
            return Err(SkarnError::Config(format!(
                "agent session schema {} is not supported",
                state.schema
            )));
        }
        if state.project_path.is_none() {
            state.project_path = self.project_path.clone();
        }
        if state.project_name.is_none() {
            state.project_name = self.project_name.clone();
        }
        Ok(Some(state))
    }

    pub fn save_state(&self, state: &AgentSessionState) -> Result<(), SkarnError> {
        let dir = self.session_dir(&state.session_id)?;
        fs::create_dir_all(&dir)?;
        let value = serde_json::to_value(state)
            .map_err(|error| SkarnError::Config(format!("session state: {error}")))?;
        let value = self.scrub_value(value);
        let json = serde_json::to_string_pretty(&value)
            .map_err(|error| SkarnError::Config(format!("session state: {error}")))?;
        atomic_write(&dir.join(STATE_FILE), json.as_bytes())
    }

    pub fn load_todos(&self, session_id: &str) -> Result<Vec<TodoItem>, SkarnError> {
        let dir = self.read_session_dir(session_id)?;
        let path = dir.join(TODOS_FILE);
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let text = fs::read_to_string(&path)?;
        let todos: Vec<TodoItem> = serde_json::from_str(&text).map_err(|error| {
            SkarnError::Config(format!("failed to read agent session todos: {error}"))
        })?;
        Ok(todos)
    }

    pub fn save_todos(&self, session_id: &str, todos: &[TodoItem]) -> Result<(), SkarnError> {
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let value = serde_json::to_value(todos)
            .map_err(|error| SkarnError::Config(format!("session todos: {error}")))?;
        let value = self.scrub_value(value);
        let json = serde_json::to_string_pretty(&value)
            .map_err(|error| SkarnError::Config(format!("session todos: {error}")))?;
        atomic_write(&dir.join(TODOS_FILE), json.as_bytes())
    }

    /// Read the transcript, recovering a torn/corrupt tail.
    pub fn load_transcript(&self, session_id: &str) -> Result<TranscriptLoad, SkarnError> {
        let dir = self.read_session_dir(session_id)?;
        let path = dir.join(TRANSCRIPT_FILE);
        if !path.is_file() {
            return Ok(TranscriptLoad {
                entries: Vec::new(),
                valid_bytes: 0,
                recovered_tail: false,
            });
        }
        let bytes = fs::read(&path)?;
        Ok(scan_transcript(&bytes))
    }

    /// Append one record atomically and fsync it. A damaged tail is truncated
    /// to the last valid record first (recovery is not a rewrite of history).
    pub fn append(&self, session_id: &str, entry: &TranscriptEntry) -> Result<(), SkarnError> {
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let path = dir.join(TRANSCRIPT_FILE);
        let value = serde_json::to_value(entry)
            .map_err(|error| SkarnError::Config(format!("transcript entry: {error}")))?;
        let value = self.scrub_value(value);
        let line = serde_json::to_string(&value)
            .map_err(|error| SkarnError::Config(format!("transcript entry: {error}")))?;
        append_line(&path, line.as_bytes())
    }

    /// Atomically replace the transcript (retry truncation). Each record is
    /// written once to a temp file, fsynced, then renamed over the old file.
    pub fn rewrite_transcript(
        &self,
        session_id: &str,
        entries: &[TranscriptEntry],
    ) -> Result<(), SkarnError> {
        let dir = self.session_dir(session_id)?;
        fs::create_dir_all(&dir)?;
        let mut body = Vec::new();
        for entry in entries {
            let value = serde_json::to_value(entry)
                .map_err(|error| SkarnError::Config(format!("transcript entry: {error}")))?;
            let value = self.scrub_value(value);
            let line = serde_json::to_string(&value)
                .map_err(|error| SkarnError::Config(format!("transcript entry: {error}")))?;
            body.extend_from_slice(line.as_bytes());
            body.push(b'\n');
        }
        atomic_write(&dir.join(TRANSCRIPT_FILE), &body)
    }

    /// Persist one validated image attachment payload under `<session_dir>/attachments/<id>.b64`.
    #[allow(clippy::too_many_arguments)]
    pub fn save_image_attachment(
        &self,
        session_id: &str,
        attachment_id: &str,
        mime_type: &str,
        raw_base64_or_data_url: &str,
        name: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<(), SkarnError> {
        validate_safe_id("attachment", attachment_id)?;
        let validated = crate::types::validate_image_attachment(
            mime_type,
            raw_base64_or_data_url,
            name,
            width,
            height,
        )
        .map_err(SkarnError::Config)?;
        let dir = self.session_dir(session_id)?.join("attachments");
        fs::create_dir_all(&dir)?;
        atomic_write(
            &dir.join(format!("{attachment_id}.b64")),
            validated.data_base64.as_bytes(),
        )
    }

    /// Load and re-validate one persisted image attachment as a `data:` URL.
    pub fn load_image_attachment(
        &self,
        session_id: &str,
        meta: &TranscriptImageAttachment,
    ) -> Option<String> {
        validate_safe_id("attachment", &meta.id).ok()?;
        let path = self
            .read_session_dir(session_id)
            .ok()?
            .join("attachments")
            .join(format!("{}.b64", meta.id));
        if !path.is_file() {
            return None;
        }
        let len = fs::metadata(&path).ok()?.len();
        if len == 0 || len > (crate::types::MAX_IMAGE_BYTES as u64) * 2 {
            return None;
        }
        let raw = fs::read_to_string(&path).ok()?;
        let validated = crate::types::validate_image_attachment(
            &meta.mime_type,
            &raw,
            meta.name.clone(),
            meta.width,
            meta.height,
        )
        .ok()?;
        Some(validated.to_data_url())
    }

    /// Remove a previously persisted image attachment file (best-effort cleanup
    /// when a pending composer attachment is removed before sending).
    pub fn remove_image_attachment(&self, session_id: &str, attachment_id: &str) {
        if validate_safe_id("attachment", attachment_id).is_err() {
            return;
        }
        if let Ok(dir) = self.session_dir(session_id) {
            let path = dir.join("attachments").join(format!("{attachment_id}.b64"));
            let _ = fs::remove_file(path);
        }
    }

    /// Load one session, or `None` when it does not exist.
    pub fn load(&self, session_id: &str) -> Result<Option<LoadedAgentSession>, SkarnError> {
        let Some(mut state) = self.load_state(session_id)? else {
            return Ok(None);
        };
        // The id on disk may not disagree with the directory (a copied store).
        state.session_id = session_id.to_owned();
        let todos = self.load_todos(session_id)?;
        let transcript = self.load_transcript(session_id)?;
        Ok(Some(LoadedAgentSession {
            state,
            todos,
            transcript,
        }))
    }

    /// The resume picker's list, newest first. Unreadable sessions are skipped
    /// (a corrupt directory must not hide the rest). Reads `.skarn/agent-sessions`
    /// first and includes legacy `.selora/agent-sessions` entries read-only // skarn-v1-migration-compat
    /// when no session with the same id exists in the primary store.
    pub fn list(&self) -> Result<Vec<AgentSessionSummary>, SkarnError> {
        let mut summaries = Vec::new();
        let mut seen = HashSet::new();
        let tombstones = self.load_deleted_legacy();
        let mut roots = vec![(self.root.as_path(), false)];
        if let Some(legacy_root) = &self.legacy_root {
            roots.push((legacy_root.as_path(), true));
        }
        for (dir, is_legacy) in roots {
            if !dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => continue,
                };
                if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                    continue;
                }
                let Some(session_id) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if is_legacy && tombstones.contains(&session_id) {
                    continue;
                }
                if !seen.insert(session_id.clone()) {
                    continue;
                }
                let Ok(Some(state)) = self.load_state(&session_id) else {
                    continue;
                };
                let transcript = self.load_transcript(&session_id).unwrap_or(TranscriptLoad {
                    entries: Vec::new(),
                    valid_bytes: 0,
                    recovered_tail: true,
                });
                summaries.push(AgentSessionSummary {
                    session_id,
                    title: state.title,
                    created_at: (state.created_at != 0).then_some(state.created_at),
                    updated_at: state.updated_at,
                    model: state.model,
                    mode: state.mode,
                    pending: state.parks.first().map(|park| ParkSummary {
                        kind: park.kind().to_owned(),
                        summary: park.summary(),
                    }),
                    compacted: state.compaction.is_compacted(),
                    message_count: transcript.entries.len(),
                    branch_name: state.branch_name,
                    pinned: state.pinned,
                    reasoning_effort: state.reasoning_effort,
                    project_path: state.project_path,
                    project_name: state.project_name,
                    title_is_custom: state.title_is_custom,
                    plane_id: state.plane_id,
                    workspace_isolation: state.workspace_isolation,
                    worktree_path: state.worktree_path,
                    worktree_branch: state.worktree_branch,
                    base_repo_root: state.base_repo_root,
                });
            }
        }
        summaries.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        Ok(summaries)
    }

    /// Replace the session's open parks.
    pub fn set_parks(
        &self,
        state: &mut AgentSessionState,
        parks: Vec<ParkedCard>,
    ) -> Result<(), SkarnError> {
        state.parks = parks
            .into_iter()
            .map(|park| self.scrub_park(park))
            .collect();
        self.save_state(state)
    }

    /// Record a successful compaction. The transcript is untouched.
    pub fn record_compaction(
        &self,
        state: &mut AgentSessionState,
        cursor: CompactionCursor,
    ) -> Result<(), SkarnError> {
        state.compaction = cursor;
        state.updated_at = now_millis();
        self.save_state(state)
    }

    fn scrub(&self, text: &str) -> String {
        let mut keys = self.redaction_keys.clone();
        keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
        let redacted = keys
            .iter()
            .fold(text.to_owned(), |text, key| text.replace(key, "[REDACTED]"));
        crate::types::scrub_image_data_urls(&redacted)
    }

    fn scrub_value(&self, mut value: Value) -> Value {
        fn embedded(value: Value, key: &str) -> Value {
            match value {
                Value::String(text) => {
                    let replaced = if key.is_empty() {
                        text
                    } else {
                        text.replace(key, "[REDACTED]")
                    };
                    Value::String(crate::types::scrub_image_data_urls(&replaced))
                }
                Value::Array(items) => {
                    Value::Array(items.into_iter().map(|item| embedded(item, key)).collect())
                }
                Value::Object(items) => Value::Object(
                    items
                        .into_iter()
                        .map(|(name, item)| {
                            let new_name = if key.is_empty() {
                                name
                            } else {
                                name.replace(key, "[REDACTED]")
                            };
                            (new_name, embedded(item, key))
                        })
                        .collect(),
                ),
                other => other,
            }
        }
        fn walk(value: &mut Value, key: &str) {
            match value {
                Value::String(text) => {
                    let replaced = if key.is_empty() {
                        text.clone()
                    } else {
                        text.replace(key, "[REDACTED]")
                    };
                    *text = crate::types::scrub_image_data_urls(&replaced);
                }
                Value::Array(items) => {
                    for item in items {
                        walk(item, key);
                    }
                }
                Value::Object(map) => {
                    for (name, item) in map.iter_mut() {
                        if name == "arguments" {
                            if let Value::String(text) = item {
                                if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                                    *text = serde_json::to_string(&embedded(parsed, key))
                                        .expect("JSON serializes");
                                    continue;
                                }
                            }
                        }
                        walk(item, key);
                    }
                }
                Value::Null | Value::Bool(_) | Value::Number(_) => {}
            }
        }
        let mut keys = self.redaction_keys.clone();
        keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
        if keys.is_empty() {
            walk(&mut value, "");
        } else {
            for key in &keys {
                walk(&mut value, key);
            }
        }
        value
    }

    fn scrub_park(&self, park: ParkedCard) -> ParkedCard {
        match park {
            ParkedCard::Approval {
                approval_id,
                tool_name,
                card,
                request_id,
                turn_id,
                created_at,
            } => {
                let card = match card {
                    ApprovalCard::Diff { path, diff } => ApprovalCard::Diff {
                        path: self.scrub(&path),
                        diff: self.scrub(&diff),
                    },
                    ApprovalCard::Delete { path } => ApprovalCard::Delete {
                        path: self.scrub(&path),
                    },
                    ApprovalCard::Command { command } => ApprovalCard::Command {
                        command: self.scrub(&command),
                    },
                    ApprovalCard::Plan { summary, steps } => ApprovalCard::Plan {
                        summary: summary.as_ref().map(|summary| self.scrub(summary)),
                        steps: steps.iter().map(|step| self.scrub(step)).collect(),
                    },
                    ApprovalCard::Workflow {
                        name,
                        script,
                        commands,
                        max_cost_usd,
                    } => ApprovalCard::Workflow {
                        name: self.scrub(&name),
                        script: self.scrub(&script),
                        commands: commands.iter().map(|line| self.scrub(line)).collect(),
                        max_cost_usd,
                    },
                    ApprovalCard::Question(card) => {
                        ApprovalCard::Question(crate::agent::QuestionCard {
                            questions: card
                                .questions
                                .iter()
                                .map(|question| crate::agent::AgentQuestion {
                                    question: self.scrub(&question.question),
                                    options: question
                                        .options
                                        .iter()
                                        .map(|option| crate::agent::QuestionOption {
                                            label: self.scrub(&option.label),
                                            description: self.scrub(&option.description),
                                        })
                                        .collect(),
                                    allow_free_text: question.allow_free_text,
                                })
                                .collect(),
                        })
                    }
                };
                ParkedCard::Approval {
                    approval_id,
                    tool_name: self.scrub(&tool_name),
                    card,
                    request_id,
                    turn_id,
                    created_at,
                }
            }
            ParkedCard::Question {
                question_id,
                prompt,
                options,
                created_at,
            } => ParkedCard::Question {
                question_id,
                prompt: self.scrub(&prompt),
                options: options.iter().map(|option| self.scrub(option)).collect(),
                created_at,
            },
        }
    }
}

fn validate_safe_id(kind: &str, id: &str) -> Result<(), SkarnError> {
    let valid = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if valid {
        Ok(())
    } else {
        Err(SkarnError::Config(format!(
            "invalid agent {kind} id: {id:?}"
        )))
    }
}

fn validate_session_id(session_id: &str) -> Result<(), SkarnError> {
    validate_safe_id("session", session_id)
}

/// Read a transcript body, keeping the longest valid prefix.
fn scan_transcript(bytes: &[u8]) -> TranscriptLoad {
    let mut entries = Vec::new();
    let mut valid_bytes = 0usize;
    let mut consumed = 0usize;
    for chunk in bytes.split_inclusive(|byte| *byte == b'\n') {
        consumed += chunk.len();
        if !chunk.ends_with(b"\n") {
            // A torn final record: ignore it (recovered below).
            break;
        }
        let line = &chunk[..chunk.len() - 1];
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            valid_bytes = consumed;
            continue;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            break;
        };
        match serde_json::from_str::<TranscriptEntry>(text) {
            Ok(entry) => {
                entries.push(entry);
                valid_bytes = consumed;
            }
            Err(_) => break,
        }
    }
    TranscriptLoad {
        entries,
        valid_bytes,
        recovered_tail: valid_bytes < bytes.len(),
    }
}

/// Append one newline-terminated record, truncating a damaged tail first.
fn append_line(path: &Path, line: &[u8]) -> Result<(), SkarnError> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let valid = scan_transcript(&bytes).valid_bytes;
    if valid < bytes.len() {
        file.set_len(valid as u64)?;
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(line)?;
    file.write_all(b"\n")?;
    file.sync_data()?;
    Ok(())
}

/// Write a file atomically: temp file, fsync, rename over the target.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), SkarnError> {
    let parent = path
        .parent()
        .ok_or_else(|| SkarnError::Config(format!("path has no parent: {}", path.display())))?;
    fs::create_dir_all(parent)?;
    let mut tmp = path.to_path_buf().into_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(SkarnError::Io(error))
        }
    }
}

// ---------------------------------------------------------------------------
// Compaction
// ---------------------------------------------------------------------------

/// A typed compaction failure. `SummaryFailed` carries the partial summary so
/// the caller can surface it instead of silently truncating history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CompactionError {
    SummaryFailed {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partial_summary: Option<String>,
    },
    EmptySummary,
    PendingCards {
        count: usize,
    },
    NothingToCompact,
}

impl fmt::Display for CompactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SummaryFailed { message, .. } => {
                write!(formatter, "compaction summary failed: {message}")
            }
            Self::EmptySummary => formatter.write_str("compaction produced an empty summary"),
            Self::PendingCards { count } => write!(
                formatter,
                "compaction refused: {count} open card(s) must stay in the conversation"
            ),
            Self::NothingToCompact => {
                formatter.write_str("compaction refused: the conversation is too short")
            }
        }
    }
}

impl std::error::Error for CompactionError {}

/// What one successful compaction produced.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionOutcome {
    /// The bounded summary the model returned.
    pub summary: String,
    /// The conversation to continue with: summary + open todos + last N.
    pub conversation: Vec<ChatMessage>,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub cursor: CompactionCursor,
}

/// Input to the context-window telemetry projection helper.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextWindowProjectionInput<'a> {
    pub context_window: u64,
    pub compaction_threshold_ratio: f32,
    pub system_and_tools_tokens: u64,
    pub messages: &'a [ChatMessage],
    pub attachments_tokens: u64,
    pub compacted_summary_tokens: u64,
    pub latest_usage: Option<crate::types::LatestRoundUsage>,
}

/// Pure projected context window usage breakdown for UI telemetry.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextWindowUsage {
    pub used_tokens: u64,
    pub context_window: u64,
    pub compaction_threshold_ratio: f32,
    pub system_and_tools_tokens: u64,
    pub messages_tokens: u64,
    pub attachments_tokens: u64,
    pub is_estimated: bool,
}

/// Project context-window usage from actual latest provider token counts when
/// available, or deterministic post-compaction estimation otherwise.
pub fn project_context_window_usage(input: ContextWindowProjectionInput<'_>) -> ContextWindowUsage {
    let est_messages = super::turn::estimate_conversation_tokens(input.messages)
        .saturating_add(input.compacted_summary_tokens);
    let est_system = input.system_and_tools_tokens;
    let est_attachments = input.attachments_tokens;
    let est_total = est_system
        .saturating_add(est_messages)
        .saturating_add(est_attachments);

    let (used_tokens, system_and_tools_tokens, messages_tokens, attachments_tokens, is_estimated) =
        match input.latest_usage {
            Some(usage) if !usage.is_estimated => {
                let provider_total = usage
                    .input_tokens
                    .saturating_add(usage.cache_read_tokens)
                    .saturating_add(usage.output_tokens);
                if provider_total == 0 {
                    (est_total, est_system, est_messages, est_attachments, true)
                } else {
                    let attachments = est_attachments.min(provider_total);
                    let remaining = provider_total.saturating_sub(attachments);
                    let sys = est_system.min(remaining);
                    let msgs = remaining.saturating_sub(sys);
                    (provider_total, sys, msgs, attachments, false)
                }
            }
            _ => (est_total, est_system, est_messages, est_attachments, true),
        };

    let ratio =
        if input.compaction_threshold_ratio.is_finite() && input.compaction_threshold_ratio > 0.0 {
            input.compaction_threshold_ratio
        } else {
            CONTEXT_COMPACTION_THRESHOLD_RATIO
        };

    ContextWindowUsage {
        used_tokens,
        context_window: input.context_window,
        compaction_threshold_ratio: ratio,
        system_and_tools_tokens,
        messages_tokens,
        attachments_tokens,
        is_estimated,
    }
}

/// True when `estimated_tokens` has reached ~80% of `budget_tokens`.
pub fn should_compact(estimated_tokens: u64, budget_tokens: u64) -> bool {
    if budget_tokens == 0 {
        return false;
    }
    (estimated_tokens as f64) >= (budget_tokens as f64 * COMPACTION_THRESHOLD)
}

/// Bound a summary to [`MAX_SUMMARY_CHARS`] without splitting a character.
pub fn bound_summary(summary: &str) -> String {
    bound_summary_to(summary, MAX_SUMMARY_CHARS)
}

/// Bound a summary to `max_chars` (a trailing notice stays inside the bound).
pub fn bound_summary_to(summary: &str, max_chars: usize) -> String {
    let trimmed = summary.trim();
    let count = trimmed.chars().count();
    if max_chars == 0 {
        return String::new();
    }
    if count <= max_chars {
        return trimmed.to_owned();
    }
    let notice = "\n[summary truncated]";
    let notice_len = notice.chars().count();
    if max_chars <= notice_len {
        return trimmed.chars().take(max_chars).collect();
    }
    let keep = max_chars - notice_len;
    let mut bounded: String = trimmed.chars().take(keep).collect();
    bounded.push_str(notice);
    bounded
}

/// Prefix marking a synthetic compaction-summary system message so subsequent
/// compactions replace it in place instead of stacking summaries across turns.
const COMPACTION_SUMMARY_PREFIX: &str =
    "You are continuing a compacted Skarn coding-agent session. The full history is on \
     disk; this is the carried-forward state.\n\n";

fn is_compaction_summary(message: &ChatMessage) -> bool {
    message.role == Role::System && message.content.starts_with(COMPACTION_SUMMARY_PREFIX)
}

/// Build the summary request (one plain, tool-free round).
pub fn summary_request(
    model_id: &str,
    conversation: &[ChatMessage],
    todos: &[TodoItem],
) -> ChatRequest {
    let mut open = String::new();
    for todo in todos
        .iter()
        .filter(|todo| todo.status != TodoStatus::Completed)
    {
        open.push_str(&format!("- [{}] {}\n", todo.status.label(), todo.title));
    }
    if open.is_empty() {
        open.push_str("- (none)\n");
    }
    let instructions = format!(
        "You are compacting a long coding-agent conversation so the session can continue \
         inside its context window.\n\
         Write a dense summary of the work so far. Keep: the user's goals, decisions, files \
         touched, commands run, failures and their fixes, and what remains. Drop chatter.\n\
         Use at most {MAX_SUMMARY_CHARS} characters. Return only the summary.\n\n\
         Open todos:\n{open}"
    );
    let mut messages = vec![ChatMessage::system(instructions)];
    for message in conversation
        .iter()
        .filter(|message| message.role != Role::System || is_compaction_summary(message))
    {
        if is_compaction_summary(message) {
            let body = message
                .content
                .strip_prefix(COMPACTION_SUMMARY_PREFIX)
                .unwrap_or(&message.content);
            messages.push(ChatMessage::user(format!("prior summary:\n{body}")));
            continue;
        }
        let mut line = format!("{}: {}", role_label(message.role), message.content);
        if let Some(calls) = &message.tool_calls {
            let names: Vec<&str> = calls.iter().map(|call| call.name.as_str()).collect();
            line.push_str(&format!(" [tool calls: {}]", names.join(", ")));
        }
        messages.push(ChatMessage::user(line));
    }
    ChatRequest::new(model_id, messages).with_temperature(0.0)
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

/// Build the post-compaction conversation: the summary system message, the
/// open todos, then the last `keep_last` non-system messages.
pub fn compacted_conversation(
    summary: &str,
    todos: &[TodoItem],
    conversation: &[ChatMessage],
    keep_last: usize,
) -> Vec<ChatMessage> {
    let mut todos_text = String::new();
    for todo in todos
        .iter()
        .filter(|todo| todo.status != TodoStatus::Completed)
    {
        todos_text.push_str(&format!("- [{}] {}\n", todo.status.label(), todo.title));
    }
    if todos_text.is_empty() {
        todos_text.push_str("- (none)\n");
    }
    let system = format!(
        "## Summary of earlier work\n{summary}\n\n\
         ## Open todos\n{todos_text}"
    );
    let history: Vec<&ChatMessage> = conversation
        .iter()
        .filter(|message| message.role != Role::System)
        .collect();
    let mut carried: Vec<ChatMessage> = history
        .into_iter()
        .rev()
        .take(keep_last)
        .rev()
        .cloned()
        .collect();
    // A tool result without its call is invalid on the wire; drop the orphan
    // prefix. The summary already carries its outcome.
    while carried
        .first()
        .is_some_and(|message| message.role == Role::Tool)
    {
        carried.remove(0);
    }
    // Keep only non-compaction base system prompt(s), dropping any previous
    // compaction summary so summaries never stack across turns.
    let mut compacted: Vec<ChatMessage> = conversation
        .iter()
        .filter(|message| message.role == Role::System && !is_compaction_summary(message))
        .cloned()
        .collect();
    compacted.push(ChatMessage::system(format!(
        "{COMPACTION_SUMMARY_PREFIX}{system}"
    )));
    compacted.extend(carried);
    compacted
}

/// Run one summarize round through the existing chat backend.
///
/// This never touches disk: the caller keeps the full transcript and records
/// the cursor separately. A pending card refuses compaction outright â€” a
/// decision must never be summarized away.
pub async fn compact_conversation<C: ChatStream>(
    chat: &mut C,
    model_id: &str,
    conversation: &[ChatMessage],
    todos: &[TodoItem],
    keep_last: usize,
    open_parks: usize,
) -> Result<CompactionOutcome, CompactionError> {
    if open_parks > 0 {
        return Err(CompactionError::PendingCards { count: open_parks });
    }
    if conversation.len() <= keep_last {
        return Err(CompactionError::NothingToCompact);
    }
    let request = summary_request(model_id, conversation, todos);
    let (tx, mut rx) = mpsc::unbounded_channel::<ChatEvent>();
    let receipt = chat.stream_round(request, tx).await;
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let ChatEvent::Delta(delta) = event {
            text.push_str(&delta);
        }
    }
    if let Err(error) = receipt {
        let partial = if text.trim().is_empty() {
            None
        } else {
            Some(bound_summary(&text))
        };
        return Err(CompactionError::SummaryFailed {
            message: error.to_string(),
            partial_summary: partial,
        });
    }
    let summary = bound_summary(&text);
    if summary.is_empty() {
        return Err(CompactionError::EmptySummary);
    }
    let keep_last = keep_last.max(1);
    let compacted = compacted_conversation(&summary, todos, conversation, keep_last);
    let tokens_before = super::turn::estimate_conversation_tokens(conversation);
    let tokens_after = super::turn::estimate_conversation_tokens(&compacted);
    let cursor = CompactionCursor {
        compacted_at: now_millis(),
        messages_before: conversation.len(),
        messages_after: compacted.len(),
        summary_chars: summary.chars().count(),
        keep_last,
    };
    Ok(CompactionOutcome {
        summary,
        conversation: compacted,
        tokens_before,
        tokens_after,
        cursor,
    })
}

/// True when compact handoff should trigger (`compact: true` OR estimated
/// conversation tokens exceed 75% of the target model's `context_window`).
pub fn should_compact_for_handoff(
    estimated_tokens: u64,
    target_context_window: Option<u32>,
    force_compact: bool,
) -> bool {
    if force_compact {
        return true;
    }
    match target_context_window {
        Some(cw) if cw > 0 => estimated_tokens.saturating_mul(4) > u64::from(cw).saturating_mul(3),
        _ => false,
    }
}

/// Extract a deterministic 5-section handoff packet (`Goal`, `Key Decisions`,
/// `Files Touched`, `Open Tasks`, `Immediate Next Step`) when the previous
/// model is unreachable or offline.
pub fn extractive_handoff_summary(conversation: &[ChatMessage], todos: &[TodoItem]) -> String {
    let mut goal_lines: Vec<String> = Vec::new();
    let mut decision_lines: Vec<String> = Vec::new();
    let mut files_touched: Vec<String> = Vec::new();
    let mut latest_user: Option<String> = None;

    for message in conversation.iter().filter(|m| m.role != Role::System) {
        match message.role {
            Role::User => {
                let compact = collapse_whitespace_preview(&message.content, 240);
                if !compact.is_empty() {
                    if goal_lines.is_empty() {
                        goal_lines.push(compact.clone());
                    }
                    latest_user = Some(compact);
                }
            }
            Role::Assistant => {
                let scrubbed = crate::client::scrub_non_portable_thinking(&message.content);
                let compact = collapse_whitespace_preview(&scrubbed, 240);
                if !compact.is_empty() && decision_lines.len() < 5 {
                    decision_lines.push(compact);
                }
                if let Some(calls) = &message.tool_calls {
                    for call in calls {
                        extract_paths_from_tool_args(&call.arguments, &mut files_touched);
                    }
                }
            }
            Role::Tool => {
                extract_paths_from_tool_text(&message.content, &mut files_touched);
            }
            Role::System => {}
        }
    }

    let mut open_tasks: Vec<String> = todos
        .iter()
        .filter(|todo| todo.status != TodoStatus::Completed)
        .map(|todo| format!("- [{}] {}", todo.status.label(), todo.title))
        .collect();
    if open_tasks.is_empty() {
        if let Some(last) = &latest_user {
            open_tasks.push(format!("- [in_progress] {last}"));
        } else {
            open_tasks.push("- (none recorded)".to_owned());
        }
    }

    let immediate_next = todos
        .iter()
        .find(|todo| todo.status == TodoStatus::InProgress)
        .or_else(|| {
            todos
                .iter()
                .find(|todo| todo.status != TodoStatus::Completed)
        })
        .map(|todo| todo.title.clone())
        .or(latest_user.clone())
        .unwrap_or_else(|| "Continue assisting the user from prior context.".to_owned());

    let goal_body = if goal_lines.is_empty() {
        "- (Continue ongoing session task)".to_owned()
    } else {
        goal_lines
            .into_iter()
            .map(|line| format!("- {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let decisions_body = if decision_lines.is_empty() {
        "- (No prior assistant decisions recorded)".to_owned()
    } else {
        decision_lines
            .into_iter()
            .map(|line| format!("- {line}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let files_body = if files_touched.is_empty() {
        "- (None recorded)".to_owned()
    } else {
        files_touched
            .into_iter()
            .take(15)
            .map(|path| format!("- `{path}`"))
            .collect::<Vec<_>>()
            .join("\n")
    };

    bound_summary(&format!(
        "## Goal\n{goal_body}\n\n\
         ## Key Decisions\n{decisions_body}\n\n\
         ## Files Touched\n{files_body}\n\n\
         ## Open Tasks\n{}\n\n\
         ## Immediate Next Step\n- {immediate_next}",
        open_tasks.join("\n")
    ))
}

fn collapse_whitespace_preview(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let mut cut: String = collapsed
            .chars()
            .take(max_chars.saturating_sub(3))
            .collect();
        cut.push_str("...");
        cut
    }
}

fn push_unique_path(paths: &mut Vec<String>, candidate: &str) {
    let trimmed = candidate
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    if trimmed.is_empty() || trimmed.len() > 220 {
        return;
    }
    if !paths.iter().any(|existing| existing == trimmed) {
        paths.push(trimmed.to_owned());
    }
}

fn extract_paths_from_tool_args(args_json: &str, out: &mut Vec<String>) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(args_json) else {
        return;
    };
    if let Some(obj) = val.as_object() {
        for key in ["path", "file", "target_file", "rel_path"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                push_unique_path(out, s);
            }
        }
    }
}

fn extract_paths_from_tool_text(content: &str, out: &mut Vec<String>) {
    for token in content.split_whitespace().take(60) {
        if (token.contains('/')
            || token.ends_with(".rs")
            || token.ends_with(".ts")
            || token.ends_with(".tsx"))
            && !token.starts_with("http")
        {
            push_unique_path(out, token.trim_end_matches([',', '.', ';', ':']));
        }
    }
}

/// Build the structured handoff summarization prompt request for `from_model_id`.
pub fn handoff_summary_request(
    from_model_id: &str,
    conversation: &[ChatMessage],
    todos: &[TodoItem],
) -> ChatRequest {
    let mut open = String::new();
    for todo in todos
        .iter()
        .filter(|todo| todo.status != TodoStatus::Completed)
    {
        open.push_str(&format!("- [{}] {}\n", todo.status.label(), todo.title));
    }
    if open.is_empty() {
        open.push_str("- (none)\n");
    }
    let instructions = format!(
        "You are handing off this coding-agent session mid-flight to another model.\n\
         Produce a concise, structured handoff bridge with these exact markdown headings:\n\
         ## Goal\n\
         ## Key Decisions\n\
         ## Files Touched\n\
         ## Open Tasks\n\
         ## Immediate Next Step\n\n\
         Use at most {MAX_SUMMARY_CHARS} characters. Preserve concrete paths, errors, and \
         open task state accurately. Do not include chain-of-thought tags.\n\n\
         Open todos:\n{open}"
    );
    let mut messages = vec![ChatMessage::system(instructions)];
    for message in conversation.iter().filter(|m| m.role != Role::System) {
        let content = crate::client::scrub_non_portable_thinking(&message.content);
        let mut line = format!("{}: {}", role_label(message.role), content);
        if let Some(calls) = &message.tool_calls {
            let names: Vec<&str> = calls.iter().map(|call| call.name.as_str()).collect();
            line.push_str(&format!(" [tool calls: {}]", names.join(", ")));
        }
        messages.push(ChatMessage::user(line));
    }
    ChatRequest::new(from_model_id, messages).with_temperature(0.0)
}

/// Generate a structured handoff summary using `from_model_id` via `chat`,
/// falling back to deterministic extractive summarization if the model call
/// fails or returns empty text.
pub async fn build_handoff_summary_with_fallback<C: ChatStream>(
    chat: Option<&mut C>,
    from_model_id: &str,
    conversation: &[ChatMessage],
    todos: &[TodoItem],
) -> String {
    let Some(chat) = chat else {
        return extractive_handoff_summary(conversation, todos);
    };
    if from_model_id.trim().is_empty() {
        return extractive_handoff_summary(conversation, todos);
    }
    let request = handoff_summary_request(from_model_id, conversation, todos);
    let (tx, mut rx) = mpsc::unbounded_channel::<ChatEvent>();
    let receipt = chat.stream_round(request, tx).await;
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let ChatEvent::Delta(delta) = event {
            text.push_str(&delta);
        }
    }
    if receipt.is_err() {
        return extractive_handoff_summary(conversation, todos);
    }
    let cleaned = bound_summary(&crate::client::scrub_non_portable_thinking(&text));
    if cleaned.is_empty() {
        extractive_handoff_summary(conversation, todos)
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use uuid::Uuid;

    use crate::types::ChatReceipt;

    static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_root() -> PathBuf {
        let n = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "skarn-agent-session-test-{}-{n}",
            std::process::id()
        ))
    }

    fn tool_call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: r#"{"path":"src/main.rs"}"#.into(),
        }
    }

    fn entries() -> Vec<TranscriptEntry> {
        vec![
            TranscriptEntry::User {
                id: "m1".into(),
                timestamp: 1,
                content: "fix the build".into(),
                images: Vec::new(),
                context_mentions: Vec::new(),
            },
            TranscriptEntry::Assistant {
                id: "m2".into(),
                timestamp: 2,
                content: "reading".into(),
                tool_calls: None,
                model_id: None,
            },
            TranscriptEntry::ToolCalls {
                id: "m3".into(),
                timestamp: 3,
                calls: vec![tool_call("c1", "read_file")],
            },
            TranscriptEntry::Tool {
                id: "m4".into(),
                timestamp: 4,
                call_id: "c1".into(),
                ok: true,
                content: "fn main() {}".into(),
            },
        ]
    }

    #[test]
    fn transcript_round_trips_and_a_torn_tail_is_recovered() {
        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        store
            .create(
                "s1",
                "Fix the build",
                Some("model-a"),
                AgentSessionMode::Execute,
            )
            .expect("create");
        for entry in entries() {
            store.append("s1", &entry).expect("append");
        }
        let loaded = store.load("s1").expect("load").expect("session");
        assert_eq!(loaded.transcript.entries, entries());
        assert!(!loaded.transcript.recovered_tail);
        let conversation = loaded.conversation();
        assert_eq!(conversation.len(), 3);
        assert_eq!(conversation[1].tool_calls.as_ref().unwrap().len(), 1);
        assert_eq!(conversation[2].tool_call_id.as_deref(), Some("c1"));

        // A process died mid-append: a partial JSON object with no newline.
        let path = store.session_dir("s1").unwrap().join(TRANSCRIPT_FILE);
        let mut file = OpenOptions::new().append(true).open(&path).expect("open");
        file.write_all(br#"{"kind":"assistant","id":"torn""#)
            .expect("write torn");
        file.sync_all().expect("sync");
        drop(file);

        let loaded = store.load("s1").expect("load").expect("session");
        assert!(loaded.transcript.recovered_tail);
        assert_eq!(loaded.transcript.entries, entries(), "valid prefix kept");

        // The next append truncates the torn tail instead of gluing to it.
        store
            .append(
                "s1",
                &TranscriptEntry::User {
                    id: "m5".into(),
                    timestamp: 5,
                    content: "continue".into(),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .expect("append after torn tail");
        let loaded = store.load("s1").expect("load").expect("session");
        assert_eq!(loaded.transcript.entries.len(), 5);
        assert!(!loaded.transcript.recovered_tail);
        assert_eq!(loaded.transcript.entries[4].id(), "m5");

        // A corrupt record mid-file is a damaged tail too: recovery keeps the
        // parseable prefix and never invents a record.
        let mut body = fs::read(&path).expect("read");
        body.extend_from_slice(b"\n{ not json }\n");
        body.extend_from_slice(
            b"{\"kind\":\"user\",\"id\":\"good\",\"timestamp\":9,\"content\":\"x\"}\n",
        );
        fs::write(&path, &body).expect("write damaged");
        let loaded = store.load("s1").expect("load").expect("session");
        assert_eq!(loaded.transcript.entries.len(), 5);
        assert!(loaded.transcript.recovered_tail);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn state_and_parks_round_trip_and_auto_approve_is_absent() {
        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        let mut state = store
            .create("s1", "Resume me", Some("model-a"), AgentSessionMode::Plan)
            .expect("create");
        state.plan = PlanState {
            status: PlanStatus::Proposed,
            plan: Some("1. read\n2. write".into()),
            updated_at: 5,
        };
        let parks = vec![
            ParkedCard::Approval {
                approval_id: Uuid::nil().to_string(),
                tool_name: "edit_file".into(),
                card: ApprovalCard::Diff {
                    path: "src/main.rs".into(),
                    diff: "@@ -1 +1 @@".into(),
                },
                request_id: Some("req-1".into()),
                turn_id: Some("turn-1".into()),
                created_at: 6,
            },
            ParkedCard::Question {
                question_id: "q1".into(),
                prompt: "Which branch?".into(),
                options: vec!["main".into(), "release".into()],
                created_at: 7,
            },
        ];
        store.set_parks(&mut state, parks.clone()).expect("parks");
        store
            .save_todos(
                "s1",
                &[TodoItem {
                    id: "t1".into(),
                    title: "write tests".into(),
                    status: TodoStatus::InProgress,
                    active_form: None,
                    updated_at: 0,
                }],
            )
            .expect("todos");

        let loaded = store.load("s1").expect("load").expect("session");
        assert_eq!(loaded.state.parks, parks);
        assert_eq!(loaded.state.mode, AgentSessionMode::Plan);
        assert_eq!(loaded.state.plan.status, PlanStatus::Proposed);
        assert_eq!(loaded.todos.len(), 1);

        // Trust is not a durable field: the JSON cannot arm a restored session.
        let json = fs::read_to_string(store.session_dir("s1").unwrap().join(STATE_FILE))
            .expect("state json");
        assert!(!json.contains("auto_approve"));
        assert!(!json.contains("autoApprove"));

        let list = store.list().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].pending.as_ref().unwrap().kind, "approval");
        assert!(!list[0].compacted);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_api_key_is_never_written() {
        const KEY: &str = "sk-skarn-test-key-do-not-persist";
        let root = temp_root();
        let store = AgentSessionStore::new(&root).with_redaction_key(KEY);
        let mut state = store
            .create("s1", "key test", Some(KEY), AgentSessionMode::Execute)
            .expect("create");
        state.plan.plan = Some(format!("use {KEY} only in memory"));
        store.save_state(&state).expect("state");
        store
            .append(
                "s1",
                &TranscriptEntry::User {
                    id: "m1".into(),
                    timestamp: 1,
                    content: format!("my key is {KEY}"),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .expect("append");
        store
            .set_parks(
                &mut state,
                vec![
                    ParkedCard::Approval {
                        approval_id: "a1".into(),
                        tool_name: "bash".into(),
                        card: ApprovalCard::Command {
                            command: format!("echo {KEY}"),
                        },
                        request_id: None,
                        turn_id: None,
                        created_at: 0,
                    },
                    ParkedCard::Approval {
                        approval_id: "plan".into(),
                        tool_name: "exit_plan_mode".into(),
                        card: ApprovalCard::Plan {
                            summary: Some(format!("summary {KEY}")),
                            steps: vec![format!("step {KEY}")],
                        },
                        request_id: None,
                        turn_id: None,
                        created_at: 0,
                    },
                ],
            )
            .expect("park");

        for name in [STATE_FILE, TRANSCRIPT_FILE, TODOS_FILE] {
            let text =
                fs::read_to_string(store.session_dir("s1").unwrap().join(name)).unwrap_or_default();
            assert!(!text.contains(KEY), "{name} leaked the API key");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn list_and_load_are_session_scoped_and_validated() {
        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        store
            .create("a", "A", None, AgentSessionMode::Execute)
            .expect("a");
        store
            .create("b", "B", None, AgentSessionMode::Explore)
            .expect("b");
        assert_eq!(store.list().expect("list").len(), 2);
        assert!(store.load("missing").expect("load").is_none());
        assert!(store.session_dir("../escape").is_err());
        assert!(store.load("../escape").is_err());
        let _ = fs::remove_dir_all(root);
    }

    // -----------------------------------------------------------------------
    // Compaction
    // -----------------------------------------------------------------------

    #[test]
    fn compaction_keeps_original_system_instructions_and_paired_recent_tools() {
        let original = ChatMessage::system("Never alter generated files. Keep the project policy.");
        let conversation = vec![
            original.clone(),
            ChatMessage::user("old"),
            ChatMessage::assistant("old answer"),
            ChatMessage::user("latest"),
        ];
        let compacted = compacted_conversation("summary", &[], &conversation, 1);
        assert_eq!(compacted[0], original);
        assert!(compacted[1].content.contains("summary"));
        assert_eq!(compacted.last().unwrap().content, "latest");
    }

    #[test]
    fn repeated_compaction_replaces_previous_summary_and_rolls_it_into_summary_request() {
        let original = ChatMessage::system("Base system policy.");
        let handoff = ChatMessage::system("[Model Handoff] You are now `model-b`.");
        let first_conversation = vec![
            original.clone(),
            handoff.clone(),
            ChatMessage::user("turn 1"),
            ChatMessage::assistant("answer 1"),
            ChatMessage::user("turn 2"),
        ];
        let mut after_first = compacted_conversation("first summary", &[], &first_conversation, 1);
        after_first.push(ChatMessage::assistant("answer 2"));
        after_first.push(ChatMessage::user("turn 3"));

        let request = summary_request("m", &after_first, &[]);
        assert!(
            request
                .messages
                .iter()
                .any(|m| m.role == Role::User && m.content.contains("first summary")),
            "second summary request must include prior compaction summary"
        );
        assert!(
            !request
                .messages
                .iter()
                .skip(1)
                .any(|m| m.content.contains("Base system policy.")),
            "base system prompt must stay excluded from summary request body"
        );

        let after_second = compacted_conversation("second summary", &[], &after_first, 1);
        assert_eq!(after_second[0], original);
        assert_eq!(after_second[1], handoff);
        let summary_msgs: Vec<&ChatMessage> = after_second
            .iter()
            .filter(|m| is_compaction_summary(m))
            .collect();
        assert_eq!(summary_msgs.len(), 1, "summaries must never stack");
        assert!(summary_msgs[0].content.contains("second summary"));
        assert!(!summary_msgs[0].content.contains("first summary"));
        assert_eq!(after_second.last().unwrap().content, "turn 3");
    }

    struct ScriptedChat {
        deltas: Vec<String>,
        error: Option<SkarnError>,
        requests: Arc<Mutex<Vec<ChatRequest>>>,
    }

    impl ScriptedChat {
        fn ok(deltas: &[&str]) -> Self {
            Self {
                deltas: deltas.iter().map(|delta| (*delta).to_owned()).collect(),
                error: None,
                requests: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl ChatStream for ScriptedChat {
        fn stream_round(
            &mut self,
            request: ChatRequest,
            events: mpsc::UnboundedSender<ChatEvent>,
        ) -> crate::agent::turn::ChatRoundFuture<'_> {
            self.requests.lock().expect("requests").push(request);
            let deltas = self.deltas.clone();
            let error = self
                .error
                .as_ref()
                .map(|error| SkarnError::Net(error.to_string()));
            Box::pin(async move {
                for delta in deltas {
                    let _ = events.send(ChatEvent::Delta(delta));
                }
                match error {
                    Some(error) => Err(error),
                    None => Ok(ChatReceipt {
                        request_id: Uuid::nil(),
                        model: "m".into(),
                        prompt_tokens: 10,
                        cache_read_tokens: 0,
                        completion_tokens: 10,
                        cost_usd: 0.0,
                        duration_ms: 1,
                        estimated: true,
                    }),
                }
            })
        }
    }

    #[test]
    fn threshold_is_eighty_percent() {
        assert!(!should_compact(799, 1000));
        assert!(should_compact(800, 1000));
        assert!(should_compact(900, 1000));
        assert!(!should_compact(100, 0), "unknown budget never compacts");
    }

    #[tokio::test]
    async fn compaction_carries_summary_todos_and_last_messages() {
        let conversation: Vec<ChatMessage> = (0..12)
            .map(|index| {
                let filler = "x".repeat(200);
                if index % 2 == 0 {
                    ChatMessage::user(format!("user {index} {filler}"))
                } else {
                    ChatMessage::assistant(format!("assistant {index} {filler}"))
                }
            })
            .collect();
        let todos = vec![TodoItem {
            id: "t1".into(),
            title: "finish compaction".into(),
            status: TodoStatus::Pending,
            active_form: None,
            updated_at: 0,
        }];
        let mut chat = ScriptedChat::ok(&["summary part one. ", "summary part two."]);

        let outcome = compact_conversation(&mut chat, "m", &conversation, &todos, 4, 0)
            .await
            .expect("compaction");
        assert_eq!(outcome.summary, "summary part one. summary part two.");
        assert_eq!(outcome.cursor.messages_before, 12);
        assert_eq!(outcome.cursor.keep_last, 4);
        assert_eq!(outcome.conversation.len(), 5, "summary + last 4");
        let system = &outcome.conversation[0];
        assert_eq!(system.role, Role::System);
        assert!(system.content.contains("summary part one"));
        assert!(system.content.contains("finish compaction"));
        assert!(outcome.conversation[4].content.starts_with("assistant 11"));
        assert!(outcome.tokens_after < outcome.tokens_before);

        let requests = chat.requests.lock().expect("requests");
        assert_eq!(requests.len(), 1, "exactly one summarize round");
        assert!(requests[0].tools.is_none(), "the summary is tool-free");

        // The full history is untouched in the transcript (compaction is a
        // cursor, not a rewrite).
        assert_eq!(conversation.len(), 12);
    }

    #[tokio::test]
    async fn compaction_refuses_pending_cards_and_surfaces_failures() {
        let conversation: Vec<ChatMessage> = (0..8)
            .map(|index| ChatMessage::user(format!("m{index}")))
            .collect();
        let mut chat = ScriptedChat::ok(&["never used"]);
        let error = compact_conversation(&mut chat, "m", &conversation, &[], 2, 1)
            .await
            .expect_err("pending card");
        assert_eq!(error, CompactionError::PendingCards { count: 1 });

        let mut failing = ScriptedChat::ok(&["partial summary"]);
        failing.error = Some(SkarnError::Net("gateway down".into()));
        let error = compact_conversation(&mut failing, "m", &conversation, &[], 2, 0)
            .await
            .expect_err("summary failure");
        match error {
            CompactionError::SummaryFailed {
                message,
                partial_summary,
            } => {
                assert!(message.contains("gateway down"));
                assert_eq!(partial_summary.as_deref(), Some("partial summary"));
            }
            other => panic!("wrong error: {other:?}"),
        }

        let mut empty = ScriptedChat::ok(&["   "]);
        assert_eq!(
            compact_conversation(&mut empty, "m", &conversation, &[], 2, 0)
                .await
                .unwrap_err(),
            CompactionError::EmptySummary
        );
    }

    #[test]
    fn summaries_are_bounded_without_splitting_characters() {
        let summary = "é".repeat(200);
        let bounded = bound_summary_to(&summary, 100);
        assert_eq!(bounded.chars().count(), 100);
        assert!(bounded.ends_with("[summary truncated]"));
        assert_eq!(bound_summary_to(&summary, 10).chars().count(), 10);
        assert_eq!(bound_summary_to("short", 10), "short");
    }

    #[test]
    fn compaction_metadata_round_trips_and_keeps_the_transcript() {
        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        let mut state = store
            .create("s1", "compacted", None, AgentSessionMode::Execute)
            .expect("create");
        for entry in entries() {
            store.append("s1", &entry).expect("append");
        }
        let before = store.load_transcript("s1").expect("transcript");
        store
            .record_compaction(
                &mut state,
                CompactionCursor {
                    compacted_at: 42,
                    messages_before: 4,
                    messages_after: 3,
                    summary_chars: 12,
                    keep_last: 2,
                },
            )
            .expect("record");
        let after = store.load_transcript("s1").expect("transcript");
        assert_eq!(after.entries, before.entries, "history preserved");
        let loaded = store.load("s1").expect("load").expect("session");
        assert!(loaded.state.compaction.is_compacted());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn legacy_session_state_and_string_chat_message_deserialize_and_base64_scrubs() {
        let legacy_state: AgentSessionState = serde_json::from_str(
            r#"{
                "schema": 1,
                "session_id": "s-legacy",
                "title": "Legacy",
                "created_at": 1,
                "updated_at": 2,
                "model": "gpt-4o",
                "mode": "execute"
            }"#,
        )
        .expect("legacy state loads");
        assert_eq!(legacy_state.reasoning_effort, None);
        assert!(!legacy_state.pinned);
        assert_eq!(legacy_state.branch_name, None);
        assert!(!legacy_state.title_is_custom);

        let legacy_msg: ChatMessage =
            serde_json::from_str(r#"{"role":"user","content":"hello plain world"}"#)
                .expect("legacy string ChatMessage loads");
        assert_eq!(legacy_msg.content, "hello plain world");
        assert!(legacy_msg.images.is_empty());

        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        let _ = store
            .create("s-img", "img", None, AgentSessionMode::Execute)
            .unwrap();
        store
            .append(
                "s-img",
                &TranscriptEntry::User {
                    id: "m1".into(),
                    timestamp: 1,
                    content: "see data:image/png;base64,iVBORw0KGgo=".into(),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .unwrap();
        let raw =
            fs::read_to_string(store.session_dir("s-img").unwrap().join(TRANSCRIPT_FILE)).unwrap();
        assert!(!raw.contains("iVBORw0KGgo="));
        assert!(raw.contains("[image: image/png,"));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn pass_h1_compacted_handoff_summary_and_scratch_store_metadata() {
        assert!(!should_compact_for_handoff(75, Some(100), false));
        assert!(should_compact_for_handoff(76, Some(100), false));
        assert!(should_compact_for_handoff(10, Some(100_000), true));

        let scratch_dir = temp_root();
        let scratch_store = AgentSessionStore::from_store_root(&scratch_dir);
        let scratch_state = scratch_store
            .create(
                "s-scratch",
                "Scratch session",
                Some("model-a"),
                AgentSessionMode::Execute,
            )
            .unwrap();
        assert_eq!(scratch_state.project_path, None);
        assert_eq!(scratch_state.project_name, None);
        let _ = fs::remove_dir_all(&scratch_dir);

        let conv = vec![
            ChatMessage::user("Refactor router.rs for scratch mode"),
            ChatMessage {
                role: Role::Assistant,
                content: "<think>checking fs.rs</think>\nUpdating router gating for scratch mode."
                    .into(),
                images: vec![],
                tool_calls: Some(vec![tool_call("tc1", "edit_file")]),
                tool_call_id: None,
            },
            ChatMessage::tool_result("tc1", "Updated src/main.rs successfully"),
        ];
        let todos = vec![TodoItem {
            id: "t1".into(),
            title: "Run cargo test workspace".into(),
            status: TodoStatus::InProgress,
            active_form: None,
            updated_at: 1,
        }];
        let mut failing_chat = ScriptedSummaryChat { fail: true };
        let fallback =
            build_handoff_summary_with_fallback(Some(&mut failing_chat), "model-a", &conv, &todos)
                .await;
        assert!(fallback.contains("## Goal"));
        assert!(fallback.contains("## Key Decisions"));
        assert!(fallback.contains("## Files Touched"));
        assert!(fallback.contains("## Open Tasks"));
        assert!(fallback.contains("## Immediate Next Step"));
        assert!(fallback.contains("Run cargo test workspace"));
        assert!(fallback.contains("src/main.rs"));
        assert!(!fallback.contains("checking fs.rs"));
    }

    struct ScriptedSummaryChat {
        fail: bool,
    }

    impl ChatStream for ScriptedSummaryChat {
        fn stream_round(
            &mut self,
            _request: ChatRequest,
            _events: mpsc::UnboundedSender<ChatEvent>,
        ) -> crate::agent::turn::ChatRoundFuture<'_> {
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    return Err(SkarnError::Ai("offline".into()));
                }
                Ok(ChatReceipt {
                    request_id: Uuid::nil(),
                    model: "m".into(),
                    prompt_tokens: 1,
                    cache_read_tokens: 0,
                    completion_tokens: 1,
                    cost_usd: 0.0,
                    duration_ms: 1,
                    estimated: true,
                })
            })
        }
    }

    #[test]
    fn context_window_usage_projects_provider_tokens_post_compaction_and_model_switch() {
        let messages = vec![
            ChatMessage::user("x".repeat(4_000)),
            ChatMessage::assistant("y".repeat(4_000)),
        ];
        // 1. Pre-compaction: actual provider counts win over chars/4 estimate.
        let pre = project_context_window_usage(ContextWindowProjectionInput {
            context_window: 200_000,
            compaction_threshold_ratio: CONTEXT_COMPACTION_THRESHOLD_RATIO,
            system_and_tools_tokens: 1_200,
            messages: &messages,
            attachments_tokens: 300,
            compacted_summary_tokens: 0,
            latest_usage: Some(crate::types::LatestRoundUsage {
                input_tokens: 40_000,
                cache_read_tokens: 10_000,
                output_tokens: 2_500,
                is_estimated: false,
            }),
        });
        assert_eq!(pre.used_tokens, 52_500);
        assert_eq!(pre.context_window, 200_000);
        assert!(!pre.is_estimated);
        assert_eq!(pre.system_and_tools_tokens, 1_200);
        assert_eq!(pre.attachments_tokens, 300);
        assert_eq!(pre.messages_tokens, 51_000);
        assert!((pre.compaction_threshold_ratio - 0.85).abs() < f32::EPSILON);

        // 2. Post-compaction reset: latest_usage cleared, tail compacted cleanly.
        let compacted_tail = vec![ChatMessage::user("continue")];
        let post = project_context_window_usage(ContextWindowProjectionInput {
            context_window: 200_000,
            compaction_threshold_ratio: CONTEXT_COMPACTION_THRESHOLD_RATIO,
            system_and_tools_tokens: 1_200,
            messages: &compacted_tail,
            attachments_tokens: 0,
            compacted_summary_tokens: 250,
            latest_usage: None,
        });
        assert!(post.is_estimated);
        assert!(post.used_tokens < pre.used_tokens);
        assert_eq!(post.messages_tokens, 2 + 250);
        assert_eq!(post.used_tokens, 1_200 + 252);

        // 3. Mid-session model switch recalculates against the new context_window.
        let switched = project_context_window_usage(ContextWindowProjectionInput {
            context_window: 32_000,
            compaction_threshold_ratio: CONTEXT_COMPACTION_THRESHOLD_RATIO,
            system_and_tools_tokens: 1_200,
            messages: &messages,
            attachments_tokens: 300,
            compacted_summary_tokens: 0,
            latest_usage: Some(crate::types::LatestRoundUsage {
                input_tokens: 20_000,
                cache_read_tokens: 0,
                output_tokens: 1_000,
                is_estimated: false,
            }),
        });
        assert_eq!(switched.used_tokens, 21_000);
        assert_eq!(switched.context_window, 32_000);
        let ratio = switched.used_tokens as f32 / switched.context_window as f32;
        assert!(ratio > 0.65 && ratio < 0.66);
    }

    #[test]
    fn local_date_line_formats_date_weekday_offset_and_keeps_same_day_cache_stable() {
        // 2026-12-11T00:05:00Z = Friday
        let base_days = days_from_civil(2026, 12, 11);
        let morning_utc = base_days * 86_400 + 300;
        let evening_utc = base_days * 86_400 + 18 * 3_600 + 42;

        // Same UTC day with UTC+05:30 produces identical date header across seconds/hours.
        let line_morning = format_local_date_line(morning_utc, 330);
        let line_evening = format_local_date_line(evening_utc, 330);
        assert_eq!(
            line_morning,
            "Current local date: 2026-12-11 (Friday), UTC+05:30"
        );
        assert_eq!(line_morning, line_evening);

        // Negative offset crosses midnight backwards to 2026-12-10 (Thursday).
        let line_la = format_local_date_line(morning_utc, -480);
        assert_eq!(
            line_la,
            "Current local date: 2026-12-10 (Thursday), UTC-08:00"
        );

        // Zero offset prints UTC+00:00.
        assert_eq!(
            format_local_date_line(morning_utc, 0),
            "Current local date: 2026-12-11 (Friday), UTC+00:00"
        );
    }

    #[test]
    fn legacy_v013_durable_session_state_defaults_plane_id_to_native_skarn() {
        let legacy_json = r#"{
            "schema": 1,
            "session_id": "sess-legacy-013",
            "title": "Legacy Durable Session",
            "created_at": 1700000000000,
            "updated_at": 1700000001000,
            "model": "gpt-4o",
            "mode": "execute"
        }"#;
        let state: AgentSessionState = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(state.plane_id, DEFAULT_NATIVE_PLANE_ID);
    }

    #[test]
    fn legacy_v013_durable_session_state_defaults_to_direct_isolation() {
        let legacy_json = r#"{
            "schema": 1,
            "session_id": "sess-legacy-wt",
            "title": "Legacy Direct Session",
            "created_at": 1700000000000,
            "updated_at": 1700000001000,
            "model": "gpt-4o",
            "mode": "execute",
            "project_path": "/tmp/repo"
        }"#;
        let state: AgentSessionState = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(state.workspace_isolation, WorkspaceIsolation::Direct);
        assert_eq!(state.worktree_path, None);
        assert_eq!(state.worktree_branch, None);
        assert_eq!(state.base_repo_root, None);
        assert_eq!(state.effective_workspace_root(), Some("/tmp/repo"));

        let mut isolated = state;
        isolated.workspace_isolation = WorkspaceIsolation::Worktree;
        isolated.worktree_path = Some("/tmp/skarn-data/worktrees/h/s".into());
        isolated.worktree_branch = Some("skarn/s".into());
        isolated.base_repo_root = Some("/tmp/repo".into());
        assert_eq!(
            isolated.effective_workspace_root(),
            Some("/tmp/skarn-data/worktrees/h/s")
        );
    }

    #[test]
    fn fresh_writes_use_skarn_and_legacy_sessions_remain_readable() {
        let root = temp_root();
        let legacy_dir = root.join(LEGACY_AGENT_SESSIONS_DIR).join("sess-legacy");
        let legacy_shadow_dir = root.join(LEGACY_AGENT_SESSIONS_DIR).join("sess-shared");
        fs::create_dir_all(&legacy_dir).expect("mkdir legacy");
        fs::create_dir_all(&legacy_shadow_dir).expect("mkdir legacy shadow");

        let legacy_state = serde_json::json!({
            "schema": SESSION_SCHEMA,
            "session_id": "sess-legacy",
            "title": "Legacy Session",
            "created_at": 1700000000000_u64,
            "updated_at": 1700000001000_u64,
            "model": "gpt-4o",
            "mode": "execute"
        });
        let legacy_shadow_state = serde_json::json!({
            "schema": SESSION_SCHEMA,
            "session_id": "sess-shared",
            "title": "Old Shadow Title",
            "created_at": 1700000000000_u64,
            "updated_at": 1700000001000_u64,
            "model": "gpt-4o",
            "mode": "execute"
        });
        fs::write(legacy_dir.join(STATE_FILE), legacy_state.to_string()).expect("write state");
        fs::write(
            legacy_dir.join(TODOS_FILE),
            serde_json::to_string(&vec![TodoItem {
                id: "t1".into(),
                title: "Verify fallback".into(),
                status: TodoStatus::Pending,
                active_form: None,
                updated_at: 0,
            }])
            .expect("todos json"),
        )
        .expect("write todos");
        let user_entry = TranscriptEntry::User {
            id: "u1".into(),
            timestamp: 1,
            content: "hello from legacy".into(),
            images: Vec::new(),
            context_mentions: Vec::new(),
        };
        fs::write(
            legacy_dir.join(TRANSCRIPT_FILE),
            format!("{}\n", serde_json::to_string(&user_entry).unwrap()),
        )
        .expect("write transcript");
        fs::write(
            legacy_shadow_dir.join(STATE_FILE),
            legacy_shadow_state.to_string(),
        )
        .expect("write shadow state");

        let store = AgentSessionStore::new(&root);
        // Fresh writes strictly target `.skarn/agent-sessions`.
        store
            .create(
                "sess-fresh",
                "Fresh Skarn Session",
                Some("model-a"),
                AgentSessionMode::Execute,
            )
            .expect("create fresh");
        store
            .create(
                "sess-shared",
                "New Primary Title",
                Some("model-a"),
                AgentSessionMode::Execute,
            )
            .expect("create shared");
        assert!(root
            .join(".skarn/agent-sessions/sess-fresh/state.json")
            .is_file());
        assert!(root
            .join(".skarn/agent-sessions/sess-shared/state.json")
            .is_file());
        assert!(!root.join(".selora/agent-sessions/sess-fresh").exists()); // skarn-v1-migration-compat

        // Legacy sessions load non-destructively, and `.skarn` shadows duplicates.
        assert!(store.exists("sess-legacy"));
        let loaded = store.load("sess-legacy").expect("load").expect("present");
        assert_eq!(loaded.state.title, "Legacy Session");
        assert_eq!(loaded.todos.len(), 1);
        assert_eq!(loaded.transcript.entries.len(), 1);

        let listed = store.list().expect("list");
        let ids: Vec<&str> = listed.iter().map(|s| s.session_id.as_str()).collect();
        assert!(ids.contains(&"sess-fresh"));
        assert!(ids.contains(&"sess-legacy"));
        assert_eq!(ids.iter().filter(|id| **id == "sess-shared").count(), 1);
        let shared = listed
            .iter()
            .find(|s| s.session_id == "sess-shared")
            .expect("shared summary");
        assert_eq!(shared.title, "New Primary Title");

        // Delete never destroys legacy files on disk, yet tombstones deleted
        // legacy & shadowed sessions so they stay deleted across resync/restart.
        store.delete("sess-legacy").expect("delete legacy");
        assert!(legacy_dir.join(STATE_FILE).is_file());
        assert!(legacy_shadow_dir.join(STATE_FILE).is_file());
        assert!(!store.exists("sess-legacy"));
        assert!(store.load("sess-legacy").expect("load legacy").is_none());

        let reloaded = AgentSessionStore::new(&root);
        let reloaded_ids: Vec<String> = reloaded
            .list()
            .expect("list reloaded")
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert!(!reloaded_ids.iter().any(|id| id == "sess-legacy"));
        assert!(reloaded_ids.iter().any(|id| id == "sess-fresh"));
        assert!(reloaded_ids.iter().any(|id| id == "sess-shared"));

        // Deleting a shadowed session removes `.skarn` AND suppresses the legacy shadow.
        reloaded.delete("sess-shared").expect("delete shared");
        assert!(!root.join(".skarn/agent-sessions/sess-shared").exists());
        assert!(legacy_shadow_dir.join(STATE_FILE).is_file());
        assert!(!reloaded.exists("sess-shared"));
        let after_shared: Vec<String> = AgentSessionStore::new(&root)
            .list()
            .expect("list after shared delete")
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert!(!after_shared.iter().any(|id| id == "sess-shared"));

        let _ = fs::remove_dir_all(&root);
    }
}
