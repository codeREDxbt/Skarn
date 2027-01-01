use super::*;

impl RuntimeBridge {
    pub(super) fn session_task_turn_key(session: &AgentSessionLiveDto) -> String {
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

    pub(super) fn session_task_fingerprint(session: &AgentSessionLiveDto) -> u64 {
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

    pub(super) fn record_subagent_activity_log(&mut self, activity: &SubagentActivityDto) {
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
}
