use super::*;

/// First-class composer work posture (`Shift+Tab` toggles `Build` <-> `Plan`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ComposerWorkMode {
    #[default]
    Build,
    Plan,
}

impl ComposerWorkMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Plan => "Plan",
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::Build => Self::Plan,
            Self::Plan => Self::Build,
        }
    }
}

/// Structured plan checklist rendered as a hairline `PlanCard` in `transcript.rs`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanCardData {
    pub id: String,
    pub title: String,
    pub summary: Option<String>,
    pub steps: Vec<String>,
}

/// Extract a structured numbered checklist plan from an assistant message when a
/// clear `Plan` heading or implementation checklist is present.
pub fn extract_structured_plan(id: &str, prose: &str) -> Option<PlanCardData> {
    let lines: Vec<&str> = prose.lines().collect();
    let mut heading_idx: Option<(usize, String)> = None;
    for (idx, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        let heading_text = trimmed.trim_start_matches('#').trim();
        let is_heading = trimmed.starts_with('#')
            || (trimmed.ends_with(':') && heading_text.len() <= 48)
            || (trimmed.starts_with("**") && trimmed.ends_with("**"));
        if !is_heading {
            continue;
        }
        let clean = heading_text.trim_matches('*').trim_end_matches(':').trim();
        let lower = clean.to_ascii_lowercase();
        if lower == "plan"
            || lower.contains("implementation plan")
            || lower.contains("proposed plan")
            || lower.contains("action plan")
            || lower.contains("execution plan")
            || lower.ends_with(" plan")
        {
            heading_idx = Some((idx, clean.to_string()));
            break;
        }
    }
    let (start_idx, title) = heading_idx?;
    let mut steps = Vec::new();
    let mut summary_lines = Vec::new();
    let mut started_list = false;

    for raw in &lines[start_idx + 1..] {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if started_list {
                continue;
            }
            continue;
        }
        if trimmed.starts_with('#') && started_list {
            break;
        }
        if let Some(step) = parse_plan_step_line(trimmed) {
            started_list = true;
            steps.push(step);
        } else if !started_list && summary_lines.len() < 2 {
            summary_lines.push(trimmed.to_string());
        } else if started_list && !trimmed.starts_with(' ') {
            // Stop at the first non-list prose paragraph after steps.
            break;
        }
    }
    if steps.is_empty() {
        return None;
    }
    Some(PlanCardData {
        id: format!("plan-{id}"),
        title,
        summary: (!summary_lines.is_empty()).then(|| summary_lines.join(" ")),
        steps,
    })
}

fn parse_plan_step_line(line: &str) -> Option<String> {
    // Task checkboxes: `- [ ] ...` / `- [x] ...` / `* [ ] ...`
    for prefix in ["- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "* [X] "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            let clean = rest.trim();
            return (!clean.is_empty()).then(|| clean.to_string());
        }
    }
    // Numbered items: `1. ...`, `12) ...`
    let digit_end = line.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_end > 0 {
        let after_digits = &line[digit_end..];
        if let Some(rest) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        {
            let clean = rest.trim();
            return (!clean.is_empty()).then(|| clean.to_string());
        }
    }
    None
}

/// System instruction appended when sending a prompt while `Plan` mode is active.
pub const PLAN_MODE_SYSTEM_INSTRUCTION: &str =
    "You are in READ-ONLY Plan Mode. Explore the codebase using read-only tools only — \
     do NOT attempt file edits or mutating shell commands. Respond with a concise \
     `## Plan` section containing a numbered checklist of concrete implementation steps \
     referencing exact file paths so the user can approve and build in one click.";

/// Attached text snippet preserved across drafts, queues, and edits.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueuedTextSnippet {
    pub id: String,
    pub filename: String,
    pub content: String,
    pub byte_size: usize,
    pub line_count: usize,
}

/// Format a prompt with an optional quoted reply block and attached text snippets.
pub fn format_prompt_with_reply_and_snippets(
    text: &str,
    reply_to: Option<&ComposerReplyTarget>,
    snippets: &[QueuedTextSnippet],
) -> String {
    let mut prompt = text.to_string();
    if let Some(reply) = reply_to {
        let quoted = format_reply_quote_block(&reply.full_text);
        if !quoted.is_empty() {
            if prompt.trim().is_empty() {
                prompt = quoted;
            } else {
                prompt = format!("{quoted}\n\n{prompt}");
            }
        }
    }
    if !snippets.is_empty() {
        let mut appendix = String::new();
        for snip in snippets {
            if !appendix.is_empty() || !prompt.trim().is_empty() {
                appendix.push_str("\n\n");
            }
            appendix.push_str(&format!(
                "Attached snippet `{}` ({}, {} lines):\n```text\n{}\n```",
                snip.filename,
                crate::image_attachments::format_byte_size(snip.byte_size),
                snip.line_count,
                snip.content.trim_end_matches('\n')
            ));
        }
        prompt.push_str(&appendix);
    }
    prompt
}

/// Collapse a composed prompt into a single-line preview for queue/steer chips.
pub(super) fn make_single_line_preview(
    text: &str,
    reply_to: Option<&ComposerReplyTarget>,
    image_count: usize,
    file_count: usize,
    snippet_count: usize,
) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed.is_empty() {
        return collapsed;
    }
    if image_count > 0 {
        return if image_count == 1 {
            "1 image attachment".to_string()
        } else {
            format!("{image_count} image attachments")
        };
    }
    if file_count > 0 {
        return if file_count == 1 {
            "1 file attachment".to_string()
        } else {
            format!("{file_count} file attachments")
        };
    }
    if snippet_count > 0 {
        return if snippet_count == 1 {
            "1 text snippet".to_string()
        } else {
            format!("{snippet_count} text snippets")
        };
    }
    if let Some(reply) = reply_to {
        return reply.excerpt.clone();
    }
    "Queued prompt".to_string()
}

/// Mid-flight steering note mirrored inside `RuntimeBridge` for immediate chip rendering
/// and lossless promotion back into the Follow-Up Queue if left unconsumed at turn end.
#[derive(Clone)]
pub struct SteeringNote {
    pub id: String,
    pub text: String,
    pub raw_text: String,
    pub wire_text: String,
    pub reply_to: Option<ComposerReplyTarget>,
    pub images: Vec<crate::image_attachments::PendingImageAttachment>,
    pub files: Vec<crate::file_attachments::PendingFileAttachment>,
    pub snippets: Vec<QueuedTextSnippet>,
}

impl SteeringNote {
    pub fn has_reply(&self) -> bool {
        self.reply_to.is_some()
    }
}

/// A FIFO queued follow-up prompt scoped to a single `SessionId`.
#[derive(Clone)]
pub struct QueuedPrompt {
    pub id: String,
    pub text: String,
    pub reply_to: Option<ComposerReplyTarget>,
    pub images: Vec<crate::image_attachments::PendingImageAttachment>,
    pub files: Vec<crate::file_attachments::PendingFileAttachment>,
    pub snippets: Vec<QueuedTextSnippet>,
}

impl QueuedPrompt {
    pub fn has_reply(&self) -> bool {
        self.reply_to.is_some()
    }

    pub fn preview_text(&self) -> String {
        make_single_line_preview(
            &self.text,
            self.reply_to.as_ref(),
            self.images.len(),
            self.files.len(),
            self.snippets.len(),
        )
    }
}

/// Full composer draft restored losslessly when editing a queued prompt.
#[derive(Clone)]
pub struct ComposerDraftRestore {
    pub text: String,
    pub reply_to: Option<ComposerReplyTarget>,
    pub images: Vec<crate::image_attachments::PendingImageAttachment>,
    pub files: Vec<crate::file_attachments::PendingFileAttachment>,
    pub snippets: Vec<QueuedTextSnippet>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingUntrustedRecovery {
    pub reason: String,
    pub requested_mode: Option<AgentModeDto>,
    pub workspace_key: String,
}

pub const REPLY_EXCERPT_MAX_CHARS: usize = 120;
pub const REPLY_QUOTE_MAX_CHARS: usize = 1200;

/// UTF-8-safe single-line excerpt for the composer reply pill.
pub fn make_reply_excerpt(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= REPLY_EXCERPT_MAX_CHARS {
        return collapsed;
    }
    let cutoff = REPLY_EXCERPT_MAX_CHARS.saturating_sub(1);
    let end_byte = collapsed
        .char_indices()
        .nth(cutoff)
        .map(|(idx, _)| idx)
        .unwrap_or(collapsed.len());
    let prefix = &collapsed[..end_byte];
    let safe_cut = prefix
        .rfind(char::is_whitespace)
        .filter(|&pos| end_byte.saturating_sub(pos) <= 24 && pos > 0)
        .unwrap_or(end_byte);
    format!("{}…", prefix[..safe_cut].trim_end())
}

/// Format a bounded Markdown quote block prepended when submitting a reply to a prior response.
pub fn format_reply_quote_block(full_text: &str) -> String {
    let trimmed = full_text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let bounded = if trimmed.chars().count() > REPLY_QUOTE_MAX_CHARS {
        let cutoff = REPLY_QUOTE_MAX_CHARS.saturating_sub(1);
        let end_byte = trimmed
            .char_indices()
            .nth(cutoff)
            .map(|(idx, _)| idx)
            .unwrap_or(trimmed.len());
        format!("{}…", trimmed[..end_byte].trim_end())
    } else {
        trimmed.to_string()
    };
    let mut out = String::from("> Replying to previous response:\n");
    for line in bounded.lines() {
        let line_trimmed = line.trim_end();
        if line_trimmed.is_empty() {
            out.push_str(">\n");
        } else {
            out.push_str("> ");
            out.push_str(line_trimmed);
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

/// Target sent user message loaded into the composer for rewind-and-resend editing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComposerEditTarget {
    pub session_id: SessionId,
    pub message_id: skarn_protocol::MessageId,
    pub original_text: String,
}

/// Quoted assistant response attached above the composer textarea while drafting a reply.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComposerReplyTarget {
    pub session_id: Option<SessionId>,
    pub turn_id: String,
    pub excerpt: String,
    pub full_text: String,
}

impl ComposerReplyTarget {
    pub fn new(session_id: Option<SessionId>, turn_id: String, full_text: String) -> Self {
        let excerpt = make_reply_excerpt(&full_text);
        Self {
            session_id,
            turn_id,
            excerpt,
            full_text,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ComposerRecoveryState {
    FolderMissing {
        path: String,
        session_id: SessionId,
    },
    WorkspaceUntrusted {
        reason: String,
        requested_mode: Option<AgentModeDto>,
    },
    BranchDrifted {
        session_id: SessionId,
        expected: String,
        current: String,
    },
    TurnFailed {
        session_id: SessionId,
        message: String,
        retry_message_id: Option<skarn_protocol::MessageId>,
        retry_prompt: Option<String>,
    },
}

pub fn is_untrusted_error(code: &str, message: &str) -> bool {
    let lower_msg = message.to_ascii_lowercase();
    code.eq_ignore_ascii_case("workspace_untrusted")
        || lower_msg.contains("workspace_untrusted")
        || lower_msg.contains("workspace trust required")
}

pub fn compact_human_error(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return "The last turn failed.".to_string();
    }
    const MAX_CHARS: usize = 128;
    if trimmed.chars().count() <= MAX_CHARS {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(MAX_CHARS - 1).collect();
        format!("{}…", prefix.trim_end())
    }
}
