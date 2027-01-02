//! Mid-session model handoff summarization and deterministic extractive fallback.

use tokio::sync::mpsc;

use crate::agent::turn::ChatStream;
use crate::types::{ChatEvent, ChatMessage, ChatRequest, Role};

use super::compaction::{bound_summary, role_label};
use super::types::{TodoItem, TodoStatus};
use super::MAX_SUMMARY_CHARS;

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

    for message in conversation
        .iter()
        .filter(|m| m.role != Role::System || super::compaction::is_compaction_summary(m))
    {
        match message.role {
            Role::System => {
                let body = message
                    .content
                    .strip_prefix(super::compaction::COMPACTION_SUMMARY_PREFIX)
                    .unwrap_or(&message.content);
                let compact = collapse_whitespace_preview(body, 240);
                if !compact.is_empty() && goal_lines.is_empty() {
                    goal_lines.push(compact);
                }
            }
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
    for message in conversation
        .iter()
        .filter(|m| m.role != Role::System || super::compaction::is_compaction_summary(m))
    {
        if super::compaction::is_compaction_summary(message) {
            let body = message
                .content
                .strip_prefix(super::compaction::COMPACTION_SUMMARY_PREFIX)
                .unwrap_or(&message.content);
            messages.push(ChatMessage::user(format!("prior summary:\n{body}")));
            continue;
        }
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
    while let Ok(event) = rx.try_recv() {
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
