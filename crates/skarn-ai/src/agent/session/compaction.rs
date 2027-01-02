//! Conversation compaction and context-window usage projection.

use std::fmt;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::agent::turn::ChatStream;
use crate::types::{ChatEvent, ChatMessage, ChatRequest, Role};

use super::clock::now_millis;
use super::types::{CompactionCursor, TodoItem, TodoStatus};
use super::{COMPACTION_THRESHOLD, CONTEXT_COMPACTION_THRESHOLD_RATIO, MAX_SUMMARY_CHARS};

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
    let est_messages = crate::agent::turn::estimate_conversation_tokens(input.messages)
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
pub(super) const COMPACTION_SUMMARY_PREFIX: &str =
    "You are continuing a compacted Skarn coding-agent session. The full history is on \
     disk; this is the carried-forward state.\n\n";

pub(super) fn is_compaction_summary(message: &ChatMessage) -> bool {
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

pub(super) fn role_label(role: Role) -> &'static str {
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
/// the cursor separately. A pending card refuses compaction outright — a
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
    while let Ok(event) = rx.try_recv() {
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
    let tokens_before = crate::agent::turn::estimate_conversation_tokens(conversation);
    let tokens_after = crate::agent::turn::estimate_conversation_tokens(&compacted);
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
