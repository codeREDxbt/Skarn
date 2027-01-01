use super::*;

impl RuntimeBridge {
    pub(super) fn apply_subagent_event(&mut self, event: &RuntimeEvent, cx: &mut Context<Self>) {
        match event {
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
                let entry = self
                    .subagents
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
                        entry.awaiting_approval = clean.eq_ignore_ascii_case("waiting approval");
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
            _ => {}
        }
    }
}
