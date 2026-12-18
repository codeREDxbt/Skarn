//! Shell-agnostic `SkarnRuntime` <-> GPUI bridge.
//!
//! Boots `Arc<SkarnRuntime>` on `skarn_runtime::async_rt`, subscribes to its
//! broadcast `RuntimeEvent` stream, and pushes state updates into GPUI entities
//! via `AsyncApp::update(...)` + `cx.notify()` with zero polling loops.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{AsyncApp, Context, Task, WeakEntity};
use serde::{Deserialize, Serialize};
use skarn_protocol::{
    AgentModeDto, AgentPhase, AgentSessionLiveDto, AgentSessionSummaryDto, AgentTimelineEventDto,
    AgentsSnapshotDto, ApiKeyStatusDto, ApprovalNeededDto, BootstrapState, CommandResultDto,
    DecisionDto, FrontendCommand, FrontendEvent, MentionCandidateDto, ModelDto, ProtocolErrorDto,
    ReasoningCapabilityDto, ReasoningKindDto, RequestEnvelope, RequestId, SessionId,
    SettingsPatchDto, SkillSourceDto, PROTOCOL_VERSION,
};
use skarn_runtime::{AgentsProjection, RuntimeEvent, SkarnRuntime};
use uuid::Uuid;

use crate::theme::{StudioTheme, ThemeVariant};

/// Active tab inside the Settings workstation modal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SettingsTab {
    #[default]
    Providers,
    Appearance,
}

/// Persisted GPUI-local UI preferences stored atomically next to `settings.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct GpuiPreferences {
    default_view_mode: String,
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

fn normalize_project_path(path: Option<&str>) -> Option<String> {
    let trimmed = path?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    let stripped = normalized.trim_end_matches('/');
    if stripped.is_empty() {
        Some(normalized)
    } else {
        Some(stripped.to_string())
    }
}

fn project_key(path: Option<&str>) -> String {
    normalize_project_path(path)
        .map(|p| p.to_ascii_lowercase())
        .unwrap_or_else(|| "__no_project__".to_string())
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
        rows.insert(
            sid.as_str().to_string(),
            SessionRowView {
                session_id: sid,
                title: if summary.title.trim().is_empty() {
                    "Untitled session".to_string()
                } else {
                    summary.title.clone()
                },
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

/// Split `<think>...</think>` or `<thinking>...</thinking>` blocks from assistant prose,
/// including an unclosed trailing `<think>` block while streaming.
pub fn split_thinking_blocks(content: &str) -> (String, String) {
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
        if let Some(end_idx) = after_open.find(close_tag) {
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

/// Aggregated per-turn work drawer data (`Worked for X.Xs · N steps · M calls`).
#[derive(Clone, Debug, PartialEq)]
pub struct TurnWorkSummaryData {
    pub turn_id: String,
    pub thought: String,
    pub steps: Vec<String>,
    pub tools: Vec<ToolWorkItem>,
    pub issue_count: usize,
    pub duration_seconds: f64,
    pub is_streaming: bool,
    pub active_tool_label: Option<String>,
    pub modified_files: Vec<String>,
}

impl TurnWorkSummaryData {
    pub fn from_parts(
        turn_id: impl Into<String>,
        thought: String,
        tools: Vec<ToolWorkItem>,
        duration_seconds: f64,
        is_streaming: bool,
    ) -> Option<Self> {
        let trimmed_thought = thought.trim().to_string();
        if trimmed_thought.is_empty() && tools.is_empty() {
            return None;
        }
        let steps = extract_reasoning_steps(&trimmed_thought);
        let issue_count = tools
            .iter()
            .filter(|t| t.is_err || t.policy_blocked)
            .count();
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
        let modified_files = tools
            .iter()
            .filter(|t| t.is_modified_file_tool())
            .map(ToolWorkItem::target_hint)
            .collect();

        Some(Self {
            turn_id: turn_id.into(),
            thought: trimmed_thought,
            steps,
            tools,
            issue_count,
            duration_seconds: duration_seconds.max(0.0),
            is_streaming,
            active_tool_label,
            modified_files,
        })
    }

    pub fn steps_count(&self) -> usize {
        self.steps.len()
    }

    pub fn calls_count(&self) -> usize {
        self.tools.len()
    }

    pub fn collapsed_label(&self) -> String {
        if self.is_streaming {
            let mut s = format!("Working · {:.1}s", self.duration_seconds);
            if let Some(tool) = &self.active_tool_label {
                s.push_str(&format!(" · {tool} ..."));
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
    },
    AssistantTurn {
        id: String,
        turn_id: String,
        work: Option<Box<TurnWorkSummaryData>>,
        prose: String,
        is_streaming: bool,
        error: Option<String>,
    },
    ApprovalCard {
        id: String,
        approval: Box<ApprovalNeededDto>,
    },
}

/// Project an `AgentSessionLiveDto` into ordered `TranscriptItem`s:
/// durable messages first, active streaming/timeline turn work, and inline
/// approval cards pinned visibly outside collapsed drawers.
pub fn build_transcript_items(session: &AgentSessionLiveDto) -> Vec<TranscriptItem> {
    let mut items = Vec::new();
    let mut seen_message_ids: HashSet<String> = HashSet::new();

    for msg in &session.messages {
        seen_message_ids.insert(msg.message_id.as_str().to_string());
        match msg.role {
            skarn_protocol::MessageRole::User => {
                items.push(TranscriptItem::UserMessage {
                    id: msg.message_id.as_str().to_string(),
                    text: msg.text.clone(),
                });
            }
            skarn_protocol::MessageRole::Assistant => {
                let (thought, prose) = split_thinking_blocks(&msg.text);
                let work = TurnWorkSummaryData::from_parts(
                    msg.message_id.as_str(),
                    thought,
                    Vec::new(),
                    0.0,
                    false,
                )
                .map(Box::new);
                items.push(TranscriptItem::AssistantTurn {
                    id: msg.message_id.as_str().to_string(),
                    turn_id: msg.message_id.as_str().to_string(),
                    work,
                    prose,
                    is_streaming: false,
                    error: None,
                });
            }
            skarn_protocol::MessageRole::Tool | skarn_protocol::MessageRole::System => {}
        }
    }

    // Aggregate timeline events by `turn_id` in arrival order.
    struct TurnAcc {
        turn_id: String,
        tools: Vec<ToolWorkItem>,
        tool_index: HashMap<String, usize>,
        raw_text: String,
        error: Option<String>,
        completed: bool,
    }

    let mut turn_order: Vec<String> = Vec::new();
    let mut turns: HashMap<String, TurnAcc> = HashMap::new();

    for entry in &session.timeline {
        match &entry.event {
            AgentTimelineEventDto::ToolCallStarted(started) => {
                let key = started.turn_id.as_str().to_string();
                let acc = turns.entry(key.clone()).or_insert_with(|| {
                    turn_order.push(key.clone());
                    TurnAcc {
                        turn_id: key,
                        tools: Vec::new(),
                        tool_index: HashMap::new(),
                        raw_text: String::new(),
                        error: None,
                        completed: false,
                    }
                });
                let idx = acc.tools.len();
                acc.tool_index.insert(started.call_id.clone(), idx);
                acc.tools.push(ToolWorkItem {
                    call_id: started.call_id.clone(),
                    tool_name: started.tool_name.clone(),
                    args_summary: started.args_json.clone(),
                    result_summary: None,
                    is_err: false,
                    policy_blocked: false,
                    finished: false,
                });
            }
            AgentTimelineEventDto::ToolResult(result) => {
                let key = result.turn_id.as_str().to_string();
                let acc = turns.entry(key.clone()).or_insert_with(|| {
                    turn_order.push(key.clone());
                    TurnAcc {
                        turn_id: key,
                        tools: Vec::new(),
                        tool_index: HashMap::new(),
                        raw_text: String::new(),
                        error: None,
                        completed: false,
                    }
                });
                if let Some(&idx) = acc.tool_index.get(&result.call_id) {
                    if let Some(tool) = acc.tools.get_mut(idx) {
                        tool.result_summary = Some(result.result_summary.clone());
                        tool.is_err = result.is_err;
                        tool.policy_blocked = result.policy_blocked;
                        tool.finished = true;
                    }
                }
            }
            AgentTimelineEventDto::Message(delta) => {
                if seen_message_ids.contains(delta.message_id.as_str()) {
                    continue;
                }
                let key = delta.turn_id.as_str().to_string();
                let acc = turns.entry(key.clone()).or_insert_with(|| {
                    turn_order.push(key.clone());
                    TurnAcc {
                        turn_id: key,
                        tools: Vec::new(),
                        tool_index: HashMap::new(),
                        raw_text: String::new(),
                        error: None,
                        completed: false,
                    }
                });
                acc.raw_text = delta.text.clone();
            }
            AgentTimelineEventDto::ChatCompleted(done) => {
                let key = done.turn_id.as_str().to_string();
                if let Some(acc) = turns.get_mut(&key) {
                    if !seen_message_ids.contains(done.message_id.as_str()) && !done.text.is_empty()
                    {
                        acc.raw_text = done.text.clone();
                    }
                    acc.completed = true;
                }
            }
            AgentTimelineEventDto::ChatFailed(fail) => {
                let key = fail.turn_id.as_str().to_string();
                let acc = turns.entry(key.clone()).or_insert_with(|| {
                    turn_order.push(key.clone());
                    TurnAcc {
                        turn_id: key,
                        tools: Vec::new(),
                        tool_index: HashMap::new(),
                        raw_text: String::new(),
                        error: None,
                        completed: true,
                    }
                });
                acc.error = Some(fail.error.message.clone());
                acc.completed = true;
            }
            AgentTimelineEventDto::AgentTurnDone(done) => {
                let key = done.turn_id.as_str().to_string();
                if let Some(acc) = turns.get_mut(&key) {
                    acc.completed = true;
                    if let Some(err) = &done.error {
                        acc.error = Some(err.message.clone());
                    }
                }
            }
        }
    }

    let session_running = session.active_request_id.is_some();
    for key in turn_order {
        if let Some(acc) = turns.remove(&key) {
            let (thought, prose) = split_thinking_blocks(&acc.raw_text);
            let is_streaming = !acc.completed && session_running;
            let est_duration = (acc.tools.len() as f64) * 0.6;
            let work = TurnWorkSummaryData::from_parts(
                acc.turn_id.clone(),
                thought,
                acc.tools,
                est_duration,
                is_streaming,
            )
            .map(Box::new);
            if work.is_some() || !prose.is_empty() || acc.error.is_some() {
                items.push(TranscriptItem::AssistantTurn {
                    id: format!("turn-{}", acc.turn_id),
                    turn_id: acc.turn_id,
                    work,
                    prose,
                    is_streaming,
                    error: acc.error,
                });
            }
        }
    }

    // Hard safety invariant: pending approval cards stay visibly pinned outside drawers.
    for approval in &session.approvals {
        items.push(TranscriptItem::ApprovalCard {
            id: format!("approval-{}", approval.approval_id.as_str()),
            approval: Box::new(approval.clone()),
        });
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
    pub context_window: u64,
    pub percent_rounded: u64,
    pub header_summary: String,
    pub tone: ContextTone,
    pub system_tokens: u64,
    pub messages_tokens: u64,
    pub attachments_tokens: u64,
    pub auto_compact_buffer_tokens: u64,
    pub free_space_tokens: u64,
    pub threshold_pct: u64,
    pub is_estimated: bool,
    pub can_compact: bool,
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
    const DEFAULT_WINDOW: u64 = 128_000;
    let context_window = usage
        .map(|u| u.context_window)
        .filter(|&w| w > 0)
        .or_else(|| fallback_window.map(u64::from).filter(|&w| w > 0))
        .unwrap_or(DEFAULT_WINDOW);
    let used_tokens = usage.map(|u| u.used_tokens).unwrap_or(0);
    let ratio_threshold = usage
        .map(|u| u.compaction_threshold_ratio)
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(0.85);
    let ratio = (used_tokens as f64) / (context_window as f64);
    let tone = if ratio >= f64::from(ratio_threshold) {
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
    let header_summary = format!(
        "{approx}{} / {} · {precise_pct}%",
        format_compact_tokens(used_tokens),
        format_compact_tokens(context_window)
    );

    let system_tokens = usage.map(|u| u.system_and_tools_tokens).unwrap_or(0);
    let messages_tokens = usage.map(|u| u.messages_tokens).unwrap_or(0);
    let attachments_tokens = usage.map(|u| u.attachments_tokens).unwrap_or(0);
    let auto_compact_at = ((context_window as f64) * f64::from(ratio_threshold)).round() as u64;
    let auto_compact_buffer_tokens = context_window.saturating_sub(auto_compact_at);
    let free_space_tokens = context_window.saturating_sub(used_tokens);
    let threshold_pct = (f64::from(ratio_threshold) * 100.0).round() as u64;
    let trivial = used_tokens == 0 || (messages_tokens == 0 && attachments_tokens == 0);

    ContextWindowMetrics {
        used_tokens,
        context_window,
        percent_rounded,
        header_summary,
        tone,
        system_tokens,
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
    pub sidebar_open: bool,
    pub sidebar_search: String,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub is_provider_connecting: bool,
    pub provider_feedback: Option<Result<String, String>>,
    pub selected_model_id: Option<String>,
    pub permission_mode: AgentModeDto,
    pub last_error: Option<String>,
    _event_task: Task<()>,
    _boot_probe_task: Task<()>,
    _connect_task: Task<()>,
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
        let bootstrap = runtime.bootstrap();
        let snapshot = runtime.agents_snapshot();
        let theme_variant = ThemeVariant::from_settings_key(&bootstrap.settings.theme);
        let local_only = bootstrap.settings.local_only;
        let gpui_prefs_path = default_gpui_prefs_path(&runtime);
        let default_view_mode = gpui_prefs_path
            .as_deref()
            .map(GpuiPreferences::load)
            .map(|p| TranscriptViewMode::from_key(&p.default_view_mode))
            .unwrap_or(TranscriptViewMode::Normal);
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
                                bridge.apply_runtime_events(batch);
                                cx.notify();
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

        Self {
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
            sidebar_open: true,
            sidebar_search: String::new(),
            settings_open: false,
            settings_tab: SettingsTab::Providers,
            is_provider_connecting: false,
            provider_feedback: None,
            selected_model_id,
            permission_mode: AgentModeDto::AskBeforeChanges,
            last_error: None,
            _event_task: event_task,
            _boot_probe_task: boot_probe_task,
            _connect_task: Task::ready(()),
        }
    }

    fn apply_runtime_events(&mut self, events: Vec<RuntimeEvent>) {
        let mut needs_snapshot = false;
        let mut needs_bootstrap = false;

        for event in events {
            match &event {
                RuntimeEvent::TurnDelta { envelope } => {
                    self.projection.apply(envelope);
                    if let Some(sid) = &envelope.session_id {
                        if self.active_session_id.as_ref() != Some(sid) {
                            self.unread_sessions.insert(sid.clone());
                        }
                    }
                }
                RuntimeEvent::TurnDone { envelope } => {
                    self.projection.apply(envelope);
                    if let Some(sid) = &envelope.session_id {
                        if self.active_session_id.as_ref() != Some(sid) {
                            self.unread_sessions.insert(sid.clone());
                        }
                    }
                    needs_snapshot = true;
                }
                RuntimeEvent::AgentStateChanged { envelope }
                | RuntimeEvent::ApprovalRequested { envelope } => {
                    self.projection.apply(envelope);
                    needs_snapshot = true;
                }
                RuntimeEvent::ModelHandoff { envelope }
                | RuntimeEvent::SessionUpdated { envelope } => {
                    self.projection.apply(envelope);
                    needs_snapshot = true;
                    needs_bootstrap = true;
                }
                RuntimeEvent::Protocol { envelope } => {
                    self.projection.apply(envelope);
                    match &envelope.payload {
                        FrontendEvent::BootstrapState(bs) => {
                            self.bootstrap = (**bs).clone();
                            needs_snapshot = true;
                        }
                        FrontendEvent::ModelsChanged(_) | FrontendEvent::SkarnStatusChanged(_) => {
                            needs_bootstrap = true;
                        }
                        FrontendEvent::Error(err) => {
                            self.last_error = Some(err.message.clone());
                        }
                        _ => {}
                    }
                }
                RuntimeEvent::AgentPreferencesUpdated(prefs) => {
                    if !prefs.selected_model.trim().is_empty() {
                        self.selected_model_id = Some(prefs.selected_model.clone());
                    }
                }
            }
        }

        if needs_bootstrap {
            self.bootstrap = self.runtime.bootstrap();
            self.theme_variant = ThemeVariant::from_settings_key(&self.bootstrap.settings.theme);
            self.local_only = self.bootstrap.settings.local_only;
        }
        if needs_snapshot {
            self.snapshot = self.runtime.agents_snapshot();
            self.active_session_id = self
                .snapshot
                .selected_session_id
                .clone()
                .or_else(|| self.active_session_id.clone())
                .filter(|sid| self.snapshot.sessions.iter().any(|s| &s.session_id == sid))
                .or_else(|| self.snapshot.sessions.first().map(|s| s.session_id.clone()));
            if let Some(active) = self.active_session() {
                if let Some(model_id) = &active.model_id {
                    self.selected_model_id = Some(model_id.clone());
                }
            } else if self.selected_model_id.is_none() {
                self.selected_model_id = self.bootstrap.active_model_id.clone();
            }
        } else {
            self.projection.hydrate(&mut self.snapshot.sessions);
        }
    }

    pub fn resync_from_runtime(&mut self) {
        self.bootstrap = self.runtime.bootstrap();
        self.theme_variant = ThemeVariant::from_settings_key(&self.bootstrap.settings.theme);
        self.local_only = self.bootstrap.settings.local_only;
        self.snapshot = self.runtime.agents_snapshot();
        self.active_session_id = self
            .snapshot
            .selected_session_id
            .clone()
            .or_else(|| self.snapshot.sessions.first().map(|s| s.session_id.clone()));
        if let Some(active) = self.active_session() {
            if let Some(model_id) = &active.model_id {
                self.selected_model_id = Some(model_id.clone());
            }
        } else {
            self.selected_model_id = self.bootstrap.active_model_id.clone();
        }
    }

    pub fn active_session(&self) -> Option<&AgentSessionLiveDto> {
        let sid = self.active_session_id.as_ref()?;
        self.snapshot.sessions.iter().find(|s| &s.session_id == sid)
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
            .unwrap_or_else(|| "Skarn Agents".to_string())
    }

    pub fn is_active_turn_running(&self) -> bool {
        self.active_session().is_some_and(|s| {
            s.active_request_id.is_some()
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
        self.runtime.api_key_status()
    }

    pub fn has_configured_provider(&self) -> bool {
        let status = self.runtime.api_key_status();
        status.connected
            || status.has_key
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

    pub fn active_model(&self) -> Option<ModelDto> {
        let id = self.effective_model_id()?;
        self.available_models().into_iter().find(|m| m.id == id)
    }

    pub fn effective_model_id(&self) -> Option<String> {
        self.active_session()
            .and_then(|s| s.model_id.clone())
            .or_else(|| self.selected_model_id.clone())
            .or_else(|| self.bootstrap.active_model_id.clone())
            .or_else(|| self.available_models().first().map(|m| m.id.clone()))
    }

    pub fn active_reasoning_capability(&self) -> ReasoningCapabilityDto {
        if let Some(model) = self.active_model() {
            return model.reasoning_capability;
        }
        let Some(model_id) = self.effective_model_id() else {
            return ReasoningCapabilityDto::default();
        };
        let mut cap = skarn_ai::infer_reasoning_capability(&model_id);
        let base_url = self
            .bootstrap
            .active_provider_id
            .as_deref()
            .unwrap_or_default();
        skarn_ai::apply_provider_reasoning_policy(base_url, &model_id, &mut cap);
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

    pub fn active_reasoning_effort(&self) -> Option<String> {
        let cap = self.active_reasoning_capability();
        let raw = self
            .active_session()
            .and_then(|s| s.reasoning_effort.as_deref())
            .or_else(|| {
                self.runtime
                    .agent_preferences()
                    .default_reasoning_effort()
                    .as_deref()
                    .map(|_| "")
            })
            .filter(|s| !s.is_empty());
        let fallback = self.runtime.agent_preferences().default_reasoning_effort();
        resolve_effective_reasoning_effort(raw.or(fallback.as_deref()), &cap)
    }

    pub fn active_context_metrics(&self) -> ContextWindowMetrics {
        let usage = self.active_session().and_then(|s| s.context_usage.as_ref());
        let fallback_window = self.active_model().and_then(|m| m.context_window);
        compute_context_metrics(usage, fallback_window, self.is_active_turn_running())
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
            self.last_error = Some(err.message);
        } else {
            self.last_error = None;
        }
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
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

    pub fn set_default_view_mode(&mut self, mode: TranscriptViewMode, cx: &mut Context<Self>) {
        self.default_view_mode = mode;
        self.view_mode = mode;
        if let Some(path) = &self.gpui_prefs_path {
            let prefs = GpuiPreferences {
                default_view_mode: mode.key().to_string(),
            };
            if let Err(err) = prefs.save(path) {
                self.last_error = Some(format!("Could not save view mode preference: {err}"));
            }
        }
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
        let env = self.envelope(
            FrontendCommand::DeleteSession {
                session_id: session_id.clone(),
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.unread_sessions.remove(&session_id);
        self.resync_from_runtime();
        // Ensure safe fallback if active session was deleted
        if self.active_session_id.as_ref() == Some(&session_id) {
            self.active_session_id = self
                .snapshot
                .sessions
                .iter()
                .find(|s| s.session_id != session_id)
                .map(|s| s.session_id.clone());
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

    pub fn set_permission_mode(&mut self, mode: AgentModeDto, cx: &mut Context<Self>) {
        self.permission_mode = mode;
        cx.notify();
    }

    pub fn new_session(&mut self, cx: &mut Context<Self>) {
        let env = self.envelope(FrontendCommand::NewSession, None);
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn switch_session(&mut self, session_id: SessionId, cx: &mut Context<Self>) {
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
        cx.notify();
    }

    pub fn send_prompt(&mut self, prompt: String, cx: &mut Context<Self>) {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return;
        }
        let session_id = match self.active_session_id.clone() {
            Some(id) => id,
            None => {
                self.new_session(cx);
                match self.active_session_id.clone() {
                    Some(id) => id,
                    None => return,
                }
            }
        };
        let model_id = self.effective_model_id();
        let reasoning_effort = self.active_reasoning_effort();
        let req_id = Self::next_request_id();
        let env = self.envelope(
            FrontendCommand::SendAgent {
                request_id: req_id,
                request: skarn_protocol::AgentRequestDto {
                    session_id: session_id.clone(),
                    prompt: trimmed.to_string(),
                    model_id,
                    mode: self.permission_mode,
                    reasoning_effort,
                    system_instructions: None,
                    temperature: None,
                    editor_context: None,
                    attachments: Vec::new(),
                    context_mentions: Vec::new(),
                },
            },
            Some(session_id),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn stop_active_turn(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.active_session() else {
            return;
        };
        let Some(active_req) = session.active_request_id.clone() else {
            return;
        };
        let sid = session.session_id.clone();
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
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn select_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        match self.runtime.set_active_model(&model_id) {
            Ok(canonical) => {
                self.selected_model_id = Some(canonical.clone());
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

    pub fn set_reasoning_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        let Some(sid) = self.active_session_id.clone() else {
            return;
        };
        let env = self.envelope(
            FrontendCommand::SetSessionReasoningEffort {
                session_id: sid.clone(),
                effort,
            },
            Some(sid),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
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
}
