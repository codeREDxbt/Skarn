use super::*;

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

pub(super) enum TurnOutcome {
    Streaming,
    Resolved,
    Finished { has_terminal_error: bool },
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
            if is_streaming {
                TurnOutcome::Streaming
            } else {
                TurnOutcome::Finished {
                    has_terminal_error: false,
                }
            },
        )
    }

    pub(super) fn from_detailed_parts(
        turn_id: impl Into<String>,
        thought: String,
        interim_narrations: Vec<String>,
        mut timeline_steps: Vec<WorkStep>,
        tools: Vec<ToolWorkItem>,
        duration_seconds: f64,
        outcome: TurnOutcome,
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
        let is_streaming = matches!(outcome, TurnOutcome::Streaming);
        let (unresolved_issues, recovered_issues) = match outcome {
            TurnOutcome::Resolved => (0, error_tools),
            TurnOutcome::Streaming => (0, 0),
            TurnOutcome::Finished { has_terminal_error } => {
                (error_tools.max(usize::from(has_terminal_error)), 0)
            }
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
