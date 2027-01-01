//! Durable session schema types and transcript-to-conversation projection.

use serde::{Deserialize, Serialize};

use crate::agent::ApprovalCard;
use crate::chat_types::ToolCall;
use crate::types::{ChatMessage, Role};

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
pub use crate::agent::plan::{TodoItem, TodoStatus};

impl TodoStatus {
    pub(super) fn label(self) -> &'static str {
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

pub(super) fn default_native_plane_id() -> String {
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
