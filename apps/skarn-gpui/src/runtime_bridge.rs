//! Shell-agnostic `SkarnRuntime` <-> GPUI bridge.
//!
//! Boots `Arc<SkarnRuntime>` on `skarn_runtime::async_rt`, subscribes to its
//! broadcast `RuntimeEvent` stream, and pushes state updates into GPUI entities
//! via `AsyncApp::update(...)` + `cx.notify()` with zero polling loops.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{AsyncApp, Context, PathPromptOptions, Task, WeakEntity};
use serde::{Deserialize, Serialize};
use skarn_protocol::{
    ActionClassDto, AgentModeDto, AgentPhase, AgentSessionLiveDto, AgentSessionSummaryDto,
    AgentTimelineEventDto, AgentsSnapshotDto, ApiKeyStatusDto, ApprovalId, ApprovalNeededDto,
    AttachmentDto, BootstrapState, BufferId, BufferSnapshotDto, CommandResultDto, DecisionDto,
    DecisionTraceDto, DiagnosticDto, DiagnosticSeverity, FileTreeDto, FrontendCommand,
    FrontendEvent, GitStatusDto, LspServerStateDto, MentionCandidateDto, MessageImageAttachmentDto,
    ModelDto, ProtocolErrorDto, ReasoningCapabilityDto, ReasoningKindDto, RequestEnvelope,
    RequestId, ScopedGrantDto, SessionId, SettingsPatchDto, SkillSourceDto, StartupMode,
    SubagentActivityDto, SubagentPolicyDto, SubagentTerminalStatus, TextChange, TextPosition,
    TurnCheckpointSummaryDto, TurnId, WorkflowApprovalNeededDto, WorkflowRunDto, WorkflowSpecDto,
    WorkflowStatus, WorkspacePath, PROTOCOL_VERSION,
};
pub use skarn_runtime::sessions::{
    derive_session_title, is_placeholder_session_title, should_auto_retitle,
};
use skarn_runtime::{AgentsProjection, AppSurface, RuntimeEvent, SkarnRuntime};
use uuid::Uuid;

use crate::sound::{play_cue, SoundCue};
use crate::theme::{
    StudioTheme, ThemeVariant, EDITOR_AGENT_DOCK_WIDTH_PX, EDITOR_SIDEBAR_WIDTH_PX,
    SIDEBAR_WIDTH_PX,
};
use crate::toasts::{ToastQueue, ToastTone};
use crate::updates::{
    check_for_update, download_and_verify_update, install_verified_update, InstallOutcome,
    UpdateCheckResult, UpdateError, UpdateStatus,
};

/// Strip optional trailing `:line` or `:line:col` suffixes (preserving Windows drive letters `C:\`).
pub fn strip_line_col_suffix(raw: &str) -> &str {
    let mut s = raw;
    for _ in 0..2 {
        if let Some((head, tail)) = s.rsplit_once(':') {
            if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) && head.len() > 1 {
                s = head;
                continue;
            }
        }
        break;
    }
    s
}

/// Active tab inside the Editor window's left sidebar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EditorLeftTab {
    #[default]
    Files,
    Changes,
}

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

/// Return the leaf filename from a slash- or backslash-delimited path.
pub fn leaf_filename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

/// Per-file edit summary surfaced in the inline turn file-change strip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TurnFileChange {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
}

/// Estimate `(additions, deletions)` line counts for a completed mutating tool call.
pub fn compute_tool_line_delta(tool: &ToolWorkItem) -> (usize, usize) {
    if !tool.is_modified_file_tool() {
        return (0, 0);
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&tool.args_summary) {
        if tool.tool_name == "write_file" {
            for key in ["content", "Content", "text"] {
                if let Some(s) = val.get(key).and_then(|v| v.as_str()) {
                    let lines = if s.is_empty() { 0 } else { s.lines().count() };
                    return (lines, 0);
                }
            }
        }
        if tool.tool_name == "edit_file" {
            let old = ["old_string", "target", "Target", "old"]
                .iter()
                .find_map(|k| val.get(*k).and_then(|v| v.as_str()));
            let new = ["new_string", "replacement", "Replacement", "new"]
                .iter()
                .find_map(|k| val.get(*k).and_then(|v| v.as_str()));
            if let (Some(o), Some(n)) = (old, new) {
                return diff_line_counts(o, n);
            }
        }
        if tool.tool_name == "apply_patch" {
            for key in ["patch", "diff", "content"] {
                if let Some(s) = val.get(key).and_then(|v| v.as_str()) {
                    return count_unified_diff_lines(s);
                }
            }
        }
    }
    if let Some(summary) = tool.result_summary.as_deref() {
        let (a, d) = count_unified_diff_lines(summary);
        if a > 0 || d > 0 {
            return (a, d);
        }
        if let Some(parsed) = parse_plus_minus_summary(summary) {
            return parsed;
        }
    }
    (0, 0)
}

fn diff_line_counts(old: &str, new: &str) -> (usize, usize) {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    (new_end - prefix, old_end - prefix)
}

fn count_unified_diff_lines(text: &str) -> (usize, usize) {
    let mut additions = 0usize;
    let mut deletions = 0usize;
    for line in text.lines() {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            continue;
        }
        if line.starts_with('+') {
            additions += 1;
        } else if line.starts_with('-') {
            deletions += 1;
        }
    }
    (additions, deletions)
}

fn parse_plus_minus_summary(summary: &str) -> Option<(usize, usize)> {
    let mut add = None;
    let mut del = None;
    for token in summary.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| matches!(c, '(' | ')' | ',' | ';' | '.'));
        if let Some(n) = cleaned.strip_prefix('+') {
            if let Ok(v) = n.parse::<usize>() {
                add = Some(v);
            }
        } else if let Some(n) = cleaned.strip_prefix('-') {
            if let Ok(v) = n.parse::<usize>() {
                del = Some(v);
            }
        }
    }
    if add.is_some() || del.is_some() {
        Some((add.unwrap_or(0), del.unwrap_or(0)))
    } else {
        None
    }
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
fn make_single_line_preview(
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

/// Active tab inside the Agents window's left rail (`Sessions` | `Automations`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AgentsSidebarTab {
    #[default]
    Sessions,
    Automations,
}

/// Active tool inside the `AgentsWindow` right-side Unified Sidebar.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum InspectorTab {
    #[default]
    Agents,
    Tasks,
    Changes,
    Files,
    Terminal,
    Decisions,
    Workflows,
}

impl InspectorTab {
    #[allow(dead_code)]
    pub const ALL: [Self; 7] = [
        Self::Agents,
        Self::Tasks,
        Self::Changes,
        Self::Files,
        Self::Terminal,
        Self::Decisions,
        Self::Workflows,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Tasks => "Tasks",
            Self::Changes => "Changes",
            Self::Files => "Files",
            Self::Terminal => "Terminal",
            Self::Decisions => "Decisions",
            Self::Workflows => "Workflows",
        }
    }
}

/// Active mode inside `FilePreviewPaneView` (`Preview | Diff`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FilePreviewMode {
    #[default]
    Preview,
    Diff,
}

/// Descriptor for the file or inline snippet currently shown in `FilePreviewPaneView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePreviewState {
    pub rel_path: String,
    pub mode: FilePreviewMode,
    pub staged: bool,
    pub additions: usize,
    pub deletions: usize,
    /// Optional inline content override (e.g., when previewing an assistant artifact/code block).
    pub inline_content: Option<String>,
    pub inline_lang: Option<String>,
}

pub const INSPECTOR_DEFAULT_WIDTH_PX: f32 = 380.0;
pub const INSPECTOR_MIN_WIDTH_PX: f32 = 300.0;
pub const INSPECTOR_MAX_WIDTH_PX: f32 = 560.0;
pub const INSPECTOR_MAX_WIDTH_FLOOR_PX: f32 = 480.0;
pub const COMPOSER_MIN_WIDTH_PX: f32 = 360.0;
pub const TRANSCRIPT_MIN_WIDTH_PX: f32 = 480.0;
/// Minimum Agent pane width required to display the floating top-right Overview panel.
/// Cleanly above `TRANSCRIPT_MIN_WIDTH_PX` (`480px`) so the panel stays visible when the
/// right sidebar opens at default width on normal viewports and auto-hides before crowding.
pub const OVERVIEW_MIN_AGENT_PANE_PX: f32 = 680.0;
pub const INSPECTOR_EXPANDED_RATIO: f32 = 0.68;
pub const INSPECTOR_EXPANDED_MIN_PX: f32 = 680.0;
pub const INSPECTOR_PERSIST_MAX_WIDTH_PX: f32 = 2400.0;
pub const INSPECTOR_AUTO_SURFACE_MIN_VIEWPORT_PX: f32 = 1280.0;

/// Pure visibility gate for the floating top-right Overview panel inside the Agent pane.
/// Preserves `overview_open` as user intent when the right sidebar opens for other tools
/// (Changes, Files, Terminal, Decisions, Workflows); hides only when Overview is docked
/// into the inspector or when the Agent pane narrows below `OVERVIEW_MIN_AGENT_PANE_PX`.
pub fn should_show_floating_overview(
    overview_open: bool,
    inspector_open: bool,
    inspector_overview_mode: bool,
    agent_pane_w: f32,
) -> bool {
    overview_open
        && !(inspector_open && inspector_overview_mode)
        && agent_pane_w >= OVERVIEW_MIN_AGENT_PANE_PX
}

/// Dynamic upper bound for the Right Inspector given the current window viewport width
/// and whether the left sidebar is open, keeping the transcript/composer at least `360px`.
pub fn inspector_max_width_for_viewport(window_width_px: f32, sidebar_open: bool) -> f32 {
    if window_width_px <= 0.0 || !window_width_px.is_finite() {
        return INSPECTOR_MAX_WIDTH_PX;
    }
    let sidebar_w = if sidebar_open { SIDEBAR_WIDTH_PX } else { 0.0 };
    if sidebar_open {
        (window_width_px - sidebar_w - COMPOSER_MIN_WIDTH_PX).max(INSPECTOR_MIN_WIDTH_PX)
    } else {
        (window_width_px - COMPOSER_MIN_WIDTH_PX).max(INSPECTOR_MAX_WIDTH_FLOOR_PX)
    }
}

/// Clamp a requested inspector width to `[300.0, max_for_viewport]`.
pub fn clamp_inspector_width(width_px: f32, window_width_px: f32, sidebar_open: bool) -> f32 {
    if !width_px.is_finite() {
        return INSPECTOR_DEFAULT_WIDTH_PX;
    }
    let max_w = inspector_max_width_for_viewport(window_width_px, sidebar_open);
    width_px.clamp(INSPECTOR_MIN_WIDTH_PX, max_w)
}

/// Target inspector width when expanded: `min(available, max(680.0, window_width * 0.68))`
/// while preserving at least `TRANSCRIPT_MIN_WIDTH_PX` (`480px`) for the center transcript.
pub fn expanded_inspector_width(window_width_px: f32, sidebar_open: bool) -> f32 {
    let sidebar_w = if sidebar_open { SIDEBAR_WIDTH_PX } else { 0.0 };
    let available =
        (window_width_px - sidebar_w - TRANSCRIPT_MIN_WIDTH_PX).max(INSPECTOR_MIN_WIDTH_PX);
    let target = (window_width_px * INSPECTOR_EXPANDED_RATIO).max(INSPECTOR_EXPANDED_MIN_PX);
    target.min(available).max(INSPECTOR_MIN_WIDTH_PX)
}

/// Whether expanding the right inspector with the left sidebar open would crush
/// the center transcript below `TRANSCRIPT_MIN_WIDTH_PX` (`480px`).
pub fn expanded_inspector_needs_sidebar_collapse(window_width_px: f32) -> bool {
    if !window_width_px.is_finite() || window_width_px <= 0.0 {
        return false;
    }
    let target = (window_width_px * INSPECTOR_EXPANDED_RATIO).max(INSPECTOR_EXPANDED_MIN_PX);
    let remaining = window_width_px - SIDEBAR_WIDTH_PX - target;
    remaining < TRANSCRIPT_MIN_WIDTH_PX
}
pub const MAX_SUBAGENT_LOG_ENTRIES: usize = 120;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubagentLogKind {
    Status,
    ToolCall,
    ToolResult,
    Summary,
}

/// Compact rolling log entry retained per subagent for click-to-inspect drill-down.
#[derive(Clone, Debug, PartialEq)]
pub struct SubagentLogEntry {
    pub kind: SubagentLogKind,
    pub label: String,
    pub detail: Option<String>,
    pub is_err: bool,
}

/// Materialized live telemetry card for a single subagent in `RuntimeBridge`.
#[derive(Clone, Debug, PartialEq)]
pub struct SubagentCardState {
    pub id: String,
    pub parent_session_id: SessionId,
    pub mission: String,
    pub policy: SubagentPolicyDto,
    /// `None` while running; `Some(...)` once terminal.
    pub status: Option<SubagentTerminalStatus>,
    pub step: u32,
    pub max_steps: u32,
    pub active_tool: Option<String>,
    pub summary_line: Option<String>,
    pub summary: Option<String>,
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
    pub logs: Vec<SubagentLogEntry>,
    pub stop_requested: bool,
    /// Optional short task preview enriched from ACP swarm `plan.json`.
    pub task_preview: Option<String>,
    /// Number of assigned tasks for this worker in ACP swarm `plan.json`.
    pub task_count: usize,
    /// True while this worker is parked on a pending permission request.
    pub awaiting_approval: bool,
}

impl SubagentCardState {
    pub fn is_running(&self) -> bool {
        self.status.is_none()
    }

    pub const fn policy_label(&self) -> &'static str {
        match self.policy {
            SubagentPolicyDto::ReadOnly => "Read-Only",
            SubagentPolicyDto::Full => "Write",
        }
    }

    pub const fn status_label(&self) -> &'static str {
        match self.status {
            None if self.stop_requested => "Stopping",
            None if self.awaiting_approval => "Approval",
            None => "Running",
            Some(status) => status.label(),
        }
    }

    /// Tabular-nums telemetry line (e.g. `Step 7/25 · 14.2s`).
    pub fn telemetry_label(&self) -> String {
        let secs = (self.elapsed_ms as f64) / 1000.0;
        let step_part = if self.max_steps > 0 {
            if self.is_running() {
                format!("Step {}/{}", self.step, self.max_steps)
            } else {
                format!("{}/{}", self.step, self.max_steps)
            }
        } else if self.is_running() {
            format!("Step {}", self.step)
        } else {
            format!("{} steps", self.step)
        };
        if self.elapsed_ms > 0 {
            format!("{step_part} · {secs:.1}s")
        } else {
            step_part
        }
    }

    /// Compact step ratio (`7/25`) for inline transcript chips.
    pub fn step_ratio(&self) -> String {
        if self.max_steps > 0 {
            format!("{}/{}", self.step, self.max_steps)
        } else {
            format!("{}", self.step)
        }
    }

    pub fn push_log(&mut self, entry: SubagentLogEntry) {
        if self.logs.len() >= MAX_SUBAGENT_LOG_ENTRIES {
            let overflow = self.logs.len() + 1 - MAX_SUBAGENT_LOG_ENTRIES;
            self.logs.drain(0..overflow);
        }
        self.logs.push(entry);
    }
}

/// Sanitize a subagent mission into a single calm headline (never raw JSON, no `<think>`, no UUID).
pub fn sanitize_mission_headline(raw: &str) -> String {
    let stripped = skarn_ai::strip_think_blocks(raw);
    let first_line = stripped
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Subagent task");
    let compact: String = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return "Subagent task".to_string();
    }
    if compact.chars().count() > 80 {
        let clipped: String = compact.chars().take(79).collect();
        format!("{clipped}…")
    } else {
        compact
    }
}

/// Parse `(mission, policy)` from `spawn_subagent` tool call JSON arguments.
pub fn parse_spawn_subagent_args(args_json: &str) -> (String, SubagentPolicyDto) {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(args_json) {
        let mission_raw = val
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| val.get("mission").and_then(|v| v.as_str()))
            .unwrap_or("Subagent task");
        let policy = match val
            .get("policy")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("full") => SubagentPolicyDto::Full,
            _ => SubagentPolicyDto::ReadOnly,
        };
        return (sanitize_mission_headline(mission_raw), policy);
    }
    (
        sanitize_mission_headline(args_json),
        SubagentPolicyDto::ReadOnly,
    )
}

/// Extract a subagent child id from a `spawn_subagent` tool result (`subagent `<id>` ...`).
pub fn extract_subagent_id_from_tool_result(summary: &str) -> Option<String> {
    let marker = "subagent `";
    let start = summary.find(marker)? + marker.len();
    let rest = &summary[start..];
    let end = rest.find('`')?;
    let id = rest[..end].trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

/// Active tab inside the Process bottom dock (`Terminal` | `Decisions` | `Workflows`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BottomDockTab {
    #[default]
    Terminal,
    Decisions,
    Workflows,
}

pub const BOTTOM_DOCK_DEFAULT_HEIGHT_PX: f32 = 240.0;
pub const BOTTOM_DOCK_MIN_HEIGHT_PX: f32 = 140.0;
pub const BOTTOM_DOCK_MAX_HEIGHT_PX: f32 = 540.0;
pub const MAX_DECISION_TRACES: usize = 200;
pub const TERMINAL_SCROLLBACK_LINES: usize = 1000;

/// Live terminal session mirrored inside `RuntimeBridge` so tabs persist cleanly
/// across bottom-dock toggles, Inspector tab switches, and peer windows.
pub struct TerminalSessionBuffer {
    pub terminal_id: String,
    pub shell: String,
    pub cwd: String,
    pub title: String,
    pub exit_code: Option<i32>,
    pub cols: u16,
    pub rows: u16,
    pub parser: vt100::Parser,
    pub scroll_offset: usize,
    /// Trailing partial CSI escape sequence retained across chunk boundaries so
    /// PowerShell/ConPTY DSR (`ESC[6n`) handshakes never split and deadlock.
    pending_csi: String,
}

impl TerminalSessionBuffer {
    pub fn new(terminal_id: String, shell: String, cwd: String, cols: u16, rows: u16) -> Self {
        let safe_cols = cols.max(2);
        let safe_rows = rows.max(1);
        let nz_cols = std::num::NonZeroU16::new(safe_cols).expect("non-zero cols");
        let nz_rows = std::num::NonZeroU16::new(safe_rows).expect("non-zero rows");
        let title = shell.clone();
        Self {
            terminal_id,
            shell,
            cwd,
            title,
            exit_code: None,
            cols: safe_cols,
            rows: safe_rows,
            parser: vt100::Parser::new(nz_rows, nz_cols, TERMINAL_SCROLLBACK_LINES),
            scroll_offset: 0,
            pending_csi: String::new(),
        }
    }

    pub fn push_output(&mut self, data: &str) -> Vec<String> {
        self.parser.process(data.as_bytes());
        if let Some(title) = extract_osc_title(data) {
            self.title = title;
        }
        // Keep viewport pinned to bottom if user hasn't scrolled up manually.
        if self.scroll_offset == 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
        self.take_terminal_queries(data)
    }

    /// Scan incoming PTY output for terminal handshake queries that `vt100` does not
    /// answer automatically (notably `ESC[6n` / `ESC[?6n`, which PowerShell waits on
    /// during ConPTY startup). Returns response sequences to write back to the PTY.
    fn take_terminal_queries(&mut self, data: &str) -> Vec<String> {
        let combined = if self.pending_csi.is_empty() {
            data.to_string()
        } else {
            let mut s = std::mem::take(&mut self.pending_csi);
            s.push_str(data);
            s
        };
        let mut replies = Vec::new();
        let bytes = combined.as_bytes();
        let (cursor_row, cursor_col) = self.parser.screen().cursor_position();
        let row_1 = cursor_row.saturating_add(1);
        let col_1 = cursor_col.saturating_add(1);

        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == 0x1b {
                if i + 1 >= bytes.len() {
                    self.pending_csi = "\x1b".to_string();
                    break;
                }
                if bytes[i + 1] == b'[' {
                    // Collect CSI parameter bytes until a final byte (0x40..=0x7E).
                    let mut j = i + 2;
                    while j < bytes.len() && !(0x40..=0x7e).contains(&bytes[j]) {
                        j += 1;
                    }
                    if j >= bytes.len() {
                        // Incomplete CSI sequence; keep only reasonable bounded tail.
                        if bytes.len() - i <= 32 {
                            self.pending_csi = combined[i..].to_string();
                        }
                        break;
                    }
                    let params = &combined[i + 2..j];
                    let final_byte = bytes[j];
                    match (final_byte, params) {
                        (b'n', "6") => replies.push(format!("\x1b[{row_1};{col_1}R")),
                        (b'n', "?6") => replies.push(format!("\x1b[?{row_1};{col_1}R")),
                        (b'n', "5") => replies.push("\x1b[0n".to_string()),
                        (b'c', "") | (b'c', "0") => replies.push("\x1b[?1;2c".to_string()),
                        _ => {}
                    }
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
        replies
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let safe_cols = cols.max(2);
        let safe_rows = rows.max(1);
        if self.cols == safe_cols && self.rows == safe_rows {
            return;
        }
        self.cols = safe_cols;
        self.rows = safe_rows;
        let nz_cols = std::num::NonZeroU16::new(safe_cols).expect("non-zero cols");
        let nz_rows = std::num::NonZeroU16::new(safe_rows).expect("non-zero rows");
        self.parser.screen_mut().set_size(nz_rows, nz_cols);
    }

    pub fn scroll_by(&mut self, delta_lines: isize) {
        let max_scroll = self.parser.screen().scrollback_len();
        let next = if delta_lines < 0 {
            self.scroll_offset
                .saturating_sub(delta_lines.unsigned_abs())
        } else {
            self.scroll_offset
                .saturating_add(delta_lines as usize)
                .min(max_scroll)
        };
        self.scroll_offset = next;
        self.parser.screen_mut().set_scrollback(next);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
        self.parser.screen_mut().set_scrollback(0);
    }
}

/// Extract an OSC 0 / OSC 2 window title (`ESC ] 0 ; <title> BEL` or `ESC \`) from PTY output.
pub fn extract_osc_title(data: &str) -> Option<String> {
    let mut last_title = None;
    let mut rest = data;
    while let Some(pos) = rest.find("\x1b]") {
        let after = &rest[pos + 2..];
        let payload = if let Some(s) = after.strip_prefix("0;") {
            s
        } else if let Some(s) = after.strip_prefix("2;") {
            s
        } else {
            rest = after;
            continue;
        };
        let end_bel = payload.find('\x07');
        let end_st = payload.find("\x1b\\");
        let end = match (end_bel, end_st) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some(len) = end {
            let trimmed = payload[..len].trim();
            if !trimmed.is_empty() {
                last_title = Some(trimmed.to_string());
            }
            rest = &payload[len..];
        } else {
            break;
        }
    }
    last_title
}

/// Identifies a tab inside the Editor window's center workbench.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum EditorTabKind {
    File(BufferId),
    Diff {
        path: WorkspacePath,
        staged: bool,
    },
    Binary {
        path: WorkspacePath,
        size_bytes: u64,
        file_type: String,
    },
}

/// Human-readable file type label for binary preview cards.
pub fn binary_file_type_label(path: &str) -> &'static str {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "otf" => "OpenType font (.otf)",
        "ttf" => "TrueType font (.ttf)",
        "woff" => "WOFF font (.woff)",
        "woff2" => "WOFF2 font (.woff2)",
        "ico" => "Icon image (.ico)",
        "png" => "PNG image (.png)",
        "jpg" | "jpeg" => "JPEG image",
        "gif" => "GIF image (.gif)",
        "webp" => "WebP image (.webp)",
        "bmp" => "Bitmap image (.bmp)",
        "pdf" => "PDF document (.pdf)",
        "exe" => "Windows executable (.exe)",
        "dll" => "Dynamic library (.dll)",
        "so" => "Shared library (.so)",
        "dylib" => "Dynamic library (.dylib)",
        "lib" | "a" => "Static library",
        "pdb" => "Debug symbols (.pdb)",
        "wasm" => "WebAssembly module (.wasm)",
        "zip" => "ZIP archive (.zip)",
        "tar" | "gz" | "7z" => "Compressed archive",
        "mp3" | "wav" | "ogg" | "flac" => "Audio file",
        "mp4" | "mov" | "avi" | "webm" => "Video file",
        _ => "Binary file",
    }
}

/// Format byte sizes cleanly for binary file preview metadata.
pub fn format_file_size_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// Cached structured diff for a file (`skarn_git::FileDiff` + unified text fallback).
#[derive(Clone, Debug)]
pub struct ActiveDiffState {
    pub path: WorkspacePath,
    pub staged: bool,
    pub file_diff: skarn_git::FileDiff,
    pub fallback_unified: String,
}

/// Compute a minimal single `TextChange` (0-based line, UTF-16 column) converting `old` -> `new`.
pub fn compute_minimal_text_change(old: &str, new: &str) -> Option<TextChange> {
    if old == new {
        return None;
    }
    let old_bytes = old.as_bytes();
    let new_bytes = new.as_bytes();
    let min_len = old_bytes.len().min(new_bytes.len());

    let mut prefix = 0usize;
    while prefix < min_len && old_bytes[prefix] == new_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }

    let mut old_suffix = old_bytes.len();
    let mut new_suffix = new_bytes.len();
    while old_suffix > prefix
        && new_suffix > prefix
        && old_bytes[old_suffix - 1] == new_bytes[new_suffix - 1]
    {
        old_suffix -= 1;
        new_suffix -= 1;
    }
    while old_suffix < old_bytes.len() && !old.is_char_boundary(old_suffix) {
        old_suffix += 1;
        new_suffix += 1;
    }
    while new_suffix < new_bytes.len() && !new.is_char_boundary(new_suffix) {
        new_suffix += 1;
    }

    let start = byte_offset_to_text_position(old, prefix);
    let end = byte_offset_to_text_position(old, old_suffix);
    let replacement = new[prefix..new_suffix].to_string();
    Some(TextChange {
        start,
        end,
        replacement,
    })
}

fn byte_offset_to_text_position(text: &str, byte_offset: usize) -> TextPosition {
    let clamped = byte_offset.min(text.len());
    let slice = &text[..clamped];
    let line = slice.bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = slice.rfind('\n').map_or(0, |i| i + 1);
    let utf16_column = slice[line_start..].encode_utf16().count() as u32;
    TextPosition { line, utf16_column }
}

/// Apply a protocol `TextChange` list directly to a string for event hydration.
fn apply_text_changes_to_string(base: &mut String, changes: &[TextChange]) {
    for change in changes {
        let start = text_position_to_byte_offset(base, change.start);
        let end = text_position_to_byte_offset(base, change.end);
        let (a, b) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        base.replace_range(a..b, &change.replacement);
    }
}

fn text_position_to_byte_offset(text: &str, pos: TextPosition) -> usize {
    let mut line = 0u32;
    let mut line_start = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if line == pos.line {
            break;
        }
        if b == b'\n' {
            line += 1;
            line_start = idx + 1;
        }
    }
    if line < pos.line {
        return text.len();
    }
    let rest = &text[line_start..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let line_str = &rest[..line_end];
    let mut utf16 = 0u32;
    for (byte_idx, ch) in line_str.char_indices() {
        if utf16 >= pos.utf16_column {
            return line_start + byte_idx;
        }
        utf16 += ch.len_utf16() as u32;
    }
    line_start + line_str.len()
}

/// Active tab inside the Settings workstation modal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SettingsTab {
    #[default]
    Providers,
    Workspace,
    Appearance,
    Updates,
}

/// Preferred initial window(s) for `skarn-gpui` (`gpui-preferences.json` & CLI flags).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StartupSurface {
    #[default]
    Agents,
    Editor,
    Both,
}

impl StartupSurface {
    pub const ALL: [Self; 3] = [Self::Agents, Self::Editor, Self::Both];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Editor => "editor",
            Self::Both => "both",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agent only",
            Self::Editor => "Editor only",
            Self::Both => "Both",
        }
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Agents => "Standalone Agents chat without spawning the Code Editor",
            Self::Editor => "Code Editor workspace without the inline Agent dock",
            Self::Both => "Open both Agents and Editor peer windows together",
        }
    }

    pub fn from_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agents" | "agent_only" | "agents_standalone" => Some(Self::Agents),
            "editor" | "editor_only" | "editor_split" => Some(Self::Editor),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub const fn to_startup_mode(self) -> StartupMode {
        match self {
            Self::Agents => StartupMode::AgentsStandalone,
            Self::Editor => StartupMode::EditorOnly,
            Self::Both => StartupMode::Both,
        }
    }

    pub fn from_startup_mode(mode: StartupMode, last_active_surface: &str) -> Self {
        match mode {
            StartupMode::AgentsStandalone => Self::Agents,
            StartupMode::EditorOnly | StartupMode::EditorSplit => Self::Editor,
            StartupMode::Both => Self::Both,
            StartupMode::RestoreLast => match AppSurface::from_persisted(last_active_surface) {
                AppSurface::Editor => Self::Editor,
                AppSurface::Agents => Self::Agents,
            },
        }
    }

    /// Resolve initial `editor_right_dock_open` for app boot. Explicit
    /// `StartupMode::EditorOnly` starts with the inline Agent dock closed so
    /// the editor workspace opens clean while staying manually toggleable.
    pub const fn resolve_initial_editor_right_dock_open(
        surface: Self,
        mode: StartupMode,
        saved_editor_right_dock_open: bool,
    ) -> bool {
        if matches!((surface, mode), (Self::Editor, StartupMode::EditorOnly)) {
            false
        } else {
            saved_editor_right_dock_open
        }
    }

    /// Parse explicit `--agents`, `--editor`, or `--both` CLI overrides.
    pub fn from_cli_args(args: impl IntoIterator<Item = String>) -> Option<Self> {
        Self::parse_cli_args(args).0
    }

    /// Parse explicit surface flags (`--agents`, `--editor`, `--both`) and an
    /// optional positional workspace path (e.g. from `Exec=skarn %F`).
    /// Existing directories open directly; existing files resolve to their
    /// parent directory; invalid or nonexistent paths are ignored safely.
    pub fn parse_cli_args(
        args: impl IntoIterator<Item = String>,
    ) -> (Option<Self>, Option<String>) {
        let mut chosen = None;
        let mut workspace_path = None;
        let mut after_double_dash = false;
        for arg in args {
            if !after_double_dash {
                match arg.as_str() {
                    "--agents" => {
                        chosen = Some(Self::Agents);
                        continue;
                    }
                    "--editor" => {
                        chosen = Some(Self::Editor);
                        continue;
                    }
                    "--both" => {
                        chosen = Some(Self::Both);
                        continue;
                    }
                    "--" => {
                        after_double_dash = true;
                        continue;
                    }
                    s if s.starts_with('-') => continue,
                    _ => {}
                }
            }
            if workspace_path.is_none() {
                if let Some(resolved) = resolve_cli_workspace_path(Path::new(&arg)) {
                    workspace_path = Some(resolved);
                }
            }
        }
        (chosen, workspace_path)
    }
}

fn resolve_cli_workspace_path(path: &Path) -> Option<String> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    let target = if meta.is_dir() {
        path
    } else if meta.is_file() {
        path.parent().filter(|p| !p.as_os_str().is_empty())?
    } else {
        return None;
    };
    let canonical = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    Some(skarn_fs::strip_verbatim_prefix(&canonical.to_string_lossy()).into_owned())
}

/// Explicit active workspace representation (`None` = `Scratch / No Project` mode).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceProject {
    pub root: String,
    pub name: String,
    pub branch: Option<String>,
    pub is_git_repo: bool,
}

/// Clean entry for the Workspace Switcher recent projects menu.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecentWorkspaceEntry {
    pub path: String,
    pub name: String,
    pub is_active: bool,
    pub is_trusted: bool,
}

/// Collapsed read-only Q&A receipt preserved after a `QuestionCard` is answered or skipped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnsweredQuestionReceipt {
    pub question_id: String,
    pub header: Option<String>,
    pub question: String,
    pub answer: String,
    pub skipped: bool,
}

/// Test/host hook overriding the OS folder picker dialog.
pub type FolderPickerHook = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

fn default_true() -> bool {
    true
}

/// Coalescing window for high-frequency token streaming deltas (~60 Hz pacing).
pub const STREAM_COALESCE_MS: u64 = 16;

/// Duration a transient `"Loaded N model(s)"` success notice stays visible
/// after explicit manual refresh or fresh sign-in before auto-clearing.
pub const PLANE_REFRESH_SUCCESS_TTL: Duration = Duration::from_millis(3500);

/// Stale threshold (seconds) for cached active quota snapshots; matches
/// `skarn_runtime::plane_usage::USAGE_CACHE_TTL` (60s).
pub const PLANE_USAGE_STALE_AFTER_SECS: i64 =
    skarn_runtime::plane_usage::USAGE_CACHE_TTL.as_secs() as i64;

/// Returns `true` for transient model-load success notices (`"Loaded 1 model"`,
/// `"Loaded 8 models"`, etc.). Errors, warnings, and `"Refreshing…"` return `false`.
pub fn is_transient_model_load_status(status: &str) -> bool {
    let lower = status.trim().to_ascii_lowercase();
    lower.starts_with("loaded ") && lower.contains("model")
}

fn default_inspector_width_px() -> f32 {
    INSPECTOR_DEFAULT_WIDTH_PX
}

/// Persisted GPUI-local UI preferences stored atomically next to `settings.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct GpuiPreferences {
    default_view_mode: String,
    startup_surface: String,
    editor_right_dock_open: bool,
    sound_cues_enabled: bool,
    #[serde(default = "default_true")]
    rich_composer: bool,
    #[serde(default = "default_true")]
    auto_open_task_list: bool,
    #[serde(default = "default_inspector_width_px")]
    inspector_width_px: f32,
    check_updates_on_startup: bool,
    recent_workspaces: Vec<String>,
    last_workspace: Option<PathBuf>,
}

impl Default for GpuiPreferences {
    fn default() -> Self {
        Self {
            default_view_mode: String::new(),
            startup_surface: String::new(),
            editor_right_dock_open: true,
            sound_cues_enabled: true,
            rich_composer: true,
            auto_open_task_list: true,
            inspector_width_px: INSPECTOR_DEFAULT_WIDTH_PX,
            check_updates_on_startup: true,
            recent_workspaces: Vec::new(),
            last_workspace: None,
        }
    }
}

impl GpuiPreferences {
    fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        skarn_settings::write_atomic(path, &bytes).map_err(|e| e.to_string())
    }
}

fn default_gpui_prefs_path(runtime: &SkarnRuntime) -> Option<PathBuf> {
    runtime
        .preferences_path()
        .and_then(|p| p.parent())
        .map(|dir| dir.join("gpui-preferences.json"))
        .or_else(|| {
            skarn_settings::Settings::settings_dir()
                .ok()
                .map(|dir| dir.join("gpui-preferences.json"))
        })
}

/// Transcript display density (`Ctrl+O` cycles in Studio v3 order).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TranscriptViewMode {
    #[default]
    Normal,
    Thinking,
    Verbose,
    Summary,
}

impl TranscriptViewMode {
    pub const ALL: [Self; 4] = [Self::Normal, Self::Thinking, Self::Verbose, Self::Summary];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Thinking => "Thinking",
            Self::Verbose => "Verbose",
            Self::Summary => "Summary",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Thinking => "thinking",
            Self::Verbose => "verbose",
            Self::Summary => "summary",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "thinking" => Self::Thinking,
            "verbose" => Self::Verbose,
            "summary" => Self::Summary,
            _ => Self::Normal,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Normal => Self::Thinking,
            Self::Thinking => Self::Verbose,
            Self::Verbose => Self::Summary,
            Self::Summary => Self::Normal,
        }
    }
}

/// Strictly mutually exclusive single-state indicator for sidebar session rows.
/// Priority order: `NeedsApproval` > `Working` > `Error` > `Unread` > `Idle`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SidebarStatus {
    NeedsApproval,
    Working,
    Error,
    Unread,
    Idle,
}

impl SidebarStatus {
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::NeedsApproval => "Action required",
            Self::Working => "Running",
            Self::Error => "Last turn failed",
            Self::Unread => "Unread",
            Self::Idle => "Idle",
        }
    }
}

/// Derive ONE mutually exclusive session status in strict priority order:
/// `NeedsApproval > Working > Error > Unread > Idle`.
pub fn derive_sidebar_status(
    has_pending_approval: bool,
    is_running: bool,
    has_error: bool,
    has_unread: bool,
) -> SidebarStatus {
    if has_pending_approval {
        SidebarStatus::NeedsApproval
    } else if is_running {
        SidebarStatus::Working
    } else if has_error {
        SidebarStatus::Error
    } else if has_unread {
        SidebarStatus::Unread
    } else {
        SidebarStatus::Idle
    }
}

/// Quiet bottom-left sidebar radar summary for background sessions needing attention or running.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SidebarRadarSummary {
    pub needs_approval_count: usize,
    pub working_count: usize,
    pub target_session_id: SessionId,
}

impl SidebarRadarSummary {
    pub fn label(&self) -> String {
        match (self.needs_approval_count, self.working_count) {
            (a, w) if a > 0 && w > 0 => format!(
                "{a} {} · {w} running",
                if a == 1 {
                    "needs approval"
                } else {
                    "need approval"
                }
            ),
            (a, 0) => format!(
                "{a} {}",
                if a == 1 {
                    "needs approval"
                } else {
                    "need approval"
                }
            ),
            (0, w) => format!("{w} running"),
            _ => String::new(),
        }
    }
}

/// Compute the active-runs radar summary from **background** sessions only
/// (excluding `active_session_id`). Priority target: `NeedsApproval` > `Working`.
pub fn compute_sidebar_radar(
    groups: &[ProjectGroupView],
    active_session_id: Option<&SessionId>,
) -> Option<SidebarRadarSummary> {
    let mut needs_approval_count = 0usize;
    let mut working_count = 0usize;
    let mut first_approval: Option<SessionId> = None;
    let mut first_working: Option<SessionId> = None;

    for group in groups {
        for row in &group.sessions {
            if active_session_id == Some(&row.session_id) {
                continue;
            }
            match row.status {
                SidebarStatus::NeedsApproval => {
                    needs_approval_count += 1;
                    if first_approval.is_none() {
                        first_approval = Some(row.session_id.clone());
                    }
                }
                SidebarStatus::Working => {
                    working_count += 1;
                    if first_working.is_none() {
                        first_working = Some(row.session_id.clone());
                    }
                }
                SidebarStatus::Error | SidebarStatus::Unread | SidebarStatus::Idle => {}
            }
        }
    }

    let target_session_id = first_approval.or(first_working)?;
    Some(SidebarRadarSummary {
        needs_approval_count,
        working_count,
        target_session_id,
    })
}

/// Format compact relative timestamps (`now`, `5m`, `2h`, `3d`, `2mo`, `1y`).
pub fn format_compact_relative_time(timestamp_ms: u64, now_ms: u64) -> String {
    let diff_ms = now_ms.saturating_sub(timestamp_ms);
    let seconds = diff_ms / 1000;
    if seconds < 60 {
        return "now".to_string();
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    let days = hours / 24;
    if days < 30 {
        return format!("{days}d");
    }
    let months = days / 30;
    if months < 12 {
        return format!("{months}mo");
    }
    format!("{}y", days / 365)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// One session row in the sidebar navigation rail.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRowView {
    pub session_id: SessionId,
    pub title: String,
    pub status: SidebarStatus,
    pub updated_at: Option<u64>,
    pub relative_time: Option<String>,
    pub pinned: bool,
    pub is_running: bool,
    pub model_id: Option<String>,
    pub project_path: Option<String>,
    pub project_name: Option<String>,
}

/// Sessions grouped by project workspace (active project first, scratch last).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectGroupView {
    pub key: String,
    pub label: String,
    pub project_path: Option<String>,
    pub is_active_project: bool,
    pub is_scratch: bool,
    pub sessions: Vec<SessionRowView>,
    pub latest_updated_at: u64,
}

fn collapse_redundant_slashes(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut prev_slash = false;
    for ch in path.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
                prev_slash = true;
            }
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

fn normalize_project_path(path: Option<&str>) -> Option<String> {
    let trimmed = path?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean = skarn_fs::strip_verbatim_prefix(trimmed);
    let normalized = clean.replace('\\', "/");
    #[cfg(windows)]
    let normalized = {
        if let Some(rest) = normalized.strip_prefix("//") {
            format!("//{}", collapse_redundant_slashes(rest))
        } else {
            collapse_redundant_slashes(&normalized)
        }
    };
    #[cfg(not(windows))]
    let normalized = collapse_redundant_slashes(&normalized);
    let stripped = normalized.trim_end_matches('/');
    if stripped.is_empty() {
        Some(normalized)
    } else {
        Some(stripped.to_string())
    }
}

fn project_key(path: Option<&str>) -> String {
    let Some(normalized) = normalize_project_path(path) else {
        return "__no_project__".to_string();
    };
    #[cfg(windows)]
    {
        normalized.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

fn project_label(path: Option<&str>, explicit_name: Option<&str>) -> String {
    if let Some(name) = explicit_name
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != "No workspace open")
    {
        return name.to_string();
    }
    let Some(norm) = normalize_project_path(path) else {
        return "No Project".to_string();
    };
    norm.split('/')
        .rfind(|part| !part.is_empty())
        .unwrap_or(norm.as_str())
        .to_string()
}

pub fn build_project_groups(
    live: &[AgentSessionLiveDto],
    durable: &[AgentSessionSummaryDto],
    active_project_path: Option<&str>,
    active_project_name: Option<&str>,
    unread_sessions: &HashSet<SessionId>,
    now_ms: u64,
) -> Vec<ProjectGroupView> {
    let mut rows: HashMap<String, SessionRowView> = HashMap::new();

    for summary in durable {
        let sid = summary.session_id.clone();
        let has_pending = summary.pending.is_some();
        let has_unread = unread_sessions.contains(&sid);
        let status = derive_sidebar_status(has_pending, false, false, has_unread);
        let updated = (summary.updated_at > 0).then_some(summary.updated_at);
        let relative_time = updated.map(|ts| format_compact_relative_time(ts, now_ms));
        let title = if summary.title.trim().is_empty() {
            "Untitled session".to_string()
        } else if !summary.title_is_custom
            && !is_placeholder_session_title(&summary.title)
            && should_auto_retitle(&summary.title, false)
        {
            derive_session_title(&summary.title)
        } else {
            summary.title.clone()
        };
        rows.insert(
            sid.as_str().to_string(),
            SessionRowView {
                session_id: sid,
                title,
                status,
                updated_at: updated,
                relative_time,
                pinned: summary.pinned,
                is_running: false,
                model_id: summary.model.clone(),
                project_path: summary.project_path.clone(),
                project_name: summary.project_name.clone(),
            },
        );
    }

    for session in live {
        let sid = session.session_id.clone();
        let key = sid.as_str().to_string();
        let prev = rows.get(&key);
        let is_running = session.active_request_id.is_some()
            || matches!(
                session.state.as_ref().map(|s| s.state),
                Some(AgentPhase::Thinking | AgentPhase::RunningTool | AgentPhase::AwaitingApproval)
            );
        let has_pending = !session.approvals.is_empty()
            || matches!(
                session.state.as_ref().map(|s| s.state),
                Some(AgentPhase::AwaitingApproval)
            );
        let has_error = session.last_error.is_some();
        let has_unread = unread_sessions.contains(&sid);
        let status = derive_sidebar_status(has_pending, is_running, has_error, has_unread);
        let updated = session
            .updated_at
            .or(session.created_at)
            .or(prev.and_then(|p| p.updated_at));
        let relative_time = updated.map(|ts| format_compact_relative_time(ts, now_ms));
        let title = if session.title.trim().is_empty() {
            prev.map(|p| p.title.clone())
                .unwrap_or_else(|| "New Session".to_string())
        } else if !session.title_is_custom && should_auto_retitle(&session.title, false) {
            session
                .messages
                .iter()
                .find(|m| m.role == skarn_protocol::MessageRole::User && !m.text.trim().is_empty())
                .map(|m| derive_session_title(&m.text))
                .or_else(|| {
                    (!is_placeholder_session_title(&session.title))
                        .then(|| derive_session_title(&session.title))
                })
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| session.title.clone())
        } else {
            session.title.clone()
        };
        let project_path = session
            .project_path
            .clone()
            .or_else(|| prev.and_then(|p| p.project_path.clone()));
        let project_name = session
            .project_name
            .clone()
            .or_else(|| prev.and_then(|p| p.project_name.clone()));

        rows.insert(
            key,
            SessionRowView {
                session_id: sid,
                title,
                status,
                updated_at: updated,
                relative_time,
                pinned: session.pinned || prev.is_some_and(|p| p.pinned),
                is_running,
                model_id: session
                    .model_id
                    .clone()
                    .or_else(|| prev.and_then(|p| p.model_id.clone())),
                project_path,
                project_name,
            },
        );
    }

    let mut ordered: Vec<SessionRowView> = rows.into_values().collect();
    ordered.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.updated_at.unwrap_or(0).cmp(&a.updated_at.unwrap_or(0)))
            .then_with(|| a.session_id.as_str().cmp(b.session_id.as_str()))
    });

    let active_key = project_key(active_project_path);
    let mut grouped: BTreeMap<String, ProjectGroupView> = BTreeMap::new();
    for row in ordered {
        let norm_path = normalize_project_path(row.project_path.as_deref());
        let is_scratch = norm_path.is_none();
        let key = project_key(row.project_path.as_deref());
        let is_active_project = !is_scratch && active_key != "__no_project__" && key == active_key;
        let updated = row.updated_at.unwrap_or(0);
        let label_hint = if is_active_project {
            active_project_name.or(row.project_name.as_deref())
        } else {
            row.project_name.as_deref()
        };

        let entry = grouped
            .entry(key.clone())
            .or_insert_with(|| ProjectGroupView {
                key,
                label: if is_scratch {
                    "No Project".to_string()
                } else {
                    project_label(row.project_path.as_deref(), label_hint)
                },
                project_path: row.project_path.clone(),
                is_active_project,
                is_scratch,
                sessions: Vec::new(),
                latest_updated_at: updated,
            });
        if updated > entry.latest_updated_at {
            entry.latest_updated_at = updated;
        }
        entry.sessions.push(row);
    }

    let mut groups: Vec<ProjectGroupView> = grouped.into_values().collect();
    groups.sort_by(|a, b| {
        b.is_active_project
            .cmp(&a.is_active_project)
            .then_with(|| a.is_scratch.cmp(&b.is_scratch))
            .then_with(|| b.latest_updated_at.cmp(&a.latest_updated_at))
            .then_with(|| a.label.cmp(&b.label))
    });
    groups
}

/// Split `<think>...</think>` / `<thinking>...</thinking>` blocks (case-insensitive).
/// When `is_streaming` is `false`, an unclosed `<think>` tag that would otherwise
/// swallow the entire reply is recovered cleanly as visible prose.
pub fn split_thinking_blocks_for_turn(content: &str, is_streaming: bool) -> (String, String) {
    if !is_streaming {
        return skarn_ai::split_think_content_safe(content);
    }
    let mut rest = content.trim_start();
    let mut collected = String::new();
    loop {
        let lower = rest.to_ascii_lowercase();
        let (open_len, close_tag) = if lower.starts_with("<think>") {
            ("<think>".len(), "</think>")
        } else if lower.starts_with("<thinking>") {
            ("<thinking>".len(), "</thinking>")
        } else {
            break;
        };
        let after_open = &rest[open_len..];
        let after_open_lower = after_open.to_ascii_lowercase();
        if let Some(end_idx) = after_open_lower.find(close_tag) {
            let block = after_open[..end_idx].trim();
            if !block.is_empty() {
                if !collected.is_empty() {
                    collected.push_str("\n\n");
                }
                collected.push_str(block);
            }
            rest = after_open[end_idx + close_tag.len()..].trim_start();
        } else {
            // Streaming mid-thought before `</think>` arrives.
            let block = after_open.trim();
            if !block.is_empty() {
                if !collected.is_empty() {
                    collected.push_str("\n\n");
                }
                collected.push_str(block);
            }
            rest = "";
            break;
        }
    }
    (collected, rest.to_string())
}

/// Returns `true` when streaming visible text after `<think>` or a tool call
/// is plausibly short transitional pre-tool narration rather than a substantial
/// multi-block final answer. Keeping it inside the live work well prevents
/// `live-thinking-tail-well` from collapsing and flashing transient prose
/// before the next tool call or reasoning delta.
pub(crate) fn is_transient_pre_tool_narration(visible_prose: &str) -> bool {
    let trimmed = visible_prose.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains("\n\n") || trimmed.contains("```") || trimmed.starts_with('#') {
        return false;
    }
    trimmed.chars().count() <= 280 && trimmed.lines().count() <= 3
}

fn is_finalizing_or_non_mutating_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "ask_user_question" | "ask_user" | "todo_write" | "exit_plan_mode" | "plan"
    )
}

/// Extract clean reasoning checkpoints from raw thought prose.
pub fn extract_reasoning_steps(raw_thought: &str) -> Vec<String> {
    let trimmed = raw_thought.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let normalized = trimmed.replace("\\n", "\n");
    let mut steps = Vec::new();
    for line in normalized.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let stripped = line.trim_start_matches(['-', '*', '•', '+', '#']).trim();
        let cleaned = stripped.replace(['*', '`'], "");
        let cleaned = cleaned.trim();
        if !cleaned.is_empty() {
            steps.push(cleaned.to_string());
        }
    }
    if steps.is_empty() {
        steps.push(trimmed.to_string());
    }
    steps
}

/// Single tool call rendered inside `TurnWorkSummary` or expanded verbose transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolWorkItem {
    pub call_id: String,
    pub tool_name: String,
    pub args_summary: String,
    pub result_summary: Option<String>,
    pub is_err: bool,
    pub policy_blocked: bool,
    pub finished: bool,
}

impl ToolWorkItem {
    pub fn target_hint(&self) -> String {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&self.args_summary) {
            for key in ["path", "filePath", "command", "query", "url"] {
                if let Some(s) = val.get(key).and_then(|v| v.as_str()) {
                    let s = s.trim();
                    if !s.is_empty() {
                        return s.to_string();
                    }
                }
            }
        }
        if self.args_summary.trim().is_empty() {
            self.tool_name.clone()
        } else {
            self.args_summary.trim().to_string()
        }
    }

    pub fn is_modified_file_tool(&self) -> bool {
        !self.is_err
            && matches!(
                self.tool_name.as_str(),
                "edit_file" | "write_file" | "apply_patch"
            )
    }
}

/// Cumulative wall-clock timing recorded for a user turn across all assistant rounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurnTiming {
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
}

impl TurnTiming {
    pub fn elapsed_seconds(self, now_ms: u64) -> f64 {
        let end = self.finished_at_ms.unwrap_or(now_ms);
        (end.saturating_sub(self.started_at_ms) as f64) / 1000.0
    }
}

/// Chronological entry inside `TurnWorkSummaryData` so `Thinking`, `Verbose`, and
/// expanded `Normal`/`Summary` drawers preserve exact round-by-round ordering.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkStep {
    Reasoning(String),
    InterimNarration(String),
    Tool(ToolWorkItem),
}

/// Aggregated per-turn work drawer data (`Worked for X.Xs · N steps · M calls`).
#[derive(Clone, Debug, PartialEq)]
pub struct TurnWorkSummaryData {
    pub turn_id: String,
    pub thought: String,
    pub steps: Vec<String>,
    pub interim_narrations: Vec<String>,
    pub timeline_steps: Vec<WorkStep>,
    pub tools: Vec<ToolWorkItem>,
    /// Unresolved issues only (mirrors `unresolved_issues` so collapsed headers never
    /// flash a red badge after an intermediate failure was recovered cleanly).
    pub issue_count: usize,
    pub unresolved_issues: usize,
    pub recovered_issues: usize,
    pub duration_seconds: f64,
    pub is_streaming: bool,
    pub has_visible_prose: bool,
    pub active_tool_label: Option<String>,
    pub latest_interim_narration: Option<String>,
    pub modified_files: Vec<String>,
    pub file_changes: Vec<TurnFileChange>,
}

impl TurnWorkSummaryData {
    #[cfg(test)]
    pub fn from_parts(
        turn_id: impl Into<String>,
        thought: String,
        tools: Vec<ToolWorkItem>,
        duration_seconds: f64,
        is_streaming: bool,
    ) -> Option<Self> {
        Self::from_detailed_parts(
            turn_id,
            thought,
            Vec::new(),
            Vec::new(),
            tools,
            duration_seconds,
            is_streaming,
            false,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_detailed_parts(
        turn_id: impl Into<String>,
        thought: String,
        interim_narrations: Vec<String>,
        mut timeline_steps: Vec<WorkStep>,
        tools: Vec<ToolWorkItem>,
        duration_seconds: f64,
        is_streaming: bool,
        resolved_cleanly: bool,
        has_terminal_error: bool,
    ) -> Option<Self> {
        let trimmed_thought = thought.trim().to_string();
        let interim_narrations: Vec<String> = interim_narrations
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if trimmed_thought.is_empty() && interim_narrations.is_empty() && tools.is_empty() {
            return None;
        }
        let steps = extract_reasoning_steps(&trimmed_thought);
        if timeline_steps.is_empty() {
            for s in &steps {
                timeline_steps.push(WorkStep::Reasoning(s.clone()));
            }
            for narration in &interim_narrations {
                timeline_steps.push(WorkStep::InterimNarration(narration.clone()));
            }
            for tool in &tools {
                timeline_steps.push(WorkStep::Tool(tool.clone()));
            }
        }
        let error_tools = tools
            .iter()
            .filter(|t| t.is_err || t.policy_blocked)
            .count();
        let (unresolved_issues, recovered_issues) = if resolved_cleanly {
            (0, error_tools)
        } else if is_streaming {
            (0, 0)
        } else {
            (error_tools.max(usize::from(has_terminal_error)), 0)
        };
        let active_tool_label = if is_streaming {
            tools
                .iter()
                .rev()
                .find(|t| !t.finished)
                .or_else(|| tools.last())
                .map(|t| t.tool_name.clone())
                .or_else(|| (!trimmed_thought.is_empty()).then(|| "thinking".to_string()))
        } else {
            None
        };
        let latest_interim_narration = interim_narrations.last().cloned();
        let mut modified_files: Vec<String> = Vec::new();
        let mut file_changes: Vec<TurnFileChange> = Vec::new();
        let mut file_index: HashMap<String, usize> = HashMap::new();
        for tool in tools.iter().filter(|t| t.is_modified_file_tool()) {
            let path = tool.target_hint().replace('\\', "/");
            if path.is_empty() {
                continue;
            }
            let (add, del) = compute_tool_line_delta(tool);
            if let Some(&idx) = file_index.get(&path) {
                file_changes[idx].additions += add;
                file_changes[idx].deletions += del;
            } else {
                let idx = file_changes.len();
                file_index.insert(path.clone(), idx);
                modified_files.push(path.clone());
                file_changes.push(TurnFileChange {
                    path,
                    additions: add,
                    deletions: del,
                });
            }
        }

        Some(Self {
            turn_id: turn_id.into(),
            thought: trimmed_thought,
            steps,
            interim_narrations,
            timeline_steps,
            tools,
            issue_count: unresolved_issues,
            unresolved_issues,
            recovered_issues,
            duration_seconds: duration_seconds.max(0.0),
            is_streaming,
            has_visible_prose: false,
            active_tool_label,
            latest_interim_narration,
            modified_files,
            file_changes,
        })
    }

    pub fn total_additions(&self) -> usize {
        self.file_changes.iter().map(|f| f.additions).sum()
    }

    pub fn total_deletions(&self) -> usize {
        self.file_changes.iter().map(|f| f.deletions).sum()
    }

    pub fn steps_count(&self) -> usize {
        self.steps.len() + self.interim_narrations.len()
    }

    pub fn calls_count(&self) -> usize {
        self.tools.len()
    }

    pub fn collapsed_label(&self) -> String {
        if self.is_streaming {
            let secs = self.duration_seconds.max(0.0).floor() as u64;
            let mut s = format!("Working · {secs}s");
            if let Some(narration) = &self.latest_interim_narration {
                let single_line = narration.lines().next().unwrap_or(narration).trim();
                let preview = if single_line.chars().count() > 72 {
                    let clipped: String = single_line.chars().take(72).collect();
                    format!("{clipped}…")
                } else {
                    single_line.to_string()
                };
                if !preview.is_empty() {
                    s.push_str(&format!(" · {preview}"));
                    return s;
                }
            }
            let has_running_tool = self.tools.iter().any(|t| !t.finished);
            if !has_running_tool && self.has_visible_prose {
                s.push_str(" · responding ...");
                return s;
            }
            if let Some(tool) = &self.active_tool_label {
                s.push_str(&format!(" · {tool} ..."));
                return s;
            }
            if let Some(last_step) = self.steps.last() {
                let single_line = last_step.lines().next().unwrap_or(last_step).trim();
                let preview = if single_line.chars().count() > 64 {
                    let clipped: String = single_line.chars().take(64).collect();
                    format!("{clipped}…")
                } else {
                    single_line.to_string()
                };
                if !preview.is_empty() {
                    s.push_str(&format!(" · Thinking: {preview}"));
                    return s;
                }
            } else if !self.thought.trim().is_empty() {
                s.push_str(" · Thinking…");
            }
            return s;
        }
        let mut parts = vec![format!("Worked for {:.1}s", self.duration_seconds)];
        let steps = self.steps_count();
        if steps > 0 {
            parts.push(format!(
                "{steps} {}",
                if steps == 1 { "step" } else { "steps" }
            ));
        }
        let calls = self.calls_count();
        if calls > 0 {
            parts.push(format!(
                "{calls} {}",
                if calls == 1 { "call" } else { "calls" }
            ));
        }
        parts.join(" · ")
    }

    pub fn summary_toggle_label(&self) -> String {
        if self.is_streaming {
            return self.collapsed_label();
        }
        let mut parts = Vec::new();
        let steps = self.steps_count();
        if steps > 0 {
            parts.push(format!(
                "{steps} {}",
                if steps == 1 { "step" } else { "steps" }
            ));
        }
        let calls = self.calls_count();
        if calls > 0 {
            parts.push(format!(
                "{calls} {}",
                if calls == 1 { "call" } else { "calls" }
            ));
        }
        if parts.is_empty() {
            "Show work".to_string()
        } else {
            format!("Show work ({})", parts.join(" · "))
        }
    }
}

/// Virtualized transcript item rendered by `transcript.rs`.
#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptItem {
    UserMessage {
        id: String,
        text: String,
        images: Vec<MessageImageAttachmentDto>,
    },
    /// Logical assistant turn emitted by `build_transcript_items_with_timings` and
    /// flattened by `TranscriptView` into `AssistantWork`, optional `AssistantReasoningStep`,
    /// per-block `AssistantBlock`, and `AssistantFooter` items.
    AssistantTurn {
        id: String,
        turn_id: String,
        work: Option<Box<TurnWorkSummaryData>>,
        prose: String,
        is_streaming: bool,
        error: Option<String>,
    },
    /// Work/thinking header (plus live tail window while actively thinking) for an assistant turn.
    AssistantWork {
        id: String,
        turn_id: String,
        work: Box<TurnWorkSummaryData>,
    },
    /// Single flat reasoning step emitted as an outer `ListState` item when expanded or in
    /// `Thinking` / `Verbose` modes on completed turns (zero nested scrollbars).
    AssistantReasoningStep {
        id: String,
        turn_id: String,
        step_index: usize,
        text: String,
    },
    /// Single top-level Markdown block from `split_top_level_blocks`, virtualized as its own
    /// `ListState` item so completed prefix blocks stay immutable during streaming.
    AssistantBlock {
        id: String,
        turn_id: String,
        block_index: usize,
        raw_markdown: String,
        is_unclosed_fence: bool,
        is_streaming_tail: bool,
        is_first_in_turn: bool,
        turn_finished: bool,
    },
    /// Compact footer item rendered after a turn's blocks (PlanCard, FileChangeStrip,
    /// Copy response, Error callout, or initial `Thinking…` spinner).
    AssistantFooter {
        id: String,
        turn_id: String,
        full_prose: Arc<str>,
        work: Option<Box<TurnWorkSummaryData>>,
        is_streaming: bool,
        error: Option<String>,
        has_work: bool,
    },
    ApprovalCard {
        id: String,
        approval: Box<ApprovalNeededDto>,
    },
    /// Interactive clarifying question (`ask_user_question`), strictly separated
    /// from binary `Approve / Deny` approval cards.
    UserQuestionCard {
        id: String,
        question: Box<ApprovalNeededDto>,
    },
}

/// Project an `AgentSessionLiveDto` into ordered `TranscriptItem`s with default timing.
#[cfg(test)]
pub fn build_transcript_items(session: &AgentSessionLiveDto) -> Vec<TranscriptItem> {
    build_transcript_items_with_timings(session, &HashMap::new(), now_unix_ms())
}

/// Project an `AgentSessionLiveDto` into ordered `TranscriptItem`s:
/// - Strictly ONE `TurnWorkSummaryData` per user turn (merging all assistant rounds,
///   thinking steps, interim narration, and tool calls between a `User` prompt and
///   its final tool-free response).
/// - `TurnWorkSummary` always attached to the same `AssistantTurn` strictly ABOVE prose.
/// - Cumulative wall-clock duration from `turn_timings` when available.
/// - Recovered intermediate tool/subagent failures never raise a top-level red issue badge.
/// - Pending approval cards remain visibly pinned outside collapsed drawers.
pub fn build_transcript_items_with_timings(
    session: &AgentSessionLiveDto,
    turn_timings: &HashMap<String, TurnTiming>,
    now_ms: u64,
) -> Vec<TranscriptItem> {
    struct UserTurnSlot {
        user_id: String,
        user_text: String,
        images: Vec<MessageImageAttachmentDto>,
        durable_assistant: Vec<(String, String)>,
        events: Vec<AgentTimelineEventDto>,
    }

    let mut leading_durable: Vec<(String, String)> = Vec::new();
    let mut slots: Vec<UserTurnSlot> = Vec::new();
    let mut slot_by_msg_id: HashMap<String, usize> = HashMap::new();

    for msg in &session.messages {
        match msg.role {
            skarn_protocol::MessageRole::User => {
                slots.push(UserTurnSlot {
                    user_id: msg.message_id.as_str().to_string(),
                    user_text: msg.text.clone(),
                    images: msg.images.clone(),
                    durable_assistant: Vec::new(),
                    events: Vec::new(),
                });
            }
            skarn_protocol::MessageRole::Assistant => {
                let id = msg.message_id.as_str().to_string();
                if !slots.is_empty() {
                    let slot_idx = slots.len() - 1;
                    slot_by_msg_id.insert(id.clone(), slot_idx);
                    slots[slot_idx]
                        .durable_assistant
                        .push((id, msg.text.clone()));
                } else {
                    leading_durable.push((id, msg.text.clone()));
                }
            }
            skarn_protocol::MessageRole::Tool | skarn_protocol::MessageRole::System => {}
        }
    }

    let event_turn_id = |ev: &AgentTimelineEventDto| -> String {
        match ev {
            AgentTimelineEventDto::ToolCallStarted(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::ToolResult(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::Message(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::ChatCompleted(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::ChatFailed(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::AgentTurnDone(e) => e.turn_id.as_str().to_string(),
        }
    };
    fn event_msg_id(ev: &AgentTimelineEventDto) -> Option<&str> {
        match ev {
            AgentTimelineEventDto::Message(e) => Some(e.message_id.as_str()),
            AgentTimelineEventDto::ChatCompleted(e) => Some(e.message_id.as_str()),
            _ => None,
        }
    }

    // Map each timeline `turn_id` to its anchor `UserTurnSlot` (if any of its message IDs
    // match a durable assistant message in that slot).
    let mut turn_anchor: HashMap<String, usize> = HashMap::new();
    let mut turn_order: Vec<String> = Vec::new();
    let mut turn_seen: HashSet<String> = HashSet::new();
    for entry in &session.timeline {
        let tid = event_turn_id(&entry.event);
        if turn_seen.insert(tid.clone()) {
            turn_order.push(tid.clone());
        }
        if let Some(mid) = event_msg_id(&entry.event) {
            if let Some(&slot_idx) = slot_by_msg_id.get(mid) {
                turn_anchor.entry(tid).or_insert(slot_idx);
            }
        }
    }

    let mut trailing_events: Vec<AgentTimelineEventDto> = Vec::new();
    if !slots.is_empty() {
        let mut turn_target: HashMap<String, usize> = HashMap::new();
        let mut pending_tids: Vec<String> = Vec::new();
        let mut last_anchored_slot: Option<usize> = None;

        for tid in &turn_order {
            if let Some(&anchor) = turn_anchor.get(tid) {
                // Any unanchored intermediate rounds preceding this anchor belong to
                // the SAME user turn (multi-round retry/relaunch before final answer).
                for pending in pending_tids.drain(..) {
                    turn_target.insert(pending, anchor);
                }
                turn_target.insert(tid.clone(), anchor);
                last_anchored_slot = Some(anchor);
            } else {
                pending_tids.push(tid.clone());
            }
        }

        // Remaining unanchored events belong to the last UserTurnSlot (if it does not
        // yet belong to an earlier completed anchor, or is the most recent user turn).
        let fallback_slot = match last_anchored_slot {
            Some(prev) if prev + 1 < slots.len() => slots.len() - 1,
            None => slots.len() - 1,
            Some(prev) => prev,
        };
        for pending in pending_tids.drain(..) {
            turn_target.insert(pending, fallback_slot);
        }

        for entry in &session.timeline {
            let tid = event_turn_id(&entry.event);
            if let Some(&slot_idx) = turn_target.get(&tid) {
                slots[slot_idx].events.push(entry.event.clone());
            } else {
                trailing_events.push(entry.event.clone());
            }
        }
    } else {
        trailing_events.extend(session.timeline.iter().map(|e| e.event.clone()));
    }

    let session_running = session.active_request_id.is_some()
        || session.launch_state.is_some()
        || matches!(
            session.state.as_ref().map(|s| s.state),
            Some(AgentPhase::Thinking | AgentPhase::RunningTool | AgentPhase::AwaitingApproval)
        );
    let subagent_elapsed_fallback_s: f64 = session
        .subagents
        .iter()
        .filter_map(|sa| sa.completed.as_ref().and_then(|c| c.elapsed_ms))
        .sum::<u64>() as f64
        / 1000.0;

    let build_single_assistant_turn = |fallback_id: String,
                                       durable_msgs: &[(String, String)],
                                       events: &[AgentTimelineEventDto],
                                       is_last_slot: bool|
     -> Option<TranscriptItem> {
        if durable_msgs.is_empty() && events.is_empty() && !(is_last_slot && session_running) {
            return None;
        }

        enum RawItem {
            Message { msg_id: String, text: String },
            Tool { index: usize },
        }

        let mut tools: Vec<ToolWorkItem> = Vec::new();
        let mut tool_index: HashMap<String, usize> = HashMap::new();
        let mut msg_pos: HashMap<String, usize> = HashMap::new();
        let mut raw_items: Vec<RawItem> = Vec::new();
        let mut turn_ids: Vec<String> = Vec::new();
        let mut seen_tids: HashSet<String> = HashSet::new();
        let mut error: Option<String> = None;
        let mut last_round_completed = false;
        let mut completed_msg_id: Option<String> = None;

        for ev in events {
            let tid = event_turn_id(ev);
            if seen_tids.insert(tid.clone()) {
                turn_ids.push(tid);
            }
            match ev {
                AgentTimelineEventDto::ToolCallStarted(started) => {
                    let idx = tools.len();
                    tool_index.insert(started.call_id.clone(), idx);
                    tools.push(ToolWorkItem {
                        call_id: started.call_id.clone(),
                        tool_name: started.tool_name.clone(),
                        args_summary: started.args_json.clone(),
                        result_summary: None,
                        is_err: false,
                        policy_blocked: false,
                        finished: false,
                    });
                    raw_items.push(RawItem::Tool { index: idx });
                    last_round_completed = false;
                }
                AgentTimelineEventDto::ToolResult(result) => {
                    if let Some(&idx) = tool_index.get(&result.call_id) {
                        if let Some(tool) = tools.get_mut(idx) {
                            tool.result_summary = Some(result.result_summary.clone());
                            tool.is_err = result.is_err;
                            tool.policy_blocked = result.policy_blocked;
                            tool.finished = true;
                        }
                    } else {
                        let idx = tools.len();
                        tool_index.insert(result.call_id.clone(), idx);
                        tools.push(ToolWorkItem {
                            call_id: result.call_id.clone(),
                            tool_name: "tool".to_string(),
                            args_summary: String::new(),
                            result_summary: Some(result.result_summary.clone()),
                            is_err: result.is_err,
                            policy_blocked: result.policy_blocked,
                            finished: true,
                        });
                        raw_items.push(RawItem::Tool { index: idx });
                    }
                }
                AgentTimelineEventDto::Message(delta) => {
                    let key = delta.message_id.as_str().to_string();
                    if let Some(&pos) = msg_pos.get(&key) {
                        if let Some(RawItem::Message { text, .. }) = raw_items.get_mut(pos) {
                            *text = delta.text.clone();
                        }
                    } else {
                        let pos = raw_items.len();
                        msg_pos.insert(key.clone(), pos);
                        raw_items.push(RawItem::Message {
                            msg_id: key,
                            text: delta.text.clone(),
                        });
                    }
                }
                AgentTimelineEventDto::ChatCompleted(done) => {
                    let key = done.message_id.as_str().to_string();
                    completed_msg_id = Some(key.clone());
                    if !done.text.is_empty() {
                        if let Some(&pos) = msg_pos.get(&key) {
                            if let Some(RawItem::Message { text, .. }) = raw_items.get_mut(pos) {
                                *text = done.text.clone();
                            }
                        } else {
                            let pos = raw_items.len();
                            msg_pos.insert(key.clone(), pos);
                            raw_items.push(RawItem::Message {
                                msg_id: key,
                                text: done.text.clone(),
                            });
                        }
                    }
                    error = None;
                    last_round_completed = true;
                }
                AgentTimelineEventDto::ChatFailed(fail) => {
                    error = Some(fail.error.message.clone());
                    last_round_completed = true;
                }
                AgentTimelineEventDto::AgentTurnDone(done) => {
                    last_round_completed = true;
                    if let Some(err) = &done.error {
                        error = Some(err.message.clone());
                    } else if done.completed {
                        error = None;
                    }
                }
            }
        }

        let is_streaming =
            is_last_slot && session_running && !last_round_completed && durable_msgs.is_empty();

        // Check if any durable assistant message serves as the canonical final response.
        let durable_final = durable_msgs.last().cloned();
        let durable_final_prose_nonempty = durable_final.as_ref().is_some_and(|(_, text)| {
            let (_, prose) = split_thinking_blocks_for_turn(text, is_streaming);
            !prose.trim().is_empty()
        });
        let has_durable_final = durable_final.is_some();

        // Pre-compute last non-finalizing tool index and last non-empty prose message index
        // so finalizing/non-mutating tools (`ask_user_question`, `todo_write`, `exit_plan_mode`,
        // `plan`) do NOT trap the visible question/message inside `TurnWorkSummary`.
        let mut combined_thought = String::new();
        let mut interim_narrations: Vec<String> = Vec::new();
        let mut timeline_steps: Vec<WorkStep> = Vec::new();
        let mut final_prose = String::new();

        let last_non_finalizing_tool_pos = raw_items.iter().rposition(|it| {
            matches!(it, RawItem::Tool { index } if tools
                .get(*index)
                .is_some_and(|t| !is_finalizing_or_non_mutating_tool(&t.tool_name)))
        });
        let mut parsed_msgs: Vec<(usize, String, String, String)> = Vec::new();
        for (pos, it) in raw_items.iter().enumerate() {
            if let RawItem::Message { msg_id, text } = it {
                let (thought, prose) = split_thinking_blocks_for_turn(text, is_streaming);
                parsed_msgs.push((pos, msg_id.clone(), thought, prose));
            }
        }
        let last_prose_pos = parsed_msgs
            .iter()
            .rev()
            .find(|(_, _, _, p)| !p.trim().is_empty())
            .map(|(pos, _, _, _)| *pos);

        let durable_final_id = durable_final.as_ref().map(|(id, _)| id.as_str());
        let mut parsed_map: HashMap<usize, (String, String, String)> = parsed_msgs
            .into_iter()
            .map(|(pos, mid, th, pr)| (pos, (mid, th, pr)))
            .collect();

        for (pos, it) in raw_items.iter().enumerate() {
            match it {
                RawItem::Tool { index } => {
                    if let Some(tool) = tools.get(*index) {
                        timeline_steps.push(WorkStep::Tool(tool.clone()));
                    }
                }
                RawItem::Message { .. } => {
                    if let Some((mid, thought, prose)) = parsed_map.remove(&pos) {
                        if !thought.trim().is_empty() {
                            if !combined_thought.is_empty() {
                                combined_thought.push_str("\n\n");
                            }
                            combined_thought.push_str(thought.trim());
                            for bullet in extract_reasoning_steps(&thought) {
                                timeline_steps.push(WorkStep::Reasoning(bullet));
                            }
                        }
                        let trimmed_prose = prose.trim();
                        if trimmed_prose.is_empty() {
                            continue;
                        }
                        let has_later_tool =
                            last_non_finalizing_tool_pos.is_some_and(|tp| tp > pos);
                        let has_later_msg = last_prose_pos.is_some_and(|mp| mp > pos);
                        let superseded_by_durable = has_durable_final
                            && durable_final_prose_nonempty
                            && durable_final_id != Some(mid.as_str())
                            && (has_later_tool
                                || has_later_msg
                                || completed_msg_id.as_deref() != Some(mid.as_str()));
                        // While a thinking or tool-calling turn is actively streaming,
                        // keep transitional prose inside the live work stream instead of
                        // flashing it as temporary final white body prose and collapsing
                        // the thinking well before the next tool call or reasoning delta.
                        // On turn end (`!is_streaming`), the Final-Answer Invariant below
                        // promotes the last message cleanly to top-level prose.
                        let is_tool_or_thinking_stream = is_streaming
                            && (!combined_thought.trim().is_empty() || !tools.is_empty())
                            && is_transient_pre_tool_narration(trimmed_prose);
                        let is_interim = has_later_tool
                            || has_later_msg
                            || superseded_by_durable
                            || is_tool_or_thinking_stream;
                        if is_interim {
                            interim_narrations.push(trimmed_prose.to_string());
                            timeline_steps
                                .push(WorkStep::InterimNarration(trimmed_prose.to_string()));
                        } else {
                            final_prose = prose;
                        }
                    }
                }
            }
        }

        // If durable assistant message(s) exist, fold any earlier durable assistant rounds
        // as interim narration and guarantee the final durable reply is the turn's prose.
        if durable_msgs.len() > 1 {
            for (_, text) in &durable_msgs[..durable_msgs.len() - 1] {
                let (thought, prose) = split_thinking_blocks_for_turn(text, is_streaming);
                if !thought.trim().is_empty() {
                    if !combined_thought.is_empty() {
                        combined_thought.push_str("\n\n");
                    }
                    combined_thought.push_str(thought.trim());
                    for bullet in extract_reasoning_steps(&thought) {
                        timeline_steps.push(WorkStep::Reasoning(bullet));
                    }
                }
                let t = prose.trim();
                if !t.is_empty() && !interim_narrations.iter().any(|existing| existing == t) {
                    interim_narrations.push(t.to_string());
                    timeline_steps.push(WorkStep::InterimNarration(t.to_string()));
                }
            }
        }
        if let Some((_, durable_text)) = durable_final {
            let (thought, prose) = split_thinking_blocks_for_turn(&durable_text, is_streaming);
            if !thought.trim().is_empty() && !combined_thought.contains(thought.trim()) {
                if !combined_thought.is_empty() {
                    combined_thought.push_str("\n\n");
                }
                combined_thought.push_str(thought.trim());
                for bullet in extract_reasoning_steps(&thought) {
                    timeline_steps.push(WorkStep::Reasoning(bullet));
                }
            }
            if !prose.trim().is_empty() {
                final_prose = prose;
            }
        }

        // Strict Final-Answer Invariant: whenever a user turn has completed (or paused
        // awaiting user input/approval), the last non-empty visible assistant text in
        // that turn MUST render as top-level prose below `TurnWorkSummary` — never
        // trapped inside `interim_narrations` or a collapsed thinking/work drawer.
        if !is_streaming && final_prose.trim().is_empty() {
            if let Some(promoted) = interim_narrations.pop() {
                if let Some(idx) = timeline_steps.iter().rposition(
                    |step| matches!(step, WorkStep::InterimNarration(s) if s == &promoted),
                ) {
                    timeline_steps.remove(idx);
                }
                final_prose = promoted;
            }
        }

        let canonical_turn_id = turn_ids
            .first()
            .cloned()
            .or_else(|| durable_msgs.last().map(|(id, _)| id.clone()))
            .unwrap_or_else(|| fallback_id.clone());

        // Compute cumulative wall-clock duration across all rounds in this user turn.
        let duration_seconds = {
            let mut matched_timing: Option<TurnTiming> = None;
            for tid in &turn_ids {
                if let Some(&t) = turn_timings.get(tid) {
                    matched_timing = Some(match matched_timing {
                        Some(prev) => TurnTiming {
                            started_at_ms: prev.started_at_ms.min(t.started_at_ms),
                            finished_at_ms: match (prev.finished_at_ms, t.finished_at_ms) {
                                (Some(a), Some(b)) => Some(a.max(b)),
                                (Some(a), None) => Some(a),
                                (None, Some(b)) => Some(b),
                                (None, None) => None,
                            },
                        },
                        None => t,
                    });
                }
            }
            if let Some(timing) = matched_timing {
                if is_streaming {
                    timing.elapsed_seconds(now_ms)
                } else {
                    let end = timing.finished_at_ms.unwrap_or(now_ms);
                    (end.saturating_sub(timing.started_at_ms) as f64) / 1000.0
                }
            } else if is_last_slot && subagent_elapsed_fallback_s > 0.0 {
                subagent_elapsed_fallback_s
            } else {
                (tools.len() as f64) * 0.6
            }
        };

        let resolved_cleanly = !is_streaming
            && error.is_none()
            && (has_durable_final || last_round_completed)
            && !final_prose.trim().is_empty();

        let work = TurnWorkSummaryData::from_detailed_parts(
            canonical_turn_id.clone(),
            combined_thought,
            interim_narrations,
            timeline_steps,
            tools,
            duration_seconds,
            is_streaming,
            resolved_cleanly,
            error.is_some(),
        )
        .map(|mut w| {
            w.has_visible_prose = !final_prose.trim().is_empty();
            Box::new(w)
        });

        if work.is_some() || !final_prose.trim().is_empty() || error.is_some() || is_streaming {
            Some(TranscriptItem::AssistantTurn {
                id: format!("turn-{canonical_turn_id}"),
                turn_id: canonical_turn_id,
                work,
                prose: final_prose,
                is_streaming,
                error,
            })
        } else {
            None
        }
    };

    let mut items = Vec::new();
    if !leading_durable.is_empty() {
        if let Some(item) = build_single_assistant_turn(
            "leading".to_string(),
            &leading_durable,
            &[],
            slots.is_empty() && trailing_events.is_empty(),
        ) {
            items.push(item);
        }
    }

    let slot_count = slots.len();
    for (idx, slot) in slots.into_iter().enumerate() {
        items.push(TranscriptItem::UserMessage {
            id: slot.user_id.clone(),
            text: slot.user_text,
            images: slot.images,
        });
        let is_last_slot = idx + 1 == slot_count && trailing_events.is_empty();
        if let Some(item) = build_single_assistant_turn(
            format!("slot-{idx}-{}", slot.user_id),
            &slot.durable_assistant,
            &slot.events,
            is_last_slot,
        ) {
            items.push(item);
        }
    }

    if !trailing_events.is_empty() {
        if let Some(item) =
            build_single_assistant_turn("trailing".to_string(), &[], &trailing_events, true)
        {
            items.push(item);
        }
    }

    // Hard safety invariant: pending approval cards and interactive user
    // questions stay visibly pinned outside drawers on separate variants so a
    // question can never be misrouted into a binary Approve / Deny card.
    for approval in &session.approvals {
        if approval.prompt.is_some() {
            items.push(TranscriptItem::UserQuestionCard {
                id: format!("question-{}", approval.approval_id.as_str()),
                question: Box::new(approval.clone()),
            });
        } else {
            items.push(TranscriptItem::ApprovalCard {
                id: format!("approval-{}", approval.approval_id.as_str()),
                approval: Box::new(approval.clone()),
            });
        }
    }

    items
}

/// Provider-genuine reasoning level option shown in the composer footer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReasoningLevelOption {
    pub id: String,
    pub label: String,
    pub is_default: bool,
}

fn format_reasoning_label(level: &str) -> String {
    match level.trim().to_ascii_lowercase().as_str() {
        "none" | "off" | "disabled" => "Off".to_string(),
        "enabled" => "On".to_string(),
        "minimal" => "Minimal".to_string(),
        "low" => "Low".to_string(),
        "medium" => "Medium".to_string(),
        "high" => "High".to_string(),
        "xhigh" => "XHigh".to_string(),
        "max" => "Max".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => "Default".to_string(),
            }
        }
    }
}

/// Filter strictly to provider-allowed reasoning levels. Returns an empty `Vec`
/// when `capability.kind == ReasoningKindDto::None` (picker MUST stay hidden).
pub fn visible_reasoning_levels(capability: &ReasoningCapabilityDto) -> Vec<ReasoningLevelOption> {
    if capability.kind == ReasoningKindDto::None {
        return Vec::new();
    }

    let raw_levels: Vec<String> = match capability.kind {
        ReasoningKindDto::None => Vec::new(),
        ReasoningKindDto::Toggle => {
            if capability.mandatory {
                vec!["enabled".to_string()]
            } else if capability.supported_levels.is_empty() {
                vec!["disabled".to_string(), "enabled".to_string()]
            } else {
                capability.supported_levels.clone()
            }
        }
        ReasoningKindDto::Levels | ReasoningKindDto::Budget => capability
            .supported_levels
            .iter()
            .filter(|lvl| {
                let lower = lvl.trim().to_ascii_lowercase();
                if lower.is_empty() {
                    return false;
                }
                if capability.mandatory && matches!(lower.as_str(), "none" | "off" | "disabled") {
                    return false;
                }
                true
            })
            .cloned()
            .collect(),
    };

    let default_lower = capability
        .default_level
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());

    raw_levels
        .into_iter()
        .map(|id| {
            let lower = id.trim().to_ascii_lowercase();
            ReasoningLevelOption {
                is_default: default_lower.as_deref() == Some(lower.as_str()),
                label: format_reasoning_label(&id),
                id,
            }
        })
        .collect()
}

/// Convert protocol `ReasoningCapabilityDto` <-> `skarn_ai::ReasoningCapability` and
/// resolve a requested effort against genuine model support.
pub fn resolve_effective_reasoning_effort(
    requested: Option<&str>,
    capability: &ReasoningCapabilityDto,
) -> Option<String> {
    if capability.kind == ReasoningKindDto::None {
        return None;
    }
    // Preserve exact model-advertised levels (e.g. Codex `ultra`, `persistent`)
    // before falling back to `skarn_ai`'s REST API effort table.
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(matched) = capability
            .supported_levels
            .iter()
            .find(|lvl| lvl.eq_ignore_ascii_case(req))
        {
            return Some(matched.clone());
        }
    }
    let ai_cap = skarn_ai::ReasoningCapability {
        kind: match capability.kind {
            ReasoningKindDto::None => skarn_ai::ReasoningKind::None,
            ReasoningKindDto::Toggle => skarn_ai::ReasoningKind::Toggle,
            ReasoningKindDto::Levels => skarn_ai::ReasoningKind::Levels,
            ReasoningKindDto::Budget => skarn_ai::ReasoningKind::Budget,
        },
        supported_levels: capability.supported_levels.clone(),
        default_level: capability.default_level.clone(),
        mandatory: capability.mandatory,
        supports_custom_passthrough: capability.supports_custom_passthrough,
    };
    if let Some(resolved) = skarn_ai::resolve_effort_for_capability(requested, &ai_cap) {
        return Some(resolved);
    }
    let options = visible_reasoning_levels(capability);
    options
        .iter()
        .find(|o| o.is_default)
        .or_else(|| options.iter().find(|o| o.id.eq_ignore_ascii_case("medium")))
        .or_else(|| options.first())
        .map(|o| o.id.clone())
}

/// Threshold tone for the compact Context Window Indicator (`neutral` | `warn` | `danger`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextTone {
    Neutral,
    Warn,
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextWindowMetrics {
    pub used_tokens: u64,
    pub main_thread_tokens: u64,
    pub subagent_count: usize,
    pub subagent_offloaded_tokens: u64,
    pub context_window: u64,
    pub percent_rounded: u64,
    pub header_summary: String,
    pub tone: ContextTone,
    pub system_tokens: u64,
    pub system_and_rules_tokens: u64,
    pub tools_tokens: u64,
    pub messages_tokens: u64,
    pub attachments_tokens: u64,
    pub auto_compact_buffer_tokens: u64,
    pub free_space_tokens: u64,
    pub threshold_pct: u64,
    pub is_estimated: bool,
    pub can_compact: bool,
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

fn split_system_tokens(
    total_sys: u64,
    usage: Option<&skarn_protocol::ContextWindowUsageDto>,
) -> (u64, u64) {
    if let Some(u) = usage {
        if u.system_and_rules_tokens > 0 || u.tools_tokens > 0 {
            if u.system_and_rules_tokens + u.tools_tokens == total_sys || total_sys == 0 {
                return (u.system_and_rules_tokens, u.tools_tokens);
            }
            let sr = u.system_and_rules_tokens.min(total_sys);
            return (sr, total_sys.saturating_sub(sr));
        }
    }
    if total_sys == 0 {
        return (0, 0);
    }
    let sys_rules = total_sys.min(400);
    (sys_rules, total_sys.saturating_sub(sys_rules))
}

fn estimate_chars_to_tokens(chars: usize) -> u64 {
    (chars as u64).div_ceil(4)
}

/// Deterministic live estimate of tokens offloaded to subagents in a session.
pub fn estimate_subagent_offloaded_tokens(
    subagents: &[skarn_protocol::SubagentSnapshotDto],
) -> u64 {
    let mut total_chars = 0usize;
    for sa in subagents {
        if let skarn_protocol::SubagentActivityDto::Started { mission, .. } = &sa.started {
            total_chars += mission.chars().count();
        }
        for ev in &sa.timeline {
            match ev {
                skarn_protocol::SubagentActivityDto::Delta { text, .. } => {
                    total_chars += text.chars().count();
                }
                skarn_protocol::SubagentActivityDto::ToolCallStarted {
                    tool_name,
                    args_json,
                    ..
                } => {
                    total_chars += tool_name.chars().count() + args_json.chars().count();
                }
                skarn_protocol::SubagentActivityDto::ToolResult { result_summary, .. } => {
                    total_chars += result_summary.chars().count();
                }
                skarn_protocol::SubagentActivityDto::Started { mission, .. } => {
                    total_chars += mission.chars().count();
                }
                skarn_protocol::SubagentActivityDto::StateChanged { .. } => {}
            }
        }
        if let Some(done) = &sa.completed {
            total_chars += done.final_message.chars().count();
        }
    }
    estimate_chars_to_tokens(total_chars)
}

/// Combine provider-reported usage with a deterministic live estimate covering
/// system prompt, conversation history, tool outputs, and streaming deltas so
/// the context ring and `%` readout never stay frozen at `0%` mid-turn or on
/// gateways that omit usage fields.
pub fn compute_live_context_metrics(
    session: Option<&AgentSessionLiveDto>,
    fallback_window: Option<u32>,
    in_flight: bool,
) -> ContextWindowMetrics {
    let Some(session) = session else {
        return compute_context_metrics(None, fallback_window, in_flight);
    };
    let usage = session.context_usage.as_ref();
    let base_window = usage
        .map(|u| u.context_window)
        .filter(|&w| w > 0)
        .or_else(|| fallback_window.map(u64::from).filter(|&w| w > 0))
        .unwrap_or(0);
    let threshold_ratio = usage
        .map(|u| u.compaction_threshold_ratio)
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(0.85);

    // Deterministic system/tool prompt baseline even when gateway/runtime has not reported usage.
    let base_system_tokens = usage
        .map(|u| u.system_and_tools_tokens)
        .filter(|&t| t > 0)
        .unwrap_or(match session.mode {
            AgentModeDto::ReadOnly => 1_200,
            _ => 2_200,
        });

    let mut seen_msg_ids: HashSet<&str> = HashSet::new();
    let mut history_chars = 0usize;
    let mut est_attachments_tokens = usage.map(|u| u.attachments_tokens).unwrap_or(0);
    let has_usage_attachments = usage.is_some_and(|u| u.attachments_tokens > 0);
    for msg in &session.messages {
        seen_msg_ids.insert(msg.message_id.as_str());
        history_chars += msg.text.chars().count() + 12;
        if !has_usage_attachments {
            est_attachments_tokens += (msg.images.len() as u64) * 256;
            let mention_chars: usize = msg
                .context_mentions
                .iter()
                .map(|m| {
                    m.label.chars().count()
                        + m.path.as_deref().unwrap_or("").chars().count()
                        + m.metadata.as_deref().unwrap_or("").chars().count()
                        + m.content.as_deref().unwrap_or("").chars().count()
                        + 16
                })
                .sum();
            est_attachments_tokens += estimate_chars_to_tokens(mention_chars);
        }
    }

    // Include live uncommitted streaming deltas and tool call/result payloads.
    let mut live_msg_latest: HashMap<String, usize> = HashMap::new();
    let mut live_tool_chars = 0usize;
    for entry in &session.timeline {
        match &entry.event {
            AgentTimelineEventDto::Message(m) => {
                if !seen_msg_ids.contains(m.message_id.as_str()) {
                    live_msg_latest
                        .insert(m.message_id.as_str().to_string(), m.text.chars().count());
                }
            }
            AgentTimelineEventDto::ChatCompleted(done) => {
                if !seen_msg_ids.contains(done.message_id.as_str()) && !done.text.is_empty() {
                    live_msg_latest.insert(
                        done.message_id.as_str().to_string(),
                        done.text.chars().count(),
                    );
                }
            }
            AgentTimelineEventDto::ToolCallStarted(tc) => {
                live_tool_chars += tc.tool_name.chars().count() + tc.args_json.chars().count() + 16;
            }
            AgentTimelineEventDto::ToolResult(tr) => {
                live_tool_chars += tr.result_summary.chars().count() + 16;
            }
            AgentTimelineEventDto::ChatFailed(_) | AgentTimelineEventDto::AgentTurnDone(_) => {}
        }
    }
    let live_delta_chars: usize = live_msg_latest.values().sum();
    let live_messages_tokens =
        estimate_chars_to_tokens(history_chars + live_delta_chars + live_tool_chars);

    let has_activity = !session.messages.is_empty()
        || !session.timeline.is_empty()
        || !session.subagents.is_empty()
        || in_flight;
    let est_system_tokens = if has_activity { base_system_tokens } else { 0 };
    let est_total = est_system_tokens
        .saturating_add(live_messages_tokens)
        .saturating_add(est_attachments_tokens);

    let provider_used = usage.map(|u| u.used_tokens).unwrap_or(0);
    let provider_exact = usage.is_some_and(|u| !u.is_estimated && u.used_tokens > 0);
    let (used_tokens, system_and_tools_tokens, messages_tokens, attachments_tokens, is_estimated) =
        if provider_exact && (!in_flight || provider_used >= est_total) {
            let sys = usage
                .map(|u| u.system_and_tools_tokens)
                .unwrap_or(est_system_tokens);
            let att = usage
                .map(|u| u.attachments_tokens)
                .unwrap_or(est_attachments_tokens);
            let msgs = usage
                .map(|u| u.messages_tokens)
                .unwrap_or_else(|| provider_used.saturating_sub(sys).saturating_sub(att));
            (provider_used, sys, msgs, att, false)
        } else if provider_used > est_total {
            let sys = usage
                .map(|u| u.system_and_tools_tokens)
                .unwrap_or(est_system_tokens);
            let att = usage
                .map(|u| u.attachments_tokens)
                .unwrap_or(est_attachments_tokens);
            let msgs = usage
                .map(|u| u.messages_tokens)
                .unwrap_or_else(|| provider_used.saturating_sub(sys).saturating_sub(att));
            (
                provider_used,
                sys,
                msgs,
                att,
                usage.is_none_or(|u| u.is_estimated),
            )
        } else {
            (
                est_total,
                est_system_tokens,
                live_messages_tokens,
                est_attachments_tokens,
                true,
            )
        };

    let subagent_count = session.subagents.len();
    let subagent_offloaded_tokens = estimate_subagent_offloaded_tokens(&session.subagents);

    let (sr_tokens, tools_tok) = split_system_tokens(system_and_tools_tokens, usage);
    let mut metrics = compute_context_metrics(
        Some(&skarn_protocol::ContextWindowUsageDto {
            used_tokens,
            context_window: base_window,
            compaction_threshold_ratio: threshold_ratio,
            system_and_tools_tokens,
            system_and_rules_tokens: sr_tokens,
            tools_tokens: tools_tok,
            messages_tokens,
            attachments_tokens,
            is_estimated,
        }),
        fallback_window,
        in_flight,
    );
    if used_tokens == 0 {
        let (idle_sr, idle_tools) = split_system_tokens(base_system_tokens, usage);
        metrics.system_and_rules_tokens = idle_sr;
        metrics.tools_tokens = idle_tools;
    }
    metrics.main_thread_tokens = used_tokens;
    metrics.subagent_count = subagent_count;
    metrics.subagent_offloaded_tokens = subagent_offloaded_tokens;
    metrics
}

pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 100_000 {
        let formatted = format!("{:.1}", (tokens as f64) / 1_000.0);
        let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
        return format!("{trimmed}k");
    }
    if tokens < 1_000_000 {
        return format!("{}k", (tokens + 500) / 1_000);
    }
    let formatted = format!("{:.2}", (tokens as f64) / 1_000_000.0);
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}M")
}

pub fn compute_context_metrics(
    usage: Option<&skarn_protocol::ContextWindowUsageDto>,
    fallback_window: Option<u32>,
    in_flight: bool,
) -> ContextWindowMetrics {
    let context_window = usage
        .map(|u| u.context_window)
        .filter(|&w| w > 0)
        .or_else(|| fallback_window.map(u64::from).filter(|&w| w > 0))
        .unwrap_or(0);
    let used_tokens = usage.map(|u| u.used_tokens).unwrap_or(0);
    let ratio_threshold = usage
        .map(|u| u.compaction_threshold_ratio)
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(0.85);
    let ratio = if context_window > 0 {
        (used_tokens as f64) / (context_window as f64)
    } else {
        0.0
    };
    let tone = if context_window == 0 {
        ContextTone::Neutral
    } else if ratio >= f64::from(ratio_threshold) {
        ContextTone::Danger
    } else if ratio >= 0.70 {
        ContextTone::Warn
    } else {
        ContextTone::Neutral
    };
    let raw_pct = ratio * 100.0;
    let percent_rounded = raw_pct.round() as u64;
    let precise_pct_raw = format!("{raw_pct:.1}");
    let precise_pct = precise_pct_raw
        .strip_suffix(".0")
        .unwrap_or(&precise_pct_raw);
    let is_estimated = usage.map(|u| u.is_estimated).unwrap_or(true);
    let approx = if is_estimated { "~" } else { "" };
    let header_summary = if used_tokens == 0 && context_window == 0 {
        "—".to_string()
    } else if context_window == 0 {
        format!("{approx}{} used", format_compact_tokens(used_tokens))
    } else if used_tokens == 0 {
        format!(
            "No tokens used yet · {} window",
            format_compact_tokens(context_window)
        )
    } else {
        format!(
            "{approx}{} / {} · {precise_pct}%",
            format_compact_tokens(used_tokens),
            format_compact_tokens(context_window)
        )
    };

    let system_tokens = usage.map(|u| u.system_and_tools_tokens).unwrap_or(0);
    let (system_and_rules_tokens, tools_tokens) = split_system_tokens(system_tokens, usage);
    let messages_tokens = usage.map(|u| u.messages_tokens).unwrap_or(0);
    let attachments_tokens = usage.map(|u| u.attachments_tokens).unwrap_or(0);
    let auto_compact_at = ((context_window as f64) * f64::from(ratio_threshold)).round() as u64;
    let auto_compact_buffer_tokens = context_window.saturating_sub(auto_compact_at);
    let free_space_tokens = context_window.saturating_sub(used_tokens);
    let threshold_pct = (f64::from(ratio_threshold) * 100.0).round() as u64;
    let trivial = used_tokens == 0 || (messages_tokens == 0 && attachments_tokens == 0);

    ContextWindowMetrics {
        used_tokens,
        main_thread_tokens: used_tokens,
        subagent_count: 0,
        subagent_offloaded_tokens: 0,
        context_window,
        percent_rounded,
        header_summary,
        tone,
        system_tokens,
        system_and_rules_tokens,
        tools_tokens,
        messages_tokens,
        attachments_tokens,
        auto_compact_buffer_tokens,
        free_space_tokens,
        threshold_pct,
        is_estimated,
        can_compact: !in_flight && !trivial,
    }
}

/// Filter project-grouped sessions by case-insensitive substring match against
/// session title or project label/path.
pub fn filter_project_groups(groups: Vec<ProjectGroupView>, query: &str) -> Vec<ProjectGroupView> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return groups;
    }
    groups
        .into_iter()
        .filter_map(|mut group| {
            let group_matches = group.label.to_ascii_lowercase().contains(&q)
                || group
                    .project_path
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains(&q));
            if !group_matches {
                group
                    .sessions
                    .retain(|row| row.title.to_ascii_lowercase().contains(&q));
            }
            (!group.sessions.is_empty()).then_some(group)
        })
        .collect()
}

/// Live GPUI entity bridging `Arc<SkarnRuntime>` and the Standalone Agents UI.
/// Aggregate working-tree + index diff stats for the composer micro-bar & Workspace HUD.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WorkingTreeDiffStats {
    pub files: usize,
    pub additions: usize,
    pub deletions: usize,
}

impl WorkingTreeDiffStats {
    pub fn is_dirty(self) -> bool {
        self.files > 0 || self.additions > 0 || self.deletions > 0
    }
}

pub struct RuntimeBridge {
    runtime: Arc<SkarnRuntime>,
    gpui_prefs_path: Option<PathBuf>,
    pub bootstrap: BootstrapState,
    pub snapshot: AgentsSnapshotDto,
    projection: AgentsProjection,
    pub active_session_id: Option<SessionId>,
    pub unread_sessions: HashSet<SessionId>,
    pub theme_variant: ThemeVariant,
    pub local_only: bool,
    pub view_mode: TranscriptViewMode,
    pub default_view_mode: TranscriptViewMode,
    pub startup_surface: StartupSurface,
    pub recent_workspaces: Vec<String>,
    pub last_workspace: Option<PathBuf>,
    folder_picker_hook: Option<FolderPickerHook>,
    pub sidebar_open: bool,
    pub sidebar_auto_collapsed_by_inspector: bool,
    pub sidebar_search: String,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    /// Optional plane id to expand/focus when opening `SettingsTab::Providers`.
    pub settings_focused_plane: Option<skarn_protocol::PlaneId>,
    pub is_provider_connecting: bool,
    pub provider_feedback: Option<Result<String, String>>,
    pub selected_model_id: Option<String>,
    /// Draft execution plane selected while `active_session_id == None` (empty welcome screen).
    /// Always validated against live merged plane readiness on read.
    pub draft_plane_id: Option<skarn_protocol::PlaneId>,
    /// Draft model id selected while `active_session_id == None`.
    pub draft_model_id: Option<String>,
    pub last_model_by_plane: HashMap<skarn_protocol::PlaneId, String>,
    /// Last user-selected valid reasoning effort remembered per `(plane_id, model_id)`.
    pub last_effort_by_plane_model: HashMap<(skarn_protocol::PlaneId, String), String>,
    /// Draft reasoning effort selected while `active_session_id == None`.
    pub draft_reasoning_effort: Option<String>,
    pub permission_mode: AgentModeDto,
    pub work_mode: ComposerWorkMode,
    pub approved_plan_ids: HashSet<String>,
    /// Guard set of approval/question IDs already resolved or pruned locally so
    /// racing runtime snapshots or local projection hydrations can never resurrect them.
    pub resolved_approval_ids: HashSet<ApprovalId>,
    pub steering_notes: HashMap<SessionId, Vec<SteeringNote>>,
    pub queued_prompts: HashMap<SessionId, Vec<QueuedPrompt>>,
    pub paused_queue_sessions: HashSet<SessionId>,
    pub user_cancelled_sessions: HashSet<SessionId>,
    pending_composer_draft: Option<ComposerDraftRestore>,
    pub trust_banner_dismissed_for: Option<String>,
    pub pending_untrusted_recovery: Option<PendingUntrustedRecovery>,
    pub dismissed_turn_error_for: Option<(SessionId, String)>,
    pub relinked_missing_folder_sessions: HashMap<SessionId, String>,
    pub answered_questions: HashMap<SessionId, Vec<AnsweredQuestionReceipt>>,
    pub last_error: Option<String>,
    pub plane_usage: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUsageSnapshotDto>,
    pub plane_usage_refreshing: HashSet<skarn_protocol::PlaneId>,
    pub plane_updates: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>,
    pub plane_updates_checking: bool,
    pub plane_installs: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneInstallState>,
    pub plane_login_pending: HashSet<skarn_protocol::PlaneId>,
    /// Tracks the last auto-opened OAuth URL per plane across all windows so
    /// re-renders and dual `SettingsModalView` instances never open duplicate tabs.
    pub opened_plane_login_urls: BTreeMap<skarn_protocol::PlaneId, String>,
    #[cfg(test)]
    pub(crate) login_url_open_history: Vec<String>,
    pub plane_models_refreshing: HashSet<skarn_protocol::PlaneId>,
    pub plane_refresh_status: BTreeMap<skarn_protocol::PlaneId, String>,
    manual_model_refresh_pending: HashSet<skarn_protocol::PlaneId>,
    plane_awaiting_first_auth_notice: HashSet<skarn_protocol::PlaneId>,
    plane_refresh_notice_gen: BTreeMap<skarn_protocol::PlaneId, u64>,
    next_plane_refresh_notice_gen: u64,
    plane_refresh_notice_tasks: BTreeMap<skarn_protocol::PlaneId, Task<()>>,
    pub plane_redetecting: bool,
    pub plane_auth_required: HashSet<skarn_protocol::PlaneId>,
    pub git_op_in_flight: bool,
    pub last_editor_handoff_path: Option<String>,

    // Dual-window IDE workbench state (shared across AgentsWindow & EditorWindow)
    pub file_tree: FileTreeDto,
    pub file_tree_revision: u64,
    pub open_buffers: Vec<BufferSnapshotDto>,
    pub active_buffer_id: Option<BufferId>,
    pub open_tabs: Vec<EditorTabKind>,
    pub active_tab: Option<EditorTabKind>,
    pub git_status: GitStatusDto,
    pub git_entries: Vec<skarn_git::FileStatus>,
    pub git_branch: Option<String>,
    pub git_is_repo: bool,
    pub git_diff_stats: WorkingTreeDiffStats,
    pub git_feedback: Option<Result<String, String>>,
    pub diffs: HashMap<(String, bool), ActiveDiffState>,
    pub diagnostics: Vec<DiagnosticDto>,
    pub lsp_servers: Vec<LspServerStateDto>,
    pub quick_open_visible: bool,
    pub command_palette_open: bool,
    pub agents_changes_open: bool,
    pub overview_popover_open: bool,
    pub inspector_overview_mode: bool,
    pub inspector_open: bool,
    pub inspector_tab: InspectorTab,
    pub inspector_width_px: f32,
    pub inspector_expanded: bool,
    pub inspector_resizing: bool,
    pub inspector_drag_start_x: f32,
    pub inspector_drag_start_width: f32,
    pub inspector_pinned_closed_sessions: HashSet<SessionId>,
    pub auto_surface_inspector_pending: bool,
    pub last_auto_opened_task_turn_key: HashMap<SessionId, String>,
    pub last_seen_task_count: HashMap<SessionId, usize>,
    pub last_seen_task_fingerprint: HashMap<SessionId, u64>,
    pub focused_subagent_id: Option<String>,
    pub subagents: BTreeMap<String, SubagentCardState>,
    pub subagent_order: Vec<String>,
    /// Latest event-driven ACP swarm goal `(title, line)` per parent session.
    pub swarm_goals: HashMap<SessionId, (Option<String>, Option<String>)>,
    pub agents_selected_diff: Option<(String, bool)>,
    pub file_preview: Option<FilePreviewState>,
    pub file_preview_revision: u64,
    pub editor_left_sidebar_open: bool,
    pub editor_left_tab: EditorLeftTab,
    pub editor_right_dock_open: bool,
    pub editor_left_width_px: f32,
    pub editor_right_width_px: f32,

    // Stage G5: Integrated terminal, workflows, decisions, toasts, sound cues, lazy live browser
    pub sound_cues_enabled: bool,
    pub rich_composer_enabled: bool,
    pub auto_open_task_list: bool,
    // Stage G6: Native GPUI auto-updater preferences & state
    pub check_updates_on_startup: bool,
    pub update_status: UpdateStatus,
    pub frame_timing_hud_visible: bool,
    pub frame_telemetry: Arc<crate::ui::motion::FrameTelemetry>,
    pub live_sidebar_width_bits: std::sync::atomic::AtomicU32,
    pub window_focused: bool,
    pub toasts: ToastQueue,
    pub agents_sidebar_tab: AgentsSidebarTab,
    pub pending_terminal_focus: bool,
    pub bottom_dock_open: bool,
    pub bottom_dock_tab: BottomDockTab,
    pub bottom_dock_height_px: f32,
    pub terminals: Vec<TerminalSessionBuffer>,
    pub active_terminal_id: Option<String>,
    pending_terminal_command: Option<String>,
    pub last_terminal_cols: u16,
    pub last_terminal_rows: u16,
    pub workflow_runs: Vec<WorkflowRunDto>,
    pub workflow_request_ids: HashMap<String, RequestId>,
    pub workflow_approvals: Vec<WorkflowApprovalNeededDto>,
    pub workflow_logs: HashMap<String, Vec<String>>,
    pub active_workflow_run_id: Option<String>,
    pub scoped_grants: Vec<ScopedGrantDto>,
    pub turn_checkpoints: Vec<TurnCheckpointSummaryDto>,
    pub decision_traces: Vec<DecisionTraceDto>,
    pub live_browser_open: bool,
    pub pending_composer_context: Option<String>,
    pub reply_target: Option<ComposerReplyTarget>,
    pub edit_target: Option<ComposerEditTarget>,
    pending_edit_load: Option<ComposerEditTarget>,
    pub pending_composer_focus: bool,
    #[cfg(test)]
    pub(crate) dispatched_prompts: Vec<String>,
    pub turn_timings: HashMap<SessionId, HashMap<String, TurnTiming>>,
    active_turn_anchor: HashMap<SessionId, (String, u64)>,
    pending_turn_start_ms: HashMap<SessionId, u64>,
    pub lightbox_image: Option<crate::image_preview_window::PreviewImageData>,

    // Cached runtime snapshots to keep render()/observer hot paths free of CredReadW,
    // %PATH% scans, and Path::is_dir() syscalls.
    cached_api_key_status: ApiKeyStatusDto,
    api_key_status_refresh_gen: u64,
    api_key_status_in_flight: bool,
    api_key_status_needs_recheck: bool,
    cached_planes: Vec<skarn_protocol::PlaneDescriptor>,
    cached_dir_exists: std::cell::RefCell<HashMap<String, bool>>,

    // Frame-paced coalesced streaming counters
    pub transcript_epoch: u64,
    pub streaming_delta_seq: u64,
    pub last_delta_only_session_id: Option<SessionId>,
    last_stream_message_id: Option<String>,
    stream_flush_scheduled: bool,
    has_pending_stream_deltas: bool,
    pending_delta_session: Option<SessionId>,
    turn_timer_running: bool,

    _event_task: Task<()>,
    _boot_probe_task: Task<()>,
    _api_key_status_task: Task<()>,
    _connect_task: Task<()>,
    _toast_task: Task<()>,
    _update_task: Task<()>,
    _turn_timer_task: Task<()>,
    _stream_flush_task: Task<()>,
}

/// Canonical merged view of an execution plane combining `cached_planes`,
/// `plane_updates`, `plane_installs`, `plane_usage`, `plane_auth_required`,
/// `plane_login_pending`, `plane_models_refreshing`, and `plane_refresh_status`.
///
/// Serves as the single source of truth across `composer.rs` and `settings_modal.rs`
/// so auth state, account identity, models, availability, and versions never diverge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergedPlaneView {
    pub descriptor: skarn_protocol::PlaneDescriptor,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_state: skarn_protocol::PlaneUpdateState,
    pub can_self_update: bool,
    pub manual_command: Option<String>,
    pub update_message: Option<String>,
    pub update_info: Option<skarn_protocol::PlaneUpdateInfoDto>,
    pub install_state: Option<skarn_protocol::PlaneInstallState>,
    pub login_flow: skarn_protocol::PlaneLoginFlowState,
    pub login_pending: bool,
    pub models_refreshing: bool,
    pub refresh_status: Option<String>,
}

impl MergedPlaneView {
    pub fn is_installed(&self) -> bool {
        self.descriptor.available
    }

    pub fn is_auth_required(&self) -> bool {
        self.descriptor.available
            && self.descriptor.auth_state == skarn_protocol::PlaneAuthState::AuthRequired
    }

    pub fn is_authenticated(&self) -> bool {
        self.descriptor.available
            && self.descriptor.auth_state == skarn_protocol::PlaneAuthState::Authenticated
    }

    pub fn is_ready(&self) -> bool {
        self.descriptor.available
            && !matches!(
                self.descriptor.auth_state,
                skarn_protocol::PlaneAuthState::AuthRequired
                    | skarn_protocol::PlaneAuthState::NotInstalled
            )
    }
}

impl RuntimeBridge {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let runtime = Arc::new(SkarnRuntime::new());
        if let Some(prefs_path) = runtime
            .preferences_path()
            .cloned()
            .or_else(|| skarn_runtime::agents_preferences::default_path().ok())
        {
            let _ = runtime
                .agent_preferences()
                .get_or_load(&runtime, &prefs_path);
        }
        Self::with_runtime(runtime, true, cx)
    }

    pub fn with_runtime(
        runtime: Arc<SkarnRuntime>,
        run_boot_probe: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let gpui_prefs_path = default_gpui_prefs_path(&runtime);
        let loaded_prefs = gpui_prefs_path
            .as_deref()
            .map(GpuiPreferences::load)
            .unwrap_or_default();
        let mut recent_workspaces: Vec<String> = Vec::new();
        for raw in &loaded_prefs.recent_workspaces {
            let clean = skarn_fs::strip_verbatim_prefix(raw.trim()).into_owned();
            let key = project_key(Some(&clean));
            if !clean.is_empty()
                && !recent_workspaces
                    .iter()
                    .any(|p| project_key(Some(p)) == key)
            {
                recent_workspaces.push(clean);
            }
        }
        let mut last_workspace = loaded_prefs
            .last_workspace
            .as_deref()
            .map(skarn_fs::strip_verbatim_path)
            .filter(|p| !p.as_os_str().is_empty());

        // Restore the user's actual last project ONLY if no explicit workspace
        // was already attached (e.g. via SKARN_WORKSPACE_ROOT) and the saved
        // folder still exists. Otherwise stay explicitly in Scratch (No Project).
        if runtime.bootstrap().workspace.root.is_none() {
            if let Some(ref saved) = last_workspace {
                if saved.is_dir() {
                    let env = RequestEnvelope {
                        protocol_version: PROTOCOL_VERSION,
                        request_id: Self::next_request_id(),
                        core_instance_id: Some(runtime.core_instance_id()),
                        workspace_id: None,
                        session_id: None,
                        payload: FrontendCommand::OpenFolderAt {
                            root: skarn_fs::display_path(saved),
                        },
                    };
                    let _ = runtime.dispatch_result(env);
                } else {
                    last_workspace = None;
                }
            }
        }
        let bootstrap = runtime.bootstrap();
        if let Some(ref active_root) = bootstrap.workspace.root {
            let clean = skarn_fs::strip_verbatim_prefix(active_root).into_owned();
            let key = project_key(Some(&clean));
            recent_workspaces.retain(|p| project_key(Some(p)) != key);
            recent_workspaces.insert(0, clean.clone());
            recent_workspaces.truncate(skarn_settings::MAX_RECENT_PROJECTS);
            last_workspace = Some(PathBuf::from(clean));
        }
        let snapshot = runtime.agents_snapshot();
        let theme_variant = ThemeVariant::from_settings_key(&bootstrap.settings.theme);
        let local_only = bootstrap.settings.local_only;
        let default_view_mode = TranscriptViewMode::from_key(&loaded_prefs.default_view_mode);
        let startup_mode = runtime.startup_mode();
        let startup_surface = match startup_mode {
            StartupMode::EditorSplit => StartupSurface::from_key(&loaded_prefs.startup_surface)
                .unwrap_or(StartupSurface::Editor),
            other => StartupSurface::from_startup_mode(other, &runtime.last_active_surface()),
        };
        let editor_right_dock_open = StartupSurface::resolve_initial_editor_right_dock_open(
            startup_surface,
            startup_mode,
            loaded_prefs.editor_right_dock_open,
        );
        let sound_cues_enabled = loaded_prefs.sound_cues_enabled;
        let rich_composer_enabled = loaded_prefs.rich_composer;
        let auto_open_task_list = loaded_prefs.auto_open_task_list;
        let check_updates_on_startup = loaded_prefs.check_updates_on_startup;
        let initial_update_status = if local_only {
            UpdateStatus::BlockedLocalOnly
        } else if !crate::updates::UPDATES_ENABLED {
            UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into())
        } else {
            UpdateStatus::Idle
        };
        let active_session_id = snapshot
            .selected_session_id
            .clone()
            .or_else(|| snapshot.sessions.first().map(|s| s.session_id.clone()));
        let selected_model_id = active_session_id
            .as_ref()
            .and_then(|sid| {
                snapshot
                    .sessions
                    .iter()
                    .find(|s| &s.session_id == sid)
                    .and_then(|s| s.model_id.clone())
            })
            .or_else(|| bootstrap.active_model_id.clone());

        let mut rx = runtime.subscribe();
        let event_task = cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                match rx.recv().await {
                    Ok(first) => {
                        let mut batch = vec![first];
                        while let Ok(next) = rx.try_recv() {
                            batch.push(next);
                        }
                        if this
                            .update(cx, |bridge, cx| {
                                let started = std::time::Instant::now();
                                let batch_len = batch.len();
                                let should_notify = bridge.apply_runtime_events(batch, cx);
                                let elapsed_ms = started.elapsed().as_millis();
                                if elapsed_ms >= 1_500 {
                                    skarn_runtime::crash_log::record_stall(
                                        &format!("apply_runtime_events(batch={batch_len})"),
                                        elapsed_ms,
                                    );
                                }
                                if should_notify {
                                    crate::perf::record_bridge_notify(
                                        crate::perf::NotifyTrigger::Events,
                                    );
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if this
                            .update(cx, |bridge, cx| {
                                bridge.resync_from_runtime();
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            },
        );

        let probe_runtime = Arc::clone(&runtime);
        let boot_probe_task = if run_boot_probe {
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let handle = skarn_runtime::async_rt::spawn(async move {
                    probe_runtime.run_boot_probe().await;
                });
                let _ = handle.await;
                let _ = this.update(cx, |bridge, cx| {
                    bridge.resync_from_runtime();
                    cx.notify();
                });
            })
        } else {
            Task::ready(())
        };

        let file_tree = bootstrap.file_tree.clone();
        let open_buffers = bootstrap.buffers.clone();
        let active_buffer_id = bootstrap.active_buffer_id.clone();
        let open_tabs: Vec<EditorTabKind> = open_buffers
            .iter()
            .map(|b| EditorTabKind::File(b.buffer_id.clone()))
            .collect();
        let active_tab = active_buffer_id
            .clone()
            .map(EditorTabKind::File)
            .or_else(|| open_tabs.first().cloned());
        let git_status = bootstrap.git.clone();
        let git_branch = git_status.branch.clone();
        let diagnostics = bootstrap.diagnostics.clone();
        let lsp_servers = bootstrap.lsp_servers.clone();
        let (git_is_repo, git_entries, rich_branch, git_diff_stats) =
            read_git_repo_entries(bootstrap.workspace.root.as_deref());
        let initial_grants = bootstrap.scoped_grants.clone();
        let initial_checkpoints = bootstrap.turn_checkpoints.clone();
        let initial_plane_usage = bootstrap.plane_usage.clone();
        let initial_plane_updates = bootstrap.plane_updates.clone();
        let initial_plane_installs = bootstrap.plane_installs.clone();
        let initial_runs: Vec<WorkflowRunDto> = bootstrap
            .workflows
            .iter()
            .map(|w| WorkflowRunDto {
                run_id: w.run_id.clone(),
                name: w.name.clone(),
                status: w.status,
                phases: w
                    .phases
                    .iter()
                    .map(|name| skarn_protocol::WorkflowPhaseDto {
                        name: name.clone(),
                        status: w.status,
                    })
                    .collect(),
                steps: w.steps.clone(),
                reports: w.reports.clone(),
                artifacts: w.artifacts.clone(),
                phase_usage: w.phase_usage.clone(),
                tokens: w.tokens,
                cost_usd: w.cost_usd,
                max_cost_usd: 5.0,
                error: w.detail.clone(),
            })
            .collect();
        let initial_wf_id = initial_runs.first().map(|r| r.run_id.clone());

        let startup_update_task = if run_boot_probe
            && check_updates_on_startup
            && !local_only
            && crate::updates::UPDATES_ENABLED
        {
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let res = skarn_runtime::async_rt::spawn(check_for_update(false)).await;
                let _ = this.update(cx, |bridge, cx| {
                    if bridge.local_only {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                        cx.notify();
                        return;
                    }
                    if let Ok(Ok(info)) = res {
                        if info.newer {
                            let tag = info.latest_tag.clone();
                            bridge.update_status = UpdateStatus::UpdateAvailable(info);
                            bridge.push_toast(
                                ToastTone::Info,
                                format!("Update available: {tag}"),
                                Some("Open Settings -> Updates to review and install.".into()),
                                None,
                                cx,
                            );
                        } else {
                            bridge.update_status = UpdateStatus::UpToDate {
                                checked_version: crate::updates::CURRENT_VERSION.to_string(),
                            };
                        }
                        cx.notify();
                    }
                });
            })
        } else {
            Task::ready(())
        };

        // Trigger lightweight off-thread local auth & model probing on startup, plus one
        // read-only CLI version check when not in Local-only mode (zero periodic timers).
        #[cfg(not(test))]
        if run_boot_probe {
            let rt = Arc::clone(&runtime);
            let req_id = RequestId::new(format!("plane-disc-boot-{}", Uuid::new_v4()))
                .expect("valid request id");
            let env = RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                workspace_id: Some(bootstrap.workspace.id.clone()),
                core_instance_id: Some(rt.event_log().core_instance_id()),
                request_id: req_id,
                session_id: None,
                payload: FrontendCommand::RefreshPlaneModels { plane_id: None },
            };
            let _ = rt.dispatch_result(env);
            if !local_only {
                let req_id = RequestId::new(format!("plane-upd-boot-{}", Uuid::new_v4()))
                    .expect("valid request id");
                let env = RequestEnvelope {
                    protocol_version: PROTOCOL_VERSION,
                    workspace_id: Some(bootstrap.workspace.id.clone()),
                    core_instance_id: Some(rt.event_log().core_instance_id()),
                    request_id: req_id,
                    session_id: None,
                    payload: FrontendCommand::CheckPlaneUpdates,
                };
                let _ = rt.dispatch_result(env);
            }
        }

        let permission_mode = runtime.effective_permission_mode();

        let mut last_auto_opened_task_turn_key = HashMap::new();
        let mut last_seen_task_count = HashMap::new();
        let mut last_seen_task_fingerprint = HashMap::new();
        for session in &snapshot.sessions {
            let sid = session.session_id.clone();
            let count = session.todos.len();
            let fp = Self::session_task_fingerprint(session);
            last_seen_task_count.insert(sid.clone(), count);
            last_seen_task_fingerprint.insert(sid.clone(), fp);
            if count > 0 {
                last_auto_opened_task_turn_key.insert(sid, Self::session_task_turn_key(session));
            }
        }
        let cached_api_key_status = ApiKeyStatusDto {
            connected: false,
            has_key: false,
            source: "none".to_string(),
            base_url: String::new(),
            key_hint: None,
            active_model_id: bootstrap.active_model_id.clone(),
            last_error: None,
        };
        let cached_planes = runtime.available_planes();
        let frame_telemetry = Arc::new(crate::ui::motion::FrameTelemetry::new());
        crate::perf::register_telemetry(&frame_telemetry);
        let mut bridge = Self {
            runtime,
            gpui_prefs_path,
            bootstrap,
            snapshot,
            projection: AgentsProjection::default(),
            active_session_id,
            unread_sessions: HashSet::new(),
            theme_variant,
            local_only,
            view_mode: default_view_mode,
            default_view_mode,
            startup_surface,
            recent_workspaces,
            last_workspace,
            folder_picker_hook: None,
            sidebar_open: true,
            sidebar_auto_collapsed_by_inspector: false,
            sidebar_search: String::new(),
            settings_open: false,
            settings_tab: SettingsTab::Providers,
            settings_focused_plane: None,
            is_provider_connecting: false,
            provider_feedback: None,
            selected_model_id,
            draft_plane_id: None,
            draft_model_id: None,
            last_model_by_plane: HashMap::new(),
            last_effort_by_plane_model: HashMap::new(),
            draft_reasoning_effort: None,
            permission_mode,
            work_mode: ComposerWorkMode::Build,
            approved_plan_ids: HashSet::new(),
            resolved_approval_ids: HashSet::new(),
            steering_notes: HashMap::new(),
            queued_prompts: HashMap::new(),
            paused_queue_sessions: HashSet::new(),
            user_cancelled_sessions: HashSet::new(),
            pending_composer_draft: None,
            trust_banner_dismissed_for: None,
            pending_untrusted_recovery: None,
            dismissed_turn_error_for: None,
            relinked_missing_folder_sessions: HashMap::new(),
            answered_questions: HashMap::new(),
            last_error: None,
            plane_usage: initial_plane_usage,
            plane_usage_refreshing: HashSet::new(),
            plane_updates: initial_plane_updates,
            plane_updates_checking: false,
            plane_installs: initial_plane_installs,
            plane_login_pending: HashSet::new(),
            opened_plane_login_urls: BTreeMap::new(),
            #[cfg(test)]
            login_url_open_history: Vec::new(),
            plane_models_refreshing: HashSet::new(),
            plane_refresh_status: BTreeMap::new(),
            manual_model_refresh_pending: HashSet::new(),
            plane_awaiting_first_auth_notice: HashSet::new(),
            plane_refresh_notice_gen: BTreeMap::new(),
            next_plane_refresh_notice_gen: 0,
            plane_refresh_notice_tasks: BTreeMap::new(),
            plane_redetecting: false,
            plane_auth_required: HashSet::new(),
            git_op_in_flight: false,
            last_editor_handoff_path: None,
            file_tree,
            file_tree_revision: 0,
            open_buffers,
            active_buffer_id,
            open_tabs,
            active_tab,
            git_status,
            git_entries,
            git_branch: rich_branch.or(git_branch),
            git_is_repo,
            git_diff_stats,
            git_feedback: None,
            diffs: HashMap::new(),
            diagnostics,
            lsp_servers,
            quick_open_visible: false,
            command_palette_open: false,
            agents_changes_open: false,
            overview_popover_open: false,
            inspector_overview_mode: false,
            inspector_open: false,
            inspector_tab: InspectorTab::Agents,
            inspector_width_px: if loaded_prefs.inspector_width_px.is_finite()
                && loaded_prefs.inspector_width_px > 0.0
            {
                loaded_prefs
                    .inspector_width_px
                    .clamp(INSPECTOR_MIN_WIDTH_PX, INSPECTOR_PERSIST_MAX_WIDTH_PX)
            } else {
                INSPECTOR_DEFAULT_WIDTH_PX
            },
            inspector_expanded: false,
            inspector_resizing: false,
            inspector_drag_start_x: 0.0,
            inspector_drag_start_width: INSPECTOR_DEFAULT_WIDTH_PX,
            inspector_pinned_closed_sessions: HashSet::new(),
            auto_surface_inspector_pending: false,
            last_auto_opened_task_turn_key,
            last_seen_task_count,
            last_seen_task_fingerprint,
            focused_subagent_id: None,
            subagents: BTreeMap::new(),
            subagent_order: Vec::new(),
            swarm_goals: HashMap::new(),
            agents_selected_diff: None,
            file_preview: None,
            file_preview_revision: 0,
            editor_left_sidebar_open: true,
            editor_left_tab: EditorLeftTab::Files,
            editor_right_dock_open,
            editor_left_width_px: EDITOR_SIDEBAR_WIDTH_PX,
            editor_right_width_px: EDITOR_AGENT_DOCK_WIDTH_PX,
            sound_cues_enabled,
            rich_composer_enabled,
            auto_open_task_list,
            check_updates_on_startup,
            update_status: initial_update_status,
            frame_timing_hud_visible: false,
            frame_telemetry,
            live_sidebar_width_bits: std::sync::atomic::AtomicU32::new(SIDEBAR_WIDTH_PX.to_bits()),
            window_focused: true,
            toasts: ToastQueue::new(),
            agents_sidebar_tab: AgentsSidebarTab::Sessions,
            pending_terminal_focus: false,
            bottom_dock_open: false,
            bottom_dock_tab: BottomDockTab::Terminal,
            bottom_dock_height_px: BOTTOM_DOCK_DEFAULT_HEIGHT_PX,
            terminals: Vec::new(),
            active_terminal_id: None,
            pending_terminal_command: None,
            last_terminal_cols: 80,
            last_terminal_rows: 16,
            workflow_runs: initial_runs,
            workflow_request_ids: HashMap::new(),
            workflow_approvals: Vec::new(),
            workflow_logs: HashMap::new(),
            active_workflow_run_id: initial_wf_id,
            scoped_grants: initial_grants,
            turn_checkpoints: initial_checkpoints,
            decision_traces: Vec::new(),
            live_browser_open: false,
            pending_composer_context: None,
            reply_target: None,
            edit_target: None,
            pending_edit_load: None,
            pending_composer_focus: false,
            #[cfg(test)]
            dispatched_prompts: Vec::new(),
            turn_timings: HashMap::new(),
            active_turn_anchor: HashMap::new(),
            pending_turn_start_ms: HashMap::new(),
            lightbox_image: None,
            cached_api_key_status,
            api_key_status_refresh_gen: 0,
            api_key_status_in_flight: false,
            api_key_status_needs_recheck: false,
            cached_planes,
            cached_dir_exists: std::cell::RefCell::new(HashMap::new()),
            transcript_epoch: 0,
            streaming_delta_seq: 0,
            last_delta_only_session_id: None,
            last_stream_message_id: None,
            stream_flush_scheduled: false,
            has_pending_stream_deltas: false,
            pending_delta_session: None,
            turn_timer_running: false,
            _event_task: event_task,
            _boot_probe_task: boot_probe_task,
            _api_key_status_task: Task::ready(()),
            _connect_task: Task::ready(()),
            _toast_task: Task::ready(()),
            _update_task: startup_update_task,
            _turn_timer_task: Task::ready(()),
            _stream_flush_task: Task::ready(()),
        };
        let initial_updates = bridge.plane_updates.clone();
        bridge.apply_plane_updates_metadata(&initial_updates, Some(cx));
        bridge.sync_cached_planes_from_updates();
        bridge.draft_plane_id = bridge
            .persisted_last_execution_plane_id()
            .filter(|pid| bridge.merged_plane(pid).is_some_and(|m| m.is_ready()));
        bridge.refresh_api_key_status_async(cx);
        bridge
    }

    fn record_turn_event_timing(
        &mut self,
        session_id: &SessionId,
        turn_id: &str,
        is_terminal: bool,
    ) {
        let now = now_unix_ms();
        let started_at_ms = self
            .active_turn_anchor
            .get(session_id)
            .map(|(_, s)| *s)
            .or_else(|| self.pending_turn_start_ms.remove(session_id))
            .unwrap_or(now);
        self.active_turn_anchor
            .entry(session_id.clone())
            .or_insert_with(|| (turn_id.to_string(), started_at_ms));
        let per_session = self.turn_timings.entry(session_id.clone()).or_default();
        let entry = per_session
            .entry(turn_id.to_string())
            .or_insert(TurnTiming {
                started_at_ms,
                finished_at_ms: None,
            });
        entry.started_at_ms = entry.started_at_ms.min(started_at_ms);
        if is_terminal {
            entry.finished_at_ms = Some(now);
        }
    }

    fn apply_title_update(&mut self, session_id: &SessionId, title: &str, updated_at: Option<u64>) {
        if let Some(session) = self
            .snapshot
            .sessions
            .iter_mut()
            .find(|s| &s.session_id == session_id)
        {
            session.title = title.to_string();
            if let Some(ts) = updated_at {
                session.updated_at = Some(ts);
            }
        }
        if let Some(summary) = self
            .bootstrap
            .agent_sessions
            .iter_mut()
            .find(|s| &s.session_id == session_id)
        {
            summary.title = title.to_string();
            if let Some(ts) = updated_at {
                summary.updated_at = ts;
            }
        }
    }

    fn ensure_turn_timer(&mut self, cx: &mut Context<Self>) {
        if self.turn_timer_running {
            return;
        }
        if !self.is_active_turn_running() && self.pending_turn_start_ms.is_empty() {
            return;
        }
        self.turn_timer_running = true;
        self._turn_timer_task =
            cx.spawn(
                async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(1000))
                        .await;
                    let keep_going = this
                        .update(cx, |bridge, cx| {
                            let running = bridge.is_active_turn_running()
                                || !bridge.pending_turn_start_ms.is_empty();
                            if running {
                                crate::perf::record_bridge_notify(
                                    crate::perf::NotifyTrigger::TurnTimer,
                                );
                                cx.notify();
                            } else {
                                bridge.turn_timer_running = false;
                            }
                            running
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                },
            );
    }

    pub fn active_turn_timings(&self) -> HashMap<String, TurnTiming> {
        self.active_session_id
            .as_ref()
            .and_then(|sid| self.turn_timings.get(sid))
            .cloned()
            .unwrap_or_default()
    }

    /// Returns `true` when callers should emit an immediate `cx.notify()`.
    /// High-frequency `TurnDelta`-only batches are coalesced on a smooth ~50ms frame cadence.
    pub(crate) fn apply_runtime_events(
        &mut self,
        events: Vec<RuntimeEvent>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut needs_snapshot = false;
        let mut needs_bootstrap = false;
        let mut turn_activity_seen = false;
        let mut delta_only = !events.is_empty();
        let mut terminal_only = !events.is_empty();
        let mut delta_session: Option<SessionId> = None;
        let mut starts_new_message = false;
        let mut queue_actions: Vec<(SessionId, bool)> = Vec::new();

        for event in &events {
            if !matches!(event, RuntimeEvent::TurnDelta { .. }) {
                delta_only = false;
            }
            if !matches!(
                event,
                RuntimeEvent::Protocol {
                    envelope: skarn_protocol::EventEnvelope {
                        payload: FrontendEvent::TerminalCreated(_)
                            | FrontendEvent::TerminalOutput(_)
                            | FrontendEvent::TerminalExited(_),
                        ..
                    },
                    ..
                }
            ) {
                terminal_only = false;
            }
            match event {
                RuntimeEvent::TurnDelta { envelope } => {
                    self.projection.apply(envelope);
                    if let Some(sid) = &envelope.session_id {
                        if let FrontendEvent::ChatDelta(delta) = &envelope.payload {
                            let msg_id = delta.message_id.as_str();
                            if delta.sequence <= 1
                                || self.last_stream_message_id.as_deref() != Some(msg_id)
                            {
                                starts_new_message = true;
                                self.last_stream_message_id = Some(msg_id.to_string());
                            }
                            self.record_turn_event_timing(sid, delta.turn_id.as_str(), false);
                            turn_activity_seen = true;
                            delta_session = Some(sid.clone());
                        }
                        if self.active_session_id.as_ref() != Some(sid) {
                            self.unread_sessions.insert(sid.clone());
                        }
                    }
                }
                RuntimeEvent::TurnDone { envelope } => {
                    self.projection.apply(envelope);
                    if let Some(sid) = &envelope.session_id {
                        match &envelope.payload {
                            FrontendEvent::AgentTurnDone(done) => {
                                self.record_turn_event_timing(sid, done.turn_id.as_str(), true);
                                self.active_turn_anchor.remove(sid);
                                self.pending_turn_start_ms.remove(sid);
                                self.last_stream_message_id = None;
                                let user_cancelled = self.user_cancelled_sessions.remove(sid);
                                let completed_normally =
                                    done.completed && done.error.is_none() && !user_cancelled;
                                queue_actions.push((sid.clone(), completed_normally));
                                if let Some(pid) = self
                                    .snapshot
                                    .sessions
                                    .iter()
                                    .find(|s| &s.session_id == sid)
                                    .map(|s| s.plane_id.clone())
                                {
                                    if !pid.is_native_skarn() {
                                        if done.error.as_ref().is_some_and(|e| {
                                            e.is_auth_error || e.code == "cli_auth_required"
                                        }) {
                                            self.plane_auth_required.insert(pid.clone());
                                            if let Some(info) = self.plane_updates.get_mut(&pid) {
                                                info.auth_state =
                                                    skarn_protocol::PlaneAuthState::AuthRequired;
                                                info.account_label = None;
                                                info.available_models.clear();
                                            }
                                            self.sync_cached_planes_from_updates();
                                        } else if done.completed {
                                            self.plane_auth_required.remove(&pid);
                                            if let Some(info) = self.plane_updates.get_mut(&pid) {
                                                if info.auth_state
                                                    == skarn_protocol::PlaneAuthState::AuthRequired
                                                {
                                                    info.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
                                                }
                                            }
                                            self.sync_cached_planes_from_updates();
                                        }
                                    }
                                }
                            }
                            FrontendEvent::ChatFailed(fail) => {
                                self.record_turn_event_timing(sid, fail.turn_id.as_str(), true);
                                self.active_turn_anchor.remove(sid);
                                self.pending_turn_start_ms.remove(sid);
                                self.last_stream_message_id = None;
                                self.user_cancelled_sessions.remove(sid);
                                queue_actions.push((sid.clone(), false));
                            }
                            FrontendEvent::ChatCompleted(done) => {
                                self.record_turn_event_timing(sid, done.turn_id.as_str(), true);
                                self.last_stream_message_id = None;
                                let user_cancelled = self.user_cancelled_sessions.remove(sid);
                                queue_actions.push((sid.clone(), !user_cancelled));
                            }
                            _ => {}
                        }
                        self.promote_unconsumed_steering_to_queue(sid);
                        if self.active_session_id.as_ref() != Some(sid) {
                            self.unread_sessions.insert(sid.clone());
                        }
                    }
                    if !self.window_focused {
                        self.push_toast(
                            ToastTone::Ok,
                            "Agent turn completed",
                            Some(self.active_session_title()),
                            Some(SoundCue::TurnComplete),
                            cx,
                        );
                    }
                    needs_snapshot = true;
                }
                RuntimeEvent::AgentStateChanged { envelope } => {
                    self.projection.apply(envelope);
                    if let Some(sid) = &envelope.session_id {
                        if let FrontendEvent::AgentStateChanged(st) = &envelope.payload {
                            let is_done = matches!(st.state, AgentPhase::Done);
                            self.record_turn_event_timing(sid, st.turn_id.as_str(), is_done);
                            if !is_done {
                                turn_activity_seen = true;
                            }
                        }
                    }
                    needs_snapshot = true;
                }
                RuntimeEvent::PlaneLaunchStateChanged { envelope } => {
                    self.projection.apply(envelope);
                    if let FrontendEvent::PlaneLaunchStateChanged { launch_state, .. } =
                        &envelope.payload
                    {
                        if launch_state.is_some() {
                            turn_activity_seen = true;
                        }
                    }
                    needs_snapshot = true;
                }
                RuntimeEvent::ApprovalRequested { envelope } => {
                    let already_resolved = matches!(
                        &envelope.payload,
                        FrontendEvent::ApprovalNeeded(a)
                            if self.resolved_approval_ids.contains(&a.approval_id)
                    );
                    if !already_resolved {
                        self.projection.apply(envelope);
                        let detail = match &envelope.payload {
                            FrontendEvent::ApprovalNeeded(a) => {
                                if let Some(sa_id) = a.subagent_id.as_deref() {
                                    if let Some(entry) = self.subagents.get_mut(sa_id) {
                                        entry.awaiting_approval = true;
                                        entry.summary_line = Some("Waiting approval".to_string());
                                    }
                                }
                                Some(format!("{}: {}", a.tool_name, a.path_or_command))
                            }
                            _ => None,
                        };
                        self.push_toast(
                            ToastTone::Warn,
                            "Approval required",
                            detail,
                            Some(SoundCue::ApprovalRequired),
                            cx,
                        );
                        needs_snapshot = true;
                    }
                }
                RuntimeEvent::UserQuestionPrompt { envelope } => {
                    let already_resolved = matches!(
                        &envelope.payload,
                        FrontendEvent::ApprovalNeeded(q)
                            if self.resolved_approval_ids.contains(&q.approval_id)
                    );
                    if !already_resolved {
                        self.projection.apply(envelope);
                        if let FrontendEvent::ApprovalNeeded(q) = &envelope.payload {
                            let detail = Some(q.path_or_command.clone());
                            self.push_toast(
                                ToastTone::Info,
                                "Question for you",
                                detail,
                                Some(SoundCue::ApprovalRequired),
                                cx,
                            );
                        }
                        needs_snapshot = true;
                    }
                }
                RuntimeEvent::ModelHandoff { envelope }
                | RuntimeEvent::SessionUpdated { envelope } => {
                    self.projection.apply(envelope);
                    if let FrontendEvent::AgentSessionRenamed(renamed) = &envelope.payload {
                        self.apply_title_update(
                            &renamed.session_id,
                            &renamed.title,
                            Some(renamed.updated_at),
                        );
                    }
                    needs_snapshot = true;
                    needs_bootstrap = true;
                }
                RuntimeEvent::Protocol { envelope } => {
                    self.projection.apply(envelope);
                    match &envelope.payload {
                        FrontendEvent::ToolCallStarted(started) => {
                            self.record_turn_event_timing(
                                &started.session_id,
                                started.turn_id.as_str(),
                                false,
                            );
                            turn_activity_seen = true;
                        }
                        FrontendEvent::ToolResult(result) => {
                            self.record_turn_event_timing(
                                &result.session_id,
                                result.turn_id.as_str(),
                                false,
                            );
                            if result.is_err && is_untrusted_error("", &result.result_summary) {
                                self.trigger_untrusted_recovery(
                                    "Trust this workspace to allow file edits and commands",
                                    None,
                                );
                            }
                            turn_activity_seen = true;
                        }
                        FrontendEvent::BootstrapState(bs) => {
                            let prev_startup_mode = self.bootstrap.startup_mode;
                            self.bootstrap = (**bs).clone();
                            if self.bootstrap.startup_mode != prev_startup_mode {
                                self.startup_surface = StartupSurface::from_startup_mode(
                                    self.bootstrap.startup_mode,
                                    &self.bootstrap.last_active_surface,
                                );
                            }
                            self.turn_checkpoints = self.bootstrap.turn_checkpoints.clone();
                            for (pid, snap) in &self.bootstrap.plane_usage {
                                self.plane_usage.insert(pid.clone(), snap.clone());
                            }
                            let updates = self.bootstrap.plane_updates.clone();
                            self.apply_plane_updates_metadata(&updates, Some(cx));
                            self.plane_updates = updates;
                            self.prune_opened_login_urls();
                            self.plane_updates_checking = self
                                .plane_updates
                                .values()
                                .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
                            self.plane_installs = self.bootstrap.plane_installs.clone();
                            self.refresh_runtime_caches();
                            self.sync_cached_planes_from_updates();
                            self.sync_workspace_from_bootstrap();
                            needs_snapshot = true;
                        }
                        FrontendEvent::PlaneUsageUpdated { snapshot } => {
                            self.plane_usage_refreshing.remove(&snapshot.plane_id);
                            match snapshot.status {
                                skarn_protocol::PlaneUsageStatus::AuthRequired => {
                                    let already_authed = self
                                        .plane_updates
                                        .get(&snapshot.plane_id)
                                        .is_some_and(|u| {
                                            u.auth_state
                                                == skarn_protocol::PlaneAuthState::Authenticated
                                        });
                                    if !already_authed {
                                        self.plane_auth_required.insert(snapshot.plane_id.clone());
                                    }
                                }
                                skarn_protocol::PlaneUsageStatus::Available => {
                                    self.plane_auth_required.remove(&snapshot.plane_id);
                                }
                                _ => {}
                            }
                            self.plane_usage
                                .insert(snapshot.plane_id.clone(), snapshot.clone());
                            self.sync_cached_planes_from_updates();
                        }
                        FrontendEvent::PlaneUpdatesChanged { updates } => {
                            self.apply_plane_updates_metadata(updates, Some(cx));
                            self.sync_plane_login_flows(updates, cx);
                            self.plane_updates = updates.clone();
                            self.plane_updates_checking = updates
                                .values()
                                .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
                            self.plane_redetecting = false;
                            self.cached_planes = self.runtime.available_planes();
                            self.sync_cached_planes_from_updates();
                        }
                        FrontendEvent::PlaneInstallsChanged { installs } => {
                            for (pid, st) in installs {
                                if let skarn_protocol::PlaneInstallState::Installed {
                                    resolved_path,
                                } = st
                                {
                                    self.bootstrap.settings.plane_binaries = self
                                        .bootstrap
                                        .settings
                                        .plane_binaries
                                        .clone()
                                        .with_plane_override(pid, Some(resolved_path.clone()));
                                    self.plane_auth_required.remove(pid);
                                }
                            }
                            self.plane_installs = installs.clone();
                            self.cached_planes = self.runtime.available_planes();
                            self.sync_cached_planes_from_updates();
                        }
                        FrontendEvent::PlaneLoginCommandReady { plane_id, command } => {
                            self.settings_open = false;
                            self.plane_login_pending.insert(plane_id.clone());
                            self.run_command_in_terminal(command, cx);
                            let name = skarn_runtime::managed_plane_display_name(plane_id);
                            self.push_toast(
                                ToastTone::Info,
                                format!("Opening {name} sign-in in Terminal"),
                                Some(
                                    "Finish sign-in in the Terminal — paste the auth code there if prompted."
                                        .to_owned(),
                                ),
                                None,
                                cx,
                            );
                        }
                        FrontendEvent::FileTreeChanged(tree) => {
                            self.file_tree = tree.clone();
                            self.file_tree_revision = self.file_tree_revision.wrapping_add(1);
                            self.cached_dir_exists.borrow_mut().clear();
                        }
                        FrontendEvent::BufferSnapshot(buf) => {
                            self.upsert_buffer_snapshot(buf.clone());
                        }
                        FrontendEvent::BufferChanged(changed) => {
                            if let Some(existing) = self
                                .open_buffers
                                .iter_mut()
                                .find(|b| b.buffer_id == changed.buffer_id)
                            {
                                apply_text_changes_to_string(&mut existing.text, &changed.changes);
                                existing.version = changed.version;
                                existing.dirty = true;
                            }
                        }
                        FrontendEvent::GitStatusChanged(status) => {
                            self.git_status = status.clone();
                            if status.branch.is_some() {
                                self.git_branch = status.branch.clone();
                            }
                            self.reload_git_repo_entries();
                        }
                        FrontendEvent::GitDiffReady(diff) => {
                            let key = (diff.path.as_str().to_string(), false);
                            self.diffs
                                .entry(key)
                                .and_modify(|d| {
                                    d.fallback_unified = diff.unified_diff.clone();
                                })
                                .or_insert_with(|| ActiveDiffState {
                                    path: diff.path.clone(),
                                    staged: false,
                                    file_diff: skarn_git::FileDiff::default(),
                                    fallback_unified: diff.unified_diff.clone(),
                                });
                        }
                        FrontendEvent::DiagnosticsChanged(diags) => {
                            self.diagnostics = diags.clone();
                        }
                        FrontendEvent::LspServerStateChanged(state) => {
                            if let Some(existing) = self
                                .lsp_servers
                                .iter_mut()
                                .find(|s| s.language == state.language)
                            {
                                *existing = state.clone();
                            } else {
                                self.lsp_servers.push(state.clone());
                            }
                        }
                        FrontendEvent::ModelsChanged(_) | FrontendEvent::SkarnStatusChanged(_) => {
                            needs_bootstrap = true;
                        }
                        FrontendEvent::TerminalCreated(created) => {
                            let id = created.terminal_id.clone();
                            let buf = TerminalSessionBuffer::new(
                                id.clone(),
                                created.shell.clone(),
                                created.cwd.clone(),
                                self.last_terminal_cols,
                                self.last_terminal_rows,
                            );
                            if !self.terminals.iter().any(|t| t.terminal_id == id) {
                                self.terminals.push(buf);
                            }
                            self.active_terminal_id = Some(id.clone());
                            if let Some(pending_cmd) = self.pending_terminal_command.take() {
                                let payload =
                                    if pending_cmd.ends_with('\n') || pending_cmd.ends_with('\r') {
                                        pending_cmd
                                    } else {
                                        format!("{pending_cmd}\r")
                                    };
                                self.send_terminal_input(&id, &payload);
                            }
                        }
                        FrontendEvent::TerminalOutput(out) => {
                            let replies = if let Some(term) = self
                                .terminals
                                .iter_mut()
                                .find(|t| t.terminal_id == out.terminal_id)
                            {
                                term.push_output(&out.data)
                            } else {
                                Vec::new()
                            };
                            for reply in replies {
                                self.send_terminal_input(&out.terminal_id, &reply);
                            }
                        }
                        FrontendEvent::TerminalExited(exited) => {
                            if let Some(term) = self
                                .terminals
                                .iter_mut()
                                .find(|t| t.terminal_id == exited.terminal_id)
                            {
                                term.exit_code = Some(exited.code);
                            }
                        }
                        FrontendEvent::WorkflowStarted(started) => {
                            self.workflow_request_ids
                                .insert(started.run_id.clone(), started.request_id.clone());
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == started.run_id)
                            {
                                run.status = WorkflowStatus::Running;
                            } else {
                                self.workflow_runs.insert(
                                    0,
                                    WorkflowRunDto {
                                        run_id: started.run_id.clone(),
                                        name: started.name.clone(),
                                        status: WorkflowStatus::Running,
                                        phases: Vec::new(),
                                        steps: Vec::new(),
                                        reports: Vec::new(),
                                        artifacts: Vec::new(),
                                        phase_usage: Vec::new(),
                                        tokens: 0,
                                        cost_usd: 0.0,
                                        max_cost_usd: started.max_cost_usd,
                                        error: None,
                                    },
                                );
                            }
                            self.active_workflow_run_id = Some(started.run_id.clone());
                        }
                        FrontendEvent::WorkflowPhase(ev) => {
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                if let Some(existing) =
                                    run.phases.iter_mut().find(|p| p.name == ev.phase.name)
                                {
                                    *existing = ev.phase.clone();
                                } else {
                                    run.phases.push(ev.phase.clone());
                                }
                            }
                        }
                        FrontendEvent::WorkflowStep(ev) => {
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                if let Some(existing) =
                                    run.steps.iter_mut().find(|s| s.id == ev.step.id)
                                {
                                    *existing = ev.step.clone();
                                } else {
                                    run.steps.push(ev.step.clone());
                                }
                            }
                        }
                        FrontendEvent::WorkflowReport(ev) => {
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                run.reports.push(ev.report.clone());
                            }
                        }
                        FrontendEvent::WorkflowArtifact(ev) => {
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                run.artifacts.push(ev.artifact.clone());
                            }
                        }
                        FrontendEvent::WorkflowApprovalNeeded(ev) => {
                            if !self
                                .workflow_approvals
                                .iter()
                                .any(|a| a.approval_id == ev.approval_id)
                            {
                                self.workflow_approvals.push(ev.clone());
                            }
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                run.status = WorkflowStatus::AwaitingApproval;
                            }
                            self.push_toast(
                                ToastTone::Warn,
                                "Workflow approval needed",
                                Some(ev.summary.clone()),
                                Some(SoundCue::ApprovalRequired),
                                cx,
                            );
                        }
                        FrontendEvent::WorkflowFinished(ev) => {
                            let mut wf_name = ev.run_id.clone();
                            if let Some(run) = self
                                .workflow_runs
                                .iter_mut()
                                .find(|r| r.run_id == ev.run_id)
                            {
                                wf_name = run.name.clone();
                                run.status = ev.status;
                                run.tokens = ev.tokens;
                                run.cost_usd = ev.cost_usd;
                                run.max_cost_usd = ev.max_cost_usd;
                                if !ev.phase_usage.is_empty() {
                                    run.phase_usage = ev.phase_usage.clone();
                                }
                                run.error = ev.error.clone();
                            }
                            self.workflow_approvals.retain(|a| a.run_id != ev.run_id);
                            let (tone, label) = match ev.status {
                                WorkflowStatus::Completed => (ToastTone::Ok, "Workflow completed"),
                                WorkflowStatus::Stopped => (ToastTone::Info, "Workflow stopped"),
                                _ => (ToastTone::Error, "Workflow failed"),
                            };
                            self.push_toast(
                                tone,
                                label,
                                Some(ev.error.clone().unwrap_or(wf_name)),
                                Some(SoundCue::WorkflowFinished),
                                cx,
                            );
                        }
                        FrontendEvent::ScopedGrantsChanged(changed) => {
                            self.scoped_grants = changed.grants.clone();
                        }
                        FrontendEvent::TurnCheckpointUpdated(summary) => {
                            self.upsert_turn_checkpoint(summary.clone());
                            needs_snapshot = true;
                        }
                        FrontendEvent::DecisionTrace(trace) => {
                            self.decision_traces.insert(0, trace.clone());
                            if self.decision_traces.len() > MAX_DECISION_TRACES {
                                self.decision_traces.truncate(MAX_DECISION_TRACES);
                            }
                        }
                        FrontendEvent::Toast(t) => {
                            let tone = match t.severity {
                                skarn_protocol::ToastSeverity::Error => ToastTone::Error,
                                skarn_protocol::ToastSeverity::Warning => ToastTone::Warn,
                                skarn_protocol::ToastSeverity::Success => ToastTone::Ok,
                                skarn_protocol::ToastSeverity::Info => ToastTone::Info,
                            };
                            let cue = (tone == ToastTone::Error).then_some(SoundCue::Error);
                            self.push_toast(tone, t.message.clone(), None, cue, cx);
                        }
                        FrontendEvent::SubagentActivity(activity) => {
                            self.record_subagent_activity_log(activity);
                        }
                        FrontendEvent::Error(err) => {
                            self.last_error = Some(err.message.clone());
                            self.push_toast(
                                ToastTone::Error,
                                "Runtime error",
                                Some(err.message.clone()),
                                Some(SoundCue::Error),
                                cx,
                            );
                        }
                        _ => {}
                    }
                }
                RuntimeEvent::SubagentStarted {
                    id,
                    parent_session_id,
                    mission,
                    policy,
                    max_steps,
                    started_at_ms,
                } => {
                    let clean_mission = sanitize_mission_headline(mission);
                    if !self.subagent_order.iter().any(|existing| existing == id) {
                        self.subagent_order.push(id.clone());
                    }
                    let entry =
                        self.subagents
                            .entry(id.clone())
                            .or_insert_with(|| SubagentCardState {
                                id: id.clone(),
                                parent_session_id: parent_session_id.clone(),
                                mission: clean_mission.clone(),
                                policy: *policy,
                                status: None,
                                step: 0,
                                max_steps: *max_steps,
                                active_tool: None,
                                summary_line: Some("Starting…".to_string()),
                                summary: None,
                                started_at_ms: *started_at_ms,
                                elapsed_ms: 0,
                                logs: Vec::new(),
                                stop_requested: false,
                                task_preview: None,
                                task_count: 0,
                                awaiting_approval: false,
                            });
                    entry.mission = clean_mission;
                    entry.policy = *policy;
                    if *max_steps > 0 {
                        entry.max_steps = *max_steps;
                    }
                    if *started_at_ms > 0 {
                        entry.started_at_ms = *started_at_ms;
                    }
                    entry.push_log(SubagentLogEntry {
                        kind: SubagentLogKind::Status,
                        label: "Started".to_string(),
                        detail: Some(entry.mission.clone()),
                        is_err: false,
                    });
                    if self.active_session_id.as_ref() == Some(parent_session_id)
                        && !self
                            .inspector_pinned_closed_sessions
                            .contains(parent_session_id)
                    {
                        self.auto_surface_inspector_pending = true;
                    }
                }
                RuntimeEvent::SubagentProgress {
                    id,
                    parent_session_id,
                    step,
                    max_steps,
                    active_tool,
                    summary_line,
                    elapsed_ms,
                } => {
                    let entry = self.subagents.entry(id.clone()).or_insert_with(|| {
                        if !self.subagent_order.iter().any(|existing| existing == id) {
                            self.subagent_order.push(id.clone());
                        }
                        SubagentCardState {
                            id: id.clone(),
                            parent_session_id: parent_session_id.clone(),
                            mission: "Subagent task".to_string(),
                            policy: SubagentPolicyDto::ReadOnly,
                            status: None,
                            step: 0,
                            max_steps: *max_steps,
                            active_tool: None,
                            summary_line: None,
                            summary: None,
                            started_at_ms: 0,
                            elapsed_ms: 0,
                            logs: Vec::new(),
                            stop_requested: false,
                            task_preview: None,
                            task_count: 0,
                            awaiting_approval: false,
                        }
                    });
                    entry.step = entry.step.max(*step);
                    if *max_steps > 0 {
                        entry.max_steps = *max_steps;
                    }
                    entry.elapsed_ms = entry.elapsed_ms.max(*elapsed_ms);
                    entry.active_tool = active_tool.clone();
                    if let Some(line) = summary_line.as_ref().filter(|l| !l.trim().is_empty()) {
                        let clean = skarn_ai::strip_think_blocks(line);
                        if !clean.is_empty() {
                            entry.awaiting_approval =
                                clean.eq_ignore_ascii_case("waiting approval");
                            entry.summary_line = Some(clean);
                        }
                    }
                }
                RuntimeEvent::SubagentFinished {
                    id,
                    parent_session_id,
                    status,
                    steps_used,
                    max_steps,
                    elapsed_ms,
                    summary,
                } => {
                    let clean_summary = skarn_ai::strip_think_blocks(summary);
                    let entry = self.subagents.entry(id.clone()).or_insert_with(|| {
                        if !self.subagent_order.iter().any(|existing| existing == id) {
                            self.subagent_order.push(id.clone());
                        }
                        SubagentCardState {
                            id: id.clone(),
                            parent_session_id: parent_session_id.clone(),
                            mission: "Subagent task".to_string(),
                            policy: SubagentPolicyDto::ReadOnly,
                            status: None,
                            step: 0,
                            max_steps: *max_steps,
                            active_tool: None,
                            summary_line: None,
                            summary: None,
                            started_at_ms: 0,
                            elapsed_ms: 0,
                            logs: Vec::new(),
                            stop_requested: false,
                            task_preview: None,
                            task_count: 0,
                            awaiting_approval: false,
                        }
                    });
                    entry.status = Some(*status);
                    entry.stop_requested = false;
                    entry.awaiting_approval = false;
                    entry.active_tool = None;
                    if *steps_used > 0 {
                        entry.step = entry.step.max(*steps_used);
                    }
                    if *max_steps > 0 {
                        entry.max_steps = *max_steps;
                    }
                    entry.elapsed_ms = entry.elapsed_ms.max(*elapsed_ms);
                    if !clean_summary.is_empty() {
                        entry.summary_line = clean_summary
                            .lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty())
                            .map(str::to_string);
                        entry.summary = Some(clean_summary.clone());
                    }
                    entry.push_log(SubagentLogEntry {
                        kind: SubagentLogKind::Summary,
                        label: status.label().to_string(),
                        detail: (!clean_summary.is_empty()).then_some(clean_summary),
                        is_err: matches!(status, SubagentTerminalStatus::Failed),
                    });
                    let toast_mission = entry.mission.clone();
                    if !matches!(status, SubagentTerminalStatus::Completed)
                        && self.active_session_id.as_ref() == Some(parent_session_id)
                        && !self.window_focused
                    {
                        self.push_toast(
                            if matches!(status, SubagentTerminalStatus::Failed) {
                                ToastTone::Error
                            } else {
                                ToastTone::Warn
                            },
                            format!("Subagent {}", status.label().to_ascii_lowercase()),
                            Some(toast_mission),
                            None,
                            cx,
                        );
                    }
                }
                RuntimeEvent::SwarmPlanUpdated {
                    parent_session_id,
                    goal_title,
                    goal_line,
                    workers,
                } => {
                    if goal_title.is_some() || goal_line.is_some() {
                        self.swarm_goals.insert(
                            parent_session_id.clone(),
                            (goal_title.clone(), goal_line.clone()),
                        );
                    }
                    for meta in workers {
                        if let Some(entry) = self.subagents.get_mut(&meta.id) {
                            let clean_title = sanitize_mission_headline(&meta.title);
                            if !clean_title.is_empty() {
                                entry.mission = clean_title;
                            }
                            if meta.task_preview.is_some() {
                                entry.task_preview = meta.task_preview.clone();
                            }
                            if meta.task_count > 0 {
                                entry.task_count = meta.task_count;
                            }
                        }
                    }
                }
                RuntimeEvent::AgentPreferencesUpdated(prefs) => {
                    if !prefs.selected_model.trim().is_empty() {
                        self.selected_model_id = Some(prefs.selected_model.clone());
                    }
                }
            }
        }

        if terminal_only && !needs_bootstrap && !needs_snapshot {
            return true;
        }
        if delta_only && !needs_bootstrap && !needs_snapshot && !starts_new_message {
            if let Some(sid) = delta_session {
                self.pending_delta_session = Some(sid);
            }
            self.has_pending_stream_deltas = true;
            if turn_activity_seen {
                self.ensure_turn_timer(cx);
            }
            self.schedule_stream_flush(cx);
            return false;
        }

        // Urgent/non-delta event (or first delta of a new streaming message):
        // flush any coalesced deltas synchronously instead of dropping them.
        let had_pending_deltas = self.has_pending_stream_deltas || delta_session.is_some();
        self.stream_flush_scheduled = false;
        self.has_pending_stream_deltas = false;
        self._stream_flush_task = Task::ready(());
        self.pending_delta_session = None;
        self.last_delta_only_session_id = None;

        if needs_bootstrap {
            self.bootstrap = self.runtime.bootstrap();
            self.theme_variant = ThemeVariant::from_settings_key(&self.bootstrap.settings.theme);
            self.local_only = self.bootstrap.settings.local_only;
            self.sync_workspace_from_bootstrap();
        }
        if needs_snapshot {
            let prev_sid = self.active_session_id.clone();
            self.snapshot = self.runtime.agents_snapshot();
            self.active_session_id = self
                .snapshot
                .selected_session_id
                .clone()
                .or_else(|| self.active_session_id.clone())
                .filter(|sid| self.snapshot.sessions.iter().any(|s| &s.session_id == sid))
                .or_else(|| self.snapshot.sessions.first().map(|s| s.session_id.clone()));
            if self.active_session_id != prev_sid {
                self.clear_reply_state();
            }
            if let Some(active) = self.active_session() {
                if let Some(model_id) = &active.model_id {
                    self.selected_model_id = Some(model_id.clone());
                }
            } else if self.selected_model_id.is_none() {
                self.selected_model_id = self.bootstrap.active_model_id.clone();
            }
        }
        let _ = had_pending_deltas;
        self.projection.hydrate(&mut self.snapshot.sessions);
        self.prune_resolved_approvals();
        for (sid, completed_normally) in queue_actions {
            self.handle_turn_done_queue(&sid, completed_normally, cx);
        }
        let _ = self.sync_auto_open_task_list();
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
        if turn_activity_seen {
            self.ensure_turn_timer(cx);
        }
        true
    }

    /// Consume an approval/question ID from both the local snapshot and the
    /// local `AgentsProjection`, recording it in `resolved_approval_ids` so no
    /// racing snapshot or streaming hydration can resurrect it.
    fn mark_approval_resolved(&mut self, approval_id: &ApprovalId) {
        self.resolved_approval_ids.insert(approval_id.clone());
        self.projection.consume_approval(approval_id);
        self.projection.consume_question(approval_id);
        for session in &mut self.snapshot.sessions {
            session
                .approvals
                .retain(|existing| &existing.approval_id != approval_id);
        }
    }

    /// Strip any approval/question whose ID has already been resolved locally.
    #[cfg(test)]
    pub(crate) fn pending_approvals_for_test(
        &self,
        session_id: &SessionId,
    ) -> Vec<ApprovalNeededDto> {
        self.projection.pending_approvals(session_id).to_vec()
    }

    fn prune_resolved_approvals(&mut self) {
        if self.resolved_approval_ids.is_empty() {
            return;
        }
        for id in &self.resolved_approval_ids {
            self.projection.consume_approval(id);
            self.projection.consume_question(id);
        }
        for session in &mut self.snapshot.sessions {
            session
                .approvals
                .retain(|existing| !self.resolved_approval_ids.contains(&existing.approval_id));
        }
    }

    fn schedule_stream_flush(&mut self, cx: &mut Context<Self>) {
        if self.stream_flush_scheduled {
            return;
        }
        self.stream_flush_scheduled = true;
        self._stream_flush_task =
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(STREAM_COALESCE_MS))
                    .await;
                let _ = this.update(cx, |bridge, cx| {
                    bridge.stream_flush_scheduled = false;
                    bridge.flush_stream_deltas(cx);
                });
            });
    }

    pub fn flush_stream_deltas(&mut self, cx: &mut Context<Self>) {
        self.stream_flush_scheduled = false;
        let had_deltas = self.has_pending_stream_deltas || self.pending_delta_session.is_some();
        self.has_pending_stream_deltas = false;
        if !had_deltas {
            self.pending_delta_session = None;
            return;
        }
        self.projection.hydrate(&mut self.snapshot.sessions);
        self.prune_resolved_approvals();
        self.streaming_delta_seq = self.streaming_delta_seq.wrapping_add(1);
        self.last_delta_only_session_id = self.pending_delta_session.take();
        crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::StreamFlush);
        cx.notify();
    }

    /// Refresh cached execution-plane and directory-existence snapshots.
    /// Never call from `render()` or `cx.observe()`.
    ///
    /// Note: `cached_api_key_status` is intentionally NOT refreshed here because
    /// `runtime.api_key_status()` queries the OS keyring (D-Bus Secret Service on
    /// Linux), which can block the GPUI UI thread for seconds. Use
    /// [`Self::refresh_api_key_status_async`] after startup or key mutations.
    pub fn refresh_runtime_caches(&mut self) {
        self.cached_planes = self.runtime.available_planes();
        self.cached_dir_exists.borrow_mut().clear();
    }

    /// Refresh `cached_api_key_status` off the GPUI UI thread.
    ///
    /// Deduplicates in-flight calls so a slow/locked D-Bus Secret Service prompt
    /// never piles up worker threads, and uses a generation counter so a stale
    /// response can never overwrite a newer post-mutation refresh.
    pub fn refresh_api_key_status_async(&mut self, cx: &mut Context<Self>) {
        self.api_key_status_refresh_gen = self.api_key_status_refresh_gen.wrapping_add(1);
        if self.api_key_status_in_flight {
            self.api_key_status_needs_recheck = true;
            return;
        }
        self.api_key_status_in_flight = true;
        self.api_key_status_needs_recheck = false;
        let gen = self.api_key_status_refresh_gen;
        let runtime = Arc::clone(&self.runtime);
        self._api_key_status_task =
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let status = cx
                    .background_executor()
                    .spawn(async move { runtime.api_key_status() })
                    .await;
                let _ = this.update(cx, |bridge, cx| {
                    bridge.api_key_status_in_flight = false;
                    if bridge.api_key_status_refresh_gen == gen {
                        bridge.cached_api_key_status = status;
                        cx.notify();
                    }
                    if bridge.api_key_status_needs_recheck {
                        bridge.api_key_status_needs_recheck = false;
                        bridge.refresh_api_key_status_async(cx);
                    }
                });
            });
    }

    fn dir_exists_cached(&self, path: &str) -> bool {
        if let Some(&exists) = self.cached_dir_exists.borrow().get(path) {
            return exists;
        }
        let exists = Path::new(path).is_dir();
        let mut cache = self.cached_dir_exists.borrow_mut();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(path.to_string(), exists);
        exists
    }

    pub fn resync_from_runtime(&mut self) {
        self.refresh_runtime_caches();
        let prev_startup_mode = self.bootstrap.startup_mode;
        self.bootstrap = self.runtime.bootstrap();
        if self.bootstrap.startup_mode != prev_startup_mode {
            self.startup_surface = StartupSurface::from_startup_mode(
                self.bootstrap.startup_mode,
                &self.bootstrap.last_active_surface,
            );
        }
        self.turn_checkpoints = self.bootstrap.turn_checkpoints.clone();
        for (pid, snap) in &self.bootstrap.plane_usage {
            self.plane_usage.insert(pid.clone(), snap.clone());
        }
        let updates = self.bootstrap.plane_updates.clone();
        self.apply_plane_updates_metadata(&updates, None);
        self.plane_updates = updates;
        self.prune_opened_login_urls();
        self.plane_updates_checking = self
            .plane_updates
            .values()
            .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
        self.plane_installs = self.bootstrap.plane_installs.clone();
        self.sync_cached_planes_from_updates();
        self.theme_variant = ThemeVariant::from_settings_key(&self.bootstrap.settings.theme);
        self.local_only = self.bootstrap.settings.local_only;
        self.sync_workspace_from_bootstrap();
        self.snapshot = self.runtime.agents_snapshot();
        self.projection.hydrate(&mut self.snapshot.sessions);
        let prev_sid = self.active_session_id.clone();
        self.active_session_id = self
            .snapshot
            .selected_session_id
            .clone()
            .or_else(|| self.snapshot.sessions.first().map(|s| s.session_id.clone()));
        if self.active_session_id != prev_sid {
            self.clear_reply_state();
        }
        if let Some(active) = self.active_session() {
            if let Some(model_id) = &active.model_id {
                self.selected_model_id = Some(model_id.clone());
            }
        } else {
            self.selected_model_id = self.bootstrap.active_model_id.clone();
            if let Some(ref pid) = self.draft_plane_id {
                if !self.merged_plane(pid).is_some_and(|m| m.is_ready()) {
                    self.draft_plane_id = None;
                    self.draft_model_id = None;
                    self.draft_reasoning_effort = None;
                }
            } else {
                self.draft_plane_id = self
                    .persisted_last_execution_plane_id()
                    .filter(|pid| self.merged_plane(pid).is_some_and(|m| m.is_ready()));
            }
        }
        self.seed_task_auto_open_state();
        self.prune_resolved_approvals();
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
    }

    pub fn active_session(&self) -> Option<&AgentSessionLiveDto> {
        let sid = self.active_session_id.as_ref()?;
        self.snapshot.sessions.iter().find(|s| &s.session_id == sid)
    }

    /// Lightweight state digest for `SidebarView` observers so pure streaming delta flushes
    /// and 1s timer ticks never rebuild the session rail.
    pub fn sidebar_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.sidebar_open.hash(&mut h);
        (self.agents_sidebar_tab as u8).hash(&mut h);
        self.sidebar_search.hash(&mut h);
        self.active_session_id
            .as_ref()
            .map(SessionId::as_str)
            .hash(&mut h);
        self.unread_sessions.len().hash(&mut h);
        for sid in &self.unread_sessions {
            sid.as_str().hash(&mut h);
        }
        self.bootstrap.active_project_path.hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.bootstrap.workspace.display_name.hash(&mut h);
        self.snapshot.sessions.len().hash(&mut h);
        for s in &self.snapshot.sessions {
            s.session_id.as_str().hash(&mut h);
            s.title.hash(&mut h);
            s.updated_at.hash(&mut h);
            s.pinned.hash(&mut h);
            s.project_path.hash(&mut h);
            s.active_request_id.is_some().hash(&mut h);
            s.state
                .as_ref()
                .map(|st| std::mem::discriminant(&st.state))
                .hash(&mut h);
            s.approvals.len().hash(&mut h);
            s.last_error
                .as_ref()
                .map(|e| (&e.code, &e.message))
                .hash(&mut h);
        }
        self.bootstrap.agent_sessions.len().hash(&mut h);
        for s in &self.bootstrap.agent_sessions {
            s.session_id.as_str().hash(&mut h);
            s.title.hash(&mut h);
            s.updated_at.hash(&mut h);
            s.pinned.hash(&mut h);
            s.project_path.hash(&mut h);
            s.message_count.hash(&mut h);
            s.pending.is_some().hash(&mut h);
        }
        self.workflow_runs.len().hash(&mut h);
        for run in &self.workflow_runs {
            run.run_id.hash(&mut h);
            std::mem::discriminant(&run.status).hash(&mut h);
        }
        self.recent_workspaces.hash(&mut h);
        h.finish()
    }

    /// Lightweight state digest for `InspectorPaneView` observers so pure streaming delta
    /// flushes never rebuild the right inspector pane.
    pub fn inspector_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.inspector_open.hash(&mut h);
        self.inspector_overview_mode.hash(&mut h);
        self.overview_popover_open.hash(&mut h);
        (self.inspector_tab as u8).hash(&mut h);
        self.inspector_width_px.to_bits().hash(&mut h);
        self.inspector_expanded.hash(&mut h);
        self.inspector_resizing.hash(&mut h);
        self.active_session_id
            .as_ref()
            .map(SessionId::as_str)
            .hash(&mut h);
        self.file_preview_revision.hash(&mut h);
        self.file_preview
            .as_ref()
            .map(|fp| (&fp.rel_path, fp.mode as u8, fp.staged))
            .hash(&mut h);
        self.focused_subagent_id.hash(&mut h);
        self.active_swarm_goal().hash(&mut h);
        self.subagent_order.len().hash(&mut h);
        for id in &self.subagent_order {
            id.hash(&mut h);
            if let Some(sa) = self.subagents.get(id) {
                sa.status.map(|s| s.label()).hash(&mut h);
                sa.mission.hash(&mut h);
                sa.step.hash(&mut h);
                sa.max_steps.hash(&mut h);
                sa.active_tool.hash(&mut h);
                sa.summary_line.hash(&mut h);
                sa.task_count.hash(&mut h);
                sa.awaiting_approval.hash(&mut h);
                sa.stop_requested.hash(&mut h);
                sa.logs.len().hash(&mut h);
                (sa.elapsed_ms / 1000).hash(&mut h);
            }
        }
        self.active_terminal_id.hash(&mut h);
        self.terminals.len().hash(&mut h);
        for term in &self.terminals {
            term.terminal_id.hash(&mut h);
            term.exit_code.hash(&mut h);
        }
        self.git_op_in_flight.hash(&mut h);
        self.git_entries.len().hash(&mut h);
        for entry in &self.git_entries {
            entry.path.hash(&mut h);
            (entry.staged as u8).hash(&mut h);
            (entry.worktree as u8).hash(&mut h);
        }
        self.git_branch.hash(&mut h);
        self.is_active_turn_running().hash(&mut h);
        self.workflow_runs.len().hash(&mut h);
        for run in &self.workflow_runs {
            run.run_id.hash(&mut h);
            std::mem::discriminant(&run.status).hash(&mut h);
        }
        self.workflow_approvals.len().hash(&mut h);
        self.pending_decisions_count().hash(&mut h);
        self.decision_traces.len().hash(&mut h);
        self.scoped_grants.len().hash(&mut h);
        self.file_tree
            .root
            .as_ref()
            .map(|r| (&r.name, r.children.len()))
            .hash(&mut h);
        if let Some(session) = self.active_session() {
            std::mem::discriminant(&session.plan_phase).hash(&mut h);
            session.plan.as_ref().map(|p| p.steps.len()).hash(&mut h);
            session.todos.len().hash(&mut h);
            for todo in &session.todos {
                todo.id.hash(&mut h);
                todo.title.hash(&mut h);
                std::mem::discriminant(&todo.status).hash(&mut h);
            }
        }
        h.finish()
    }

    /// Lightweight state digest for `ComposerView` observers so pure streaming delta flushes
    /// and 1s timer ticks never rebuild the composer.
    pub fn composer_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.active_session_id
            .as_ref()
            .map(SessionId::as_str)
            .hash(&mut h);
        (self.work_mode as u8).hash(&mut h);
        std::mem::discriminant(&self.permission_mode).hash(&mut h);
        self.is_active_turn_running().hash(&mut h);
        if let Some((_, launch)) = self.active_session_launch_state() {
            1u8.hash(&mut h);
            launch.plane_id.as_str().hash(&mut h);
            launch.stage.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        self.rich_composer_enabled.hash(&mut h);
        self.local_only.hash(&mut h);
        self.effective_model_id().hash(&mut h);
        self.active_reasoning_effort().hash(&mut h);
        self.draft_plane_id
            .as_ref()
            .map(skarn_protocol::PlaneId::as_str)
            .hash(&mut h);
        self.draft_model_id.hash(&mut h);
        self.draft_reasoning_effort.hash(&mut h);
        self.bootstrap.settings.last_execution_plane.hash(&mut h);
        self.has_configured_provider().hash(&mut h);
        self.active_model_supports_vision().hash(&mut h);
        self.pending_composer_context.is_some().hash(&mut h);
        self.pending_composer_draft.is_some().hash(&mut h);
        self.pending_composer_focus.hash(&mut h);
        self.can_steer_active_turn().hash(&mut h);
        self.is_active_queue_paused().hash(&mut h);
        if let Some(reply) = self.active_reply_target() {
            1u8.hash(&mut h);
            reply.turn_id.hash(&mut h);
            reply.excerpt.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        if let Some(edit) = self.active_edit_target() {
            1u8.hash(&mut h);
            edit.session_id.as_str().hash(&mut h);
            edit.message_id.as_str().hash(&mut h);
            edit.original_text.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        self.pending_edit_load.is_some().hash(&mut h);
        self.bootstrap.active_provider_id.hash(&mut h);
        self.bootstrap.models.len().hash(&mut h);
        self.bootstrap.discovered_models.len().hash(&mut h);
        for base in &self.cached_planes {
            let m = self.build_merged_plane_view(base);
            let p = &m.descriptor;
            p.id.as_str().hash(&mut h);
            p.available.hash(&mut h);
            p.resolved_path.hash(&mut h);
            p.auth_state.hash(&mut h);
            p.account_label.hash(&mut h);
            p.models.len().hash(&mut h);
            p.slash_commands.len().hash(&mut h);
            for cmd in &p.slash_commands {
                cmd.name.hash(&mut h);
                cmd.description.hash(&mut h);
                cmd.input_hint.hash(&mut h);
            }
            m.models_refreshing.hash(&mut h);
            m.refresh_status.hash(&mut h);
            m.login_pending.hash(&mut h);
        }
        self.plane_installs.len().hash(&mut h);
        for (pid, st) in &self.plane_installs {
            pid.as_str().hash(&mut h);
            st.hash(&mut h);
        }
        self.bootstrap.available_skills.len().hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.is_active_workspace_trusted().hash(&mut h);
        if let Some(pending) = self.pending_untrusted_recovery.as_ref() {
            1u8.hash(&mut h);
            pending.reason.hash(&mut h);
            pending
                .requested_mode
                .as_ref()
                .map(std::mem::discriminant)
                .hash(&mut h);
            pending.workspace_key.hash(&mut h);
        } else {
            0u8.hash(&mut h);
        }
        self.dismissed_turn_error_for.hash(&mut h);
        self.relinked_missing_folder_sessions.len().hash(&mut h);
        match self.active_recovery_state() {
            None => 0u8.hash(&mut h),
            Some(ComposerRecoveryState::FolderMissing { path, session_id }) => {
                1u8.hash(&mut h);
                path.hash(&mut h);
                session_id.hash(&mut h);
            }
            Some(ComposerRecoveryState::WorkspaceUntrusted {
                reason,
                requested_mode,
            }) => {
                2u8.hash(&mut h);
                reason.hash(&mut h);
                requested_mode
                    .as_ref()
                    .map(std::mem::discriminant)
                    .hash(&mut h);
            }
            Some(ComposerRecoveryState::BranchDrifted {
                session_id,
                expected,
                current,
            }) => {
                3u8.hash(&mut h);
                session_id.hash(&mut h);
                expected.hash(&mut h);
                current.hash(&mut h);
            }
            Some(ComposerRecoveryState::TurnFailed {
                session_id,
                message,
                retry_message_id,
                retry_prompt,
            }) => {
                4u8.hash(&mut h);
                session_id.hash(&mut h);
                message.hash(&mut h);
                retry_message_id.hash(&mut h);
                retry_prompt.hash(&mut h);
            }
        }
        self.git_is_repo.hash(&mut h);
        self.git_branch.hash(&mut h);
        self.git_diff_stats.files.hash(&mut h);
        self.git_diff_stats.additions.hash(&mut h);
        self.git_diff_stats.deletions.hash(&mut h);
        self.inspector_open.hash(&mut h);
        (self.inspector_tab as u8).hash(&mut h);
        self.active_effective_workspace_root().hash(&mut h);
        let active_plane_id = self.active_session_plane().id;
        active_plane_id.as_str().hash(&mut h);
        self.plane_usage_refreshing
            .contains(&active_plane_id)
            .hash(&mut h);
        self.plane_usage_refreshing.len().hash(&mut h);
        let mut refreshing_xor = 0u64;
        for pid in &self.plane_usage_refreshing {
            let mut ph = std::collections::hash_map::DefaultHasher::new();
            pid.as_str().hash(&mut ph);
            refreshing_xor ^= ph.finish();
        }
        refreshing_xor.hash(&mut h);
        if let Some(usage) = self.plane_usage.get(&active_plane_id) {
            1u8.hash(&mut h);
            usage.status.hash(&mut h);
            usage.credits_label.hash(&mut h);
            usage.plan_label.hash(&mut h);
            usage.updated_at_epoch_secs.hash(&mut h);
            usage.note.hash(&mut h);
            usage.groups.len().hash(&mut h);
            for g in &usage.groups {
                g.name.hash(&mut h);
                g.windows.len().hash(&mut h);
                for w in &g.windows {
                    w.kind.hash(&mut h);
                    w.label.hash(&mut h);
                    w.remaining_percent.to_bits().hash(&mut h);
                    w.resets_at_epoch_secs.hash(&mut h);
                    w.status.hash(&mut h);
                }
            }
        } else {
            0u8.hash(&mut h);
        }
        self.plane_updates_checking.hash(&mut h);
        self.plane_updates.len().hash(&mut h);
        for (pid, info) in &self.plane_updates {
            pid.as_str().hash(&mut h);
            info.state.hash(&mut h);
            info.installed_version.hash(&mut h);
            info.latest_version.hash(&mut h);
            info.can_self_update.hash(&mut h);
            info.manual_command.hash(&mut h);
            info.message.hash(&mut h);
            info.auth_state.hash(&mut h);
            info.account_label.hash(&mut h);
            info.available_models.len().hash(&mut h);
            info.slash_commands.len().hash(&mut h);
            for cmd in &info.slash_commands {
                cmd.name.hash(&mut h);
                cmd.description.hash(&mut h);
                cmd.input_hint.hash(&mut h);
            }
            info.models_refreshing.hash(&mut h);
            info.last_refresh_status.hash(&mut h);
            self.is_plane_streaming(pid).hash(&mut h);
        }
        if let Some(sid) = self.active_session_id.as_ref() {
            if let Some(notes) = self.steering_notes.get(sid) {
                notes.len().hash(&mut h);
                for n in notes {
                    n.id.hash(&mut h);
                    n.has_reply().hash(&mut h);
                }
            }
            if let Some(queued) = self.queued_prompts.get(sid) {
                queued.len().hash(&mut h);
                for q in queued {
                    q.id.hash(&mut h);
                    q.text.hash(&mut h);
                    q.has_reply().hash(&mut h);
                    q.images.len().hash(&mut h);
                    q.snippets.len().hash(&mut h);
                }
            }
        }
        if let Some(session) = self.active_session() {
            session.plane_id.as_str().hash(&mut h);
            std::mem::discriminant(&session.workspace_isolation).hash(&mut h);
            session.worktree_branch.hash(&mut h);
            session.worktree_path.hash(&mut h);
            session.queue.len().hash(&mut h);
            session.approvals.len().hash(&mut h);
            session
                .last_error
                .as_ref()
                .map(|e| (&e.code, &e.message))
                .hash(&mut h);
            session.subagents.len().hash(&mut h);
            session.todos.len().hash(&mut h);
            for todo in &session.todos {
                todo.id.hash(&mut h);
                todo.title.hash(&mut h);
                std::mem::discriminant(&todo.status).hash(&mut h);
            }
            // Bucket context metrics so ring updates only when percentage or subagent count changes.
            let ctx = self.active_context_metrics();
            ctx.percent_rounded.hash(&mut h);
            ctx.subagent_count.hash(&mut h);
        }
        h.finish()
    }

    /// Lightweight state digest for `TitlebarView` observers so pure streaming delta flushes
    /// and 1s timer ticks never rebuild the custom titlebar.
    pub fn titlebar_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        (self.view_mode as u8).hash(&mut h);
        self.active_session_title().hash(&mut h);
        self.sidebar_open.hash(&mut h);
        self.inspector_open.hash(&mut h);
        self.inspector_overview_mode.hash(&mut h);
        self.overview_popover_open.hash(&mut h);
        (self.inspector_tab as u8).hash(&mut h);
        self.bottom_dock_open.hash(&mut h);
        self.window_focused.hash(&mut h);
        self.is_active_turn_running().hash(&mut h);
        self.running_subagents_count().hash(&mut h);
        self.git_entries.len().hash(&mut h);
        for entry in &self.git_entries {
            entry.path.hash(&mut h);
            (entry.staged as u8).hash(&mut h);
        }
        self.running_terminals_count().hash(&mut h);
        self.terminals.len().hash(&mut h);
        self.pending_decisions_count().hash(&mut h);
        self.running_workflows_count().hash(&mut h);
        self.subagent_order.len().hash(&mut h);
        for id in &self.subagent_order {
            id.hash(&mut h);
            if let Some(sa) = self.subagents.get(id) {
                sa.status.map(|s| s.label()).hash(&mut h);
                sa.awaiting_approval.hash(&mut h);
                sa.step.hash(&mut h);
            }
        }
        if let Some(session) = self.active_session() {
            session.todos.len().hash(&mut h);
            for todo in &session.todos {
                todo.id.hash(&mut h);
                std::mem::discriminant(&todo.status).hash(&mut h);
            }
        }
        self.workspace_badge_label().hash(&mut h);
        std::mem::discriminant(&self.update_status).hash(&mut h);
        h.finish()
    }

    /// Lightweight state digest for `AgentsWindow` observers so pure streaming delta flushes
    /// and 1s timer ticks only repaint `TranscriptView` instead of the full window chrome.
    pub fn agents_window_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.sidebar_open.hash(&mut h);
        self.inspector_open.hash(&mut h);
        self.inspector_overview_mode.hash(&mut h);
        self.overview_popover_open.hash(&mut h);
        self.inspector_width_px.to_bits().hash(&mut h);
        self.inspector_expanded.hash(&mut h);
        self.inspector_resizing.hash(&mut h);
        self.bottom_dock_open.hash(&mut h);
        self.pending_terminal_focus.hash(&mut h);
        (self.bottom_dock_tab as u8).hash(&mut h);
        self.bottom_dock_height_px.to_bits().hash(&mut h);
        self.settings_open.hash(&mut h);
        self.quick_open_visible.hash(&mut h);
        self.command_palette_open.hash(&mut h);
        self.lightbox_image.is_some().hash(&mut h);
        self.active_session_id
            .as_ref()
            .map(SessionId::as_str)
            .hash(&mut h);
        self.window_focused.hash(&mut h);
        self.is_scratch_mode().hash(&mut h);
        (self.work_mode as u8).hash(&mut h);
        let toasts = self.toasts.items();
        toasts.len().hash(&mut h);
        for toast in toasts {
            toast.id.hash(&mut h);
        }
        self.trust_banner_dismissed_for.hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.frame_timing_hud_visible.hash(&mut h);
        h.finish()
    }

    /// Lightweight per-view state digests eliminating unconditional `cx.observe(&bridge, ...)` storms.
    pub fn settings_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.settings_open.hash(&mut h);
        if self.settings_open || self.settings_focused_plane.is_some() {
            (self.settings_tab as u8).hash(&mut h);
            self.settings_focused_plane
                .as_ref()
                .map(|p| p.as_str())
                .hash(&mut h);
            self.local_only.hash(&mut h);
            self.sound_cues_enabled.hash(&mut h);
            self.rich_composer_enabled.hash(&mut h);
            self.auto_open_task_list.hash(&mut h);
            self.check_updates_on_startup.hash(&mut h);
            self.startup_surface.key().hash(&mut h);
            self.is_provider_connecting.hash(&mut h);
            self.provider_feedback.hash(&mut h);
            self.cached_api_key_status.connected.hash(&mut h);
            self.cached_api_key_status.has_key.hash(&mut h);
            self.cached_api_key_status.base_url.hash(&mut h);
            self.cached_api_key_status.key_hint.hash(&mut h);
            self.bootstrap.models.len().hash(&mut h);
            self.bootstrap.discovered_models.len().hash(&mut h);
            self.effective_model_id().hash(&mut h);
            self.bootstrap.workspace.root.hash(&mut h);
            self.is_active_workspace_trusted().hash(&mut h);
            std::mem::discriminant(&self.update_status).hash(&mut h);
            self.plane_updates_checking.hash(&mut h);
            self.plane_redetecting.hash(&mut h);
            self.plane_updates.len().hash(&mut h);
            for (pid, info) in &self.plane_updates {
                pid.as_str().hash(&mut h);
                info.state.hash(&mut h);
                info.installed_version.hash(&mut h);
                info.latest_version.hash(&mut h);
                info.message.hash(&mut h);
                info.auth_state.hash(&mut h);
                info.account_label.hash(&mut h);
                info.available_models.len().hash(&mut h);
                info.models_refreshing.hash(&mut h);
                info.last_refresh_status.hash(&mut h);
                match info.login_flow.as_ref() {
                    None | Some(skarn_protocol::PlaneLoginFlowState::Idle) => 0u8.hash(&mut h),
                    Some(skarn_protocol::PlaneLoginFlowState::Starting { message }) => {
                        1u8.hash(&mut h);
                        message.hash(&mut h);
                    }
                    Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode {
                        auth_url,
                        message,
                    }) => {
                        2u8.hash(&mut h);
                        auth_url.hash(&mut h);
                        message.hash(&mut h);
                    }
                    Some(skarn_protocol::PlaneLoginFlowState::Verifying { message }) => {
                        3u8.hash(&mut h);
                        message.hash(&mut h);
                    }
                    Some(skarn_protocol::PlaneLoginFlowState::Failed { message }) => {
                        4u8.hash(&mut h);
                        message.hash(&mut h);
                    }
                }
            }
            for p in &self.cached_planes {
                p.id.as_str().hash(&mut h);
                p.available.hash(&mut h);
                p.resolved_path.hash(&mut h);
                p.auth_state.hash(&mut h);
                p.account_label.hash(&mut h);
                p.models.len().hash(&mut h);
                self.plane_models_refreshing.contains(&p.id).hash(&mut h);
                self.plane_refresh_status.get(&p.id).hash(&mut h);
            }
            let pb = &self.bootstrap.settings.plane_binaries;
            pb.antigravity.hash(&mut h);
            pb.claude_agent.hash(&mut h);
            pb.codex.hash(&mut h);
            pb.gemini_cli.hash(&mut h);
            self.bootstrap.settings.plane_install_root.hash(&mut h);
            self.bootstrap
                .settings
                .default_plane_install_root
                .hash(&mut h);
            self.plane_installs.len().hash(&mut h);
            for (pid, st) in &self.plane_installs {
                pid.as_str().hash(&mut h);
                st.hash(&mut h);
            }
            self.plane_login_pending.len().hash(&mut h);
            for pid in &self.plane_login_pending {
                pid.as_str().hash(&mut h);
            }
        }
        h.finish()
    }

    pub fn decisions_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.local_only.hash(&mut h);
        self.scoped_grants.len().hash(&mut h);
        for g in &self.scoped_grants {
            std::mem::discriminant(&g.action_class).hash(&mut h);
            g.target_pattern.hash(&mut h);
            std::mem::discriminant(&g.decision).hash(&mut h);
            std::mem::discriminant(&g.max_risk).hash(&mut h);
        }
        self.decision_traces.len().hash(&mut h);
        if let Some(first) = self.decision_traces.first() {
            first.trace_id.hash(&mut h);
            std::mem::discriminant(&first.phase).hash(&mut h);
        }
        if let Some(last) = self.decision_traces.last() {
            last.trace_id.hash(&mut h);
            std::mem::discriminant(&last.phase).hash(&mut h);
        }
        self.pending_decisions_count().hash(&mut h);
        h.finish()
    }

    pub fn terminal_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.active_terminal_id.hash(&mut h);
        self.terminals.len().hash(&mut h);
        for tm in &self.terminals {
            tm.terminal_id.hash(&mut h);
            tm.title.hash(&mut h);
            tm.exit_code.hash(&mut h);
            tm.scroll_offset.hash(&mut h);
            tm.cols.hash(&mut h);
            tm.rows.hash(&mut h);
            tm.parser.screen().contents().hash(&mut h);
        }
        h.finish()
    }

    pub fn workflows_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.file_tree_revision.hash(&mut h);
        self.active_workflow_run_id.hash(&mut h);
        self.workflow_approvals.len().hash(&mut h);
        self.workflow_runs.len().hash(&mut h);
        for r in &self.workflow_runs {
            r.run_id.hash(&mut h);
            std::mem::discriminant(&r.status).hash(&mut h);
            r.steps.len().hash(&mut h);
            r.phases.len().hash(&mut h);
            r.reports.len().hash(&mut h);
            r.artifacts.len().hash(&mut h);
            r.tokens.hash(&mut h);
        }
        h.finish()
    }

    pub fn command_palette_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.command_palette_open.hash(&mut h);
        if self.command_palette_open {
            self.file_tree_revision.hash(&mut h);
            self.active_session_id
                .as_ref()
                .map(SessionId::as_str)
                .hash(&mut h);
            self.snapshot.sessions.len().hash(&mut h);
            self.bootstrap.models.len().hash(&mut h);
            self.effective_model_id().hash(&mut h);
        }
        h.finish()
    }

    pub fn explorer_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.file_tree_revision.hash(&mut h);
        self.bootstrap.workspace.root.hash(&mut h);
        self.git_entries.len().hash(&mut h);
        self.active_buffer_id
            .as_ref()
            .map(|b| b.as_str())
            .hash(&mut h);
        h.finish()
    }

    pub fn quick_open_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.quick_open_visible.hash(&mut h);
        if self.quick_open_visible {
            self.file_tree_revision.hash(&mut h);
            self.bootstrap.workspace.root.hash(&mut h);
        }
        h.finish()
    }

    pub fn file_preview_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.file_preview_revision.hash(&mut h);
        self.file_tree_revision.hash(&mut h);
        self.inspector_open.hash(&mut h);
        self.inspector_overview_mode.hash(&mut h);
        (self.inspector_tab as u8).hash(&mut h);
        self.settings_open.hash(&mut h);
        self.command_palette_open.hash(&mut h);
        self.quick_open_visible.hash(&mut h);
        self.overview_popover_open.hash(&mut h);
        self.file_preview
            .as_ref()
            .map(|fp| (&fp.rel_path, fp.mode as u8, fp.staged))
            .hash(&mut h);
        self.git_entries.len().hash(&mut h);
        h.finish()
    }

    pub fn git_pane_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.git_op_in_flight.hash(&mut h);
        self.git_branch.hash(&mut h);
        self.git_is_repo.hash(&mut h);
        self.git_feedback.hash(&mut h);
        self.git_entries.len().hash(&mut h);
        for e in &self.git_entries {
            e.path.hash(&mut h);
            (e.staged as u8).hash(&mut h);
            (e.worktree as u8).hash(&mut h);
        }
        h.finish()
    }

    pub fn code_editor_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.active_buffer_id
            .as_ref()
            .map(|b| b.as_str())
            .hash(&mut h);
        self.open_buffers.len().hash(&mut h);
        for buf in &self.open_buffers {
            buf.buffer_id.as_str().hash(&mut h);
            buf.version.hash(&mut h);
            buf.dirty.hash(&mut h);
        }
        self.diagnostics.len().hash(&mut h);
        h.finish()
    }

    pub fn editor_window_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.editor_left_sidebar_open.hash(&mut h);
        (self.editor_left_tab as u8).hash(&mut h);
        self.editor_right_dock_open.hash(&mut h);
        self.editor_left_width_px.to_bits().hash(&mut h);
        self.editor_right_width_px.to_bits().hash(&mut h);
        self.bottom_dock_open.hash(&mut h);
        (self.bottom_dock_tab as u8).hash(&mut h);
        self.bottom_dock_height_px.to_bits().hash(&mut h);
        self.quick_open_visible.hash(&mut h);
        self.command_palette_open.hash(&mut h);
        self.settings_open.hash(&mut h);
        self.live_browser_open.hash(&mut h);
        self.active_buffer_id
            .as_ref()
            .map(|b| b.as_str())
            .hash(&mut h);
        self.open_tabs.len().hash(&mut h);
        self.active_tab.hash(&mut h);
        self.last_error.hash(&mut h);
        self.toasts.items().len().hash(&mut h);
        for toast in self.toasts.items() {
            toast.id.hash(&mut h);
        }
        self.window_focused.hash(&mut h);
        h.finish()
    }

    pub fn live_browser_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.live_browser_open.hash(&mut h);
        h.finish()
    }

    pub fn question_card_observer_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.theme_variant.hash(&mut h);
        self.is_active_turn_running().hash(&mut h);
        h.finish()
    }

    pub fn has_pending_composer_context(&self) -> bool {
        self.pending_composer_context.is_some()
    }

    pub fn active_session_title(&self) -> String {
        self.active_session()
            .map(|s| {
                let t = s.title.trim();
                if t.is_empty() {
                    "New Session".to_string()
                } else {
                    t.to_string()
                }
            })
            .unwrap_or_else(|| "Skarn".to_string())
    }

    pub fn is_active_turn_running(&self) -> bool {
        self.active_session().is_some_and(|s| {
            s.active_request_id.is_some()
                || s.launch_state.is_some()
                || matches!(
                    s.state.as_ref().map(|st| st.state),
                    Some(AgentPhase::Thinking | AgentPhase::RunningTool)
                )
        })
    }

    pub fn project_groups(&self) -> Vec<ProjectGroupView> {
        build_project_groups(
            &self.snapshot.sessions,
            &self.bootstrap.agent_sessions,
            self.bootstrap.active_project_path.as_deref().or(self
                .bootstrap
                .workspace
                .root
                .as_deref()),
            Some(self.bootstrap.workspace.display_name.as_str()),
            &self.unread_sessions,
            now_unix_ms(),
        )
    }

    pub fn filtered_project_groups(&self) -> Vec<ProjectGroupView> {
        filter_project_groups(self.project_groups(), &self.sidebar_search)
    }

    pub fn theme(&self) -> StudioTheme {
        self.theme_variant.palette()
    }

    pub fn api_key_status(&self) -> ApiKeyStatusDto {
        self.cached_api_key_status.clone()
    }

    /// Returns `true` when the active execution plane is a non-native external
    /// coding plane (`Antigravity`, `Claude Agent`, `Codex`, `Gemini CLI`) that
    /// is installed and ready (not `AuthRequired` or `NotInstalled`).
    pub fn has_active_external_plane_ready(&self) -> bool {
        let plane = self.active_session_plane();
        !plane.id.is_native_skarn() && self.merged_plane(&plane.id).is_some_and(|m| m.is_ready())
    }

    pub fn has_configured_provider(&self) -> bool {
        self.has_active_external_plane_ready()
            || self.cached_api_key_status.connected
            || self.cached_api_key_status.has_key
            || !self.bootstrap.models.is_empty()
            || !self.bootstrap.discovered_models.is_empty()
    }

    pub fn available_skills(&self) -> Vec<SkillSourceDto> {
        self.bootstrap.available_skills.clone()
    }

    pub fn search_mentions(&self, query: &str, limit: Option<u32>) -> Vec<MentionCandidateDto> {
        let env = self.envelope(
            FrontendCommand::SearchMentions {
                query: query.to_string(),
                limit,
            },
            self.active_session_id.clone(),
        );
        match self.runtime.dispatch_result(env) {
            Ok(CommandResultDto::Mentions(res)) => res.items,
            _ => Vec::new(),
        }
    }

    pub fn available_models(&self) -> Vec<ModelDto> {
        if !self.bootstrap.models.is_empty() {
            self.bootstrap.models.clone()
        } else {
            self.bootstrap.discovered_models.clone()
        }
    }

    pub fn active_provider_id(&self) -> Option<String> {
        self.bootstrap
            .active_provider_id
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
    }

    /// Infer the canonical BYOK provider id from the connected gateway base URL
    /// (extending `skarn_ai::infer_provider_id` with NVIDIA NIM & Google Gemini).
    pub fn inferred_gateway_provider_id(&self) -> String {
        let raw_base_url = self.cached_api_key_status.base_url.as_str();
        let base_url = raw_base_url.to_ascii_lowercase();
        if base_url.contains("integrate.api.nvidia.com") || base_url.contains("nvidia.com") {
            return "nvidia".to_string();
        }
        if base_url.contains("generativelanguage.googleapis.com") {
            return "google".to_string();
        }
        if base_url.contains("openrouter.ai") {
            return "openrouter".to_string();
        }
        if base_url.contains("api.groq.com") {
            return "groq".to_string();
        }
        if base_url.contains("api.x.ai") {
            return "xai".to_string();
        }
        if base_url.contains("api.cohere.") {
            return "cohere".to_string();
        }
        if base_url.contains("api.perplexity.ai") {
            return "perplexity".to_string();
        }
        if base_url.contains("api.mistral.ai") {
            return "mistral".to_string();
        }
        if let Some(pid) = self.active_provider_id() {
            if pid != "custom" {
                return pid;
            }
        }
        skarn_ai::infer_provider_id(raw_base_url).to_string()
    }

    fn models_slice(&self) -> &[ModelDto] {
        if !self.bootstrap.models.is_empty() {
            &self.bootstrap.models
        } else {
            &self.bootstrap.discovered_models
        }
    }

    pub fn active_model_ref(&self) -> Option<&ModelDto> {
        if !self.active_session_plane().id.is_native_skarn() {
            return None;
        }
        let id = self.effective_model_id()?;
        self.models_slice().iter().find(|m| m.id == id)
    }

    pub fn active_model(&self) -> Option<ModelDto> {
        self.active_model_ref().cloned()
    }

    /// True when the active model supports multimodal image inputs.
    /// Honors explicit provider metadata (`ModelDto::supports_vision`) when
    /// available and falls back to `skarn_ai::reasoning::infer_vision_support`.
    pub fn active_model_supports_vision(&self) -> bool {
        if let Some(model) = self.active_model_ref() {
            return model.supports_vision || skarn_ai::reasoning::infer_vision_support(&model.id);
        }
        self.effective_model_id()
            .is_some_and(|id| skarn_ai::reasoning::infer_vision_support(&id))
    }

    fn prev_plane_was_awaiting_auth(&self, pid: &skarn_protocol::PlaneId) -> bool {
        if self.plane_auth_required.contains(pid)
            || self.plane_login_pending.contains(pid)
            || self.plane_awaiting_first_auth_notice.contains(pid)
        {
            return true;
        }
        if let Some(prev) = self.plane_updates.get(pid) {
            if prev.auth_state == skarn_protocol::PlaneAuthState::AuthRequired {
                return true;
            }
            if matches!(
                prev.login_flow.as_ref(),
                Some(skarn_protocol::PlaneLoginFlowState::Starting { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::Verifying { .. })
            ) {
                return true;
            }
        }
        false
    }

    fn cancel_plane_refresh_notice_timer(&mut self, pid: &skarn_protocol::PlaneId) {
        self.next_plane_refresh_notice_gen = self.next_plane_refresh_notice_gen.wrapping_add(1);
        self.plane_refresh_notice_gen
            .insert(pid.clone(), self.next_plane_refresh_notice_gen);
        self.plane_refresh_notice_tasks.remove(pid);
    }

    fn schedule_plane_refresh_notice_clear(
        &mut self,
        pid: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) {
        self.next_plane_refresh_notice_gen = self.next_plane_refresh_notice_gen.wrapping_add(1);
        let generation = self.next_plane_refresh_notice_gen;
        self.plane_refresh_notice_gen
            .insert(pid.clone(), generation);
        let pid_for_task = pid.clone();
        let task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(PLANE_REFRESH_SUCCESS_TTL)
                .await;
            let _ = this.update(cx, |bridge, cx| {
                if bridge.plane_refresh_notice_gen.get(&pid_for_task).copied() != Some(generation) {
                    return;
                }
                bridge.plane_refresh_notice_gen.remove(&pid_for_task);
                bridge.plane_refresh_notice_tasks.remove(&pid_for_task);
                if bridge
                    .plane_refresh_status
                    .get(&pid_for_task)
                    .is_some_and(|s| is_transient_model_load_status(s))
                {
                    bridge.plane_refresh_status.remove(&pid_for_task);
                    cx.notify();
                }
            });
        });
        self.plane_refresh_notice_tasks.insert(pid, task);
    }

    fn apply_plane_updates_metadata(
        &mut self,
        updates: &BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>,
        mut cx: Option<&mut Context<Self>>,
    ) {
        self.plane_models_refreshing
            .retain(|pid| updates.contains_key(pid));
        self.plane_refresh_status
            .retain(|pid, _| updates.contains_key(pid));
        self.plane_refresh_notice_tasks
            .retain(|pid, _| updates.contains_key(pid));
        self.plane_refresh_notice_gen
            .retain(|pid, _| updates.contains_key(pid));
        for (pid, u) in updates {
            let was_awaiting_auth = self.prev_plane_was_awaiting_auth(pid);
            match u.auth_state {
                skarn_protocol::PlaneAuthState::AuthRequired => {
                    self.plane_auth_required.insert(pid.clone());
                    self.plane_awaiting_first_auth_notice.insert(pid.clone());
                }
                skarn_protocol::PlaneAuthState::Authenticated => {
                    self.plane_auth_required.remove(pid);
                    self.plane_login_pending.remove(pid);
                    if was_awaiting_auth {
                        self.plane_awaiting_first_auth_notice.insert(pid.clone());
                    }
                }
                _ => {}
            }
            if matches!(
                u.login_flow.as_ref(),
                Some(skarn_protocol::PlaneLoginFlowState::Starting { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::Verifying { .. })
            ) {
                self.plane_awaiting_first_auth_notice.insert(pid.clone());
            }
            if u.models_refreshing {
                self.plane_models_refreshing.insert(pid.clone());
                self.cancel_plane_refresh_notice_timer(pid);
                let status = u
                    .last_refresh_status
                    .clone()
                    .unwrap_or_else(|| "Refreshing…".to_owned());
                self.plane_refresh_status.insert(pid.clone(), status);
                continue;
            }
            self.plane_models_refreshing.remove(pid);
            match u.last_refresh_status {
                Some(ref msg) if is_transient_model_load_status(msg) => {
                    let same_active_timer = self.plane_refresh_notice_tasks.contains_key(pid)
                        && self.plane_refresh_status.get(pid).map(String::as_str)
                            == Some(msg.as_str());
                    if let Some(cx_ref) = cx.as_deref_mut() {
                        let manual = self.manual_model_refresh_pending.remove(pid);
                        let first_auth = u.auth_state
                            == skarn_protocol::PlaneAuthState::Authenticated
                            && self.plane_awaiting_first_auth_notice.remove(pid);
                        if manual || first_auth {
                            self.plane_refresh_status.insert(pid.clone(), msg.clone());
                            self.schedule_plane_refresh_notice_clear(pid.clone(), cx_ref);
                        } else if !same_active_timer {
                            self.cancel_plane_refresh_notice_timer(pid);
                            self.plane_refresh_status.remove(pid);
                        }
                    } else if !same_active_timer {
                        self.cancel_plane_refresh_notice_timer(pid);
                        self.plane_refresh_status.remove(pid);
                    }
                }
                Some(ref msg) => {
                    self.manual_model_refresh_pending.remove(pid);
                    if u.auth_state == skarn_protocol::PlaneAuthState::Authenticated {
                        self.plane_awaiting_first_auth_notice.remove(pid);
                    }
                    self.cancel_plane_refresh_notice_timer(pid);
                    self.plane_refresh_status.insert(pid.clone(), msg.clone());
                }
                None => {
                    self.cancel_plane_refresh_notice_timer(pid);
                    self.plane_refresh_status.remove(pid);
                }
            }
        }
    }

    fn build_merged_plane_view(&self, base: &skarn_protocol::PlaneDescriptor) -> MergedPlaneView {
        let pid = &base.id;
        let update_info = self.plane_updates.get(pid).cloned();
        let install_state = self.plane_installs.get(pid).cloned();
        let mut descriptor = base.clone();

        if let Some(skarn_protocol::PlaneInstallState::Installed { ref resolved_path }) =
            install_state
        {
            let trimmed = resolved_path.trim();
            if !trimmed.is_empty() {
                descriptor.available = true;
                descriptor.resolved_path = Some(trimmed.to_owned());
            }
        }

        let usage_auth_required = self
            .plane_usage
            .get(pid)
            .is_some_and(|u| u.status == skarn_protocol::PlaneUsageStatus::AuthRequired);

        // Precedence: live `plane_updates` auth_state (`Authenticated` / `AuthRequired`)
        // wins over stale `cached_planes` and stale `plane_usage`.
        descriptor.auth_state = if !descriptor.available {
            skarn_protocol::PlaneAuthState::NotInstalled
        } else if let Some(ref info) = update_info {
            match info.auth_state {
                skarn_protocol::PlaneAuthState::Authenticated => {
                    skarn_protocol::PlaneAuthState::Authenticated
                }
                skarn_protocol::PlaneAuthState::AuthRequired => {
                    skarn_protocol::PlaneAuthState::AuthRequired
                }
                skarn_protocol::PlaneAuthState::NotInstalled
                | skarn_protocol::PlaneAuthState::Unknown => {
                    if self.plane_auth_required.contains(pid) {
                        skarn_protocol::PlaneAuthState::AuthRequired
                    } else if descriptor.auth_state != skarn_protocol::PlaneAuthState::Unknown
                        && descriptor.auth_state != skarn_protocol::PlaneAuthState::NotInstalled
                    {
                        descriptor.auth_state
                    } else if info.auth_state == skarn_protocol::PlaneAuthState::Unknown
                        && usage_auth_required
                    {
                        skarn_protocol::PlaneAuthState::AuthRequired
                    } else {
                        skarn_protocol::PlaneAuthState::Unknown
                    }
                }
            }
        } else if self.plane_auth_required.contains(pid) {
            skarn_protocol::PlaneAuthState::AuthRequired
        } else if descriptor.auth_state != skarn_protocol::PlaneAuthState::Unknown {
            descriptor.auth_state
        } else if usage_auth_required {
            skarn_protocol::PlaneAuthState::AuthRequired
        } else {
            skarn_protocol::PlaneAuthState::Unknown
        };

        if matches!(
            descriptor.auth_state,
            skarn_protocol::PlaneAuthState::AuthRequired
                | skarn_protocol::PlaneAuthState::NotInstalled
        ) {
            descriptor.account_label = None;
            descriptor.models.clear();
            descriptor.slash_commands.clear();
        } else if let Some(ref info) = update_info {
            if let Some(ref label) = info.account_label {
                descriptor.account_label = Some(label.clone());
            }
            if !info.available_models.is_empty() {
                descriptor.models = info.available_models.clone();
            }
            if !info.slash_commands.is_empty() {
                descriptor.slash_commands = info.slash_commands.clone();
            }
        }

        let installed_version = update_info
            .as_ref()
            .and_then(|u| u.installed_version.clone());
        let latest_version = update_info.as_ref().and_then(|u| u.latest_version.clone());
        let update_state = update_info.as_ref().map(|u| u.state).unwrap_or_default();
        let can_self_update = update_info.as_ref().is_some_and(|u| u.can_self_update);
        let manual_command = update_info.as_ref().and_then(|u| u.manual_command.clone());
        let update_message = update_info.as_ref().and_then(|u| u.message.clone());
        let login_flow = update_info
            .as_ref()
            .and_then(|u| u.login_flow.clone())
            .unwrap_or_default();
        let login_pending = descriptor.auth_state != skarn_protocol::PlaneAuthState::Authenticated
            && self.plane_login_pending.contains(pid);
        let models_refreshing = self.plane_models_refreshing.contains(pid)
            || update_info.as_ref().is_some_and(|u| u.models_refreshing);
        let refresh_status = self.plane_refresh_status.get(pid).cloned();

        MergedPlaneView {
            descriptor,
            installed_version,
            latest_version,
            update_state,
            can_self_update,
            manual_command,
            update_message,
            update_info,
            install_state,
            login_flow,
            login_pending,
            models_refreshing,
            refresh_status,
        }
    }

    /// Synchronize `cached_planes`, `plane_auth_required`, and `plane_login_pending`
    /// with the latest `plane_updates` and `plane_installs` state.
    pub(crate) fn sync_cached_planes_from_updates(&mut self) {
        let merged: Vec<skarn_protocol::PlaneDescriptor> = self
            .cached_planes
            .iter()
            .map(|base| self.build_merged_plane_view(base).descriptor)
            .collect();
        for desc in &merged {
            match desc.auth_state {
                skarn_protocol::PlaneAuthState::Authenticated => {
                    self.plane_auth_required.remove(&desc.id);
                    self.plane_login_pending.remove(&desc.id);
                }
                skarn_protocol::PlaneAuthState::NotInstalled => {
                    self.plane_auth_required.remove(&desc.id);
                    self.plane_login_pending.remove(&desc.id);
                }
                skarn_protocol::PlaneAuthState::AuthRequired => {
                    self.plane_auth_required.insert(desc.id.clone());
                    self.plane_awaiting_first_auth_notice
                        .insert(desc.id.clone());
                }
                skarn_protocol::PlaneAuthState::Unknown => {}
            }
        }
        self.cached_planes = merged;
    }

    /// Canonical merged view of all execution planes registered on the runtime
    /// (`NativeSkarn` first, then sorted by plane id). Zero `%PATH%` scans.
    pub fn merged_planes(&self) -> Vec<MergedPlaneView> {
        self.cached_planes
            .iter()
            .map(|base| self.build_merged_plane_view(base))
            .collect()
    }

    /// Canonical merged view for a single execution plane. Zero `%PATH%` scans.
    pub fn merged_plane(&self, plane_id: &skarn_protocol::PlaneId) -> Option<MergedPlaneView> {
        self.cached_planes
            .iter()
            .find(|p| &p.id == plane_id)
            .map(|base| self.build_merged_plane_view(base))
    }

    /// Advertised native slash commands for the active session's execution plane
    /// (or the draft/persisted default plane when `active_session_id == None`).
    pub fn active_plane_slash_commands(&self) -> Vec<skarn_protocol::PlaneSlashCommand> {
        let plane = self.active_session_plane();
        if matches!(
            plane.auth_state,
            skarn_protocol::PlaneAuthState::AuthRequired
                | skarn_protocol::PlaneAuthState::NotInstalled
        ) {
            return Vec::new();
        }
        plane.slash_commands
    }

    /// Read-only list of execution planes registered on the runtime
    /// (`NativeSkarn` first, then sorted by plane id). Routes through
    /// `merged_planes()` so callers never observe stale `cached_planes`.
    pub fn available_planes(&self) -> Vec<skarn_protocol::PlaneDescriptor> {
        self.merged_planes()
            .into_iter()
            .map(|m| m.descriptor)
            .collect()
    }

    /// Zero-clone slice view of cached execution planes.
    pub fn available_planes_slice(&self) -> &[skarn_protocol::PlaneDescriptor] {
        &self.cached_planes
    }

    /// Read-only cached usage snapshot for `plane_id`.
    pub fn plane_usage(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> skarn_protocol::PlaneUsageSnapshotDto {
        self.plane_usage
            .get(plane_id)
            .cloned()
            .unwrap_or_else(|| self.runtime.plane_usage(plane_id))
    }

    /// Whether an explicit `RefreshPlaneUsage` request is currently in flight for `plane_id`.
    pub fn is_plane_usage_refreshing(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        self.plane_usage_refreshing.contains(plane_id)
    }

    /// Returns `true` when `plane_id` has no cached usage snapshot, lacks a
    /// timestamp, or is at least [`PLANE_USAGE_STALE_AFTER_SECS`] (60s) old.
    pub fn is_plane_usage_stale(
        &self,
        plane_id: &skarn_protocol::PlaneId,
        now_epoch_secs: i64,
    ) -> bool {
        match self.plane_usage.get(plane_id) {
            Some(snap) => match snap.updated_at_epoch_secs {
                Some(ts) => now_epoch_secs.saturating_sub(ts) >= PLANE_USAGE_STALE_AFTER_SECS,
                None => true,
            },
            None => true,
        }
    }

    /// Dispatch a non-blocking TTL-cached background usage refresh (`force = false`)
    /// when `plane_id` is an authenticated active-quota plane (`AntigravityAcp` or
    /// `CodexAppServer`), is not already refreshing, and its cached snapshot is
    /// missing or older than [`PLANE_USAGE_STALE_AFTER_SECS`].
    /// Returns `true` only when a refresh was dispatched.
    pub fn refresh_plane_usage_if_stale_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        now_epoch_secs: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.plane_usage_refreshing.contains(&plane_id) {
            return false;
        }
        let Some(merged) = self.merged_plane(&plane_id) else {
            return false;
        };
        let is_active_quota_plane = matches!(
            merged.descriptor.kind,
            skarn_protocol::PlaneKind::AntigravityAcp | skarn_protocol::PlaneKind::CodexAppServer
        );
        if !is_active_quota_plane || !merged.is_authenticated() {
            return false;
        }
        if !self.is_plane_usage_stale(&plane_id, now_epoch_secs) {
            return false;
        }
        self.plane_usage_refreshing.insert(plane_id.clone());
        if self
            .runtime
            .refresh_plane_usage_if_stale(&plane_id)
            .is_err()
        {
            self.plane_usage_refreshing.remove(&plane_id);
            return false;
        }
        cx.notify();
        true
    }

    /// Request an explicit usage refresh for `plane_id` (bypasses TTL cache).
    pub fn refresh_plane_usage_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        if self.plane_usage_refreshing.contains(&plane_id) {
            return Ok(());
        }
        self.plane_usage_refreshing.insert(plane_id.clone());
        let env = self.envelope(
            FrontendCommand::RefreshPlaneUsage {
                plane_id: plane_id.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_err() {
            self.plane_usage_refreshing.remove(&plane_id);
        }
        cx.notify();
        res.map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn set_plane_usage_for_test(
        &mut self,
        snapshot: skarn_protocol::PlaneUsageSnapshotDto,
        cx: &mut Context<Self>,
    ) {
        self.plane_usage_refreshing.remove(&snapshot.plane_id);
        match snapshot.status {
            skarn_protocol::PlaneUsageStatus::AuthRequired => {
                let already_authed = self
                    .plane_updates
                    .get(&snapshot.plane_id)
                    .is_some_and(|u| u.auth_state == skarn_protocol::PlaneAuthState::Authenticated);
                if !already_authed {
                    self.plane_auth_required.insert(snapshot.plane_id.clone());
                }
            }
            skarn_protocol::PlaneUsageStatus::Available => {
                self.plane_auth_required.remove(&snapshot.plane_id);
            }
            _ => {}
        }
        self.plane_usage.insert(snapshot.plane_id.clone(), snapshot);
        self.sync_cached_planes_from_updates();
        cx.notify();
    }

    /// Number of installed external planes currently reporting `UpdateAvailable`.
    pub fn plane_updates_available_count(&self) -> usize {
        self.plane_updates
            .values()
            .filter(|info| info.state == skarn_protocol::PlaneUpdateState::UpdateAvailable)
            .count()
    }

    /// Whether an external plane version check is currently running.
    pub fn is_plane_updates_checking(&self) -> bool {
        self.plane_updates_checking
    }

    /// Whether a local plane re-detection probe is currently running.
    pub fn is_plane_redetecting(&self) -> bool {
        self.plane_redetecting
    }

    /// Whether the canonical merged plane view reports native sign-in required for `plane_id`.
    pub fn is_plane_auth_required(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        if let Some(merged) = self.merged_plane(plane_id) {
            return merged.is_auth_required();
        }
        self.plane_updates
            .get(plane_id)
            .is_some_and(|u| u.auth_state == skarn_protocol::PlaneAuthState::AuthRequired)
    }

    /// Persisted per-plane binary path overrides from `settings.json`.
    pub fn plane_binary_overrides(&self) -> skarn_protocol::PlaneBinaryOverridesDto {
        self.bootstrap.settings.plane_binaries.clone()
    }

    /// Configured custom install root (`None` = Skarn's default `<app_data>/tools`).
    pub fn plane_install_root(&self) -> Option<&str> {
        self.bootstrap.settings.plane_install_root.as_deref()
    }

    /// Resolved default install root (`<app_data>/tools`).
    pub fn default_plane_install_root(&self) -> Option<&str> {
        self.bootstrap
            .settings
            .default_plane_install_root
            .as_deref()
    }

    /// Effective install root label shown in Settings → Providers.
    pub fn effective_plane_install_root(&self) -> Option<String> {
        self.plane_install_root()
            .or_else(|| self.default_plane_install_root())
            .map(str::to_owned)
    }

    /// Persist (or reset to default when `None`/empty) the custom Coding Planes install root.
    pub fn save_plane_install_root(
        &mut self,
        raw_root: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let cleaned = raw_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let patch_val = cleaned.clone().unwrap_or_default();
        let env = self.envelope(
            FrontendCommand::SettingsUpdate {
                patch: SettingsPatchDto {
                    plane_install_root: Some(patch_val),
                    ..Default::default()
                },
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.bootstrap.settings.plane_install_root = cleaned.clone();
            let toast_msg = match cleaned {
                Some(ref dir) => format!("New installs will target {dir}"),
                None => "Reset to Skarn default tools folder".to_owned(),
            };
            self.push_toast(
                ToastTone::Ok,
                "Install location updated",
                Some(toast_msg),
                None,
                cx,
            );
        } else if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not update install location",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Open the native OS directory picker via GPUI `cx.prompt_for_paths` to choose
    /// a custom Coding Planes install directory (e.g. `X:\skarn-tools`).
    pub fn prompt_select_plane_install_root(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select Coding Planes Install Folder".into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(path) = paths.into_iter().next() {
                    let clean = skarn_fs::display_path(&path);
                    let _ = this.update(cx, |bridge, cx| {
                        let _ = bridge.save_plane_install_root(Some(clean), cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Whether an explicit one-click install is currently running for `plane_id`.
    pub fn is_plane_installing(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        matches!(
            self.plane_installs.get(plane_id),
            Some(skarn_protocol::PlaneInstallState::Installing { .. })
        )
    }

    /// Whether an explicit one-click uninstall is currently running for `plane_id`.
    pub fn is_plane_uninstalling(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        matches!(
            self.plane_installs.get(plane_id),
            Some(skarn_protocol::PlaneInstallState::Uninstalling { .. })
        )
    }

    /// Whether a live auth/model refresh probe is currently in flight for `plane_id`.
    pub fn is_plane_models_refreshing(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        self.plane_models_refreshing.contains(plane_id)
    }

    /// Currently visible refresh status string for `plane_id`. Active
    /// `"Refreshing…"` and errors/warnings remain visible until resolved or
    /// retried; `"Loaded N model(s)"` success notices show transiently for
    /// [`PLANE_REFRESH_SUCCESS_TTL`] only on fresh sign-in or manual refresh.
    pub fn plane_refresh_status(&self, plane_id: &skarn_protocol::PlaneId) -> Option<&str> {
        self.plane_refresh_status.get(plane_id).map(String::as_str)
    }

    /// Compute the exact safe uninstall target label for the confirmation strip (called on click only).
    pub fn preview_plane_uninstall(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Result<String, String> {
        let resolved_exe = self
            .cached_planes
            .iter()
            .find(|p| &p.id == plane_id && p.available)
            .and_then(|p| p.resolved_path.as_deref())
            .map(PathBuf::from)
            .ok_or_else(|| "Plane binary is not currently installed.".to_owned())?;
        let custom_root = self.plane_install_root().map(PathBuf::from);
        let npm_path = skarn_runtime::cli_process::find_executable(&["npm"], &[]);
        skarn_runtime::plan_plane_uninstall(
            plane_id,
            &resolved_exe,
            custom_root.as_deref(),
            npm_path,
        )
        .map(|target| target.describe())
    }

    /// Dispatch an explicit confirmed CLI uninstall (allowed even in `local_only` mode).
    pub fn uninstall_plane_cli_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let env = self.envelope(
            FrontendCommand::UninstallPlaneCli {
                plane_id: plane_id.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.plane_login_pending.remove(&plane_id);
            self.opened_plane_login_urls.remove(&plane_id);
            self.plane_auth_required.remove(&plane_id);
            self.plane_models_refreshing.remove(&plane_id);
            self.plane_refresh_status.remove(&plane_id);
            self.manual_model_refresh_pending.remove(&plane_id);
            self.plane_awaiting_first_auth_notice.remove(&plane_id);
            self.cancel_plane_refresh_notice_timer(&plane_id);
            self.plane_refresh_notice_gen.remove(&plane_id);
        } else if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Uninstall unavailable",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Whether a one-click Terminal login flow was launched and awaits re-detection.
    pub fn is_plane_login_pending(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        self.plane_login_pending.contains(plane_id)
    }

    /// Current inline login flow state for `plane_id` (`Idle` when absent or `None`).
    pub fn plane_login_flow(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> skarn_protocol::PlaneLoginFlowState {
        self.plane_updates
            .get(plane_id)
            .and_then(|u| u.login_flow.clone())
            .unwrap_or_default()
    }

    fn prune_opened_login_urls(&mut self) {
        self.opened_plane_login_urls.retain(|pid, _| {
            matches!(
                self.plane_updates
                    .get(pid)
                    .and_then(|u| u.login_flow.as_ref()),
                Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::Verifying { .. })
            )
        });
    }

    /// Sync per-plane OAuth URL dedup state and open newly received `AwaitingCode`
    /// browser URLs once via GPUI's native `cx.open_url` (deferred).
    fn sync_plane_login_flows(
        &mut self,
        updates: &BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>,
        cx: &mut Context<Self>,
    ) {
        self.opened_plane_login_urls
            .retain(|pid, _| updates.contains_key(pid));
        for (pid, info) in updates {
            match info.login_flow.as_ref() {
                Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode { auth_url, .. })
                    if !auth_url.trim().is_empty() =>
                {
                    let already_opened = self
                        .opened_plane_login_urls
                        .get(pid)
                        .is_some_and(|prev| prev == auth_url);
                    if !already_opened {
                        let url = auth_url.clone();
                        self.opened_plane_login_urls
                            .insert(pid.clone(), url.clone());
                        if pid.as_str() == skarn_protocol::PlaneId::antigravity_acp().as_str() {
                            self.settings_focused_plane = Some(pid.clone());
                            self.settings_tab = SettingsTab::Providers;
                            self.settings_open = true;
                            #[cfg(test)]
                            self.login_url_open_history.push(url.clone());
                            cx.defer(move |cx| {
                                cx.open_url(&url);
                            });
                        }
                    }
                }
                Some(skarn_protocol::PlaneLoginFlowState::Verifying { .. }) => {
                    // Retain dedup entry until verification settles into Idle or Failed.
                }
                _ => {
                    // Reset dedup when returning to Idle, Starting, Failed, or None.
                    self.opened_plane_login_urls.remove(pid);
                }
            }
        }
    }

    /// Trigger an explicit user-clicked one-click CLI install for `plane_id`.
    pub fn install_plane_cli_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        target_dir: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let env = self.envelope(
            FrontendCommand::InstallPlaneCli {
                plane_id: plane_id.clone(),
                target_dir,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Install unavailable",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Trigger an explicit user-clicked CLI sign-in flow.
    /// Antigravity uses Skarn's inline piped OAuth flow (never switches to Terminal);
    /// other planes keep their existing Terminal handoff.
    pub fn login_plane_cli_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let is_antigravity =
            plane_id.as_str() == skarn_protocol::PlaneId::antigravity_acp().as_str();
        if is_antigravity {
            if matches!(
                self.plane_login_flow(&plane_id),
                skarn_protocol::PlaneLoginFlowState::Starting { .. }
                    | skarn_protocol::PlaneLoginFlowState::Verifying { .. }
            ) {
                return Ok(());
            }
            self.opened_plane_login_urls.remove(&plane_id);
            self.settings_focused_plane = Some(plane_id.clone());
        } else if self.plane_login_pending.contains(&plane_id) {
            self.push_toast(
                ToastTone::Info,
                "Sign-in already open in Terminal",
                Some("Finish signing in, then click Check login.".to_owned()),
                None,
                cx,
            );
            cx.notify();
            return Ok(());
        }
        let env = self.envelope(
            FrontendCommand::LoginPlaneCli {
                plane_id: plane_id.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.plane_awaiting_first_auth_notice.insert(plane_id);
        } else if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Sign-in unavailable",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Submit a user-pasted OAuth authorization code or redirect URL for a pending
    /// piped CLI login flow. NEVER logs, persists, or echoes `code`.
    pub fn submit_plane_login_code_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        code: String,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let trimmed = code.trim().to_owned();
        if trimmed.is_empty() {
            return Err(ProtocolErrorDto {
                code: "empty_login_code".to_owned(),
                message: "Paste the authorization code or redirect URL first.".to_owned(),
                retryable: true,
                ..Default::default()
            });
        }
        let env = self.envelope(
            FrontendCommand::SubmitPlaneLoginCode {
                plane_id,
                code: trimmed,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(ref err) = res {
            if err.code != "empty_login_code" {
                self.push_toast(
                    ToastTone::Error,
                    "Sign-in unavailable",
                    Some(err.message.clone()),
                    Some(SoundCue::Error),
                    cx,
                );
            }
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Cancel an active piped CLI login flow and reset URL dedup tracking.
    pub fn cancel_plane_login_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        self.opened_plane_login_urls.remove(&plane_id);
        self.plane_login_pending.remove(&plane_id);
        let env = self.envelope(FrontendCommand::CancelPlaneLogin { plane_id }, None);
        let res = self.runtime.dispatch_result(env);
        if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not cancel sign-in",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Persist (or clear when `None`/empty) a binary path override for `plane_id`.
    pub fn save_plane_binary_override(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        raw_path: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let next = self
            .bootstrap
            .settings
            .plane_binaries
            .clone()
            .with_plane_override(&plane_id, raw_path);
        let env = self.envelope(
            FrontendCommand::SettingsUpdate {
                patch: SettingsPatchDto {
                    plane_binaries: Some(next.clone()),
                    ..Default::default()
                },
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.bootstrap.settings.plane_binaries = next;
            self.plane_auth_required.remove(&plane_id);
            self.plane_redetecting = true;
            let _ = self.plane_updates.remove(&plane_id);
            self.cached_planes = self.runtime.available_planes();
            self.sync_cached_planes_from_updates();
            self.push_toast(ToastTone::Ok, "Binary path updated", None, None, cx);
        } else if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not save binary path",
                Some(err.message.clone()),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Re-run local plane availability and CLI `--version` probes (zero network calls).
    pub fn redetect_planes_with_cx(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        if self.plane_redetecting {
            return Ok(());
        }
        self.plane_redetecting = true;
        self.plane_auth_required.clear();
        self.plane_login_pending.clear();
        let env = self.envelope(FrontendCommand::RedetectPlanes, None);
        let res = self.runtime.dispatch_result(env);
        if res.is_err() {
            self.plane_redetecting = false;
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Whether any session currently has an active streaming turn on `plane_id`.
    pub fn is_plane_streaming(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        self.snapshot
            .sessions
            .iter()
            .any(|s| s.active_request_id.is_some() && &s.plane_id == plane_id)
    }

    /// Trigger a manual, non-blocking version check for installed external planes.
    pub fn check_plane_updates_with_cx(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        if self.plane_updates_checking {
            return Ok(());
        }
        if self.local_only {
            return Ok(());
        }
        self.plane_updates_checking = true;
        let env = self.envelope(FrontendCommand::CheckPlaneUpdates, None);
        let res = self.runtime.dispatch_result(env);
        if res.is_err() {
            self.plane_updates_checking = false;
        }
        cx.notify();
        res.map(|_| ())
    }

    /// Dispatch an explicit user-clicked CLI upgrade for `plane_id`.
    pub fn update_plane_cli_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let env = self.envelope(FrontendCommand::UpdatePlaneCli { plane_id }, None);
        let res = self.runtime.dispatch_result(env);
        cx.notify();
        res.map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn set_plane_updates_for_test(
        &mut self,
        updates: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>,
        cx: &mut Context<Self>,
    ) {
        self.plane_updates_checking = updates
            .values()
            .any(|u| u.state == skarn_protocol::PlaneUpdateState::Checking);
        self.apply_plane_updates_metadata(&updates, Some(cx));
        self.sync_plane_login_flows(&updates, cx);
        self.plane_updates = updates;
        self.sync_cached_planes_from_updates();
        cx.notify();
    }

    fn begin_manual_model_refresh(&mut self, pid: &skarn_protocol::PlaneId) {
        self.cancel_plane_refresh_notice_timer(pid);
        self.manual_model_refresh_pending.insert(pid.clone());
        self.plane_models_refreshing.insert(pid.clone());
        self.plane_refresh_status
            .insert(pid.clone(), "Refreshing…".to_owned());
    }

    #[cfg(test)]
    pub(crate) fn mark_manual_model_refresh_for_test(&mut self, pid: skarn_protocol::PlaneId) {
        self.begin_manual_model_refresh(&pid);
    }

    /// Re-query live auth status and models for a single plane (or all planes when `None`)
    /// off the UI thread. Deduplicates duplicate clicks while already in flight.
    pub fn refresh_plane_models_with_cx(
        &mut self,
        plane_id: Option<skarn_protocol::PlaneId>,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let mut marked: Vec<skarn_protocol::PlaneId> = Vec::new();
        if let Some(ref pid) = plane_id {
            if self.plane_models_refreshing.contains(pid) {
                return Ok(());
            }
            self.begin_manual_model_refresh(pid);
            marked.push(pid.clone());
        } else {
            let candidates: Vec<skarn_protocol::PlaneId> = self
                .cached_planes
                .iter()
                .filter(|p| !p.id.is_native_skarn() && p.available)
                .map(|p| p.id.clone())
                .collect();
            for pid in candidates {
                if !self.plane_models_refreshing.contains(&pid) {
                    self.begin_manual_model_refresh(&pid);
                    marked.push(pid);
                }
            }
        }
        let env = self.envelope(FrontendCommand::RefreshPlaneModels { plane_id }, None);
        let res = self.runtime.dispatch_result(env);
        if let Err(ref err) = res {
            for pid in marked {
                self.manual_model_refresh_pending.remove(&pid);
                self.plane_models_refreshing.remove(&pid);
                self.plane_refresh_status
                    .insert(pid, format!("Refresh failed: {}", err.message));
            }
        }
        cx.notify();
        res.map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn set_cached_planes_for_test(
        &mut self,
        planes: Vec<skarn_protocol::PlaneDescriptor>,
        cx: &mut Context<Self>,
    ) {
        self.cached_planes = planes;
        self.sync_cached_planes_from_updates();
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_plane_installs_for_test(
        &mut self,
        installs: BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneInstallState>,
        cx: &mut Context<Self>,
    ) {
        self.plane_installs = installs;
        self.sync_cached_planes_from_updates();
        cx.notify();
    }

    fn persisted_last_execution_plane_id(&self) -> Option<skarn_protocol::PlaneId> {
        let raw = self
            .bootstrap
            .settings
            .last_execution_plane
            .as_deref()?
            .trim();
        if raw.is_empty() {
            return None;
        }
        skarn_protocol::PlaneId::new(raw).ok()
    }

    fn resolved_draft_plane(&self) -> skarn_protocol::PlaneDescriptor {
        let candidate = self
            .draft_plane_id
            .clone()
            .or_else(|| self.persisted_last_execution_plane_id());
        if let Some(pid) = candidate {
            if let Some(merged) = self.merged_plane(&pid) {
                if merged.is_ready() {
                    return merged.descriptor;
                }
            }
        }
        self.merged_plane(&skarn_protocol::PlaneId::native_skarn())
            .map(|m| m.descriptor)
            .unwrap_or_else(skarn_protocol::PlaneDescriptor::native_skarn)
    }

    fn persist_last_execution_plane(&mut self, plane_id: &skarn_protocol::PlaneId) {
        let value = plane_id.as_str().to_owned();
        let env = self.envelope(
            FrontendCommand::SettingsUpdate {
                patch: SettingsPatchDto {
                    last_execution_plane: Some(value.clone()),
                    ..Default::default()
                },
            },
            None,
        );
        if self.runtime.dispatch_result(env).is_ok() {
            self.bootstrap.settings.last_execution_plane = Some(value);
        }
    }

    fn validate_plane_selectable(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Result<MergedPlaneView, ProtocolErrorDto> {
        let Some(merged) = self.merged_plane(plane_id) else {
            return Err(ProtocolErrorDto::new(
                "plane_not_found",
                "Execution plane is not registered.",
                false,
            ));
        };
        if !merged.is_installed() {
            return Err(ProtocolErrorDto::new(
                "plane_unavailable",
                "Install this execution plane before selecting it.",
                false,
            ));
        }
        if merged.is_auth_required() {
            return Err(ProtocolErrorDto::new(
                "plane_auth_required",
                "Sign in to this execution plane before selecting it.",
                false,
            ));
        }
        Ok(merged)
    }

    /// Read-only descriptor for the active session's execution plane (or the
    /// draft/persisted default plane when `active_session_id == None`), falling
    /// back cleanly to `NativeSkarn` if uninstalled or `AuthRequired`.
    pub fn active_session_plane(&self) -> skarn_protocol::PlaneDescriptor {
        let Some(session_id) = self.active_session_id.as_ref() else {
            return self.resolved_draft_plane();
        };
        if let Some(session) = self
            .snapshot
            .sessions
            .iter()
            .find(|s| &s.session_id == session_id)
        {
            if let Some(found) = self
                .merged_plane(&session.plane_id)
                .map(|m| m.descriptor)
                .filter(|p| p.available)
            {
                return found;
            }
            return skarn_protocol::PlaneDescriptor::native_skarn();
        }
        self.merged_plane(&skarn_protocol::PlaneId::native_skarn())
            .map(|m| m.descriptor)
            .unwrap_or_else(skarn_protocol::PlaneDescriptor::native_skarn)
    }

    /// Return the active session's resolved plane descriptor and active cold-start
    /// launch state, if currently launching. Reads from `cached_planes`.
    pub fn active_session_launch_state(
        &self,
    ) -> Option<(
        skarn_protocol::PlaneDescriptor,
        skarn_protocol::PlaneLaunchStateDto,
    )> {
        let session = self.active_session()?;
        let launch = session.launch_state.clone()?;
        let plane = self
            .cached_planes
            .iter()
            .find(|p| p.id == launch.plane_id)
            .cloned()
            .unwrap_or_else(skarn_protocol::PlaneDescriptor::native_skarn);
        Some((plane, launch))
    }

    /// Check whether `model_id` belongs to `plane`'s catalog/aliases so a stale
    /// cross-plane model (e.g. Gemini after switching to Claude) is never shown
    /// or dispatched.
    pub fn is_model_valid_for_plane(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: &str,
    ) -> bool {
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        if plane.id.is_native_skarn() {
            let catalog = self.available_models();
            return catalog.is_empty() || catalog.iter().any(|m| m.id == trimmed);
        }
        if !plane.models.is_empty() {
            return plane.models.iter().any(|m| m.id == trimmed);
        }
        let aliases = skarn_runtime::evergreen_plane_model_aliases(&plane.id);
        if !aliases.is_empty() {
            return aliases.iter().any(|m| m.id == trimmed);
        }
        // No live catalog or static aliases yet: block obvious cross-plane IDs.
        let lower = trimmed.to_ascii_lowercase();
        let leaf = lower.rsplit_once('/').map(|(_, l)| l).unwrap_or(&lower);
        match plane.kind {
            skarn_protocol::PlaneKind::ClaudeAgentCli => {
                leaf.starts_with("claude")
                    || matches!(
                        leaf,
                        "sonnet" | "opus" | "haiku" | "fable" | "opusplan" | "best"
                    )
            }
            skarn_protocol::PlaneKind::CodexAppServer => {
                leaf.starts_with("gpt")
                    || leaf.starts_with("codex")
                    || leaf.starts_with("o1")
                    || leaf.starts_with("o3")
                    || leaf.starts_with("o4")
                    || leaf.starts_with("o5")
                    || leaf.starts_with("computer-use")
            }
            skarn_protocol::PlaneKind::GeminiCliAcp => leaf.starts_with("gemini"),
            skarn_protocol::PlaneKind::AntigravityAcp => {
                leaf.starts_with("gemini") || leaf.starts_with("claude")
            }
            skarn_protocol::PlaneKind::NativeSkarn | _ => true,
        }
    }

    /// Reconcile the active `model_id` for `plane` with priority:
    /// 1. `current` if valid for `plane`
    /// 2. `last_model_by_plane[plane.id]` if valid for `plane`
    /// 3. `plane`'s first discovered model or evergreen alias
    /// 4. For `NativeSkarn`: `selected_model_id` -> `bootstrap.active_model_id` -> first BYOK model.
    pub fn reconcile_model_for_plane(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        current: Option<&str>,
    ) -> Option<String> {
        if let Some(cur) = current {
            if self.is_model_valid_for_plane(plane, cur) {
                return Some(cur.to_string());
            }
        }
        if let Some(last) = self.last_model_by_plane.get(&plane.id) {
            if self.is_model_valid_for_plane(plane, last) {
                return Some(last.clone());
            }
        }
        if plane.id.is_native_skarn() {
            return self
                .selected_model_id
                .clone()
                .filter(|id| self.is_model_valid_for_plane(plane, id))
                .or_else(|| {
                    self.bootstrap
                        .active_model_id
                        .clone()
                        .filter(|id| self.is_model_valid_for_plane(plane, id))
                })
                .or_else(|| self.available_models().first().map(|m| m.id.clone()));
        }
        if let Some(first_live) = plane.models.first() {
            return Some(first_live.id.clone());
        }
        skarn_runtime::evergreen_plane_model_aliases(&plane.id)
            .into_iter()
            .next()
            .map(|m| m.id)
    }

    /// Assign the active session's execution plane (or update & persist the
    /// draft default plane when `active_session_id == None` with zero ghost
    /// sessions and zero error toasts). Immediately reconciles `model_id`
    /// against the target plane's catalog.
    pub fn set_session_plane(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
    ) -> Result<(), ProtocolErrorDto> {
        let prev_plane = self.active_session_plane();
        let prev_model = self.effective_model_id();
        if let Some(ref m) = prev_model {
            if self.is_model_valid_for_plane(&prev_plane, m) {
                self.last_model_by_plane
                    .insert(prev_plane.id.clone(), m.clone());
            }
        }

        let Some(session_id) = self.active_session_id.clone() else {
            let merged = self.validate_plane_selectable(&plane_id)?;
            let changed_plane = prev_plane.id != plane_id;
            if let Some(ref m) = prev_model {
                if let Some(eff) = self.draft_reasoning_effort.as_deref() {
                    let prev_cap = self.reasoning_capability_for_plane_model(&prev_plane, Some(m));
                    if let Some(valid) = resolve_effective_reasoning_effort(Some(eff), &prev_cap) {
                        self.last_effort_by_plane_model
                            .insert((prev_plane.id.clone(), m.to_ascii_lowercase()), valid);
                    }
                }
            }
            self.draft_plane_id = Some(plane_id.clone());
            if changed_plane {
                let next_model = self.reconcile_model_for_plane(&merged.descriptor, None);
                self.draft_reasoning_effort = self.reconcile_reasoning_effort_for_plane_model(
                    &merged.descriptor,
                    next_model.as_deref(),
                );
                self.draft_model_id = next_model;
            }
            self.last_error = None;
            self.persist_last_execution_plane(&plane_id);
            return Ok(());
        };
        if let Some(ref m) = prev_model {
            if let Some(eff) = self
                .active_session()
                .and_then(|s| s.reasoning_effort.as_deref())
            {
                let prev_cap = self.reasoning_capability_for_plane_model(&prev_plane, Some(m));
                if let Some(valid) = resolve_effective_reasoning_effort(Some(eff), &prev_cap) {
                    self.last_effort_by_plane_model
                        .insert((prev_plane.id.clone(), m.to_ascii_lowercase()), valid);
                }
            }
        }
        let env = self.envelope(
            FrontendCommand::SetSessionPlane {
                session_id: session_id.clone(),
                plane_id: plane_id.clone(),
            },
            Some(session_id.clone()),
        );
        self.runtime.dispatch_result(env)?;
        if let Some(merged) = self.merged_plane(&plane_id) {
            let next_model = self.reconcile_model_for_plane(&merged.descriptor, None);
            if !plane_id.is_native_skarn() {
                let _ = self
                    .runtime
                    .set_session_model_only(&session_id, next_model.as_deref());
                if let Some(ref m) = next_model {
                    self.last_model_by_plane.insert(plane_id.clone(), m.clone());
                }
            }
            let next_effort = self.reconcile_reasoning_effort_for_plane_model(
                &merged.descriptor,
                next_model.as_deref(),
            );
            self.dispatch_session_reasoning_effort(&session_id, next_effort);
        }
        self.resync_from_runtime();
        Ok(())
    }

    /// Assign the active session's execution plane and notify GPUI observers.
    pub fn set_session_plane_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let res = self.set_session_plane(plane_id);
        if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Warn,
                "Could not switch execution plane",
                Some(err.message.clone()),
                None,
                cx,
            );
        }
        cx.notify();
        res
    }

    /// Read-only: whether the active session runs inside a Skarn-managed Git worktree.
    pub fn active_session_is_worktree(&self) -> bool {
        self.active_session().is_some_and(|s| {
            s.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree
                && s.worktree_path
                    .as_deref()
                    .is_some_and(|p| !p.trim().is_empty())
        })
    }

    /// Read-only: checked-out branch of the active session's managed worktree, if any.
    pub fn active_session_worktree_branch(&self) -> Option<&str> {
        let session = self.active_session()?;
        if session.workspace_isolation != skarn_protocol::WorkspaceIsolation::Worktree {
            return None;
        }
        session
            .worktree_branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
    }

    /// Read-only: effective workspace root for the active session (linked
    /// worktree root when isolated, otherwise the open workspace root).
    pub fn active_effective_workspace_root(&self) -> Option<&str> {
        if let Some(session) = self.active_session() {
            if session.workspace_isolation == skarn_protocol::WorkspaceIsolation::Worktree {
                if let Some(wt) = session
                    .worktree_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                {
                    return Some(wt);
                }
            }
        }
        self.bootstrap.workspace.root.as_deref()
    }

    /// Resolve explicit `(plane_id, model_id, reasoning_effort)` arguments for
    /// creating a session from the empty welcome screen (`active_session_id == None`).
    pub(crate) fn draft_create_session_args(
        &self,
    ) -> (
        Option<skarn_protocol::PlaneId>,
        Option<String>,
        Option<String>,
    ) {
        if self.active_session_id.is_some() {
            return (None, None, None);
        }
        let resolved = self.resolved_draft_plane();
        let model_for_plane = if resolved.id.is_native_skarn() {
            self.draft_model_id
                .clone()
                .or_else(|| self.selected_model_id.clone())
                .or_else(|| self.bootstrap.active_model_id.clone())
        } else {
            self.draft_model_id
                .clone()
                .or_else(|| resolved.models.first().map(|m| m.id.clone()))
        };
        (
            Some(resolved.id),
            model_for_plane,
            self.draft_reasoning_effort.clone(),
        )
    }

    /// Create a new session with opt-in workspace isolation (defaults to `Direct`).
    /// When creating from the empty welcome screen (`active_session_id == None`),
    /// forwards the draft execution plane, model, and reasoning effort explicitly
    /// so turn 1 launches directly on the selected plane.
    pub fn create_session_with_isolation(
        &mut self,
        isolation: skarn_protocol::WorkspaceIsolation,
        base_ref: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let (plane_id, model_id, reasoning_effort) = self.draft_create_session_args();
        let env = self.envelope(
            FrontendCommand::CreateSession {
                isolation,
                base_ref,
                plane_id,
                model_id,
                reasoning_effort,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        match res {
            Ok(skarn_protocol::CommandResultDto::NewSession(created)) => {
                self.active_session_id = Some(created.session_id);
                self.clear_reply_state();
                self.last_error = None;
            }
            Ok(_) => {}
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    /// Safely remove a session's managed Git worktree. Returns
    /// `Err(ProtocolErrorDto)` (e.g. code `"dirty_worktree"`) when `force == false`
    /// and uncommitted changes exist, so the Workspace HUD popover can render an
    /// inline two-step confirmation without emitting a noisy error toast.
    pub fn cleanup_session_worktree(
        &mut self,
        session_id: SessionId,
        force: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let env = self.envelope(
            FrontendCommand::CleanupWorktree {
                session_id: session_id.clone(),
                force,
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        let out = match res {
            Ok(_) => {
                self.last_error = None;
                Ok(())
            }
            Err(err) => {
                if force || err.code != "dirty_worktree" {
                    self.last_error = Some(err.message.clone());
                    self.push_toast(
                        ToastTone::Error,
                        "Could not remove worktree",
                        Some(err.message.clone()),
                        Some(SoundCue::Error),
                        cx,
                    );
                }
                Err(err)
            }
        };
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
        out
    }

    pub fn open_lightbox(
        &mut self,
        data: crate::image_preview_window::PreviewImageData,
        cx: &mut Context<Self>,
    ) {
        self.lightbox_image = Some(data);
        cx.notify();
    }

    pub fn close_lightbox(&mut self, cx: &mut Context<Self>) {
        if self.lightbox_image.take().is_some() {
            cx.notify();
        }
    }

    pub fn persist_pending_image(&self, att: &crate::image_attachments::PendingImageAttachment) {
        if let Some(sid) = self.active_session_id.as_ref() {
            let _ = self.runtime.save_pending_image_attachment(
                sid.as_str(),
                &att.id,
                &att.mime_type,
                &att.data_base64,
                Some(att.name.clone()),
                Some(att.width),
                Some(att.height),
            );
        }
    }

    pub fn remove_pending_image(&self, attachment_id: &str) {
        if let Some(sid) = self.active_session_id.as_ref() {
            self.runtime
                .remove_pending_image_attachment(sid.as_str(), attachment_id);
        }
    }

    pub fn effective_model_id(&self) -> Option<String> {
        if let Some(session) = self.active_session() {
            let session_plane = self.active_session_plane();
            if !session_plane.id.is_native_skarn() {
                return self.reconcile_model_for_plane(&session_plane, session.model_id.as_deref());
            }
            if let Some(ref model_id) = session.model_id {
                if self.is_model_valid_for_plane(&session_plane, model_id) {
                    return Some(model_id.clone());
                }
            }
            return self.reconcile_model_for_plane(&session_plane, None);
        }
        let draft_plane = self.resolved_draft_plane();
        self.reconcile_model_for_plane(&draft_plane, self.draft_model_id.as_deref())
    }

    fn plane_model_dto_for(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: &str,
    ) -> Option<skarn_protocol::PlaneModelOptionDto> {
        if let Some(m) = plane.models.iter().find(|m| m.id == model_id) {
            return Some(m.clone());
        }
        if plane.models.is_empty() {
            return skarn_runtime::evergreen_plane_model_aliases(&plane.id)
                .into_iter()
                .find(|m| m.id == model_id);
        }
        None
    }

    pub fn reasoning_capability_for_plane_model(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: Option<&str>,
    ) -> ReasoningCapabilityDto {
        if plane.id.is_native_skarn() {
            if let Some(id) = model_id {
                if let Some(model) = self.models_slice().iter().find(|m| m.id == id) {
                    return model.reasoning_capability.clone();
                }
            }
        } else if let Some(id) = model_id {
            if let Some(dto) = self.plane_model_dto_for(plane, id) {
                if !dto.supported_efforts.is_empty() {
                    return ReasoningCapabilityDto {
                        kind: ReasoningKindDto::Levels,
                        supported_levels: dto.supported_efforts,
                        default_level: dto.default_effort,
                        mandatory: true,
                        supports_custom_passthrough: false,
                    };
                }
                if dto.effort.is_some() {
                    // Slug-grouped external plane models (e.g. Antigravity `-low`/`-high`)
                    // expose effort variants directly as separate model slugs.
                    return ReasoningCapabilityDto::default();
                }
            }
        }
        let Some(id) = model_id else {
            return ReasoningCapabilityDto::default();
        };
        let mut cap = skarn_ai::infer_reasoning_capability(id);
        let base_url = if plane.id.is_native_skarn() {
            self.bootstrap
                .active_provider_id
                .as_deref()
                .unwrap_or_default()
        } else {
            ""
        };
        skarn_ai::apply_provider_reasoning_policy(base_url, id, &mut cap);
        ReasoningCapabilityDto {
            kind: match cap.kind {
                skarn_ai::ReasoningKind::None => ReasoningKindDto::None,
                skarn_ai::ReasoningKind::Toggle => ReasoningKindDto::Toggle,
                skarn_ai::ReasoningKind::Levels => ReasoningKindDto::Levels,
                skarn_ai::ReasoningKind::Budget => ReasoningKindDto::Budget,
            },
            supported_levels: cap.supported_levels,
            default_level: cap.default_level,
            mandatory: cap.mandatory,
            supports_custom_passthrough: cap.supports_custom_passthrough,
        }
    }

    /// Reconcile the active reasoning effort for `(plane, model_id)`:
    /// 1. Last-used valid effort remembered for `(plane.id, model_id)`
    /// 2. Model's advertised default effort
    /// 3. First supported effort
    /// 4. `None` when the model exposes no effort control
    pub fn reconcile_reasoning_effort_for_plane_model(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: Option<&str>,
    ) -> Option<String> {
        let cap = self.reasoning_capability_for_plane_model(plane, model_id);
        if cap.kind == ReasoningKindDto::None {
            return None;
        }
        if let Some(id) = model_id {
            if let Some(remembered) = self
                .last_effort_by_plane_model
                .get(&(plane.id.clone(), id.to_ascii_lowercase()))
            {
                if let Some(valid) =
                    resolve_effective_reasoning_effort(Some(remembered.as_str()), &cap)
                {
                    return Some(valid);
                }
            }
        }
        if let Some(ref default) = cap.default_level {
            if let Some(valid) = resolve_effective_reasoning_effort(Some(default.as_str()), &cap) {
                return Some(valid);
            }
        }
        visible_reasoning_levels(&cap)
            .into_iter()
            .next()
            .map(|o| o.id)
    }

    fn dispatch_session_reasoning_effort(
        &mut self,
        session_id: &SessionId,
        effort: Option<String>,
    ) {
        let env = self.envelope(
            FrontendCommand::SetSessionReasoningEffort {
                session_id: session_id.clone(),
                effort,
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
    }

    pub fn active_reasoning_capability(&self) -> ReasoningCapabilityDto {
        let plane = self.active_session_plane();
        let model_id = self.effective_model_id();
        self.reasoning_capability_for_plane_model(&plane, model_id.as_deref())
    }

    pub fn active_reasoning_effort(&self) -> Option<String> {
        let cap = self.active_reasoning_capability();
        let raw = self
            .active_session()
            .and_then(|s| s.reasoning_effort.as_deref())
            .or_else(|| {
                if self.active_session_id.is_none() {
                    self.draft_reasoning_effort.as_deref()
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty());
        let fallback = self.runtime.agent_preferences().default_reasoning_effort();
        if cap.kind != ReasoningKindDto::None {
            if let Some(raw_val) = raw {
                if let Some(exact) = cap
                    .supported_levels
                    .iter()
                    .find(|l| l.eq_ignore_ascii_case(raw_val.trim()))
                {
                    return Some(exact.clone());
                }
            }
            if raw.is_none() {
                if let Some(ref model_default) = cap.default_level {
                    if let Some(exact) =
                        resolve_effective_reasoning_effort(Some(model_default), &cap)
                    {
                        return Some(exact);
                    }
                }
            }
        }
        resolve_effective_reasoning_effort(raw.or(fallback.as_deref()), &cap)
    }

    pub fn active_context_metrics(&self) -> ContextWindowMetrics {
        let session = self.active_session();
        let fallback_window = self.active_model_ref().and_then(|m| m.context_window);
        compute_live_context_metrics(session, fallback_window, self.is_active_turn_running())
    }

    fn next_request_id() -> RequestId {
        RequestId::new(format!("req_{}", Uuid::new_v4().simple()))
            .expect("uuid request id is valid")
    }

    fn envelope(
        &self,
        payload: FrontendCommand,
        session_id: Option<SessionId>,
    ) -> RequestEnvelope<FrontendCommand> {
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(self.bootstrap.workspace.id.clone()),
            core_instance_id: Some(self.runtime.core_instance_id()),
            request_id: Self::next_request_id(),
            session_id,
            payload,
        }
    }

    fn record_result(&mut self, res: Result<skarn_protocol::CommandResultDto, ProtocolErrorDto>) {
        if let Err(err) = res {
            if is_untrusted_error(&err.code, &err.message) {
                self.trigger_untrusted_recovery(
                    "Trust this workspace to allow file edits and commands",
                    None,
                );
            }
            self.last_error = Some(err.message);
        } else {
            self.last_error = None;
        }
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        self.sidebar_auto_collapsed_by_inspector = false;
        cx.notify();
    }

    pub fn set_view_mode(&mut self, mode: TranscriptViewMode, cx: &mut Context<Self>) {
        self.view_mode = mode;
        cx.notify();
    }

    pub fn cycle_view_mode(&mut self, cx: &mut Context<Self>) {
        self.view_mode = self.view_mode.next();
        cx.notify();
    }

    fn save_gpui_preferences(&mut self) {
        if let Some(path) = &self.gpui_prefs_path {
            let prefs = GpuiPreferences {
                default_view_mode: self.default_view_mode.key().to_string(),
                startup_surface: self.startup_surface.key().to_string(),
                editor_right_dock_open: self.editor_right_dock_open,
                sound_cues_enabled: self.sound_cues_enabled,
                rich_composer: self.rich_composer_enabled,
                auto_open_task_list: self.auto_open_task_list,
                inspector_width_px: self.inspector_width_px,
                check_updates_on_startup: self.check_updates_on_startup,
                recent_workspaces: self
                    .recent_workspaces
                    .iter()
                    .map(|p| skarn_fs::strip_verbatim_prefix(p).into_owned())
                    .collect(),
                last_workspace: self
                    .last_workspace
                    .as_deref()
                    .map(skarn_fs::strip_verbatim_path),
            };
            if let Err(err) = prefs.save(path) {
                self.last_error = Some(format!("Could not save preferences: {err}"));
            }
        }
    }

    pub fn set_default_view_mode(&mut self, mode: TranscriptViewMode, cx: &mut Context<Self>) {
        self.default_view_mode = mode;
        self.view_mode = mode;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_startup_surface(&mut self, surface: StartupSurface, cx: &mut Context<Self>) {
        self.startup_surface = surface;
        let mode = surface.to_startup_mode();
        let env = self.envelope(FrontendCommand::SetStartupMode { mode }, None);
        let res = self.runtime.dispatch_result(env);
        if res.is_ok() {
            self.bootstrap.startup_mode = mode;
            self.bootstrap.settings.startup_mode = mode;
        } else if let Err(err) = res {
            self.record_result(Err(err));
        }
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_theme(&mut self, variant: ThemeVariant, cx: &mut Context<Self>) {
        self.theme_variant = variant;
        let patch = SettingsPatchDto {
            theme: Some(variant.settings_key().to_string()),
            ..Default::default()
        };
        let env = self.envelope(FrontendCommand::SettingsUpdate { patch }, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn set_local_only(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.local_only = enabled;
        if enabled {
            self._update_task = Task::ready(());
            self.update_status = UpdateStatus::BlockedLocalOnly;
        } else if matches!(self.update_status, UpdateStatus::BlockedLocalOnly) {
            self.update_status = if crate::updates::UPDATES_ENABLED {
                UpdateStatus::Idle
            } else {
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into())
            };
        }
        let patch = SettingsPatchDto {
            local_only: Some(enabled),
            ..Default::default()
        };
        let env = self.envelope(FrontendCommand::SettingsUpdate { patch }, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn open_settings(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_tab = tab;
        self.settings_open = true;
        self.provider_feedback = None;
        cx.notify();
    }

    /// Open `Settings → Providers` and expand/focus the given coding plane card.
    pub fn open_settings_for_plane(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) {
        self.settings_tab = SettingsTab::Providers;
        self.settings_focused_plane = Some(plane_id);
        self.settings_open = true;
        self.provider_feedback = None;
        cx.notify();
    }

    pub fn take_settings_focused_plane(&mut self) -> Option<skarn_protocol::PlaneId> {
        self.settings_focused_plane.take()
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.settings_open = false;
            cx.notify();
        }
    }

    pub fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(cx);
        } else {
            self.open_settings(self.settings_tab, cx);
        }
    }

    pub fn set_settings_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_tab = tab;
        cx.notify();
    }

    pub fn clear_last_error(&mut self, cx: &mut Context<Self>) {
        if self.last_error.take().is_some() {
            cx.notify();
        }
    }

    pub fn clear_provider_feedback(&mut self, cx: &mut Context<Self>) {
        if self.provider_feedback.take().is_some() {
            cx.notify();
        }
    }

    pub fn set_sidebar_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.sidebar_search = query;
        cx.notify();
    }

    pub fn pin_session(&mut self, session_id: SessionId, pinned: bool, cx: &mut Context<Self>) {
        let env = self.envelope(
            FrontendCommand::SetSessionPinned {
                session_id: session_id.clone(),
                pinned,
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn rename_session(&mut self, session_id: SessionId, title: String, cx: &mut Context<Self>) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return;
        }
        let env = self.envelope(
            FrontendCommand::RenameSession {
                session_id: session_id.clone(),
                title: trimmed.to_string(),
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn delete_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        self.delete_session_with_options(session_id, false, false, cx);
    }

    pub fn delete_session_with_options(
        &mut self,
        session_id: SessionId,
        cleanup_worktree: bool,
        force_worktree: bool,
        cx: &mut Context<Self>,
    ) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        let was_active = self.active_session_id.as_ref() == Some(&session_id);
        let env = self.envelope(
            FrontendCommand::DeleteSession {
                session_id: session_id.clone(),
                cleanup_worktree,
                force_worktree,
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        if ok {
            self.projection.remove_session(&session_id);
            self.unread_sessions.remove(&session_id);
            self.active_turn_anchor.remove(&session_id);
            self.pending_turn_start_ms.remove(&session_id);
            self.user_cancelled_sessions.remove(&session_id);
            if was_active {
                self.last_stream_message_id = None;
                self.clear_reply_state();
            }
        }
        self.resync_from_runtime();
        // Ensure safe fallback if active session was deleted (never leave a dangling id).
        if ok && (was_active || self.active_session_id.as_ref() == Some(&session_id)) {
            if self.active_session_id.as_ref() == Some(&session_id) {
                self.active_session_id = self
                    .snapshot
                    .sessions
                    .iter()
                    .find(|s| s.session_id != session_id)
                    .map(|s| s.session_id.clone());
            }
            self.last_stream_message_id = None;
            self.clear_reply_state();
        }
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn connect_provider(
        &mut self,
        api_key: String,
        base_url: String,
        use_stored_key: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_provider_connecting {
            return;
        }
        self.is_provider_connecting = true;
        self.provider_feedback = None;
        cx.notify();

        let runtime = Arc::clone(&self.runtime);
        let base_opt = {
            let trimmed = base_url.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };

        self._connect_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let handle = skarn_runtime::async_rt::spawn(async move {
                runtime
                    .connect_api_key(api_key, base_opt, use_stored_key)
                    .await
            });
            let result = match handle.await {
                Ok(inner) => inner,
                Err(join_err) => Err(ProtocolErrorDto {
                    code: "connect_task_failed".into(),
                    message: format!("Connection task failed: {join_err}"),
                    retryable: true,
                    ..Default::default()
                }),
            };
            let _ = this.update(cx, |bridge, cx| {
                bridge.is_provider_connecting = false;
                match result {
                    Ok(res) => {
                        bridge.provider_feedback = Some(Ok(format!(
                            "Connected ({} models discovered).",
                            res.models_count
                        )));
                        bridge.last_error = None;
                    }
                    Err(err) => {
                        bridge.provider_feedback = Some(Err(err.message));
                    }
                }
                bridge.resync_from_runtime();
                bridge.refresh_api_key_status_async(cx);
                cx.notify();
            });
        });
    }

    pub fn disconnect_provider(&mut self, cx: &mut Context<Self>) {
        match self.runtime.disconnect_api_key() {
            Ok(()) => {
                self.provider_feedback = Some(Ok("Provider key removed from keyring.".to_string()));
                self.last_error = None;
            }
            Err(err) => {
                self.provider_feedback = Some(Err(err.message));
            }
        }
        self.resync_from_runtime();
        self.refresh_api_key_status_async(cx);
        cx.notify();
    }

    pub fn set_provider_enabled_models(
        &mut self,
        provider_id: String,
        model_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let env = self.envelope(
            FrontendCommand::SetProviderEnabledModels {
                provider_id,
                model_ids,
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    /// Attempt to set the active workspace permission mode (live + persisted).
    /// Returns `false` if blocked by the workspace trust gate (`Untrusted` or `Scratch`
    /// when selecting `Auto` / `Autopilot`).
    pub fn set_permission_mode(&mut self, mode: AgentModeDto, cx: &mut Context<Self>) -> bool {
        match self.runtime.set_permission_mode(mode) {
            Ok(applied) => {
                self.permission_mode = applied;
                self.last_error = None;
                cx.notify();
                true
            }
            Err(err) => {
                if is_untrusted_error(&err.code, &err.message) {
                    self.trigger_untrusted_recovery(
                        "Trust this workspace to allow file edits and commands",
                        Some(mode),
                    );
                }
                self.push_toast(
                    ToastTone::Warn,
                    "Workspace trust required",
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn is_path_trusted(&self, path: &str) -> bool {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return false;
        }
        self.runtime.is_workspace_trusted(Path::new(&clean))
    }

    pub fn is_active_workspace_trusted(&self) -> bool {
        let Some(proj) = self.active_project() else {
            return false;
        };
        self.runtime.is_workspace_trusted(Path::new(&proj.root))
    }

    pub fn should_show_trust_banner(&self) -> bool {
        let Some(proj) = self.active_project() else {
            return false;
        };
        if self.runtime.is_workspace_trusted(Path::new(&proj.root)) {
            return false;
        }
        let key = project_key(Some(&proj.root));
        self.trust_banner_dismissed_for.as_deref() != Some(key.as_str())
    }

    pub fn trust_active_workspace(&mut self, cx: &mut Context<Self>) {
        if let Some(proj) = self.active_project() {
            self.trust_workspace_path(&proj.root, cx);
        }
    }

    pub fn trust_workspace_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        match self.runtime.trust_workspace(Path::new(&clean)) {
            Ok(snapshot) => {
                self.bootstrap = snapshot;
                let key = project_key(Some(&clean));
                if self.trust_banner_dismissed_for.as_deref() == Some(key.as_str()) {
                    self.trust_banner_dismissed_for = None;
                }
                self.pending_untrusted_recovery = None;
                self.permission_mode = self.runtime.effective_permission_mode();
                self.last_error = None;
                self.push_toast(ToastTone::Ok, "Workspace trusted", Some(clean), None, cx);
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn revoke_workspace_trust_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let clean = skarn_fs::strip_verbatim_prefix(path.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        match self.runtime.revoke_workspace_trust(Path::new(&clean)) {
            Ok(snapshot) => {
                self.bootstrap = snapshot;
                self.trust_banner_dismissed_for = None;
                self.permission_mode = self.runtime.effective_permission_mode();
                self.last_error = None;
                self.push_toast(
                    ToastTone::Info,
                    "Workspace trust revoked",
                    Some(clean),
                    None,
                    cx,
                );
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn stay_readonly_for_active_workspace(&mut self, cx: &mut Context<Self>) {
        if let Some(proj) = self.active_project() {
            self.trust_banner_dismissed_for = Some(project_key(Some(&proj.root)));
        }
        let _ = self.runtime.set_permission_mode(AgentModeDto::ReadOnly);
        self.permission_mode = AgentModeDto::ReadOnly;
        cx.notify();
    }

    pub fn pending_question_count(&self, session_id: &SessionId) -> usize {
        self.snapshot
            .sessions
            .iter()
            .find(|s| &s.session_id == session_id)
            .map(|s| s.approvals.iter().filter(|a| a.prompt.is_some()).count())
            .unwrap_or(0)
    }

    pub fn answered_questions_for_session(
        &self,
        session_id: &SessionId,
    ) -> &[AnsweredQuestionReceipt] {
        self.answered_questions
            .get(session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn set_work_mode(&mut self, mode: ComposerWorkMode, cx: &mut Context<Self>) {
        if self.work_mode != mode {
            self.work_mode = mode;
            cx.notify();
        }
    }

    pub fn toggle_work_mode(&mut self, cx: &mut Context<Self>) {
        self.work_mode = self.work_mode.toggle();
        cx.notify();
    }

    /// Approve a structured `PlanCard`: switches back to `Build` mode and kicks off execution.
    pub fn approve_plan_and_build(
        &mut self,
        plan_id: String,
        steps: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.approved_plan_ids.insert(plan_id);
        self.work_mode = ComposerWorkMode::Build;
        if self.permission_mode == AgentModeDto::ReadOnly {
            self.permission_mode = AgentModeDto::Review;
        }
        let checklist = steps
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}. {s}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        let prompt =
            format!("Approved plan — proceed to build and implement each step:\n{checklist}");
        self.send_prompt(prompt, cx);
    }

    /// Return `true` only when the active session has a running turn on a
    /// steer-capable plane and is NOT currently parked on an approval or question.
    pub fn can_steer_active_turn(&self) -> bool {
        let Some(sid) = self.active_session_id.as_ref() else {
            return false;
        };
        let Some(session) = self.active_session() else {
            return false;
        };
        if !self.is_active_turn_running() {
            return false;
        }
        if matches!(
            session.state.as_ref().map(|st| st.state),
            Some(AgentPhase::AwaitingApproval | AgentPhase::Done)
        ) {
            return false;
        }
        if !session.approvals.is_empty()
            || !self.projection.pending_approvals(sid).is_empty()
            || !self.projection.pending_questions(sid).is_empty()
        {
            return false;
        }
        self.active_session_plane().capabilities.steering
    }

    pub fn is_active_queue_paused(&self) -> bool {
        self.active_session_id
            .as_ref()
            .is_some_and(|sid| self.paused_queue_sessions.contains(sid))
    }

    pub fn active_queued_prompts(&self) -> &[QueuedPrompt] {
        self.active_session_id
            .as_ref()
            .and_then(|sid| self.queued_prompts.get(sid))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn queued_prompts_for(&self, session_id: &SessionId) -> &[QueuedPrompt] {
        self.queued_prompts
            .get(session_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn has_pending_composer_draft(&self) -> bool {
        self.pending_composer_draft.is_some()
    }

    pub fn take_pending_composer_draft(&mut self) -> Option<ComposerDraftRestore> {
        self.pending_composer_draft.take()
    }

    /// Queue a mid-flight steering note for the active session while a turn is running.
    /// Returns `false` honestly when the runtime rejects the note (never fabricates a fake chip).
    pub fn queue_steering_note(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        self.queue_steering_note_inner(text, None, Vec::new(), Vec::new(), Vec::new(), cx)
            .is_ok()
    }

    /// Queue a live mid-flight steering note preserving `reply_to`, images, files, and snippets.
    /// Returns `Err(reason)` if live steering is unavailable or rejected by the runtime.
    pub fn steer_turn_with_context(
        &mut self,
        text: String,
        reply_to: Option<ComposerReplyTarget>,
        images: Vec<crate::image_attachments::PendingImageAttachment>,
        files: Vec<crate::file_attachments::PendingFileAttachment>,
        snippets: Vec<QueuedTextSnippet>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if !self.can_steer_active_turn() {
            return Err("Live steering is unavailable for the current turn state.".to_string());
        }
        self.queue_steering_note_inner(text, reply_to, images, files, snippets, cx)
    }

    fn queue_steering_note_inner(
        &mut self,
        text: String,
        reply_to: Option<ComposerReplyTarget>,
        images: Vec<crate::image_attachments::PendingImageAttachment>,
        files: Vec<crate::file_attachments::PendingFileAttachment>,
        snippets: Vec<QueuedTextSnippet>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let wire_text = format_prompt_with_reply_and_snippets(&text, reply_to.as_ref(), &snippets);
        let trimmed_wire = wire_text.trim();
        if trimmed_wire.is_empty() && images.is_empty() && files.is_empty() {
            return Err("Steering note cannot be empty.".to_string());
        }
        let Some(sid) = self.active_session_id.clone() else {
            return Err("No active session.".to_string());
        };
        let Some(runtime_note) = self
            .runtime
            .queue_steering_note(&sid, trimmed_wire.to_string())
        else {
            return Err("Active session could not accept a steering note.".to_string());
        };
        let display_text = make_single_line_preview(
            &text,
            reply_to.as_ref(),
            images.len(),
            files.len(),
            snippets.len(),
        );
        self.steering_notes
            .entry(sid)
            .or_default()
            .push(SteeringNote {
                id: runtime_note.id,
                text: display_text,
                raw_text: text,
                wire_text: runtime_note.text,
                reply_to,
                images,
                files,
                snippets,
            });
        cx.notify();
        Ok(())
    }

    /// Append a composed prompt to the session's FIFO Follow-Up Queue.
    /// Always succeeds while a turn is running (streaming, tool call, approval-paused, or external plane).
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_prompt(
        &mut self,
        session_id: SessionId,
        text: String,
        reply_to: Option<ComposerReplyTarget>,
        images: Vec<crate::image_attachments::PendingImageAttachment>,
        files: Vec<crate::file_attachments::PendingFileAttachment>,
        snippets: Vec<QueuedTextSnippet>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if text.trim().is_empty()
            && images.is_empty()
            && files.is_empty()
            && snippets.is_empty()
            && reply_to.is_none()
        {
            return None;
        }
        let id = format!("q-{}", Uuid::new_v4().simple());
        self.queued_prompts
            .entry(session_id)
            .or_default()
            .push(QueuedPrompt {
                id: id.clone(),
                text,
                reply_to,
                images,
                files,
                snippets,
            });
        cx.notify();
        Some(id)
    }

    /// Remove a queued prompt from `session_id`'s Follow-Up Queue.
    pub fn remove_queued_prompt(
        &mut self,
        session_id: &SessionId,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let removed = if let Some(list) = self.queued_prompts.get_mut(session_id) {
            let before = list.len();
            list.retain(|item| item.id != id);
            let did_remove = list.len() != before;
            if list.is_empty() {
                self.queued_prompts.remove(session_id);
                self.paused_queue_sessions.remove(session_id);
            }
            did_remove
        } else {
            false
        };
        if removed {
            cx.notify();
        }
        removed
    }

    /// Clear all queued prompts for `session_id`.
    pub fn clear_queued_prompts(&mut self, session_id: &SessionId, cx: &mut Context<Self>) {
        let cleared = self.queued_prompts.remove(session_id).is_some();
        let unpaused = self.paused_queue_sessions.remove(session_id);
        if cleared || unpaused {
            cx.notify();
        }
    }

    /// Remove a queued prompt and stage its exact text, `reply_to`, images, and snippets
    /// for restoration back into the composer.
    pub fn pop_queued_prompt_for_edit(
        &mut self,
        session_id: &SessionId,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<QueuedPrompt> {
        let list = self.queued_prompts.get_mut(session_id)?;
        let idx = list.iter().position(|item| item.id == id)?;
        let item = list.remove(idx);
        if list.is_empty() {
            self.queued_prompts.remove(session_id);
            self.paused_queue_sessions.remove(session_id);
        }
        if self.active_session_id.as_ref() == Some(session_id) {
            self.pending_composer_draft = Some(ComposerDraftRestore {
                text: item.text.clone(),
                reply_to: item.reply_to.clone(),
                images: item.images.clone(),
                files: item.files.clone(),
                snippets: item.snippets.clone(),
            });
            self.pending_composer_focus = true;
        }
        cx.notify();
        Some(item)
    }

    /// Promote a queued prompt immediately to a live steering note when the active turn supports steering.
    /// Restores the item to its original position if steering fails (zero-loss invariant).
    pub fn promote_queued_prompt_to_steer(
        &mut self,
        session_id: &SessionId,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active_session_id.as_ref() != Some(session_id) || !self.can_steer_active_turn() {
            return false;
        }
        let Some((idx, item)) = self.queued_prompts.get_mut(session_id).and_then(|list| {
            let idx = list.iter().position(|q| q.id == id)?;
            Some((idx, list.remove(idx)))
        }) else {
            return false;
        };
        match self.steer_turn_with_context(
            item.text.clone(),
            item.reply_to.clone(),
            item.images.clone(),
            item.files.clone(),
            item.snippets.clone(),
            cx,
        ) {
            Ok(()) => {
                if self
                    .queued_prompts
                    .get(session_id)
                    .is_some_and(Vec::is_empty)
                {
                    self.queued_prompts.remove(session_id);
                    self.paused_queue_sessions.remove(session_id);
                }
                cx.notify();
                true
            }
            Err(err) => {
                let list = self.queued_prompts.entry(session_id.clone()).or_default();
                let insert_at = idx.min(list.len());
                list.insert(insert_at, item);
                self.push_toast(
                    ToastTone::Warn,
                    "Could not steer active turn",
                    Some(err),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    /// Manually resume and dispatch the head queued prompt for `session_id`.
    pub fn send_next_queued_prompt(
        &mut self,
        session_id: &SessionId,
        cx: &mut Context<Self>,
    ) -> bool {
        self.paused_queue_sessions.remove(session_id);
        let Some(item) = self.pop_head_queued_prompt(session_id) else {
            cx.notify();
            return false;
        };
        let ok = self.dispatch_queued_prompt(session_id, item, cx);
        cx.notify();
        ok
    }

    fn pop_head_queued_prompt(&mut self, session_id: &SessionId) -> Option<QueuedPrompt> {
        let list = self.queued_prompts.get_mut(session_id)?;
        if list.is_empty() {
            self.queued_prompts.remove(session_id);
            return None;
        }
        let item = list.remove(0);
        if list.is_empty() {
            self.queued_prompts.remove(session_id);
            self.paused_queue_sessions.remove(session_id);
        }
        Some(item)
    }

    fn restore_head_queued_prompt(&mut self, session_id: &SessionId, item: QueuedPrompt) {
        self.queued_prompts
            .entry(session_id.clone())
            .or_default()
            .insert(0, item);
    }

    fn promote_unconsumed_steering_to_queue(&mut self, sid: &SessionId) {
        let local_notes = self.steering_notes.remove(sid).unwrap_or_default();
        let runtime_unconsumed = self.runtime.take_unconsumed_steering_notes(sid);
        if runtime_unconsumed.is_empty() {
            return;
        }
        let mut to_prepend = Vec::with_capacity(runtime_unconsumed.len());
        for rt_note in runtime_unconsumed {
            if let Some(local) = local_notes.iter().find(|n| n.id == rt_note.id) {
                to_prepend.push(QueuedPrompt {
                    id: format!("q-{}", Uuid::new_v4().simple()),
                    text: local.raw_text.clone(),
                    reply_to: local.reply_to.clone(),
                    images: local.images.clone(),
                    files: local.files.clone(),
                    snippets: local.snippets.clone(),
                });
            } else {
                to_prepend.push(QueuedPrompt {
                    id: format!("q-{}", Uuid::new_v4().simple()),
                    text: rt_note.text,
                    reply_to: None,
                    images: Vec::new(),
                    files: Vec::new(),
                    snippets: Vec::new(),
                });
            }
        }
        if !to_prepend.is_empty() {
            let entry = self.queued_prompts.entry(sid.clone()).or_default();
            to_prepend.extend(std::mem::take(entry));
            *entry = to_prepend;
        }
    }

    fn handle_turn_done_queue(
        &mut self,
        sid: &SessionId,
        completed_normally: bool,
        cx: &mut Context<Self>,
    ) {
        let has_queued = self.queued_prompts.get(sid).is_some_and(|q| !q.is_empty());
        if !has_queued {
            if completed_normally {
                self.paused_queue_sessions.remove(sid);
            }
            return;
        }
        if !completed_normally || self.paused_queue_sessions.contains(sid) {
            self.paused_queue_sessions.insert(sid.clone());
            return;
        }
        let still_running = self
            .snapshot
            .sessions
            .iter()
            .find(|s| &s.session_id == sid)
            .is_some_and(|s| s.active_request_id.is_some());
        if still_running {
            return;
        }
        if let Some(next) = self.pop_head_queued_prompt(sid) {
            let _ = self.dispatch_queued_prompt(sid, next, cx);
        }
    }

    fn dispatch_queued_prompt(
        &mut self,
        session_id: &SessionId,
        item: QueuedPrompt,
        cx: &mut Context<Self>,
    ) -> bool {
        let formatted = format_prompt_with_reply_and_snippets(
            &item.text,
            item.reply_to.as_ref(),
            &item.snippets,
        );
        let mut attachments = item
            .images
            .iter()
            .map(|img| img.to_attachment_dto())
            .collect::<Vec<_>>();
        attachments.extend(item.files.iter().map(|f| f.to_attachment_dto()));
        match self.send_prompt_to_session_checked(session_id.clone(), formatted, attachments, cx) {
            Ok(()) => true,
            Err(err) => {
                self.restore_head_queued_prompt(session_id, item);
                self.paused_queue_sessions.insert(session_id.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Queued prompt could not start",
                    Some(err),
                    None,
                    cx,
                );
                false
            }
        }
    }

    /// Cancel a pending mid-flight steering note chip before it is consumed.
    pub fn cancel_steering_note(&mut self, note_id: &str, cx: &mut Context<Self>) {
        let Some(sid) = self.active_session_id.clone() else {
            return;
        };
        let _ = self.runtime.cancel_steering_note(&sid, note_id);
        if let Some(list) = self.steering_notes.get_mut(&sid) {
            list.retain(|n| n.id != note_id);
            if list.is_empty() {
                self.steering_notes.remove(&sid);
            }
        }
        cx.notify();
    }

    pub fn active_steering_notes(&self) -> &[SteeringNote] {
        self.active_session_id
            .as_ref()
            .and_then(|sid| self.steering_notes.get(sid))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn new_session(&mut self, cx: &mut Context<Self>) {
        self.clear_reply_state();
        let env = self.envelope(FrontendCommand::NewSession, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn switch_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
        let prev_root = self.active_effective_workspace_root().map(str::to_owned);
        self.clear_reply_state();
        self.last_stream_message_id = None;
        self.unread_sessions.remove(&session_id);
        self.active_session_id = Some(session_id.clone());
        let env = self.envelope(
            FrontendCommand::SwitchSession {
                session_id: session_id.clone(),
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        if self.active_effective_workspace_root() != prev_root.as_deref() {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn send_prompt(&mut self, prompt: String, cx: &mut Context<Self>) {
        self.send_prompt_with_attachments(prompt, Vec::new(), cx);
    }

    pub fn send_prompt_with_attachments(
        &mut self,
        prompt: String,
        attachments: Vec<AttachmentDto>,
        cx: &mut Context<Self>,
    ) {
        let _ = self.send_prompt_with_attachments_checked(prompt, attachments, cx);
    }

    pub fn send_prompt_with_attachments_checked(
        &mut self,
        prompt: String,
        attachments: Vec<AttachmentDto>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let session_id = match self.active_session_id.clone() {
            Some(id) => id,
            None => {
                self.create_session_with_isolation(
                    skarn_protocol::WorkspaceIsolation::Direct,
                    None,
                    cx,
                );
                match self.active_session_id.clone() {
                    Some(id) => id,
                    None => return Err("Could not create a new session.".to_string()),
                }
            }
        };
        self.send_prompt_to_session_checked(session_id, prompt, attachments, cx)
    }

    fn send_prompt_to_session_checked(
        &mut self,
        session_id: SessionId,
        prompt: String,
        attachments: Vec<AttachmentDto>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let trimmed = prompt.trim();
        let has_images = attachments
            .iter()
            .any(|a| a.kind == skarn_protocol::AttachmentKindDto::Image);
        let has_files = attachments
            .iter()
            .any(|a| a.kind == skarn_protocol::AttachmentKindDto::File);
        if trimmed.is_empty() && !has_images && !has_files {
            return Err("Message cannot be empty.".to_string());
        }
        if has_images && !self.active_model_supports_vision() {
            let msg = "Switch to a vision model or remove attachments.".to_string();
            self.push_toast(
                ToastTone::Warn,
                "Model does not support images",
                Some(msg.clone()),
                None,
                cx,
            );
            return Err(msg);
        }
        // Instant frame-1 auto-titling for untitled "New Agent Session" so titlebar & sidebar
        // update immediately before the runtime round-trip or provider response completes.
        let optimistic_title = self
            .snapshot
            .sessions
            .iter()
            .find(|s| s.session_id == session_id)
            .filter(|s| {
                !s.title_is_custom && s.messages.is_empty() && should_auto_retitle(&s.title, false)
            })
            .map(|_| derive_session_title(trimmed));
        if let Some(ref title) = optimistic_title {
            self.apply_title_update(&session_id, title, Some(now_unix_ms()));
        }
        self.active_turn_anchor.remove(&session_id);
        self.pending_turn_start_ms
            .insert(session_id.clone(), now_unix_ms());
        self.ensure_turn_timer(cx);

        let model_id = self.effective_model_id();
        let reasoning_effort = self.active_reasoning_effort();
        let req_id = Self::next_request_id();
        let (effective_mode, system_instructions) = if self.work_mode == ComposerWorkMode::Plan {
            (
                AgentModeDto::ReadOnly,
                Some(PLAN_MODE_SYSTEM_INSTRUCTION.to_string()),
            )
        } else {
            (self.permission_mode, None)
        };
        #[cfg(test)]
        self.dispatched_prompts.push(trimmed.to_string());
        let env = self.envelope(
            FrontendCommand::SendAgent {
                request_id: req_id,
                request: skarn_protocol::AgentRequestDto {
                    session_id: session_id.clone(),
                    prompt: trimmed.to_string(),
                    model_id,
                    mode: effective_mode,
                    reasoning_effort,
                    system_instructions,
                    temperature: None,
                    editor_context: None,
                    attachments,
                    context_mentions: Vec::new(),
                },
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        let err_msg = res.as_ref().err().map(|e| e.message.clone());
        let dispatch_err = err_msg.is_some();
        self.record_result(res);
        self.resync_from_runtime();
        if dispatch_err {
            self.pending_turn_start_ms.remove(&session_id);
            if let Some(title) = optimistic_title {
                let still_placeholder = self
                    .snapshot
                    .sessions
                    .iter()
                    .find(|s| s.session_id == session_id)
                    .is_some_and(|s| is_placeholder_session_title(&s.title));
                if still_placeholder {
                    self.apply_title_update(&session_id, &title, Some(now_unix_ms()));
                }
            }
        }
        cx.notify();
        match err_msg {
            Some(msg) => Err(msg),
            None => Ok(()),
        }
    }

    pub fn stop_active_turn(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.active_session() else {
            return;
        };
        let sid = session.session_id.clone();
        let Some(active_req) = session.active_request_id.clone() else {
            let stuck_launch = session.launch_state.is_some();
            let stuck_phase = session
                .state
                .clone()
                .filter(|st| matches!(st.state, AgentPhase::Thinking | AgentPhase::RunningTool));
            if stuck_launch || stuck_phase.is_some() {
                let clear_launch = skarn_protocol::EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    workspace_id: None,
                    core_instance_id: self.runtime.core_instance_id(),
                    sequence: 0,
                    request_id: None,
                    session_id: Some(sid.clone()),
                    payload: FrontendEvent::PlaneLaunchStateChanged {
                        session_id: sid.clone(),
                        request_id: None,
                        launch_state: None,
                    },
                };
                self.projection.apply(&clear_launch);
                if let Some(mut st) = stuck_phase {
                    st.state = AgentPhase::Done;
                    st.tool_name = None;
                    let clear_state = skarn_protocol::EventEnvelope {
                        protocol_version: skarn_protocol::PROTOCOL_VERSION,
                        workspace_id: None,
                        core_instance_id: self.runtime.core_instance_id(),
                        sequence: 0,
                        request_id: None,
                        session_id: Some(sid.clone()),
                        payload: FrontendEvent::AgentStateChanged(st),
                    };
                    self.projection.apply(&clear_state);
                }
                if let Some(s) = self
                    .snapshot
                    .sessions
                    .iter_mut()
                    .find(|s| s.session_id == sid)
                {
                    s.launch_state = None;
                    if let Some(st) = s.state.as_mut() {
                        if matches!(st.state, AgentPhase::Thinking | AgentPhase::RunningTool) {
                            st.state = AgentPhase::Done;
                            st.tool_name = None;
                        }
                    }
                }
                self.active_turn_anchor.remove(&sid);
                self.pending_turn_start_ms.remove(&sid);
                self.last_stream_message_id = None;
                self.user_cancelled_sessions.remove(&sid);
                cx.notify();
            }
            return;
        };
        self.user_cancelled_sessions.insert(sid.clone());
        if self.queued_prompts.get(&sid).is_some_and(|q| !q.is_empty())
            || self.steering_notes.get(&sid).is_some_and(|n| !n.is_empty())
        {
            self.paused_queue_sessions.insert(sid.clone());
        }
        let env = self.envelope(
            FrontendCommand::StopChat {
                request_id: active_req,
            },
            Some(sid),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn resolve_approval(
        &mut self,
        approval: &ApprovalNeededDto,
        decision: DecisionDto,
        cx: &mut Context<Self>,
    ) {
        if approval.prompt.is_some() {
            self.last_error = Some(
                "This prompt is an interactive question and must be answered, not approved/denied."
                    .to_string(),
            );
            cx.notify();
            return;
        }
        // Optimistically remove immediately so the card disappears on the same
        // frame and cannot be resurrected by a racing snapshot or hydration.
        self.mark_approval_resolved(&approval.approval_id);
        let env = self.envelope(
            FrontendCommand::AgentDecision {
                request_id: approval.request_id.clone(),
                approval_id: approval.approval_id.clone(),
                decision,
                resolution: None,
            },
            Some(approval.session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(err) = res {
            let already_gone = matches!(
                err.code.as_str(),
                "approval_expired"
                    | "approval_mismatch"
                    | "approval_not_pending"
                    | "no_pending_approval"
                    | "park_expired"
                    | "stale_session"
            );
            if already_gone {
                // Keep the stale card pruned cleanly rather than leaving a dead button.
                self.last_error = None;
            } else {
                self.last_error = Some(err.message);
            }
        } else {
            self.last_error = None;
        }
        self.resync_from_runtime();
        cx.notify();
    }

    /// Submit an answer on the dedicated interactive question channel
    /// (`SubmitUserQuestionAnswer`), completely separate from binary approvals.
    pub fn submit_user_question_answer(
        &mut self,
        question: &ApprovalNeededDto,
        option_id: Option<String>,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.submit_user_question_inner(question, option_id, text, false, cx);
    }

    /// Skip/dismiss a pending interactive question without Approve/Deny language,
    /// recording a quiet skipped Q&A receipt in the session history.
    pub fn skip_user_question(&mut self, question: &ApprovalNeededDto, cx: &mut Context<Self>) {
        self.submit_user_question_inner(
            question,
            None,
            Some("Skipped by user".to_string()),
            true,
            cx,
        );
    }

    fn submit_user_question_inner(
        &mut self,
        question: &ApprovalNeededDto,
        option_id: Option<String>,
        text: Option<String>,
        skipped: bool,
        cx: &mut Context<Self>,
    ) {
        let display_answer = match (&text, &option_id) {
            (Some(t), _) if !t.trim().is_empty() => t.trim().to_string(),
            (_, Some(id)) if !id.trim().is_empty() => id.trim().to_string(),
            _ => {
                if skipped {
                    "Skipped".to_string()
                } else {
                    String::new()
                }
            }
        };
        let (header, prompt_text) = match &question.prompt {
            Some(skarn_protocol::DecisionPromptDto::Question {
                header,
                question: q,
                ..
            }) => (header.clone(), q.clone()),
            None => (None, question.path_or_command.clone()),
        };
        self.mark_approval_resolved(&question.approval_id);
        let res =
            self.runtime
                .submit_user_question_answer(skarn_runtime::SubmitUserQuestionAnswer {
                    request_id: question.request_id.clone(),
                    question_id: question.approval_id.clone(),
                    session_id: Some(question.session_id.clone()),
                    option_id,
                    text,
                });
        if let Err(err) = res {
            self.last_error = Some(err.message);
        } else {
            self.last_error = None;
            let qid = question.approval_id.as_str().to_string();
            let entry = self
                .answered_questions
                .entry(question.session_id.clone())
                .or_default();
            if !entry.iter().any(|r| r.question_id == qid) {
                entry.push(AnsweredQuestionReceipt {
                    question_id: qid,
                    header,
                    question: prompt_text,
                    answer: display_answer,
                    skipped,
                });
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn select_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        match self.runtime.set_active_model(&model_id) {
            Ok(canonical) => {
                self.selected_model_id = Some(canonical.clone());
                self.last_model_by_plane
                    .insert(skarn_protocol::PlaneId::native_skarn(), canonical.clone());
                if self.active_session_id.is_none()
                    && self.resolved_draft_plane().id.is_native_skarn()
                {
                    self.draft_model_id = Some(canonical.clone());
                }
                self.last_error = None;
                if let Some(sid) = self.active_session_id.clone() {
                    let has_turns = self
                        .active_session()
                        .is_some_and(|s| !s.messages.is_empty() || !s.timeline.is_empty());
                    if has_turns {
                        let env = self.envelope(
                            FrontendCommand::HandoffSessionModel {
                                session_id: sid.clone(),
                                target_model_id: canonical,
                                compact: false,
                            },
                            Some(sid),
                        );
                        let res = self.runtime.dispatch_result(env);
                        self.record_result(res);
                    }
                }
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    /// Atomically switch both execution plane and active model.
    ///
    /// When `active_session_id == None` (empty welcome screen), updates and persists
    /// the draft plane + model with zero error toast and zero empty ghost sessions.
    /// When `active_session_id == Some(id)`, switches the active session atomically
    /// and rolls back on failure.
    pub fn select_plane_and_model(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        model_id: String,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let prev_plane = self.active_session_plane();
        let prev_plane_id = prev_plane.id.clone();
        let prev_model_id = self.effective_model_id();
        if let Some(ref pm) = prev_model_id {
            let prev_eff = self
                .active_session()
                .and_then(|s| s.reasoning_effort.as_deref())
                .or_else(|| {
                    if self.active_session_id.is_none() {
                        self.draft_reasoning_effort.as_deref()
                    } else {
                        None
                    }
                });
            if let Some(eff) = prev_eff {
                let prev_cap = self.reasoning_capability_for_plane_model(&prev_plane, Some(pm));
                if let Some(valid) = resolve_effective_reasoning_effort(Some(eff), &prev_cap) {
                    self.last_effort_by_plane_model
                        .insert((prev_plane_id.clone(), pm.to_ascii_lowercase()), valid);
                }
            }
        }
        let switching_plane = prev_plane_id != plane_id;
        let has_session = self.active_session_id.is_some();

        if !has_session {
            let target_desc = match self.validate_plane_selectable(&plane_id) {
                Ok(merged) => merged.descriptor,
                Err(err) => {
                    if switching_plane {
                        self.push_toast(
                            ToastTone::Warn,
                            "Could not switch execution plane",
                            Some(err.message.clone()),
                            None,
                            cx,
                        );
                    }
                    cx.notify();
                    return Err(err);
                }
            };
            let prev_draft_plane = self.draft_plane_id.clone();
            let prev_draft_model = self.draft_model_id.clone();
            let prev_draft_effort = self.draft_reasoning_effort.clone();
            if plane_id.is_native_skarn() {
                match self.runtime.set_active_model(&model_id) {
                    Ok(canonical) => {
                        self.selected_model_id = Some(canonical.clone());
                        self.last_model_by_plane
                            .insert(plane_id.clone(), canonical.clone());
                        self.draft_plane_id = Some(plane_id.clone());
                        self.draft_reasoning_effort = self
                            .reconcile_reasoning_effort_for_plane_model(
                                &target_desc,
                                Some(&canonical),
                            );
                        self.draft_model_id = Some(canonical);
                        self.last_error = None;
                        self.persist_last_execution_plane(&plane_id);
                        cx.notify();
                        return Ok(());
                    }
                    Err(err) => {
                        self.draft_plane_id = prev_draft_plane;
                        self.draft_model_id = prev_draft_model;
                        self.draft_reasoning_effort = prev_draft_effort;
                        self.last_error = Some(err.message.clone());
                        cx.notify();
                        return Err(err);
                    }
                }
            }
            self.draft_plane_id = Some(plane_id.clone());
            self.draft_reasoning_effort =
                self.reconcile_reasoning_effort_for_plane_model(&target_desc, Some(&model_id));
            self.draft_model_id = Some(model_id.clone());
            self.last_model_by_plane.insert(plane_id.clone(), model_id);
            self.last_error = None;
            self.persist_last_execution_plane(&plane_id);
            cx.notify();
            return Ok(());
        }

        if switching_plane {
            if let Err(err) = self.set_session_plane(plane_id.clone()) {
                self.push_toast(
                    ToastTone::Warn,
                    "Could not switch execution plane",
                    Some(err.message.clone()),
                    None,
                    cx,
                );
                cx.notify();
                return Err(err);
            }
        }

        // External planes persist the session-scoped model directly without
        // mutating Native Skarn's global BYOK `settings.skarn.active_model`.
        if !plane_id.is_native_skarn() {
            let sid = self.active_session_id.clone().expect("checked above");
            match self.runtime.set_session_model_only(&sid, Some(&model_id)) {
                Ok(()) => {
                    self.last_model_by_plane
                        .insert(plane_id.clone(), model_id.clone());
                    if let Some(merged) = self.merged_plane(&plane_id) {
                        let next_effort = self.reconcile_reasoning_effort_for_plane_model(
                            &merged.descriptor,
                            Some(&model_id),
                        );
                        self.dispatch_session_reasoning_effort(&sid, next_effort);
                    }
                    self.last_error = None;
                    self.resync_from_runtime();
                    cx.notify();
                    return Ok(());
                }
                Err(err) => {
                    if switching_plane {
                        let _ = self.set_session_plane(prev_plane_id);
                    }
                    self.last_error = Some(err.message.clone());
                    self.resync_from_runtime();
                    cx.notify();
                    return Err(err);
                }
            }
        }

        match self.runtime.set_active_model(&model_id) {
            Ok(canonical) => {
                self.selected_model_id = Some(canonical.clone());
                self.last_model_by_plane
                    .insert(plane_id.clone(), canonical.clone());
                self.last_error = None;
                if plane_id.is_native_skarn() {
                    if let Some(sid) = self.active_session_id.clone() {
                        if let Some(merged) = self.merged_plane(&plane_id) {
                            let next_effort = self.reconcile_reasoning_effort_for_plane_model(
                                &merged.descriptor,
                                Some(&canonical),
                            );
                            self.dispatch_session_reasoning_effort(&sid, next_effort);
                        }
                        let has_turns = self
                            .active_session()
                            .is_some_and(|s| !s.messages.is_empty() || !s.timeline.is_empty());
                        if has_turns {
                            let env = self.envelope(
                                FrontendCommand::HandoffSessionModel {
                                    session_id: sid.clone(),
                                    target_model_id: canonical,
                                    compact: false,
                                },
                                Some(sid),
                            );
                            let res = self.runtime.dispatch_result(env);
                            self.record_result(res);
                        }
                    }
                }
                self.resync_from_runtime();
                cx.notify();
                Ok(())
            }
            Err(err) => {
                // Roll back plane switch so plane_id and model_id remain atomic.
                if switching_plane {
                    let _ = self.set_session_plane(prev_plane_id);
                }
                self.last_error = Some(err.message.clone());
                self.resync_from_runtime();
                cx.notify();
                Err(err)
            }
        }
    }

    pub fn set_reasoning_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        let plane = self.active_session_plane();
        let model_id = self.effective_model_id();
        let cap = self.reasoning_capability_for_plane_model(&plane, model_id.as_deref());
        let sanitized = effort
            .as_deref()
            .and_then(|e| resolve_effective_reasoning_effort(Some(e), &cap))
            .or(effort);
        if let (Some(ref m), Some(ref eff)) = (&model_id, &sanitized) {
            if let Some(valid) = resolve_effective_reasoning_effort(Some(eff.as_str()), &cap) {
                self.last_effort_by_plane_model
                    .insert((plane.id.clone(), m.to_ascii_lowercase()), valid);
            }
        }
        let Some(sid) = self.active_session_id.clone() else {
            self.draft_reasoning_effort = sanitized;
            cx.notify();
            return;
        };
        self.dispatch_session_reasoning_effort(&sid, sanitized);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn compact_active_context(&mut self, cx: &mut Context<Self>) {
        let Some(sid) = self.active_session_id.clone() else {
            return;
        };
        let Some(model_id) = self.effective_model_id() else {
            self.last_error = Some("Select a model before compacting context.".to_string());
            cx.notify();
            return;
        };
        let env = self.envelope(
            FrontendCommand::HandoffSessionModel {
                session_id: sid.clone(),
                target_model_id: model_id,
                compact: true,
            },
            Some(sid),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Dual-Window IDE Workspace, Explorer, Editor, Git & LSP Methods
    // -----------------------------------------------------------------------

    pub fn runtime(&self) -> Arc<SkarnRuntime> {
        Arc::clone(&self.runtime)
    }

    pub fn preferred_startup_surface(&self) -> StartupSurface {
        self.startup_surface
    }

    pub fn record_surface_focus(&self, surface: AppSurface) {
        self.runtime.record_surface_focus(surface);
    }

    pub fn workspace_root(&self) -> Option<&str> {
        self.bootstrap.workspace.root.as_deref()
    }

    /// Explicit workspace representation: `None` means `Scratch (No Project)` mode.
    pub fn active_project(&self) -> Option<WorkspaceProject> {
        let raw_root = self.bootstrap.workspace.root.as_deref()?.trim();
        if raw_root.is_empty() {
            return None;
        }
        let root = skarn_fs::strip_verbatim_prefix(raw_root).into_owned();
        let raw_name = self.bootstrap.workspace.display_name.trim();
        let name = if raw_name.is_empty() || raw_name == "No workspace open" {
            skarn_settings::project_basename(Path::new(&root))
        } else {
            raw_name.to_string()
        };
        Some(WorkspaceProject {
            root,
            name,
            branch: self.git_branch.clone(),
            is_git_repo: self.git_is_repo,
        })
    }

    pub fn is_scratch_mode(&self) -> bool {
        self.active_project().is_none()
    }

    pub fn workspace_display_name(&self) -> String {
        self.active_project()
            .map(|p| p.name)
            .unwrap_or_else(|| "Scratch".to_string())
    }

    /// Compact grounding label for composer badge & workspace switchers.
    pub fn workspace_badge_label(&self) -> String {
        match self.active_project() {
            Some(proj) => match proj.branch.as_deref().filter(|b| !b.is_empty()) {
                Some(branch) => format!("{} · {branch}", proj.name),
                None => proj.name,
            },
            None => "Scratch · No Project".to_string(),
        }
    }

    /// Deduplicated, verbatim-stripped recent project list ordered newest-first.
    pub fn recent_workspace_entries(&self) -> Vec<RecentWorkspaceEntry> {
        let active_key = self.active_project().map(|p| project_key(Some(&p.root)));
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_path = |raw: &str, name_hint: Option<&str>| {
            let clean = skarn_fs::strip_verbatim_prefix(raw.trim()).into_owned();
            if clean.is_empty() {
                return;
            }
            let key = project_key(Some(&clean));
            if !seen.insert(key.clone()) {
                return;
            }
            let name = name_hint
                .map(str::trim)
                .filter(|n| !n.is_empty() && *n != "No workspace open")
                .map(str::to_string)
                .unwrap_or_else(|| skarn_settings::project_basename(Path::new(&clean)));
            let is_trusted = self.runtime.is_workspace_trusted(Path::new(&clean));
            out.push(RecentWorkspaceEntry {
                is_active: active_key.as_deref() == Some(key.as_str()),
                path: clean,
                name,
                is_trusted,
            });
        };
        for p in &self.recent_workspaces {
            push_path(p, None);
        }
        for p in &self.bootstrap.recent_projects {
            push_path(&p.path, Some(&p.name));
        }
        out.truncate(skarn_settings::MAX_RECENT_PROJECTS);
        out
    }

    pub fn set_folder_picker_hook(&mut self, hook: FolderPickerHook) {
        self.folder_picker_hook = Some(hook);
    }

    fn record_recent_workspace(&mut self, clean_root: &str) {
        let clean = skarn_fs::strip_verbatim_prefix(clean_root.trim()).into_owned();
        if clean.is_empty() {
            return;
        }
        let key = project_key(Some(&clean));
        self.recent_workspaces
            .retain(|p| project_key(Some(p)) != key);
        self.recent_workspaces.insert(0, clean.clone());
        self.recent_workspaces
            .truncate(skarn_settings::MAX_RECENT_PROJECTS);
        self.last_workspace = Some(PathBuf::from(clean));
    }

    fn sync_workspace_from_bootstrap(&mut self) {
        self.file_tree = self.bootstrap.file_tree.clone();
        self.file_tree_revision = self.file_tree_revision.wrapping_add(1);
        self.open_buffers = self.bootstrap.buffers.clone();
        self.active_buffer_id = self.bootstrap.active_buffer_id.clone();
        self.git_status = self.bootstrap.git.clone();
        self.diagnostics = self.bootstrap.diagnostics.clone();
        self.lsp_servers = self.bootstrap.lsp_servers.clone();
        self.scoped_grants = self.bootstrap.scoped_grants.clone();
        for w in &self.bootstrap.workflows {
            if !self.workflow_runs.iter().any(|r| r.run_id == w.run_id) {
                self.workflow_runs.push(WorkflowRunDto {
                    run_id: w.run_id.clone(),
                    name: w.name.clone(),
                    status: w.status,
                    phases: w
                        .phases
                        .iter()
                        .map(|name| skarn_protocol::WorkflowPhaseDto {
                            name: name.clone(),
                            status: w.status,
                        })
                        .collect(),
                    steps: w.steps.clone(),
                    reports: w.reports.clone(),
                    artifacts: w.artifacts.clone(),
                    phase_usage: w.phase_usage.clone(),
                    tokens: w.tokens,
                    cost_usd: w.cost_usd,
                    max_cost_usd: 5.0,
                    error: w.detail.clone(),
                });
            }
        }

        // Keep open diff tabs intact while pruning closed file tabs.
        let valid_ids: HashSet<BufferId> = self
            .open_buffers
            .iter()
            .map(|b| b.buffer_id.clone())
            .collect();
        self.open_tabs.retain(|tab| match tab {
            EditorTabKind::File(id) => valid_ids.contains(id),
            EditorTabKind::Diff { .. } | EditorTabKind::Binary { .. } => true,
        });
        for buf in &self.open_buffers {
            let tab = EditorTabKind::File(buf.buffer_id.clone());
            if !self.open_tabs.contains(&tab) {
                self.open_tabs.push(tab);
            }
        }
        if let Some(active) = &self.active_tab {
            if !self.open_tabs.contains(active) {
                self.active_tab = self
                    .active_buffer_id
                    .clone()
                    .map(EditorTabKind::File)
                    .or_else(|| self.open_tabs.first().cloned());
            }
        } else {
            self.active_tab = self
                .active_buffer_id
                .clone()
                .map(EditorTabKind::File)
                .or_else(|| self.open_tabs.first().cloned());
        }

        self.reload_git_repo_entries();
    }

    fn upsert_buffer_snapshot(&mut self, buf: BufferSnapshotDto) {
        if let Some(existing) = self
            .open_buffers
            .iter_mut()
            .find(|b| b.buffer_id == buf.buffer_id)
        {
            *existing = buf.clone();
        } else {
            self.open_buffers.push(buf.clone());
        }
        let tab = EditorTabKind::File(buf.buffer_id);
        if !self.open_tabs.contains(&tab) {
            self.open_tabs.push(tab);
        }
    }

    pub fn reload_git_repo_entries(&mut self) {
        let (is_repo, entries, branch, diff_stats) =
            read_git_repo_entries(self.active_effective_workspace_root());
        self.git_is_repo = is_repo;
        self.git_entries = entries;
        self.git_diff_stats = diff_stats;
        if branch.is_some() {
            self.git_branch = branch;
        } else if self.git_status.branch.is_some() {
            self.git_branch = self.git_status.branch.clone();
        } else if !is_repo {
            self.git_branch = None;
        }
    }

    pub fn buffer_by_id(&self, id: &BufferId) -> Option<&BufferSnapshotDto> {
        self.open_buffers.iter().find(|b| &b.buffer_id == id)
    }

    pub fn active_buffer(&self) -> Option<&BufferSnapshotDto> {
        match &self.active_tab {
            Some(EditorTabKind::File(id)) => self.buffer_by_id(id),
            _ => self
                .active_buffer_id
                .as_ref()
                .and_then(|id| self.buffer_by_id(id)),
        }
    }

    pub fn diagnostics_for_path(&self, rel_path: &str) -> Vec<&DiagnosticDto> {
        let norm = rel_path.replace('\\', "/");
        self.diagnostics
            .iter()
            .filter(|d| d.path.as_str().replace('\\', "/") == norm)
            .collect()
    }

    pub fn diagnostic_counts(&self, rel_path: Option<&str>) -> (usize, usize) {
        let norm = rel_path.map(|p| p.replace('\\', "/"));
        let mut errors = 0usize;
        let mut warnings = 0usize;
        for d in &self.diagnostics {
            if let Some(target) = &norm {
                if d.path.as_str().replace('\\', "/") != *target {
                    continue;
                }
            }
            match d.severity {
                DiagnosticSeverity::Error => errors += 1,
                DiagnosticSeverity::Warning => warnings += 1,
                _ => {}
            }
        }
        (errors, warnings)
    }

    pub fn open_folder_at(&mut self, root: String, cx: &mut Context<Self>) {
        let clean_root = skarn_fs::strip_verbatim_prefix(root.trim()).into_owned();
        let prev_missing = self
            .active_session()
            .and_then(|s| s.project_path.clone().map(|p| (s.session_id.clone(), p)))
            .filter(|(_, p)| {
                let norm = skarn_fs::strip_verbatim_prefix(p.trim());
                !norm.is_empty() && !Path::new(norm.as_ref()).is_dir()
            });
        let env = self.envelope(FrontendCommand::OpenFolderAt { root: clean_root }, None);
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.trust_banner_dismissed_for = None;
        self.pending_untrusted_recovery = None;
        self.resync_from_runtime();
        self.permission_mode = self.runtime.effective_permission_mode();
        if ok {
            if let Some((sid, missing_path)) = prev_missing {
                self.relinked_missing_folder_sessions
                    .insert(sid, missing_path);
            }
            if let Some(ws_root) = self.workspace_root().map(str::to_string) {
                self.record_recent_workspace(&ws_root);
                self.save_gpui_preferences();
            }
        }
        cx.notify();
    }

    /// Detach the active workspace and return cleanly to `Scratch (No Project)`
    /// mode without closing open peer windows or wiping chat history.
    pub fn close_project(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::CloseFolder, None);
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.open_buffers.clear();
        self.active_buffer_id = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.git_entries.clear();
        self.git_branch = None;
        self.git_is_repo = false;
        self.git_diff_stats = WorkingTreeDiffStats::default();
        self.trust_banner_dismissed_for = None;
        self.pending_untrusted_recovery = None;
        self.resync_from_runtime();
        self.permission_mode = self.runtime.effective_permission_mode();
        if ok {
            self.last_workspace = None;
            self.save_gpui_preferences();
            self.push_toast(
                ToastTone::Info,
                "Project closed",
                Some("Returned to Scratch (No Project) mode.".into()),
                None,
                cx,
            );
        }
        cx.notify();
    }

    /// Open the native OS directory picker via GPUI `cx.prompt_for_paths`,
    /// or invoke the registered headless hook when running in tests.
    pub fn prompt_open_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(hook) = self.folder_picker_hook.clone() {
            if let Some(path) = hook() {
                self.open_folder_at(skarn_fs::display_path(&path), cx);
            }
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Project Folder".into()),
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(path) = paths.into_iter().next() {
                    let clean = skarn_fs::display_path(&path);
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.open_folder_at(clean, cx);
                    });
                }
            }
        })
        .detach();
    }

    /// Create and attach an isolated Git worktree for a parallel session so
    /// concurrent sessions do not collide on the main checkout.
    pub fn new_session_in_worktree(&mut self, cx: &mut Context<Self>) {
        let Some(root_str) = self.workspace_root().map(str::to_string) else {
            self.push_toast(
                ToastTone::Warn,
                "No project open",
                Some("Open a Git repository before creating a worktree session.".into()),
                None,
                cx,
            );
            return;
        };
        let root_path = PathBuf::from(&root_str);
        let short_id = Uuid::new_v4().simple().to_string()[..6].to_string();
        let repo_name = skarn_settings::project_basename(&root_path);
        let wt_name = format!("{repo_name}-wt-{short_id}");
        let branch_name = format!("skarn/session-{short_id}");
        let parent_dir = root_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root_path.clone());
        let target_dir = parent_dir.join(".skarn-worktrees").join(&wt_name);

        self.push_toast(
            ToastTone::Info,
            "Creating worktree…",
            Some(branch_name.clone()),
            None,
            cx,
        );

        let bg = cx.background_executor().clone();
        let branch_for_task = branch_name.clone();
        let task = bg.spawn(async move {
            let repo = skarn_git::GitRepo::open(&root_path)
                .map_err(|err| ("Not a Git repository", err.to_string()))?;
            repo.create_worktree(&wt_name, &branch_for_task, &target_dir)
                .map_err(|err| {
                    (
                        "Could not create worktree",
                        skarn_fs::scrub_verbatim_prefixes(&err.to_string()),
                    )
                })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |bridge, cx| match result {
                Ok(wt_path) => {
                    let display_wt = skarn_fs::display_path(&wt_path);
                    bridge.open_folder_at(display_wt.clone(), cx);
                    bridge.new_session(cx);
                    bridge.push_toast(
                        ToastTone::Ok,
                        format!("Worktree created: {branch_name}"),
                        Some(display_wt),
                        None,
                        cx,
                    );
                }
                Err((title, detail)) => {
                    bridge.push_toast(
                        ToastTone::Error,
                        title,
                        Some(detail),
                        Some(SoundCue::Error),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::RefreshTree, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn open_file_tab(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.last_error = Some(format!("Invalid workspace path: {normalized}"));
            cx.notify();
            return;
        };
        let env = self.envelope(
            FrontendCommand::OpenFile {
                path: ws_path.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if let Err(err) = res {
            if err.code == "binary_file" {
                let size_bytes = self
                    .workspace_root()
                    .and_then(|root| std::fs::metadata(Path::new(root).join(&normalized)).ok())
                    .map(|m| m.len())
                    .unwrap_or(0);
                let tab = EditorTabKind::Binary {
                    path: ws_path,
                    size_bytes,
                    file_type: binary_file_type_label(&normalized).to_string(),
                };
                if !self.open_tabs.iter().any(|existing| match existing {
                    EditorTabKind::Binary { path, .. } => {
                        path.as_str().replace('\\', "/") == normalized
                    }
                    _ => false,
                }) {
                    self.open_tabs.push(tab.clone());
                }
                self.active_tab = Some(tab);
                self.last_error = None;
                cx.notify();
                return;
            }
            self.last_error = Some(err.message);
            cx.notify();
            return;
        }
        self.last_error = None;
        self.resync_from_runtime();
        if let Some(buf) = self
            .open_buffers
            .iter()
            .find(|b| b.path.as_str().replace('\\', "/") == normalized)
        {
            let id = buf.buffer_id.clone();
            self.active_buffer_id = Some(id.clone());
            self.active_tab = Some(EditorTabKind::File(id.clone()));
            let _ = self.runtime.dispatch_result(
                self.envelope(FrontendCommand::SetActiveBuffer { buffer_id: id }, None),
            );
        }
        cx.notify();
    }

    pub fn set_active_tab(&mut self, tab: EditorTabKind, cx: &mut Context<Self>) {
        if let EditorTabKind::File(ref id) = tab {
            self.active_buffer_id = Some(id.clone());
            let _ = self.runtime.dispatch_result(self.envelope(
                FrontendCommand::SetActiveBuffer {
                    buffer_id: id.clone(),
                },
                None,
            ));
        }
        self.active_tab = Some(tab);
        cx.notify();
    }

    pub fn close_tab(&mut self, tab: &EditorTabKind, cx: &mut Context<Self>) {
        if let Some(idx) = self.open_tabs.iter().position(|t| t == tab) {
            self.open_tabs.remove(idx);
            if let EditorTabKind::File(id) = tab {
                let _ = self.runtime.dispatch_result(self.envelope(
                    FrontendCommand::CloseBuffer {
                        buffer_id: id.clone(),
                    },
                    None,
                ));
                self.open_buffers.retain(|b| &b.buffer_id != id);
            } else if let EditorTabKind::Diff { path, staged } = tab {
                self.diffs.remove(&(path.as_str().to_string(), *staged));
            }
            if self.active_tab.as_ref() == Some(tab) {
                let next = if self.open_tabs.is_empty() {
                    None
                } else {
                    let pick = idx.min(self.open_tabs.len() - 1);
                    Some(self.open_tabs[pick].clone())
                };
                self.active_tab = next.clone();
                if let Some(EditorTabKind::File(id)) = next {
                    self.active_buffer_id = Some(id);
                } else {
                    self.active_buffer_id = None;
                }
            }
            cx.notify();
        }
    }

    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.active_tab.clone() {
            self.close_tab(&active, cx);
        }
    }

    pub fn apply_buffer_text(
        &mut self,
        buffer_id: &BufferId,
        new_text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((version, change)) = self
            .buffer_by_id(buffer_id)
            .and_then(|b| compute_minimal_text_change(&b.text, new_text).map(|c| (b.version, c)))
        else {
            return false;
        };
        let env = self.envelope(
            FrontendCommand::ApplyEditorChange {
                buffer_id: buffer_id.clone(),
                version,
                changes: vec![change.clone()],
            },
            None,
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                if let Some(buf) = self
                    .open_buffers
                    .iter_mut()
                    .find(|b| &b.buffer_id == buffer_id)
                {
                    buf.text = new_text.to_string();
                    buf.version = version.saturating_add(1);
                    buf.dirty = true;
                }
                self.last_error = None;
                cx.notify();
                true
            }
            Err(err) => {
                self.last_error = Some(err.message.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Save failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn save_buffer(&mut self, buffer_id: &BufferId, cx: &mut Context<Self>) -> bool {
        let env = self.envelope(
            FrontendCommand::SaveBuffer {
                buffer_id: buffer_id.clone(),
            },
            None,
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                self.last_error = None;
                if let Some(buf) = self
                    .open_buffers
                    .iter_mut()
                    .find(|b| &b.buffer_id == buffer_id)
                {
                    buf.dirty = false;
                }
                self.resync_from_runtime();
                cx.notify();
                true
            }
            Err(err) => {
                self.last_error = Some(err.message.clone());
                self.push_toast(
                    ToastTone::Error,
                    "Save failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn save_active_buffer(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(EditorTabKind::File(id)) = self.active_tab.clone() else {
            return false;
        };
        self.save_buffer(&id, cx)
    }

    pub fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.reload_git_repo_entries();
        self.resync_from_runtime();
        // Refresh any open diff tabs so stage/unstage/edit changes show immediately.
        let open_diff_keys: Vec<(WorkspacePath, bool)> = self
            .diffs
            .values()
            .map(|d| (d.path.clone(), d.staged))
            .collect();
        for (path, staged) in open_diff_keys {
            self.load_git_diff_into_cache(&path, staged);
        }
        cx.notify();
    }

    pub fn git_stage(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitStage { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = None;
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_unstage(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitUnstage { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = None;
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_discard(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.git_feedback = Some(Err(format!("Invalid path: {rel_path}")));
            cx.notify();
            return;
        };
        let res = self
            .runtime
            .dispatch_result(self.envelope(FrontendCommand::GitDiscard { path: ws_path }, None));
        match res {
            Ok(_) => {
                self.git_feedback = Some(Ok(format!("Discarded changes in {normalized}.")));
                self.refresh_git(cx);
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message));
                cx.notify();
            }
        }
    }

    pub fn git_commit(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            self.git_feedback = Some(Err("Commit message cannot be empty.".to_string()));
            cx.notify();
            return false;
        }
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitCommit {
                message: trimmed.to_string(),
            },
            None,
        ));
        match res {
            Ok(_) => {
                let short_sha = self.latest_git_short_sha();
                let summary = match short_sha {
                    Some(sha) => format!("Committed {sha}"),
                    None => format!("Committed: {trimmed}"),
                };
                self.git_feedback = Some(Ok(summary.clone()));
                self.push_toast(ToastTone::Ok, summary, Some(trimmed.to_string()), None, cx);
                self.refresh_git(cx);
                true
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    fn latest_git_short_sha(&self) -> Option<String> {
        let root = self.bootstrap.workspace.root.as_deref()?;
        let repo = skarn_git::GitRepo::open(Path::new(root)).ok()?;
        let commits = repo.log(1, None).ok()?;
        commits.into_iter().next().map(|c| c.short_id)
    }

    /// Commit staged changes (or stage all tracked/untracked workspace changes when
    /// nothing is staged yet) from the Right Inspector `Changes` rail, honoring
    /// workspace trust and refreshing status immediately.
    pub fn commit_workspace_changes(&mut self, message: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = message.trim();
        if trimmed.is_empty() || self.git_op_in_flight {
            return false;
        }
        if !self.is_active_workspace_trusted() {
            let reason = "Trust this workspace to allow file edits and commands";
            self.trigger_untrusted_recovery(reason, None);
            self.git_feedback = Some(Err("Trust this workspace to commit changes.".to_string()));
            self.push_toast(
                ToastTone::Warn,
                "Workspace trust required",
                Some("Trust this workspace to commit changes.".to_string()),
                None,
                cx,
            );
            cx.notify();
            return false;
        }
        self.git_op_in_flight = true;
        cx.notify();

        let has_staged = self.git_entries.iter().any(|e| e.is_staged());
        if !has_staged {
            let stage_res = self
                .runtime
                .dispatch_result(self.envelope(FrontendCommand::GitStageAll, None));
            if let Err(err) = stage_res {
                self.git_op_in_flight = false;
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                cx.notify();
                return false;
            }
        }

        let commit_res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitCommit {
                message: trimmed.to_string(),
            },
            None,
        ));
        self.git_op_in_flight = false;
        match commit_res {
            Ok(_) => {
                let short_sha = self.latest_git_short_sha();
                let summary = match short_sha {
                    Some(sha) => format!("Committed {sha}"),
                    None => format!("Committed: {trimmed}"),
                };
                self.git_feedback = Some(Ok(summary.clone()));
                self.push_toast(ToastTone::Ok, summary, Some(trimmed.to_string()), None, cx);
                self.refresh_git(cx);
                true
            }
            Err(err) => {
                self.git_feedback = Some(Err(err.message.clone()));
                self.push_toast(
                    ToastTone::Error,
                    "Commit failed",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
                self.refresh_git(cx);
                false
            }
        }
    }

    pub fn record_editor_handoff(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        self.last_editor_handoff_path = Some(rel_path.replace('\\', "/"));
        self.open_file_tab(rel_path, cx);
    }

    pub fn trigger_untrusted_recovery(
        &mut self,
        reason: impl Into<String>,
        requested_mode: Option<AgentModeDto>,
    ) {
        let Some(proj) = self.active_project() else {
            return;
        };
        if self.is_active_workspace_trusted() {
            return;
        }
        self.pending_untrusted_recovery = Some(PendingUntrustedRecovery {
            reason: reason.into(),
            requested_mode,
            workspace_key: project_key(Some(&proj.root)),
        });
    }

    pub fn active_recovery_state(&self) -> Option<ComposerRecoveryState> {
        let session = self.active_session()?;

        // 1. Workspace folder missing on disk (highest priority).
        if let Some(proj_path) = session.project_path.as_deref() {
            let clean = skarn_fs::strip_verbatim_prefix(proj_path.trim()).into_owned();
            let already_relinked = self
                .relinked_missing_folder_sessions
                .get(&session.session_id)
                .is_some_and(|old| project_key(Some(old)) == project_key(Some(&clean)));
            if !clean.is_empty() && !already_relinked && !self.dir_exists_cached(&clean) {
                return Some(ComposerRecoveryState::FolderMissing {
                    path: clean,
                    session_id: session.session_id.clone(),
                });
            }
        } else if let Some(root) = self.workspace_root() {
            let clean = skarn_fs::strip_verbatim_prefix(root.trim()).into_owned();
            if !clean.is_empty() && !self.dir_exists_cached(&clean) {
                return Some(ComposerRecoveryState::FolderMissing {
                    path: clean,
                    session_id: session.session_id.clone(),
                });
            }
        }

        // 2. Workspace trust required (resolves PR #13 follow-up inline).
        if let Some(proj) = self.active_project() {
            if !self.is_active_workspace_trusted() {
                let ws_key = project_key(Some(&proj.root));
                if let Some(pending) = self.pending_untrusted_recovery.as_ref() {
                    if pending.workspace_key == ws_key {
                        return Some(ComposerRecoveryState::WorkspaceUntrusted {
                            reason: pending.reason.clone(),
                            requested_mode: pending.requested_mode,
                        });
                    }
                }
                if let Some(err) = session.last_error.as_ref() {
                    if is_untrusted_error(&err.code, &err.message) {
                        let sig = format!("{}:{}", err.code, err.message);
                        if self.dismissed_turn_error_for.as_ref()
                            != Some(&(session.session_id.clone(), sig))
                        {
                            return Some(ComposerRecoveryState::WorkspaceUntrusted {
                                reason: "Trust this workspace to allow file edits and commands"
                                    .to_string(),
                                requested_mode: None,
                            });
                        }
                    }
                }
            }
        }

        // 3. Branch drift relative to the session's recorded starting/expected branch.
        if let Some(proj) = self.active_project() {
            let same_workspace = match session.project_path.as_deref() {
                Some(p) => project_key(Some(p)) == project_key(Some(&proj.root)),
                None => true,
            };
            if same_workspace && self.git_is_repo {
                if let (Some(expected), Some(current)) = (
                    session
                        .branch_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                    self.git_branch
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty()),
                ) {
                    if expected != current {
                        return Some(ComposerRecoveryState::BranchDrifted {
                            session_id: session.session_id.clone(),
                            expected: expected.to_string(),
                            current: current.to_string(),
                        });
                    }
                }
            }
        }

        // 4. Most recent turn failed due to provider/auth/model error.
        if !self.is_active_turn_running() {
            if let Some(err) = session.last_error.as_ref() {
                if !is_untrusted_error(&err.code, &err.message) {
                    let sig = format!("{}:{}", err.code, err.message);
                    if self.dismissed_turn_error_for.as_ref()
                        != Some(&(session.session_id.clone(), sig))
                    {
                        let last_user = session
                            .messages
                            .iter()
                            .rev()
                            .find(|m| m.role == skarn_protocol::MessageRole::User);
                        return Some(ComposerRecoveryState::TurnFailed {
                            session_id: session.session_id.clone(),
                            message: compact_human_error(&err.message),
                            retry_message_id: last_user.map(|m| m.message_id.clone()),
                            retry_prompt: last_user.map(|m| m.text.clone()),
                        });
                    }
                }
            }
        }

        None
    }

    pub fn dismiss_recovery_bar(&mut self, cx: &mut Context<Self>) {
        match self.active_recovery_state() {
            Some(ComposerRecoveryState::WorkspaceUntrusted { .. }) => {
                self.pending_untrusted_recovery = None;
                if let Some(session) = self.active_session() {
                    if let Some(err) = session.last_error.as_ref() {
                        if is_untrusted_error(&err.code, &err.message) {
                            let sig = format!("{}:{}", err.code, err.message);
                            self.dismissed_turn_error_for = Some((session.session_id.clone(), sig));
                        }
                    }
                }
                cx.notify();
            }
            Some(ComposerRecoveryState::TurnFailed { session_id, .. }) => {
                if let Some(session) = self
                    .snapshot
                    .sessions
                    .iter()
                    .find(|s| s.session_id == session_id)
                {
                    if let Some(err) = session.last_error.as_ref() {
                        let sig = format!("{}:{}", err.code, err.message);
                        self.dismissed_turn_error_for = Some((session_id, sig));
                    }
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn restore_expected_branch(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ComposerRecoveryState::BranchDrifted { expected, .. }) =
            self.active_recovery_state()
        else {
            return false;
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::GitSwitchBranch {
                name: expected.clone(),
            },
            None,
        ));
        match res {
            Ok(_) => {
                self.last_error = None;
                self.refresh_git(cx);
                self.push_toast(
                    ToastTone::Ok,
                    format!("Restored branch {expected}"),
                    None,
                    None,
                    cx,
                );
                true
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Warn,
                    format!("Could not switch to {expected}"),
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn keep_current_branch(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ComposerRecoveryState::BranchDrifted {
            session_id,
            current,
            ..
        }) = self.active_recovery_state()
        else {
            return false;
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::SetSessionExpectedBranch {
                session_id: session_id.clone(),
                branch_name: Some(current.clone()),
            },
            Some(session_id.clone()),
        ));
        match res {
            Ok(_) => {
                if let Some(session) = self
                    .snapshot
                    .sessions
                    .iter_mut()
                    .find(|s| s.session_id == session_id)
                {
                    session.branch_name = Some(current.clone());
                }
                self.resync_from_runtime();
                cx.notify();
                true
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Warn,
                    "Could not update session branch",
                    Some(err.message),
                    None,
                    cx,
                );
                cx.notify();
                false
            }
        }
    }

    pub fn retry_prompt_for_turn(&mut self, prompt: String, cx: &mut Context<Self>) -> bool {
        if self.is_active_turn_running() || prompt.trim().is_empty() {
            return false;
        }
        self.dismissed_turn_error_for = None;
        self.send_prompt(prompt, cx);
        true
    }

    pub fn retry_last_failed_turn(&mut self, cx: &mut Context<Self>) {
        let Some(ComposerRecoveryState::TurnFailed {
            session_id,
            retry_message_id,
            retry_prompt,
            ..
        }) = self.active_recovery_state()
        else {
            return;
        };
        self.dismissed_turn_error_for = None;
        if let Some(message_id) = retry_message_id {
            let res = self.runtime.dispatch_result(self.envelope(
                FrontendCommand::RetryMessage {
                    session_id: session_id.clone(),
                    message_id,
                },
                Some(session_id.clone()),
            ));
            match res {
                Ok(_) => {
                    self.pending_turn_start_ms.insert(session_id, now_unix_ms());
                    self.ensure_turn_timer(cx);
                    self.resync_from_runtime();
                    cx.notify();
                }
                Err(err) => {
                    self.last_error = Some(err.message.clone());
                    self.push_toast(
                        ToastTone::Warn,
                        "Retry unavailable",
                        Some(err.message),
                        None,
                        cx,
                    );
                    cx.notify();
                }
            }
            return;
        }
        if let Some(prompt) = retry_prompt.filter(|p| !p.trim().is_empty()) {
            self.send_prompt(prompt, cx);
        }
    }

    fn load_git_diff_into_cache(&mut self, path: &WorkspacePath, staged: bool) {
        let mut file_diff = skarn_git::FileDiff::default();
        if let Some(root) = self.active_effective_workspace_root() {
            if let Ok(repo) = skarn_git::GitRepo::open(Path::new(root)) {
                let rel = Path::new(path.as_str());
                let res = if staged {
                    repo.diff_index(rel)
                } else {
                    repo.diff_workdir(rel)
                };
                if let Ok(d) = res {
                    file_diff = d;
                }
            }
        }
        let fallback_unified = file_diff.to_unified();
        self.diffs.insert(
            (path.as_str().to_string(), staged),
            ActiveDiffState {
                path: path.clone(),
                staged,
                file_diff,
                fallback_unified,
            },
        );
    }

    pub fn open_git_diff_tab(&mut self, rel_path: &str, staged: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            self.git_feedback = Some(Err(format!("Invalid diff path: {normalized}")));
            cx.notify();
            return;
        };
        self.load_git_diff_into_cache(&ws_path, staged);
        let tab = EditorTabKind::Diff {
            path: ws_path,
            staged,
        };
        if !self.open_tabs.contains(&tab) {
            self.open_tabs.push(tab.clone());
        }
        self.active_tab = Some(tab);
        self.agents_selected_diff = Some((normalized, staged));
        cx.notify();
    }

    pub fn select_agents_diff(&mut self, rel_path: &str, staged: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        let Ok(ws_path) = WorkspacePath::new(normalized.clone()) else {
            return;
        };
        self.load_git_diff_into_cache(&ws_path, staged);
        self.agents_selected_diff = Some((normalized, staged));
        cx.notify();
    }

    pub fn clear_agents_diff(&mut self, cx: &mut Context<Self>) {
        self.agents_selected_diff = None;
        cx.notify();
    }

    pub fn diff_for(&self, rel_path: &str, staged: bool) -> Option<&ActiveDiffState> {
        let normalized = rel_path.replace('\\', "/");
        self.diffs.get(&(normalized, staged))
    }

    pub fn toggle_quick_open(&mut self, cx: &mut Context<Self>) {
        self.quick_open_visible = !self.quick_open_visible;
        cx.notify();
    }

    pub fn close_quick_open(&mut self, cx: &mut Context<Self>) {
        if self.quick_open_visible {
            self.quick_open_visible = false;
            cx.notify();
        }
    }

    pub fn open_command_palette(&mut self, cx: &mut Context<Self>) {
        self.command_palette_open = true;
        self.quick_open_visible = false;
        cx.notify();
    }

    pub fn close_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette_open {
            self.command_palette_open = false;
            cx.notify();
        }
    }

    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        if self.command_palette_open {
            self.close_command_palette(cx);
        } else {
            self.open_command_palette(cx);
        }
    }

    pub fn toggle_frame_timing_hud(&mut self, cx: &mut Context<Self>) {
        self.frame_timing_hud_visible = !self.frame_timing_hud_visible;
        cx.notify();
    }

    pub fn live_sidebar_width_px(&self) -> f32 {
        f32::from_bits(
            self.live_sidebar_width_bits
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub fn set_live_sidebar_width_px(&self, width_px: f32) {
        self.live_sidebar_width_bits.store(
            width_px.max(0.0).to_bits(),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    pub fn close_folder(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::CloseFolder, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.file_preview = None;
        self.git_feedback = None;
        self.resync_from_runtime();
        cx.notify();
    }

    /// Open a modified file from an inline turn file-change pill.
    /// In `AgentsWindow` opens the Right Inspector readable `FilePreviewPaneView` (`Preview | Diff`);
    /// in `EditorWindow` opens or focuses its diff tab in the center workbench.
    fn upsert_turn_checkpoint(&mut self, summary: TurnCheckpointSummaryDto) {
        self.turn_checkpoints
            .retain(|cp| !(cp.session_id == summary.session_id && cp.turn_id == summary.turn_id));
        self.turn_checkpoints.push(summary);
        self.transcript_epoch = self.transcript_epoch.wrapping_add(1);
    }

    pub fn checkpoint_for_turn(
        &self,
        session_id: &SessionId,
        turn_id: &str,
    ) -> Option<&TurnCheckpointSummaryDto> {
        self.turn_checkpoints
            .iter()
            .find(|cp| &cp.session_id == session_id && cp.turn_id.as_str() == turn_id)
    }

    /// Returns `true` iff `(session_id, turn_id)` has a valid, un-undone, conflict-free
    /// checkpoint in `skarn-runtime` with no later non-undone checkpoint or dirty buffer
    /// touching any of the same workspace files.
    pub fn is_checkpoint_safely_undoable(&self, session_id: &SessionId, turn_id: &str) -> bool {
        let Some((idx, cp)) = self
            .turn_checkpoints
            .iter()
            .enumerate()
            .find(|(_, cp)| &cp.session_id == session_id && cp.turn_id.as_str() == turn_id)
        else {
            return false;
        };
        if cp.undone || !cp.conflicts.is_empty() || cp.files.is_empty() {
            return false;
        }
        let norm = |p: &str| {
            let replaced = p.replace('\\', "/");
            #[cfg(windows)]
            {
                replaced.to_ascii_lowercase()
            }
            #[cfg(not(windows))]
            {
                replaced
            }
        };
        let touched: HashSet<String> = cp.files.iter().map(|f| norm(&f.path)).collect();
        // Invalidate if any later non-undone checkpoint in the same session edited the same file.
        for (other_idx, other) in self.turn_checkpoints.iter().enumerate() {
            if other_idx == idx || &other.session_id != session_id || other.undone {
                continue;
            }
            let is_later = other.created_at_ms > cp.created_at_ms
                || (other.created_at_ms == cp.created_at_ms && other_idx > idx);
            if is_later && other.files.iter().any(|f| touched.contains(&norm(&f.path))) {
                return false;
            }
        }
        // Also bail cleanly if an open editor buffer for any touched file has unsaved edits.
        !self
            .open_buffers
            .iter()
            .any(|b| b.dirty && touched.contains(&norm(b.path.as_str())))
    }

    /// Dispatch safe atomic `UndoAgentTurn` via `skarn-runtime` / `TurnCheckpointStore`.
    pub fn undo_agent_turn(
        &mut self,
        session_id: SessionId,
        turn_id: TurnId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let file_count = self
            .checkpoint_for_turn(&session_id, turn_id.as_str())
            .map(|cp| cp.files.len())
            .unwrap_or(0);
        let env = self.envelope(
            FrontendCommand::UndoAgentTurn {
                session_id: session_id.clone(),
                turn_id,
            },
            Some(session_id),
        );
        match self.runtime.dispatch_result(env) {
            Ok(_) => {
                self.resync_from_runtime();
                self.reload_git_repo_entries();
                self.push_toast(
                    ToastTone::Ok,
                    format!(
                        "Undone {file_count} {}",
                        if file_count == 1 {
                            "file edit"
                        } else {
                            "file edits"
                        }
                    ),
                    None,
                    None,
                    cx,
                );
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.resync_from_runtime();
                self.push_toast(
                    ToastTone::Warn,
                    "Undo unavailable",
                    Some(err.message.clone()),
                    None,
                    cx,
                );
                cx.notify();
                Err(err.message)
            }
        }
    }

    /// Open and focus the docked Right Inspector directly on the `Changes` tab list.
    pub fn open_changes_inspector(&mut self, cx: &mut Context<Self>) {
        self.file_preview = None;
        self.agents_selected_diff = None;
        self.set_inspector_tab(InspectorTab::Changes, cx);
    }

    pub fn open_turn_file_diff(&mut self, rel_path: &str, in_editor: bool, cx: &mut Context<Self>) {
        let normalized = rel_path.replace('\\', "/");
        if in_editor {
            self.open_git_diff_tab(&normalized, false, cx);
        } else {
            self.open_file_preview(&normalized, false, FilePreviewMode::Preview, cx);
        }
    }

    /// Open a workspace file in `AgentsWindow`'s Right Inspector readable Preview pane.
    pub fn open_file_preview(
        &mut self,
        rel_path: &str,
        staged: bool,
        mode: FilePreviewMode,
        cx: &mut Context<Self>,
    ) {
        let normalized = rel_path.replace('\\', "/");
        if let Ok(ws_path) = WorkspacePath::new(normalized.clone()) {
            self.load_git_diff_into_cache(&ws_path, staged);
        }
        let (additions, deletions) = self
            .compute_preview_diff_counts(&normalized, staged)
            .unwrap_or((0, 0));
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = if staged || mode == FilePreviewMode::Diff {
            InspectorTab::Changes
        } else {
            InspectorTab::Files
        };
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.agents_selected_diff = None;
        self.file_preview = Some(FilePreviewState {
            rel_path: normalized,
            mode,
            staged,
            additions,
            deletions,
            inline_content: None,
            inline_lang: None,
        });
        self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
        self.reload_git_repo_entries();
        cx.notify();
    }

    /// Open an inline assistant message / code snippet in the readable Preview pane.
    pub fn open_inline_preview(
        &mut self,
        title: String,
        content: String,
        lang: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Files;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.agents_selected_diff = None;
        self.file_preview = Some(FilePreviewState {
            rel_path: title,
            mode: FilePreviewMode::Preview,
            staged: false,
            additions: 0,
            deletions: 0,
            inline_content: Some(content),
            inline_lang: lang,
        });
        self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
        cx.notify();
    }

    /// Toggle `Preview | Diff` inside the active readable file preview pane.
    pub fn set_file_preview_mode(&mut self, mode: FilePreviewMode, cx: &mut Context<Self>) {
        let Some(ref mut fp) = self.file_preview else {
            return;
        };
        if fp.mode != mode {
            fp.mode = mode;
            if mode == FilePreviewMode::Diff && fp.inline_content.is_none() {
                let path = fp.rel_path.clone();
                let staged = fp.staged;
                if let Ok(ws_path) = WorkspacePath::new(path) {
                    self.load_git_diff_into_cache(&ws_path, staged);
                }
            }
            cx.notify();
        }
    }

    /// Close the readable file preview pane and return to the inspector tab content.
    pub fn close_file_preview(&mut self, cx: &mut Context<Self>) {
        if self.file_preview.take().is_some() {
            cx.notify();
        }
    }

    /// Refresh diff cache and bump preview revision so `FilePreviewPaneView` reloads from disk.
    #[allow(dead_code)]
    pub fn bump_file_preview_revision(&mut self, cx: &mut Context<Self>) {
        if let Some((path, staged)) = self
            .file_preview
            .as_ref()
            .filter(|fp| fp.inline_content.is_none())
            .map(|fp| (fp.rel_path.clone(), fp.staged))
        {
            if let Ok(ws_path) = WorkspacePath::new(path.clone()) {
                self.load_git_diff_into_cache(&ws_path, staged);
            }
            if let Some((a, d)) = self.compute_preview_diff_counts(&path, staged) {
                if let Some(ref mut fp) = self.file_preview {
                    fp.additions = a;
                    fp.deletions = d;
                }
            }
            self.file_preview_revision = self.file_preview_revision.wrapping_add(1);
            cx.notify();
        }
    }

    fn compute_preview_diff_counts(&self, rel_path: &str, staged: bool) -> Option<(usize, usize)> {
        let diff = self.diff_for(rel_path, staged)?;
        let rows = if !diff.file_diff.is_empty() || diff.file_diff.truncated {
            crate::diff_view::flatten_file_diff(&diff.file_diff)
        } else {
            crate::diff_view::parse_unified_diff(&diff.fallback_unified)
        };
        Some(crate::diff_view::diff_line_counts(&rows))
    }

    pub fn toggle_agents_changes(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open && self.inspector_tab == InspectorTab::Changes {
            self.close_inspector(cx);
        } else {
            self.set_inspector_tab(InspectorTab::Changes, cx);
        }
    }

    pub fn toggle_overview_popover(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open && self.inspector_overview_mode {
            self.close_inspector(cx);
            return;
        }
        self.overview_popover_open = !self.overview_popover_open;
        if self.overview_popover_open {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn close_overview_popover(&mut self, cx: &mut Context<Self>) -> bool {
        if self.overview_popover_open {
            self.overview_popover_open = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn dock_inspector_overview(&mut self, cx: &mut Context<Self>) {
        self.overview_popover_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = true;
        self.agents_changes_open = true;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.reload_git_repo_entries();
        cx.notify();
    }

    pub fn open_inspector_overview_mode(&mut self, cx: &mut Context<Self>) {
        self.overview_popover_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = true;
        self.agents_changes_open = true;
        self.file_preview = None;
        self.agents_selected_diff = None;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.reload_git_repo_entries();
        cx.notify();
    }

    pub fn open_inspector_tool(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.inspector_overview_mode = false;
        if tab == InspectorTab::Terminal {
            self.open_inspector_terminal(cx);
        } else {
            self.set_inspector_tab(tab, cx);
        }
    }

    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open {
            self.close_inspector(cx);
        } else {
            self.inspector_open = true;
            self.agents_changes_open = true;
            if let Some(sid) = self.active_session_id.clone() {
                self.inspector_pinned_closed_sessions.remove(&sid);
            }
            if self.inspector_overview_mode || self.inspector_tab == InspectorTab::Changes {
                self.reload_git_repo_entries();
            } else if self.inspector_tab == InspectorTab::Files {
                self.refresh_tree(cx);
            }
            cx.notify();
        }
    }

    pub fn close_inspector(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = false;
        self.agents_changes_open = false;
        self.auto_surface_inspector_pending = false;
        if self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.insert(sid);
        }
        cx.notify();
    }

    pub fn set_inspector_tab(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.inspector_tab = tab;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.file_preview = None;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        if tab == InspectorTab::Changes {
            self.reload_git_repo_entries();
        } else if tab == InspectorTab::Files && self.file_tree.root.is_none() {
            self.refresh_tree(cx);
        }
        cx.notify();
    }

    pub fn effective_inspector_width(&self, window_width_px: f32) -> f32 {
        if self.inspector_expanded {
            expanded_inspector_width(window_width_px, self.sidebar_open)
        } else {
            clamp_inspector_width(self.inspector_width_px, window_width_px, self.sidebar_open)
        }
    }

    #[allow(dead_code)]
    pub fn set_inspector_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.inspector_expanded = false;
        self.inspector_width_px = width_px.clamp(INSPECTOR_MIN_WIDTH_PX, INSPECTOR_MAX_WIDTH_PX);
        cx.notify();
    }

    pub fn toggle_inspector_expanded(&mut self, cx: &mut Context<Self>) {
        self.toggle_inspector_expanded_for_viewport(1280.0, cx);
    }

    /// Expand or restore the right inspector while protecting at least
    /// `TRANSCRIPT_MIN_WIDTH_PX` (`480px`) for the center transcript. If the
    /// left sidebar is open and expanding would crush the transcript below
    /// `480px`, auto-collapse the sidebar and restore it cleanly on Restore.
    pub fn toggle_inspector_expanded_for_viewport(
        &mut self,
        window_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.inspector_expanded {
            self.inspector_expanded = true;
            if self.sidebar_open && expanded_inspector_needs_sidebar_collapse(window_width_px) {
                self.sidebar_open = false;
                self.sidebar_auto_collapsed_by_inspector = true;
            }
        } else {
            self.inspector_expanded = false;
            if self.sidebar_auto_collapsed_by_inspector {
                self.sidebar_open = true;
                self.sidebar_auto_collapsed_by_inspector = false;
            }
        }
        cx.notify();
    }

    pub fn reset_inspector_width(&mut self, cx: &mut Context<Self>) {
        self.inspector_expanded = false;
        self.inspector_resizing = false;
        if self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        self.inspector_width_px = INSPECTOR_DEFAULT_WIDTH_PX;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn begin_inspector_resize(
        &mut self,
        start_x: f32,
        current_rendered_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        self.inspector_resizing = true;
        self.inspector_drag_start_x = start_x;
        self.inspector_drag_start_width = current_rendered_width_px;
        cx.notify();
    }

    pub fn update_inspector_resize(
        &mut self,
        current_x: f32,
        window_width_px: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.inspector_resizing {
            return;
        }
        let dx = current_x - self.inspector_drag_start_x;
        let next_w = self.inspector_drag_start_width - dx;
        let was_expanded = self.inspector_expanded;
        self.inspector_expanded = false;
        if was_expanded && self.sidebar_auto_collapsed_by_inspector {
            self.sidebar_open = true;
            self.sidebar_auto_collapsed_by_inspector = false;
        }
        let clamped = clamp_inspector_width(next_w, window_width_px, self.sidebar_open);
        if was_expanded || (self.inspector_width_px - clamped).abs() > 0.01 {
            self.inspector_width_px = clamped;
            cx.notify();
        }
    }

    pub fn end_inspector_resize(&mut self, cx: &mut Context<Self>) {
        if self.inspector_resizing {
            self.inspector_resizing = false;
            self.save_gpui_preferences();
            cx.notify();
        }
    }

    pub fn focus_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        self.inspector_tab = InspectorTab::Agents;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.focused_subagent_id = Some(id.to_owned());
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        cx.notify();
    }

    pub fn toggle_focused_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.focused_subagent_id.as_deref() == Some(id) {
            self.focused_subagent_id = None;
        } else {
            self.focused_subagent_id = Some(id.to_owned());
        }
        cx.notify();
    }

    /// Cancel a single running subagent without stopping the parent turn or siblings.
    pub fn cancel_subagent(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let cancelled = self.runtime.cancel_subagent(id);
        if let Some(card) = self.subagents.get_mut(id) {
            if card.is_running() {
                card.stop_requested = true;
                card.active_tool = None;
                card.summary_line = Some("Stopping…".to_string());
                card.push_log(SubagentLogEntry {
                    kind: SubagentLogKind::Status,
                    label: "Stop requested".to_string(),
                    detail: Some(if cancelled {
                        "Cancellation signal sent to subagent.".to_string()
                    } else {
                        "Subagent already finishing or untracked.".to_string()
                    }),
                    is_err: false,
                });
            }
        }
        cx.notify();
        cancelled
    }

    /// Consume any pending fan-out auto-surface request on wide viewports.
    pub fn maybe_auto_surface_inspector(&mut self, viewport_width_px: f32) -> bool {
        if !self.auto_surface_inspector_pending {
            return false;
        }
        self.auto_surface_inspector_pending = false;
        if viewport_width_px < INSPECTOR_AUTO_SURFACE_MIN_VIEWPORT_PX {
            return false;
        }
        // Keep the user in Overview (floating or docked) when swarm workers appear;
        // Overview already renders the live Swarm section directly.
        if self.overview_popover_open || (self.inspector_open && self.inspector_overview_mode) {
            return false;
        }
        if let Some(sid) = self.active_session_id.as_ref() {
            if self.inspector_pinned_closed_sessions.contains(sid) {
                return false;
            }
        }
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Agents;
        true
    }

    fn session_task_turn_key(session: &AgentSessionLiveDto) -> String {
        if let Some(turn_id) = session.active_turn_id.as_ref() {
            turn_id.as_str().to_string()
        } else if let Some(req_id) = session.active_request_id.as_ref() {
            req_id.as_str().to_string()
        } else if let Some(last_turn) =
            session
                .timeline
                .iter()
                .next_back()
                .map(|entry| match &entry.event {
                    AgentTimelineEventDto::ToolCallStarted(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::ToolResult(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::Message(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::ChatCompleted(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::ChatFailed(e) => e.turn_id.as_str(),
                    AgentTimelineEventDto::AgentTurnDone(e) => e.turn_id.as_str(),
                })
        {
            last_turn.to_string()
        } else {
            format!("session:{}", session.session_id.as_str())
        }
    }

    fn session_task_fingerprint(session: &AgentSessionLiveDto) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        session.todos.len().hash(&mut h);
        for todo in &session.todos {
            todo.id.hash(&mut h);
            todo.title.hash(&mut h);
        }
        h.finish()
    }

    fn session_is_turn_running(session: &AgentSessionLiveDto) -> bool {
        session.active_request_id.is_some()
            || session.launch_state.is_some()
            || matches!(
                session.state.as_ref().map(|st| st.state),
                Some(AgentPhase::Thinking | AgentPhase::RunningTool)
            )
    }

    /// Record baseline task state on startup/session-switch so existing checklists
    /// do not spuriously pop open the Right Inspector.
    pub fn seed_task_auto_open_state(&mut self) {
        for session in &self.snapshot.sessions {
            let sid = session.session_id.clone();
            let count = session.todos.len();
            let fp = Self::session_task_fingerprint(session);
            self.last_seen_task_count.insert(sid.clone(), count);
            self.last_seen_task_fingerprint.insert(sid.clone(), fp);
            if count > 0 {
                self.last_auto_opened_task_turn_key
                    .insert(sid, Self::session_task_turn_key(session));
            }
        }
    }

    /// Auto-open the Right Inspector to `InspectorTab::Tasks` once per active turn
    /// when a session's checklist transitions `0 -> >0` or a fresh checklist replaces
    /// the previous turn's list. Never overrides subsequent manual close or tab switches
    /// within the same turn.
    pub fn sync_auto_open_task_list(&mut self) -> bool {
        let Some(sid) = self.active_session_id.clone() else {
            return false;
        };
        let Some(session) = self.snapshot.sessions.iter().find(|s| s.session_id == sid) else {
            return false;
        };
        let count = session.todos.len();
        let fp = Self::session_task_fingerprint(session);
        let prev_count = self.last_seen_task_count.get(&sid).copied().unwrap_or(0);
        let prev_fp = self.last_seen_task_fingerprint.get(&sid).copied();
        let running = Self::session_is_turn_running(session);
        let turn_key = Self::session_task_turn_key(session);

        self.last_seen_task_count.insert(sid.clone(), count);
        self.last_seen_task_fingerprint.insert(sid.clone(), fp);

        if !self.auto_open_task_list || !running || count == 0 {
            return false;
        }
        let already_opened = self
            .last_auto_opened_task_turn_key
            .get(&sid)
            .map(String::as_str)
            == Some(turn_key.as_str());
        if already_opened {
            return false;
        }
        let fresh_checklist = prev_count == 0 || prev_fp != Some(fp);
        if !fresh_checklist {
            return false;
        }
        self.last_auto_opened_task_turn_key.insert(sid, turn_key);
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Tasks;
        true
    }

    /// Active session's latest ACP swarm goal title, if enriched from `plan.json`.
    pub fn active_swarm_goal(&self) -> Option<&str> {
        let sid = self.active_session_id.as_ref()?;
        self.swarm_goals
            .get(sid)
            .and_then(|(title, _)| title.as_deref())
    }

    /// Subagents belonging to the active session, in spawn order.
    pub fn session_subagents(&self) -> Vec<&SubagentCardState> {
        let Some(active) = self.active_session_id.as_ref() else {
            return Vec::new();
        };
        self.subagent_order
            .iter()
            .filter_map(|id| self.subagents.get(id))
            .filter(|s| &s.parent_session_id == active)
            .collect()
    }

    pub fn running_subagents_count(&self) -> usize {
        self.session_subagents()
            .into_iter()
            .filter(|s| s.is_running())
            .count()
    }

    pub fn running_terminals_count(&self) -> usize {
        self.terminals
            .iter()
            .filter(|t| t.exit_code.is_none())
            .count()
    }

    pub fn pending_decisions_count(&self) -> usize {
        let session_approvals = self
            .active_session_id
            .as_ref()
            .map(|sid| self.projection.pending_approvals(sid).len())
            .unwrap_or(0);
        session_approvals + self.workflow_approvals.len()
    }

    pub fn running_workflows_count(&self) -> usize {
        self.workflow_runs
            .iter()
            .filter(|r| {
                matches!(
                    r.status,
                    WorkflowStatus::Running
                        | WorkflowStatus::AwaitingApproval
                        | WorkflowStatus::Pending
                )
            })
            .count()
    }

    pub fn overview_background_tasks_count(&self) -> usize {
        let subagents = self.session_subagents().len();
        let todos = self
            .active_session()
            .map(|s| {
                s.todos
                    .iter()
                    .filter(|td| td.status != skarn_protocol::TodoStatusDto::Completed)
                    .count()
            })
            .unwrap_or(0);
        let running_terms = self.running_terminals_count();
        subagents + todos + running_terms
    }

    /// Match a `spawn_subagent` transcript tool call to its live `SubagentCardState`.
    pub fn find_subagent_for_tool(&self, tool: &ToolWorkItem) -> Option<&SubagentCardState> {
        if let Some(summary) = tool.result_summary.as_deref() {
            if let Some(id) = extract_subagent_id_from_tool_result(summary) {
                if let Some(state) = self.subagents.get(&id) {
                    return Some(state);
                }
            }
        }
        let (mission, _) = parse_spawn_subagent_args(&tool.args_summary);
        self.session_subagents()
            .into_iter()
            .find(|s| s.mission == mission)
    }

    fn record_subagent_activity_log(&mut self, activity: &SubagentActivityDto) {
        match activity {
            SubagentActivityDto::ToolCallStarted {
                child_id,
                parent_session_id,
                tool_name,
                args_json,
                ..
            } => {
                let ticker = skarn_ai::format_tool_activity_ticker(tool_name, args_json);
                let entry = self.subagents.entry(child_id.clone()).or_insert_with(|| {
                    if !self
                        .subagent_order
                        .iter()
                        .any(|existing| existing == child_id)
                    {
                        self.subagent_order.push(child_id.clone());
                    }
                    SubagentCardState {
                        id: child_id.clone(),
                        parent_session_id: parent_session_id.clone(),
                        mission: "Subagent task".to_string(),
                        policy: SubagentPolicyDto::ReadOnly,
                        status: None,
                        step: 0,
                        max_steps: 0,
                        active_tool: Some(tool_name.clone()),
                        summary_line: Some(ticker.clone()),
                        summary: None,
                        started_at_ms: 0,
                        elapsed_ms: 0,
                        logs: Vec::new(),
                        stop_requested: false,
                        task_preview: None,
                        task_count: 0,
                        awaiting_approval: false,
                    }
                });
                entry.awaiting_approval = false;
                entry.summary_line = Some(ticker.clone());
                entry.active_tool = Some(tool_name.clone());
                entry.push_log(SubagentLogEntry {
                    kind: SubagentLogKind::ToolCall,
                    label: ticker,
                    detail: None,
                    is_err: false,
                });
            }
            SubagentActivityDto::ToolResult {
                child_id,
                result_summary,
                is_err,
                ..
            } => {
                if let Some(entry) = self.subagents.get_mut(child_id) {
                    entry.awaiting_approval = false;
                    let clean = skarn_ai::strip_think_blocks(result_summary);
                    let snippet = if clean.chars().count() > 220 {
                        let clipped: String = clean.chars().take(219).collect();
                        format!("{clipped}…")
                    } else {
                        clean
                    };
                    entry.push_log(SubagentLogEntry {
                        kind: SubagentLogKind::ToolResult,
                        label: if *is_err {
                            "Tool error".to_string()
                        } else {
                            "Tool result".to_string()
                        },
                        detail: (!snippet.is_empty()).then_some(snippet),
                        is_err: *is_err,
                    });
                }
            }
            _ => {}
        }
        if let SubagentActivityDto::StateChanged {
            child_id, state, ..
        } = activity
        {
            if let Some(entry) = self.subagents.get_mut(child_id) {
                let waiting = matches!(state, skarn_protocol::SubagentRunState::AwaitingApproval);
                entry.awaiting_approval = waiting;
                if waiting {
                    entry.summary_line = Some("Waiting approval".to_string());
                }
            }
        }
    }

    #[cfg(test)]
    pub fn ingest_runtime_events_for_test(
        &mut self,
        events: Vec<RuntimeEvent>,
        cx: &mut Context<Self>,
    ) {
        self.apply_runtime_events(events, cx);
    }

    pub fn toggle_editor_left_sidebar(&mut self, cx: &mut Context<Self>) {
        self.editor_left_sidebar_open = !self.editor_left_sidebar_open;
        cx.notify();
    }

    pub fn set_editor_left_tab(&mut self, tab: EditorLeftTab, cx: &mut Context<Self>) {
        self.editor_left_tab = tab;
        self.editor_left_sidebar_open = true;
        if tab == EditorLeftTab::Changes {
            self.reload_git_repo_entries();
        }
        cx.notify();
    }

    pub fn toggle_editor_right_dock(&mut self, cx: &mut Context<Self>) {
        self.editor_right_dock_open = !self.editor_right_dock_open;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_editor_left_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.editor_left_width_px = width_px.clamp(180.0, 460.0);
        cx.notify();
    }

    pub fn set_editor_right_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.editor_right_width_px = width_px.clamp(280.0, 620.0);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Stage G5: Terminal, Workflows, Decisions, Toasts, Sound & Live Browser
    // -----------------------------------------------------------------------

    pub fn set_sound_cues_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.sound_cues_enabled = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_rich_composer_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.rich_composer_enabled = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_auto_open_task_list(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.auto_open_task_list = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    /// Strictly resolve a candidate file path against the active workspace root ONLY.
    /// Rejects traversal escapes, symlinks escaping the workspace, and missing/non-file targets.
    pub fn resolve_workspace_file_path(&self, raw: &str) -> Option<String> {
        let root_str = self.bootstrap.workspace.root.as_deref()?;
        let root = std::fs::canonicalize(root_str).ok()?;
        let cleaned = raw
            .trim()
            .trim_matches(|c: char| matches!(c, '`' | '"' | '\''))
            .strip_prefix("./")
            .or_else(|| raw.trim().strip_prefix(".\\"))
            .unwrap_or(raw.trim());
        // Strip trailing `:line` or `:line:col` suffixes cleanly.
        let path_part = strip_line_col_suffix(cleaned);
        if path_part.is_empty()
            || path_part.contains('\0')
            || path_part.starts_with("http://")
            || path_part.starts_with("https://")
            || path_part.starts_with("mailto:")
        {
            return None;
        }
        let candidate_path = Path::new(path_part);
        let joined = if candidate_path.is_absolute() {
            candidate_path.to_path_buf()
        } else {
            root.join(candidate_path)
        };
        let canonical = std::fs::canonicalize(&joined).ok()?;
        if !canonical.starts_with(&root) || !canonical.is_file() {
            return None;
        }
        let rel = canonical.strip_prefix(&root).ok()?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            return None;
        }
        Some(rel_str)
    }

    /// Open the integrated terminal inside `Skarn — Agents`'s Right Inspector (`Terminal` tab)
    /// and execute `command` in the active shell PTY. Creates a session on demand if none exists.
    pub fn run_command_in_terminal(&mut self, command: &str, cx: &mut Context<Self>) {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return;
        }
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        let payload = if trimmed.ends_with('\n') || trimmed.ends_with('\r') {
            trimmed.to_string()
        } else {
            format!("{trimmed}\r")
        };
        if let Some(term_id) = self.active_terminal_id.clone() {
            if self.terminals.iter().any(|t| t.terminal_id == term_id) {
                self.send_terminal_input(&term_id, &payload);
                cx.notify();
                return;
            }
        }
        if let Some(first_id) = self.terminals.first().map(|t| t.terminal_id.clone()) {
            self.active_terminal_id = Some(first_id.clone());
            self.send_terminal_input(&first_id, &payload);
            cx.notify();
            return;
        }
        self.pending_terminal_command = Some(payload);
        let cols = self.last_terminal_cols;
        let rows = self.last_terminal_rows;
        self.create_terminal(cols, rows, cx);
    }

    /// Open Skarn's terminal pane with `command` staged at the prompt (NO trailing Enter)
    /// so the user can review and confirm before running. Never executes silently.
    pub fn open_terminal_ready_with_command(&mut self, command: &str, cx: &mut Context<Self>) {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return;
        }
        self.settings_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        let staged = trimmed.replace(['\r', '\n'], " ");
        if let Some(term_id) = self.active_terminal_id.clone() {
            if self.terminals.iter().any(|t| t.terminal_id == term_id) {
                self.send_terminal_input(&term_id, &staged);
                self.push_toast(
                    ToastTone::Info,
                    "Ready in terminal",
                    Some("Review the command and press Enter to run.".into()),
                    None,
                    cx,
                );
                cx.notify();
                return;
            }
        }
        if let Some(first_id) = self.terminals.first().map(|t| t.terminal_id.clone()) {
            self.active_terminal_id = Some(first_id.clone());
            self.send_terminal_input(&first_id, &staged);
            self.push_toast(
                ToastTone::Info,
                "Ready in terminal",
                Some("Review the command and press Enter to run.".into()),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        self.pending_terminal_command = Some(staged);
        let cols = self.last_terminal_cols;
        let rows = self.last_terminal_rows;
        self.create_terminal(cols, rows, cx);
        self.push_toast(
            ToastTone::Info,
            "Ready in terminal",
            Some("Review the command and press Enter to run.".into()),
            None,
            cx,
        );
    }

    pub fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
    }

    pub fn push_toast(
        &mut self,
        tone: ToastTone,
        title: impl Into<String>,
        detail: Option<String>,
        cue: Option<SoundCue>,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::Instant::now();
        self.toasts.push(tone, title, detail, now);
        if let Some(c) = cue {
            play_cue(c, self.sound_cues_enabled);
        }
        self.ensure_toast_timer(cx);
        crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
        cx.notify();
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.dismiss(id);
        crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
        cx.notify();
    }

    pub fn hover_toast(&mut self, id: u64, hovered: bool, cx: &mut Context<Self>) {
        if self
            .toasts
            .set_hovered(id, hovered, std::time::Instant::now())
            && !hovered
        {
            self.ensure_toast_timer(cx);
        }
    }

    fn ensure_toast_timer(&mut self, cx: &mut Context<Self>) {
        if self.toasts.is_empty() || self.toasts.all_hovered() {
            return;
        }
        self._toast_task = cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let keep_going = this
                    .update(cx, |bridge, cx| {
                        if bridge.toasts.tick(std::time::Instant::now()) {
                            crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
                            cx.notify();
                        }
                        !bridge.toasts.is_empty() && !bridge.toasts.all_hovered()
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            },
        );
    }

    pub fn set_agents_sidebar_tab(&mut self, tab: AgentsSidebarTab, cx: &mut Context<Self>) {
        self.agents_sidebar_tab = tab;
        cx.notify();
    }

    pub fn toggle_bottom_dock(&mut self, cx: &mut Context<Self>) {
        self.bottom_dock_open = !self.bottom_dock_open;
        cx.notify();
    }

    pub fn open_bottom_dock_tab(&mut self, tab: BottomDockTab, cx: &mut Context<Self>) {
        self.bottom_dock_tab = tab;
        self.bottom_dock_open = true;
        cx.notify();
    }

    pub fn set_bottom_dock_height(&mut self, height_px: f32, cx: &mut Context<Self>) {
        self.bottom_dock_height_px =
            height_px.clamp(BOTTOM_DOCK_MIN_HEIGHT_PX, BOTTOM_DOCK_MAX_HEIGHT_PX);
        cx.notify();
    }

    pub fn open_inspector_terminal(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        cx.notify();
    }

    pub fn toggle_inspector_terminal(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open
            && !self.inspector_overview_mode
            && self.inspector_tab == InspectorTab::Terminal
        {
            self.inspector_open = false;
            if let Some(sid) = self.active_session_id.clone() {
                self.inspector_pinned_closed_sessions.insert(sid);
            }
            cx.notify();
        } else {
            self.open_inspector_terminal(cx);
        }
    }

    pub fn open_agents_decisions(&mut self, cx: &mut Context<Self>) {
        self.set_inspector_tab(InspectorTab::Decisions, cx);
    }

    pub fn open_agents_workflows(&mut self, cx: &mut Context<Self>) {
        self.set_inspector_tab(InspectorTab::Workflows, cx);
    }

    pub fn create_terminal(&mut self, cols: u16, rows: u16, cx: &mut Context<Self>) {
        let safe_cols = cols.clamp(2, 1000);
        let safe_rows = rows.clamp(1, 1000);
        self.last_terminal_cols = safe_cols;
        self.last_terminal_rows = safe_rows;
        let req_id = Self::next_request_id();
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalCreate {
                request_id: req_id,
                cols: safe_cols,
                rows: safe_rows,
            },
            None,
        ));
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not open terminal",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn send_terminal_input(&mut self, terminal_id: &str, data: &str) {
        if let Err(err) = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalInput {
                terminal_id: terminal_id.to_string(),
                data: data.to_string(),
            },
            None,
        )) {
            self.last_error = Some(err.message);
        }
    }

    pub fn resize_terminal(&mut self, terminal_id: &str, cols: u16, rows: u16) {
        let safe_cols = cols.clamp(2, 1000);
        let safe_rows = rows.clamp(1, 1000);
        self.last_terminal_cols = safe_cols;
        self.last_terminal_rows = safe_rows;
        if let Some(term) = self
            .terminals
            .iter_mut()
            .find(|t| t.terminal_id == terminal_id)
        {
            if term.cols == safe_cols && term.rows == safe_rows {
                return;
            }
            term.resize(safe_cols, safe_rows);
        }
        let _ = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalResize {
                terminal_id: terminal_id.to_string(),
                cols: safe_cols,
                rows: safe_rows,
            },
            None,
        ));
    }

    pub fn close_terminal(&mut self, terminal_id: &str, cx: &mut Context<Self>) {
        let _ = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalClose {
                terminal_id: terminal_id.to_string(),
            },
            None,
        ));
        if let Some(pos) = self
            .terminals
            .iter()
            .position(|t| t.terminal_id == terminal_id)
        {
            self.terminals.remove(pos);
            if self.active_terminal_id.as_deref() == Some(terminal_id) {
                self.active_terminal_id = self
                    .terminals
                    .get(pos.min(self.terminals.len().saturating_sub(1)))
                    .map(|t| t.terminal_id.clone());
            }
        }
        cx.notify();
    }

    pub fn select_terminal(&mut self, terminal_id: String, cx: &mut Context<Self>) {
        self.active_terminal_id = Some(terminal_id);
        cx.notify();
    }

    pub fn run_workflow_spec(&mut self, spec: WorkflowSpecDto, cx: &mut Context<Self>) {
        let req_id = Self::next_request_id();
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::WorkflowRun {
                request_id: req_id,
                spec,
            },
            None,
        ));
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Workflow could not start",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn stop_workflow(&mut self, run_id: &str, cx: &mut Context<Self>) {
        let Some(req_id) = self.workflow_request_ids.get(run_id).cloned() else {
            return;
        };
        let res = self.runtime.dispatch_result(
            self.envelope(FrontendCommand::WorkflowStop { request_id: req_id }, None),
        );
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not stop workflow",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn answer_workflow_approval(
        &mut self,
        request_id: RequestId,
        approval_id: ApprovalId,
        decision: DecisionDto,
        cx: &mut Context<Self>,
    ) {
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::WorkflowDecision {
                request_id,
                approval_id: approval_id.clone(),
                decision,
            },
            None,
        ));
        if res.is_ok() {
            self.workflow_approvals
                .retain(|a| a.approval_id != approval_id);
        }
        cx.notify();
    }

    pub fn select_workflow_run(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.active_workflow_run_id = Some(run_id);
        cx.notify();
    }

    pub fn revoke_scoped_grant(
        &mut self,
        action_class: ActionClassDto,
        target_pattern: String,
        session_scoped: bool,
        cx: &mut Context<Self>,
    ) {
        let sid = if session_scoped {
            self.active_session_id.clone()
        } else {
            None
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::RevokeScopedGrant {
                session_id: sid,
                action_class,
                target_pattern: target_pattern.clone(),
            },
            self.active_session_id.clone(),
        ));
        match res {
            Ok(_) => {
                self.scoped_grants.retain(|g| {
                    !(g.action_class == action_class && g.target_pattern == target_pattern)
                });
                self.push_toast(
                    ToastTone::Ok,
                    "Grant revoked",
                    Some(target_pattern),
                    None,
                    cx,
                );
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Error,
                    "Could not revoke grant",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn toggle_live_browser(&mut self, cx: &mut Context<Self>) {
        self.live_browser_open = !self.live_browser_open;
        cx.notify();
    }

    pub fn set_live_browser_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.live_browser_open != open {
            self.live_browser_open = open;
            cx.notify();
        }
    }

    pub fn queue_composer_context(&mut self, context: String, cx: &mut Context<Self>) {
        if context.trim().is_empty() {
            return;
        }
        self.pending_composer_context = Some(context);
        self.push_toast(
            ToastTone::Info,
            "Console context sent to Agent",
            Some("Attached to the active session composer.".to_string()),
            None,
            cx,
        );
        cx.notify();
    }

    /// Queue arbitrary text / `@file` mention into the active composer with a custom toast label.
    pub fn queue_composer_mention(
        &mut self,
        text: String,
        toast_title: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() {
            return;
        }
        self.pending_composer_context = Some(text);
        self.push_toast(ToastTone::Info, toast_title.into(), None, None, cx);
        cx.notify();
    }

    pub fn take_composer_context(&mut self) -> Option<String> {
        self.pending_composer_context.take()
    }

    fn clear_reply_state(&mut self) {
        self.reply_target = None;
        self.edit_target = None;
        self.pending_edit_load = None;
        self.pending_composer_focus = false;
    }

    pub fn active_edit_target(&self) -> Option<&ComposerEditTarget> {
        self.edit_target
            .as_ref()
            .filter(|e| self.active_session_id.as_ref() == Some(&e.session_id))
    }

    pub fn has_pending_edit_load(&self) -> bool {
        self.pending_edit_load.is_some()
    }

    pub fn take_pending_edit_load(&mut self) -> Option<ComposerEditTarget> {
        self.pending_edit_load.take()
    }

    pub fn begin_edit_prompt(
        &mut self,
        message_id: String,
        full_text: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_active_turn_running() {
            self.push_toast(
                ToastTone::Warn,
                "Stop the current run before editing an earlier prompt",
                None,
                None,
                cx,
            );
            return;
        }
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        let Ok(mid) = skarn_protocol::MessageId::new(message_id) else {
            return;
        };
        let target = ComposerEditTarget {
            session_id,
            message_id: mid,
            original_text: full_text,
        };
        self.edit_target = Some(target.clone());
        self.pending_edit_load = Some(target);
        self.reply_target = None;
        self.pending_composer_focus = true;
        cx.notify();
    }

    pub fn clear_edit_target(&mut self, cx: &mut Context<Self>) {
        let cleared = self.edit_target.take().is_some();
        let cleared_load = self.pending_edit_load.take().is_some();
        let cleared_focus = std::mem::take(&mut self.pending_composer_focus);
        if cleared || cleared_load || cleared_focus {
            cx.notify();
        }
    }

    pub fn edit_message_checked(
        &mut self,
        session_id: SessionId,
        message_id: skarn_protocol::MessageId,
        content: String,
        attachments: Vec<AttachmentDto>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let has_images = attachments
            .iter()
            .any(|a| a.kind == skarn_protocol::AttachmentKindDto::Image);
        if content.trim().is_empty() && attachments.is_empty() && !has_images {
            return Err("Edited prompt cannot be empty.".to_string());
        }
        if self.is_active_turn_running() {
            return Err("Stop the current run before editing an earlier prompt.".to_string());
        }
        self.dismissed_turn_error_for = None;
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::EditMessage {
                session_id: session_id.clone(),
                message_id,
                content,
                attachments,
            },
            Some(session_id.clone()),
        ));
        match res {
            Ok(_) => {
                self.edit_target = None;
                self.pending_edit_load = None;
                self.pending_turn_start_ms.insert(session_id, now_unix_ms());
                self.ensure_turn_timer(cx);
                self.resync_from_runtime();
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.last_error = Some(err.message.clone());
                Err(err.message)
            }
        }
    }

    pub fn active_reply_target(&self) -> Option<&ComposerReplyTarget> {
        self.reply_target
            .as_ref()
            .filter(|r| r.session_id == self.active_session_id)
    }

    pub fn set_reply_target(&mut self, turn_id: String, full_text: String, cx: &mut Context<Self>) {
        if full_text.trim().is_empty() {
            return;
        }
        self.reply_target = Some(ComposerReplyTarget::new(
            self.active_session_id.clone(),
            turn_id,
            full_text,
        ));
        self.pending_composer_focus = true;
        cx.notify();
    }

    pub fn clear_reply_target(&mut self, cx: &mut Context<Self>) {
        let cleared_target = self.reply_target.take().is_some();
        let cleared_focus = std::mem::take(&mut self.pending_composer_focus);
        if cleared_target || cleared_focus {
            cx.notify();
        }
    }

    pub fn take_reply_target(&mut self) -> Option<ComposerReplyTarget> {
        self.pending_composer_focus = false;
        self.reply_target
            .take()
            .filter(|r| r.session_id == self.active_session_id)
    }

    // -----------------------------------------------------------------------
    // Stage G6: Native GPUI auto-updater
    // -----------------------------------------------------------------------

    pub fn set_check_updates_on_startup(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.check_updates_on_startup = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.local_only {
            self._update_task = Task::ready(());
            self.update_status = UpdateStatus::BlockedLocalOnly;
            self.push_toast(
                ToastTone::Warn,
                "Update check blocked",
                Some("Disable Local-only privacy mode to check for updates.".into()),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        if !crate::updates::UPDATES_ENABLED {
            self.update_status =
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into());
            cx.notify();
            return;
        }

        self.update_status = UpdateStatus::Checking;
        cx.notify();
        self._update_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let outcome = skarn_runtime::async_rt::spawn(check_for_update(false)).await;
            let _ = this.update(cx, |bridge, cx| {
                if bridge.local_only {
                    bridge.update_status = UpdateStatus::BlockedLocalOnly;
                    cx.notify();
                    return;
                }
                match outcome {
                    Ok(Ok(info)) => {
                        if info.newer {
                            let tag = info.latest_tag.clone();
                            bridge.update_status = UpdateStatus::UpdateAvailable(info);
                            bridge.push_toast(
                                ToastTone::Info,
                                format!("Update available: {tag}"),
                                Some("Ready to download & verify signature in Settings.".into()),
                                None,
                                cx,
                            );
                        } else {
                            bridge.update_status = UpdateStatus::UpToDate {
                                checked_version: crate::updates::CURRENT_VERSION.to_string(),
                            };
                        }
                    }
                    Ok(Err(UpdateError::LocalOnly)) => {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                    }
                    Ok(Err(UpdateError::Disabled(msg))) => {
                        bridge.update_status = UpdateStatus::Disabled(msg);
                    }
                    Ok(Err(UpdateError::LaunchBlocked {
                        message,
                        release_url,
                    })) => {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: message.clone(),
                            release_url,
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(message),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                    Ok(Err(UpdateError::Failed(msg))) => {
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                    Err(join_err) => {
                        let msg = format!("Update task failed: {join_err}");
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update check failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    pub fn download_and_install_update(&mut self, cx: &mut Context<Self>) {
        if self.local_only {
            self.update_status = UpdateStatus::BlockedLocalOnly;
            cx.notify();
            return;
        }
        let release: UpdateCheckResult = match &self.update_status {
            UpdateStatus::UpdateAvailable(info) if info.newer && info.installer_available => {
                info.clone()
            }
            _ => return,
        };
        if !crate::updates::UPDATES_ENABLED {
            self.update_status =
                UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into());
            cx.notify();
            return;
        }

        self.update_status = UpdateStatus::Downloading {
            downloaded: 0,
            total: release.installer.as_ref().map(|a| a.size).unwrap_or(0),
        };
        cx.notify();

        let local_only = self.local_only;
        let release_tag = release.latest_tag.clone();
        let release_url = release.release_url.clone();
        let init_total = release.installer.as_ref().map(|a| a.size).unwrap_or(0);
        let progress_state = Arc::new(UpdateDownloadProgress::new(init_total));
        let progress_for_worker = Arc::clone(&progress_state);
        let progress_for_ui = Arc::clone(&progress_state);
        self._update_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let worker = skarn_runtime::async_rt::spawn(async move {
                let cb = progress_for_worker.callback();
                let res = download_and_verify_update(&release, local_only, &cb).await;
                progress_for_worker.mark_done();
                res
            });
            let mut last_reported = (0u64, init_total);
            while !progress_for_ui.is_done() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let snap = progress_for_ui.snapshot();
                if snap != last_reported {
                    last_reported = snap;
                    let _ = this.update(cx, |bridge, cx| {
                        if matches!(bridge.update_status, UpdateStatus::Downloading { .. }) {
                            bridge.update_status = UpdateStatus::Downloading {
                                downloaded: snap.0,
                                total: snap.1,
                            };
                            cx.notify();
                        }
                    });
                }
            }
            let outcome = worker.await;
            let install_path = match outcome {
                Ok(Ok(setup_path)) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::Installing;
                        cx.notify();
                    });
                    Some(setup_path)
                }
                Ok(Err(UpdateError::LocalOnly)) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::Disabled(msg))) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::Disabled(msg);
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::LaunchBlocked {
                    message,
                    release_url,
                })) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: message.clone(),
                            release_url,
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update launch blocked",
                            Some(message),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
                Ok(Err(UpdateError::Failed(msg))) => {
                    let _ = this.update(cx, |bridge, cx| {
                        bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                            message: msg.clone(),
                            release_url: release_url.clone(),
                        };
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update verification failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
                Err(join_err) => {
                    let _ = this.update(cx, |bridge, cx| {
                        let msg = format!("Update download task failed: {join_err}");
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update download failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                        cx.notify();
                    });
                    None
                }
            };
            let mut exit_after_installing = false;
            if let Some(setup_path) = install_path {
                let release_url_for_worker = release_url.clone();
                let install_res =
                    cx.background_executor()
                        .spawn(async move {
                            install_verified_update(&setup_path, &release_url_for_worker)
                        })
                        .await;
                let _ = this.update(cx, |bridge, cx| {
                    match install_res {
                        Ok(InstallOutcome::ExitToComplete) => {
                            bridge.push_toast(
                                ToastTone::Ok,
                                "Installer started",
                                Some("Skarn will restart once the upgrade finishes.".into()),
                                None,
                                cx,
                            );
                            exit_after_installing = true;
                        }
                        Ok(InstallOutcome::RestartRequired) => {
                            bridge.update_status = UpdateStatus::RestartRequired {
                                tag: release_tag.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Ok,
                                "Update ready",
                                Some("Restart Skarn to finish updating.".into()),
                                None,
                                cx,
                            );
                        }
                        Ok(InstallOutcome::ManualInstall { path, command }) => {
                            bridge.update_status = UpdateStatus::ManualInstall {
                                path,
                                command,
                                release_url: release_url.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Info,
                                "Verified update downloaded",
                                Some(
                                    "Run the install command shown in Settings -> Updates.".into(),
                                ),
                                None,
                                cx,
                            );
                        }
                        Err(UpdateError::LaunchBlocked {
                            message,
                            release_url,
                        }) => {
                            bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                                message: message.clone(),
                                release_url,
                            };
                            bridge.push_toast(
                                ToastTone::Error,
                                "Installer launch blocked",
                                Some(message),
                                Some(SoundCue::Error),
                                cx,
                            );
                        }
                        Err(err) => {
                            let msg = err.message().to_string();
                            bridge.update_status = UpdateStatus::FailedWithReleaseUrl {
                                message: msg.clone(),
                                release_url: release_url.clone(),
                            };
                            bridge.push_toast(
                                ToastTone::Error,
                                "Installer launch failed",
                                Some(msg),
                                Some(SoundCue::Error),
                                cx,
                            );
                        }
                    }
                    cx.notify();
                });
            }
            if exit_after_installing {
                // Allow the Installing callout + toast one brief paint cycle before quitting.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                cx.update(|cx| cx.quit());
            }
        });
    }
}

/// Lock-free atomic progress relay forwarding `download_and_verify_update` byte counts
/// from the background Tokio task to the GPUI thread without spawning idle timers.
pub(crate) struct UpdateDownloadProgress {
    downloaded: std::sync::atomic::AtomicU64,
    total: std::sync::atomic::AtomicU64,
    done: std::sync::atomic::AtomicBool,
}

impl UpdateDownloadProgress {
    pub(crate) fn new(initial_total: u64) -> Self {
        Self {
            downloaded: std::sync::atomic::AtomicU64::new(0),
            total: std::sync::atomic::AtomicU64::new(initial_total),
            done: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn callback(self: &Arc<Self>) -> impl Fn(u64, u64) + Send + Sync + 'static {
        let state = Arc::clone(self);
        move |downloaded, total| {
            state
                .downloaded
                .store(downloaded, std::sync::atomic::Ordering::Relaxed);
            if total > 0 {
                state
                    .total
                    .store(total, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn snapshot(&self) -> (u64, u64) {
        (
            self.downloaded.load(std::sync::atomic::Ordering::Relaxed),
            self.total.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub(crate) fn mark_done(&self) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn is_done(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::Acquire)
    }
}

fn read_git_repo_entries(
    root: Option<&str>,
) -> (
    bool,
    Vec<skarn_git::FileStatus>,
    Option<String>,
    WorkingTreeDiffStats,
) {
    let Some(root_str) = root.filter(|s| !s.trim().is_empty()) else {
        return (false, Vec::new(), None, WorkingTreeDiffStats::default());
    };
    let Ok(repo) = skarn_git::GitRepo::open(Path::new(root_str)) else {
        return (false, Vec::new(), None, WorkingTreeDiffStats::default());
    };
    match repo.status() {
        Ok(status) => {
            let stats = compute_working_tree_diff_stats(&repo, &status.entries);
            (true, status.entries, status.branch, stats)
        }
        Err(_) => (true, Vec::new(), None, WorkingTreeDiffStats::default()),
    }
}

fn compute_working_tree_diff_stats(
    repo: &skarn_git::GitRepo,
    entries: &[skarn_git::FileStatus],
) -> WorkingTreeDiffStats {
    let mut additions = 0usize;
    let mut deletions = 0usize;
    const MAX_DIFF_STAT_FILES: usize = 64;
    for entry in entries.iter().take(MAX_DIFF_STAT_FILES) {
        if entry.staged != skarn_git::Slot::Unmodified {
            if let Ok(diff) = repo.diff_index(&entry.path) {
                let (a, d) = count_file_diff_lines(&diff);
                additions += a;
                deletions += d;
            }
        }
        if entry.worktree != skarn_git::Slot::Unmodified {
            if let Ok(diff) = repo.diff_workdir(&entry.path) {
                let (a, d) = count_file_diff_lines(&diff);
                additions += a;
                deletions += d;
            }
        }
    }
    WorkingTreeDiffStats {
        files: entries.len(),
        additions,
        deletions,
    }
}

fn count_file_diff_lines(diff: &skarn_git::FileDiff) -> (usize, usize) {
    let mut add = 0usize;
    let mut del = 0usize;
    for hunk in &diff.hunks {
        for line in &hunk.lines {
            match line.origin {
                '+' => add += 1,
                '-' => del += 1,
                _ => {}
            }
        }
    }
    (add, del)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_status_respects_strict_mutual_exclusivity_priority() {
        assert_eq!(
            derive_sidebar_status(true, true, true, true),
            SidebarStatus::NeedsApproval
        );
        assert_eq!(
            derive_sidebar_status(false, true, true, true),
            SidebarStatus::Working
        );
        assert_eq!(
            derive_sidebar_status(false, false, true, true),
            SidebarStatus::Error
        );
        assert_eq!(
            derive_sidebar_status(false, false, false, true),
            SidebarStatus::Unread
        );
        assert_eq!(
            derive_sidebar_status(false, false, false, false),
            SidebarStatus::Idle
        );
    }

    #[test]
    fn turn_work_summary_aggregates_steps_calls_issues_and_duration() {
        let thought = "- Read runtime state\n- Check GPUI layout\n";
        let tools = vec![
            ToolWorkItem {
                call_id: "c1".into(),
                tool_name: "read_file".into(),
                args_summary: r#"{"path":"src/main.rs"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "c2".into(),
                tool_name: "edit_file".into(),
                args_summary: r#"{"path":"src/theme.rs"}"#.into(),
                result_summary: Some("failed".into()),
                is_err: true,
                policy_blocked: false,
                finished: true,
            },
        ];
        let summary = TurnWorkSummaryData::from_parts("t1", thought.into(), tools, 2.4, false)
            .expect("non-empty work summary");
        assert_eq!(summary.steps_count(), 2);
        assert_eq!(summary.calls_count(), 2);
        assert_eq!(summary.issue_count, 1);
        assert_eq!(
            summary.collapsed_label(),
            "Worked for 2.4s · 2 steps · 2 calls"
        );
        assert_eq!(
            summary.summary_toggle_label(),
            "Show work (2 steps · 2 calls)"
        );
    }

    #[test]
    fn reasoning_selector_hides_on_none_and_filters_mandatory_off_options() {
        let none_cap = ReasoningCapabilityDto::default();
        assert!(visible_reasoning_levels(&none_cap).is_empty());
        assert_eq!(
            resolve_effective_reasoning_effort(Some("high"), &none_cap),
            None
        );

        let mandatory_levels = ReasoningCapabilityDto {
            kind: ReasoningKindDto::Levels,
            supported_levels: vec!["none".into(), "low".into(), "medium".into(), "high".into()],
            default_level: Some("medium".into()),
            mandatory: true,
            supports_custom_passthrough: false,
        };
        let options = visible_reasoning_levels(&mandatory_levels);
        assert_eq!(
            options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            vec!["low", "medium", "high"]
        );
        assert!(options.iter().any(|o| o.id == "medium" && o.is_default));
    }

    #[test]
    fn context_window_metrics_format_and_tone_match_studio_thresholds() {
        assert_eq!(format_compact_tokens(950), "950");
        assert_eq!(format_compact_tokens(12_400), "12.4k");
        assert_eq!(format_compact_tokens(128_000), "128k");

        let usage = skarn_protocol::ContextWindowUsageDto {
            used_tokens: 96_000,
            context_window: 128_000,
            compaction_threshold_ratio: 0.85,
            system_and_tools_tokens: 12_000,
            system_and_rules_tokens: 2_000,
            tools_tokens: 10_000,
            messages_tokens: 84_000,
            attachments_tokens: 0,
            is_estimated: false,
        };
        let warn = compute_context_metrics(Some(&usage), None, false);
        assert_eq!(warn.percent_rounded, 75);
        assert_eq!(warn.tone, ContextTone::Warn);
        assert!(warn.can_compact);

        let blocked = compute_context_metrics(Some(&usage), None, true);
        assert!(!blocked.can_compact);
    }

    #[test]
    fn minimal_text_change_handles_ascii_and_multibyte_utf16() {
        assert!(compute_minimal_text_change("same", "same").is_none());

        let mut s = "line1\n🦀 hello\nline3".to_string();
        let target = "line1\n🦀 world\nline3";
        let change = compute_minimal_text_change(&s, target).expect("change");
        assert_eq!(change.start.line, 1);
        assert_eq!(change.start.utf16_column, 3); // 🦀 (2 UTF-16) + space (1)
        assert_eq!(change.replacement, "world");
        apply_text_changes_to_string(&mut s, &[change]);
        assert_eq!(s, target);
    }

    fn base_live_session(id: &str, title: &str) -> AgentSessionLiveDto {
        AgentSessionLiveDto {
            session_id: SessionId::new(id).expect("session id"),
            title: title.into(),
            created_at: None,
            updated_at: None,
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        }
    }

    #[test]
    fn two_round_turn_collapses_into_one_summary_folds_interim_and_clears_recovered_issue() {
        use skarn_protocol::{
            AgentTimelineEntryDto, AgentTurnDoneDto, ChatDeltaDto, MessageDto, MessageId,
            MessageRole, ToolCallStartedDto, ToolResultDto, TurnId,
        };

        let sid = SessionId::new("sess_u3").expect("sid");
        let req = RequestId::new("req_u3").expect("req");
        let t1 = TurnId::new("turn_round_1").expect("t1");
        let t2 = TurnId::new("turn_round_2").expect("t2");
        let m_user = MessageId::new("msg_user_1").expect("mu");
        let m_interim = MessageId::new("msg_interim_1").expect("mi");
        let m_final = MessageId::new("msg_final_2").expect("mf");

        let mut session = base_live_session("sess_u3", "Fix agent loop");
        session.messages.push(MessageDto {
            message_id: m_user,
            session_id: sid.clone(),
            role: MessageRole::User,
            text: "Please fix the agent loop".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });
        // Durable final answer saved at end of Round 2.
        session.messages.push(MessageDto {
            message_id: m_final.clone(),
            session_id: sid.clone(),
            role: MessageRole::Assistant,
            text: "Done! Fixed the issue cleanly.".into(),
            model_id: Some("test/model".into()),
            images: Vec::new(),
            context_mentions: Vec::new(),
        });

        let relaunch_text =
            "The first agent hit its tool-iteration cap before reporting. Relaunching...";
        session.timeline = vec![
            AgentTimelineEntryDto {
                sequence: 1,
                event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    call_id: "c1".into(),
                    tool_name: "subagent".into(),
                    args_json: r#"{"task":"inspect"}"#.into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 2,
                event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    call_id: "c1".into(),
                    result_summary: "iteration cap reached".into(),
                    is_err: true,
                    policy_blocked: false,
                }),
            },
            AgentTimelineEntryDto {
                sequence: 3,
                event: AgentTimelineEventDto::Message(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    message_id: m_interim,
                    sequence: 1,
                    text: relaunch_text.into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 4,
                event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t2.clone(),
                    call_id: "c2".into(),
                    tool_name: "edit_file".into(),
                    args_json: r#"{"path":"src/composer.rs"}"#.into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 5,
                event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t2.clone(),
                    call_id: "c2".into(),
                    result_summary: "updated".into(),
                    is_err: false,
                    policy_blocked: false,
                }),
            },
            AgentTimelineEntryDto {
                sequence: 6,
                event: AgentTimelineEventDto::Message(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t2.clone(),
                    message_id: m_final,
                    sequence: 1,
                    text: "Done! Fixed the issue cleanly.".into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 7,
                event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                    request_id: req,
                    session_id: sid,
                    turn_id: t2,
                    total_tokens: 1200,
                    cost_usd: 0.01,
                    num_tools: 2,
                    approved: 0,
                    denied: 0,
                    completed: true,
                    end_message: "ok".into(),
                    model_id: Some("test/model".into()),
                    error: None,
                    context_usage: None,
                }),
            },
        ];

        let mut timings = HashMap::new();
        timings.insert(
            "turn_round_1".to_string(),
            TurnTiming {
                started_at_ms: 10_000,
                finished_at_ms: Some(18_400),
            },
        );
        timings.insert(
            "turn_round_2".to_string(),
            TurnTiming {
                started_at_ms: 18_400,
                finished_at_ms: Some(28_600),
            },
        );

        let items = build_transcript_items_with_timings(&session, &timings, 30_000);
        assert_eq!(items.len(), 2, "expected User + single AssistantTurn");
        assert!(matches!(items[0], TranscriptItem::UserMessage { .. }));
        let TranscriptItem::AssistantTurn {
            work, prose, error, ..
        } = &items[1]
        else {
            panic!("expected single AssistantTurn after UserMessage");
        };
        assert!(error.is_none());
        assert_eq!(prose, "Done! Fixed the issue cleanly.");
        assert!(
            !prose.contains("Relaunching"),
            "interim narration must not leak into final prose"
        );
        let work = work.as_ref().expect("single TurnWorkSummaryData");
        assert_eq!(work.calls_count(), 2);
        assert_eq!(work.steps_count(), 1);
        assert_eq!(work.interim_narrations, vec![relaunch_text.to_string()]);
        assert!((work.duration_seconds - 18.6).abs() < 0.01);
        assert_eq!(work.unresolved_issues, 0);
        assert_eq!(work.issue_count, 0);
        assert_eq!(work.recovered_issues, 1);
        assert!(
            work.tools[0].is_err,
            "expanded inner tool row retains error"
        );
        assert!(!work.tools[1].is_err);
        assert_eq!(
            work.collapsed_label(),
            "Worked for 18.6s · 1 step · 2 calls"
        );
    }

    #[test]
    fn unresolved_error_turn_keeps_top_level_issue_badge() {
        use skarn_protocol::{
            AgentTimelineEntryDto, AgentTurnDoneDto, MessageId, ToolCallStartedDto, ToolResultDto,
            TurnId,
        };

        let sid = SessionId::new("sess_fail").expect("sid");
        let req = RequestId::new("req_fail").expect("req");
        let t1 = TurnId::new("turn_fail").expect("t1");
        let mut session = base_live_session("sess_fail", "Failing turn");
        session.messages.push(skarn_protocol::MessageDto {
            message_id: MessageId::new("msg_u").expect("u"),
            session_id: sid.clone(),
            role: skarn_protocol::MessageRole::User,
            text: "Run broken command".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });
        session.timeline = vec![
            AgentTimelineEntryDto {
                sequence: 1,
                event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    call_id: "c1".into(),
                    tool_name: "run_command".into(),
                    args_json: "{}".into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 2,
                event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    call_id: "c1".into(),
                    result_summary: "permission denied".into(),
                    is_err: true,
                    policy_blocked: true,
                }),
            },
            AgentTimelineEntryDto {
                sequence: 3,
                event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                    request_id: req,
                    session_id: sid,
                    turn_id: t1,
                    total_tokens: 0,
                    cost_usd: 0.0,
                    num_tools: 1,
                    approved: 0,
                    denied: 1,
                    completed: false,
                    end_message: "blocked".into(),
                    model_id: None,
                    error: Some(ProtocolErrorDto {
                        code: "policy_blocked".into(),
                        message: "Action blocked".into(),
                        ..Default::default()
                    }),
                    context_usage: None,
                }),
            },
        ];

        let items = build_transcript_items(&session);
        let TranscriptItem::AssistantTurn { work, error, .. } = &items[1] else {
            panic!("expected AssistantTurn");
        };
        assert!(error.is_some());
        let w = work.as_ref().expect("work summary");
        assert_eq!(w.unresolved_issues, 1);
        assert_eq!(w.issue_count, 1);
        assert_eq!(w.recovered_issues, 0);
    }

    #[test]
    fn live_context_metrics_update_above_zero_mid_turn_and_include_subagents() {
        use skarn_protocol::{
            AgentTimelineEntryDto, ChatDeltaDto, MessageDto, MessageId, MessageRole,
            SubagentActivityDto, SubagentCompletedDto, SubagentPolicyDto, SubagentRunState,
            SubagentSnapshotDto, TurnId,
        };

        let sid = SessionId::new("sess_ctx").expect("sid");
        let req = RequestId::new("req_ctx").expect("req");
        let t1 = TurnId::new("t_ctx").expect("t1");
        let mut session = base_live_session("sess_ctx", "Active run");
        session.active_request_id = Some(req.clone());
        session.context_usage = None; // Gateway omitted usage fields.
        session.messages.push(MessageDto {
            message_id: MessageId::new("mu").expect("mu"),
            session_id: sid.clone(),
            role: MessageRole::User,
            text: "Analyze this large codebase and report findings".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });
        session.timeline.push(AgentTimelineEntryDto {
            sequence: 1,
            event: AgentTimelineEventDto::Message(ChatDeltaDto {
                request_id: req,
                session_id: sid.clone(),
                turn_id: t1,
                message_id: MessageId::new("ma").expect("ma"),
                sequence: 1,
                text: "a".repeat(1200),
            }),
        });
        session.subagents.push(SubagentSnapshotDto {
            started: SubagentActivityDto::Started {
                parent_session_id: sid.clone(),
                child_id: "child-1".into(),
                name: Some("Explorer".into()),
                policy: SubagentPolicyDto::ReadOnly,
                mission: "Search modules for auth bugs".into(),
            },
            state: SubagentRunState::Done,
            tool_name: None,
            timeline: vec![SubagentActivityDto::Delta {
                parent_session_id: sid.clone(),
                child_id: "child-1".into(),
                message_id: "sub_m1".into(),
                sequence: 1,
                text: "x".repeat(800),
            }],
            completed: Some(SubagentCompletedDto {
                child_id: "child-1".into(),
                parent_session_id: sid,
                policy: SubagentPolicyDto::ReadOnly,
                ok: true,
                error: None,
                final_message: "Found 2 auth findings".into(),
                artifacts: Vec::new(),
                terminal_status: None,
                steps_used: Some(3),
                max_steps: Some(8),
                elapsed_ms: Some(4_200),
            }),
            cancelled: false,
        });

        let metrics = compute_live_context_metrics(Some(&session), Some(128_000), true);
        assert!(
            metrics.used_tokens > 2_000,
            "expected live token estimate > 2000, got {}",
            metrics.used_tokens
        );
        assert!(
            metrics.percent_rounded >= 1,
            "expected radial ring percent >= 1% mid-turn, got {}%",
            metrics.percent_rounded
        );
        assert!(metrics.is_estimated);
        assert_eq!(metrics.main_thread_tokens, metrics.used_tokens);
        assert_eq!(metrics.subagent_count, 1);
        assert!(metrics.subagent_offloaded_tokens > 200);
    }

    #[test]
    fn structured_plan_extraction_and_turn_file_change_deltas() {
        let prose = "I explored the files.\n\n## Plan\nUpdate the shell safely.\n1. Add toggle pill to composer.rs\n2. Render PlanCard in transcript.rs\n3. Add tests\n";
        let plan = extract_structured_plan("turn-1", prose).expect("plan extracted");
        assert_eq!(plan.title, "Plan");
        assert_eq!(plan.summary.as_deref(), Some("Update the shell safely."));
        assert_eq!(plan.steps.len(), 3);
        assert_eq!(plan.steps[0], "Add toggle pill to composer.rs");

        // Regular prose without a plan heading should not trigger a PlanCard.
        assert!(extract_structured_plan("t2", "Here are three tips:\n1. One\n2. Two\n").is_none());

        let tools = vec![
            ToolWorkItem {
                call_id: "c1".into(),
                tool_name: "edit_file".into(),
                args_summary: r#"{"path":"apps/skarn-gpui/src/composer.rs","old_string":"a\nb\n","new_string":"a\nb\nc\nd\n"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "c2".into(),
                tool_name: "edit_file".into(),
                args_summary: r#"{"path":"apps/skarn-gpui/src/composer.rs","old_string":"x\ny\n","new_string":"z\n"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "c3".into(),
                tool_name: "write_file".into(),
                args_summary: r#"{"path":"apps/skarn-gpui/src/command_palette.rs","content":"l1\nl2\nl3\n"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
        ];
        let summary = TurnWorkSummaryData::from_parts("t1", String::new(), tools, 1.8, false)
            .expect("summary");
        assert_eq!(summary.file_changes.len(), 2);
        assert_eq!(
            summary.file_changes[0].path,
            "apps/skarn-gpui/src/composer.rs"
        );
        assert_eq!(summary.file_changes[0].additions, 3);
        assert_eq!(summary.file_changes[0].deletions, 2);
        assert_eq!(leaf_filename(&summary.file_changes[0].path), "composer.rs");
        assert_eq!(summary.total_additions(), 6);
        assert_eq!(summary.total_deletions(), 2);
    }

    #[test]
    fn cli_args_parse_surface_flags_and_workspace_paths() {
        assert_eq!(
            StartupSurface::parse_cli_args(Vec::<String>::new()),
            (None, None)
        );
        assert_eq!(
            StartupSurface::parse_cli_args(["--editor".to_string()]),
            (Some(StartupSurface::Editor), None)
        );
        assert_eq!(
            StartupSurface::parse_cli_args(["--both".to_string()]),
            (Some(StartupSurface::Both), None)
        );
        assert_eq!(
            StartupSurface::parse_cli_args(["--agents".to_string()]),
            (Some(StartupSurface::Agents), None)
        );

        let cli_dir = tempfile::tempdir().expect("cli tempdir");
        let cli_file = cli_dir.path().join("hello.rs");
        std::fs::write(&cli_file, "fn main() {}\n").expect("write cli file");
        let expected_dir = skarn_fs::strip_verbatim_prefix(
            &std::fs::canonicalize(cli_dir.path())
                .unwrap_or_else(|_| cli_dir.path().to_path_buf())
                .to_string_lossy(),
        )
        .into_owned();

        let (surf_dir, ws_dir) =
            StartupSurface::parse_cli_args([cli_dir.path().to_string_lossy().to_string()]);
        assert_eq!(surf_dir, None);
        assert_eq!(ws_dir.as_deref(), Some(expected_dir.as_str()));

        let (surf_file, ws_file) = StartupSurface::parse_cli_args([
            "--editor".to_string(),
            cli_file.to_string_lossy().to_string(),
        ]);
        assert_eq!(surf_file, Some(StartupSurface::Editor));
        assert_eq!(ws_file.as_deref(), Some(expected_dir.as_str()));

        let missing = cli_dir.path().join("does-not-exist-xyz");
        assert_eq!(
            StartupSurface::parse_cli_args([missing.to_string_lossy().to_string()]),
            (None, None)
        );
    }

    #[test]
    fn streaming_header_label_switches_from_thinking_to_responding_when_prose_begins() {
        let mut work = TurnWorkSummaryData::from_parts(
            "t_header_lbl",
            "Analyzing repository layout".into(),
            Vec::new(),
            12.4,
            true,
        )
        .expect("work summary");
        assert!(
            work.collapsed_label().contains("thinking ..."),
            "before visible prose, expected thinking label, got {}",
            work.collapsed_label()
        );

        work.has_visible_prose = true;
        assert!(
            work.collapsed_label().contains("responding ..."),
            "once visible prose starts, expected responding label, got {}",
            work.collapsed_label()
        );
        assert!(
            !work.collapsed_label().contains("thinking ..."),
            "header must not remain stuck on thinking ... while prose streams"
        );
    }

    #[test]
    fn project_key_respects_os_case_sensitivity() {
        #[cfg(windows)]
        {
            assert_eq!(
                project_key(Some(r"\\?\E:\Projects\Skarn\")),
                project_key(Some("e:/projects/skarn"))
            );
            assert_eq!(
                project_key(Some(r"E:\Projects\\Skarn///")),
                "e:/projects/skarn"
            );
        }
        #[cfg(not(windows))]
        {
            assert_ne!(
                project_key(Some("/home/dev/Skarn")),
                project_key(Some("/home/dev/skarn"))
            );
            assert_eq!(project_key(Some("/home/dev//Skarn/")), "/home/dev/Skarn");
            assert_eq!(project_key(Some("/")), "/");
        }
        assert_eq!(project_key(None), "__no_project__");
        assert_eq!(project_key(Some("   ")), "__no_project__");
    }

    #[test]
    fn update_progress_callback_forwards_nonzero_bytes_and_percent() {
        let progress = Arc::new(UpdateDownloadProgress::new(1000));
        let cb = progress.callback();
        assert_eq!(progress.snapshot(), (0, 1000));
        assert!(!progress.is_done());
        cb(250, 1000);
        let (downloaded, total) = progress.snapshot();
        assert_eq!((downloaded, total), (250, 1000));
        let pct = (downloaded as f64 / total as f64 * 100.0).round();
        assert_eq!(pct, 25.0);
        cb(1000, 1000);
        progress.mark_done();
        assert_eq!(progress.snapshot(), (1000, 1000));
        assert!(progress.is_done());
    }

    #[test]
    fn toast_all_hovered_helper_tracks_pause_state() {
        let now = std::time::Instant::now();
        let mut q = crate::toasts::ToastQueue::new();
        assert!(!q.all_hovered());
        let id = q.push(ToastTone::Error, "Failed", Some("detail".into()), now);
        assert!(!q.all_hovered());
        assert!(q.set_hovered(id, true, now));
        assert!(!q.set_hovered(id, true, now)); // duplicate hover emits no spurious notify
        assert!(q.all_hovered());
        assert!(q.set_hovered(id, false, now));
        assert!(!q.all_hovered());
    }

    #[test]
    fn keyring_status_and_update_install_stay_off_ui_thread() {
        let src = include_str!("runtime_bridge.rs");

        // 1. `refresh_runtime_caches` must never call `runtime.api_key_status()`.
        let cache_fn = src
            .split("pub fn refresh_runtime_caches(&mut self) {")
            .nth(1)
            .expect("refresh_runtime_caches exists")
            .split('}')
            .next()
            .expect("refresh_runtime_caches body");
        assert!(
            !cache_fn.contains("api_key_status"),
            "refresh_runtime_caches must not call runtime.api_key_status() synchronously"
        );

        // 2. `download_and_install_update` must run `install_verified_update` inside
        //    `background_executor().spawn(...)`, never inside `this.update(...)`.
        let update_fn = src
            .split("pub fn download_and_install_update(")
            .nth(1)
            .expect("download_and_install_update exists")
            .split("pub(crate) struct UpdateDownloadProgress")
            .next()
            .expect("download_and_install_update body");
        let spawn_idx = update_fn
            .find("install_verified_update(")
            .expect("install_verified_update call");
        let before = &update_fn[..spawn_idx];
        assert!(
            before
                .rfind("background_executor()")
                .is_some_and(|bg| before.rfind("this.update(").is_none_or(|upd| bg > upd)),
            "install_verified_update must execute on background_executor(), not inside this.update()"
        );
    }

    #[gpui::test]
    async fn delete_session_removes_inactive_and_active_without_resurrection_on_resync(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bridge = cx.update(|cx| cx.new(|cx| RuntimeBridge::with_runtime(rt, false, cx)));

        let (sid_a, sid_b) = cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.new_session(cx);
                let a = b.active_session_id.clone().expect("sid_a");
                b.new_session(cx);
                let b_id = b.active_session_id.clone().expect("sid_b");
                b.last_stream_message_id = Some("msg-stale".into());
                (a, b_id)
            })
        });
        assert_ne!(sid_a, sid_b);

        // 1. Delete inactive session (sid_a) -> active session (sid_b) remains selected.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| b.delete_session(sid_a.clone(), cx));
        });
        cx.read(|cx| {
            let b = bridge.read(cx);
            assert_eq!(b.active_session_id.as_ref(), Some(&sid_b));
            assert!(b.snapshot.sessions.iter().all(|s| s.session_id != sid_a));
            assert!(b
                .bootstrap
                .agent_sessions
                .iter()
                .all(|s| s.session_id != sid_a));
        });

        // 2. Resync does not resurrect sid_a.
        cx.update(|cx| {
            bridge.update(cx, |b, _| b.resync_from_runtime());
        });
        cx.read(|cx| {
            let b = bridge.read(cx);
            assert!(b.snapshot.sessions.iter().all(|s| s.session_id != sid_a));
            assert!(b
                .bootstrap
                .agent_sessions
                .iter()
                .all(|s| s.session_id != sid_a));
        });

        // 3. Delete active session (sid_b) -> resets cleanly to empty state & clears last_stream_message_id.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| b.delete_session(sid_b.clone(), cx));
        });
        cx.read(|cx| {
            let b = bridge.read(cx);
            assert!(b.active_session_id.is_none());
            assert!(b.last_stream_message_id.is_none());
            assert!(b.snapshot.sessions.is_empty());
            assert!(b.bootstrap.agent_sessions.is_empty());
        });

        // 4. Resync after deleting the last session keeps state cleanly empty.
        cx.update(|cx| {
            bridge.update(cx, |b, _| b.resync_from_runtime());
        });
        cx.read(|cx| {
            let b = bridge.read(cx);
            assert!(b.active_session_id.is_none());
            assert!(b.snapshot.sessions.is_empty());
            assert!(b.bootstrap.agent_sessions.is_empty());
        });
    }
}
