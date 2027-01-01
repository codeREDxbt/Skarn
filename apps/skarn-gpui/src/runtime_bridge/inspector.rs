use super::*;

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
