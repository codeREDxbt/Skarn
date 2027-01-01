//! Cross-model thinking-block scrubbing and handoff boundary helpers.

use crate::types::ChatMessage;

pub(super) fn split_leading_think_blocks(content: &str) -> (String, String) {
    let mut rest = content.trim_start();
    let mut collected = String::new();
    loop {
        let (open_len, close_tag) = if rest.starts_with("<think>") {
            ("<think>".len(), "</think>")
        } else if rest.starts_with("<thinking>") {
            ("<thinking>".len(), "</thinking>")
        } else {
            break;
        };
        let after_open = &rest[open_len..];
        let Some(end_idx) = after_open.find(close_tag) else {
            break;
        };
        let block = after_open[..end_idx].trim();
        if !block.is_empty() {
            if !collected.is_empty() {
                collected.push_str("\n\n");
            }
            collected.push_str(block);
        }
        rest = after_open[end_idx + close_tag.len()..].trim_start();
    }
    (collected, rest.to_owned())
}

fn strip_tag_blocks_ci(input: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let open_lower = open.to_ascii_lowercase();
    let close_lower = close.to_ascii_lowercase();
    let lower = input.to_ascii_lowercase();
    if lower.len() != input.len() {
        // Non-ASCII byte lengths differed under ASCII-only? Note to_ascii_lowercase
        // preserves byte indices for UTF-8 strings cleanly! Guard anyway:
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < input.len() {
        let Some(rel_start) = lower[cursor..].find(&open_lower) else {
            out.push_str(&input[cursor..]);
            break;
        };
        let abs_start = cursor + rel_start;
        let tag_end_offset = abs_start + open_lower.len();
        let next_byte = input.as_bytes().get(tag_end_offset).copied();
        if !matches!(
            next_byte,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n')
        ) {
            out.push_str(&input[cursor..tag_end_offset]);
            cursor = tag_end_offset;
            continue;
        }
        let Some(rel_gt) = input[tag_end_offset..].find('>') else {
            out.push_str(&input[cursor..]);
            break;
        };
        let content_start = tag_end_offset + rel_gt + 1;
        out.push_str(&input[cursor..abs_start]);
        if let Some(rel_close) = lower[content_start..].find(&close_lower) {
            cursor = content_start + rel_close + close_lower.len();
        } else {
            // Unclosed thinking/signature block: drop trailing opaque block up to double newline if present.
            if let Some(blank) = input[content_start..].find("\n\n") {
                cursor = content_start + blank + 2;
            } else {
                cursor = input.len();
            }
        }
    }
    out
}

/// Scrub non-portable provider-specific reasoning blocks and opaque thought
/// signatures from prior assistant turns before crossing models/providers.
pub fn scrub_non_portable_thinking(content: &str) -> String {
    let mut cleaned = content.to_owned();
    for tag in [
        "think",
        "thinking",
        "thought",
        "reasoning",
        "thought_signature",
        "signature",
        "redacted_thinking",
    ] {
        cleaned = strip_tag_blocks_ci(&cleaned, tag);
    }
    let mut filtered_lines = Vec::new();
    for line in cleaned.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("thought_signature:")
            || lower.starts_with("\"thought_signature\":")
            || lower.starts_with("reasoning_details:")
            || lower.starts_with("\"reasoning_details\":")
        {
            continue;
        }
        filtered_lines.push(line);
    }
    filtered_lines.join("\n").trim().to_owned()
}

/// Normalize prior conversation messages so crossing providers after a model
/// switch never leaks foreign reasoning tags/signatures or invalid empty turns.
pub fn normalize_conversation_for_handoff(messages: &mut [ChatMessage]) {
    for msg in messages.iter_mut() {
        if msg.role != crate::types::Role::Assistant {
            continue;
        }
        let had_content = !msg.content.trim().is_empty();
        let scrubbed = scrub_non_portable_thinking(&msg.content);
        if scrubbed.is_empty() && had_content && msg.tool_calls.is_none() {
            msg.content = "[prior reasoning omitted on model handoff]".to_owned();
        } else {
            msg.content = scrubbed;
        }
    }
}

/// Build the concise wire-level handoff instruction injected before the next user turn.
pub fn handoff_boundary_prompt(
    from_model_id: &str,
    to_model_id: &str,
    summary: Option<&str>,
) -> String {
    let mut note = format!(
        "[Model Handoff] You are now `{to_model_id}`, taking over mid-session from \
         `{from_model_id}`. Continue seamlessly using the established conversation facts \
         and decisions. Identify yourself only as `{to_model_id}` if asked, and never \
         claim to be `{from_model_id}`."
    );
    if let Some(summary) = summary.map(str::trim).filter(|s| !s.is_empty()) {
        note.push_str("\n\n## Compacted Context Bridge\n");
        note.push_str(summary);
    }
    note
}

/// Insert the wire-level handoff boundary message immediately before the last
/// `Role::User` message (or at the end if no user message is present).
pub fn inject_handoff_boundary_before_last_user(
    messages: &mut Vec<ChatMessage>,
    from_model_id: &str,
    to_model_id: &str,
    summary: Option<&str>,
) {
    let note = ChatMessage::system(handoff_boundary_prompt(from_model_id, to_model_id, summary));
    let insert_at = messages
        .iter()
        .rposition(|msg| msg.role == crate::types::Role::User)
        .unwrap_or(messages.len());
    messages.insert(insert_at, note);
}
