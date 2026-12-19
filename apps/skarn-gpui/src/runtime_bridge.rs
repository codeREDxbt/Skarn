//! Shell-agnostic `SkarnRuntime` <-> GPUI bridge.
//!
//! Boots `Arc<SkarnRuntime>` on `skarn_runtime::async_rt`, subscribes to its
//! broadcast `RuntimeEvent` stream, and pushes state updates into GPUI entities
//! via `AsyncApp::update(...)` + `cx.notify()` with zero polling loops.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{AsyncApp, Context, PathPromptOptions, Task, WeakEntity};
use serde::{Deserialize, Serialize};
use skarn_protocol::{
    ActionClassDto, AgentModeDto, AgentPhase, AgentSessionLiveDto, AgentSessionSummaryDto,
    AgentTimelineEventDto, AgentsSnapshotDto, ApiKeyStatusDto, ApprovalId, ApprovalNeededDto,
    BootstrapState, BufferId, BufferSnapshotDto, CommandResultDto, DecisionDto, DecisionTraceDto,
    DiagnosticDto, DiagnosticSeverity, FileTreeDto, FrontendCommand, FrontendEvent, GitStatusDto,
    LspServerStateDto, MentionCandidateDto, ModelDto, ProtocolErrorDto, ReasoningCapabilityDto,
    ReasoningKindDto, RequestEnvelope, RequestId, ScopedGrantDto, SessionId, SettingsPatchDto,
    SkillSourceDto, StartupMode, SubagentActivityDto, SubagentPolicyDto, SubagentTerminalStatus,
    TextChange, TextPosition, WorkflowApprovalNeededDto, WorkflowRunDto, WorkflowSpecDto,
    WorkflowStatus, WorkspacePath, PROTOCOL_VERSION,
};
use skarn_runtime::{AgentsProjection, AppSurface, RuntimeEvent, SkarnRuntime};
use uuid::Uuid;

use crate::sound::{play_cue, SoundCue};
use crate::theme::{
    StudioTheme, ThemeVariant, EDITOR_AGENT_DOCK_WIDTH_PX, EDITOR_SIDEBAR_WIDTH_PX,
};
use crate::toasts::{ToastQueue, ToastTone};
use crate::updates::{
    check_for_update, download_and_verify_update, launch_installer, UpdateCheckResult, UpdateError,
    UpdateStatus,
};

/// Active tab inside the Editor window's left sidebar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EditorLeftTab {
    #[default]
    Files,
    Changes,
}

/// Active tab inside the Agents window's left rail (`Sessions` | `Automations`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AgentsSidebarTab {
    #[default]
    Sessions,
    Automations,
}

/// Active tab inside the `AgentsWindow` right-side Inspector (`Agents` | `Tasks` | `Changes` | `Files`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InspectorTab {
    #[default]
    Agents,
    Tasks,
    Changes,
    Files,
}

impl InspectorTab {
    pub const ALL: [Self; 4] = [Self::Agents, Self::Tasks, Self::Changes, Self::Files];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Tasks => "Tasks",
            Self::Changes => "Changes",
            Self::Files => "Files",
        }
    }
}

pub const INSPECTOR_DEFAULT_WIDTH_PX: f32 = 380.0;
pub const INSPECTOR_MIN_WIDTH_PX: f32 = 300.0;
pub const INSPECTOR_MAX_WIDTH_PX: f32 = 560.0;
pub const INSPECTOR_AUTO_SURFACE_MIN_VIEWPORT_PX: f32 = 1280.0;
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
/// across bottom-dock toggles and peer windows.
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
        }
    }

    pub fn push_output(&mut self, data: &str) {
        self.parser.process(data.as_bytes());
        if let Some(title) = extract_osc_title(data) {
            self.title = title;
        }
        // Keep viewport pinned to bottom if user hasn't scrolled up manually.
        if self.scroll_offset == 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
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
    Diff { path: WorkspacePath, staged: bool },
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
            Self::Agents => "Agents",
            Self::Editor => "Editor",
            Self::Both => "Both",
        }
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Agents => "Standalone Agents only",
            Self::Editor => "Code Editor + inline Agent dock",
            Self::Both => "Open both peer windows together",
        }
    }

    pub fn from_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agents" | "agents_standalone" => Some(Self::Agents),
            "editor" | "editor_split" => Some(Self::Editor),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    /// Parse explicit `--agents`, `--editor`, or `--both` CLI overrides.
    pub fn from_cli_args(args: impl IntoIterator<Item = String>) -> Option<Self> {
        let mut chosen = None;
        for arg in args {
            match arg.as_str() {
                "--agents" => chosen = Some(Self::Agents),
                "--editor" => chosen = Some(Self::Editor),
                "--both" => chosen = Some(Self::Both),
                _ => {}
            }
        }
        chosen
    }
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
}

/// Test/host hook overriding the OS folder picker dialog.
pub type FolderPickerHook = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Persisted GPUI-local UI preferences stored atomically next to `settings.json`.
#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct GpuiPreferences {
    default_view_mode: String,
    startup_surface: String,
    editor_right_dock_open: bool,
    sound_cues_enabled: bool,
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
    let clean = skarn_fs::strip_verbatim_prefix(trimmed);
    let normalized = clean.replace('\\', "/");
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
    pub startup_surface: StartupSurface,
    pub recent_workspaces: Vec<String>,
    pub last_workspace: Option<PathBuf>,
    folder_picker_hook: Option<FolderPickerHook>,
    pub sidebar_open: bool,
    pub sidebar_search: String,
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub is_provider_connecting: bool,
    pub provider_feedback: Option<Result<String, String>>,
    pub selected_model_id: Option<String>,
    pub permission_mode: AgentModeDto,
    pub last_error: Option<String>,

    // Dual-window IDE workbench state (shared across AgentsWindow & EditorWindow)
    pub file_tree: FileTreeDto,
    pub open_buffers: Vec<BufferSnapshotDto>,
    pub active_buffer_id: Option<BufferId>,
    pub open_tabs: Vec<EditorTabKind>,
    pub active_tab: Option<EditorTabKind>,
    pub git_status: GitStatusDto,
    pub git_entries: Vec<skarn_git::FileStatus>,
    pub git_branch: Option<String>,
    pub git_is_repo: bool,
    pub git_feedback: Option<Result<String, String>>,
    pub diffs: HashMap<(String, bool), ActiveDiffState>,
    pub diagnostics: Vec<DiagnosticDto>,
    pub lsp_servers: Vec<LspServerStateDto>,
    pub quick_open_visible: bool,
    pub agents_changes_open: bool,
    pub inspector_open: bool,
    pub inspector_tab: InspectorTab,
    pub inspector_width_px: f32,
    pub inspector_pinned_closed_sessions: HashSet<SessionId>,
    pub auto_surface_inspector_pending: bool,
    pub focused_subagent_id: Option<String>,
    pub subagents: BTreeMap<String, SubagentCardState>,
    pub subagent_order: Vec<String>,
    pub agents_selected_diff: Option<(String, bool)>,
    pub editor_left_sidebar_open: bool,
    pub editor_left_tab: EditorLeftTab,
    pub editor_right_dock_open: bool,
    pub editor_left_width_px: f32,
    pub editor_right_width_px: f32,

    // Stage G5: Integrated terminal, workflows, decisions, toasts, sound cues, lazy live browser
    pub sound_cues_enabled: bool,
    // Stage G6: Native GPUI auto-updater preferences & state
    pub check_updates_on_startup: bool,
    pub update_status: UpdateStatus,
    pub window_focused: bool,
    pub toasts: ToastQueue,
    pub agents_sidebar_tab: AgentsSidebarTab,
    pub agents_bottom_drawer_open: bool,
    pub bottom_dock_open: bool,
    pub bottom_dock_tab: BottomDockTab,
    pub bottom_dock_height_px: f32,
    pub terminals: Vec<TerminalSessionBuffer>,
    pub active_terminal_id: Option<String>,
    pub last_terminal_cols: u16,
    pub last_terminal_rows: u16,
    pub workflow_runs: Vec<WorkflowRunDto>,
    pub workflow_request_ids: HashMap<String, RequestId>,
    pub workflow_approvals: Vec<WorkflowApprovalNeededDto>,
    pub workflow_logs: HashMap<String, Vec<String>>,
    pub active_workflow_run_id: Option<String>,
    pub scoped_grants: Vec<ScopedGrantDto>,
    pub decision_traces: Vec<DecisionTraceDto>,
    pub live_browser_open: bool,
    pub pending_composer_context: Option<String>,

    _event_task: Task<()>,
    _boot_probe_task: Task<()>,
    _connect_task: Task<()>,
    _toast_task: Task<()>,
    _update_task: Task<()>,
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
            if !clean.is_empty()
                && !recent_workspaces
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&clean))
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
            recent_workspaces.retain(|p| !p.eq_ignore_ascii_case(&clean));
            recent_workspaces.insert(0, clean.clone());
            recent_workspaces.truncate(skarn_settings::MAX_RECENT_PROJECTS);
            last_workspace = Some(PathBuf::from(clean));
        }
        let snapshot = runtime.agents_snapshot();
        let theme_variant = ThemeVariant::from_settings_key(&bootstrap.settings.theme);
        let local_only = bootstrap.settings.local_only;
        let default_view_mode = TranscriptViewMode::from_key(&loaded_prefs.default_view_mode);
        let startup_surface = StartupSurface::from_key(&loaded_prefs.startup_surface)
            .unwrap_or_else(|| match runtime.startup_mode() {
                StartupMode::EditorSplit => StartupSurface::Editor,
                StartupMode::RestoreLast => {
                    match AppSurface::from_persisted(&runtime.last_active_surface()) {
                        AppSurface::Editor => StartupSurface::Editor,
                        AppSurface::Agents => StartupSurface::Agents,
                    }
                }
                StartupMode::AgentsStandalone => StartupSurface::Agents,
            });
        let editor_right_dock_open = loaded_prefs.editor_right_dock_open;
        let sound_cues_enabled = loaded_prefs.sound_cues_enabled;
        let check_updates_on_startup = loaded_prefs.check_updates_on_startup;
        let initial_update_status = if local_only {
            UpdateStatus::BlockedLocalOnly
        } else if !crate::updates::UPDATES_ENABLED {
            UpdateStatus::Disabled(
                "In-app updates are disabled in this build (release channel not configured yet)."
                    .into(),
            )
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
                                bridge.apply_runtime_events(batch, cx);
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
        let (git_is_repo, git_entries, rich_branch) =
            read_git_repo_entries(bootstrap.workspace.root.as_deref());
        let initial_grants = bootstrap.scoped_grants.clone();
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
            startup_surface,
            recent_workspaces,
            last_workspace,
            folder_picker_hook: None,
            sidebar_open: true,
            sidebar_search: String::new(),
            settings_open: false,
            settings_tab: SettingsTab::Providers,
            is_provider_connecting: false,
            provider_feedback: None,
            selected_model_id,
            permission_mode: AgentModeDto::AskBeforeChanges,
            last_error: None,
            file_tree,
            open_buffers,
            active_buffer_id,
            open_tabs,
            active_tab,
            git_status,
            git_entries,
            git_branch: rich_branch.or(git_branch),
            git_is_repo,
            git_feedback: None,
            diffs: HashMap::new(),
            diagnostics,
            lsp_servers,
            quick_open_visible: false,
            agents_changes_open: false,
            inspector_open: false,
            inspector_tab: InspectorTab::Agents,
            inspector_width_px: INSPECTOR_DEFAULT_WIDTH_PX,
            inspector_pinned_closed_sessions: HashSet::new(),
            auto_surface_inspector_pending: false,
            focused_subagent_id: None,
            subagents: BTreeMap::new(),
            subagent_order: Vec::new(),
            agents_selected_diff: None,
            editor_left_sidebar_open: true,
            editor_left_tab: EditorLeftTab::Files,
            editor_right_dock_open,
            editor_left_width_px: EDITOR_SIDEBAR_WIDTH_PX,
            editor_right_width_px: EDITOR_AGENT_DOCK_WIDTH_PX,
            sound_cues_enabled,
            check_updates_on_startup,
            update_status: initial_update_status,
            window_focused: true,
            toasts: ToastQueue::new(),
            agents_sidebar_tab: AgentsSidebarTab::Sessions,
            agents_bottom_drawer_open: false,
            bottom_dock_open: false,
            bottom_dock_tab: BottomDockTab::Terminal,
            bottom_dock_height_px: BOTTOM_DOCK_DEFAULT_HEIGHT_PX,
            terminals: Vec::new(),
            active_terminal_id: None,
            last_terminal_cols: 80,
            last_terminal_rows: 16,
            workflow_runs: initial_runs,
            workflow_request_ids: HashMap::new(),
            workflow_approvals: Vec::new(),
            workflow_logs: HashMap::new(),
            active_workflow_run_id: initial_wf_id,
            scoped_grants: initial_grants,
            decision_traces: Vec::new(),
            live_browser_open: false,
            pending_composer_context: None,
            _event_task: event_task,
            _boot_probe_task: boot_probe_task,
            _connect_task: Task::ready(()),
            _toast_task: Task::ready(()),
            _update_task: startup_update_task,
        }
    }

    fn apply_runtime_events(&mut self, events: Vec<RuntimeEvent>, cx: &mut Context<Self>) {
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
                    needs_snapshot = true;
                }
                RuntimeEvent::ApprovalRequested { envelope } => {
                    self.projection.apply(envelope);
                    let detail = match &envelope.payload {
                        FrontendEvent::ApprovalNeeded(a) => {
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
                            self.sync_workspace_from_bootstrap();
                            needs_snapshot = true;
                        }
                        FrontendEvent::FileTreeChanged(tree) => {
                            self.file_tree = tree.clone();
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
                            self.active_terminal_id = Some(id);
                        }
                        FrontendEvent::TerminalOutput(out) => {
                            if let Some(term) = self
                                .terminals
                                .iter_mut()
                                .find(|t| t.terminal_id == out.terminal_id)
                            {
                                term.push_output(&out.data);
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
                        }
                    });
                    entry.status = Some(*status);
                    entry.stop_requested = false;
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
            self.sync_workspace_from_bootstrap();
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
        self.sync_workspace_from_bootstrap();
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

    fn save_gpui_preferences(&mut self) {
        if let Some(path) = &self.gpui_prefs_path {
            let prefs = GpuiPreferences {
                default_view_mode: self.default_view_mode.key().to_string(),
                startup_surface: self.startup_surface.key().to_string(),
                editor_right_dock_open: self.editor_right_dock_open,
                sound_cues_enabled: self.sound_cues_enabled,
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
                self.last_error = Some(format!("Could not save GPUI preferences: {err}"));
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
                UpdateStatus::Disabled(
                    "In-app updates are disabled in this build (release channel not configured yet)."
                        .into(),
                )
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
            out.push(RecentWorkspaceEntry {
                is_active: active_key.as_deref() == Some(key.as_str()),
                path: clean,
                name,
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
            EditorTabKind::Diff { .. } => true,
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
        let (is_repo, entries, branch) =
            read_git_repo_entries(self.bootstrap.workspace.root.as_deref());
        self.git_is_repo = is_repo;
        self.git_entries = entries;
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
        let env = self.envelope(FrontendCommand::OpenFolderAt { root: clean_root }, None);
        let res = self.runtime.dispatch_result(env);
        let ok = res.is_ok();
        self.record_result(res);
        self.open_tabs.clear();
        self.active_tab = None;
        self.diffs.clear();
        self.agents_selected_diff = None;
        self.git_feedback = None;
        self.resync_from_runtime();
        if ok {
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
        self.git_feedback = None;
        self.git_entries.clear();
        self.git_branch = None;
        self.git_is_repo = false;
        self.resync_from_runtime();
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
        let repo = match skarn_git::GitRepo::open(&root_path) {
            Ok(repo) => repo,
            Err(err) => {
                self.push_toast(
                    ToastTone::Error,
                    "Not a Git repository",
                    Some(err.to_string()),
                    Some(SoundCue::Error),
                    cx,
                );
                return;
            }
        };
        let short_id = &Uuid::new_v4().simple().to_string()[..6];
        let repo_name = skarn_settings::project_basename(&root_path);
        let wt_name = format!("{repo_name}-wt-{short_id}");
        let branch_name = format!("skarn/session-{short_id}");
        let parent_dir = root_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root_path.clone());
        let target_dir = parent_dir.join(".skarn-worktrees").join(&wt_name);
        match repo.create_worktree(&wt_name, &branch_name, &target_dir) {
            Ok(wt_path) => {
                let display_wt = skarn_fs::display_path(&wt_path);
                self.open_folder_at(display_wt.clone(), cx);
                self.new_session(cx);
                self.push_toast(
                    ToastTone::Ok,
                    format!("Worktree created: {branch_name}"),
                    Some(display_wt),
                    None,
                    cx,
                );
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Error,
                    "Could not create worktree",
                    Some(skarn_fs::scrub_verbatim_prefixes(&err.to_string())),
                    Some(SoundCue::Error),
                    cx,
                );
            }
        }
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
        let env = self.envelope(FrontendCommand::OpenFile { path: ws_path }, None);
        let res = self.runtime.dispatch_result(env);
        if let Err(err) = res {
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
                self.git_feedback = Some(Ok(format!("Committed: {trimmed}")));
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

    fn load_git_diff_into_cache(&mut self, path: &WorkspacePath, staged: bool) {
        let mut file_diff = skarn_git::FileDiff::default();
        if let Some(root) = self.bootstrap.workspace.root.as_deref() {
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

    pub fn toggle_agents_changes(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open && self.inspector_tab == InspectorTab::Changes {
            self.close_inspector(cx);
        } else {
            self.set_inspector_tab(InspectorTab::Changes, cx);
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
            if self.inspector_tab == InspectorTab::Changes {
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
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.insert(sid);
        }
        cx.notify();
    }

    pub fn set_inspector_tab(&mut self, tab: InspectorTab, cx: &mut Context<Self>) {
        self.inspector_tab = tab;
        self.inspector_open = true;
        self.agents_changes_open = true;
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

    pub fn set_inspector_width(&mut self, width_px: f32, cx: &mut Context<Self>) {
        self.inspector_width_px = width_px.clamp(INSPECTOR_MIN_WIDTH_PX, INSPECTOR_MAX_WIDTH_PX);
        cx.notify();
    }

    pub fn focus_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        self.inspector_tab = InspectorTab::Agents;
        self.inspector_open = true;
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
        if let Some(sid) = self.active_session_id.as_ref() {
            if self.inspector_pinned_closed_sessions.contains(sid) {
                return false;
            }
        }
        self.inspector_open = true;
        self.agents_changes_open = true;
        self.inspector_tab = InspectorTab::Agents;
        true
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
                    }
                });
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
        cx.notify();
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.dismiss(id);
        cx.notify();
    }

    pub fn hover_toast(&mut self, id: u64, hovered: bool, cx: &mut Context<Self>) {
        self.toasts
            .set_hovered(id, hovered, std::time::Instant::now());
        cx.notify();
    }

    fn ensure_toast_timer(&mut self, cx: &mut Context<Self>) {
        if self.toasts.is_empty() {
            return;
        }
        self._toast_task = cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                skarn_runtime::async_rt::spawn(async {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                })
                .await
                .ok();
                let keep_going = this
                    .update(cx, |bridge, cx| {
                        if bridge.toasts.tick(std::time::Instant::now()) {
                            cx.notify();
                        }
                        !bridge.toasts.is_empty()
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

    pub fn toggle_agents_bottom_drawer(&mut self, cx: &mut Context<Self>) {
        self.agents_bottom_drawer_open = !self.agents_bottom_drawer_open;
        cx.notify();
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
        let _ = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalInput {
                terminal_id: terminal_id.to_string(),
                data: data.to_string(),
            },
            None,
        ));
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

    pub fn take_composer_context(&mut self) -> Option<String> {
        self.pending_composer_context.take()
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
            let msg =
                "In-app updates are disabled in this build (release channel not configured yet)."
                    .to_string();
            self.update_status = UpdateStatus::Disabled(msg);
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
                                Some("Ready to download & verify SHA-256 in Settings.".into()),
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
            self.update_status = UpdateStatus::Disabled(
                "In-app updates are disabled in this build (release channel not configured yet)."
                    .into(),
            );
            cx.notify();
            return;
        }

        self.update_status = UpdateStatus::Downloading {
            downloaded: 0,
            total: release.installer.as_ref().map(|a| a.size).unwrap_or(0),
        };
        cx.notify();

        let local_only = self.local_only;
        self._update_task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let outcome = skarn_runtime::async_rt::spawn(async move {
                download_and_verify_update(&release, local_only, &|_, _| {}).await
            })
            .await;
            let _ = this.update(cx, |bridge, cx| {
                match outcome {
                    Ok(Ok(setup_path)) => {
                        bridge.update_status = UpdateStatus::Installing;
                        if let Err(err) = launch_installer(&setup_path) {
                            let msg = err.message().to_string();
                            bridge.update_status = UpdateStatus::Failed(msg.clone());
                            bridge.push_toast(
                                ToastTone::Error,
                                "Installer launch failed",
                                Some(msg),
                                Some(SoundCue::Error),
                                cx,
                            );
                        } else {
                            bridge.push_toast(
                                ToastTone::Ok,
                                "Installer started",
                                Some("Skarn will restart once the upgrade finishes.".into()),
                                None,
                                cx,
                            );
                        }
                    }
                    Ok(Err(UpdateError::LocalOnly)) => {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                    }
                    Ok(Err(UpdateError::Disabled(msg))) => {
                        bridge.update_status = UpdateStatus::Disabled(msg);
                    }
                    Ok(Err(UpdateError::Failed(msg))) => {
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update download failed",
                            Some(msg),
                            Some(SoundCue::Error),
                            cx,
                        );
                    }
                    Err(join_err) => {
                        let msg = format!("Update download task failed: {join_err}");
                        bridge.update_status = UpdateStatus::Failed(msg.clone());
                        bridge.push_toast(
                            ToastTone::Error,
                            "Update download failed",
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
}

fn read_git_repo_entries(root: Option<&str>) -> (bool, Vec<skarn_git::FileStatus>, Option<String>) {
    let Some(root_str) = root.filter(|s| !s.trim().is_empty()) else {
        return (false, Vec::new(), None);
    };
    let Ok(repo) = skarn_git::GitRepo::open(Path::new(root_str)) else {
        return (false, Vec::new(), None);
    };
    match repo.status() {
        Ok(status) => (true, status.entries, status.branch),
        Err(_) => (true, Vec::new(), None),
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
}
