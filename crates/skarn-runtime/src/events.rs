use skarn_protocol::{
    AgentSessionLiveDto, AgentStateDto, AgentTimelineEntryDto, AgentTimelineEventDto, ApprovalId,
    ApprovalNeededDto, RequestId, SessionId, SubagentActivityDto, SubagentPolicyDto,
    SubagentRunState, SubagentSnapshotDto, SubagentTerminalStatus,
};
use skarn_protocol::{EventEnvelope, FrontendEvent};
use std::collections::BTreeMap;

use crate::agents_preferences::AgentPreferences;

/// Dedicated typed payload for submitting an answer to a pending interactive
/// user question (separate from binary tool `ApprovalNeeded` / `Approve / Deny`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitUserQuestionAnswer {
    pub request_id: RequestId,
    pub question_id: ApprovalId,
    pub session_id: Option<SessionId>,
    pub option_id: Option<String>,
    pub text: Option<String>,
}

/// Shell-agnostic runtime event broadcast to any attached UI shell (Tauri IPC
/// forwarder, future GPUI entity observers, headless runners).
#[derive(Debug, Clone)]
pub enum RuntimeEvent {
    /// Turn streaming delta (`FrontendEvent::ChatDelta`).
    TurnDelta {
        envelope: EventEnvelope<FrontendEvent>,
    },
    /// Turn completion or failure (`AgentTurnDone`, `ChatCompleted`, `ChatFailed`).
    TurnDone {
        envelope: EventEnvelope<FrontendEvent>,
    },
    /// Mid-session model handoff (`SessionModelHandedOff`, `ModelHandoff`).
    ModelHandoff {
        envelope: EventEnvelope<FrontendEvent>,
    },
    /// Agent phase/state transition (`AgentStateChanged`).
    AgentStateChanged {
        envelope: EventEnvelope<FrontendEvent>,
    },
    /// Binary/plan/workflow tool approval request (`ApprovalNeeded` without a question prompt).
    ApprovalRequested {
        envelope: EventEnvelope<FrontendEvent>,
    },
    /// Dedicated interactive user question prompt or countdown update
    /// (`ask_user_question` / `QuestionCountdownUpdated`), strictly separate
    /// from binary `Approve / Deny` tool approvals.
    UserQuestionPrompt {
        envelope: EventEnvelope<FrontendEvent>,
    },
    /// Session creation, deletion, rename, queue, compaction, or chat state update.
    SessionUpdated {
        envelope: EventEnvelope<FrontendEvent>,
    },
    /// Any other sequenced protocol event envelope (`BootstrapState`, `ModelsChanged`,
    /// `SkarnStatusChanged`, `WorkspaceLayoutChanged`, `BufferSnapshot`, etc.).
    Protocol {
        envelope: EventEnvelope<FrontendEvent>,
    },
    /// Structured subagent lifecycle start telemetry.
    SubagentStarted {
        id: String,
        parent_session_id: SessionId,
        mission: String,
        policy: SubagentPolicyDto,
        max_steps: u32,
        started_at_ms: u64,
    },
    /// Structured subagent step/tool progress telemetry.
    SubagentProgress {
        id: String,
        parent_session_id: SessionId,
        step: u32,
        max_steps: u32,
        active_tool: Option<String>,
        summary_line: Option<String>,
        elapsed_ms: u64,
    },
    /// Structured subagent terminal telemetry (never reports cap-reached or errors as Completed).
    SubagentFinished {
        id: String,
        parent_session_id: SessionId,
        status: SubagentTerminalStatus,
        steps_used: u32,
        max_steps: u32,
        elapsed_ms: u64,
        summary: String,
    },
    /// Cross-surface agent preferences synchronization (`skarn://agent-preferences`).
    AgentPreferencesUpdated(AgentPreferences),
}

impl RuntimeEvent {
    pub fn from_envelope(envelope: EventEnvelope<FrontendEvent>) -> Self {
        match &envelope.payload {
            FrontendEvent::ChatDelta(_) => Self::TurnDelta { envelope },
            FrontendEvent::AgentTurnDone(_)
            | FrontendEvent::ChatCompleted(_)
            | FrontendEvent::ChatFailed(_) => Self::TurnDone { envelope },
            FrontendEvent::SessionModelHandedOff(_) => Self::ModelHandoff { envelope },
            FrontendEvent::AgentStateChanged(_) => Self::AgentStateChanged { envelope },
            FrontendEvent::ApprovalNeeded(dto) if dto.prompt.is_some() => {
                Self::UserQuestionPrompt { envelope }
            }
            FrontendEvent::QuestionCountdownUpdated(_) => Self::UserQuestionPrompt { envelope },
            FrontendEvent::ApprovalNeeded(_) => Self::ApprovalRequested { envelope },
            FrontendEvent::AgentSessionRenamed(_)
            | FrontendEvent::AgentQueueChanged(_)
            | FrontendEvent::AgentCompactionFailed(_)
            | FrontendEvent::TodosChanged(_)
            | FrontendEvent::PlanStateChanged(_) => Self::SessionUpdated { envelope },
            _ => Self::Protocol { envelope },
        }
    }

    pub fn envelope(&self) -> Option<&EventEnvelope<FrontendEvent>> {
        match self {
            Self::TurnDelta { envelope }
            | Self::TurnDone { envelope }
            | Self::ModelHandoff { envelope }
            | Self::AgentStateChanged { envelope }
            | Self::ApprovalRequested { envelope }
            | Self::UserQuestionPrompt { envelope }
            | Self::SessionUpdated { envelope }
            | Self::Protocol { envelope } => Some(envelope),
            Self::SubagentStarted { .. }
            | Self::SubagentProgress { .. }
            | Self::SubagentFinished { .. }
            | Self::AgentPreferencesUpdated(_) => None,
        }
    }

    pub fn into_envelope(self) -> Option<EventEnvelope<FrontendEvent>> {
        match self {
            Self::TurnDelta { envelope }
            | Self::TurnDone { envelope }
            | Self::ModelHandoff { envelope }
            | Self::AgentStateChanged { envelope }
            | Self::ApprovalRequested { envelope }
            | Self::UserQuestionPrompt { envelope }
            | Self::SessionUpdated { envelope }
            | Self::Protocol { envelope } => Some(envelope),
            Self::SubagentStarted { .. }
            | Self::SubagentProgress { .. }
            | Self::SubagentFinished { .. }
            | Self::AgentPreferencesUpdated(_) => None,
        }
    }
}

/// Materialized presentation state. Unlike replay, this never evicts token prefixes.
#[derive(Default)]
pub struct AgentsProjection {
    sessions: BTreeMap<SessionId, SessionProjection>,
}

#[derive(Default)]
struct SessionProjection {
    timeline: Vec<AgentTimelineEntryDto>,
    state: Option<AgentStateDto>,
    approvals: BTreeMap<ApprovalId, ApprovalNeededDto>,
    questions: BTreeMap<ApprovalId, ApprovalNeededDto>,
    children: BTreeMap<String, SubagentSnapshotDto>,
}

impl AgentsProjection {
    pub fn consume_approval(&mut self, approval_id: &ApprovalId) {
        for session in self.sessions.values_mut() {
            session.approvals.remove(approval_id);
        }
    }

    pub fn consume_question(&mut self, question_id: &ApprovalId) {
        for session in self.sessions.values_mut() {
            session.questions.remove(question_id);
        }
    }

    pub fn pending_questions(&self, session_id: &SessionId) -> Vec<ApprovalNeededDto> {
        self.sessions
            .get(session_id)
            .map(|s| s.questions.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn pending_approvals(&self, session_id: &SessionId) -> Vec<ApprovalNeededDto> {
        self.sessions
            .get(session_id)
            .map(|s| s.approvals.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn apply(&mut self, envelope: &EventEnvelope<FrontendEvent>) {
        use FrontendEvent::*;
        let id = match &envelope.payload {
            SubagentActivity(activity) => match activity {
                SubagentActivityDto::Started {
                    parent_session_id, ..
                }
                | SubagentActivityDto::Delta {
                    parent_session_id, ..
                }
                | SubagentActivityDto::ToolCallStarted {
                    parent_session_id, ..
                }
                | SubagentActivityDto::ToolResult {
                    parent_session_id, ..
                }
                | SubagentActivityDto::StateChanged {
                    parent_session_id, ..
                } => Some(parent_session_id),
            },
            SubagentCompleted(dto) => Some(&dto.parent_session_id),
            SubagentCancelled(dto) => Some(&dto.parent_session_id),
            _ => envelope.session_id.as_ref(),
        };
        let Some(id) = id else {
            return;
        };
        let session = self.sessions.entry(id.clone()).or_default();
        let timeline_event = match &envelope.payload {
            ChatDelta(delta) => {
                if let Some(previous) =
                    session
                        .timeline
                        .iter_mut()
                        .find_map(|entry| match &mut entry.event {
                            AgentTimelineEventDto::Message(previous)
                                if previous.message_id == delta.message_id =>
                            {
                                Some(previous)
                            }
                            _ => None,
                        })
                {
                    if delta.sequence > previous.sequence {
                        previous.text.push_str(&delta.text);
                        previous.sequence = delta.sequence;
                    }
                    return;
                }
                Some(AgentTimelineEventDto::Message(delta.clone()))
            }
            ToolCallStarted(dto) => Some(AgentTimelineEventDto::ToolCallStarted(dto.clone())),
            ToolResult(dto) => Some(AgentTimelineEventDto::ToolResult(dto.clone())),
            ChatCompleted(dto) => {
                session.approvals.retain(|_, approval| {
                    approval.request_id != dto.request_id || approval.subagent_id.is_some()
                });
                session.questions.retain(|_, question| {
                    question.request_id != dto.request_id || question.subagent_id.is_some()
                });
                if let Some(state) = session.state.as_mut() {
                    state.state = skarn_protocol::AgentPhase::Done;
                    state.tool_name = None;
                }
                Some(AgentTimelineEventDto::ChatCompleted(dto.clone()))
            }
            ChatFailed(dto) => {
                session.approvals.retain(|_, approval| {
                    approval.request_id != dto.request_id || approval.subagent_id.is_some()
                });
                session.questions.retain(|_, question| {
                    question.request_id != dto.request_id || question.subagent_id.is_some()
                });
                if let Some(state) = session.state.as_mut() {
                    state.state = skarn_protocol::AgentPhase::Done;
                    state.tool_name = None;
                }
                Some(AgentTimelineEventDto::ChatFailed(dto.clone()))
            }
            AgentTurnDone(dto) => {
                session.approvals.retain(|_, approval| {
                    approval.request_id != dto.request_id || approval.subagent_id.is_some()
                });
                session.questions.retain(|_, question| {
                    question.request_id != dto.request_id || question.subagent_id.is_some()
                });
                if let Some(state) = session.state.as_mut() {
                    state.state = skarn_protocol::AgentPhase::Done;
                    state.tool_name = None;
                }
                Some(AgentTimelineEventDto::AgentTurnDone(dto.clone()))
            }
            AgentStateChanged(dto) => {
                if matches!(dto.state, skarn_protocol::AgentPhase::Done) {
                    session
                        .approvals
                        .retain(|_, approval| approval.subagent_id.is_some());
                    session
                        .questions
                        .retain(|_, question| question.subagent_id.is_some());
                }
                session.state = Some(dto.clone());
                None
            }
            ApprovalNeeded(dto) => {
                if dto.prompt.is_some() {
                    session
                        .questions
                        .insert(dto.approval_id.clone(), dto.clone());
                } else {
                    session
                        .approvals
                        .insert(dto.approval_id.clone(), dto.clone());
                }
                None
            }
            QuestionCountdownUpdated(dto) => {
                if dto.timeout.timed_out {
                    session.questions.remove(&dto.approval_id);
                } else if let Some(question) = session.questions.get_mut(&dto.approval_id) {
                    question.question_timeout = Some(dto.timeout.clone());
                }
                None
            }
            SubagentActivity(activity) => {
                let child_id = match activity {
                    SubagentActivityDto::Started { child_id, .. }
                    | SubagentActivityDto::Delta { child_id, .. }
                    | SubagentActivityDto::ToolCallStarted { child_id, .. }
                    | SubagentActivityDto::ToolResult { child_id, .. }
                    | SubagentActivityDto::StateChanged { child_id, .. } => child_id,
                };
                if matches!(activity, SubagentActivityDto::Started { .. }) {
                    session.children.entry(child_id.clone()).or_insert_with(|| {
                        SubagentSnapshotDto {
                            started: activity.clone(),
                            state: SubagentRunState::Thinking,
                            tool_name: None,
                            timeline: Vec::new(),
                            completed: None,
                            cancelled: false,
                        }
                    });
                } else if let Some(child) = session.children.get_mut(child_id) {
                    match activity {
                        SubagentActivityDto::Delta {
                            message_id,
                            sequence,
                            text,
                            ..
                        } => {
                            if let Some(SubagentActivityDto::Delta {
                                sequence: old_sequence,
                                text: old_text,
                                ..
                            }) = child.timeline.iter_mut().find(|entry| {
                                matches!(
                                    entry,
                                    SubagentActivityDto::Delta {
                                        message_id: old_id, ..
                                    } if old_id == message_id
                                )
                            }) {
                                if sequence > old_sequence {
                                    old_text.push_str(text);
                                    *old_sequence = *sequence;
                                }
                            } else {
                                child.timeline.push(activity.clone());
                            }
                        }
                        SubagentActivityDto::StateChanged {
                            state, tool_name, ..
                        } => {
                            child.state = *state;
                            child.tool_name = tool_name.clone();
                        }
                        _ => child.timeline.push(activity.clone()),
                    }
                }
                None
            }
            SubagentCompleted(dto) => {
                if let Some(child) = session.children.get_mut(&dto.child_id) {
                    child.completed = Some(dto.clone());
                    child.state = SubagentRunState::Done;
                    child.tool_name = None;
                }
                session
                    .approvals
                    .retain(|_, approval| approval.subagent_id.as_ref() != Some(&dto.child_id));
                session
                    .questions
                    .retain(|_, question| question.subagent_id.as_ref() != Some(&dto.child_id));
                None
            }
            SubagentCancelled(dto) => {
                if let Some(child) = session.children.get_mut(&dto.child_id) {
                    child.cancelled = true;
                    child.state = SubagentRunState::Done;
                    child.tool_name = None;
                }
                session
                    .approvals
                    .retain(|_, approval| approval.subagent_id.as_ref() != Some(&dto.child_id));
                session
                    .questions
                    .retain(|_, question| question.subagent_id.as_ref() != Some(&dto.child_id));
                None
            }
            _ => None,
        };
        if let Some(event) = timeline_event {
            session.timeline.push(AgentTimelineEntryDto {
                sequence: envelope.sequence,
                event,
            });
        }
    }

    pub fn hydrate(&self, sessions: &mut [AgentSessionLiveDto]) {
        for session in sessions {
            if let Some(projection) = self.sessions.get(&session.session_id) {
                session.timeline = projection.timeline.clone();
                session.state = projection.state.clone();
                session.subagents = projection.children.values().cloned().collect();
                for approval in projection.approvals.values() {
                    if !session
                        .approvals
                        .iter()
                        .any(|existing| existing.approval_id == approval.approval_id)
                    {
                        session.approvals.push(approval.clone());
                    }
                }
                for question in projection.questions.values() {
                    if !session
                        .approvals
                        .iter()
                        .any(|existing| existing.approval_id == question.approval_id)
                    {
                        session.approvals.push(question.clone());
                    }
                }
            }
        }
    }
}

/// Replay helper retained for the event-stream slice; the empty shell has no producer yet.
#[allow(dead_code)]
pub fn replay_after(
    events: &[EventEnvelope<FrontendEvent>],
    sequence: u64,
) -> Vec<EventEnvelope<FrontendEvent>> {
    events
        .iter()
        .filter(|event| event.sequence > sequence)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_protocol::{
        AgentModeDto, AgentPhase, AgentStateDto, AgentTurnDoneDto, ChatDeltaDto, CoreInstanceId,
        MessageId, PlanPhaseDto, RequestId, TurnId, PROTOCOL_VERSION,
    };

    fn envelope(
        sequence: u64,
        session_id: &SessionId,
        payload: FrontendEvent,
    ) -> EventEnvelope<FrontendEvent> {
        EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: CoreInstanceId::new("core_test").unwrap(),
            sequence,
            request_id: Some(RequestId::new("req_1").unwrap()),
            session_id: Some(session_id.clone()),
            payload,
        }
    }

    fn live_session(session_id: &SessionId) -> AgentSessionLiveDto {
        AgentSessionLiveDto {
            session_id: session_id.clone(),
            title: "Session".into(),
            created_at: None,
            updated_at: None,
            model_id: None,
            mode: AgentModeDto::AskBeforeChanges,
            durable: false,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: PlanPhaseDto::default(),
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
        }
    }

    #[test]
    fn projection_merges_ordered_deltas_and_clears_state_on_turn_done() {
        let mut projection = AgentsProjection::default();
        let session_id = SessionId::new("sess_1").unwrap();
        let message_id = MessageId::new("msg_1").unwrap();
        let request_id = RequestId::new("req_1").unwrap();
        let turn_id = TurnId::new("turn_1").unwrap();

        projection.apply(&envelope(
            1,
            &session_id,
            FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
        ));
        projection.apply(&envelope(
            2,
            &session_id,
            FrontendEvent::ChatDelta(ChatDeltaDto {
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                message_id: message_id.clone(),
                text: "Hello ".into(),
                sequence: 1,
            }),
        ));
        projection.apply(&envelope(
            3,
            &session_id,
            FrontendEvent::ChatDelta(ChatDeltaDto {
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                message_id: message_id.clone(),
                text: "world".into(),
                sequence: 2,
            }),
        ));
        // Out-of-order / duplicate sequence is ignored.
        projection.apply(&envelope(
            4,
            &session_id,
            FrontendEvent::ChatDelta(ChatDeltaDto {
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                message_id,
                text: "stale".into(),
                sequence: 2,
            }),
        ));
        projection.apply(&envelope(
            5,
            &session_id,
            FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                turn_id,
                request_id,
                session_id: session_id.clone(),
                total_tokens: 3,
                cost_usd: 0.0,
                num_tools: 0,
                approved: 0,
                denied: 0,
                completed: true,
                end_message: "done".into(),
                model_id: Some("test/model".into()),
                error: None,
                context_usage: None,
            }),
        ));

        let mut sessions = vec![live_session(&session_id)];
        projection.hydrate(&mut sessions);
        assert_eq!(sessions[0].timeline.len(), 2);
        match &sessions[0].timeline[0].event {
            AgentTimelineEventDto::Message(msg) => assert_eq!(msg.text, "Hello world"),
            other => panic!("expected message, got {other:?}"),
        }
        assert_eq!(
            sessions[0].state.as_ref().map(|s| s.state),
            Some(AgentPhase::Done)
        );
    }

    #[test]
    fn runtime_event_classifies_envelopes_for_subscribers() {
        let session_id = SessionId::new("sess_1").unwrap();
        let req = RequestId::new("req_1").unwrap();
        let env = envelope(
            1,
            &session_id,
            FrontendEvent::ChatDelta(ChatDeltaDto {
                request_id: req,
                session_id: session_id.clone(),
                turn_id: TurnId::new("t1").unwrap(),
                message_id: MessageId::new("m1").unwrap(),
                text: "hi".into(),
                sequence: 0,
            }),
        );
        let rt_event = RuntimeEvent::from_envelope(env.clone());
        assert!(matches!(rt_event, RuntimeEvent::TurnDelta { .. }));
        assert_eq!(rt_event.envelope().unwrap().sequence, 1);

        let started = RuntimeEvent::SubagentStarted {
            id: "sub-1".into(),
            parent_session_id: session_id.clone(),
            mission: "Audit auth".into(),
            policy: SubagentPolicyDto::ReadOnly,
            max_steps: 25,
            started_at_ms: 1000,
        };
        assert!(started.envelope().is_none());
        let progress = RuntimeEvent::SubagentProgress {
            id: "sub-1".into(),
            parent_session_id: session_id.clone(),
            step: 7,
            max_steps: 25,
            active_tool: Some("web_search".into()),
            summary_line: Some("web_search \"kimi k3.1 benchmarks\"".into()),
            elapsed_ms: 14_200,
        };
        assert!(progress.envelope().is_none());
        let finished = RuntimeEvent::SubagentFinished {
            id: "sub-1".into(),
            parent_session_id: session_id,
            status: SubagentTerminalStatus::IterationCapReached,
            steps_used: 25,
            max_steps: 25,
            elapsed_ms: 48_000,
            summary: "partial result".into(),
        };
        assert!(finished.envelope().is_none());
    }

    #[test]
    fn user_question_prompt_is_decoupled_from_binary_approvals() {
        let mut projection = AgentsProjection::default();
        let session_id = SessionId::new("sess_q").unwrap();
        let req = RequestId::new("req_q").unwrap();
        let turn_id = TurnId::new("t_q").unwrap();
        let approval_id = ApprovalId::new("app_1").unwrap();
        let question_id = ApprovalId::new("q_1").unwrap();

        let approval_env = envelope(
            1,
            &session_id,
            FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                request_id: req.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                approval_id: approval_id.clone(),
                tool_name: "write_file".into(),
                path_or_command: "src/lib.rs".into(),
                diff_or_input: Some("+line".into()),
                workflow: None,
                plan: None,
                prompt: None,
                subagent_id: None,
                risk: None,
                action_class: None,
                question_timeout: None,
            }),
        );
        let question_env = envelope(
            2,
            &session_id,
            FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                request_id: req,
                session_id: session_id.clone(),
                turn_id,
                approval_id: question_id.clone(),
                tool_name: "ask_user_question".into(),
                path_or_command: "Which option?".into(),
                diff_or_input: None,
                workflow: None,
                plan: None,
                prompt: Some(skarn_protocol::DecisionPromptDto::Question {
                    header: Some("Clarify".into()),
                    question: "Which option?".into(),
                    options: Vec::new(),
                    allow_free_text: true,
                    free_text_placeholder: None,
                }),
                subagent_id: None,
                risk: None,
                action_class: None,
                question_timeout: None,
            }),
        );

        assert!(matches!(
            RuntimeEvent::from_envelope(approval_env.clone()),
            RuntimeEvent::ApprovalRequested { .. }
        ));
        assert!(matches!(
            RuntimeEvent::from_envelope(question_env.clone()),
            RuntimeEvent::UserQuestionPrompt { .. }
        ));

        projection.apply(&approval_env);
        projection.apply(&question_env);
        assert_eq!(projection.pending_approvals(&session_id).len(), 1);
        assert_eq!(projection.pending_questions(&session_id).len(), 1);

        // Consuming an approval never swallows a pending question, and vice versa.
        projection.consume_approval(&approval_id);
        assert!(projection.pending_approvals(&session_id).is_empty());
        assert_eq!(projection.pending_questions(&session_id).len(), 1);

        // Pending questions survive hydrate (window re-render / tab switch).
        let mut sessions = vec![live_session(&session_id)];
        projection.hydrate(&mut sessions);
        assert_eq!(sessions[0].approvals.len(), 1);
        assert_eq!(sessions[0].approvals[0].approval_id, question_id);

        projection.consume_question(&question_id);
        assert!(projection.pending_questions(&session_id).is_empty());
    }
}
